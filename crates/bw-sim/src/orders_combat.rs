//! Order dispatcher and attack/guard/move/patrol/siege/transport/carrier/reaver/spider-mine orders, order queue.
//!
//! Wave-2 group: W2-A orders: combat, movement orders, collision. Every `pub fn` below mirrors one OpenBW function of the same name;
//! the doc comment gives its source lines.
//!
//! Conventions used throughout (see also collision_repulse.rs):
//! * C++ `nullptr` unit = `NIL`; null `order_type_t*`/`weapon_type_t*`/`unit_type_t*` = the enum's `None` id.
//! * `direction_t` is the raw wrapping byte (`Dir`); signed tests go through `as i8`. `fp8::extend(a - b).abs()` of two
//!   directions is `(a.wrapping_sub(b) as i8 as i32).abs()`, compared against fp8 *raw* constants (`32_fp8` is raw 32).
//! * fp8 values are raw i32; `fp8 * int`, `fp8 / int` act on the raw value (wrapping mul, truncating div).
//! * `make_thingy_setter(iscript_unit, x)` is `g.sc.iscript_unit = x` with the old value restored on every exit of the
//!   C++ scope.
//! * C++ `error(...)` is `g.fail(..)` followed by an early return.

#![allow(unused_variables, unused_mut, unused_imports, clippy::too_many_arguments, clippy::needless_return)]
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::types::*;

use crate::actions as act;
use crate::collision_repulse::{fpos, fs_close, fs_next, fs_open, spos, uis, unit_target_is_enemy, utype};
use crate::common::*;
use crate::enums::{self, iscript_anims, orders, race_t, tech_types, unit_t, unit_types, upgrade_types, weapon_types};
use crate::flingy_movement as fm;
use crate::iscript as isc;
use crate::orders_build_production as obp;
use crate::orders_worker as ow;
use crate::pathfinding as pf;
use crate::rng::*;
use crate::spells_tech as st;
use crate::sprites_images as si;
use crate::tables::{OrderRow, WeaponRow};
use crate::unit_finder as uf;
use crate::unit_lifecycle as ul;
use crate::vision_fog_creep as vf;
use crate::weapons_bullets_damage as wbd;

// ------------------------------------------------------------------------------------------------------------
// local helpers (no C++ counterpart: they spell `u->order_target`, `get_weapon_type(id)`, `order_target_t{...}`)
// ------------------------------------------------------------------------------------------------------------

#[inline(always)]
fn wrow<'a, M: Mem>(g: &'a GameState<'_, M>, w: WeaponTypeId) -> WeaponRow {
    debug_assert!((w as usize) < g.t.weapons.len());
    unsafe { g.t.weapons.get_unchecked(w as usize) }
}
#[inline(always)]
fn orow<'a, M: Mem>(g: &'a GameState<'_, M>, o: OrderTypeId) -> OrderRow {
    debug_assert!((o as usize) < g.t.orders.len());
    unsafe { g.t.orders.get_unchecked(o as usize) }
}
/// `order_target_t{}`
#[inline(always)]
fn ot_empty() -> OrderTarget {
    OrderTarget { pos: Xy { x: 0, y: 0 }, unit: NIL, unit_type: unit_types::None }
}
/// `order_target_t(xy)`
#[inline(always)]
fn ot_pos(pos: Xy) -> OrderTarget {
    OrderTarget { pos, unit: NIL, unit_type: unit_types::None }
}
/// `order_target_t(xy, unit_t*)`
#[inline(always)]
fn ot_pu(pos: Xy, unit: UnitId) -> OrderTarget {
    OrderTarget { pos, unit, unit_type: unit_types::None }
}
/// `order_target_t(unit_t*)` (position stays {0, 0})
#[inline(always)]
fn ot_unit(unit: UnitId) -> OrderTarget {
    OrderTarget { pos: Xy { x: 0, y: 0 }, unit, unit_type: unit_types::None }
}
#[inline(always)]
fn tgt<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitId {
    g.get(unit::order_target_unit, u)
}
#[inline(always)]
fn tpos<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Xy {
    g.get_xy(unit::order_target_pos, u)
}
#[inline(always)]
fn set_tgt<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, t: UnitId) {
    g.set(unit::order_target_unit, u, t);
}
#[inline(always)]
fn set_tpos<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, p: Xy) {
    g.set_xy(unit::order_target_pos, u, p);
}
#[inline(always)]
fn move_target<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Xy {
    g.get_xy(flingy::move_target_pos, u)
}
#[inline(always)]
fn ostate<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> i32 {
    g.get(unit::order_state, u)
}
#[inline(always)]
fn set_ostate<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, v: i32) {
    g.set(unit::order_state, u, v);
}
#[inline(always)]
fn otype<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> OrderTypeId {
    g.get(unit::order_type, u)
}
#[inline(always)]
fn queue_empty<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    g.list_empty(oq(u))
}
#[inline(always)]
fn oq(u: UnitId) -> List {
    list(unit::order_queue, u as u32)
}
#[inline(always)]
fn xsub(a: Xy, b: Xy) -> Xy {
    Xy { x: a.x.wrapping_sub(b.x), y: a.y.wrapping_sub(b.y) }
}
#[inline(always)]
fn xadd(a: Xy, b: Xy) -> Xy {
    Xy { x: a.x.wrapping_add(b.x), y: a.y.wrapping_add(b.y) }
}
/// `fp8::extend(a - b).abs()` for direction_t a, b (an int8 difference as an integer).
#[inline(always)]
fn dir_err(a: Dir, b: Dir) -> i32 {
    (a.wrapping_sub(b) as i8 as i32).abs()
}
/// `xy_length(to_xy_fp8(pos) - exact_position).integer_part()` (used by several orders).
fn dist_to_exact<M: Mem>(g: &GameState<'_, M>, u: UnitId, pos: Xy) -> i32 {
    let p = to_xy_fp8(g, pos);
    let e = g.get_xy(flingy::exact_position, u);
    xy_length_2(g, xsub(p, e)) >> 8
}
/// `rect{pos - xy(r, r), pos + xy(r, r)}`
#[inline(always)]
fn rect_around(pos: Xy, r: i32) -> Rect {
    Rect { from: Xy { x: pos.x.wrapping_sub(r), y: pos.y.wrapping_sub(r) }, to: Xy { x: pos.x.wrapping_add(r), y: pos.y.wrapping_add(r) } }
}
/// `u->subunit`-style loaded-unit slot: `get_unit(loaded_units[i])`.
#[inline(always)]
fn loaded_at<M: Mem>(g: &GameState<'_, M>, u: UnitId, i: u32) -> UnitId {
    get_unit_2(g, g.get_at(unit::loaded_units, u, i) as u32)
}
/// `make_thingy_setter(iscript_unit, x)`: returns the previous value to hand back to `iscript_unit_restore`.
#[inline(always)]
fn iscript_unit_set<M: Mem>(g: &mut GameState<'_, M>, x: UnitId) -> UnitId {
    let prev = g.sc.iscript_unit;
    g.sc.iscript_unit = x;
    prev
}
#[inline(always)]
fn iscript_unit_restore<M: Mem>(g: &mut GameState<'_, M>, prev: UnitId) {
    g.sc.iscript_unit = prev;
}
/// The fighter list of a carrier/reaver (`carrier.inside_units`; `reaver` is the same union member).
#[inline(always)]
fn inside_units(u: UnitId) -> List {
    list(unit_union::carrier_inside_units, u as u32)
}
#[inline(always)]
fn outside_units(u: UnitId) -> List {
    list(unit_union::carrier_outside_units, u as u32)
}

// ------------------------------------------------------------------------------------------------------------

/// bwgame.h:1538-1553 (16 lines). C++: `bool unit_can_attack_target(const unit_t* u, const unit_t* target) const`
pub fn unit_can_attack_target<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> bool {
    if target == NIL {
        return false;
    }
    if unit_is_disabled(g, u) {
        return false;
    }
    if u_invincible(g, target) {
        return false;
    }
    if us_hidden(g, target) {
        return false;
    }
    if vf::unit_target_is_undetected(g, u, target) {
        return false;
    }
    let ut = utype(g, u);
    if unit_is_carrier(g, ut) {
        return true;
    }
    if unit_is_reaver(g, ut) {
        if u_flying(g, target) {
            return false;
        }
        return pf::is_reachable(g, spos(g, u), spos(g, target));
    }
    if unit_is_queen(g, ut) {
        return st::unit_can_be_infested(g, target);
    }
    unit_target_weapon(g, u, target) != weapon_types::None
}

/// bwgame.h:1555-1565 (11 lines). C++: `bool unit_autoattack(unit_t* u)`
pub fn unit_autoattack<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> bool {
    let at = g.get(unit::auto_target_unit, u);
    if at == NIL {
        return false;
    }
    if unit_target_is_enemy(g, u, at) && unit_can_attack_target(g, u, at) {
        auto_attack_target(g, u, at);
        u_set_status_flag(g, u, unit_t::status_flag_8);
        true
    } else {
        g.set(unit::auto_target_unit, u, NIL);
        false
    }
}

/// bwgame.h:1702-1727 (26 lines). C++: `int weapon_max_range(const unit_t* u, const weapon_type_t* w) const`
pub fn weapon_max_range<M: Mem>(g: &GameState<'_, M>, u: UnitId, w: WeaponTypeId) -> i32 {
    let owner = g.get(unit::owner, u) as i32;
    // range_upgrade_bonus lambda
    let bonus = match utype(g, u) {
        unit_types::Terran_Marine => {
            if player_has_upgrade(g, owner, upgrade_types::U_238_Shells) { 32 } else { 0 }
        }
        unit_types::Zerg_Hydralisk => {
            if player_has_upgrade(g, owner, upgrade_types::Grooved_Spines) { 32 } else { 0 }
        }
        unit_types::Protoss_Dragoon => {
            if player_has_upgrade(g, owner, upgrade_types::Singularity_Charge) { 64 } else { 0 }
        }
        unit_types::Hero_Fenix_Dragoon => 64,
        unit_types::Terran_Goliath | unit_types::Terran_Goliath_Turret => {
            if w == weapon_types::Hellfire_Missile_Pack && player_has_upgrade(g, owner, upgrade_types::Charon_Boosters) { 96 } else { 0 }
        }
        unit_types::Hero_Alan_Schezar | unit_types::Hero_Alan_Schezar_Turret => {
            if w == weapon_types::Hellfire_Missile_Pack_Alan_Schezar { 96 } else { 0 }
        }
        _ => 0,
    };
    let mut r = wrow(g, w).max_range;
    if u_in_bunker(g, u) {
        r = r.wrapping_add(64);
    }
    r.wrapping_add(bonus)
}

/// bwgame.h:1729-1735 (7 lines). C++: `int unit_target_movement_range(const flingy_t* u, const flingy_t* target) const`
pub fn unit_target_movement_range<M: Mem>(g: &GameState<'_, M>, u: FlingyId, target: FlingyId) -> i32 {
    if !u_movement_flag(g, u, 2) {
        return 0;
    }
    if u_movement_flag(g, target, 2) {
        let a: Dir = g.get(flingy::next_velocity_direction, target);
        let b: Dir = g.get(flingy::next_velocity_direction, u);
        if dir_err(a, b) <= 32 {
            return 0;
        }
    }
    // fp8::integer_part() = arithmetic >> 8
    fm::unit_halt_distance(g, u) >> 8
}

/// bwgame.h:1737-1748 (12 lines). C++: `bool unit_target_in_weapon_movement_range(const unit_t* u, const unit_t* target) const`
pub fn unit_target_in_weapon_movement_range<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> bool {
    let mut target = target;
    if target == NIL {
        target = tgt(g, u);
    }
    if target == NIL {
        return true;
    }
    if !vf::unit_can_see_target(g, u, target) {
        return false;
    }
    let w = unit_target_weapon(g, u, target);
    if w == weapon_types::None {
        return false;
    }
    let d = units_distance(g, unit_main_unit(g, u), target);
    let min_range = wrow(g, w).min_range;
    if min_range != 0 && d <= min_range {
        return false;
    }
    let mut max_range = weapon_max_range(g, u, w);
    max_range = max_range.wrapping_add(unit_target_movement_range(g, u, target));
    d <= max_range
}

/// bwgame.h:1750-1758 (9 lines). C++: `bool unit_target_out_of_max_range(const unit_t* u, const unit_t* target) const`
pub fn unit_target_out_of_max_range<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> bool {
    if !vf::unit_can_see_target(g, u, target) {
        return true;
    }
    let w = unit_target_weapon(g, u, target);
    if w == weapon_types::None {
        return false;
    }
    let d = units_distance(g, u, target);
    let mut max_range = weapon_max_range(g, u, w);
    max_range = max_range.wrapping_add(unit_target_movement_range(g, u, target));
    d > max_range
}

/// bwgame.h:1760-1765 (6 lines). C++: `unit_t* unit_first_loaded_unit(const unit_t* u) const`
pub fn unit_first_loaded_unit<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitId {
    let mut i = 0;
    while i < 8 {
        let nu = loaded_at(g, u, i);
        if nu != NIL {
            return nu;
        }
        i += 1;
    }
    NIL
}

/// bwgame.h:1767-1772 (6 lines). C++: `race_t unit_race(unit_type_autocast ut) const`
pub fn unit_race<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> i32 {
    let gf = unit_row(g, ut).group_flags as u32;
    if gf & enums::group_flags::Zerg != 0 {
        return race_t::zerg;
    }
    if gf & enums::group_flags::Terran != 0 {
        return race_t::terran;
    }
    if gf & enums::group_flags::Protoss != 0 {
        return race_t::protoss;
    }
    race_t::none
}

/// bwgame.h:1774-1779 (6 lines). C++: `bool unit_provides_space(const unit_t* u) const`
pub fn unit_provides_space<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    if unit_row(g, utype(g, u)).space_provided == 0 {
        return false;
    }
    let owner = g.get(unit::owner, u) as i32;
    if uis(g, u, unit_types::Zerg_Overlord) && !player_has_upgrade(g, owner, upgrade_types::Ventral_Sacs) {
        return false;
    }
    if u_hallucination(g, u) {
        return false;
    }
    true
}

/// bwgame.h:1781-1787 (7 lines). C++: `size_t unit_space_left(const unit_t* u) const`
pub fn unit_space_left<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> u32 {
    let mut r = unit_row(g, utype(g, u)).space_provided as u32;
    let mut i = 0;
    while i < 8 {
        let nu = loaded_at(g, u, i);
        if nu != NIL {
            r = r.wrapping_sub(unit_row(g, utype(g, nu)).space_required as u32);
        }
        i += 1;
    }
    r
}

/// bwgame.h:1789-1799 (11 lines). C++: `bool unit_can_load_target(const unit_t* u, const unit_t* target) const`
pub fn unit_can_load_target<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> bool {
    if !u_completed(g, u) {
        return false;
    }
    if unit_is_disabled(g, u) {
        return false;
    }
    if u_burrowed(g, target) {
        return false;
    }
    if g.get(unit::owner, u) != g.get(unit::owner, target) {
        return false;
    }
    if ut_building(g, utype(g, u)) {
        if unit_race(g, utype(g, target)) != race_t::terran {
            return false;
        }
        if unit_row(g, utype(g, target)).space_required > 1 {
            return false;
        }
    }
    unit_space_left(g, u) >= unit_row(g, utype(g, target)).space_required as u32
}

/// bwgame.h:1801-1804 (4 lines). C++: `size_t unit_interceptor_count(const unit_t* u) const`
pub fn unit_interceptor_count<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> u32 {
    if !unit_is_carrier(g, utype(g, u)) {
        return 0;
    }
    g.get(unit_union::carrier_inside_count, u).wrapping_add(g.get(unit_union::carrier_outside_count, u))
}
/// bwgame.h:1805-1808 (4 lines). C++: `size_t unit_scarab_count(const unit_t* u) const`
pub fn unit_scarab_count<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> u32 {
    if !unit_is_reaver(g, utype(g, u)) {
        return 0;
    }
    // reaver and carrier are the same union member
    g.get(unit_union::carrier_inside_count, u)
}

/// bwgame.h:1810-1814 (5 lines). C++: `size_t unit_max_interceptor_count(const unit_t* u) const`
pub fn unit_max_interceptor_count<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> u32 {
    if !unit_is_carrier(g, utype(g, u)) {
        return 0;
    }
    if ut_hero(g, utype(g, u)) {
        return 8;
    }
    if player_has_upgrade(g, g.get(unit::owner, u) as i32, upgrade_types::Carrier_Capacity) { 8 } else { 4 }
}
/// bwgame.h:1815-1819 (5 lines). C++: `size_t unit_max_scarab_count(const unit_t* u) const`
pub fn unit_max_scarab_count<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> u32 {
    if !unit_is_reaver(g, utype(g, u)) {
        return 0;
    }
    if ut_hero(g, utype(g, u)) {
        return 10;
    }
    if player_has_upgrade(g, g.get(unit::owner, u) as i32, upgrade_types::Reaver_Capacity) { 10 } else { 5 }
}

/// bwgame.h:1821-1827 (7 lines). C++: `size_t unit_queued_fighter_units(const unit_t* u) const`
pub fn unit_queued_fighter_units<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> u32 {
    let mut r = 0;
    let mut i = 0;
    while i < 5 {
        let ut = g.get_at(unit::build_queue, u, i);
        if unit_is_fighter(g, ut) {
            r += 1;
        }
        i += 1;
    }
    r
}

/// bwgame.h:1829-1832 (4 lines). C++: `size_t unit_spider_mine_count(const unit_t* u) const`
pub fn unit_spider_mine_count<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> u32 {
    if !unit_is_vulture(g, utype(g, u)) {
        return 0;
    }
    g.get(unit_union::vulture_spider_mine_count, u)
}

/// bwgame.h:1834-1839 (6 lines). C++: `bool unit_can_attack(const unit_t* u) const`
pub fn unit_can_attack<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    if unit_or_subunit_ground_weapon(g, u) != weapon_types::None || unit_or_subunit_air_weapon(g, u) != weapon_types::None {
        return true;
    }
    if unit_interceptor_count(g, u) != 0 {
        return true;
    }
    if unit_scarab_count(g, u) != 0 {
        return true;
    }
    false
}

/// bwgame.h:1841-1862 (22 lines). C++: `int unit_target_attack_priority(const unit_t* u, const unit_t* target) const`
pub fn unit_target_attack_priority<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> i32 {
    let mut target = target;
    let mut is_loaded_unit = false;
    if uis(g, target, unit_types::Terran_Bunker) {
        let loaded_unit = unit_first_loaded_unit(g, target);
        if loaded_unit != NIL {
            target = loaded_unit;
            is_loaded_unit = true;
        }
    }
    if uis(g, target, unit_types::Zerg_Larva) {
        return 5;
    }
    if unit_is_egg(g, utype(g, target)) {
        return 5;
    }
    let mut r = 0;
    if ut_worker(g, utype(g, target)) {
        r += 2;
    } else if !unit_can_attack_target(g, target, u) {
        if unit_can_attack(g, target) {
            r += 2;
        } else if u_can_move(g, target) {
            r += 3;
        } else {
            r += 4;
        }
    }
    if is_loaded_unit || !u_completed(g, target) {
        r += 1;
    }
    if r == 0 && u_cannot_attack(g, target) {
        r += 1;
    }
    r
}

/// bwgame.h:1864-1866 (3 lines). C++: `bool unit_target_in_range(const unit_t* u, const unit_t* target, int range) const`
pub fn unit_target_in_range<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId, range: i32) -> bool {
    units_distance(g, unit_main_unit(g, u), target) <= range
}

/// bwgame.h:1868-1891 (24 lines). C++: `auto get_default_priority_targets(const unit_t* u, int min_distance, int max_distance) const`
/// SIGNATURE CHANGE: `&mut GameState` (a finder search writes `unit_finder_visited`); returns only the first
/// non-empty priority bucket (see `PriorityTargets`): C++ fills 6 buckets of <= 16 and every caller takes the first
/// non-empty one, so we keep a single bucket and reset it whenever a lower priority number shows up.
pub fn get_default_priority_targets<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, min_distance: i32, max_distance: i32) -> PriorityTargets {
    let pos = spos(g, u);
    let bounds = Rect {
        from: Xy { x: pos.x.wrapping_sub(max_distance).wrapping_sub(64), y: pos.y.wrapping_sub(max_distance).wrapping_sub(64) },
        to: Xy { x: pos.x.wrapping_add(max_distance).wrapping_add(64), y: pos.y.wrapping_add(max_distance).wrapping_add(64) },
    };
    let main_unit = unit_main_unit(g, u);
    let attacking_unit = unit_attacking_unit(g, u);
    let can_turn = u_can_turn(g, attacking_unit);
    let mut r = PriorityTargets { n: 0, ids: [NIL; 16] };
    let mut best_prio = i32::MAX;
    let mut s = fs_open(g, bounds, false);
    loop {
        let target = fs_next(g, &mut s);
        if target == NIL {
            break;
        }
        if target == u {
            continue;
        }
        if !unit_target_is_enemy(g, u, target) {
            continue;
        }
        if !vf::unit_target_is_visible(g, u, target) {
            continue;
        }
        if !unit_can_attack_target(g, u, target) {
            continue;
        }
        let distance = units_distance(g, main_unit, target);
        if distance > max_distance {
            continue;
        }
        if min_distance != 0 && distance <= min_distance {
            continue;
        }
        if !can_turn {
            let gw = unit_row(g, utype(g, attacking_unit)).ground_weapon as WeaponTypeId;
            if gw == weapon_types::None {
                g.fail(ErrorFlag::Invariant, 1880);
                break;
            }
            if !unit_target_in_attack_angle(g, attacking_unit, spos(g, target), gw) {
                continue;
            }
        }
        let prio = unit_target_attack_priority(g, u, target);
        if prio < best_prio {
            best_prio = prio;
            r.n = 0;
        }
        if prio == best_prio && r.n < 16 {
            r.ids[r.n as usize] = target;
            r.n += 1;
        }
    }
    fs_close(g, &s);
    r
}

/// bwgame.h:1893-1916 (24 lines). C++: `unit_t* find_acquire_target(const unit_t* u) const`
/// SIGNATURE CHANGE: `&mut GameState` (calls get_default_priority_targets).
pub fn find_acquire_target<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> UnitId {
    let mut acq_range = vf::unit_target_acquisition_range(g, u);
    if u_in_bunker(g, u) {
        acq_range = acq_range.wrapping_add(2);
    }
    let mut min_distance = 0;
    let max_distance = acq_range.wrapping_mul(32);

    let ground_weapon = unit_or_subunit_ground_weapon(g, u);
    let air_weapon = unit_or_subunit_air_weapon(g, u);
    if ground_weapon != weapon_types::None {
        if air_weapon == weapon_types::None {
            min_distance = wrow(g, ground_weapon).min_range;
        } else {
            min_distance = wrow(g, ground_weapon).min_range.min(wrow(g, air_weapon).min_range);
        }
    } else if air_weapon != weapon_types::None {
        min_distance = wrow(g, air_weapon).min_range;
    }
    let targets = get_default_priority_targets(g, u, min_distance, max_distance);
    if targets.n == 0 {
        return NIL;
    }
    // get_best_score: first minimum of xy_length(target pos - u pos)
    let upos = spos(g, u);
    let mut best = targets.ids[0];
    let mut best_score = xy_length(g, xsub(spos(g, best), upos));
    let mut i = 1;
    while i < targets.n as usize {
        let t = targets.ids[i];
        let sc = xy_length(g, xsub(spos(g, t), upos));
        if sc < best_score {
            best = t;
            best_score = sc;
        }
        i += 1;
    }
    best
}

/// bwgame.h:1918-1933 (16 lines). C++: `unit_t* find_acquire_random_target(const unit_t* u)`
pub fn find_acquire_random_target<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> UnitId {
    let mut acq_range = vf::unit_target_acquisition_range(g, u);
    if u_in_bunker(g, u) {
        acq_range = acq_range.wrapping_add(2);
    }
    let min_distance = 0;
    let max_distance = acq_range.wrapping_mul(32);
    let targets = get_default_priority_targets(g, u, min_distance, max_distance);
    if targets.n == 0 {
        return NIL;
    }
    if targets.n == 1 {
        return targets.ids[0];
    }
    // the draw happens only when the bucket has more than one entry (C++ returns before lcg_rand otherwise)
    let index = (lcg_rand(g, 19) as u32) % targets.n;
    targets.ids[index as usize]
}

/// bwgame.h:2634-2642 (9 lines). C++: `bool unit_can_enter_nydus(const unit_t* u, const unit_t* target) const`
pub fn unit_can_enter_nydus<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> bool {
    if !unit_is_nydus(g, utype(g, target)) {
        return false;
    }
    if !u_completed(g, target) {
        return false;
    }
    let exit = g.get(building_union::nydus_exit, target);
    if exit == NIL || !u_completed(g, exit) {
        return false;
    }
    if g.get(unit::owner, u) != g.get(unit::owner, target) {
        return false;
    }
    if u_flying(g, u) {
        return false;
    }
    if unit_race(g, utype(g, u)) != race_t::zerg {
        return false;
    }
    true
}

/// bwgame.h:2644-2658 (15 lines). C++: `bool unit_can_use_shield_battery(const unit_t* u, const unit_t* target) const`
pub fn unit_can_use_shield_battery<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> bool {
    if !uis(g, target, unit_types::Protoss_Shield_Battery) {
        return false;
    }
    if !u_completed(g, target) {
        return false;
    }
    let r = unit_row(g, utype(g, u));
    if r.has_shield == 0 {
        return false;
    }
    if !u_completed(g, u) {
        return false;
    }
    if !u_can_move(g, u) {
        return false;
    }
    if u_grounded_building(g, u) {
        return false;
    }
    if g.get(unit::owner, u) != g.get(unit::owner, target) {
        return false;
    }
    if unit_race(g, utype(g, u)) != race_t::protoss {
        return false;
    }
    // fp8::integer(shield_points) = shield_points << 8
    if g.get(unit::shield_points, u) >= r.shield_points.wrapping_shl(8) {
        return false;
    }
    if g.get(unit::energy, target) == 0 {
        return false;
    }
    if unit_is_disabled(g, target) {
        return false;
    }
    if uis(g, u, unit_types::Protoss_Interceptor) || uis(g, u, unit_types::Protoss_Scarab) {
        return false;
    }
    true
}

/// bwgame.h:2666-2679 (14 lines). C++: `bool try_follow_unit(unit_t* u, unit_t* target)`
pub fn try_follow_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId) -> bool {
    if g.get(unit::move_target_timer, u) != 0 {
        return true;
    }
    if !vf::unit_target_is_visible(g, u, target) {
        if !unit_target_in_range(g, u, target, 32 * 14) {
            if unit_is_at_move_target(g, u) && !u_immovable(g, u) {
                order_done(g, u, ot_empty());
                return false;
            }
            return true;
        }
    }
    move_to_target(g, u, target);
    true
}

/// bwgame.h:2681-2692 (12 lines). C++: `void follow_ahead_of_unit(unit_t* u, unit_t* target)`
pub fn follow_ahead_of_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId) {
    if g.get(unit::move_target_timer, u) != 0 {
        return;
    }
    // C++ uses a non-short-circuit `&` of two pure bools
    if vf::unit_can_see_target(g, u, target) & u_movement_flag(g, target, 2) {
        let mut move_target_pos = spos(g, target);
        let halt_distance = fm::unit_halt_distance(g, u);
        let dir: Dir = g.get(flingy::next_velocity_direction, target);
        let d = direction_xy(g, dir, halt_distance.wrapping_mul(3));
        let pos = xadd(spos(g, target), to_xy(g, d));
        if is_in_map_bounds_3(g, pos) {
            move_target_pos = pos;
        }
        fm::set_unit_move_target(g, u, move_target_pos);
    } else {
        try_follow_unit(g, u, target);
    }
}

/// bwgame.h:2694-2706 (13 lines). C++: `void auto_attack_target(unit_t* u, unit_t* target)`
pub fn auto_attack_target<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId) {
    let mut target = target;
    if uis(g, target, unit_types::Protoss_Interceptor) {
        let parent = g.get(unit_union::fighter_parent, target);
        if parent != NIL {
            target = parent;
        }
    }
    let attack_unit = unit_row(g, utype(g, u)).attack_unit as OrderTypeId;
    set_unit_order_3(g, u, attack_unit, target);
    u_set_status_flag(g, u, unit_t::status_flag_ready_to_attack);
    let sub = g.get(unit::subunit, u);
    if sub != NIL {
        if ut_turret(g, utype(g, sub)) {
            let sa = unit_row(g, utype(g, sub)).attack_unit as OrderTypeId;
            set_unit_order_3(g, sub, sa, target);
        }
        u_set_status_flag(g, sub, unit_t::status_flag_ready_to_attack);
    }
}

/// bwgame.h:2708-2727 (20 lines). C++: `bool attack_move_movement(unit_t* u, bool stop_before_attacking = true)`
pub fn attack_move_movement<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, stop_before_attacking: bool) -> bool {
    if ostate(g, u) == 0 {
        let p = tpos(g, u);
        fm::set_unit_move_target(g, u, p);
        fm::set_next_target_waypoint(g, u, p);
        set_ostate(g, u, 1);
    }
    let target = g.get(unit::auto_target_unit, u);
    if target != NIL && unit_target_is_enemy(g, u, target) && !us_hidden(g, target) && !u_invincible(g, target) && !vf::unit_target_is_undetected(g, u, target) {
        g.set(unit::auto_target_unit, u, NIL);
        if stop_before_attacking {
            stop_unit(g, u);
        }
        let ot = otype(g, u);
        let (p, tu) = (tpos(g, u), tgt(g, u));
        queue_order_front(g, u, ot, ot_pu(p, tu));
        let attack_unit = unit_row(g, utype(g, u)).attack_unit as OrderTypeId;
        let tp = spos(g, target);
        queue_order_front(g, u, attack_unit, ot_pu(tp, target));
        u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
        order_done(g, u, ot_empty());
        u_set_status_flag(g, u, unit_t::status_flag_ready_to_attack);
        let sub = g.get(unit::subunit, u);
        if sub != NIL {
            u_set_status_flag(g, sub, unit_t::status_flag_ready_to_attack);
        }
        return false;
    }
    true
}

/// bwgame.h:2729-2741 (13 lines). C++: `void attack_move_acquire_target(unit_t* u, bool stop_before_attacking = true)`
pub fn attack_move_acquire_target<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, stop_before_attacking: bool) {
    if vf::unit_target_acquisition_range(g, u) == 0 {
        return;
    }
    let target = find_acquire_target(g, u);
    if target != NIL {
        if stop_before_attacking {
            stop_unit(g, u);
        }
        let ot = otype(g, u);
        let (p, tu) = (tpos(g, u), tgt(g, u));
        queue_order_front(g, u, ot, ot_pu(p, tu));
        let attack_unit = unit_row(g, utype(g, u)).attack_unit as OrderTypeId;
        let tp = spos(g, target);
        queue_order_front(g, u, attack_unit, ot_pu(tp, target));
        u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
        order_done(g, u, ot_empty());
        u_set_status_flag(g, u, unit_t::status_flag_ready_to_attack);
        let sub = g.get(unit::subunit, u);
        if sub != NIL {
            u_set_status_flag(g, sub, unit_t::status_flag_ready_to_attack);
        }
    }
}

/// bwgame.h:2743-2783 (41 lines). C++: `void attack_unit_reacquire_target(unit_t* u)`
pub fn attack_unit_reacquire_target<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !u_ready_to_attack(g, u) {
        return;
    }
    let mut target = tgt(g, u);
    let mut target_priority = i32::MAX;
    if target != NIL {
        if unit_can_attack_target(g, u, target) {
            target_priority = unit_target_attack_priority(g, u, target);
            if target_priority == 0 {
                if unit_target_in_weapon_movement_range(g, u, target) {
                    return;
                }
                target_priority = 1;
            }
        } else {
            target = NIL;
        }
    }
    let auto_target = g.get(unit::auto_target_unit, u);
    if auto_target != NIL {
        if unit_can_attack_target(g, u, auto_target) && unit_target_is_enemy(g, u, auto_target) {
            let mut auto_target_priority = unit_target_attack_priority(g, u, auto_target);
            if auto_target_priority == 0 {
                if !unit_target_in_weapon_movement_range(g, u, auto_target) {
                    auto_target_priority = 1;
                }
            }
            if auto_target_priority < target_priority {
                target_priority = auto_target_priority;
                target = auto_target;
            }
        } else {
            g.set(unit::auto_target_unit, u, NIL);
        }
    }
    if target == NIL || target_priority != 0 {
        let new_target = find_acquire_target(g, u);
        if new_target != NIL && unit_target_attack_priority(g, u, new_target) < target_priority {
            target = new_target;
        }
    }
    if target == NIL || unit_can_attack_target(g, u, target) {
        set_tgt(g, u, target);
        let sub = g.get(unit::subunit, u);
        if sub != NIL {
            let sub_attack = unit_row(g, utype(g, sub)).attack_unit as OrderTypeId;
            if otype(g, sub) == sub_attack || otype(g, sub) == orders::HoldPosition {
                set_tgt(g, sub, target);
            }
        }
    }
}

/// bwgame.h:2785-2828 (44 lines). C++: `bool attack_unit_move_in_range(unit_t* u)`
pub fn attack_unit_move_in_range<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> bool {
    let target = tgt(g, u);
    if !unit_can_attack_target(g, u, target) {
        if target == NIL || u_ready_to_attack(g, u) {
            stop_unit(g, u);
            order_done(g, u, ot_empty());
        } else {
            let tp = spos(g, target);
            queue_order_front(g, u, orders::Move, ot_pos(tp));
            order_done(g, u, ot_empty());
        }
        return false;
    }
    let tp = spos(g, target);
    set_tpos(g, u, tp);
    fm::set_next_target_waypoint(g, u, tp);
    if ostate(g, u) == 0 {
        if target != NIL && !unit_target_in_weapon_movement_range(g, u, target) {
            move_to_target(g, u, target);
        }
        set_ostate(g, u, 1);
        true
    } else {
        if unit_target_out_of_max_range(g, u, target) {
            if (unit_is_at_move_target(g, u) && u_immovable(g, u))
                || (u_ready_to_attack(g, u)
                    && !u_status_flag(g, u, unit_t::status_flag_8)
                    && !u_flying(g, u)
                    && u_flying(g, tgt(g, u)))
            {
                stop_unit(g, u);
                let mt = move_target(g, u);
                fm::set_next_target_waypoint(g, u, mt);
                order_done(g, u, ot_empty());
                return false;
            }
            let gw = unit_row(g, utype(g, u)).ground_weapon as WeaponTypeId;
            if uis(g, u, unit_types::Zerg_Scourge) || (gw != weapon_types::None && wrow(g, gw).flingy == 0) {
                follow_ahead_of_unit(g, u, target);
            } else {
                try_follow_unit(g, u, target);
            }
            false
        } else {
            if uis(g, u, unit_types::Zerg_Scourge) {
                follow_ahead_of_unit(g, u, target);
            } else {
                stop_unit(g, u);
            }
            true
        }
    }
}

/// bwgame.h:2830-2851 (22 lines). C++: `bool unit_can_fire_weapon(unit_t* u, const weapon_type_t* weapon)`
pub fn unit_can_fire_weapon<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, weapon: WeaponTypeId) -> bool {
    if u_movement_flag(g, u, 8) {
        return false;
    }
    let target = tgt(g, u);
    let main = unit_main_unit(g, u);
    let distance = if target != NIL {
        units_distance(g, main, target)
    } else {
        unit_distance_to(g, main, tpos(g, u))
    };
    let (min_range, attack_angle) = {
        let w = wrow(g, weapon);
        (w.min_range, w.attack_angle)
    };
    if min_range != 0 && distance < min_range {
        return false;
    }
    if distance > weapon_max_range(g, u, weapon) {
        return false;
    }
    if g.get(unit::pathing_flags, u) & 2 != 0 {
        return false;
    }
    let ntw = g.get_xy(flingy::next_target_waypoint, u);
    if fpos(g, u) != ntw {
        let d = xy_direction_2(g, xsub(ntw, spos(g, u)));
        if uis(g, u, unit_types::Zerg_Lurker) {
            g.set(flingy::heading, u, d);
        } else if dir_err(d, g.get(flingy::heading, u)) > attack_angle {
            g.set(unit::order_process_timer, u, 0);
            return false;
        }
    }
    true
}

/// bwgame.h:2853-2880 (28 lines). C++: `void attack_unit_fire_weapon(unit_t* u)`
pub fn attack_unit_fire_weapon<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    g.set0(game::prev_bullet_source_unit, NIL);
    if u_cannot_attack(g, u) {
        return;
    }
    let target = tgt(g, u);
    let weapon;
    let cooldown;
    let anim;
    if target != NIL && u_flying(g, target) {
        weapon = unit_air_weapon(g, u);
        cooldown = g.get(unit::air_weapon_cooldown, u);
        anim = iscript_anims::AirAttkRpt;
    } else {
        weapon = unit_ground_weapon(g, u);
        cooldown = g.get(unit::ground_weapon_cooldown, u);
        anim = iscript_anims::GndAttkRpt;
    }
    if weapon == weapon_types::None {
        return;
    }
    if cooldown != 0 {
        if g.get(unit::order_process_timer, u) > cooldown.wrapping_sub(1) {
            g.set(unit::order_process_timer, u, cooldown.wrapping_sub(1));
        }
        return;
    }
    if !unit_can_fire_weapon(g, u, weapon) {
        return;
    }
    u_set_movement_flag(g, u, 8);
    // evaluation order: the pure cooldown first, then the RNG draw (call site 12)
    let base = wbd::get_modified_weapon_cooldown(g, u, weapon);
    let cd = base.wrapping_add(lcg_rand(g, 12) & 3).wrapping_sub(1);
    g.set(unit::ground_weapon_cooldown, u, cd);
    g.set(unit::air_weapon_cooldown, u, cd);
    let s = g.get(thingy::sprite, u);
    isc::sprite_run_anim(g, s, anim);
}

/// bwgame.h:3081-3089 (9 lines). C++: `bool is_at_next_target_waypoint_or_within_attack_angle(const unit_t* u) const`
pub fn is_at_next_target_waypoint_or_within_attack_angle<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    let ntw = g.get_xy(flingy::next_target_waypoint, u);
    if fpos(g, u) == ntw {
        return true;
    }
    let weapon = unit_ground_weapon(g, u);
    if weapon != weapon_types::None {
        let d = xy_direction_2(g, xsub(ntw, spos(g, u)));
        let heading_error = dir_err(g.get(flingy::heading, u), d);
        if heading_error <= wrow(g, weapon).attack_angle {
            return true;
        }
    }
    false
}

/// bwgame.h:3091-3118 (28 lines). C++: `void unit_load_target(unit_t* u, unit_t* target)`
pub fn unit_load_target<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId) {
    let space = unit_row(g, utype(g, u)).space_provided as u32;
    let mut index = u32::MAX;
    let mut i = 0;
    while i != space && i < 8 {
        if loaded_at(g, u, i) == NIL {
            index = i;
            break;
        }
        i += 1;
    }
    // C++ `loaded_units.at((size_t)-1)` throws when no slot is free
    if index >= 8 {
        g.fail(ErrorFlag::Invariant, 3104);
        return;
    }
    // play_sound(40 + race): no state effect
    let id = get_unit_id(g, target);
    g.set_at(unit::loaded_units, u, index, id);
    g.set(unit::connected_unit, target, u);
    u_set_status_flag(g, target, unit_t::status_flag_loaded);
    ul::hide_unit(g, target, true);
    let ts = g.get(thingy::sprite, target);
    isc::sprite_run_anim(g, ts, iscript_anims::WalkingToIdle);
    if u_grounded_building(g, u) {
        u_unset_status_flag(g, target, unit_t::status_flag_can_move);
        u_set_status_flag(g, target, unit_t::status_flag_in_bunker);
        fm::reset_movement_state(g, target);
        let turret = unit_turret(g, target);
        let upos = spos(g, u);
        if turret != NIL {
            ul::move_unit(g, turret, upos);
            u_unset_status_flag(g, turret, unit_t::status_flag_can_move);
            u_set_status_flag(g, turret, unit_t::status_flag_in_bunker);
            fm::reset_movement_state(g, turret);
        } else {
            ul::move_unit(g, target, upos);
        }
    }
}

/// bwgame.h:3120-3152 (33 lines). C++: `void unit_unload_impl(unit_t* u, bool container_destroyed)`
pub fn unit_unload_impl<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, container_destroyed: bool) {
    if !u_loaded(g, u) {
        return;
    }
    let container = g.get(unit::connected_unit, u);
    if container != NIL {
        let uid = get_unit_id(g, u);
        let space = unit_row(g, utype(g, container)).space_provided as u32;
        let mut index = u32::MAX;
        let mut i = 0;
        while i != space && i < 8 {
            if g.get_at(unit::loaded_units, container, i) == uid {
                index = i;
                break;
            }
            i += 1;
        }
        if index >= 8 {
            // C++ `.at((size_t)-1)` throws
            g.fail(ErrorFlag::Invariant, 3134);
            return;
        }
        g.set_at(unit::loaded_units, container, index, 0u16);
        g.set(unit::connected_unit, u, NIL);
        u_unset_status_flag(g, u, unit_t::status_flag_loaded);
        if container_destroyed {
            let cp = spos(g, container);
            ul::move_unit(g, u, cp);
        } else {
            ul::show_unit(g, u);
            // play_sound(43 + race): no state effect
        }
    }
    u_unset_status_flag(g, u, unit_t::status_flag_in_bunker);
    let cm = ut_can_move(g, utype(g, u));
    u_set_status_flag_2(g, u, unit_t::status_flag_can_move, cm);
    fm::reset_movement_state(g, u);
    let turret = unit_turret(g, u);
    if turret != NIL {
        u_unset_status_flag(g, turret, unit_t::status_flag_in_bunker);
        let cm = ut_can_move(g, utype(g, turret));
        u_set_status_flag_2(g, turret, unit_t::status_flag_can_move, cm);
        fm::reset_movement_state(g, turret);
    }
}

/// bwgame.h:3154-3180 (27 lines). C++: `bool unit_unload(unit_t* u)`
pub fn unit_unload<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> bool {
    let container = g.get(unit::connected_unit, u);
    if container == NIL || unit_is_disabled(g, container) {
        return false;
    }
    if !u_grounded_building(g, container) && g.get(unit::main_order_timer, container) != 0 {
        return false;
    }
    let mut pos = spos(g, container);
    ul::move_unit(g, u, pos);
    let (r, p) = ul::find_unit_placement_2(g, u, pos, false);
    pos = p;
    if !r {
        return false;
    }
    g.set(unit::main_order_timer, container, 15);
    ul::move_unit(g, u, pos);
    let sub = g.get(unit::subunit, u);
    if sub != NIL {
        ul::move_unit(g, sub, pos);
    }
    isc::iscript_run_to_idle(g, u);
    unit_unload_impl(g, u, false);
    let rti = unit_row(g, utype(g, u)).return_to_idle as OrderTypeId;
    set_unit_order(g, u, rti);
    if !u_grounded_building(g, container) {
        if uis(g, u, unit_types::Protoss_Reaver) {
            g.set(unit::main_order_timer, u, 30);
        } else {
            let ground_weapon = unit_ground_weapon(g, u);
            let air_weapon = unit_air_weapon(g, u);
            if ground_weapon != weapon_types::None {
                let c = wbd::get_modified_weapon_cooldown(g, u, ground_weapon);
                g.set(unit::ground_weapon_cooldown, u, c);
            }
            if air_weapon != weapon_types::None {
                let c = wbd::get_modified_weapon_cooldown(g, u, air_weapon);
                g.set(unit::air_weapon_cooldown, u, c);
            }
            g.set(unit::spell_cooldown, u, 30);
        }
    }
    true
}

/// bwgame.h:3560-3585 (26 lines). C++: `void crappy_move_to_target(unit_t* u, const unit_t* target)`
pub fn crappy_move_to_target<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId) {
    let mut target_pos = spos(g, target);
    // (flingy_top_speed * 2).integer_part()
    let speed = g.get(flingy::flingy_top_speed, u).wrapping_mul(2) >> 8;
    if fpos(g, target) != move_target(g, target) && speed != 0 {
        if u_movement_flag(g, target, 4) {
            target_pos = move_target(g, target);
        } else {
            // `distance` lambda: unsigned arithmetic, result unsigned
            let vec = xsub(spos(g, target), spos(g, u));
            let mut x = vec.x.wrapping_abs() as u32;
            let mut y = vec.y.wrapping_abs() as u32;
            if x < y {
                core::mem::swap(&mut x, &mut y);
            }
            let dist: u32 = if x / 4 < y {
                x.wrapping_add(x / 32)
                    .wrapping_add(y.wrapping_mul(3) / 8)
                    .wrapping_sub(x / 32)
                    .wrapping_add(y.wrapping_mul(3) / 64)
                    .wrapping_sub(x / 128)
                    .wrapping_add(y.wrapping_mul(3) / 256)
            } else {
                x.wrapping_add(x / 32).wrapping_add(y.wrapping_mul(3) / 256)
            };
            // `unsigned / int`: the int converts to unsigned
            let t = (dist / (speed as u32)) as i32;
            let pred_speed;
            if g.get(flingy::flingy_movement_type, u) == 2 {
                pred_speed = g.get(flingy::flingy_top_speed, target);
            } else {
                let ns = g.get(flingy::next_speed, target);
                let acc = g.get(flingy::flingy_acceleration, target);
                let top = g.get(flingy::flingy_top_speed, target);
                pred_speed = ns.wrapping_add(acc.wrapping_mul(t) / 2).min(top);
            }
            let pred_distance = pred_speed.wrapping_mul(t);
            let nvd: Dir = g.get(flingy::next_velocity_direction, target);
            let d = direction_xy(g, nvd, pred_distance);
            target_pos = xadd(spos(g, target), to_xy(g, d));
            target_pos = restrict_pos_to_map_bounds(g, target_pos);
        }
    }
    fm::set_flingy_move_target(g, u, target_pos, NIL);
    fm::set_next_target_waypoint(g, u, target_pos);
}

/// bwgame.h:3587-3600 (14 lines). C++: `const order_type_t* get_default_gather_order(const unit_t* u, const unit_t* target) const`
pub fn get_default_gather_order<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> OrderTypeId {
    let tt = utype(g, target);
    let cf = g.get(unit::carrying_flags, u);
    if ut_flag(g, tt, 0x800) {
        return orders::Move;
    }
    if ow::unit_is_mineral_field(g, tt) {
        if cf & !3 == 0 { orders::MoveToMinerals } else { orders::Move }
    } else if ow::unit_can_gather_gas(g, u, target) || tt == unit_types::Resource_Vespene_Geyser {
        if cf & !3 == 0 { orders::MoveToGas } else { orders::Move }
    } else if ow::unit_is_active_resource_depot(g, target) && g.get(unit::owner, target) == g.get(unit::owner, u) {
        if cf & 2 != 0 {
            orders::ReturnMinerals
        } else if cf & 1 != 0 {
            orders::ReturnGas
        } else {
            orders::None
        }
    } else {
        orders::None
    }
}

/// bwgame.h:3602-3670 (69 lines). C++: `const order_type_t* get_default_order(size_t action, const unit_t* u, xy pos, const unit_t* target, const unit_type_t* target_unit_type) const`
pub fn get_default_order<M: Mem>(g: &GameState<'_, M>, action: u32, u: UnitId, pos: Xy, target: UnitId, target_unit_type: UnitTypeId) -> OrderTypeId {
    // C++ recurses into `get_default_order(1, ...)` from cases 4 and 5 only; case 1 never recurses, so the
    // recursion is a `continue` with action = 1.
    let mut action = action;
    loop {
        match action {
            0 => return orders::None,
            1 => {
                if u_grounded_building(g, u) {
                    return orders::None;
                } else if target != NIL {
                    let tt = utype(g, target);
                    return if unit_is_special_beacon(g, tt) || ut_powerup(g, tt) {
                        orders::Move
                    } else if unit_target_is_enemy(g, u, target) {
                        orders::AttackDefault
                    } else if unit_provides_space(g, target) && unit_can_load_target(g, target, u) {
                        orders::EnterTransport
                    } else if u_burrowed(g, target) {
                        orders::Move
                    } else {
                        orders::Follow
                    };
                } else {
                    return if target_unit_type != unit_types::None { orders::RightClickAction } else { orders::Move };
                }
            }
            2 => {
                if u_grounded_building(g, u) {
                    if unit_is_factory(g, u) {
                        return if target != NIL { orders::RallyPointUnit } else { orders::RallyPointTile };
                    } else {
                        return orders::None;
                    }
                } else if target != NIL {
                    let ut = utype(g, u);
                    return if unit_provides_space(g, u) && unit_can_load_target(g, u, target) {
                        orders::PickupTransport
                    } else if unit_provides_space(g, target) && unit_can_load_target(g, target, u) {
                        orders::EnterTransport
                    } else if u_burrowed(g, target) {
                        orders::Move
                    } else if unit_is_queen(g, ut) && !u_invincible(g, target) && st::unit_can_be_infested(g, target) {
                        orders::CastInfestation
                    } else if ut == unit_types::Terran_Medic {
                        orders::HealMove
                    } else {
                        orders::Follow
                    };
                } else {
                    return if unit_is_queen(g, utype(g, u)) && target_unit_type != unit_types::None {
                        orders::RightClickAction
                    } else {
                        orders::Move
                    };
                }
            }
            3 => {
                let rti = unit_row(g, utype(g, u)).return_to_idle as OrderTypeId;
                if target == NIL || unit_is_special_beacon(g, utype(g, target)) || ut_powerup(g, utype(g, target)) {
                    return rti;
                } else if unit_target_is_enemy(g, u, target) {
                    return orders::AttackDefault;
                } else {
                    return rti;
                }
            }
            4 => {
                if target != NIL {
                    let o = get_default_gather_order(g, u, target);
                    if o != orders::None {
                        return o;
                    }
                }
                action = 1;
                continue;
            }
            5 => {
                if target == NIL {
                    action = 1;
                    continue;
                }
                let order = get_default_gather_order(g, u, target);
                if order != orders::None {
                    return order;
                }
                if u_grounded_building(g, target) && !u_completed(g, target) {
                    if g.get(unit::owner, target) == g.get(unit::owner, u) && unit_race(g, utype(g, target)) == race_t::terran {
                        if !ut_addon(g, utype(g, target)) {
                            let cu = g.get(unit::connected_unit, target);
                            if cu == NIL || tgt(g, cu) != target {
                                return orders::ConstructingBuilding;
                            }
                        }
                    }
                } else if g.get_at(player::alliances, g.get(unit::owner, u) as u32, (g.get(unit::owner, target) as u32).min(11)) != 0 {
                    let can_enter = unit_provides_space(g, target) && unit_can_load_target(g, target, u);
                    let tt = utype(g, target);
                    if (ut_building(g, tt) || !can_enter)
                        && unit_race(g, tt) == race_t::terran
                        && ut_mechanical(g, tt)
                        && u_completed(g, target)
                        && g.get(thingy::hp, target) < unit_row(g, tt).hitpoints
                    {
                        return orders::Repair;
                    } else if can_enter {
                        return orders::EnterTransport;
                    }
                }
                action = 1;
                continue;
            }
            6 => return orders::None,
            _ => {
                // C++ error("get_default_order: unknown action"); `const` here, so the caller sees None
                return orders::None;
            }
        }
    }
}

/// bwgame.h:3672-3688 (17 lines). C++: `size_t default_action(unit_t* u)`
pub fn default_action<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> u32 {
    let mut action;
    if uis(g, u, unit_types::Zerg_Lurker) && u_burrowed(g, u) {
        action = 3;
    } else {
        action = unit_row(g, utype(g, u)).right_click_action as u32;
        if action == 0 && u_grounded_building(g, u) && unit_is_factory(g, u) {
            action = 2;
        }
    }
    if u_hallucination(g, u) {
        if action == 4 || action == 5 {
            action = 1;
        }
    }
    action
}

/// bwgame.h:3817-3819 (3 lines). C++: `void order_SelfDestructing(unit_t* u)`
pub fn order_SelfDestructing<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    kill_unit(g, u);
}

/// bwgame.h:4051-4064 (14 lines). C++: `bool units_share_unions(unit_type_autocast a, unit_type_autocast b) const`
pub fn units_share_unions<M: Mem>(g: &GameState<'_, M>, a: UnitTypeId, b: UnitTypeId) -> bool {
    if (a == unit_types::Protoss_Interceptor) != (b == unit_types::Protoss_Interceptor) {
        return false;
    }
    if (a == unit_types::Protoss_Scarab) != (b == unit_types::Protoss_Scarab) {
        return false;
    }
    if unit_is_carrier(g, a) != unit_is_carrier(g, b) {
        return false;
    }
    if unit_is_reaver(g, a) != unit_is_reaver(g, b) {
        return false;
    }
    if unit_is_ghost(g, a) != unit_is_ghost(g, b) {
        return false;
    }
    if ut_resource(g, a) != ut_resource(g, b) {
        return false;
    }
    if unit_is_nydus(g, a) != unit_is_nydus(g, b) {
        return false;
    }
    if (a == unit_types::Protoss_Pylon) != (b == unit_types::Protoss_Pylon) {
        return false;
    }
    if (a == unit_types::Terran_Nuclear_Silo) != (b == unit_types::Terran_Nuclear_Silo) {
        return false;
    }
    if ut_powerup(g, a) != ut_powerup(g, b) {
        return false;
    }
    if unit_is_hatchery(g, a) != unit_is_hatchery(g, b) {
        return false;
    }
    true
}

/// bwgame.h:4066-4072 (7 lines). C++: `void interceptors_attack(unit_t* u)`
pub fn interceptors_attack<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !unit_is_carrier(g, utype(g, u)) {
        return;
    }
    // `for (n : ptr(list))`: next is read after the body
    let mut n = g.list_front(outside_units(u));
    while n != NIL {
        let us = g.get(thingy::sprite, u);
        let ns = g.get(thingy::sprite, n);
        let el = g.get(sprite::elevation_level, us);
        g.set(sprite::elevation_level, ns, el.wrapping_sub(1));
        let attack_unit = unit_row(g, utype(g, n)).attack_unit as OrderTypeId;
        let t = tgt(g, u);
        set_unit_order_3(g, n, attack_unit, t);
        n = g.link_next(unit_union::fighter_link, n);
    }
}

/// bwgame.h:4074-4149 (76 lines). C++: `bool carrier_reaver_attack(unit_t* u, int acquire_range, int max_ground_distance)`
pub fn carrier_reaver_attack<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, acquire_range: i32, max_ground_distance: i32) -> bool {
    // `can_attack_target` lambda: captures `target` by reference, so it takes the current value
    fn can_attack_target<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId, acquire_range: i32, max_ground_distance: i32) -> bool {
        if vf::unit_can_see_target(g, u, target)
            && unit_target_in_range(g, u, target, acquire_range.wrapping_add(unit_target_movement_range(g, u, target)))
        {
            let (from, to) = (spos(g, u), tpos(g, u));
            if max_ground_distance == 0 || pf::unit_long_path_distance(g, u, from, to) < max_ground_distance {
                return true;
            }
        }
        false
    }
    let can_move = otype(g, u) != orders::CarrierHoldPosition && otype(g, u) != orders::ReaverHoldPosition;
    if !can_move && u_movement_flag(g, u, 2) {
        stop_unit(g, u);
    }
    let mut target = tgt(g, u);
    if target != NIL {
        if u_invincible(g, target) || !unit_can_attack_target(g, u, target) {
            if g.get(unit::auto_target_unit, u) == target {
                g.set(unit::auto_target_unit, u, NIL);
            }
            set_tgt(g, u, NIL);
        } else {
            let tp = spos(g, target);
            set_tpos(g, u, tp);
            if can_attack_target(g, u, target, acquire_range, max_ground_distance) {
                stop_unit(g, u);
            } else {
                if !can_move || u_ready_to_attack(g, u) {
                    if g.get(unit::auto_target_unit, u) == target {
                        g.set(unit::auto_target_unit, u, NIL);
                    }
                    set_tgt(g, u, NIL);
                    return false;
                }
                let p = tpos(g, u);
                fm::set_unit_move_target(g, u, p);
                fm::set_next_target_waypoint(g, u, p);
            }
        }
    }
    if unit_interceptor_count(g, u) == 0
        && (!unit_is_reaver(g, utype(g, u))
            || g.get(unit_union::carrier_inside_count, u).wrapping_add(g.get(unit_union::carrier_outside_count, u)) == 0)
    {
        stop_unit(g, u);
        order_done(g, u, ot_empty());
        return false;
    }
    if g.get(unit::main_order_timer, u) != 0 {
        return false;
    }
    target = tgt(g, u);
    if target == NIL {
        if !queue_empty(g, u) {
            activate_next_order(g, u);
            return false;
        }
    }
    if target == NIL || u_ready_to_attack(g, u) {
        attack_unit_reacquire_target(g, u);
        if unit_is_carrier(g, utype(g, u)) && tgt(g, u) != target {
            interceptors_attack(g, u);
        }
        target = tgt(g, u);
    }
    if target != NIL {
        if can_move {
            if unit_is_reaver(g, utype(g, u)) {
                g.set(unit::order_type, u, orders::ReaverFight);
            } else {
                g.set(unit::order_type, u, orders::CarrierFight);
            }
        }
        return can_attack_target(g, u, target, acquire_range, max_ground_distance);
    } else {
        let new_target = find_acquire_random_target(g, u);
        if new_target == NIL {
            if can_move && otype(g, u) != orders::CarrierIgnore2 {
                if unit_is_reaver(g, utype(g, u)) {
                    g.set(unit::order_type, u, orders::Reaver);
                } else {
                    g.set(unit::order_type, u, orders::Carrier);
                }
            }
            return false;
        }
        if can_move {
            if unit_is_reaver(g, utype(g, u)) {
                g.set(unit::order_type, u, orders::ReaverFight);
            } else {
                g.set(unit::order_type, u, orders::CarrierFight);
            }
        }
        let np = spos(g, new_target);
        set_tpos(g, u, np);
        u_set_status_flag(g, u, unit_t::status_flag_ready_to_attack);
        let sub = g.get(unit::subunit, u);
        if sub != NIL {
            u_set_status_flag(g, sub, unit_t::status_flag_ready_to_attack);
        }
        let (from, to) = (spos(g, u), tpos(g, u));
        if max_ground_distance != 0 && pf::unit_long_path_distance(g, u, from, to) >= max_ground_distance {
            return false;
        }
        set_tgt(g, u, new_target);
        return true;
    }
}

/// bwgame.h:4151-4184 (34 lines). C++: `unit_t* release_fighter(unit_t* u)`
pub fn release_fighter<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> UnitId {
    let ut = utype(g, u);
    if !unit_is_carrier(g, ut) && !unit_is_reaver(g, ut) {
        return NIL;
    }
    // reaver.inside_units == carrier.inside_units (same union member), so one list serves both
    let inside = inside_units(u);
    let mut r = NIL;
    let mut best_hp = 0i32;
    let mut n = g.list_front(inside);
    while n != NIL {
        if u_completed(g, n) {
            let hp = g.get(thingy::hp, n);
            if r == NIL || hp > best_hp {
                if r == NIL {
                    best_hp = hp;
                }
                r = n;
            }
        }
        n = g.link_next(unit_union::fighter_link, n);
    }
    if r == NIL {
        return NIL;
    }
    if uis(g, r, unit_types::Protoss_Interceptor) && g.get(thingy::hp, r) < unit_row(g, utype(g, r)).hitpoints / 2 {
        return NIL;
    }
    let mut pos = fpos(g, u);
    if uis(g, r, unit_types::Protoss_Scarab) {
        let heading: Dir = g.get(flingy::heading, u);
        let d = direction_xy_2(g, heading, 25);
        pos = xadd(pos, to_xy(g, d));
        ul::set_unit_heading(g, r, heading);
    }
    g.list_remove(inside, unit_union::fighter_link, r);
    // carrier and reaver branches of the C++ do the same four operations on the same fields
    let ic = g.get(unit_union::carrier_inside_count, u);
    g.set(unit_union::carrier_inside_count, u, ic.wrapping_sub(1));
    g.list_push_front(outside_units(u), unit_union::fighter_link, r);
    let oc = g.get(unit_union::carrier_outside_count, u);
    g.set(unit_union::carrier_outside_count, u, oc.wrapping_add(1));
    ul::move_unit(g, r, pos);
    ul::show_unit(g, r);
    g.set(unit_union::fighter_is_outside, r, true);
    r
}

/// bwgame.h:4224-4229 (6 lines). C++: `void order_Stop(unit_t* u)`
pub fn order_Stop<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    stop_unit(g, u);
    let mt = move_target(g, u);
    fm::set_next_target_waypoint(g, u, mt);
    isc::iscript_run_to_idle(g, u);
    order_done(g, u, ot_empty());
}

/// bwgame.h:4231-4234 (4 lines). C++: `void order_Guard(unit_t* u)`
pub fn order_Guard<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let t = lcg_rand_ranged(g, 29, 0, 15);
    g.set(unit::main_order_timer, u, t);
    g.set(unit::order_type, u, orders::PlayerGuard);
}

/// bwgame.h:4236-4249 (14 lines). C++: `void order_PlayerGuard(unit_t* u)`
pub fn order_PlayerGuard<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !unit_autoattack(g, u) {
        if g.get(unit::main_order_timer, u) == 0 {
            g.set(unit::main_order_timer, u, 15);
            if ut_turret(g, utype(g, u)) {
                let sub = g.get(unit::subunit, u);
                let w = g.get_xy(flingy::next_target_waypoint, sub);
                fm::set_next_target_waypoint(g, u, w);
            }
            if vf::unit_target_acquisition_range(g, u) != 0 {
                let target = find_acquire_target(g, u);
                if target != NIL {
                    auto_attack_target(g, u, target);
                }
            }
        }
    }
}

/// bwgame.h:4251-4254 (4 lines). C++: `void order_TurretGuard(unit_t* u)`
pub fn order_TurretGuard<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let sub = g.get(unit::subunit, u);
    let w = g.get_xy(flingy::next_target_waypoint, sub);
    fm::set_next_target_waypoint(g, u, w);
    order_PlayerGuard(g, u);
}

/// bwgame.h:4256-4270 (15 lines). C++: `void order_Move(unit_t* u)`
pub fn order_Move<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if ostate(g, u) == 0 {
        let t = tgt(g, u);
        if t != NIL {
            move_to_target_reset(g, u, t);
        } else {
            let p = tpos(g, u);
            fm::set_unit_move_target(g, u, p);
            fm::set_next_target_waypoint(g, u, p);
        }
        set_ostate(g, u, 1);
    } else {
        if unit_is_at_move_target(g, u) {
            order_done(g, u, ot_empty());
        }
    }
}

/// bwgame.h:4272-4276 (5 lines). C++: `void order_Nothing(unit_t* u)`
pub fn order_Nothing<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !queue_empty(g, u) {
        activate_next_order(g, u);
    }
}

/// bwgame.h:4742-4752 (11 lines). C++: `void order_ResetCollision(unit_t* u)`
pub fn order_ResetCollision<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let s = g.get(thingy::sprite, u);
    let el = unit_row(g, utype(g, u)).elevation_level;
    g.set(sprite::elevation_level, s, el);
    u_unset_status_flag(g, u, unit_t::status_flag_gathering);
    u_unset_status_flag(g, u, unit_t::status_flag_no_collide);
    u_set_status_flag(g, u, unit_t::status_flag_ground_unit);
    crate::collision_repulse::check_unit_collision(g, u);
    fm::reset_movement_state(g, u);
    if queue_empty(g, u) {
        let rti = unit_row(g, utype(g, u)).return_to_idle as OrderTypeId;
        set_queued_order(g, u, false, rti, ot_empty());
    }
    u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
    order_done(g, u, ot_empty());
}

/// bwgame.h:4754-4805 (52 lines). C++: `void order_Follow(unit_t* u)`
pub fn order_Follow<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = tgt(g, u);
    if target == NIL {
        order_done(g, u, ot_empty());
        return;
    }
    if ostate(g, u) == 0 {
        move_to_target_reset(g, u, target);
        if unit_is_nydus(g, utype(g, target)) {
            if unit_can_enter_nydus(g, u, target) {
                set_unit_order_3(g, u, orders::EnterNydusCanal, target);
                return;
            }
        } else if uis(g, target, unit_types::Protoss_Shield_Battery) {
            if unit_can_use_shield_battery(g, u, target) {
                set_unit_order_3(g, u, orders::RechargeShieldsUnit, target);
                return;
            }
        }
        set_ostate(g, u, 1);
    }
    if g.get(unit::main_order_timer, u) == 0 {
        g.set(unit::main_order_timer, u, 7);
        if unit_target_is_enemy(g, u, target) && unit_can_attack_target(g, u, target) {
            set_unit_order(g, u, orders::Guard);
            return;
        }
        if !u_flying(g, u) {
            if !pf::is_reachable_3(g, u, target) {
                stop_unit(g, u);
                let mt = move_target(g, u);
                fm::set_next_target_waypoint(g, u, mt);
                return;
            }
        }
        if unit_is_rescuable(g, target) {
            if !unit_target_in_range(g, u, target, 1) {
                move_to_target_reset(g, u, target);
                return;
            }
        }
        if !unit_target_in_range(g, u, target, 32 * 3) {
            try_follow_unit(g, u, target);
            return;
        }
        if !u_grounded_building(g, target) && queue_empty(g, u) {
            stop_unit(g, u);
            let mt = move_target(g, u);
            fm::set_next_target_waypoint(g, u, mt);
            return;
        }
        order_done(g, u, ot_empty());
    }
}

/// bwgame.h:4807-4818 (12 lines). C++: `void order_AttackMove(unit_t* u)`
pub fn order_AttackMove<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if attack_move_movement(g, u, true) {
        if g.get(unit::main_order_timer, u) == 0 {
            g.set(unit::main_order_timer, u, 15);
            if !unit_is_at_move_target(g, u) {
                attack_move_acquire_target(g, u, true);
            } else {
                order_done(g, u, ot_empty());
            }
        }
    }
}

/// bwgame.h:4820-4825 (6 lines). C++: `void order_AttackUnit(unit_t* u)`
pub fn order_AttackUnit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    attack_unit_reacquire_target(g, u);
    if attack_unit_move_in_range(g, u) {
        attack_unit_fire_weapon(g, u);
    }
}

/// bwgame.h:5049-5069 (21 lines). C++: `void order_EnterTransport(unit_t* u)`
pub fn order_EnterTransport<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = tgt(g, u);
    if target == NIL || u_hallucination(g, target) || !unit_provides_space(g, target) || !unit_can_load_target(g, target, u) {
        order_done(g, u, ot_empty());
        return;
    }
    if ostate(g, u) == 0 {
        if otype(g, target) != orders::PickupTransport {
            if u_can_move(g, target) {
                let p = spos(g, u);
                queue_order_front(g, target, orders::PickupTransport, ot_pu(p, u));
                activate_next_order(g, target);
            }
            set_ostate(g, u, 1);
        }
    }
    let tp = spos(g, target);
    fm::set_next_target_waypoint(g, u, tp);
    try_follow_unit(g, u, target);
    if unit_target_in_range(g, u, target, 1) {
        unit_load_target(g, target, u);
    }
}

/// bwgame.h:5071-5091 (21 lines). C++: `void order_Unload(unit_t* u)`
pub fn order_Unload<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if u_grounded_building(g, u) {
        // `for (n : loaded_units(u))` is a lazy filter over the array: slot i is read when the loop reaches it
        let mut i = 0;
        while i < 8 {
            let n = loaded_at(g, u, i);
            if n != NIL {
                unit_unload(g, n);
            }
            i += 1;
        }
        order_done(g, u, ot_empty());
    } else {
        if g.get(unit::main_order_timer, u) == 0 {
            // first live loaded unit, and whether it is the only one
            let mut first = 8u32;
            let mut i = 0;
            while i < 8 {
                if loaded_at(g, u, i) != NIL {
                    first = i;
                    break;
                }
                i += 1;
            }
            if first == 8 {
                order_done(g, u, ot_empty());
            } else {
                let mut is_last = true;
                let mut j = first + 1;
                while j < 8 {
                    if loaded_at(g, u, j) != NIL {
                        is_last = false;
                        break;
                    }
                    j += 1;
                }
                let n = loaded_at(g, u, first);
                if !unit_unload(g, n) || is_last {
                    order_done(g, u, ot_empty());
                }
            }
        }
    }
}

/// bwgame.h:5339-5370 (32 lines). C++: `void order_StayInRange(unit_t* u)`
pub fn order_StayInRange<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = tgt(g, u);
    if target == NIL {
        stop_unit(g, u);
        let mt = move_target(g, u);
        fm::set_next_target_waypoint(g, u, mt);
        order_done(g, u, ot_empty());
        return;
    }
    let tp = spos(g, target);
    set_tpos(g, u, tp);
    if !unit_can_attack_target(g, u, target) {
        if !u_ready_to_attack(g, u) {
            queue_order_front(g, u, orders::Move, ot_pos(tp));
        }
        order_done(g, u, ot_empty());
        return;
    }
    if ostate(g, u) == 0 {
        if !unit_target_in_weapon_movement_range(g, u, target) {
            move_to_target(g, u, target);
        }
        set_ostate(g, u, 1);
    } else {
        if !unit_target_in_weapon_movement_range(g, u, target) {
            if !try_follow_unit(g, u, target) {
                return;
            }
        } else {
            stop_unit(g, u);
            let mt = move_target(g, u);
            fm::set_next_target_waypoint(g, u, mt);
        }
    }
    if unit_is_goliath(g, utype(g, u)) && !u_movement_flag(g, u, 2) {
        let d = xy_direction_2(g, xsub(tpos(g, u), spos(g, u)));
        let heading_error = dir_err(d, g.get(flingy::heading, u));
        if heading_error >= 32 {
            let p = tpos(g, u);
            fm::set_next_target_waypoint(g, u, p);
        }
    }
}

/// bwgame.h:5372-5395 (24 lines). C++: `void order_TurretAttack(unit_t* u)`
pub fn order_TurretAttack<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    attack_unit_reacquire_target(g, u);
    let target = tgt(g, u);
    if target != NIL {
        let tp = spos(g, target);
        set_tpos(g, u, tp);
    }
    if !unit_can_attack_target(g, u, target) || !vf::unit_can_see_target(g, u, target) {
        set_unit_order(g, u, orders::TurretGuard);
        return;
    }
    let mut attack = false;
    if vf::unit_can_see_target(g, u, target) {
        if unit_target_in_weapon_movement_range(g, u, target) {
            attack = true;
        }
    }
    let sub = g.get(unit::subunit, u);
    let sub_attack = unit_row(g, utype(g, sub)).attack_unit as OrderTypeId;
    if !attack && (otype(g, sub) != sub_attack || unit_is_immovable_attacker(g, sub)) {
        set_unit_order(g, u, orders::TurretGuard);
    } else {
        attack = true;
    }
    if attack {
        let p = tpos(g, u);
        fm::set_next_target_waypoint(g, u, p);
        if !u_movement_flag(g, sub, 2) {
            attack_unit_fire_weapon(g, u);
        }
    }
}

/// bwgame.h:5397-5450 (54 lines). C++: `void order_Sieging(unit_t* u)`
pub fn order_Sieging<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if ostate(g, u) == 0 {
        if !unit_is_unsieged_tank(g, utype(g, u)) {
            order_done(g, u, ot_empty());
            return;
        }
        if u_movement_flag(g, u, 2) {
            stop_unit(g, u);
            let mt = move_target(g, u);
            fm::set_next_target_waypoint(g, u, mt);
        }
        set_ostate(g, u, 1);
    }
    let turret = unit_turret(g, u);
    if turret == NIL {
        g.fail(ErrorFlag::Invariant, 5419);
        return;
    }
    if ostate(g, u) == 1 {
        if !u_movement_flag(g, u, 2) && !u_movement_flag(g, turret, 2) && !u_iscript_nobrk(g, turret) {
            // 8_dir * unit_direction: int8 wrap
            let ud = (unit_row(g, utype(g, u)).unit_direction.wrapping_mul(8)) as u8;
            let e = g.get_xy(flingy::exact_position, u);
            let d = direction_xy_2(g, ud, 16);
            let w = to_xy(g, xadd(e, d));
            fm::set_next_target_waypoint(g, u, w);
            let tud = (unit_row(g, utype(g, turret)).unit_direction.wrapping_mul(8)) as u8;
            let te = g.get_xy(flingy::exact_position, turret);
            let td = direction_xy_2(g, tud, 16);
            let tw = to_xy(g, xadd(te, td));
            fm::set_next_target_waypoint(g, turret, tw);
            set_unit_order_3(g, turret, orders::NothingWait, u);
            // `auto ius = make_thingy_setter(iscript_unit, turret)` lives to the end of this block
            let prev = iscript_unit_set(g, turret);
            let ts = g.get(thingy::sprite, turret);
            isc::sprite_run_anim(g, ts, iscript_anims::SpecialState1);
            set_ostate(g, u, 2);
            let area = unit_sprite_inner_bounding_box(g, u);
            let mut s = fs_open(g, area, true);
            let mut killed = false;
            loop {
                let n = fs_next(g, &mut s);
                if n == NIL {
                    break;
                }
                if n == u {
                    continue;
                }
                if !u_grounded_building(g, n) {
                    continue;
                }
                if u_no_collide(g, n) {
                    continue;
                }
                kill_unit(g, u);
                killed = true;
                break;
            }
            fs_close(g, &s);
            iscript_unit_restore(g, prev);
            if killed {
                return;
            }
        }
    }
    if ostate(g, u) == 2 {
        if fm::is_facing_next_target_waypoint(g, u, 0) && fm::is_facing_next_target_waypoint(g, turret, 0) {
            if uis(g, u, unit_types::Terran_Siege_Tank_Tank_Mode) {
                ul::morph_unit(g, u, unit_types::Terran_Siege_Tank_Siege_Mode);
            } else if uis(g, u, unit_types::Hero_Edmund_Duke_Tank_Mode) {
                ul::morph_unit(g, u, unit_types::Hero_Edmund_Duke_Siege_Mode);
            }
            set_ostate(g, u, 3);
        }
    }
    if ostate(g, u) == 3 {
        let sig = g.get(flingy::order_signal, u);
        if sig & 1 != 0 {
            g.set(flingy::order_signal, u, sig & !1);
            if !queue_empty(g, u) {
                let front = g.list_front(oq(u));
                if g.get(order::order_type, front) != orders::WatchTarget {
                    let rti = unit_row(g, utype(g, u)).return_to_idle as OrderTypeId;
                    set_unit_order(g, u, rti);
                }
            }
            u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
            order_done(g, u, ot_empty());
            u_unset_status_flag(g, turret, unit_t::status_flag_order_not_interruptible);
            order_done(g, turret, ot_empty());
        }
    }
}

/// bwgame.h:5452-5491 (40 lines). C++: `void order_Unsieging(unit_t* u)`
pub fn order_Unsieging<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let turret = unit_turret(g, u);
    if turret == NIL {
        g.fail(ErrorFlag::Invariant, 5454);
        return;
    }
    if ostate(g, u) == 0 {
        if !unit_is_sieged_tank(g, utype(g, u)) {
            order_done(g, u, ot_empty());
            return;
        }
        if !u_iscript_nobrk(g, turret) {
            set_unit_order_3(g, turret, orders::NothingWait, u);
            let tud = (unit_row(g, utype(g, turret)).unit_direction.wrapping_mul(8)) as u8;
            let te = g.get_xy(flingy::exact_position, turret);
            let td = direction_xy_2(g, tud, 16);
            let tw = to_xy(g, xadd(te, td));
            fm::set_next_target_waypoint(g, turret, tw);
            let prev = iscript_unit_set(g, turret);
            let ts = g.get(thingy::sprite, turret);
            isc::sprite_run_anim(g, ts, iscript_anims::SpecialState1);
            set_ostate(g, u, 2);
            iscript_unit_restore(g, prev);
        }
    }
    if ostate(g, u) == 2 {
        if fm::is_facing_next_target_waypoint(g, turret, 0) {
            let us = g.get(thingy::sprite, u);
            isc::sprite_run_anim(g, us, iscript_anims::SpecialState2);
            let prev = iscript_unit_set(g, turret);
            let ts = g.get(thingy::sprite, turret);
            isc::sprite_run_anim(g, ts, iscript_anims::SpecialState2);
            iscript_unit_restore(g, prev);
            let sig = g.get(flingy::order_signal, u);
            g.set(flingy::order_signal, u, sig & !1);
            set_ostate(g, u, 3);
        }
    }
    if ostate(g, u) == 3 {
        let sig = g.get(flingy::order_signal, u);
        if sig & 1 != 0 {
            g.set(flingy::order_signal, u, sig & !1);
            if uis(g, u, unit_types::Terran_Siege_Tank_Siege_Mode) {
                ul::morph_unit(g, u, unit_types::Terran_Siege_Tank_Tank_Mode);
            } else if uis(g, u, unit_types::Hero_Edmund_Duke_Siege_Mode) {
                ul::morph_unit(g, u, unit_types::Hero_Edmund_Duke_Tank_Mode);
            }
            u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
            order_done(g, u, ot_empty());
            u_unset_status_flag(g, turret, unit_t::status_flag_order_not_interruptible);
            order_done(g, turret, ot_empty());
        }
    }
}

/// bwgame.h:5493-5505 (13 lines). C++: `void order_WatchTarget(unit_t* u)`
pub fn order_WatchTarget<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = tgt(g, u);
    if !unit_can_attack_target(g, u, target) {
        let p = tpos(g, u);
        order_done(g, u, ot_pos(p));
        return;
    }
    if !vf::unit_can_see_target(g, u, target) || !unit_target_in_weapon_movement_range(g, u, target) {
        if unit_is_immovable_attacker(g, u) {
            let p = tpos(g, u);
            order_done(g, u, ot_pos(p));
            return;
        }
    }
}

/// bwgame.h:5507-5513 (7 lines). C++: `void order_PickupIdle(unit_t* u)`
pub fn order_PickupIdle<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = tgt(g, u);
    if target != NIL {
        let tp = spos(g, target);
        queue_order_front(g, u, orders::PickupTransport, ot_pu(tp, target));
        activate_next_order(g, u);
    }
}

/// bwgame.h:5515-5539 (25 lines). C++: `void order_PickupTransport(unit_t* u)`
pub fn order_PickupTransport<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = tgt(g, u);
    if target == NIL {
        order_done(g, u, ot_empty());
        return;
    }
    if !unit_can_load_target(g, u, target) {
        order_done(g, u, ot_empty());
        return;
    }
    if g.get(unit::main_order_timer, u) == 0 {
        g.set(unit::main_order_timer, u, 7);
        if unit_target_in_range(g, u, target, 1) {
            stop_unit(g, u);
            let mt = move_target(g, u);
            fm::set_next_target_waypoint(g, u, mt);
            if otype(g, target) != orders::EnterTransport && otype(g, target) != orders::Pickup4 {
                set_unit_order_3(g, target, orders::EnterTransport, u);
            }
            let tp = spos(g, target);
            queue_order_front(g, u, orders::PickupIdle, ot_pu(tp, target));
            activate_next_order(g, u);
        } else {
            move_to_target_reset(g, u, target);
        }
    }
}

/// bwgame.h:5541-5556 (16 lines). C++: `void order_MoveUnload(unit_t* u)`
pub fn order_MoveUnload<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if ostate(g, u) == 0 {
        let t = tgt(g, u);
        if t != NIL {
            let p = spos(g, t);
            set_tpos(g, u, p);
            set_tgt(g, u, NIL);
            set_ostate(g, u, 1);
        }
    }
    let p = tpos(g, u);
    if dist_to_exact(g, u, p) <= 16 {
        queue_order_front(g, u, orders::Unload, ot_empty());
        activate_next_order(g, u);
    } else {
        fm::set_unit_move_target(g, u, p);
        fm::set_next_target_waypoint(g, u, p);
    }
}

/// bwgame.h:5558-5591 (34 lines). C++: `void order_PlaceMine(unit_t* u)`
pub fn order_PlaceMine<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if ostate(g, u) == 0 {
        let target = tgt(g, u);
        if target != NIL {
            move_to_target(g, u, target);
            let tp = spos(g, target);
            fm::set_next_target_waypoint(g, u, tp);
            set_tpos(g, u, tp);
        } else {
            let p = tpos(g, u);
            fm::set_unit_move_target(g, u, p);
            fm::set_next_target_waypoint(g, u, p);
        }
        set_ostate(g, u, 1);
    } else {
        if !act::unit_can_use_tech_2(g, u, tech_types::Spider_Mines) || (unit_is_at_move_target(g, u) && u_immovable(g, u)) {
            order_done(g, u, ot_empty());
            return;
        }
        let p = tpos(g, u);
        if dist_to_exact(g, u, p) <= 20 {
            stop_unit(g, u);
            let mt = move_target(g, u);
            fm::set_next_target_waypoint(g, u, mt);
            let pos = restrict_move_target_to_valid_bounds(g, unit_types::Terran_Vulture_Spider_Mine, p);
            let owner = g.get(unit::owner, u) as i32;
            let mine = ul::create_unit(g, unit_types::Terran_Vulture_Spider_Mine, pos, owner);
            if mine != NIL {
                ul::finish_building_unit(g, mine);
                ul::complete_unit(g, mine);
                let heading: Dir = g.get(flingy::heading, u);
                ul::set_unit_heading(g, mine, heading);
                let c = g.get(unit_union::vulture_spider_mine_count, u);
                g.set(unit_union::vulture_spider_mine_count, u, c.wrapping_sub(1));
            } else {
                // display_last_error_for_player: UI only
            }
            order_done(g, u, ot_empty());
        }
    }
}

/// bwgame.h:5593-5679 (87 lines). C++: `void order_SpiderMine(unit_t* u)`
pub fn order_SpiderMine<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if ostate(g, u) == 0 {
        g.set(unit::ground_weapon_cooldown, u, 60);
        set_ostate(g, u, 1);
    }
    if ostate(g, u) == 1 {
        if g.get(unit::ground_weapon_cooldown, u) == 0 {
            let s = g.get(thingy::sprite, u);
            isc::sprite_run_anim(g, s, iscript_anims::Burrow);
            u_set_status_flag(g, u, unit_t::status_flag_no_collide);
            set_ostate(g, u, 2);
        }
    }
    if ostate(g, u) == 2 {
        let sig = g.get(flingy::order_signal, u);
        if sig & 4 != 0 {
            g.set(flingy::order_signal, u, sig & !4);
            if !u_hallucination(g, u) {
                st::set_unit_burrowed(g, u);
                st::set_unit_cloaked(g, u);
                let s = g.get(thingy::sprite, u);
                st::set_sprite_cloak_modifier(g, s, true, true, true, 0, 0);
                u_set_status_flag(g, u, unit_t::status_flag_cloaked);
                u_set_status_flag(g, u, unit_t::status_flag_requires_detector);
                g.set(unit::detected_flags, u, 0x80000000);
                g.set(unit::secondary_order_timer, u, 0);
                set_secondary_order(g, u, orders::Cloak);
            }
            set_ostate(g, u, 3);
        }
    }
    if ostate(g, u) == 3 {
        if !u_cannot_attack(g, u) {
            let range = vf::unit_target_acquisition_range(g, u).wrapping_mul(32);
            let area = square_at(g, spos(g, u), range);
            let target = uf::find_nearest_unit_3(g, u, area, |gg: &GameState<'_, M>, target: UnitId| {
                if target == u {
                    return false;
                }
                if !unit_target_is_enemy(gg, u, target) {
                    return false;
                }
                if u_invincible(gg, target) {
                    return false;
                }
                if u_grounded_building(gg, target) {
                    return false;
                }
                if u_flying(gg, target) {
                    return false;
                }
                if unit_row(gg, utype(gg, target)).unknown1 == 0xc1 {
                    return false; // hovering?
                }
                true
            });
            if target != NIL {
                set_tgt(g, u, target);
                let s = g.get(thingy::sprite, u);
                isc::sprite_run_anim(g, s, iscript_anims::UnBurrow);
                let f = g.get(sprite::flags, s);
                g.set(sprite::flags, s, f & !0x40);
                set_secondary_order(g, u, orders::Nothing);
                set_ostate(g, u, 4);
            }
        }
    }
    let target = tgt(g, u);
    if ostate(g, u) == 4 {
        let sig = g.get(flingy::order_signal, u);
        if sig & 4 != 0 {
            g.set(flingy::order_signal, u, sig & !4);
            let s = g.get(thingy::sprite, u);
            let el = unit_row(g, utype(g, u)).elevation_level;
            g.set(sprite::elevation_level, s, el);
            u_unset_status_flag(g, u, unit_t::status_flag_no_collide);
            if target != NIL {
                crappy_move_to_target(g, u, target);
                set_ostate(g, u, 5);
            } else {
                set_ostate(g, u, 1);
            }
        }
    } else if ostate(g, u) == 5 {
        fm::reset_movement_state(g, u);
        u_unset_status_flag(g, u, unit_t::status_flag_passively_cloaked);
        u_unset_status_flag(g, u, unit_t::status_flag_burrowed);
        let s = g.get(thingy::sprite, u);
        let fl = unit_row(g, utype(g, u)).flingy;
        debug_assert!((fl as usize) < g.t.flingy.len());
        let st_id = unsafe { g.t.flingy.get_unchecked(fl as usize) }.sprite as u16;
        g.set(sprite::sprite_type, s, st_id);
        if target != NIL && unit_target_in_range(g, u, target, 576) {
            crappy_move_to_target(g, u, target);
            if unit_target_in_range(g, u, target, 30) {
                let p = spos(g, u);
                set_tpos(g, u, p);
                set_tgt(g, u, NIL);
                isc::sprite_run_anim(g, s, iscript_anims::SpecialState1);
                set_ostate(g, u, 6);
            } else if unit_is_at_move_target(g, u) && u_immovable(g, u) {
                stop_unit(g, u);
                set_ostate(g, u, 1);
            }
        } else {
            stop_unit(g, u);
            set_ostate(g, u, 1);
        }
    }
    if ostate(g, u) == 6 {
        if g.get(flingy::order_signal, u) & 1 != 0 {
            kill_unit(g, u);
        }
    }
}

/// bwgame.h:5681-5708 (28 lines). C++: `void order_Critter(unit_t* u)`
pub fn order_Critter<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let st_ = ostate(g, u);
    if st_ == 0 {
        // direction_from_index(v) for v in 0..=255 is the byte itself
        let dir = lcg_rand_ranged(g, 48, 0, 255) as u8;
        let mut distance = 32;
        if uis(g, u, unit_types::Critter_Kakaru) {
            distance = lcg_rand_ranged(g, 48, 160, 640);
        }
        let d = direction_xy_2(g, dir, distance);
        let mut target_pos = xadd(spos(g, u), to_xy(g, d));
        target_pos = restrict_move_target_to_valid_bounds(g, utype(g, u), target_pos);
        set_tpos(g, u, target_pos);
        fm::set_unit_move_target(g, u, target_pos);
        set_ostate(g, u, 1);
    } else if st_ == 1 {
        if unit_is_at_move_target(g, u) {
            if uis(g, u, unit_types::Critter_Kakaru) {
                set_ostate(g, u, 0);
            } else if u_immovable(g, u) {
                g.set(unit::main_order_timer, u, 75);
                set_ostate(g, u, 2);
            } else {
                let t = lcg_rand_ranged(g, 47, 0, 75);
                g.set(unit::main_order_timer, u, if t <= 15 { 0 } else { t });
                set_ostate(g, u, 2);
            }
        }
    } else if st_ == 2 {
        if g.get(unit::main_order_timer, u) == 0 {
            set_ostate(g, u, 0);
        }
    }
}

/// bwgame.h:5710-5731 (22 lines). C++: `void order_HoldPosition(unit_t* u)`
pub fn order_HoldPosition<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if ostate(g, u) == 0 {
        stop_unit(g, u);
        let mt = move_target(g, u);
        fm::set_next_target_waypoint(g, u, mt);
        u_set_status_flag(g, u, unit_t::status_flag_ready_to_attack);
        let sub = g.get(unit::subunit, u);
        if sub != NIL {
            u_set_status_flag(g, sub, unit_t::status_flag_ready_to_attack);
        }
        set_ostate(g, u, 1);
    }
    if try_attack_something(g, u) {
        let turret = unit_turret(g, u);
        if turret == NIL || unit_is_goliath(g, utype(g, u)) {
            let p = tpos(g, u);
            fm::set_next_target_waypoint(g, u, p);
        }
    } else {
        if g.get(unit::main_order_timer, u) == 0 {
            g.set(unit::main_order_timer, u, 15);
            let target = find_acquire_random_target(g, u);
            set_tgt(g, u, target);
            if target != NIL {
                g.set(unit::order_process_timer, u, 0);
            }
        }
    }
}

/// The `find_unit_noexpand` predicate shared by order_RightClickAction and order_MoveToTargetOrder: same unit type
/// and the order position inside the unit's placement box (unsigned wrap-around compare, as in C++).
fn matches_order_position<M: Mem>(g: &GameState<'_, M>, n: UnitId, target_unit_type: UnitTypeId, pos: Xy) -> bool {
    if utype(g, n) != target_unit_type {
        return false;
    }
    let r = unit_row(g, utype(g, n));
    let np = spos(g, n);
    // int + int - unsigned >= unsigned
    if (np.x.wrapping_add(r.placement_w / 2) as u32).wrapping_sub(pos.x as u32) >= r.placement_w as u32 {
        return false;
    }
    if (np.y.wrapping_add(r.placement_h / 2) as u32).wrapping_sub(pos.y as u32) >= r.placement_h as u32 {
        return false;
    }
    true
}

/// bwgame.h:5733-5779 (47 lines). C++: `void order_RightClickAction(unit_t* u)`
pub fn order_RightClickAction<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if ostate(g, u) == 0 {
        let p = tpos(g, u);
        fm::set_unit_move_target(g, u, p);
        fm::set_next_target_waypoint(g, u, p);
        set_ostate(g, u, 1);
    } else if ostate(g, u) == 1 {
        let pos = tpos(g, u);
        if vf::unit_position_is_visible(g, u, pos) {
            let target_unit_type = g.get(unit::order_unit_type, u);
            if target_unit_type == unit_types::None {
                g.fail(ErrorFlag::Invariant, 5738);
                return;
            }
            let mut target = uf::find_unit_noexpand(g, rect_around(pos, 96), |gg: &GameState<'_, M>, n: UnitId| {
                matches_order_position(gg, n, target_unit_type, pos)
            });
            let action = default_action(g, u);
            let mut order = get_default_order(g, action, u, pos, target, unit_types::None);
            if order == orders::None {
                stop_unit(g, u);
                let mt = move_target(g, u);
                fm::set_next_target_waypoint(g, u, mt);
                order_done(g, u, ot_empty());
            } else {
                if order == orders::AttackDefault {
                    order = unit_row(g, utype(g, u)).attack_unit as OrderTypeId;
                }
                let owner = g.get(unit::owner, u) as i32;
                if act::unit_can_receive_order(g, u, order, owner) {
                    if order == orders::RallyPointUnit {
                        if unit_is_factory(g, u) {
                            if target == NIL {
                                target = u;
                            }
                            g.set(unit::building_rally_unit, u, target);
                            let tp = spos(g, target);
                            g.set_xy(unit::building_rally_pos, u, tp);
                        }
                    } else if order == orders::RallyPointTile {
                        if unit_is_factory(g, u) {
                            g.set(unit::building_rally_unit, u, NIL);
                            g.set_xy(unit::building_rally_pos, u, pos);
                        }
                    } else if target != NIL {
                        let tp = spos(g, target);
                        queue_order_front(g, u, order, ot_pu(tp, target));
                        order_done(g, u, ot_empty());
                    } else {
                        queue_order_front(g, u, order, ot_pos(pos));
                        order_done(g, u, ot_empty());
                    }
                }
            }
        }
    }
}

/// bwgame.h:5781-5818 (38 lines). C++: `void order_Patrol(unit_t* u)`
pub fn order_Patrol<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if ostate(g, u) == 0 {
        let front_is_patrol = !queue_empty(g, u) && {
            let f = g.list_front(oq(u));
            g.get(order::order_type, f) == orders::Patrol
        };
        if queue_empty(g, u) || !front_is_patrol {
            let (p, tu) = (tpos(g, u), tgt(g, u));
            set_queued_order(g, u, true, orders::Patrol, ot_pu(p, tu));
            activate_next_order(g, u);
            let sp = spos(g, u);
            queue_order_back(g, u, orders::Patrol, ot_pos(sp));
            return;
        }
    }
    if attack_move_movement(g, u, false) {
        if g.get(unit::main_order_timer, u) == 0 {
            g.set(unit::main_order_timer, u, 15);
            if uis(g, u, unit_types::Terran_Medic) && tgt(g, u) == NIL {
                let target = st::find_medic_target(g, u);
                if target != NIL {
                    let p = tpos(g, u);
                    queue_order_front(g, u, orders::Patrol, ot_pos(p));
                    let tp = spos(g, target);
                    queue_order_front(g, u, orders::MedicHeal, ot_pu(tp, target));
                    g.set(unit::auto_target_unit, u, NIL);
                    order_done(g, u, ot_empty());
                    u_set_status_flag(g, u, unit_t::status_flag_ready_to_attack);
                    let sub = g.get(unit::subunit, u);
                    if sub != NIL {
                        u_set_status_flag(g, sub, unit_t::status_flag_ready_to_attack);
                    }
                    return;
                }
            }
            if !unit_is_at_move_target(g, u) {
                attack_move_acquire_target(g, u, false);
            } else {
                if u_immovable(g, u) {
                    let p = tpos(g, u);
                    queue_order_back(g, u, orders::Patrol, ot_pos(p));
                } else {
                    let sp = spos(g, u);
                    queue_order_back(g, u, orders::Patrol, ot_pos(sp));
                }
                u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
                order_done(g, u, ot_empty());
            }
        }
    }
}

/// bwgame.h:5849-5861 (13 lines). C++: `void order_TowerGuard(unit_t* u)`
pub fn order_TowerGuard<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if unit_is_disabled(g, u) {
        return;
    }
    if g.get(unit::main_order_timer, u) == 0 {
        g.set(unit::main_order_timer, u, 15);
        let target = find_acquire_random_target(g, u);
        set_tgt(g, u, target);
        if target != NIL {
            set_unit_order_3(g, u, orders::TowerAttack, target);
            u_set_status_flag(g, u, unit_t::status_flag_ready_to_attack);
            let sub = g.get(unit::subunit, u);
            if sub != NIL {
                u_set_status_flag(g, sub, unit_t::status_flag_ready_to_attack);
            }
        }
    }
}

/// bwgame.h:5863-5870 (8 lines). C++: `void order_TowerAttack(unit_t* u)`
pub fn order_TowerAttack<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if unit_is_disabled(g, u) || !try_attack_something(g, u) {
        order_done(g, u, ot_empty());
    } else {
        let p = spos(g, u);
        fm::set_unit_move_target(g, u, p);
        let t = tpos(g, u);
        fm::set_next_target_waypoint(g, u, t);
    }
}

/// bwgame.h:5955-5986 (32 lines). C++: `void order_MoveToTargetOrder(unit_t* u)`
pub fn order_MoveToTargetOrder<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if ostate(g, u) == 0 {
        if u_can_move(g, u) {
            let p = tpos(g, u);
            fm::set_unit_move_target(g, u, p);
            fm::set_next_target_waypoint(g, u, p);
        }
        set_ostate(g, u, 1);
    } else {
        let owner = g.get(unit::owner, u) as i32;
        let pos = tpos(g, u);
        if vf::player_position_is_visible(g, owner, pos) {
            let out = g.get(unit::order_unit_type, u);
            let target = uf::find_unit_noexpand(g, rect_around(pos, 96), |gg: &GameState<'_, M>, n: UnitId| {
                matches_order_position(gg, n, out, pos)
            });
            if target != NIL {
                let mut order = orow(g, otype(g, u)).target_order as OrderTypeId;
                if order == orders::AttackDefault {
                    order = unit_row(g, utype(g, u)).attack_unit as OrderTypeId;
                    let turret = unit_turret(g, u);
                    if turret != NIL {
                        let ta = unit_row(g, utype(g, turret)).attack_unit as OrderTypeId;
                        let tp = spos(g, target);
                        queue_order_front(g, turret, ta, ot_pu(tp, target));
                        order_done(g, turret, ot_empty());
                    }
                }
                let tp = spos(g, target);
                queue_order_front(g, u, order, ot_pu(tp, target));
            }
            order_done(g, u, ot_empty());
        }
    }
}

/// bwgame.h:5988-5994 (7 lines). C++: `void order_PickupBunker(unit_t* u)`
pub fn order_PickupBunker<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = tgt(g, u);
    if target != NIL && unit_can_load_target(g, u, target) {
        set_unit_order_3(g, target, orders::EnterTransport, u);
    }
    order_done(g, u, ot_empty());
}

/// bwgame.h:6653-6663 (11 lines). C++: `void order_AttackFixedRange(unit_t* u)`
pub fn order_AttackFixedRange<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    attack_unit_reacquire_target(g, u);
    let target = tgt(g, u);
    if target != NIL {
        let tp = spos(g, target);
        set_tpos(g, u, tp);
    }
    if !unit_can_attack_target(g, u, target) || !unit_target_in_weapon_movement_range(g, u, target) {
        order_done(g, u, ot_empty());
        return;
    }
    let p = tpos(g, u);
    fm::set_next_target_waypoint(g, u, p);
    attack_unit_fire_weapon(g, u);
}

/// bwgame.h:6724-6760 (37 lines). C++: `void order_EnterNydusCanal(unit_t* u)`
pub fn order_EnterNydusCanal<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = tgt(g, u);
    if target == NIL || !unit_can_enter_nydus(g, u, target) {
        order_done(g, u, ot_empty());
        return;
    }
    let mut exit = if unit_is_nydus(g, utype(g, target)) { g.get(building_union::nydus_exit, target) } else { NIL };
    if exit == NIL {
        exit = target;
    }
    if ostate(g, u) == 0 {
        move_to_target_reset(g, u, target);
        set_ostate(g, u, 1);
    } else if ostate(g, u) == 1 {
        if unit_is_at_move_target(g, u) {
            if u_immovable(g, u) {
                order_done(g, u, ot_empty());
            } else {
                set_ostate(g, u, 2);
            }
        }
    }
    if ostate(g, u) == 2 {
        ul::hide_unit(g, u, false);
        let prev_pos = spos(g, u);
        let ep = spos(g, exit);
        ul::move_unit(g, u, ep);
        let (res, pos) = ul::find_unit_placement_2(g, u, ep, false);
        if res {
            // play_sound(19, ...): no state effect
            ul::move_unit(g, u, pos);
            ul::refresh_unit_position(g, u);
            order_done(g, u, ot_empty());
        } else {
            ul::move_unit(g, u, prev_pos);
            ul::refresh_unit_position(g, u);
        }
    }
}

/// bwgame.h:6860-6896 (37 lines). C++: `void order_SuicideUnit(unit_t* u)`
pub fn order_SuicideUnit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = tgt(g, u);
    if target == NIL {
        order_done(g, u, ot_empty());
        return;
    }
    if !unit_can_attack_target(g, u, target) {
        let tp = spos(g, target);
        set_unit_order_4(g, u, orders::Move, tp);
        return;
    }
    if ostate(g, u) == 0 {
        move_to_target(g, u, target);
        set_ostate(g, u, 1);
    }
    if ostate(g, u) == 1 {
        if (unit_is_at_move_target(g, u) && u_immovable(g, u)) || unit_target_in_range(g, u, target, 4) {
            stop_unit(g, u);
            let r = wrow(g, weapon_types::Suicide_Infested_Terran).outer_splash_radius;
            if !unit_target_in_range(g, u, target, r) {
                order_done(g, u, ot_empty());
                return;
            }
            set_tgt(g, u, u);
            let s = g.get(thingy::sprite, u);
            isc::sprite_run_anim(g, s, iscript_anims::SpecialState1);
            u_set_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
            set_ostate(g, u, 2);
        } else {
            if unit_target_in_range(g, u, target, 256) && u_movement_flag(g, target, 2) {
                crappy_move_to_target(g, u, target);
            } else {
                try_follow_unit(g, u, target);
            }
        }
    }
    if ostate(g, u) == 2 {
        if g.get(flingy::order_signal, u) & 1 != 0 {
            u_set_status_flag(g, u, unit_t::status_flag_lifetime_expired);
            kill_unit(g, u);
        }
    }
}

/// bwgame.h:6898-6922 (25 lines). C++: `void order_SuicideLocation(unit_t* u)`
pub fn order_SuicideLocation<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if ostate(g, u) == 0 {
        let p = tpos(g, u);
        fm::set_unit_move_target(g, u, p);
        fm::set_next_target_waypoint(g, u, p);
        set_ostate(g, u, 1);
    }
    if ostate(g, u) == 1 {
        if unit_is_at_move_target(g, u) {
            let p = tpos(g, u);
            if u_immovable(g, u) && dist_to_exact(g, u, p) > wrow(g, weapon_types::Suicide_Infested_Terran).outer_splash_radius {
                order_done(g, u, ot_empty());
                return;
            }
            set_tgt(g, u, u);
            let s = g.get(thingy::sprite, u);
            isc::sprite_run_anim(g, s, iscript_anims::SpecialState1);
            u_set_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
            set_ostate(g, u, 2);
        }
    }
    if ostate(g, u) == 2 {
        if g.get(flingy::order_signal, u) & 1 != 0 {
            u_set_status_flag(g, u, unit_t::status_flag_lifetime_expired);
            kill_unit(g, u);
        }
    }
}

/// bwgame.h:6924-6931 (8 lines). C++: `void order_SuicideHoldPosition(unit_t* u)`
pub fn order_SuicideHoldPosition<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if ostate(g, u) == 0 {
        stop_unit(g, u);
        let mt = move_target(g, u);
        fm::set_next_target_waypoint(g, u, mt);
        set_ostate(g, u, 1);
    }
    if !queue_empty(g, u) {
        activate_next_order(g, u);
    }
}

/// bwgame.h:6933-6935 (3 lines). C++: `void order_QueenHoldPosition(unit_t* u)`
pub fn order_QueenHoldPosition<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    order_SuicideHoldPosition(g, u);
}

/// bwgame.h:7224-7234 (11 lines). C++: `void order_Carrier(unit_t* u)`
pub fn order_Carrier<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let range = vf::unit_target_acquisition_range(g, u).wrapping_mul(32);
    if carrier_reaver_attack(g, u, range, 0) {
        let fighter = release_fighter(g, u);
        if fighter != NIL {
            let sp = unit_row(g, utype(g, fighter)).shield_points.wrapping_shl(8);
            g.set(unit::shield_points, fighter, sp);
            let fs = g.get(thingy::sprite, fighter);
            let us = g.get(thingy::sprite, u);
            let el = g.get(sprite::elevation_level, us);
            g.set(sprite::elevation_level, fs, el.wrapping_sub(1));
            let attack_unit = unit_row(g, utype(g, fighter)).attack_unit as OrderTypeId;
            let t = tgt(g, u);
            set_unit_order_3(g, fighter, attack_unit, t);
            g.set(unit::main_order_timer, u, 7);
        }
    }
}

/// bwgame.h:7236-7241 (6 lines). C++: `void order_CarrierStop(unit_t* u)`
pub fn order_CarrierStop<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    stop_unit(g, u);
    let mt = move_target(g, u);
    fm::set_next_target_waypoint(g, u, mt);
    return_interceptors(g, u);
    let t = tgt(g, u);
    set_unit_order_3(g, u, orders::Carrier, t);
}

/// bwgame.h:7243-7260 (18 lines). C++: `void order_CarrierAttack(unit_t* u)`
pub fn order_CarrierAttack<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = tgt(g, u);
    if target == NIL {
        order_done(g, u, ot_empty());
        return;
    }
    if !unit_can_attack_target(g, u, target) {
        let p = tpos(g, u);
        set_unit_order_4(g, u, orders::Move, p);
        return;
    }
    let ready_to_attack = u_ready_to_attack(g, u);
    let flag_8 = u_status_flag(g, u, unit_t::status_flag_8);
    interceptors_attack(g, u);
    queue_order_front(g, u, orders::CarrierFight, ot_unit(target));
    activate_next_order(g, u);
    u_set_status_flag_2(g, u, unit_t::status_flag_ready_to_attack, ready_to_attack);
    u_set_status_flag_2(g, u, unit_t::status_flag_8, flag_8);
}

/// order_InterceptorAttack's `set_interceptor_move_target` lambda.
fn set_interceptor_move_target<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, mult: i32) {
    let x = lcg_rand_ranged(g, 11, -127, 128).wrapping_mul(mult);
    let y = lcg_rand_ranged(g, 11, -127, 128).wrapping_mul(mult);
    let tp = tpos(g, u);
    let mut pos = Xy { x: tp.x.wrapping_add(x), y: tp.y.wrapping_add(y) };
    let r = unit_row(g, utype(g, u));
    // dimensions = {from: (left, up), to: (right, down)}
    let (dl, du, dr, dd) = (r.dim_left, r.dim_up, r.dim_right, r.dim_down);
    let mw = g.get0(game::map_width) as i32;
    let mh = g.get0(game::map_height) as i32;
    if pos.x < dl || pos.x >= mw.wrapping_sub(dr) {
        pos.x = tp.x.wrapping_sub(x);
    }
    if pos.y < du || pos.y >= mh.wrapping_sub(dd) {
        pos.y = tp.y.wrapping_sub(y);
    }
    pos = restrict_move_target_to_valid_bounds(g, utype(g, u), pos);
    fm::set_unit_move_target(g, u, pos);
    fm::set_next_target_waypoint(g, u, pos);
}

/// bwgame.h:7262-7334 (73 lines). C++: `void order_InterceptorAttack(unit_t* u)`
pub fn order_InterceptorAttack<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !unit_is_fighter(g, utype(g, u)) {
        g.fail(ErrorFlag::Invariant, 7264);
        return;
    }
    let parent = g.get(unit_union::fighter_parent, u);
    let shield_cap = unit_row(g, utype(g, u)).shield_points.wrapping_shl(8);
    if parent != NIL && g.get(unit::shield_points, u) < shield_cap / 4 {
        set_unit_order(g, u, orders::InterceptorReturn);
        return;
    }
    let mut target = tgt(g, u);
    if target == NIL || u_invincible(g, target) {
        if !unit_autoattack(g, u) {
            set_unit_order(g, u, orders::InterceptorReturn);
            return;
        }
        target = tgt(g, u);
    }
    let tp = spos(g, target);
    set_tpos(g, u, tp);
    if parent != NIL {
        let range = vf::unit_target_acquisition_range(g, parent).wrapping_add(2).wrapping_mul(32);
        if !unit_target_in_range(g, parent, target, range.wrapping_add(unit_target_movement_range(g, parent, target))) {
            set_unit_order(g, u, orders::InterceptorReturn);
            return;
        }
    }

    if ostate(g, u) == 0 {
        if parent == NIL {
            kill_unit(g, u);
            return;
        }
        // play_sound(616, u): no state effect
        set_interceptor_move_target(g, u, 3);
        g.set(unit::main_order_timer, u, 15);
        set_ostate(g, u, 1);
    } else if ostate(g, u) == 1 {
        if g.get(unit::main_order_timer, u) == 0 {
            let s = g.get(thingy::sprite, u);
            let el = g.get(sprite::elevation_level, s);
            g.set(sprite::elevation_level, s, el.wrapping_add(2));
            set_ostate(g, u, 3);
        }
    }
    if ostate(g, u) == 3 {
        if unit_target_in_weapon_movement_range(g, u, target) {
            attack_unit_fire_weapon(g, u);
        }
        let r = 50i32.wrapping_add(unit_target_movement_range(g, u, target));
        if unit_target_in_range(g, u, target, r) {
            set_interceptor_move_target(g, u, 1);
            set_ostate(g, u, 4);
        } else {
            let p = tpos(g, u);
            fm::set_unit_move_target(g, u, p);
            fm::set_next_target_waypoint(g, u, p);
        }
    } else if ostate(g, u) == 4 {
        let mt = move_target(g, u);
        if dist_to_exact(g, u, mt) <= 50 {
            set_interceptor_move_target(g, u, 2);
            set_ostate(g, u, 5);
        }
    } else if ostate(g, u) == 5 {
        let mt = move_target(g, u);
        if dist_to_exact(g, u, mt) <= 50 {
            let p = tpos(g, u);
            fm::set_unit_move_target(g, u, p);
            fm::set_next_target_waypoint(g, u, p);
            set_ostate(g, u, 3);
        }
    }
}

/// bwgame.h:7336-7368 (33 lines). C++: `void order_InterceptorReturn(unit_t* u)`
pub fn order_InterceptorReturn<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !unit_is_fighter(g, utype(g, u)) {
        g.fail(ErrorFlag::Invariant, 7338);
        return;
    }
    let parent = g.get(unit_union::fighter_parent, u);
    if parent == NIL {
        kill_unit(g, u);
        return;
    }
    if ostate(g, u) == 0 {
        let pp = spos(g, parent);
        if dist_to_exact(g, u, pp) <= 60 {
            set_ostate(g, u, 1);
            if uis(g, u, unit_types::Protoss_Interceptor) {
                let us = g.get(thingy::sprite, u);
                let ps = g.get(thingy::sprite, parent);
                let el = g.get(sprite::elevation_level, ps);
                g.set(sprite::elevation_level, us, el.wrapping_sub(2));
            }
        }
    }
    let pp = spos(g, parent);
    if dist_to_exact(g, u, pp) <= 10 {
        let pt = utype(g, parent);
        // carrier and reaver parents use the same union member; the C++ branches are identical operations
        if unit_is_carrier(g, pt) || unit_is_reaver(g, pt) {
            g.list_remove(outside_units(parent), unit_union::fighter_link, u);
            let oc = g.get(unit_union::carrier_outside_count, parent);
            g.set(unit_union::carrier_outside_count, parent, oc.wrapping_sub(1));
            g.list_push_front(inside_units(parent), unit_union::fighter_link, u);
            let ic = g.get(unit_union::carrier_inside_count, parent);
            g.set(unit_union::carrier_inside_count, parent, ic.wrapping_add(1));
        }
        g.set(unit_union::fighter_is_outside, u, false);
        ul::hide_unit(g, u, true);
        set_unit_order(g, u, orders::Nothing);
    } else {
        fm::set_unit_move_target(g, u, pp);
        fm::set_next_target_waypoint(g, u, pp);
    }
}

/// bwgame.h:7396-7413 (18 lines). C++: `void order_Reaver(unit_t* u)`
pub fn order_Reaver<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !unit_is_reaver(g, utype(g, u)) {
        g.fail(ErrorFlag::Invariant, 7397);
        return;
    }
    let range = vf::unit_target_acquisition_range(g, u).wrapping_mul(32);
    if carrier_reaver_attack(g, u, range, range.wrapping_mul(2)) {
        let p = tpos(g, u);
        fm::set_next_target_waypoint(g, u, p);
        let ntw = g.get_xy(flingy::next_target_waypoint, u);
        let want = xy_direction_2(g, xsub(ntw, spos(g, u)));
        // size_t subtraction of the two direction indices (unsigned wrap)
        let hd = g.get(flingy::heading, u) as u32;
        if hd.wrapping_sub(want as u32) <= 1 {
            if !u_cannot_attack(g, u) && g.get(unit_union::carrier_outside_count, u) == 0 {
                let fighter = release_fighter(g, u);
                if fighter != NIL {
                    let attack_unit = unit_row(g, utype(g, fighter)).attack_unit as OrderTypeId;
                    let t = tgt(g, u);
                    set_unit_order_3(g, fighter, attack_unit, t);
                    g.set(unit::main_order_timer, u, 60);
                }
            }
        } else {
            g.set(unit::order_process_timer, u, 0);
        }
    }
}

/// bwgame.h:7415-7431 (17 lines). C++: `void order_ReaverAttack(unit_t* u)`
pub fn order_ReaverAttack<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = tgt(g, u);
    if target == NIL {
        order_done(g, u, ot_empty());
        return;
    }
    if !unit_can_attack_target(g, u, target) {
        let p = tpos(g, u);
        set_unit_order_4(g, u, orders::Move, p);
        return;
    }
    let ready_to_attack = u_ready_to_attack(g, u);
    let flag_8 = u_status_flag(g, u, unit_t::status_flag_8);
    queue_order_front(g, u, orders::ReaverFight, ot_unit(target));
    activate_next_order(g, u);
    u_set_status_flag_2(g, u, unit_t::status_flag_ready_to_attack, ready_to_attack);
    u_set_status_flag_2(g, u, unit_t::status_flag_8, flag_8);
}

/// bwgame.h:7433-7473 (41 lines). C++: `void order_ScarabAttack(unit_t* u)`
pub fn order_ScarabAttack<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = tgt(g, u);
    if ostate(g, u) == 0 {
        ul::set_remove_timer(g, u, 90);
        u_set_status_flag(g, u, unit_t::status_flag_no_collide);
        g.set(unit::main_order_timer, u, 7);
        if target != NIL {
            move_to_target(g, u, target);
        } else {
            let p = tpos(g, u);
            fm::set_unit_move_target(g, u, p);
            fm::set_next_target_waypoint(g, u, p);
        }
        set_ostate(g, u, 2);
    } else if ostate(g, u) == 2 || ostate(g, u) == 3 {
        if ostate(g, u) == 2 {
            if g.get(unit::main_order_timer, u) == 0 {
                u_unset_status_flag(g, u, unit_t::status_flag_no_collide);
                set_ostate(g, u, 3);
            }
        }
        let is_at_target;
        if target != NIL {
            if unit_target_in_range(g, u, target, 256) && u_movement_flag(g, target, 2) {
                crappy_move_to_target(g, u, target);
            } else {
                try_follow_unit(g, u, target);
            }
            let w = unit_row(g, utype(g, u)).ground_weapon as WeaponTypeId;
            if w == weapon_types::None {
                g.fail(ErrorFlag::Invariant, 7461);
                return;
            }
            is_at_target = unit_target_in_range(g, u, target, wrow(g, w).inner_splash_radius / 2);
        } else {
            is_at_target = unit_is_at_move_target(g, u);
        }
        if is_at_target {
            let p = spos(g, u);
            set_tpos(g, u, p);
            let s = g.get(thingy::sprite, u);
            isc::sprite_run_anim(g, s, iscript_anims::SpecialState1);
            set_ostate(g, u, 6);
        }
    } else if ostate(g, u) == 6 {
        if g.get(flingy::order_signal, u) & 1 != 0 {
            u_set_status_flag(g, u, unit_t::status_flag_lifetime_expired);
            kill_unit(g, u);
        }
    }
}

/// bwgame.h:7475-7483 (9 lines). C++: `void order_ReaverStop(unit_t* u)`
pub fn order_ReaverStop<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !unit_is_reaver(g, utype(g, u)) {
        g.fail(ErrorFlag::Invariant, 7476);
        return;
    }
    stop_unit(g, u);
    let mt = move_target(g, u);
    fm::set_next_target_waypoint(g, u, mt);
    let mut n = g.list_front(outside_units(u));
    while n != NIL {
        set_unit_order(g, n, orders::SelfDestructing);
        n = g.link_next(unit_union::fighter_link, n);
    }
    let t = tgt(g, u);
    set_unit_order_3(g, u, orders::Reaver, t);
}

/// bwgame.h:7485-7533 (49 lines). C++: `void order_RechargeShieldsUnit(unit_t* u)`
pub fn order_RechargeShieldsUnit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = tgt(g, u);
    if target == NIL || g.get(unit::energy, target) == 0 || unit_is_disabled(g, target) {
        order_done(g, u, ot_empty());
        return;
    }
    if ostate(g, u) == 0 {
        move_to_target_reset(g, u, target);
        set_ostate(g, u, 1);
    } else if ostate(g, u) == 1 {
        if unit_is_at_move_target(g, u) {
            if u_immovable(g, u) {
                order_done(g, u, ot_empty());
                return;
            }
            stop_unit(g, u);
            let mt = move_target(g, u);
            fm::set_next_target_waypoint(g, u, mt);
            set_ostate(g, u, 2);
        } else if unit_target_in_range(g, u, target, 128) {
            stop_unit(g, u);
            let mt = move_target(g, u);
            fm::set_next_target_waypoint(g, u, mt);
            set_ostate(g, u, 2);
        }
    }
    if ostate(g, u) == 2 {
        set_secondary_order(g, target, orders::ShieldBattery);
        si::create_sized_image(g, u, enums::image_types::IMAGEID_Recharge_Shields_Small, false, 0);
        queue_order_front(g, u, orders::RechargeShieldsUnitRemoveOverlay, ot_empty());
        set_ostate(g, u, 3);
    }
    if ostate(g, u) == 3 {
        if tgt(g, target) == NIL {
            set_tgt(g, target, u);
        }
        let max_shield = unit_row(g, utype(g, u)).shield_points.wrapping_shl(8);
        let mut shield_recharge = max_shield.wrapping_sub(g.get(unit::shield_points, u));
        if shield_recharge > 5 << 8 {
            shield_recharge = 5 << 8;
        }
        let mut energy_cost = shield_recharge / 2;
        let te = g.get(unit::energy, target);
        if energy_cost > te {
            energy_cost = te;
            shield_recharge = energy_cost.wrapping_mul(2);
        }
        let new_shield = g.get(unit::shield_points, u).wrapping_add(shield_recharge);
        set_unit_shield_points(g, u, new_shield);
        g.set(unit::energy, target, te.wrapping_sub(energy_cost));

        if g.get(unit::shield_points, u) >= max_shield || g.get(unit::energy, target) == 0 {
            if tgt(g, target) == u {
                set_tgt(g, target, NIL);
            }
            order_done(g, u, ot_empty());
        }
    }
}

/// bwgame.h:7535-7540 (6 lines). C++: `void order_RechargeShieldsUnitRemoveOverlay(unit_t* u)`
pub fn order_RechargeShieldsUnitRemoveOverlay<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    si::destroy_image_from_to_2(g, u, enums::image_types::IMAGEID_Recharge_Shields_Small, enums::image_types::IMAGEID_Recharge_Shields_Large);
    if queue_empty(g, u) {
        let rti = unit_row(g, utype(g, u)).return_to_idle as OrderTypeId;
        set_queued_order(g, u, false, rti, ot_empty());
    }
    u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
    order_done(g, u, ot_empty());
}

/// bwgame.h:7542-7553 (12 lines). C++: `void order_RechargeShieldsBattery(unit_t* u)`
pub fn order_RechargeShieldsBattery<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = tgt(g, u);
    set_secondary_order(g, u, orders::ShieldBattery);
    if target != NIL && unit_can_use_shield_battery(g, target, u) {
        set_unit_order_3(g, target, orders::Follow, u);
    } else {
        let area = square_at(g, tpos(g, u), 128);
        let mut s = fs_open(g, area, false);
        loop {
            let n = fs_next(g, &mut s);
            if n == NIL {
                break;
            }
            if unit_can_use_shield_battery(g, n, u) {
                set_unit_order_3(g, n, orders::Follow, u);
            }
        }
        fs_close(g, &s);
    }
    order_done(g, u, ot_empty());
}

/// bwgame.h:7610-7621 (12 lines). C++: `void order_Neutral(unit_t* u)`
pub fn order_Neutral<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = g.get(unit::auto_target_unit, u);
    if target != NIL {
        g.set(unit::auto_target_unit, u, NIL);
        if !us_hidden(g, target) && !vf::unit_target_is_undetected(g, u, target) && g.get(unit::owner, target) != g.get(unit::owner, u) {
            let uo = g.get(unit::owner, u) as u32;
            let to = g.get(unit::owner, target) as u32;
            g.set(player::controller, uo, player_controller_computer_game());
            g.set_at(player::alliances, uo, to.min(11), 0u8);
            g.set_at(player::alliances, to, uo.min(11), 0u8);
            // C++ error("a neutral unit attacked something ... not supported yet")
            g.fail(ErrorFlag::Invariant, 7617);
        }
    }
}
#[inline(always)]
fn player_controller_computer_game() -> i32 {
    enums::player_t::controller_computer_game
}

/// bwgame.h:7623-8151 (529 lines). C++: `void execute_main_order(unit_t* u)`
pub fn execute_main_order<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    // first switch: orders that run before the disabled / process-timer gates
    match otype(g, u) {
        orders::Die => {
            ul::order_Die(g, u);
            return;
        }
        orders::IncompleteWarping => {
            obp::order_IncompleteWarping(g, u);
            return;
        }
        orders::NukeTrack => {
            st::order_NukeTrack(g, u);
            return;
        }
        orders::WarpIn => {
            g.fail(ErrorFlag::Order, orders::WarpIn as u32);
            return;
        }
        _ => {}
    }

    if unit_is_disabled(g, u) || (!u_can_move(g, u) && u_cannot_attack(g, u)) {
        if g.get(unit::main_order_timer, u) == 0 {
            g.set(unit::main_order_timer, u, 15);
        }
        if unit_is_disabled(g, u) {
            return;
        }
    }

    // second switch: per-frame orders (no process timer)
    match otype(g, u) {
        orders::TurretGuard => order_TurretGuard(g, u),
        orders::TurretAttack => order_TurretAttack(g, u),
        orders::DroneBuild => obp::order_DroneBuild(g, u),
        orders::PlaceBuilding => ow::order_PlaceBuilding(g, u),
        orders::PlaceProtossBuilding => obp::order_PlaceProtossBuilding(g, u),
        orders::ConstructingBuilding => ow::order_ConstructingBuilding(g, u),
        orders::Repair => ow::order_Repair(g, u),
        orders::ZergBirth => obp::order_ZergBirth(g, u),
        orders::ZergUnitMorph => obp::order_ZergUnitMorph(g, u),
        orders::IncompleteBuilding => ow::order_IncompleteBuilding(g, u),
        orders::IncompleteMorphing => obp::order_IncompleteMorphing(g, u),
        orders::ScarabAttack => order_ScarabAttack(g, u),
        orders::RechargeShieldsUnit => order_RechargeShieldsUnit(g, u),
        orders::BuildingLand => obp::order_BuildingLand(g, u),
        orders::BuildingLiftoff => obp::order_BuildingLiftoff(g, u),
        orders::ResearchTech => obp::order_ResearchTech(g, u),
        orders::Upgrade => obp::order_Upgrade(g, u),
        orders::GatheringInterrupted => ow::order_GatheringInterrupted(g, u),
        orders::GatherWaitInterrupted => ow::order_GatherWaitInterrupted(g, u),
        orders::RechargeShieldsUnitRemoveOverlay => order_RechargeShieldsUnitRemoveOverlay(g, u),
        orders::Sieging => order_Sieging(g, u),
        orders::Unsieging => order_Unsieging(g, u),
        orders::ArchonWarp => obp::order_ArchonWarp(g, u),
        orders::CompletingArchonSummon => st::order_CompletingArchonSummon(g, u),
        orders::NukeTrain => st::order_NukeTrain(g, u),
        orders::InitializeArbiter => obp::order_InitializeArbiter(g, u),
        orders::ResetCollision => order_ResetCollision(g, u),
        orders::ResetHarvestCollision => ow::order_ResetHarvestCollision(g, u),
        orders::CTFCOP2 => g.fail(ErrorFlag::Order, orders::CTFCOP2 as u32),
        orders::SelfDestructing => order_SelfDestructing(g, u),
        orders::Critter => order_Critter(g, u),
        orders::MedicHeal => st::order_MedicHeal(g, u),
        orders::HealMove => st::order_HealMove(g, u),
        orders::MedicHoldPosition => st::order_MedicHoldPosition(g, u),
        orders::MedicHealToIdle => st::order_MedicHealToIdle(g, u),
        orders::DarkArchonMeld => st::order_DarkArchonMeld(g, u),
        _ => {}
    }

    // 1-in-8 process timer (docs/gpu_engine_design.md section 4: kept exactly)
    let t = g.get(unit::order_process_timer, u);
    if t != 0 {
        g.set(unit::order_process_timer, u, t.wrapping_sub(1));
        return;
    }
    g.set(unit::order_process_timer, u, 8);

    // third switch: timed orders
    match otype(g, u) {
        orders::Stop => order_Stop(g, u),
        orders::Guard => order_Guard(g, u),
        orders::PlayerGuard => order_PlayerGuard(g, u),
        orders::BunkerGuard => g.fail(ErrorFlag::Order, orders::BunkerGuard as u32),
        orders::Move => order_Move(g, u),
        orders::ReaverStop => order_ReaverStop(g, u),
        orders::MoveToAttack => order_MoveToTargetOrder(g, u),
        orders::AttackUnit => order_AttackUnit(g, u),
        orders::AttackFixedRange => order_AttackFixedRange(g, u),
        orders::Hover => g.fail(ErrorFlag::Order, orders::Hover as u32),
        orders::AttackMove => order_AttackMove(g, u),
        orders::InfestedCommandCenter => st::order_InfestedCommandCenter(g, u),
        orders::UnusedNothing => g.fail(ErrorFlag::Order, orders::UnusedNothing as u32),
        orders::UnusedPowerup => g.fail(ErrorFlag::Order, orders::UnusedPowerup as u32),
        orders::TowerGuard => order_TowerGuard(g, u),
        orders::TowerAttack => order_TowerAttack(g, u),
        orders::SpiderMine => order_SpiderMine(g, u),
        orders::StayInRange => order_StayInRange(g, u),
        orders::Nothing => order_Nothing(g, u),
        orders::DroneStartBuild => obp::order_DroneStartBuild(g, u),
        orders::CastInfestation => st::order_CastInfestation(g, u),
        orders::MoveToInfest => order_MoveToTargetOrder(g, u),
        orders::InfestingCommandCenter => st::order_InfestingCommandCenter(g, u),
        orders::MoveToRepair => order_MoveToTargetOrder(g, u),
        orders::PlaceAddon => obp::order_PlaceAddon(g, u),
        orders::ZergBuildingMorph => obp::order_ZergBuildingMorph(g, u),
        orders::BuildNydusExit => obp::order_BuildNydusExit(g, u),
        orders::EnterNydusCanal => order_EnterNydusCanal(g, u),
        orders::IncompleteWarping => g.fail(ErrorFlag::Order, orders::IncompleteWarping as u32),
        orders::Follow => order_Follow(g, u),
        orders::Carrier => order_Carrier(g, u),
        orders::ReaverCarrierMove => order_Move(g, u),
        orders::CarrierStop => order_CarrierStop(g, u),
        orders::CarrierAttack => order_CarrierAttack(g, u),
        orders::CarrierMoveToAttack => order_MoveToTargetOrder(g, u),
        orders::CarrierIgnore2 => g.fail(ErrorFlag::Order, orders::CarrierIgnore2 as u32),
        orders::CarrierFight => order_Carrier(g, u),
        orders::CarrierHoldPosition => order_Carrier(g, u),
        orders::Reaver => order_Reaver(g, u),
        orders::ReaverAttack => order_ReaverAttack(g, u),
        orders::ReaverMoveToAttack => order_MoveToTargetOrder(g, u),
        orders::ReaverFight => order_Reaver(g, u),
        orders::ReaverHoldPosition => order_Reaver(g, u),
        orders::InterceptorAttack => order_InterceptorAttack(g, u),
        orders::RechargeShieldsBattery => order_RechargeShieldsBattery(g, u),
        orders::InterceptorReturn => order_InterceptorReturn(g, u),
        orders::DroneLand => obp::order_DroneLand(g, u),
        orders::DroneLiftOff => g.fail(ErrorFlag::Order, orders::DroneLiftOff as u32),
        orders::LiftingOff => obp::order_LiftingOff(g, u),
        orders::Larva => obp::order_Larva(g, u),
        orders::Harvest1 => ow::order_MoveToGas(g, u),
        orders::Harvest2 => order_MoveToTargetOrder(g, u),
        orders::MoveToGas => ow::order_MoveToGas(g, u),
        orders::WaitForGas => ow::order_WaitForGas(g, u),
        orders::HarvestGas => ow::order_HarvestGas(g, u),
        orders::ReturnGas => ow::order_ReturnGas(g, u),
        orders::MoveToMinerals => ow::order_MoveToMinerals(g, u),
        orders::WaitForMinerals => ow::order_WaitForMinerals(g, u),
        orders::MiningMinerals => ow::order_MiningMinerals(g, u),
        orders::ReturnMinerals => ow::order_ReturnMinerals(g, u),
        orders::EnterTransport => order_EnterTransport(g, u),
        orders::PickupIdle => order_PickupIdle(g, u),
        orders::PickupTransport => order_PickupTransport(g, u),
        orders::PickupBunker => order_PickupBunker(g, u),
        orders::Pickup4 => g.fail(ErrorFlag::Order, orders::Pickup4 as u32),
        orders::WatchTarget => order_WatchTarget(g, u),
        orders::InitCreepGrowth => obp::order_InitCreepGrowth(g, u),
        orders::HoldPosition => order_HoldPosition(g, u),
        orders::QueenHoldPosition => order_QueenHoldPosition(g, u),
        orders::Unload => order_Unload(g, u),
        orders::MoveUnload => order_MoveUnload(g, u),
        orders::FireYamatoGun => st::order_Spell(g, u),
        orders::MoveToFireYamatoGun => order_MoveToTargetOrder(g, u),
        orders::CastLockdown => st::order_Spell(g, u),
        orders::Burrowing => st::order_Burrowing(g, u),
        orders::Burrowed => st::order_Burrowed(g, u),
        orders::Unburrowing => st::order_Unburrowing(g, u),
        orders::CastDarkSwarm => st::order_Spell(g, u),
        orders::CastParasite => st::order_Spell(g, u),
        orders::CastSpawnBroodlings => st::order_Spell(g, u),
        orders::CastEMPShockwave => st::order_Spell(g, u),
        orders::NukeLaunch => st::order_NukeLaunch(g, u),
        orders::NukePaint => st::order_NukePaint(g, u),
        orders::NukeUnit => st::order_NukeUnit(g, u),
        orders::CastNuclearStrike => st::order_CastNuclearStrike(g, u),
        orders::PlaceMine => order_PlaceMine(g, u),
        orders::RightClickAction => order_RightClickAction(g, u),
        orders::SuicideUnit => order_SuicideUnit(g, u),
        orders::SuicideLocation => order_SuicideLocation(g, u),
        orders::SuicideHoldPosition => order_SuicideHoldPosition(g, u),
        orders::CastRecall => st::order_CastRecall(g, u),
        orders::Teleport => g.fail(ErrorFlag::Order, orders::Teleport as u32),
        orders::CastScannerSweep => st::order_CastScannerSweep(g, u),
        orders::Scanner => st::order_Scanner(g, u),
        orders::CastDefensiveMatrix => st::order_CastDefensiveMatrix(g, u),
        orders::CastPsionicStorm => st::order_Spell(g, u),
        orders::CastIrradiate => st::order_Spell(g, u),
        orders::CastPlague => st::order_Spell(g, u),
        orders::CastConsume => st::order_Spell(g, u),
        orders::CastEnsnare => st::order_Spell(g, u),
        orders::CastStasisField => st::order_Spell(g, u),
        orders::CastHallucination => st::order_CastHallucination(g, u),
        orders::Patrol => order_Patrol(g, u),
        orders::CTFCOPInit => g.fail(ErrorFlag::Order, orders::CTFCOPInit as u32),
        orders::CTFCOP2 => g.fail(ErrorFlag::Order, orders::CTFCOP2 as u32),
        orders::ComputerAI => g.fail(ErrorFlag::Order, orders::ComputerAI as u32),
        orders::AtkMoveEP => g.fail(ErrorFlag::Order, orders::AtkMoveEP as u32),
        orders::HarassMove => g.fail(ErrorFlag::Order, orders::HarassMove as u32),
        orders::AIPatrol => g.fail(ErrorFlag::Order, orders::AIPatrol as u32),
        orders::GuardPost => g.fail(ErrorFlag::Order, orders::GuardPost as u32),
        orders::RescuePassive => g.fail(ErrorFlag::Order, orders::RescuePassive as u32),
        orders::Neutral => order_Neutral(g, u),
        orders::ComputerReturn => g.fail(ErrorFlag::Order, orders::ComputerReturn as u32),
        orders::InitializePsiProvider => obp::order_InitializePsiProvider(g, u),
        orders::HiddenGun => g.fail(ErrorFlag::Order, orders::HiddenGun as u32),
        orders::OpenDoor => g.fail(ErrorFlag::Order, orders::OpenDoor as u32),
        orders::CloseDoor => g.fail(ErrorFlag::Order, orders::CloseDoor as u32),
        orders::HideTrap => g.fail(ErrorFlag::Order, orders::HideTrap as u32),
        orders::RevealTrap => g.fail(ErrorFlag::Order, orders::RevealTrap as u32),
        orders::EnableDoodad => g.fail(ErrorFlag::Order, orders::EnableDoodad as u32),
        orders::WarpIn => g.fail(ErrorFlag::Order, orders::WarpIn as u32),
        orders::MedicIdle => st::order_MedicIdle(g, u),
        orders::CastRestoration => st::order_Spell(g, u),
        orders::CastDisruptionWeb => st::order_Spell(g, u),
        orders::CastMindControl => st::order_CastMindControl(g, u),
        orders::CastFeedback => st::order_Feedback(g, u),
        orders::CastOpticalFlare => st::order_Spell(g, u),
        orders::CastMaelstrom => st::order_Spell(g, u),
        _ => {}
    }
}

/// bwgame.h:12473-12478 (6 lines). C++: `bool unit_can_fire_from_bunker(unit_t* u)`
pub fn unit_can_fire_from_bunker<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> bool {
    let ut = utype(g, u);
    if unit_is_marine(g, ut) {
        return true;
    }
    if unit_is_firebat(g, ut) {
        return true;
    }
    if unit_is_ghost(g, ut) {
        return true;
    }
    false
}

/// bwgame.h:12480-12500 (21 lines). C++: `void create_bunker_fire_animation(unit_t* u)`
pub fn create_bunker_fire_animation<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let hidx = g.get(flingy::heading, u) as u32; // direction_index(heading)
    let index = (hidx.wrapping_add(16) / 32) & 7;
    let sprite_type;
    let heading: Dir;
    if unit_is_firebat(g, utype(g, u)) {
        sprite_type = enums::sprite_types::SPRITEID_FlameThrower;
        // direction_from_index(v): the int8 with the same low byte
        heading = (16 * (((hidx.wrapping_add(8)) / 16) & 15)) as u8;
    } else {
        sprite_type = enums::sprite_types::SPRITEID_Bunker_Overlay;
        heading = (16 * 2 * index) as u8;
    }
    let cu = g.get(unit::connected_unit, u);
    let cs = g.get(thingy::sprite, cu);
    let mi = g.get(sprite::main_image, cs);
    let offset = si::get_image_lo_offset(g, mi, 0, index, false);
    let pos = xadd(spos(g, u), offset);
    let t = si::create_thingy(g, sprite_type, pos, 0);
    if t != NIL {
        let ts = g.get(thingy::sprite, t);
        let us = g.get(thingy::sprite, u);
        let el = g.get(sprite::elevation_level, us);
        g.set(sprite::elevation_level, ts, el.wrapping_add(1));
        if !us_hidden(g, t) {
            let p = g.get_xy(sprite::position, ts);
            let v = vf::tile_visibility(g, p);
            si::set_sprite_visibility(g, ts, v as i32);
        }
        let mut i = g.list_front(list(sprite::images, ts as u32));
        while i != NIL {
            si::set_image_heading(g, i, heading);
            i = g.link_next(image::link, i);
        }
    }
}

/// bwgame.h:12502-12555 (54 lines). C++: `bool try_attack_something(unit_t* u)`
pub fn try_attack_something<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> bool {
    if tgt(g, u) != NIL {
        attack_unit_reacquire_target(g, u);
    }
    if tgt(g, u) == NIL {
        return false;
    }
    if !vf::unit_can_see_target(g, u, tgt(g, u)) {
        return false;
    }
    let target = tgt(g, u);
    if !unit_can_attack_target(g, u, target) {
        return false;
    }
    let tp = spos(g, target);
    set_tpos(g, u, tp);
    if unit_turret(g, u) != NIL {
        return true;
    }

    let weapon;
    let cooldown;
    let anim;
    if target != NIL && u_flying(g, target) {
        weapon = unit_air_weapon(g, u);
        cooldown = g.get(unit::air_weapon_cooldown, u);
        anim = iscript_anims::AirAttkRpt;
    } else {
        weapon = unit_ground_weapon(g, u);
        cooldown = g.get(unit::ground_weapon_cooldown, u);
        anim = iscript_anims::GndAttkRpt;
    }
    if weapon == weapon_types::None {
        return false;
    }
    if cooldown != 0 {
        if g.get(unit::order_process_timer, u) > cooldown.wrapping_sub(1) {
            g.set(unit::order_process_timer, u, cooldown.wrapping_sub(1));
        }
        return true;
    }

    if u_movement_flag(g, u, 8) {
        return true;
    }
    let distance = units_distance(g, unit_main_unit(g, u), target);
    let (min_range, attack_angle) = {
        let w = wrow(g, weapon);
        (w.min_range, w.attack_angle)
    };
    if min_range != 0 && distance < min_range {
        return false;
    }
    if distance > weapon_max_range(g, u, weapon) {
        return false;
    }

    let want = xy_direction_2(g, xsub(tp, spos(g, u)));
    let heading_error = dir_err(g.get(flingy::heading, u), want);
    if heading_error > attack_angle {
        if u_can_turn(g, u) {
            g.set(unit::order_process_timer, u, 0);
            return true;
        }
        return false;
    }

    if u_cannot_attack(g, u) {
        return false;
    }
    if u_in_bunker(g, u) {
        create_bunker_fire_animation(g, u);
    }

    g.set0(game::prev_bullet_source_unit, NIL);
    u_set_movement_flag(g, u, 8);
    let base = wbd::get_modified_weapon_cooldown(g, u, weapon);
    let cd = base.wrapping_add(lcg_rand(g, 12) & 3).wrapping_sub(1);
    g.set(unit::ground_weapon_cooldown, u, cd);
    g.set(unit::air_weapon_cooldown, u, cd);
    let s = g.get(thingy::sprite, u);
    isc::sprite_run_anim(g, s, anim);
    true
}

/// bwgame.h:12557-12570 (14 lines). C++: `void order_hidden_BunkerGuard(unit_t* u)`
pub fn order_hidden_BunkerGuard<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !unit_can_fire_from_bunker(g, u) {
        return;
    }
    u_set_status_flag(g, u, unit_t::status_flag_ready_to_attack);
    let sub = g.get(unit::subunit, u);
    if sub != NIL {
        u_set_status_flag(g, sub, unit_t::status_flag_ready_to_attack);
    }
    if try_attack_something(g, u) {
        let p = tpos(g, u);
        fm::set_next_target_waypoint(g, u, p);
    } else {
        if g.get(unit::main_order_timer, u) == 0 {
            g.set(unit::main_order_timer, u, 15);
            let t = find_acquire_random_target(g, u);
            set_tgt(g, u, t);
            if t != NIL {
                g.set(unit::order_process_timer, u, 0);
            }
        }
    }
}

/// bwgame.h:12572-12638 (67 lines). C++: `void execute_hidden_unit_main_order(unit_t* u)`
pub fn execute_hidden_unit_main_order<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    match otype(g, u) {
        orders::Die => {
            ul::order_Die(g, u);
            return;
        }
        orders::PlayerGuard | orders::TurretGuard | orders::TurretAttack | orders::EnterTransport => {
            let o = if u_in_bunker(g, u) { orders::BunkerGuard } else { orders::Nothing };
            set_unit_order(g, u, o);
            return;
        }
        orders::UnusedPowerup => {
            g.fail(ErrorFlag::Order, orders::UnusedPowerup as u32);
            return;
        }
        orders::Nothing => return,
        orders::NothingWait => return,
        orders::InfestingCommandCenter => {
            st::order_InfestingCommandCenter(g, u);
            return;
        }
        orders::HarvestGas => {
            ow::order_HarvestGas(g, u);
            return;
        }
        orders::PowerupIdle => {
            g.fail(ErrorFlag::Order, orders::PowerupIdle as u32);
            return;
        }
        orders::NukeLaunch => {
            st::order_NukeLaunch(g, u);
            return;
        }
        orders::ResetCollision => {
            order_ResetCollision(g, u);
            return;
        }
        orders::ResetHarvestCollision => {
            ow::order_ResetHarvestCollision(g, u);
            return;
        }
        orders::Neutral => return,
        orders::MedicIdle => return,
        orders::MedicHeal => return,
        _ => {}
    }
    let t = g.get(unit::order_process_timer, u);
    if t != 0 {
        g.set(unit::order_process_timer, u, t.wrapping_sub(1));
        return;
    }
    g.set(unit::order_process_timer, u, 8);
    match otype(g, u) {
        orders::BunkerGuard => order_hidden_BunkerGuard(g, u),
        // (the C++ `case EnterTransport` here is unreachable: the first switch already returned for it)
        orders::ComputerAI => g.fail(ErrorFlag::Order, orders::ComputerAI as u32),
        orders::RescuePassive => g.fail(ErrorFlag::Order, orders::RescuePassive as u32),
        _ => {}
    }
}

/// bwgame.h:12640-12654 (15 lines). C++: `void execute_hidden_unit_secondary_order(unit_t* u)`
pub fn execute_hidden_unit_secondary_order<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    match g.get(unit::secondary_order_type, u) {
        orders::TrainFighter => obp::secondary_order_TrainFighter(g, u),
        orders::Cloak => obp::secondary_order_Cloak(g, u),
        orders::Decloak => obp::secondary_order_Decloak(g, u),
        _ => {}
    }
}

/// bwgame.h:12656-12670 (15 lines). C++: `void update_hidden_unit(unit_t* u)`
pub fn update_hidden_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    // C++ recurses into `u->subunit` (only when `u` is not itself a turret) under a thingy setter. The chain is
    // collected first (<= 4 deep, a subunit of a subunit does not exist in BW) and processed deepest first:
    // the body of the deepest unit runs with iscript_unit = that unit, as the nested setters would leave it.
    let mut chain = [NIL; 4];
    let mut cur = u;
    chain[0] = u;
    let mut n = 1usize;
    loop {
        let sub = g.get(unit::subunit, cur);
        if sub != NIL && !ut_turret(g, utype(g, cur)) {
            if n == 4 {
                g.fail(ErrorFlag::Invariant, 12657);
                return;
            }
            chain[n] = sub;
            n += 1;
            cur = sub;
        } else {
            break;
        }
    }
    let outer = g.sc.iscript_unit;
    let mut k = n;
    while k > 0 {
        k -= 1;
        let v = chain[k];
        if k > 0 {
            g.sc.iscript_unit = v;
        } else {
            g.sc.iscript_unit = outer;
        }
        fm::execute_movement(g, v);
        st::update_unit_values(g, v);

        execute_hidden_unit_main_order(g, v);
        execute_hidden_unit_secondary_order(g, v);

        let s = g.get(thingy::sprite, v);
        if s != NIL {
            if !isc::iscript_execute_sprite(g, s) {
                g.set(thingy::sprite, v, NIL);
            }
        }
    }
    g.sc.iscript_unit = outer;
}

/// bwgame.h:13833-13838 (6 lines). C++: `void return_interceptors(unit_t* u)`
pub fn return_interceptors<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !unit_is_carrier(g, utype(g, u)) {
        return;
    }
    let mut n = g.list_front(outside_units(u));
    while n != NIL {
        set_unit_order(g, n, orders::InterceptorReturn);
        n = g.link_next(unit_union::fighter_link, n);
    }
}

/// bwgame.h:16771-16777 (7 lines). C++: `void remove_queued_order(unit_t* u, order_t* o)`
pub fn remove_queued_order<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, o: OrderId) {
    let ot = g.get(order::order_type, o);
    let mut c = g.get(unit::order_queue_count, u);
    if orow(g, ot).highlight != -1 {
        c = c.wrapping_sub(1);
    }
    if c == -1 {
        c = 0;
    }
    g.set(unit::order_queue_count, u, c);
    g.list_remove(oq(u), order::link, o);
    // orders_container.push(o): OpenBW's free-list insert-at-position-1 rule
    g.list_insert_second(list(game::free_orders, 0), order::link, o);
    let n = g.get0(game::active_orders_size);
    g.set0(game::active_orders_size, n.wrapping_sub(1));
}

/// bwgame.h:16779-16787 (9 lines). C++: `order_t* create_order(const order_type_t* order_type, order_target_t target)`
pub fn create_order<M: Mem>(g: &mut GameState<'_, M>, order_type: OrderTypeId, target: OrderTarget) -> OrderId {
    let free = list(game::free_orders, 0);
    // orders_container.top()/pop(): front of the free list (the free list is pre-populated, see layout)
    let o = g.list_front(free);
    if o == NIL {
        g.fail(ErrorFlag::CapExceeded, CapKind::Order as u32);
        return NIL;
    }
    g.list_pop_front(free, order::link);
    let n = g.get0(game::active_orders_size);
    g.set0(game::active_orders_size, n.wrapping_add(1));
    g.set(order::order_type, o, order_type);
    g.set_xy(order::target_pos, o, target.pos);
    g.set(order::target_unit, o, target.unit);
    g.set(order::target_unit_type, o, target.unit_type);
    o
}

/// bwgame.h:16789-16797 (9 lines). C++: `void queue_order(intrusive_list<order_t, default_link_f>::iterator pos, unit_t* u, const order_type_t* order_type, order_target_t target)`
pub fn queue_order<M: Mem>(g: &mut GameState<'_, M>, pos: OrderId /* insert before this queue node; NIL = back */, u: UnitId, order_type: OrderTypeId, target: OrderTarget) {
    let o = create_order(g, order_type, target);
    if o == NIL {
        // local_unit_status_error(u, 872): UI only
        return;
    }
    if orow(g, order_type).highlight != -1 {
        let c = g.get(unit::order_queue_count, u);
        g.set(unit::order_queue_count, u, c.wrapping_add(1));
    }
    g.list_insert_before(oq(u), order::link, pos, o);
}

/// bwgame.h:16799-16801 (3 lines). C++: `void queue_order_back(unit_t* u, const order_type_t* order_type, order_target_t target)`
pub fn queue_order_back<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, order_type: OrderTypeId, target: OrderTarget) {
    queue_order(g, NIL, u, order_type, target);
}

/// bwgame.h:16803-16805 (3 lines). C++: `void queue_order_front(unit_t* u, const order_type_t* order_type, order_target_t target)`
pub fn queue_order_front<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, order_type: OrderTypeId, target: OrderTarget) {
    let f = g.list_front(oq(u));
    queue_order(g, f, u, order_type, target);
}

/// bwgame.h:16807-16814 (8 lines). C++: `void remove_one_order(unit_t* u, const order_type_t* order_type)`
pub fn remove_one_order<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, order_type: OrderTypeId) {
    let mut o = g.list_front(oq(u));
    while o != NIL {
        if g.get(order::order_type, o) == order_type {
            remove_queued_order(g, u, o);
            break;
        }
        o = g.link_next(order::link, o);
    }
}

/// bwgame.h:16816-16829 (14 lines). C++: `void set_queued_order(unit_t* u, bool interrupt, const order_type_t* order_type, order_target_t target)`
pub fn set_queued_order<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, interrupt: bool, order_type: OrderTypeId, target: OrderTarget) {
    if otype(g, u) == orders::Die {
        return;
    }
    while !queue_empty(g, u) {
        let o = g.list_back(oq(u));
        if o == NIL {
            break;
        }
        let ot = g.get(order::order_type, o);
        if (!interrupt || orow(g, ot).can_be_interrupted == 0) && ot != order_type {
            break;
        }
        remove_queued_order(g, u, o);
    }
    if order_type == orders::Cloak {
        g.fail(ErrorFlag::Invariant, 16825); // C++ error("cloak fixme")
    } else {
        queue_order_back(g, u, order_type, target);
    }
}

/// bwgame.h:16831-16857 (27 lines). C++: `void issue_order(unit_t* u, bool queue, const order_type_t* order_type, order_target_t target)`
pub fn issue_order<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, queue: bool, order_type: OrderTypeId, target: OrderTarget) {
    let mut target = target;
    let mut queue = queue;
    if target.unit != NIL {
        target.pos = spos(g, target.unit);
    }
    if queue && orow(g, order_type).can_be_queued == 0 {
        queue = false;
    }
    if queue {
        match otype(g, u) {
            orders::Guard | orders::PlayerGuard | orders::Nothing | orders::PickupIdle | orders::Patrol | orders::MedicIdle => {
                queue = false;
            }
            _ => {}
        }
    }
    if queue {
        if g.get(unit::order_queue_count, u) < 8 && g.get0(game::active_orders_size) < 1800 {
            queue_order_back(g, u, order_type, target);
        }
    } else {
        M::rec_set_unit_order_2(g, u, order_type, target);
    }
}

/// bwgame.h:16893-16933 (41 lines). C++: `void activate_next_order(unit_t* u)`
pub fn activate_next_order<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if queue_empty(g, u) {
        return;
    }
    let front = g.list_front(oq(u));
    let front_type = g.get(order::order_type, front);
    if (u_order_not_interruptible(g, u) || u_iscript_nobrk(g, u)) && front_type != orders::Die {
        return;
    }
    let order_type = front_type;
    let target = OrderTarget {
        pos: g.get_xy(order::target_pos, front),
        unit: g.get(order::target_unit, front),
        unit_type: g.get(order::target_unit_type, front),
    };
    remove_queued_order(g, u, front);

    let uaf = g.get(unit::user_action_flags, u);
    g.set(unit::user_action_flags, u, uaf & !1);
    u_unset_status_flag(g, u, unit_t::status_flag_8);
    u_unset_status_flag(g, u, unit_t::status_flag_ready_to_attack);
    let can_int = orow(g, order_type).can_be_interrupted != 0;
    u_set_status_flag_2(g, u, unit_t::status_flag_order_not_interruptible, !can_int);
    g.set(unit::order_process_timer, u, 0);
    g.set(unit::move_target_timer, u, 0);

    g.set(unit::order_type, u, order_type);
    set_ostate(g, u, 0);

    if target.unit != NIL {
        if unit_dead(g, target.unit) || g.get(thingy::sprite, target.unit) == NIL {
            g.fail(ErrorFlag::Invariant, 16915); // "attempt to activate order with dead target"
            return;
        }
        set_tgt(g, u, target.unit);
        let p = spos(g, target.unit);
        set_tpos(g, u, p);
        g.set(unit::order_unit_type, u, unit_types::None);
    } else {
        set_tgt(g, u, NIL);
        set_tpos(g, u, target.pos);
        g.set(unit::order_unit_type, u, target.unit_type);
    }
    g.set(unit::auto_target_unit, u, NIL);
    isc::iscript_run_to_idle(g, u);
    let sub = g.get(unit::subunit, u);
    if !ut_turret(g, utype(g, u)) && sub != NIL && ut_turret(g, utype(g, sub)) {
        let mut turret_order_type = order_type;
        let ur = unit_row(g, utype(g, u));
        let sr = unit_row(g, utype(g, sub));
        if order_type == ur.return_to_idle as OrderTypeId {
            turret_order_type = sr.return_to_idle as OrderTypeId;
        } else if order_type == ur.attack_unit as OrderTypeId {
            turret_order_type = sr.attack_unit as OrderTypeId;
        } else if order_type == ur.attack_move as OrderTypeId {
            turret_order_type = sr.attack_move as OrderTypeId;
        } else if orow(g, order_type).valid_for_turret == 0 {
            turret_order_type = orders::None;
        }
        if turret_order_type != orders::None {
            M::rec_set_unit_order_2(g, sub, turret_order_type, target);
        }
    }
}

/// bwgame.h:16935-16939 (5 lines). C++: `void set_unit_order(unit_t* u, const order_type_t* order_type)`
pub fn set_unit_order<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, order_type: OrderTypeId) {
    let f = g.get(unit::user_action_flags, u);
    g.set(unit::user_action_flags, u, f | 1);
    set_queued_order(g, u, true, order_type, ot_empty());
    activate_next_order(g, u);
}

/// bwgame.h:16941-16945 (5 lines). C++: `void set_unit_order(unit_t* u, const order_type_t* order_type, order_target_t target)`
pub fn set_unit_order_2<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, order_type: OrderTypeId, target: OrderTarget) {
    let f = g.get(unit::user_action_flags, u);
    g.set(unit::user_action_flags, u, f | 1);
    set_queued_order(g, u, true, order_type, target);
    activate_next_order(g, u);
}

/// bwgame.h:16947-16956 (10 lines). C++: `void set_unit_order(unit_t* u, const order_type_t* order_type, unit_t* target_unit)`
pub fn set_unit_order_3<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, order_type: OrderTypeId, target_unit: UnitId) {
    let f = g.get(unit::user_action_flags, u);
    g.set(unit::user_action_flags, u, f | 1);
    let mut target = ot_empty();
    target.unit = target_unit;
    if target_unit != NIL {
        target.pos = spos(g, target_unit);
    }
    set_queued_order(g, u, true, order_type, target);
    activate_next_order(g, u);
}

/// bwgame.h:16958-16964 (7 lines). C++: `void set_unit_order(unit_t* u, const order_type_t* order_type, xy position)`
pub fn set_unit_order_4<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, order_type: OrderTypeId, position: Xy) {
    let f = g.get(unit::user_action_flags, u);
    g.set(unit::user_action_flags, u, f | 1);
    let mut target = ot_empty();
    target.pos = position;
    set_queued_order(g, u, true, order_type, target);
    activate_next_order(g, u);
}
