# LightningBW architecture review

**Keep two production engines. Build the GPU engine around a full-map, per-entity state and a fused workgroup-per-game kernel. Make 128 and 256 entities dispatch sizes. Give larger games a correct, slower path from day one.** Keep `bw-sim` as the exact CPU engine and fidelity oracle. Keep the existing Lightning kernels as benchmark controls. Their published throughput does not describe the environment the owner wants to train on.

Three findings drive that decision.

- **The 256-object cap already fails on the project’s own recordings.** I counted visible plus hidden live units in all 33 C++ golden traces. Seven recordings exceed 256. Destination has 138 map resources, and the map collection reaches 160. Moving resources out of the dynamic array buys more than any packing trick in the proposal. [Golden record definition](/Users/nicholasbardy/git/bw_beast/bench/bench.cpp:297) · [Map resource definition](/Users/nicholasbardy/git/bw_beast/crates/bw-data/src/chk.rs:166)
- **The published `K=8` macro benchmark advances 192 BW frames per call.** Micro `K=16` advances 64. Both persist state and execute built-in behavior. Neither produces the proposed policy observations. Those measurements cannot establish throughput at 8 or 24 real frames per learned decision. [Macro shader](/Users/nicholasbardy/git/bw_beast/crates/bw-lightning/gpu/macro.wgsl:4) · [Micro shader](/Users/nicholasbardy/git/bw_beast/crates/bw-lightning/gpu/micro.wgsl:6) · [Host frame accounting](/Users/nicholasbardy/git/bw_beast/crates/bwctl/src/lightning.rs:136)
- **My exclusive-M4 planning prediction is 4.51M game-frames/s at `K=8`, or 55× the 81.7k OpenBW TvT reference**, for the fast mode, one observed player, a specified 128-dynamic-entity workload, and fully emitted observations. At `K=24` it is 8.99M, or 110×. Inference and training cost extra. These are falsifiable design estimates. There is no exclusive measurement of this engine on any of the three devices.

## 1. What to unify, and what the existing measurements prove

### One world model earns its cost

A scout seeing a dropship can change production before the drop lands. A worker leaving a patch can open a choke. A transport can remove units from ground occupancy, carry them beyond a region edge, then unload them into a second fight while the first continues. Each example requires one clock, real positions, shared terrain, targetable workers, and player-specific information. Coupling the current macro and micro kernels would require inventing state at exactly those transitions.

The macro shader keeps four squads per player. Its host graph is constructed from mineral-cluster centers, mains, a center point, and relative walking distances. It has no representation for the order of units through a ramp. Its 42% elimination rate on the reported 512 bench TvTs is a warning about what a policy could learn. The exact comparison covered only three seeds, so it does not establish the population error to a percentage point. The idle-opponent economy comparison is independently damaging: at nine minutes the fast player has 566 banked minerals versus 1,287 exact and 77 marines versus 60. I would retire this representation from full-game policy training. [Graph construction](/Users/nicholasbardy/git/bw_beast/crates/bwctl/src/lightning.rs:243) · [Lightning fidelity report](/Users/nicholasbardy/git/bw_beast/docs/bw_lightning_report.md)

Unify entity identity, coordinates, orders, command timing, targeting, economy, fog and terminal semantics. Compile separate fine and fast stepping kernels against that contract. A runtime switch inside every movement or attack path would preserve the cost of both paths in the compiler’s register and control-flow decisions. A fidelity mode should change the integrator and permissible event horizon. It should never remove the worker, dropship or second battle that makes an action meaningful.

Keep the CPU oracle. The turbo branch reports 35/35 parity cases and 115.2k aggregate TvT frames/s. Its report also says the Rust full-game benchmark replayed commands while C++ ran the scripted policy. The cycle counts can still move with memory contention. The exact GPU experiment exposed a real compiler failure mode and poor layout behavior on M4, but the layout spike was a proxy kernel. The engineering verdict is to spend the exact-engine budget on CPU coverage and oracle instrumentation. Passing the existing recordings is a strong regression result with a specific coverage boundary. [CPU turbo report](/Users/nicholasbardy/git/_wt/bw-exact-turbo/docs/exact_cpu_turbo_report.md) · [GPU toolchain report](/Users/nicholasbardy/git/bw_beast/docs/gpu_toolchain.md:122) · [Layout experiment](/Users/nicholasbardy/git/bw_beast/docs/gpu_layout_experiment.md)

### The cap fails before speculative late game

I ran the existing `bwctl maps` reader and decoded the 12-word `BWT1` records directly. The record count below includes frame-zero samples. “Visible” here is OpenBW’s internal unit list, which is different from visibility to a policy.

| Direct check | Result |
|---|---:|
| Destination dimensions | 96 × 128 build tiles |
| Destination map resources | 128 mineral fields + 10 geysers |
| Resource counts across the 15 checked-in maps | 96–160 |
| Golden full-game recordings / frame records | 33 / 442,273 |
| Live objects, median / p90 / p99 / maximum | 202 / 229 / 258 / 271 |
| Records above 256 | 5,649, or 1.277% |
| Recordings above 256 | 7 of 33 |

These are mostly scripted, relatively small games. Even after removing resources, two players with 80 workers and 80 combat units each require 320 mobile slots before buildings, ammunition, transports or production intermediates. Population supply is a poor proxy for allocated objects. The current Rust exact layout itself caps units at 384, while the OpenBW identity scheme spans 1,700 slots. Both limits belong in coverage reporting. [Exact layout](/Users/nicholasbardy/git/bw_beast/crates/bw-sim/src/layout.rs:21) · [Identity conversion](/Users/nicholasbardy/git/bw_beast/crates/bw-sim/src/ids.rs) · [Golden traces](/Users/nicholasbardy/git/bw_beast/data/parity)

Move resource **geometry** into the shared map. Keep mutable resource identity, amount, availability, refinery attachment and gathering queue per game. The exact field is `i32`, and the map reader accepts a 32-bit quantity. A `u16` saves only 276 bytes across Destination’s 138 amounts and introduces a range check or an import failure. Use 32 bits. Depleted minerals must cease blocking movement. An empty geyser and a depleted mineral field have different behavior. Keep moving critters and destructible blockers in the dynamic or mutable-obstacle representation. [Resource fields](/Users/nicholasbardy/git/bw_beast/crates/bw-sim/src/layout.rs:311) · [Worker and depletion logic](/Users/nicholasbardy/git/bw_beast/crates/bw-sim/src/orders_worker.rs:170)

### What made micro 25× faster?

| Cross-report comparison | Wraith/Muta | Marine/Zergling |
|---|---:|---:|
| Lightning peak / L1 v3 peak, equivalent frames | 260 / 9.49 = **27.40×** | 60.6 / 5.52 = **10.98×** |
| Lightning ticks/s after dividing by four | 65.0M | 15.15M |
| Remaining ratio, Lightning ticks / L1 frames | **6.85×** | **2.74×** |

The factor of four is an exact **unit conversion**. Even that does not establish that changing only `dt` would yield a 4× wall-clock gain on identical trajectories. The remaining factors combine simpler physics, different targeting and neighbor scans, game lifetimes, mapping, barriers, private array indexing and different contention. There is no empirical decomposition into “2–3× physics” and a residual topology gain. The difference between air and ground is large enough to make such an attribution especially risky. [Lightning throughput and ablations](/Users/nicholasbardy/git/bw_beast/docs/bw_lightning_report.md) · [L1 v3 interleaved results](/Users/nicholasbardy/git/bw_beast/docs/wgsl_l1_v3_report.md)

The code explains why the comparison is confounded. Lightning fits 24 units into 48 words plus a tick, with two team templates, a single live mask and direct damage accumulation. It drops projectile flight, turn and acceleration dynamics, attack locks, separation and retaliation. L1 maintains pending hits, heading, velocity-related state, five shared words per lane, two steady-state subgroup barriers and a ground-cell filter. The v3 parity hash covers alive, position, HP and shields. It does not hash every timer, pending hit or target. Lightning’s all-word equality is against its own small CPU model. The L1 report’s parity and the separate fidelity report’s unresolved Wraith/Muta survivor-HP gap can both be true. [Micro tick](/Users/nicholasbardy/git/bw_beast/crates/bw-lightning/gpu/micro.wgsl) · [L1 live-state declarations](/Users/nicholasbardy/git/bw_beast/crates/bw-lite/gpu/lite_l1.wgsl:137) · [L1 hash and step](/Users/nicholasbardy/git/bw_beast/crates/bw-lite/gpu/lite_l1.wgsl:990) · [Fidelity findings](/Users/nicholasbardy/git/bw_beast/docs/bw_lite_status.md)

The decisive ablation is small enough to build. Run the **same** compact 24-unit transition with a lane/game and a subgroup/game, first at the same `dt`, then at `dt=1,4`. Add flight and locks as a separate factor. Use fixed-length windows from identical states, identical action sequences and outputs, an exclusive GPU, and alternating run order. Count executed ticks, live-unit updates and candidate pairs as well as frames. The existing results justify retaining lane/game for tiny fixed arenas. They do not justify placing a full melee game in one lane.

## 2. Execution architectures and hardware limits

### Hardware arithmetic

All bandwidths below use decimal GB/s. State and cache sizes use binary KiB and MiB. A warp issue is one instruction presented to a group of 32 lanes. Issuing a predicated instruction with one useful lane still consumes an issue opportunity. Tensor FLOPS have no place in the simulator roof.

| Quantity | Apple M4, 10 GPU cores | H100 SXM, 80 GB | RTX 5090, reference boost |
|---|---:|---:|---:|
| Clock used in model | 1.578 GHz, brief’s audit estimate | 1.980 GHz | 2.407 GHz |
| Four-issue arithmetic ceiling | `10×4×1.578` = **63.12 G** group issues/s | `132×4×1.980` = **1,045.44 G** | `170×4×2.407` = **1,636.76 G** |
| 32 lanes per issue | **2.01984 T** lane slots/s | **33.45408 T** | **52.37632 T** |
| Example 64-result/SM/clock instruction | M4 opcode rate unverified | **16.72704 T** lane results/s | **26.18816 T** |
| Nominal DRAM | **120 GB/s** | **3,350 GB/s** | **1,792 GB/s** |
| Whole-device cache evidence | Repeatable dependent-load cliff between **256 KiB and 1 MiB** | **50 MiB L2** | **96 MiB L2** |
| Registers and residency | Physical register file and resident-group limit unverified here | 65,536 × 32-bit registers/SM, 64 warps/SM | 65,536 × 32-bit registers/SM, 48 warps/SM |
| Shared memory used for occupancy budgeting | Measure with actual kernel | Up to **228 KiB/SM** | Budget **100 KiB usable/SM**, 99 KiB/block, within 128 KiB combined L1/shared |

The H100 clock is a documented DGX operating point. The RTX figure uses the white paper’s 2,407 MHz. Both depend on board power and sustained clock. NVIDIA’s instruction table distinguishes ordinary add, multiply-add, shifts, population count, shuffle and vote. Even identical WGSL source can produce a different instruction mix on each backend. The M4 issue model comes from the brief. Apple publishes the memory bandwidth. [Apple M4 specifications](https://support.apple.com/en-us/121555) · [H100 specifications](https://www.nvidia.com/en-us/data-center/h100/) · [Hopper organization](https://developer.nvidia.com/blog/nvidia-hopper-architecture-in-depth/) · [H100 clock](https://docs.nvidia.com/nim/benchmarking/llm/1.0.0/performance) · [RTX Blackwell white paper](https://images.nvidia.com/aem-dam/Solutions/geforce/blackwell/nvidia-rtx-blackwell-gpu-architecture.pdf) · [CUDA instruction throughput](https://docs.nvidia.com/cuda/cuda-c-best-practices-guide/) · [CUDA capacity tables](https://docs.nvidia.com/cuda/cuda-programming-guide/05-appendices/compute-capabilities.html)

At **100 GB/s** on M4, 100× full TvT, or 8.17M gf/s, permits **12,240 DRAM bytes/frame**. At 2,000× it permits **612 bytes/frame**. The corresponding issue budgets are **7,726** and **386** SIMD issues/frame at peak, before idle lanes, barriers or latency. An eight-frame decision at 2,000× gets **4,896 bytes for the entire decision**. The proposed entity tensor alone is 12,288 bytes for one player. That target is incompatible with dense, DRAM-materialized `K=8` observations even with free simulation.

### SRAM, registers and cache

**The 2 KiB claim accounts for exactly two published words per entity.** At 256 entities, adding a 256-entry `u32` cell-head table and one `u32` next link per entity makes **4,096 B**. A second public position plane adds another 1,024 B. The existing M4 probe has 32 threads, a fixed 256-byte trace, unused padding and many barriers. Its best-time ranges are 331–435 ns/group at 2 KiB, 532–694 at 4 KiB, 1,536–1,736 at 8 KiB and 3,018–3,321 at 16 KiB. These are throughput-normalized times for the probe. They give neither the latency of a barrier nor the occupancy of a 128-thread melee shader. Stride 32 was particularly bad. Use lane-contiguous word planes and test the actual gather trace. [Probe implementation](/Users/nicholasbardy/git/bw_beast/crates/bwctl/src/gpu_probe.rs:27) · [M4 measurements](/Users/nicholasbardy/git/bw_beast/docs/wgsl_l1_v3_report.md)

On NVIDIA, a 128-thread group with 64 registers/thread requires 8,192 registers. Ignoring allocation rounding and reserved shared bytes, both GPUs can fit at most **8 such groups or 32 warps/SM** from registers. At 96 registers/thread the limit becomes **5 groups or 20 warps**. At 4 KiB/group the raw shared-memory limits are 57 groups on H100 and 25 on 5090, much looser. For a 32-thread group with 2 KiB and 64 registers/thread the raw register limit is 32 groups. Resident-block limits also matter when launching one-warp blocks, particularly on the 5090. Packing independent subgroups into one block changes this calculation and the shared allocation per block. Shader source word counts cannot establish physical occupancy. [Hopper tuning guide](https://docs.nvidia.com/cuda/hopper-tuning-guide/index.html) · [CUDA capacity tables](https://docs.nvidia.com/cuda/cuda-programming-guide/05-appendices/compute-capabilities.html)

The M4 pointer chase reads **one 4-byte word** at a time from a randomized ring with **128-byte spacing**. Its 39.7 to 6.7 Gloads/s decline from 256 KiB to 1 MiB is **5.93×**. At 16–64 MiB, 0.31–0.41 Gloads/s is **1.24–1.64 GB/s of useful words**, or **39.68–52.48 GB/s of line-equivalent traffic** if every request fetches a fresh 128-byte line. That distinction matters for a spatial hash. The probe neither identifies which cache level caused the cliff nor measures sequential bandwidth. For the 48,128-byte game allocation specified below, 256 KiB and 1 MiB hold only **5 and 21** whole games. H100 and 5090 L2 hold at most **1,089 and 2,091** respectively, before map tables, observations and other clients. A batch of 4,096 games occupies **188 MiB** for that state alone. There is no all-batch L2-residency argument on any target. [Pointer-chase trace and accounting](/Users/nicholasbardy/git/bw_beast/crates/bwctl/src/gpu_probe.rs:108)

### A through E on the same workload

Use 128 dynamic entities for the worked example. One 96-byte row contains 24 source words. Only eight words are always hot. Consider 64 active movers or fighters and 64 quieter objects. An ideal pass over all entities takes four 32-lane instructions per elementary operation. Changing from four subgroups with one slot/lane to one subgroup with four slots/lane does **not** remove those four instructions. It exchanges parallelism, communication and register lifetime.

| Candidate | Quantitative consequence | Verdict |
|---|---|---|
| **A. 64–128 threads/game** | At 128 threads and 128 entities, one row/lane, 24 source words if the full row stays live, and 2,048 B for public data plus hash. At 256 entities, two rows/lane, up to 48 row words before temporaries, and 4,096 B. A 64-thread variant doubles rows/lane again. Cross-subgroup phases require uniform barriers. | **Build first.** It preserves K-frame reuse and gives a single owner to all interactions in one game. Use the 64-thread variant only if measured allocation and wall time favor it. |
| **B. 32 threads/game** | Four rows/lane at 128 entities, eight at 256. Keeping just the eight hot words costs 32 or 64 words/lane. Keeping complete rows costs 96 or 192 before scratch. A pass requiring 200 instructions per group of 32 costs 800 issues/game at 128 entities under either A or B. B serializes the four batches but can use cheaper subgroup communication. | Strong candidate for small populations and single-front micro. Benchmark against A at 32, 64 and 128 live entities. Full-map B increasingly exchanges barriers for spills or storage reloads. |
| **C. One lane/game** | At 128 entities, just the hot state is **1,024 words/lane**. Whole rows require **3,072**, versus NVIDIA’s architectural maximum of 255 registers/thread. One warp spans **384 KiB** of row state, before fog or events. Full-row spill read/write each frame costs **24,576 B/game-frame**. At 100 GB/s that alone caps throughput at **4.07M gf/s**. | Keep for compact arenas. Streaming or event-driven C can touch less, but then its success depends on the active working set and gather locality. A full-game register-resident C is physically infeasible. |
| **D. Cross-game active-unit compaction** | Example fine frame: scan 128 four-byte flags, write one four-byte index per active entity, read it in two kernels, and read/write 32 hot bytes in each. `512 + 64×(4+8+2×64)` = **9,472 B/frame** before queue scans, neighbors, damage or fog. At eight active entities the same bill is only **1,632 B**. | Worth testing on sparse batches and NVIDIA. Dense warps help only if the saved issues exceed compaction, communication and cache misses. Compact by game and cell within phase. Global compaction by unit type alone scatters neighbors. |
| **E. Extract active skirmishes or split CPU/GPU within a game** | Extracting and committing 64 complete rows costs **12,288 B/extraction** before halos. At one extraction every four frames that is **3,072 B/frame**, even when each unit belongs to just one island. A drop, splash, sight change or long-range shot can couple islands. A CPU/GPU split adds at least one producer/consumer dependency per exchange even on unified memory. | Use conservative local wakes **inside A**. Defer island extraction until measured interaction components stay independent over several decisions. Run whole exact games on CPU and whole approximate games on GPU. |

For scale, applying the **same** single-player encoder and action ledger from section 3 gives the following conditional 100 GB/s bandwidth ceilings. A/B assume successful K-frame retention. C is the full-row-spill case. D is the two-pass, 64-active fine-frame example and already omits several costs. These are comparisons of explicit memory traces, not measured rankings.

| Traffic case | Bytes/game at `K=8` | Memory ceiling | Bytes/game at `K=24` | Memory ceiling |
|---|---:|---:|---:|---:|
| A/B retained state and modeled auxiliary traffic | 141,904 | 5.64M gf/s | 191,056 | 12.56M gf/s |
| C spilling full rows every frame | 288,336 | 2.77M | 681,552 | 3.52M |
| D with 64 active every frame | 167,504 | 4.78M | 319,056 | 7.52M |

There is a real circumstance in which D wins: quiet games with a few active units spread across many partly occupied warps, especially when `K` is short and the state has to be materialized anyway. The exact CPU profile supplies a caution. Countdown-only work accounted for 75–78% of unit-frame count but only 11–15% of time. Count **instructions and bytes saved**, weighted by wall time. Sleeping a neutral is a much smaller prize than making a moving dragoon cheaper. [Exact skip profile](/Users/nicholasbardy/git/bw_beast/docs/exact_skip_design.md)

## 3. State, observations and the actual RL loop

### Three contracts with different guarantees

1. **Exact checkpoint.** Preserve the original `bw-sim` word image, map/data identity, frame, RNG and required restoration metadata. It owns exact restart. The fast transition discards distinctions such as image-script state, so its state alone cannot reconstruct every exact future. Two exact snapshots with identical public positions and HP can have different pending shots.
2. **Simulation projection.** Give each supported dynamic object and resource a stable identity. Import exact fixed-point positions, velocity, heading, health, shields, energy, orders, targets, cooldowns, garrison/cargo relationships, queues, resources, fog, status effects and active projectiles. Build an identity map first, then resolve references. Record source slot and generation, distinguish episode lifetimes, and preserve pending damage and attack locks. Unsupported active state returns a typed projection failure with the offending object and field. Route that episode to the exact pool. The existing injection code’s lost in-flight bullets show why this matters even over 24 frames. [Exact movement, unit and bullet fields](/Users/nicholasbardy/git/bw_beast/crates/bw-sim/src/layout.rs:137) · [Identity encoding](/Users/nicholasbardy/git/bw_beast/crates/bw-sim/src/ids.rs) · [Injection limitation](/Users/nicholasbardy/git/bw_beast/docs/bw_lite_status.md)
3. **Policy view.** A single versioned encoder accepts facts available to the observing player at an agreed frame and command-latency phase. Exact, GPU and BWAPI use the same integer rounding, masks, token ordering, padding, action decoder and reward/terminal convention. BWAPI exposes player-observable positions, HP, cooldowns and other fields under its visibility rules. It cannot supply a privileged exact restart. Require byte equality for identical **observable inputs**, with the explicitly requested engine/mode token controlled in the comparison. [BWAPI unit interface](https://bwapi.github.io/class_b_w_a_p_i_1_1_unit_interface.html) · [Original tensor proposal](/Users/nicholasbardy/git/bw_beast/docs/bw_lite_design.md)

“Zero copy” is attainable at the **policy-buffer handoff** if the producer and learner share an allocation and synchronization primitive. Exact-to-GPU projection still reads, transforms and writes fields. Even on M4, unified physical memory does not make a Metal buffer automatically alias an arbitrary MLX, PyTorch or Burn tensor. Prove one supported path per backend with buffer identity, fence ordering and a profiler trace. Use an explicitly measured device conversion when the runtime requires it. For H100, validate the available compute backend and use CUDA-native buffers or supported external-memory/semaphore interop. A host readback per decision would fundamentally change this design.

### A concrete observation and action ABI

`K` always means **BW frames elapsed**. Apply actions to the observation’s episode and frame, respect configured command latency, and return the terminal observation before a reset observation. Store the actual elapsed frames for a terminal-truncated step. An in-kernel reset that advances the next game using the previous game’s policy action corrupts training.

For one player, one 256-token page and four commands per decision:

| Buffer | Shape or encoding | Bytes |
|---|---|---:|
| Entity features | `256 × 24 × f16` | 12,288 |
| Spatial tensor | `8 × 64 × 64 × u8` | 32,768 |
| Scalars, including engine/mode and page metadata | `32 × f32` | 128 |
| Source/verb legality | one `u32` verb mask per token | 1,024 |
| Candidate target classes | eight 256-bit masks | 256 |
| Token-to-handle sidecar for action resolution | `256 × u32`, kept out of policy features | 1,024 |
| Transition metadata | four words for episode/step association, elapsed time, reward and terminal flags, with elapsed time and flags packed | 16 |
| **Observation-side materialization** | | **47,504** |
| Action packet | four commands × (32-byte source mask + 16-byte verb, page, target, argument and queue payload) | **192** |

Use the 24 token channels for validity, type, allegiance, x/y, HP and shield fractions, energy, heading components, ground/air cooldowns, order class, observable target position, cargo, production progress, completion, flight, burrow, cloak, detection, siege and transport status. Reserve defined unknown values for fields BWAPI withholds. Use pixel coordinates for point commands and build-tile coordinates for placement. Quantizing command destinations to `64×64` minimap cells would throw away the control needed for a concave.

The eight spatial planes are visible, explored, terrain height, walkability, observable creep, own density, observable enemy density and observed resources. Downsample from the actual map with one specified transform for rectangular maps, rounding and padding. Compute vision on the simulation grid. Downsampling before visibility and detection would leak units across ridges and distort choke geometry.

Use an observer-local identity resolver for token ties and action round trips. Hidden enemy creation must never renumber visible enemies or disclose production through token ordering. Resource geometry can be public according to the chosen BWAPI map-information convention. Current amounts, depletion and enemy occupancy must follow the same observation rules on all adapters. Coarse mask classes are a first filter. Conditional target masks are computed from visible source, verb and player facts. A hidden blocker must not be disclosed by a supposedly legal-placement mask. The simulator resolves the command under the game rules.

If a legal view exceeds 256 tokens, emit all pages for that decision, in deterministic order, with explicit page and target indices. Commands can reference different source and target pages. Support multiple source pages through multiple command records or a variable continuation using one command timestamp. Never silently discard the 257th unit or advance time to fetch the second page. Each extra page costs **14,592 B** for features, two mask arrays and handle sidecar. The spatial tensor, scalars and transition header are shared. The one-page forecast must be reweighted by the measured page distribution.

### K-step DRAM ledger

This is a **specified first implementation** so a builder can compare predicted and measured bytes. Use 128 dynamic rows, 160 allocated resource rows, one POV, a padded 128² simulation map and one observation page. Group games by map. The separate encoder materializes even the static spatial planes, which matches the dense ABI and makes the cost visible.

| Work per game per decision | Bytes |
|---|---:|
| Fused sim loads and stores 128 × 96-byte dynamic rows plus 512-byte header | `2×(12,288+512)` = **25,600** |
| Sim consumes four-command packet | **192** |
| Separate observation encoder reads dynamic rows, resources, header, ten bitplanes | `12,288+2,560+512+20,480` = **35,840** |
| Encoder reads two shared static minimap planes | **8,192** |
| Encoder writes observation and handle sidecar | **47,504** |
| **Fixed producer-side traffic** | **117,328** |
| Incremental sim traffic budget per real frame | **3,072** |

The 3,072 B/frame is a **hypothesis** for event/queue accesses, dirty fog, map lookups and other auxiliary traffic. It corresponds, for example, to eight 128-byte equivalents read and written and eight more read per frame. Dynamic rows are already charged at the boundary. A crowded ramp, mass vision change, spill or frequently missed route table can break this budget. The byte totals above are exact for the stated logical trace. The physical DRAM count depends on cache hits, writebacks, transactions and compiler behavior. In particular, a map-grouped batch should often serve the shared 8,192 bytes from cache.

| Single-view result | `K=8` | `K=24` |
|---|---:|---:|
| Sim + observation generation, `117,328 + 3,072K` | **141,904 B** | **191,056 B** |
| Per represented BW frame | **17,738 B** | **7,960.67 B** |
| Add one consumption of all observation-side buffers and one policy action write | **189,600 B** | **238,752 B** |
| Producer + consumer bytes/frame | **23,700 B** | **9,948 B** |
| 100 GB/s ceiling, producer only | **5.64M gf/s** | **12.56M gf/s** |
| 100 GB/s ceiling, including consumer I/O only | **4.22M gf/s** | **10.05M gf/s** |
| H100 nominal DRAM ceiling, producer only | **188.86M gf/s** | **420.82M gf/s** |
| RTX 5090 nominal DRAM ceiling, producer only | **101.03M gf/s** | **225.11M gf/s** |

For genuine two-player self-play, share the simulation and emit two fog-filtered views. With two independent encoder passes and both action streams, the corresponding producer-plus-consumer bill is **329,024 B at K=8** and **378,176 B at K=24**. At 100 GB/s that caps the I/O path at **2.43M** and **6.35M gf/s** respectively, before network execution. A joint two-view encoder can reuse input reads. It still owes two outputs.

There is a larger potential saving than shaving a barrier: bind terrain once per map, retain bit-packed dynamic planes, and assemble features in the policy’s first layer. Accept that optimization only after a bit-for-bit dense-reference comparison and a gain in **whole-loop** wall time. At batch 4,096 even a single dense observation-side buffer totals **185.56 MiB**. A double buffer is **371.13 MiB**. At the M4 `K=8` fast forecast, the environment requests about **564,000 single-player decisions/s**. A policy requiring 0.5 GFLOP/decision would need about **282 TFLOP/s sustained** just for forward inference. The repo’s own illustrative 8k decisions/s learner would yield **64k gf/s at K=8** or **192k at K=24**. This is why the release metric must include policy decisions/s, two-player self-play and transfer quality. [Original learner budget](/Users/nicholasbardy/git/bw_beast/docs/bw_lite_design.md)

## 4. Winning design, forecast and build order

### Physical layout and execution

Use game-major slabs with word planes contiguous across nearby entity slots **within a game**. A 32-lane load of one word from 32 consecutive slots requests 128 contiguous bytes. `slot` is a storage index. Persistent identity lives in the row and survives dense reordering. Allocate fixed bucket sizes per batch and compact only at safe boundaries. The exact layout experiment’s cross-game AoSoA failure is what happens when the same field instruction follows unrelated free lists across games. [Exact layout analysis](/Users/nicholasbardy/git/bw_beast/docs/gpu_layout_experiment.md)

| Per-game allocation, reference bucket | Size | Contents |
|---|---:|---|
| Header | 512 B | 128 B global frame, seed, epoch, map, counts, pool offsets and status. Two 192 B player records for economy, supply, tech, upgrades and timing. |
| Dynamic row | **96 B/entity** | Eight hot 32-bit words for fp8 `x,y,vx,vy,hp,shield,energy` and status. Sixteen further words for identity, type/owner, order/phase/heading, target handle, packed goal pixel, wake frame, ground-ready, air-ready, lock expiry, queue indices, carrier handle, effect index, two observer identity keys, speed and extension index. |
| Mutable map resource | **16 B/resource** | 32-bit amount, persistent handle, two local gathering-queue indices packed in one word, and attachment/state word. Static map owns position, footprint and type. |
| Ten 128² bitplanes | **20,480 B** | Per-player visible, explored, detected and psi, plus creep and dynamic ground blocking. Simulation entity rows identify individual blockers. |
| Queue nodes | **16 B × 256** | Owner/link, tagged command or production kind, target/argument, time or point. |
| Timed event records | **32 B × 128** | Kind, due frame, source, target, source/goal coordinates or payload, weapon/effect and deterministic sequence. Complex projectile state references an extension. |
| Typed extension arena | **4,096 B initial** | Variable-length cargo, paths, status timers, projectile continuation and rare class-specific fields. Store versioned word offsets and lengths. |
| **Reference allocation** | **48,128 B/game** | `512 + 128×96 + 160×16 + 20,480 + 256×16 + 128×32 + 4,096`. Excludes immutable map assets, observation buffers and transactional staging. |

At 256 dynamic rows the same allocation is **60,416 B**. A 128² map’s immutable 8-pixel walkability grid is `512×512/8` = **32,768 B** before height, clearance or portals. A full `u16[2048][2048]` region next-hop table alone is **8 MiB**. Prefer compact portal adjacency and cached destination-specific routes or flow fields. Measure their accessed working set by map and destination. Keep source coordinates at fp8 and HP at 32 bits. A 1,500-HP command center has raw HP **384,000**, already beyond an unsigned 16-bit fp8 field.

**Common kernel.** One 128-thread workgroup owns a game for up to K real frames. At 128 entities, lane `i` owns row `i`. At 256 it also owns `i+128`. Partition by current work class at K boundaries where profitable. Allow army, workers and structures to borrow every slot. A fixed 64-army partition fails even when the game has unused worker slots. Keep the hot row in scalars. Load cold fields by phase if the compiler spills the full row.

**Spatial index.** Start with 64-pixel cells, a game-local hash head, and one link per entity. For bucket size `N`, allocate `N` packed pixel positions, `N` metadata words, `N` atomic heads and `N` links: **`16N` bytes/workgroup**, or **2,048/4,096 B**. Handle bucket collisions by testing actual cell coordinates. Query every cell touched by the swept box, acquisition radius, splash radius or sight footprint. A nine-cell scan is only valid when that particular query radius permits it. Assign target ties by distance, priority and stable key. Hash insertion order can vary without changing the result. In crowded cells the worst case remains quadratic. Count candidate visits and measure the tail on deliberately stacked armies.

**Frame transition.** Publish immutable start-of-phase positions and metadata, construct the index, compute proposed moves from that snapshot, resolve separation/walkability, publish committed positions, collect due impacts, then apply deaths, wakes, visibility and economy in a specified order. Use uniform workgroup barriers for shared-memory phases and the appropriate storage-memory ordering for storage-backed event records. Reuse scratch only after all readers finish. Keep both positions that a phase needs in private registers or explicitly charge another plane. Apply simultaneous hits in a deterministic per-target order. A single atomic sum of raw damage changes results when shields, armor, matrix and damage floors intervene between hits. [Exact damage sequence](/Users/nicholasbardy/git/bw_beast/crates/bw-sim/src/weapons_bullets_damage.rs:348)

**Overflow.** For larger populations, keep one workgroup per game initially and stream multiple 128-row tiles through storage-backed public state and a game-wide spatial index. Close each phase across **all** tiles before committing the next phase. One tile can target, collide with or cast into another. Size the identity domain for the original 1,700-slot game and account for static resources within its lifecycle rules. Grow queue/event/extension pools at boundaries. If a fast dispatch exhausts capacity mid-step, discard its uncommitted output, rebucket and replay from the last committed state with the same actions and RNG keys. Expose overflow frequency by race and game age. Treating overflow as an RL loss or silently omitting late Zerg games would bias the policy.

**Pathing and economy.** Use terrain-derived region portals, unit-size clearance at 8-pixel resolution, local steering, dynamic building footprints and blockage invalidation. Validate ramp traversal in both directions, large-unit clearance, wall-ins, lift/land and unload legality. Workers remain targetable along actual patch/depot routes. Model gather service, return, cargo delivery and queue contention as events. Debit a patch and credit the player at the proper phases. Interrupt mining on pull, attack, death, displacement or depletion. Use the existing calibrated trip model as a prior. Validate Terran builder occupation, Zerg drone consumption and larva, Protoss warp-in and psi separately. The current CPU L2’s nine-patch, fitted Terran policy is insufficient for this job. [Current economy model](/Users/nicholasbardy/git/bw_beast/crates/bw-lite/src/econ.rs) · [Current macro policy model](/Users/nicholasbardy/git/bw_beast/crates/bw-lite/src/bot.rs)

**Fog and precision.** Maintain explored history continuously and update dirty visibility/detection regions from all relevant contributors. Removing one revealer must preserve overlapping sight. Use terrain height, cloak, burrow and detector rules. A unit passing through sight between decisions can change explored history even if it leaves before the next observation. Fine mode uses `dt_contact=1`, peace horizon ≤8. Fast mode uses `dt_contact≤4`, peace horizon ≤24. Both split at commands, arrivals, weapon deadlines, impact, spawn, load/unload, vision crossings, blocker changes and the decision boundary. Bound sleep using swept influence regions and maximum relative speed. Unknown contact horizons force shorter steps. A global event queue with a single atomic pop per event is unnecessary here. Each game owns its time.

### Throughput prediction and its assumptions

The prediction is for an exclusive device, batched enough to fill it, one map group, one observed player, 128 dynamic entities, two contact warps and two quieter warps, one observation page, and no overflow. It is a reference workload that a builder can reproduce. It is **not** the measured distribution of the 33 traces. For sim-only, checkpoint every 96 BW frames, use a resident scripted action source and omit observations. For K-step runs, time simulation plus the separate dense encoder. Production models must add host dispatch, reset, adapter interop and policy time where they occur.

I would preregister the following issue budgets. Each term counts **warp instructions**, including predicated work. The per-contact-update budget includes sensing, steering, candidate visits, damage and phase overhead. These are the least certain inputs in the review.

| Budget | Derivation | Issues |
|---|---|---:|
| Fine simulation per represented frame | `4×96` common + `2×1,600` contact + `2×240/8` quiet | **3,644** |
| Fast simulation per represented frame | `4×96 + 2×1,600/4 + 2×240/24` | **1,204** |
| Dense observation per decision | `128×80` for 4,096 minimap cells + `8×96` for 256 token/mask lanes | **11,008** |

For forecasting, take 30% of the nominal issue ceiling on M4 and 25% on NVIDIA for mixed integer execution, divergence, barriers and stalls. Use **80 GB/s**, **2,345 GB/s** and **1,254.4 GB/s** sustained streaming traffic respectively. The NVIDIA bandwidths are 70% of nominal. These efficiencies are explicit assumptions, independent of the contended micro results.

For issue rate `P` in Gissues/s and bandwidth `W` in GB/s, the following yields ns/game-frame. Sequential simulation and encoder phases add; compute and memory can overlap within each phase.

```text
sim_ns = max(I_sim / P, (3,072 + (25,600 + 192)/K) / W)
obs_ns = max(11,008 / P, (35,840 + 8,192 + 47,504) / W) / K
million_game_frames_per_second = 1,000 / (sim_ns + obs_ns)
```

For sim-only use `K=96`, omit the 192-byte packet and set `obs_ns=0`. For example, M4 fast `K=8` gives `P=18.936`, **78.70 ns** simulation and **143.03 ns** observation per game-frame, hence **4.510M gf/s**. In this workload the encoder takes more time than the simulator. Further combat simplification alone cannot deliver the intended rollout gain.

| Device and mode | Sim-only, M gf/s / × OpenBW | `K=8` + obs, M gf/s / × | `K=24` + obs, M gf/s / × |
|---|---:|---:|---:|
| **M4 fine** | **5.20 / 64×** | **2.98 / 36×** | **4.17 / 51×** |
| **M4 fast** | **15.73 / 193×** | **4.51 / 55×** | **8.99 / 110×** |
| **H100 SXM fine** | **71.72 / 878×** | **52.06 / 637×** | **63.70 / 780×** |
| **H100 SXM fast** | **217.08 / 2,657×** | **101.30 / 1,240×** | **157.19 / 1,924×** |
| **RTX 5090 fine** | **112.29 / 1,374×** | **55.47 / 679×** | **83.71 / 1,025×** |
| **RTX 5090 fast** | **339.86 / 4,160×** | **70.72 / 866×** | **157.58 / 1,929×** |

Every multiple uses **81,700 aggregate full-TvT frames/s on the reference M4 CPU**. The historical denominator has its own contention caveat. These are engineering scale comparisons across workloads. An end-to-end speedup claim requires the same action tape, observer, map, termination rules and policy on each engine. No honest calculation can give exact silicon throughput for the unbuilt kernel. In particular, halving achieved issue efficiency doubles a compute-bound phase, and doubling physical bytes doubles a bandwidth-bound phase. H100 can beat the 5090 at short K because it has more bandwidth even when the 5090 wins sim-only. [OpenBW methodology and baseline](/Users/nicholasbardy/git/bw_beast/docs/baseline_openbw.md)

### Three sprints and decisions to kill

| Sprint | Build | Acceptance and kill criteria |
|---|---|---|
| **1. Prove the state boundary and price the observation** | Implement the exact projector, player-view CPU reference, action round trip, terminal/reset protocol and GPU dense encoder. Produce fixtures at rest, in flight, under fog, in cargo, over 256 objects and above one token page. Build the matched lane/subgroup micro ablation and 32/64/128-thread layout probe. | Every supported projected object has a unique resolved identity. Fixed-point state and active event deadlines round-trip on supported fields. Same-view tensors and decoded commands match across adapters with controlled engine ID. Moving an unseen enemy changes no output or mask. Time encoder, action transport and an actual policy handoff separately. **Kill the zero-copy claim** on any backend showing a staging copy or host synchronization in the steady-state loop. |
| **2. Build one playable vertical slice** | Implement A, the overflow path and both precision modes. Include workers, two bases, real ramps, production, transport, scouting and two simultaneous fronts. Use the same CPU approximate transition for debugging. Replay fixed actions from exact snapshots and collect issue/spill estimates, active lanes, candidate visits, barriers, physical bytes, page counts and event splits. | Replay deterministically across bucket changes. No dropped targets, bullets, cargo or commands. On the reference fixture, require exclusive M4 fast `K=8` producer throughput **≥3.0M gf/s**, and explain any phase missing its byte or time prediction by >25%. If A misses and B or D wins **≥20%** on identical full-loop work across the measured population mix, replace the mapping while keeping the ABI. If the encoder dominates, optimize its layout before cutting more physics. |
| **3. Decide whether it deserves RL traffic** | Add race-specific production, core spells, detection, siege and calibrated choke behavior. Run held-out combat sweeps, economy, two-front/drop scenarios and exact-policy transfer. Benchmark all devices at `K=8,24`, dense and paged observations, one and two policies, with actual inference and rollout storage. | Use the repo’s gates: median TTK within 10%, survivor-count Wasserstein distance ≤1 unit, 24-frame mean position error ≤16 px air / 32 px ground, economy within 3%, held-out matchup win rates within 7 percentage points, policy-rank Spearman ≥0.9, and exact transfer gap ≤100 Elo. Include balanced fights, four maps and six matchups. Report unsupported-state and overflow rates by matchup and age. **Kill fast mode for any training curriculum where it reverses tactical policy rankings or misses the transfer gate**, even if it wins the speed benchmark. [Existing fidelity criteria](/Users/nicholasbardy/git/bw_beast/docs/bw_lite_design.md) |

For timing, run the Mac comparisons inside the requested exclusive `agent-build --gpu --heavy` slot. Publish wall and device timestamps, batch-size sweep, resident population, distribution of contact work, policy views per decision, actual BW frames advanced, and physical bytes where counters are available. Retain contention-labeled historical runs as historical evidence. Extrapolating an exclusive throughput multiplier from them would obscure the very result this design needs to establish.

The decision I would fund is **A with an uncapped-by-256 world model, separate compiled precision modes and an exact-observable policy ABI**. The first milestone is a simultaneous scout, drop, ramp fight and economy step from an exact snapshot, followed by two correctly fogged policy observations. If that step transfers and the learner can consume it, millions of frames per second are valuable. The existing 414M macro figure offers no evidence on either condition.