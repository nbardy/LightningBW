//! Spells, status effects, hallucination, burrow, cloak, medic, nukes, infestation (group C).
//!
//! Wave-2 group: W2-C iscript, sprites/images, damage, spells/status. Every `pub fn` below mirrors one OpenBW function of the same name;
//! the doc comment gives its source lines.
//!
//! * `_fp8` literals in C++ are RAW values (`10_fp8` = raw 10); `fp8::integer(n)` is `fp_int(n)`.
//! * `play_sound(...)` is dropped; arguments that draw the LCG keep the draw (bwgame.h:7162, 7218).
//! * make_unit_hallucination / create_hallucination recurse in C++ (one level, into a reaver's scarabs): split into a
//!   non-recursive core plus the reaver loop, which only ever calls the core on non-reaver units.

#![allow(unused_variables, unused_mut, unused_imports, clippy::too_many_arguments, clippy::needless_return)]
use crate::enums::{self, image_t, iscript_anims, orders, race_t, sprite_t, tech_types, unit_t as ut_, unit_types, weapon_types};
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::sprites_images::*;
use crate::types::*;
use crate::{collision_repulse as cr, common as cm, flingy_movement as fm, iscript as isc, orders_build_production as ob, orders_combat as oc, orders_worker as ow, pathfinding as pf, rng, unit_finder as uf, unit_lifecycle as ul, vision_fog_creep as vf, weapons_bullets_damage as wbd};

#[inline(always)]
fn ty<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitTypeId {
    g.get(unit::unit_type, u)
}
#[inline(always)]
fn ot<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> OrderTypeId {
    g.get(unit::order_type, u)
}
#[inline(always)]
fn oq<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> List {
    list(unit::order_queue, u as u32)
}
/// `u->order_queue.front().order_type->id`, or NIL-ish `orders::None` when empty is NOT returned: callers test emptiness first.
#[inline(always)]
fn oq_front_type<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> OrderTypeId {
    g.get(order::order_type, g.list_front(oq(g, u)))
}
#[inline(always)]
fn done<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    cm::order_done(g, u, NO_TARGET);
}
#[inline(always)]
fn ret_to_idle<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> OrderTypeId {
    cm::unit_row(g, ty(g, u)).return_to_idle as OrderTypeId
}
#[inline(always)]
fn sub_or_self<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitId {
    let s = g.get(unit::subunit, u);
    if s != NIL {
        s
    } else {
        u
    }
}
/// `elevation_level = base + 1; if (!us_hidden(t)) set_sprite_visibility(...)` tail shared by the thingy-creating spells
fn thingy_finish<M: Mem>(g: &mut GameState<'_, M>, t: ThingyId, elevation: i32) {
    let ts = usprite(g, t);
    g.set(sprite::elevation_level, ts, elevation);
    if !cm::us_hidden(g, t) {
        let v = vf::tile_visibility(g, spos(g, ts));
        set_sprite_visibility(g, ts, v as i32);
    }
}
fn clear_unit_flag_not_interruptible<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    cm::u_unset_status_flag(g, u, ut_::status_flag_order_not_interruptible);
}

/// bwgame.h:997-1021 (25 lines). C++: `void disable_effect_end(unit_t* u, ImageTypes first, ImageTypes last)`
pub fn disable_effect_end<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, first: ImageTypeId, last: ImageTypeId) {
    let still_disabled = cm::unit_is_disabled(g, u);
    let sub = g.get(unit::subunit, u);
    if sub != NIL && !still_disabled {
        cm::u_unset_status_flag(g, sub, ut_::status_flag_disabled);
        let o = ret_to_idle(g, sub);
        oc::set_unit_order(g, sub, o);
    }
    let mut image = find_image(g, usprite(g, u), first, last);
    if image == NIL && sub != NIL {
        image = find_image(g, usprite(g, sub), first, last);
    }
    if image != NIL {
        isc::iscript_run_anim(g, image, iscript_anims::Death);
    }
    if cm::ut_worker(g, ty(g, u)) && !still_disabled {
        let target = g.get(unit::worker_gather_target, u);
        if target != NIL && cm::ut_resource(g, ty(g, target)) {
            if g.get(unit::worker_is_gathering, u) && g.get(building_union::resource_is_being_gathered, target) {
                let o = ot(g, u);
                if o == orders::WaitForMinerals || o == orders::WaitForGas {
                    if g.get(unit::order_state, u) == 2 {
                        g.list_remove(list(building_union::resource_gather_queue, target as u32), unit::worker_gather_link, u);
                        oc::remove_one_order(g, u, orders::GatherWaitInterrupted);
                        ow::try_gather_resource(g, u, target);
                    }
                }
            }
        }
    }
    g.set(unit::order_process_timer, u, 15);
}

/// bwgame.h:1023-1027 (5 lines). C++: `void remove_stasis(unit_t* u)`
pub fn remove_stasis<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    g.set(unit::stasis_timer, u, 0);
    let inv = cm::ut_invincible(g, ty(g, u));
    cm::u_set_status_flag_2(g, u, ut_::status_flag_invincible, inv);
    disable_effect_end(g, u, enums::image_types::IMAGEID_Stasis_Field_Small, enums::image_types::IMAGEID_Stasis_Field_Large);
}

/// bwgame.h:1029-1052 (24 lines). C++: `void deal_irradiate_damage(unit_t* source_unit)`
pub fn deal_irradiate_damage<M: Mem>(g: &mut GameState<'_, M>, source_unit: UnitId) {
    // `damage` lambda (1030)
    fn damage<M: Mem>(g: &mut GameState<'_, M>, source_unit: UnitId, target: UnitId) {
        let t = ty(g, target);
        if !cm::ut_organic(g, t) {
            return;
        }
        if cm::ut_building(g, t) {
            return;
        }
        if t == unit_types::Zerg_Larva || t == unit_types::Zerg_Egg || t == unit_types::Zerg_Lurker_Egg {
            return;
        }
        if cm::u_burrowed(g, target) && target != source_unit {
            return;
        }
        if !cm::u_loaded(g, target) {
            if !oc::unit_target_in_range(g, source_unit, target, 32) {
                return;
            }
        }
        let w = weapon_types::Irradiate;
        let wr = weapon_row(g, w);
        let by = g.get(unit::irradiated_by, source_unit);
        let owner = g.get(unit::irradiate_owner, source_unit);
        wbd::weapon_deal_damage(g, w, fp_int(wr.damage_amount) / wr.cooldown, 1, target, 0, by, owner);
    }
    if cm::u_burrowed(g, source_unit) {
        damage(g, source_unit, source_unit);
    } else if cm::u_loaded(g, source_unit) {
        let c = g.get(unit::connected_unit, source_unit);
        if c != NIL {
            damage(g, source_unit, c);
        }
    } else {
        let area = cm::square_at(g, upos(g, source_unit), 160);
        let mut s = wbd::fs_open(g, area, false);
        let mut n = wbd::fs_next(g, &mut s);
        while n != NIL {
            damage(g, source_unit, n);
            n = wbd::fs_next(g, &mut s);
        }
        wbd::fs_close(g, s);
    }
}

/// bwgame.h:1054-1059 (6 lines). C++: `void remove_irradiate(unit_t* u)`
pub fn remove_irradiate<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    g.set(unit::irradiate_timer, u, 0);
    g.set(unit::irradiated_by, u, NIL);
    g.set(unit::irradiate_owner, u, 8);
    destroy_image_from_to_2(g, u, enums::image_types::IMAGEID_Irradiate_Small, enums::image_types::IMAGEID_Irradiate_Large);
}

/// bwgame.h:1061-1065 (5 lines). C++: `void remove_ensnare(unit_t* u)`
pub fn remove_ensnare<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    g.set(unit::ensnare_timer, u, 0);
    destroy_image_from_to_2(g, u, enums::image_types::IMAGEID_Ensnare_Overlay_Small, enums::image_types::IMAGEID_Ensnare_Overlay_Large);
    fm::update_unit_speed(g, u);
}

/// bwgame.h:1067-1070 (4 lines). C++: `void remove_lockdown(unit_t* u)`
pub fn remove_lockdown<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    g.set(unit::lockdown_timer, u, 0);
    disable_effect_end(g, u, enums::image_types::IMAGEID_Lockdown_Field_Small, enums::image_types::IMAGEID_Lockdown_Field_Large);
}

/// bwgame.h:1072-1075 (4 lines). C++: `void remove_plague(unit_t* u)`
pub fn remove_plague<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    g.set(unit::plague_timer, u, 0);
    destroy_image_from_to_2(g, u, enums::image_types::IMAGEID_Plague_Overlay_Small, enums::image_types::IMAGEID_Plague_Overlay_Large);
}

/// bwgame.h:1077-1080 (4 lines). C++: `void remove_maelstrom(unit_t* u)`
pub fn remove_maelstrom<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    g.set(unit::maelstrom_timer, u, 0);
    disable_effect_end(g, u, enums::image_types::IMAGEID_Maelstorm_Overlay_Small, enums::image_types::IMAGEID_Maelstorm_Overlay_Large);
}

/// bwgame.h:1082-1086 (5 lines). C++: `void remove_acid_spores(unit_t* u)`
pub fn remove_acid_spores<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    g.set(unit::acid_spore_count, u, 0);
    let mut i = 0;
    while i < 9 {
        g.set_at(unit::acid_spore_time, u, i, 0);
        i += 1;
    }
    destroy_image_from_to_2(g, u, enums::image_types::IMAGEID_Acid_Spores_1_Overlay_Small, enums::image_types::IMAGEID_Acid_Spores_6_9_Overlay_Large);
}

/// bwgame.h:1088-1157 (70 lines). C++: `void update_unit_status_timers(unit_t* u)`
pub fn update_unit_status_timers<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let t = g.get(unit::stasis_timer, u);
    if t != 0 {
        g.set(unit::stasis_timer, u, t - 1);
        if t - 1 == 0 {
            remove_stasis(g, u);
        }
    }
    let t = g.get(unit::stim_timer, u);
    if t != 0 {
        g.set(unit::stim_timer, u, t - 1);
        if t - 1 == 0 {
            fm::update_unit_speed(g, u);
        }
    }
    let t = g.get(unit::ensnare_timer, u);
    if t != 0 {
        g.set(unit::ensnare_timer, u, t - 1);
        if t - 1 == 0 {
            remove_ensnare(g, u);
        }
    }
    let t = g.get(unit::defensive_matrix_timer, u);
    if t != 0 {
        g.set(unit::defensive_matrix_timer, u, t - 1);
        if t - 1 == 0 {
            let hp = g.get(unit::defensive_matrix_hp, u);
            wbd::deal_defensive_matrix_damage(g, u, hp);
        }
    }
    let t = g.get(unit::irradiate_timer, u);
    if t != 0 {
        g.set(unit::irradiate_timer, u, t - 1);
        deal_irradiate_damage(g, u);
        if g.get(unit::irradiate_timer, u) == 0 {
            remove_irradiate(g, u);
        }
    }
    let t = g.get(unit::lockdown_timer, u);
    if t != 0 {
        g.set(unit::lockdown_timer, u, t - 1);
        if t - 1 == 0 {
            remove_lockdown(g, u);
        }
    }
    let t = g.get(unit::maelstrom_timer, u);
    if t != 0 {
        g.set(unit::maelstrom_timer, u, t - 1);
        if t - 1 == 0 {
            remove_maelstrom(g, u);
        }
    }
    let t = g.get(unit::plague_timer, u);
    if t != 0 {
        g.set(unit::plague_timer, u, t - 1);
        if !cm::u_invincible(g, u) {
            let damage = fp_int(weapon_row(g, weapon_types::Plague).damage_amount) / 76;
            if g.get(thingy::hp, u) > damage {
                wbd::unit_deal_damage(g, u, damage, NIL, !0, true);
            }
        }
        if g.get(unit::plague_timer, u) == 0 {
            remove_plague(g, u);
        }
    }
    let t = g.get(unit::storm_timer, u);
    if t != 0 {
        g.set(unit::storm_timer, u, t - 1);
    }
    let prev_acid_spore_count = g.get(unit::acid_spore_count, u);
    if prev_acid_spore_count != 0 {
        let mut i = 0;
        while i < 9 {
            let v = g.get_at(unit::acid_spore_time, u, i);
            if v != 0 {
                g.set_at(unit::acid_spore_time, u, i, v - 1);
                if v - 1 == 0 {
                    let c = g.get(unit::acid_spore_count, u);
                    g.set(unit::acid_spore_count, u, c - 1);
                }
            }
            i += 1;
        }
        if g.get(unit::acid_spore_count, u) != 0 {
            update_acid_spore_image(g, u);
        } else {
            remove_acid_spores(g, u);
        }
    }
}

/// bwgame.h:1159-1174 (16 lines). C++: `fp8 unit_cloak_energy_cost(const unit_t* u) const`
pub fn unit_cloak_energy_cost<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Fp8 {
    match ty(g, u) {
        unit_types::Terran_Ghost | unit_types::Hero_Sarah_Kerrigan | unit_types::Hero_Alexei_Stukov | unit_types::Hero_Samir_Duran | unit_types::Hero_Infested_Duran | unit_types::Hero_Infested_Kerrigan => 10,
        unit_types::Terran_Wraith | unit_types::Hero_Tom_Kazansky => 13,
        _ => 0,
    }
}

/// bwgame.h:1183-1201 (19 lines). C++: `void update_unit_energy(unit_t* u)`
pub fn update_unit_energy<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !cm::ut_has_energy(g, ty(g, u)) {
        return;
    }
    if cm::u_hallucination(g, u) {
        return;
    }
    if !cm::u_completed(g, u) {
        return;
    }
    if (cm::u_cloaked(g, u) || cm::u_requires_detector(g, u)) && !cm::u_passively_cloaked(g, u) {
        let cost = unit_cloak_energy_cost(g, u);
        let e = g.get(unit::energy, u);
        if e < cost {
            if g.get(unit::secondary_order_type, u) == orders::Cloak {
                cm::set_secondary_order(g, u, orders::Nothing);
            }
        } else {
            g.set(unit::energy, u, e.wrapping_sub(cost));
        }
    } else {
        let mut max_energy = cm::unit_max_energy(g, u);
        if ty(g, u) == unit_types::Protoss_Dark_Archon && ot(g, u) == orders::CompletingArchonSummon && g.get(unit::order_state, u) == 0 {
            max_energy = fp_int(50);
        }
        let e = g.get(unit::energy, u).wrapping_add(8);
        g.set(unit::energy, u, e.min(max_energy));
    }
}

/// bwgame.h:1209-1252 (44 lines). C++: `void update_unit_values(unit_t* u)`
pub fn update_unit_values<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    macro_rules! dec_if {
        ($f:expr) => {{
            let v = g.get($f, u);
            if v != 0 {
                g.set($f, u, v - 1);
            }
        }};
    }
    dec_if!(unit::main_order_timer);
    dec_if!(unit::ground_weapon_cooldown);
    dec_if!(unit::air_weapon_cooldown);
    dec_if!(unit::spell_cooldown);
    let t = ty(g, u);
    let row = cm::unit_row(g, t);
    if row.has_shield != 0 {
        let max_shields = fp_int(row.shield_points);
        let sp = g.get(unit::shield_points, u);
        if sp != max_shields {
            let mut n = sp.wrapping_add(7);
            if n > max_shields {
                n = max_shields;
            }
            g.set(unit::shield_points, u, n);
        }
    }
    if t == unit_types::Zerg_Zergling || t == unit_types::Hero_Devouring_One {
        if g.get(unit::ground_weapon_cooldown, u) == 0 {
            g.set(unit::order_process_timer, u, 0);
        }
    }
    if g.get(unit::is_being_healed, u) {
        g.set(unit::is_being_healed, u, false);
    }
    if cm::u_completed(g, u) || !cm::us_hidden(g, u) {
        let c = g.get(unit::cycle_counter, u) + 1;
        g.set(unit::cycle_counter, u, c);
        if c >= 8 {
            g.set(unit::cycle_counter, u, 0);
            update_unit_status_timers(g, u);
        }
    }
    if cm::u_completed(g, u) {
        if cm::ut_regens_hp(g, t) {
            let hp = g.get(thingy::hp, u);
            if hp > 0 && hp != row.hitpoints {
                cm::set_unit_hp(g, u, hp.wrapping_add(4));
            }
        }
        update_unit_energy(g, u);
        dec_if!(unit::move_target_timer);
        let rt = g.get(unit::remove_timer, u);
        let mut killed = false;
        if rt != 0 {
            g.set(unit::remove_timer, u, rt - 1);
            killed = rt - 1 == 0;
        }
        if killed {
            cm::kill_unit(g, u);
        } else if oc::unit_race(g, ty(g, u)) == race_t::terran {
            if cm::u_grounded_building(g, u) || cm::ut_flying_building(g, ty(g, u)) {
                if cm::unit_hp_percent(g, u) <= 33 {
                    let lap = g.get(unit::last_attacking_player, u);
                    wbd::unit_deal_damage(g, u, 20, NIL, lap, true);
                }
            }
        }
    }
}

/// bwgame.h:1532-1536 (5 lines). C++: `bool unit_can_be_infested(const unit_t* u) const`
pub fn unit_can_be_infested<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    if ty(g, u) != unit_types::Terran_Command_Center {
        return false;
    }
    if !cm::u_completed(g, u) {
        return false;
    }
    cm::unit_hp_percent(g, u) < 50
}

/// bwgame.h:3540-3551 (12 lines). C++: `void set_unit_burrowed(unit_t* u)`
pub fn set_unit_burrowed<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    fm::reset_movement_state(g, u);
    cm::u_set_status_flag(g, u, ut_::status_flag_burrowed);
    cm::u_set_status_flag(g, u, ut_::status_flag_passively_cloaked);
    let sp = usprite(g, u);
    let f = g.get(sprite::flags, sp);
    g.set(sprite::flags, sp, f | sprite_t::flag_burrowed);
    g.set(sprite::elevation_level, sp, 1);
    let st = if ty(g, u) == unit_types::Zerg_Lurker { enums::sprite_types::SPRITEID_White_Circle2 } else { enums::sprite_types::SPRITEID_White_Circle_Invisible };
    g.set(sprite::sprite_type, sp, st);
}

/// bwgame.h:3553-3558 (6 lines). C++: `void set_unit_cloaked(unit_t* u)`
pub fn set_unit_cloaked<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let c = g.get(unit::cloak_counter, u) + 1;
    g.set(unit::cloak_counter, u, c);
    // `!u->cloaked_unit_link.first` (the prev pointer)
    if c == 1 && !cm::u_requires_detector(g, u) && g.get_at(unit::cloaked_unit_link, u, 0) == NIL {
        g.list_push_front(list(game::cloaked_units, 0), unit::cloaked_unit_link, u);
    }
}

/// bwgame.h:3690-3722 (33 lines). C++: `bool spell_cast_target_movement(unit_t* u, const tech_type_t* tech, int range)`
pub fn spell_cast_target_movement<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, tech: TechTypeId, range: i32) -> bool {
    let mut range = range;
    let target = order_target_unit(g, u);
    if target == NIL || !spell_order_valid(g, u) {
        done(g, u);
        return false;
    }
    if g.get(unit::energy, u) < fp_int(tech_row(g, tech).energy_cost) {
        done(g, u);
        return false;
    }
    let tp = upos(g, target);
    g.set_xy(unit::order_target_pos, u, tp);
    fm::set_next_target_waypoint(g, u, tp);
    if vf::unit_can_see_target(g, u, target) {
        if cm::u_movement_flag(g, u, 2) {
            let d = g.get(flingy::next_velocity_direction, target).wrapping_sub(g.get(flingy::next_velocity_direction, u));
            if !cm::u_movement_flag(g, target, 2) || fp_abs(dir_ext(d)) > 32 {
                range = range.wrapping_add(fp_ip(fm::unit_halt_distance(g, u)));
            }
        }
        if oc::unit_target_in_range(g, u, target, range) {
            cm::stop_unit(g, u);
            return fm::is_facing_next_target_waypoint(g, u, 5);
        }
    }
    if cm::unit_is_at_move_target(g, u) && cm::u_immovable(g, u) {
        cm::stop_unit(g, u);
        done(g, u);
        return false;
    }
    oc::try_follow_unit(g, u, target);
    false
}

/// Everything of make_unit_hallucination up to (and excluding) the reaver loop. Returns true when the reaver loop applies.
fn hallucinate_core<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> bool {
    ul::increment_unit_counts(g, u, -1);
    if cm::u_completed(g, u) {
        ul::add_completed_unit(g, u, -1, true);
    }
    cm::u_set_status_flag(g, u, ut_::status_flag_hallucination);
    cm::u_set_status_flag(g, u, ut_::status_flag_completed);
    ul::increment_unit_counts(g, u, 1);
    ul::add_completed_unit(g, u, 1, true);
    let mut reaver = false;
    if !cm::ut_turret(g, ty(g, u)) {
        ul::set_remove_timer_2(g, u);
        let a = wbd::get_unit_strength(g, u, false);
        let gr = wbd::get_unit_strength(g, u, true);
        g.set(unit::air_strength, u, a);
        g.set(unit::ground_strength, u, gr);
        cm::set_secondary_order(g, u, orders::Hallucination2);
        let sub = g.get(unit::subunit, u);
        if sub != NIL {
            ul::increment_unit_counts(g, sub, -1);
            ul::add_completed_unit(g, sub, -1, true);
            cm::u_set_status_flag(g, sub, ut_::status_flag_hallucination);
            ul::increment_unit_counts(g, sub, 1);
            ul::add_completed_unit(g, sub, 1, true);
        }
        if cm::unit_is_carrier(g, ty(g, u)) {
            ul::kill_interceptors(g, u);
        } else if cm::unit_is_reaver(g, ty(g, u)) {
            reaver = true;
        }
    }
    reaver
}

/// bwgame.h:3738-3765 (28 lines). C++: `void make_unit_hallucination(unit_t* u)`
pub fn make_unit_hallucination<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if hallucinate_core(g, u) {
        // `for (unit_t* n : ptr(u->reaver.inside_units)) make_unit_hallucination(n)`: n are scarabs, never reavers
        let mut n = g.list_front(list(unit_union::carrier_inside_units, u as u32));
        while n != NIL {
            hallucinate_core(g, n);
            n = g.link_next(unit_union::fighter_link, n);
        }
    }
}

/// bwgame.h:3772-3781 (10 lines). C++: `bool medic_can_heal_target(const unit_t* u, const unit_t* target) const`
pub fn medic_can_heal_target<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> bool {
    if target == NIL || target == u {
        return false;
    }
    let tt = ty(g, target);
    if !cm::ut_organic(g, tt) || cm::ut_building(g, tt) {
        return false;
    }
    if cm::u_flying(g, target) || cm::u_hallucination(g, target) {
        return false;
    }
    if g.get(thingy::hp, target) >= cm::unit_row(g, tt).hitpoints {
        return false;
    }
    if cr::unit_target_is_enemy(g, u, target) {
        return false;
    }
    if g.get(unit::owner, u) >= 8 || g.get(unit::owner, target) >= 8 {
        return false;
    }
    if cm::unit_is_disabled(g, target) {
        return false;
    }
    true
}

/// bwgame.h:3783-3789 (7 lines). C++: `unit_t* find_medic_target(const unit_t* u) const`
pub fn find_medic_target<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitId {
    if !crate::actions::unit_can_use_tech_2(g, u, tech_types::Healing) {
        return NIL;
    }
    let area = cm::square_at(g, upos(g, u), 160);
    uf::find_nearest_unit_3(g, u, area, |g2: &GameState<'_, M>, target: UnitId| {
        if g2.get(unit::is_being_healed, target) {
            return false;
        }
        medic_can_heal_target(g2, u, target)
    })
}

/// bwgame.h:3791-3811 (21 lines). C++: `int medic_try_heal(unit_t* u)`
pub fn medic_try_heal<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> i32 {
    if !crate::actions::unit_can_use_tech_2(g, u, tech_types::Healing) {
        return 0;
    }
    let mut target = order_target_unit(g, u);
    if target == NIL || !medic_can_heal_target(g, u, target) {
        return 0;
    }
    if g.get(unit::is_being_healed, target) {
        target = find_medic_target(g, u);
        if target == NIL {
            return 0;
        }
        g.set(unit::order_target_unit, u, target);
        let p = upos(g, target);
        g.set_xy(unit::order_target_pos, u, p);
        cm::move_to_target(g, u, target);
    }
    if !oc::unit_target_in_range(g, u, target, 30) {
        return 3;
    }
    let mut heal_amount = cm::unit_row(g, ty(g, target)).hitpoints.wrapping_sub(g.get(thingy::hp, target));
    if heal_amount > 200 * 256 {
        heal_amount = 200 * 256;
    }
    let energy_required = heal_amount / 2;
    if g.get(unit::energy, u) < energy_required {
        return 2;
    }
    let e = g.get(unit::energy, u).wrapping_sub(energy_required);
    g.set(unit::energy, u, e);
    let hp = g.get(thingy::hp, target);
    cm::set_unit_hp(g, target, hp.wrapping_add(heal_amount));
    g.set(unit::is_being_healed, target, true);
    1
}

/// bwgame.h:3821-3842 (22 lines). C++: `void copy_status_effects(unit_t* to, unit_t* from)`
pub fn copy_status_effects<M: Mem>(g: &mut GameState<'_, M>, to: UnitId, from: UnitId) {
    macro_rules! cp {
        ($f:expr) => {{
            let v = g.get($f, from);
            g.set($f, to, v);
        }};
    }
    cp!(unit::remove_timer);
    cp!(unit::defensive_matrix_hp);
    cp!(unit::defensive_matrix_timer);
    cp!(unit::stim_timer);
    cp!(unit::ensnare_timer);
    cp!(unit::lockdown_timer);
    cp!(unit::irradiate_timer);
    cp!(unit::stasis_timer);
    cp!(unit::plague_timer);
    cp!(unit::storm_timer);
    cp!(unit::irradiated_by);
    cp!(unit::irradiate_owner);
    cp!(unit::parasite_flags);
    cp!(unit::cycle_counter);
    cp!(unit::blinded_by);
    cp!(unit::maelstrom_timer);
    cp!(unit::acid_spore_count);
    let mut i = 0;
    while i < 9 {
        let v = g.get_at(unit::acid_spore_time, from, i);
        g.set_at(unit::acid_spore_time, to, i, v);
        i += 1;
    }
    ul::apply_unit_effects(g, to);
    fm::update_unit_speed(g, to);
}

/// bwgame.h:3844-3862 (19 lines). C++: `void merge_status_effects(unit_t* to, unit_t* from)`
pub fn merge_status_effects<M: Mem>(g: &mut GameState<'_, M>, to: UnitId, from: UnitId) {
    macro_rules! mx {
        ($f:expr) => {{
            let v = g.get($f, to).max(g.get($f, from));
            g.set($f, to, v);
        }};
    }
    mx!(unit::defensive_matrix_hp);
    mx!(unit::defensive_matrix_timer);
    mx!(unit::stim_timer);
    mx!(unit::ensnare_timer);
    mx!(unit::lockdown_timer);
    mx!(unit::stasis_timer);
    mx!(unit::plague_timer);
    if g.get(unit::irradiate_timer, from) > g.get(unit::irradiate_timer, to) {
        let v = g.get(unit::irradiate_timer, from);
        g.set(unit::irradiate_timer, to, v);
        let by = g.get(unit::irradiated_by, from);
        g.set(unit::irradiated_by, to, by);
        let ow_ = g.get(unit::irradiate_owner, from);
        g.set(unit::irradiate_owner, to, ow_);
    }
    let pf_ = g.get(unit::parasite_flags, to) | g.get(unit::parasite_flags, from);
    g.set(unit::parasite_flags, to, pf_);
    let bb = g.get(unit::blinded_by, to) | g.get(unit::blinded_by, from);
    g.set(unit::blinded_by, to, bb);
    mx!(unit::maelstrom_timer);
    let c = g.get(unit::acid_spore_count, from);
    g.set(unit::acid_spore_count, to, c);
    let mut i = 0;
    while i < 9 {
        let v = g.get_at(unit::acid_spore_time, from, i);
        g.set_at(unit::acid_spore_time, to, i, v);
        i += 1;
    }
}

/// create_hallucination minus the reaver loop (the first 8 lines of bwgame.h:4186-4222).
fn hallucination_new<M: Mem>(g: &mut GameState<'_, M>, source_unit: UnitId, owner: i32) -> UnitId {
    let st = ty(g, source_unit);
    let pos = upos(g, source_unit);
    let u = ul::create_unit(g, st, pos, owner);
    if u == NIL {
        return NIL; // display_last_error_for_player: no state effect
    }
    let hp = cm::unit_row(g, ty(g, u)).hitpoints;
    g.set(thingy::hp, u, hp);
    make_unit_hallucination(g, u);
    let idle = cm::unit_row(g, ty(g, u)).human_ai_idle as OrderTypeId;
    oc::set_unit_order(g, u, idle);
    u
}

/// bwgame.h:4186-4222 (37 lines). C++: `unit_t* create_hallucination(unit_t* source_unit, int owner)`
pub fn create_hallucination<M: Mem>(g: &mut GameState<'_, M>, source_unit: UnitId, owner: i32) -> UnitId {
    let u = hallucination_new(g, source_unit, owner);
    if u == NIL {
        return NIL;
    }
    if cm::unit_is_reaver(g, ty(g, source_unit)) && cm::unit_is_reaver(g, ty(g, u)) {
        // inside_units then outside_units of the source; the inner create_hallucination calls are on scarabs (non-reavers)
        let mut pass = 0;
        while pass < 2 {
            let head = if pass == 0 { unit_union::carrier_inside_units } else { unit_union::carrier_outside_units };
            let mut source_n = g.list_front(list(head, source_unit as u32));
            while source_n != NIL {
                let n = hallucination_new(g, source_n, owner);
                if n != NIL {
                    ul::hide_unit(g, n, true);
                    if cm::unit_is_fighter(g, ty(g, n)) {
                        g.set(unit_union::fighter_parent, n, u);
                        g.set(unit_union::fighter_is_outside, n, false);
                        g.list_push_front(list(unit_union::carrier_inside_units, u as u32), unit_union::fighter_link, n);
                        let c = g.get(unit_union::carrier_inside_count, u);
                        g.set(unit_union::carrier_inside_count, u, c + 1);
                    }
                }
                source_n = g.link_next(unit_union::fighter_link, source_n);
            }
            pass += 1;
        }
    }
    u
}

/// bwgame.h:5820-5840 (21 lines). C++: `void order_CastScannerSweep(unit_t* u)`
pub fn order_CastScannerSweep<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let energy_cost = fp_int(tech_row(g, tech_types::Scanner_Sweep).energy_cost);
    if g.get(unit::energy, u) < energy_cost {
        done(g, u);
        return;
    }
    let scan_type = unit_types::Spell_Scanner_Sweep;
    let p = g.get_xy(unit::order_target_pos, u);
    let pos = cm::restrict_move_target_to_valid_bounds(g, scan_type, p);
    let owner = g.get(unit::owner, u) as i32;
    let scan = ul::create_unit(g, scan_type, pos, owner);
    if scan != NIL {
        ul::finish_building_unit(g, scan);
        ul::complete_unit(g, scan);
        done(g, u);
        let e = g.get(unit::energy, u).wrapping_sub(energy_cost);
        g.set(unit::energy, u, e);
    } else {
        done(g, u);
    }
}

/// bwgame.h:5842-5847 (6 lines). C++: `void order_Scanner(unit_t* u)`
pub fn order_Scanner<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let s = g.get(flingy::order_signal, u);
    if s & 4 != 0 {
        g.set(flingy::order_signal, u, s & !4);
        cm::kill_unit(g, u);
    }
}

/// bwgame.h:5872-5884 (13 lines). C++: `void order_CastDefensiveMatrix(unit_t* u)`
pub fn order_CastDefensiveMatrix<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let tech = tech_types::Defensive_Matrix;
    let range = vf::unit_sight_range(g, u, true);
    if spell_cast_target_movement(g, u, tech, range) {
        let e = g.get(unit::energy, u).wrapping_sub(fp_int(tech_row(g, tech).energy_cost));
        g.set(unit::energy, u, e);
        let target = order_target_unit(g, u);
        g.set(unit::defensive_matrix_hp, target, fp_int(250));
        g.set(unit::defensive_matrix_timer, target, 168);
        create_defensive_matrix_image(g, target);
        create_image(g, enums::image_types::IMAGEID_Science_Vessel_Overlay_Part2, usprite(g, u), Xy { x: 0, y: 0 }, IMAGE_ORDER_ABOVE, NIL);
        done(g, u);
    }
}

/// bwgame.h:5886-5953 (68 lines). C++: `void order_Spell(unit_t* u)`
pub fn order_Spell<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = order_target_unit(g, u);
    if g.get(unit::order_state, u) == 2 {
        let s = g.get(flingy::order_signal, u);
        if s & 2 != 0 {
            g.set(flingy::order_signal, u, s & !2);
            done(g, u);
        } else if target != NIL {
            let p = upos(g, target);
            g.set_xy(unit::order_target_pos, u, p);
            fm::set_next_target_waypoint(g, u, p);
        }
        return;
    }
    if !spell_order_valid(g, u) {
        cm::stop_unit(g, u);
        done(g, u);
        return;
    }
    let orow = order_row(g, ot(g, u));
    let tech = if orow.tech_type == tech_types::None as i32 { NIL } else { orow.tech_type as TechTypeId };
    if tech != NIL && g.get(unit::energy, u) < fp_int(tech_row(g, tech).energy_cost) {
        done(g, u);
        return;
    }
    let weapon = orow.weapon as WeaponTypeId;
    if target != NIL {
        let p = upos(g, target);
        g.set_xy(unit::order_target_pos, u, p);
    }
    let otp = g.get_xy(unit::order_target_pos, u);
    fm::set_next_target_waypoint(g, u, otp);
    // is_in_range lambda (5909)
    let in_range = if !cm::unit_can_see_order_target(g, u) {
        false
    } else if target != NIL {
        let mut range = oc::weapon_max_range(g, u, weapon);
        range = range.wrapping_add(oc::unit_target_movement_range(g, u, target));
        oc::unit_target_in_range(g, u, target, range)
    } else {
        let mut range = oc::weapon_max_range(g, u, weapon);
        range = range.wrapping_add(fp_ip(fm::unit_halt_distance(g, u)));
        let p = g.get_xy(unit::order_target_pos, u);
        let pf8 = cm::to_xy_fp8(g, p);
        let d = XyFp8 { x: pf8.x.wrapping_sub(g.get_at(flingy::exact_position, u, 0)), y: pf8.y.wrapping_sub(g.get_at(flingy::exact_position, u, 1)) };
        fp_ip(cm::xy_length_2(g, d)) <= range
    };
    if in_range {
        if !cm::u_movement_flag(g, u, 4) {
            cm::stop_unit(g, u);
        }
        if g.get(unit::spell_cooldown, u) == 0 && oc::unit_can_fire_weapon(g, u, weapon) && !cm::u_movement_flag(g, u, 2) && cm::unit_is_at_move_target(g, u) {
            if tech != NIL {
                let e = g.get(unit::energy, u).wrapping_sub(fp_int(tech_row(g, tech).energy_cost));
                g.set(unit::energy, u, e);
            }
            let cd = wbd::get_modified_weapon_cooldown(g, u, weapon);
            let r = rng::lcg_rand(g, 49) & 3;
            g.set(unit::spell_cooldown, u, cd.wrapping_add(r).wrapping_sub(1));
            cm::u_set_movement_flag(g, u, 8);
            let s = g.get(flingy::order_signal, u);
            g.set(flingy::order_signal, u, s & !2);
            isc::sprite_run_anim(g, usprite(g, u), orow.animation);
            g.set(unit::order_state, u, 2);
        }
    } else {
        if target != NIL {
            if g.get(unit::order_state, u) == 0 {
                cm::move_to_target(g, u, target);
            } else {
                oc::try_follow_unit(g, u, target);
            }
        } else if g.get(unit::move_target_timer, u) == 0 {
            let p = g.get_xy(unit::order_target_pos, u);
            fm::set_unit_move_target(g, u, p);
        }
        let p = g.get_xy(unit::order_target_pos, u);
        fm::set_next_target_waypoint(g, u, p);
        if cm::unit_is_at_move_target(g, u) && cm::u_immovable(g, u) {
            done(g, u);
            return;
        }
    }
    if g.get(unit::order_state, u) == 0 {
        g.set(unit::order_state, u, 1);
    }
}

/// bwgame.h:5996-6024 (29 lines). C++: `void order_HealMove(unit_t* u)`
pub fn order_HealMove<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = order_target_unit(g, u);
    if target != NIL {
        if medic_can_heal_target(g, u, target) {
            oc::set_unit_order_3(g, u, orders::MedicHeal, target);
            cm::move_to_target(g, u, target);
            return;
        }
        let p = upos(g, target);
        g.set_xy(unit::order_target_pos, u, p);
    }
    if g.get(unit::move_target_timer, u) == 0 {
        let p = g.get_xy(unit::order_target_pos, u);
        fm::set_unit_move_target(g, u, p);
    }
    if cm::unit_is_at_move_target(g, u) {
        done(g, u);
        return;
    }
    if g.get(unit::main_order_timer, u) == 0 {
        g.set(unit::main_order_timer, u, 15);
        let heal_target = find_medic_target(g, u);
        if heal_target != NIL {
            let prev_target_pos = g.get_xy(unit::order_target_pos, u);
            oc::set_unit_order_3(g, u, orders::MedicHeal, heal_target);
            cm::move_to_target(g, u, heal_target);
            if target != NIL {
                oc::queue_order_back(g, u, orders::HealMove, target_at(upos(g, target), target));
            } else {
                oc::queue_order_back(g, u, orders::HealMove, target_at(prev_target_pos, NIL));
            }
        }
    }
}

/// bwgame.h:6026-6056 (31 lines). C++: `void order_MedicHeal(unit_t* u)`
pub fn order_MedicHeal<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let r = medic_try_heal(g, u);
    if r == 0 {
        cm::stop_unit(g, u);
        done(g, u);
        return;
    }
    let target = order_target_unit(g, u);
    if g.get(unit::order_state, u) == 0 {
        if target != NIL && oc::try_follow_unit(g, u, target) && (!cm::unit_is_at_move_target(g, u) || !cm::u_immovable(g, u)) {
            if oc::unit_target_in_range(g, u, target, 30) {
                cm::stop_unit(g, u);
                g.set(unit::order_state, u, 1);
            }
        } else {
            done(g, u);
        }
    } else if r == 1 {
        if g.get(flingy::order_signal, u) & 1 == 0 {
            isc::sprite_run_anim(g, usprite(g, u), iscript_anims::SpecialState1);
            if g.list_empty(oq(g, u)) || oq_front_type(g, u) != orders::MedicHealToIdle {
                oc::queue_order_front(g, u, orders::MedicHealToIdle, NO_TARGET);
            }
        }
        let p = upos(g, target);
        fm::set_next_target_waypoint(g, u, p);
    } else {
        g.set(unit::order_state, u, 0);
    }
}

/// bwgame.h:6058-6064 (7 lines). C++: `void order_MedicHealToIdle(unit_t* u)`
pub fn order_MedicHealToIdle<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if g.get(flingy::movement_flags, u) & 2 == 0 {
        isc::sprite_run_anim(g, usprite(g, u), iscript_anims::WalkingToIdle);
    }
    clear_unit_flag_not_interruptible(g, u);
    done(g, u);
}

/// bwgame.h:6066-6072 (7 lines). C++: `void order_MedicIdle(unit_t* u)`
pub fn order_MedicIdle<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = find_medic_target(g, u);
    if target != NIL {
        oc::set_unit_order_3(g, u, orders::MedicHeal, target);
        cm::move_to_target(g, u, target);
    }
}

/// bwgame.h:6074-6102 (29 lines). C++: `void order_MedicHoldPosition(unit_t* u)`
pub fn order_MedicHoldPosition<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if g.get(unit::order_state, u) == 0 {
        cm::stop_unit(g, u);
        let mt = g.get_xy(flingy::move_target_pos, u);
        fm::set_next_target_waypoint(g, u, mt);
        cm::u_set_status_flag(g, u, ut_::status_flag_ready_to_attack);
        let sub = g.get(unit::subunit, u);
        if sub != NIL {
            cm::u_set_status_flag(g, sub, ut_::status_flag_ready_to_attack);
        }
        g.set(unit::order_state, u, 1);
        isc::sprite_run_anim(g, usprite(g, u), iscript_anims::WalkingToIdle);
    }
    let r = medic_try_heal(g, u);
    if r == 1 {
        if g.get(flingy::order_signal, u) & 1 == 0 {
            isc::sprite_run_anim(g, usprite(g, u), iscript_anims::SpecialState1);
            if g.list_empty(oq(g, u)) || oq_front_type(g, u) != orders::MedicHealToIdle {
                oc::queue_order_front(g, u, orders::MedicHealToIdle, NO_TARGET);
            }
        }
        let t = order_target_unit(g, u);
        let p = upos(g, t);
        fm::set_next_target_waypoint(g, u, p);
    } else {
        if r == 3 {
            g.set(unit::order_target_unit, u, NIL);
        }
        isc::sprite_run_anim(g, usprite(g, u), iscript_anims::WalkingToIdle);
        if g.get(unit::main_order_timer, u) == 0 {
            g.set(unit::main_order_timer, u, 15);
            let target = find_medic_target(g, u);
            g.set(unit::order_target_unit, u, target);
            if target != NIL {
                let p = upos(g, target);
                g.set_xy(unit::order_target_pos, u, p);
            }
        }
    }
}

/// bwgame.h:6104-6120 (17 lines). C++: `void order_NukeTrain(unit_t* u)`
pub fn order_NukeTrain<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if ty(g, u) != unit_types::Terran_Nuclear_Silo {
        bw_error(g, 6105); // error("order_NukeTrain: unit is not a nuclear silo")
        return;
    }
    if g.get(unit::order_state, u) == 0 {
        let cb = g.get(unit::current_build_unit, u);
        if cb != NIL {
            g.set(building_union::silo_nuke, u, cb);
            g.set(unit::connected_unit, cb, u);
            g.set(unit::order_state, u, 1);
        }
    } else {
        let nuke = g.get(building_union::silo_nuke, u);
        if nuke != NIL {
            if cm::u_completed(g, nuke) {
                g.set(building_union::silo_ready, u, true);
                g.set(unit::order_state, u, 0);
            }
        } else {
            g.set(unit::order_state, u, 0);
        }
    }
}

/// bwgame.h:6122-6125 (4 lines). C++: `void order_NukePaint(unit_t* u)`
pub fn order_NukePaint<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if order_target_unit(g, u) != NIL {
        oc::set_unit_order_3(g, u, orders::NukeUnit, u);
    } else {
        let p = g.get_xy(unit::order_target_pos, u);
        oc::set_unit_order_4(g, u, orders::CastNuclearStrike, p);
    }
}

/// bwgame.h:6127-6135 (9 lines). C++: `void order_NukeUnit(unit_t* u)`
pub fn order_NukeUnit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let t = order_target_unit(g, u);
    if t == NIL {
        cm::stop_unit(g, u);
        done(g, u);
        return;
    }
    let p = upos(g, t);
    g.set_xy(unit::order_target_pos, u, p);
    order_CastNuclearStrike(g, u);
}

/// bwgame.h:6137-6166 (30 lines). C++: `void order_CastNuclearStrike(unit_t* u)`
pub fn order_CastNuclearStrike<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let otp = g.get_xy(unit::order_target_pos, u);
    fm::set_next_target_waypoint(g, u, otp);
    let pf8 = cm::to_xy_fp8(g, otp);
    let d = XyFp8 { x: g.get_at(flingy::exact_position, u, 0).wrapping_sub(pf8.x), y: g.get_at(flingy::exact_position, u, 1).wrapping_sub(pf8.y) };
    if fp_ip(cm::xy_length_2(g, d)) > vf::unit_sight_range(g, u, false) {
        if g.get(unit::move_target_timer, u) == 0 {
            fm::set_unit_move_target(g, u, otp);
        }
        return;
    }
    cm::stop_unit(g, u);
    if !fm::is_facing_next_target_waypoint(g, u, 1) {
        return;
    }
    let mut silo = NIL;
    let owner = g.get(unit::owner, u) as u32;
    let mut n = g.list_front(list(player::units, owner));
    while n != NIL {
        if ty(g, n) == unit_types::Terran_Nuclear_Silo && g.get(building_union::silo_nuke, n) != NIL && g.get(building_union::silo_ready, n) {
            silo = n;
            break;
        }
        n = g.link_next(unit::player_units_link, n);
    }
    if silo == NIL {
        done(g, u);
        return;
    }
    let nuke = g.get(building_union::silo_nuke, silo);
    g.set(building_union::silo_nuke, silo, NIL);
    g.set(building_union::silo_ready, silo, false);
    oc::set_unit_order_4(g, nuke, orders::NukeLaunch, otp);
    g.set(unit::connected_unit, nuke, u);
    set_sprite_images_heading_by_index(g, usprite(g, nuke), 0);
    ul::show_unit(g, nuke);
    g.set(unit::connected_unit, u, nuke);
    let sp = upos(g, u);
    oc::set_unit_order_4(g, u, orders::NukeTrack, sp);
}

/// bwgame.h:6168-6224 (57 lines). C++: `void order_NukeLaunch(unit_t* u)`
pub fn order_NukeLaunch<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let state = g.get(unit::order_state, u);
    if g.get(unit::connected_unit, u) == NIL && state < 5 {
        cm::kill_unit(g, u);
        return;
    }
    let row = cm::unit_row(g, ty(g, u));
    if state == 0 {
        let target_pos = Xy { x: upos(g, u).x, y: row.dim_up };
        fm::set_unit_move_target(g, u, target_pos);
        fm::set_next_target_waypoint(g, u, target_pos);
        g.set(unit::main_order_timer, u, 90);
        g.set(unit::order_state, u, 1);
    } else if state == 1 {
        if g.get(unit::main_order_timer, u) <= 45 || cm::unit_is_at_move_target(g, u) {
            g.set(unit::order_state, u, 2);
        }
    } else if state == 2 {
        if g.get(unit::main_order_timer, u) == 0 || cm::unit_is_at_move_target(g, u) {
            ul::hide_unit(g, u, true);
            let c = g.get(unit::connected_unit, u);
            g.set(unit::connected_unit, c, u);
            cm::stop_unit(g, u);
            g.set(unit::order_state, u, 3);
        }
    } else if state == 3 {
        if g.get(flingy::movement_flags, u) & 2 == 0 {
            isc::sprite_run_anim(g, usprite(g, u), iscript_anims::WarpIn);
            g.set(unit::order_state, u, 4);
        }
    } else if state == 4 {
        let s = g.get(flingy::order_signal, u);
        if s & 2 != 0 {
            g.set(flingy::order_signal, u, s & !2);
            let otp = g.get_xy(unit::order_target_pos, u);
            let appear_at_pos = Xy { x: row.dim_left.max(otp.x), y: row.dim_up.max(otp.y.wrapping_sub(320)) };
            ul::move_unit(g, u, appear_at_pos);
            ul::set_unit_heading(g, u, 128);
            fm::set_unit_move_target(g, u, otp);
            fm::set_next_target_waypoint(g, u, otp);
            ul::show_unit(g, u);
            g.set(unit::order_state, u, 5);
        }
    } else if state == 5 {
        let mt = cm::to_xy_fp8(g, g.get_xy(flingy::move_target_pos, u));
        let d = XyFp8 { x: g.get_at(flingy::exact_position, u, 0).wrapping_sub(mt.x), y: g.get_at(flingy::exact_position, u, 1).wrapping_sub(mt.y) };
        if fp_ip(cm::xy_length_2(g, d)) <= 10 {
            g.set(unit::order_target_unit, u, u);
            isc::sprite_run_anim(g, usprite(g, u), iscript_anims::SpecialState1);
            g.set(unit::order_state, u, 6);
        }
    } else if state == 6 {
        let s = g.get(flingy::order_signal, u);
        if s & 1 != 0 {
            g.set(flingy::order_signal, u, s & !1);
            let f = g.get(unit::user_action_flags, u);
            g.set(unit::user_action_flags, u, f | 4);
            cm::kill_unit(g, u);
        }
    }
}

/// bwgame.h:6226-6251 (26 lines). C++: `void order_NukeTrack(unit_t* u)`
pub fn order_NukeTrack<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !cm::unit_is_ghost(g, ty(g, u)) {
        bw_error(g, 6227); // error("order_NukeTrack: unit is not a ghost")
        return;
    }
    let state = g.get(unit::order_state, u);
    if state == 0 {
        isc::sprite_run_anim(g, usprite(g, u), iscript_anims::SpecialState1);
        let mut pos = Xy { x: 0, y: 0 };
        let c = g.get(unit::connected_unit, u);
        if c != NIL {
            pos = g.get_xy(unit::order_target_pos, c);
        }
        let owner = g.get(unit::owner, u) as i32;
        let t = create_thingy(g, enums::sprite_types::SPRITEID_Nuke_Target_Dot, pos, owner);
        g.set(unit_union::ghost_nuke_dot, u, t);
        if t != NIL {
            let el = g.get(sprite::elevation_level, usprite(g, u));
            thingy_finish(g, t, el + 1);
        }
        g.set(unit::order_state, u, 6);
    } else if state == 6 {
        let c = g.get(unit::connected_unit, u);
        if c == NIL || g.get(unit::order_state, c) == 5 {
            if g.list_empty(oq(g, u)) {
                let o = ret_to_idle(g, u);
                oc::set_queued_order(g, u, false, o, NO_TARGET);
            }
            clear_unit_flag_not_interruptible(g, u);
            done(g, u);
            isc::sprite_run_anim(g, usprite(g, u), iscript_anims::WalkingToIdle);
            let dot = g.get(unit_union::ghost_nuke_dot, u);
            if dot != NIL {
                isc::sprite_run_anim(g, usprite(g, dot), iscript_anims::Death);
                g.set(unit_union::ghost_nuke_dot, u, NIL);
            }
        }
    }
}

/// bwgame.h:6586-6639 (54 lines). C++: `void order_Burrowing(unit_t* u)`
pub fn order_Burrowing<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    use enums::image_types::*;
    if g.get(unit::order_state, u) == 0 {
        cm::stop_unit(g, u);
        g.set(unit::order_state, u, 1);
    }
    if g.get(unit::order_state, u) == 1 {
        if cm::u_movement_flag(g, u, 2) {
            if g.get(flingy::next_speed, u) == 0 {
                cr::set_unit_immovable(g, u);
            }
        } else {
            isc::sprite_run_anim(g, usprite(g, u), iscript_anims::WalkingToIdle);
            let mut dir = 12;
            if cm::unit_is_defiler(g, ty(g, u)) {
                dir = 11;
            }
            if ty(g, u) == unit_types::Zerg_Drone {
                dir = 13;
            }
            let d = cm::direction_xy_2(g, (8i32.wrapping_mul(dir)) as u8, 16);
            let e = XyFp8 { x: g.get_at(flingy::exact_position, u, 0).wrapping_add(d.x), y: g.get_at(flingy::exact_position, u, 1).wrapping_add(d.y) };
            let p = cm::to_xy(g, e);
            fm::set_next_target_waypoint(g, u, p);
            g.set(unit::order_state, u, 2);
        }
    }
    if g.get(unit::order_state, u) == 2 {
        if fm::is_facing_next_target_waypoint(g, u, 0) {
            isc::sprite_run_anim(g, usprite(g, u), iscript_anims::Burrow);
            g.set(unit::order_state, u, 3);
        }
    }
    if g.get(unit::order_state, u) == 3 {
        let s = g.get(flingy::order_signal, u);
        if s & 4 != 0 {
            g.set(flingy::order_signal, u, s & !4);
            let sp = usprite(g, u);
            let mut im = g.list_front(list(sprite::images, sp as u32));
            while im != NIL {
                if image_row(g, g.get(image::image_type, im)).always_visible == 0 {
                    hide_image(g, im);
                }
                im = g.link_next(image::link, im);
            }
            let mut carry_image = find_image(g, sp, IMAGEID_Flag, IMAGEID_Terran_Gas_Tank_Type2);
            if carry_image == NIL {
                carry_image = find_image(g, sp, IMAGEID_Uraj, IMAGEID_Khalis);
            }
            if carry_image != NIL {
                hide_image(g, carry_image);
            }
            cm::u_set_status_flag(g, u, ut_::status_flag_no_collide);
            set_unit_burrowed(g, u);
            cm::set_secondary_order(g, u, orders::Cloak);
            g.set(unit::detected_flags, u, 0x80000000);
            if g.get(unit::defensive_matrix_hp, u) != 0 {
                let hp = g.get(unit::defensive_matrix_hp, u);
                let time = g.get(unit::defensive_matrix_timer, u);
                wbd::deal_defensive_matrix_damage(g, u, hp);
                g.set(unit::defensive_matrix_hp, u, hp);
                g.set(unit::defensive_matrix_timer, u, time);
            }
            if g.get(unit::irradiate_timer, u) != 0 {
                destroy_image_from_to_2(g, u, IMAGEID_Irradiate_Small, IMAGEID_Irradiate_Large);
            }
            if g.get(unit::ensnare_timer, u) != 0 {
                destroy_image_from_to_2(g, u, IMAGEID_Ensnare_Overlay_Small, IMAGEID_Ensnare_Overlay_Large);
            }
            if g.get(unit::plague_timer, u) != 0 {
                destroy_image_from_to_2(g, u, IMAGEID_Plague_Overlay_Small, IMAGEID_Plague_Overlay_Large);
            }
            oc::set_unit_order(g, u, orders::Burrowed);
            clear_unit_flag_not_interruptible(g, u);
            done(g, u);
        }
    }
}

/// bwgame.h:6641-6651 (11 lines). C++: `void order_Burrowed(unit_t* u)`
pub fn order_Burrowed<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let t = ty(g, u);
    if t == unit_types::Zerg_Lurker {
        clear_unit_flag_not_interruptible(g, u);
        done(g, u);
    } else if t == unit_types::Zerg_Hydralisk && !g.list_empty(oq(g, u)) && oq_front_type(g, u) == orders::ZergUnitMorph {
        oc::set_unit_order(g, u, orders::Unburrowing);
        // `std::next(u->order_queue.begin())`: the node after the (new) front
        let second = g.link_next(order::link, g.list_front(oq(g, u)));
        oc::queue_order(g, second, u, orders::ZergUnitMorph, NO_TARGET);
        clear_unit_flag_not_interruptible(g, u);
        done(g, u);
    }
}

/// bwgame.h:6665-6701 (37 lines). C++: `void order_Unburrowing(unit_t* u)`
pub fn order_Unburrowing<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    use enums::image_types::*;
    let state = g.get(unit::order_state, u);
    if state == 0 {
        let sp = usprite(g, u);
        let el = cm::unit_row(g, ty(g, u)).elevation_level;
        g.set(sprite::elevation_level, sp, el);
        cm::u_unset_status_flag(g, u, ut_::status_flag_no_collide);
        cr::check_unit_collision(g, u);
        let f = g.get(sprite::flags, sp);
        g.set(sprite::flags, sp, f & sprite_t::flag_hidden); // sic: `flags &= flag_hidden` keeps only the hidden bit
        cm::set_secondary_order(g, u, orders::Nothing);
        isc::sprite_run_anim(g, sp, iscript_anims::UnBurrow);
        g.set(unit::order_state, u, 1);
    } else if state == 1 {
        g.set(unit::detected_flags, u, 0x80000000);
        g.set(unit::secondary_order_timer, u, 0);
        g.set(unit::order_state, u, 2);
    }
    if g.get(unit::order_state, u) == 2 {
        let s = g.get(flingy::order_signal, u);
        if s & 4 != 0 {
            g.set(flingy::order_signal, u, s & !4);
            fm::reset_movement_state(g, u);
            cm::u_unset_status_flag(g, u, ut_::status_flag_passively_cloaked);
            cm::u_unset_status_flag(g, u, ut_::status_flag_burrowed);
            let sp = usprite(g, u);
            let fl = cm::unit_row(g, ty(g, u)).flingy as FlingyTypeId;
            let st = flingy_row(g, fl).sprite as SpriteTypeId;
            g.set(sprite::sprite_type, sp, st);
            ul::apply_unit_effects(g, u);
            let mut carry_image = find_image(g, sp, IMAGEID_Flag, IMAGEID_Terran_Gas_Tank_Type2);
            if carry_image == NIL {
                carry_image = find_image(g, sp, IMAGEID_Uraj, IMAGEID_Khalis);
            }
            if carry_image != NIL {
                show_image(g, carry_image);
            }
            let heading = g.get(flingy::heading, u);
            let mut im = g.list_front(list(sprite::images, sp as u32));
            while im != NIL {
                set_image_heading(g, im, heading);
                im = g.link_next(image::link, im);
            }
            g.set(unit::order_state, u, 3);
        }
    } else if g.get(unit::order_state, u) == 3 {
        if g.list_empty(oq(g, u)) {
            let o = ret_to_idle(g, u);
            oc::set_queued_order(g, u, false, o, NO_TARGET);
        }
        clear_unit_flag_not_interruptible(g, u);
        done(g, u);
    }
}

/// bwgame.h:6762-6783 (22 lines). C++: `void order_CastInfestation(unit_t* u)`
pub fn order_CastInfestation<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = order_target_unit(g, u);
    let state = g.get(unit::order_state, u);
    if state == 0 {
        if target == NIL {
            done(g, u);
            return;
        }
        if !unit_can_be_infested(g, target) {
            done(g, u);
            return;
        }
        cm::move_to_target_reset(g, u, target);
        g.set(unit::order_state, u, 1);
    } else if state == 1 {
        if cm::unit_is_at_move_target(g, u) {
            if target != NIL && unit_can_be_infested(g, target) && !cm::u_immovable(g, u) {
                oc::set_unit_order_3(g, u, orders::InfestingCommandCenter, target);
            } else {
                done(g, u);
            }
        } else if target != NIL {
            oc::try_follow_unit(g, u, target);
        }
    }
}

/// bwgame.h:6785-6818 (34 lines). C++: `void order_InfestingCommandCenter(unit_t* u)`
pub fn order_InfestingCommandCenter<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = order_target_unit(g, u);
    let state = g.get(unit::order_state, u);
    if state == 0 {
        if target != NIL && unit_can_be_infested(g, target) && ot(g, target) != orders::InfestedCommandCenter {
            ul::hide_unit(g, u, true);
            oc::set_unit_order_3(g, target, orders::InfestedCommandCenter, u);
            g.set(unit::remaining_build_time, u, 60);
            g.set(unit::order_state, u, 3);
        } else {
            cm::stop_unit(g, u);
            let mt = g.get_xy(flingy::move_target_pos, u);
            fm::set_next_target_waypoint(g, u, mt);
            if g.list_empty(oq(g, u)) {
                let o = ret_to_idle(g, u);
                oc::set_queued_order(g, u, false, o, NO_TARGET);
            }
            clear_unit_flag_not_interruptible(g, u);
            done(g, u);
        }
    } else if state == 3 {
        let rbt = g.get(unit::remaining_build_time, u);
        if rbt != 0 {
            g.set(unit::remaining_build_time, u, rbt - 1);
            return;
        }
        let (res, pos) = ul::find_unit_placement_2(g, u, upos(g, u), false);
        if res {
            ul::move_unit(g, u, pos);
            cm::stop_unit(g, u);
            let mt = g.get_xy(flingy::move_target_pos, u);
            fm::set_next_target_waypoint(g, u, mt);
            ul::show_unit(g, u);
            if g.list_empty(oq(g, u)) {
                let o = ret_to_idle(g, u);
                oc::set_queued_order(g, u, false, o, NO_TARGET);
            }
            clear_unit_flag_not_interruptible(g, u);
            done(g, u);
        }
    }
}

/// bwgame.h:6820-6858 (39 lines). C++: `void order_InfestedCommandCenter(unit_t* u)`
pub fn order_InfestedCommandCenter<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let queen = order_target_unit(g, u);
    if queen == NIL || !unit_can_be_infested(g, u) {
        clear_unit_flag_not_interruptible(g, u);
        done(g, u);
        return;
    }
    if g.get(unit::order_state, u) == 0 {
        g.set(unit::remaining_build_time, u, 3);
        g.set(unit::order_state, u, 2);
        return;
    }
    let rbt = g.get(unit::remaining_build_time, u);
    if rbt != 0 {
        g.set(unit::remaining_build_time, u, rbt - 1);
        return;
    }
    g.set(unit::remaining_build_time, u, 0xffff);
    if cm::unit_addon(g, u) != NIL {
        ob::building_abandon_addon(g, u);
    }
    if cm::unit_is_factory(g, u) {
        g.set(unit::building_rally_unit, u, u);
    }
    let old_type = ty(g, u);
    let new_type = cm::unit_row(g, old_type).infestation_unit as UnitTypeId;
    if !oc::units_share_unions(g, old_type, new_type) {
        bw_error(g, 6838); // error("order_InfestedCommandCenter: can't change unit type due to unions mismatch")
        return;
    }
    ul::increment_unit_counts(g, u, -1);
    if cm::u_completed(g, u) {
        ul::add_completed_unit(g, u, -1, false);
    }
    g.set(unit::unit_type, u, new_type);
    ul::increment_unit_counts(g, u, 1);
    if cm::u_completed(g, u) {
        ul::add_completed_unit(g, u, 1, false);
    }
    let qo = g.get(unit::owner, queen) as i32;
    M::rec_set_unit_owner(g, u, qo, true);
    ul::set_sprite_owner(g, u, qo);
    g.set(unit::secondary_order_type, u, orders::None);
    cm::set_secondary_order(g, u, orders::Nothing);
    ob::cancel_build_queue_2(g, u);
    while !g.list_empty(oq(g, u)) {
        let f = g.list_front(oq(g, u));
        oc::remove_queued_order(g, u, f);
    }
    if cm::u_grounded_building(g, u) {
        isc::sprite_run_anim(g, usprite(g, u), iscript_anims::WorkingToIdle);
    }
    let ca = cm::unit_row(g, ty(g, u)).construction_animation as ImageTypeId;
    if ca < enums::image_types::None {
        create_image(g, ca, usprite(g, u), Xy { x: 0, y: 0 }, IMAGE_ORDER_ABOVE, NIL);
    }
    let hp = cm::unit_row(g, ty(g, u)).hitpoints;
    cm::set_unit_hp(g, u, hp);
    clear_unit_flag_not_interruptible(g, u);
    done(g, u);
}

/// bwgame.h:7123-7146 (24 lines). C++: `void order_CompletingArchonSummon(unit_t* u)`
pub fn order_CompletingArchonSummon<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let state = g.get(unit::order_state, u);
    if state == 0 {
        let rbt = g.get(unit::remaining_build_time, u);
        if rbt != 0 {
            if g.get0(game::cheat_operation_cwal) {
                if rbt > 16 {
                    g.set(unit::remaining_build_time, u, rbt - 16);
                } else {
                    g.set(unit::remaining_build_time, u, 0);
                }
            } else {
                g.set(unit::remaining_build_time, u, rbt - 1);
            }
        } else {
            let sp = usprite(g, u);
            let f = g.get(sprite::flags, sp);
            g.set(sprite::flags, sp, f & !sprite_t::flag_iscript_nobrk);
            isc::sprite_run_anim(g, sp, iscript_anims::Init);
            g.set(unit::order_state, u, 1);
        }
    } else if state == 1 {
        let s = g.get(flingy::order_signal, u);
        if s & 4 != 0 {
            g.set(flingy::order_signal, u, s & !4);
            cm::u_set_status_flag(g, u, ut_::status_flag_can_move);
            fm::reset_movement_state(g, u);
            let o = cm::unit_row(g, ty(g, u)).human_ai_idle as OrderTypeId;
            oc::set_queued_order(g, u, false, o, NO_TARGET);
            clear_unit_flag_not_interruptible(g, u);
            done(g, u);
        }
    }
}

const RECALL_TARGETS: usize = 128;

/// bwgame.h:7148-7222 (75 lines). C++: `void order_CastRecall(unit_t* u)`
pub fn order_CastRecall<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let state = g.get(unit::order_state, u);
    if state == 0 {
        let cost = fp_int(tech_row(g, tech_types::Recall).energy_cost);
        if g.get(unit::energy, u) < cost {
            done(g, u);
            return;
        }
        let e = g.get(unit::energy, u).wrapping_sub(cost);
        g.set(unit::energy, u, e);
        let t_unit = order_target_unit(g, u);
        if t_unit != NIL {
            let p = upos(g, t_unit);
            g.set_xy(unit::order_target_pos, u, p);
        }
        let otp = g.get_xy(unit::order_target_pos, u);
        let t = create_thingy(g, enums::sprite_types::SPRITEID_Recall_Field, otp, 0);
        if t != NIL {
            let el = g.get(sprite::elevation_level, usprite(g, u));
            thingy_finish(g, t, el + 1);
        }
        let _ = rng::lcg_rand(g, 17); // keeps RNG order: sound arg `550 + lcg_rand(17) % 2` (bwgame.h:7162)
        g.set(unit::main_order_timer, u, 22);
        g.set(unit::order_state, u, 1);
    } else if state == 1 && g.get(unit::main_order_timer, u) == 0 {
        let mut n_recalled = 0;
        let mut targets = [NIL; RECALL_TARGETS];
        let mut nt = 0usize;
        let otp = g.get_xy(unit::order_target_pos, u);
        let area = cm::square_at(g, otp, 64);
        let mut s = wbd::fs_open(g, area, false);
        let mut target = wbd::fs_next(g, &mut s);
        while target != NIL {
            'body: {
                if target == u {
                    break 'body;
                }
                if g.get(unit::owner, target) != g.get(unit::owner, u) {
                    break 'body;
                }
                if cm::us_hidden(g, target) {
                    break 'body;
                }
                let tt = ty(g, target);
                if cm::ut_building(g, tt) {
                    break 'body;
                }
                if cm::u_invincible(g, target) {
                    break 'body;
                }
                if cm::u_hallucination(g, target) {
                    break 'body;
                }
                if cm::u_burrowed(g, target) {
                    break 'body;
                }
                if tt == unit_types::Zerg_Larva || tt == unit_types::Zerg_Egg || tt == unit_types::Zerg_Lurker_Egg {
                    break 'body;
                }
                if nt < RECALL_TARGETS {
                    targets[nt] = target;
                    nt += 1;
                } else {
                    bw_error(g, 7178); // a_vector growth past the fixed buffer
                }
            }
            target = wbd::fs_next(g, &mut s);
        }
        wbd::fs_close(g, s);
        let mut k = 0;
        while k < nt {
            let target = targets[k];
            k += 1;
            let target_pos = upos(g, target);
            let upos_ = upos(g, u);
            ul::move_unit(g, target, upos_);
            let r = ul::find_unit_placement_2(g, target, upos_, false);
            if !r.0 {
                ul::move_unit(g, target, target_pos);
                continue;
            }
            let mut n = g.list_front(list(game::visible_units, 0));
            while n != NIL {
                ul::remove_target_references(g, n, target);
                n = g.link_next(thingy::link, n);
            }
            let mut n = g.list_front(list(game::active_bullets, 0));
            while n != NIL {
                ul::remove_target_references_2(g, n, target);
                n = g.link_next(thingy::link, n);
            }
            uf::unit_finder_remove(g, target);
            if cm::u_grounded_building(g, target) {
                let p = upos(g, target);
                cr::set_unit_tiles_unoccupied(g, ty(g, target), p);
            }
            if cm::u_flying(g, target) {
                cr::decrement_repulse_field(g, target);
            }
            fm::reset_movement_state(g, target);

            ul::move_unit(g, target, r.1);
            ul::refresh_unit_position(g, target);
            if ty(g, target) != unit_types::Zerg_Cocoon {
                let o = ret_to_idle(g, target);
                oc::set_unit_order(g, target, o);
            }
            let t = create_thingy(g, enums::sprite_types::SPRITEID_Recall_Field, r.1, 0);
            if t != NIL {
                let el = g.get(sprite::elevation_level, usprite(g, target));
                thingy_finish(g, t, el + 1);
            }
            let tc = g.get(unit::connected_unit, target);
            if cm::unit_is_ghost(g, ty(g, target)) && tc != NIL && ty(g, tc) == unit_types::Terran_Nuclear_Missile {
                g.set(unit::connected_unit, tc, NIL);
                g.set(unit::connected_unit, target, NIL);
            }
            n_recalled += 1;
        }
        if n_recalled != 0 {
            let _ = rng::lcg_rand(g, 18); // keeps RNG order: sound arg `552 + lcg_rand(18) % 2` (bwgame.h:7218)
        }
        done(g, u);
    }
}

/// bwgame.h:7370-7372 (3 lines). C++: `void order_DarkArchonMeld(unit_t* u)`
pub fn order_DarkArchonMeld<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    ob::order_ArchonWarp(g, u);
}

/// bwgame.h:7374-7394 (21 lines). C++: `void order_CastMindControl(unit_t* u)`
pub fn order_CastMindControl<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = order_target_unit(g, u);
    if target == NIL || g.get(unit::owner, target) == g.get(unit::owner, u) {
        done(g, u);
        return;
    }
    let tech = tech_types::Mind_Control;
    let range = vf::unit_sight_range(g, u, true);
    if spell_cast_target_movement(g, u, tech, range) {
        if cm::u_hallucination(g, target) {
            cm::kill_unit(g, target);
        } else {
            create_sized_image(g, target, enums::image_types::IMAGEID_Mind_Control_Hit_Small, true, IMAGE_ORDER_TOP);
            let owner = g.get(unit::owner, u) as i32;
            ul::trigger_give_unit_to(g, target, owner);
            if ty(g, target) == unit_types::Protoss_Dark_Archon {
                g.set(unit::energy, target, 0);
            }
            done(g, target);
        }
        let e = g.get(unit::energy, u).wrapping_sub(fp_int(tech_row(g, tech).energy_cost));
        g.set(unit::energy, u, e);
        g.set(unit::shield_points, u, 0);
        done(g, u);
    }
}

/// bwgame.h:7555-7581 (27 lines). C++: `void order_Feedback(unit_t* u)`
pub fn order_Feedback<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = order_target_unit(g, u);
    if target == NIL || !cm::ut_has_energy(g, ty(g, target)) || cm::u_hallucination(g, target) {
        done(g, u);
        return;
    }
    let tech = tech_types::Feedback;
    let range = vf::unit_sight_range(g, u, true);
    if spell_cast_target_movement(g, u, tech, range) {
        if g.get(unit::energy, target) != 0 {
            let owner = g.get(unit::owner, u) as i32;
            let te = g.get(unit::energy, target);
            wbd::weapon_deal_damage(g, weapon_types::Feedback, te, 1, target, 1, u, owner);
            g.set(unit::energy, target, 0);
            let e = g.get(unit::energy, u).wrapping_sub(fp_int(tech_row(g, tech).energy_cost));
            g.set(unit::energy, u, e);
            if cm::unit_dying(g, target) {
                let sid = (enums::sprite_types::SPRITEID_Feedback_Hit_Small as i32 + unit_sprite_size(g, ty(g, target))) as SpriteTypeId;
                let up = upos(g, u);
                let t = create_thingy(g, sid, up, 0);
                if t != NIL {
                    let el = g.get(sprite::elevation_level, usprite(g, u));
                    thingy_finish(g, t, el + 1);
                }
            } else {
                create_sized_image(g, u, enums::image_types::IMAGEID_Feedback_Small, true, IMAGE_ORDER_TOP);
            }
        }
        done(g, u);
    }
}

/// bwgame.h:7583-7608 (26 lines). C++: `void order_CastHallucination(unit_t* u)`
pub fn order_CastHallucination<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let tech = tech_types::Hallucination;
    let range = vf::unit_sight_range(g, u, true);
    if spell_cast_target_movement(g, u, tech, range) {
        let target = order_target_unit(g, u);
        let owner = g.get(unit::owner, u) as i32;
        let mut i = 0;
        while i != 2 {
            let n = create_hallucination(g, target, owner);
            if n == NIL {
                break;
            }
            let np = upos(g, n);
            let r = ul::find_unit_placement_2(g, n, np, false);
            if !r.0 {
                M::rec_destroy_unit(g, n);
                break;
            }
            ul::move_unit(g, n, r.1);
            if cm::u_can_turn(g, n) {
                let index = rng::lcg_rand_ranged(g, 32, 0, 32) as u32;
                set_sprite_images_heading_by_index(g, usprite(g, n), index);
                let d = cm::direction_from_index(g, 8u32.wrapping_mul(index));
                ul::set_unit_heading(g, n, d);
            }
            ul::show_unit(g, n);
            i += 1;
        }
        let e = g.get(unit::energy, u).wrapping_sub(fp_int(tech_row(g, tech).energy_cost));
        g.set(unit::energy, u, e);
        let t2 = order_target_unit(g, u);
        let sp = usprite(g, sub_or_self(g, target));
        create_image(g, enums::image_types::IMAGEID_Hallucination_Hit, sp, Xy { x: 0, y: 0 }, IMAGE_ORDER_TOP, NIL);
        done(g, u);
    }
}

/// bwgame.h:12777-12799 (23 lines). C++: `void update_psionic_matrix()`
pub fn update_psionic_matrix<M: Mem>(g: &mut GameState<'_, M>) {
    g.set0(game::update_psionic_matrix, false);
    let mut u = g.list_front(list(game::visible_units, 0));
    while u != NIL {
        'body: {
            if !cm::u_grounded_building(g, u) {
                break 'body;
            }
            if oc::unit_race(g, ty(g, u)) != race_t::protoss {
                break 'body;
            }
            if g.get(player::controller, g.get(unit::owner, u) as u32) == enums::player_t::controller_rescue_passive {
                break 'body;
            }
            if !cm::ut_requires_psionic_matrix(g, ty(g, u)) {
                break 'body;
            }
            let was_disabled = cm::u_disabled(g, u);
            let owner = g.get(unit::owner, u) as i32;
            if ob::is_in_psionic_matrix(g, owner, upos(g, u)) {
                cm::u_unset_status_flag(g, u, ut_::status_flag_disabled);
                if cm::u_completed(g, u) && was_disabled {
                    isc::sprite_run_anim(g, usprite(g, u), iscript_anims::Enable);
                    if cm::unit_is_building_protoss_thing(g, u) || cm::unit_is_upgrading(g, u) {
                        isc::sprite_run_anim(g, usprite(g, u), iscript_anims::IsWorking);
                    }
                }
            } else {
                cm::u_set_status_flag(g, u, ut_::status_flag_disabled);
                isc::iscript_run_to_idle(g, u);
                if cm::u_completed(g, u) && !was_disabled {
                    isc::sprite_run_anim(g, usprite(g, u), iscript_anims::Disable);
                }
            }
        }
        u = g.link_next(thingy::link, u);
    }
}

/// bwgame.h:12828-12877 (50 lines). C++: `void update_disruption_web()`
pub fn update_disruption_web<M: Mem>(g: &mut GameState<'_, M>) {
    if g.get0(game::disruption_webbed_units) != 0 {
        let mut u = g.list_front(list(game::visible_units, 0));
        while u != NIL {
            if !cm::u_flying(g, u) || cm::u_cannot_attack(g, u) {
                if cm::u_cannot_attack(g, u) {
                    cm::u_unset_status_flag(g, u, ut_::status_flag_cannot_attack);
                    let c = g.get0(game::disruption_webbed_units);
                    g.set0(game::disruption_webbed_units, c - 1);
                }
                if oc::unit_provides_space(g, u) {
                    let mut i = 0;
                    while i < 8 {
                        let raw = g.get_at(unit::loaded_units, u, i);
                        let nu = cm::get_unit_2(g, raw as u32);
                        if nu != NIL && cm::u_cannot_attack(g, nu) {
                            cm::u_unset_status_flag(g, nu, ut_::status_flag_cannot_attack);
                            let c = g.get0(game::disruption_webbed_units);
                            g.set0(game::disruption_webbed_units, c - 1);
                        }
                        i += 1;
                    }
                } else {
                    let sub = g.get(unit::subunit, u);
                    if sub != NIL && cm::u_cannot_attack(g, sub) {
                        cm::u_unset_status_flag(g, sub, ut_::status_flag_cannot_attack);
                        let c = g.get0(game::disruption_webbed_units);
                        g.set0(game::disruption_webbed_units, c - 1);
                    }
                }
            }
            u = g.link_next(thingy::link, u);
        }
    }
    if g.get_at(player::completed_unit_counts, 11u32, unit_types::Spell_Disruption_Web as u32) != 0 {
        let mut u = g.list_front(list(player::units, 11));
        while u != NIL {
            if ty(g, u) == unit_types::Spell_Disruption_Web {
                let area = cm::unit_sprite_inner_bounding_box(g, u);
                let mut s = wbd::fs_open(g, area, false);
                let mut target = wbd::fs_next(g, &mut s);
                while target != NIL {
                    'body: {
                        if cm::u_flying(g, target) {
                            break 'body;
                        }
                        if !cm::u_cannot_attack(g, target) {
                            cm::u_set_status_flag(g, target, ut_::status_flag_cannot_attack);
                            let c = g.get0(game::disruption_webbed_units);
                            g.set0(game::disruption_webbed_units, c + 1);
                        }
                        if oc::unit_provides_space(g, target) {
                            let mut i = 0;
                            while i < 8 {
                                let raw = g.get_at(unit::loaded_units, target, i);
                                let n = cm::get_unit_2(g, raw as u32);
                                if n != NIL && !cm::u_cannot_attack(g, n) {
                                    cm::u_set_status_flag(g, n, ut_::status_flag_cannot_attack);
                                    let c = g.get0(game::disruption_webbed_units);
                                    g.set0(game::disruption_webbed_units, c + 1);
                                }
                                i += 1;
                            }
                        } else {
                            let sub = g.get(unit::subunit, target);
                            if sub != NIL && !cm::u_cannot_attack(g, sub) {
                                cm::u_set_status_flag(g, sub, ut_::status_flag_cannot_attack);
                                let c = g.get0(game::disruption_webbed_units);
                                g.set0(game::disruption_webbed_units, c + 1);
                            }
                        }
                    }
                    target = wbd::fs_next(g, &mut s);
                }
                wbd::fs_close(g, s);
            }
            u = g.link_next(unit::player_units_link, u);
        }
    }
}

/// bwgame.h:13435-13461 (27 lines). C++: `bool is_spell(const weapon_type_t* weapon_type)`
pub fn is_spell<M: Mem>(g: &mut GameState<'_, M>, weapon_type: WeaponTypeId) -> bool {
    use weapon_types::*;
    matches!(
        weapon_type,
        Spider_Mines | Lockdown | EMP_Shockwave | Irradiate | unk_50 | unk_51 | Suicide_Infested_Terran | Parasite | Spawn_Broodlings | Ensnare | Dark_Swarm | Plague | Consume | unk_68 | Psi_Assault | Scarab | Stasis_Field | Psionic_Storm | Restoration | Mind_Control | Feedback | Optical_Flare | Maelstrom
    )
}

/// bwgame.h:13488-13493 (6 lines). C++: `void create_defensive_matrix_image(unit_t* u)`
pub fn create_defensive_matrix_image<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    use enums::image_types::*;
    if g.get(unit::defensive_matrix_timer, u) != 0 && !cm::u_burrowed(g, u) {
        create_sized_image(g, u, IMAGEID_Defensive_Matrix_Front_Small, true, IMAGE_ORDER_TOP);
        create_sized_image(g, u, IMAGEID_Defensive_Matrix_Back_Small, false, IMAGE_ORDER_BELOW);
    }
}

/// bwgame.h:13527-13533 (7 lines). C++: `void unburrow_unit(unit_t* u)`
pub fn unburrow_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let o = ot(g, u);
    let lurker = ty(g, u) == unit_types::Zerg_Lurker;
    if o != orders::Burrowing && o != orders::Burrowed && !lurker {
        return;
    }
    if lurker {
        cm::u_set_status_flag(g, u, ut_::status_flag_order_not_interruptible);
    }
    oc::set_unit_order(g, u, orders::Unburrowing);
    clear_unit_flag_not_interruptible(g, u);
    done(g, u);
}

/// bwgame.h:13824-13831 (8 lines). C++: `void irradiate_unit(unit_t* u, unit_t* source_unit, int source_owner)`
pub fn irradiate_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, source_unit: UnitId, source_owner: i32) {
    if g.get(unit::irradiate_timer, u) == 0 && !cm::u_burrowed(g, u) {
        create_sized_image(g, u, enums::image_types::IMAGEID_Irradiate_Small, true, IMAGE_ORDER_TOP);
    }
    let cd = weapon_row(g, weapon_types::Irradiate).cooldown;
    g.set(unit::irradiate_timer, u, cd);
    g.set(unit::irradiated_by, u, source_unit);
    g.set(unit::irradiate_owner, u, source_owner);
}

/// bwgame.h:13840-13851 (12 lines). C++: `void set_unit_disabled(unit_t* u)`
pub fn set_unit_disabled<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let sub = g.get(unit::subunit, u);
    if sub != NIL {
        cm::u_set_status_flag(g, sub, ut_::status_flag_disabled);
    }
    cm::stop_unit(g, u);
    let c = g.get(unit::connected_unit, u);
    if cm::unit_is_ghost(g, ty(g, u)) && c != NIL && ty(g, c) == unit_types::Terran_Nuclear_Missile {
        g.set(unit::connected_unit, c, NIL);
        g.set(unit::connected_unit, u, NIL);
    }
    if cm::unit_is_carrier(g, ty(g, u)) {
        oc::return_interceptors(g, u);
    }
    let o = ot(g, u);
    if o == orders::Repair || o == orders::DroneLand {
        g.set(unit::order_state, u, 0);
    }
    if order_row(g, o).unk9 == 0 {
        g.set(unit::order_target_unit, u, NIL);
    }
    isc::iscript_run_to_idle(g, u);
}

/// bwgame.h:13853-13859 (7 lines). C++: `void lockdown_unit(unit_t* u)`
pub fn lockdown_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if g.get(unit::lockdown_timer, u) == 0 {
        create_sized_image(g, u, enums::image_types::IMAGEID_Lockdown_Field_Small, true, IMAGE_ORDER_TOP);
    }
    if g.get(unit::lockdown_timer, u) < 131 {
        g.set(unit::lockdown_timer, u, 131);
    }
    set_unit_disabled(g, u);
}

/// bwgame.h:13861-13870 (10 lines). C++: `void blind_unit(unit_t* u, int source_owner)`
pub fn blind_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, source_owner: i32) {
    if cm::u_hallucination(g, u) {
        cm::kill_unit(g, u);
        return;
    }
    let b = g.get(unit::blinded_by, u) | (1i32.wrapping_shl(source_owner as u32));
    g.set(unit::blinded_by, u, b);
    create_sized_image(g, u, enums::image_types::IMAGEID_Optical_Flare_Hit_Small, true, IMAGE_ORDER_TOP);
    g.set0(game::update_tiles_countdown, 1);
}

/// bwgame.h:13872-13886 (15 lines). C++: `void restore_unit(unit_t* u)`
pub fn restore_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if cm::u_hallucination(g, u) {
        cm::kill_unit(g, u);
        return;
    }
    create_sized_image(g, u, enums::image_types::IMAGEID_Restoration_Hit_Small, true, IMAGE_ORDER_TOP);
    g.set(unit::parasite_flags, u, 0);
    g.set(unit::blinded_by, u, 0);
    if g.get(unit::ensnare_timer, u) != 0 {
        remove_ensnare(g, u);
    }
    if g.get(unit::plague_timer, u) != 0 {
        remove_plague(g, u);
    }
    if g.get(unit::irradiate_timer, u) != 0 {
        remove_irradiate(g, u);
    }
    if g.get(unit::lockdown_timer, u) != 0 {
        remove_lockdown(g, u);
    }
    if g.get(unit::maelstrom_timer, u) != 0 {
        remove_maelstrom(g, u);
    }
    if g.get(unit::acid_spore_count, u) != 0 {
        remove_acid_spores(g, u);
    }
}

/// bwgame.h:13888-13901 (14 lines). C++: `void emp_shockwave(xy position, const unit_t* source_unit)`
pub fn emp_shockwave<M: Mem>(g: &mut GameState<'_, M>, position: Xy, source_unit: UnitId) {
    let range = weapon_row(g, weapon_types::EMP_Shockwave).inner_splash_radius;
    let area = cm::square_at(g, position, range);
    let mut s = wbd::fs_open(g, area, false);
    let mut target = wbd::fs_next(g, &mut s);
    while target != NIL {
        'body: {
            if target == source_unit {
                break 'body;
            }
            if source_unit != NIL && target == g.get(unit::subunit, source_unit) {
                break 'body;
            }
            if cm::u_hallucination(g, target) {
                cm::kill_unit(g, target);
                break 'body;
            }
            if g.get(unit::stasis_timer, target) != 0 {
                break 'body;
            }
            g.set(unit::energy, target, 0);
            g.set(unit::shield_points, target, 0);
        }
        target = wbd::fs_next(g, &mut s);
    }
    wbd::fs_close(g, s);
}

/// bwgame.h:13903-13923 (21 lines). C++: `void spawn_broodlings(unit_t* target, const unit_t* source_unit)`
pub fn spawn_broodlings<M: Mem>(g: &mut GameState<'_, M>, target: UnitId, source_unit: UnitId) {
    if !cm::u_hallucination(g, target) {
        let broodling_type = unit_types::Zerg_Broodling;
        // `spawn` lambda (13905)
        fn spawn<M: Mem>(g: &mut GameState<'_, M>, target: UnitId, source_unit: UnitId, broodling_type: UnitTypeId, pos: Xy) {
            let tp = upos(g, target);
            if !cr::unit_type_can_fit_at(g, broodling_type, tp) {
                let bounds = Rect { from: xsub(pos, Xy { x: 32, y: 32 }), to: xadd(pos, Xy { x: 32, y: 32 }) };
                if !ul::find_unit_placement(g, source_unit, pos, bounds, false).0 {
                    return;
                }
            }
            let pos = cm::restrict_move_target_to_valid_bounds(g, broodling_type, pos);
            let owner = g.get(unit::owner, source_unit) as i32;
            let broodling = ul::create_unit(g, broodling_type, pos, owner);
            if broodling != NIL {
                ul::finish_building_unit(g, broodling);
                ul::complete_unit(g, broodling);
                ul::set_remove_timer_2(g, broodling);
            }
        }
        let tp = upos(g, target);
        spawn(g, target, source_unit, broodling_type, xsub(tp, Xy { x: 2, y: 2 }));
        let tp = upos(g, target);
        spawn(g, target, source_unit, broodling_type, xadd(tp, Xy { x: 2, y: 2 }));
    }
    cm::kill_unit(g, target);
}

/// bwgame.h:13925-13931 (7 lines). C++: `void ensnare_unit(unit_t* u)`
pub fn ensnare_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if g.get(unit::ensnare_timer, u) == 0 && !cm::u_burrowed(g, u) {
        create_sized_image(g, u, enums::image_types::IMAGEID_Ensnare_Overlay_Small, true, IMAGE_ORDER_TOP);
    }
    g.set(unit::ensnare_timer, u, 75);
    fm::update_unit_speed(g, u);
}

/// bwgame.h:13933-13944 (12 lines). C++: `void ensnare(xy pos, const unit_t* source_unit)`
pub fn ensnare<M: Mem>(g: &mut GameState<'_, M>, pos: Xy, source_unit: UnitId) {
    let t = create_thingy(g, enums::sprite_types::SPRITEID_Ensnare, pos, 0);
    if t != NIL {
        // C++ dereferences `t` unchecked; a null here would crash it, so valid runs always take this branch
        thingy_finish(g, t, 19);
    }
    let area = cm::square_at(g, pos, 64);
    let mut s = wbd::fs_open(g, area, false);
    let mut target = wbd::fs_next(g, &mut s);
    while target != NIL {
        'body: {
            if target == source_unit {
                break 'body;
            }
            if cm::ut_building(g, ty(g, target)) {
                break 'body;
            }
            if cm::u_invincible(g, target) {
                break 'body;
            }
            if cm::u_burrowed(g, target) {
                break 'body;
            }
            ensnare_unit(g, target);
        }
        target = wbd::fs_next(g, &mut s);
    }
    wbd::fs_close(g, s);
}

/// bwgame.h:13946-13954 (9 lines). C++: `void consume_unit(unit_t* target, unit_t* source_unit)`
pub fn consume_unit<M: Mem>(g: &mut GameState<'_, M>, target: UnitId, source_unit: UnitId) {
    if target == NIL || cm::u_invincible(g, target) {
        return;
    }
    if !unit_tech_target_valid(g, source_unit, tech_types::Consume, target) {
        return;
    }
    cm::kill_unit(g, target);
    if !cm::u_hallucination(g, target) {
        let e = g.get(unit::energy, source_unit).wrapping_add(fp_int(50));
        let m = cm::unit_max_energy(g, source_unit);
        g.set(unit::energy, source_unit, e.min(m));
    }
}

/// bwgame.h:13956-13967 (12 lines). C++: `void dark_swarm(xy pos, int owner)`
pub fn dark_swarm<M: Mem>(g: &mut GameState<'_, M>, pos: Xy, owner: i32) {
    let unit_type = unit_types::Spell_Dark_Swarm;
    let pos = cm::restrict_move_target_to_valid_bounds(g, unit_type, pos);
    let u = ul::create_unit(g, unit_type, pos, 11);
    if u != NIL {
        cm::u_set_status_flag(g, u, ut_::status_flag_no_collide);
        g.set(sprite::elevation_level, usprite(g, u), 11);
        ul::finish_building_unit(g, u);
        ul::complete_unit(g, u);
        ul::set_remove_timer(g, u, 900);
    }
}

/// bwgame.h:13969-13974 (6 lines). C++: `void plague_unit(unit_t* u)`
pub fn plague_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if g.get(unit::plague_timer, u) == 0 && !cm::u_burrowed(g, u) {
        create_sized_image(g, u, enums::image_types::IMAGEID_Plague_Overlay_Small, true, IMAGE_ORDER_TOP);
    }
    g.set(unit::plague_timer, u, 75);
}

/// bwgame.h:13976-13984 (9 lines). C++: `void plague(xy pos, unit_t* source_unit)`
pub fn plague<M: Mem>(g: &mut GameState<'_, M>, pos: Xy, source_unit: UnitId) {
    let area = cm::square_at(g, pos, 64);
    let mut s = wbd::fs_open(g, area, false);
    let mut target = wbd::fs_next(g, &mut s);
    while target != NIL {
        'body: {
            if target == source_unit {
                break 'body;
            }
            if cm::u_invincible(g, target) {
                break 'body;
            }
            if cm::u_burrowed(g, target) {
                break 'body;
            }
            plague_unit(g, target);
            if source_unit != NIL {
                wbd::on_unit_damage(g, target, source_unit, true);
            }
        }
        target = wbd::fs_next(g, &mut s);
    }
    wbd::fs_close(g, s);
}

/// bwgame.h:13986-13988 (3 lines). C++: `void parasite_unit(unit_t* u, int owner)`
pub fn parasite_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, owner: i32) {
    let f = g.get(unit::parasite_flags, u) | 1i32.wrapping_shl(owner as u32);
    g.set(unit::parasite_flags, u, f);
}

/// bwgame.h:13990-13997 (8 lines). C++: `void stasis_unit(unit_t* u)`
pub fn stasis_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if g.get(unit::stasis_timer, u) == 0 {
        create_sized_image(g, u, enums::image_types::IMAGEID_Stasis_Field_Small, true, IMAGE_ORDER_TOP);
        cm::u_set_status_flag(g, u, ut_::status_flag_invincible);
    }
    if g.get(unit::stasis_timer, u) < 131 {
        g.set(unit::stasis_timer, u, 131);
    }
    set_unit_disabled(g, u);
}

/// bwgame.h:13999-14012 (14 lines). C++: `void stasis_field(xy pos, unit_t* source_unit)`
pub fn stasis_field<M: Mem>(g: &mut GameState<'_, M>, pos: Xy, source_unit: UnitId) {
    let t = create_thingy(g, enums::sprite_types::SPRITEID_Stasis_Field_Hit, pos, 0);
    if t != NIL {
        thingy_finish(g, t, 17);
    }
    let area = cm::square_at(g, pos, 48);
    let mut s = wbd::fs_open(g, area, false);
    let mut target = wbd::fs_next(g, &mut s);
    while target != NIL {
        'body: {
            if target == source_unit {
                break 'body;
            }
            if cm::u_invincible(g, target) {
                break 'body;
            }
            if cm::u_burrowed(g, target) {
                break 'body;
            }
            if cm::ut_building(g, ty(g, target)) {
                break 'body;
            }
            stasis_unit(g, target);
        }
        target = wbd::fs_next(g, &mut s);
    }
    wbd::fs_close(g, s);
}

/// bwgame.h:14014-14020 (7 lines). C++: `void maelstrom_unit(unit_t* u)`
pub fn maelstrom_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if g.get(unit::maelstrom_timer, u) == 0 {
        create_sized_image(g, u, enums::image_types::IMAGEID_Maelstorm_Overlay_Small, true, IMAGE_ORDER_TOP);
    }
    if g.get(unit::maelstrom_timer, u) < 22 {
        g.set(unit::maelstrom_timer, u, 22);
    }
    set_unit_disabled(g, u);
}

/// bwgame.h:14022-14041 (20 lines). C++: `void maelstrom(xy pos, unit_t* source_unit)`
pub fn maelstrom<M: Mem>(g: &mut GameState<'_, M>, pos: Xy, source_unit: UnitId) {
    let t = create_thingy(g, enums::sprite_types::SPRITEID_Maelstrom_Hit, pos, 0);
    if t != NIL {
        thingy_finish(g, t, 17);
    }
    let area = cm::square_at(g, pos, 48);
    let mut s = wbd::fs_open(g, area, false);
    let mut target = wbd::fs_next(g, &mut s);
    while target != NIL {
        'body: {
            if cm::u_hallucination(g, target) {
                cm::kill_unit(g, target);
                break 'body;
            }
            if target == source_unit {
                break 'body;
            }
            if cm::u_invincible(g, target) {
                break 'body;
            }
            if cm::u_burrowed(g, target) {
                break 'body;
            }
            if cm::ut_building(g, ty(g, target)) {
                break 'body;
            }
            if !cm::ut_organic(g, ty(g, target)) {
                break 'body;
            }
            maelstrom_unit(g, target);
        }
        target = wbd::fs_next(g, &mut s);
    }
    wbd::fs_close(g, s);
}

/// bwgame.h:14043-14054 (12 lines). C++: `void disruption_web(xy pos, int owner)`
pub fn disruption_web<M: Mem>(g: &mut GameState<'_, M>, pos: Xy, owner: i32) {
    let unit_type = unit_types::Spell_Disruption_Web;
    let pos = cm::restrict_move_target_to_valid_bounds(g, unit_type, pos);
    let u = ul::create_unit(g, unit_type, pos, 11);
    if u != NIL {
        cm::u_set_status_flag(g, u, ut_::status_flag_no_collide);
        g.set(sprite::elevation_level, usprite(g, u), 11);
        ul::finish_building_unit(g, u);
        ul::complete_unit(g, u);
        ul::set_remove_timer(g, u, 360);
    }
}

/// bwgame.h:14056-14059 (4 lines). C++: `ImageTypes acid_spore_image(const unit_t* u) const`
pub fn acid_spore_image<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> ImageTypeId {
    let n = ((g.get(unit::acid_spore_count, u) / 2) as usize).min(3) as i32;
    (enums::image_types::IMAGEID_Acid_Spores_1_Overlay_Small as i32 + 4 * unit_sprite_size(g, ty(g, u)) + n) as ImageTypeId
}

/// bwgame.h:14061-14067 (7 lines). C++: `void update_acid_spore_image(unit_t* u)`
pub fn update_acid_spore_image<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let image_id = acid_spore_image(g, u);
    if find_image_2(g, u, image_id, image_id) == NIL {
        destroy_image_from_to_2(g, u, enums::image_types::IMAGEID_Acid_Spores_1_Overlay_Small, enums::image_types::IMAGEID_Acid_Spores_6_9_Overlay_Large);
        let sp = usprite(g, sub_or_self(g, u));
        create_image(g, image_id, sp, Xy { x: 0, y: 0 }, IMAGE_ORDER_TOP, NIL);
    }
}

/// bwgame.h:14069-14073 (5 lines). C++: `void add_acid_spore(unit_t* u)`
pub fn add_acid_spore<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let c = g.get(unit::acid_spore_count, u);
    if c < 9 {
        g.set(unit::acid_spore_count, u, c + 1);
    }
    update_acid_spore_image(g, u);
    // `*get_best_score(acid_spore_time, identity()) = 150`: first minimum
    let mut best = 0;
    let mut best_score = g.get_at(unit::acid_spore_time, u, 0);
    let mut i = 1;
    while i < 9 {
        let s = g.get_at(unit::acid_spore_time, u, i);
        if s < best_score {
            best = i;
            best_score = s;
        }
        i += 1;
    }
    g.set_at(unit::acid_spore_time, u, best, 150);
}

/// bwgame.h:14075-14084 (10 lines). C++: `void add_acid_spore(xy pos, int owner)`
pub fn add_acid_spore_2<M: Mem>(g: &mut GameState<'_, M>, pos: Xy, owner: i32) {
    let area = cm::square_at(g, pos, 64);
    let mut s = wbd::fs_open(g, area, false);
    let mut target = wbd::fs_next(g, &mut s);
    while target != NIL {
        'body: {
            if g.get(unit::owner, target) as i32 == owner {
                break 'body;
            }
            if cm::ut_building(g, ty(g, target)) {
                break 'body;
            }
            if !cm::u_flying(g, target) {
                break 'body;
            }
            if cm::u_invincible(g, target) {
                break 'body;
            }
            if vf::unit_is_undetected(g, target, owner) {
                break 'body;
            }
            add_acid_spore(g, target);
        }
        target = wbd::fs_next(g, &mut s);
    }
    wbd::fs_close(g, s);
}

/// bwgame.h:14573-14609 (37 lines). C++: `bool unit_tech_target_valid(const unit_t* u, const tech_type_t* tech, const unit_t* target) const`
pub fn unit_tech_target_valid<M: Mem>(g: &GameState<'_, M>, u: UnitId, tech: TechTypeId, target: UnitId) -> bool {
    if g.get(unit::stasis_timer, target) != 0 {
        return false;
    }
    let tt = ty(g, target);
    match tech {
        tech_types::Feedback => {
            if cm::ut_building(g, tt) {
                return false;
            }
            if !cm::ut_has_energy(g, tt) {
                return false;
            }
            if cm::u_hallucination(g, target) {
                return false;
            }
            true
        }
        tech_types::Mind_Control => {
            if g.get(unit::owner, target) == g.get(unit::owner, u) {
                return false;
            }
            if cm::ut_building(g, tt) {
                return false;
            }
            if tt == unit_types::Terran_Vulture_Spider_Mine {
                return false;
            }
            if tt == unit_types::Zerg_Larva {
                return false;
            }
            if cm::unit_is_egg(g, tt) {
                return false;
            }
            if tt == unit_types::Protoss_Interceptor {
                return false;
            }
            if tt == unit_types::Protoss_Scarab {
                return false;
            }
            true
        }
        tech_types::Hallucination => {
            if cm::ut_building(g, tt) {
                return false;
            }
            if tt == unit_types::Protoss_Interceptor {
                return false;
            }
            true
        }
        tech_types::Defensive_Matrix | tech_types::Irradiate | tech_types::Restoration | tech_types::Optical_Flare => !cm::ut_building(g, tt),
        tech_types::Consume => {
            if cm::ut_building(g, tt) {
                return false;
            }
            if g.get(unit::owner, target) != g.get(unit::owner, u) {
                return false;
            }
            if oc::unit_race(g, tt) == race_t::terran {
                return false;
            }
            if tt == unit_types::Zerg_Larva {
                return false;
            }
            true
        }
        _ => false,
    }
}

/// bwgame.h:14611-14636 (26 lines). C++: `bool spell_order_valid(const unit_t* u) const`
pub fn spell_order_valid<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    let orow = order_row(g, ot(g, u));
    if orow.targets_enemies != 0 {
        // OpenBW reads `iscript_unit->order_type->weapon` here (not `u`'s)
        let iu = g.sc.iscript_unit;
        let w = order_row(g, ot(g, iu)).weapon;
        if w == weapon_types::None as i32 {
            return false;
        }
        return wbd::weapon_can_target_unit_2(g, w as WeaponTypeId, order_target_unit(g, u), u);
    }
    let tech = orow.tech_type;
    if tech == tech_types::None as i32 {
        return true;
    }
    let tech = tech as TechTypeId;
    match tech {
        tech_types::Spider_Mines => {
            let ti = vf::tile_index(g, g.get_xy(unit::order_target_pos, u));
            (g.get_at(map::tile_flags, 0u32, ti) as u32 & (enums::tile_t::flag_walkable | enums::tile_t::flag_has_creep)) != 0
        }
        tech_types::EMP_Shockwave | tech_types::Scanner_Sweep | tech_types::Dark_Swarm | tech_types::Plague | tech_types::Ensnare | tech_types::Psionic_Storm | tech_types::Recall | tech_types::Stasis_Field | tech_types::Disruption_Web | tech_types::Maelstrom => true,
        _ => {
            let t = order_target_unit(g, u);
            if t == NIL || cm::u_invincible(g, t) {
                return false;
            }
            unit_tech_target_valid(g, u, tech, t)
        }
    }
}

/// bwgame.h:17073-17105 (33 lines). C++: `void set_sprite_cloak_modifier(sprite_t* sprite, bool requires_detector, bool cloaked, bool burrowed, int data1, int data2)`
pub fn set_sprite_cloak_modifier<M: Mem>(g: &mut GameState<'_, M>, sprite: SpriteId, requires_detector: bool, cloaked: bool, burrowed: bool, data1: i32, data2: i32) {
    let il = list(crate::layout::sprite::images, sprite as u32);
    let mut im = g.list_front(il);
    while im != NIL {
        if image_row(g, g.get(image::image_type, im)).always_visible == 0 {
            hide_image(g, im);
        }
        im = g.link_next(image::link, im);
    }
    if burrowed {
        let mut im = g.list_front(il);
        while im != NIL {
            let m = g.get(image::modifier, im);
            if m >= 2 && m <= 7 {
                set_image_modifier(g, im, 0);
            }
            im = g.link_next(image::link, im);
        }
    } else if requires_detector && !cloaked {
        let mut im = g.list_front(il);
        while im != NIL {
            if g.get(image::modifier, im) == 0 {
                g.set(image::modifier, im, 2);
                g.set(image::modifier_data1, im, data1);
                g.set(image::modifier_data2, im, data2);
            }
            im = g.link_next(image::link, im);
        }
    } else if !requires_detector && cloaked {
        let mut im = g.list_front(il);
        while im != NIL {
            if g.get(image::modifier, im) == 0 {
                g.set(image::modifier, im, 4);
                g.set(image::modifier_data1, im, data1);
                g.set(image::modifier_data2, im, data2);
            }
            im = g.link_next(image::link, im);
        }
    } else {
        let mut im = g.list_front(il);
        while im != NIL {
            let m = g.get(image::modifier, im);
            if m == 0 || m == 2 || m == 4 {
                g.set(image::modifier, im, 3);
            }
            im = g.link_next(image::link, im);
        }
    }
}

/// bwgame.h:17107-17139 (33 lines). C++: `void cloak_unit(unit_t* u)`
pub fn cloak_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if cm::u_burrowed(g, u) {
        if !cm::u_requires_detector(g, u) {
            set_unit_cloaked(g, u);
            cm::u_set_status_flag(g, u, ut_::status_flag_requires_detector);
            cm::u_set_status_flag(g, u, ut_::status_flag_cloaked);
            set_sprite_cloak_modifier(g, usprite(g, u), true, true, true, 0, 0);
            cm::set_secondary_order(g, u, orders::Cloak);
            g.set(unit::detected_flags, u, 0x80000000);
        }
        vf::update_unit_detected_flags(g, u);
        g.set(unit::secondary_order_timer, u, 30);
    } else {
        // `cloak` lambda (17121)
        fn cloak<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
            cm::u_unset_status_flag(g, u, ut_::status_flag_cloaked);
            cm::u_set_status_flag(g, u, ut_::status_flag_requires_detector);
            let mut im = g.list_front(list(sprite::images, usprite(g, u) as u32));
            while im != NIL {
                let m = g.get(image::modifier, im);
                if m == 0 || m == 4 || m == 7 {
                    g.set(image::modifier, im, 2);
                    g.set(image::modifier_data1, im, 0);
                    g.set(image::modifier_data2, im, 3);
                }
                if image_row(g, g.get(image::image_type, im)).always_visible == 0 {
                    hide_image(g, im);
                }
                im = g.link_next(image::link, im);
            }
            g.set(unit::detected_flags, u, 0x80000000);
        }
        cloak(g, u);
        let sub = g.get(unit::subunit, u);
        if sub != NIL {
            cloak(g, sub);
        }
        vf::update_unit_detected_flags(g, u);
        g.set(unit::secondary_order_timer, u, 30);
    }
}

/// bwgame.h:17141-17172 (32 lines). C++: `void decloak_unit(unit_t* u)`
pub fn decloak_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if cm::u_burrowed(g, u) {
        cm::u_unset_status_flag(g, u, ut_::status_flag_requires_detector);
        cm::u_unset_status_flag(g, u, ut_::status_flag_cloaked);
        let mut im = g.list_front(list(sprite::images, usprite(g, u) as u32));
        while im != NIL {
            if image_row(g, g.get(image::image_type, im)).always_visible == 0 {
                show_image(g, im);
            }
            let m = g.get(image::modifier, im);
            if m >= 2 && m <= 7 {
                set_image_modifier(g, im, 0);
            }
            im = g.link_next(image::link, im);
        }
    } else {
        // `decloak` lambda (17157)
        fn decloak<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
            cm::u_unset_status_flag(g, u, ut_::status_flag_requires_detector);
            cm::u_set_status_flag(g, u, ut_::status_flag_cloaked);
            let mut im = g.list_front(list(sprite::images, usprite(g, u) as u32));
            while im != NIL {
                show_image(g, im);
                let m = g.get(image::modifier, im);
                if m == 2 || m == 3 {
                    set_image_modifier(g, im, 4);
                    g.set(image::modifier_data1, im, 8);
                    g.set(image::modifier_data2, im, 3);
                } else if m == 5 || m == 6 {
                    set_image_modifier(g, im, 7);
                    g.set(image::modifier_data1, im, 8);
                    g.set(image::modifier_data2, im, 3);
                }
                im = g.link_next(image::link, im);
            }
        }
        decloak(g, u);
        let sub = g.get(unit::subunit, u);
        if sub != NIL {
            decloak(g, sub);
        }
    }
}
