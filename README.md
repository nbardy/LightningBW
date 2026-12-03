# LightningBW

**LightningBW** is a spiritual fork of [OpenBW](https://github.com/OpenBW/openbw), written in Rust and native WGSL (`wgpu`) to be as performant as possible for rapid StarCraft: Brood War game rollouts and reinforcement learning.

LightningBW provides **3 game clients**:
1. **`OpenBW++` (`crates/bw-sim`)** — **Exact fidelity** to OpenBW 1.16.1 for bit-exact accuracy with modest CPU speedups.
2. **`BW-NearExact` (`crates/bw-lite`)** — Calibrated unit-level GPU simulation trading small 1998 quirks (like the 2D `iscript` animation VM and serial linked lists) for **~50–75×+** throughput on a shared Apple M4 GPU by running simulation phases in parallel inside GPU registers and SRAM.
3. **`BW-Lightning` (`crates/bw-lightning`)** — Coarse-step, zero-barrier GPU engines (1 lane = 1 whole game) trading fine-grained mechanics for **~1,900×–5,000×** equivalent game-frames/s on a shared Apple M4 GPU.

All three share a data-driven 1.16.1 MPQ/CHK loader (`crates/bw-data`) and are converging on a unified RL observation/action ABI (`crates/bw-core`) so policies can train across fidelity tiers using an engine-ID token.

---

## Performance Summary (Apple M4, 10 CPU / 10 GPU cores)

> **Contention note:** Every GPU number below was measured on a **shared/contended M4 GPU** (`100%` device busy alongside two unrelated training jobs), and CPU multi-thread numbers ran on a shared machine. Clean exclusive-device sweeps will be higher. Equivalent game-frames/s (`equiv. gf/s`) for `BW-Lightning` scales coarse ticks (`dt = 24` macro, `dt = 4` micro) into represented BW frames.

| Client | Execution | Scenario | Measured Speed (Apple M4) | vs. C++ OpenBW Baseline | Accuracy & Scope |
|---|---|---|---|---|---|
| **C++ OpenBW** *(reference)* | 10 CPU threads | Full TvT / Wraith-Muta / MvZ | `81.7k` / `134k` / `99.6k` gf/s | `1.0×` | Bit-exact 1.16.1 melee reference |
| **`OpenBW++`** (`bw-sim`) | 10 CPU threads (Rust) | Full TvT / TvZ / MvZ (same cmds) | `1.20×` / `1.18×` / `1.13×` (`1.07–1.13×` 1C) | **1.1–1.2×** *(100% bit-exact)* | **100% bit-exact** to OpenBW (35/35 golden parity + **18/18 active `PvP`/`PvT`/`PvZ`** across **234,250** frames). Safe `CpuMem` (zero `unsafe`). |
| **`bw-env` / `bw-py`** | Multi-threaded Rust + PyO3 (`numpy`) | 4-game scripted Protoss (`frame_skip=8`) | **`42.8k`** gf/s *(through Python NumPy)* | Exact 1.16.1 RL env | Multi-threaded batched self-play env with 12-unit chunking, 2–6f FIFO latency, 3-race scripted bots, snapshots, CRN forks, `0/28,560 B` fog leak. |
| **`BW-NearExact`** (`bw-lite`) | Native WGSL GPU (1 simdgroup = 1 game, `640 B` SRAM) | 12 Wraith vs 12 Muta / 12 Marine vs 12 Zergling | **`9.49M`** / **`5.52M`** gf/s *(contended)* | **~71×** / **~55×** *(contended)* | Real `.dat`/iscript timings, verbatim damage arithmetic, Jacobi ground collision, glaive bounces, counter-based RNG. **20/20 runs 512/512 CPU/GPU bit-exact**. *(L1 GPU micro + L2 CPU econ; full-map 2D L3 next.)* |
| **`BW-Lightning-Micro`** (`bw-lightning`) | Native WGSL GPU (1 lane = 1 game, `0 B` SRAM, `dt=4`) | 12 Wraith vs 12 Muta / 12 Marine vs 12 Zergling | **`260M`** / **`61M`** equiv. gf/s *(contended)* | **1,940×** / **610×** *(contended)* | 2D individual unit combat with real `.dat` damage/armor/cooldowns/bounces; drops projectile flight, `iscript` locks, turning/accel, separation. **512/512 full-state CPU/GPU parity**. |
| **`BW-Lightning-Macro`** (`bw-lightning`) | Native WGSL GPU (1 lane = 1 game, `0 B` SRAM, `dt=24`) | Full TvT melee (65,536 games) | **`414M`** equiv. gf/s (`330M` at `K=8`) *(contended)* | **5,060×** *(contended)* | Terran economy, buildings, upgrades, expansions, 15-node map region graph, 4 squads/player, Lanchester combat. **512/512 full-state CPU/GPU parity**. *(No Zerg/Protoss, pixel micro, or fog yet.)* |

---

## How the 3 Clients Trade Accuracy for Speed

### 1. `OpenBW++` (`crates/bw-sim`) — Exact 1.16.1 Fidelity
- Clean-room `no_std` Rust port of OpenBW's melee engine (~36k lines) + byte-identical map region generation (`crates/bw-data/src/regions.rs`).
- Preserves exact 1.16.1 fixed-point math, `iscript.bin` animation VM, 1998 short/long pathfinding, sorted 2-axis `unit_finder`, and exact serial LCG RNG order.
- Beats C++ OpenBW on identical command streams via flat pointer-free memory layout, byte/halfword lane access, per-strip fog dirty tracking (97–98% sprite-skip hit rate), dormant neutral/idle unit ticking, hashed short-path node lookup, unit-finder reinsert hints, and cached sight-reveal tile lists.
- **Role:** Bit-exact ground-truth referee, replay verification, and exact RL training/evaluation mix.

### 2. `BW-NearExact` (`crates/bw-lite`) — Parallel Unit-Level GPU Physics
- Replaces OpenBW's 2D animation VM (~20% of CPU time) with pre-extracted attack timings (`t_dmg`, `t_lock`, `walk_speed`) directly from `iscript.bin`, keeps verbatim OpenBW damage arithmetic and `.dat` stats, and uses counter-based RNG + subgroup ballot masks + division-free lookup tables.
- Runs **1 game per 32-lane simdgroup** (`640 B` workgroup SRAM, 15 private state words/lane, 2 subgroup barriers/frame) so games stay completely on-chip without thrashing DRAM.
- **Role:** High-fidelity GPU tactical/micro simulation; foundation for the upcoming unified full-map 2D GPU engine.

### 3. `BW-Lightning` (`crates/bw-lightning`) — Maximum GPU Rollout Throughput
- Packs an entire game into **one GPU lane** (zero workgroup memory, zero barriers, zero integer divisions) and steps at coarser intervals (`dt = 4` for 2D micro, `dt = 24` for region-graph macro) across `32,768–65,536+` concurrent games.
- **Role:** Ultra-fast strategy/micro exploration and benchmark control.

---

## Unified RL State & GPU Observation Encoder (`crates/bw-core`)

To support end-to-end RL training across engines without lossy state translation, `crates/bw-core` defines:
- **Canonical 2D `WorldSlab`** (`48,128 B` 128-entity / `60,416 B` 256-entity buckets + overflow support, 32-bit map resource balances, 10×128² fog/creep/walk bitplanes) and an exact **`bw-sim → WorldSlab` projector** (preserving live/hidden units, cargo, attached turrets, and in-flight bullets).
- **Policy Observation & Action ABI** (`DenseObs` `47,504 B` and `CompactObs` `28,560 B` — dropping static terrain planes bound once per map and bit-packing visibility/exploration/creep; `192 B` 4-command `ActionPacket` with deterministic multi-page pagination for >256 visible entities).
- **Native WGSL GPU Observation Encoder** (`crates/bw-core/gpu/obs_encode.wgsl`, `2,564 B` SRAM): **43/43 byte-for-byte CPU/GPU parity**, **0/47,504 bytes leaked** under hidden-enemy fog mutations, and **`2,296 ns/decision`** (`28.05 GB/s` contended at batch 4,096 for `CompactObs`).

---

## Workspace Layout

| Crate | Purpose |
|---|---|
| `crates/bw-data` | StarCraft 1.16.1 MPQ (PKWARE implode), `.dat`, `iscript.bin`, tileset, CHK map, and byte-identical region-graph loader |
| `crates/bw-rows` | Shared `no_std` `Pod` table row structs |
| `crates/bw-sim` | **`OpenBW++`** — bit-exact 1.16.1 melee engine (CPU) |
| `crates/bw-lite` | **`BW-NearExact`** — calibrated GPU-native L1 combat (WGSL) + L2 economy |
| `crates/bw-lightning` | **`BW-Lightning`** — 1-lane-per-game Macro & Micro GPU engines (WGSL) |
| `crates/bw-core` | Canonical 2D `WorldSlab`, exact `bw-sim` projector, `DenseObs`/`CompactObs` ABI, and WGSL obs encoder |
| `crates/bw-env` | Multi-threaded exact batched RL environment (`ActionPacket` bridge, 12-unit selection chunking, 2–6f FIFO latency, 3-race scripted bots, snapshots & CRN forks) |
| `crates/bw-py` | PyO3 (`abi3-py3.12`) zero-copy NumPy Python bindings exposing `bw_py.BwBatchEnv` |
| `crates/bwctl` | CLI for parity checks (`parity-protoss`), benchmarks, calibration, `abi-bench`, and `gpu-probe` |

---

## Quick Start

### Prerequisites
- Rust toolchain (`cargo`) + a WebGPU/Metal/Vulkan GPU.
- **StarCraft: Brood War 1.16.1 game data** *(not included in this repository — Blizzard copyright)*:
  - Place `StarDat.mpq`, `BrooDat.mpq`, and `Patch_rt.mpq` in `data/bw/`.
  - Place `.scm`/`.scx` maps (e.g., `(2)Destination.scx`) in `data/maps/`.

### Build & Run
```bash
# Build CLI
cargo build --release -p bwctl

# 1. OpenBW++ (bit-exact CPU): micro & multi-thread exact benchmark
./target/release/bwctl micro --scenario wraith_muta --seed 1
./target/release/bwctl bench-exact --scenario wraith_muta --threads 10 --games 1000

# 2. BW-NearExact (native WGSL L1 GPU): parity + throughput
./target/release/bwctl lite-wgsl --scenario wraith_muta --batch 16384 --gpw 1 --reps 3
./target/release/bwctl lite-wgsl --scenario mvz --batch 16384 --gpw 1 --reps 3

# 3. BW-Lightning (native WGSL Macro & Micro GPU): 512/512 parity + throughput
./target/release/bwctl lightning-gpu --mode all

# 4. Unified RL ABI & GPU Observation Encoder (CPU/GPU parity + fog leak test + M4 timing)
./target/release/bwctl abi-bench --batch 1024,4096 --reps 20

# 5. Active Protoss Bit-Exact Parity (PvP / PvT / PvZ vs C++ OpenBW)
./target/release/bwctl parity-protoss --seeds 6

# 6. GPU Cache & Workgroup SRAM Occupancy Probe
./target/release/bwctl gpu-probe

# 7. Python 3.12 Zero-Copy RL Bindings (crates/bw-py)
uv run --with maturin maturin build --release -m crates/bw-py/Cargo.toml
```

---

## Architecture Docs & Benchmarks
- [docs/bw_env_report.md](docs/bw_env_report.md) — `bw-env` & `bw-py` zero-copy Python ABI, 3-race scripted bots, and 18/18 active Protoss parity (234,250 frame records)
- [docs/astra_architecture_review.md](docs/astra_architecture_review.md) — First-principles unified full-map 2D GPU engine specification & M4/H100/5090 roofline model
- [docs/exact_cpu_turbo_report.md](docs/exact_cpu_turbo_report.md) — `OpenBW++` vs. C++ OpenBW apples-to-apples cycle & multi-thread benchmarks
- [docs/wgsl_l1_v3_report.md](docs/wgsl_l1_v3_report.md) — `BW-NearExact` native WGSL v3 LUTs, audit fixes & corrected M4 `gpu-probe`
- [docs/bw_lightning_report.md](docs/bw_lightning_report.md) — `BW-Lightning` Macro & Micro throughput, parity & fidelity
- [docs/obs_encoder_turbo_report.md](docs/obs_encoder_turbo_report.md) — `bw-core` GPU observation encoder SRAM optimization & `CompactObs` A/B
