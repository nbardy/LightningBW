# GPU engine design: OpenBW on wgpu compute

Fixed by the owner: Rust OpenBW as wgpu compute over thousands of games. Refs: `bwgame.h`, `docs/openbw_study.md`.
Baseline: C++ OpenBW, 10-min TvT, 5.5k fps/core, est. 45–50k on 10 cores.

## 0. Why the GPU can win

The study assumed 0.2 divergence efficiency and one monolithic kernel. Three facts change the picture.

1. **Batched games are near-copies.** They share a scenario and differ only in seed and actions. Slot *k* holds the
   same unit type, owner and list position in almost every game. If lanes are games and the layout interleaves
   games, the lanes read *the same field of the same slot* in one instruction. Loads coalesce and branches mostly
   agree.
2. **Games never interact.** One dispatch can run all K=8 frames of a policy step with no global barrier.
3. **Dynamic Caching (M3/M4)** allocates registers by actual use. Rarely taken branches that need many registers
   therefore cost less occupancy than on M1/M2. How much less is unmeasured.

M4 facts: 1280 lanes (10 cores × 4 SIMD × 32) at ~1.5 GHz ≈ 1.9 T lane-instr/s (int mul ~1/4 rate); 32 KB
threadgroup memory; DRAM ~120 GB/s shared with CPU and trainer, so a **60 GB/s** budget; ~500 cycles per dependent
load; ~24 resident simdgroups/core at low register use (M1-era figure, *verify on M4*).

## 1. Execution model

| model | exactness | verdict |
|---|---|---|
| **Lane-per-game**: serial frame loop per invocation, in OpenBW unit order | Exact by construction: same Gauss–Seidel order, one LCG per lane. Divergence stays low when slots align. No sync for K frames. | **core simulation** |
| Workgroup-per-game: units across lanes, barriers between phases | Breaks. Unit *k+1* sees unit *k*'s finder reinsert, damage and RNG draws inside the same pass. Also, 24–200 units do not fill the lanes well. | rejected for exact mode |
| Phase-kernel pipeline: one dispatch per subsystem over games×units, sorted | Exact only for passes that commute. Each pass costs a global drain plus a tail set by the slowest game. | commuting or pure work only |

Model per subsystem:

| subsystem | model |
|---|---|
| Movement, flingy, repulse, unit finder, collision, `update_unit` (orders, iscript, weapons, damage), bullets | lane-per-game |
| Vision (`reveal_sight_at` is an OR that nothing reads during the movement pass) | in-lane. It commutes, so it can become a phase kernel if the profile shows it above 10%. |
| 100-frame fog reset | in-lane memset |
| Pathfinding (M2+) | **yield-on-path** phase kernel (§4) |
| Observations | games×units phase kernel that reads the simulation state in place |

**Controlling divergence.** Exact mode cannot reorder units, so the batcher groups *games*: a simdgroup tile's 32
games start episodes in the same frame window, and finished lanes re-seed at the tile boundary. This costs nothing,
since no state moves; permuting lanes would break coalescing. In-kernel, the iscript `wait>0` early-out and the
1-in-8 order timer (7758) keep most lanes on one cheap branch.

**Kernel shape.** One source, two builds: *fused* (one dispatch runs K frames) and *fissioned* (three dispatches per
frame at OpenBW's pass boundaries: movement, `update_unit`, bullets), which pays 24 drains per step for a smaller
register and I-cache footprint. I-cache thrash (~100–200 KB of code) is the least predictable risk; M1 keeps the
faster build.

**Throughput model for M1 (§6); week 1 measures every input.** `I_cpu` ≈ 8k OpenBW instructions per active
unit-frame (from 6k fps at ~200 objects). `I_gpu = 0.6·I_cpu` (no pointers or allocator, plus packing), so 24 units
plus bullets ≈ **130k lane-instr per game-frame**. η_div ≈ 0.25, counting lanes idle on dead slots. η_lat = fill ×
latency hiding: 0.2 at batch 1k (32 simdgroups for 40 SIMDs), 0.45 at 4k, 0.6 at 16k. Traffic ≈ 10 KB per
game-frame (6 KB hot fields ×1.5 for partial lines).

Predicted rate = 1.9T × 0.25 × η_lat / 130k, capped by bandwidth at 60 GB/s ÷ 10 KB = 6M:

| batch | game-frames/s | fps per game | what bounds it |
|---|---|---|---|
| 1,024 | **0.7M** | 710 | latency: too few simdgroups |
| 4,096 | **1.6M** | 390 | latency and divergence |
| 16,384 | **2.2M** | 135 | divergence (22 GB/s, under the bandwidth cap) |

Uncertainty ×/÷3 (`I_gpu`, I-cache). CPU on this scenario: ~30k fps/P-core, ~180k on 10 cores, so **~9× at batch
4096**.

Full TvT (M3: η_div ≈ 0.2, 0.66M instr/frame, batch 8k) predicts ~0.25M game-frames/s, **5× the CPU baseline**.
Dispatch overhead is under 2%; command buffers stay under 100 ms (Metal watchdog).

## 2. Data layout

- **Tile-interleaved SoA (AoSoA-32).** A word's address is `((tile·CAP + slot)·WORDS + w)·32 + lane`, with
  `tile = g/32`. An aligned access touches one 128 B line per simdgroup. A divergent access touches at most 32
  lines, no worse than a game-major layout.
- **u32 words packed by hand, grouped by access.** Each unit has a hot group of about 128 B (position, velocity,
  heading, hp/shield, order, timers, sprite, image head) and a cold group. iscript is a read-only `u32` buffer,
  decoded with shift and mask.
- **Linked lists become `u16` `next[]`/`prev[]` arrays plus a head word.** Free lists keep OpenBW's
  insert-at-position-1 rule, so unit indices and finder tie-breaks match.
  - Fast path: when nothing is produced, `visible_units` only shrinks. All games then walk one shared canonical
    order array with an alive mask.
  - Otherwise each lane follows its own `next[]`. A per-tile bit, set at the boundary, says which case applies.
- **Shared buffers.** Dat tables, iscript and the region graph are shared per map or globally. The mutable
  `region::pathfinder_flag`/`pathfinder_node` move into per-game scratch.
- **Caps are compile-time constants per scenario family.** Exceeding one raises `CapExceeded{kind}`: the game is
  flagged and truncated, never silently diverged. **Units 256 does not fit melee:** 100–150 neutrals (minerals,
  geysers, critters) plus ~200 player objects by mid-game. Use **units 384, sprites 1024, images 2048, bullets 100,
  orders 512, paths 256**. Unit IDs (index + generation) stay valid; only cap-exceeding games (late zerg) break.

| bytes per game | M1 (24 flyers, 64² map) | RL melee (128² map) |
|---|---|---|
| units (128 B hot + 384 B cold) | 16 KB | 192 KB |
| sprites and images (32 B each) | 8 KB | 96 KB |
| bullets, orders, paths | 7 KB | 55 KB |
| unit finder, 2 axes × 2·CAP × 4 B | 0.5 KB | 6 KB |
| tile vision, creep, repulse field | 18 KB | 70 KB |
| players and region scratch | 2 KB | 30 KB |
| **total** | **~50 KB, so 16k games fit in 0.8 GB** | **~450 KB, so ~9k games fit in 4 GB** |

Clone = strided in-tile copy, ~10 µs (cheap MCTS forks).

## 3. RNG

In lane-per-game, the LCG (`s·22695477+1`) stays in a register for the whole dispatch. Every call site keeps its
original order, including the sound calls that consume RNG (14876). `random_counts[src]` exists only under a `trace`
feature, so that the first divergence names the subsystem that caused it.

Any later parallel pass must be **RNG-free** (vision, fog, observations) or **count-then-jump**: a pre-pass counts
each unit's draws, a prefix sum gives offsets, and each unit jumps to `s_n = aⁿs + c(aⁿ−1)/(a−1)` in O(log n) by
composing affine maps mod 2³². That works only when counts are known in advance (iscript `waitrand`), not for
movement or collision. A non-exact fast mode would hash `(seed, frame, unit, site)`; not planned.

## 4. Hard parts

**Unit finder.** OpenBW's sorted edge arrays are ported exactly, because scan order breaks target ties. Insertion
is a shift within the lane. Nested searches (depth ≤4, using `unit_finder_visited`) run on an explicit 4-entry
stack, since the GPU has no recursion. If profiling shows the finder is hot, a tile's finder arrays fit in
threadgroup memory: 32 × 768 B = 24 KB.

**iscript.** Each image holds `pc`, `wait`, `ret_pc` and flags. Most images take the fast path:
`if wait>0 {wait-=1; continue}`. Otherwise a 61-case `match` reads from the bytecode buffer. Opcodes with side
effects (attack, damage, overlays, `playsnd*` drawing RNG) call shared functions. Only the scenario's opcodes are
implemented. Any other opcode sets `ErrorFlag::Opcode(op)` and halts the lane. There is no fallback.

**Orders.** `order: u8` dispatches through one exhaustive `match`, with one handler per order. Only the orders the
scenario reaches are ported, and the rest map to `ErrorFlag::Order`. The 1-in-8 `order_process_timer` gate is kept
exactly, because it is the cheapest divergence reducer there is.

**Pathfinding (M2+).** Ground units always path, even on open ground (10890); in-lane A* would stall 31 lanes.
**Yield-on-path:** the movement pass saves `(resume_unit, request)` and exits, a path kernel serves all requests
(one lane each, sorted by source region), and the pass resumes. Exact, because `pathfinder_find` is pure given the
map and the frozen lane. At most 2 rounds per frame; leftovers run in-lane. Hypothesis to test: if long A* depends
only on (src region, dst region), a ~2 MB all-pairs table built at map load replaces it.

## 5. Shader toolchain

| option | for | against |
|---|---|---|
| hand-written WGSL | robust and first-class in wgpu | no u8/u16/i64, no recursion, weak modules, and the CPU debug copy is a second codebase |
| **rust-gpu** | one `no_std` crate builds for the CPU (lldb, tests, fallback) and for SPIR-V | pinned nightly toolchain, and naga's SPIR-V frontend struggles with rustc-shaped control flow |
| Slang | rich language, also has a C++/CPU target | its README calls the WGSL and Metal targets *experimental*, and it is not Rust |

**Recommendation: rust-gpu.** Decisive: any GPU lane replays on the CPU from its exact buffer bytes (same code, same
interleaved buffers), so a lane diverging from the oracle at frame 3412 is dumped and stepped under lldb.

**Status, December 2026 (unverified):** a quick search did not confirm current rust-gpu/cargo-gpu releases or
Metal results; wgpu 29.x on Metal is solid. Routes: **(a)** SPIR-V → naga → MSL (default, risky); **(b)** SPIR-V →
SPIRV-Cross (mature, MoltenVK's) → MSL → wgpu experimental shader passthrough (check the feature name in the pinned
wgpu). **Gate, days 1–2:** iscript + flingy run bit-identical to the CPU build on the M4 via (a) or (b). If both
fail, keep the Rust CPU core as reference and hand-port kernels to WGSL in the same structure.

Core rules: no recursion, `dyn`, allocation or hot-path panics (`get_unchecked`, checked under `debug_assertions`
on the CPU); `wrapping_*` arithmetic, arithmetic signed `>>`, truncating division; i64 only at audited int32-overflow
sites.

## 6. Milestones

### M1: air skirmish, bit-exact, measured (about 1 week)

**Scenario.** 12 Wraiths vs 12 Mutalisks on a flat 64² map, both sides ordered to attack-move at frame 0. An
episode ends when one side is dead or at frame 2000, and each lane has its own seed.

**Why air.** OpenBW ground units always run the pathfinder and the ground-collision FSM (`UM_CheckIllegal`,
`FixCollision`, `TerrainSlide`), about 2.5k lines. Flyers use `create_single_step_path` instead. The scenario still
exercises two bullet behaviors (missile, and glave bounce through the finder), repulse, regen, shields and armor.

**Subsystems:** dat/iscript loading (CPU); object create/destroy in free-list order; flingy, air movement states,
repulse; unit finder; iscript; orders AttackMove, AttackUnit, Guard, Nothing, Die, plus acquisition; weapons,
bullets, damage; `update_unit_values`; vision; attack-move and stop actions.

**Done when:**

1. The C++ oracle trace and the GPU trace match on every frame (LCG state, per-unit hash, bullets) over 10k
   episodes.
2. `agent-build --gpu` reports game-frames/s at batch 1k, 4k and 16k for both the fused and fissioned builds,
   against OpenBW on 1 and 10 cores.
3. The measured η_div, occupancy and `I_cpu` score the §1 model.

### M2: ground and pathing

Marines and Medics vs Zerglings on a ladder map. This adds the pathfinder, ground collision, yield-on-path, melee
and the non-canonical list path. Same exactness bar as M1.

### M3: full melee

Economy, buildings, production, larva, creep, triggers, caps 384/1024/2048 and the observation kernel. It must be
bit-exact on at least 200 replays plus fuzzing, and reach at least 5× the 10-core CPU at batch 8k.
