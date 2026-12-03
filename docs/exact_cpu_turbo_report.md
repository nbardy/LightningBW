# Exact CPU turbo: bw-sim vs C++ OpenBW

Branch `perf/bw-exact-turbo`. Every change below is bit-exact.

## Pass 2: audit fixes and two more skips (current)

**The 1.5x target on full games is not met.** Against C++ doing identical work, the current build is about **1.1x per
core** and **1.2x at 10 threads** on TvT and TvZ. Compared with pass 1 it is flat within noise: the two new skips pay
for the cost of making `CpuMem` sound.

Binaries: **s7** = pass 1 (`12b6b26`, unsound memory accessors), **s9** = pass 2.

### Audit fixes

| finding | fix |
|---|---|
| Release UB behind the safe `Mem` API | `CpuMem` is a fixed `[u32; 2^18]`; every address is taken modulo that capacity, so `rd2(rec, off) == rd(rec.wrapping_add(off))` for every u32. No `unsafe`, no `get_unchecked` in `mem.rs`. `Aosoa` uses checked indexing. Test: `mem::tests::adversarial_addresses_stay_inside_the_memory` |
| Vision lists surviving a map or terrain change | Lists are bound to (tables address, map size, height bits of every tile) and compared again after any wholesale word replacement, table swap or height-bit write |
| Sprite keys surviving snapshot replacement | `CpuMem::words_mut` (so also `restore`) renews a memory generation; per-unit entries are dropped when it changes. `CpuMem::buf` is now private, so words cannot be replaced without it |
| `with_geometry` keeping an old contour index | `with_geometry` clears it; `Assets::tables` attaches it only while it still matches `geometry` and `units` |
| Bench clock and checks | Clock and counters are read after threads are ready and before they are released. Micro checks every golden seed (hash and frame count) and exits non-zero. Both gate scripts, `cycles_delta.sh` and `ab_exact.sh` fail on any failure or checksum difference |
| C++ ran the scripted policy | `openbw_bench --mode replay-cmds` replays the same `.cmds` files and checks the golden final record |

The one remaining bypass is raw `Mem::wr` on `GameState::mem`, which sits below the caches; the sim never uses it.
`Tab::at` (static tables, `tables.rs`) still uses `get_unchecked` behind a `debug_assert!`. It was outside the three
findings and is **not fixed**.

`cache_tests::replaced_words_never_hit_stale_caches` replaces words (next frame, another game, all fog lit, running
countdowns, other terrain; with and without `restore`; terrain edited in place) and compares the whole memory with a
fresh `GameState` after 1 and 230 frames. Removing the sprite-key reset, the dormant reset or the vision revalidation
each makes it fail.

### Cost of soundness (not zero)

Record slots come from state words, so no unchecked accessor can be justified by an invariant. Measured against a
throwaway build with the old unchecked accessors and the same skips (TvT 3 games, mvz 200, 5 interleaved rounds):

| variant | TvT kinstr | TvT kcyc min / median | mvz kinstr | mvz kcyc min / median |
|---|---|---|---|---|
| unchecked (unsound, reference only) | 227.9 | 84.6 / 107 | 181.6 | 67.4 / 70.2 |
| **mask every address (shipped)** | 263.9 | 91.7 / 108 | 212.6 | 78.8 / 82.8 |
| mask the record base only | 233.1 | 94.4 / 102 | 189.4 | 72.5 / 82.3 |
| bounds check and panic | 320.2 | 108 / 127 | 265.8 | 90.1 / 95.7 |

So the shipped fix costs about 16% more instructions, 1–8% more TvT cycles and about 17% more mvz cycles. Masking
only the record base saves instructions but not clearly cycles, and it breaks the wrap rule at the edges.

### New skips

1. **Fog dirty tracking per 16-tile row strip**, replacing the global epoch. The sprite key holds the pixel window
   that selects the same footprint tiles instead of the exact position. Hit rate (`update_unit_sprite`):

   | | TvT | TvZ | mvz | wraith_muta |
   |---|---|---|---|---|
   | strips, exact position in the key | 86.8% | 87.4% | 94.7% | 95.7% |
   | strips, footprint window (shipped) | 96.9% | 97.1% | 97.5% | 98.4% |

   The window refinement showed no measurable instruction gain; the skip as a whole does (below).
2. **Dormant units** (`skip::tick_dormant`): a neutral or idle unit whose other timers are all at rest only moves
   `main_order_timer`, `cycle_counter` and `order_process_timer`. Any typed write to the unit wakes it. This covers
   55% (TvZ) to 75% (micro) of unit updates, about 110–125 per frame. No RNG path is skipped.

Ablation, kinstr per frame with the skip removed from s9:

| removed | TvT | TvZ | mvz |
|---|---|---|---|
| nothing (s9) | 265.4 | 315.3 | 213.9 |
| sprite skip | 272.5 (+2.7%) | 322.9 (+2.4%) | 220.0 (+2.8%) |
| dormant units | 282.0 (+6.3%) | 327.9 (+4.0%) | 228.0 (+6.6%) |

### Parity (s9)

`bench/parity_all.sh`: 35/35. `bench/gate_gpupath.sh` passes for the default and the `gpu_path` build.
`cargo test --release --workspace` passes.

### Against C++ on identical work

The machine was shared (GPU budget 100%, load average 8–23). Cycles for one binary moved by up to 2x between rounds,
so only paired medians are given, with the range. Instructions are stable to about 1–2%.

1 core, `bench/cycles_delta.sh`, 6 rounds (`bench/results/cycles_s9.log`, `cycles_s9_calm.log`):

| scenario | C++ kinstr | s7 kinstr | s9 kinstr | s7 speedup vs C++ | s9 speedup vs C++ (range) | s9 / s7 cycles |
|---|---|---|---|---|---|---|
| TvT | 244 | 237 | 266 | 1.07x | **1.10x** (0.93–2.41) | 0.98 |
| TvZ | 282 | 266 | 302 | 1.21x | **1.10x** (1.07–1.35) | 1.01 |
| wraith_muta | 147 | 151 | 174 | 1.20x | **1.13x** (0.89–1.77) | 0.95 |
| mvz | 189 | 189 | 214 | 1.17x | **1.07x** (0.86–1.18) | 0.95 |

A final single round from a rebuild of commit `2811bc2` (35/35 parity and `gate_all.sh` rechecked on it):

| scenario | C++ kcyc / kinstr | bw-sim kcyc / kinstr | speedup (cycles) |
|---|---|---|---|
| TvT | 83.7 / 240 | 70.5 / 262 | 1.19x |
| TvZ | 92.0 / 278 | 85.8 / 296 | 1.07x |
| wraith_muta | 37.4 / 144 | 36.6 / 172 | 1.02x |
| mvz | 51.4 / 184 | 46.9 / 211 | 1.10x |

10 threads, `bench/ab_exact.sh`, 8 interleaved rounds (`bench/results/ab_exact_s9.log`, `ab_exact_s9_r2.log`),
median of per-round ratios:

| scenario | s9 fps vs C++ (range) | s9 fps vs s7 |
|---|---|---|
| TvT | **1.20x** (0.71–2.18) | 1.02x |
| TvZ | **1.18x** (0.75–1.47) | 0.98x |
| wraith_muta | **0.97x** (0.62–1.38) | 0.80x |
| mvz | **1.13x** (0.60–2.04) | 1.07x |

These ranges are too wide to resolve differences under about 20%. wraith_muta at 10 threads reads 0.80x of s7 while
its 1-core cycles read slightly better than s7 and its instructions are 15% higher, so treat it as unresolved, possibly
a real regression. A clean exclusive run is still owed.

C++ scripted-policy overhead (`--mode scale` against `--mode replay-cmds`, same games): **+1.1% instructions on TvT
and +1.8% on TvZ** (245.6 vs 242.9, 293.1 vs 287.9 kinstr per frame). It was small. The larger pass-1 TvZ per-frame
figures (C++ 341.5, s7 313.8 kinstr) do not reproduce: the same s7 binary now measures 266. Pass-1 ratios below
should not be relied on.

`-C target-cpu=apple-m4` for bw-sim (C++ is built with `-mcpu=apple-m4`) made no measurable difference.

### What 1.5x would need (not measured)

The two skips removed 6–9% of instructions, close to the ceiling in `docs/exact_skip_design.md`. The rest is movers.
Candidates, none tried: PGO (on both engines, to stay fair), cheaper short-path search (`add_local_units`,
`generate_neighbors`), and fewer field accesses in the hottest movement loops, which also shrinks the masking cost.

---

# Pass 1 (historical)

- **Before** is `452e28d` (16 CGUs, skips off).
- **After** is `12b6b26`.
- Its C++ full-game runs included the scripted policy, and its accessors were unsound. See pass 2.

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
