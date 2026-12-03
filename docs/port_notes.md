
## Group D shared changes
- `orders_build_production::can_place_building` and `get_building_at_center_position` now take `&mut GameState` (were `&`): the finder range-for protocol mutates the search depth counter and visited flags. Callers with `g: &mut` are unaffected.
- `unit::build_queue` / `build_queue_limbo` convention: front-aligned, empty slot = `unit_types::None` (228). Unit creation (group E) must fill both arrays with `None`; zeroed memory would read as five Terran Marines. Accessors: `orders_build_production::{bq_len, bq_get}`.
- `orders_worker::find_mineral_field`: `unit_long_path_distance` is `&mut` (pathfinder scratch), so it cannot run inside the finder's `Fn(&GameState)` predicate. The pure filters stay in the search; the long-path test runs on the nearest hit and rejected hits are excluded and re-searched (cap 32, else `Invariant` failure). Same result as one C++ search.
- Intrusive lists have no sentinel: C++ `link.first != nullptr` ("is linked") is `prev != NIL || list front == node` (`order_InitializePsiProvider`).

## Group F shared changes

- `layout.rs`: new table `command` (`CMD_CAP` = 32 slots x 12 words: kind, owner, a[4], units[12]) after `map`; `GAME_WORDS = command::END`. It is the per-game player-command buffer. `kind == 0` = empty; the env fills slots 0.. via `actions::push_command`, and the step driver calls `actions::apply_commands(g)` right before `frame::next_frame` of the first frame of a policy step (OpenBW runs `execute_actions` there). Commands run in slot order, so `Select` then `Order` pairs work as in a replay.
- `actions::on_unit_deselect(g, u)` (virtual hook in C++, bwgame.h:3381, 16207, 17069): group E must call it wherever C++ calls `on_unit_deselect(u)` (destroy, hide, load).
- `actions::decode_action` now takes the state (`decode_action(g, bytes, owner)`): unit ids resolve through `get_unit_2`. `get_group_move_pos` takes `&GroupMove`.
- `unit_finder`: searches are read-only (`&GameState`). `find_units*` returns a `FinderSearch`; iterate with `unit_finder::finder_next(g, &mut s)` (NIL at end, no close step). The C++ `unit_finder_visited` dedupe is replaced by an equivalent stateless test, so group A's flag-based `fs_open/fs_next/fs_close` yields the same order and the two may nest. `find_nearest_unit*` take `&GameState` and a `Fn(&GameState, UnitId) -> bool` predicate.
- `actions` calls `orders_build_production::{bq_len, bq_get}` for the build queue.

## Group B shared changes

- `types.rs`: `Pathfinder::short_path` is `[Xy; PF_SHORT_MAX]` (new const, 250) instead of `[Xy; 50]`. `pathfinder_find_short_path` can emit up to 250 waypoints (its `all_nodes` cap); `path_progress` trims to <= 48 before storing in `layout::path` (50 entries), exactly like C++ (bwgame.h:10829-10846).
- Signature changes inside pathfinding (all callers pass `&mut` which coerces where `&` is now taken):
  `pathfinder_unit_can_collide_with{,_2}` take `&GameState` / `&Pathfinder` (were `&mut`); `pathfinder_find_long_path{,_2}`, `long_path_distance`, `unit_long_path_distance` take `&mut GameState` (the long A* writes `region_scratch::pathfinder_node`); `pathfinder_adjust_target_pos` / `pathfinder_adjust_destination` take `&GameState`.
- Region helpers (pub, in pathfinding.rs): `region_row`, `region_walkable`, `region_walkable_neighbor(g, r, i)`, `region_non_walkable_neighbor`, `region_pathfinder_flag`/`set_`, `region_pathfinder_node`/`set_` (value = node index + 1, 0 = null), `region_center`, `region_area`, `sprite_pos`, plus pure `bxy_add/bxy_sub/bxy_len/bto_fp8/bto_xy`.
- Region generation (`regions_create`, split tiles, contours) is NOT in group B: port_map assigns it to bw-data (`tables::MapView`). Pathfinding reads `MapView::{tile_region_index, regions, neighbors, split_regions, contours}` only.
- `pathfinding_short.inc.rs` is `include!`d by pathfinding.rs (the 1140-line `pathfinder_find_short_path`).
- `game::paths_allocated` is the C++ `st.paths.size()`; cap is `PATH_CAP` (256, C++ 1024): exceeding it raises `CapExceeded{Path}`.
- `unit::path` must be `NIL` (not 0) for units with no path at game init.

## Group A shared changes (orders_combat, collision_repulse)

- `types.rs`: `PriorityTargets.ids` is `[UnitId; 16]` (was 8). It holds only the first non-empty priority bucket (the only one any caller reads); C++ keeps 6 buckets of 16.
- Signatures that gained `&mut GameState` because a finder search writes `unit_finder_visited`: `collision_repulse::{get_largest_blocking_unit, is_blocked, collision_get_slide_free_direction}`, `orders_combat::{get_default_priority_targets, find_acquire_target}` (`find_acquire_random_target`, `check_unit_collision` were already `&mut`).
- Finder iteration protocol, pub(crate) in `collision_repulse.rs`: `fs_open(g, area, expand) -> FinderSearch`, `fs_next(g, &mut s) -> UnitId` (NIL at end), `fs_close(g, &s)` (must run on every exit; it clears the visited bits and releases the depth slot). Group F's `find_units*`/`find_unit*`/`find_nearest_unit*` can be written on top of these. Group A does NOT call `unit_finder::find_units`; it calls `find_unit_noexpand` and `find_nearest_unit_3` with `Fn(&GameState, UnitId) -> bool` predicates only.
- Also pub(crate) in `collision_repulse.rs`: `spos` (u->sprite->position), `fpos` (flingy position), `utype`, `uis` (unit_is for a unit), `f_lower/f_upper` (finder edge-array bounds).
- `unit_target_is_enemy` lives in `collision_repulse` (bwgame.h:8542), not `common`: `weapons_bullets_damage.rs` calls `cm::unit_target_is_enemy`, which does not exist (use `cr::`).
- `order_*`/`set_unit_order*`/`queue_order*` take `OrderTarget` by value; `order_done(g, u, ot)` callers pass `OrderTarget { pos: xy(0,0), unit: NIL, unit_type: unit_types::None }` for C++ `{}`.
- Order queue nodes come from `game::free_orders` (pre-populated by game_init; `create_order` raises `CapExceeded{Order}` when empty, C++ would return nullptr). `remove_queued_order` pushes back with the insert-at-position-1 rule.
- `update_hidden_unit`: the C++ subunit recursion is an explicit chain (depth <= 4, deepest first), `iscript_unit` set per level as the nested thingy setters would.

## Group E shared changes (common, unit_lifecycle, game_init)

* `tables.rs`: `MapUnitRow` gained `valid_flags`, `valid_props` (UNIT chunk; hp/shield/energy/resources/hallucination/invincible
  overrides need them). New `MapThingRow` and `MapView::things` (THG2 entries, created in file order before UNIT; doors and sprite
  doodads consume unit/thingy slots and RNG, so slot indices depend on them). New `MapView::force_flags: &[u8;4]` (FORC flags, bit 8 =
  shared vision). `tests/layout_smoke.rs` updated for the new fields. bw-data's map loader must fill them.
* `game_init::Setup` + `load_map_data(g, &Setup, initial_processing)`: mirrors `setup_info_t` and the effect of `setup_f`
  (`controller_override` / `race_override`, -1 = keep the map's value). Melee only: `use_map_settings` (victory_condition == 0 &&
  tournament_mode == 0 && starting_units == 0) raises `ErrorFlag::Invariant` (UNIS/UPGS/TECS/PUNI/UPGR/PTEC/MASK/TRIG are not in
  `MapView`). Start locations are taken from the UNIT rows (`Special_Start_Location`), `MapView::start_locations` is unused.
  Map data is read from `MapView` (`initial_tile_flags/mega` are copied; the 3 bottom-row mask passes are re-applied, idempotent).
  `Setup::lcg_seed` is written right after `reset` (OpenBW: 42); unit creation consumes RNG so it must be set here.
* `game_init::prepare_unit_rows(units, weapons) -> (max_w, max_h)`: the table half of `reset()` (pos_coord clamps,
  `target_acquisition_range` raised to weapon ranges). Run it once on the per-map `UnitRow`s before building `Tables`.
* `game_init::init_empty` now sets every unit's `order_type = orders::None` (null `order_type`); `common::unit_dead/unit_dying`
  treat `None` as dead like `!u->order_type`.
* `common::get_unit_strength(g, u, ground)` added (bwgame.h:849; needed by set_unit_hp/complete_unit/reinitialize_unit_type).
* `unit_lifecycle::on_unit_deselect(g, u)` (actions.h:91 override: removes `u` from `player::selection` of players 0..8) is defined
  here because unit_lifecycle calls it; `on_unit_destroy`, `on_kill_unit`, `play_sound`, `display_last_error_for_player` are no-ops.
* `unit_lifecycle::find_unit_placement{,_2}` now take `&mut GameState` (they write `game::last_error = 60`).
* `game_init::player_slot_active(g, n)` added (bwgame.h:18959).
* build_queue convention (layout has no length word): `unit::build_queue[0..5]` is `unit_types::None`-terminated; empty = slot 0
  is `None`. `initialize_unit` fills both queues with `None`. Group D must keep that.
* carrier and reaver share `unit_union::carrier_*` (inside/outside lists linked by `fighter_link`).
* `get_unit_2(g, id)` handles 16-bit `unit_id` (5 generation bits); there is no 32-bit variant yet.

### Non-obvious faithful quirks kept
`psionic_matrix_link.first` / `cloaked_unit_link.first` are the PREV pointers (checked non-null, so a list head is never removed);
`unit_pos_is_bordering_target` adds `dimensions.from.y` to `bb.to.x` (original bug); `1_fp8` is raw 1 (hp_construction_rate, reinit hp).

## Group C shared changes
- `tables.rs`: new `ImageGeom` (GRP width/height/frames and lo-offset CSR tables by image type) and `Tables::geom`. OpenBW keeps
  these in `global_state::image_grp/image_lo_offsets`; the sim needs them for `iscript_execute` (playframtile, engset),
  `get_image_map_position`, sprite width/height, damage overlays and shield effects. bw-data's loader must fill it
  (layout in the doc comment; `ImageGeom::EMPTY` for tests). `tests/layout_smoke.rs` updated for the new field.
- `iscript_execute(.., state, noop, ..)`: with `!noop` the image's own fields are the state (C++ aliasing); callers may pass
  any `IscriptState` (use `iscript::image_iscript_state`). `noop` callers (update_unit_speed) pass a local copy.
- `weapons_bullets_damage::get_unit_strength` (bwgame.h:849, not stubbed in the port map) is implemented here; common's
  `set_unit_hp` should call it.
- Unit-finder loops use `unit_finder::find_units[_noexpand]` + `finder_next` through `wbd::fs_open/fs_next/fs_close`.
- OPEN: call-graph cycle iscript_execute -> bullet_hit/melee/run_to_idle/fire_weapon -> kill_unit -> sprite_run_anim ->
  iscript_execute (OpenBW recurses; GPU build needs an explicit continuation stack). Also `create_hallucination` /
  `make_unit_hallucination` were split into non-recursive cores (reaver scarabs only).
- `get_image_lo_offset` (the `&GameState` stub) returns (0,0) on a missing lo entry; group-C code uses `sprites_images::lo_offset`,
  which flags `ErrorFlag::Invariant`.

## Group G shared changes

- New `bw_data::regions` (crates/bw-data/src/regions.rs): `MapGeometry::build(&Map, &Tileset, &units, &weapons)` ports `regions_create` (+`get_new_region`, split tiles, contours), `generate_sight_values`, `calculate_unit_strengths`/`get_unit_strength` and the tile-flag half of `load_tile_stuff` (flags after the bottom-row fix-ups, mega index). Output is Pod rows + flat arrays; `tile_region_index` keeps the C++ 256-stride 65536-entry layout.
- `tables.rs`: `RegionRow/SplitRegionRow/ContourRow/MaskNode/SightRow` are now re-exports of the bw-data types (same fields, now `Pod`); new `MapView::with_geometry(&MapGeometry)` fills tile flags/mega, region/neighbor/split/contour/sight/strength fields. Neighbor CSR: per region, walkable then non-walkable. `MaskNode::prev/prev2` are relative to `SightRow::first`, `u32::MAX` = none.
- Verification: `bench/build/openbw_bench --mode dump-regions --map M --out a.bin` vs `target/release/dump_regions M b.bin`; `cmp a.bin b.bin`.

## BW-lite requests (added by the BW-lite lead)

- `crates/bw-sim` feature `dmglog` (std only, off by default): `weapons_bullets_damage::dmglog` records every bullet hit that reaches `weapon_deal_damage` (frame, owner unit index, bullet slot, remaining_bounces, target index, divisor, raw damage, hp/shield lost) in a thread-local `Vec`; `dmglog::take()` drains it. Read-only logging inside `bullet_deal_damage`; no behaviour change. Used by `bwctl lite-dmg` (build with `--features dmglog`).
