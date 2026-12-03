# BW-Lightning: report (2026-12-03, Apple M4, all GPU numbers contended)

Code: `crates/bw-lightning` (`no_std` integer CPU reference `src/{mac,micro}.rs`, WGSL ports `gpu/{macro,micro}.wgsl`),
host `crates/bwctl/src/lightning.rs`. One lane runs one whole game. No workgroup memory, no barriers, no divides in
either step.

```
RUSTC_WRAPPER= ~/.local/bin/agent-build --light --cpu-cores 4 --max-wait 30 -- cargo build --release -p bwctl
BWCTL_THREADS=4 ~/.local/bin/agent-build --gpu-burst --cpu-cores 4 --max-wait 30 --max-minutes 5 "bw-lightning" -- \
    ./target/release/bwctl lightning-gpu --mode all --label "contended: ..."
./target/release/bwctl lightning-gpu --cpu-only          # fidelity + shader compile, no dispatch
# --batch N  --reps R  --k K (0 = whole games)  --theta walk=,slack=,rt=,stagger=,range=  --no-fidelity
```

## 1. Verdict against the targets

| engine | target | measured (contended) | verdict |
|---|---|---|---|
| Macro, bench TvT | 1e9–1e10 gf/s (10,000–100,000x) | **4.1e8 (5,100x)** | **not met** (2.4x short of the floor) |
| Micro, wraith_muta | 1e8–5e8 (1,000–4,000x) | **2.2e8–2.6e8 (1,700–1,900x)** | met |
| Micro, mvz | 1e8–5e8 | **5.6e7–6.1e7 (420–450x of 134k)** | **not met** |
| Parity | 512/512 | **512/512 on every GPU run** | met |

"gf/s" is **equivalent** BW game-frames per second: a macro tick stands for 24 frames of a far coarser model, a micro
tick for 4. Multiples are against OpenBW on 10 CPU cores (81.7k full TvT, 134k micro; against mvz's own 99.6k
baseline the mvz multiple is about 600x). No exclusive GPU run was made: other jobs held the GPU at 100% device
utilisation throughout, and the same binary varied by up to 30% between bursts.

## 2. Parity

First 512 games of every GPU run are compared with the CPU reference on **every state word** (124 macro, 49 micro),
plus the FNV digest and game length. Seen at 512/512: macro `tvt` (both players bench policy) and `mixed` (strategy
per player drawn from the seed, covering all four build plans) at k = 0 and k = 8, batch 65,536 and 262,144; micro
`wraith_muta` and `mvz` at k = 0 and k = 16, batch 32,768 and 131,072 (first kernel version). The optimised kernels
were re-checked in a second burst (k = 0, plus macro k = 8 and micro k = 16). K mode checks episode 0 and then resets finished games in place.

## 3. Throughput

Wall clock; GPU timestamps agree within 1% for macro and read 10–20% higher for the short micro dispatches.
v1 = first port. v2 = loops walk only the set bits (classes present in a squad; live and nearby units), same order,
CPU reference unchanged. A/B pairs ran interleaved in one burst.

| run | v1 | v2 | v2/v1 |
|---|---|---|---|
| macro tvt, 65,536, k 0 | 3.41e8 | **4.14e8 (5,060x)** | 1.2x |
| macro mixed, 65,536, k 0 | 2.62e8 | **3.64e8 (4,460x)** | 1.4x |
| micro wraith_muta, 32,768, k 0 (two rounds) | 1.47e8, 1.59e8 | **2.60e8, 2.22e8** | 1.4–1.8x |
| micro mvz, 32,768, k 0 (two rounds) | 3.43e7, 3.70e7 | **6.06e7, 5.59e7** | 1.5–1.8x |

K-step mode, v2 (state persisted, finished games reset in place; second burst):

| run | wall gf/s | multiple |
|---|---|---|
| macro tvt, 65,536, k 8 | 3.30e8 | 4,040x |
| macro mixed, 65,536, k 8 | 2.78e8 | 3,400x |
| micro wraith_muta, 32,768, k 16 | 6.8e7 | 510x |
| micro mvz, 32,768, k 16 | 2.0e7 | 150x |

First burst, v1 only (a busier GPU):

| run | wall gf/s |
|---|---|
| macro tvt / mixed, 65,536, k 0 | 2.60e8 / 1.91e8 |
| macro tvt / mixed, 65,536, k 8 (192 frames per step) | 2.19e8 / 1.83e8 |
| macro tvt / mixed, 262,144, k 0 | 2.42e8 / 2.08e8 |
| micro wraith_muta / mvz, 32,768, k 16 | 5.1e7 / 8.3e6 |
| micro wraith_muta / mvz, 131,072, k 0 | 1.47e8 / 3.27e7 |

Four times the batch changes nothing, so the kernels are not short of games in flight.
`BW-NearExact` L1 v2 measured about 8.5e6 (wraith_muta) and 4.8e6 (mvz) in its own contended session
(`docs/wgsl_l1_v2_report.md`); Lightning-Micro is very roughly 25x and 12x that. Not an A/B.

### Predictions that missed
- Macro: I predicted 1e9–5e9 from about 2,000 instructions per tick. Measured throughput implies roughly an order of
  magnitude more. The v2 theory (empty class loops dominate; at least 2x on tvt) also missed: 1.2x. The cost is
  therefore elsewhere. My untested guess is the two policy/producer passes over dynamically indexed private memory,
  which Metal keeps in thread memory rather than registers. Next step: ablate economy, combat and movement.
- Micro: v2 met its mvz prediction (1.5–2x) and beat it on wraith_muta (predicted 1.2x), but mvz stays below 1e8.
- K mode is much slower for micro (v2: 3–4x slower than whole games at k 16; macro k 8 loses 20–25%). I have not
  isolated why. RL stepping of micro does **not** reach the targets.

## 4. Footprint

| | macro | micro |
|---|---|---|
| lane state (registers / thread memory) | 124 words = **496 B** | 49 words = **196 B**, + 196 B per-tick scratch |
| persisted per game in K mode | 504 B | 204 B |
| workgroup (SRAM) memory, barriers | **0, 0** | **0, 0** |
| static tables (storage buffer) | 10,128 B | 356 B per scenario |

## 5. Macro fidelity (CPU reference, 32 seeds, exact | lightning)

Bench TvT, both players attacking at 16 marines, mean of both players, against `bw-sim` running the same policy
(`l2::exact_tvt`):

| min | minerals | supply | workers | marines | depots | barracks |
|---|---|---|---|---|---|---|
| 3 | 109 \| 137 | 18 \| 20 | 16 \| 16 | 2 \| 3 | 2 \| 2 | 3 \| 3 |
| 5 | 347 \| 408 | 35 \| 32 | 18 \| 18 | 14 \| 14 | 4 \| 4 | 4 \| 4 |
| 7 | 605 \| 607 | 32 \| 32 | 18 \| 16 | 10 \| 15 (+53%) | 5 \| 5 | 4 \| 4 |
| 9 | 866 \| 650 (-25%) | 32 \| 31 | 17 \| 13 (-20%) | 12 \| 18 (+48%) | 5 \| 5 | 4 \| 3 |

Macro only (opponent idle), player 0:

| min | minerals | supply | workers | marines | depots | barracks |
|---|---|---|---|---|---|---|
| 3 | 52 \| 158 | 20 \| 20 | 16 \| 16 | 2 \| 3 | 2 \| 2 | 3 \| 3 |
| 5 | 614 \| 426 (-31%) | 35 \| 38 | 18 \| 18 | 16 \| 20 (+27%) | 3 \| 4 | 4 \| 4 |
| 7 | 1000 \| 501 (-50%) | 57 \| 67 | 18 \| 18 | 36 \| 49 (+35%) | 7 \| 8 | 4 \| 4 |
| 9 | 1287 \| 566 (-56%) | 81 \| 95 (+17%) | 18 \| 18 | 60 \| 77 (+29%) | 10 \| 12 | 4 \| 4 |

- With the opponent idle, Lightning produces too much (and so banks too little) from minute 5 on: it loses less time
  than exact to supply blocks, placement and stuck builders. Same direction as BW-lite L2.
- **Game endings are not faithful.** In 512 CPU games of bench TvT, 42% end with a side eliminated (p0 15%,
  p1 27%); the three exact TvT seeds in `docs/baseline_openbw.md` were still fighting at 10k frames and ran the full
  length. Do not train a win predictor on Lightning outcomes without checking this.
- Nothing but the bench TvT policy has an exact reference. Strategies 1–3 (bio, mech, air: academy, medics, firebats,
  factory, shop, armory, starport, expansion, upgrades) are parity-checked but **unvalidated**.

What is modelled: .dat costs, build times, supply, damage by type/size/armor and upgrade increments; BW-lite's
calibrated mining cycle; serial two-deep producers; builder walk latency and lost orders as measured on `bw-sim`;
a 15-node region graph from `(2)Destination.scx` (mains, other mineral clusters, center; edges = relative
neighbourhood graph of ground walk distance; main to main 6,023 px = 62 ticks at marine speed); four squads per player;
proportional-fire Lanchester combat; workers and buildings as targets.

Not modelled: **Zerg and Protoss** (Terran only: no larva, no Gateway), range and kiting, splash, siege mode, spells,
vision, placement, explicit choke or bridge nodes. Medic heal (200/256 hp per frame) and gas income (8 per 110
frames per worker, 3 workers) are assumed constants, not measured. Combat has no calibration of its own.

A lead for BW-lite L2: `econ::rate_fp8` truncates each worker's income to a whole fp8 unit per frame, a loss of
several percent. Lightning sums in floating point on the host. I have not re-scored L2 with that change.

## 6. Micro fidelity (CPU reference, 64 golden seeds, no calibration run)

| wraith_muta | win (p0) | survivors p0 / p1 | median TTK (frames) |
|---|---|---|---|
| `bw-sim` | 100% | 5.89 / 0 | 466 |
| NearExact L1 | 100% | 5.84 / 0 | 450 |
| **Lightning-Micro** | 100% | **4.39** / 0 | 456 (-2%) |

| mvz | win (p0) | survivors p0 / p1 | median TTK (frames) |
|---|---|---|---|
| `bw-sim` | 100% | 8.48 / 0 | 152 |
| NearExact L1 | 100% | 8.11 / 0 | 161 |
| **Lightning-Micro** | 100% | **7.73** / 0 | 132 (-13%) |

The winner matches; the winner keeps 1.5 (wraith) and 0.75 (mvz) fewer units, and mvz ends 13% early. Both
scenarios are one-sided, so the win rate is a weak test. `walk` 95 and `slack` 5 are inherited from L1's fit.

Kept: damage table from `bw_lite::damage_of`, cooldowns with jitter and sub-tick remainder, box-gap ranges, glaive
bounces, ground blocking. Dropped: projectile flight, iscript locks and order timers, retaliation, separation,
turning, acceleration.

Design choice: one lane per 12 v 12 game. The two-games-per-simdgroup variant was not built, so the two designs have
not been benchmarked against each other.
