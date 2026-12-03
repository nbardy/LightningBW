# Golden trace: what both engines record, per frame

Defined by wave 1 (`crates/bw-sim/src/hash.rs`); `docs/openbw_study.md` section 5 is the motivation. The C++ oracle
(`bw-oracle`) and `bw-sim` (CPU and GPU lanes) must emit byte-identical records. The record is a *digest*; on the first
mismatching frame both sides dump full canonical state for frames f-1 and f and a diff tool names the first differing
field.

## 1. Hash function

FNV-1a over **u32 words**, not bytes: `h0 = 0x811c9dc5`, `h = (h ^ w) * 0x01000193 (mod 2^32)`. Signed values are
reinterpreted (`as u32`); `NIL`/null pointers hash as `0xFFFF` (a u16 `NIL`, widened). Booleans are 0/1.

## 2. Record (one per frame, after `next_frame`; 12 little-endian u32 words)

| word | field | meaning |
|---|---|---|
| 0 | frame | `current_frame` |
| 1 | lcg | `lcg_rand_state` |
| 2 | total_random_counts | `total_random_counts` |
| 3 | players | FNV over players 0..11 in order: `current_minerals`, `current_gas`, then for i in 0..3 `supply_used[i]`, `supply_available[i]`, then the 61 `upgrade_levels`, then the 44 `tech_researched` (0/1) |
| 4 | units | FNV over `unit_hash(u)` of each unit of `visible_units`, then `hidden_units`, then `dead_units`, in list order |
| 5 | bullets | FNV over `active_bullets` in list order: slot (bullet container position = flingy slot - UNIT_CAP; OpenBW `index == 0 ? 0 : 100 - index`), `bullet_state`, position x, y, `bullet_target` slot (NIL if none), weapon type id, `remaining_time` |
| 6 | tiles | 0 unless `frame % 8 == 0`; else FNV over every map tile in index order: `visible`, `explored`, `flags` (u16) |
| 7..11 | counts | units in visible, hidden, dead lists; active bullets; active thingies |

`random_counts[256]` (per call-site) is emitted as a second, optional record only in builds with the `trace` feature
(oracle: the existing `random_counts` array); it is what names the subsystem when `lcg` first diverges.

## 3. `unit_hash(u)`

FNV over these words, in order (`slot` is the container position, **not** OpenBW's `unit_t::index`; the oracle prints
`pos = index == 0 ? 0 : 1700 - index`, see `ids.rs`):

`slot, unit_type, owner, order_type, order_state, main_order_timer, order_process_timer, secondary_order_type,
secondary_order_state, secondary_order_timer, movement_state, exact_position.x, .y, velocity.x, .y, heading,
current_speed, hp, shield_points, energy, ground_weapon_cooldown, air_weapon_cooldown, spell_cooldown, status_flags`,
then the path: `NIL` if `u->path == null`, else `state_flags, next.x, next.y`; then `unit_finder_bounding_box` (from.x,
from.y, to.x, to.y); then the sprite: `NIL` if `u->sprite == null`, else for each image of `sprite->images` in list order
`image_type, program_counter, wait, frame_index, offset.x, offset.y`, terminated by the word `0xFFFFFFFE`.

`order_type`, `unit_type`, `secondary_order_type` are dat ids. `hp`, `shield_points`, `energy`, velocity, exact_position,
`current_speed` are raw fp8. `program_counter` is the index into bw-data's flat iscript `program` (same numbering as
OpenBW's `iscript_t::program_data`, pc 0 = null).

## 4. Trace file

`golden/<name>.bin`: header `"BWT1"`, `u32 n_frames`, then `n_frames` records of 12 u32. Frame 0 is the state after
`game_init` and before the first `next_frame`. Action streams are applied before `next_frame` (replay.h:229) and are
recorded in a sibling `<name>.actions`.
