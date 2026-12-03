# Exact CPU turbo: bw-sim vs C++ OpenBW

Branch `perf/bw-exact-turbo`. Every change below is bit-exact.
- **Before** is `452e28d` (16 CGUs, skips off).
- **After** is `12b6b26`.

## Parity

Parity status at `12b6b26`:
- `bench/parity_all.sh`: 35/35. That is micro wraith_muta 64/64 and mvz 64/64, plus all 33 recordings in `data/parity` (tt 1..12, tz 1..12, zz 1..3, tp 1..3, pt 1, zp 1, pp 1) matching every frame.
- `bench/gate_all.sh`: green for both the default build and the gpu_path build (`--no-default-features --features gpu_path`).
- `bwctl bench-exact`: every full game's final record equals the golden record (12/12, 10/10, 3/3). Micro `combined_checksum` equals C++ (mvz 64 → `4e3bbf03b09bd630`, wraith_muta 64 → `18ee6d4e028c13cd`).

The parity gate was rerun after each of the stages s2–s7.

## How it was measured

The machine was shared throughout. Other projects held up to 110% GPU and 90% CPU of the agent-build budgets, and the budget line is logged before every run in `bench/results/*.log`. A 1-thread run lands on a P core or an E core at random, so the same binary's wall clock moved by about 2x between rounds. Wall-clock ratios at T=1 are therefore noise, and two instruments are reported:

1. **1 core: cycles and instructions per frame, net of load.**
   - Source: `bench/cycles_delta.sh`, which reads whole-process `cycles elapsed` and `instructions retired` from `/usr/bin/time -l` at G and 2G games and differences them.
   - Same instrument for both engines, run back-to-back under one agent-build slot.
   - Instructions are deterministic; cycles still move somewhat with memory contention.
2. **Multi-core: aggregate fps, interleaved.**
   - Source: `bench/ab_exact.sh`, 3 rounds of C++, then before, then after, each run under `agent-build --sim`.
   - Medians are reported (max-of-3 is in the log).
   - Full games use 1 game per thread at T=10 and 3 per thread at T=4. Micro uses 1000 games.

Workload notes:
- For full games, C++ also runs its scripted policy, while bw-sim replays the policy's recorded commands. C++ therefore does slightly more work.
- Micro is identical work on both sides: same orders, same checksum.

## Results

### 1 core (cycles_delta, kcycles per frame; lower is better)

| scenario | C++ OpenBW | bw-sim before | bw-sim after | after vs C++ | after vs before |
|---|---|---|---|---|---|
| TvT | 74.5 / 94.8 † | 113.0 † | 62.7 | **1.19x** | ~1.45x |
| TvZ | 139.5 | 142.2 ‡ | 115.7 | **1.21x** | ~1.23x |
| wraith_muta | 58.2 / 50.5 † | 79.0 † | 36.5 | **1.59x** | ~1.85x |
| mvz | 68.5 / 88.9 † | 87.2 † | 40.0 | **1.71x** | ~1.85x |

† Before was measured in a second pass paired with its own C++ run, so after-vs-before is computed against C++ in each pair.

‡ Not interleaved.

Instructions per frame (deterministic):

| scenario | C++ | before | after |
|---|---|---|---|
| TvT | 239 | 369 | 230 |
| TvZ | 342 | 494 | 314 |
| wraith_muta | 146 | 246 | 148 |
| mvz | 185 | 295 | 185 |

Earlier, in calm moments, the bench-internal counters gave tt 94.7 kcyc vs C++ 121, and mvz 48.5 vs 94.9. Those were the same direction as the table above, with larger margins.

### Multi-core (agg fps, median of 3 interleaved rounds; `bench/results/ab_exact_final.log`)

| scenario | T | C++ OpenBW | bw-sim before | bw-sim after | after vs C++ |
|---|---|---|---|---|---|
| TvT | 4 | 46.9k | 42.0k | 80.2k | 1.71x |
| TvT | 10 | 87.4k | 61.0k | 115.2k | 1.32x |
| TvZ | 10 | 60.8k | 62.8k | 94.9k | 1.56x |
| wraith_muta | 10 | 103.4k | 125.6k | 143.4k | 1.39x |
| mvz | 10 | 183.2k | 120.0k | 272.6k | 1.49x |

T=10 shares the 10-core M4 with other projects' jobs, so these ratios move by ±30% from round to round. The earlier round 1–2 file is `bench/results/ab_exact_r1.log`.

## Speedup by optimization (TvT, 1 thread, instructions are exact; cycles are interleaved estimates)

| stage | change | TvT kinstr/frame | effect |
|---|---|---|---|
| before | 16 CGUs, skips off | 355 | |
| s1 | `codegen-units=1` for bw-sim and bwctl; `skip` default-on for CPU (gpu_path is a separate feature, and `compile_error!` if both are set) | 355 | ~0% (enables s2) |
| s2 | Field addressing folded into one load (`Mem::rd2`/`wr2`). Short-path scratch reused per thread. iscript follower-loop fixed point (`wait 1; followmaingraphic; goto`). UM_Lump early-out off fog frames | 278 | −18% cycles; micro −35% |
| s3 | Packed u8/u16 lanes accessed as bytes/halfwords on little-endian CPU (`rd_sub`/`wr_sub`). Short-path node de-dup moved from a linear scan to an open-addressed position index | 253 | −16% cycles; mvz −30% |
| s4 | Unit-finder reinsert uses verified index hints. Long-path search scratch reused. Binary search in short-path visited lists | 249 | −4% |
| s5 | Contour bucket index for `add_local_terrain`, a conservative prefilter with identical order and break | 245 | −3–4% |
| s6 | `reveal_sight_at` tile lists cached per key. Propagation is fog-independent, and the height bits of `tile_flags` are static in play | 235 | −4% (tz −6%) |
| s7 | `GameState::restore` keeps the vision lists across games on one map; sprite skip keys are reset | 230 | micro −8% (lists no longer rebuilt per game) |

Why each change is exact is commented at its code site. The skip design itself is in `docs/exact_skip_design.md`.

## Where the remaining TvT time goes (s6 profile, inclusive)

- `execute_movement` 44%; short-path search 21% (self 8%)
- `iscript_execute_sprite` self 10%; `update_unit` self 9%; `update_unit_values` 8%
- `process_frame` self 7%; collision 5.5%; `add_local_terrain` 5%; `reveal_sight_at` 5% (a memory-bound AND loop)
- The `update_unit_sprite` skip rarely hits. Its key includes the global `tv_epoch`, which bumps on any tile-visibility change anywhere.

## Next highest-ROI work

1. Fog epochs per block instead of global, so the sprite-update skip hits for units whose own tiles did not change. This is about 4% of TvT now and grows with unit count.
2. Whole-unit sleep for the roughly 150 idle neutral and building units: lazy timers, plus a skip of `update_unit` when the order is `Nothing` and there is no timer, movement or subunit.
3. Short-path search: allocation-free `add_local_units` (four finder scans per call) and a tighter `generate_neighbors`.

Together these target the remaining ~25% of TvT cycles that is per-unit bookkeeping rather than simulation.
