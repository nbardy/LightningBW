# BW-lite: a GPU-native approximate Brood War for bulk pretraining

Pretrain on BW-lite, fine-tune on exact `bw-sim`. Refs: `docs/gpu_engine_design.md`, `docs/baseline_openbw.md`.
gf/s = BW frames per second summed over the batch; simulation only, as in the baselines.

## 1. Target and budget

Baselines (OpenBW, 10 cores): full TvT **81.7k gf/s**; 12 Wraith v 12 Muta **134k**; 12 Marine v 12 Zergling **99.6k**.
M4: 1.9T lane-instr/s, 60 GB/s usable DRAM. Budget = 1.9T × η / rate, with η = 0.5 (latency, occupancy, leftover
divergence).

| target | rate (gf/s) | lane-instr / game-frame | per live object-frame | DRAM bytes / game-frame |
|---|---|---|---|---|
| micro 100× | 13.4M | 71k | 2,900 (24 units) | 4.5 KB |
| micro 2000× | 268M | 3.5k | **150** | **220 B** |
| full 100× | 8.2M | 116k | 770 (~150 objects) | 7.3 KB |
| full 2000× | 163M | 5.8k | **39** | **370 B** |

What this implies:

- Exact spends ~5k lane-instr per unit-frame (gpu doc §1); 2000× micro needs **~35× fewer** (~150): no per-frame
  iscript, no sorted unit finder, no A*.
- **DRAM is the wall, not ALU.** 220–370 B/game-frame is less than one unit's hot state. Game state must therefore
  stay on-chip for a whole K-frame dispatch; DRAM is touched only at decision points. This rules out JAX/Brax-style
  one-kernel-per-op over `[games, units]`: six phases per frame would cost six times the traffic.
- Full game at 2000× is impossible frame by frame; only by not simulating most frames individually (§5) and
  deciding less often (`Wait`, §7).
- **The learner caps useful throughput.** A 1M-parameter policy over 256 tokens costs ~0.5 GFLOP per decision. At
  ~4 TFLOPS the M4 serves ~8k decisions/s (~64k gf/s at K = 8). Sim rates beyond ~1M gf/s pay off only with
  inference elsewhere, scripted opponents, sparse decisions, or data generation. The sim must never be the
  bottleneck; past that, fidelity is the scarce quantity.

## 2. Execution model

**Two kernel shapes, one Rust crate.** The crate is `no_std` integer-only Rust, built through rust-gpu like the
exact port, with a CPU build of the same code for debugging and tests.

| level | game ↔ hardware | cross-unit communication | barriers |
|---|---|---|---|
| L1 micro (≤32 units) | **one simdgroup = one game, lane = unit slot**; state lives in registers for K frames | `simd_shuffle` loops, `simd_min` for argmin | none (lockstep) |
| L2/L3 (≤512 slots) | **one threadgroup = one game**, 16 simdgroups, slots partitioned by class | ~10 KB mirror of shared fields plus a spatial hash in threadgroup memory | 6 `threadgroup_barrier`s per frame |

Rejected: a global dispatch per phase over games×units (DRAM per phase), and lane-per-game (serial over units).

**Frame phases (L3; L1 is the same without barriers):**

0. **wake**: each unit holds an absolute `wake_frame`. Skip when `frame < wake` and no event bit is set. A
   simdgroup whose lanes are all asleep exits after ~4 instructions.
1. **sense**: reinsert movers into a 512-bucket spatial hash keyed by 64 px cell (`head:u16[512]`,
   `next:u16[512]`). Acquisition runs staggered 1-in-8 by `(slot + frame) & 7`, the same trick as BW's order timer.
2. **decide**: `match order {Idle, Move, AttackMove, AttackUnit, Hold, Patrol, Gather, Return, Build, Train,
   Morph, Cast}`, one handler per variant. Policy commands are applied at the step boundary.
3. **move**: steering target (region next-hop or straight line, §4), then flingy kinematics (accel, top speed,
   turn rate). Heading is a `u8` with 256 directions, like BW.
4. **collide**: one Jacobi separation pass from start-of-phase positions, then a walkability slide.
5. **combat**: cooldowns, facing check, damage-point timers, projectile ring (128 entries per game). Damage lands
   as **integer `atomic_add` into per-target accumulators**, so it is order-independent and deterministic.
6. **apply**: shields, then hp, deaths, slot free (prefix sum over the free mask), production, income, supply.

**RNG.** `h = hash(seed, frame, unit_serial, site)` with 2 rounds of a 32-bit avalanche finalizer (~16 instr).
Not Philox: 10 rounds of `mulhi` at 1/4 rate. Keyed by serial, not slot, so slot reuse cannot correlate streams.
Draws only where BW draws: cooldown jitter, miss roll, priority-bucket pick. Games replay exactly from
`(seed, actions)`.

**Layout.** In DRAM, state is stored SoA, tile-interleaved by 32 games (as in the exact engine). Per unit: 24 B
hot (`x, y: i32` fp8 px, `hp, shield: u16` fp8-scaled, `heading, order, type, owner: u8`, `wake: u16` relative,
`target: u16`) and 40 B cold.

**Fixed caps.**

| level | caps per game |
|---|---|
| L1 | 32 units, 32 projectiles |
| L3 | workers 96, army 320, structures 96, resources 64, projectiles 128 |

Overflow raises `CapExceeded{kind}`: truncated and reported, never silent. 400 zerglings overflows; it is counted.

## 3. What stays faithful

A build-time tool (`crates/bw-data/src/bin/lite_tables.rs`) emits one packed table per unit type. The kernel reads
nothing else.

| quantity | source |
|---|---|
| hp, shields, armor, armor upgrade, size, sight, acquisition range, dims box, supply, costs, build time | `UnitRow` |
| damage amount and bonus, damage type, cooldown, min/max range, splash radii (inner/medium/outer), bullet type, `attack_angle`, `bullet_count`, target flags | `WeaponRow` |
| top speed, acceleration, halt distance, turn rate, movement type | `FlingyRow`; iscript-driven movers use `Iscript::flspeed` (`iscript.rs:244`) |
| upgrade and tech costs and times | `UpgradeRow`, `TechRow` |
| engine-hardcoded modifiers (stim, adrenal, range upgrades, speed upgrades) | ported pure functions: `get_modified_weapon_cooldown` (`weapons_bullets_damage.rs:81`), range and speed getters |
| damage arithmetic | **verbatim** port of `weapon_deal_damage` (`weapons_bullets_damage.rs:348`): fp8, 128 = ½ hp floor, matrix, shields with plasma-shield armor, armor, type × size |
| cooldown jitter | `base + (r & 3) − 1` (`orders_combat.rs:993`), same distribution |
| miss chance | bullet-type attacks miss iff `r & 0xff ≤ dodge`, with dodge floored at 119 uphill (`unit_target_miss_chance`, `:1046`): 1/256 on flat ground, 120/256 uphill |
| range test | BW's box-edge distance with its octagonal `xy_length` approximation, not center distance |
| target choice | `get_default_priority_targets` buckets, then a uniform pick (`orders_combat.rs:621`), evaluated over the hash |
| vision | per-unit sight discs; high ground blocks upward sight (shared per-map height grid); detection and cloak |
| economy | trip-time mining model (§4), calibrated per base layout against exact |

**Effective attack timing.** iscript plus sprite bookkeeping is ~20% of exact CPU time. Lite replaces it with four
numbers per (unit, weapon), from walking `Gnd/AirAttkInit` and `Gnd/AirAttkRpt`:

| number | meaning |
|---|---|
| `t_dmg` | frames from attack start to the first `attack/useweapon/attkshiftproj/castspell` (damage point) |
| `t_lock` | frames until `gotorepeatattk`; the unit cannot move before it. This drives stop-micro (dragoon, hydra) |
| `waitrand` | min/max jitter |
| `n_hits` | hits per attack, e.g. zealot ×2 |

Projectile flight is `ceil(edge_dist / bullet top speed)` frames, plus BW's bounce rule for glaives (3 bounces at
1/3 and 1/9). **Check:** each unit type attacks a dummy on exact `bw-sim`; logged first-damage frame must equal
`t_dmg ± 1` and mean interval `cooldown + 0.5`.

## 4. What is approximated

| mechanic | lite model | expected gap | policy bias | mitigation |
|---|---|---|---|---|
| ground pathing | per-map **region next-hop table** `u16[R][R]` (R ≈ 1–2.5k: 2–12 MB, shared), Dijkstra on the exact region graph (`regions.rs`); in-region steer to the contour midpoint, slide on an 8 px walkability bitmap. BW's long path is region A* too | No short-path corner cases, no stuck or dancing units (dragoons), chokes flow too easily | over-commits large ground armies through chokes and undervalues choke holds | region occupancy → speed penalty, fitted on exact choke-crossing tests |
| ground collision | Box separation via the hash, 1 Jacobi pass per frame, stiffness `k` | concave/surround timing, ling flow around marines | melee surround is too easy or too hard | fit `k` and push rules on M v Z (§6) |
| air repulse | soft repulsion; units given one move in the same frame share a `stacked` flag with no repulse, mimicking how BW stacks form | **highest risk**: muta stacking and magic-box micro are BW movement quirks | learns air micro that fails on exact | inject exact states (§6); fine-tune on exact |
| mining | patch = D/D/1 queue, exact-calibrated trip and dwell; worker position analytic on patch↔depot, so targetable | no mineral walk, stacking, drilling | no worker micro; income ~1% | mineral walk as collision-free `Move`, later |
| projectiles | delayed hit (no flight entity) | dodgeable bullets (scarab duds, mines) differ | slightly overvalues reaver and mine targets | scarab and mine as real entities at L3 |
| spells | **L3 subset:** stim, siege, spider mines, storm, dark swarm, lurker/burrow, cloak+detect, scarab, matrix, irradiate, plague, consume, EMP, yamato, ensnare | everything dropped | policy never learns dropped tech | fine-tune on exact; mask dropped actions in both engines during pretraining |
| dropped initially | transports, mind control, hallucination, recall, stasis, maelstrom, lockdown, nuke, flare, restoration, parasite, broodling, web, feedback, nydus, critters, triggers | — | no drop play | transports at L3.1 |
| sprites, images, unit-finder order | gone; ties are broken by the RNG | tie-break statistics only | none measurable | — |

Placement legality (footprint, creep, psi, buildability) is kept, because it is a table lookup.

## 5. Less work per frame, from day one

1. **Absolute wake frames.** Production, research, morph, mining legs, damage points and cooldowns are all "sleep
   until f". No per-frame decrements.
2. **Slot classes.** Workers, army and structures fill separate simdgroups, so sleeping units sleep in whole
   simdgroups. On SIMT, a lane asleep beside an awake lane still pays for it.
3. **Local time steps, dt ∈ {1, 8}.** A unit runs dt = 8 (every 8th frame, staggered) iff its contact horizon
   `min_enemy (d − r_engage) / (v_self + v_enemy_max) > 8`, where `r_engage = max(range, acq range, sight) + 32`.
   This bound is conservative: contact can begin no earlier than a dt = 1 unit would see it. The idea is inherited
   from conservative PDES.
4. **Game-level warp.** If every unit's horizon exceeds the time to the next decision, or the policy sent
   `Wait{until}`, the game jumps event to event (production, worker leg, contact horizon), one pass per jump.
5. **Observations only at decision points**, read in place from threadgroup memory.

Cost (L3): contact frame ~8 of 16 simdgroups × ~260 instr = 67k lane-instr; peace frame ~4k. At 30% contact,
**~23k/frame** + 5k obs (K = 8) → ~34M gf/s compute, **2.5× slack over the DRAM bound, spent on fidelity**.

## 6. Fidelity measurement

Exact rollouts are cheap (1,024 Wraith/Muta seeds: 3.6 s on 10 threads), so every test uses **64 golden seeds
(`data/golden/micro_*`) plus 1,024 more** (win-rate SE ~1.6 pp), same scenarios and scripted policies in both.

| metric | L1 acceptance |
|---|---|
| win rate | \|Δ\| ≤ 5 pp |
| survivors | W₁ between survivor-count distributions ≤ 1.0 unit; mean survivor hp fraction \|Δ\| ≤ 0.05 |
| time to kill (last death frame) | median \|Δ\| ≤ 10%, IQR ratio in [0.8, 1.25] |
| **Lanchester sweep** | N v M for N, M ∈ 4..24: win-boundary curve M\*(N) within ±1 unit. The single most diagnostic plot |
| **state-injection k-step** | snapshot exact at frame t, convert, roll both H = 24 frames: mean position error ≤ 16 px (air), ≤ 32 px (ground); hp error ≤ 10% |

**State injection** (possible only with a bit-exact twin) is teacher-forcing for simulators: it localizes error
per mechanic instead of inferring it from outcomes.

| level | acceptance |
|---|---|
| L2 economy | minerals and gas mined at 3/6/9 min for 1–24 workers on 1–3 bases within 3%; standard build orders (9-pool, BBS, 1-gate core, 1-1-1) complete within ±1% frames; supply curves |
| L3 full game | scripted bot v bot win rates on 4 maps × 6 matchups within 7 pp; policy-pool Elo ranks Spearman ≥ 0.9 between engines; **transfer gap** (lite-trained policy on exact, before fine-tuning) ≤ 100 Elo; fine-tuning recovers in ≤ 5% of pretraining compute. The last criterion is the KPI that matters |

**Calibration, not hand-tuning.** Free parameters θ (collision `k`, repulse strength, stack rule, congestion
penalty, ±1-frame timing offsets) are fitted by CMA-ES on fidelity loss, tested on held-out scenarios; training
**randomizes θ within its fitted spread** so policies cannot exploit one approximation. Score: `F = mean over metrics of clamp(1 − |Δ|/threshold, 0, 1)` per scenario, reported next to gf/s.

## 7. Shared interface

One `ObsSpec`/`ActionSpec` crate, implemented by both engines. Policies never see which engine ran.

| tensor | shape | contents |
|---|---|---|
| entity tokens | `[B, 256, 24] f16` | type, owner, x, y, hp, shields, energy, cooldown, order class (lite's 12 variants, not BW order ids), carrying, building/training progress, visible, detected, burrowed, sieged, upgrade levels of owner |
| spatial | `[B, 8, 64, 64] u8` | visible, explored, height, walkable, creep, own density, enemy density, resources |
| scalars | `[B, 32] f32` | minerals, gas, supply used/max, frame, tech/upgrade bits |
| actions | `[B, 4]` commands | `{verb (~20), select: u32[8] mask over tokens, target: None/Cell(u8,u8)/Token(u8), unit_type: u8, queued}` plus `Wait{frames ≤ 255 \| event mask}` |
| action mask | same function in both | — |

Token order is `(owner, creation serial)`; exact maps BW indices into it. Fields lite cannot produce (iscript
state, raw order ids) are excluded. Exact implements `Wait` by stepping to the event.

## 8. Milestones

| level | scope | exit |
|---|---|---|
| **L1** (~2 wk) | combat micro, simdgroup-per-game | Wraith/Muta and Marine/Zergling, 64 golden + 1,024 seeds, all §6 L1 thresholds met. `agent-build --gpu` reports gf/s at batch 4k and 16k |
| **L2** (~3 wk) | threadgroup-per-game, economy, production, larva, supply, placement, region pathing, slot classes, dt ∈ {1, 8}, warp | §6 L2 thresholds; peace-frame cost ≤ 1/8 of a contact frame (measured) |
| **L3** (~4 wk) | full melee, spell subset, fog, obs kernel, `Wait`, CMA-ES calibration | §6 L3 thresholds on 4 maps; first transfer-gap measurement |

**Predicted throughput** (sim only, uncertainty ×/÷2.5):

| level | batch 4k | batch 16k | bound | vs 10-core OpenBW |
|---|---|---|---|---|
| L1 Wraith/Muta | ~150M | ~190M | ~200 SIMD-instr/frame vs ~290 B/frame | 1,100–1,400× |
| L1 Marine/Zergling | ~110M | ~140M | ground collision, short episodes | 1,100–1,400× |
| L3 full, decide every 8 frames | ~9M | ~12M | **DRAM**: 24 KB state + 16 KB obs per decision | 110–150× |
| L3 full, mean decision interval 32 frames (`Wait`) | ~25M | ~35M | compute | 300–430× |

L1 reaches 2000× within the error band. Full game at 2000× is not reachable on M4 DRAM at K = 8: it needs ≥64-frame
mean decision intervals plus warp, or on-chip scripted opponents.

## Inherited vs new

| | ideas |
|---|---|
| **inherited** | accelerator-batched envs (Brax, Isaac Gym, gymnax); SMAC/SMAX lite combat; Gym-µRTS; entity tokens and group actions (AlphaStar); counter-based RNG (Salmon 2011, threefry); next-hop pathing; spatial hashing; Lanchester; sysid and domain randomization; conservative PDES (Chandy–Misra) |
| **new here** | on-chip state for K frames, simdgroup-per-game, lane = unit; iscript-extracted attack timings checked on the exact twin; state-injection fidelity and calibration against a bit-exact twin; integer atomic damage for determinism; contact-horizon time stepping and event warp in an RL env; `Wait{event}` in the shared action space; mining as calibrated queues |

Unlike SMAX, BW-lite is a **calibrated surrogate**: every approximation has a measured gap against exact.
