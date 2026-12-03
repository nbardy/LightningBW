# Parity log (CPU bw-sim vs OpenBW oracle)

Driver: `bwctl micro --scenario S --seed N [--trace out.bin] [--check-seeds golden_seeds.txt]`, `bwctl trace-diff a.bin b.bin`
(first differing frame / unit / field + LCG state). Oracle format = bench.cpp `record_frame` ("BWGT0001"), written by
`bw_sim::oracle`. Map: `data/maps/(2)Destination.scx`.

## Result (first run, no sim fixes needed)
- wraith_muta: golden seed 1, all 495 trace records identical; 64/64 seed final hashes match.
- mvz (ground, regions from group G): seed 1 trace identical; 64/64 seed final hashes match.

## Divergences found
| # | divergence | root cause | fix |
|---|---|---|---|
| 1 | release build segfault before any frame | `MapView::sight`/`maskdat` empty (group G not yet landed): vision code indexed missing sight rows | wired `MapGeometry::with_geometry` in `owned::Assets` |
| 2 | `load_map_data` raised Invariant for `use_map_settings` | C++ micro setup is all-zero `setup_info` (UMS path); port refused UNIS/UPGS/.../TRIG | skipped those chunks (stock melee maps use defaults; triggers not executed). Exact for micro; a map with overrides would diverge silently |

No arithmetic / RNG-order / list-order / free-list bugs surfaced in either scenario's 64 seeds x up to 2000 frames.

## Integration notes for the GPU phase
- Setup order matters: init_empty -> load_map_data(lcg_seed 0, initial 2 process_frames) -> create 12+12 units -> snapshot -> set lcg = seed, `Scratch::default()` -> select + AttackMove for each player (direct `action_*`) -> record frame 0 -> next_frame loop.
- Debts filled in bw-data: `geom` (GRP/lo CSR from images.tbl), THG2 `things`, FORC `forces`/`force_flags`, UNIT valid_flags/props (already parsed; now mapped into `MapUnitRow`); `bw_sim::owned::Assets` owns everything and yields `Tables`.

## Full games (Terran/Zerg/Protoss melee on (2)Destination.scx, 14,400 frames, bench policy K=8)

Harness: `openbw_bench --mode record --races R --seed S --out data/parity/R_S` writes the policy's action stream
(`.cmds`, text: `frame player op args`, units as OpenBW `unit_t::index`) and the 12-word golden record per frame
(`.bin`, "BWT1", docs/golden_trace.md; unit/bullet/player words are one list shared by hash and dump). Policy behaviour is
unchanged (same checksums as docs/baseline_openbw.md). `bwctl replay-cmds --prefix data/parity/R_S --races R --seed S`
rebuilds the melee setup (victory_condition 1, starting_units 2, resource_type 1, 50 minerals, lcg 0 then seed),
feeds every command through `push_command` + `apply_commands` at its frame, steps and compares every frame; on a
mismatch it re-runs OpenBW with `--dump f-1:f`, dumps bw-sim and names the first differing unit slot/field
(`data/parity/*.txt`, `*.rs.txt`). `bench/parity.sh R S` does record + replay. `--mode dump-trg` prints the loaded triggers.

Result: tt seeds 1..12 and tz seeds 1..12 match every frame (tz game ends early when the Zerg loses all buildings; e.g.
seed 1 at frame 12,992), zz seeds 1..3, tp 1..3, pt 1, zp 1 match. Protoss is not scripted by the policy (it idles), so
tp/pt/zp only exercise a passive Protoss; pp is 14,400 frames with zero commands.

| # | divergence | root cause | fix |
|---|---|---|---|
| 3 | bullets hash differed at the first bullet (frame 49) | harness definition: bw-sim hashed the flingy slot (384 + n), OpenBW the bullet container position | `hash::trace_record` hashes `b - UNIT_CAP`; golden_trace.md updated (not a sim bug) |
| 4 | tz frame 12,960 (tp frame 7,969): loser's units/supply stayed with player 1 instead of going neutral (owner 11) | `process_triggers` was a no-op, so Melee.trg never defeated a player with 0 buildings (`remove_player` -> `make_unit_neutral`, order_process_timer reset) | `frame::process_triggers` models exactly the two Melee.trg triggers (Command buildings <= 0 -> Defeat; Opponents <= 0 -> Victory), incl. the 31-frame cadence (`trigger_timer`), once-per-player firing (`player::melee_triggers`), winners/victory_state post-pass and its quirk of resetting a defeated player's state to 0; armed in `load_map_data` for occupied players when `!use_map_settings && victory_condition == 1`. Other maps' TRIG chunks still not executed |

No arithmetic / RNG / list-order / pathfinding / production / mining / building-placement bugs surfaced in 12 TvT + 12 TvZ +
3 ZvZ games (about 3.6M frames, ~190k commands): everything the micro scenarios did not exercise already matched.

Speed (single thread, same machine, 3 TvT games, `agent-build --light --cpu-cores 1`, other jobs <= 10% cpu so not a clean
exclusive run): OpenBW `--mode single` 21.4k-35.0k fps (includes the scripted policy's per-8-frame scans); bw-sim replay
(`--time-only`, no policy, no hashing) 15.7k-22.6k fps. Rust is about 0.6-0.9x of C++ per core on this workload.
