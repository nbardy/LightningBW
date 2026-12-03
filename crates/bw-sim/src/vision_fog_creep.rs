//! Sight, fog, detection, creep growth/recede.
//!
//! Wave-2 group: W2-D economy: production, workers, creep/vision. Every `pub fn` below mirrors one OpenBW function of the same name;
//! the doc comment gives its source lines. Replace `todo_port!()` with the port; keep the name and the call order.

#![allow(unused_variables, unused_mut, unused_imports, clippy::too_many_arguments, clippy::needless_return)]
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::types::*;
use crate::common::{self as cm, *};
use crate::enums::{self, orders, tile_t, unit_t, unit_type_t, unit_types, upgrade_types, vf4_entry};
use crate::tables::MaskNode;
use crate::rng::{lcg_rand, lcg_rand_ranged};
use crate::{collision_repulse as cr, orders_build_production as obp, orders_combat as oc, sprites_images as si, unit_lifecycle as ul};


// ------------------------------------------------------------------ private helpers (no C++ counterpart)
#[inline(always)]
fn tile_w<M: Mem>(g: &GameState<'_, M>) -> u32 {
    g.get0(game::map_tile_width)
}
#[inline(always)]
fn tile_h<M: Mem>(g: &GameState<'_, M>) -> u32 {
    g.get0(game::map_tile_height)
}
#[inline(always)]
fn tflags<M: Mem>(g: &GameState<'_, M>, idx: u32) -> u32 {
    g.get_at(map::tile_flags, 0u32, idx) as u32
}
#[inline(always)]
fn set_tflags<M: Mem>(g: &mut GameState<'_, M>, idx: u32, v: u32) {
    g.set_at(map::tile_flags, 0u32, idx, v as u16)
}
#[inline(always)]
fn utype<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitTypeId {
    g.get(unit::unit_type, u)
}
#[inline(always)]
fn upos<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Xy {
    g.get_xy(flingy::position, u)
}
/// `u->sprite->position`
#[inline(always)]
fn sprite_pos<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Xy {
    g.get_xy(sprite::position, g.get(thingy::sprite, u))
}

// creep_life_t (game_types.h:309): free list, 9 neighbor-count lists and the 0x200-bucket hash table, all over `creep` entries.
fn creep_bucket_of<M: Mem>(g: &GameState<'_, M>, e: u16) -> u32 {
    let x = g.get_at(creep::tile_pos, e, 0) as u32;
    let y = g.get_at(creep::tile_pos, e, 1) as u32;
    y.wrapping_mul(7).wrapping_add(x) % CREEP_BUCKETS
}
fn ct_find<M: Mem>(g: &GameState<'_, M>, x: u32, y: u32) -> u16 {
    let b = y.wrapping_mul(7).wrapping_add(x) % CREEP_BUCKETS;
    let mut v = g.list_front(list(creep_bucket::list, b));
    while v != NIL {
        if g.get_at(creep::tile_pos, v, 0) as u32 == x && g.get_at(creep::tile_pos, v, 1) as u32 == y {
            return v;
        }
        v = g.link_next(creep::hash_link, v);
    }
    NIL
}
fn ct_remove<M: Mem>(g: &mut GameState<'_, M>, v: u16) {
    let b = creep_bucket_of(g, v);
    g.list_remove(list(creep_bucket::list, b), creep::hash_link, v);
}
fn ct_insert<M: Mem>(g: &mut GameState<'_, M>, v: u16) {
    let b = creep_bucket_of(g, v);
    g.list_push_front(list(creep_bucket::list, b), creep::hash_link, v);
}
/// `lists[n].push_front(*v); ++lists_size[n]`
fn cl_push<M: Mem>(g: &mut GameState<'_, M>, n: u32, v: u16) {
    g.list_push_front(list(creep_list::list, n), creep::list_link, v);
    let s = g.get(creep_list::size, n);
    g.set(creep_list::size, n, s.wrapping_add(1));
}
/// `lists[n].remove(*v); --lists_size[n]`
fn cl_remove<M: Mem>(g: &mut GameState<'_, M>, n: u32, v: u16) {
    g.list_remove(list(creep_list::list, n), creep::list_link, v);
    let s = g.get(creep_list::size, n);
    g.set(creep_list::size, n, s.wrapping_sub(1));
}
/// `free_list.push_front(*v); ++free_list_size`
fn cfree_push<M: Mem>(g: &mut GameState<'_, M>, v: u16) {
    g.list_push_front(list(game::creep_free_list, 0), creep::list_link, v);
    let s = g.get0(game::creep_free_list_size);
    g.set0(game::creep_free_list_size, s.wrapping_add(1));
}
fn has_creep_at<M: Mem>(g: &GameState<'_, M>, x: u32, y: u32) -> bool {
    let idx = y.wrapping_mul(tile_w(g)).wrapping_add(x);
    tflags(g, idx) & tile_t::flag_has_creep != 0
}

// unit finder: the x-edge array scan of `unit_finder_search` (bwgame.h:15580), without the visited flags.
// Every caller below is order-independent (OR of flags / any-match), and duplicate hits (a unit has two
// edge entries) are harmless there, so the dedupe is omitted. Same set of units as C++ `find_units_noexpand`.
fn finder_lower_bound<M: Mem>(g: &GameState<'_, M>, v: i32) -> u32 {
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
fn finder_in_bounds<M: Mem>(g: &GameState<'_, M>, u: UnitId, area: Rect) -> bool {
    let bb = g.get_rect(unit::unit_finder_bounding_box, u);
    if bb.from.x >= area.to.x {
        return false;
    }
    if bb.from.y >= area.to.y {
        return false;
    }
    if bb.to.y < area.from.y {
        return false;
    }
    true
}

/// bwgame.h:805-813 (9 lines). C++: `bool unit_type_spreads_creep(unit_type_autocast ut, bool unit_is_completed = true) const`
pub fn unit_type_spreads_creep<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId, unit_is_completed: bool) -> bool {
    if unit_is(g, ut, unit_types::Zerg_Hatchery) && unit_is_completed {
        return true;
    }
    if unit_is(g, ut, unit_types::Zerg_Lair) {
        return true;
    }
    if unit_is(g, ut, unit_types::Zerg_Hive) {
        return true;
    }
    if unit_is(g, ut, unit_types::Zerg_Creep_Colony) && unit_is_completed {
        return true;
    }
    if unit_is(g, ut, unit_types::Zerg_Spore_Colony) {
        return true;
    }
    if unit_is(g, ut, unit_types::Zerg_Sunken_Colony) {
        return true;
    }
    false
}

/// bwgame.h:1451-1455 (5 lines). C++: `bool unit_is_undetected(const unit_t* u, int owner) const`
pub fn unit_is_undetected<M: Mem>(g: &GameState<'_, M>, u: UnitId, owner: i32) -> bool {
    if !u_cloaked(g, u) && !u_requires_detector(g, u) {
        return false;
    }
    if g.get(unit::detected_flags, u) & (1u32.wrapping_shl(owner as u32)) != 0 {
        return false;
    }
    true
}

/// bwgame.h:1457-1459 (3 lines). C++: `bool unit_target_is_undetected(const unit_t* u, const unit_t* target) const`
pub fn unit_target_is_undetected<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> bool {
    unit_is_undetected(g, target, g.get(unit::owner, u) as i32)
}

/// bwgame.h:1461-1463 (3 lines). C++: `bool unit_target_is_visible(const unit_t* u, const unit_t* target) const`
pub fn unit_target_is_visible<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> bool {
    let vf = g.get(sprite::visibility_flags, g.get(thingy::sprite, target));
    (vf & (1u32 << g.get(unit::owner, u))) != 0
}

/// bwgame.h:1465-1467 (3 lines). C++: `bool unit_position_is_visible(const unit_t* u, xy position) const`
pub fn unit_position_is_visible<M: Mem>(g: &GameState<'_, M>, u: UnitId, position: Xy) -> bool {
    // tile.visible bit SET means NOT visible (fog), hence `== 0`
    (g.get_at(map::tile_visible, 0u32, tile_index(g, position)) as u32 & (1u32 << g.get(unit::owner, u))) == 0
}

/// bwgame.h:1469-1471 (3 lines). C++: `bool unit_position_is_explored(const unit_t* u, xy position) const`
pub fn unit_position_is_explored<M: Mem>(g: &GameState<'_, M>, u: UnitId, position: Xy) -> bool {
    (g.get_at(map::tile_explored, 0u32, tile_index(g, position)) as u32 & (1u32 << g.get(unit::owner, u))) == 0
}

/// bwgame.h:1473-1476 (4 lines). C++: `bool unit_can_see_target(const unit_t* u, const unit_t* target) const`
pub fn unit_can_see_target<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> bool {
    if unit_target_is_undetected(g, u, target) {
        return false;
    }
    unit_target_is_visible(g, u, target)
}

/// bwgame.h:1478-1490 (13 lines). C++: `bool unit_order_can_target_self(const unit_t* u, const order_type_t* order) const`
pub fn unit_order_can_target_self<M: Mem>(g: &GameState<'_, M>, u: UnitId, order: OrderTypeId) -> bool {
    if u_grounded_building(g, u) {
        if order == orders::RallyPointUnit {
            return true;
        }
        if order == orders::RallyPointTile {
            return true;
        }
    }
    if unit_is_defiler(g, utype(g, u)) {
        if order == orders::CastDarkSwarm {
            return true;
        }
    }
    if oc::unit_provides_space(g, u) {
        if order == orders::MoveUnload {
            return true;
        }
    }
    false
}

/// bwgame.h:1492-1494 (3 lines). C++: `bool player_position_is_visible(int owner, xy position) const`
pub fn player_position_is_visible<M: Mem>(g: &GameState<'_, M>, owner: i32, position: Xy) -> bool {
    (tile_visibility(g, position) as u32 & (1u32.wrapping_shl(owner as u32))) != 0
}

/// bwgame.h:1496-1498 (3 lines). C++: `bool player_position_is_explored(int owner, xy position) const`
pub fn player_position_is_explored<M: Mem>(g: &GameState<'_, M>, owner: i32, position: Xy) -> bool {
    (tile_explored(g, position) as u32 & (1u32.wrapping_shl(owner as u32))) != 0
}

/// bwgame.h:3813-3815 (3 lines). C++: `bool tile_has_creep(xy pos)`
pub fn tile_has_creep<M: Mem>(g: &mut GameState<'_, M>, pos: Xy) -> bool {
    let i = tile_index(g, pos);
    (tflags(g, i) & tile_t::flag_has_creep) != 0
}

/// bwgame.h:3864-3888 (25 lines). C++: `bool creep_is_being_sustained(xy_t<size_t> tile_pos)`
pub fn creep_is_being_sustained<M: Mem>(g: &mut GameState<'_, M>, tile_pos: Xy) -> bool {
    let pos = xy(tile_pos.x * 32 + 16, tile_pos.y * 32 + 16);
    let mut area = rect(pos.x - 640, pos.y - 400, pos.x + 640, pos.y + 400);
    let mw = g.get0(game::map_width) as i32;
    let mh = g.get0(game::map_height) as i32;
    // C++ `if (from < 0) ... else if (to >= size)`: the else-if is verbatim (to is not clamped when from < 0)
    if area.from.x < 0 {
        area.from.x = 0;
    } else if area.to.x >= mw {
        area.to.x = mw - 1;
    }
    if area.from.y < 0 {
        area.from.y = 0;
    } else if area.to.y >= mh {
        area.to.y = mh - 1;
    }
    // find_units_noexpand(area)
    let mut i = finder_lower_bound(g, area.from.x);
    let end = finder_lower_bound(g, area.to.x);
    while i < end {
        let u = g.get_at(finder::x_unit, 0u32, i);
        i += 1;
        if u == NIL || !finder_in_bounds(g, u, area) {
            continue;
        }
        if !u_grounded_building(g, u) {
            continue;
        }
        let ut = utype(g, u);
        if !ut_building(g, ut) {
            continue;
        }
        if oc::unit_race(g, ut) != enums::race_t::zerg {
            continue;
        }
        let sp = sprite_pos(g, u);
        let done = u_completed(g, u);
        let bb = get_max_creep_bb(g, ut, sp, done);
        if tile_pos.x < bb.from.x {
            continue;
        }
        if tile_pos.y < bb.from.y {
            continue;
        }
        if tile_pos.x > bb.to.x {
            continue;
        }
        if tile_pos.y > bb.to.y {
            continue;
        }
        let diff = xy(pos.x - sp.x, pos.y - sp.y);
        let d = diff.x.wrapping_mul(diff.x).wrapping_mul(25).wrapping_add(diff.y.wrapping_mul(diff.y).wrapping_mul(64));
        if d > 320 * 320 * 25 {
            continue;
        }
        return true;
    }
    false
}

/// bwgame.h:3890-3905 (16 lines). C++: `bool set_creep_receding(xy_t<size_t> tile_pos)`
pub fn set_creep_receding<M: Mem>(g: &mut GameState<'_, M>, tile_pos: Xy) -> bool {
    let fl = list(game::creep_free_list, 0);
    if g.list_empty(fl) {
        return false;
    }
    let v = g.list_pop_front(fl, creep::list_link);
    let s = g.get0(game::creep_free_list_size);
    g.set0(game::creep_free_list_size, s.wrapping_sub(1));
    let n_neighbors = count_neighboring_creep_tiles(g, tile_pos);
    g.set(creep::n_neighboring_creep_tiles, v, n_neighbors as u8);
    g.set_at(creep::tile_pos, v, 0, tile_pos.x as u16);
    g.set_at(creep::tile_pos, v, 1, tile_pos.y as u16);
    cl_push(g, n_neighbors, v);
    ct_insert(g, v);

    let index = (tile_pos.y as u32).wrapping_mul(tile_w(g)).wrapping_add(tile_pos.x as u32);
    let f = tflags(g, index);
    set_tflags(g, index, f | tile_t::flag_creep_receding);
    true
}

/// bwgame.h:3907-3930 (24 lines). C++: `bool remove_creep_provider(unit_type_autocast unit_type, xy pos, bool is_completed)`
pub fn remove_creep_provider<M: Mem>(g: &mut GameState<'_, M>, unit_type: UnitTypeId, pos: Xy, is_completed: bool) -> bool {
    let mut flags_mask = tile_t::flag_creep_receding;
    if !unit_is(g, unit_type, unit_types::Zerg_Extractor) {
        flags_mask |= tile_t::flag_occupied;
    }
    let spreads_creep = unit_type_spreads_creep(g, unit_type, is_completed);
    let area = get_max_creep_bb(g, unit_type, pos, is_completed);
    let w = tile_w(g);
    let mut dy = area.from.y.wrapping_mul(32).wrapping_sub(pos.y).wrapping_add(16);
    let mut tile_y = area.from.y;
    while tile_y <= area.to.y {
        let mut dx = area.from.x.wrapping_mul(32).wrapping_sub(pos.x).wrapping_add(16);
        let mut tile_x = area.from.x;
        while tile_x <= area.to.x {
            let index = (tile_y as u32).wrapping_mul(w).wrapping_add(tile_x as u32);
            let f = tflags(g, index);
            let mut skip = f & tile_t::flag_has_creep == 0 || f & flags_mask != 0;
            if !skip && spreads_creep {
                let d = dx.wrapping_mul(dx).wrapping_mul(25).wrapping_add(dy.wrapping_mul(dy).wrapping_mul(64));
                if d > 320 * 320 * 25 {
                    skip = true;
                }
            }
            if !skip && !creep_is_being_sustained(g, xy(tile_x, tile_y)) {
                if !set_creep_receding(g, xy(tile_x, tile_y)) {
                    return false;
                }
            }
            tile_x += 1;
            dx += 32;
        }
        tile_y += 1;
        dy += 32;
    }
    g.set0(game::creep_check_dead_unit_timer, 0);
    true
}

/// bwgame.h:3932-3934 (3 lines). C++: `bool remove_creep_provider(const unit_t* u)`
pub fn remove_creep_provider_2<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> bool {
    let ut = utype(g, u);
    let p = upos(g, u);
    let c = u_completed(g, u);
    remove_creep_provider(g, ut, p, c)
}

/// bwgame.h:3936-3954 (19 lines). C++: `bool remove_extractor_creep(unit_type_autocast unit_type, xy pos, bool is_completed)`
pub fn remove_extractor_creep<M: Mem>(g: &mut GameState<'_, M>, unit_type: UnitTypeId, pos: Xy, is_completed: bool) -> bool {
    let spreads_creep = unit_type_spreads_creep(g, unit_type, is_completed);
    let area = get_max_creep_bb(g, unit_type, pos, is_completed);
    let w = tile_w(g);
    let mut dy = area.from.y.wrapping_mul(32).wrapping_sub(pos.y).wrapping_add(16);
    let mut tile_y = area.from.y;
    while tile_y <= area.to.y {
        let mut dx = area.from.x.wrapping_mul(32).wrapping_sub(pos.x).wrapping_add(16);
        let mut tile_x = area.from.x;
        while tile_x <= area.to.x {
            let index = (tile_y as u32).wrapping_mul(w).wrapping_add(tile_x as u32);
            let mut skip = tflags(g, index) & tile_t::flag_has_creep == 0;
            if !skip && spreads_creep {
                let d = dx.wrapping_mul(dx).wrapping_mul(25).wrapping_add(dy.wrapping_mul(dy).wrapping_mul(64));
                if d > 320 * 320 * 25 {
                    skip = true;
                }
            }
            if !skip {
                set_tile_creep(g, xy(tile_x, tile_y), false);
            }
            tile_x += 1;
            dx += 32;
        }
        tile_y += 1;
        dy += 32;
    }
    g.set0(game::creep_check_dead_unit_timer, 0);
    true
}

/// bwgame.h:3956-3984 (29 lines). C++: `void add_creep_provider(unit_t* u)`
pub fn add_creep_provider<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let pos = upos(g, u);
    let ut = utype(g, u);
    let done = u_completed(g, u);
    let spreads_creep = unit_type_spreads_creep(g, ut, done);
    let area = get_max_creep_bb(g, ut, pos, done);
    let w = tile_w(g);
    let mut dy = area.from.y.wrapping_mul(32).wrapping_sub(pos.y).wrapping_add(16);
    let mut tile_y = area.from.y;
    while tile_y <= area.to.y {
        let mut dx = area.from.x.wrapping_mul(32).wrapping_sub(pos.x).wrapping_add(16);
        let mut tile_x = area.from.x;
        while tile_x <= area.to.x {
            let index = (tile_y as u32).wrapping_mul(w).wrapping_add(tile_x as u32);
            let flags = tflags(g, index);
            let mut skip = flags & tile_t::flag_creep_receding == 0;
            if !skip && spreads_creep {
                let d = dx.wrapping_mul(dx).wrapping_mul(25).wrapping_add(dy.wrapping_mul(dy).wrapping_mul(64));
                if d > 320 * 320 * 25 {
                    skip = true;
                }
            }
            if !skip {
                let v = ct_find(g, tile_x as u32, tile_y as u32);
                if v != NIL {
                    ct_remove(g, v);
                    let n = g.get(creep::n_neighboring_creep_tiles, v) as u32;
                    cl_remove(g, n, v);
                    g.set(creep::n_neighboring_creep_tiles, v, 9u8);
                    cfree_push(g, v);
                    let f = tflags(g, index);
                    set_tflags(g, index, f & !tile_t::flag_creep_receding);
                }
            }
            tile_x += 1;
            dx += 32;
        }
        tile_y += 1;
        dy += 32;
    }
}

/// bwgame.h:3986-3992 (7 lines). C++: `void zerg_building_start_construction(unit_t* u)`
pub fn zerg_building_start_construction<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    add_creep_provider(g, u);
    si::set_construction_graphic(g, u, true);
    // hitpoints row value is fp8 raw; C++ `fp8 / 10` divides the raw value
    let hp = unit_row(g, utype(g, u)).hitpoints / 10;
    g.set(thingy::hp, u, hp);
    if obp::bq_len(g, u) != 0 {
        obp::build_queue_clear_single(g, u);
    }
    oc::set_unit_order(g, u, orders::IncompleteMorphing);
}

/// bwgame.h:3994-4026 (33 lines). C++: `void set_creep_building_tiles(unit_type_autocast unit_type, xy pos)`
pub fn set_creep_building_tiles<M: Mem>(g: &mut GameState<'_, M>, unit_type: UnitTypeId, pos: Xy) {
    if !unit_type_spreads_creep(g, unit_type, true) && ut_requires_creep(g, unit_type) {
        return;
    }

    cr::set_unit_tiles_unoccupied(g, unit_type, pos);

    let (pw, ph) = {
        let r = unit_row(g, unit_type);
        (r.placement_w as u32, r.placement_h as u32)
    };
    // size_t arithmetic: wrapping u32 (only equality/`>= size` tests follow)
    let mut from_x = (pos.x as u32 / 32).wrapping_sub(pw / 32 / 2);
    let mut from_y = (pos.y as u32 / 32).wrapping_sub(ph / 32 / 2);
    let mut to_x = from_x.wrapping_add(pw / 32);
    let mut to_y = from_y.wrapping_add(ph / 32);
    let mut rounded_corners = false;
    if ut_flag(g, unit_type, unit_type_t::flag_80000000) {
        from_x = from_x.wrapping_sub(2);
        from_y = from_y.wrapping_sub(1);
        to_x = to_x.wrapping_add(2);
        to_y = to_y.wrapping_add(1);
        rounded_corners = true;
    }
    let (w, h) = (tile_w(g), tile_h(g));
    let mut y = from_y;
    while y != to_y {
        if y < h {
            let mut x = from_x;
            while x != to_x {
                if x < w {
                    let corner = rounded_corners
                        && (x == from_x || x == to_x.wrapping_sub(1))
                        && (y == from_y || y == to_y.wrapping_sub(1));
                    if !corner
                        && tile_can_have_creep(g, xy(x as i32, y as i32))
                        && tflags(g, y * w + x) & tile_t::flag_occupied == 0
                    {
                        set_tile_creep(g, xy(x as i32, y as i32), true);
                    }
                }
                x = x.wrapping_add(1);
            }
        }
        y = y.wrapping_add(1);
    }

    cr::set_unit_tiles_occupied(g, unit_type, pos);
}

/// bwgame.h:12219-12227 (9 lines). C++: `int unit_sight_range(const unit_t* u, bool ignore_blindness = false) const`
pub fn unit_sight_range<M: Mem>(g: &GameState<'_, M>, u: UnitId, ignore_blindness: bool) -> i32 {
    let ut = utype(g, u);
    let owner = g.get(unit::owner, u) as i32;
    if u_grounded_building(g, u) && !u_completed(g, u) && !unit_is_morphing_building(g, u) {
        return 32 * 4;
    }
    if !ignore_blindness && g.get(unit::blinded_by, u) != 0 {
        return 32 * 2;
    }
    if unit_is(g, ut, unit_types::Terran_Ghost) && player_has_upgrade(g, owner, upgrade_types::Ocular_Implants) {
        return 32 * 11;
    }
    if unit_is(g, ut, unit_types::Zerg_Overlord) && player_has_upgrade(g, owner, upgrade_types::Antennae) {
        return 32 * 11;
    }
    if unit_is(g, ut, unit_types::Protoss_Observer) && player_has_upgrade(g, owner, upgrade_types::Sensor_Array) {
        return 32 * 11;
    }
    if unit_is(g, ut, unit_types::Protoss_Scout) && player_has_upgrade(g, owner, upgrade_types::Apial_Sensors) {
        return 32 * 11;
    }
    32 * unit_row(g, ut).sight_range
}

/// bwgame.h:12228-12230 (3 lines). C++: `int unit_sight_range_ignore_blindness(const unit_t* u) const`
pub fn unit_sight_range_ignore_blindness<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> i32 {
    unit_sight_range(g, u, true)
}

/// bwgame.h:12232-12246 (15 lines). C++: `int unit_target_acquisition_range(const unit_t* u) const`
pub fn unit_target_acquisition_range<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> i32 {
    let ut = utype(g, u);
    let owner = g.get(unit::owner, u) as i32;
    if (u_cloaked(g, u) || u_requires_detector(g, u)) && g.get(unit::order_type, u) != orders::HoldPosition {
        if unit_is_ghost(g, ut) {
            return 0;
        }
    }
    // each later `if` overrides an earlier bonus, as in C++
    let mut bonus = 0;
    if unit_is(g, ut, unit_types::Terran_Marine) && player_has_upgrade(g, owner, upgrade_types::U_238_Shells) {
        bonus = 1;
    }
    if unit_is(g, ut, unit_types::Zerg_Hydralisk) && player_has_upgrade(g, owner, upgrade_types::Grooved_Spines) {
        bonus = 1;
    }
    if unit_is(g, ut, unit_types::Protoss_Dragoon) && player_has_upgrade(g, owner, upgrade_types::Singularity_Charge) {
        bonus = 2;
    }
    if unit_is(g, ut, unit_types::Hero_Fenix_Dragoon) {
        bonus = 2;
    }
    if unit_is(g, ut, unit_types::Terran_Goliath) && player_has_upgrade(g, owner, upgrade_types::Charon_Boosters) {
        bonus = 3;
    }
    if unit_is(g, ut, unit_types::Terran_Goliath_Turret) && player_has_upgrade(g, owner, upgrade_types::Charon_Boosters) {
        bonus = 3;
    }
    if unit_is(g, ut, unit_types::Hero_Alan_Schezar) {
        bonus = 3;
    }
    if unit_is(g, ut, unit_types::Hero_Alan_Schezar_Turret) {
        bonus = 3;
    }
    unit_row(g, ut).target_acquisition_range + bonus
}

/// bwgame.h:12272-12282 (11 lines). C++: `bool visible_to_everyone(const unit_t* u) const`
pub fn visible_to_everyone<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    let is_flag = |p: UnitId| -> bool { p != NIL && unit_is(g, utype(g, p), unit_types::Powerup_Flag) };
    if ut_worker(g, utype(g, u)) {
        return is_flag(g.get(unit::worker_powerup, u));
    }
    if !oc::unit_provides_space(g, u) {
        return false;
    }
    let ids = loaded_units(g, u);
    let mut i = 0;
    while i < 8 {
        // loaded_units(u): get_unit(uid) filtered to non-null
        let lu = get_unit_2(g, ids[i] as u32);
        if lu != NIL && is_flag(g.get(unit::worker_powerup, lu)) {
            return true;
        }
        i += 1;
    }
    false
}

/// bwgame.h:12284-12289 (6 lines). C++: `size_t tile_index(xy pos) const`
pub fn tile_index<M: Mem>(g: &GameState<'_, M>, pos: Xy) -> u32 {
    let ux = pos.x as u32 / 32;
    let uy = pos.y as u32 / 32;
    // C++ error()s on an invalid position. `&GameState` cannot raise ErrorFlag, so clamp to tile 0
    // (callers pass in-map positions; an out-of-map query is a bug elsewhere, not a state divergence we model).
    if ux >= tile_w(g) || uy >= tile_h(g) {
        return 0;
    }
    uy * tile_w(g) + ux
}

/// bwgame.h:12291-12293 (3 lines). C++: `uint8_t tile_visibility(xy pos) const`
pub fn tile_visibility<M: Mem>(g: &GameState<'_, M>, pos: Xy) -> u8 {
    !g.get_at(map::tile_visible, 0u32, tile_index(g, pos))
}

/// bwgame.h:12295-12297 (3 lines). C++: `uint8_t tile_explored(xy pos) const`
pub fn tile_explored<M: Mem>(g: &GameState<'_, M>, pos: Xy) -> u8 {
    !g.get_at(map::tile_explored, 0u32, tile_index(g, pos))
}

/// bwgame.h:12299-12309 (11 lines). C++: `int get_ground_height_at(xy pos) const`
pub fn get_ground_height_at<M: Mem>(g: &GameState<'_, M>, pos: Xy) -> i32 {
    let index = tile_index(g, pos);
    // gfx_tiles -> cv5 -> megatile index is exactly `tile_mega` without its 0x8000 creep marker (bwgame.h:21354)
    let megatile_index = (g.get_at(map::tile_mega, 0u32, index) & 0x7fff) as usize;
    let sub = ((pos.y as u32 / 8 % 4) * 4 + (pos.x as u32 / 8 % 4)) as usize;
    let flags = match g.t.map.vf4.get(megatile_index) {
        Some(row) => row[sub] as u32,
        None => 0,
    };
    if flags & vf4_entry::flag_high != 0 {
        return 2;
    }
    if flags & vf4_entry::flag_middle != 0 {
        return 1;
    }
    0
}

#[inline(always)]
fn vp_get(vp: &[u32; 625], i: u32) -> u32 {
    // (not `vp.get(i)`: rust-gpu cannot coerce `&[u32; N]` to a slice)
    if (i as usize) < 625 { vp[i as usize] } else { 0 }
}
#[inline(always)]
fn vp_set(vp: &mut [u32; 625], i: u32, v: u32) {
    if (i as usize) < 625 {
        vp[i as usize] = v;
    }
}

/// bwgame.h:12311-12367 (57 lines). C++: `void reveal_sight_at(xy pos, int range, int reveal_to, bool in_air)`
pub fn reveal_sight_at<M: Mem>(g: &mut GameState<'_, M>, pos: Xy, range: i32, reveal_to: i32, in_air: bool) {
    let visibility_mask: i32 = !reveal_to;
    let mut height_mask: u32 = 0;
    if !in_air {
        let height = get_ground_height_at(g, pos);
        if height == 2 {
            height_mask = tile_t::flag_very_high;
        } else if height == 1 {
            height_mask = tile_t::flag_very_high | tile_t::flag_high;
        } else {
            height_mask = tile_t::flag_very_high | tile_t::flag_high | tile_t::flag_middle;
        }
    }
    let mut vision_propagation = [0u32; 625]; // max_width(11*2+3)^2, as C++
    let vm8 = (!visibility_mask) as u8 as u32;
    let required_tile_mask: u32 = height_mask << 16 | vm8 << 8 | vm8;
    let t = g.t;
    let sight_vals = match t.map.sight.get(range as usize) {
        Some(s) => s,
        None => {
            g.fail(ErrorFlag::Invariant, 12311);
            return;
        }
    };
    let maskdat = t.map.maskdat;
    let node = |i: u32| -> MaskNode {
        match maskdat.get((sight_vals.first.wrapping_add(i)) as usize) {
            Some(n) => n,
            None => MaskNode { prev: 0, prev2: u32::MAX, relative_tile_index: 0, x: i32::MAX, y: i32::MAX },
        }
    };
    let (w, h) = (tile_w(g), tile_h(g));
    let tile_x = pos.x as u32 / 32;
    let tile_y = pos.y as u32 / 32;
    let base = tile_x.wrapping_add(tile_y.wrapping_mul(w));
    let vmask8 = visibility_mask as u8;
    #[cfg(feature = "skip")]
    {
        reveal_sight_cached(g, &node, sight_vals, tile_x, tile_y, base, w, h, range as u32, height_mask, vm8, required_tile_mask, in_air, vmask8);
        return;
    }
    #[allow(unreachable_code)]
    if !in_air {
        let mut index = 0u32;
        let mut end = sight_vals.min_mask_size as u32;
        while index != end {
            let cur = node(index);
            vp_set(&mut vision_propagation, index, 0xff);
            if tile_x.wrapping_add(cur.x as u32) < w && tile_y.wrapping_add(cur.y as u32) < h {
                let ti = base.wrapping_add(cur.relative_tile_index as u32);
                let old_vis = g.get_at(map::tile_visible, 0u32, ti);
                let vis = old_vis & vmask8;
                #[cfg(feature = "skip")]
                if vis != old_vis {
                    g.skip.tv_epoch = g.skip.tv_epoch.wrapping_add(1); // skip.rs: fog changed under some sprite
                }
                let exp = g.get_at(map::tile_explored, 0u32, ti) & vmask8;
                g.set_at(map::tile_visible, 0u32, ti, vis);
                g.set_at(map::tile_explored, 0u32, ti, exp);
                let fl = g.get_at(map::tile_flags, 0u32, ti) as u32;
                vp_set(&mut vision_propagation, index, fl << 16 | (exp as u32) << 8 | vis as u32);
            }
            index += 1;
        }
        end = end.wrapping_add(sight_vals.ext_masked_count as u32);
        while index != end {
            let cur = node(index);
            vp_set(&mut vision_propagation, index, 0xff);
            if tile_x.wrapping_add(cur.x as u32) < w && tile_y.wrapping_add(cur.y as u32) < h {
                let blocked = vp_get(&vision_propagation, cur.prev) & required_tile_mask != 0
                    && (cur.prev2 == u32::MAX || vp_get(&vision_propagation, cur.prev2) & required_tile_mask != 0);
                if !blocked {
                    let ti = base.wrapping_add(cur.relative_tile_index as u32);
                    let old_vis = g.get_at(map::tile_visible, 0u32, ti);
                    let vis = old_vis & vmask8;
                    #[cfg(feature = "skip")]
                    if vis != old_vis {
                        g.skip.tv_epoch = g.skip.tv_epoch.wrapping_add(1); // skip.rs: fog changed under some sprite
                    }
                    let exp = g.get_at(map::tile_explored, 0u32, ti) & vmask8;
                    g.set_at(map::tile_visible, 0u32, ti, vis);
                    g.set_at(map::tile_explored, 0u32, ti, exp);
                    let fl = g.get_at(map::tile_flags, 0u32, ti) as u32;
                    vp_set(&mut vision_propagation, index, fl << 16 | (exp as u32) << 8 | vis as u32);
                }
            }
            index += 1;
        }
    } else {
        // C++ comment: "seems bugged": only ext_masked_count nodes from the start are traversed
        let mut i = 0u32;
        let end = sight_vals.ext_masked_count as u32;
        while i != end {
            let cur = node(i);
            i += 1;
            if tile_x.wrapping_add(cur.x as u32) >= w {
                continue;
            }
            if tile_y.wrapping_add(cur.y as u32) >= h {
                continue;
            }
            let ti = base.wrapping_add(cur.relative_tile_index as u32);
            let old_vis = g.get_at(map::tile_visible, 0u32, ti);
            let vis = old_vis & vmask8;
            #[cfg(feature = "skip")]
            if vis != old_vis {
                g.skip.tv_epoch = g.skip.tv_epoch.wrapping_add(1); // skip.rs: fog changed under some sprite
            }
            let exp = g.get_at(map::tile_explored, 0u32, ti) & vmask8;
            g.set_at(map::tile_visible, 0u32, ti, vis);
            g.set_at(map::tile_explored, 0u32, ti, exp);
        }
    }
}

/// `skip`: `reveal_sight_at` from a per-game cache of the tiles it touches. Exact: the propagation never depends on
/// the fog. A written node stores `flags << 16 | explored << 8 | visible` with both fog bytes already ANDed with
/// `!reveal_to`, so under `required_tile_mask = height_mask << 16 | reveal_to << 8 | reveal_to` only the static
/// height bits of `tile_flags` survive (play changes only occupied / creep bits); an unwritten node holds 0xff,
/// which blocks iff `reveal_to & 0xff != 0`. So the tile list is a function of (tile, range, air, height_mask,
/// reveal_to != 0) and the map; applying the same ANDs to the same tiles in the same order gives the same state.
#[cfg(feature = "skip")]
#[allow(clippy::too_many_arguments)]
fn reveal_sight_cached<M: Mem>(
    g: &mut GameState<'_, M>, node: &dyn Fn(u32) -> MaskNode, sight_vals: crate::tables::SightRow, tile_x: u32, tile_y: u32, base: u32, w: u32,
    h: u32, range: u32, height_mask: u32, vm8: u32, required_tile_mask: u32, in_air: bool, vmask8: u8,
) {
    let key = (tile_x, tile_y, range | (in_air as u32) << 16 | (height_mask >> 8) << 17 | ((vm8 != 0) as u32) << 24);
    let (start, len) = match g.skip.vision.get(&key) {
        Some(&v) => v,
        None => {
            if g.skip.vision_tiles.len() > (1 << 22) {
                g.skip.vision.clear();
                g.skip.vision_tiles.clear();
            }
            let start = g.skip.vision_tiles.len() as u32;
            let mut out = core::mem::take(&mut g.skip.vision_tiles);
            if !in_air {
                let mut vp = [0u32; 625];
                let mut index = 0u32;
                let mut end = sight_vals.min_mask_size as u32;
                while index != end {
                    let cur = node(index);
                    vp_set(&mut vp, index, 0xff);
                    if tile_x.wrapping_add(cur.x as u32) < w && tile_y.wrapping_add(cur.y as u32) < h {
                        let ti = base.wrapping_add(cur.relative_tile_index as u32);
                        out.push(ti as u16);
                        vp_set(&mut vp, index, (g.get_at(map::tile_flags, 0u32, ti) as u32) << 16);
                    }
                    index += 1;
                }
                end = end.wrapping_add(sight_vals.ext_masked_count as u32);
                while index != end {
                    let cur = node(index);
                    vp_set(&mut vp, index, 0xff);
                    if tile_x.wrapping_add(cur.x as u32) < w && tile_y.wrapping_add(cur.y as u32) < h {
                        let blocked = vp_get(&vp, cur.prev) & required_tile_mask != 0
                            && (cur.prev2 == u32::MAX || vp_get(&vp, cur.prev2) & required_tile_mask != 0);
                        if !blocked {
                            let ti = base.wrapping_add(cur.relative_tile_index as u32);
                            out.push(ti as u16);
                            vp_set(&mut vp, index, (g.get_at(map::tile_flags, 0u32, ti) as u32) << 16);
                        }
                    }
                    index += 1;
                }
            } else {
                let mut i = 0u32;
                let end = sight_vals.ext_masked_count as u32;
                while i != end {
                    let cur = node(i);
                    i += 1;
                    if tile_x.wrapping_add(cur.x as u32) >= w || tile_y.wrapping_add(cur.y as u32) >= h {
                        continue;
                    }
                    out.push(base.wrapping_add(cur.relative_tile_index as u32) as u16);
                }
            }
            let len = out.len() as u32 - start;
            g.skip.vision_tiles = out;
            g.skip.vision.insert(key, (start, len));
            (start, len)
        }
    };
    let mut k = start as usize;
    let end = k + len as usize;
    while k < end {
        let ti = g.skip.vision_tiles[k] as u32;
        let old_vis = g.get_at(map::tile_visible, 0u32, ti);
        let vis = old_vis & vmask8;
        if vis != old_vis {
            g.skip.tv_epoch = g.skip.tv_epoch.wrapping_add(1); // skip.rs: fog changed under some sprite
        }
        let exp = g.get_at(map::tile_explored, 0u32, ti) & vmask8;
        g.set_at(map::tile_visible, 0u32, ti, vis);
        g.set_at(map::tile_explored, 0u32, ti, exp);
        k += 1;
    }
}

/// bwgame.h:12369-12385 (17 lines). C++: `void refresh_unit_vision(unit_t* u)`
pub fn refresh_unit_vision<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    #[cfg(feature = "profile")]
    let _pg = crate::prof::Sub::new(crate::prof::Subs::Vision);
    let owner = g.get(unit::owner, u) as u32;
    let parasite = g.get(unit::parasite_flags, u);
    if owner >= 8 && parasite == 0 {
        return;
    }
    let ut = utype(g, u);
    if unit_is(g, ut, unit_types::Terran_Nuclear_Missile) {
        return;
    }
    let mut visible_to: i32;
    if visible_to_everyone(g, u)
        || (unit_is(g, ut, unit_types::Powerup_Flag) && g.get(unit::order_type, u) == orders::UnusedPowerup)
    {
        visible_to = 0xff;
    } else {
        visible_to = g.get(player::shared_vision, owner) as i32 | parasite;
        if parasite != 0 {
            visible_to |= parasite;
            let mut i = 0u32;
            while i != 12 {
                if (!parasite) & (1i32 << i) == 0 {
                    visible_to |= g.get(player::shared_vision, i) as i32;
                }
                i += 1;
            }
        }
    }
    let sp = sprite_pos(g, u);
    let range = unit_sight_range(g, u, false);
    let flying = u_flying(g, u);
    reveal_sight_at(g, sp, (range as u32 / 32) as i32, visible_to, flying);
}

/// bwgame.h:12439-12463 (25 lines). C++: `bool update_thingy_visibility(thingy_t* t, xy size)`
pub fn update_thingy_visibility<M: Mem>(g: &mut GameState<'_, M>, t: ThingyId, size: Xy) -> bool {
    let sp = g.get(thingy::sprite, t);
    if sp == NIL || s_hidden(g, sp) {
        return false;
    }
    let p = g.get_xy(sprite::position, sp);
    let (w, h) = (tile_w(g) as u64, tile_h(g) as u64);
    let mut from_x = (p.x - size.x / 2) / 32;
    let mut from_y = (p.y - size.y / 2) / 32;
    // size_t sum: a negative from_x wraps, and the `> width` clamp below then catches it
    let mut to_x = (from_x as i64 as u64).wrapping_add(((size.x + 31) as u32 / 32) as u64);
    let mut to_y = (from_y as i64 as u64).wrapping_add(((size.y + 31) as u32 / 32) as u64);
    if from_x < 0 {
        from_x = 0;
    }
    if from_y < 0 {
        from_y = 0;
    }
    if to_x > w {
        to_x = w;
    }
    if to_y > h {
        to_y = h;
    }
    if from_x as u64 == to_x && from_y as u64 == to_y {
        return false;
    }
    let mut visibility_flags: u8 = 0;
    let mut y = from_y as u64;
    while y < to_y {
        let mut x = from_x as u64;
        while x < to_x {
            visibility_flags |= !g.get_at(map::tile_visible, 0u32, (y * w + x) as u32);
            x += 1;
        }
        y += 1;
    }
    if g.get(sprite::visibility_flags, sp) != visibility_flags as u32 {
        si::set_sprite_visibility(g, sp, visibility_flags as i32);
        return true;
    }
    false
}

/// bwgame.h:12672-12678 (7 lines). C++: `bool unit_can_detect(const unit_t* u) const`
pub fn unit_can_detect<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    if !ut_detector(g, utype(g, u)) {
        return false;
    }
    if !u_completed(g, u) {
        return false;
    }
    if unit_is_disabled(g, u) {
        return false;
    }
    if g.get(unit::blinded_by, u) != 0 {
        return false;
    }
    true
}

/// the `test` lambda of `unit_calculate_detected_flags`; returns the bits to OR in (0 = not detected by `detector`)
fn detector_test<M: Mem>(g: &GameState<'_, M>, u: UnitId, detector: UnitId) -> u32 {
    if !unit_can_detect(g, detector) {
        return 0;
    }
    if detector == u {
        return 0;
    }
    if u_hallucination(g, detector) {
        return 0;
    }
    let downer = g.get(unit::owner, detector) as u32;
    let vf = g.get(sprite::visibility_flags, g.get(thingy::sprite, u));
    if !vf & (1u32 << downer) != 0 {
        return 0;
    }
    let range = if u_grounded_building(g, detector) { 32 * 7 } else { unit_sight_range(g, detector, false) };
    if !oc::unit_target_in_range(g, detector, u, range) {
        return 0;
    }
    (1u32 << downer) | g.get(player::shared_vision, downer) | g.get(unit::parasite_flags, detector) as u32
}

/// bwgame.h:12680-12714 (35 lines). C++: `uint32_t unit_calculate_detected_flags(const unit_t* u) const`
pub fn unit_calculate_detected_flags<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> u32 {
    if g.get(unit::defensive_matrix_hp, u) != 0
        || g.get(unit::lockdown_timer, u) != 0
        || g.get(unit::maelstrom_timer, u) != 0
        || g.get(unit::irradiate_timer, u) != 0
        || g.get(unit::ensnare_timer, u) != 0
        || g.get(unit::stasis_timer, u) != 0
        || g.get(unit::plague_timer, u) != 0
        || g.get(unit::acid_spore_count, u) != 0
    {
        return 0xff;
    } else if visible_to_everyone(g, u) {
        return 0xff;
    }

    let mut detected_flags: u32 = 0;
    let owner = g.get(unit::owner, u) as u32;
    let parasite = g.get(unit::parasite_flags, u) as u32;
    detected_flags |= 1u32 << owner;
    detected_flags |= g.get(player::shared_vision, owner);
    detected_flags |= parasite;

    let mut i = 0u32;
    while i != 12 {
        if parasite & (1u32 << i) != 0 {
            detected_flags |= g.get(player::shared_vision, i);
        }
        i += 1;
    }

    // find_units_noexpand(square_at(u->sprite->position, 32 * 11)); order-independent OR (see finder helpers)
    let area = square_at(g, sprite_pos(g, u), 32 * 11);
    let mut i = finder_lower_bound(g, area.from.x);
    let end = finder_lower_bound(g, area.to.x);
    while i < end {
        let nu = g.get_at(finder::x_unit, 0u32, i);
        i += 1;
        if nu != NIL && finder_in_bounds(g, nu, area) {
            detected_flags |= detector_test(g, u, nu);
        }
    }
    let l = list(game::map_revealer_units, 0);
    let mut nu = g.list_front(l);
    while nu != NIL {
        detected_flags |= detector_test(g, u, nu);
        nu = g.link_next(thingy::link, nu);
    }

    detected_flags
}

/// bwgame.h:12758-12775 (18 lines). C++: `void update_unit_detected_flags(unit_t* u)`
pub fn update_unit_detected_flags<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let new_flags = unit_calculate_detected_flags(g, u);
    let cur = g.get(unit::detected_flags, u);
    if cur == new_flags {
        return;
    }
    let mut old_flags = cur;
    if old_flags == 0x80000000 {
        old_flags = !new_flags & 0xff;
    }
    let mut removed_flags = old_flags & !new_flags;
    g.set(unit::detected_flags, u, new_flags);
    let mut i = 0u32;
    while removed_flags != 0 {
        if i >= 12 {
            // C++ `player_units.at(i)` throws
            g.fail(ErrorFlag::Invariant, 12772);
            return;
        }
        if removed_flags & (1u32 << i) != 0 {
            removed_flags &= !(1u32 << i);
            let mut nu = g.get_at(player::units, i, 0);
            while nu != NIL {
                ul::remove_target_references(g, nu, u);
                nu = g.link_next(unit::player_units_link, nu);
            }
        }
        i += 1;
    }
}

/// bwgame.h:13022-13049 (28 lines). C++: `void recede_creep()`
pub fn recede_creep<M: Mem>(g: &mut GameState<'_, M>) {
    #[cfg(feature = "profile")]
    let _pg = crate::prof::Sub::new(crate::prof::Subs::Creep);
    let t = g.get0(game::creep_recede_timer);
    if t != 0 {
        g.set0(game::creep_recede_timer, t - 1);
        return;
    }
    const LUT: [i32; 9] = [1, 3, 5, 6, 7, 8, 9, 9, 9];
    let fs = g.get0(game::creep_free_list_size);
    g.set0(game::creep_recede_timer, LUT[((fs >> 7) as usize).min(8)]);

    let mut i = 0u32;
    while i != 9 {
        let l = list(creep_list::list, i);
        if g.list_empty(l) {
            i += 1;
            continue;
        }
        let size = g.get(creep_list::size, i);
        let mut steps = lcg_rand_ranged(g, 27, 0, size as i32 - 1);
        let mut v = g.list_front(l);
        while steps > 0 && v != NIL {
            v = g.link_next(creep::list_link, v);
            steps -= 1;
        }
        g.list_remove(l, creep::list_link, v);
        g.set(creep_list::size, i, size.wrapping_sub(1));
        ct_remove(g, v);
        g.set(creep::n_neighboring_creep_tiles, v, 9u8);
        cfree_push(g, v);

        let tx = g.get_at(creep::tile_pos, v, 0) as i32;
        let ty = g.get_at(creep::tile_pos, v, 1) as i32;
        let index = (ty as u32).wrapping_mul(tile_w(g)).wrapping_add(tx as u32);
        let f = tflags(g, index);
        set_tflags(g, index, f & !tile_t::flag_creep_receding);
        set_tile_creep(g, xy(tx, ty), false);
        break;
    }
}

/// bwgame.h:19325-19331 (7 lines). C++: `bool tile_can_have_creep(xy_t<size_t> tile_pos)`
pub fn tile_can_have_creep<M: Mem>(g: &mut GameState<'_, M>, tile_pos: Xy) -> bool {
    let w = tile_w(g);
    let index = (tile_pos.y as u32).wrapping_mul(w).wrapping_add(tile_pos.x as u32);
    if tflags(g, index) & (tile_t::flag_unbuildable | tile_t::flag_partially_walkable) != 0 {
        return false;
    }
    if tile_pos.y as u32 == tile_h(g).wrapping_sub(1) {
        return true;
    }
    if tflags(g, index.wrapping_add(w)) & tile_t::flag_unbuildable != 0 {
        return false;
    }
    true
}

/// bwgame.h:19333-19352 (20 lines). C++: `rect_t<xy_t<size_t>> get_max_creep_bb(unit_type_autocast unit_type, xy pos, bool unit_is_completed)`
pub fn get_max_creep_bb<M: Mem>(g: &mut GameState<'_, M>, unit_type: UnitTypeId, pos: Xy, unit_is_completed: bool) -> Rect {
    let r: Rect;
    if unit_type_spreads_creep(g, unit_type, unit_is_completed) {
        r = rect(pos.x - 320, pos.y - 200, pos.x + 320, pos.y + 200);
    } else {
        let (pw, ph) = {
            let row = unit_row(g, unit_type);
            (row.placement_w, row.placement_h)
        };
        let fx = (pos.x / 32 - pw / 32 / 2) * 32;
        let fy = (pos.y / 32 - ph / 32 / 2) * 32;
        r = rect(fx, fy, (fx / 32 + pw / 32 - 1) * 32, (fy / 32 + ph / 32 - 1) * 32);
    }
    let (mw, mh) = (g.get0(game::map_width) as i32, g.get0(game::map_height) as i32);
    let (tw, th) = (tile_w(g) as i32, tile_h(g) as i32);
    // `r.to.x / 32u`: a negative to.x converts to a huge unsigned, reproduced by the u32 cast
    let fx = if r.from.x <= 0 { 0 } else { r.from.x / 32 };
    let fy = if r.from.y <= 0 { 0 } else { r.from.y / 32 };
    let tx = if r.to.x >= mw { tw - 1 } else { (r.to.x as u32 / 32) as i32 };
    let ty = if r.to.y >= mh { th - 1 } else { (r.to.y as u32 / 32) as i32 };
    rect(fx, fy, tx, ty)
}

/// bwgame.h:19354-19385 (32 lines). C++: `size_t count_neighboring_creep_tiles(xy_t<size_t> tile_pos)`
pub fn count_neighboring_creep_tiles<M: Mem>(g: &mut GameState<'_, M>, tile_pos: Xy) -> u32 {
    let mut r = 0u32;
    let w = tile_w(g);
    let h = tile_h(g);
    let (x, y) = (tile_pos.x as u32, tile_pos.y as u32);
    if y != 0 {
        if x != 0 && has_creep_at(g, x - 1, y - 1) {
            r += 1;
        }
        if has_creep_at(g, x, y - 1) {
            r += 1;
        }
        if x != w.wrapping_sub(1) && has_creep_at(g, x + 1, y - 1) {
            r += 1;
        }
    }
    if x != 0 && has_creep_at(g, x - 1, y) {
        r += 1;
    }
    if x != w.wrapping_sub(1) && has_creep_at(g, x + 1, y) {
        r += 1;
    }
    if y != h.wrapping_sub(1) {
        if x != 0 && has_creep_at(g, x - 1, y + 1) {
            r += 1;
        }
        if has_creep_at(g, x, y + 1) {
            r += 1;
        }
        if x != w.wrapping_sub(1) && has_creep_at(g, x + 1, y + 1) {
            r += 1;
        }
    }
    r
}

/// the `test` lambda of `set_tile_creep` for the neighbor at (x, y)
fn creep_neighbor_test<M: Mem>(g: &mut GameState<'_, M>, x: u32, y: u32) {
    let idx = y.wrapping_mul(tile_w(g)).wrapping_add(x);
    let f = tflags(g, idx);
    if f & tile_t::flag_has_creep == 0 {
        return;
    }
    if f & tile_t::flag_creep_receding == 0 {
        return;
    }
    let v = ct_find(g, x, y);
    if v == NIL {
        // C++ error("set_tile_creep: receding creep not found")
        g.fail(ErrorFlag::Invariant, 19402);
        return;
    }
    let n_neighbors = count_neighboring_creep_tiles(g, xy(x as i32, y as i32));
    let old = g.get(creep::n_neighboring_creep_tiles, v) as u32;
    if old == n_neighbors {
        return;
    }
    cl_remove(g, old, v);
    g.set(creep::n_neighboring_creep_tiles, v, n_neighbors as u8);
    cl_push(g, n_neighbors, v);
}

/// bwgame.h:19387-19442 (56 lines). C++: `void set_tile_creep(xy_t<size_t> tile_pos, bool has_creep = true)`
pub fn set_tile_creep<M: Mem>(g: &mut GameState<'_, M>, tile_pos: Xy, has_creep: bool) {
    let (x0, y0) = (tile_pos.x as u32, tile_pos.y as u32);
    let (width, height) = (tile_w(g), tile_h(g));
    let index = y0.wrapping_mul(width).wrapping_add(x0);
    let f = tflags(g, index);
    if has_creep {
        set_tflags(g, index, f | tile_t::flag_has_creep);
    } else {
        set_tflags(g, index, f & !tile_t::flag_has_creep);
    }

    // neighbors in C++ order; coordinates are size_t, so x0-1 / y0-1 wrap to huge and fail the `< size` guards
    let xm = x0.wrapping_sub(1);
    let xp = x0.wrapping_add(1);
    let ym = y0.wrapping_sub(1);
    let yp = y0.wrapping_add(1);
    if ym < height {
        if xm < width {
            creep_neighbor_test(g, xm, ym);
        }
        creep_neighbor_test(g, x0, ym);
        if xp < width {
            creep_neighbor_test(g, xp, ym);
        }
    }
    if xm < width {
        creep_neighbor_test(g, xm, y0);
    }
    if xp < width {
        creep_neighbor_test(g, xp, y0);
    }
    if yp < height {
        if xm < width {
            creep_neighbor_test(g, xm, yp);
        }
        creep_neighbor_test(g, x0, yp);
        if xp < width {
            creep_neighbor_test(g, xp, yp);
        }
    }
}

/// Candidate scan of `spread_creep` (same loop and filters as C++). `pick_n == 0`: count candidates per
/// neighbor-count bucket into `counts[n-1]`. `pick_n > 0`: return the tile index of the `pick_r`-th candidate
/// with n == pick_n (same order as C++'s `target_tiles[n-1]`), else `u32::MAX`. Replaces the 8x240 index arrays.
fn spread_scan<M: Mem>(
    g: &mut GameState<'_, M>,
    spreads_creep: bool,
    area: Rect,
    pos: Xy,
    counts: &mut [u32; 8],
    any_tiles_occupied: &mut bool,
    pick_n: u32,
    pick_r: u32,
) -> u32 {
    let w = tile_w(g);
    let mut seen = 0u32;
    let mut dy = area.from.y.wrapping_mul(32).wrapping_sub(pos.y).wrapping_add(16);
    let mut tile_y = area.from.y;
    while tile_y <= area.to.y {
        let mut dx = area.from.x.wrapping_mul(32).wrapping_sub(pos.x).wrapping_add(16);
        let mut tile_x = area.from.x;
        while tile_x <= area.to.x {
            let index = (tile_y as u32).wrapping_mul(w).wrapping_add(tile_x as u32);
            let flags = tflags(g, index);
            'cand: {
                if flags & tile_t::flag_has_creep != 0 {
                    break 'cand;
                }
                if !tile_can_have_creep(g, xy(tile_x, tile_y)) {
                    break 'cand;
                }
                if flags & tile_t::flag_occupied != 0 {
                    *any_tiles_occupied = true;
                    break 'cand;
                }
                if spreads_creep {
                    let d = dx.wrapping_mul(dx).wrapping_mul(25).wrapping_add(dy.wrapping_mul(dy).wrapping_mul(64));
                    if d > 320 * 320 * 25 {
                        break 'cand;
                    }
                }
                let n = count_neighboring_creep_tiles(g, xy(tile_x, tile_y));
                if n == 0 {
                    break 'cand;
                }
                if pick_n == 0 {
                    counts[(n as usize - 1) & 7] += 1;
                } else if n == pick_n {
                    if seen == pick_r {
                        return index;
                    }
                    seen += 1;
                }
            }
            tile_x += 1;
            dx += 32;
        }
        tile_y += 1;
        dy += 32;
    }
    u32::MAX
}

/// bwgame.h:19444-19478 (35 lines). C++: `bool spread_creep(unit_type_autocast unit_type, xy pos, bool* out_any_tiles_occupied = nullptr)`
pub fn spread_creep<M: Mem>(g: &mut GameState<'_, M>, unit_type: UnitTypeId, pos: Xy, out_any_tiles_occupied: &mut bool) -> bool {
    let spreads_creep = unit_type_spreads_creep(g, unit_type, true);
    let area = get_max_creep_bb(g, unit_type, pos, true);
    let mut counts = [0u32; 8];
    let mut any_tiles_occupied = false;
    spread_scan(g, spreads_creep, area, pos, &mut counts, &mut any_tiles_occupied, 0, 0);
    *out_any_tiles_occupied = any_tiles_occupied;
    // reverse(target_tiles): highest neighbor count first
    let mut k = 8u32;
    while k != 0 {
        let c = counts[k as usize - 1];
        k -= 1;
        if c == 0 {
            continue;
        }
        let r = (lcg_rand(g, 26) >> 4) as u32 % c;
        let mut dummy = false;
        let index = spread_scan(g, spreads_creep, area, pos, &mut counts, &mut dummy, k + 1, r);
        let w = tile_w(g);
        set_tile_creep(g, xy((index % w) as i32, (index / w) as i32), true);
        return true;
    }
    false
}

/// bwgame.h:19480-19495 (16 lines). C++: `void spread_creep_completely(unit_type_autocast unit_type, xy pos)`
pub fn spread_creep_completely<M: Mem>(g: &mut GameState<'_, M>, unit_type: UnitTypeId, pos: Xy) {
    let (pw, ph) = {
        let r = unit_row(g, unit_type);
        (r.placement_w as u32, r.placement_h as u32)
    };
    let from_x = (pos.x as u32 / 32).wrapping_sub(pw / 32 / 2);
    let from_y = (pos.y as u32 / 32).wrapping_sub(ph / 32 / 2);
    let to_x = from_x.wrapping_add(pw / 32);
    let to_y = from_y.wrapping_add(ph / 32);
    let mut y = from_y;
    while y != to_y {
        let mut x = from_x;
        while x != to_x {
            if tile_can_have_creep(g, xy(x as i32, y as i32)) {
                set_tile_creep(g, xy(x as i32, y as i32), true);
            }
            x = x.wrapping_add(1);
        }
        y = y.wrapping_add(1);
    }
    let mut dummy = false;
    while spread_creep(g, unit_type, pos, &mut dummy) {}
}

/// the `test` lambda of `get_spawn_larva_position`
fn larva_test<M: Mem>(g: &GameState<'_, M>, u: UnitId, best_score: &mut i32, best_pos: &mut Xy, index: u32, pos: Xy, neighbor_offset: Xy) -> bool {
    let val = g.get_at(building_union::hatchery_larva_spawn_side_values, u, index);
    if val >= *best_score {
        return false;
    }
    if restrict_move_target_to_valid_bounds(g, unit_types::Zerg_Larva, pos) != pos {
        return false;
    }
    if tflags(g, tile_index(g, pos)) & tile_t::flag_has_creep == 0 {
        return false;
    }
    let op = xy(pos.x + neighbor_offset.x, pos.y + neighbor_offset.y);
    if restrict_move_target_to_valid_bounds(g, unit_types::Zerg_Larva, op) != op {
        return false;
    }
    let flags = tflags(g, tile_index(g, op));
    if flags & tile_t::flag_occupied != 0 {
        return false;
    }
    if flags & (tile_t::flag_walkable | tile_t::flag_has_creep) == 0 {
        return false;
    }
    *best_score = val;
    *best_pos = pos;
    true
}

/// bwgame.h:19497-19531 (35 lines). C++: `xy get_spawn_larva_position(unit_t* u)`
pub fn get_spawn_larva_position<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> Xy {
    if !unit_is_hatchery(g, utype(g, u)) {
        g.fail(ErrorFlag::Invariant, 19498);
        return xy(-1, -1);
    }
    let mut best_score = 101;
    let mut best_pos = xy(-1, -1);
    let bb = unit_sprite_inner_bounding_box(g, u);
    let sp = sprite_pos(g, u);
    let g = &*g;
    larva_test(g, u, &mut best_score, &mut best_pos, 3, xy(sp.x, bb.to.y + 10), xy(0, 22));
    larva_test(g, u, &mut best_score, &mut best_pos, 0, xy(bb.from.x - 10, sp.y), xy(-22, 0));
    larva_test(g, u, &mut best_score, &mut best_pos, 2, xy(bb.to.x + 10, sp.y), xy(22, 0));
    larva_test(g, u, &mut best_score, &mut best_pos, 1, xy(sp.x, bb.from.y - 10), xy(0, -22));
    if best_pos != xy(-1, -1) {
        return best_pos;
    }
    let row = unit_row(g, utype(g, u));
    let w = (row.dim_left + row.dim_right + 1) / 2;
    let h = (row.dim_up + row.dim_down + 1) / 2;
    best_score = 0x10000;
    if !larva_test(g, u, &mut best_score, &mut best_pos, 3, xy(sp.x - w, bb.to.y + 10), xy(0, 22))
        && !larva_test(g, u, &mut best_score, &mut best_pos, 3, xy(sp.x + w, bb.to.y + 10), xy(0, 22))
    {
        best_score = 101;
    }
    // `a || b`: b only if a failed
    let _ = larva_test(g, u, &mut best_score, &mut best_pos, 0, xy(bb.from.x - 10, sp.y - h), xy(-22, 0))
        || larva_test(g, u, &mut best_score, &mut best_pos, 0, xy(bb.from.x - 10, sp.y + h), xy(-22, 0));
    let _ = larva_test(g, u, &mut best_score, &mut best_pos, 2, xy(bb.to.x + 10, sp.y - h), xy(22, 0))
        || larva_test(g, u, &mut best_score, &mut best_pos, 2, xy(bb.to.x + 10, sp.y + h), xy(22, 0));
    let _ = larva_test(g, u, &mut best_score, &mut best_pos, 1, xy(sp.x - w, bb.from.y - 10), xy(0, -22))
        || larva_test(g, u, &mut best_score, &mut best_pos, 1, xy(sp.x + w, bb.from.y - 10), xy(0, -22));
    best_pos
}
