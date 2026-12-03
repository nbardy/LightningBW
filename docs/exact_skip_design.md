# Exact event skipping in bw-sim

**By count the premise holds**: 75-78% of
unit-frames in the TvT/TvZ recordings only count down, and skipping them removes 3.8x of the unit steps. **By time it
does not**: those steps cost 11-15% of frame time. Movers (path following, pathfinding, collision, unit-finder
reinsert, vision) take the rest. Exact skipping alone gives at most 1.15-1.2x on CPU. 3-5x needs cheaper movers,
which is a different project (last section).

## Instrument (`--features profile`)

`crates/bw-sim/src/prof.rs` runs two deterministic passes over the same replay:
1. **Classify.** `CpuMem::wr` reports every write that changes a value. Each per-entity call in `frame.rs` is
   bracketed and labelled by its effect: `noop` (writes nothing), `timer` (only countdown words of its own unit, or
   an image `wait`), `regen` (also its own shields, energy or hp), or `work` (anything else, including the LCG
   words). The call also gets **pred** when its idleness was knowable *before* the call from cheap state
2. **Time.** No write tracking. Each call is timed with `mach_absolute_time` and charged to its taped label. The
   empty-bracket clock cost is subtracted; inclusive sub-timers cover pathfinding, collision, finder, vision.

```
cargo build --release -p bwctl --features profile --target-dir target/prof
BWSIM_PROF_FRAMES=dir target/prof/release/bwctl replay-cmds --prefix data/parity/tt_1 --races tt --seed 1 --time-only
target/prof/release/bwctl micro --scenario mvz --seed 1
```

Run on all 33 recordings and both micro scenarios. **pred was never wrong** in any of the 35 runs.

## Classification

(a) pure countdown: can be jumped or made lazy. (b) matters only when an input changed: dirty-flag skip.
(c) must run. Shares are the mean over 12 tt / 12 tz games, as a percentage of instrumented frame time.

| per-frame update | bwgame.h | class | idle calls (tt / tz) | time in idle calls | skip rule |
|---|---|---|---|---|---|
| order-timer reload (every 150 / 300 frames, by list position) | 12880-12899 | (c) global | - | ~0 | must stay. It rewrites every unit's `order_process_timer`, so it is a forced wake for any sleeping unit |
| `update_unit_movement` → `execute_movement` | 12407, 12085 | (b) idle states, (c) movers | 86% noop / 85% (`UM_Lump` 11985 is `return false`: 152 neutrals per frame) | 2.8% / 2.6% | skip `UM_Lump` when it is not a fog frame and there is no subunit (`UM_Dormant` is 97% noop but not provably). Movers (`UM_FollowPath`, ~22/frame) are 37% / 48% of frame time |
| fog refresh on `update_tiles` frames (`refresh_vision`) | 12369, 12311 | (b) | 1 frame in 100 | Vision 4.8% / 4.0% | it is an AND into `tile_visible` and so does not depend on order. Static units' contribution can be cached as a mask |
| `update_unit_sprite` / `update_thingy_visibility` | 12465, 12439 | (b) | 99.9% noop; 59% / 61% provable | 2.9% / 2.4% | **implemented**: key (sprite, type, position, visibility_flags, fog epoch), trusted on the next frame only |
| cloak / detector block | 12924-12960 | (c) | cloaked units only | ~0 | - |
| `update_unit_values` | 1209-1252 (+1088 every 8 frames) | (a) | 100% timer / 99% timer + 1% regen | 2.2% / 2.0% | closed form: store expiry frames, materialize on read; the 8-frame status tick is the wake |
| `execute_main_order`, first and second switch | 7624-7757 | (c) | per-frame orders (build, morph, research...) | in work | - |
| `execute_main_order`, timed third switch | 7758-8151 | (a) | pred 93% / 91% (gate `order_process_timer != 0`, plus `order_Nothing` 4272 with an empty queue) | 2.0% / 1.6% | 1-in-8 gate; sleep until the timer reaches 0 |
| `execute_secondary_order` | 8407-8446 | (b) | 97% / 98% noop (`Nothing` has no handler) | 1.7% / 1.5% | skip by type; `Train` is a countdown (a) |
| `iscript_execute_sprite` | 15201, 14638 | (a) waiting, (b) follower, (c) running | 47% of images `wait > 0`, 44% fixed point, 9% run | 3.8% / 3.2% | **implemented (a)**: inline `wait -= 1`. Follower fixed point: `L: wait 1; followmaingraphic; goto L` whose frame already equals the main image's writes nothing |
| `update_hidden_unit` | 12656 | (a) | 96% timer | 0.4% / 0.2% | as values |
| `update_dead_unit`, bullets (`bullet_execute` 14340), thingies | 12801, 12980, 13004 | (c), (c), (a) | bullets 100% work; thingies 99.5% timer | <1% | - |
| `recede_creep`, triggers (31-frame cadence), disruption web | 13022, 13106, 12828 | (a)/(c) global | - | <0.05% | - |

**RNG.** No (a) or (b) path draws: the LCG words are classified `work`, and pred was never wrong. Draws come only from (c) paths, which keep their order.

## Measured counts (all 32 non-trivial recordings)

- Units per frame: ~207; ~150 are neutral resources that only tick `cycle_counter`.
- Effect-busy unit-frames: 21.8% tt, 24% tz, 28% zz. Not sleepable (every site idle *and* predictable, sprite pass
  excluded): 25% tt, 28-29% tz, 34% zz. Micro scenarios: 15.5% wraith_muta, 16.5% mvz.
- Sleep lengths: 85% of sleepable unit-frames fall in runs of 64 frames or more, and none in runs of 128 or more.
  Wakes: the fog frame (every 100) and the order-timer reload (every 150).
- Where the time goes (instrumented, tt / tz): movement work 37% / 48%, of which `unit_path_to` (inclusive) is
  15% / 29% at 24 calls per frame; unit-finder reinsert 4.4% / 3.5%; unit collision 2.8% / 2.2%; vision 4.8% /
  4.0%; running iscript 2.8% / 2.0%; order work 2.8% / 3.2%.

## Predicted speedup

The instrumented passes inflate small calls by about 3 ns of bias each, so the 14.7% (tt) and 12.3% (tz) of
predictable-idle time is an upper bound. Corrected, it is about 10-13% of an uninstrumented frame.

- **CPU, per-site skips (all rows above): 1.10-1.15x.** A whole-unit sleep with lazy timers also removes the
  per-unit list walk and the calls into each site, about 5% more, so **at most ~1.2x**.
- **The two skips implemented here:** the sprite skip removes ~60% of 2.4-2.9% and the image fast path removes the
  call and state loads for ~200 waiting images per frame. Predicted 3-5% together. Measured below.
- **GPU (one lane per game, 32-lane tile).** Per-unit skipping in lockstep helps only when unit slot *k* is idle in
  all 32 lanes. With 25% of units busy per lane that has probability about 0.75^32 = 1e-4, so it is worthless. No
  frame had zero busy units across a tile (0 of 14,400), so a tile-wide "next event frame" sweep never skips a
  whole frame either. What does work is **per-lane compaction**: each lane walks only its awake units, so the trip
  count is the busiest lane's count. On a 32-game tile (tt + tz + zz + tp + pt + zp) that is 3,127,584 trips down to
  1,085,719 (**2.9x fewer**; 3.6x on tt only). But each remaining trip is a divergent mover, so time is bounded as on CPU.

## Implemented (`--features skip`; default in bwctl, off in the rust-gpu build)

1. `skip.rs` `update_unit_sprite`: a per-unit key, kept outside the hashed state in `GameState::skip`. Fog changes are
   stamped per strip of 16 tiles; the key holds the tiles it read and the pixel window that selects them.
2. `iscript_execute_sprite`: when an image has no cloak or warp modifier and `wait != 0`, the loop does
   `wait -= 1; continue`. That is exactly the first branch of `iscript_execute`.
3. `skip.rs` `tick_dormant`: whole-unit sleep for neutral and idle units. No lazy timers: the three countdowns are
   still written every frame, so the hashed state is identical.

Caches follow typed writes, the memory generation and the tables address (module doc of `skip.rs`). Current numbers
are in `docs/exact_cpu_turbo_report.md`; the measurements below are from the first two skips only.

Verification: `replay-cmds` (golden hash compared every frame) MATCHes on **all 33 recordings** (tt 1-12,
tz 1-12, zz 1-3, tp 1-3, pt 1, zp 1, pp 1), and micro `--check-seeds` gives 64/64 for wraith_muta and 64/64 for mvz.

Timing: **inconclusive.** I ran an interleaved A/B over tt 1-3, tz 1-3 and zz 1, 5 repetitions each, taking the
minimum per game. The baseline was the pre-change binary; `skip` was built before the concurrent rust-gpu edits.
The machine was saturated (85% CPU budget held by other jobs), so games took 2.0-3.2 s instead of the clean
0.33 s, and the ratio per game ranged from 0.76x to 1.22x (total 0.987x). The predicted 3-5% is far below this
noise. Re-measure on a quiet machine with `--gpu --heavy` exclusivity.

## Implementation order (next steps)

1. **Follower-image fixed point.** 44% of images. Needs a per-pc "fixed-point loop" bit precomputed into `Tables`
   to beat the cost of simply running the loop.
2. **Idle movement states** (`UM_Lump` etc., outside fog frames): a one-line exact early-out.
3. **Lazy timers** (main/secondary order timer, cooldowns, `cycle_counter`, image `wait`): store expiry frames and
   materialize them on read (`hash.rs`, readers). Enables whole-unit sleep (wakes: fog frames, order reloads,
   status ticks, commands, damage). The only route to ~1.2x; invasive, so do it after the GPU layout settles.
4. **Fog frames:** a cached vision mask for static units (order-independent AND), about 4-5%.
5. **For 3-5x, make movers cheaper** (not a skip): `unit_path_to` / `pathfinder_find` is 15-29% of frame time at
   24 calls per frame; then finder reinsert, collision, vision. On GPU: per-lane compaction, then bucket movers
   by movement state.
