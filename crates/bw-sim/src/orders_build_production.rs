//! Build/train/morph/research/upgrade queues, addons, building lift/land, zerg morphs, protoss warp-in, secondary orders.
//!
//! Wave-2 group D. Every `pub fn` mirrors one OpenBW function of the same name; the doc comment gives its source lines.
//!
//! Conventions of this module (state model, not in bwgame.h):
//! * `unit::build_queue` / `build_queue_limbo` are C++ `static_vector<const unit_type_t*, 5>`: front-aligned, an empty
//!   slot is `enums::unit_types::None`, the length is the number of leading non-`None` slots (`bq_len`). A fresh unit
//!   must have both arrays filled with `None` (unit creation, group E).
//! * C++ `nullptr` unit is `NIL`; `order_target_t{}` is `NO_TARGET`; `error(...)` is `g.fail(Invariant, line)` + return
//!   (the batcher truncates the game, so the state after a failure is never observed).
//! * Intrusive lists have no sentinel: the front's `prev` is `NIL`. C++ tests "is linked" with `link.first != nullptr`
//!   (the sentinel is non-null); here that is `prev != NIL || list front == node` (order_InitializePsiProvider).
//! * `unit_finder_search` (bwgame.h:15579) is an RAII range; `fs_open`/`fs_next`/`fs_close` below are its range-for
//!   protocol. Every exit from a loop must `fs_close` (the C++ destructor clears the visited flags and the depth).
//! * `play_sound` and `display_last_error_for_player` are UI hooks with no state effect and are skipped.
//! * `can_place_building` and `get_building_at_center_position` take `&mut GameState` (C++ `const` methods, but the
//!   finder search mutates its mutable depth counter and visited flags).

#![allow(unused_variables, unused_mut, unused_imports, clippy::too_many_arguments, clippy::needless_return)]
use crate::collision_repulse::{check_unit_collision, decrement_repulse_field, set_unit_tiles_occupied, set_unit_tiles_unoccupied,
    unit_target_is_enemy};
use crate::common::*;
use crate::consts::PSI_FIELD_MASK;
use crate::enums;
use crate::enums::iscript_anims as anim;
use crate::enums::{image_t, image_types, orders, race_t, sprite_t, sprite_types, tile_t, unit_t, unit_types, weapon_types};
use crate::flingy_movement::{get_modified_unit_speed, reset_movement_state, set_next_speed, set_next_target_waypoint,
    set_unit_move_target};
use crate::game::*;
use crate::iscript::{iscript_execute, iscript_run_anim, iscript_set_script, sprite_run_anim};
use crate::layout::*;
use crate::mem::*;
use crate::orders_combat::{queue_order_back, queue_order_front, remove_one_order, remove_queued_order, set_queued_order,
    set_unit_order, set_unit_order_2, set_unit_order_3, set_unit_order_4, unit_can_attack, unit_race, unit_target_in_range,
    weapon_max_range};
use crate::orders_worker::{build_refinery, drop_carried_items};
use crate::pathfinding::is_reachable_2;
use crate::rng::lcg_rand;
use crate::spells_tech::{copy_status_effects, decloak_unit, merge_status_effects, set_unit_cloaked};
use crate::sprites_images::{create_dust_sprite, create_image, create_sprite, create_thingy, destroy_image_from_to_2,
    get_image_lo_offset, get_image_map_position, replace_sprite_images, set_construction_graphic, set_image_modifier,
    set_sprite_visibility};
use crate::types::*;
use crate::unit_finder::{find_unit_noexpand, unit_finder_insert, unit_finder_remove};
use crate::unit_lifecycle::{add_completed_unit, complete_unit, create_unit, finish_building_unit, give_unit_to, hide_unit,
    morph_unit, move_unit, place_completed_unit, set_sprite_owner, set_unit_heading, set_unit_owner};
use crate::vision_fog_creep::{add_creep_provider, get_spawn_larva_position, remove_creep_provider, remove_creep_provider_2,
    set_creep_building_tiles, spread_creep, tile_has_creep, tile_visibility, unit_target_is_undetected,
    zerg_building_start_construction};

// ---------------------------------------------------------------- local helpers
const NO_TARGET: OrderTarget = OrderTarget { pos: Xy { x: 0, y: 0 }, unit: NIL, unit_type: unit_types::None };
const ZERO: Xy = Xy { x: 0, y: 0 };
/// bwgame.h:15264 `image_order_below` (enum: top 0, bottom 1, above 2, below 3).
const IMAGE_ORDER_BELOW: i32 = 3;
const fn otp(pos: Xy) -> OrderTarget {
    OrderTarget { pos, unit: NIL, unit_type: unit_types::None }
}
#[inline(always)]
fn xadd(a: Xy, b: Xy) -> Xy {
    Xy { x: a.x.wrapping_add(b.x), y: a.y.wrapping_add(b.y) }
}
#[inline(always)]
fn xsub(a: Xy, b: Xy) -> Xy {
    Xy { x: a.x.wrapping_sub(b.x), y: a.y.wrapping_sub(b.y) }
}
#[inline(always)]
fn xhalf(a: Xy) -> Xy {
    Xy { x: a.x / 2, y: a.y / 2 }
}
/// Table read that cannot panic (indices are dat ids validated at load).
#[inline(always)]
fn at<T: Copy>(s: &[T], i: usize) -> T {
    debug_assert!(i < s.len());
    unsafe { *s.get_unchecked(i) }
}
#[inline(always)]
fn tat<T: crate::tables::Row>(s: crate::tables::Tab<'_, T>, i: usize) -> T {
    s.at(i)
}
#[inline(always)]
fn tyof<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitTypeId {
    g.get(unit::unit_type, u)
}
#[inline(always)]
fn spr<M: Mem>(g: &GameState<'_, M>, t: ThingyId) -> SpriteId {
    g.get(thingy::sprite, t)
}
/// `u->sprite->position`
#[inline(always)]
fn upos<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Xy {
    g.get_xy(sprite::position, spr(g, u))
}
#[inline(always)]
fn placement<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> Xy {
    let r = unit_row(g, ut);
    Xy { x: r.placement_w, y: r.placement_h }
}
/// `u->order_target.pos`
#[inline(always)]
fn otpos<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Xy {
    g.get_xy(unit::order_target_pos, u)
}
#[inline(always)]
fn mpos<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Xy {
    g.get_xy(flingy::move_target_pos, u)
}
#[inline(always)]
fn img_list(s: SpriteId) -> List {
    list(sprite::images, s as u32)
}
/// `u->sprite->images.back()`
#[inline(always)]
fn img_back<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> ImageId {
    g.list_back(img_list(spr(g, u)))
}
#[inline(always)]
fn minerals<M: Mem>(g: &GameState<'_, M>, owner: i32) -> i32 {
    g.get(player::current_minerals, owner as u32)
}
#[inline(always)]
fn gas<M: Mem>(g: &GameState<'_, M>, owner: i32) -> i32 {
    g.get(player::current_gas, owner as u32)
}
#[inline(always)]
fn add_minerals<M: Mem>(g: &mut GameState<'_, M>, owner: i32, d: i32) {
    let v = minerals(g, owner).wrapping_add(d);
    g.set(player::current_minerals, owner as u32, v);
}
#[inline(always)]
fn add_gas<M: Mem>(g: &mut GameState<'_, M>, owner: i32, d: i32) {
    let v = gas(g, owner).wrapping_add(d);
    g.set(player::current_gas, owner as u32, v);
}
#[inline(always)]
fn trow<'a, M: Mem>(g: &'a GameState<'_, M>, t: TechTypeId) -> crate::tables::TechRow {
    debug_assert!((t as usize) < g.t.techs.len());
    unsafe { g.t.techs.get_unchecked(t as usize) }
}
#[inline(always)]
fn urow<'a, M: Mem>(g: &'a GameState<'_, M>, t: UpgradeTypeId) -> crate::tables::UpgradeRow {
    debug_assert!((t as usize) < g.t.upgrades.len());
    unsafe { g.t.upgrades.get_unchecked(t as usize) }
}
/// `u->unit_type->return_to_idle` as an order id.
#[inline(always)]
fn idle_order<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> OrderTypeId {
    unit_row(g, ut).return_to_idle as OrderTypeId
}
#[inline(always)]
fn set_flag_u<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, f: Fld<u32>, bit: u32) {
    let v = g.get(f, u);
    g.set(f, u, v | bit);
}
#[inline(always)]
fn clear_signal<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, bit: u32) {
    let v = g.get(flingy::order_signal, u);
    g.set(flingy::order_signal, u, v & !bit);
}
/// `u->remaining_build_time` countdown shared by the build orders: cheat "operation cwal" runs 16x.
#[inline(always)]
fn tick_remaining_build_time<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let t = g.get(unit::remaining_build_time, u);
    if t != 0 {
        if g.get0(game::cheat_operation_cwal) {
            g.set(unit::remaining_build_time, u, if t > 16 { t - 16 } else { 0 });
        } else {
            g.set(unit::remaining_build_time, u, t - 1);
        }
    }
}

// ---- build queue (static_vector<unit_type*, 5>)
/// `u->build_queue.size()`
pub fn bq_len<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> u32 {
    let mut n = 0;
    while n < 5 && g.get_at(unit::build_queue, u, n) != unit_types::None {
        n += 1;
    }
    n
}
/// `u->build_queue[i]` (`unit_types::None` past the end).
pub fn bq_get<M: Mem>(g: &GameState<'_, M>, u: UnitId, i: u32) -> UnitTypeId {
    if i >= 5 {
        return unit_types::None;
    }
    g.get_at(unit::build_queue, u, i)
}
fn bq_set<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, i: u32, v: UnitTypeId) {
    g.set_at(unit::build_queue, u, i, v);
}
/// `build_queue.erase(begin() + index)`
fn bq_erase<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, index: u32) {
    let n = bq_len(g, u);
    let mut i = index;
    while i + 1 < n {
        let v = bq_get(g, u, i + 1);
        bq_set(g, u, i, v);
        i += 1;
    }
    if index < n {
        bq_set(g, u, n - 1, unit_types::None);
    }
}
fn limbo_len<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> u32 {
    let mut n = 0;
    while n < 5 && g.get_at(unit::build_queue_limbo, u, n) != unit_types::None {
        n += 1;
    }
    n
}

// ---- unit_finder_search range-for protocol (bwgame.h:15579-15669, noexpand variant)
const FS_CLOSED: u32 = 4;
fn fs_lower_bound<M: Mem>(g: &GameState<'_, M>, v: i32) -> u32 {
    let mut lo = 0u32;
    let mut hi = g.get0(game::finder_x_len);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if g.get_at(finder::x_value, 0u32, mid) < v {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}
/// iterator::in_bounds (15594)
fn fs_in_bounds<M: Mem>(g: &GameState<'_, M>, s: &FinderSearch, i: u32) -> bool {
    let u = g.get_at(finder::x_unit, 0u32, i);
    let bb = g.get_rect(unit::unit_finder_bounding_box, u);
    if bb.from.x >= s.area.to.x {
        return false;
    }
    if bb.from.y >= s.area.to.y {
        return false;
    }
    if bb.to.y < s.area.from.y {
        return false;
    }
    true
}
/// constructor + `begin()` (15613-15655). The first element to visit is `fs_cur`; the loop ends when `s.i == s.end`.
fn fs_open<M: Mem>(g: &mut GameState<'_, M>, area: Rect) -> FinderSearch {
    let depth = g.sc.unit_finder_search_index;
    if depth == 4 {
        // "unit_finder_search maximum recursive depth reached"
        g.fail(ErrorFlag::Invariant, 15617);
        return FinderSearch { area, search_index: FS_CLOSED, i: 0, end: 0 };
    }
    g.sc.unit_finder_search_index = depth + 1;
    let mut s = FinderSearch { area, search_index: depth, i: 0, end: 0 };
    s.i = fs_lower_bound(g, area.from.x);
    s.end = fs_lower_bound(g, area.to.x);
    if s.i != s.end {
        if fs_in_bounds(g, &s, s.i) {
            let u = g.get_at(finder::x_unit, 0u32, s.i);
            g.set_at(unit::unit_finder_visited, u, s.search_index, true);
        } else {
            fs_next(g, &mut s);
        }
    }
    s
}
#[inline(always)]
fn fs_cur<M: Mem>(g: &GameState<'_, M>, s: &FinderSearch) -> UnitId {
    g.get_at(finder::x_unit, 0u32, s.i)
}
/// `++iterator` (15601-15609)
fn fs_next<M: Mem>(g: &mut GameState<'_, M>, s: &mut FinderSearch) {
    loop {
        s.i += 1;
        if s.i == s.end {
            return;
        }
        let u = g.get_at(finder::x_unit, 0u32, s.i);
        if fs_in_bounds(g, s, s.i) && !g.get_at(unit::unit_finder_visited, u, s.search_index) {
            break;
        }
    }
    let u = g.get_at(finder::x_unit, 0u32, s.i);
    g.set_at(unit::unit_finder_visited, u, s.search_index, true);
}
/// destructor (15657-15662). The edge arrays cannot change while a search is open ("attempt to modify unit finder
/// while search is active"), so the original begin index is recomputed.
fn fs_close<M: Mem>(g: &mut GameState<'_, M>, s: &FinderSearch) {
    if s.search_index == FS_CLOSED {
        return;
    }
    g.sc.unit_finder_search_index -= 1;
    let mut i = fs_lower_bound(g, s.area.from.x);
    let end = fs_lower_bound(g, s.area.to.x);
    while i != end {
        let u = g.get_at(finder::x_unit, 0u32, i);
        g.set_at(unit::unit_finder_visited, u, s.search_index, false);
        i += 1;
    }
}

// ---------------------------------------------------------------- supply, resources, queues
/// bwgame.h:2217-2239 (23 lines). C++: `bool has_available_supply_for(int owner, const unit_type_t* unit_type, bool show_error = false) const`
pub fn has_available_supply_for<M: Mem>(g: &GameState<'_, M>, owner: i32, unit_type: UnitTypeId, show_error: bool) -> bool {
    if ut_flag(g, unit_type, 0x1000000) {
        return true;
    }
    let mut supply_required = unit_row(g, unit_type).supply_required;
    if ut_two_units_in_one_egg(g, unit_type) {
        supply_required = supply_required.wrapping_mul(2);
    }
    if supply_required == 0 {
        return true;
    }
    if unit_type == unit_types::Zerg_Lurker {
        supply_required = supply_required.wrapping_sub(unit_row(g, unit_types::Zerg_Hydralisk).supply_required);
    }
    let race = unit_race(g, unit_type);
    if race == race_t::none {
        return false;
    }
    let index = race as u32;
    let used = g.get_at(player::supply_used, owner as u32, index);
    // fp1 raw is half-supply: fp1::integer(200) == 400
    if used.wrapping_add(supply_required) > 200 * 2 {
        // todo(C++): callback for error message/sound
        return false;
    }
    if used.wrapping_add(supply_required) > g.get_at(player::supply_available, owner as u32, index) {
        return false;
    }
    true
}

/// bwgame.h:2241-2253 (13 lines). C++: `bool has_available_resources_for(int owner, const unit_type_t* unit_type, bool show_error = false) const`
pub fn has_available_resources_for<M: Mem>(g: &GameState<'_, M>, owner: i32, unit_type: UnitTypeId, show_error: bool) -> bool {
    let r = unit_row(g, unit_type);
    if minerals(g, owner) < r.mineral_cost {
        return false;
    }
    if gas(g, owner) < r.gas_cost {
        return false;
    }
    true
}

/// bwgame.h:2255-2267 (13 lines). C++: `bool has_available_resources_for(int owner, const tech_type_t* tech_type, bool show_error = false) const`
pub fn has_available_resources_for_2<M: Mem>(g: &GameState<'_, M>, owner: i32, tech_type: TechTypeId, show_error: bool) -> bool {
    let r = trow(g, tech_type);
    if minerals(g, owner) < r.mineral_cost {
        return false;
    }
    if gas(g, owner) < r.gas_cost {
        return false;
    }
    true
}

/// bwgame.h:2269-2271 (3 lines). C++: `int upgrade_mineral_cost(int owner, const upgrade_type_t* upgrade_type) const`
pub fn upgrade_mineral_cost<M: Mem>(g: &GameState<'_, M>, owner: i32, upgrade_type: UpgradeTypeId) -> i32 {
    let r = urow(g, upgrade_type);
    r.mineral_cost_base.wrapping_add(r.mineral_cost_factor.wrapping_mul(player_upgrade_level(g, owner, upgrade_type)))
}

/// bwgame.h:2272-2274 (3 lines). C++: `int upgrade_gas_cost(int owner, const upgrade_type_t* upgrade_type) const`
pub fn upgrade_gas_cost<M: Mem>(g: &GameState<'_, M>, owner: i32, upgrade_type: UpgradeTypeId) -> i32 {
    let r = urow(g, upgrade_type);
    r.gas_cost_base.wrapping_add(r.gas_cost_factor.wrapping_mul(player_upgrade_level(g, owner, upgrade_type)))
}

/// bwgame.h:2275-2277 (3 lines). C++: `int upgrade_time_cost(int owner, const upgrade_type_t* upgrade_type) const`
pub fn upgrade_time_cost<M: Mem>(g: &GameState<'_, M>, owner: i32, upgrade_type: UpgradeTypeId) -> i32 {
    let r = urow(g, upgrade_type);
    r.time_cost_base.wrapping_add(r.time_cost_factor.wrapping_mul(player_upgrade_level(g, owner, upgrade_type)))
}

/// bwgame.h:2279-2291 (13 lines). C++: `bool has_available_resources_for(int owner, const upgrade_type_t* upgrade_type, bool show_error = false) const`
pub fn has_available_resources_for_3<M: Mem>(g: &GameState<'_, M>, owner: i32, upgrade_type: UpgradeTypeId, show_error: bool) -> bool {
    if minerals(g, owner) < upgrade_mineral_cost(g, owner, upgrade_type) {
        return false;
    }
    if gas(g, owner) < upgrade_gas_cost(g, owner, upgrade_type) {
        return false;
    }
    true
}

/// bwgame.h:2293-2307 (15 lines). C++: `bool build_queue_push(unit_t* u, const unit_type_t* unit_type)`
pub fn build_queue_push<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, unit_type: UnitTypeId) -> bool {
    let n = bq_len(g, u);
    if n >= 5 {
        return false;
    }
    let owner = g.get(unit::owner, u) as i32;
    if n == 0 && !has_available_supply_for(g, owner, unit_type, true) {
        return false;
    }
    if !has_available_resources_for(g, owner, unit_type, true) {
        return false;
    }
    bq_set(g, u, n, unit_type);
    // for (t : build_queue_limbo) build_queue.push_back(t): the limbo only holds entries while the queue is empty, so
    // size + limbo <= 5 (guarded anyway: static_vector would overflow, a lane must not write past the array).
    let ln = limbo_len(g, u);
    let mut k = 0;
    while k < ln && n + 1 + k < 5 {
        let t = g.get_at(unit::build_queue_limbo, u, k);
        bq_set(g, u, n + 1 + k, t);
        k += 1;
    }
    let mut k = 0;
    while k < 5 {
        g.set_at(unit::build_queue_limbo, u, k, unit_types::None);
        k += 1;
    }
    if !ut_building(g, unit_type) {
        let r = unit_row(g, unit_type);
        let (mc, gc) = (r.mineral_cost, r.gas_cost);
        add_minerals(g, owner, -mc);
        add_gas(g, owner, -gc);
    }
    true
}

/// bwgame.h:2309-2314 (6 lines). C++: `void build_queue_clear_single(unit_t* u )`
pub fn build_queue_clear_single<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let n = bq_len(g, u);
    if n == 0 {
        return;
    }
    // erase(begin()); limbo = queue; queue.clear()
    let mut k = 0;
    while k < 5 {
        let v = if k + 1 < n { bq_get(g, u, k + 1) } else { unit_types::None };
        g.set_at(unit::build_queue_limbo, u, k, v);
        bq_set(g, u, k, unit_types::None);
        k += 1;
    }
}

/// bwgame.h:2316-2321 (6 lines). C++: `bool train_unit(unit_t* u, const unit_type_t* unit_type)`
pub fn train_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, unit_type: UnitTypeId) -> bool {
    if build_queue_push(g, u, unit_type) {
        set_secondary_order(g, u, orders::Train);
        true
    } else {
        false
    }
}

/// bwgame.h:2323-2326 (4 lines). C++: `void refund_unit_costs(int owner, unit_type_autocast unit_type)`
pub fn refund_unit_costs<M: Mem>(g: &mut GameState<'_, M>, owner: i32, unit_type: UnitTypeId) {
    let r = unit_row(g, unit_type);
    let (mc, gc) = (r.mineral_cost, r.gas_cost);
    add_minerals(g, owner, mc);
    add_gas(g, owner, gc);
}

/// bwgame.h:2328-2331 (4 lines). C++: `void partially_refund_unit_costs(int owner, unit_type_autocast unit_type)`
pub fn partially_refund_unit_costs<M: Mem>(g: &mut GameState<'_, M>, owner: i32, unit_type: UnitTypeId) {
    let r = unit_row(g, unit_type);
    let (mc, gc) = (r.mineral_cost, r.gas_cost);
    add_minerals(g, owner, mc.wrapping_mul(3) / 4);
    add_gas(g, owner, gc.wrapping_mul(3) / 4);
}

/// bwgame.h:2333-2381 (49 lines). C++: `void cancel_morphing_building(unit_t* u)`
pub fn cancel_morphing_building<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let owner = g.get(unit::owner, u) as i32;
    if unit_is_morphing_building(g, u) {
        if bq_len(g, u) == 0 {
            g.fail(ErrorFlag::Invariant, 2335);
            return;
        }
        let build_type = bq_get(g, u, 0);
        build_queue_clear_single(g, u);
        partially_refund_unit_costs(g, owner, build_type);
        u_set_status_flag(g, u, unit_t::status_flag_completed);
        add_completed_unit(g, u, -1, false);
        u_unset_status_flag(g, u, unit_t::status_flag_completed);
        let hp = g.get(thingy::hp, u);
        finish_building_unit(g, u);
        complete_unit(g, u);
        set_unit_hp(g, u, hp);
        sprite_run_anim(g, spr(g, u), anim::AlmostBuilt);
        // play_sound(4, u)
    } else {
        let ut = tyof(g, u);
        partially_refund_unit_costs(g, owner, ut);
        let us = g.get(player::unit_score, owner as u32);
        g.set(player::unit_score, owner as u32, us.wrapping_sub(unit_row(g, ut).build_score));
        let nb = g.get(player::total_non_buildings_ever_completed, owner as u32);
        g.set(player::total_non_buildings_ever_completed, owner as u32, nb.wrapping_sub(1));
        let prev_hp = g.get(unit::previous_hp, u).wrapping_shl(8); // fp8::integer(previous_hp)
        if ut == unit_types::Zerg_Extractor {
            let pos = upos(g, u);
            let drone = create_unit(g, unit_types::Zerg_Drone, pos, owner);
            if drone != NIL {
                finish_building_unit(g, drone);
                complete_unit(g, drone);
                set_unit_hp(g, drone, prev_hp);
            } else {
                // display_last_error_for_player
            }
            kill_unit(g, u);
        } else {
            let pos = upos(g, u);
            let t = create_thingy(g, sprite_types::SPRITEID_Zerg_Building_Spawn_Small, pos, 0);
            if t != NIL {
                let el = g.get(sprite::elevation_level, spr(g, u));
                g.set(sprite::elevation_level, spr(g, t), el.wrapping_add(1));
                if !us_hidden(g, t) {
                    let ts = spr(g, t);
                    let v = tile_visibility(g, g.get_xy(sprite::position, ts)) as i32;
                    set_sprite_visibility(g, ts, v);
                }
            }
            let build_type = ut;
            morph_unit(g, u, unit_types::Zerg_Drone);
            finish_building_unit(g, u);
            complete_unit(g, u);
            let ib = img_back(g, u);
            if g.get(image::modifier, ib) == 10 {
                g.set_at(image::offset, ib, 1, 7);
            }
            set_unit_order(g, u, orders::ResetCollision);
            let nt = tyof(g, u);
            let io = idle_order(g, nt);
            set_queued_order(g, u, false, io, NO_TARGET);
            set_unit_hp(g, u, prev_hp);
            let pos = upos(g, u);
            let _ = remove_creep_provider(g, build_type, pos, false);
            // play_sound(4, u)
        }
    }
}

/// bwgame.h:2383-2428 (46 lines). C++: `bool cancel_building_unit(unit_t* u)`
pub fn cancel_building_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> bool {
    if unit_dying(g, u) {
        return false;
    }
    if u_completed(g, u) {
        return false;
    }
    let ut = tyof(g, u);
    if ut == unit_types::Zerg_Guardian {
        return false;
    }
    if ut == unit_types::Zerg_Lurker {
        return false;
    }
    if ut == unit_types::Zerg_Devourer {
        return false;
    }
    if ut == unit_types::Zerg_Mutalisk {
        return false;
    }
    if ut == unit_types::Zerg_Hydralisk {
        return false;
    }
    if unit_is_nydus(g, ut) && g.get(building_union::nydus_exit, u) == NIL {
        return false;
    }
    let owner = g.get(unit::owner, u) as i32;
    if u_grounded_building(g, u) {
        if unit_race(g, ut) == race_t::zerg {
            cancel_morphing_building(g, u);
            return true;
        }
        partially_refund_unit_costs(g, owner, ut);
    } else {
        let mut refund_type = ut;
        if unit_is_egg(g, ut) && bq_len(g, u) != 0 {
            refund_type = bq_get(g, u, 0);
        }
        refund_unit_costs(g, owner, refund_type);
    }
    let mut morph_to = unit_types::None;
    if ut == unit_types::Zerg_Cocoon {
        morph_to = unit_types::Zerg_Mutalisk;
    } else if ut == unit_types::Zerg_Lurker_Egg {
        morph_to = unit_types::Zerg_Hydralisk;
    }
    if morph_to != unit_types::None {
        morph_unit(g, u, morph_to);
        if bq_len(g, u) != 0 {
            build_queue_clear_single(g, u);
        }
        g.set(unit::remaining_build_time, u, 0);
        let prev = g.get(unit::previous_unit_type, u);
        if prev == unit_types::None {
            g.fail(ErrorFlag::Invariant, 2415);
            return true;
        }
        let fl = unit_row(g, prev).flingy;
        let image = tat(g.t.sprites, tat(g.t.flingy, fl as usize).sprite as usize).image;
        replace_sprite_images(g, spr(g, u), image as ImageTypeId, 0);
        clear_signal(g, u, 4);
        sprite_run_anim(g, spr(g, u), anim::SpecialState2);
        set_unit_order(g, u, orders::ZergBirth);
    } else {
        let cu = g.get(unit::connected_unit, u);
        if ut == unit_types::Terran_Nuclear_Missile && cu != NIL {
            if unit_is_ghost(g, tyof(g, cu)) {
                g.set(unit_union::ghost_nuke_dot, cu, NIL);
            }
            g.set(unit::order_state, cu, 0);
        }
        kill_unit(g, u);
    }
    true
}

/// bwgame.h:2430-2441 (12 lines). C++: `void cancel_build_queue(unit_t* u, size_t index)`
pub fn cancel_build_queue<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, index: u32) {
    if index >= bq_len(g, u) {
        return;
    }
    let unit_type = bq_get(g, u, index);
    bq_erase(g, u, index);
    let owner = g.get(unit::owner, u) as i32;
    let cbu = g.get(unit::current_build_unit, u);
    if index != 0 || cbu == NIL {
        if !ut_building(g, unit_type) {
            refund_unit_costs(g, owner, unit_type);
        }
    } else {
        cancel_building_unit(g, cbu);
    }
}

/// bwgame.h:2443-2445 (3 lines). C++: `void cancel_build_queue(unit_t* u)`
pub fn cancel_build_queue_2<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    loop {
        let n = bq_len(g, u);
        if n == 0 {
            break;
        }
        cancel_build_queue(g, u, n - 1);
    }
}

/// bwgame.h:2447-2473 (27 lines). C++: `void place_building(unit_t* u, const order_type_t* order_type, const unit_type_t* unit_type, xy position)`
pub fn place_building<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, order_type: OrderTypeId, unit_type: UnitTypeId, position: Xy) {
    if order_type == orders::BuildingLand {
        set_unit_order_4(g, u, order_type, position);
        return;
    }
    let ut = tyof(g, u);
    let cur = g.get(unit::order_type, u);
    if ut == unit_types::Zerg_Drone {
        if cur == orders::DroneBuild {
            return;
        }
        if cur == orders::DroneLand && (u_order_not_interruptible(g, u) || u_iscript_nobrk(g, u)) {
            return;
        }
    }
    if ut == unit_types::Zerg_Nydus_Canal && order_type == orders::BuildNydusExit {
        set_unit_order_4(g, u, order_type, position);
        return;
    }
    if order_type == orders::CTFCOP2 {
        set_unit_order_4(g, u, order_type, position);
        return;
    }
    let owner = g.get(unit::owner, u) as i32;
    if !has_available_supply_for(g, owner, unit_type, true) {
        return;
    }
    if !has_available_resources_for(g, owner, unit_type, true) {
        return;
    }
    set_unit_order_4(g, u, order_type, position);
    cancel_build_queue_2(g, u);
    if ut_building(g, ut) && ut_building(g, unit_type) {
        g.set(unit::building_addon_build_type, u, unit_type);
    } else {
        build_queue_push(g, u, unit_type);
    }
}

/// bwgame.h:2475-2479 (5 lines). C++: `bool player_has_supply_and_resources_for(int owner, const unit_type_t* unit_type, bool show_error = false)`
pub fn player_has_supply_and_resources_for<M: Mem>(g: &mut GameState<'_, M>, owner: i32, unit_type: UnitTypeId, show_error: bool) -> bool {
    if !has_available_supply_for(g, owner, unit_type, show_error) {
        return false;
    }
    if !has_available_resources_for(g, owner, unit_type, show_error) {
        return false;
    }
    true
}

/// bwgame.h:2481-2488 (8 lines). C++: `unit_t* get_building_at_center_position(xy pos, const unit_type_t* unit_type) const`
/// `&mut`: the finder search mutates its depth counter and visited flags (see module doc).
pub fn get_building_at_center_position<M: Mem>(g: &mut GameState<'_, M>, pos: Xy, unit_type: UnitTypeId) -> UnitId {
    let (mw, mh) = (g.t.map.max_unit_width, g.t.map.max_unit_height);
    let area = Rect { from: pos, to: Xy { x: pos.x.wrapping_add(mw), y: pos.y.wrapping_add(mh) } };
    let mut s = fs_open(g, area);
    while s.i != s.end {
        let n = fs_cur(g, &s);
        if tyof(g, n) == unit_type {
            let p = upos(g, n);
            if p.x / 32 == pos.x / 32 && p.y / 32 == pos.y / 32 {
                fs_close(g, &s);
                return n;
            }
        }
        fs_next(g, &mut s);
    }
    fs_close(g, &s);
    NIL
}

/// bwgame.h:2490-2498 (9 lines). C++: `bool is_in_psionic_matrix_range(xy rel) const`
pub fn is_in_psionic_matrix_range<M: Mem>(g: &GameState<'_, M>, rel: Xy) -> bool {
    let mut x = rel.x.unsigned_abs();
    let mut y = rel.y.unsigned_abs();
    if x >= 256 {
        return false;
    }
    if y >= 160 {
        return false;
    }
    if rel.x < 0 {
        x = x.wrapping_sub(1);
    }
    if rel.y < 0 {
        y = y.wrapping_sub(1);
    }
    // y/32 <= 4 and x/32 <= 7 here (abs < 160/256)
    // direct indexing: rust-gpu cannot coerce `&[[bool; 8]; 5]` to a slice
    PSI_FIELD_MASK[((y / 32) % 5) as usize][((x / 32) % 8) as usize]
}

/// bwgame.h:2500-2506 (7 lines). C++: `bool is_in_psionic_matrix(int owner, xy pos) const`
pub fn is_in_psionic_matrix<M: Mem>(g: &GameState<'_, M>, owner: i32, pos: Xy) -> bool {
    let l = list(game::psionic_matrix_units, 0);
    let link = building_union::pylon_psionic_matrix_link;
    let mut u = g.list_front(l);
    while u != NIL {
        if g.get(unit::owner, u) as i32 == owner {
            if is_in_psionic_matrix_range(g, xsub(pos, upos(g, u))) {
                return true;
            }
        }
        u = g.link_next(link, u);
    }
    false
}

/// bwgame.h:2508-2623 (116 lines). C++: `bool can_place_building(const unit_t* u, int owner, const unit_type_t* unit_type, xy pos, bool check_undetected_units, bool check_invisible_tiles) const`
/// `u == NIL` is C++ `nullptr`. `&mut`: finder searches (see module doc).
pub fn can_place_building<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, owner: i32, unit_type: UnitTypeId, pos: Xy, check_undetected_units: bool, check_invisible_tiles: bool) -> bool {
    let psize = placement(g, unit_type);
    // (pos.x - w/2) / 32u: int / unsigned is an unsigned division, so a negative numerator wraps to a huge tile index.
    let mut tile_pos_x = ((pos.x.wrapping_sub(psize.x / 2)) as u32) / 32;
    let mut tile_pos_y = ((pos.y.wrapping_sub(psize.y / 2)) as u32) / 32;
    let mut tile_size_x = (psize.x as u32) / 32;
    let mut tile_size_y = (psize.y as u32) / 32;
    let mw = g.get0(game::map_tile_width);
    let mh = g.get0(game::map_tile_height);
    if tile_pos_x >= mw {
        return false;
    }
    if tile_pos_y >= mh {
        return false;
    }
    if tile_pos_x as u64 + tile_size_x as u64 > mw as u64 {
        return false;
    }
    if tile_pos_y as u64 + tile_size_y as u64 > mh as u64 {
        return false;
    }
    if u != NIL && !u_flying(g, u) && !u_grounded_building(g, u) {
        let to = Xy { x: tile_pos_x.wrapping_mul(32) as i32, y: tile_pos_y.wrapping_mul(32) as i32 };
        if !is_reachable_2(g, u, to) {
            return false;
        }
    }
    let visibility_mask: i32 = 1i32 << (owner as u32 & 31);

    if unit_is_refinery(g, unit_type) {
        let gp = placement(g, unit_types::Resource_Vespene_Geyser);
        tile_size_x = (gp.x as u32) / 32;
        tile_size_y = (gp.y as u32) / 32;

        let mut any_visible = false;
        let mut y = tile_pos_y;
        while y != tile_pos_y + tile_size_y {
            let mut x = tile_pos_x;
            while x != tile_pos_x + tile_size_x {
                let idx = y * mw + x;
                let explored = g.get_at(map::tile_explored, 0u32, idx) as i32;
                let visible = g.get_at(map::tile_visible, 0u32, idx) as i32;
                if explored & visibility_mask != 0 {
                    return false;
                }
                if !any_visible && (visible & visibility_mask) == 0 {
                    any_visible = true;
                }
                x += 1;
            }
            y += 1;
        }
        if !any_visible {
            return true;
        }

        let mut gas_pos = Xy { x: tile_pos_x.wrapping_mul(32) as i32, y: tile_pos_y.wrapping_mul(32) as i32 };
        gas_pos = xadd(gas_pos, xhalf(gp));
        return get_building_at_center_position(g, gas_pos, unit_types::Resource_Vespene_Geyser) != NIL;
    }
    if ut_requires_psionic_matrix(g, unit_type) {
        if !is_in_psionic_matrix(g, owner, pos) {
            return false;
        }
    }
    let is_nydus_exit = u != NIL && unit_is_nydus(g, tyof(g, u));
    if ut_requires_creep(g, unit_type) || is_nydus_exit {
        let mut y = tile_pos_y;
        while y != tile_pos_y + tile_size_y {
            let mut x = tile_pos_x;
            while x != tile_pos_x + tile_size_x {
                let idx = y * mw + x;
                let explored = g.get_at(map::tile_explored, 0u32, idx) as i32;
                let visible = g.get_at(map::tile_visible, 0u32, idx) as i32;
                let flags = g.get_at(map::tile_flags, 0u32, idx) as i32;
                if explored & visibility_mask != 0 {
                    return false;
                }
                // `~tile.visible & visibility_mask` is int arithmetic: ~ sets the high bits (owners >= 8 always pass).
                if check_invisible_tiles || is_nydus_exit || (!visible) & visibility_mask != 0 {
                    if (!flags) & (tile_t::flag_has_creep as i32) != 0 {
                        return false;
                    }
                }
                x += 1;
            }
            y += 1;
        }
    } else {
        let check_unk4 = !unit_is_non_flag_beacon(g, unit_type);
        let is_resource_depot = ut_resource_depot(g, unit_type);
        let mut flags_mask = (tile_t::flag_partially_walkable | tile_t::flag_unbuildable) as i32;
        if unit_race(g, unit_type) != race_t::zerg {
            flags_mask |= tile_t::flag_has_creep as i32;
        }

        let mut y = tile_pos_y;
        while y != tile_pos_y + tile_size_y {
            let mut x = tile_pos_x;
            while x != tile_pos_x + tile_size_x {
                let idx = y * mw + x;
                let explored = g.get_at(map::tile_explored, 0u32, idx) as i32;
                let visible = g.get_at(map::tile_visible, 0u32, idx) as i32;
                let flags = g.get_at(map::tile_flags, 0u32, idx) as i32;
                if explored & visibility_mask != 0 {
                    return false;
                }
                if visible & visibility_mask != 0
                    || (flags & flags_mask) == 0
                    || (check_unk4 && flags & (tile_t::flag_unk4 as i32) != 0)
                {
                    if is_resource_depot {
                        let (xi, yi) = (x as i32, y as i32);
                        let bb = Rect {
                            from: Xy { x: 32 * (xi - 3), y: 32 * (yi - 3) },
                            to: Xy { x: 32 * (xi + 4), y: 32 * (yi + 4) },
                        };
                        let mut s = fs_open(g, bb);
                        while s.i != s.end {
                            let n = fs_cur(g, &s);
                            if ut_resource(g, tyof(g, n)) {
                                fs_close(g, &s);
                                return false;
                            }
                            fs_next(g, &mut s);
                        }
                        fs_close(g, &s);
                    }
                } else {
                    return false;
                }
                x += 1;
            }
            y += 1;
        }
    }

    {
        let mut y = tile_pos_y;
        while y != tile_pos_y + tile_size_y {
            let mut x = tile_pos_x;
            while x != tile_pos_x + tile_size_x {
                let idx = y * mw + x;
                let visible = g.get_at(map::tile_visible, 0u32, idx) as i32;
                let flags = g.get_at(map::tile_flags, 0u32, idx) as i32;
                if check_invisible_tiles || (visible & visibility_mask) == 0 {
                    if flags & (tile_t::flag_occupied as i32) != 0 {
                        if u == NIL {
                            return false;
                        }
                        if !u_grounded_building(g, u) {
                            return false;
                        }
                        if unit_is_nydus(g, tyof(g, u)) {
                            return false;
                        }
                        if us_hidden(g, u) {
                            return false;
                        }
                        let bb = g.get_rect(unit::unit_finder_bounding_box, u);
                        let (xi, yi) = (x as i32, y as i32);
                        if bb.from.x >= xi * 32 + 32 {
                            return false;
                        }
                        if bb.to.x <= xi * 32 {
                            return false;
                        }
                        if bb.from.y >= yi * 32 + 32 {
                            return false;
                        }
                        if bb.to.y <= yi * 32 {
                            return false;
                        }
                    }
                }
                x += 1;
            }
            y += 1;
        }
    }

    let is_addon = ut_addon(g, unit_type);

    let origin = xadd(Xy { x: tile_pos_x.wrapping_mul(32) as i32, y: tile_pos_y.wrapping_mul(32) as i32 }, xhalf(psize));
    let search_bb = unit_type_inner_bounding_box_2(g, unit_type, origin);
    let mut s = fs_open(g, search_bb);
    while s.i != s.end {
        let n = fs_cur(g, &s);
        'body: {
            if n == u {
                break 'body;
            }
            if is_addon && u_can_move(g, n) {
                break 'body;
            }
            if u_flying(g, n) {
                break 'body;
            }
            if u_grounded_building(g, n) {
                break 'body;
            }
            let nt = tyof(g, n);
            if nt == unit_types::Spell_Dark_Swarm {
                break 'body;
            }
            if nt == unit_types::Spell_Disruption_Web {
                break 'body;
            }
            if u != NIL && !check_undetected_units && unit_target_is_undetected(g, u, n) {
                break 'body;
            }

            let nbb = g.get_rect(unit::unit_finder_bounding_box, n);
            let mut y = tile_pos_y;
            while y != tile_pos_y + tile_size_y {
                let mut x = tile_pos_x;
                while x != tile_pos_x + tile_size_x {
                    let idx = y * mw + x;
                    let visible = g.get_at(map::tile_visible, 0u32, idx) as i32;
                    if check_invisible_tiles || (visible & visibility_mask) == 0 {
                        let (xi, yi) = (x as i32, y as i32);
                        let skip = nbb.from.x >= xi * 32 + 32
                            || nbb.to.x <= xi * 32
                            || nbb.from.y >= yi * 32 + 32
                            || nbb.to.y <= yi * 32;
                        if !skip {
                            fs_close(g, &s);
                            return false;
                        }
                    }
                    x += 1;
                }
                y += 1;
            }
        }
        fs_next(g, &mut s);
    }
    fs_close(g, &s);

    true
}

// ---------------------------------------------------------------- addons, neutral, research/upgrade cancel
/// bwgame.h:3417-3423 (7 lines). C++: `void make_unit_neutral(unit_t* u)`
pub fn make_unit_neutral<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let cbu = g.get(unit::current_build_unit, u);
    if g.get(unit::secondary_order_type, u) == orders::BuildAddon && u_grounded_building(g, u) && cbu != NIL {
        if !u_completed(g, cbu) {
            cancel_building_unit(g, cbu);
        }
    }
    give_unit_to(g, u, 11);
    if !u_hallucination(g, u) {
        set_secondary_order(g, u, orders::Nothing);
    }
}

/// bwgame.h:3425-3433 (9 lines). C++: `void building_abandon_addon(unit_t* u)`
pub fn building_abandon_addon<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let addon = g.get(unit::building_addon, u);
    if addon == NIL {
        return;
    }
    make_unit_neutral(g, addon);
    g.set(unit::building_addon, u, NIL);
    // todo(C++): callback for sound
    // make_thingy_setter(iscript_unit, addon): RAII set/restore of the iscript context unit
    let prev = g.sc.iscript_unit;
    g.sc.iscript_unit = addon;
    sprite_run_anim(g, spr(g, addon), anim::LiftOff);
    g.sc.iscript_unit = prev;
}

/// bwgame.h:3454-3469 (16 lines). C++: `bool unit_can_attach_addon(const unit_t* u, const unit_t* addon) const`
pub fn unit_can_attach_addon<M: Mem>(g: &GameState<'_, M>, u: UnitId, addon: UnitId) -> bool {
    let a = tyof(g, addon);
    let t = tyof(g, u);
    if a == unit_types::Terran_Comsat_Station {
        if t == unit_types::Terran_Command_Center {
            return true;
        }
    } else if a == unit_types::Terran_Nuclear_Silo {
        if t == unit_types::Terran_Command_Center {
            return true;
        }
    } else if a == unit_types::Terran_Control_Tower {
        if t == unit_types::Terran_Starport {
            return true;
        }
    } else if a == unit_types::Terran_Covert_Ops {
        if t == unit_types::Terran_Science_Facility {
            return true;
        }
    } else if a == unit_types::Terran_Physics_Lab {
        if t == unit_types::Terran_Science_Facility {
            return true;
        }
    } else if a == unit_types::Terran_Machine_Shop {
        if t == unit_types::Terran_Factory {
            return true;
        }
    }
    false
}

/// bwgame.h:3471-3483 (13 lines). C++: `unit_t* find_connecting_addon(const unit_t* u) const`
pub fn find_connecting_addon<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitId {
    let ut = tyof(g, u);
    let ps = placement(g, ut);
    let sp = upos(g, u);
    let from = xsub(xsub(sp, xhalf(ps)), Xy { x: 32, y: 32 });
    let bb = Rect { from, to: xadd(xadd(from, ps), Xy { x: 64, y: 64 }) };
    let pos = xsub(sp, xhalf(ps));
    find_unit_noexpand(g, bb, |g: &GameState<'_, M>, n: UnitId| {
        let nt = tyof(g, n);
        if !ut_addon(g, nt) {
            return false;
        }
        if g.get(unit::owner, n) != 11 {
            return false;
        }
        if !unit_can_attach_addon(g, u, n) {
            return false;
        }
        let r = unit_row(g, nt);
        let npos = xsub(xsub(upos(g, n), xhalf(placement(g, nt))), Xy { x: r.addon_x, y: r.addon_y });
        pos.x / 32 == npos.x / 32 && pos.y / 32 == npos.y / 32
    })
}

/// bwgame.h:3485-3494 (10 lines). C++: `void connect_addon(unit_t* u, unit_t* addon)`
pub fn connect_addon<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, addon: UnitId) {
    g.set(unit::building_addon, u, addon);
    let owner = g.get(unit::owner, u) as i32;
    M::rec_set_unit_owner(g, addon, owner, false);
    set_sprite_owner(g, addon, owner);
    let prev = g.sc.iscript_unit;
    g.sc.iscript_unit = addon;
    sprite_run_anim(g, spr(g, addon), anim::Landing);
    g.sc.iscript_unit = prev;
    if tyof(g, addon) == unit_types::Terran_Nuclear_Silo {
        let nuke = g.get(building_union::silo_nuke, addon);
        if nuke != NIL {
            M::rec_set_unit_owner(g, nuke, owner, false);
        }
    }
}

/// bwgame.h:3496-3499 (4 lines). C++: `void find_and_connect_addon(unit_t* u)`
pub fn find_and_connect_addon<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let addon = find_connecting_addon(g, u);
    if addon != NIL {
        connect_addon(g, u, addon);
    }
}

/// bwgame.h:3501-3515 (15 lines). C++: `void cancel_research(unit_t* u, bool unit_destroyed = false)`
pub fn cancel_research<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, unit_destroyed: bool) {
    let tech_type = g.get(unit::building_researching_type, u);
    if tech_type == enums::tech_types::None {
        return;
    }
    g.set(unit::building_researching_type, u, enums::tech_types::None);
    g.set(unit::building_upgrade_research_time, u, 0);
    let owner = g.get(unit::owner, u) as i32;
    g.set_at(player::tech_researching, owner as u32, tech_type as u32, false);
    let r = trow(g, tech_type);
    let (mc, gc) = (r.mineral_cost, r.gas_cost);
    if unit_destroyed {
        add_minerals(g, owner, mc.wrapping_mul(3) / 4);
        add_gas(g, owner, gc.wrapping_mul(3) / 4);
    } else {
        add_minerals(g, owner, mc);
        add_gas(g, owner, gc);
        sprite_run_anim(g, spr(g, u), anim::WorkingToIdle);
    }
}

/// bwgame.h:3517-3532 (16 lines). C++: `void cancel_upgrade(unit_t* u, bool unit_destroyed = false)`
pub fn cancel_upgrade<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, unit_destroyed: bool) {
    let upgrade_type = g.get(unit::building_upgrading_type, u);
    if upgrade_type == enums::upgrade_types::None {
        return;
    }
    g.set(unit::building_upgrading_type, u, enums::upgrade_types::None);
    g.set(unit::building_upgrade_research_time, u, 0);
    g.set(unit::building_upgrading_level, u, 0);
    let owner = g.get(unit::owner, u) as i32;
    g.set_at(player::upgrade_upgrading, owner as u32, upgrade_type as u32, false);
    if unit_destroyed {
        let m = upgrade_mineral_cost(g, owner, upgrade_type);
        let gs = upgrade_gas_cost(g, owner, upgrade_type);
        add_minerals(g, owner, m.wrapping_mul(3) / 4);
        add_gas(g, owner, gs.wrapping_mul(3) / 4);
    } else {
        let m = upgrade_mineral_cost(g, owner, upgrade_type);
        let gs = upgrade_gas_cost(g, owner, upgrade_type);
        add_minerals(g, owner, m);
        add_gas(g, owner, gs);
        sprite_run_anim(g, spr(g, u), anim::WorkingToIdle);
    }
}

/// bwgame.h:3534-3538 (5 lines). C++: `void apply_upgrades_to_player_units(int owner)`
pub fn apply_upgrades_to_player_units<M: Mem>(g: &mut GameState<'_, M>, owner: i32) {
    let l = list(player::units, owner as u32);
    let link = unit::player_units_link;
    let mut u = g.list_front(l);
    while u != NIL {
        crate::flingy_movement::update_unit_speed_upgrades(g, u);
        u = g.link_next(link, u);
    }
}

// ---------------------------------------------------------------- terran buildings: lift / land / addon
/// bwgame.h:5093-5118 (26 lines). C++: `void order_BuildingLiftoff(unit_t* u)`
pub fn order_BuildingLiftoff<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let ut = tyof(g, u);
    if !u_grounded_building(g, u) || !ut_flying_building(g, ut) {
        u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
        order_done(g, u, NO_TARGET);
        return;
    }
    if g.get(unit::building_addon, u) != NIL {
        building_abandon_addon(g, u);
    }
    if unit_is_factory(g, u) {
        g.set(unit::building_rally_unit, u, u);
    }
    let pos = upos(g, u);
    set_unit_tiles_unoccupied(g, ut, pos);
    u_unset_status_flag(g, u, unit_t::status_flag_grounded_building);
    u_set_status_flag(g, u, unit_t::status_flag_can_turn);
    u_set_status_flag_2(g, u, unit_t::status_flag_can_move, !ut_turret(g, ut));
    u_set_status_flag(g, u, unit_t::status_flag_flying);
    g.set(sprite::elevation_level, spr(g, u), 12);
    reset_movement_state(g, u);
    check_unit_collision(g, u);
    unit_finder_remove(g, u);
    unit_finder_insert(g, u);
    let ib = img_back(g, u);
    if g.get(image::modifier, ib) == 10 {
        let y = get_image_map_position(g, ib).y;
        g.set(image::frozen_y_value, ib, y);
        set_flag_u(g, ib as UnitId, image::flags, image_t::flag_y_frozen);
    }
    set_next_target_waypoint(g, u, Xy { x: pos.x, y: pos.y.wrapping_sub(42) });
    if ut == unit_types::Zerg_Infested_Command_Center {
        remove_creep_provider_2(g, u);
    }
    g.set(unit::order_type, u, orders::LiftingOff);
}

/// bwgame.h:5120-5156 (37 lines). C++: `void order_LiftingOff(unit_t* u)`
pub fn order_LiftingOff<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let os = g.get(unit::order_state, u);
    if os == 0 || os == 1 {
        if os == 0 {
            let waypoint = g.get_xy(flingy::next_target_waypoint, u);
            if g.get_xy(flingy::position, u) != waypoint
                && g.get(flingy::next_velocity_direction, u) != xy_direction_2(g, xsub(waypoint, upos(g, u)))
            {
                return;
            }
            g.set(unit::order_state, u, 1);
        }
        let ib = img_back(g, u);
        let dy = g.get_at(image::offset, ib, 1);
        let ut = tyof(g, u);
        let pos = xadd(upos(g, u), Xy { x: 0, y: dy.wrapping_sub(if ut_worker(g, ut) { 7 } else { 42 }) });
        set_unit_move_target(g, u, pos);
        set_next_target_waypoint(g, u, pos);
        g.set(unit::order_state, u, 2);
    } else if os == 2 || os == 3 {
        if os == 2 {
            let s = spr(g, u);
            sprite_run_anim(g, s, anim::LiftOff);
            let mi = g.get(sprite::main_image, s);
            let it = g.get(image::image_type, mi);
            if tat(g.t.images, it as usize).lift_off_filename_index != 0 {
                create_dust_sprite(g, s, sprite_types::SPRITEID_Building_Landing_Dust_Type1, 4, 0, 8, false);
                create_dust_sprite(g, s, sprite_types::SPRITEID_Building_Landing_Dust_Type1, 4, 16, 24, true);
            }
            g.set(flingy::flingy_top_speed, u, 256); // fp8::integer(1)
            set_next_speed(g, u, 256);
            g.set(unit::order_state, u, 3);
        }
        if unit_is_at_move_target(g, u) {
            if g.get(flingy::order_signal, u) & 0x10 != 0 {
                clear_signal(g, u, 0x10);
                let ut = tyof(g, u);
                if !ut_building(g, ut) {
                    let ft = g.get(flingy::flingy_type, u);
                    let base = tat(g.t.flingy, ft as usize).top_speed;
                    let sp = get_modified_unit_speed(g, u, base);
                    g.set(flingy::flingy_top_speed, u, sp);
                }
                let ib = img_back(g, u);
                if g.get(image::modifier, ib) == 10 {
                    g.set_at(image::offset, ib, 1, if ut_worker(g, ut) { 7 } else { 42 });
                    let f = g.get(image::flags, ib);
                    g.set(image::flags, ib, f & !image_t::flag_y_frozen);
                }
                u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
                order_done(g, u, NO_TARGET);
            }
        }
    }
}

/// bwgame.h:5158-5200 (43 lines). C++: `void order_PlaceAddon(unit_t* u)`
pub fn order_PlaceAddon<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let addon_type = g.get(unit::building_addon_build_type, u);
    if addon_type == unit_types::None || !ut_addon(g, addon_type) {
        return;
    }
    if g.get(unit::order_state, u) == 0 {
        if u_grounded_building(g, u) {
            let tp = otpos(g, u);
            let len = xy_length_2(g, xsub(to_xy_fp8(g, tp), g.get_xy(flingy::exact_position, u))) >> 8;
            if len == 0 {
                set_unit_move_target(g, u, tp);
                set_next_target_waypoint(g, u, tp);
                g.set(unit::order_state, u, 1);
            } else {
                set_unit_order_4(g, u, orders::BuildingLiftoff, tp);
                set_queued_order(g, u, false, orders::PlaceAddon, otp(tp));
            }
        } else {
            let tp = otpos(g, u);
            set_unit_order_4(g, u, orders::BuildingLand, tp);
            set_queued_order(g, u, false, orders::PlaceAddon, otp(tp));
        }
    }
    if g.get(unit::order_state, u) == 1 && unit_is_at_move_target(g, u) {
        let ut = tyof(g, u);
        let ar = unit_row(g, addon_type);
        let mut p = otpos(g, u);
        p = xsub(p, xhalf(placement(g, ut)));
        p = xadd(p, Xy { x: ar.addon_x, y: ar.addon_y });
        p = xadd(p, xhalf(placement(g, addon_type)));
        g.set_xy(unit::order_target_pos, u, p);
        let owner = g.get(unit::owner, u) as i32;
        if !player_has_supply_and_resources_for(g, owner, addon_type, true) {
            order_done(g, u, NO_TARGET);
        } else if !can_place_building(g, u, owner, addon_type, p, true, false) {
            // todo(C++): callback for error/sound
            order_done(g, u, NO_TARGET);
        } else {
            let addon = create_unit(g, addon_type, p, owner);
            if addon == NIL {
                // todo(C++): callback for error/sound
            } else {
                let ar = unit_row(g, addon_type);
                let (mc, gc) = (ar.mineral_cost, ar.gas_cost);
                add_minerals(g, owner, -mc);
                add_gas(g, owner, -gc);
                let io = idle_order(g, ut);
                set_unit_order(g, u, io);
                set_secondary_order(g, u, orders::BuildAddon);
                g.set(unit::current_build_unit, u, addon);
                set_unit_order(g, addon, orders::IncompleteBuilding);
                g.set(unit::connected_unit, addon, u);
            }
        }
    }
}

/// bwgame.h:5202-5294 (93 lines). C++: `void order_BuildingLand(unit_t* u)`
pub fn order_BuildingLand<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if u_grounded_building(g, u) {
        let tp = otpos(g, u);
        set_unit_order_4(g, u, orders::BuildingLiftoff, tp);
        set_queued_order(g, u, false, orders::BuildingLand, otp(tp));
        return;
    }
    let os = g.get(unit::order_state, u);
    if os == 0 {
        let ib = img_back(g, u);
        let oy = g.get_at(image::offset, ib, 1);
        let tp = otpos(g, u);
        let pos = Xy { x: tp.x, y: tp.y.wrapping_sub(oy) };
        set_unit_move_target(g, u, pos);
        set_next_target_waypoint(g, u, pos);
        g.set(unit::order_state, u, 1);
    } else if os == 1 {
        if unit_is_at_move_target(g, u) {
            let owner = g.get(unit::owner, u) as i32;
            let ut = tyof(g, u);
            let tp = otpos(g, u);
            if !can_place_building(g, u, owner, ut, tp, true, false) {
                // todo(C++): callback for error/sound
                let ql = list(unit::order_queue, u as u32);
                let front = g.list_front(ql);
                if front != NIL && g.get(order::order_type, front) == orders::PlaceAddon {
                    remove_queued_order(g, u, front);
                }
                order_done(g, u, NO_TARGET);
            } else {
                set_unit_tiles_occupied(g, ut, tp);
                g.set(unit::building_is_landing, u, true);
                set_unit_move_target(g, u, tp);
                set_next_target_waypoint(g, u, tp);
                let ib = img_back(g, u);
                if g.get(image::modifier, ib) == 10 {
                    let y = get_image_map_position(g, ib).y;
                    g.set(image::frozen_y_value, ib, y);
                    set_flag_u(g, ib as UnitId, image::flags, image_t::flag_y_frozen);
                }
                u_set_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
                g.set(flingy::flingy_top_speed, u, 256);
                set_next_speed(g, u, 256);
                g.set(unit::order_state, u, 2);
            }
        }
    } else if os == 2 {
        let waypoint = g.get_xy(flingy::next_target_waypoint, u);
        if g.get_xy(flingy::position, u) == waypoint
            || g.get(flingy::next_velocity_direction, u) == xy_direction_2(g, xsub(waypoint, upos(g, u)))
        {
            sprite_run_anim(g, spr(g, u), anim::Landing);
            g.set(unit::order_state, u, 3);
        }
    }
    if g.get(unit::order_state, u) == 3 {
        if g.get(flingy::order_signal, u) & 0x10 != 0 && unit_is_at_move_target(g, u) {
            clear_signal(g, u, 0x10);
            unit_finder_remove(g, u);
            if u_flying(g, u) {
                decrement_repulse_field(g, u);
            }
            u_unset_status_flag(g, u, unit_t::status_flag_flying);
            u_unset_status_flag(g, u, unit_t::status_flag_can_turn);
            u_unset_status_flag(g, u, unit_t::status_flag_can_move);
            u_set_status_flag(g, u, unit_t::status_flag_grounded_building);
            g.set(sprite::elevation_level, spr(g, u), 4);
            reset_movement_state(g, u);
            let tp = otpos(g, u);
            move_unit(g, u, tp);
            unit_finder_insert(g, u);
            check_unit_collision(g, u);
            let ib = img_back(g, u);
            g.set_at(image::offset, ib, 1, 0);
            if g.get(image::modifier, ib) == 10 {
                let f = g.get(image::flags, ib);
                g.set(image::flags, ib, f & !image_t::flag_y_frozen);
            }
            let s = spr(g, u);
            let mi = g.get(sprite::main_image, s);
            let it = g.get(image::image_type, mi);
            if tat(g.t.images, it as usize).landing_dust_filename_index != 0 {
                create_dust_sprite(g, s, sprite_types::SPRITEID_Building_Landing_Dust_Type1, 3, 0, 8, false);
                create_dust_sprite(g, s, sprite_types::SPRITEID_Building_Landing_Dust_Type1, 3, 16, 24, true);
            }
            g.set(unit::building_is_landing, u, false);
            let bb = unit_sprite_inner_bounding_box(g, u);
            let mut fs = fs_open(g, bb);
            while fs.i != fs.end {
                let n = fs_cur(g, &fs);
                'body: {
                    if n == u {
                        break 'body;
                    }
                    if unit_target_is_enemy(g, n, u) {
                        break 'body;
                    }
                    if (!unit_can_move(g, n) && unit_can_attack(g, n)) || u_burrowed(g, n) {
                        kill_unit(g, n);
                    }
                }
                fs_next(g, &mut fs);
            }
            fs_close(g, &fs);
            let ql = list(unit::order_queue, u as u32);
            if !g.list_empty(ql) {
                let o = g.list_front(ql);
                let ot = g.get(order::order_type, o);
                if ot == orders::Move || ot == orders::Follow {
                    queue_order_front(g, u, orders::BuildingLiftoff, NO_TARGET);
                } else {
                    loop {
                        let b = g.list_back(ql);
                        if b == NIL || g.get(order::order_type, b) == orders::PlaceAddon {
                            break;
                        }
                        remove_queued_order(g, u, b);
                    }
                    if g.list_empty(ql) {
                        let io = idle_order(g, tyof(g, u));
                        set_unit_order(g, u, io);
                    }
                }
            }
            let bb = unit_sprite_inner_bounding_box(g, u);
            let mut fs = fs_open(g, bb);
            while fs.i != fs.end {
                let n = fs_cur(g, &fs);
                'body: {
                    if n == u {
                        break 'body;
                    }
                    if u_grounded_building(g, n) || !unit_can_move(g, n) {
                        if unit_can_attack(g, n) && g.get(unit::order_type, n) != orders::Die {
                            set_unit_order(g, u, orders::BuildingLiftoff);
                            let io = idle_order(g, tyof(g, u));
                            set_queued_order(g, u, false, io, NO_TARGET);
                            fs_close(g, &fs);
                            // `break` out of the range-for: the destructor ran, nothing more to visit
                            u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
                            order_done(g, u, NO_TARGET);
                            find_and_connect_addon(g, u);
                            return;
                        }
                    }
                }
                fs_next(g, &mut fs);
            }
            fs_close(g, &fs);
            u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
            order_done(g, u, NO_TARGET);
            find_and_connect_addon(g, u);
        }
    }
}

/// bwgame.h:5296-5313 (18 lines). C++: `void order_ResearchTech(unit_t* u)`
pub fn order_ResearchTech<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let tech = g.get(unit::building_researching_type, u);
    let owner = g.get(unit::owner, u) as i32;
    // `done` lambda
    if tech == enums::tech_types::None {
        g.set(unit::building_researching_type, u, enums::tech_types::None);
        sprite_run_anim(g, spr(g, u), anim::WorkingToIdle);
        order_done(g, u, NO_TARGET);
        return;
    }
    // `upgrade_research_time-- == 0 || ...`: the decrement always happens (left operand of ||)
    let t = g.get(unit::building_upgrade_research_time, u);
    g.set(unit::building_upgrade_research_time, u, t.wrapping_sub(1));
    if t == 0 || player_has_researched(g, owner, tech) || g.get0(game::cheat_operation_cwal) {
        // todo(C++): callback for sound
        g.set_at(player::tech_researched, owner as u32, tech as u32, true);
        g.set(unit::building_researching_type, u, enums::tech_types::None);
        g.set_at(player::tech_researching, owner as u32, tech as u32, false);
        sprite_run_anim(g, spr(g, u), anim::WorkingToIdle);
        order_done(g, u, NO_TARGET);
    }
}

/// bwgame.h:5315-5337 (23 lines). C++: `void order_Upgrade(unit_t* u)`
pub fn order_Upgrade<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let upgrade = g.get(unit::building_upgrading_type, u);
    let owner = g.get(unit::owner, u) as i32;
    let none = enums::upgrade_types::None;
    if !u_grounded_building(g, u) || upgrade == none {
        g.set(unit::building_upgrading_type, u, none);
        g.set(unit::building_upgrading_level, u, 0);
        if upgrade != none {
            g.set_at(player::upgrade_upgrading, owner as u32, upgrade as u32, false);
        }
        sprite_run_anim(g, spr(g, u), anim::WorkingToIdle);
        order_done(g, u, NO_TARGET);
        return;
    }
    let level = g.get(unit::building_upgrading_level, u);
    let already_upgraded = player_upgrade_level(g, owner, upgrade) >= level;
    let t = g.get(unit::building_upgrade_research_time, u);
    g.set(unit::building_upgrade_research_time, u, t.wrapping_sub(1));
    if t == 0 || already_upgraded || g.get0(game::cheat_operation_cwal) {
        // todo(C++): callback for sound
        if !already_upgraded && player_max_upgrade_level(g, owner, upgrade) >= level {
            g.set_at(player::upgrade_levels, owner as u32, upgrade as u32, level as u8);
            apply_upgrades_to_player_units(g, owner);
        }
        g.set(unit::building_upgrading_type, u, none);
        g.set(unit::building_upgrading_level, u, 0);
        g.set_at(player::upgrade_upgrading, owner as u32, upgrade as u32, false);
        sprite_run_anim(g, spr(g, u), anim::WorkingToIdle);
        order_done(g, u, NO_TARGET);
    }
}

// ---------------------------------------------------------------- zerg
/// bwgame.h:6253-6291 (39 lines). C++: `void order_Larva(unit_t* u)`
pub fn order_Larva<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    /// `is_on_correct_side` lambda (6272-6277)
    fn on_correct_side(order_state: i32, bb: Rect, pos: Xy) -> bool {
        if order_state == 0 {
            pos.x <= bb.from.x
        } else if order_state == 1 {
            pos.y <= bb.from.y
        } else if order_state == 2 {
            pos.x >= bb.to.x
        } else {
            pos.y >= bb.to.y
        }
    }
    let hatchery = g.get(unit::connected_unit, u);
    if hatchery != NIL && !unit_target_in_range(g, u, hatchery, 10) {
        move_to_target(g, u, hatchery);
        let hp = upos(g, hatchery);
        set_next_target_waypoint(g, u, hp);
    }
    let mtu = g.get(flingy::move_target_unit, u);
    let at_target = unit_is_at_move_target(g, u);
    let mt_off = if at_target {
        false
    } else if mtu != NIL && mpos(g, u) != upos(g, mtu) {
        let mp = mpos(g, u);
        !tile_has_creep(g, mp)
    } else {
        false
    };
    if at_target || mt_off {
        let mtu = g.get(flingy::move_target_unit, u);
        if (hatchery == NIL || mtu != hatchery) && {
            let p = upos(g, u);
            !tile_has_creep(g, p)
        } {
            kill_unit(g, u);
            return;
        }
        let rv = lcg_rand(g, 20);
        let mut target_pos = upos(g, u);
        if rv & 8 != 0 {
            target_pos.x += 10;
        } else {
            target_pos.x -= 10;
        }
        if rv & 0x80 != 0 {
            target_pos.y += 10;
        } else {
            target_pos.y -= 10;
        }
        if is_in_map_bounds_3(g, target_pos) && tile_has_creep(g, target_pos) {
            if hatchery != NIL {
                let bb = unit_sprite_inner_bounding_box(g, hatchery);
                let os = g.get(unit::order_state, u);
                if !on_correct_side(os, bb, target_pos) {
                    if on_correct_side(os, bb, upos(g, u)) {
                        return;
                    }
                    let hp = upos(g, hatchery);
                    if os == 0 {
                        target_pos = Xy { x: bb.from.x - 10, y: hp.y };
                    } else if os == 1 {
                        target_pos = Xy { x: hp.x, y: bb.from.y - 10 };
                    } else if os == 2 {
                        target_pos = Xy { x: bb.to.x + 10, y: hp.y };
                    } else {
                        target_pos = Xy { x: hp.x, y: bb.to.y + 10 };
                    }
                }
            }
            set_unit_move_target(g, u, target_pos);
            set_next_target_waypoint(g, u, target_pos);
        }
    }
}

/// bwgame.h:6293-6296 (4 lines). C++: `void order_InitCreepGrowth(unit_t* u)`
pub fn order_InitCreepGrowth<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    set_secondary_order(g, u, orders::SpreadCreep);
    let io = idle_order(g, tyof(g, u));
    set_unit_order(g, u, io);
}

/// bwgame.h:6298-6344 (47 lines). C++: `void order_ZergUnitMorph(unit_t* u)`
pub fn order_ZergUnitMorph<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if bq_len(g, u) == 0 {
        g.fail(ErrorFlag::Invariant, 6299);
        return;
    }
    let unit_type = bq_get(g, u, 0);
    let os = g.get(unit::order_state, u);
    if os == 0 {
        let ut = tyof(g, u);
        let mut egg_type = unit_types::None;
        if ut == unit_types::Zerg_Larva {
            egg_type = unit_types::Zerg_Egg;
        } else if ut == unit_types::Zerg_Hydralisk {
            egg_type = unit_types::Zerg_Lurker_Egg;
        } else if ut == unit_types::Zerg_Mutalisk {
            egg_type = unit_types::Zerg_Cocoon;
        }
        if egg_type == unit_types::None {
            g.fail(ErrorFlag::Invariant, 6306);
            return;
        }
        let owner = g.get(unit::owner, u) as i32;
        if !has_available_supply_for(g, owner, unit_type, true) {
            cancel_build_queue_2(g, u);
            let io = idle_order(g, ut);
            set_unit_order(g, u, io);
            return;
        }
        add_completed_unit(g, u, -1, false);
        u_unset_status_flag(g, u, unit_t::status_flag_completed);
        morph_unit(g, u, egg_type);
        g.set(unit::remaining_build_time, u, unit_row(g, unit_type).build_time);
        g.set(unit::order_state, u, 1);
    } else if os == 1 {
        if g.get(unit::remaining_build_time, u) != 0 {
            tick_remaining_build_time(g, u);
        } else {
            sprite_run_anim(g, spr(g, u), anim::SpecialState1);
            g.set(unit::order_state, u, 2);
        }
    } else if os == 2 {
        if g.get(flingy::order_signal, u) & 4 != 0 {
            clear_signal(g, u, 4);
            morph_unit(g, u, unit_type);
            // todo(C++): callback for sound
            build_queue_clear_single(g, u);
            let ut = tyof(g, u);
            if unit_row(g, ut).construction_animation != 0 {
                set_construction_graphic(g, u, true);
                sprite_run_anim(g, spr(g, u), anim::SpecialState1);
                set_unit_order(g, u, orders::ZergBirth);
            } else {
                finish_building_unit(g, u);
                complete_unit(g, u);
                let cu = g.get(unit::connected_unit, u);
                if ut == unit_types::Zerg_Egg && cu != NIL {
                    rally_unit(g, u, cu);
                }
            }
        }
    }
}

/// bwgame.h:6346-6384 (39 lines). C++: `void order_ZergBirth(unit_t* u)`
pub fn order_ZergBirth<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if g.get(flingy::order_signal, u) & 4 == 0 {
        return;
    }
    clear_signal(g, u, 4);
    let mut u2 = NIL;
    let ut = tyof(g, u);
    let owner = g.get(unit::owner, u) as i32;
    if ut_two_units_in_one_egg(g, ut) {
        let s = spr(g, u);
        let mi = g.get(sprite::main_image, s);
        let sp = upos(g, u);
        let mut a = xadd(sp, get_image_lo_offset(g, mi, 3, 0, false));
        let mut b = xadd(sp, get_image_lo_offset(g, mi, 3, 1, false));
        a = restrict_move_target_to_valid_bounds(g, ut, a);
        b = restrict_move_target_to_valid_bounds(g, ut, b);
        move_unit(g, u, a);
        u2 = create_unit(g, ut, b, owner);
        if u2 != NIL {
            let t2 = tyof(g, u2);
            if t2 == unit_types::Zerg_Zergling {
                set_unit_heading(g, u2, 144);
            } else if t2 == unit_types::Zerg_Scourge {
                set_unit_heading(g, u2, 16);
            } else {
                // bwgame.h:6360: C++ turns `u` (not `u2`) here; kept as is
                set_unit_heading(g, u, 0);
            }
            finish_building_unit(g, u2);
            complete_unit(g, u2);
            copy_status_effects(g, u2, u);
        } else {
            // display_last_error_for_player
        }
    }
    set_construction_graphic(g, u, false);
    finish_building_unit(g, u);
    complete_unit(g, u);
    let mut pos = upos(g, u);
    let prev = g.get(unit::previous_unit_type, u);
    if !ut_two_units_in_one_egg(g, ut) && prev != unit_types::Zerg_Cocoon {
        if unit_row(g, tyof(g, u)).unknown1 == 0xc1 {
            pos.y -= 7;
        } else if u_flying(g, u) {
            pos.y -= 42;
        }
    }
    pos = restrict_move_target_to_valid_bounds(g, tyof(g, u), pos);
    if pos != upos(g, u) {
        move_unit(g, u, pos);
    }
    if prev != unit_types::Zerg_Cocoon && prev != unit_types::Zerg_Lurker_Egg {
        let cu = g.get(unit::connected_unit, u);
        if cu != NIL {
            rally_unit(g, u, cu);
            if u2 != NIL {
                rally_unit(g, u2, cu);
            }
        }
    }
    u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
    order_done(g, u, NO_TARGET);
}

/// bwgame.h:6386-6389 (4 lines). C++: `void order_DroneStartBuild(unit_t* u)`
pub fn order_DroneStartBuild<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let tp = otpos(g, u);
    set_unit_order_4(g, u, orders::DroneLand, tp);
    queue_order_back(g, u, orders::DroneBuild, otp(tp));
}

/// bwgame.h:6391-6460 (70 lines). C++: `void order_DroneLand(unit_t* u)`
pub fn order_DroneLand<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if bq_len(g, u) == 0 {
        g.fail(ErrorFlag::Invariant, 6392);
        return;
    }
    let build_type = bq_get(g, u, 0);
    let os = g.get(unit::order_state, u);
    if os == 0 {
        let tp = otpos(g, u);
        let pos = Xy { x: tp.x, y: tp.y - 7 };
        set_unit_move_target(g, u, pos);
        set_next_target_waypoint(g, u, pos);
        g.set(unit::order_state, u, 1);
    } else if os == 1 {
        if unit_is_at_move_target(g, u) {
            let mut success = false;
            let owner = g.get(unit::owner, u) as i32;
            let tp = otpos(g, u);
            if !u_immovable(g, u) {
                success = can_place_building(g, u, owner, build_type, tp, true, true);
                if success && build_type == unit_types::Zerg_Extractor {
                    let gas_u = get_building_at_center_position(g, tp, unit_types::Resource_Vespene_Geyser);
                    if gas_u != NIL && unit_target_in_range(g, u, gas_u, 32) {
                        u_unset_status_flag(g, u, unit_t::status_flag_ground_unit);
                        let el = unit_row(g, tyof(g, u)).elevation_level;
                        g.set(sprite::elevation_level, spr(g, u), el.wrapping_add(1));
                        set_queued_order(g, u, false, orders::ResetCollision, NO_TARGET);
                        let io = idle_order(g, tyof(g, u));
                        set_queued_order(g, u, false, io, NO_TARGET);
                        set_unit_move_target(g, u, tp);
                        set_next_target_waypoint(g, u, tp);
                        u_set_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
                        g.set(unit::order_state, u, 2);
                        return;
                    }
                }
            }
            if success {
                let len = xy_length_2(g, xsub(to_xy_fp8(g, tp), g.get_xy(flingy::exact_position, u))) >> 8;
                if len <= 128 {
                    let ib = img_back(g, u);
                    if g.get(image::modifier, ib) == 10 {
                        let y = get_image_map_position(g, ib).y;
                        g.set(image::frozen_y_value, ib, y);
                        set_flag_u(g, ib as UnitId, image::flags, image_t::flag_y_frozen);
                    }
                    set_unit_move_target(g, u, tp);
                    set_next_target_waypoint(g, u, tp);
                    u_set_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
                    g.set(unit::order_state, u, 2);
                } else {
                    success = false;
                }
            }
            if !success {
                // todo(C++): callback for sound
                remove_one_order(g, u, orders::DroneBuild);
                let io = idle_order(g, tyof(g, u));
                set_unit_order(g, u, io);
            }
        }
    } else if os == 2 {
        if unit_is_at_move_target(g, u) {
            let ib = img_back(g, u);
            if g.get(image::modifier, ib) == 10 {
                g.set_at(image::offset, ib, 1, 0);
                let f = g.get(image::flags, ib);
                g.set(image::flags, ib, f & !image_t::flag_y_frozen);
            }
            let ql = list(unit::order_queue, u as u32);
            if !u_immovable(g, u) {
                let front = g.list_front(ql);
                if front != NIL && g.get(order::order_type, front) == orders::DroneBuild {
                    let tp = otpos(g, u);
                    move_unit(g, u, tp);
                } else {
                    if g.get(image::modifier, ib) == 10 {
                        g.set_at(image::offset, ib, 1, 7);
                    }
                    queue_order_front(g, u, orders::ResetCollision, NO_TARGET);
                }
            } else {
                // todo(C++): callback for sound
                remove_one_order(g, u, orders::DroneBuild);
                if g.get(image::modifier, ib) == 10 {
                    g.set_at(image::offset, ib, 1, 7);
                }
                queue_order_front(g, u, orders::ResetCollision, NO_TARGET);
            }
            u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
            order_done(g, u, NO_TARGET);
        }
    }
}

/// `done` lambda of order_DroneBuild (6465-6470)
fn drone_build_done<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let ib = img_back(g, u);
    if g.get(image::modifier, ib) == 10 {
        g.set_at(image::offset, ib, 1, 7);
    }
    queue_order_front(g, u, orders::ResetCollision, NO_TARGET);
    u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
    order_done(g, u, NO_TARGET);
}

/// bwgame.h:6462-6506 (45 lines). C++: `void order_DroneBuild(unit_t* u)`
pub fn order_DroneBuild<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if bq_len(g, u) == 0 {
        g.fail(ErrorFlag::Invariant, 6463);
        return;
    }
    let build_type = bq_get(g, u, 0);
    if upos(g, u) != otpos(g, u) {
        drone_build_done(g, u);
        return;
    }
    let owner = g.get(unit::owner, u) as i32;
    let sp = upos(g, u);
    if !can_place_building(g, u, owner, build_type, sp, true, true) {
        // todo(C++): callback for sound
        drone_build_done(g, u);
        return;
    }
    if !has_available_supply_for(g, owner, build_type, true) || !has_available_resources_for(g, owner, build_type, true) {
        drone_build_done(g, u);
        return;
    }
    let r = unit_row(g, build_type);
    let (mc, gc) = (r.mineral_cost, r.gas_cost);
    add_minerals(g, owner, -mc);
    add_gas(g, owner, -gc);

    let powerup = if ut_worker(g, tyof(g, u)) { g.get(unit::worker_powerup, u) } else { NIL };
    if powerup != NIL {
        drop_carried_items(g, u);
    }
    if build_type == unit_types::Zerg_Extractor {
        let build_unit = build_refinery(g, u, build_type);
        if build_unit != NIL {
            set_flag_u_i(g, u, unit::user_action_flags, 4);
            kill_unit(g, u);
            zerg_building_start_construction(g, build_unit);
            create_image(g, image_types::IMAGEID_Vespene_Geyser2, spr(g, build_unit), ZERO, IMAGE_ORDER_BELOW, NIL);
        } else {
            drone_build_done(g, u);
        }
    } else {
        add_completed_unit(g, u, -1, false);
        u_unset_status_flag(g, u, unit_t::status_flag_completed);
        morph_unit(g, u, build_type);
        zerg_building_start_construction(g, u);
    }
    if powerup != NIL && ut_powerup(g, tyof(g, powerup)) {
        let origin = g.get_xy(building_union::powerup_origin, powerup);
        move_unit(g, powerup, origin);
    }
}
#[inline(always)]
fn set_flag_u_i<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, f: Fld<i32>, bit: i32) {
    let v = g.get(f, u);
    g.set(f, u, v | bit);
}

/// bwgame.h:6508-6567 (60 lines). C++: `void order_IncompleteMorphing(unit_t* u)`
pub fn order_IncompleteMorphing<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let mut build_type = tyof(g, u);
    if bq_len(g, u) != 0 {
        let queued_type = bq_get(g, u, 0);
        if unit_type_is_morphing_building(g, queued_type) {
            build_type = queued_type;
        }
    }
    let os = g.get(unit::order_state, u);
    let rbt = g.get(unit::remaining_build_time, u);
    let bt = unit_row(g, build_type).build_time;
    if os == 0 {
        if rbt < bt.wrapping_mul(3) / 4 {
            g.set(unit::order_state, u, os + 1);
        }
    } else if os == 1 {
        if tyof(g, u) == unit_types::Zerg_Extractor {
            destroy_image_from_to_2(g, u, image_types::IMAGEID_Vespene_Geyser2, image_types::IMAGEID_Vespene_Geyser2);
        }
        sprite_run_anim(g, spr(g, u), anim::SpecialState1);
        g.set(unit::order_state, u, os + 1);
    } else if os == 2 {
        if rbt < bt / 2 {
            g.set(unit::order_state, u, os + 1);
        }
    } else if os == 3 {
        sprite_run_anim(g, spr(g, u), anim::SpecialState2);
        g.set(unit::order_state, u, os + 1);
    } else if os == 4 {
        if rbt == 0 {
            g.set(unit::order_state, u, os + 1);
        }
    } else if os == 5 {
        // todo(C++): callback for sound
        sprite_run_anim(g, spr(g, u), anim::AlmostBuilt);
        g.set(unit::order_state, u, os + 1);
    } else if os == 6 {
        if g.get(flingy::order_signal, u) & 4 != 0 {
            clear_signal(g, u, 4);
            if unit_type_is_morphing_building(g, build_type) {
                u_set_status_flag(g, u, unit_t::status_flag_completed);
                add_completed_unit(g, u, -1, false);
                u_unset_status_flag(g, u, unit_t::status_flag_completed);
                let mut hp = g.get(thingy::hp, u);
                morph_unit(g, u, build_type);
                hp = hp.wrapping_add(unit_row(g, build_type).hitpoints);
                let prev = g.get(unit::previous_unit_type, u);
                if prev != unit_types::None {
                    hp = hp.wrapping_sub(unit_row(g, prev).hitpoints);
                }
                if hp < 256 {
                    hp = 256; // fp8::integer(1)
                }
                set_unit_hp(g, u, hp);
                g.set(unit::remaining_build_time, u, 0);
            }
            finish_building_unit(g, u);
            complete_unit(g, u);
            add_creep_provider(g, u);
            sprite_run_anim(g, spr(g, u), anim::AlmostBuilt);

            let pos = upos(g, u);
            set_creep_building_tiles(g, build_type, pos);
        }
        return;
    }
    tick_remaining_build_time(g, u);
    if !unit_type_is_morphing_building(g, build_type) {
        let hp = g.get(thingy::hp, u);
        let rate = g.get(unit::hp_construction_rate, u);
        if g.get0(game::cheat_operation_cwal) {
            set_unit_hp(g, u, hp.wrapping_add(rate.wrapping_mul(16)));
        } else {
            set_unit_hp(g, u, hp.wrapping_add(rate));
        }
    }
}

/// bwgame.h:6569-6584 (16 lines). C++: `void order_ZergBuildingMorph(unit_t* u)`
pub fn order_ZergBuildingMorph<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if bq_len(g, u) == 0 {
        g.fail(ErrorFlag::Invariant, 6570);
        return;
    }
    let build_type = bq_get(g, u, 0);
    let owner = g.get(unit::owner, u) as i32;
    if !has_available_supply_for(g, owner, build_type, true) || !has_available_resources_for(g, owner, build_type, true) {
        let io = idle_order(g, tyof(g, u));
        set_queued_order(g, u, false, io, NO_TARGET);
        // shouldn't there be an order_done(u) here? (OpenBW comment; kept)
        return;
    }
    let r = unit_row(g, build_type);
    let (mc, gc, bt) = (r.mineral_cost, r.gas_cost, r.build_time);
    add_minerals(g, owner, -mc);
    add_gas(g, owner, -gc);
    u_unset_status_flag(g, u, unit_t::status_flag_completed);
    set_construction_graphic(g, u, true);
    g.set(unit::remaining_build_time, u, bt);
    sprite_run_anim(g, spr(g, u), anim::SpecialState1);
    set_unit_order(g, u, orders::IncompleteMorphing);
}

/// bwgame.h:6703-6722 (20 lines). C++: `void order_BuildNydusExit(unit_t* u)`
pub fn order_BuildNydusExit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let owner = g.get(unit::owner, u) as i32;
    let tp = otpos(g, u);
    if !can_place_building(g, u, owner, unit_types::Zerg_Nydus_Canal, tp, true, false) {
        // todo(C++): callback for error/sound
        order_done(g, u, NO_TARGET);
        return;
    }
    let exit = create_unit(g, unit_types::Zerg_Nydus_Canal, tp, owner);
    if exit != NIL {
        set_construction_graphic(g, exit, true);
        let hp = unit_row(g, tyof(g, exit)).hitpoints / 10;
        g.set(thingy::hp, exit, hp);
        set_unit_order(g, exit, orders::IncompleteMorphing);
        add_creep_provider(g, exit);
        if unit_is_nydus(g, tyof(g, u)) {
            g.set(building_union::nydus_exit, u, exit);
        }
        if unit_is_nydus(g, tyof(g, exit)) {
            g.set(building_union::nydus_exit, exit, u);
        }
        order_done(g, u, NO_TARGET);
    } else {
        // display_last_error_for_player
        order_done(g, u, NO_TARGET);
    }
}

// ---------------------------------------------------------------- protoss
/// bwgame.h:6937-6995 (59 lines). C++: `void order_PlaceProtossBuilding(unit_t* u)`
pub fn order_PlaceProtossBuilding<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let os = g.get(unit::order_state, u);
    if os == 0 {
        let tp = otpos(g, u);
        set_unit_move_target(g, u, tp);
        set_next_target_waypoint(g, u, tp);
        g.set(unit::order_state, u, 1);
    } else if os == 1 || os == 2 {
        if bq_len(g, u) == 0 {
            g.fail(ErrorFlag::Invariant, 6943);
            return;
        }
        let build_type = bq_get(g, u, 0);
        if os == 2 && u_movement_flag(g, u, 2) {
            return;
        }
        let mut d = 70;
        if build_type == unit_types::Protoss_Assimilator {
            d += 18;
        }
        let tp = otpos(g, u);
        let len = xy_length_2(g, xsub(to_xy_fp8(g, tp), g.get_xy(flingy::exact_position, u))) >> 8;
        if len <= d {
            if os == 1 {
                stop_unit(g, u);
                let mt = mpos(g, u);
                set_next_target_waypoint(g, u, mt);
                g.set(unit::order_state, u, 2);
            } else {
                let owner = g.get(unit::owner, u) as i32;
                let can_build = player_has_supply_and_resources_for(g, owner, build_type, true)
                    && can_place_building(g, u, owner, build_type, tp, true, false);
                if can_build {
                    let r = unit_row(g, build_type);
                    let (mc, gc) = (r.mineral_cost, r.gas_cost);
                    add_minerals(g, owner, -mc);
                    add_gas(g, owner, -gc);
                    let build_unit = if build_type == unit_types::Protoss_Assimilator {
                        build_refinery(g, u, build_type)
                    } else {
                        create_unit(g, build_type, tp, owner)
                    };
                    build_queue_clear_single(g, u);
                    if build_unit != NIL {
                        let bs = spr(g, build_unit);
                        replace_sprite_images(g, bs, image_types::IMAGEID_Warp_Anchor, 0);
                        if build_type == unit_types::Protoss_Assimilator {
                            create_image(g, image_types::IMAGEID_Vespene_Geyser, bs, ZERO, IMAGE_ORDER_BELOW, NIL);
                        }
                        set_unit_order(g, build_unit, orders::IncompleteWarping);
                        g.set(unit::order_target_unit, u, build_unit);
                        g.set(unit::order_state, u, 3);
                        // play_sound(528, u)
                    } else {
                        // display_last_error_for_player
                        order_done(g, u, NO_TARGET);
                    }
                } else {
                    order_done(g, u, NO_TARGET);
                }
            }
        } else {
            if unit_is_at_move_target(g, u) {
                set_unit_move_target(g, u, tp);
                set_next_target_waypoint(g, u, tp);
            }
        }
    } else if os == 3 {
        let t = g.get(unit::order_target_unit, u);
        if t != NIL && tyof(g, t) == unit_types::Protoss_Assimilator && g.list_empty(list(unit::order_queue, u as u32)) {
            set_unit_order_3(g, u, orders::WaitForGas, t);
        } else {
            order_done(g, u, NO_TARGET);
        }
        sprite_run_anim(g, spr(g, u), anim::WalkingToIdle);
    }
}

/// bwgame.h:6997-7046 (50 lines). C++: `void order_IncompleteWarping(unit_t* u)`
pub fn order_IncompleteWarping<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let os = g.get(unit::order_state, u);
    if os == 0 {
        if g.get(unit::remaining_build_time, u) == 0 {
            sprite_run_anim(g, spr(g, u), anim::SpecialState1);
            // play_sound(529, u)
            g.set(unit::order_state, u, 1);
        }
    } else if os == 1 {
        if g.get(flingy::order_signal, u) & 1 != 0 {
            clear_signal(g, u, 1);
            let s = spr(g, u);
            let st = g.get(sprite::sprite_type, s);
            let img = tat(g.t.sprites, st as usize).image;
            replace_sprite_images(g, s, img as ImageTypeId, 0);

            let mi = g.get(sprite::main_image, s);
            iscript_set_script(g, mi, 193);
            iscript_run_anim(g, mi, anim::Init);
            let it = g.get(image::image_type, mi);
            iscript_set_script(g, mi, tat(g.t.images, it as usize).iscript_id);
            set_image_modifier(g, mi, 12);
            // iscript_execute(main_image, main_image->iscript_state): the state lives in the image's words
            let mut state = IscriptState {
                script_id: g.get(image::script_id, mi),
                program_counter: g.get(image::program_counter, mi),
                return_address: g.get(image::return_address, mi),
                animation: g.get(image::animation, mi),
                wait: g.get(image::wait, mi),
            };
            M::rec_iscript_execute(g, mi, &mut state, false, &mut 0, false);
            g.set(image::script_id, mi, state.script_id);
            g.set(image::program_counter, mi, state.program_counter);
            g.set(image::return_address, mi, state.return_address);
            g.set(image::animation, mi, state.animation);
            g.set(image::wait, mi, state.wait);

            g.set(unit::order_state, u, 2);
        }
        return;
    } else if os == 2 {
        if g.get(flingy::order_signal, u) & 1 != 0 {
            clear_signal(g, u, 1);
            let s = spr(g, u);
            let st = g.get(sprite::sprite_type, s);
            let img = tat(g.t.sprites, st as usize).image;
            replace_sprite_images(g, s, img as ImageTypeId, 0);
            sprite_run_anim(g, s, anim::WarpIn);
            g.set(unit::order_state, u, 3);
        }
        return;
    } else if os == 3 {
        if g.get(flingy::order_signal, u) & 1 == 0 {
            return;
        }
        clear_signal(g, u, 1);
        finish_building_unit(g, u);
        complete_unit(g, u);
        check_unit_collision(g, u);
        if u_disabled(g, u) {
            sprite_run_anim(g, spr(g, u), anim::Disable);
        }
    }
    let hp = g.get(thingy::hp, u);
    let sh = g.get(unit::shield_points, u);
    let hr = g.get(unit::hp_construction_rate, u);
    let sr = g.get(unit::shield_construction_rate, u);
    if g.get0(game::cheat_operation_cwal) {
        tick_remaining_build_time(g, u);
        set_unit_hp(g, u, hp.wrapping_add(hr.wrapping_mul(16)));
        set_unit_shield_points(g, u, sh.wrapping_add(sr.wrapping_mul(16)));
    } else {
        tick_remaining_build_time(g, u);
        set_unit_hp(g, u, hp.wrapping_add(hr));
        set_unit_shield_points(g, u, sh.wrapping_add(sr));
    }
}

/// bwgame.h:7048-7063 (16 lines). C++: `void order_InitializePsiProvider(unit_t* u)`
pub fn order_InitializePsiProvider<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if tyof(g, u) != unit_types::Protoss_Pylon {
        g.fail(ErrorFlag::Invariant, 7049);
        return;
    }
    let l = list(game::psionic_matrix_units, 0);
    let link = building_union::pylon_psionic_matrix_link;
    // C++ `!link.first`: "not in the list". Without a sentinel the list front also has prev == NIL.
    let in_list = g.link_prev(link, u) != NIL || g.list_front(l) == u;
    if !in_list {
        g.list_push_front(l, link, u);
        let pos = upos(g, u);
        let s = create_sprite(g, sprite_types::SPRITEID_Psi_Field_Right_Upper, pos, 0);
        g.set(building_union::pylon_psi_field_sprite, u, s);
        if s != NIL {
            set_flag_u(g, s as UnitId, sprite::flags, sprite_t::flag_hidden);
            set_sprite_visibility(g, s, 0);
        }
        g.set0(game::update_psionic_matrix, true);
    }
    let io = idle_order(g, tyof(g, u));
    set_unit_order(g, u, io);
    u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
    order_done(g, u, NO_TARGET);
}

/// bwgame.h:7065-7074 (10 lines). C++: `void order_InitializeArbiter(unit_t* u)`
pub fn order_InitializeArbiter<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if g.list_empty(list(unit::order_queue, u as u32)) {
        let io = idle_order(g, unit_types::Protoss_Arbiter);
        set_unit_order(g, u, io);
    }
    if !u_hallucination(g, u) {
        set_secondary_order(g, u, orders::CloakNearbyUnits);
    }
    u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
    order_done(g, u, NO_TARGET);
}

/// bwgame.h:7076-7121 (46 lines). C++: `void order_ArchonWarp(unit_t* u)`
pub fn order_ArchonWarp<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let ot = g.get(unit::order_type, u);
    let is_dark_archon = ot == orders::DarkArchonMeld;
    let target = g.get(unit::order_target_unit, u);
    if target == NIL
        || g.get(unit::owner, target) != g.get(unit::owner, u)
        || g.get(unit::order_type, target) != ot
        || g.get(unit::order_target_unit, target) != u
    {
        stop_unit(g, u);
        let mt = mpos(g, u);
        set_next_target_waypoint(g, u, mt);
        order_done(g, u, NO_TARGET);
        return;
    }
    if u_ground_unit(g, u) {
        let r = g.get(flingy::next_speed, u).wrapping_mul(2) >> 8; // (next_speed * 2).integer_part()
        if unit_target_in_range(g, u, target, r) {
            u_unset_status_flag(g, u, unit_t::status_flag_ground_unit);
            queue_order_front(g, u, orders::ResetCollision, NO_TARGET);
        }
    }
    let d = xy_length(g, xsub(upos(g, u), upos(g, target)));
    if d <= (if is_dark_archon { 20 } else { 2 }) {
        merge_status_effects(g, u, target);
        morph_unit(g, u, if is_dark_archon { unit_types::Protoss_Dark_Archon } else { unit_types::Protoss_Archon });
        if is_dark_archon {
            decloak_unit(g, u);
        }
        let s = spr(g, u);
        let f = g.get(sprite::flags, s);
        g.set(sprite::flags, s, f & !sprite_t::flag_iscript_nobrk);
        sprite_run_anim(g, s, anim::SpecialState1);
        let kc = g.get(unit::kill_count, u).wrapping_add(g.get(unit::kill_count, target));
        g.set(unit::kill_count, u, kc);
        if is_dark_archon {
            g.set(unit::energy, u, 50 << 8);
        }
        set_flag_u_i(g, target, unit::user_action_flags, 4);
        kill_unit(g, target);
        u_unset_status_flag(g, u, unit_t::status_flag_can_move);
        reset_movement_state(g, u);
        set_unit_order(g, u, orders::CompletingArchonSummon);
    } else {
        if g.get(unit::order_state, u) != 0 && unit_is_at_move_target(g, u) && u_immovable(g, u) {
            stop_unit(g, u);
            let mt = mpos(g, u);
            set_next_target_waypoint(g, u, mt);
            order_done(g, u, NO_TARGET);
        } else {
            g.set(unit::order_state, u, 1);
            if g.get(unit::move_target_timer, u) == 0 {
                if d <= (if is_dark_archon { 19 } else { 10 }) {
                    let m = xadd(upos(g, u), upos(g, target));
                    set_unit_move_target(g, u, Xy { x: m.x / 2, y: m.y / 2 });
                } else {
                    let tp = upos(g, target);
                    set_unit_move_target(g, u, tp);
                }
            }
        }
    }
}

// ---------------------------------------------------------------- production helpers and secondary orders
/// bwgame.h:8153-8179 (27 lines). C++: `bool resume_building_unit(unit_t* u, bool place_when_completed)`
pub fn resume_building_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, place_when_completed: bool) -> bool {
    let hp = g.get(thingy::hp, u);
    let rate = g.get(unit::hp_construction_rate, u);
    if g.get0(game::cheat_operation_cwal) {
        set_unit_hp(g, u, hp.wrapping_add(rate.wrapping_mul(16)));
        let t = g.get(unit::remaining_build_time, u);
        if t != 0 {
            g.set(unit::remaining_build_time, u, if t > 16 { t - 16 } else { 0 });
            return true;
        }
    } else {
        set_unit_hp(g, u, hp.wrapping_add(rate));
        let t = g.get(unit::remaining_build_time, u);
        if t != 0 {
            g.set(unit::remaining_build_time, u, t - 1);
            return true;
        }
    }
    finish_building_unit(g, u);
    if place_when_completed {
        if !place_completed_unit(g, u) {
            return false;
        }
    }
    complete_unit(g, u);
    if u_grounded_building(g, u) {
        if unit_race(g, tyof(g, u)) == race_t::terran {
            find_and_connect_addon(g, u);
        }
    } else {
        // todo(C++): callback for sound (morph)
    }
    true
}

/// bwgame.h:8181-8192 (12 lines). C++: `void rally_unit(unit_t* u, const unit_t* factory_unit)`
pub fn rally_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, factory_unit: UnitId) {
    if !unit_is_factory(g, factory_unit) {
        return;
    }
    let rpos = g.get_xy(unit::building_rally_pos, factory_unit);
    let runit = g.get(unit::building_rally_unit, factory_unit);
    if runit == factory_unit {
        return;
    }
    if rpos.x != 0 {
        if runit != NIL && g.get(unit::owner, runit) == g.get(unit::owner, u) {
            set_unit_order_3(g, u, orders::Follow, runit);
        } else {
            set_unit_order_4(g, u, orders::Move, rpos);
        }
    }
}

/// bwgame.h:8194-8240 (47 lines). C++: `void secondary_order_Train(unit_t* u)`
pub fn secondary_order_Train<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if unit_is_disabled(g, u) {
        return;
    }
    let ut = tyof(g, u);
    if unit_race(g, ut) == race_t::zerg && ut != unit_types::Zerg_Infested_Command_Center {
        return;
    }
    let sos = g.get(unit::secondary_order_state, u);
    let owner = g.get(unit::owner, u) as i32;
    if sos == 0 || sos == 1 {
        if bq_len(g, u) == 0 {
            set_secondary_order(g, u, orders::Nothing);
            sprite_run_anim(g, spr(g, u), anim::WorkingToIdle);
        } else {
            let mut build_unit = NIL;
            let build_unit_type = bq_get(g, u, 0);
            if u_grounded_building(g, u) || unit_is_carrier(g, ut) || unit_is_reaver(g, ut) {
                if has_available_supply_for(g, owner, build_unit_type, sos == 0) {
                    let pos = upos(g, u);
                    build_unit = create_unit(g, build_unit_type, pos, owner);
                    if build_unit == NIL {
                        // display_last_error_for_player
                    }
                }
            }
            g.set(unit::current_build_unit, u, build_unit);
            if build_unit != NIL {
                g.set(unit::secondary_order_state, u, 2);
                sprite_run_anim(g, spr(g, u), anim::IsWorking);
            } else {
                g.set(unit::secondary_order_state, u, 1);
            }
        }
    } else if sos == 2 {
        let build_unit = g.get(unit::current_build_unit, u);
        if build_unit != NIL {
            if resume_building_unit(g, build_unit, true) {
                if u_completed(g, build_unit) {
                    if tyof(g, build_unit) == unit_types::Terran_Nuclear_Missile {
                        hide_unit(g, build_unit, true);
                    } else {
                        rally_unit(g, build_unit, u);
                    }
                    if bq_len(g, u) != 0 {
                        bq_erase(g, u, 0);
                    }
                    g.set(unit::current_build_unit, u, NIL);
                    g.set(unit::secondary_order_state, u, 0);
                }
            } else {
                if bq_len(g, u) != 0 {
                    let cbu = g.get(unit::current_build_unit, u);
                    if cbu != NIL {
                        cancel_building_unit(g, cbu);
                    } else if !ut_building(g, bq_get(g, u, 0)) {
                        let f = bq_get(g, u, 0);
                        refund_unit_costs(g, owner, f);
                    }
                    bq_erase(g, u, 0);
                }
                g.set(unit::current_build_unit, u, NIL);
                g.set(unit::secondary_order_state, u, 0);
            }
        } else {
            g.set(unit::secondary_order_state, u, 0);
        }
    }
}

/// bwgame.h:8242-8263 (22 lines). C++: `void secondary_order_BuildAddon(unit_t* u)`
pub fn secondary_order_BuildAddon<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if unit_is_disabled(g, u) {
        return;
    }
    let addon = g.get(unit::current_build_unit, u);
    if addon == NIL {
        g.set(unit::building_addon_build_type, u, unit_types::None);
        set_secondary_order(g, u, orders::Nothing);
        return;
    }
    if !u_grounded_building(g, u) && !u_completed(g, addon) {
        cancel_building_unit(g, addon);
        g.set(unit::building_addon_build_type, u, unit_types::None);
        set_secondary_order(g, u, orders::Nothing);
        return;
    }
    resume_building_unit(g, addon, false);
    if u_completed(g, addon) {
        // callback for sound
        connect_addon(g, u, addon);
        g.set(unit::building_addon_build_type, u, unit_types::None);
        set_secondary_order(g, u, orders::Nothing);
    }
}

/// bwgame.h:8265-8267 (3 lines). C++: `void secondary_order_Cloak(unit_t* u)`
pub fn secondary_order_Cloak<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    set_unit_cloaked(g, u);
}

/// bwgame.h:8269-8271 (3 lines). C++: `void secondary_order_Decloak(unit_t* u)`
pub fn secondary_order_Decloak<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    set_secondary_order(g, u, orders::Nothing);
}

/// bwgame.h:8273-8290 (18 lines). C++: `void secondary_order_SpawningLarva(unit_t* u)`
pub fn secondary_order_SpawningLarva<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if g.get(unit::order_process_timer, u) != 0 {
        return;
    }
    if g.get(unit::owner, u) == 11 {
        return;
    }
    let mut larva_count = 0;
    let area = square_at(g, upos(g, u), 32 * 8);
    let mut s = fs_open(g, area);
    while s.i != s.end {
        let n = fs_cur(g, &s);
        'body: {
            if tyof(g, n) != unit_types::Zerg_Larva {
                break 'body;
            }
            if g.get(unit::connected_unit, n) != u {
                break 'body;
            }
            if us_hidden(g, n) {
                break 'body;
            }
            larva_count += 1;
            if larva_count >= 3 {
                fs_close(g, &s);
                return;
            }
        }
        fs_next(g, &mut s);
    }
    fs_close(g, &s);
    let lt = g.get(unit::building_larva_timer, u);
    if lt != 0 {
        g.set(unit::building_larva_timer, u, lt - 1);
        return;
    }
    if spawn_larva(g, u) != NIL {
        g.set(unit::building_larva_timer, u, 37);
    } else {
        g.set(unit::building_larva_timer, u, 3);
    }
}

/// bwgame.h:8292-8304 (13 lines). C++: `void secondary_order_SpreadCreep(unit_t* u)`
pub fn secondary_order_SpreadCreep<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if unit_is_hatchery(g, tyof(g, u)) {
        secondary_order_SpawningLarva(g, u);
    }
    let ct = g.get(unit::building_creep_timer, u);
    if ct != 0 {
        g.set(unit::building_creep_timer, u, ct - 1);
        return;
    }
    g.set(unit::building_creep_timer, u, 15);
    let mut any_tiles_occupied = false;
    let pos = upos(g, u);
    if !spread_creep(g, unit_types::Zerg_Hive, pos, &mut any_tiles_occupied) && !any_tiles_occupied {
        if unit_is_hatchery(g, tyof(g, u)) {
            set_secondary_order(g, u, orders::SpawningLarva);
        } else {
            set_secondary_order(g, u, orders::Nothing);
        }
    }
}

/// bwgame.h:8306-8327 (22 lines). C++: `void secondary_order_CloakNearbyUnits(unit_t* u)`
pub fn secondary_order_CloakNearbyUnits<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let w = unit_air_weapon(g, u);
    if w == weapon_types::None {
        g.fail(ErrorFlag::Invariant, 8308);
        return;
    }
    let range = weapon_max_range(g, u, w);
    let mut area = square_at(g, upos(g, u), range);
    let (mw, mh) = (g.get0(game::map_width) as i32, g.get0(game::map_height) as i32);
    if area.from.x < 0 {
        area.from.x = 0;
    } else if area.to.x > mw {
        area.to.x = mw;
    }
    if area.from.y < 0 {
        area.from.y = 0;
    } else if area.to.y > mh {
        area.to.y = mh;
    }
    let owner = g.get(unit::owner, u);
    let mut s = fs_open(g, area);
    while s.i != s.end {
        let target = fs_cur(g, &s);
        'body: {
            if g.get(unit::owner, target) != owner {
                break 'body;
            }
            let tt = tyof(g, target);
            if ut_building(g, tt) {
                break 'body;
            }
            if unit_is_arbiter(g, tt) {
                break 'body;
            }
            if u_hallucination(g, target) {
                break 'body;
            }
            if ut_powerup(g, tt) {
                break 'body;
            }
            if tt == unit_types::Terran_Nuclear_Missile {
                break 'body;
            }
            if g.get(unit::order_type, target) == orders::WarpIn {
                break 'body;
            }
            if !unit_target_in_range(g, u, target, range) {
                break 'body;
            }
            set_unit_cloaked(g, target);
            if !u_passively_cloaked(g, target) {
                u_set_status_flag(g, target, unit_t::status_flag_passively_cloaked);
            }
        }
        fs_next(g, &mut s);
    }
    fs_close(g, &s);
}

/// bwgame.h:8329-8382 (54 lines). C++: `void secondary_order_TrainFighter(unit_t* u)`
pub fn secondary_order_TrainFighter<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let ut = tyof(g, u);
    if !unit_is_carrier(g, ut) && !unit_is_reaver(g, ut) {
        return;
    }
    let sos = g.get(unit::secondary_order_state, u);
    let owner = g.get(unit::owner, u) as i32;
    if sos == 0 || sos == 1 {
        if bq_len(g, u) == 0 {
            g.set(unit::secondary_order_state, u, 3);
            g.set(unit::current_build_unit, u, NIL);
        } else {
            let mut build_unit = NIL;
            let build_unit_type = bq_get(g, u, 0);
            if u_grounded_building(g, u) || unit_is_carrier(g, ut) || unit_is_reaver(g, ut) {
                if has_available_supply_for(g, owner, build_unit_type, sos == 0) {
                    let pos = upos(g, u);
                    build_unit = create_unit(g, build_unit_type, pos, owner);
                    if build_unit == NIL {
                        // display_last_error_for_player
                    }
                }
            }
            g.set(unit::current_build_unit, u, build_unit);
            if build_unit != NIL {
                if unit_is_fighter(g, tyof(g, build_unit)) {
                    g.set(unit_union::fighter_parent, build_unit, u);
                }
                g.set(unit::secondary_order_state, u, 2);
            } else {
                g.set(unit::secondary_order_state, u, 1);
            }
        }
    } else if sos == 2 {
        let build_unit = g.get(unit::current_build_unit, u);
        if build_unit == NIL {
            g.set(unit::secondary_order_state, u, 0);
        } else {
            resume_building_unit(g, build_unit, false);
            if u_completed(g, build_unit) {
                hide_unit(g, build_unit, true);
                if unit_is_fighter(g, tyof(g, build_unit)) {
                    // carrier and reaver share the union member layout (`} carrier, reaver;`, game_types.h:656)
                    if unit_is_carrier(g, ut) || unit_is_reaver(g, ut) {
                        g.list_push_front(list(unit_union::carrier_inside_units, u as u32), unit_union::fighter_link, build_unit);
                        let c = g.get(unit_union::carrier_inside_count, u);
                        g.set(unit_union::carrier_inside_count, u, c.wrapping_add(1));
                    }
                    g.set(unit_union::fighter_is_outside, build_unit, false);
                }
                bq_erase(g, u, 0);
                g.set(unit::current_build_unit, u, NIL);
                g.set(unit::secondary_order_state, u, 0);
            }
        }
    } else if sos == 3 {
        if unit_is_carrier(g, ut) {
            let l = list(unit_union::carrier_inside_units, u as u32);
            let mut n = g.list_front(l);
            while n != NIL {
                let hp = g.get(thingy::hp, n);
                if hp >= unit_row(g, tyof(g, n)).hitpoints {
                    n = g.link_next(unit_union::fighter_link, n);
                    continue;
                }
                set_unit_hp(g, n, hp.wrapping_add(128));
                break;
            }
        } else {
            g.set(unit::secondary_order_state, u, 4);
        }
    }
}

/// bwgame.h:8384-8405 (22 lines). C++: `void secondary_order_ShieldBattery(unit_t* u)`
pub fn secondary_order_ShieldBattery<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = g.get(unit::order_target_unit, u);
    let sos = g.get(unit::secondary_order_state, u);
    if sos == 0 {
        if target != NIL {
            sprite_run_anim(g, spr(g, u), anim::IsWorking);
            g.set(unit::secondary_order_state, u, 1);
        }
    } else if sos == 1 {
        if target != NIL {
            if g.get(unit::order_type, target) != orders::RechargeShieldsUnit {
                g.set(unit::order_target_unit, u, NIL);
                g.set(unit::secondary_order_state, u, 2);
            }
        } else {
            g.set(unit::secondary_order_state, u, 2);
        }
    } else if sos == 2 {
        if target != NIL {
            g.set(unit::secondary_order_state, u, 1);
        } else {
            sprite_run_anim(g, spr(g, u), anim::WorkingToIdle);
            g.set(unit::secondary_order_state, u, 0);
        }
    }
}

/// bwgame.h:8407-8446 (40 lines). C++: `void execute_secondary_order(unit_t* u)`
pub fn execute_secondary_order<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let sot = g.get(unit::secondary_order_type, u);
    if sot == orders::Hallucination2 {
        if g.get(unit::defensive_matrix_hp, u) != 0
            || g.get(unit::stim_timer, u) != 0
            || g.get(unit::ensnare_timer, u) != 0
            || g.get(unit::lockdown_timer, u) != 0
            || g.get(unit::irradiate_timer, u) != 0
            || g.get(unit::stasis_timer, u) != 0
            || g.get(unit::parasite_flags, u) != 0
            || g.get(unit::storm_timer, u) != 0
            || g.get(unit::plague_timer, u) != 0
            || g.get(unit::blinded_by, u) != 0
            || g.get(unit::maelstrom_timer, u) != 0
        {
            kill_unit(g, u);
        }
        return;
    }
    if unit_is_disabled(g, u) {
        return;
    }
    // thin exhaustive dispatcher; `_` is the C++ `default: break;` (secondary orders without a handler)
    match sot {
        orders::BuildAddon => secondary_order_BuildAddon(g, u),
        orders::Train => secondary_order_Train(g, u),
        orders::TrainFighter => secondary_order_TrainFighter(g, u),
        orders::ShieldBattery => secondary_order_ShieldBattery(g, u),
        orders::SpawningLarva => secondary_order_SpawningLarva(g, u),
        orders::SpreadCreep => secondary_order_SpreadCreep(g, u),
        orders::Cloak => secondary_order_Cloak(g, u),
        orders::Decloak => secondary_order_Decloak(g, u),
        orders::CloakNearbyUnits => secondary_order_CloakNearbyUnits(g, u),
        _ => {}
    }
}

/// bwgame.h:19533-19552 (20 lines). C++: `unit_t* spawn_larva(unit_t* u)`
pub fn spawn_larva<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> UnitId {
    let pos = get_spawn_larva_position(g, u);
    if pos == (Xy { x: -1, y: -1 }) {
        return NIL;
    }
    let owner = g.get(unit::owner, u) as i32;
    let larva = create_unit(g, unit_types::Zerg_Larva, pos, owner);
    if larva != NIL {
        finish_building_unit(g, larva);
        complete_unit(g, larva);
        g.set(unit::connected_unit, larva, u);
        let lp = upos(g, larva);
        let up = upos(g, u);
        let r = unit_row(g, tyof(g, u));
        let (dl, du, dr, dd) = (r.dim_left, r.dim_up, r.dim_right, r.dim_down);
        if lp.x < up.x - dl {
            g.set(unit::order_state, larva, 0);
        } else if lp.y < up.y - du {
            g.set(unit::order_state, larva, 1);
        } else if lp.x > up.x + dr {
            g.set(unit::order_state, larva, 2);
        } else {
            g.set(unit::order_state, larva, 3);
        }
    }
    larva
}
