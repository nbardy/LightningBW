# Sprint 1 unified state and policy ABI

## Layout

| Record | Bytes |
|---|---:|
| Slab header | 512 |
| Player record | 192 |
| Dynamic entity row | 96 |
| Mutable map resource | 16 |
| Ten 128² bitplanes | 20,480 |
| Queue node | 16 |
| Timed event | 32 |
| Reference 128-row slab | 48,128 |
| Reference 256-row slab | 60,416 |
| Dense observation page | 47,504 |
| Action command | 48 |
| Four-command action packet | 192 |

The serialized slab uses game-major storage with 24 contiguous entity word planes. The CPU can grow past the fixed buckets and expand its queue, event and extension pools. The initial 4,096-byte extension arena is part of the reference allocation. Exact projections can exceed it because they retain versioned unit, path, status and projectile continuation records. The current GPU encoder supports up to 2,048 entity rows per game.

The projector builds source-slot and generation identities before resolving links, including attached turrets outside the normal unit lists. Resource footprints and map positions live in the static map. The exact projector also retains the live simulator unit for each attached resource, so commands can address its source identity. Stacked mineral patches share static geometry and retain distinct live identities. Active projectiles are scheduled for their next exact tick and retain their lifetime, trajectory and script continuation. Their eventual impact can depend on homing, bounce and iscript evolution. The exact simulator checkpoint retains restart ownership. The detection plane samples detector coverage at visible tile centers. Individual entity detection retains the simulator's exact per-entity flags.

## Player view

The encoder filters visibility before it assigns token ranks. The sidecar carries one-based observer-local ranks across pages. The decoder binds these ranks to exact handles at the observation's epoch, frame, map and POV. It rejects an invalid packet as a whole and rejects commands against terminal observations. Callers set epoch and elapsed-frame metadata at the decision boundary. Scalar slots 0–4 carry engine ID, engine mode, page index, page count and total visible tokens. Slot 17 carries the POV.

The two encoders use a square tile domain with side `max(64, width, height)`. Output cells group native tiles by integer division and pad the unused area. Visible, explored and visible creep use OR reduction. Static terrain uses maximum height and quantized walkable coverage. Density counts saturate at 255. The resource channel sums visible amounts in increments of 16 and saturates at 255. Enemy-private fields carry the fixed `-1.0` value. Source masks and target classes use observable facts. Final action legality remains with the engine.

## Verification

| Snapshot | Frame | Entities | Resources | Queue nodes | Active events |
|---|---:|---:|---:|---:|---:|
| At rest | 0 | 168 | 138 | 0 | 0 |
| Wraith vs. mutalisk | 2 | 168 | 138 | 5 | 3 |
| Marine vs. zergling | 22 | 168 | 138 | 6 | 3 |
| `tt_1` under fog | 6,000 | 216 | 138 | 72 | 13 |
| `tz_1` under fog | 6,000 | 190 | 138 | 64 | 8 |
| Synthetic overflow | 0 | 269 | 138 | 0 | 0 |

The CPU acceptance run verified identity and fixed-point field round trips, projectile continuations, cargo links, a separate attached turret, psi, detection, an 80,000-unit resource balance and a typed error for an invalid reference. All four hidden-enemy mutations across both recorded melee fixtures and both POVs changed **0 bytes** per 47,504-byte page. The action checks passed for pixel movement, build tiles, cross-page targeting, terminal frames and stale epochs. The overflow fixture emitted local handle 257 at the start of page two.

The optimized release build and full release workspace suite passed, including `layout_and_lists`. The native WGSL passed Naga parsing and validation. `bwctl abi-bench --cpu-only` runs the CPU checks without GPU admission.

## M4 encoder pricing

Astra's single-view 128-row model charges 91,536 logical bytes per encoder decision. At 80 GB/s the estimate is 1,144.2 ns per decision, or 143.03 ns per represented BW frame at K=8 and 47.68 ns at K=24. That implies encoder-only ceilings of 6.99M and 20.98M represented game-frames/s. These ceilings exclude simulation, policy and action transport.

The timing fixture uses a resident batch, 128 live dynamic rows, 160 resource rows, one map, one POV, one page and 20 dispatches per batch. The timestamp covers the encoder pass. Effective GB/s uses Astra's logical ledger. Physical DRAM traffic depends on the GPU caches and accessed fields. Wall time includes submission and synchronization. The harness warms separately and reads back only during parity checks. A production learner handoff was outside the measured path.

The optimized release binary ran on Apple M4 with other GPU work active. Both POVs matched the CPU byte-for-byte across **32 pages (1,520,128 bytes)**, covering the six main snapshots, fog mutations, terminal and reset pages, and the 128-row timing reference.

| Batch × dispatches | GPU ms | Wall ms | Effective GB/s | GPU ns/decision | K=8 ns/gf (M gf/s) | K=24 ns/gf (M gf/s) |
|---|---:|---:|---:|---:|---:|---:|
| 1,024 × 20 | 74.323 | 92.077 | 25.22 | 3,629.0 | 453.63 (2.204) | 151.21 (6.613) |
| 4,096 × 20 | 367.412 | 377.019 | 20.41 | 4,485.0 | 560.63 (1.784) | 186.88 (5.351) |

The table reports totals across 20 dispatches. Device time per dispatch was 3.716 ms and 18.371 ms, respectively. GPU time per decision was 3.17× and 3.92× Astra's modeled latency. An earlier contended burst verified 24 observation pages on the same WGSL and measured 6,158.0 and 4,910.4 GPU ns per decision. The release timings are contention-labeled and leave Astra's exclusive-device forecast untested.
