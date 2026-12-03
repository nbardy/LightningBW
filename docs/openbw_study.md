# OpenBW study: anatomy, cost model, port strategy

All line refs are `third_party/openbw/bwgame.h` unless another file is named. The struct sizes below were measured
with `sizeof` (clang, arm64, `-std=c++17`). They are not estimates.

## 1. Anatomy of one frame

```
next_frame                                  13191   ++current_frame; process_frame; process_triggers
 process_frame                              13088
  recede_creep                              13015   lcg(27) once per frame while creep is receding
  update_tiles = (--countdown==0)           13091   every 100 frames: all tiles.visible = 0xff (fog reset)
  update_units                              12879
   order/secondary timer re-stagger         12880   every 150/300 frames, walks visible_units
   update_disruption_web                    12825
   dead_units: update_dead_unit             12801
   visible_units: update_unit_movement      12407 → execute_movement 12085 (movement_state FSM, ~30 states, 10760–12085)
       flingy physics update_unit_movement_values 8797; repulse (air only) 9084; finish_unit_movement 9138
       → unit_finder_reinsert 15493 (edits the sorted x/y edge vectors in place)
       → refresh_unit_vision 12369 → reveal_sight_at 12311, only when the unit crossed a tile 9142, or on the 100-frame refresh
       paths: unit_path_to 10890 → pathfinder_find 10729 = long A* over regions 9191 + short path 9421–10614
   map_revealers: refresh_unit_vision (on the 100-frame refresh)
   visible_units: update_unit_sprite 12465 (ORs tile visibility under the footprint); cloak/detect every 30 frames
   visible_units: update_unit 8448
       update_unit_values 1209 (cooldowns, shields +7, regen, energy, status timers every 8 frames)
       execute_main_order 7623: always-run orders, then the order_process_timer gate 7758 (heavy orders 1 frame in 8)
       execute_secondary_order 8407; subunit recursion; iscript_execute_sprite 15201 → iscript_execute 14638 per image
   hidden_units, cloaked_units, psionic matrix 12777, map_revealers: update_unit
  update_bullets 12980: per bullet, iscript the sprite, then bullet_execute 14340
  update_thingies 13015: iscript the sprite
 process_triggers 13104: every 30 frames (melee victory conditions)
```

Commands from replays or players are applied before `next_frame` (`replay.h:229`, `actions.h`).

**State split.** `global_state` (102) holds the dat tables, iscript, grp, lo offsets and tilesets. It is immutable
after load. `game_state` (132) holds the map: tiles, cv5/vf4, regions and contours, and the per-map unit and weapon
types (maps can change stats). It is *nominally* immutable, but `region::pathfinder_flag` and `pathfinder_node` are
`mutable` (`game_types.h:272`). The pathfinder writes them at 9234–9368, 9432 and 10428–10558. **Two games on one
map cannot share a `game_state` across threads as it stands.** Moving those two fields into per-thread scratch fixes
it. `state` (329) holds everything mutable. `state_functions` (332) carries per-instance scratch: `update_tiles`,
the `iscript_*` context pointers, and `unit_finder_search_index` at 353–357.

**Serial structure, the key fact.** The unit update is Gauss–Seidel, not Jacobi. Unit *k* moves and immediately
reinserts itself into the unit finder (9143). It reveals tiles, deals melee damage inside its own iscript, and draws
from the single LCG. Unit *k+1* then sees all of that. Iteration order is the intrusive-list order of
`visible_units`. The free lists insert at position 1, not at the head (`game_types.h:41`). That rule fixes unit
indices, which replays and finder tie-breaks depend on. **Within one game nothing is parallel while staying
bit-exact.** Even hoisting the pure-looking `update_unit_values` (shield regen) breaks exactness, because an earlier
unit's melee hit reads a later unit's not-yet-regenerated shields.

**RNG.** `lcg_rand` (13197) is one 32-bit LCG (`s = s*22695477+1`, returns bits 16..30). Every call also counts into
`random_counts[source]`. The code has 53 call sites. The hot ones are movement and collision (src 50, 11 sites near
11196–11336), path delay (51), weapon cooldown jitter (12, at 2876 and 12550), miss chance on hit (1, 14448), iscript
`waitrand`/random jumps (3/4/6/7, 14710–14924), main order timer (29), creep recede (27) and acquire-random-target
(19). **Sound calls consume RNG** (`playsndbtwn` 14876, 7162, 7218). A headless port must keep them. The number of
calls depends on the data, so the jump-ahead property of an LCG cannot parallelise consumers. I considered this and
rejected it.

**Unit finder** (15486–15700). It is two sorted vectors of `{unit*, edge}`, two edges per unit per axis. A query is
a `lower_bound` on x followed by a linear scan of the x-band, filtering on y, with up to 4 nested searches marked by
`unit_finder_visited[4]`. Its cost is proportional to the number of units whose x-extent overlaps the band, so a
clustered army makes it quadratic. Inserting is a vector `insert` (a memmove). Reinsertion bubbles locally.

**Visibility** costs little by construction. It is fully reset every 100 frames (13095). Between resets it only
ORs bits as units cross tiles (9142). One `reveal_sight_at` is at most 25×25 masked tile writes.

## 2. Per-game state

| object | sizeof | cap | full | typical mid (300 units) |
|---|---|---|---|---|
| `unit_t` | 976 B | 1700 | 1.66 MB | ~0.30 MB |
| `sprite_t` | 104 | 2500 | 0.26 MB | ~0.05 MB |
| `image_t` | 144 | 5000 | 0.72 MB | ~0.17 MB |
| `bullet_t` | 232 | 100 | 23 KB | 23 KB |
| `order_t` | 56 | 2000 | 112 KB | ~10 KB |
| `path_t` | 160 + heap circular vecs | 1024 | ~0.2 MB | ~20 KB |
| `tile_t` + mega index | 4+2 B/tile | 256² | 384 KB | 96 KB (128²) |
| `state_base_copyable` | 46,872 | – | – | 47 KB (`creep_life_t` alone 8.5 KB) |
| unit finder x+y | 16 B × 4/unit | – | 109 KB | 19 KB |

Containers grow in chunks of 17, 25 and 50 (`object_container`, `game_types.h:48`) inside `std::deque`. A mid-game
state is therefore **~0.7 MB resident and ~0.3 MB hot**. Shareable per map: `game_state`, which is 9.4 KB plus
tiles, regions (168 B × up to 5000) and `tile_region_index` (256²×8 = 512 KB), once the mutable fields are
fixed. Shareable globally: `global_state`.

**Cloning** goes through `state_copier` (19556–19755), not a memcpy. Every object is pointer-linked. The copier
memcpys each object, then remaps each pointer and rebuilds every intrusive list. Thingies are remapped through an
`unordered_map` (19700). I estimate 0.2–1 ms for a mid-game state. A pointer-free POD layout clones by memcpy:
0.7 MB at roughly 50 GB/s is about **15 µs**, 15–60× faster. That matters for forking (MCTS, branching rollouts).
Plain resets are rare and do not need it.

## 3. Cost model (predictions to score against `docs/baseline_openbw.md`)

The M4 has 4 P-cores at 4.4 GHz (16 MB shared L2) and 6 E-cores at about 2.9 GHz (4 MB L2). Per frame the sim
touches ~1 KB per unit, about 300 KB in all. At 6k fps that is ~2 GB/s per core. **The sim is bound by latency and
branches, not by bandwidth.** The dispatch switches are: 189 orders (7623), ~30 movement states (12085) and 61
iscript opcodes (14638).

Unit-frame costs on a P-core, from the call tree above:

| class | what runs | cost |
|---|---|---|
| static neutral (mineral, geyser, critter at rest) | values, order switch, 1–2 images with `wait--`, footprint OR, `UM_AtRest` | ~0.1 µs |
| building (training/larva/creep timers) | as above + production | ~0.2 µs |
| mining worker | movement FSM, flingy physics, finder reinsert, gather orders, new short path per trip (~1.4/frame for 70 workers) | ~1.0 µs |
| army unit (blend of idle, moving, fighting) | acquisition 1 frame in 8 (x-band scan), attack iscript, bullets, collision | ~0.6 µs (fights 2–5 µs) |
| paths | long A* over ~100–300 regions plus short path | 5–30 µs each |

**Mid-game, 300 units** (100 neutral, 60 buildings, 70 workers, 70 army): 10 + 12 + 70 + 42 + paths ~20 +
bullets and thingies ~5, about **160 µs per frame, so ~6,000 fps on one P-core** (range 4k–12k).

| scenario | 1 P-core | 10 cores (4P + 6E ≈ 6.4 P-equivalents, ×0.9 contention ≈ 5.8×) |
|---|---|---|
| opening (~100 units, mostly neutral) | ~40k fps (25k–70k) | ~230k |
| **mid-game 200–400 units** | **~6k fps (4k–12k)** | **~35k fps (25k–60k)** |
| late game, 600+ units, big fights | ~2k fps (1k–4k) | ~12k |
| full 1.16.1 replay, average over the game | ~12k fps | ~70k |

What dominates: the movement FSM and pathing of mining workers, then army acquisition and finder scans. Fixed costs
are the five passes over `visible_units` and per-image iscript ticks, which neutrals pay for nothing. The
`openbw-go` figure quoted in `dump.md` (10.5k fps per M4 Pro core over a replay) is consistent with these numbers if
C++ runs 1.2–1.5× faster than Go. I treat that figure as an unverified prior.

Scheduling rule: **run game-major, frame-minor.** Step one game through all k=6–8 frames of a policy step before
switching. Refilling a 0.3 MB hot set misses-first costs ~50–100 µs, which is as much as a whole frame.

## 4. Port strategy and the batching thesis

What is special about BW: the sim is integer and deterministic, the object caps are hard (1700/2500/5000/100), maps
are at most 256² tiles, there are only 24 logical fps, and a policy acts once every 6–8 frames. Most units do almost
nothing in most frames, because of order gates (7758) and iscript waits.

**(a) A straight Rust port, one game per thread.** The thesis is inherited (OpenBW's own structure), but the layout
is mine:

- Pointer-free state. `u16` handles index fixed arrays in one arena per game, so clone and reset are a memcpy.
- Hot/cold split of the 976 B `unit_t` into ~128 B hot and the rest cold.
- Type tables resolved to `&'static`-like indices.
- No heap in the pathfinder (per-thread scratch).
- Shared `Arc<Map>` after the mutable region fields move out, so all games on one map share L2-resident regions.

Expected gain over C++ is **1.3–1.6× per core: mid-game ~9k fps per P-core, ~50k fps on 10 cores**. The cost is
porting ~20k lines bug-for-bug.

**(a+) Lazy counters (new).** For units whose whole per-frame update is pure countdown (all images `wait>0`,
`order_process_timer>0`, `UM_AtRest`/`Dormant`, no regen pending), store `(value, stamp)` and materialise the value
on read: `v - (now - stamp)`. All reads go through accessors, so the result stays bit-exact. Execution order matters
only for side effects, and these units have none until they wake. This removes most of the ~22 µs that neutrals and
buildings spend per mid-game frame, and more in the opening and on macro-heavy maps. Combined prediction: **~1.8–2×
over C++, ~11k fps per P-core mid-game, ~65k on 10 cores.**

**(b) SoA lockstep across games with CPU SIMD: rejected, for concrete reasons.** NEON is 4×32-bit and has **no
gather or scatter**. Game-major lanes need a gather on every unit access, because each lane's unit list differs.
Every dispatch switch also diverges. The only uniform work (timer decrements) is about 5% of the frame and cannot be
hoisted (§1). Predicted ≤1.0× (a).

**(c) wgpu.** I tested the `dump.md` claim with numbers. It holds, but for reasons other than the ones it gives.

- *Whole sim, game-per-lane.* The M4 GPU has 1280 lanes at ~1.5 GHz. A 20k-line kernel needs a huge register
  footprint, which means low occupancy and poor hiding of ~400-cycle memory latency. Effective issue would be about
  0.15–0.45 Gop/s per lane. Multiply by 1280 lanes and by a divergence efficiency of ~0.2 (189-way order switch,
  61-way iscript), and you get ~40–115 Gop/s. The CPU does ~64 Gop/s (4 cores × ~10 + 6 × ~4). That is **0.6–1.8×
  at best.** Worse, WGSL forbids recursion, which `update_unit` subunits and the nested finder searches (depth 4)
  use. A Metal compile of a kernel this size is risky. The deciding point is that in RL training **the GPU is the
  scarce resource** (policy forward and backward), and putting the sim there takes it from the bottleneck.
  Rejected.
- *Subsystems inside a frame.* The candidates are visibility, finder queries, flingy physics and iscript lanes. All
  of them are interleaved per unit with reads by later units in the same frame (§1). Offloading any one of them
  would need a CPU↔GPU sync point per unit, about 10–50 µs per dispatch round trip, against ~0.5 µs of work.
  Visibility is also only 2–5% of a frame. **None of them can run as a kernel and stay bit-exact.**
- *Where wgpu does pay: building observations from the state.* This is game×unit parallel: entity tokens, 64²/128²
  spatial rasters, fog channels copied from `tiles.visible`, and ghost "last-seen" tracks. The per-game arenas live in
  host-visible storage buffers (`MAPPABLE_PRIMARY_BUFFERS` on unified memory, double-buffered: map during sim, unmap
  for the kernel). The kernel then reads the sim state in place, writes obs directly into the policy's input buffer,
  and nothing is copied. This is new, and it only works because of the pointer-free layout from (a). The saving is
  modest: CPU obs building costs ~15 µs per policy step per game, about 2–10% of sim time. Its real value is zero copies
  and no CPU obs code to maintain twice.

**Build order:**

1. A C++ OpenBW batch runner behind a Rust FFI. It is the oracle and also production v0: ~35k fps mid-game, usable
   for RL on day one.
2. The Rust port, verified against the oracle.
3. Lazy counters.
4. The wgpu obs kernel.

If the port stalls, step 1 already holds ~60% of the final throughput.

## 5. Bit-exactness plan

- **Oracle.** A C++ shim (`bw-oracle`) runs OpenBW headless from replays or from logged action streams. Each frame
  it emits a trace record:
  - `current_frame`, `lcg_rand_state`, `total_random_counts`, and `random_counts[256]`. The per-source RNG counts
    point a divergence at its subsystem in the first frame it happens.
  - FNV over per-player minerals, gas, supply and upgrades, plus the object counts.
  - A per-unit hash over each unit in `visible_units`, `hidden_units` and `dead_units` order. Fields: index,
    type, owner, order id/state/timers, secondary order, movement_state, exact_position, velocity, heading, speed,
    hp/shield/energy, cooldowns, status_flags, path `next`/state, `unit_finder_bounding_box`, and per image
    `(type, pc, wait, frame_index, offset)`.
  - Bullets (state, position, target index) and the tile visible/explored/creep planes, hashed every 8 frames.

  The insync hash in `sync.h:625` is too weak to use (positions and hp only).
- **Canonical form.** Pointers become object indices, so the C++ and Rust dumps compare byte for byte. On the first
  hash mismatch, both sides dump the full canonical state for frame *f−1* and *f*, and a diff tool names the first
  differing field.
- **Corpus.** The 7 ladder maps in `data/maps`, ≥200 1.16.1 replays covering all 6 matchups (action coverage), and
  random-legal-action self-play fuzzing (many seeds × 20k frames) for odd orders.
- **Unit-level differential tests** on pure functions run before the whole sim: region generation (20035) and
  contours, `pathfinder_find` on random queries (it is `const`), iscript stepping of every image type and animation,
  `reveal_sight_at`, and finder queries.

## 6. Rust workspace and milestones

| crate | job |
|---|---|
| `bw-data` | Loads MPQ, dat, iscript, lo and CHK; immutable `Global` + `Map` (tiles, regions 20035, contours, sight values 20912) |
| `bw-sim` | Pointer-free `Game` arena, `step()`, actions (port of actions.h), replay reader |
| `bw-oracle` | C++ OpenBW via `cc`, trace writer, trace diff CLI; production engine v0 |
| `bw-batch` | Thread pool: game-major, frame-minor; env API; action-delay FIFO; clone/fork |
| `bw-obs` | Obs schema; wgpu kernel reading arenas in place; CPU reference for parity |
| `bw-py` | PyO3 bindings for the batch env |

**M1 – oracle and data.** `bw-oracle` replays the corpus with full traces and per-subsystem timers, and runs
throughput in batch. `bw-data` reproduces `global_state` and `game_state` byte for byte (dat tables, iscript,
regions, contours, sight masks) on all 7 maps. *This proves* the harness and the hardest static code (region
generation), and scores the §3 cost model with a measured profile.

**M2 – economy bit-exact.** On every map, each player's 4 starting workers mine (a scripted gather) for 20k frames,
and the Rust trace matches on every frame, including `lcg_rand_state`. *This proves* iscript, worker orders, the
movement FSM, both pathfinders, the unit finder, vision, the RNG call order, and free-list index order. That is the
core shared by every game.

**M3 – full replays and speed.** 100% of frames match across ≥200 replays and the fuzz suite. `bw-batch` runs at
≥1.3× the C++ baseline per core with memcpy clone ≤50 µs. *This proves* the port is a drop-in replacement and
starts the lazy-counter and obs-kernel phases.
