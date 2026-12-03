//! Weapons, bullets, damage application, splash.
//!
//! Wave-2 group: W2-C iscript, sprites/images, damage, spells/status. Every `pub fn` below mirrors one OpenBW function of the same name;
//! the doc comment gives its source lines. Replace `todo_port!()` with the port; keep the name and the call order.
//!
//! fp8 values are raw i32 (`Fp8`); `N_fp8` literals in C++ are RAW (`255_fp8` = raw 255), `fp8::integer(n)` = `fp_int(n)`.

#![allow(unused_variables, unused_mut, unused_imports, clippy::too_many_arguments, clippy::needless_return)]
use crate::enums::{self, image_t, iscript_anims, sprite_t, unit_t as ut_, weapon_type_t as wt, weapon_types, unit_types};
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::sprites_images::*;
use crate::types::*;
use crate::{collision_repulse as cr, common as cm, flingy_movement as fm, iscript as isc, orders_combat as oc, rng, spells_tech as st, unit_finder as uf, unit_lifecycle as ul, vision_fog_creep as vf};

#[inline(always)]
fn ty<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitTypeId {
    g.get(unit::unit_type, u)
}
#[inline(always)]
fn bweapon<M: Mem>(g: &GameState<'_, M>, b: BulletId) -> WeaponTypeId {
    g.get(bullet::weapon_type, b)
}

// ------------------------------------------------------------------ unit finder iteration (bwgame.h:15578-15680)
// `for (unit_t* n : find_units[_noexpand](area)) { body }` over group F's generator (`unit_finder::finder_next`, which derives
// the C++ `visited` flags instead of storing them, so there is no destructor to run). Use:
// `let mut s = fs_open(g, area, expand); let mut n = fs_next(g, &mut s); while n != NIL { body; n = fs_next(g, &mut s); }`
// and call `fs_close` on every exit path (a no-op today; it marks where the C++ destructor runs).
pub(crate) type Fs = FinderSearch;
pub(crate) fn fs_open<M: Mem>(g: &mut GameState<'_, M>, area: Rect, expand: bool) -> Fs {
    if expand {
        uf::find_units(g, area)
    } else {
        uf::find_units_noexpand(g, area)
    }
}
pub(crate) fn fs_next<M: Mem>(g: &mut GameState<'_, M>, s: &mut Fs) -> UnitId {
    uf::finder_next(g, s)
}
pub(crate) fn fs_close<M: Mem>(_g: &mut GameState<'_, M>, _s: Fs) {}

// ------------------------------------------------------------------ strength (bwgame.h:849; "not stubbed" in the port map but needed here)

/// bwgame.h:849-868. C++: `int get_unit_strength(unit_t* u, bool ground) const`
pub fn get_unit_strength<M: Mem>(g: &GameState<'_, M>, u: UnitId, ground: bool) -> i32 {
    let t = ty(g, u);
    if t == unit_types::Zerg_Larva || cm::unit_is_egg(g, t) {
        return 0;
    }
    let vis = cm::visible_hp_plus_shields(g, u);
    let maxv = cm::max_visible_hp_plus_shields(g, u);
    if cm::u_hallucination(g, u) && vis < maxv {
        return 0;
    }
    let arr = if ground { g.t.map.unit_ground_strength } else { g.t.map.unit_air_strength };
    let mut r = arr.get(t as usize).unwrap_or(0);
    if t == unit_types::Terran_Bunker {
        r = arr.get(unit_types::Terran_Marine as usize).unwrap_or(0);
        r = r.wrapping_mul(cm::unit_space_occupied(g, u) as i32);
    }
    if cm::ut_has_energy(g, t) && !cm::u_hallucination(g, u) {
        r = r.wrapping_add(fp_ip(g.get(unit::energy, u)) / 2);
    }
    if maxv == 0 {
        return 0; // C++ would divide by zero (never for live units)
    }
    r.wrapping_mul(vis) / maxv
}
fn refresh_strength<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let a = get_unit_strength(g, u, false);
    let gr = get_unit_strength(g, u, true);
    g.set(unit::air_strength, u, a);
    g.set(unit::ground_strength, u, gr);
}

// ------------------------------------------------------------------ bwgame.h

/// bwgame.h:13400-13414 (15 lines). C++: `int get_modified_weapon_cooldown(const unit_t* u, const weapon_type_t* weapon) const`
pub fn get_modified_weapon_cooldown<M: Mem>(g: &GameState<'_, M>, u: UnitId, weapon: WeaponTypeId) -> i32 {
    let mut cooldown = weapon_row(g, weapon).cooldown;
    let acid = g.get(unit::acid_spore_count, u);
    if acid != 0 {
        cooldown = cooldown.wrapping_add((cooldown / 8).max(3).wrapping_mul(acid));
    }
    let mut m = 0;
    if g.get(unit::stim_timer, u) != 0 {
        m += 1;
    }
    if cm::u_cooldown_upgrade(g, u) {
        m += 1;
    }
    if g.get(unit::ensnare_timer, u) != 0 {
        m -= 1;
    }
    if m > 0 {
        cooldown /= 2;
    }
    if m < 0 {
        cooldown += cooldown / 4;
    }
    if cooldown > 250 {
        cooldown = 250;
    }
    if cooldown < 5 {
        cooldown = 5;
    }
    cooldown
}

/// bwgame.h:13463-13465 (3 lines). C++: `fp8 weapon_damage_amount(const weapon_type_t* w, int owner) const`
pub fn weapon_damage_amount<M: Mem>(g: &GameState<'_, M>, w: WeaponTypeId, owner: i32) -> Fp8 {
    let r = weapon_row(g, w);
    fp_int(r.damage_amount.wrapping_add(r.damage_bonus.wrapping_mul(cm::player_upgrade_level(g, owner, r.damage_upgrade as UpgradeTypeId))))
}

/// bwgame.h:13467-13475 (9 lines). C++: `fp8 bullet_damage_amount(const bullet_t* b, const unit_t* target) const`
pub fn bullet_damage_amount<M: Mem>(g: &GameState<'_, M>, b: BulletId, target: UnitId) -> Fp8 {
    let w = bweapon(g, b);
    if weapon_row(g, w).hit_type == wt::hit_type_nuclear_missile {
        let mut damage = cm::max_visible_hp_plus_shields(g, target).wrapping_mul(2) / 3;
        if damage < 500 {
            damage = 500;
        }
        fp_int(damage)
    } else {
        weapon_damage_amount(g, w, g.get(bullet::owner, b) as i32)
    }
}

/// bwgame.h:13495-13507 (13 lines). C++: `void deal_defensive_matrix_damage(unit_t* u, fp8 damage)`
pub fn deal_defensive_matrix_damage<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, damage: Fp8) {
    use enums::image_types::*;
    let hp = g.get(unit::defensive_matrix_hp, u);
    if damage < hp {
        g.set(unit::defensive_matrix_hp, u, hp.wrapping_sub(damage));
    } else {
        g.set(unit::defensive_matrix_hp, u, 0);
        g.set(unit::defensive_matrix_timer, u, 0);
        destroy_image_from_to_2(g, u, IMAGEID_Defensive_Matrix_Front_Small, IMAGEID_Defensive_Matrix_Front_Large);
        destroy_image_from_to(g, usprite(g, u), IMAGEID_Defensive_Matrix_Back_Small, IMAGEID_Defensive_Matrix_Back_Large);
    }
    if g.get(unit::defensive_matrix_timer, u) != 0 && !cm::u_burrowed(g, u) {
        create_sized_image(g, u, IMAGEID_Defensive_Matrix_Hit_Small, true, IMAGE_ORDER_TOP);
    }
}

/// bwgame.h:13509-13514 (6 lines). C++: `fp8 unit_armor(const unit_t* u) const`
pub fn unit_armor<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Fp8 {
    let t = ty(g, u);
    let row = cm::unit_row(g, t);
    let owner = g.get(unit::owner, u) as i32;
    let mut r = fp_int(row.armor);
    if cm::unit_is_ultralisk(g, t) && cm::player_has_upgrade(g, owner, enums::upgrade_types::Chitinous_Plating) {
        r = r.wrapping_add(fp_int(2));
    }
    r.wrapping_add(fp_int(cm::player_upgrade_level(g, owner, row.armor_upgrade as UpgradeTypeId)))
}

/// bwgame.h:13516-13525 (10 lines). C++: `bool on_hit_should_change_target(const unit_t* u, const unit_t* old_target, const unit_t* new_target) const`
pub fn on_hit_should_change_target<M: Mem>(g: &GameState<'_, M>, u: UnitId, old_target: UnitId, new_target: UnitId) -> bool {
    if old_target == new_target {
        return false;
    }
    if !cr::unit_target_is_enemy(g, u, new_target) {
        return false;
    }
    if old_target == NIL {
        return true;
    }
    if !oc::unit_can_attack_target(g, u, old_target) {
        return true;
    }
    if !cr::unit_target_is_enemy(g, u, old_target) {
        return true;
    }
    if oc::unit_target_in_weapon_movement_range(g, u, new_target) && !oc::unit_target_in_weapon_movement_range(g, u, old_target) {
        return true;
    }
    false
}

/// bwgame.h:13550-13584 (35 lines). C++: `void on_hit_change_target(unit_t* u, unit_t* target)`
pub fn on_hit_change_target<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId) {
    let mut u = u;
    if ty(g, u) == unit_types::Zerg_Larva {
        return;
    }
    if cm::u_burrowed(g, u) && ty(g, u) != unit_types::Zerg_Lurker && g.get(unit::irradiate_timer, u) == 0 {
        if cm::ut_can_burrow(g, ty(g, u)) {
            st::unburrow_unit(g, u);
        }
        return;
    }
    let t = ty(g, u);
    if cm::ut_building(g, t) || (!cm::ut_worker(g, t) && oc::unit_can_attack_target(g, u, target)) {
        g.set(unit::auto_target_unit, u, target);
        let turret = cm::unit_turret(g, u);
        if turret != NIL {
            let lap = g.get(unit::last_attacking_player, u);
            g.set(unit::last_attacking_player, turret, lap);
            g.set(unit::auto_target_unit, turret, target);
        }
    } else if !cm::u_burrowed(g, u) || ty(g, u) != unit_types::Zerg_Lurker {
        u = cm::unit_main_unit(g, u);
        let ot = g.get(unit::order_type, u);
        if order_row(g, ot).unk11 != 0 && cm::u_can_move(g, u) {
            if fm_dodge(g, u) < 255 {
                let upos0 = upos(g, u);
                let flee_dir = cm::direction_xy_3(g, cm::xy_direction_2(g, xsub(upos0, upos(g, target))));
                let mut flee_pos = upos0;
                let length = [192, 128, 64, 32, 16];
                let r = crate::pathfinding::get_region_at(g, upos0);
                let mut k = 0;
                while k < 5 {
                    let v = length[k];
                    let scaled = XyFp8 { x: flee_dir.x.wrapping_mul(v), y: flee_dir.y.wrapping_mul(v) };
                    let pos = cm::restrict_pos_to_map_bounds(g, xadd(upos0, cm::to_xy(g, scaled)));
                    if g.get(unit::pathing_flags, u) & 1 == 0 || {
                        let to = crate::pathfinding::get_region_at(g, pos);
                        let owner = g.get(unit::owner, u) as i32;
                        crate::pathfinding::unit_can_move_from_to_region(g, owner, r, to)
                    } {
                        flee_pos = pos;
                        break;
                    }
                    k += 1;
                }
                oc::set_unit_order_4(g, u, enums::orders::Move, flee_pos);
            }
        }
    }
}
#[inline(always)]
fn fm_dodge<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Fp8 {
    unit_dodge_chance(g, u)
}

/// bwgame.h:13586-13599 (14 lines). C++: `void on_hit_aoe_change_target(unit_t* u, unit_t* target)`
pub fn on_hit_aoe_change_target<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId) {
    let t = ty(g, u);
    if cm::unit_is_arbiter(g, t) {
        return;
    }
    if cm::ut_worker(g, t) {
        return;
    }
    if cm::u_burrowed(g, u) {
        return;
    }
    if !oc::unit_can_attack(g, u) {
        return;
    }
    let old = g.get(unit::auto_target_unit, u);
    if on_hit_should_change_target(g, u, old, target) {
        g.set(unit::auto_target_unit, u, target);
        let turret = cm::unit_turret(g, u);
        if turret != NIL {
            let lap = g.get(unit::last_attacking_player, u);
            g.set(unit::last_attacking_player, turret, lap);
            g.set(unit::auto_target_unit, turret, target);
        }
    }
}

/// bwgame.h:13601-13619 (19 lines). C++: `void on_unit_damage(unit_t* u, unit_t* source_unit, bool reveal_source)`
pub fn on_unit_damage<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, source_unit: UnitId, reveal_source: bool) {
    let mut source_unit = source_unit;
    if source_unit == NIL || g.get(unit::owner, source_unit) == g.get(unit::owner, u) {
        return;
    }
    let src_owner = g.get(unit::owner, source_unit) as i32;
    g.set(unit::last_attacking_player, u, src_owner);
    let owner = g.get(unit::owner, u) as i32;
    if reveal_source && !vf::unit_target_is_undetected(g, u, source_unit) && owner < 8 {
        let flying = cm::u_flying(g, source_unit);
        vf::reveal_sight_at(g, upos(g, source_unit), 1, 1 << owner, flying);
    }
    if cm::u_in_bunker(g, source_unit) {
        source_unit = g.get(unit::connected_unit, source_unit);
    }
    let old = g.get(unit::auto_target_unit, u);
    if on_hit_should_change_target(g, u, old, source_unit) {
        on_hit_change_target(g, u, source_unit);
    }
    let p = upos(g, u);
    let bb = Rect { from: xsub(p, Xy { x: 96, y: 96 }), to: xadd(p, Xy { x: 96, y: 96 }) };
    let mut s = fs_open(g, bb, false);
    let mut n = fs_next(g, &mut s);
    while n != NIL {
        if n != u && g.get(unit::owner, n) == g.get(unit::owner, u) {
            on_hit_aoe_change_target(g, n, source_unit);
        }
        n = fs_next(g, &mut s);
    }
    fs_close(g, s);
}

/// bwgame.h:13621-13649 (29 lines). C++: `void unit_deal_damage(unit_t* u, fp8 damage, unit_t* source_unit, int source_owner, bool reveal_source = true)`
pub fn unit_deal_damage<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, damage: Fp8, source_unit: UnitId, source_owner: i32, reveal_source: bool) {
    let hp = g.get(thingy::hp, u);
    if hp == 0 {
        return;
    }
    on_unit_damage(g, u, source_unit, reveal_source);
    // on_unit_damage cannot change u's hp, but re-read as C++ does (`u->hp`)
    let hp = g.get(thingy::hp, u);
    #[cfg(feature = "env_stats")]
    record_env_combat(g, u, source_owner, damage.clamp(0, hp.max(0)) as u32, damage >= hp);
    if damage < hp {
        g.set(thingy::hp, u, hp.wrapping_sub(damage));
        refresh_strength(g, u);
        if cm::u_completed(g, u) {
            update_unit_damage_overlay(g, u);
        }
    } else {
        let t = ty(g, u);
        if oc::unit_provides_space(g, u) && !cm::ut_building(g, t) {
            // `for (unit_t* n : loaded_units(u))`: the array is read lazily while kill_unit may edit it
            let mut i = 0;
            while i < 8 {
                let raw = g.get_at(unit::loaded_units, u, i);
                let n = cm::get_unit_2(g, raw as u32);
                if n != NIL {
                    cm::kill_unit(g, n);
                }
                i += 1;
            }
        }
        g.set(thingy::hp, u, 0);
        cm::kill_unit(g, u);
    }
}

/// Attribute actual damage and lethal hits. Melee defeat neutralizes survivors and must
/// never be counted as a kill. Deaths without an opposing player source also carry no credit.
#[cfg(feature = "env_stats")]
fn record_env_combat<M: Mem>(g: &mut GameState<'_, M>, victim: UnitId, source: i32, damage: u32, lethal: bool) {
    let owner = u32::from(g.get(unit::owner, victim));
    if !(0..8).contains(&source) || owner >= 8 || source as u32 == owner
        || !g.get(player::initially_active, source as u32) || !g.get(player::initially_active, owner)
        || cm::u_hallucination(g, victim)
    {
        return;
    }
    let value = lethal.then(|| {
        let row = cm::unit_row(g, ty(g, victim));
        (row.mineral_cost + row.gas_cost).max(0) as u32
    });
    g.mem.record_combat(source as u32, owner, damage, value);
}

/// bwgame.h:13651-13656 (6 lines). C++: `void create_shield_damage_effect(unit_t* target, direction_t heading)`
pub fn create_shield_damage_effect<M: Mem>(g: &mut GameState<'_, M>, target: UnitId, heading: Dir) {
    // size_t arithmetic: `direction_index - 124` wraps at 64 bits before `/ 8 % 32`
    let index = ((cm::direction_index(g, heading) as u64).wrapping_sub(124) / 8 % 32) as u32;
    let sp = usprite(g, target);
    let main = g.get(sprite::main_image, sp);
    let offset = lo_offset(g, main, 5, index, true);
    let im = create_image(g, enums::image_types::IMAGEID_Shield_Overlay, sp, offset, IMAGE_ORDER_ABOVE, NIL);
    if im != NIL {
        set_image_heading_by_index(g, im, index);
    }
}

/// bwgame.h:13658-13718 (61 lines). C++: `void weapon_deal_damage(const weapon_type_t* weapon, fp8 damage, int damage_divisor, unit_t* target, direction_t heading, unit_t* source_unit, int source_owner)`
pub fn weapon_deal_damage<M: Mem>(g: &mut GameState<'_, M>, weapon: WeaponTypeId, damage: Fp8, damage_divisor: i32, target: UnitId, heading: Dir, source_unit: UnitId, source_owner: i32) {
    let mut damage = damage;
    if g.get(thingy::hp, target) == 0 {
        return;
    }
    if cm::u_invincible(g, target) {
        return;
    }
    if cm::u_hallucination(g, target) {
        damage = damage.wrapping_mul(2);
    }
    damage = if damage_divisor == 0 { damage } else { damage.wrapping_div(damage_divisor) };
    damage = damage.wrapping_add(fp_int(g.get(unit::acid_spore_count, target)));
    if damage < 128 {
        damage = 128;
    }
    let dm_hp = g.get(unit::defensive_matrix_hp, target);
    if dm_hp != 0 {
        let mut defensive_matrix_damage = damage;
        if damage > dm_hp {
            defensive_matrix_damage = dm_hp;
        }
        deal_defensive_matrix_damage(g, target, defensive_matrix_damage);
        damage = damage.wrapping_sub(defensive_matrix_damage);
    }
    let wdt = weapon_row(g, weapon).damage_type;
    let tt = ty(g, target);
    let trow = cm::unit_row(g, tt);
    let mut shield_damage: Fp8 = 0;
    if trow.has_shield != 0 {
        let sp = g.get(unit::shield_points, target);
        if sp >= 256 {
            if wdt != wt::damage_type_ignore_armor {
                let shield_armor = fp_int(cm::player_upgrade_level(g, g.get(unit::owner, target) as i32, enums::upgrade_types::Protoss_Plasma_Shields));
                if damage > shield_armor {
                    damage = damage.wrapping_sub(shield_armor);
                } else {
                    damage = 128;
                }
            }
            shield_damage = damage;
            if shield_damage > sp {
                shield_damage = sp;
            }
            damage = damage.wrapping_sub(shield_damage);
        }
    }
    if wdt != wt::damage_type_ignore_armor {
        let armor = unit_armor(g, target);
        if damage > armor {
            damage = damage.wrapping_sub(armor);
        } else {
            damage = 0;
        }
    }
    match wdt {
        wt::damage_type_none => damage = 0,
        wt::damage_type_explosive => {
            if trow.unit_size == 0 {
                damage = 0;
            } else if trow.unit_size == 1 {
                damage = fp_mul(damage, 128);
            } else if trow.unit_size == 2 {
                damage = fp_mul(damage, 192);
            }
        }
        wt::damage_type_concussive => {
            if trow.unit_size == 0 {
                damage = 0;
            } else if trow.unit_size == 2 {
                damage = fp_mul(damage, 128);
            } else if trow.unit_size == 3 {
                damage = fp_mul(damage, 64);
            }
        }
        _ => {}
    }
    if shield_damage == 0 && damage < 128 {
        damage = 128;
    }
    unit_deal_damage(g, target, damage, source_unit, source_owner, weapon != weapon_types::Irradiate);
    if shield_damage != 0 {
        #[cfg(feature = "env_stats")]
        record_env_combat(g, target, source_owner, shield_damage as u32, false);
        let sp = g.get(unit::shield_points, target).wrapping_sub(shield_damage);
        g.set(unit::shield_points, target, sp);
        if wdt != wt::damage_type_none && sp != 0 {
            create_shield_damage_effect(g, target, heading);
        }
    }
    refresh_strength(g, target);
}

/// bwgame.h:13720-13733 (14 lines). C++: `void hallucinated_weapon_hit(const weapon_type_t* weapon, unit_t* target, direction_t heading, unit_t* source_unit)`
pub fn hallucinated_weapon_hit<M: Mem>(g: &mut GameState<'_, M>, weapon: WeaponTypeId, target: UnitId, heading: Dir, source_unit: UnitId) {
    if g.get(thingy::hp, target) == 0 || cm::u_invincible(g, target) {
        return;
    }
    if source_unit != NIL {
        on_unit_damage(g, target, source_unit, weapon != weapon_types::Irradiate);
        if weapon_row(g, weapon).damage_type != wt::damage_type_none {
            let tt = ty(g, target);
            if cm::unit_row(g, tt).has_shield != 0 && g.get(unit::shield_points, target) >= fp_int(1) {
                create_shield_damage_effect(g, target, heading);
            }
        }
    }
}

/// bwgame.h:13735-13741 (7 lines). C++: `void bullet_deal_damage(const bullet_t* b, unit_t* target, int damage_divisor)`
pub fn bullet_deal_damage<M: Mem>(g: &mut GameState<'_, M>, b: BulletId, target: UnitId, damage_divisor: i32) {
    let w = bweapon(g, b);
    let heading = g.get(flingy::heading, b);
    let owner_unit = g.get(bullet::bullet_owner_unit, b);
    if g.get(bullet::hit_flags, b) & 2 != 0 {
        hallucinated_weapon_hit(g, w, target, heading, owner_unit);
    } else {
        let amount = bullet_damage_amount(g, b, target);
        #[cfg(feature = "dmglog")]
        let before = (g.get(thingy::hp, target), g.get(unit::shield_points, target));
        weapon_deal_damage(g, w, amount, damage_divisor, target, heading, owner_unit, g.get(bullet::owner, b) as i32);
        #[cfg(feature = "dmglog")]
        dmglog::push(dmglog::Ev {
            frame: g.get0(game::current_frame),
            owner_unit: if owner_unit == NIL { -1 } else { crate::ids::unit_index(owner_unit as u32) as i32 },
            bullet: b as i32,
            remaining_bounces: g.get(bullet::remaining_bounces, b),
            target: crate::ids::unit_index(target as u32) as i32,
            divisor: damage_divisor,
            raw: amount,
            hp_lost: before.0 - g.get(thingy::hp, target),
            shield_lost: before.1 - g.get(unit::shield_points, target),
        });
    }
}

/// Read-only damage-event log (feature `dmglog`): one record per bullet hit that reaches `weapon_deal_damage`.
#[cfg(feature = "dmglog")]
pub mod dmglog {
    use std::cell::RefCell;
    #[derive(Clone, Copy, Debug)]
    pub struct Ev {
        pub frame: i32,
        pub owner_unit: i32,
        pub bullet: i32,
        pub remaining_bounces: i32,
        pub target: i32,
        pub divisor: i32,
        pub raw: i32,
        pub hp_lost: i32,
        pub shield_lost: i32,
    }
    thread_local! { static LOG: RefCell<Vec<Ev>> = RefCell::new(Vec::new()); }
    pub fn push(e: Ev) {
        LOG.with(|l| l.borrow_mut().push(e));
    }
    pub fn take() -> Vec<Ev> {
        LOG.with(|l| std::mem::take(&mut *l.borrow_mut()))
    }
}

/// bwgame.h:13742-13744 (3 lines). C++: `void bullet_deal_damage(const bullet_t* b, unit_t* target)`
pub fn bullet_deal_damage_2<M: Mem>(g: &mut GameState<'_, M>, b: BulletId, target: UnitId) {
    bullet_deal_damage(g, b, target, 1);
}

/// bwgame.h:13746-13755 (10 lines). C++: `void melee_deal_damage(unit_t* u)`
pub fn melee_deal_damage<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = order_target_unit(g, u);
    if target == NIL {
        return;
    }
    let w = cm::unit_ground_weapon(g, u);
    let heading = g.get(flingy::heading, u);
    if cm::u_hallucination(g, u) {
        hallucinated_weapon_hit(g, w, target, heading, u);
    } else {
        let owner = g.get(unit::owner, u) as i32;
        let amount = weapon_damage_amount(g, w, owner);
        weapon_deal_damage(g, w, amount, 1, target, heading, u, owner);
    }
}

/// bwgame.h:13757-13767 (11 lines). C++: `bool weapon_can_target_unit(const weapon_type_t* weapon, const unit_t* target) const`
pub fn weapon_can_target_unit<M: Mem>(g: &GameState<'_, M>, weapon: WeaponTypeId, target: UnitId) -> bool {
    let tf = weapon_row(g, weapon).target_flags;
    if target == NIL {
        return (tf & 0x40) != 0;
    }
    if cm::u_invincible(g, target) {
        return false;
    }
    if (!tf) & (if cm::u_flying(g, target) { 1 } else { 2 }) != 0 {
        return false;
    }
    let t = ty(g, target);
    if tf & 4 != 0 && !cm::ut_mechanical(g, t) {
        return false;
    }
    if tf & 8 != 0 && !cm::ut_organic(g, t) {
        return false;
    }
    if tf & 0x10 != 0 && cm::ut_building(g, t) {
        return false;
    }
    if tf & 0x20 != 0 && cm::ut_robotic(g, t) {
        return false;
    }
    if tf & 0x80 != 0 && !cm::ut_mechanical(g, t) && !cm::ut_organic(g, t) {
        return false;
    }
    true
}

/// bwgame.h:13768-13772 (5 lines). C++: `bool weapon_can_target_unit(const weapon_type_t* weapon, const unit_t* target, const unit_t* source_unit) const`
pub fn weapon_can_target_unit_2<M: Mem>(g: &GameState<'_, M>, weapon: WeaponTypeId, target: UnitId, source_unit: UnitId) -> bool {
    if !weapon_can_target_unit(g, weapon, target) {
        return false;
    }
    if target != NIL && weapon_row(g, weapon).target_flags & 0x100 != 0 && g.get(unit::owner, target) != g.get(unit::owner, source_unit) {
        return false;
    }
    true
}

/// bwgame.h:13774-13822 (49 lines). C++: `template<bool is_air_splash> void bullet_deal_splash_damage(bullet_t* b)`.
/// The public stub is the `<false>` instantiation; bullet_hit calls `splash::<true>` for `hit_type_air_splash`.
pub fn bullet_deal_splash_damage<M: Mem>(g: &mut GameState<'_, M>, b: BulletId) {
    splash::<M, false>(g, b);
}
const SPLASH_TARGETS: usize = 128;
fn splash<M: Mem, const IS_AIR_SPLASH: bool>(g: &mut GameState<'_, M>, b: BulletId) {
    let w = bweapon(g, b);
    let wrow = weapon_row(g, w);
    let bpos = upos(g, b);
    let bb = cm::square_at(g, bpos, wrow.outer_splash_radius);
    let b_owner = g.get(bullet::owner, b);
    let b_target = g.get(bullet::bullet_target, b);
    let b_owner_unit = g.get(bullet::bullet_owner_unit, b);
    if IS_AIR_SPLASH {
        let mut targets = [NIL; SPLASH_TARGETS];
        let mut n_targets = 0usize;
        let mut s = fs_open(g, bb, true);
        let mut target = fs_next(g, &mut s);
        while target != NIL {
            'body: {
                if target == b_owner_unit {
                    break 'body;
                }
                if g.get(unit::owner, target) == b_owner && target != b_target {
                    break 'body;
                }
                if !weapon_can_target_unit(g, w, target) {
                    break 'body;
                }
                let distance = cm::unit_distance_to(g, target, bpos);
                if distance > wrow.outer_splash_radius {
                    break 'body;
                }
                if target == b_target && distance <= wrow.inner_splash_radius {
                    targets[0] = target;
                    n_targets = 1;
                    // `break` out of the range-for: the search destructor runs here
                    fs_close(g, s);
                    return splash_air_finish(g, b, &targets, n_targets, bb, w, wrow, bpos, b_owner, b_target, b_owner_unit);
                }
                if n_targets < SPLASH_TARGETS {
                    targets[n_targets] = target;
                    n_targets += 1;
                } else {
                    bw_error(g, 13787); // a_vector growth past our fixed buffer
                }
            }
            target = fs_next(g, &mut s);
        }
        fs_close(g, s);
        return splash_air_finish(g, b, &targets, n_targets, bb, w, wrow, bpos, b_owner, b_target, b_owner_unit);
    }
    splash_main::<M, IS_AIR_SPLASH>(g, b, bb, w, wrow, bpos, b_owner, b_target, b_owner_unit);
}
fn splash_air_finish<M: Mem>(g: &mut GameState<'_, M>, b: BulletId, targets: &[UnitId; SPLASH_TARGETS], n: usize, bb: Rect, w: WeaponTypeId, wrow: crate::tables::WeaponRow, bpos: Xy, b_owner: u8, b_target: UnitId, b_owner_unit: UnitId) {
    if n != 0 {
        let mut random_index = 0usize;
        if n != 1 {
            random_index = (rng::lcg_rand(g, 58) as usize) % n;
        }
        bullet_deal_damage_2(g, b, targets[random_index]);
    }
    splash_main::<M, true>(g, b, bb, w, wrow, bpos, b_owner, b_target, b_owner_unit);
}
fn splash_main<M: Mem, const IS_AIR_SPLASH: bool>(g: &mut GameState<'_, M>, b: BulletId, bb: Rect, w: WeaponTypeId, wrow: crate::tables::WeaponRow, bpos: Xy, b_owner: u8, b_target: UnitId, b_owner_unit: UnitId) {
    let damages_allies = !IS_AIR_SPLASH && wrow.hit_type != wt::hit_type_enemy_splash;
    let mut s = fs_open(g, bb, true);
    let mut target = fs_next(g, &mut s);
    while target != NIL {
        'body: {
            if target == b_owner_unit && w != weapon_types::Psionic_Storm {
                break 'body;
            }
            if !damages_allies && g.get(unit::owner, target) == b_owner && target != b_target {
                break 'body;
            }
            if !weapon_can_target_unit(g, w, target) {
                break 'body;
            }
            let distance = cm::unit_distance_to(g, target, bpos);
            if distance > wrow.outer_splash_radius {
                break 'body;
            }
            if w == weapon_types::Psionic_Storm {
                if g.get(unit::storm_timer, target) != 0 {
                    break 'body;
                }
                g.set(unit::storm_timer, target, 1);
            }
            if IS_AIR_SPLASH {
                if target == b_target {
                    break 'body;
                }
                if ty(g, target) == unit_types::Protoss_Interceptor {
                    break 'body;
                }
            }
            if !IS_AIR_SPLASH && distance <= wrow.inner_splash_radius {
                bullet_deal_damage(g, b, target, 1);
            } else if !cm::u_burrowed(g, target) {
                if distance <= wrow.medium_splash_radius {
                    bullet_deal_damage(g, b, target, 2);
                } else {
                    bullet_deal_damage(g, b, target, 4);
                }
            }
        }
        target = fs_next(g, &mut s);
    }
    fs_close(g, s);
}

/// bwgame.h:14086-14198 (113 lines). C++: `void bullet_hit(bullet_t* b)`
pub fn bullet_hit<M: Mem>(g: &mut GameState<'_, M>, b: BulletId) {
    let w = bweapon(g, b);
    let wrow = weapon_row(g, w);
    let b_target = g.get(bullet::bullet_target, b);
    let b_owner = g.get(bullet::owner, b);
    let b_owner_unit = g.get(bullet::bullet_owner_unit, b);
    let hit_flags = g.get(bullet::hit_flags, b);
    let b_target_pos = g.get_xy(bullet::bullet_target_pos, b);
    let bpos = upos(g, b);
    match wrow.hit_type {
        wt::hit_type_none => {}
        wt::hit_type_normal => {
            if b_target != NIL && hit_flags & 1 == 0 {
                let mut div = 1i32;
                if wrow.bullet_type == wt::bullet_type_bounce {
                    let bounces = 2 - g.get(bullet::remaining_bounces, b);
                    let mut i = 0;
                    while i < bounces {
                        div = div.wrapping_mul(3);
                        i += 1;
                    }
                }
                bullet_deal_damage(g, b, b_target, div);
            }
        }
        wt::hit_type_radial_splash | wt::hit_type_enemy_splash | wt::hit_type_nuclear_missile => {
            if w == weapon_types::Subterranean_Spines {
                let area = cm::square_at(g, bpos, wrow.outer_splash_radius);
                let mut s = fs_open(g, area, true);
                let mut target = fs_next(g, &mut s);
                while target != NIL {
                    'body: {
                        if target == b_owner_unit {
                            break 'body;
                        }
                        if g.get(unit::owner, target) == b_owner {
                            break 'body;
                        }
                        if !weapon_can_target_unit(g, w, target) {
                            break 'body;
                        }
                        if cm::unit_distance_to(g, target, bpos) > wrow.inner_splash_radius {
                            break 'body;
                        }
                        if b_owner_unit != NIL {
                            let first = crate::ids::unit_index(b_owner_unit as u32);
                            let second = crate::ids::unit_index(target as u32);
                            let mut found = false;
                            let mut r = 0u32;
                            while r < LURKER_RING && !found {
                                let len = g.get_at(game::recent_lurker_hit_len, 0u32, r) as u32;
                                let mut k = 0;
                                while k < len {
                                    let base = (r * LURKER_HITS + k) * 2;
                                    if g.get_at(game::recent_lurker_hits, 0u32, base) == first && g.get_at(game::recent_lurker_hits, 0u32, base + 1) == second {
                                        found = true;
                                        break;
                                    }
                                    k += 1;
                                }
                                r += 1;
                            }
                            if found {
                                break 'body;
                            }
                            let cur = g.get0(game::recent_lurker_hit_current_index);
                            let len = g.get_at(game::recent_lurker_hit_len, 0u32, cur) as u32;
                            if len != LURKER_HITS {
                                let base = (cur * LURKER_HITS + len) * 2;
                                g.set_at(game::recent_lurker_hits, 0u32, base, first);
                                g.set_at(game::recent_lurker_hits, 0u32, base + 1, second);
                                g.set_at(game::recent_lurker_hit_len, 0u32, cur, (len + 1) as u8);
                            }
                        }
                        bullet_deal_damage(g, b, target, 1);
                    }
                    target = fs_next(g, &mut s);
                }
                fs_close(g, s);
            } else {
                bullet_deal_splash_damage(g, b);
            }
        }
        wt::hit_type_lockdown => {
            if b_target != NIL && !cm::unit_dying(g, b_target) {
                st::lockdown_unit(g, b_target);
            }
        }
        wt::hit_type_parasite => {
            if b_target != NIL && !cm::unit_dying(g, b_target) {
                // play_sound(921): no state effect
                st::parasite_unit(g, b_target, b_owner as i32);
            }
        }
        wt::hit_type_broodlings => {
            if b_target != NIL && b_owner_unit != NIL && !cm::unit_dying(g, b_target) {
                st::spawn_broodlings(g, b_target, b_owner_unit);
            }
        }
        wt::hit_type_emp_shockwave => st::emp_shockwave(g, bpos, b_owner_unit),
        wt::hit_type_irradiate => {
            if b_target != NIL && !cm::unit_dying(g, b_target) {
                st::irradiate_unit(g, b_target, b_owner_unit, b_owner as i32);
            }
        }
        wt::hit_type_ensnare => st::ensnare(g, bpos, b_owner_unit),
        wt::hit_type_plague => st::plague(g, b_target_pos, b_owner_unit),
        wt::hit_type_stasis_field => {
            if b_target_pos != (Xy { x: 0, y: 0 }) {
                st::stasis_field(g, b_target_pos, b_owner_unit);
            }
        }
        wt::hit_type_dark_swarm => st::dark_swarm(g, b_target_pos, b_owner as i32),
        wt::hit_type_yamato_gun => {
            if b_target != NIL {
                bullet_deal_damage_2(g, b, b_target);
            }
        }
        wt::hit_type_restoration => {
            if b_target != NIL {
                st::restore_unit(g, b_target);
            }
        }
        wt::hit_type_optical_flare => {
            if b_target != NIL && !cm::unit_dying(g, b_target) {
                st::blind_unit(g, b_target, b_owner as i32);
            }
        }
        wt::hit_type_air_splash => splash::<M, true>(g, b),
        wt::hit_type_consume => {
            if b_target != NIL && b_owner_unit != NIL && !cm::unit_dying(g, b_target) {
                st::consume_unit(g, b_target, b_owner_unit);
            }
        }
        wt::hit_type_disruption_web => st::disruption_web(g, b_target_pos, b_owner as i32),
        wt::hit_type_corrosive_acid => {
            if b_target != NIL && hit_flags & 1 == 0 {
                bullet_deal_damage_2(g, b, b_target);
                if hit_flags & 2 == 0 {
                    st::add_acid_spore_2(g, bpos, b_owner as i32);
                }
            }
        }
        wt::hit_type_maelstrom => {
            if b_target_pos != (Xy { x: 0, y: 0 }) {
                st::maelstrom(g, b_target_pos, b_owner_unit);
            }
        }
        _ => bw_error(g, 14195), // error("unknown bullet hit type")
    }
}

/// bwgame.h:14200-14203 (4 lines). C++: `void bullet_kill(bullet_t* b)`
pub fn bullet_kill<M: Mem>(g: &mut GameState<'_, M>, b: BulletId) {
    g.set(bullet::bullet_state, b, wt_state_dying());
    let sp = usprite(g, b);
    // C++ would dereference a null sprite; a lane must not read slot NIL
    if sp != NIL {
        isc::sprite_run_anim(g, sp, iscript_anims::Death);
    }
}
#[inline(always)]
const fn wt_state_dying() -> i32 {
    enums::bullet_t::state_dying
}

/// bwgame.h:14205-14215 (11 lines). C++: `void bullet_move(bullet_t* b, execute_movement_struct& ems)`
pub fn bullet_move<M: Mem>(g: &mut GameState<'_, M>, b: BulletId, ems: &mut ExecuteMovement) {
    fm::update_unit_movement_values(g, b, ems);
    fm::finish_flingy_movement(g, b, ems);
    let pos0 = g.get_xy(flingy::position, b);
    let bounds = cm::map_bounds(g);
    if !cm::is_in_bounds_2(g, pos0, bounds) {
        g.set(bullet::remaining_time, b, 0);
    }
    let pos = cm::restrict_pos_to_map_bounds(g, g.get_xy(flingy::position, b));
    move_sprite(g, usprite(g, b), pos);
    if g.get_xy(flingy::position, b) != pos {
        g.set_xy(flingy::position, b, pos);
        let e = cm::to_xy_fp8(g, pos);
        g.set_xy(flingy::exact_position, b, e);
    }
}

/// bwgame.h:14217-14220 (4 lines). C++: `void set_bullet_move_target(bullet_t* b, xy target)`
pub fn set_bullet_move_target<M: Mem>(g: &mut GameState<'_, M>, b: BulletId, target: Xy) {
    fm::set_next_target_waypoint(g, b, target);
    fm::set_flingy_move_target(g, b, target, NIL);
}

/// bwgame.h:14222-14256 (35 lines). C++: `bool bullet_state_init(bullet_t* b, execute_movement_struct& ems)`
pub fn bullet_state_init<M: Mem>(g: &mut GameState<'_, M>, b: BulletId, ems: &mut ExecuteMovement) -> bool {
    use enums::bullet_t as bs;
    let os = g.get(flingy::order_signal, b);
    if os & 1 == 0 {
        return false;
    }
    g.set(flingy::order_signal, b, os & !1);
    let sp = usprite(g, b);
    let bt = weapon_row(g, bweapon(g, b)).bullet_type;
    match bt {
        wt::bullet_type_fly | wt::bullet_type_extend_to_max_range => {
            g.set(bullet::bullet_state, b, bs::state_move);
            isc::sprite_run_anim(g, sp, iscript_anims::GndAttkInit);
        }
        wt::bullet_type_appear_at_target_unit | wt::bullet_type_appear_at_target_pos | wt::bullet_type_appear_at_source_unit | wt::bullet_type_self_destruct => {
            bullet_kill(g, b);
        }
        wt::bullet_type_follow_target => {
            g.set(bullet::bullet_state, b, bs::state_follow);
            isc::sprite_run_anim(g, sp, iscript_anims::GndAttkInit);
        }
        wt::bullet_type_persist_at_target_pos => {
            g.set(bullet::bullet_state, b, bs::state_damage_over_time);
            isc::sprite_run_anim(g, sp, iscript_anims::SpecialState2);
        }
        wt::bullet_type_bounce => {
            g.set(bullet::bullet_state, b, bs::state_bounce);
            isc::sprite_run_anim(g, sp, iscript_anims::GndAttkInit);
        }
        wt::bullet_type_attack_target_pos => {
            g.set(bullet::bullet_state, b, bs::state_hit_near_target);
            isc::sprite_run_anim(g, sp, iscript_anims::GndAttkInit);
        }
        _ => {
            bw_error(g, 14253); // error("unknown bullet type")
        }
    }
    true
}

/// bwgame.h:14258-14264 (7 lines). C++: `bool bullet_state_dying(bullet_t* b, execute_movement_struct& ems)`
pub fn bullet_state_dying<M: Mem>(g: &mut GameState<'_, M>, b: BulletId, ems: &mut ExecuteMovement) -> bool {
    if usprite(g, b) != NIL {
        return false;
    }
    let n = g.get0(game::active_bullets_size);
    g.set0(game::active_bullets_size, n.wrapping_sub(1));
    g.list_remove(list(game::active_bullets, 0), thingy::link, b);
    g.list_insert_second(list(game::free_bullets, 0), thingy::link, b);
    false
}

/// bwgame.h:14266-14272 (7 lines). C++: `bool bullet_state_move(bullet_t* b, execute_movement_struct& ems)`
pub fn bullet_state_move<M: Mem>(g: &mut GameState<'_, M>, b: BulletId, ems: &mut ExecuteMovement) -> bool {
    bullet_move(g, b, ems);
    // `remaining_time-- == 0 || position == move_target.pos`: the decrement always happens
    let rt = g.get(bullet::remaining_time, b);
    g.set(bullet::remaining_time, b, rt.wrapping_sub(1));
    if rt == 0 || g.get_xy(flingy::position, b) == g.get_xy(flingy::move_target_pos, b) {
        bullet_kill(g, b);
    }
    false
}

/// bwgame.h:14274-14284 (11 lines). C++: `bool bullet_state_follow(bullet_t* b, execute_movement_struct& ems)`
pub fn bullet_state_follow<M: Mem>(g: &mut GameState<'_, M>, b: BulletId, ems: &mut ExecuteMovement) -> bool {
    use enums::bullet_t as bs;
    let target = g.get(bullet::bullet_target, b);
    if target != NIL {
        if g.get(bullet::hit_flags, b) & 1 == 0 {
            set_bullet_move_target(g, b, upos(g, target));
        } else {
            g.set(bullet::bullet_state, b, bs::state_move);
        }
    } else {
        g.set(bullet::bullet_state, b, bs::state_move);
        g.set(bullet::bullet_target, b, NIL);
    }
    bullet_state_move(g, b, ems)
}

/// bwgame.h:14286-14298 (13 lines). C++: `bool bullet_state_hit_near_target(bullet_t* b, execute_movement_struct& ems)`
pub fn bullet_state_hit_near_target<M: Mem>(g: &mut GameState<'_, M>, b: BulletId, ems: &mut ExecuteMovement) -> bool {
    use enums::bullet_t as bs;
    let target = g.get(bullet::bullet_target, b);
    if target != NIL {
        if g.get(bullet::hit_flags, b) & 1 == 0 {
            let idx = (g.get(bullet::hit_near_target_position_index, b) as usize).min(13);
            let o = crate::consts::HIT_NEAR_TARGET_POSITIONS[idx];
            let pos = cm::restrict_pos_to_map_bounds(g, xadd(upos(g, target), Xy { x: o[0], y: o[1] }));
            fm::set_flingy_move_target(g, b, pos, NIL);
            let mt = g.get_xy(flingy::move_target_pos, b);
            fm::set_next_target_waypoint(g, b, mt);
        } else {
            g.set(bullet::bullet_state, b, bs::state_move);
        }
    } else {
        g.set(bullet::bullet_state, b, bs::state_move);
        g.set(bullet::bullet_target, b, NIL);
    }
    bullet_state_move(g, b, ems)
}

/// bwgame.h:14300-14329 (30 lines). C++: `bool bullet_state_bounce(bullet_t* b, execute_movement_struct& ems)`
pub fn bullet_state_bounce<M: Mem>(g: &mut GameState<'_, M>, b: BulletId, ems: &mut ExecuteMovement) -> bool {
    let target = g.get(bullet::bullet_target, b);
    if target != NIL && g.get(bullet::hit_flags, b) & 1 == 0 {
        fm::set_flingy_move_target(g, b, upos(g, target), NIL);
        let mt = g.get_xy(flingy::move_target_pos, b);
        fm::set_next_target_waypoint(g, b, mt);
    }
    bullet_move(g, b, ems);
    if cm::unit_is_at_move_target(g, b) {
        let rb = g.get(bullet::remaining_bounces, b).wrapping_sub(1);
        g.set(bullet::remaining_bounces, b, rb);
        let mut new_target = NIL;
        if rb != 0 {
            let owner_unit = g.get(bullet::bullet_owner_unit, b);
            if owner_unit != NIL {
                let area = cm::square_at(g, upos(g, b), 96);
                let prev = g.get(bullet::prev_bounce_unit, b);
                let mut s = fs_open(g, area, false);
                let mut n = fs_next(g, &mut s);
                while n != NIL {
                    let ok = oc::unit_can_attack_target(g, owner_unit, n) && cr::unit_target_is_enemy(g, owner_unit, n) && !(n == target || n == prev);
                    if ok {
                        new_target = n;
                        break;
                    }
                    n = fs_next(g, &mut s);
                }
                fs_close(g, s);
            }
            g.set(bullet::prev_bounce_unit, b, target);
        }
        if new_target != NIL {
            isc::sprite_run_anim(g, usprite(g, b), iscript_anims::SpecialState1);
            g.set(bullet::bullet_target, b, new_target);
        } else {
            bullet_kill(g, b);
        }
    }
    false
}

/// bwgame.h:14331-14338 (8 lines). C++: `bool bullet_state_damage_over_time(bullet_t* b, execute_movement_struct& ems)`
pub fn bullet_state_damage_over_time<M: Mem>(g: &mut GameState<'_, M>, b: BulletId, ems: &mut ExecuteMovement) -> bool {
    let rt = g.get(bullet::remaining_time, b);
    g.set(bullet::remaining_time, b, rt.wrapping_sub(1));
    if rt == 0 {
        bullet_kill(g, b);
    } else if g.get(bullet::remaining_time, b) % 7 == 0 {
        bullet_hit(g, b);
    }
    false
}

/// bwgame.h:14340-14370 (31 lines). C++: `void bullet_execute(bullet_t* b)`
pub fn bullet_execute<M: Mem>(g: &mut GameState<'_, M>, b: BulletId) {
    use enums::bullet_t as bs;
    let mut ems = ExecuteMovement::default();
    loop {
        let cont = match g.get(bullet::bullet_state, b) {
            bs::state_init => bullet_state_init(g, b, &mut ems),
            bs::state_move => bullet_state_move(g, b, &mut ems),
            bs::state_follow => bullet_state_follow(g, b, &mut ems),
            bs::state_bounce => bullet_state_bounce(g, b, &mut ems),
            bs::state_damage_over_time => bullet_state_damage_over_time(g, b, &mut ems),
            bs::state_dying => bullet_state_dying(g, b, &mut ems),
            bs::state_hit_near_target => bullet_state_hit_near_target(g, b, &mut ems),
            _ => {
                bw_error(g, 14364); // error("unknown bullet state")
                false
            }
        };
        if !cont || g.failed() {
            break;
        }
    }
}

/// bwgame.h:14372-14378 (7 lines). C++: `bool unit_is_under_dark_swarm(const unit_t* u) const`
pub fn unit_is_under_dark_swarm<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    if cm::ut_building(g, ty(g, u)) {
        return false;
    }
    if g.get_at(player::completed_unit_counts, 11u32, unit_types::Spell_Dark_Swarm as u32) == 0 {
        return false;
    }
    let area = cm::unit_sprite_inner_bounding_box(g, u);
    uf::find_unit(g, area, |g2: &GameState<'_, M>, n: UnitId| ty(g2, n) == unit_types::Spell_Dark_Swarm) != NIL
}

/// bwgame.h:14380-14385 (6 lines). C++: `fp8 unit_dodge_chance(const unit_t* u) const`
pub fn unit_dodge_chance<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Fp8 {
    if cm::u_flying(g, u) {
        return 0;
    }
    if unit_is_under_dark_swarm(g, u) {
        return 255;
    }
    let ti = vf::tile_index(g, upos(g, u));
    if g.get_at(map::tile_flags, 0u32, ti) as u32 & enums::tile_t::flag_provides_cover != 0 {
        return 119;
    }
    0
}

/// bwgame.h:14387-14395 (9 lines). C++: `fp8 unit_target_miss_chance(const unit_t* u, const unit_t* target) const`
pub fn unit_target_miss_chance<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> Fp8 {
    let mut r = unit_dodge_chance(g, target);
    if !cm::u_flying(g, u) && !cm::u_flying(g, target) {
        if vf::get_ground_height_at(g, upos(g, target)) > vf::get_ground_height_at(g, upos(g, u)) {
            if r < 119 {
                r = 119;
            }
        }
    }
    r
}

/// bwgame.h:14397-14492 (96 lines). C++: `bool initialize_bullet(bullet_t* b, const weapon_type_t* weapon_type, unit_t* source_unit, xy pos, int owner, direction_t heading)`
pub fn initialize_bullet<M: Mem>(g: &mut GameState<'_, M>, b: BulletId, weapon_type: WeaponTypeId, source_unit: UnitId, pos: Xy, owner: i32, heading: Dir) -> bool {
    let wrow = weapon_row(g, weapon_type);
    if wrow.flingy as u32 >= enums::flingy_types::None as u32 {
        bw_error(g, 14399); // error("attempt to create bullet with null flingy")
        return false;
    }
    if !fm::initialize_flingy(g, b, wrow.flingy as FlingyTypeId, pos, owner, heading) {
        return false;
    }
    cm::u_set_movement_flag(g, b, 8);
    g.set(bullet::bullet_state, b, 0);
    g.set(bullet::bullet_target, b, NIL);
    g.set(flingy::order_signal, b, 0);
    g.set(bullet::weapon_type, b, weapon_type);
    g.set(bullet::remaining_time, b, wrow.lifetime);
    g.set(bullet::hit_flags, b, 0);
    g.set(bullet::remaining_bounces, b, 0);
    g.set(bullet::owner, b, owner as u8);

    if wrow.bullet_heading_offset != 0 {
        let clockwise = if source_unit == g.get0(game::prev_bullet_source_unit) {
            !g.get0(game::prev_bullet_heading_offset_clockwise)
        } else {
            rng::lcg_rand(g, 0) & 1 != 0
        };
        let mut heading_offset = wrow.bullet_heading_offset as u8;
        if !clockwise {
            heading_offset = heading_offset.wrapping_neg();
        }
        let nvd = g.get(flingy::next_velocity_direction, b).wrapping_add(heading_offset);
        g.set(flingy::next_velocity_direction, b, nvd);
        g.set(flingy::heading, b, nvd);
        g.set0(game::prev_bullet_source_unit, source_unit);
        g.set0(game::prev_bullet_heading_offset_clockwise, clockwise);
    }

    let mut bullet_owner_unit = source_unit;
    if cm::ut_turret(g, ty(g, source_unit)) {
        bullet_owner_unit = g.get(unit::subunit, source_unit);
    }
    if ty(g, source_unit) == unit_types::Protoss_Scarab {
        bullet_owner_unit = g.get(unit_union::fighter_parent, source_unit);
    }
    g.set(bullet::bullet_owner_unit, b, bullet_owner_unit);

    if cm::u_hallucination(g, source_unit) {
        let f = g.get(bullet::hit_flags, b);
        g.set(bullet::hit_flags, b, f | 2);
    }
    g.set(bullet::prev_bounce_unit, b, NIL);

    let target_unit = order_target_unit(g, source_unit);
    let mut target_pos;
    let bsp = usprite(g, b);
    if target_unit != NIL {
        let el = g.get(sprite::elevation_level, usprite(g, target_unit));
        g.set(sprite::elevation_level, bsp, el + 1);
        g.set(bullet::bullet_target, b, target_unit);
        target_pos = upos(g, target_unit);
    } else {
        let el = g.get(sprite::elevation_level, usprite(g, source_unit));
        g.set(sprite::elevation_level, bsp, el + 1);
        g.set(bullet::bullet_target, b, NIL);
        target_pos = g.get_xy(unit::order_target_pos, source_unit);
    }
    match wrow.bullet_type {
        wt::bullet_type_fly | wt::bullet_type_follow_target | wt::bullet_type_bounce => {
            if wrow.bullet_type == wt::bullet_type_bounce {
                g.set(bullet::remaining_bounces, b, 3);
            }
            if target_unit != NIL && bullet_owner_unit != NIL && {
                let r = rng::lcg_rand(g, 1) & 0xff;
                r <= unit_target_miss_chance(g, bullet_owner_unit, target_unit)
            } {
                let f = g.get(bullet::hit_flags, b);
                g.set(bullet::hit_flags, b, f | 1);
                let d = cm::direction_xy_2(g, heading, 30);
                target_pos = xsub(target_pos, cm::to_xy(g, d));
            }
            fm::set_flingy_move_target(g, b, target_pos, NIL);
        }
        wt::bullet_type_appear_at_target_unit | wt::bullet_type_appear_at_target_pos => {
            if target_unit != NIL && bullet_owner_unit != NIL && {
                let r = rng::lcg_rand(g, 1) & 0xff;
                r <= unit_target_miss_chance(g, bullet_owner_unit, target_unit)
            } {
                let f = g.get(bullet::hit_flags, b);
                g.set(bullet::hit_flags, b, f | 1);
                let d = cm::direction_xy_2(g, g.get(flingy::heading, b), 30);
                let p = xsub(spos(g, bsp), cm::to_xy(g, d));
                let e = cm::to_xy_fp8(g, p);
                g.set_xy(flingy::exact_position, b, e);
                g.set_xy(flingy::position, b, p);
                move_sprite(g, bsp, p);
            }
        }
        wt::bullet_type_persist_at_target_pos => {
            let e = cm::to_xy_fp8(g, target_pos);
            g.set_xy(flingy::exact_position, b, e);
            g.set_xy(flingy::position, b, target_pos);
            move_sprite(g, bsp, target_pos);
        }
        wt::bullet_type_appear_at_source_unit => {}
        wt::bullet_type_self_destruct => {
            if bullet_owner_unit != NIL {
                cm::u_set_status_flag(g, bullet_owner_unit, ut_::status_flag_lifetime_expired);
                let f = g.get(unit::user_action_flags, bullet_owner_unit);
                g.set(unit::user_action_flags, bullet_owner_unit, f | 4);
                cm::kill_unit(g, bullet_owner_unit);
            }
        }
        wt::bullet_type_attack_target_pos => {
            let idx = g.get(unit::next_hit_near_target_position_index, source_unit);
            g.set(bullet::hit_near_target_position_index, b, idx as u32);
            if idx == 13 {
                g.set(unit::next_hit_near_target_position_index, source_unit, 0);
            } else {
                g.set(unit::next_hit_near_target_position_index, source_unit, idx + 1);
            }
            let o = crate::consts::HIT_NEAR_TARGET_POSITIONS[(idx as usize).min(13)];
            fm::set_flingy_move_target(g, b, xadd(target_pos, Xy { x: o[0], y: o[1] }), NIL);
        }
        wt::bullet_type_extend_to_max_range => {
            let d = cm::direction_xy_2(g, g.get(flingy::heading, b), wrow.max_range.wrapping_add(20));
            target_pos = xadd(upos(g, source_unit), cm::to_xy(g, d));
            fm::set_flingy_move_target(g, b, target_pos, NIL);
        }
        _ => {
            bw_error(g, 14487); // error("unknown bullet_type")
            return false;
        }
    }
    g.set_xy(bullet::bullet_target_pos, b, target_pos);
    true
}

/// bwgame.h:14494-14506 (13 lines). C++: `bullet_t* create_bullet(const weapon_type_t* weapon_type, unit_t* source_unit, xy pos, int owner, direction_t heading)`
pub fn create_bullet<M: Mem>(g: &mut GameState<'_, M>, weapon_type: WeaponTypeId, source_unit: UnitId, pos: Xy, owner: i32, heading: Dir) -> BulletId {
    if weapon_type == weapon_types::Halo_Rockets && g.get0(game::active_bullets_size) >= 80 {
        return NIL;
    }
    if cm::u_cannot_attack(g, source_unit) && !st::is_spell(g, weapon_type) {
        return NIL;
    }
    // bullets: our cap (100) is BW's own cap, so an empty free list is the legal `nullptr`, not CapExceeded
    let fl = list(game::free_bullets, 0);
    let b = g.list_front(fl);
    if b == NIL {
        return NIL;
    }
    if !initialize_bullet(g, b, weapon_type, source_unit, pos, owner, heading) {
        return NIL;
    }
    g.list_pop_front(fl, thingy::link);
    let n = g.get0(game::active_bullets_size);
    g.set0(game::active_bullets_size, n + 1);
    g.list_insert_second(list(game::active_bullets, 0), thingy::link, b);
    b
}

/// bwgame.h:14508-14517 (10 lines). C++: `xy get_bullet_appear_at_target_pos(const unit_t* u, const unit_t* target) const`
pub fn get_bullet_appear_at_target_pos<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> Xy {
    // NOTE: OpenBW uses `u->order_target.unit`, not the `target` argument, for the bounding box
    let target_bb = cm::unit_sprite_inner_bounding_box(g, order_target_unit(g, u));
    let margin_w = (target_bb.to.x.wrapping_sub(target_bb.from.x)) / 4;
    let margin_h = (target_bb.to.y.wrapping_sub(target_bb.from.y)) / 4;
    let bb = Rect {
        from: Xy { x: target_bb.from.x.wrapping_add(margin_w), y: target_bb.from.y.wrapping_add(margin_h) },
        to: Xy { x: target_bb.to.x.wrapping_sub(margin_w), y: target_bb.to.y.wrapping_sub(margin_h) },
    };
    let mut a = Xy { x: bb.from.x.wrapping_add(bb.to.x.wrapping_sub(bb.from.x) / 2), y: bb.from.y.wrapping_add(bb.to.y.wrapping_sub(bb.from.y) / 2) };
    let mut b = upos(g, u);
    if fm::get_unique_sided_positions_within_bounds(g, &mut a, &mut b, bb) {
        b
    } else {
        a
    }
}

/// bwgame.h:14519-14534 (16 lines). C++: `void fire_weapon(unit_t* u, const weapon_type_t* weapon_type, int forward_offset = -1)`
pub fn fire_weapon<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, weapon_type: WeaponTypeId, forward_offset: i32) {
    let wrow = weapon_row(g, weapon_type);
    if wrow.flingy as u32 >= enums::flingy_types::None as u32 {
        return;
    }
    let pos;
    if wrow.bullet_type == wt::bullet_type_appear_at_target_unit {
        let t = order_target_unit(g, u);
        if t == NIL {
            return;
        }
        pos = get_bullet_appear_at_target_pos(g, u, t);
    } else if wrow.bullet_type == wt::bullet_type_appear_at_target_pos {
        pos = g.get_xy(unit::order_target_pos, u);
    } else {
        let len = if forward_offset == -1 { wrow.forward_offset } else { forward_offset };
        let d = cm::direction_xy_2(g, g.get(flingy::heading, u), len);
        let mut p = xadd(upos(g, u), cm::to_xy(g, d));
        p.y = p.y.wrapping_sub(wrow.upward_offset);
        pos = p;
    }
    let owner = g.get(unit::owner, u) as i32;
    let heading = g.get(flingy::heading, u);
    create_bullet(g, weapon_type, u, pos, owner, heading);
}
