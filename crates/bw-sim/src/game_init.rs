//! Map load into state, starting units, reset, player bookkeeping.
//!
//! Wave-2 group: W2-E lifecycle: units create/destroy, game_init, common helpers. Every `pub fn` below mirrors one OpenBW function of the same name;
//! the doc comment gives its source lines. Replace `todo_port!()` with the port; keep the name and the call order.

#![allow(unused_variables, unused_mut, unused_imports, clippy::too_many_arguments, clippy::needless_return)]
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::types::*;
use crate::common::*;

/// bwgame.h:13051-13055 (5 lines). C++: `auto active_players() const`
pub fn active_players<M: Mem>(g: &GameState<'_, M>) -> u32 /* bitmask of player_slot_active(n), bit n */ {
    let mut mask = 0u32;
    for n in 0..12i32 {
        if player_slot_active(g, n) {
            mask |= 1 << n;
        }
    }
    mask
}

/// bwgame.h:13057-13064 (8 lines). C++: `void player_left(int owner)`
pub fn player_left<M: Mem>(g: &mut GameState<'_, M>, owner: i32) {
    // running_triggers are not part of the state (trigger-less design); on_victory_state is a UI hook
    if g.get(player::victory_state, owner as u32) != 0 {
        return;
    }
    g.set(player::victory_state, owner as u32, 2);
    remove_player(g, owner);
}

/// bwgame.h:13066-13073 (8 lines). C++: `void player_dropped(int owner)`
pub fn player_dropped<M: Mem>(g: &mut GameState<'_, M>, owner: i32) {
    if g.get(player::victory_state, owner as u32) != 0 {
        return;
    }
    g.set(player::victory_state, owner as u32, 1);
    remove_player(g, owner);
}

/// bwgame.h:13075-13086 (12 lines). C++: `void remove_player(int owner)`
pub fn remove_player<M: Mem>(g: &mut GameState<'_, M>, owner: i32) {
    use crate::enums::player_t;
    let o = owner as u32;
    let c = g.get(player::controller, o);
    if c == player_t::controller_occupied {
        g.set(player::controller, o, player_t::controller_user_left);
    } else if c == player_t::controller_computer {
        g.set(player::controller, o, player_t::controller_computer_defeated);
    }
    let mut i = g.list_front(list(player::units, o));
    while i != NIL {
        let u = i;
        i = g.link_next(unit::player_units_link, i); // `&*i++`: advance before the body
        crate::orders_build_production::make_unit_neutral(g, u);
    }
}

/// bwgame.h:17215-17232 (18 lines). C++: `unit_t* create_initial_unit(const unit_type_t* unit_type, xy pos, int owner)`
pub fn create_initial_unit<M: Mem>(g: &mut GameState<'_, M>, unit_type: UnitTypeId, pos: Xy, owner: i32) -> UnitId {
    let u = crate::unit_lifecycle::create_unit(g, unit_type, pos, owner);
    if u == NIL {
        // display_last_error_for_player(owner): UI only
        return NIL;
    }
    if crate::vision_fog_creep::unit_type_spreads_creep(g, unit_type, true) || crate::common::ut_requires_creep(g, unit_type) {
        let p = g.get_xy(sprite::position, g.get(thingy::sprite, u));
        crate::vision_fog_creep::spread_creep_completely(g, unit_type, p);
    }
    crate::unit_lifecycle::finish_building_unit(g, u);
    if !crate::unit_lifecycle::place_completed_unit(g, u) {
        g.fail(ErrorFlag::Invariant, 17226); // error("place_completed_unit failed")
        return NIL;
    }
    crate::unit_lifecycle::complete_unit(g, u);
    u
}

/// bwgame.h:17234-17240 (7 lines). C++: `unit_t* create_completed_unit(const unit_type_t* unit_type, xy pos, int owner)`
pub fn create_completed_unit<M: Mem>(g: &mut GameState<'_, M>, unit_type: UnitTypeId, pos: Xy, owner: i32) -> UnitId {
    let u = crate::unit_lifecycle::create_unit(g, unit_type, pos, owner);
    if u == NIL {
        return NIL;
    }
    crate::unit_lifecycle::finish_building_unit(g, u);
    crate::unit_lifecycle::complete_unit(g, u);
    u
}

/// bwgame.h:19802-20024 (223 lines). C++: `void reset()`
pub fn reset<M: Mem>(g: &mut GameState<'_, M>) {
    // bwgame.h:19802-20024. The dat-table half (fixups, strengths, sight values, tile tables) is static data built
    // by `prepare_unit_rows` and bw-data; this is the per-game state half. Call once on `init_empty` memory.
    use crate::enums::{sprite_t, sprite_types};
    let (tw, th) = (g.get0(game::map_tile_width), g.get0(game::map_tile_height));
    let n = tw * th;
    // st.alliances
    for i in 0..12u32 {
        for j in 0..12u32 {
            g.set_at(player::alliances, i, j, if i == j { 1u8 } else { 0u8 });
        }
    }
    for i in 0..12u32 {
        g.set_at(player::alliances, i, 11, 1u8);
        g.set_at(player::alliances, 11u32, i, 1u8);
    }
    for p in 0..12u32 {
        g.fill(player::upgrade_levels, p, N_UPGRADES, 0u8);
        g.fill(player::upgrade_upgrading, p, N_UPGRADES, false);
        g.fill(player::tech_researched, p, N_TECHS, false);
        g.fill(player::tech_researching, p, N_TECHS, false);
        g.fill(player::unit_counts, p, N_UNIT_TYPES, 0u16);
        g.fill(player::completed_unit_counts, p, N_UNIT_TYPES, 0u16);
        g.set(player::factory_counts, p, 0);
        g.set(player::building_counts, p, 0);
        g.set(player::non_building_counts, p, 0);
        g.set(player::completed_factory_counts, p, 0);
        g.set(player::completed_building_counts, p, 0);
        g.set(player::completed_non_building_counts, p, 0);
        g.set(player::total_buildings_ever_completed, p, 0);
        g.set(player::total_non_buildings_ever_completed, p, 0);
        g.set(player::unit_score, p, 0);
        g.set(player::building_score, p, 0);
        g.fill(player::supply_used, p, 3, 0i32);
        g.fill(player::supply_available, p, 3, 0i32);
        g.set(player::current_minerals, p, 0);
        g.set(player::current_gas, p, 0);
        g.set(player::total_minerals_gathered, p, 0);
        g.set(player::total_gas_gathered, p, 0);
    }
    // st.tiles / tiles_mega_tile_index
    g.fill(map::tile_visible, 0u32, n, 0xffu8);
    g.fill(map::tile_explored, 0u32, n, 0xffu8);
    g.fill(map::tile_flags, 0u32, n, 0u16);
    g.fill(map::tile_mega, 0u32, n, 0u16);
    g.set0(game::update_tiles_countdown, 1);
    g.set0(game::order_timer_counter, 10);
    g.set0(game::secondary_order_timer_counter, 150);
    // parity fix: bwgame.h:19983 `st.trigger_timer = 1; st.running_triggers = {}`
    g.set0(game::trigger_timer, 1);
    for p in 0..12u32 {
        g.set(player::melee_triggers, p, 0u8);
    }
    g.set0(game::current_frame, 0);
    for f in [game::visible_units, game::hidden_units, game::map_revealer_units, game::dead_units] {
        g.set_at(f, 0u32, 0, NIL);
        g.set_at(f, 0u32, 1, NIL);
    }
    for p in 0..12u32 {
        g.set_at(player::units, p, 0, NIL);
        g.set_at(player::units, p, 1, NIL);
    }
    g.set0(game::active_bullets_size, 0);
    g.set_at(game::active_bullets, 0u32, 0, NIL);
    g.set_at(game::active_bullets, 0u32, 1, NIL);
    for row in 0..th {
        g.set_at(tile_line::sprites, row, 0, NIL);
        g.set_at(tile_line::sprites, row, 1, NIL);
    }
    g.set0(game::active_orders_size, 0);
    g.set0(game::active_thingies_size, 0);
    for f in [game::active_thingies, game::free_thingies] {
        g.set_at(f, 0u32, 0, NIL);
        g.set_at(f, 0u32, 1, NIL);
    }
    g.set0(game::thingies_allocated, 0);
    let cursor = crate::sprites_images::create_thingy(g, sprite_types::SPRITEID_Cursor_Marker, xy(0, 0), 0);
    if cursor != NIL {
        let s = g.get(thingy::sprite, cursor);
        g.set(sprite::flags, s, g.get(sprite::flags, s) | sprite_t::flag_hidden);
    }
    g.set0(game::last_error, 0);
    g.set0(game::recent_lurker_hit_current_index, 0);
    g.set0(game::total_random_counts, 0);
    #[cfg(feature = "trace")]
    g.fill(game::random_counts, 0u32, RANDOM_COUNTS_LEN, 0u32);
    g.set0(game::lcg_rand_state, 42);
    let (mw, mh) = (g.get0(game::map_width), g.get0(game::map_height));
    let (rw, rh) = ((mw + 47) / 48, (mh + 47) / 48);
    g.set0(game::repulse_field_width, rw);
    g.set0(game::repulse_field_height, rh);
    g.fill(map::repulse_field, 0u32, rw * rh, 0u8);
    g.set0(game::prev_bullet_source_unit, NIL);
    g.set0(game::consider_collision_with_unit_bug, NIL);
    // st.creep_life = {}
    g.set0(game::creep_recede_timer, 0);
    g.set0(game::creep_check_dead_unit_timer, 0);
    g.set0(game::update_psionic_matrix, false);
    g.set0(game::disruption_webbed_units, 0);
    g.set0(game::cheats_enabled, false);
    g.set0(game::cheat_operation_cwal, false);
}

/// bwgame.h:21144-21150 (7 lines). C++: `unit_t* create_starting_unit(const unit_type_t* unit_type, xy pos, int owner)`
pub fn create_starting_unit<M: Mem>(g: &mut GameState<'_, M>, unit_type: UnitTypeId, pos: Xy, owner: i32) -> UnitId {
    let u = crate::unit_lifecycle::create_unit(g, unit_type, pos, owner);
    if u == NIL {
        return NIL;
    }
    crate::unit_lifecycle::finish_building_unit(g, u);
    if crate::unit_lifecycle::place_completed_unit(g, u) {
        crate::unit_lifecycle::complete_unit(g, u);
    }
    u
}

/// bwgame.h:21152-21194 (43 lines). C++: `void create_starting_units(int owner, xy position, race_t race)`
pub fn create_starting_units<M: Mem>(g: &mut GameState<'_, M>, owner: i32, position: Xy, race: i32) {
    use crate::enums::{race_t, unit_types as t};
    let (depot_type, worker_type) = if race == race_t::zerg {
        (t::Zerg_Hatchery, t::Zerg_Drone)
    } else if race == race_t::terran {
        (t::Terran_Command_Center, t::Terran_SCV)
    } else {
        (t::Protoss_Nexus, t::Protoss_Probe)
    };
    let row = crate::common::unit_row(g, depot_type);
    let (psx, psy) = (row.placement_w, row.placement_h);
    let (hx, hy) = (psx / 2, psy / 2);
    // (position - placement_size / 2) / 32u * 32u + placement_size / 2: the division by an unsigned wraps in u32
    let depot_pos = xy(
        (((position.x.wrapping_sub(hx)) as u32) / 32 * 32) as i32 + hx,
        (((position.y.wrapping_sub(hy)) as u32) / 32 * 32) as i32 + hy,
    );
    let from = xy(depot_pos.x.wrapping_sub(hx), depot_pos.y.wrapping_sub(hy));
    let placement_rect = rect(from.x, from.y, from.x.wrapping_add(psx).wrapping_sub(1), from.y.wrapping_add(psy).wrapping_sub(1));
    // for (unit_t* u : find_units(placement_rect)) { u->user_action_flags |= 4; kill_unit(u); }
    // find_unit only lends `&GameState`, so collect the hits first (kill_unit never reorders the finder).
    {
        use core::cell::Cell;
        let hits: [Cell<UnitId>; 64] = core::array::from_fn(|_| Cell::new(NIL));
        let n = Cell::new(0usize);
        crate::unit_finder::find_unit(g, placement_rect, |_g2, x| {
            let i = n.get();
            if i < 64 {
                hits[i].set(x);
            }
            n.set(i + 1);
            false
        });
        if n.get() > 64 {
            g.fail(ErrorFlag::CapExceeded, CapKind::Unit as u32);
        }
        let mut i = 0;
        while i < n.get() && i < 64 {
            let x = hits[i].get();
            let f = g.get(unit::user_action_flags, x);
            g.set(unit::user_action_flags, x, f | 4);
            crate::common::kill_unit(g, x);
            i += 1;
        }
    }
    let depot = create_starting_unit(g, depot_type, depot_pos, owner);
    if depot != NIL {
        if crate::vision_fog_creep::unit_type_spreads_creep(g, depot_type, true) || crate::common::ut_requires_creep(g, depot_type) {
            let p = g.get_xy(sprite::position, g.get(thingy::sprite, depot));
            crate::vision_fog_creep::spread_creep_completely(g, depot_type, p);
            crate::orders_build_production::spawn_larva(g, depot);
            crate::orders_build_production::spawn_larva(g, depot);
        }
    }
    if race == race_t::zerg {
        let mut overlord_pos = position;
        let add = xy(
            row.dim_left.wrapping_add(row.dim_right).wrapping_add(1),
            row.dim_up.wrapping_add(row.dim_down).wrapping_add(1),
        );
        if overlord_pos.x >= (g.get0(game::map_width) / 2) as i32 {
            overlord_pos.x = overlord_pos.x.wrapping_sub(add.x);
        } else {
            overlord_pos.x = overlord_pos.x.wrapping_add(add.x);
        }
        if overlord_pos.y >= (g.get0(game::map_height) / 2) as i32 {
            overlord_pos.y = overlord_pos.y.wrapping_sub(add.y);
        } else {
            overlord_pos.y = overlord_pos.y.wrapping_add(add.y);
        }
        create_starting_unit(g, t::Zerg_Overlord, overlord_pos, owner);
    }
    for _ in 0..4 {
        create_starting_unit(g, worker_type, position, owner);
    }
}

/// bwgame.h:21230-21913 (684 lines). C++: `void load_map_data(uint8_t* data, size_t data_size, std::function<void()> setup_f = {}, bool initial_processing = true)`
#[cfg(not(feature = "gpu"))] // CPU-only: GPU lanes start from a snapshot, so the CHK-derived tables are not on the GPU
pub fn load_map_data<M: Mem>(g: &mut GameState<'_, M>, setup: &Setup, initial_processing: bool) {
    use crate::enums::{player_t, unit_types as t};
    let m = g.t.map;
    // ---- DIM / ERA (the tileset itself is in `MapView`)
    g.set0(game::map_tile_width, m.tile_width);
    g.set0(game::map_tile_height, m.tile_height);
    g.set0(game::map_width, m.tile_width * 32);
    g.set0(game::map_height, m.tile_height * 32);
    if m.tile_width > MAP_TILE_DIM_MAX || m.tile_height > MAP_TILE_DIM_MAX {
        g.fail(ErrorFlag::CapExceeded, CapKind::Map as u32);
        return;
    }
    // ---- `st.players = {}`, then OWNR / SIDE / FORC
    for p in 0..12u32 {
        g.set(player::controller, p, player_t::controller_inactive);
        g.set(player::race, p, crate::enums::race_t::zerg);
        g.set(player::force, p, 0);
        g.set(player::color, p, 0);
        g.set(player::initially_active, p, false);
        g.set(player::victory_state, p, 0);
        g.set(player::controller, p, m.player_controller[p as usize] as i8 as i32);
        g.set(player::race, p, m.player_race[p as usize] as i8 as i32);
    }
    for p in 0..8u32 {
        g.set(player::force, p, m.player_force[p as usize] as i32);
    }
    reset(g);
    g.set0(game::lcg_rand_state, setup.lcg_seed);
    // `use_map_settings` is false while the loop below runs (it is assigned after setup_f)
    for i in 0..12u32 {
        g.set(player::shared_vision, i, 1u32 << i);
        g.set(player::color, i, i as i32);
        let c = g.get(player::controller, i);
        if c == player_t::controller_rescue_passive || c == player_t::controller_neutral {
            for i2 in 0..12u32 {
                g.set_at(player::alliances, i, i2, 1u8);
                g.set_at(player::alliances, i2, i, 1u8);
            }
        }
        if c == player_t::controller_open || c == player_t::controller_computer {
            g.set(player::race, i, 5);
        }
    }
    if setup.setup_f {
        for i in 0..12u32 {
            if setup.controller_override[i as usize] >= 0 {
                g.set(player::controller, i, setup.controller_override[i as usize]);
            }
            if setup.race_override[i as usize] >= 0 {
                g.set(player::race, i, setup.race_override[i as usize]);
            }
        }
    } else {
        for i in 0..12u32 {
            let c = g.get(player::controller, i);
            if c == player_t::controller_open {
                g.set(player::controller, i, player_t::controller_occupied);
            }
            let c = g.get(player::controller, i);
            if c == player_t::controller_computer {
                g.set(player::controller, i, player_t::controller_computer_game);
            }
        }
    }
    let use_map_settings = setup.victory_condition == 0 && setup.tournament_mode == 0 && setup.starting_units == 0;
    // parity note: use_map_settings reads UNIS/UPGS/TECS/PUNI/UPGR/PTEC/MASK/TRIG in C++. They are not in `MapView`;
    // for stock melee maps they are all "use defaults" (== reset()'s tables) and TRIG is not executed (trigger-less
    // design), so skipping them is exact for the micro scenarios. A map that overrides them would diverge silently.
    // ---- MTXM: tile flags and mega tile indices (bw-data precomputed them from cv5/vf4, incl. creep bit 0x8000)
    let n = (m.tile_width * m.tile_height) as usize;
    if m.initial_tile_flags.len() < n || m.initial_tile_mega.len() < n {
        g.fail(ErrorFlag::Invariant, 21370);
        return;
    }
    for i in 0..n {
        g.set_at(map::tile_flags, 0u32, i as u32, m.initial_tile_flags[i]);
        g.set_at(map::tile_mega, 0u32, i as u32, m.initial_tile_mega[i]);
    }
    {
        use crate::enums::tile_t;
        // The bottom rows are never walkable/buildable (idempotent if bw-data already applied them)
        let (tw, th) = (m.tile_width, m.tile_height);
        let clear = !(tile_t::flag_walkable | tile_t::flag_has_creep | tile_t::flag_partially_walkable) as i32;
        crate::common::tiles_flags_and(g, 0, th - 2, 5, 1, clear);
        crate::common::tiles_flags_or(g, 0, th - 2, 5, 1, tile_t::flag_unbuildable as i32);
        crate::common::tiles_flags_and(g, tw - 5, th - 2, 5, 1, clear);
        crate::common::tiles_flags_or(g, tw - 5, th - 2, 5, 1, tile_t::flag_unbuildable as i32);
        crate::common::tiles_flags_and(g, 0, th - 1, tw, 1, clear);
        crate::common::tiles_flags_or(g, 0, th - 1, tw, 1, tile_t::flag_unbuildable as i32);
    }
    // regions_create(): static, in `MapView` (the per-game pathfinder scratch is zero from init_empty)
    // ---- THG2
    for th in m.things {
        let mut owner = th.owner as i32;
        if th.flags & 0x10 != 0 {
            if th.id == 0xffff {
                continue;
            }
            if th.id >= 517 {
                g.fail(ErrorFlag::Invariant, 600); // get_sprite_type: invalid sprite id
                return;
            }
            crate::sprites_images::create_thingy(g, th.id as SpriteTypeId, xy(th.x, th.y), owner);
        } else {
            let ut = th.id as UnitTypeId;
            if ut == t::Special_Upper_Level_Door || ut == t::Special_Right_Upper_Level_Door || ut == t::Special_Pit_Door || ut == t::Special_Right_Pit_Door {
                owner = 11;
            }
            if use_map_settings || owner == 11 {
                if ut >= N_UNIT_TYPES as u16 {
                    g.fail(ErrorFlag::Invariant, 589);
                    return;
                }
                create_initial_unit(g, ut, xy(th.x, th.y), owner);
                if th.flags & 0x80 != 0 {
                    g.fail(ErrorFlag::Invariant, 21346); // error("disable thingy unit")
                    return;
                }
            }
        }
    }
    // ---- UNIT
    let mut start_locations = [xy(0, 0); 12];
    for r in m.initial_units {
        let mut unit_type_id = r.unit_type as UnitTypeId;
        let mut owner = r.owner as i32;
        let is_invalid = r.unit_type == 0xffff;
        if is_invalid {
            unit_type_id = 0;
            owner = 8;
        }
        if unit_type_id >= N_UNIT_TYPES as u16 || owner >= 12 || owner < 0 {
            g.fail(ErrorFlag::Invariant, 21581); // error("UNIT: invalid unit type / owner")
            return;
        }
        if unit_type_id == t::Special_Start_Location {
            start_locations[owner as usize] = xy(r.x, r.y);
            continue;
        }
        let should_create = if setup.create_no_units {
            false
        } else if owner >= 8 {
            true
        } else {
            let c = g.get(player::controller, owner as u32);
            c == player_t::controller_computer_game
                || c == player_t::controller_occupied
                || c == player_t::controller_rescue_passive
                || c == player_t::controller_unused_rescue_active
                || c == player_t::controller_neutral
        };
        if !should_create {
            continue;
        }
        let is_neutral = owner == 11
            || crate::orders_worker::unit_is_mineral_field(g, unit_type_id)
            || unit_type_id == t::Resource_Vespene_Geyser
            || crate::common::unit_is_critter(g, unit_type_id);
        if !use_map_settings && !is_neutral {
            continue;
        }
        if is_invalid {
            crate::rng::lcg_rand(g, 14);
            if crate::common::is_in_map_bounds_3(g, xy(r.x, r.y)) {
                g.fail(ErrorFlag::Invariant, 21610); // error("attempt to create invalid initial unit in valid map bounds")
                return;
            }
            continue;
        }
        let u = create_initial_unit(g, unit_type_id, xy(r.x, r.y), owner);
        if u == NIL {
            continue;
        }
        let ut = g.get(unit::unit_type, u);
        if r.valid_props & 0x2 != 0 {
            // tmp_t = fixed_point<32,8>: 64-bit raw; max(tmp * hp% / 100, raw 1), truncated back to fp8
            let hp = crate::common::unit_row(g, ut).hitpoints as i64;
            let v = core::cmp::max(hp * (r.hp_pct as i64) / 100, 1) as i32;
            crate::common::set_unit_hp(g, u, v);
        }
        if r.valid_props & 0x4 != 0 {
            let sp = crate::common::unit_row(g, ut).shield_points;
            crate::common::set_unit_shield_points(g, u, (sp.wrapping_mul(r.shield_pct as i32) / 100) << 8);
        }
        if r.valid_props & 0x8 != 0 {
            let e = crate::common::unit_max_energy(g, u).wrapping_mul(r.energy_pct as i32) / 100;
            crate::common::set_unit_energy(g, u, e);
        }
        if r.valid_props & 0x10 != 0 {
            crate::orders_worker::set_unit_resources(g, u, r.resources as i32);
        }
        if r.valid_flags & 8 != 0 && r.flags & 8 != 0 {
            crate::spells_tech::make_unit_hallucination(g, u);
        }
        if r.valid_flags & 0x10 != 0 && r.flags & 0x10 != 0 {
            crate::common::u_set_status_flag(g, u, crate::enums::unit_t::status_flag_invincible);
        }
        if unit_is(g, ut, t::Zerg_Broodling) {
            crate::unit_lifecycle::set_remove_timer_2(g, u);
        }
    }
    let mut v = g.list_front(list(game::visible_units, 0));
    while v != NIL {
        crate::sprites_images::update_unit_sprite(g, v);
        v = g.link_next(thingy::link, v);
    }
    g.set0(game::update_psionic_matrix, true);
    // ---- TRIG: bwgame.h:21870 loads triggers/Melee.trg when !use_map_settings && victory_condition == 1, and :21750 starts
    // both of its triggers (defeat / victory) for every occupied player < 8. Other maps' TRIG chunks are not executed.
    // parity fix: this was skipped, so a player who lost all buildings was never defeated (units never went neutral).
    if !use_map_settings && setup.victory_condition == 1 {
        for i in 0..8u32 {
            if g.get(player::controller, i) == player_t::controller_occupied {
                g.set(player::melee_triggers, i, 3u8);
            }
        }
    }
    // ---- COLR: not state
    let active = active_players(g);
    for p in 0..12u32 {
        g.set(player::initially_active, p, (active >> p) & 1 != 0);
    }
    let mut i = 8usize;
    while i != 0 {
        i -= 1;
        let c = g.get(player::controller, i as u32);
        let race = g.get(player::race, i as u32);
        if c != player_t::controller_occupied && c != player_t::controller_computer_game {
            continue;
        }
        if (!use_map_settings || setup.create_melee_units_for_player[i]) && !setup.create_no_units {
            create_starting_units(g, i as i32, start_locations[i], race);
        }
    }
    if setup.resource_type == 1 {
        for i in 0..12u32 {
            g.set(player::current_minerals, i, setup.starting_minerals);
            g.set(player::total_minerals_gathered, i, setup.starting_minerals);
        }
    }
    for i in 0..12u32 {
        if g.get(player::controller, i) != player_t::controller_occupied {
            continue;
        }
        let f = g.get(player::force, i);
        if f >= 1 && f <= 4 {
            if m.force_flags[(f - 1) as usize] & 8 != 0 {
                for i2 in 0..12u32 {
                    if g.get(player::controller, i2) != player_t::controller_occupied {
                        continue;
                    }
                    if g.get(player::force, i2) == f {
                        let sv = g.get(player::shared_vision, i);
                        g.set(player::shared_vision, i, sv | (1u32 << i2));
                    }
                }
            }
        }
    }
    if initial_processing {
        crate::frame::process_frame(g);
        crate::frame::process_frame(g);
    }
}


/// Wave-1 (not an OpenBW function): the state OpenBW's constructors leave behind. Zeroed memory is NOT an empty
/// game: list heads/links use `NIL` (0xFFFF). Call once on fresh memory, before `reset`/`load_map_data`.
/// * every intrusive list head is empty;
/// * the object free lists hold every slot in container-position order (what `object_container::grow` builds;
///   its lazy growth in `top()` yields the same order, see `ids.rs`): units, bullets, sprites, images, orders,
///   creep entries;
/// * `paths` and `thingies` are `a_list`s that allocate on demand: `game::paths_allocated` / `thingies_allocated`
///   count the slots handed out so far (`new_path` / `new_thingy` take `free_*` first, then the next unused slot).
pub fn init_empty<M: Mem>(g: &mut GameState<'_, M>) {
    fn nil<M: Mem>(g: &mut GameState<'_, M>, f: Fld<u16>, slot: u32) {
        g.set_at(f, slot, 0, NIL);
        g.set_at(f, slot, 1, NIL);
    }
    for f in [
        game::visible_units, game::hidden_units, game::map_revealer_units, game::dead_units, game::cloaked_units,
        game::psionic_matrix_units, game::active_bullets, game::active_thingies, game::free_thingies,
        game::free_paths, game::free_units, game::free_bullets, game::free_sprites, game::free_images,
        game::free_orders, game::creep_free_list,
    ] {
        nil(g, f, 0);
    }
    for p in 0..N_PLAYERS {
        nil(g, player::units, p);
    }
    for u in 0..UNIT_CAP {
        nil(g, unit::order_queue, u);
        nil(g, unit_union::carrier_inside_units, u);
        nil(g, unit_union::carrier_outside_units, u);
        nil(g, building_union::resource_gather_queue, u);
    }
    for s in 0..SPRITE_CAP {
        nil(g, sprite::images, s);
    }
    for i in 0..9 {
        nil(g, creep_list::list, i);
    }
    for i in 0..CREEP_BUCKETS {
        nil(g, creep_bucket::list, i);
    }
    for i in 0..MAP_TILE_DIM_MAX {
        nil(g, tile_line::sprites, i);
    }
    // C++ value-initialises unused unit slots, so `order_type` is a null pointer there; `orders::None` is our null
    // (`common::unit_dead` treats it as dead, matching `if (!u->order_type) return true`).
    for u in 0..UNIT_CAP {
        g.set(unit::order_type, u, crate::enums::orders::None);
    }
    for u in 0..UNIT_CAP {
        g.list_push_back(list(game::free_units, 0), thingy::link, u as u16);
    }
    for b in 0..BULLET_CAP {
        g.list_push_back(list(game::free_bullets, 0), thingy::link, bullet_slot(b) as u16);
    }
    for s in 0..SPRITE_CAP {
        g.list_push_back(list(game::free_sprites, 0), sprite::link, s as u16);
    }
    for i in 0..IMAGE_CAP {
        g.list_push_back(list(game::free_images, 0), image::link, i as u16);
    }
    for o in 0..ORDER_CAP {
        g.list_push_back(list(game::free_orders, 0), order::link, o as u16);
    }
    for e in 0..CREEP_ENTRIES {
        g.list_push_back(list(game::creep_free_list, 0), creep::list_link, e as u16);
    }
    g.set0(game::creep_free_list_size, CREEP_ENTRIES);
    g.set0(game::paths_allocated, 0);
    g.set0(game::thingies_allocated, 0);
    g.set0(game::error, 0);
    g.set0(game::error_arg, 0);
}


/// bwgame.h:20041 `setup_info_t` plus what the caller's `setup_f` does to the players (bwgame.h:21486).
/// A 2-player melee is `Setup::melee()` with `setup_f = true` and `controller_override[a] = controller_override[b] =
/// player_t::controller_occupied`, the other slots `controller_closed`, and `race_override` set for a and b.
#[derive(Clone, Copy, Debug)]
pub struct Setup {
    pub create_melee_units_for_player: [bool; 12],
    pub victory_condition: i32,
    pub tournament_mode: i32,
    pub starting_units: i32,
    pub resource_type: i32,
    pub starting_minerals: i32,
    pub create_no_units: bool,
    /// true: apply `controller_override` / `race_override` (a `setup_f` was given); false: the default
    /// (open -> occupied, computer -> computer_game).
    pub setup_f: bool,
    /// -1 = leave the map's value
    pub controller_override: [i32; 12],
    pub race_override: [i32; 12],
    /// `lcg_rand_state` after reset (OpenBW's reset() uses 42; replays overwrite it with the header seed)
    pub lcg_seed: u32,
}
impl Setup {
    /// victory_condition 1 (melee), starting_units 1 (depot + workers), seed 42; no overrides.
    pub const fn melee() -> Setup {
        Setup {
            create_melee_units_for_player: [false; 12],
            victory_condition: 1,
            tournament_mode: 0,
            starting_units: 1,
            resource_type: 0,
            starting_minerals: 50,
            create_no_units: false,
            setup_f: false,
            controller_override: [-1; 12],
            race_override: [-1; 12],
            lcg_seed: 42,
        }
    }
}

/// bwgame.h:18954-18968 (trigger helpers, not in the port map): `victory_state >= 3` = won, other non-zero = defeated.
pub fn player_slot_active<M: Mem>(g: &GameState<'_, M>, n: i32) -> bool {
    use crate::enums::player_t;
    if n >= 8 {
        return false;
    }
    let c = g.get(player::controller, n as u32);
    let vs = g.get(player::victory_state, n as u32);
    let defeated = vs != 0 && !(vs >= 3);
    if c == player_t::controller_occupied || c == player_t::controller_computer_game {
        return !defeated;
    }
    c == player_t::controller_neutral || c == player_t::controller_rescue_passive || c == player_t::controller_unused_rescue_active
}

/// The table half of `reset()` (bwgame.h:19845-19935, 19983-19994): clamp positions and dimensions to
/// `0..256*32-1`, raise each type's `target_acquisition_range` to its (turret's) weapons' ranges, and compute
/// `max_unit_width/height`. CPU, once, on the per-map unit rows before they become `Tables::units`; returns
/// `(max_unit_width, max_unit_height)` for `MapView`. Apply UNIS overrides first (they are read after reset in C++,
/// but only touch hp/shield/armor/costs, never these fields).
pub fn prepare_unit_rows(units: &mut [crate::tables::UnitRow], weapons: &[crate::tables::WeaponRow]) -> (i32, i32) {
    fn pos_coord(v: &mut i32) {
        if *v < 0 {
            *v = 0;
        }
        if *v >= 256 * 32 {
            *v = 256 * 32 - 1;
        }
    }
    for v in units.iter_mut() {
        pos_coord(&mut v.placement_w);
        pos_coord(&mut v.placement_h);
        pos_coord(&mut v.dim_left);
        pos_coord(&mut v.dim_up);
        pos_coord(&mut v.dim_right);
        pos_coord(&mut v.dim_down);
    }
    // set_acquisition_ranges: in index order and in place (an earlier type's result can feed a later turret lookup)
    let none_unit = crate::enums::unit_types::None as i32;
    let none_weapon = crate::enums::weapon_types::None as i32;
    for i in 0..units.len() {
        let t = units[i].turret_unit_type;
        let a = if t != none_unit { t as usize } else { i };
        let (gw, aw, mut acq) = (units[a].ground_weapon, units[a].air_weapon, units[a].target_acquisition_range);
        if gw != none_weapon {
            acq = core::cmp::max(acq, weapons[gw as usize].max_range / 32);
        }
        if aw != none_weapon {
            acq = core::cmp::max(acq, weapons[aw as usize].max_range / 32);
        }
        units[i].target_acquisition_range = acq;
    }
    let (mut mw, mut mh) = (0, 0);
    for v in units.iter() {
        let w = v.dim_left + 1 + v.dim_right;
        let h = v.dim_up + 1 + v.dim_down;
        if w > mw {
            mw = w;
        }
        if h > mh {
            mh = h;
        }
    }
    (mw, mh)
}
