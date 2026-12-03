//! Unit create/destroy/morph/ownership/placement/complete.
//!
//! Wave-2 group: W2-E lifecycle: units create/destroy, game_init, common helpers. Every `pub fn` below mirrors one OpenBW function of the same name;
//! the doc comment gives its source lines. Replace `todo_port!()` with the port; keep the name and the call order.

#![allow(unused_variables, unused_mut, unused_imports, clippy::too_many_arguments, clippy::needless_return)]
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::types::*;
use crate::common::*;
use crate::tables::{OrderRow, Tables, UnitRow};

/// bwgame.h:2882-2919 (38 lines). C++: `void set_unit_owner(unit_t* u, int owner, bool increment_score)`
pub fn set_unit_owner<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, owner: i32, increment_score: bool) {
    // bwgame.h:2882-2919. C++ recurses into the turret (`set_unit_owner(u->subunit, ..)`); a turret never has a turret
    // of its own (unit_turret(turret) is null: its subunit is the main unit, which is not a turret), so the recursion
    // is exactly one level and is unrolled: head(u), head(turret) + tail(turret), tail(u).
    if !set_unit_owner_head(g, u, owner, increment_score) {
        return;
    }
    let turret = unit_turret(g, u);
    if turret != NIL {
        let s = g.get(unit::subunit, u);
        if set_unit_owner_head(g, s, owner, increment_score) {
            set_unit_owner_tail(g, s, owner);
        }
    }
    set_unit_owner_tail(g, u, owner);
}

/// bwgame.h:2921-2924 (4 lines). C++: `void set_sprite_owner(unit_t* u, int owner)`
pub fn set_sprite_owner<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, owner: i32) {
    let s = g.get(thingy::sprite, u);
    g.set(sprite::owner, s, owner as u8);
    let sub = g.get(unit::subunit, u);
    if sub != NIL {
        let ss = g.get(thingy::sprite, sub);
        g.set(sprite::owner, ss, owner as u8);
    }
}

/// bwgame.h:2926-2970 (45 lines). C++: `void reinitialize_unit_type(unit_t* u, const unit_type_t* unit_type)`
pub fn reinitialize_unit_type<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, unit_type: UnitTypeId) {
    let t = g.t;
    if ut_worker(g, g.get(unit::unit_type, u)) && g.get(unit::worker_gather_target, u) != NIL {
        let tgt = g.get(unit::worker_gather_target, u);
        if g.get(unit::worker_is_gathering, u) {
            crate::orders_worker::gather_queue_next(g, u, tgt);
        } else {
            g.list_remove(list(building_union::resource_gather_queue, tgt as u32), unit::worker_gather_link, u);
            g.set(unit::worker_gather_target, u, NIL);
        }
    }
    let position = spos(g, u);
    let prev_unit_type = g.get(unit::unit_type, u);
    let prev_hp = g.get(thingy::hp, u);
    let prev_order_type = g.get(unit::order_type, u);
    let prev_order_target_pos = g.get_xy(unit::order_target_pos, u);
    let prev_order_target_unit = g.get(unit::order_target_unit, u);
    let prev_order_state = g.get(unit::order_state, u);
    let prev_sprite_owner = g.get(sprite::owner, g.get(thingy::sprite, u));
    let prev_resources = if ut_resource(g, prev_unit_type) { g.get(building_union::resource_resource_count, u) } else { 0 };
    let mut prev_larva = [0i32; 4];
    let was_hatchery = unit_is_hatchery(g, prev_unit_type);
    if was_hatchery {
        for i in 0..4u32 {
            prev_larva[i as usize] = g.get_at(building_union::hatchery_larva_spawn_side_values, u, i);
        }
    }
    g.set(unit::previous_unit_type, u, prev_unit_type);
    g.set(unit::previous_hp, u, core::cmp::max(prev_hp >> 8, 1));
    g.set(unit::order_type, u, crate::enums::orders::Die);
    g.set(unit::order_state, u, 1);
    crate::sprites_images::destroy_sprite(g, g.get(thingy::sprite, u));
    g.set(thingy::sprite, u, NIL);
    crate::pathfinding::free_path(g, u);
    let owner = g.get(unit::owner, u) as i32;
    if !initialize_unit_type(g, u, unit_type, position, owner) {
        g.fail(ErrorFlag::Invariant, 2951); // error("reinitialize_unit_type: initialize_unit_type failed")
        return;
    }
    let prev_max_hp = urow(t, prev_unit_type).hitpoints >> 8;
    let hp = if prev_max_hp != 0 {
        (prev_hp >> 8).wrapping_mul(urow(t, unit_type).hitpoints >> 8).wrapping_div(prev_max_hp)
    } else {
        1
    };
    // `1_fp8` is raw 1 (not 1.0): the hp==0 case keeps a sliver of life; otherwise fp8::integer(hp)
    g.set(thingy::hp, u, if hp == 0 { 1 } else { hp << 8 });
    let a = get_unit_strength(g, u, false);
    g.set(unit::air_strength, u, a);
    let s = get_unit_strength(g, u, true);
    g.set(unit::ground_strength, u, s);
    g.set(sprite::owner, g.get(thingy::sprite, u), prev_sprite_owner);
    u_unset_status_flag(g, u, crate::enums::unit_t::status_flag_disabled);
    u_unset_status_flag(g, u, crate::enums::unit_t::status_flag_iscript_nobrk);
    let interruptible = orow(t, prev_order_type).can_be_interrupted != 0;
    u_set_status_flag_2(g, u, crate::enums::unit_t::status_flag_order_not_interruptible, !interruptible);
    g.set(unit::order_type, u, prev_order_type);
    g.set_xy(unit::order_target_pos, u, prev_order_target_pos);
    g.set(unit::order_target_unit, u, prev_order_target_unit);
    g.set(unit::order_state, u, prev_order_state);
    if u_grounded_building(g, u) && g.get_at(unit::build_queue, u, 0) != crate::enums::unit_types::None {
        crate::orders_build_production::build_queue_clear_single(g, u);
    }
    let cur = g.get(unit::unit_type, u);
    if ut_resource(g, cur) {
        crate::orders_worker::set_unit_resources(g, u, prev_resources);
    }
    if was_hatchery && unit_is_hatchery(g, cur) {
        for i in 0..4u32 {
            g.set_at(building_union::hatchery_larva_spawn_side_values, u, i, prev_larva[i as usize]);
        }
    }
}

/// bwgame.h:2972-3032 (61 lines). C++: `void morph_unit(unit_t* u, const unit_type_t* unit_type)`
pub fn morph_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, unit_type: UnitTypeId) {
    use crate::enums::{image_t, unit_t};
    let visibility = g.get(sprite::visibility_flags, g.get(thingy::sprite, u)) as i32;
    if !us_hidden(g, u) {
        crate::unit_finder::unit_finder_remove(g, u);
        if u_grounded_building(g, u) {
            crate::collision_repulse::set_unit_tiles_unoccupied(g, g.get(unit::unit_type, u), spos(g, u));
        }
        if u_flying(g, u) {
            crate::collision_repulse::decrement_repulse_field(g, u);
        }
    }
    let requires_detector = u_requires_detector(g, u);
    let cloaked = u_cloaked(g, u);
    let mut data1 = 0;
    let mut data2 = 0;
    if requires_detector || cloaked {
        let mi = g.get(sprite::main_image, g.get(thingy::sprite, u));
        data1 = g.get(image::modifier_data1, mi);
        data2 = g.get(image::modifier_data2, mi);
    }
    increment_unit_counts(g, u, -1);
    if u_completed(g, u) {
        add_completed_unit(g, u, -1, true);
    }
    reinitialize_unit_type(g, u, unit_type);
    increment_unit_counts(g, u, 1);
    if u_completed(g, u) {
        add_completed_unit(g, u, 1, true);
    }
    if requires_detector || cloaked {
        let b = u_burrowed(g, u);
        crate::spells_tech::set_sprite_cloak_modifier(g, g.get(thingy::sprite, u), requires_detector, cloaked, b, data1, data2);
    }
    crate::sprites_images::set_sprite_visibility(g, g.get(thingy::sprite, u), visibility);
    if ut_building(g, g.get(unit::unit_type, u)) && (requires_detector || cloaked) {
        set_secondary_order(g, u, crate::enums::orders::Nothing);
        u_unset_status_flag(g, u, unit_t::status_flag_requires_detector);
        u_unset_status_flag(g, u, unit_t::status_flag_cloaked);
    }
    let new_pos = restrict_move_target_to_valid_bounds(g, g.get(unit::unit_type, u), spos(g, u));
    if new_pos != spos(g, u) {
        move_unit(g, u, new_pos);
    }
    if !us_hidden(g, u) {
        crate::unit_finder::unit_finder_insert(g, u);
        if u_grounded_building(g, u) {
            crate::collision_repulse::set_unit_tiles_occupied(g, g.get(unit::unit_type, u), spos(g, u));
        }
        crate::collision_repulse::check_unit_collision(g, u);
        if u_flying(g, u) {
            crate::collision_repulse::increment_repulse_field(g, u);
        }
    }
    let su = g.get(unit::subunit, u);
    if su != NIL {
        let t = g.t;
        let tut = urow(t, unit_type).turret_unit_type as UnitTypeId;
        if ut_turret(g, unit_type) {
            g.fail(ErrorFlag::Invariant, 3009);
            return;
        }
        if tut == crate::enums::unit_types::None || !ut_turret(g, tut) {
            g.fail(ErrorFlag::Invariant, 3010);
            return;
        }
        let requires_detector = u_requires_detector(g, su);
        let cloaked = u_cloaked(g, su);
        let mut data1 = 0;
        let mut data2 = 0;
        if requires_detector || cloaked {
            let mi = g.get(sprite::main_image, g.get(thingy::sprite, su));
            data1 = g.get(image::modifier_data1, mi);
            data2 = g.get(image::modifier_data2, mi);
        }
        let prev_iscript_unit = g.sc.iscript_unit; // make_thingy_setter(iscript_unit, u->subunit)
        g.sc.iscript_unit = su;
        reinitialize_unit_type(g, su, tut);
        let ss = g.get(thingy::sprite, su);
        let sf = g.get(sprite::flags, ss);
        g.set(sprite::flags, ss, sf | crate::enums::sprite_t::flag_turret);
        if requires_detector || cloaked {
            let b = u_burrowed(g, u);
            crate::spells_tech::set_sprite_cloak_modifier(g, ss, requires_detector, cloaked, b, data1, data2);
        }
        let main_u = g.get(sprite::main_image, g.get(thingy::sprite, u));
        let off = crate::sprites_images::get_image_lo_offset(g, main_u, 2, 0, false);
        crate::sprites_images::set_image_offset(g, g.get(sprite::main_image, ss), off);
        let vis = g.get(sprite::visibility_flags, g.get(thingy::sprite, u)) as i32;
        crate::sprites_images::set_sprite_visibility(g, ss, vis);
        g.sc.iscript_unit = prev_iscript_unit;
    }
    apply_unit_effects(g, u);
}

/// bwgame.h:3182-3226 (45 lines). C++: `bool trigger_give_unit_to(unit_t* u, int new_owner)`
pub fn trigger_give_unit_to<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, new_owner: i32) -> bool {
    use crate::enums::{orders, unit_types as t};
    let ut = g.get(unit::unit_type, u);
    if u_hallucination(g, u) {
        return false;
    }
    if crate::orders_worker::unit_is_mineral_field(g, ut) {
        return false;
    }
    if unit_is(g, ut, t::Resource_Vespene_Geyser) {
        return false;
    }
    if unit_is_fighter(g, ut) {
        return false;
    }
    if ut_addon(g, ut) {
        return false;
    }
    if g.get(unit::owner, u) as i32 == new_owner {
        return false;
    }
    if u_completed(g, u) && unit_is_refinery(g, ut) {
        let owner = g.get(unit::owner, u) as u32;
        let mut n = g.list_front(list(player::units, owner));
        while n != NIL {
            let next = g.link_next(unit::player_units_link, n);
            if ut_worker(g, g.get(unit::unit_type, n))
                && us_hidden(g, n)
                && g.get(unit::order_type, n) == orders::HarvestGas
                && g.get(unit::order_target_unit, n) == u
            {
                give_unit_to(g, n, new_owner);
                break;
            }
            n = next;
        }
    }
    give_unit_to(g, u, new_owner);
    if crate::orders_combat::unit_provides_space(g, u) {
        for i in 0..8u32 {
            let n = get_unit_2(g, g.get_at(unit::loaded_units, u, i) as u32);
            if n != NIL {
                give_unit_to(g, n, new_owner);
            }
        }
    }
    // carrier and reaver share the union layout (inside/outside lists linked through fighter_link)
    let carrier = unit_is_carrier(g, ut);
    if carrier || unit_is_reaver(g, ut) {
        let mut n = g.list_front(list(unit_union::carrier_inside_units, u as u32));
        while n != NIL {
            let next = g.link_next(unit_union::fighter_link, n);
            give_unit_to(g, n, new_owner);
            n = next;
        }
        let mut n = g.list_front(list(unit_union::carrier_outside_units, u as u32));
        while n != NIL {
            let next = g.link_next(unit_union::fighter_link, n);
            give_unit_to(g, n, new_owner);
            n = next;
        }
    }
    if u_grounded_building(g, u) {
        let a = g.get(unit::building_addon, u);
        if a != NIL {
            give_unit_to(g, a, new_owner);
        }
        if unit_is_building_addon(g, u) {
            let c = g.get(unit::current_build_unit, u);
            give_unit_to(g, c, new_owner);
        }
        if unit_is_nydus(g, ut) {
            let e = g.get(building_union::nydus_exit, u);
            if e != NIL {
                give_unit_to(g, e, new_owner);
            }
        }
    }
    true
}

/// bwgame.h:3228-3415 (188 lines). C++: `void give_unit_to(unit_t* u, int new_owner)`
pub fn give_unit_to<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, new_owner: i32) {
    use crate::enums::{iscript_anims, orders, player_t, tech_types as tt, unit_types as t, upgrade_types as up};
    let owner = g.get(unit::owner, u) as i32;
    let mut any = false;
    match g.get(unit::unit_type, u) {
        t::Terran_Marine => {
            any |= grant_upgrade(g, owner, new_owner, up::U_238_Shells);
            grant_tech(g, new_owner, tt::Stim_Packs);
        }
        t::Terran_Ghost => {
            any |= grant_upgrade(g, owner, new_owner, up::Ocular_Implants);
            any |= grant_upgrade(g, owner, new_owner, up::Moebius_Reactor);
            grant_tech(g, new_owner, tt::Lockdown);
            grant_tech(g, new_owner, tt::Personnel_Cloaking);
        }
        t::Terran_Vulture => {
            any |= grant_upgrade(g, owner, new_owner, up::Ion_Thrusters);
            grant_tech(g, new_owner, tt::Spider_Mines);
        }
        t::Terran_Goliath => {
            any |= grant_upgrade(g, owner, new_owner, up::Charon_Boosters);
        }
        t::Terran_Siege_Tank_Tank_Mode => {
            grant_tech(g, new_owner, tt::Tank_Siege_Mode);
        }
        t::Terran_Wraith => {
            any |= grant_upgrade(g, owner, new_owner, up::Apollo_Reactor);
            grant_tech(g, new_owner, tt::Cloaking_Field);
        }
        t::Terran_Science_Vessel => {
            any |= grant_upgrade(g, owner, new_owner, up::Titan_Reactor);
            grant_tech(g, new_owner, tt::Defensive_Matrix);
            grant_tech(g, new_owner, tt::Irradiate);
            grant_tech(g, new_owner, tt::EMP_Shockwave);
        }
        t::Terran_Battlecruiser => {
            any |= grant_upgrade(g, owner, new_owner, up::Colossus_Reactor);
            grant_tech(g, new_owner, tt::Yamato_Gun);
        }
        t::Terran_Siege_Tank_Siege_Mode => {
            grant_tech(g, new_owner, tt::Tank_Siege_Mode);
        }
        t::Terran_Firebat => {
            grant_tech(g, new_owner, tt::Stim_Packs);
        }
        t::Terran_Medic => {
            any |= grant_upgrade(g, owner, new_owner, up::Caduceus_Reactor);
            grant_tech(g, new_owner, tt::Healing);
            grant_tech(g, new_owner, tt::Restoration);
            grant_tech(g, new_owner, tt::Optical_Flare);
        }
        t::Zerg_Zergling => {
            any |= grant_upgrade(g, owner, new_owner, up::Metabolic_Boost);
            any |= grant_upgrade(g, owner, new_owner, up::Adrenal_Glands);
            grant_tech(g, new_owner, tt::Burrowing);
        }
        t::Zerg_Hydralisk => {
            any |= grant_upgrade(g, owner, new_owner, up::Muscular_Augments);
            any |= grant_upgrade(g, owner, new_owner, up::Grooved_Spines);
            grant_tech(g, new_owner, tt::Burrowing);
            grant_tech(g, new_owner, tt::Lurker_Aspect);
        }
        t::Zerg_Ultralisk => {
            any |= grant_upgrade(g, owner, new_owner, up::Anabolic_Synthesis);
            any |= grant_upgrade(g, owner, new_owner, up::Chitinous_Plating);
        }
        t::Zerg_Drone => {
            grant_tech(g, new_owner, tt::Burrowing);
        }
        t::Zerg_Overlord => {
            any |= grant_upgrade(g, owner, new_owner, up::Ventral_Sacs);
            any |= grant_upgrade(g, owner, new_owner, up::Antennae);
            any |= grant_upgrade(g, owner, new_owner, up::Pneumatized_Carapace);
        }
        t::Zerg_Queen => {
            any |= grant_upgrade(g, owner, new_owner, up::Gamete_Meiosis);
            grant_tech(g, new_owner, tt::Infestation);
            grant_tech(g, new_owner, tt::Parasite);
            grant_tech(g, new_owner, tt::Spawn_Broodlings);
            grant_tech(g, new_owner, tt::Ensnare);
        }
        t::Zerg_Defiler => {
            any |= grant_upgrade(g, owner, new_owner, up::Metasynaptic_Node);
            grant_tech(g, new_owner, tt::Burrowing);
            grant_tech(g, new_owner, tt::Dark_Swarm);
            grant_tech(g, new_owner, tt::Plague);
            grant_tech(g, new_owner, tt::Consume);
        }
        t::Zerg_Infested_Terran => {
            grant_tech(g, new_owner, tt::Burrowing);
        }
        t::Protoss_Corsair => {
            any |= grant_upgrade(g, owner, new_owner, up::Argus_Jewel);
            grant_tech(g, new_owner, tt::Disruption_Web);
        }
        t::Protoss_Dark_Templar => {
            grant_tech(g, new_owner, tt::Dark_Archon_Meld);
        }
        t::Protoss_Dark_Archon => {
            any |= grant_upgrade(g, owner, new_owner, up::Argus_Talisman);
            grant_tech(g, new_owner, tt::Mind_Control);
            grant_tech(g, new_owner, tt::Feedback);
            grant_tech(g, new_owner, tt::Maelstrom);
        }
        t::Protoss_Zealot => {
            any |= grant_upgrade(g, owner, new_owner, up::Leg_Enhancements);
        }
        t::Protoss_Dragoon => {
            any |= grant_upgrade(g, owner, new_owner, up::Singularity_Charge);
        }
        t::Protoss_High_Templar => {
            any |= grant_upgrade(g, owner, new_owner, up::Khaydarin_Amulet);
            grant_tech(g, new_owner, tt::Archon_Warp);
            grant_tech(g, new_owner, tt::Psionic_Storm);
            grant_tech(g, new_owner, tt::Hallucination);
        }
        t::Protoss_Shuttle => {
            any |= grant_upgrade(g, owner, new_owner, up::Gravitic_Drive);
        }
        t::Protoss_Scout => {
            any |= grant_upgrade(g, owner, new_owner, up::Apial_Sensors);
            any |= grant_upgrade(g, owner, new_owner, up::Gravitic_Thrusters);
        }
        t::Protoss_Arbiter => {
            any |= grant_upgrade(g, owner, new_owner, up::Khaydarin_Core);
            grant_tech(g, new_owner, tt::Recall);
            grant_tech(g, new_owner, tt::Stasis_Field);
        }
        t::Protoss_Carrier => {
            any |= grant_upgrade(g, owner, new_owner, up::Carrier_Capacity);
        }
        t::Protoss_Reaver => {
            any |= grant_upgrade(g, owner, new_owner, up::Scarab_Damage);
            any |= grant_upgrade(g, owner, new_owner, up::Reaver_Capacity);
        }
        t::Protoss_Observer => {
            any |= grant_upgrade(g, owner, new_owner, up::Sensor_Array);
            any |= grant_upgrade(g, owner, new_owner, up::Gravitic_Boosters);
        }
        t::Zerg_Lurker => {
            grant_tech(g, new_owner, tt::Lurker_Aspect);
        }
        _ => {}
    }
    on_unit_deselect(g, u);
    if u_grounded_building(g, u) {
        let f = g.get_at(unit::build_queue, u, 0);
        if f != t::None && f <= t::Spell_Disruption_Web {
            crate::orders_build_production::cancel_build_queue_2(g, u);
            crate::iscript::sprite_run_anim(g, g.get(thingy::sprite, u), iscript_anims::WorkingToIdle);
        }
        if unit_is_researching(g, u) {
            crate::orders_build_production::cancel_research(g, u, false);
        }
        if unit_is_upgrading(g, u) {
            crate::orders_build_production::cancel_upgrade(g, u, false);
        }
    }
    let ut = g.get(unit::unit_type, u);
    if unit_is_reaver(g, ut) || unit_is_carrier(g, ut) {
        crate::orders_build_production::cancel_build_queue_2(g, u);
        g.set(unit::current_build_unit, u, NIL);
        g.set(unit::secondary_order_state, u, 0);
    }
    M::rec_set_unit_owner(g, u, new_owner, true);
    if new_owner < 8 {
        set_sprite_owner(g, u, new_owner);
    }
    if any {
        crate::orders_build_production::apply_upgrades_to_player_units(g, new_owner);
    }
    let mut idle = u_completed(g, u);
    if u_loaded(g, u) {
        idle = false;
    } else if u_grounded_building(g, u) && g.get(unit::secondary_order_type, u) == orders::BuildAddon && {
        let c = g.get(unit::current_build_unit, u);
        c != NIL && !u_completed(g, c)
    } {
        idle = false;
    } else if ut_powerup(g, ut) {
        idle = false;
    } else if unit_is(g, ut, t::Protoss_Interceptor) {
        idle = false;
    } else if unit_is(g, ut, t::Protoss_Scarab) {
        idle = false;
    } else if unit_is(g, ut, t::Terran_Nuclear_Missile) {
        idle = false;
    }
    if idle {
        let c = g.get(player::controller, new_owner as u32);
        if c == player_t::controller_rescue_passive {
            crate::orders_combat::set_unit_order(g, u, orders::RescuePassive);
        } else if c == player_t::controller_neutral {
            crate::orders_combat::set_unit_order(g, u, orders::Neutral);
        } else {
            let idle_order = urow(g.t, ut).human_ai_idle as OrderTypeId;
            crate::orders_combat::set_unit_order(g, u, idle_order);
        }
    }
}

/// bwgame.h:3724-3726 (3 lines). C++: `void set_remove_timer(unit_t* u, int timer)`
pub fn set_remove_timer<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, timer: i32) {
    let cur = g.get(unit::remove_timer, u);
    if cur == 0 || timer < cur {
        g.set(unit::remove_timer, u, timer);
    }
}

/// bwgame.h:3728-3732 (5 lines). C++: `int default_remove_timer(const unit_t* u) const`
pub fn default_remove_timer<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> i32 {
    if u_hallucination(g, u) {
        return 1350;
    }
    if unit_is(g, g.get(unit::unit_type, u), crate::enums::unit_types::Zerg_Broodling) {
        return 1800;
    }
    0
}

/// bwgame.h:3734-3736 (3 lines). C++: `void set_remove_timer(unit_t* u)`
pub fn set_remove_timer_2<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let t = default_remove_timer(g, u);
    set_remove_timer(g, u, t);
}

/// bwgame.h:4028-4049 (22 lines). C++: `void refresh_unit_position(unit_t* u)`
pub fn refresh_unit_position<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    use crate::enums::sprite_t;
    let turret = unit_turret(g, u);
    if turret != NIL {
        let ep = g.get_xy(flingy::exact_position, u);
        g.set_xy(flingy::exact_position, turret, ep);
        let p = to_xy(g, ep);
        g.set_xy(flingy::position, turret, p);
        crate::sprites_images::move_sprite(g, g.get(thingy::sprite, turret), p);
    }
    if us_hidden(g, u) {
        let s = g.get(thingy::sprite, u);
        g.set(sprite::flags, s, g.get(sprite::flags, s) & !sprite_t::flag_hidden);
        if turret != NIL {
            let ts = g.get(thingy::sprite, turret);
            g.set(sprite::flags, ts, g.get(sprite::flags, ts) & !sprite_t::flag_hidden);
        }
        g.list_remove(list(game::hidden_units, 0), thingy::link, u);
        g.list_insert_second(list(game::visible_units, 0), thingy::link, u);
    }
    crate::vision_fog_creep::refresh_unit_vision(g, u);
    crate::sprites_images::update_unit_sprite(g, u);
    crate::unit_finder::unit_finder_insert(g, u);
    if u_grounded_building(g, u) {
        crate::collision_repulse::set_unit_tiles_occupied(g, g.get(unit::unit_type, u), spos(g, u));
    }
    crate::collision_repulse::check_unit_collision(g, u);
    if u_flying(g, u) {
        crate::collision_repulse::increment_repulse_field(g, u);
    }
    crate::flingy_movement::reset_movement_state(g, u);
    if turret != NIL {
        crate::flingy_movement::reset_movement_state(g, turret);
    }
}

/// bwgame.h:4521-4550 (30 lines). C++: `void order_Die(unit_t* u)`
pub fn order_Die<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    use crate::enums::{iscript_anims, image_t, sprite_types, unit_types as t};
    if g.get(unit::user_action_flags, u) & 4 != 0 {
        hide_unit(g, u, true);
    }
    let su = g.get(unit::subunit, u);
    if su != NIL {
        let ss = g.get(thingy::sprite, su);
        let us = g.get(thingy::sprite, u);
        let main_image = g.get(sprite::main_image, ss);
        if main_image != NIL {
            g.list_remove(list(sprite::images, ss as u32), image::link, main_image);
            g.list_push_front(list(sprite::images, us as u32), image::link, main_image);
            g.set(image::sprite, main_image, us);
            i_unset_flag(g, main_image, image_t::flag_has_directional_frames);
        }
        M::rec_destroy_unit(g, su);
        g.set(unit::subunit, u, NIL);
    }
    g.set(unit::order_state, u, 1);
    if !us_hidden(g, u) && (!u_hallucination(g, u) || u_lifetime_expired(g, u)) {
        crate::iscript::sprite_run_anim(g, g.get(thingy::sprite, u), iscript_anims::Death);
        destroy_unit_impl(g, u);
    } else {
        if u_hallucination(g, u) {
            // play_sound(619, u): no state effect
            let us = g.get(thingy::sprite, u);
            let tt = crate::sprites_images::create_thingy(g, sprite_types::SPRITEID_Hallucination_Death1, g.get_xy(sprite::position, us), 0);
            if tt != NIL {
                let ts = g.get(thingy::sprite, tt);
                g.set(sprite::elevation_level, ts, g.get(sprite::elevation_level, us).wrapping_add(1));
                if !us_hidden(g, tt) {
                    let v = crate::vision_fog_creep::tile_visibility(g, g.get_xy(sprite::position, ts));
                    crate::sprites_images::set_sprite_visibility(g, ts, v as i32);
                }
            }
        }
        hide_unit(g, u, true);
        M::rec_destroy_unit(g, u);
    }
}

/// bwgame.h:12716-12751 (36 lines). C++: `void remove_target_references(unit_t* u, const unit_t* target)`
pub fn remove_target_references<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId) {
    // bwgame.h:12716-12751. The turret recursion is one level deep (see set_unit_owner) and unrolled; the order-queue
    // sweep of `u` runs after the turret's whole call, as in C++.
    remove_target_references_head(g, u, target);
    let turret = unit_turret(g, u);
    if turret != NIL {
        remove_target_references_head(g, turret, target);
        remove_target_references_queue(g, turret, target);
    }
    remove_target_references_queue(g, u, target);
}

/// bwgame.h:12753-12756 (4 lines). C++: `void remove_target_references(bullet_t* b, const unit_t* target)`
pub fn remove_target_references_2<M: Mem>(g: &mut GameState<'_, M>, b: BulletId, target: UnitId) {
    if g.get(bullet::bullet_target, b) == target {
        g.set(bullet::bullet_target, b, NIL);
    }
    if g.get(bullet::bullet_owner_unit, b) == target {
        g.set(bullet::bullet_owner_unit, b, NIL);
    }
}

/// bwgame.h:12801-12826 (26 lines). C++: `void update_dead_unit(unit_t* u)`
pub fn update_dead_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let s = g.get(thingy::sprite, u);
    if s != NIL {
        if us_hidden(g, u) {
            crate::sprites_images::destroy_sprite(g, s);
            g.set(thingy::sprite, u, NIL);
        } else if !crate::iscript::iscript_execute_sprite(g, s) {
            g.set(thingy::sprite, u, NIL);
        }
    }
    if u_status_flag(g, u, 0x4000) {
        g.fail(ErrorFlag::Invariant, 12812); // error("update_dead_unit: fixme some creep stuff?")
        return;
    }
    let s = g.get(thingy::sprite, u);
    if s != NIL {
        let owner = g.get(unit::owner, u) as u32;
        if g.sc.update_tiles && g.get(player::controller, owner) == crate::enums::player_t::controller_occupied {
            let sv = g.get(player::shared_vision, owner) as i32;
            let fl = u_flying(g, u);
            crate::vision_fog_creep::reveal_sight_at(g, g.get_xy(sprite::position, s), 1, sv, fl);
        }
        crate::sprites_images::update_unit_sprite(g, u);
    } else {
        while !g.list_empty(list(unit::order_queue, u as u32)) {
            let front = g.list_front(list(unit::order_queue, u as u32));
            crate::orders_combat::remove_queued_order(g, u, front);
        }
        g.list_remove(list(game::dead_units, 0), thingy::link, u);
        g.list_insert_second(list(game::free_units, 0), thingy::link, u); // units_container.push
    }
}

/// bwgame.h:15452-15484 (33 lines). C++: `void increment_unit_counts(unit_t* u, int count)`
pub fn increment_unit_counts<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, count: i32) {
    use crate::enums::group_flags as gf;
    if u_hallucination(g, u) {
        return;
    }
    let ut = g.get(unit::unit_type, u);
    if ut_turret(g, ut) {
        return;
    }
    let owner = g.get(unit::owner, u) as u32;
    let t = g.t;
    let row = urow(t, ut);
    let cnt = (g.get_at(player::unit_counts, owner, ut as u32) as i32).wrapping_add(count);
    g.set_at(player::unit_counts, owner, ut as u32, cnt as u16);
    let mut supply_required = row.supply_required;
    let race = crate::orders_combat::unit_race(g, ut);
    if race == crate::enums::race_t::zerg {
        if unit_is_egg(g, ut) {
            let q = g.get_at(unit::build_queue, u, 0);
            if q != crate::enums::unit_types::None {
                supply_required = urow(t, q).supply_required;
                if ut_two_units_in_one_egg(g, q) {
                    supply_required = supply_required.wrapping_mul(2);
                }
            }
        } else if ut_two_units_in_one_egg(g, ut) && !u_completed(g, u) {
            supply_required = supply_required.wrapping_mul(2);
        }
        let v = g.get_at(player::supply_used, owner, 0);
        g.set_at(player::supply_used, owner, 0, v.wrapping_add(supply_required.wrapping_mul(count)));
    } else if race == crate::enums::race_t::terran {
        let v = g.get_at(player::supply_used, owner, 1);
        g.set_at(player::supply_used, owner, 1, v.wrapping_add(supply_required.wrapping_mul(count)));
    } else if race == crate::enums::race_t::protoss {
        let v = g.get_at(player::supply_used, owner, 2);
        g.set_at(player::supply_used, owner, 2, v.wrapping_add(supply_required.wrapping_mul(count)));
    }
    let gfl = row.group_flags as u32;
    if gfl & gf::Factory != 0 {
        let v = g.get(player::factory_counts, owner);
        g.set(player::factory_counts, owner, v.wrapping_add(count));
    }
    if gfl & gf::Men != 0 {
        let v = g.get(player::non_building_counts, owner);
        g.set(player::non_building_counts, owner, v.wrapping_add(count));
    } else if gfl & gf::Building != 0 {
        let v = g.get(player::building_counts, owner);
        g.set(player::building_counts, owner, v.wrapping_add(count));
    } else if unit_is_egg(g, ut) {
        let v = g.get(player::non_building_counts, owner);
        g.set(player::non_building_counts, owner, v.wrapping_add(count));
    }
    // C++ keeps an int and clamps at 0; the stored u16 cannot go negative, so clamp the signed sum before storing
    if cnt < 0 {
        g.set_at(player::unit_counts, owner, ut as u32, 0);
    }
}

/// bwgame.h:15855-16004 (150 lines). C++: `bool initialize_unit_type(unit_t* u, const unit_type_t* unit_type, xy pos, int owner)`
pub fn initialize_unit_type<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, unit_type: UnitTypeId, pos: Xy, owner: i32) -> bool {
    // make_thingy_setter(iscript_unit, u): restored on every exit path
    let prev = g.sc.iscript_unit;
    g.sc.iscript_unit = u;
    let r = initialize_unit_type_impl(g, u, unit_type, pos, owner);
    g.sc.iscript_unit = prev;
    r
}

/// bwgame.h:16006-16020 (15 lines). C++: `void kill_interceptors(unit_t* u)`
pub fn kill_interceptors<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !unit_is_carrier(g, g.get(unit::unit_type, u)) {
        return;
    }
    let mut n = g.list_front(list(unit_union::carrier_inside_units, u as u32));
    while n != NIL {
        let next = g.link_next(unit_union::fighter_link, n);
        kill_unit(g, n);
        n = next;
    }
    let outside = list(unit_union::carrier_outside_units, u as u32);
    let mut n = g.list_front(outside);
    while n != NIL {
        let next = g.link_next(unit_union::fighter_link, n);
        g.set(unit_union::fighter_parent, n, NIL);
        let timer = crate::rng::lcg_rand_ranged(g, 39, 15, 45);
        set_remove_timer(g, n, timer);
        g.list_remove(outside, unit_union::fighter_link, n);
        let c = g.get(unit_union::carrier_outside_count, u);
        g.set(unit_union::carrier_outside_count, u, c.wrapping_sub(1));
        g.set_at(unit_union::fighter_link, n, 0, NIL);
        g.set_at(unit_union::fighter_link, n, 1, NIL);
        n = next;
    }
}

/// bwgame.h:16022-16218 (197 lines). C++: `void destroy_unit_impl(unit_t* u)`
pub fn destroy_unit_impl<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    use crate::enums::{iscript_anims, orders, sprite_t, unit_t, unit_types as t};
    let ut = g.get(unit::unit_type, u);
    if unit_is_carrier(g, ut) {
        kill_interceptors(g, u);
    } else if unit_is_reaver(g, ut) {
        // reaver.{inside,outside}_units share the carrier union layout
        let mut n = g.list_front(list(unit_union::carrier_inside_units, u as u32));
        while n != NIL {
            let next = g.link_next(unit_union::fighter_link, n);
            kill_unit(g, n);
            n = next;
        }
        let outside = list(unit_union::carrier_outside_units, u as u32);
        let mut n = g.list_front(outside);
        while n != NIL {
            let next = g.link_next(unit_union::fighter_link, n);
            g.set(unit_union::fighter_parent, n, NIL);
            g.list_remove(outside, unit_union::fighter_link, n);
            let c = g.get(unit_union::carrier_outside_count, u);
            g.set(unit_union::carrier_outside_count, u, c.wrapping_sub(1));
            g.set_at(unit_union::fighter_link, n, 0, NIL);
            g.set_at(unit_union::fighter_link, n, 1, NIL);
            n = next;
        }
    } else if unit_is_ghost(g, ut) {
        let dot = g.get(unit_union::ghost_nuke_dot, u);
        if dot != NIL {
            crate::iscript::sprite_run_anim(g, g.get(thingy::sprite, dot), iscript_anims::Death);
            g.set(unit_union::ghost_nuke_dot, u, NIL);
        }
    } else if ut_resource(g, ut) {
        g.set(building_union::resource_is_being_gathered, u, false);
        let q = list(building_union::resource_gather_queue, u as u32);
        while !g.list_empty(q) {
            let gatherer = g.list_front(q);
            g.set(unit::worker_gather_target, gatherer, NIL);
            g.list_pop_front(q, unit::worker_gather_link);
        }
    } else {
        match ut {
            t::Protoss_Interceptor | t::Protoss_Scarab => {
                if u_completed(g, u) {
                    let parent = g.get(unit_union::fighter_parent, u);
                    if parent != NIL {
                        let pt = g.get(unit::unit_type, parent);
                        if g.get(unit_union::fighter_is_outside, u) {
                            if unit_is(g, pt, t::Protoss_Carrier) || unit_is(g, pt, t::Protoss_Reaver) {
                                // carrier and reaver have the same union layout; the type test only selects the branch
                                g.list_remove(list(unit_union::carrier_outside_units, parent as u32), unit_union::fighter_link, u);
                                let c = g.get(unit_union::carrier_outside_count, parent);
                                g.set(unit_union::carrier_outside_count, parent, c.wrapping_sub(1));
                            }
                        } else if unit_is(g, pt, t::Protoss_Carrier) || unit_is(g, pt, t::Protoss_Reaver) {
                            g.list_remove(list(unit_union::carrier_inside_units, parent as u32), unit_union::fighter_link, u);
                            let c = g.get(unit_union::carrier_inside_count, parent);
                            g.set(unit_union::carrier_inside_count, parent, c.wrapping_sub(1));
                        }
                    }
                    g.set(unit_union::fighter_parent, u, NIL);
                    g.set_at(unit_union::fighter_link, u, 0, NIL);
                    g.set_at(unit_union::fighter_link, u, 1, NIL);
                }
            }
            t::Terran_Nuclear_Silo => {
                let nuke = g.get(building_union::silo_nuke, u);
                if nuke != NIL {
                    kill_unit(g, nuke);
                    g.set(building_union::silo_nuke, u, NIL);
                }
            }
            t::Terran_Nuclear_Missile => {
                let c = g.get(unit::connected_unit, u);
                if c != NIL && unit_is(g, g.get(unit::unit_type, c), t::Terran_Nuclear_Silo) {
                    g.set(building_union::silo_nuke, c, NIL);
                    g.set(building_union::silo_ready, c, false);
                    g.set(unit::connected_unit, u, NIL);
                }
            }
            t::Protoss_Pylon => {
                let psionic = list(game::psionic_matrix_units, 0);
                let link = building_union::pylon_psionic_matrix_link;
                // OpenBW links its first Pylon to a sentinel. Our first Pylon has
                // a NIL predecessor, so include the head when checking membership.
                if g.link_prev(link, u) != NIL || g.list_front(psionic) == u {
                    g.list_remove(psionic, link, u);
                    g.set_at(link, u, 0, NIL);
                    g.set_at(link, u, 1, NIL);
                }
                g.set0(game::update_psionic_matrix, true);
                let ps = g.get(building_union::pylon_psi_field_sprite, u);
                if ps != NIL {
                    crate::sprites_images::destroy_sprite(g, ps);
                    g.set(building_union::pylon_psi_field_sprite, u, NIL);
                }
            }
            t::Zerg_Nydus_Canal => {
                let exit = g.get(building_union::nydus_exit, u);
                if exit != NIL {
                    g.set(building_union::nydus_exit, u, NIL);
                    g.set(building_union::nydus_exit, exit, NIL);
                    kill_unit(g, exit);
                }
            }
            _ => {}
        }
    }
    if u_loaded(g, u) {
        crate::orders_combat::unit_unload_impl(g, u, true);
    }
    for i in 0..8u32 {
        let n = get_unit_2(g, g.get_at(unit::loaded_units, u, i) as u32);
        if n != NIL {
            if unit_is(g, g.get(unit::unit_type, u), t::Terran_Bunker) {
                if !crate::orders_combat::unit_unload(g, n) {
                    kill_unit(g, n);
                }
            } else {
                kill_unit(g, n);
            }
        }
    }
    g.fill(unit::loaded_units, u, 8, 0u16);
    let mut n = g.list_front(list(game::visible_units, 0));
    while n != NIL {
        remove_target_references(g, n, u);
        n = g.link_next(thingy::link, n);
    }
    let mut n = g.list_front(list(game::hidden_units, 0));
    while n != NIL {
        remove_target_references(g, n, u);
        n = g.link_next(thingy::link, n);
    }
    let mut n = g.list_front(list(game::active_bullets, 0));
    while n != NIL {
        remove_target_references_2(g, n, u);
        n = g.link_next(thingy::link, n);
    }
    let ut = g.get(unit::unit_type, u);
    if ut_worker(g, ut) {
        let gt = g.get(unit::worker_gather_target, u);
        if gt != NIL {
            if g.get(unit::worker_is_gathering, u) {
                crate::orders_worker::gather_queue_next(g, u, gt);
            } else {
                g.list_remove(list(building_union::resource_gather_queue, gt as u32), unit::worker_gather_link, u);
                g.set(unit::worker_gather_target, u, NIL);
            }
        }
    }
    let owner = g.get(unit::owner, u) as u32;
    if ut_turret(g, ut) {
        increment_unit_counts(g, u, -1);
        g.set(unit::subunit, u, NIL);
        g.list_remove(list(player::units, owner), unit::player_units_link, u);
        g.list_insert_second(list(game::dead_units, 0), thingy::link, u);
    } else {
        let tid = ut;
        if tid == t::Terran_Refinery || tid == t::Zerg_Extractor || tid == t::Protoss_Assimilator {
            if tid == t::Zerg_Extractor {
                crate::vision_fog_creep::remove_extractor_creep(g, tid, spos(g, u), true);
            }
            if u_completed(g, u) {
                add_completed_unit(g, u, -1, false);
            }
            u_unset_status_flag(g, u, unit_t::status_flag_completed);
            morph_unit(g, u, t::Resource_Vespene_Geyser);
            let nt = g.get(unit::unit_type, u);
            g.set(unit::order_type, u, urow(g.t, nt).human_ai_idle as OrderTypeId);
            g.set_xy(unit::order_target_pos, u, xy(0, 0));
            g.set(unit::order_target_unit, u, NIL);
            g.set(unit::order_state, u, 0);
            g.set(unit::order_unit_type, u, t::None);
            g.set(thingy::hp, u, urow(g.t, nt).hitpoints);
            M::rec_set_unit_owner(g, u, 11, false);
            set_sprite_owner(g, u, 11);
            u_set_status_flag(g, u, unit_t::status_flag_completed);
            add_completed_unit(g, u, 1, true);
        } else {
            stop_unit(g, u);
            if !us_hidden(g, u) {
                crate::unit_finder::unit_finder_remove(g, u);
                if u_grounded_building(g, u) {
                    crate::collision_repulse::set_unit_tiles_unoccupied(g, ut, spos(g, u));
                }
                if u_flying(g, u) {
                    crate::collision_repulse::decrement_repulse_field(g, u);
                }
            }
            if !ut_building(g, ut) {
                if g.get(unit::cloak_counter, u) != 0 {
                    g.set(unit::cloak_counter, u, 0);
                }
                // `cloaked_unit_link.first` is the PREV pointer (replicated as is)
                if g.get_at(unit::cloaked_unit_link, u, 0) != NIL {
                    g.list_remove(list(game::cloaked_units, 0), unit::cloaked_unit_link, u);
                    g.set_at(unit::cloaked_unit_link, u, 0, NIL);
                    g.set_at(unit::cloaked_unit_link, u, 1, NIL);
                }
                if u_passively_cloaked(g, u) {
                    u_unset_status_flag(g, u, unit_t::status_flag_passively_cloaked);
                }
                // if u_requires_detector(u): todo: callback for sound (no state effect)
            }
            if u_grounded_building(g, u) {
                if g.get(unit::secondary_order_type, u) == orders::BuildAddon {
                    let c = g.get(unit::current_build_unit, u);
                    if c != NIL && !u_completed(g, c) {
                        crate::orders_build_production::cancel_building_unit(g, c);
                    }
                }
                if g.get(unit::building_addon, u) != NIL {
                    crate::orders_build_production::building_abandon_addon(g, u);
                }
                if g.get(unit::building_researching_type, u) != crate::enums::tech_types::None {
                    crate::orders_build_production::cancel_research(g, u, true);
                }
                if g.get(unit::building_upgrading_type, u) != crate::enums::upgrade_types::None {
                    crate::orders_build_production::cancel_upgrade(g, u, true);
                }
                if crate::orders_combat::unit_race(g, ut) == crate::enums::race_t::zerg {
                    if unit_is_morphing_building(g, u) {
                        u_set_status_flag(g, u, unit_t::status_flag_completed);
                    }
                    if !crate::vision_fog_creep::remove_creep_provider_2(g, u) {
                        u_set_status_flag(g, u, unit_t::status_flag_4000);
                    }
                }
                if g.get_at(unit::build_queue, u, 0) != t::None {
                    crate::orders_build_production::cancel_build_queue_2(g, u);
                }
            }
            if ut_flying_building(g, ut) && g.get(unit::building_is_landing, u) {
                crate::collision_repulse::set_unit_tiles_unoccupied(g, ut, g.get_xy(unit::order_target_pos, u));
            }
            let p = g.get(unit::path, u);
            if p != NIL {
                crate::pathfinding::free_path_2(g, p);
                g.set(unit::path, u, NIL);
            }
            let c = g.get(unit::current_build_unit, u);
            if c != NIL {
                let so = g.get(unit::secondary_order_type, u);
                if so == orders::Train || so == orders::TrainFighter {
                    kill_unit(g, c);
                }
            }
            set_secondary_order(g, u, orders::Nothing);
            crate::orders_worker::drop_carried_items(g, u);
            on_unit_deselect(g, u);
            // on_unit_destroy(u): UI callback, no state effect
            increment_unit_counts(g, u, -1);
            if u_completed(g, u) {
                add_completed_unit(g, u, -1, false);
            }
            g.list_remove(list(player::units, owner), unit::player_units_link, u);
            if unit_is_map_revealer(g, ut) {
                g.list_remove(list(game::map_revealer_units, 0), thingy::link, u);
            } else if us_hidden(g, u) {
                g.list_remove(list(game::hidden_units, 0), thingy::link, u);
            } else {
                g.list_remove(list(game::visible_units, 0), thingy::link, u);
            }
            g.list_insert_second(list(game::dead_units, 0), thingy::link, u);
        }
    }
}

/// bwgame.h:16220-16231 (12 lines). C++: `void destroy_unit(unit_t* u)`
pub fn destroy_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    // bwgame.h:16220-16231: destroy_unit(turret) is one level deep (the turret has no turret); unrolled.
    let turret = unit_turret(g, u);
    if turret != NIL {
        destroy_unit_one(g, turret);
        g.set(unit::subunit, u, NIL);
    }
    destroy_unit_one(g, u);
}

/// bwgame.h:16233-16315 (83 lines). C++: `bool initialize_unit(unit_t* u, const unit_type_t* unit_type, xy pos, int owner)`
pub fn initialize_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, unit_type: UnitTypeId, pos: Xy, owner: i32) -> bool {
    use crate::enums::{orders, sprite_t, unit_types as t};
    g.set_at(unit::order_queue, u, 0, NIL);
    g.set_at(unit::order_queue, u, 1, NIL);
    g.set(unit::auto_target_unit, u, NIL);
    g.set(unit::connected_unit, u, NIL);
    g.set(unit::order_queue_count, u, 0);
    g.set(unit::order_process_timer, u, 0);
    g.set(unit::unknown_0x086, u, 0);
    g.set(unit::attack_notify_timer, u, 0);
    g.set(unit::previous_unit_type, u, t::None);
    g.set(unit::last_event_timer, u, 0);
    g.set(unit::last_event_color, u, 0);
    g.set(unit::rank_increase, u, 0);
    g.set(unit::kill_count, u, 0);
    g.set(unit::remove_timer, u, 0);
    g.set(unit::defensive_matrix_hp, u, 0);
    g.set(unit::defensive_matrix_timer, u, 0);
    g.set(unit::stim_timer, u, 0);
    g.set(unit::ensnare_timer, u, 0);
    g.set(unit::lockdown_timer, u, 0);
    g.set(unit::irradiate_timer, u, 0);
    g.set(unit::stasis_timer, u, 0);
    g.set(unit::plague_timer, u, 0);
    g.set(unit::storm_timer, u, 0);
    g.set(unit::irradiated_by, u, NIL);
    g.set(unit::irradiate_owner, u, 0);
    g.set(unit::parasite_flags, u, 0);
    g.set(unit::cycle_counter, u, 0);
    g.set(unit::blinded_by, u, 0);
    g.set(unit::maelstrom_timer, u, 0);
    g.set(unit::acid_spore_count, u, 0);
    g.fill(unit::acid_spore_time, u, 9, 0i32);
    g.set(unit::status_flags, u, 0);
    g.set(unit::user_action_flags, u, 0);
    g.set(unit::pathing_flags, u, 0);
    g.set(unit::previous_hp, u, 1);
    g.set_xy(unit::building_rally_pos, u, xy(0, 0)); // u->building.rally = {}
    g.set(unit::building_rally_unit, u, NIL);
    if !initialize_unit_type(g, u, unit_type, pos, owner) {
        return false;
    }
    g.fill(unit::build_queue, u, 5, t::None); // placement-new of the static_vector: empty
    g.fill(unit::build_queue_limbo, u, 5, t::None);
    let gen = g.get(unit::unit_id_generation, u);
    g.set(unit::unit_id_generation, u, gen.wrapping_add(1));
    let w = crate::rng::lcg_rand(g, 15) & 0xff;
    g.set(unit::wireframe_randomizer, u, w);
    let ut = g.get(unit::unit_type, u);
    let hp10 = urow(g.t, ut).hitpoints / 10;
    // 1_fp8 is raw 1
    g.set(thingy::hp, u, if ut_turret(g, ut) { 1 } else { hp10 });
    if u_grounded_building(g, u) {
        g.set(unit::order_type, u, urow(g.t, ut).human_ai_idle as OrderTypeId);
    } else {
        g.set(unit::order_type, u, orders::Nothing);
    }
    set_secondary_order(g, u, orders::Nothing);
    g.set_at(unit::unit_finder_bounding_box, u, 0, -1);
    g.set_at(unit::unit_finder_bounding_box, u, 1, -1);
    g.set_at(unit::unit_finder_bounding_box, u, 2, -1);
    g.set_at(unit::unit_finder_bounding_box, u, 3, -1);
    g.list_push_front(list(player::units, owner as u32), unit::player_units_link, u);
    increment_unit_counts(g, u, 1);
    let s = g.get(thingy::sprite, u);
    if u_grounded_building(g, u) {
        crate::unit_finder::unit_finder_insert(g, u);
        crate::collision_repulse::set_unit_tiles_occupied(g, ut, g.get_xy(sprite::position, s));
        crate::collision_repulse::check_unit_collision(g, u);
        if u_flying(g, u) {
            crate::collision_repulse::increment_repulse_field(g, u);
        }
        crate::sprites_images::set_construction_graphic(g, u, true);
        crate::sprites_images::set_sprite_visibility(g, s, 0);
    } else {
        g.set(sprite::flags, s, g.get(sprite::flags, s) | sprite_t::flag_hidden);
        crate::sprites_images::set_sprite_visibility(g, s, 0);
    }
    g.set(unit::detected_flags, u, 0xffff_ffff);
    if ut_turret(g, ut) {
        g.set(sprite::flags, s, g.get(sprite::flags, s) | sprite_t::flag_turret);
    } else if !us_hidden(g, u) {
        crate::vision_fog_creep::refresh_unit_vision(g, u);
    }
    if unit_is_vulture(g, ut) {
        g.set(unit_union::vulture_spider_mine_count, u, 3);
    }
    true
}

/// bwgame.h:16317-16358 (42 lines). C++: `unit_t* create_unit(const unit_type_t* unit_type, xy pos, int owner)`
pub fn create_unit<M: Mem>(g: &mut GameState<'_, M>, unit_type: UnitTypeId, pos: Xy, owner: i32) -> UnitId {
    use crate::enums::unit_types as t;
    if unit_type == t::None {
        g.fail(ErrorFlag::Invariant, 16318); // error("attempt to create unit of null type")
        return NIL;
    }
    crate::rng::lcg_rand(g, 14);
    let u = create_unit_get_new(g, unit_type, pos, owner);
    if u == NIL {
        return NIL;
    }
    if u_grounded_building(g, u) {
        g.list_insert_second(list(game::visible_units, 0), thingy::link, u);
    } else {
        g.list_insert_second(list(game::hidden_units, 0), thingy::link, u);
    }
    let turret_type = urow(g.t, unit_type).turret_unit_type as UnitTypeId;
    if unit_type < t::Terran_Command_Center && turret_type != t::None {
        let su = create_unit_get_new(g, turret_type, pos, owner);
        if su == NIL {
            M::rec_destroy_unit(g, u);
            return NIL;
        }
        g.set(unit::subunit, u, su);
        g.set(unit::subunit, su, u);
        let main_u = g.get(sprite::main_image, g.get(thingy::sprite, u));
        let off = crate::sprites_images::get_image_lo_offset(g, main_u, 2, 0, false);
        crate::sprites_images::set_image_offset(g, g.get(sprite::main_image, g.get(thingy::sprite, su)), off);
        if ut_turret(g, g.get(unit::unit_type, u)) {
            g.fail(ErrorFlag::Invariant, 16349);
        }
        if !ut_turret(g, g.get(unit::unit_type, su)) {
            g.fail(ErrorFlag::Invariant, 16350);
        }
    } else {
        g.set(unit::subunit, u, NIL);
    }
    u
}

/// bwgame.h:16360-16363 (4 lines). C++: `unit_t* create_unit(UnitTypes unit_type_id, xy pos, int owner)`
pub fn create_unit_2<M: Mem>(g: &mut GameState<'_, M>, unit_type_id: UnitTypeId, pos: Xy, owner: i32) -> UnitId {
    if unit_type_id >= crate::layout::N_UNIT_TYPES as u16 {
        g.fail(ErrorFlag::Invariant, 16361); // error("attempt to create unit with invalid id")
        return NIL;
    }
    create_unit(g, unit_type_id, pos, owner)
}

/// bwgame.h:16378-16432 (55 lines). C++: `void apply_unit_effects(unit_t*u)`
pub fn apply_unit_effects<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    use crate::enums::{tech_types, weapon_types};
    if g.get(unit::defensive_matrix_timer, u) != 0 {
        if u_invincible(g, u) || !crate::spells_tech::unit_tech_target_valid(g, u, tech_types::Defensive_Matrix, u) {
            g.set(unit::defensive_matrix_hp, u, 0);
            g.set(unit::defensive_matrix_timer, u, 0);
        } else {
            crate::spells_tech::create_defensive_matrix_image(g, u);
        }
    }
    let timer = g.get(unit::lockdown_timer, u);
    if timer != 0 {
        g.set(unit::lockdown_timer, u, 0);
        crate::spells_tech::lockdown_unit(g, u);
        g.set(unit::lockdown_timer, u, timer);
    }
    let timer = g.get(unit::maelstrom_timer, u);
    if timer != 0 {
        g.set(unit::maelstrom_timer, u, 0);
        crate::spells_tech::maelstrom_unit(g, u);
        g.set(unit::maelstrom_timer, u, timer);
    }
    if g.get(unit::irradiate_timer, u) != 0 {
        if !crate::weapons_bullets_damage::weapon_can_target_unit(g, weapon_types::Irradiate, u) {
            g.set(unit::irradiate_timer, u, 0);
            g.set(unit::irradiated_by, u, NIL);
        } else {
            let timer = g.get(unit::irradiate_timer, u);
            g.set(unit::irradiate_timer, u, 0);
            let by = g.get(unit::irradiated_by, u);
            let ow = g.get(unit::irradiate_owner, u);
            crate::spells_tech::irradiate_unit(g, u, by, ow);
            g.set(unit::irradiate_timer, u, timer);
        }
    }
    let timer = g.get(unit::ensnare_timer, u);
    if timer != 0 {
        g.set(unit::ensnare_timer, u, 0);
        crate::spells_tech::ensnare_unit(g, u);
        g.set(unit::ensnare_timer, u, timer);
    }
    let timer = g.get(unit::stasis_timer, u);
    if timer != 0 {
        g.set(unit::stasis_timer, u, 0);
        crate::spells_tech::stasis_unit(g, u);
        g.set(unit::stasis_timer, u, timer);
    }
    let timer = g.get(unit::plague_timer, u);
    if timer != 0 {
        g.set(unit::plague_timer, u, 0);
        crate::spells_tech::plague_unit(g, u);
        g.set(unit::plague_timer, u, timer);
    }
    if g.get(unit::acid_spore_count, u) != 0 {
        let img = crate::spells_tech::acid_spore_image(g, u);
        let su = g.get(unit::subunit, u);
        let target = if su != NIL { su } else { u };
        crate::sprites_images::create_image(g, img, g.get(thingy::sprite, target), xy(0, 0), 0 /* image_order_top */, NIL);
    }
}

/// bwgame.h:16434-16441 (8 lines). C++: `int damage_overlay_states(const unit_t* u) const`
pub fn damage_overlay_states<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> i32 {
    let s = g.get(thingy::sprite, u);
    let mi = g.get(sprite::main_image, s);
    let it = g.get(image::image_type, mi) as usize;
    if g.t.images.get(it).map_or(0, |r| r.damage_filename_index) == 0 {
        return 0;
    }
    // global_st.image_lo_offsets[it][1][0]: count the offsets != (127,127) in lo file 1 (damage), frame 0.
    // `geom.lo` is indexed `image_type * 6 + lo_index` (tables.rs ImageGeom).
    let geom = &g.t.geom;
    let mut n = 0i32;
    if let Some(lo) = geom.lo.get(it * 6 + 1) {
        if lo[1] != 0 {
            if let Some(row) = geom.lo_rows.get(lo[0] as usize) {
                let mut k = 0u32;
                while k < row[1] {
                    if let Some(v) = geom.lo_xy.get((row[0] + k) as usize) {
                        if v[0] != 127 || v[1] != 127 {
                            n += 1;
                        }
                    }
                    k += 1;
                }
            }
        }
    }
    2 * n
}

/// bwgame.h:16465-16475 (11 lines). C++: `void set_unit_heading(unit_t* u, direction_t heading)`
pub fn set_unit_heading<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, heading: Dir) {
    g.set(flingy::next_velocity_direction, u, heading);
    g.set(flingy::heading, u, heading);
    g.set(flingy::current_velocity_direction, u, heading);
    let v = direction_xy(g, heading, g.get(flingy::current_speed, u));
    g.set_xy(flingy::velocity, u, v);
    crate::flingy_movement::set_next_target_waypoint(g, u, spos(g, u));
    let s = g.get(thingy::sprite, u);
    let mut img = g.list_front(list(sprite::images, s as u32));
    while img != NIL {
        crate::sprites_images::set_image_heading(g, img, heading);
        img = g.link_next(image::link, img);
    }
}

/// bwgame.h:16477-16499 (23 lines). C++: `void finish_building_unit(unit_t*u)`
pub fn finish_building_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    use crate::enums::iscript_anims;
    let ut = g.get(unit::unit_type, u);
    if g.get(unit::remaining_build_time, u) != 0 {
        let r = urow(g.t, ut);
        g.set(thingy::hp, u, r.hitpoints);
        g.set(unit::shield_points, u, r.shield_points << 8);
        g.set(unit::remaining_build_time, u, 0);
    }
    if u_grounded_building(g, u) {
        g.set(unit::parasite_flags, u, 0);
        g.set(unit::blinded_by, u, 0);
        crate::sprites_images::set_construction_graphic(g, u, false);
        crate::iscript::sprite_run_anim(g, g.get(thingy::sprite, u), iscript_anims::Built);
    } else {
        if u_can_turn(g, u) {
            let mut dir = urow(g.t, ut).unit_direction;
            if dir == 32 {
                dir = crate::rng::lcg_rand(g, 36) % 32;
            }
            // 8_dir * dir: 8-bit wrapping direction
            set_unit_heading(g, u, (8i32.wrapping_mul(dir)) as u8);
        }
        if unit_is_trap(g, ut) {
            show_unit(g, u);
        }
    }
}

/// bwgame.h:16501-16690 (190 lines). C++: `std::pair<bool, xy> find_unit_placement(const unit_t* u, xy pos, rect bounds, bool terrain_displaces_unit) const`
pub fn find_unit_placement<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, pos: Xy, bounds: Rect, terrain_displaces_unit: bool) -> (bool, Xy) {
    let mut bounds = bounds;
    let (mw, mh) = (g.get0(game::map_width) as i32, g.get0(game::map_height) as i32);
    if bounds.from.x < 0 {
        bounds.from.x = 0;
    }
    if bounds.from.y < 0 {
        bounds.from.y = 0;
    }
    if bounds.to.x >= mw {
        bounds.to.x = mw - 1;
    }
    if bounds.to.y >= mh - 32 {
        bounds.to.y = mh - 32 - 1;
    }
    let ut = g.get(unit::unit_type, u);
    let bb0 = unit_inner_bounding_box(g, u, pos);
    let blocking_unit = crate::unit_finder::find_unit(g, bb0, |g2, t| placement_blocks(g2, u, t));
    if blocking_unit == NIL && is_in_bounds(g, bb0, rect(0, 0, mw, mh - 32)) {
        if u_flying(g, u) || crate::collision_repulse::unit_type_can_fit_at(g, ut, pos) {
            return (true, pos);
        }
        if !terrain_displaces_unit {
            g.set0(game::last_error, 60);
            return (false, xy(0, 0));
        }
    }
    let d = urow(g.t, ut);
    let mut width = 8i32;
    let mut height = 8i32;
    if blocking_unit != NIL {
        let bd = urow(g.t, g.get(unit::unit_type, blocking_unit));
        let new_width = d.dim_left.wrapping_add(bd.dim_right).wrapping_add(2);
        let new_height = d.dim_up.wrapping_add(bd.dim_down).wrapping_add(2);
        if new_width > width {
            width = new_width;
        }
        if new_height > height {
            height = new_height;
        }
    }
    loop {
        let npos = xy(pos.x.wrapping_sub(width), pos.y.wrapping_sub(height));
        if npos.x < bounds.from.x && npos.y < bounds.from.y && pos.x.wrapping_add(width) > bounds.to.x && pos.y.wrapping_add(height) > bounds.to.y {
            break;
        }
        if let Some(r) = find_unit_placement_scan(g, u, bounds, npos, width.wrapping_mul(2), height.wrapping_mul(2)) {
            return (true, r);
        }
        width = width.wrapping_add(16);
        height = height.wrapping_add(16);
    }
    g.set0(game::last_error, 60);
    (false, xy(0, 0))
}

/// bwgame.h:16692-16694 (3 lines). C++: `std::pair<bool, xy> find_unit_placement(const unit_t* u, xy pos, bool terrain_displaces_unit) const`
pub fn find_unit_placement_2<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, pos: Xy, terrain_displaces_unit: bool) -> (bool, Xy) {
    find_unit_placement(g, u, pos, rect(pos.x.wrapping_sub(128), pos.y.wrapping_sub(128), pos.x.wrapping_add(127), pos.y.wrapping_add(127)), terrain_displaces_unit)
}

/// bwgame.h:16696-16709 (14 lines). C++: `void move_unit(unit_t* u, xy pos)`
pub fn move_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, pos: Xy) {
    let ut = g.get(unit::unit_type, u);
    let pos = restrict_move_target_to_valid_bounds(g, ut, pos);
    g.set_xy(flingy::position, u, pos);
    g.set_xy(flingy::exact_position, u, to_xy_fp8(g, pos));
    crate::sprites_images::move_sprite(g, g.get(thingy::sprite, u), pos);
    if g.get(unit::order_type, u) != crate::enums::orders::Die {
        crate::flingy_movement::set_unit_move_target(g, u, pos);
        crate::flingy_movement::set_next_target_waypoint(g, u, pos);
    }
    if !ut_turret(g, ut) {
        crate::unit_finder::unit_finder_reinsert(g, u);
        if !us_hidden(g, u) {
            crate::collision_repulse::check_unit_collision(g, u);
        }
    }
}

/// bwgame.h:16711-16729 (19 lines). C++: `bool place_completed_unit(unit_t* u)`
pub fn place_completed_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> bool {
    if !us_hidden(g, u) {
        return true;
    }
    let (res, pos) = find_unit_placement_2(g, u, spos(g, u), false);
    if !res {
        // display_last_error_for_player(owner): UI only
        return false;
    }
    move_unit(g, u, pos);
    let turret = unit_turret(g, u);
    if turret != NIL {
        add_completed_unit(g, turret, 1, false);
        u_set_status_flag(g, turret, crate::enums::unit_t::status_flag_completed);
        let hp = urow(g.t, g.get(unit::unit_type, turret)).hitpoints;
        g.set(thingy::hp, turret, hp);
        move_unit(g, turret, pos);
    }
    true
}

/// bwgame.h:16731-16769 (39 lines). C++: `void add_completed_unit(unit_t* u, int count, bool increment_score)`
pub fn add_completed_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, count: i32, increment_score: bool) {
    use crate::enums::{group_flags as gf, unit_types as t};
    if u_hallucination(g, u) {
        return;
    }
    let ut = g.get(unit::unit_type, u);
    if ut_turret(g, ut) {
        return;
    }
    let owner = g.get(unit::owner, u) as u32;
    let row = urow(g.t, ut);
    #[cfg(feature = "env_stats")]
    if count > 0 && increment_score {
        g.mem.record_completion(owner, ut);
    }
    let cnt = (g.get_at(player::completed_unit_counts, owner, ut as u32) as i32).wrapping_add(count);
    g.set_at(player::completed_unit_counts, owner, ut as u32, cnt as u16);
    let race = crate::orders_combat::unit_race(g, ut);
    if race != crate::enums::race_t::none {
        let v = g.get_at(player::supply_available, owner, race as u32);
        g.set_at(player::supply_available, owner, race as u32, v.wrapping_add(row.supply_provided.wrapping_mul(count)));
    }
    let gfl = row.group_flags as u32;
    if gfl & gf::Factory != 0 {
        let v = g.get(player::completed_factory_counts, owner);
        g.set(player::completed_factory_counts, owner, v.wrapping_add(count));
    }
    if gfl & gf::Men != 0 {
        let v = g.get(player::completed_non_building_counts, owner);
        g.set(player::completed_non_building_counts, owner, v.wrapping_add(count));
    } else if gfl & gf::Building != 0 {
        let v = g.get(player::completed_building_counts, owner);
        g.set(player::completed_building_counts, owner, v.wrapping_add(count));
    }
    if increment_score {
        if owner != 11 {
            if gfl & gf::Men != 0 {
                let morphed = ut == t::Zerg_Guardian
                    || ut == t::Zerg_Devourer
                    || ut == t::Protoss_Dark_Archon
                    || ut == t::Protoss_Archon
                    || ut == t::Zerg_Lurker;
                if !morphed {
                    let v = g.get(player::total_non_buildings_ever_completed, owner);
                    g.set(player::total_non_buildings_ever_completed, owner, v.wrapping_add(count));
                }
                let v = g.get(player::unit_score, owner);
                g.set(player::unit_score, owner, v.wrapping_add(row.build_score.wrapping_mul(count)));
            } else if gfl & gf::Building != 0 {
                if !unit_type_is_morphing_building(g, ut) {
                    let v = g.get(player::total_buildings_ever_completed, owner);
                    g.set(player::total_buildings_ever_completed, owner, v.wrapping_add(count));
                }
                let v = g.get(player::building_score, owner);
                g.set(player::building_score, owner, v.wrapping_add(row.build_score.wrapping_mul(count)));
            }
        }
    }
    if cnt < 0 {
        g.set_at(player::completed_unit_counts, owner, ut as u32, 0);
    }
}

/// bwgame.h:17028-17043 (16 lines). C++: `void show_unit(unit_t* u)`
pub fn show_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    use crate::enums::sprite_t;
    if !us_hidden(g, u) {
        return;
    }
    let s = g.get(thingy::sprite, u);
    g.set(sprite::flags, s, g.get(sprite::flags, s) & !sprite_t::flag_hidden);
    let turret = unit_turret(g, u);
    if turret != NIL {
        let ts = g.get(thingy::sprite, turret);
        g.set(sprite::flags, ts, g.get(sprite::flags, ts) & !sprite_t::flag_hidden);
    }
    crate::vision_fog_creep::refresh_unit_vision(g, u);
    crate::sprites_images::update_unit_sprite(g, u);
    crate::unit_finder::unit_finder_insert(g, u);
    if u_grounded_building(g, u) {
        crate::collision_repulse::set_unit_tiles_occupied(g, g.get(unit::unit_type, u), spos(g, u));
    }
    crate::collision_repulse::check_unit_collision(g, u);
    if u_flying(g, u) {
        crate::collision_repulse::increment_repulse_field(g, u);
    }
    crate::flingy_movement::reset_movement_state(g, u);
    if turret != NIL {
        crate::flingy_movement::reset_movement_state(g, turret);
    }
    g.list_remove(list(game::hidden_units, 0), thingy::link, u);
    g.list_insert_second(list(game::visible_units, 0), thingy::link, u);
}

/// bwgame.h:17045-17071 (27 lines). C++: `void hide_unit(unit_t* u, bool deselect = true)`
pub fn hide_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, deselect: bool) {
    use crate::enums::sprite_t;
    if us_hidden(g, u) {
        return;
    }
    let mut n = g.list_front(list(game::visible_units, 0));
    while n != NIL {
        remove_target_references(g, n, u);
        n = g.link_next(thingy::link, n);
    }
    let mut n = g.list_front(list(game::active_bullets, 0));
    while n != NIL {
        remove_target_references_2(g, n, u);
        n = g.link_next(thingy::link, n);
    }
    crate::unit_finder::unit_finder_remove(g, u);
    if u_grounded_building(g, u) {
        crate::collision_repulse::set_unit_tiles_unoccupied(g, g.get(unit::unit_type, u), spos(g, u));
    }
    if u_flying(g, u) {
        crate::collision_repulse::decrement_repulse_field(g, u);
    }
    crate::flingy_movement::reset_movement_state(g, u);
    g.list_remove(list(game::visible_units, 0), thingy::link, u);
    g.list_insert_second(list(game::hidden_units, 0), thingy::link, u);
    let s = g.get(thingy::sprite, u);
    g.set(sprite::flags, s, g.get(sprite::flags, s) | sprite_t::flag_hidden);
    crate::sprites_images::set_sprite_visibility(g, s, 0);
    let turret = unit_turret(g, u);
    if turret != NIL {
        let ts = g.get(thingy::sprite, turret);
        g.set(sprite::flags, ts, g.get(sprite::flags, ts) | sprite_t::flag_hidden);
        crate::sprites_images::set_sprite_visibility(g, ts, 0);
    }
    if deselect {
        on_unit_deselect(g, u);
    }
}

/// bwgame.h:17174-17213 (40 lines). C++: `void complete_unit(unit_t* u)`
pub fn complete_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    use crate::enums::{orders, player_t, unit_t, unit_type_t, unit_types as t};
    let ut = g.get(unit::unit_type, u);
    if ut_two_units_in_one_egg(g, ut) {
        increment_unit_counts(g, u, -1);
        u_set_status_flag(g, u, unit_t::status_flag_completed);
        increment_unit_counts(g, u, 1);
    } else {
        u_set_status_flag(g, u, unit_t::status_flag_completed);
    }
    add_completed_unit(g, u, 1, true);
    if ut_initially_cloaked(g, ut) {
        crate::spells_tech::cloak_unit(g, u);
    }
    if unit_is_map_revealer(g, ut) {
        g.list_remove(list(game::hidden_units, 0), thingy::link, u);
        g.list_insert_second(list(game::map_revealer_units, 0), thingy::link, u);
        crate::vision_fog_creep::refresh_unit_vision(g, u);
    } else if us_hidden(g, u) {
        if !unit_is(g, ut, t::Protoss_Interceptor) && !unit_is(g, ut, t::Protoss_Scarab) {
            show_unit(g, u);
        }
    }
    if unit_is_trap(g, ut) {
        u_set_status_flag(g, u, unit_t::status_flag_cloaked);
        u_set_status_flag(g, u, unit_t::status_flag_requires_detector);
        g.set(unit::detected_flags, u, 0x8000_0000);
        g.set(unit::secondary_order_timer, u, 0);
    }
    let c = g.get(player::controller, g.get(unit::owner, u));
    if c == player_t::controller_rescue_passive {
        g.fail(ErrorFlag::Invariant, 17197); // error("fixme rescue passive")
        return;
    } else if c == player_t::controller_neutral {
        crate::orders_combat::set_unit_order(g, u, orders::Neutral);
    } else if c == player_t::controller_computer_game {
        crate::orders_combat::set_unit_order(g, u, urow(g.t, ut).computer_ai_idle as OrderTypeId);
    } else {
        crate::orders_combat::set_unit_order(g, u, urow(g.t, ut).human_ai_idle as OrderTypeId);
    }
    if ut_flag(g, ut, 0x800) {
        g.fail(ErrorFlag::Invariant, 17207); // error("fixme unknown flag")
        return;
    }
    let a = get_unit_strength(g, u, false);
    g.set(unit::air_strength, u, a);
    let s = get_unit_strength(g, u, true);
    g.set(unit::ground_strength, u, s);
}

// ---------------------------------------------------------------- private helpers (no OpenBW counterpart unless noted)
/// dat row without borrowing `g` (the row lives as long as the shared tables).
#[inline(always)]
fn urow<'a>(t: &'a Tables<'a>, ut: UnitTypeId) -> UnitRow {
    debug_assert!((ut as usize) < t.units.len());
    unsafe { t.units.get_unchecked(ut as usize) }
}
#[inline(always)]
fn orow<'a>(t: &'a Tables<'a>, o: OrderTypeId) -> OrderRow {
    debug_assert!((o as usize) < t.orders.len());
    unsafe { t.orders.get_unchecked(o as usize) }
}
/// `u->sprite->position`
#[inline(always)]
fn spos<M: Mem>(g: &GameState<'_, M>, u: ThingyId) -> Xy {
    g.get_xy(sprite::position, g.get(thingy::sprite, u))
}

/// actions.h:91 `on_unit_deselect` (the action_state override): drop `u` from the selection of players 0..8.
/// The base `state_functions::on_unit_deselect` is a no-op; the golden replay runs the action-enabled class, and
/// selections feed later actions, so the state effect is kept.
pub fn on_unit_deselect<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    for i in 0..8u32 {
        let len = g.get(player::selection_len, i) as u32;
        let mut k = 0;
        while k < len {
            if g.get_at(player::selection, i, k) == u {
                let mut j = k;
                while j + 1 < len {
                    let v = g.get_at(player::selection, i, j + 1);
                    g.set_at(player::selection, i, j, v);
                    j += 1;
                }
                g.set(player::selection_len, i, (len - 1) as u8);
                break;
            }
            k += 1;
        }
    }
}

/// bwgame.h:2883-2913: everything of `set_unit_owner` before the turret recursion. false = early return (same owner).
fn set_unit_owner_head<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, owner: i32, increment_score: bool) -> bool {
    use crate::enums::unit_t;
    let old = g.get(unit::owner, u);
    if old as i32 == owner {
        return false;
    }
    let is_morphing = unit_is_morphing_building(g, u);
    if is_morphing {
        u_set_status_flag(g, u, unit_t::status_flag_completed);
    }
    increment_unit_counts(g, u, -1);
    if u_completed(g, u) {
        add_completed_unit(g, u, -1, false);
    }
    g.list_remove(list(player::units, old as u32), unit::player_units_link, u);
    g.set(unit::owner, u, owner as u8);
    g.list_push_front(list(player::units, owner as u32), unit::player_units_link, u);
    increment_unit_counts(g, u, 1);
    if u_completed(g, u) {
        add_completed_unit(g, u, 1, increment_score);
    }
    if is_morphing {
        u_unset_status_flag(g, u, unit_t::status_flag_completed);
    }
    let t = g.t;
    let ot = g.get(unit::order_target_unit, u);
    if ot != NIL && orow(t, g.get(unit::order_type, u)).targets_enemies != 0 && !crate::collision_repulse::unit_target_is_enemy(g, u, ot) {
        g.set(unit::order_target_unit, u, NIL);
    }
    let mut it = g.list_front(list(game::visible_units, 0));
    while it != NIL {
        let n = unit_attacking_unit(g, it);
        if g.get(unit::order_target_unit, n) == u
            && orow(t, g.get(unit::order_type, n)).targets_enemies != 0
            && !crate::collision_repulse::unit_target_is_enemy(g, n, u)
        {
            g.set(unit::order_target_unit, n, NIL);
        }
        it = g.link_next(thingy::link, it);
    }
    let mut it = g.list_front(list(game::hidden_units, 0));
    while it != NIL {
        let n = unit_attacking_unit(g, it);
        if g.get(unit::order_target_unit, n) == u
            && orow(t, g.get(unit::order_type, n)).targets_enemies != 0
            && !crate::collision_repulse::unit_target_is_enemy(g, n, u)
        {
            g.set(unit::order_target_unit, n, NIL);
        }
        it = g.link_next(thingy::link, it);
    }
    let ut = g.get(unit::unit_type, u);
    if crate::orders_combat::unit_race(g, ut) == crate::enums::race_t::protoss && u_grounded_building(g, u) {
        g.set0(game::update_psionic_matrix, true);
    }
    true
}
/// bwgame.h:2914-2918: tail of `set_unit_owner` after the turret recursion.
fn set_unit_owner_tail<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, owner: i32) {
    crate::flingy_movement::update_unit_speed_upgrades(g, u);
    if ut_worker(g, g.get(unit::unit_type, u)) {
        let gt = g.get(unit::worker_gather_target, u);
        if gt != NIL && unit_is(g, g.get(unit::unit_type, gt), crate::enums::unit_types::Powerup_Flag) {
            if owner >= 8 || owner == g.get(unit::owner, gt) as i32 {
                crate::orders_worker::drop_carried_items(g, u);
            }
        }
    }
}

/// `grant_tech` lambda of give_unit_to (bwgame.h:3229).
fn grant_tech<M: Mem>(g: &mut GameState<'_, M>, new_owner: i32, id: TechTypeId) {
    if !player_has_researched(g, new_owner, id) {
        g.set_at(player::tech_researched, new_owner as u32, id as u32, true);
    }
}
/// `grant_upgrade` lambda of give_unit_to (bwgame.h:3232); returns whether anything was granted.
fn grant_upgrade<M: Mem>(g: &mut GameState<'_, M>, old_owner: i32, new_owner: i32, id: UpgradeTypeId) -> bool {
    let level = player_upgrade_level(g, old_owner, id);
    if player_upgrade_level(g, new_owner, id) < level {
        g.set_at(player::upgrade_levels, new_owner as u32, id as u32, level as u8);
        true
    } else {
        false
    }
}

/// `test(ref)` lambda of remove_target_references: clears `ref` when it equals `target`.
#[inline(always)]
fn clear_ref<M: Mem>(g: &mut GameState<'_, M>, f: Fld<u16>, slot: u32, target: UnitId) -> bool {
    if g.get(f, slot) == target {
        g.set(f, slot, NIL);
        true
    } else {
        false
    }
}
/// bwgame.h:12724-12745 (everything before the turret recursion).
fn remove_target_references_head<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId) {
    let us = u as u32;
    clear_ref(g, unit::current_build_unit, us, target);
    clear_ref(g, unit::order_target_unit, us, target);
    clear_ref(g, flingy::move_target_unit, us, target);
    clear_ref(g, unit::auto_target_unit, us, target);
    clear_ref(g, unit::connected_unit, us, target);
    clear_ref(g, unit::irradiated_by, us, target);
    if ut_worker(g, g.get(unit::unit_type, u)) {
        clear_ref(g, unit::worker_target_resource_unit, us, target);
        if g.get(unit::worker_is_gathering, u) && clear_ref(g, unit::worker_gather_target, us, target) {
            g.set(unit::worker_is_gathering, u, false);
        }
    }
    if u_grounded_building(g, u) {
        clear_ref(g, unit::building_addon, us, target);
    }
    if unit_is_factory(g, u) {
        if g.get(unit::building_rally_unit, u) == target {
            let p = spos(g, target);
            g.set_xy(unit::building_rally_pos, u, p);
        }
        clear_ref(g, unit::building_rally_unit, us, target);
    }
}
/// bwgame.h:12747-12750: sweep of the order queue (the next node is read before the body, as `*i++`).
fn remove_target_references_queue<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId) {
    let mut o = g.list_front(list(unit::order_queue, u as u32));
    while o != NIL {
        let next = g.link_next(order::link, o);
        if g.get(order::target_unit, o) == target {
            crate::orders_combat::remove_queued_order(g, u, o);
        }
        o = next;
    }
}

/// destroy_unit without the turret handling (bwgame.h:16228-16230).
fn destroy_unit_one<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    destroy_unit_impl(g, u);
    g.set(unit::order_type, u, crate::enums::orders::Die);
    g.set(unit::order_state, u, 1);
    crate::sprites_images::destroy_sprite(g, g.get(thingy::sprite, u));
    g.set(thingy::sprite, u, NIL);
}

/// The `get_new` lambda of create_unit (bwgame.h:16325-16340): `units_container.top()` / `pop()` around initialize_unit.
fn create_unit_get_new<M: Mem>(g: &mut GameState<'_, M>, unit_type: UnitTypeId, pos: Xy, owner: i32) -> UnitId {
    let free = list(game::free_units, 0);
    let u = g.list_front(free);
    if u == NIL {
        g.set0(game::last_error, 61); // Cannot create more units
        // OpenBW has 1700 unit slots, this layout UNIT_CAP: running out here is a cap overflow, not a game rule
        g.fail(ErrorFlag::CapExceeded, CapKind::Unit as u32);
        return NIL;
    }
    if !is_in_map_bounds(g, unit_type, pos) {
        g.set0(game::last_error, 0);
        return NIL;
    }
    if !initialize_unit(g, u, unit_type, pos, owner) {
        g.set0(game::last_error, 62); // Unable to create unit
        return NIL;
    }
    g.list_pop_front(free, thingy::link);
    u
}

/// bwgame.h:15855-16004 body of initialize_unit_type (the wrapper sets/restores `iscript_unit`).
fn initialize_unit_type_impl<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, unit_type: UnitTypeId, pos: Xy, owner: i32) -> bool {
    use crate::enums::{movement_states, orders, unit_t, unit_types as t};
    let tb = g.t;
    let row = urow(tb, unit_type);
    if !crate::flingy_movement::initialize_flingy(g, u, row.flingy as FlingyTypeId, pos, owner, 0) {
        return false;
    }
    g.set(unit::owner, u, owner as u8);
    g.set(unit::order_type, u, orders::Fatal);
    g.set(unit::order_state, u, 0);
    g.set(flingy::order_signal, u, 0);
    g.set(unit::order_unit_type, u, t::None);
    g.set(unit::main_order_timer, u, 0);
    g.set(unit::ground_weapon_cooldown, u, 0);
    g.set(unit::air_weapon_cooldown, u, 0);
    g.set(unit::spell_cooldown, u, 0);
    g.set_xy(unit::order_target_pos, u, xy(0, 0)); // u->order_target = {}
    g.set(unit::order_target_unit, u, NIL);
    g.set(unit::unit_type, u, unit_type);
    g.set(unit::carrying_flags, u, 0);
    g.set(unit::secondary_order_timer, u, 0);
    if !crate::iscript::iscript_execute_sprite(g, g.get(thingy::sprite, u)) {
        g.set(thingy::sprite, u, NIL);
        return false;
    }
    g.set(unit::last_attacking_player, u, 8);
    g.set(unit::shield_points, u, row.shield_points << 8);
    if unit_is(g, unit_type, t::Protoss_Shield_Battery) {
        g.set(unit::energy, u, 100 << 8);
    } else {
        let e = unit_max_energy(g, u) / 4;
        g.set(unit::energy, u, e);
    }
    let s = g.get(thingy::sprite, u);
    g.set(sprite::elevation_level, s, row.elevation_level);
    u_set_status_flag_2(g, u, unit_t::status_flag_grounded_building, ut_building(g, unit_type));
    u_set_status_flag_2(g, u, unit_t::status_flag_flying, ut_flyer(g, unit_type));
    u_set_status_flag_2(g, u, unit_t::status_flag_can_turn, ut_can_turn(g, unit_type));
    u_set_status_flag_2(g, u, unit_t::status_flag_can_move, ut_can_move(g, unit_type));
    u_set_status_flag_2(g, u, unit_t::status_flag_ground_unit, !ut_flyer(g, unit_type));
    let pf = g.get(unit::pathing_flags, u);
    if row.elevation_level < 12 {
        g.set(unit::pathing_flags, u, pf | 1);
    } else {
        g.set(unit::pathing_flags, u, pf & !1);
    }
    g.set(unit::building_addon, u, NIL);
    g.set(unit::building_addon_build_type, u, t::None);
    g.set(unit::building_upgrade_research_time, u, 0);
    g.set(unit::building_researching_type, u, crate::enums::tech_types::None);
    g.set(unit::building_upgrading_type, u, crate::enums::upgrade_types::None);
    g.set(unit::building_larva_timer, u, 0);
    g.set(unit::building_is_landing, u, false);
    g.set(unit::building_creep_timer, u, 0);
    g.set(unit::building_upgrading_level, u, 0);
    // The C++ guards "union already used" with error(); here that is a typed invariant failure.
    let mut building_union_used = false;
    if ut_resource(g, unit_type) {
        building_union_used = true;
        g.set(building_union::resource_resource_count, u, 0);
        g.set(building_union::resource_resource_iscript, u, 0);
        g.set(building_union::resource_is_being_gathered, u, false);
        g.set_at(building_union::resource_gather_queue, u, 0, NIL);
        g.set_at(building_union::resource_gather_queue, u, 1, NIL);
    } else if crate::orders_worker::unit_is_mineral_field(g, unit_type) {
        g.fail(ErrorFlag::Invariant, 15915); // error("mineral field is not a resource")
        return false;
    }
    if unit_is(g, unit_type, t::Terran_Nuclear_Silo) {
        if building_union_used {
            g.fail(ErrorFlag::Invariant, 15918);
            return false;
        }
        building_union_used = true;
        g.set(building_union::silo_nuke, u, NIL);
        g.set(building_union::silo_ready, u, false);
    }
    if unit_is_hatchery(g, unit_type) {
        if building_union_used {
            g.fail(ErrorFlag::Invariant, 15924);
            return false;
        }
        building_union_used = true;
        g.fill(building_union::hatchery_larva_spawn_side_values, u, 4, 0i32);
    }
    if unit_is_nydus(g, unit_type) {
        if building_union_used {
            g.fail(ErrorFlag::Invariant, 15930);
            return false;
        }
        building_union_used = true;
        g.set(building_union::nydus_exit, u, NIL);
    }
    if unit_is(g, unit_type, t::Protoss_Pylon) {
        if building_union_used {
            g.fail(ErrorFlag::Invariant, 15936);
            return false;
        }
        g.set_at(building_union::pylon_psionic_matrix_link, u, 0, NIL);
        g.set_at(building_union::pylon_psionic_matrix_link, u, 1, NIL);
        g.set(building_union::pylon_psi_field_sprite, u, NIL);
    }
    let mut unit_union_used = false;
    if unit_is_ghost(g, unit_type) {
        unit_union_used = true;
        g.set(unit_union::ghost_nuke_dot, u, NIL);
    }
    if unit_is_vulture(g, unit_type) {
        if unit_union_used {
            g.fail(ErrorFlag::Invariant, 15947);
            return false;
        }
        unit_union_used = true;
        g.set(unit_union::vulture_spider_mine_count, u, 0);
    }
    // carrier and reaver share one layout (inside/outside list heads + counts)
    if unit_is_carrier(g, unit_type) || unit_is_reaver(g, unit_type) {
        if unit_union_used {
            g.fail(ErrorFlag::Invariant, 15953);
            return false;
        }
        unit_union_used = true;
        g.set_at(unit_union::carrier_inside_units, u, 0, NIL);
        g.set_at(unit_union::carrier_inside_units, u, 1, NIL);
        g.set_at(unit_union::carrier_outside_units, u, 0, NIL);
        g.set_at(unit_union::carrier_outside_units, u, 1, NIL);
        g.set(unit_union::carrier_inside_count, u, 0);
        g.set(unit_union::carrier_outside_count, u, 0);
    }
    if unit_is_fighter(g, unit_type) {
        if unit_union_used {
            g.fail(ErrorFlag::Invariant, 15969);
            return false;
        }
        g.set(unit_union::fighter_parent, u, NIL);
        g.set_at(unit_union::fighter_link, u, 0, NIL);
        g.set_at(unit_union::fighter_link, u, 1, NIL);
        g.set(unit_union::fighter_is_outside, u, false);
    }
    if ut_worker(g, unit_type) {
        g.set(unit::worker_powerup, u, NIL);
        g.set_xy(unit::worker_target_resource_position, u, xy(0, 0));
        g.set(unit::worker_target_resource_unit, u, NIL);
        g.set(unit::worker_repair_timer, u, 0);
        g.set(unit::worker_is_gathering, u, false);
        g.set(unit::worker_resources_carried, u, 0);
        g.set(unit::worker_gather_target, u, NIL);
    }
    g.set(unit::path, u, NIL);
    g.set(unit::movement_state, u, movement_states::UM_Init);
    g.set(unit::move_target_timer, u, 0);
    u_set_status_flag_2(g, u, unit_t::status_flag_invincible, ut_invincible(g, unit_type));
    let dos = damage_overlay_states(g, u);
    g.set(unit::damage_overlay_state, u, dos);
    // fp8 arithmetic on raw values; `1_fp8` is raw 1, `fp8::integer(1)` is 256
    if row.build_time == 0 {
        g.set(unit::remaining_build_time, u, 1);
        g.set(unit::hp_construction_rate, u, 1);
    } else {
        g.set(unit::remaining_build_time, u, row.build_time);
        let mut r = row.hitpoints.wrapping_sub(row.hitpoints / 10).wrapping_add(row.build_time).wrapping_sub(1).wrapping_div(row.build_time);
        if r == 0 {
            r = 1;
        }
        g.set(unit::hp_construction_rate, u, r);
    }
    if row.has_shield != 0 && u_grounded_building(g, u) {
        let max_shields = row.shield_points << 8;
        let sp = max_shields / 10;
        g.set(unit::shield_points, u, sp);
        if row.build_time == 0 {
            g.set(unit::shield_construction_rate, u, 256);
        } else {
            let mut r = max_shields.wrapping_sub(sp).wrapping_div(row.build_time);
            if r == 0 {
                r = 256;
            }
            g.set(unit::shield_construction_rate, u, r);
        }
    }
    crate::flingy_movement::update_unit_speed_upgrades(g, u);
    crate::flingy_movement::update_unit_speed(g, u);
    true
}

/// `blocking_unit_pred` lambda of find_unit_placement (bwgame.h:16508).
fn placement_blocks<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> bool {
    use crate::enums::unit_types as t;
    if unit_dead(g, target) {
        return false;
    }
    if u_no_collide(g, u) || u_no_collide(g, target) {
        return false;
    }
    let ut = g.get(unit::unit_type, u);
    let tt = g.get(unit::unit_type, target);
    if ut_powerup(g, ut) {
        return u_grounded_building(g, target) || ut_powerup(g, tt);
    }
    if tt == t::Terran_Starport {
        if ut == t::Terran_Wraith || ut == t::Terran_Dropship || ut == t::Terran_Science_Vessel || ut == t::Terran_Battlecruiser || ut == t::Terran_Valkyrie {
            return true;
        }
    }
    if tt == t::Protoss_Robotics_Facility {
        if ut == t::Protoss_Shuttle || ut == t::Protoss_Observer {
            return true;
        }
    }
    if tt == t::Protoss_Stargate {
        if ut == t::Protoss_Scout || ut == t::Protoss_Carrier || ut == t::Protoss_Arbiter || ut == t::Protoss_Corsair {
            return true;
        }
    }
    u_flying(g, u) == u_flying(g, target)
}

/// The `find` lambda of find_unit_placement (bwgame.h:16546-16678): four 8-pixel-stepped edge scans around `pos`.
/// Returns `find_result` when a free position was found.
fn find_unit_placement_scan<M: Mem>(g: &GameState<'_, M>, u: UnitId, bounds: Rect, pos: Xy, width: i32, height: i32) -> Option<Xy> {
    let ut = g.get(unit::unit_type, u);
    let d = urow(g.t, ut);
    let flying = u_flying(g, u);
    // `unsigned` arithmetic of the C++ (`pos.x / 8u * 8u`): done in u32 and wrapped back into int
    let mut bb = Rect {
        from: xy(((pos.x as u32) / 8 * 8) as i32, ((pos.y as u32) / 8 * 8) as i32),
        to: xy(
            ((pos.x.wrapping_add(width).wrapping_add(7)) as u32 / 8 * 8) as i32,
            ((pos.y.wrapping_add(height).wrapping_add(7)) as u32 / 8 * 8) as i32,
        ),
    };
    if bb.from.x < bounds.from.x {
        bb.from.x = bounds.from.x;
    }
    if bb.from.y < bounds.from.y {
        bb.from.y = bounds.from.y;
    }
    if bb.to.x > bounds.to.x {
        bb.to.x = bounds.to.x;
    }
    if bb.to.y > bounds.to.y {
        bb.to.y = bounds.to.y;
    }
    let dimsum = d.dim_left.wrapping_add(d.dim_right).wrapping_add(1);
    let shift = ((dimsum.wrapping_add(7)) as u32 / 8 * 8) as i32;
    let wide = width > dimsum.wrapping_mul(2);
    if wide {
        bb.from.x = bb.from.x.wrapping_add(shift);
    }
    let ok = |g: &GameState<'_, M>, p: Xy| -> bool {
        crate::pathfinding::is_reachable_2(g, u, p) && (flying || crate::collision_repulse::unit_type_can_fit_at(g, ut, p))
    };
    let nd = |g: &GameState<'_, M>, n: UnitId| -> (Xy, UnitRow) { (spos(g, n), urow(g.t, g.get(unit::unit_type, n))) };

    // 1: left to right along the bottom edge
    let mut search_bb = unit_inner_bounding_box(g, u, xy(bb.from.x, bb.to.y));
    let mut x = bb.from.x;
    while x <= bb.to.x {
        if is_inner_bb_move_target_in_valid_bounds(g, search_bb) {
            let n = crate::unit_finder::find_unit(g, search_bb, |g2, t| placement_blocks(g2, u, t));
            if n != NIL {
                let (np, nr) = nd(g, n);
                let mut inc = np.x.wrapping_add(nr.dim_right).wrapping_add(1).wrapping_sub(search_bb.from.x);
                inc = inc.wrapping_add((8i32.wrapping_sub(x.wrapping_add(inc) & 7)) & 7);
                search_bb.from.x = search_bb.from.x.wrapping_add(inc);
                search_bb.to.x = search_bb.to.x.wrapping_add(inc);
                x = x.wrapping_add(inc);
                continue;
            } else {
                let p = xy(x, bb.to.y);
                if ok(g, p) {
                    return Some(p);
                }
            }
        }
        search_bb.from.x = search_bb.from.x.wrapping_add(8);
        search_bb.to.x = search_bb.to.x.wrapping_add(8);
        x = x.wrapping_add(8);
    }

    // 2: bottom to top along the right edge
    search_bb = unit_inner_bounding_box(g, u, xy(bb.to.x, bb.to.y));
    let mut y = bb.to.y;
    while y >= bb.from.y {
        if is_inner_bb_move_target_in_valid_bounds(g, search_bb) {
            let n = crate::unit_finder::find_unit(g, search_bb, |g2, t| placement_blocks(g2, u, t));
            if n != NIL {
                let (np, nr) = nd(g, n);
                let mut dec = search_bb.to.y.wrapping_sub(np.y.wrapping_sub(nr.dim_up).wrapping_sub(1));
                dec = dec.wrapping_add((8i32.wrapping_sub(y.wrapping_sub(dec) & 7)) & 7);
                search_bb.from.y = search_bb.from.y.wrapping_sub(dec);
                search_bb.to.y = search_bb.to.y.wrapping_sub(dec);
                y = y.wrapping_sub(dec);
                continue;
            } else {
                let p = xy(bb.to.x, y);
                if ok(g, p) {
                    return Some(p);
                }
            }
        }
        search_bb.from.y = search_bb.from.y.wrapping_sub(8);
        search_bb.to.y = search_bb.to.y.wrapping_sub(8);
        y = y.wrapping_sub(8);
    }

    if wide {
        bb.from.x = bb.from.x.wrapping_sub(shift);
    }

    // 3: right to left along the top edge
    search_bb = unit_inner_bounding_box(g, u, xy(bb.to.x, bb.from.y));
    let mut x = bb.to.x;
    while x >= bb.from.x {
        if is_inner_bb_move_target_in_valid_bounds(g, search_bb) {
            let n = crate::unit_finder::find_unit(g, search_bb, |g2, t| placement_blocks(g2, u, t));
            if n != NIL {
                let (np, nr) = nd(g, n);
                let mut dec = search_bb.to.x.wrapping_sub(np.x.wrapping_sub(nr.dim_left).wrapping_sub(1));
                dec = dec.wrapping_add((8i32.wrapping_sub(x.wrapping_sub(dec) & 7)) & 7);
                search_bb.from.x = search_bb.from.x.wrapping_sub(dec);
                search_bb.to.x = search_bb.to.x.wrapping_sub(dec);
                x = x.wrapping_sub(dec);
                continue;
            } else {
                let p = xy(x, bb.from.y);
                if ok(g, p) {
                    return Some(p);
                }
            }
        }
        search_bb.from.x = search_bb.from.x.wrapping_sub(8);
        search_bb.to.x = search_bb.to.x.wrapping_sub(8);
        x = x.wrapping_sub(8);
    }

    // 4: top to bottom along the left edge
    search_bb = unit_inner_bounding_box(g, u, xy(bb.from.x, bb.from.y));
    let mut y = bb.from.y;
    while y <= bb.to.y {
        if is_inner_bb_move_target_in_valid_bounds(g, search_bb) {
            let n = crate::unit_finder::find_unit(g, search_bb, |g2, t| placement_blocks(g2, u, t));
            if n != NIL {
                let (np, nr) = nd(g, n);
                let mut inc = np.y.wrapping_add(nr.dim_down).wrapping_add(1).wrapping_sub(search_bb.from.y);
                inc = inc.wrapping_add((8i32.wrapping_sub(y.wrapping_add(inc) & 7)) & 7);
                search_bb.from.y = search_bb.from.y.wrapping_add(inc);
                search_bb.to.y = search_bb.to.y.wrapping_add(inc);
                y = y.wrapping_add(inc);
                continue;
            } else {
                let p = xy(bb.from.x, y);
                if ok(g, p) {
                    return Some(p);
                }
            }
        }
        search_bb.from.y = search_bb.from.y.wrapping_add(8);
        search_bb.to.y = search_bb.to.y.wrapping_add(8);
        y = y.wrapping_add(8);
    }
    None
}
