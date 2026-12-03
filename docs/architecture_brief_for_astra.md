# LightningBW (`bw_beast`) — Empirical Data & Architecture Brief for Astra (`gpt-6.2-astra`)

**Purpose:** Independent first-principles architectural review & redesign challenge. Do NOT rubber-stamp our current hypothesis. Inspect the codebase and empirical M4 silicon data below, challenge every assumption (including the Chief Scientist's 2 KB-SRAM unified engine proposal), and write a rigorous, concrete architectural verdict and design specification.

---

## 1. Project Goal & Non-Negotiable Requirements

We are building **LightningBW**, a high-throughput Brood War (StarCraft 1.16.1) simulation stack in Rust + native WGSL (`wgpu`) for RL training on Apple Silicon (M4, 10 CPU cores, 10 GPU cores, 24 GB unified memory) and later NVIDIA GPUs (Vulkan/CUDA).

**Core owner requirements:**
1. **Insane end-to-end rollout throughput** beating C++ OpenBW decisively across fidelity tiers.
2. **True end-to-end macro + micro overlap:** Real Brood War is NOT isolated macro + isolated 12v12 arenas. Policies must scout with one unit while macroing, split armies across ramps/expansions, execute drops and counter-attacks, form concaves, and retreat/kite *simultaneously on one continuous map*.
3. **Engine-fidelity mixing in RL:** We will train policies across exact + fast engines using an engine-ID token (so the fast GPU engine does NOT need 100% bit-exact 1998 quirks, but must share a clean observation/action representation and preserve real Brood War tactics, economy, timing, and map geometry).
4. **Zero-copy / clean state projection:** Ideally `OpenBW++` (exact) → GPU engine snapshot projection is 1-to-1 without inventing coordinates from coarse squad counts.

---

## 2. What Exists in the Repo Today (All Verified & Benchmarked on Apple M4)

All code lives in `/Users/nicholasbardy/git/bw_beast` (plus active polish branch in `/Users/nicholasbardy/git/_wt/bw-exact-turbo`).

### A. C++ OpenBW Baseline (`bench/bench.cpp`, `docs/baseline_openbw.md`)
- Apple M4 (10 CPU cores: 4P + 6E, 24 GB unified RAM), map `(2)Destination.scx`, 1.16.1 MPQs.
- **Full TvT (14,400 frames, scripted policy K=8)**: `16.7k fps` (1 core), **`81.7k agg fps` (10 threads)**.
- **Micro 12 Wraith vs 12 Muta**: `23.6k fps` (1 core), **`134k agg fps` (10 threads)**.
- **Micro 12 Marine vs 12 Zergling**: `18.6k fps` (1 core), **`99.6k agg fps` (10 threads)**.
- State size: **~686 KB/game** (`copy_state` reset = `0.063 ms`).
- Profile: `iscript` + sprites ~20%, pathfinding ~15–29%, collision + `unit_finder` ~12%, movement total ~37–48%.

### B. Tier 1 — `OpenBW++` (`crates/bw-sim`, ~36k lines `no_std` Rust, CPU Bit-Exact)
- **Bit-exact 1.16.1 full melee port** (`35/35` parity PASS: 64/64 `wraith_muta`, 64/64 `mvz`, 33/33 full 14,400-frame games across TvT/TvZ/ZvZ + passive Protoss; `spells_tech.rs` 2.6k lines ported).
- **Optimized CPU performance (`perf/bw-exact-turbo`, Pass 1 — beating C++ OpenBW on every scenario)**:
  - 1-core hardware cycles/frame (contention-immune): **1.19× TvT** (`62.7k` vs `74.5k` cycles), **1.21× TvZ**, **1.59× `wraith_muta`**, **1.71× `mvz`**.
  - 10-thread aggregate (interleaved medians under load): **115.2k TvT (`1.32×`)**, **94.9k TvZ (`1.56×`)**, **143.4k `wraith_muta` (`1.39×`)**, **272.6k `mvz` (`1.49×`)**.
  - Pass 2 + audit polish (safe `CpuMem` API, snapshot cache invalidation, apples-to-apples C++ command-replay mode, per-block fog tracking, idle neutral/building sleep) currently finishing in `/Users/nicholasbardy/git/_wt/bw-exact-turbo`.
- **Exact-on-GPU Verdict — DEAD ON M4**:
  - `rust-gpu` forced inlining exploded `bw-sim` to **13.8M SPIR-V instructions/function** (`docs/gpu_toolchain.md`).
  - Empirical silicon layout test (`spikes/rustgpu/bench_layout.sh`, n=4,096 games × 256 frames, ~80 live units):
    - Game-Major (`sim_idiom`): `7.81–8.01 ms/fr` GPU vs `7.81–9.70 ms/fr` 4 CPU threads (~0.6× of 10 CPU cores).
    - AoSoA-32 (`sim_aosoa`): `13.35–15.76 ms/fr` (**1.7–2.0× SLOWER** than Game-Major once free lists de-align within 10–30 frames).
  - Exact event-skipping ceiling on CPU: `~1.15–1.20×` (`docs/exact_skip_design.md`).

### C. Tier 2 — `BW-NearExact` (`crates/bw-lite`, Native WGSL L1 Micro + CPU L2 Econ)
- Real `.dat` + `iscript`-extracted tables (`t_dmg`, `t_lock`, `walk_speed`), verbatim `weapon_deal_damage` arithmetic, counter-based RNG, Jacobi ground separation, glaive bounces, retaliation.
- **Native WGSL L1 (`crates/bw-lite/gpu/lite_l1.wgsl`)**:
  - Execution model: **1 simdgroup (32 lanes) = 1 game** (1 lane = 1 unit slot), `subgroupBallot` masks, 2 subgroup barriers/frame, 15 private state words/lane, **640 B workgroup SRAM/game**, division-free heading, uniform LUTs (`flight_frames`, `stage_damage`), ground cell filter.
  - **20/20 parity runs 512/512 bit-exact PASS** (episode 0 full unit state hash + episode 0/1 in `k=8`, across default & varied `Theta`).
  - **Measured GPU throughput (ALL measured under 100% GPU contention with two 50%+50% training jobs; ~2–3× lower than exclusive)**:
    - Old `rust-gpu` `lite_l1.metal` (11.5 KB smem, 6,574-line monolith): `57.6k gf/s` (0.4× OpenBW).
    - Native WGSL v1 (520 B smem): `2.78–3.41M gf/s` (`21–25×` OpenBW).
    - Native WGSL v2 (`c7224ac`): `9.85M` `wraith_muta` (`73.5×`), `4.89M` `mvz`.
    - Native WGSL v3 (`2a5515d`, LUTs + audit fixes): **+17% `wraith_muta` (`k=0`) / +22% (`k=8`)**, **+15% `mvz`** (peak `9.49M` / `5.52M` contended inside A/B bursts).
- **L2 CPU economy** (`crates/bw-lite/src/econ.rs`, `bot.rs`): calibrated mining + Terran macro only; L3 full melee on GPU has NOT been built yet.

### D. Tier 3 — `BW-Lightning` (`crates/bw-lightning`, Native WGSL — 1 Lane = 1 Entire Game)
- Zero workgroup SRAM, zero barriers, zero divides; **512/512 full-state-word CPU/GPU bit-exact PASS** on every run.
- **`BW-Lightning-Macro`** (`gpu/macro.wgsl`, `dt = 24` frames/tick, 124 words = 496 B/lane, 15-node `(2)Destination.scx` region graph, Terran-only economy/buildings/4 squads/Lanchester combat):
  - **414M equiv. gf/s (`5,060×` OpenBW 81.7k)** contended (`k=0`, 65,536 games); **330M (`4,040×`)** at `k=8`.
  - Limitation: Terran-only, no pixel micro, no fog/spells/placement, 42% early eliminations vs 0% in exact TvT baseline.
- **`BW-Lightning-Micro`** (`gpu/micro.wgsl`, `dt = 4` frames/tick, 49 words = 196 B/lane + 196 B scratch, 12v12 2D `(x, y)` units, drops projectile flight/iscript lock/turning/separation/retaliation):
  - **`wraith_muta`**: **220–260M equiv. gf/s (`1,660–1,940×` OpenBW 134k)** contended (`k=0`); `68M` at `k=16`.
  - **`mvz`**: **56–61M equiv. gf/s (`420–450×` OpenBW 134k, ~600× of 99.6k)** contended (`k=0`); `20M` at `k=16`.
  - Uncalibrated fidelity vs exact `bw-sim` (64 seeds): 100% winner match; median TTK `-2%` (`wraith_muta`) / `-13%` (`mvz`); survivors `4.39 vs 5.89` and `7.73 vs 8.48`.

---

## 3. Measured Apple M4 GPU Hardware Characteristics (`docs/wgsl_l1_v3_report.md` & `gpt-6.2-sol` Audit)

- **Compute roof (`gpt-6.2-sol` audit)**: 10 cores × 4 SIMD issue slots/clock × ~1.578 GHz ≈ **63.12 G SIMD issue slots/s** (1280 ALUs, ~2.0T lane-ops/s). No hardware integer divider.
- **Corrected `bwctl gpu-probe` (fixed access trace on 256 B, varying untouched pad allocation, GPU timestamps, 32-thread workgroups)**:
  - Declared smem/wg: `512 B` (539–609 ns/wg) ≈ `1 KB` (543–608 ns) ≈ `2 KB` (331–435 ns) → **flat through 2 KB**; `4 KB` (532–694 ns, noisy); **`8 KB` (1,536–1,736 ns, ~2.5–3× drop)**; **`16 KB` (3,018–3,321 ns, ~5–6× drop)**; **`24 KB` (5,216–5,800 ns, ~9× drop)**.
  - Bank stride (4 KB): strides `1, 2, 4, 8, 16` flat (~680–990 ns); **stride 32 = 2,277–2,334 ns (~2.7× bank-conflict penalty)**.
  - Pointer chase (random 128 B lines, loaded Gloads/s): `4–64 KB` = `48–57 Gloads/s` (~60 ns); `256 KB` = `39.7 Gloads/s`; **`1 MB` = `6.7 Gloads/s` (big L2 cliff between 256 KB and 1 MB!)**; `2–4 MB` = `3.0–3.1 Gloads/s`; `8 MB` = `1.2 Gloads/s`; `16–64 MB` = `0.31–0.41 Gloads/s` (~40–50 GB/s contended; ~120 GB/s nominal unified DRAM).

---

## 4. The Chief Scientist's Current Proposal (CHALLENGE THIS RUTHLESSLY!)

We just considered collapsing the future roadmap to **2 engines total** instead of 3 incompatible worlds:
1. Keep **`OpenBW++`** (`crates/bw-sim`, pure Rust CPU) for 100% bit-exact 1.16.1.
2. Build **ONE Unified Full-Map 2D Native WGSL Engine (`LightningBW-GPU`)** replacing the split between `bw-lite` L3 and `bw-lightning`:
   - **Canonical 2D state**: `≤ 256` entity slots/game (workers, structures, minerals, army all have real `(x, y)` on the map), private fields in lane registers, public broadcast `256 × 8 B = 2,048 B` (**2 KB SRAM/game**, sitting right at M4's measured zero-penalty knee).
   - **Execution model proposed**: 128 threads (4 slot-classed simdgroups: structures, workers, army×2, 2 slots/lane) = 1 game, with wake-frame sleeping + adaptive per-unit `dt` (`NearExact` mode: `dt_combat=1, dt_peace=8` vs `Lightning-2D` mode: `dt_combat=4, dt_peace=24` via compile-time/runtime dial).

---

## 5. Questions Astra Must Answer (First Principles, Exact Math, No Hand-Waving)

Please inspect the relevant files in `/Users/nicholasbardy/git/bw_beast` (`crates/bw-lite/gpu/lite_l1.wgsl`, `crates/bw-lightning/gpu/{macro,micro}.wgsl`, `docs/bw_lite_design.md`, `docs/wgsl_l1_v3_report.md`, `docs/bw_lightning_report.md`) and answer rigorously:

1. **Critique the 2-Engine / Unified-2D Proposal:**
   - Is unifying `NearExact` and `Lightning` into ONE 2D representation with a precision dial genuinely optimal, OR does it compromise both ends (too slow to be Lightning, too cramped to be NearExact)?
   - Check the **256-entity cap** against real Brood War melee (remember a 128×128 map alone has ~100–150 neutral mineral patches/geysers! Should resources live outside the dynamic entity array as static map slots + mutable `remaining_minerals: u16`?).
   - Check the **2 KB SRAM / 128-thread workgroup** math on Apple M4 AND NVIDIA GPUs! Look at the empirical fact: `BW-Lightning-Micro` (`1 lane = 1 game`, 0 SRAM, 0 barriers) beat `BW-NearExact L1` (`32 lanes = 1 game`, 640 B SRAM, 2 barriers) by **~25×** (`260M` vs `9.5M`)! **Why?** How much of that 25× was `dt=4` (4×) + simpler physics (2–3×) vs `1 lane = 1 game` vs `workgroup = 1 game`?

2. **Compare ALL 4 Candidate GPU Execution Architectures for a Full-Map End-to-End 2D Brood War Engine** (prove with exact M4 issue-slot, register, SRAM, L2 [256 KB–1 MB], and DRAM [100 GB/s] arithmetic, INCLUDING **K-step RL boundary traffic + observation tensor generation**!):
   - **(A) 1 Workgroup (64–128 threads, 2–4 KB SRAM, slot-classed simdgroups) = 1 Game**
   - **(B) 1 Simdgroup (32 threads, 2 KB SRAM, multi-entity-per-lane) = 1 Game**
   - **(C) 1 Lane = 1 Full Game** (compact 2D entities in registers/L1/L2, zero barriers, `dt_combat ∈ {1,4}` + event-driven peace/macro)
   - **(D) Cross-Game Active-Unit Compaction / Multi-Kernel SoA Pipeline** (separate kernels for wake/macro, active-mover steering/collision, active-combat, obs emission — compacting ONLY awake units across all `B` games into dense warps!)
   - **(E) Something wholly better?** (e.g., **hybrid active-skirmish extraction**, **2-level hierarchical grid / spatial-hash**, **sparse event-driven PDES**, or **CPU-GPU split on unified memory** where CPU or GPU runs what each does best!)

3. **RL Loop & Representation Co-Design (Don't Optimize Sim in a Vacuum!):**
   - Factor in **actual RL stepping (`K=8` or `K=24` frames/decision)** + writing **entity tokens + spatial minimap + fog-of-war + action masks** into GPU tensors for an MLX / PyTorch / Burn learner on the SAME M4 unified memory (and on an H100/RTX 5090).
   - What is the **canonical shared state representation** so `OpenBW++` (`bw-sim`), the GPU engine, and BWAPI all emit identical tensors AND `OpenBW++` snapshots project 1-to-1 into GPU state with zero lossy guesswork?

4. **Concrete Winning Architecture & Phased Engineering Spec:**
   - Pick ONE winning architecture (with clear quantitative justification and kill criteria).
   - Specify exact struct layouts (bytes/unit, bytes/game, SRAM bytes/wg, DRAM bytes/K-step), thread/lane mapping, spatial index, pathing, economy, fog, and precision-dial modes.
   - Give the **exact predicted throughput (gf/s & × OpenBW) on M4 (exclusive) and RTX 5090/H100**, both sim-only and with `K=8` / `K=24` obs emission.
   - Lay out the crisp 3-sprint build order for our `claude -p` / `codex` builders.

Be brutally honest, mathematically rigorous, and concrete. Do not modify any source files.
