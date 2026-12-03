//! Mining, gas, repair, terran construction.
//!
//! Wave-2 group D. Every `pub fn` mirrors one OpenBW function of the same name; the doc comment gives its source lines.
//! C++ `unit_t*` null is `NIL`; `order_target_t{}` is `OrderTarget{pos 0, unit NIL, unit_type None}`.
//! `error(...)` becomes `g.fail(ErrorFlag::Invariant, line)` + early return.

#![allow(unused_variables, unused_mut, unused_imports, clippy::too_many_arguments, clippy::needless_return)]
use crate::collision_repulse::*;
use crate::common::*;
use crate::enums::iscript_anims as anim;
use crate::enums::{image_t, orders, race_t, unit_t, unit_types};
use crate::flingy_movement::*;
use crate::game::*;
use crate::iscript::*;
use crate::layout::*;
use crate::mem::*;
use crate::orders_build_production::{bq_get, bq_len, build_queue_clear_single, can_place_building, get_building_at_center_position,
    player_has_supply_and_resources_for, resume_building_unit};
use crate::orders_combat::*;
use crate::pathfinding::*;
use crate::rng::*;
use crate::sprites_images::*;
use crate::types::*;
use crate::unit_finder::*;
use crate::unit_lifecycle::*;
use crate::vision_fog_creep::*;

// C++ `enum { image_order_top, image_order_bottom, image_order_above, image_order_below }` (bwgame.h:15264)
const IMAGE_ORDER_ABOVE: i32 = 2;
const IMAGE_ORDER_BELOW: i32 = 3;

// ---------------------------------------------------------------- local helpers (no C++ counterpart)
#[inline(always)]
fn ut_of<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitTypeId {
    g.get(unit::unit_type, u)
}
#[inline(always)]
fn spos<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Xy {
    let s: u16 = g.get(thingy::sprite, u);
    g.get_xy(sprite::position, s)
}
#[inline(always)]
fn otarget_pos<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Xy {
    g.get_xy(unit::order_target_pos, u)
}
const NO_TARGET: OrderTarget = OrderTarget { pos: Xy { x: 0, y: 0 }, unit: NIL, unit_type: unit_types::None };
/// `order_target_t(xy, unit_t*)`
const fn ot2(pos: Xy, unit: UnitId) -> OrderTarget {
    OrderTarget { pos, unit, unit_type: unit_types::None }
}
/// `order_target_t(unit_t*)`: position stays 0
const fn ot1(unit: UnitId) -> OrderTarget {
    OrderTarget { pos: Xy { x: 0, y: 0 }, unit, unit_type: unit_types::None }
}
#[inline(always)]
fn xadd(a: Xy, b: Xy) -> Xy {
    Xy { x: a.x.wrapping_add(b.x), y: a.y.wrapping_add(b.y) }
}
#[inline(always)]
fn xsub(a: Xy, b: Xy) -> Xy {
    Xy { x: a.x.wrapping_sub(b.x), y: a.y.wrapping_sub(b.y) }
}
/// C++ int division; a zero divisor (UB in C++) yields 0 instead of trapping.
#[inline(always)]
fn idiv(a: i32, b: i32) -> i32 {
    if b == 0 { 0 } else { a.wrapping_div(b) }
}
#[inline(always)]
fn oq<M: Mem>(u: UnitId) -> List {
    list(unit::order_queue, u as u32)
}
#[inline(always)]
fn gather_queue(resource: UnitId) -> List {
    list(building_union::resource_gather_queue, resource as u32)
}

/// bwgame.h:944-949 (6 lines). C++: `bool unit_is_mineral_field(unit_type_autocast ut) const`
pub fn unit_is_mineral_field<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    if ut == unit_types::Resource_Mineral_Field { return true; }
    if ut == unit_types::Resource_Mineral_Field_Type_2 { return true; }
    if ut == unit_types::Resource_Mineral_Field_Type_3 { return true; }
    false
}

/// bwgame.h:951-964 (14 lines). C++: `void set_unit_resources(unit_t* u, int resources)`
pub fn set_unit_resources<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, resources: i32) {
    let ut = ut_of(g, u);
    if !ut_resource(g, ut) { return; }
    g.set(building_union::resource_resource_count, u, resources);
    if unit_is_mineral_field(g, ut) {
        let mut a = anim::WorkingToIdle;
        if resources < 250 { a = anim::SpecialState1; }
        else if resources < 500 { a = anim::SpecialState2; }
        else if resources < 750 { a = anim::AlmostBuilt; }
        if g.get(building_union::resource_resource_iscript, u) != a {
            g.set(building_union::resource_resource_iscript, u, a);
            let s: u16 = g.get(thingy::sprite, u);
            sprite_run_anim(g, s, a);
        }
    }
}

/// bwgame.h:1974-1978 (5 lines). C++: `void set_unit_gathering(unit_t* u)`
pub fn set_unit_gathering<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if u_gathering(g, u) { return; }
    u_set_status_flag(g, u, unit_t::status_flag_gathering);
    queue_order_front(g, u, orders::ResetHarvestCollision, NO_TARGET);
}

/// bwgame.h:2043-2056 (14 lines). C++: `bool try_gather_resource(unit_t* u, unit_t* target)`
pub fn try_gather_resource<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId) -> bool {
    if g.get(building_union::resource_is_being_gathered, target) { return false; }
    g.set(building_union::resource_is_being_gathered, target, true);
    g.set(unit::worker_gather_target, u, target);
    g.set(unit::worker_is_gathering, u, true);
    let tp = spos(g, target);
    if g.get(unit::order_type, u) == orders::WaitForGas {
        queue_order_front(g, u, orders::HarvestGas, ot2(tp, target));
    } else {
        queue_order_front(g, u, orders::GatheringInterrupted, NO_TARGET);
        queue_order_front(g, u, orders::MiningMinerals, ot2(tp, target));
    }
    order_done(g, u, NO_TARGET);
    true
}

/// bwgame.h:2058-2068 (11 lines). C++: `void wait_for_resource(unit_t* u, unit_t* target)`
pub fn wait_for_resource<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId) {
    g.set(unit::order_process_timer, u, 0);
    g.set(unit::order_state, u, 2);
    if !try_gather_resource(g, u, target) {
        if g.get(unit::worker_gather_target, u) == NIL {
            g.set(unit::worker_gather_target, u, target);
            g.list_push_front(gather_queue(target), unit::worker_gather_link, u);
        }
        queue_order_front(g, u, orders::GatherWaitInterrupted, NO_TARGET);
    }
}

/// bwgame.h:2096-2100 (5 lines). C++: `void destroy_carrying_images(const unit_t* u)`
pub fn destroy_carrying_images<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    use crate::enums::image_types as it;
    let s: u16 = g.get(thingy::sprite, u);
    destroy_image_from_to(g, s, it::IMAGEID_Mineral_Chunk_Shadow, it::IMAGEID_Psi_Emitter_Shadow_Carried);
    destroy_image_from_to(g, s, it::IMAGEID_Flag, it::IMAGEID_Terran_Gas_Tank_Type2);
    destroy_image_from_to(g, s, it::IMAGEID_Uraj, it::IMAGEID_Khalis);
}

/// bwgame.h:2102-2166 (65 lines). C++: `void unit_gather_resources_from(unit_t* u, unit_t* resource)`
pub fn unit_gather_resources_from<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, resource: UnitId) {
    use crate::enums::image_types as it;
    let mut image_type: Option<ImageTypeId> = None;
    let mut is_minerals = false;
    let rt = ut_of(g, resource);
    match rt {
        unit_types::Terran_Refinery => image_type = Some(it::IMAGEID_Terran_Gas_Tank_Type1),
        unit_types::Protoss_Assimilator => image_type = Some(it::IMAGEID_Protoss_Gas_Orb_Type1),
        unit_types::Zerg_Extractor => image_type = Some(it::IMAGEID_Zerg_Gas_Sac_Type1),
        unit_types::Resource_Mineral_Field | unit_types::Resource_Mineral_Field_Type_2 | unit_types::Resource_Mineral_Field_Type_3 => {
            image_type = Some(it::IMAGEID_Mineral_Chunk_Type1);
            is_minerals = true;
        }
        _ => {}
    }
    let mut image_type = match image_type {
        Some(t) => t,
        None => return,
    };
    let mut gathered = 0;
    let count = g.get(building_union::resource_resource_count, resource);
    if count < 8 {
        image_type += 1;
        if is_minerals {
            gathered = count;
            kill_unit(g, resource);
        } else {
            g.set(building_union::resource_resource_count, resource, 0);
            gathered = 2;
        }
    } else {
        set_unit_resources(g, resource, count - 8);
        gathered = 8;
        if is_minerals {
            if g.get(building_union::resource_resource_count, resource) == 0 {
                kill_unit(g, resource);
            }
        } else {
            // C++: `if (count < 8) { /* todo: out of gas callback */ }`: no state effect
        }
    }
    if gathered != 0 {
        if g.get(unit::carrying_flags, u) & 3 != 0 {
            destroy_carrying_images(g, u);
            g.set(unit::carrying_flags, u, 0);
        }
        if g.get(unit::carrying_flags, u) == 0 {
            g.set(unit::carrying_flags, u, if is_minerals { 2 } else { 1 });
            g.set(unit::worker_resources_carried, u, gathered);
            let s: u16 = g.get(thingy::sprite, u);
            let image = create_image(g, image_type, s, Xy { x: 0, y: 0 }, IMAGE_ORDER_ABOVE, NIL);
            if image != NIL {
                if !i_flag(g, image, image_t::flag_uses_special_offset) {
                    i_set_flag(g, image, image_t::flag_uses_special_offset);
                    update_image_special_offset(g, image);
                }
            }
        }
    }
}

/// bwgame.h:2168-2189 (22 lines). C++: `void gather_queue_next(unit_t* u, unit_t* resource)`
pub fn gather_queue_next<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, resource: UnitId) {
    g.set(unit::worker_is_gathering, u, false);
    g.set(unit::worker_gather_target, u, NIL);
    if resource != NIL {
        g.set(building_union::resource_is_being_gathered, resource, false);
        let mut next_unit = NIL;
        let q = gather_queue(resource);
        // `reverse(ptr(list))`: back to front
        let mut qu = g.list_back(q);
        while qu != NIL {
            if !unit_is_disabled(g, qu) {
                let ot = g.get(unit::order_type, qu);
                if ot == orders::WaitForGas || ot == orders::WaitForMinerals {
                    next_unit = qu;
                    break;
                }
            }
            qu = g.link_prev(unit::worker_gather_link, qu);
        }
        if next_unit != NIL {
            g.set(unit::worker_gather_target, next_unit, NIL);
            g.list_remove(q, unit::worker_gather_link, next_unit);
            remove_one_order(g, next_unit, orders::GatherWaitInterrupted);
            try_gather_resource(g, next_unit, resource);
        }
    }
}

/// bwgame.h:2191-2200 (10 lines). C++: `bool unit_is_active_resource_depot(const unit_t* u) const`
pub fn unit_is_active_resource_depot<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    if !u_grounded_building(g, u) { return false; }
    let ut = ut_of(g, u);
    if !ut_resource_depot(g, ut) { return false; }

    if u_completed(g, u) { return true; }
    if unit_is(g, ut, unit_types::Zerg_Hive) { return true; }
    if unit_is(g, ut, unit_types::Zerg_Lair) { return true; }
    if unit_is(g, ut, unit_types::Zerg_Hatchery) && unit_is_morphing_building(g, u) { return true; }
    false
}

/// bwgame.h:2202-2210 (9 lines). C++: `unit_t* find_nearest_active_resource_depot(const unit_t* u) const`
pub fn find_nearest_active_resource_depot<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitId {
    let area = map_bounds(g);
    find_nearest_unit_3(g, u, area, |g: &GameState<'_, M>, target: UnitId| {
        if target == u { return false; }
        if !unit_is_active_resource_depot(g, target) { return false; }
        if g.get(unit::owner, target) != g.get(unit::owner, u) { return false; }
        if (g.get(unit::pathing_flags, u) & 1) == 0 || !is_reachable(g, spos(g, u), spos(g, target)) { return false; }
        true
    })
}

/// bwgame.h:2212-2215 (4 lines). C++: `void drop_carried_items(unit_t* u)`
pub fn drop_carried_items<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if (g.get(unit::carrying_flags, u) & !3) == 0 { return; }
    g.fail(ErrorFlag::Invariant, 2214); // C++ error("drop_carried_items: fixme")
}

/// bwgame.h:3034-3048 (15 lines). C++: `unit_t* build_refinery(const unit_t* u, const unit_type_t* unit_type)`
pub fn build_refinery<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, unit_type: UnitTypeId) -> UnitId {
    let mut target = g.get(unit::order_target_unit, u);
    if target == NIL || !unit_is(g, ut_of(g, target), unit_types::Resource_Vespene_Geyser) {
        let pos = otarget_pos(g, u);
        target = get_building_at_center_position(g, pos, unit_types::Resource_Vespene_Geyser);
        if target == NIL { return NIL; }
    }
    add_completed_unit(g, target, -1, true);
    u_unset_status_flag(g, target, unit_t::status_flag_completed);
    let owner = g.get(unit::owner, u) as i32;
    M::rec_set_unit_owner(g, target, owner, false);
    set_sprite_owner(g, target, owner);
    morph_unit(g, target, unit_type);
    let ts: u16 = g.get(thingy::sprite, target);
    create_image(g, crate::enums::image_types::IMAGEID_Vespene_Geyser2, ts, Xy { x: 0, y: 0 }, IMAGE_ORDER_BELOW, NIL);
    // fp8 hitpoints / 10 (raw division)
    let hp = unit_row(g, unit_type).hitpoints / 10;
    g.set(thingy::hp, target, hp);
    target
}

/// bwgame.h:3050-3056 (7 lines). C++: `bool unit_can_gather_gas(const unit_t* u, const unit_t* target) const`
pub fn unit_can_gather_gas<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> bool {
    if !ut_worker(g, ut_of(g, u)) { return false; }
    if !unit_is_refinery(g, ut_of(g, target)) { return false; }
    if !u_completed(g, target) { return false; }
    if g.get(unit::owner, target) != g.get(unit::owner, u) { return false; }
    true
}

/// bwgame.h:3058-3079 (22 lines). C++: `bool find_gas_exit_position(const unit_t* u, const unit_t* gas, xy& pos, direction_t& heading)`
pub fn find_gas_exit_position<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, gas: UnitId, pos: &mut Xy, heading: &mut Dir) -> bool {
    let resource_depot = find_nearest_active_resource_depot(g, u);
    if resource_depot == NIL || gas == NIL {
        let up = spos(g, u);
        let r = find_unit_placement_2(g, u, up, true);
        *pos = r.1;
        *heading = g.get(flingy::heading, u);
        return r.0;
    }
    let dp = spos(g, resource_depot);
    let gp = spos(g, gas);
    *heading = xy_direction_2(g, xsub(dp, gp));
    let offset = to_xy(g, direction_xy_2(g, (*heading).wrapping_sub(64), 32));
    let mut from_pos = xadd(gp, offset);
    let mut to_pos = xadd(dp, offset);

    let mut bb = unit_sprite_inner_bounding_box(g, gas);
    let r_ = unit_row(g, ut_of(g, u));
    let (dfrom, dto) = (Xy { x: r_.dim_left, y: r_.dim_up }, Xy { x: r_.dim_right, y: r_.dim_down });
    bb.from = xsub(bb.from, xadd(dto, Xy { x: 1, y: 1 }));
    bb.to = xadd(bb.to, xadd(dfrom, Xy { x: 1, y: 1 }));
    get_unique_sided_positions_within_bounds(g, &mut from_pos, &mut to_pos, bb);
    let mut r = find_unit_placement(g, u, to_pos, bb, true);
    if !r.0 { r = find_unit_placement_2(g, u, to_pos, true); }
    *pos = r.1;
    r.0
}

/// Shared tail used by many orders: `stop_unit; set_next_target_waypoint(u, u->move_target.pos); order_done(u);`
fn stop_and_done<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    stop_unit(g, u);
    let mt = g.get_xy(flingy::move_target_pos, u);
    set_next_target_waypoint(g, u, mt);
    order_done(g, u, NO_TARGET);
}

/// bwgame.h:4290-4302 lambda `find_mineral_field`
/// `unit_long_path_distance` needs `&mut` (pathfinder scratch) and cannot run inside the finder's `Fn(&GameState)`
/// predicate. The predicate is pure, so the filters are split: pure ones inside the search, then the long-path test on
/// the nearest hit; a rejected hit is excluded and the search repeated. Same result as the C++ single search.
fn find_mineral_field<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, pos: Xy, range: i32, require_not_being_gathered: bool) -> UnitId {
    let area = Rect { from: Xy { x: pos.x.wrapping_sub(range), y: pos.y.wrapping_sub(range) }, to: Xy { x: pos.x.wrapping_add(range), y: pos.y.wrapping_add(range) } };
    let ground_height = get_ground_height_at(g, pos);
    let mut rejected = [NIL; 32];
    let mut nr = 0usize;
    loop {
        let found = find_nearest_unit_2(g, pos, area, |g: &GameState<'_, M>, target: UnitId| {
            if !unit_is_mineral_field(g, ut_of(g, target)) { return false; }
            if !any_neighbor_tile_unoccupied(g, target) { return false; }
            if !is_reachable(g, spos(g, u), spos(g, target)) { return false; }
            if get_ground_height_at(g, spos(g, target)) != ground_height { return false; }
            if !unit_position_is_explored(g, u, spos(g, target)) { return false; }
            if require_not_being_gathered && g.get(building_union::resource_is_being_gathered, target) { return false; }
            let mut k = 0;
            while k < nr {
                if rejected[k] == target { return false; }
                k += 1;
            }
            true
        });
        if found == NIL { return NIL; }
        if unit_long_path_distance(g, found, spos(g, found), spos(g, u)) > range.wrapping_mul(2) {
            if nr == 32 { g.fail(ErrorFlag::Invariant, 4296); return NIL; }
            rejected[nr] = found;
            nr += 1;
            continue;
        }
        return found;
    }
}

/// bwgame.h:4278-4368 (91 lines). C++: `void order_MoveToMinerals(unit_t* u)`
pub fn order_MoveToMinerals<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let cf = g.get(unit::carrying_flags, u);
    if cf != 0 && (cf & 3) == 0 {
        stop_and_done(g, u);
        return;
    }
    set_unit_gathering(g, u);

    let mut target = g.get(unit::order_target_unit, u);
    if target == NIL || !unit_is_mineral_field(g, ut_of(g, target)) {
        let mut search_pos = spos(g, u);
        let trp = g.get_xy(unit::worker_target_resource_position, u);
        if trp != (Xy { x: 0, y: 0 }) {
            search_pos = trp;
            g.set_xy(unit::worker_target_resource_position, u, Xy { x: 0, y: 0 });
        }
        target = find_mineral_field(g, u, search_pos, 32 * 12, false);
        if target == NIL {
            stop_and_done(g, u);
            return;
        }
        let tp = spos(g, target);
        g.set_xy(unit::order_target_pos, u, tp);
        g.set(unit::order_target_unit, u, target);
        g.set(unit::order_state, u, 0);
    }
    if !ut_resource(g, ut_of(g, target)) {
        g.fail(ErrorFlag::Invariant, 4323); // "MoveToMinerals: target is not a resource"
        return;
    }
    let state = g.get(unit::order_state, u);
    if state == 0 {
        let ou = g.get(unit::order_target_unit, u);
        move_to_target_reset(g, u, ou);
        let op = otarget_pos(g, u);
        g.set_xy(unit::worker_target_resource_position, u, op);
        g.set(unit::worker_target_resource_unit, u, ou);
        g.set(unit::order_state, u, 1);
    } else {
        if g.get(unit::order_state, u) == 1 {
            if !unit_target_in_range(g, u, target, 10) && !unit_is_at_move_target(g, u) { return; }
            if g.get(building_union::resource_is_being_gathered, target) {
                let up = spos(g, u);
                let new_target = find_mineral_field(g, u, up, 32 * 8, true);
                if new_target != NIL {
                    move_to_target_reset(g, u, new_target);
                    let np = spos(g, new_target);
                    g.set_xy(unit::worker_target_resource_position, u, np);
                    g.set(unit::worker_target_resource_unit, u, new_target);
                    g.set(unit::order_target_unit, u, new_target);
                    g.set_xy(unit::order_target_pos, u, np);
                    return;
                }
            }
            g.set(unit::order_state, u, 3);
        }
        if g.get(unit::order_state, u) == 3 {
            if unit_is_at_move_target(g, u) {
                if u_immovable(g, u) {
                    let up = spos(g, u);
                    target = find_mineral_field(g, u, up, 32 * 12, false);
                    if target != NIL {
                        move_to_target_reset(g, u, target);
                        let np = spos(g, target);
                        g.set_xy(unit::worker_target_resource_position, u, np);
                        g.set(unit::worker_target_resource_unit, u, target);
                        g.set(unit::order_target_unit, u, target);
                        g.set_xy(unit::order_target_pos, u, np);
                    } else {
                        order_done(g, u, NO_TARGET);
                    }
                } else {
                    if g.get(unit::carrying_flags, u) & 2 != 0 {
                        set_unit_order(g, u, orders::ReturnMinerals);
                    } else {
                        let op = otarget_pos(g, u);
                        set_next_target_waypoint(g, u, op);
                        let tp = spos(g, target);
                        queue_order_front(g, u, orders::WaitForMinerals, ot2(tp, target));
                        order_done(g, u, NO_TARGET);
                    }
                }
            }
        }
    }
}

/// bwgame.h:4370-4378 (9 lines). C++: `void order_WaitForMinerals(unit_t* u)`
pub fn order_WaitForMinerals<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let t = g.get(unit::order_target_unit, u);
    if t != NIL && unit_is_mineral_field(g, ut_of(g, t)) {
        if g.get(unit::order_state, u) == 0 {
            wait_for_resource(g, u, t);
        }
    } else {
        set_unit_order(g, u, orders::MoveToMinerals);
    }
}

/// bwgame.h:4380-4412 (33 lines). C++: `void order_MiningMinerals(unit_t* u)`
pub fn order_MiningMinerals<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !ut_worker(g, ut_of(g, u)) {
        g.fail(ErrorFlag::Invariant, 4381);
        return;
    }
    let target = g.get(unit::order_target_unit, u);
    if target != NIL && unit_is_mineral_field(g, ut_of(g, target)) {
        set_unit_gathering(g, u);
        let state = g.get(unit::order_state, u);
        if state == 0 {
            if is_facing_next_target_waypoint(g, u, 0) {
                let h = g.get(flingy::heading, u);
                let off = to_xy(g, direction_xy(g, h, 20 << 8));
                let np = xadd(spos(g, u), off);
                g.set_xy(unit::order_target_pos, u, np);
                let s: u16 = g.get(thingy::sprite, u);
                sprite_run_anim(g, s, anim::AlmostBuilt);
                g.set(unit::main_order_timer, u, 75);
                g.set(unit::order_state, u, 5);
            }
        } else if state == 5 {
            if g.get(unit::main_order_timer, u) == 0 {
                let s: u16 = g.get(thingy::sprite, u);
                sprite_run_anim(g, s, anim::GndAttkToIdle);
                unit_gather_resources_from(g, u, target);
                gather_queue_next(g, u, target);
                remove_one_order(g, u, orders::GatheringInterrupted);
                if g.get(unit::carrying_flags, u) & 2 != 0 {
                    set_unit_order(g, u, orders::ReturnMinerals);
                } else {
                    set_unit_order(g, u, orders::MoveToMinerals);
                }
            }
        }
    } else {
        if g.get(unit::worker_is_gathering, u) {
            let gt = g.get(unit::worker_gather_target, u);
            gather_queue_next(g, u, gt);
        }
        remove_one_order(g, u, orders::GatheringInterrupted);
        set_unit_order(g, u, orders::MoveToMinerals);
    }
}

/// bwgame.h:4414-4445 (32 lines). C++: `void order_ResetHarvestCollision(unit_t* u)`
pub fn order_ResetHarvestCollision<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let q = oq::<M>(u);
    if !g.list_empty(q) {
        let next_order = g.list_front(q);
        let nid = g.get(order::order_type, next_order);
        match nid {
            orders::Harvest1 | orders::MoveToGas | orders::WaitForGas | orders::HarvestGas | orders::MoveToMinerals
            | orders::WaitForMinerals | orders::MiningMinerals | orders::GatheringInterrupted | orders::GatherWaitInterrupted => {
                loop {
                    let back = g.list_back(q);
                    if back == NIL || g.get(order::order_type, back) != orders::ResetHarvestCollision { break; }
                    remove_queued_order(g, u, back);
                }
                queue_order_back(g, u, orders::ResetHarvestCollision, NO_TARGET);
                u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
                order_done(g, u, NO_TARGET);
                return;
            }
            _ => {}
        }
    }
    u_unset_status_flag(g, u, unit_t::status_flag_gathering);
    u_unset_status_flag(g, u, unit_t::status_flag_no_collide);
    check_unit_collision(g, u);
    if g.list_empty(q) {
        let rti = unit_row(g, ut_of(g, u)).return_to_idle as u16;
        set_queued_order(g, u, false, rti, NO_TARGET);
    }
    reset_movement_state(g, u);
    u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
    order_done(g, u, NO_TARGET);
}

/// bwgame.h:4447-4449 (3 lines). C++: `void order_ReturnGas(unit_t* u)`
pub fn order_ReturnGas<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    order_ReturnMinerals(g, u);
}

/// bwgame.h:4451-4519 (69 lines). C++: `void order_ReturnMinerals(unit_t* u)`
pub fn order_ReturnMinerals<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if g.get(unit::carrying_flags, u) & 3 == 0 {
        stop_and_done(g, u);
        return;
    }
    set_unit_gathering(g, u);
    let mut target = g.get(unit::order_target_unit, u);
    if target == NIL || !unit_is_active_resource_depot(g, target) {
        target = NIL;
        g.set(unit::order_state, u, 0);
    }
    let state = g.get(unit::order_state, u);
    if state == 0 {
        if target == NIL { target = find_nearest_active_resource_depot(g, u); }
        if target != NIL {
            g.set(unit::order_target_unit, u, target);
            move_to_target_reset(g, u, target);
            g.set(unit::order_state, u, 1);
        } else {
            g.set(unit::order_process_timer, u, 75);
        }
    } else if state == 1 {
        if unit_is_at_move_target(g, u) {
            if u_immovable(g, u) {
                g.set(unit::order_target_unit, u, NIL);
                g.set(unit::order_state, u, 0);
            } else {
                let next_order_type = if g.get(unit::carrying_flags, u) & 1 != 0 { orders::MoveToGas } else { orders::MoveToMinerals };
                // C++ branches on `target_resource_unit` non-null but both calls build the same target
                // (`{unit}` vs `{}`; NIL unit gives the empty target)
                let tru = g.get(unit::worker_target_resource_unit, u);
                queue_order_front(g, u, next_order_type, ot1(tru));
                order_done(g, u, NO_TARGET);
                destroy_carrying_images(g, u);
                let owner = g.get(unit::owner, u) as u32;
                let carried = g.get(unit::worker_resources_carried, u);
                let cf = g.get(unit::carrying_flags, u);
                if cf & 2 != 0 {
                    let v = g.get(player::current_minerals, owner);
                    g.set(player::current_minerals, owner, v.wrapping_add(carried));
                    let v = g.get(player::total_minerals_gathered, owner);
                    g.set(player::total_minerals_gathered, owner, v.wrapping_add(carried));
                } else if cf & 1 != 0 {
                    let v = g.get(player::current_gas, owner);
                    g.set(player::current_gas, owner, v.wrapping_add(carried));
                    let v = g.get(player::total_gas_gathered, owner);
                    g.set(player::total_gas_gathered, owner, v.wrapping_add(carried));
                }
                g.set(unit::carrying_flags, u, 0);
                g.set(unit::worker_resources_carried, u, 0);

                if unit_is_hatchery(g, ut_of(g, target)) {
                    let f = building_union::hatchery_larva_spawn_side_values;
                    let mut i = 0;
                    while i < 4 {
                        let v = g.get_at(f, target, i);
                        if v != 0 { g.set_at(f, target, i, v.wrapping_sub(1)); }
                        i += 1;
                    }
                    let bb = unit_sprite_inner_bounding_box(g, target);
                    let up = spos(g, u);
                    let idx = if up.y < bb.from.y { 1 } else if up.y > bb.to.y { 3 } else if up.x < bb.from.x { 0 } else { 2 };
                    let v = g.get_at(f, target, idx);
                    if v < 100 { g.set_at(f, target, idx, v.wrapping_add(25)); }
                }
            }
        }
    }
}

/// bwgame.h:4552-4559 (8 lines). C++: `void order_GatherWaitInterrupted(unit_t* u)`
pub fn order_GatherWaitInterrupted<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let gt = g.get(unit::worker_gather_target, u);
    if gt != NIL {
        g.list_remove(gather_queue(gt), unit::worker_gather_link, u);
        g.set(unit::worker_gather_target, u, NIL);
    }
    u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
    order_done(g, u, NO_TARGET);
}

/// bwgame.h:4561-4567 (7 lines). C++: `void order_GatheringInterrupted(unit_t* u)`
pub fn order_GatheringInterrupted<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if g.get(unit::worker_is_gathering, u) {
        let gt = g.get(unit::worker_gather_target, u);
        gather_queue_next(g, u, gt);
    }
    u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
    order_done(g, u, NO_TARGET);
}

/// bwgame.h:4569-4618 (50 lines). C++: `void order_PlaceBuilding(unit_t* u)`
pub fn order_PlaceBuilding<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let state = g.get(unit::order_state, u);
    if state == 0 {
        let ou = g.get(unit::order_target_unit, u);
        if ou != NIL {
            let p = spos(g, ou);
            g.set_xy(unit::order_target_pos, u, p);
        }
        let op = otarget_pos(g, u);
        set_unit_move_target(g, u, op);
        set_next_target_waypoint(g, u, op);
        g.set(unit::order_state, u, 1);
    } else if state == 1 {
        if unit_is_at_move_target(g, u) {
            if bq_len(g, u) == 0 {
                g.fail(ErrorFlag::Invariant, 4579); // "order_PlaceBuilding: empty build queue"
                return;
            }
            let unit_type = bq_get(g, u, 0);
            let owner = g.get(unit::owner, u) as i32;
            let op = otarget_pos(g, u);
            // lambda can_build: same short-circuit order
            let can_build = {
                if u_immovable(g, u) { false }
                else {
                    let ex = g.get_xy(flingy::exact_position, u);
                    let d = xy_length_2(g, xsub(to_xy_fp8(g, op), ex));
                    if (d >> 8) > 128 { false }
                    else if !player_has_supply_and_resources_for(g, owner, unit_type, true) { false }
                    else if !can_place_building(g, u, owner, unit_type, op, true, false) { false }
                    else { true }
                }
            };
            if can_build {
                let row = unit_row(g, unit_type);
                let pl = owner as u32;
                let v = g.get(player::current_minerals, pl);
                g.set(player::current_minerals, pl, v.wrapping_sub(row.mineral_cost));
                let v = g.get(player::current_gas, pl);
                g.set(player::current_gas, pl, v.wrapping_sub(row.gas_cost));
                u_unset_status_flag(g, u, unit_t::status_flag_ground_unit);
                let s: u16 = g.get(thingy::sprite, u);
                let el = unit_row(g, ut_of(g, u)).elevation_level;
                g.set(sprite::elevation_level, s, el.wrapping_add(1));
                if g.list_empty(oq::<M>(u)) {
                    queue_order_back(g, u, orders::ResetCollision, NO_TARGET);
                    let rti = unit_row(g, ut_of(g, u)).return_to_idle as u16;
                    queue_order_back(g, u, rti, NO_TARGET);
                } else {
                    queue_order_front(g, u, orders::ResetCollision, NO_TARGET);
                }
                let build_unit = if unit_type == unit_types::Terran_Refinery {
                    build_refinery(g, u, unit_type)
                } else {
                    create_unit(g, unit_type, op, owner)
                };
                build_queue_clear_single(g, u);
                if build_unit != NIL {
                    g.set(unit::connected_unit, build_unit, u);
                    g.set(unit::order_type, u, orders::ConstructingBuilding);
                    g.set(unit::order_state, u, 3);
                    g.set(unit::order_target_unit, u, build_unit);
                    set_unit_order(g, build_unit, orders::IncompleteBuilding);
                } else {
                    // display_last_error_for_player(u->owner): UI only
                    let rti = unit_row(g, ut_of(g, u)).return_to_idle as u16;
                    M::rec_set_unit_order_2(g, u, rti, NO_TARGET);
                }
            } else {
                order_done(g, u, NO_TARGET);
            }
        }
    }
}

/// bwgame.h:4620-4640 (21 lines). C++: `void order_IncompleteBuilding(unit_t* u)`
pub fn order_IncompleteBuilding<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let state = g.get(unit::order_state, u);
    let hp = g.get(thingy::hp, u);
    let max = unit_row(g, ut_of(g, u)).hitpoints;
    let s: u16 = g.get(thingy::sprite, u);
    let inc = |g: &mut GameState<'_, M>| {
        let v = g.get(unit::order_state, u);
        g.set(unit::order_state, u, v.wrapping_add(1));
    };
    if state == 0 {
        if hp > max / 5 { inc(g); }
    } else if state == 1 {
        sprite_run_anim(g, s, anim::SpecialState1);
        inc(g);
    } else if state == 2 {
        if hp > max.wrapping_mul(2) / 5 { inc(g); }
    } else if state == 3 {
        sprite_run_anim(g, s, anim::SpecialState2);
        inc(g);
    } else if state == 4 {
        if hp > max.wrapping_mul(3) / 5 { inc(g); }
    } else if state == 5 {
        set_construction_graphic(g, u, false);
        sprite_run_anim(g, s, anim::AlmostBuilt);
        inc(g);
    } else if state == 6 {
        if hp > max.wrapping_mul(4) / 5 { set_unit_order(g, u, orders::Nothing); }
    }
}

/// bwgame.h:4645-4656 lambda `done` of order_ConstructingBuilding
fn constructing_done<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId) {
    let s: u16 = g.get(thingy::sprite, u);
    sprite_run_anim(g, s, anim::WalkingToIdle);
    if target != NIL {
        g.set(unit::connected_unit, target, NIL);
        // todo (C++): callback for sound
        if unit_can_gather_gas(g, u, target) {
            set_unit_order_3(g, u, orders::Harvest1, target);
        } else {
            order_done(g, u, NO_TARGET);
        }
    } else {
        order_done(g, u, NO_TARGET);
    }
}

/// bwgame.h:4642-4740 (99 lines). C++: `void order_ConstructingBuilding(unit_t* u)`
pub fn order_ConstructingBuilding<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = g.get(unit::order_target_unit, u);
    if target == NIL || u_completed(g, target) {
        constructing_done(g, u, target);
        return;
    }

    // `build` is sampled before the state machine advances (C++ line 4660)
    let build = g.get(unit::order_state, u) >= 4;
    let state = g.get(unit::order_state, u);

    if state == 0 || state == 2 {
        if state == 0 {
            move_to_target_reset(g, u, target);
            g.set(unit::order_state, u, 2);
        }
        if unit_is_at_move_target(g, u) {
            let cu = g.get(unit::connected_unit, target);
            if u_immovable(g, u) || (cu != NIL && cu != u && g.get(unit::order_target_unit, cu) == target) {
                order_done(g, u, NO_TARGET);
            } else {
                g.set(unit::connected_unit, target, u);
                u_unset_status_flag(g, u, unit_t::status_flag_ground_unit);
                let s: u16 = g.get(thingy::sprite, u);
                let el = unit_row(g, ut_of(g, u)).elevation_level;
                g.set(sprite::elevation_level, s, el.wrapping_add(1));
                set_queued_order(g, u, false, orders::ResetCollision, NO_TARGET);
                let rti = unit_row(g, ut_of(g, u)).return_to_idle as u16;
                set_queued_order(g, u, false, rti, NO_TARGET);
                let tp = spos(g, target);
                set_unit_move_target(g, u, tp);
                set_next_target_waypoint(g, u, tp);
                g.set(unit::order_state, u, 3);
            }
        }
    } else if state == 3 {
        if unit_is_at_move_target(g, u) { g.set(unit::order_state, u, 4); }
    } else if state == 4 {
        let ts: u16 = g.get(thingy::sprite, target);
        let tpos = spos(g, target);
        let w = g.get(sprite::width, ts) as i32;
        let h = g.get(sprite::height, ts) as i32;
        let sf = Xy { x: tpos.x.wrapping_sub(w / 2), y: tpos.y.wrapping_sub(h / 2) };
        let sprite_rect = Rect { from: sf, to: Xy { x: sf.x.wrapping_add(w - 1), y: sf.y.wrapping_add(h - 1) } };
        let tr = unit_row(g, ut_of(g, target));
        let pf = Xy { x: tpos.x.wrapping_sub(tr.placement_w / 2), y: tpos.y.wrapping_sub(tr.placement_h / 2) };
        let placement_rect = Rect { from: pf, to: Xy { x: pf.x.wrapping_add(tr.placement_w - 1), y: pf.y.wrapping_add(tr.placement_h - 1) } };
        let ur = unit_row(g, ut_of(g, u));
        let mut inside = Rect {
            from: Xy { x: placement_rect.from.x.wrapping_add(ur.dim_left).wrapping_add(1), y: placement_rect.from.y.wrapping_add(ur.dim_up).wrapping_add(1) },
            to: Xy { x: placement_rect.to.x.wrapping_sub(ur.dim_right).wrapping_sub(1), y: placement_rect.to.y.wrapping_sub(ur.dim_down).wrapping_sub(1) },
        };
        if inside.from.x < sprite_rect.from.x { inside.from.x = sprite_rect.from.x; }
        if inside.from.y < sprite_rect.from.y { inside.from.y = sprite_rect.from.y; }
        if inside.to.x > sprite_rect.to.x { inside.to.x = sprite_rect.to.x; }
        if inside.to.y > sprite_rect.to.y { inside.to.y = sprite_rect.to.y; }
        let ut = ut_of(g, u);
        let mut pos = Xy { x: 0, y: 0 };
        pos.x = lcg_rand_ranged(g, 9, sprite_rect.from.x, sprite_rect.to.x);
        pos.y = lcg_rand_ranged(g, 9, sprite_rect.from.y, sprite_rect.to.y);
        pos = restrict_move_target_to_valid_bounds(g, ut, pos);
        let up = spos(g, u);
        if check_unit_movement_terrain_collision(g, u, xsub(pos, up)) {
            pos.x = lcg_rand_ranged(g, 9, inside.from.x, inside.to.x);
            pos.y = lcg_rand_ranged(g, 9, inside.from.y, inside.to.y);
            pos = restrict_move_target_to_valid_bounds(g, ut, pos);
        }
        set_unit_move_target(g, u, pos);
        set_next_target_waypoint(g, u, pos);
        g.set_xy(unit::order_target_pos, u, pos);
        g.set(unit::order_state, u, 5);
    } else if state == 5 {
        g.set(unit::order_state, u, 6);
    } else if state == 6 {
        let op = otarget_pos(g, u);
        let ex = g.get_xy(flingy::exact_position, u);
        let d = xy_length_2(g, xsub(to_xy_fp8(g, op), ex));
        if (d >> 8) <= 20 {
            stop_unit(g, u);
            let tp = spos(g, target);
            set_next_target_waypoint(g, u, tp);
            let nw = g.get_xy(flingy::next_target_waypoint, u);
            let up = spos(g, u);
            let dir = xy_direction_2(g, xsub(nw, up));
            let off = to_xy(g, direction_xy_2(g, dir, 20));
            g.set_xy(unit::order_target_pos, u, xadd(up, off));
            g.set(unit::order_state, u, 7);
        }
    } else if state == 7 {
        if is_at_next_target_waypoint_or_within_attack_angle(g, u) {
            let r = lcg_rand(g, 10);
            g.set(unit::main_order_timer, u, 30 + (r & 63));
            let s: u16 = g.get(thingy::sprite, u);
            sprite_run_anim(g, s, anim::AlmostBuilt);
            g.set(unit::order_state, u, 8);
        }
    } else if state == 8 {
        if g.get(unit::main_order_timer, u) == 0 {
            let s: u16 = g.get(thingy::sprite, u);
            sprite_run_anim(g, s, anim::GndAttkToIdle);
            g.set(unit::order_state, u, 4);
        }
    }

    if build {
        resume_building_unit(g, target, false);
        if u_completed(g, target) {
            constructing_done(g, u, target);
        }
    }
}

/// bwgame.h:4827-4866 (40 lines). C++: `void order_MoveToGas(unit_t* u)`
pub fn order_MoveToGas<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let cf = g.get(unit::carrying_flags, u);
    if cf != 0 && (cf & 3) == 0 {
        stop_and_done(g, u);
        return;
    }
    set_unit_gathering(g, u);
    let target = g.get(unit::order_target_unit, u);
    let state = g.get(unit::order_state, u);
    if state == 0 {
        if target == NIL {
            stop_and_done(g, u);
        } else if unit_is_mineral_field(g, ut_of(g, target)) {
            let op = otarget_pos(g, u);
            queue_order_front(g, u, orders::MoveToMinerals, ot2(op, target));
            order_done(g, u, NO_TARGET);
        } else {
            move_to_target_reset(g, u, target);
            let op = otarget_pos(g, u);
            g.set_xy(unit::worker_target_resource_position, u, op);
            g.set(unit::worker_target_resource_unit, u, target);
            g.set(unit::order_state, u, 3);
        }
    } else if state == 3 {
        if unit_is_at_move_target(g, u) {
            if target == NIL || !unit_can_gather_gas(g, u, target) {
                stop_and_done(g, u);
            } else {
                if u_immovable(g, u) {
                    g.set(unit::order_state, u, 0);
                } else if g.get(unit::carrying_flags, u) & 1 != 0 {
                    set_unit_order(g, u, orders::ReturnGas);
                } else {
                    let tp = spos(g, target);
                    queue_order_front(g, u, orders::WaitForGas, ot2(tp, target));
                    order_done(g, u, NO_TARGET);
                }
            }
        }
    }
}

/// bwgame.h:4868-4880 (13 lines). C++: `void order_WaitForGas(unit_t* u)`
pub fn order_WaitForGas<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let target = g.get(unit::order_target_unit, u);
    let cf = g.get(unit::carrying_flags, u);
    if target != NIL && unit_can_gather_gas(g, u, target) && (cf == 0 || cf & 3 != 0) {
        if g.get(unit::order_state, u) == 0 {
            wait_for_resource(g, u, target);
        }
    } else {
        stop_and_done(g, u);
        return;
    }
}

/// bwgame.h:4882-4923 (42 lines). C++: `void order_HarvestGas(unit_t* u)`
pub fn order_HarvestGas<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !ut_worker(g, ut_of(g, u)) {
        g.fail(ErrorFlag::Invariant, 4883);
        return;
    }
    let target = g.get(unit::order_target_unit, u);
    let cf = g.get(unit::carrying_flags, u);
    if us_hidden(g, u) || (target != NIL && unit_can_gather_gas(g, u, target) && (cf == 0 || cf & 3 != 0)) {
        set_unit_gathering(g, u);
        let state = g.get(unit::order_state, u);
        if state == 0 {
            hide_unit(g, u, false);
            g.set(unit::order_state, u, 5);
            g.set(unit::main_order_timer, u, 37);
        } else if state == 5 {
            if g.get(unit::main_order_timer, u) == 0 {
                let mut pos = Xy { x: 0, y: 0 };
                let mut heading: Dir = g.get(flingy::heading, u);
                if find_gas_exit_position(g, u, target, &mut pos, &mut heading) {
                    set_unit_heading(g, u, heading);
                    move_unit(g, u, pos);
                    show_unit(g, u);
                    if target != NIL { unit_gather_resources_from(g, u, target); }
                    let gt = g.get(unit::worker_gather_target, u);
                    if gt != NIL { gather_queue_next(g, u, gt); }
                    remove_one_order(g, u, orders::ResetHarvestCollision);
                    if g.list_empty(oq::<M>(u)) {
                        if g.get(unit::carrying_flags, u) & 1 != 0 {
                            set_queued_order(g, u, false, orders::ReturnGas, NO_TARGET);
                        } else {
                            let rti = unit_row(g, ut_of(g, u)).return_to_idle as u16;
                            set_queued_order(g, u, false, rti, NO_TARGET);
                        }
                    }
                    queue_order_front(g, u, orders::ResetHarvestCollision, NO_TARGET);
                    u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
                    order_done(g, u, NO_TARGET);
                } else {
                    g.set(unit::main_order_timer, u, 18);
                }
            }
        }
    } else {
        stop_unit(g, u);
        u_unset_status_flag(g, u, unit_t::status_flag_order_not_interruptible);
        order_done(g, u, NO_TARGET);
        let gt = g.get(unit::worker_gather_target, u);
        if gt != NIL { gather_queue_next(g, u, gt); }
    }
}

/// bwgame.h:4934-4965 lambda `calc_repair_costs` -> (mineral_cost, gas_cost, time_cost)
fn calc_repair_costs<M: Mem>(g: &GameState<'_, M>, target: UnitId) -> (i32, i32, i32) {
    let row = unit_row(g, ut_of(g, target));
    let target_mineral_cost = row.mineral_cost;
    let target_gas_cost = row.gas_cost;
    let lowest_cost = if target_gas_cost == 0 { target_mineral_cost } else { target_mineral_cost.min(target_gas_cost) };
    if lowest_cost != 0 {
        let target_max_hp = row.hitpoints;
        let mut hcr = g.get(unit::hp_construction_rate, target);
        if g.get(game::cheat_operation_cwal, 0u32) { hcr = hcr.wrapping_mul(16); }
        let mut time_cost = idiv(target_max_hp.wrapping_mul(3), lowest_cost.wrapping_mul(hcr));
        let (mineral_cost, gas_cost);
        if time_cost != 0 {
            if lowest_cost == target_mineral_cost {
                mineral_cost = 1;
                gas_cost = idiv(target_gas_cost, target_mineral_cost);
            } else {
                mineral_cost = idiv(target_mineral_cost, target_gas_cost);
                gas_cost = 1;
            }
        } else {
            let mut m = 0;
            if target_mineral_cost != 0 {
                m = idiv(target_mineral_cost.wrapping_mul(hcr), target_max_hp.wrapping_mul(3));
                if m == 0 { m = 1; }
            }
            let mut ga = 0;
            if target_gas_cost != 0 {
                ga = idiv(target_gas_cost.wrapping_mul(hcr), target_max_hp.wrapping_mul(3));
                if ga == 0 { ga = 1; }
            }
            mineral_cost = m;
            gas_cost = ga;
            time_cost = 1;
        }
        (mineral_cost, gas_cost, time_cost)
    } else {
        (0, 0, 0xffff)
    }
}

/// bwgame.h:4966-4991 lambda `repair`
fn repair<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId) {
    let owner = g.get(unit::owner, u) as u32;
    let s: u16 = g.get(thingy::sprite, u);
    if g.get(unit::worker_repair_timer, u) == 0 {
        let (mineral_cost, gas_cost, time_cost) = calc_repair_costs(g, target);
        if g.get(player::current_minerals, owner) >= mineral_cost && g.get(player::current_gas, owner) >= gas_cost {
            g.set(unit::worker_repair_timer, u, time_cost);
            let v = g.get(player::current_minerals, owner);
            g.set(player::current_minerals, owner, v.wrapping_sub(mineral_cost));
            let v = g.get(player::current_gas, owner);
            g.set(player::current_gas, owner, v.wrapping_sub(gas_cost));
        } else {
            // todo (C++): callback for error/sound
            sprite_run_anim(g, s, anim::WalkingToIdle);
            order_done(g, u, NO_TARGET);
            return;
        }
    } else {
        let t = g.get(unit::worker_repair_timer, u);
        g.set(unit::worker_repair_timer, u, t.wrapping_sub(1));
    }
    let hp = g.get(thingy::hp, target);
    let rate = g.get(unit::hp_construction_rate, target);
    if g.get(game::cheat_operation_cwal, 0u32) {
        set_unit_hp(g, target, hp.wrapping_add(rate.wrapping_mul(16)));
    } else {
        set_unit_hp(g, target, hp.wrapping_add(rate));
    }
    if g.get(thingy::hp, target) >= unit_row(g, ut_of(g, target)).hitpoints {
        sprite_run_anim(g, s, anim::WalkingToIdle);
        order_done(g, u, NO_TARGET);
        if target != NIL && !u_loaded(g, target) { g.set(unit::connected_unit, target, NIL); }
    }
}

/// bwgame.h:4925-5047 (123 lines). C++: `void order_Repair(unit_t* u)`
pub fn order_Repair<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !ut_worker(g, ut_of(g, u)) {
        g.fail(ErrorFlag::Invariant, 4926);
        return;
    }
    let target = g.get(unit::order_target_unit, u);
    let s: u16 = g.get(thingy::sprite, u);
    if target == NIL
        || g.get(thingy::hp, target) >= unit_row(g, ut_of(g, target)).hitpoints
        || g.get(unit::stasis_timer, target) != 0
        || u_loaded(g, target)
        || !ut_mechanical(g, ut_of(g, target))
        || !u_completed(g, target)
    {
        sprite_run_anim(g, s, anim::WalkingToIdle);
        order_done(g, u, NO_TARGET);
        if target != NIL && !u_loaded(g, target) { g.set(unit::connected_unit, target, NIL); }
        return;
    }
    if unit_race(g, ut_of(g, target)) != race_t::terran {
        sprite_run_anim(g, s, anim::WalkingToIdle);
        order_done(g, u, NO_TARGET);
        return;
    }

    let state = g.get(unit::order_state, u);
    if state == 0 || state == 1 {
        if state == 0 {
            // todo (C++): callback for error/sound if not enough resources
            g.set(unit::worker_repair_timer, u, 0);
            g.set(unit::order_state, u, 1);
        }
        if u_completed(g, target) {
            move_to_target_reset(g, u, target);
            let tp = spos(g, target);
            g.set_xy(unit::order_target_pos, u, tp);
            g.set(unit::order_state, u, 6);
        } else {
            set_unit_order_3(g, u, orders::ConstructingBuilding, target);
        }
    } else if state == 6 {
        if !unit_is_at_move_target(g, u) {
            try_follow_unit(g, u, target);
        } else {
            if unit_target_in_range(g, u, target, 5) {
                let tp = spos(g, target);
                set_next_target_waypoint(g, u, tp);
                g.set_xy(unit::order_target_pos, u, tp);
                g.set(unit::order_state, u, 7);
                repair(g, u, target);
            } else {
                g.set(unit::order_state, u, 1);
            }
        }
    } else if state == 7 {
        if unit_target_in_range(g, u, target, 5) {
            let tp = spos(g, target);
            set_next_target_waypoint(g, u, tp);
            g.set_xy(unit::order_target_pos, u, tp);
            if is_at_next_target_waypoint_or_within_attack_angle(g, u) {
                sprite_run_anim(g, s, anim::AlmostBuilt);
                g.set(unit::order_state, u, 8);
            }
            repair(g, u, target);
        } else {
            g.set(unit::order_state, u, 1);
        }
    } else if state == 8 {
        let tp = spos(g, target);
        set_next_target_waypoint(g, u, tp);
        g.set_xy(unit::order_target_pos, u, tp);
        if !unit_target_in_range(g, u, target, 5) || g.get(unit::order_type, target) == orders::LiftingOff {
            sprite_run_anim(g, s, anim::GndAttkToIdle);
            g.set(unit::order_state, u, 1);
        }
        repair(g, u, target);
    } else {
        repair(g, u, target);
    }
}
