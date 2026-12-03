# BW-lite fidelity-first roadmap

Goal (owner): as close to real Brood War as possible while running blazing fast. The exact engine (`crates/bw-sim`,
bit-exact OpenBW) is the referee: **no mechanic enters BW-lite without a fidelity test against it**, and no mechanic
stays if its fidelity-per-cost is below threshold. Companion to `docs/bw_lite_design.md` (architecture, section 6 metrics).

## Rule for keeping a mechanic

Define the loss `F` of design section 6 (mean over metrics of `clamp(1 - |d|/threshold, 0, 1)`) on the scenario family
where the mechanic matters. Measure `gain = F(with) - F(without)` against exact, and `cost` = lane-instr and DRAM bytes
per live object-frame (the design's L3 budget: 39 lane-instr and 370 B per object-frame at 2000x; 770 instr at 100x).

Keep iff `gain / (cost / budget_share) >= 1` where `budget_share` is the mechanic's allowed slice of the 2000x budget
(listed below), or the mechanic is *required* to meet an acceptance row (then it is kept at its cheapest model that
passes). Costs below are estimates until the row says "measured".

## Mechanics

| mechanic | model | est. cost (lane-instr / DRAM B per frame) | est. fidelity gain | fidelity test vs exact | verdict |
|---|---|---|---|---|---|
| attack timing, cooldown jitter, damage arithmetic | iscript-derived `t_dmg/t_lock`, verbatim `weapon_deal_damage` | ~60 per attacking unit-frame / 0 (registers) | first-order: without it win rate off by 20+ pp | `lite-tables` dummy test (first damage frame within 1, mean interval = cooldown + 0.5) | keep (L1, done) |
| target acquisition (nearest, 16-frame scan, retaliation `auto`) | port of `find_acquire_target`, `on_hit_change_target` | ~30 per unit-frame (32-lane loop) | large: sets focus-fire and who wins | L1 survivors W1, ttk | keep |
| air repulse / muta stacking | measured in L1: soft repulse `air_k` (0 = stacks) | ~25 per flyer-frame / 0 | highest policy risk (design section 4); measure in L1 sweep | L1 wraith/muta metrics with `air_k` swept; state injection of muta clumps | keep if `air_k > 0` beats 0 by >= 0.05 F, else drop |
| ground collision / surround | Jacobi box separation, `sep_k` | ~40 per ground unit-frame | decides melee surround and ling flow | L1 mvz metrics; Lanchester sweep | keep |
| choke flow / pathing | region next-hop table + occupancy speed penalty | ~15 per mover-frame, 2-12 MB shared table (cached, not per frame DRAM) | needed on any non-open map | exact choke-crossing time for N units, N = 4..48 | keep at L3 |
| mining incl. mineral walk | D/D/1 patch queue (L2); collision-free walk later | ~5 per worker-frame amortized (sleeping legs) | income within 3% needed for every economy metric; walk adds worker-targeting fidelity | minerals at 3/6/9 min for 1..24 workers on 1..3 bases | keep queue (L2); walk only if worker-harass metrics demand it |
| production, larva, supply, build orders | event timers (wake frames) | ~0 (wake-driven), 64 B per structure | exact build-order frames needed | standard build orders within +-1% frames | keep (L2) |
| spells (stim, siege, storm, cloak/detect...) | table of effects, ported arithmetic | ~100 per cast, rare | large per spell on tech matchups, zero on others | per-spell dummy test + scripted bot v bot | keep the L3 subset; drop the rest |
| transports | slot-in-container flag | ~10 per load/unload | small, rare | drop-play scenarios | defer to L3.1 |
| high ground / fog | per-map height grid; sight discs | ~12 per unit-frame; 16 KB grid shared | high-ground miss 120/256 is large in ground fights; fog needed for obs | uphill-attack dummy test; vision parity | keep high ground (cheap), fog at L3 |

## Staging, each with fidelity and frames/s measured

1. **L1 (done here):** combat micro on 32 lanes; CPU reference, `bwctl lite-fidelity`, GPU kernel, `bwctl lite-gpu`.
2. **L2:** economy and production, threadgroup per game; acceptance = design section 6 L2 rows.
3. **L3:** full melee; acceptance = section 6 L3 rows.

Each stage reports fidelity (exact vs lite on 64 golden + 1,024 seeds) and game-frames/s against the C++ OpenBW
baselines (134k micro, 81.7k full TvT on 10 cores).
