# BW-lite status and handoff (end of session 1)

Design: `docs/bw_lite_design.md`. Roadmap: `docs/bw_lite_plan.md`. This file is the state of the work: numbers, what is
measured vs fitted, how to rerun every check, open issues, GPU status, and what L3 needs. Referee = `crates/bw-sim`
(bit-exact OpenBW). I own `crates/bw-lite` and the `lite-*` subcommands of `crates/bwctl`.

Build rule on this machine: `RUSTC_WRAPPER= ~/.local/bin/agent-build --light --cpu-cores 4 --max-wait 30 -- cargo build --release -p bwctl`
(the light slot queue can take 10+ minutes). The exact-damage audit needs a second build:
`... cargo build --release -p bwctl --features dmglog --target-dir target/dmglog`.

## 1. Code map

| path | what |
|---|---|
| `crates/bw-lite/src/lib.rs` | L1 core, `no_std`, integer only. Phases per frame: `lane_act` (orders, acquire, move, fire, due bullets) -> `lane_sep` (ground separation) -> `lane_damage` (verbatim `weapon_deal_damage` arithmetic) -> `lane_react` (retaliation). `Game::step` / `step_with` is the CPU driver. `Theta` = calibration knobs. |
| `crates/bw-lite/src/econ.rs` | L2 mining: closed-form per-worker cycle (trip from box distance and SCV speed, service, crowding n^2), `rate_fp8`, `enqueue`. |
| `crates/bw-lite/src/bot.rs` | L2 closed loop: the bench.cpp Terran macro policy on the lite economy (`Macro`, `BotParams`, `cell`). |
| `crates/bw-lite/gpu/` | rust-gpu kernel (`shader/`), `build_gpu.sh` -> `out/lite_l1.metal`. One 32-thread workgroup = one game, lane = unit, phases separated by barriers, same `lane_*` functions as the CPU. |
| `crates/bwctl/src/lite_tables.rs` | per-unit-type tables: iscript walks (attack timing, bullet init `sigorder`, walk speed), weapon rows. Uses `Assets::units` (per-map rows; they carry fixed-up acquisition ranges that `bw_data` rows lack). |
| `crates/bwctl/src/lite.rs` | fidelity harness, fitter, diagnostics. `l2.rs`, `econ.rs`, `lite_gpu.rs` = L2 and GPU drivers. |
| edits outside my crates | `crates/bwctl/src/micro.rs` (`load_with`, survivor hp in `Run`); `crates/bw-data/src/iscript.rs` (`ins_len`); `crates/bw-sim` feature `dmglog` (read-only damage log, noted in `docs/port_notes.md`). |

## 2. Gates, current numbers

Seeds: fit on 1-512, held out 513-1088 (golden seeds are 1-64). Defaults = `Theta::DEFAULT`.

### L1 (design section 6), held-out 513-1088, exact vs lite

| metric (threshold) | wraith_muta | mvz |
|---|---|---|
| win rate (<=5 pp) | 0.0 pp pass | 0.0 pp pass |
| survivors W1 (<=1.0) | 0.27 pass | 0.26 pass |
| survivor hp fraction (<=0.05) | **0.169 FAIL** (E 0.479, L 0.648) | 0.027 pass |
| time-to-kill median (<=10%) | 3.7% pass | 2.6% pass |
| IQR ratio ([0.8,1.25]) | 0.98 pass | 0.81 pass (barely) |

All 1088 seeds: wraith_muta hp fraction 0.164 FAIL, others pass; mvz all pass. L1 is **frozen**: mvz passes, wraith_muta
fails exactly one gate (hp fraction), documented in section 5. Not done from section 6: Lanchester sweep, cross-scenario
held-out maps.

Attack timing vs exact (`lite-tables`, dummy target): 6 of 7 PASS. The failing case (muta vs Overlord) is an artifact: the
Overlord flees after the first hit so the interval check is invalid; its first delay is within 1 frame.

### L2

| check | result |
|---|---|
| mining, base A (fit), 4-24 workers at 3/6/9 min | worst 2.5% (threshold 3%) pass |
| mining, base B (held out) | worst **7.0%** FAIL (N=4 and 6; 24 workers within 3.4%) |
| closed loop vs exact (48 seeds, bench.cpp macro policy, opponent idle), 5/7/9 min | supply +6/+14/+12%, marines +2/+20/+15%, depots +25/+16/+14%, minerals 50-70% low. 1 and 3 min: within 10-25% on counts (3-min marines -24%, depots -21%) |
| state injection (exact -> lite at 3k/6k/9k, 480 frames, 48 seeds) | supply: identical (28.0/64.7/104.8). marines: identical at 6000 (11.4) and 9000 (31.2). minerals: -17%, -21%, -4% (lite builds 0.3-0.7 extra depots per window). |

L2 gates not met: production/supply injection is exact, minerals are not within 5%, closed loop drifts at 7-9 minutes.

### GPU

Kernel compiles (rust-gpu -> SPIR-V -> SPIRV-Cross -> MSL). **Not yet run: no CPU/GPU verification, no frames/s.** See section 6.

## 3. Measured vs fitted

Measured / derived from data (do not refit):
- unit and weapon rows: damage, cooldown, ranges, dims, speeds, turn rates, armor/size (units.dat per-map rows).
- attack timing `t_dmg`, `t_lock`: walked from the iscript (`walk_attack`); bullet start-up `t_init` from the bullet Init
  script `sigorder` (`walk_signal`); bullet acceleration/top speed/forward offset from weapons.dat + flingy.dat; walk speed
  of iscript movers from the Walking animation (`walk_speed`).
- engine rules ported: damage arithmetic, 3/1/9-style bounce divisors (verified /1 /3 /9 against exact logs), bounce victim
  search (96 px square, box overlap, finder order = first in-area edge, excludes current and previous victim: verified, the
  third hit never lands on the first victim in either engine), 9-frame order timer, 16-frame AttackMove scan (`main_order_timer`
  15), retaliation (`on_hit_change_target`, ally radius 96 box-overlap), `activate_next_order` clearing auto target, distance =
  box gap (verified bit-identical to `units_distance`: `lite-geom`), `xy_length`, direction tables, counter-based RNG.
- L2: build times +1 (units) / +2 (buildings) frames after existence (exact, deterministic); order->building placed lag
  deciles, lost-order rate and accept delay, conditional on frame bucket x worker bucket (`measure_latency`, 24 seeds);
  supply is taken when production starts, queued units hold none (probe `lite-l2 --probe`).

Fitted (coordinate descent on seeds 1-512, `lite-fit`; current values in `Theta::DEFAULT`): `sep_k` 40, `walk_pct` 95,
`block_slack` 5, `fly_turn8` 4, `hit_margin` 4. `block` = 1, `aoe_r` 96, `box_find` 1, `bounce_first` 1 (finder order),
`halt_range` 1 are engine-rule switches, not fits. Off by default (tested, did not help): `air_k` (air repulse port),
`hyst`, `auto_latest`. MineParams `trip_a` 38, `service` 87, `crowd` 40, `start` 50 are fitted on mining base A only.

Calibration offsets that are NOT used any more: `fly_off`, `bounce_off`, `dmg_off` (= 0; replaced by the derived `t_init`).

## 4. Subcommands and how to run each check

All from the repo root; default map `data/maps/(2)Destination.scx`.

| command | what it checks |
|---|---|
| `bwctl lite-tables` | prints the lite tables; validates attack timing on bw-sim (dummy target); prints bullet and map-row data |
| `bwctl lite-fidelity --scenario wraith_muta\|mvz [--seeds N --seed-from F --theta k=v,...]` | the section 6 L1 table. Held-out run: `--seed-from 513 --seeds 576` |
| `bwctl lite-fit [--from 1 --n 512 --start k=v,...]` | coordinate descent over both scenarios; prints `FITTED Theta` |
| `bwctl lite-curve --scenario S [--every N]` | alive counts over time, exact vs lite |
| `bwctl lite-inject --scenario S [--every 24]` | L1 state injection: per-window position error and damage ratio (in-flight bullets are lost at injection, so short windows undercount) |
| `bwctl lite-drift` | free-run position error and stacking (nearest-neighbour distance), exact vs lite |
| `bwctl lite-targets` / `lite-auto` | target-rank statistics, post-kill reacquisition, auto-target state read straight from exact's unit fields, engagement distances |
| `bwctl lite-geom --scenario S` | lite box-gap distance vs `bw_sim::common::units_distance` over all pairs (expect 0 differ) |
| `target/dmglog/release/bwctl lite-dmg` | muta glaive and wraith missile damage-event audit (hit-index table, bounce ranks, attack rates). Needs the `dmglog` build |
| `bwctl lite-econ` | L2 mining: exact curves, fit on base A, held-out base B |
| `bwctl lite-l2 --seeds N` | L2 closed loop curves (1/3/5/7/9 min), exact vs lite |
| `bwctl lite-l2 --inject --seeds N` | L2 state injection at 3k/6k/9k; `L2_TRACE=<seed> ... --seeds 1` prints per-8-frame queue traces |
| `bwctl lite-l2 --latency` / `--audit` / `--probe` | order/placement/completion latencies; supply-block and builder audit at 5-9 min; does a queued unit hold supply |
| `bwctl lite-gpu --scenario S --batch B --reps R --label "..."` | GPU: verifies the first 512 games bit-exact against CPU lite, then times game-frames/s |

## 5. Open issues (in priority order)

1. **wraith_muta survivor hp fraction (0.169 vs 0.05).** Measured finding (`lite-dmg`): per-frame attack rates match
   (muta 2.86 vs 2.79 glaives per 100 frames; wraith 3.83 vs 3.77), the chain is 3 hits with /1 /3 /9 in both, but lite units
   die about 6-7% sooner (muta alive-frames per game 3012 exact vs 2810 lite, wraith 4114 vs 3864), so lite delivers 6-9%
   fewer attacks and survivors stay healthier. This is a **kill-pace** problem: who dies when, not damage per hit. Ruled
   out by test: range geometry, retaliation rules, ally radius, air repulse port, stop hysteresis, the finder-order bounce
   (which is the engine rule and slightly worsens the hp gate while matching the bounce-1 rank table), target tie-breaks.
   Unexplained: exact mutas' auto target is usually near them (rank 0-2 in ~80% of frames) while lite's is mostly far
   (rank 3+ in 56%), and lite fights ~30% closer (muta 85 vs 117 px center distance). The bounce-2 rank table still differs
   from exact (exclusion is correct: 0% bounce-back; candidate counts equal; possible measurement-timing artifact because
   lite ranks use pre-step positions). Next step suggested: step exact and lite in lockstep from the same injected state
   with in-flight bullets injected too (needs bullet state, not in the oracle trace) and diff the first frame where a death
   differs.
2. **L2 minerals and late-game depots.** Injection minerals 17-21% low at 6000 frames: lite starts 0.3-0.7 more depots than
   exact per 480 frames; exact's depot orders: 18.7 accepted per game but only ~10 depots exist at 9 min (~45% lost), vs the
   33-42% lost rate in the measured tables. Closed loop at 7-9 min: marines +15-20%, depots +14-16%. Exact is supply-blocked
   60% of 5-9 min with barracks 97% busy; builder use matches (0.91 vs 0.87 SCVs away).
3. **Mining base B anomaly.** Exact base B gives ~5% less income than base A at N=4,6 with near-identical depot-patch
   geometry; the box-distance model cannot see it (7.0% worst). Cause unknown (patch assignment or approach angles).
4. Minor: IQR ratio of mvz is 0.81 (edge of the gate); `lite-inject` window artifact; muta-vs-Overlord timing check.

## 6. GPU kernel status and the queued command

- Kernel: `crates/bw-lite/gpu/shader/src/lib.rs` (`lite_l1`), built by `crates/bw-lite/gpu/build_gpu.sh` (uses
  `spikes/rustgpu/.tools/bin/cargo-gpu`, `spirv-cross`; output `crates/bw-lite/gpu/out/lite_l1.metal`). Last build after the
  final lib change succeeded. rust-gpu restrictions already handled: no i64, no `Option<&T>`, `Theta` is passed as params[3..].
  The params array layout is in `lite_gpu.rs` and must match the `Theta` construction in the shader; any new `Theta` field needs
  both edited plus a rebuild of the metal.
- The host (`lite_gpu.rs`) reads the .metal at run time and the tables via `lite_tables::build`; it checks 512 games against
  the CPU reference bit-exactly before timing.
- It has never run: the GPU slot is held exclusively (limit 960 min) by an unrelated job. The queued command (started with `nohup`, log
  `/private/tmp/claude-501/-Users-nicholasbardy-git-bw-beast/74d44025-7967-4a04-9575-63924dbaf609/scratchpad/gpu4096.log`):
  `~/.local/bin/agent-build --gpu-burst --max-wait 480 ./target/release/bwctl lite-gpu --scenario wraith_muta --batch 4096 --reps 3 --label "contended: gpu-burst, other jobs on GPU"`
  It gives up after 480 minutes; requeue it, then run `--batch 16384` too, and an exclusive run for the headline number
  (`~/.local/bin/agent-build --gpu --max-minutes 10 "bw-lite L1 timing" -- ./target/release/bwctl lite-gpu --batch 4096 ...`).
  Label any contended run as contended. Baselines: 134k gf/s (10-core OpenBW micro), CPU lite on 10 threads is ~0.75-0.9M gf/s
  (measured, `lite-fidelity` header).
- Expected failure points if verification mismatches: workgroup memory races in the barrier sequence (act -> sep -> damage ->
  react), or `Theta` field order in params.

## 7. What L3 needs next

L3 (full game, design sections 2-5, 8) is **not started**. Prerequisites and plan:
1. Close or accept the L1 kill-pace gap (issue 1) before building spells and army fights on top of it.
2. L2 on the real economy: workers that actually move between patches and depots are not modelled; `bot.rs` is a single-base
   Terran macro model with measured latency tables. Extend to Zerg and Protoss production (larva, warp-in, creep/psi), gas, multiple
   bases, and pathing delays; each as a measured table or ported rule, scored by injection first.
3. Slot classes, wake frames and the threadgroup-per-game kernel (design section 2): L1 kernel is one simdgroup; L3 needs 512 slots,
   spatial hash and ~6 barriers per frame. Region next-hop pathing table from `bw-data::regions`.
4. Ground collision beyond the box-block model (choke flow), spells subset, fog, observation kernel, `Wait`.
5. Fidelity tests per mechanic against exact before it is kept (rule in `docs/bw_lite_plan.md`).
6. A real GPU number for L1 first (section 6): everything in the throughput plan rests on it.
