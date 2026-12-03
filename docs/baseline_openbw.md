# OpenBW batch-rollout baseline (Apple M4, 10 cores, 24 GB)

Harness: `bench/bench.cpp` (C++17, `-O3 -mcpu=apple-m4 -DNDEBUG`, `bench/build.sh`), binary `bench/build/openbw_bench`.
Raw logs: `bench/results/{run,rest,micro}.log`, profile `bench/results/sample.txt`. Drivers: `bench/run_bench.sh`,
`bench/run_rest.sh`, `bench/run_micro.sh`, `bench/profile.sh`. Map: `data/maps/(2)Destination.scx`, data `data/bw` (1.16.1).

## What is measured
- Melee game, both players scripted every K=8 frames through OpenBW's action path (`action_select/train/build/morph/order/default_order`):
  workers mine, supply/production buildings and units are built, then attack-move to the enemy start once 16 combat units exist.
- Game length 14,400 frames (10 game-minutes) or until a side has no buildings. Seeds: game i uses `lcg_rand_state = i+1` (applied after map load; positions/policy fixed).
- Default matchup **Terran vs Terran** (symmetric, full-length fight). Terran-vs-Zerg and Zerg-vs-Zerg also reported: TvZ ends early (Zerg policy loses), ZvZ is the most expensive.
- "Reset" = restore a post-map-load snapshot (`*st = copy_state(snap)`), per thread.

## Thread-safety audit (bwgame.h)
`global_state` is reached only via `const global_state&` / `const global_state*`, no function-local statics or thread_locals in the headers: it is
**immutable after `global_init` and safely shared by all threads** (one load, 0.4-0.7 s). `game_state` (map, regions) is NOT shareable:
`regions_t::region::pathfinder_flag/pathfinder_node` are `mutable` and written by the pathfinder during play. So each thread owns one `game_state`
plus its snapshot; `copy_state()` copies `state` and keeps the same `game_state` pointer, which is exactly per-thread restore.

## Results
Contention: the machine was shared throughout. `agent-build --status` was logged before every step (see logs). In the first matrix (T=1..4, single, snap, mem)
only `sim free` was recorded (budget line not captured by that driver version); the budget at T=8/10/profile time was **cpu 25% used by other jobs** (65% before T=8),
all of it unrelated GPU training jobs. The very same single-thread TvT work ran at 6.2k fps in the early busy phase and 16.7k fps later, so **the early numbers
(T=1,2,4, single) are contended and not clean**; use the 16.7k figure as the best single-core number (budget 25% < 70%, but not an exclusive `--zero-contention` run).

### Mode 1 / 2: frames per second (game frames, TvT, 14,400-frame games)
| run | threads | games | agg fps | fps/thread | note |
|---|---|---|---|---|---|
| single (early, contended) | 1 | 3 | 6,154 | 6,154 | busy phase |
| scale T=1 (early, contended) | 1 | 3 | 5,930 | 5,930 | busy phase |
| scale T=2 (early, contended) | 2 | 6 | 11,468 | 5,734 | busy phase |
| scale T=4 (early, contended) | 4 | 12 | 21,317 | 5,329 | busy phase |
| scale T=8 | 8 | 24 | 84,426 | 10,553 | budget-capped decl. `--cpu 75`, 25% used by others |
| scale T=10 | 10 | 30 | 81,672 | 8,167 | declared `--cpu 75` (see below), 25% used by others |
| profile run, single | 1 | 4 | **16,674** | 16,674 | later, 25% used by others: best single-core figure |

Declared CPU: the `--cpu-cores 8/10` requests never fit (25% held by other jobs + 80-100% > 100%; the queue waited >1.5 h), so T=8 and T=10 were declared `--cpu 75`
while really running 8 and 10 threads. Honest scaling from the clean-ish numbers: 10 threads give ~4.9x one core (81.7k / 16.7k), consistent with M4 4P+6E cores.
Per-core scaling at T=1,2,4 cannot be quoted cleanly (contended).
Other matchups (single thread, early/contended): TvZ 3.8k fps (game ends ~frame 13k when Zerg dies), ZvZ 4.1k fps.

### Units over time (single, seed 1, TvT; "units" = non-building incl. workers)
| frame | p0 units / bldgs | p1 units / bldgs |
|---|---|---|
| 3,000 | 13 / 4 | 13 / 4 |
| 10,000 | 25 / 10 | 38 / 10 |
| 14,400 | 25 / 10 | 35 / 10 |
Seeds 2 and 3: 29/9 vs 32/10 and 30/9 vs 33/9 at 10k (30+ per side by 10k, sustained fight to the end, no side dies). TvZ seed 1: Terran 66 vs Zerg 6 at 10k (Zerg dies ~13k); ZvZ: 51 vs 60 at 10k.
Policy action success is mostly resource/supply gating (e.g. `train` 234/564, `build` 30/383 are retries each K frames while unaffordable), not a broken path.

### Mode 3: snapshot / reset
| item | cost |
|---|---|
| map reload (new `game_state` + `load_map`) | 23.1 ms |
| `copy_state` of post-load state | 0.084 ms |
| restore in place (`*st = copy_state(snap)`) | 0.063 ms (**363x** faster than reload) |
| `copy_state` mid-game (frame 2,400) | 0.155 ms |
Restored state is bit-identical: replaying seed 1 after a fresh load and after a restore gives equal checksums (`DETERMINISM ... MATCH` in every run).

### Mode 4: bytes per state
`sizeof(state)` = 47,720 B, `sizeof(unit_t)` 976, `sprite_t` 104, `image_t` 144, `order_t` 56, `bullet_t` 232.
Heap per extra copy of a game state (excl. shared `game_state`): **~686 KB** post-load, 680 KB end of game (object containers are pre-sized, so it is nearly constant).
`game_state` + load (per map, per thread): ~4.0 MB. 1,000 resident games would need ~0.7 GB of states.

### Determinism checksums (FNV-1a of frame, rng, sorted per-unit type/owner/pos/hp/order, resources)
TvT 14,400 frames: seed1 `ca54b08f18a2ee36`, seed2 `f865508107e74eb0`, seed3 `94849eebf74bc29a`, seed4 `7f271a85bb7187d7`, seed5 `275735a9b4e860d9`, seed6 `1c89adc2167228bf`.
Identical for T=1,2,4,8,10 (thread count does not change results). TvZ seed1 `b690c5d593938c57`; ZvZ seed1 `50867831e4c24026`.
Combined (FNV of per-game checksums): T=1 (3 games) `691c3b1e942b0973`, T=2 (6) `27fb2ba1258eabb6`, T=4 (12) `a2479fe7e3a6793c`, T=8 (24) `214dc81aa5753dc4`, T=10 (30) `f5627b6d8cc2028b`.

### Profile (`sample`, 10 s, single thread TvT, 6,929 samples)
iscript_execute 11.4%, unit_finder_reinsert 6.9%, execute_movement 5.5%, check_unit_movement_unit_collision 5.2%,
pathfinder_find_short_path ~12.5% (3 entries) + long path ~2%, update_unit_sprite 5.0%, update_unit_values 4.8%, reveal_sight_at 4.7%,
iscript_execute_sprite 3.2%, execute_main_order 3.1%, malloc 2%. Iscript animation + sprite/image bookkeeping (~20%) is pure overhead for a headless
sim; pathing ~15%; collision/unit finder ~12%.

## Micro scenarios (golden traces for the GPU port)
Format: `docs/golden_trace.md`. Files `data/golden/micro_{wraith_muta,mvz}.bin` and `*_seeds.txt` (64 seeds each: seed, final-frame hash, frames, survivors).
Timing (`--mode micro`, 200 games on 1 thread; 1000 games on 10 threads declared `--cpu 75`):
| scenario | frames/game | 1 thread fps | 1 thread games/s | 10 threads agg fps | 10 threads games/s |
|---|---|---|---|---|---|
| 12 Wraith vs 12 Mutalisk | 468 | 23,643 | 50.5 | 133,756 | 286.7 |
| 12 Marine vs 12 Zergling | 156 | 18,610 | 119.3 | 99,584 | 634.2 |
Trace game (seed 1): wraith_muta 494 frames, 6 Wraiths survive, final hash `a581e3e56c9566b8`; mvz 139 frames, 9 Marines survive, `a460440d2b233d84`.
Seeds do change the outcome (64 distinct final hashes for wraith_muta), so rng consumption is exercised. 

## Commands
```
bench/build.sh
bench/build/openbw_bench --data data/bw --map "data/maps/(2)Destination.scx" --races tt --mode single --games 3
... --mode scale --threads T --games 3          # games per thread, wrap with: agent-build --sim --cpu-cores T --
... --mode snap ;  ... --mode mem
... --mode micro --scenario wraith_muta --threads 10 --games 1000
```
