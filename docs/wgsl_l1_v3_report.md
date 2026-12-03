# BW-lite L1 WGSL v3: report

Branch `perf/bw-lite-wgsl-v3`, Apple M4, 2026-12-03. **Every GPU number here is contended** (`agent-build
--gpu-burst` beside other long GPU jobs). Compare only runs interleaved inside one burst.

**Result:** parity PASS. Against v2, interleaved: about **1.15x–1.2x** (geometric mean of 3 rounds). `mvz` missed
the predicted 1.25x–1.6x. `wraith_muta` landed inside its predicted 1.10x–1.35x.

## 1. Audit items

| item | resolution |
|---|---|
| `gpu-probe` launched 131,070 workgroups for 65,536 | kernels linearise `workgroup_id` and return for ids >= n |
| occupancy probe changed the trace with the allocation | fixed trace on 256 B, only an untouched pad array varies; bank stride is a separate sweep |
| `K=0` output accumulated across dispatches | survivor hp via `subgroupAdd`, one lane-0 store per record; the host checks the frame counter after reruns |
| bounce divide behind an eager `select` | real `if (speed > 0)` branch |
| subgroup width checked after indexing | the kernel returns before any shared-array index unless the size is 32 |
| extreme `Theta` could alias 16-bit coordinates | host ranges on `sep_k`, `block_slack`, `hit_margin`; positions saturate and raise a flag that fails the run |
| parity compared episode-0 aggregates only | adds a hash of every unit's final alive/x/y/hp/shield (summed over lanes); `K>0` verifies episodes 0 and 1 |
| wall clock only | GPU timestamps beside wall time, wall only where the adapter lacks them |

## 2. Speedups

- `dir_of`: six multiply-compares against the atan thresholds, no division or search loop.
- `halt_px`: host reciprocal plus an exact integer correction. `flight_frames` and stage damage: uniform tables.
- Pending-hit due frames are two scalars.
- Ground block and separation scans are pre-filtered by coarse cells built from subgroup ballots. The exact box test
  still runs on every surviving bit, in lane order. `CELLS` is a compile-time constant, off when a scenario has no
  possible ground peer: compiled in unconditionally it cost about 20% on all-air `wraith_muta`.

## 3. Parity (`bench/wgsl_v3_parity.sh`, rerun on the committed source)

`table_check`, GPU = CPU: `dir_of` 2,732,541 inputs, `flight_frames` 8,192, `halt_px` 65,536, `stage_damage` 48.

Games, batch 1024, 512 verified per run, **20 of 20 runs 512/512 on every checked episode**:

| runs | scenarios | k | gpw | theta |
|---|---|---|---|---|
| 6 | wraith_muta, mvz | 0 | 1, 2, 4 | default |
| 6 | wraith_muta, mvz | 8 (ep 0 and 1) | 1, 2, 4 | default |
| 2 | wraith_muta | 0, 8 | 1 | `air_k=1` |
| 2 | mvz | 0, 8 | 1 | `sep_k=120,block_slack=-4` |
| 4 | wraith_muta, mvz | 0, 8 | 1 | `box_find=0,bounce_first=0,hyst=8` |

The throughput printed by the parity script uses one repetition and is not a measurement.

## 4. A/B: v2 vs v3 (`bench/wgsl_v3_ab.sh`)

v2 is the binary saved before the edits (`~/git/_wt/bw-lite-v3-bin/bwctl_v2`). batch 16384, gpw 1, three rounds with
the order flipped, all inside one burst per k. Million game-frames/s, wall clock.

| scenario | k | v2 r1 / r2 / r3 | v3 r1 / r2 / r3 | v3 / v2 per round | geo mean |
|---|---|---|---|---|---|
| wraith_muta | 0 | 7.76 / 7.59 / 8.08 | 8.69 / 9.16 / 9.49 | 1.12 / 1.21 / 1.17 | **1.17** |
| mvz | 0 | 4.30 / 4.26 / 4.47 | 5.52 / 4.82 / 4.65 | 1.28 / 1.13 / 1.04 | **1.15** |
| wraith_muta | 8 | 3.87 / 4.07 / 6.79 | 4.24 / 5.93 / 7.72 | 1.10 / 1.46 / 1.14 | **1.22** |
| mvz | 8 | 2.03 / 3.94 / 3.92 | 4.03 / 2.42 / 4.85 | 1.99 / 0.61 / 1.24 | **1.15** |

The `K=8` burst swung by up to 2x between adjacent runs, so its two rows only show a direction. Both binaries verified
512/512 in every run (v2 checks episode-0 aggregates only).

**Ablations** (`k=0`, interleaved, on intermediate builds):
- `mvz`: v3 about 1.20x v2 with the cell filter, 0.99x without it. The filter carries the `mvz` gain. Filtering only
  separation (0.92x) or only block (1.05x) did worse than both.
- `wraith_muta`: restoring the old `dir_of` lost about 10% against that v3 build.
- `halt_px` reciprocal: no measured gain. `mvz` was equal with the old division, and on `wraith_muta` the old
  division read about 9% faster in one burst while the cell filter was still compiled in. Not re-measured on the
  final kernel.

## 5. `bwctl gpu-probe` (corrected, GPU timestamps)

32-thread workgroups. Two bursts; ns per workgroup as best / median of 5. Lower is better.

| declared smem per workgroup | run 1 | run 2 |
|---|---|---|
| 512 B | 609 / 745 | 539 / 725 |
| 1 KB | 608 / 664 | 543 / 599 |
| 2 KB | 331 / 614 | 435 / 581 |
| 4 KB | 694 / 934 | 532 / 1064 |
| 8 KB | 1536 / 1632 | 1736 / 2033 |
| 16 KB | 3018 / 3671 | 3321 / 3528 |
| 24 KB | 5216 / 5642 | 5800 / 6655 |

With the trace fixed, allocation alone costs throughput: flat within noise through 2 KB, unclear at 4 KB, and clearly
slower from 8 KB (about 2.5x–3x), reaching about 9x at 24 KB. The kernel uses 640 B per game, 2,560 B at gpw 4.

Bank stride (fixed 4 KB allocation; best ns/wg, run 1 / run 2):

| stride, words | 1 | 2 | 4 | 8 | 16 | 32 |
|---|---|---|---|---|---|---|
| ns/wg | 864 / 829 | 717 / 792 | 903 / 680 | 895 / 902 | 953 / 991 | 2334 / 2277 |

Only stride 32 (every lane on the same bank) stands out, at about 2.7x.

Pointer chase, random 128 B lines (run 2):

| working set | 4 KB | 16 KB | 32 KB | 64 KB | 256 KB | 1 MB | 2 MB | 4 MB | 8 MB | 16 MB | 32 MB | 64 MB |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| latency, ns | 62 | 65 | 60 | 57 | 157 | 305 | 237 | 307 | 520 | 462 | 481 | 556 |
| loaded, Gloads/s | 57.3 | 52.6 | 49.3 | 48.2 | 39.7 | 6.7 | 3.0 | 3.1 | 1.2 | 0.41 | 0.31 | 0.31 |

Single-chain latency is noisy under contention (run 1 read 132 ns at 4 KB and 38 ns at 256 KB). The throughput cliff
between 256 KB and 1 MB repeated in both runs.

## 6. Open

- No exclusive-GPU run: absolute throughput and the small ratios above need `agent-build --gpu --heavy`.
- Decide `halt_px` (reciprocal or division) on that exclusive run.

```sh
RUSTC_WRAPPER= ~/.local/bin/agent-build --light --cpu-cores 4 --max-wait 30 -- cargo build --release -p bwctl
~/.local/bin/agent-build --gpu-burst --max-wait 30 --max-minutes 5 "wgsl v3 parity" -- bench/wgsl_v3_parity.sh
~/.local/bin/agent-build --gpu-burst --max-wait 30 --max-minutes 5 "wgsl v3 A/B" -- bench/wgsl_v3_ab.sh 0 3 <v2 bwctl>
~/.local/bin/agent-build --gpu-burst --max-wait 30 --max-minutes 5 "gpu-probe" -- ./target/release/bwctl gpu-probe --label contended
```
