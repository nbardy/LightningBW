//! Terrain/unit collision checks, repulse field, pathing collision flags.
//!
//! Wave-2 group: W2-A orders: combat, movement orders, collision. Every `pub fn` below mirrors one OpenBW function of the same name;
//! the doc comment gives its source lines. Replace `todo_port!()` with the port; keep the name and the call order.

#![allow(unused_variables, unused_mut, unused_imports, clippy::too_many_arguments, clippy::needless_return)]
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::tables::Tab;
use crate::types::*;

use crate::common::*;
use crate::consts::*;
use crate::enums::{self, tile_t, unit_t, unit_types};
use crate::flingy_movement as fm;
use crate::iscript as isc;
use crate::rng::*;
use crate::tables::ContourRow;

// ------------------------------------------------------------------------------------------------------------
// Small accessors shared with orders_combat (C++ spells `u->sprite->position`, `u->unit_type`, ...).
// ------------------------------------------------------------------------------------------------------------

/// `u->sprite->position`.
#[inline(always)]
pub(crate) fn spos<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Xy {
    let s = g.get(thingy::sprite, u);
    g.get_xy(sprite::position, s)
}
/// `u->unit_type->id`.
#[inline(always)]
pub(crate) fn utype<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitTypeId {
    g.get(unit::unit_type, u)
}
/// `unit_is(u, id)` for a unit.
#[inline(always)]
pub(crate) fn uis<M: Mem>(g: &GameState<'_, M>, u: UnitId, id: UnitTypeId) -> bool {
    g.get(unit::unit_type, u) == id
}
/// `u->flingy position` (`flingy_t::position`, not the sprite's).
#[inline(always)]
pub(crate) fn fpos<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Xy {
    g.get_xy(flingy::position, u)
}
#[inline(always)]
fn xy_add(a: Xy, b: Xy) -> Xy {
    Xy { x: a.x.wrapping_add(b.x), y: a.y.wrapping_add(b.y) }
}
#[inline(always)]
fn xy_sub(a: Xy, b: Xy) -> Xy {
    Xy { x: a.x.wrapping_sub(b.x), y: a.y.wrapping_sub(b.y) }
}
#[inline(always)]
fn cv(c: Tab<'_, ContourRow>, i: usize) -> ContourRow {
    c.at(i)
}
/// std::lower_bound over contours by `v[0]` (first c with c.v[0] >= v).
fn c_lower(c: Tab<'_, ContourRow>, v: i32) -> usize {
    let (mut lo, mut hi) = (0usize, c.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        if cv(c, mid).v[0] < v {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}
/// std::upper_bound over contours by `v[0]` (first c with c.v[0] > v).
fn c_upper(c: Tab<'_, ContourRow>, v: i32) -> usize {
    let (mut lo, mut hi) = (0usize, c.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        if v < cv(c, mid).v[0] {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    lo
}
/// `expand` lambda of check_unit_movement_terrain_collision (bwgame.h:8845). `& 3` keeps the index in range.
#[inline(always)]
fn c_expand(c: ContourRow, inner: &[i32; 4]) -> ([i32; 3], u32) {
    let v0 = c.v[0].wrapping_add(inner[(c.dir & 3) as usize]);
    let v1 = c.v[1].wrapping_add(inner[(c.flags & 3) as usize]);
    let v2 = c.v[2].wrapping_add(inner[((c.flags >> 2) & 3) as usize]);
    ([v0, v1, v2], c.flags)
}

// ---- unit finder edge arrays (x and y), as `std::lower_bound/upper_bound` over `st.unit_finder_x/y` ----
#[inline(always)]
fn f_len<M: Mem>(g: &GameState<'_, M>, y: bool) -> u32 {
    if y { g.get0(game::finder_y_len) } else { g.get0(game::finder_x_len) }
}
#[inline(always)]
fn f_val<M: Mem>(g: &GameState<'_, M>, y: bool, i: u32) -> i32 {
    if y { g.get_at(finder::y_value, 0u32, i) } else { g.get_at(finder::x_value, 0u32, i) }
}
#[inline(always)]
fn f_unit<M: Mem>(g: &GameState<'_, M>, y: bool, i: u32) -> UnitId {
    if y { g.get_at(finder::y_unit, 0u32, i) } else { g.get_at(finder::x_unit, 0u32, i) }
}
/// first index with value >= v
pub(crate) fn f_lower<M: Mem>(g: &GameState<'_, M>, y: bool, v: i32) -> u32 {
    let (mut lo, mut hi) = (0u32, f_len(g, y));
    while lo < hi {
        let mid = (lo + hi) / 2;
        if f_val(g, y, mid) < v {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}
/// first index with value > v
pub(crate) fn f_upper<M: Mem>(g: &GameState<'_, M>, y: bool, v: i32) -> u32 {
    let (mut lo, mut hi) = (0u32, f_len(g, y));
    while lo < hi {
        let mid = (lo + hi) / 2;
        if v < f_val(g, y, mid) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    lo
}

// ---- unit_finder_search (bwgame.h:15578-15683) as an explicit open/next/close protocol ----
// C++ iterates `for (unit_t* nu : find_units(area))` with RAII: the constructor claims a `unit_finder_visited`
// slot and the destructor clears it. A lane cannot unwind, so every loop is `open`, `next` until NIL, `close`
// (also on early exit). The finder arrays are frozen while a search is open (C++ errors otherwise), so the
// cursor `s.i` stays valid. `begin` of the C++ range is recomputed in `close` from `area.from.x`
// (`expand` only widens `area.to`), so `FinderSearch` needs no extra field.
// Group F: `find_units*`/`find_unit*`/`find_nearest_unit*` can use these three functions directly.

/// bwgame.h:15616-15638 `unit_finder_search::unit_finder_search`. Depth 4 exceeded: flags Invariant and returns an
/// empty search with `search_index == 4` (which `fs_close` ignores).
pub(crate) fn fs_open<M: Mem>(g: &mut GameState<'_, M>, area: Rect, expand: bool) -> FinderSearch {
    let depth = g.sc.unit_finder_search_index;
    if depth >= 4 {
        g.fail(ErrorFlag::Invariant, 15617);
        return FinderSearch { area, search_index: 4, i: 0, end: 0 };
    }
    g.sc.unit_finder_search_index = depth + 1;
    let mut a = area;
    let begin_x = area.from.x;
    let mut end_x = area.to.x;
    if expand {
        let mw = g.t.map.max_unit_width;
        let mh = g.t.map.max_unit_height;
        if end_x.wrapping_sub(begin_x).wrapping_add(1) < mw {
            end_x = begin_x.wrapping_add(mw).wrapping_sub(1);
            a.to.x = a.to.x.wrapping_add(1);
        }
        if area.to.y.wrapping_sub(area.from.y).wrapping_add(1) < mh {
            a.to.y = a.to.y.wrapping_add(1);
        }
    }
    let i = f_lower(g, false, begin_x);
    let end = f_lower(g, false, end_x);
    FinderSearch { area: a, search_index: depth, i, end }
}
/// `iterator::operator++` + `in_bounds` (bwgame.h:15584-15600), folded into a generator: returns the next unit
/// of the range that is in bounds and not yet visited by this search, or NIL at the end.
pub(crate) fn fs_next<M: Mem>(g: &mut GameState<'_, M>, s: &mut FinderSearch) -> UnitId {
    if s.search_index >= 4 {
        return NIL;
    }
    while s.i < s.end {
        let nu = f_unit(g, false, s.i);
        s.i += 1;
        let bb = g.get_rect(unit::unit_finder_bounding_box, nu);
        // in_bounds()
        if bb.from.x >= s.area.to.x || bb.from.y >= s.area.to.y || bb.to.y < s.area.from.y {
            continue;
        }
        if g.get_at(unit::unit_finder_visited, nu, s.search_index) {
            continue;
        }
        g.set_at(unit::unit_finder_visited, nu, s.search_index, true);
        return nu;
    }
    NIL
}
/// `~unit_finder_search`: clears the visited bits of the whole range and releases the slot.
pub(crate) fn fs_close<M: Mem>(g: &mut GameState<'_, M>, s: &FinderSearch) {
    if s.search_index >= 4 {
        return;
    }
    g.sc.unit_finder_search_index = g.sc.unit_finder_search_index.wrapping_sub(1);
    let mut i = f_lower(g, false, s.area.from.x);
    while i < s.end {
        let nu = f_unit(g, false, i);
        g.set_at(unit::unit_finder_visited, nu, s.search_index, false);
        i += 1;
    }
}

/// bwgame.h:1567-1585 (19 lines). C++: `bool unit_can_collide_with(const unit_t* u, const unit_t* target) const`
pub fn unit_can_collide_with<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> bool {
    if target == u {
        return false;
    }
    if (!g.get(unit::pathing_flags, target)) & 1 != 0 {
        return false;
    }
    if u_no_collide(g, target) {
        return false;
    }
    if u_status_flag(g, target, unit_t::status_flag_400000) {
        if unit_target_is_enemy(g, u, target) {
            return false;
        }
    }
    if u_gathering(g, u) && !u_grounded_building(g, target) {
        if !u_gathering(g, target) {
            return false;
        }
        if g.get(unit::order_type, u) == enums::orders::ReturnGas {
            return false;
        }
        if g.get(unit::order_type, target) != enums::orders::WaitForGas {
            return false;
        }
    }
    if uis(g, u, unit_types::Zerg_Larva) {
        if !u_grounded_building(g, target) {
            return false;
        }
    } else if uis(g, target, unit_types::Zerg_Larva) {
        return false;
    }
    true
}

/// bwgame.h:8483-8495 (13 lines). C++: `bool rectangle_can_fit_at(xy pos, int width, int height) const`
pub fn rectangle_can_fit_at<M: Mem>(g: &GameState<'_, M>, pos: Xy, width: i32, height: i32) -> bool {
    // area.from = pos - xy(width, width) / 2   (C++ int division truncates toward zero, as Rust's `/`)
    let from = Xy { x: pos.x.wrapping_sub(width / 2), y: pos.y.wrapping_sub(width / 2) };
    let area = Rect { from, to: Xy { x: from.x.wrapping_add(width), y: from.y.wrapping_add(height) } };
    if !is_in_inner_map_bounds(g, area) {
        return false;
    }
    if !is_walkable(g, pos) {
        return false;
    }
    let inner = [
        (height - 1) / 2,
        -(width - (width / 2) - 1),
        -(height - (height / 2) - 1),
        (width - 1) / 2,
    ];
    can_fit_at(g, pos, inner)
}

/// bwgame.h:8497-8506 (10 lines). C++: `bool unit_type_can_fit_at(const unit_type_t* unit_type, xy pos) const`
pub fn unit_type_can_fit_at<M: Mem>(g: &GameState<'_, M>, unit_type: UnitTypeId, pos: Xy) -> bool {
    if !is_in_map_bounds(g, unit_type, pos) {
        return false;
    }
    if !is_walkable(g, pos) {
        return false;
    }
    let r = unit_row(g, unit_type);
    // dimensions = {from: (left, up), to: (right, down)}
    let inner = [r.dim_up, -r.dim_right, -r.dim_down, r.dim_left];
    can_fit_at(g, pos, inner)
}

/// bwgame.h:8508-8540 (33 lines). C++: `bool can_fit_at(xy pos, std::array<int, 4> inner) const`
pub fn can_fit_at<M: Mem>(g: &GameState<'_, M>, pos: Xy, inner: [i32; 4]) -> bool {
    let c0 = g.t.map.contours[0];
    let mut i = c_lower(c0, pos.y);
    while i != 0 {
        i -= 1;
        let c = cv(c0, i);
        if inner[0].wrapping_add(c.v[0]) < pos.y {
            break;
        }
        if inner[1].wrapping_add(c.v[1]) <= pos.x && inner[3].wrapping_add(c.v[2]) >= pos.x {
            return false;
        }
    }
    let c1 = g.t.map.contours[1];
    let mut i = c_upper(c1, pos.x);
    while i < c1.len() {
        let c = cv(c1, i);
        if inner[1].wrapping_add(c.v[0]) > pos.x {
            break;
        }
        if inner[2].wrapping_add(c.v[1]) <= pos.y && inner[0].wrapping_add(c.v[2]) >= pos.y {
            return false;
        }
        i += 1;
    }
    let c2 = g.t.map.contours[2];
    let mut i = c_upper(c2, pos.y);
    while i < c2.len() {
        let c = cv(c2, i);
        if inner[2].wrapping_add(c.v[0]) > pos.y {
            break;
        }
        if inner[1].wrapping_add(c.v[1]) <= pos.x && inner[3].wrapping_add(c.v[2]) >= pos.x {
            return false;
        }
        i += 1;
    }
    let c3 = g.t.map.contours[3];
    let mut i = c_lower(c3, pos.x);
    while i != 0 {
        i -= 1;
        let c = cv(c3, i);
        if inner[3].wrapping_add(c.v[0]) < pos.x {
            break;
        }
        if inner[2].wrapping_add(c.v[1]) <= pos.y && inner[0].wrapping_add(c.v[2]) >= pos.y {
            return false;
        }
    }
    true
}

/// bwgame.h:8542-8546 (5 lines). C++: `bool unit_target_is_enemy(const unit_t* u, const unit_t* target) const`
pub fn unit_target_is_enemy<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> bool {
    let mut n_owner = g.get(unit::owner, target) as u32;
    if n_owner == 11 {
        let s = g.get(thingy::sprite, target);
        n_owner = g.get(sprite::owner, s) as u32;
    }
    // alliances is [u8; 12]: an owner >= 12 (corrupt state) would read the next player's row, never trap
    g.get_at(player::alliances, g.get(unit::owner, u) as u32, n_owner.min(11)) == 0
}

/// bwgame.h:8548-8562 (15 lines). C++: `unit_t* get_largest_blocking_unit(const unit_t* u, rect bounds) const`
/// SIGNATURE CHANGE: `&mut GameState` (a finder search writes `unit_finder_visited`); see docs/port_notes.md.
pub fn get_largest_blocking_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, bounds: Rect) -> UnitId {
    let mut largest_unit_area = 0i32;
    let mut largest_unit = NIL;
    let mut s = fs_open(g, bounds, true);
    loop {
        let nu = fs_next(g, &mut s);
        if nu == NIL {
            break;
        }
        if unit_can_collide_with(g, u, nu) && unit_finder_unit_in_bounds(g, nu, bounds) {
            let n_bb = unit_type_bounding_box(g, utype(g, nu));
            let p = n_bb.to.x.wrapping_sub(n_bb.from.x).wrapping_mul(n_bb.to.y.wrapping_sub(n_bb.from.y));
            if p > largest_unit_area {
                largest_unit_area = p;
                largest_unit = nu;
            }
        }
    }
    fs_close(g, &s);
    largest_unit
}

/// bwgame.h:8563-8569 (7 lines). C++: `std::pair<bool, unit_t*> is_blocked(const unit_t* u, xy pos) const`
/// SIGNATURE CHANGE: `&mut GameState` (calls get_largest_blocking_unit).
pub fn is_blocked<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, pos: Xy) -> (bool, UnitId) {
    let bounds = unit_inner_bounding_box(g, u, pos);
    if !is_in_inner_map_bounds(g, bounds) {
        return (true, NIL);
    }
    let largest_unit = get_largest_blocking_unit(g, u, bounds);
    if largest_unit == NIL {
        return (!unit_type_can_fit_at(g, utype(g, u), pos), NIL);
    }
    (true, largest_unit)
}

/// bwgame.h:8807-8979 (173 lines). C++: `bool check_unit_movement_terrain_collision(unit_t* u, xy movement)`
pub fn check_unit_movement_terrain_collision<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, movement: Xy) -> bool {
    let pos = spos(g, u);
    let new_pos = xy_add(pos, movement);
    let nb = g.get_rect(unit::terrain_no_collision_bounds, u);
    if new_pos.x >= nb.from.x && new_pos.y >= nb.from.y {
        if new_pos.x <= nb.to.x && new_pos.y <= nb.to.y {
            return false;
        }
    }
    let mut bounds = Rect {
        from: Xy { x: pos.x.wrapping_sub(128), y: pos.y.wrapping_sub(128) },
        to: Xy { x: pos.x.wrapping_add(128), y: pos.y.wrapping_add(128) },
    };
    let r = unit_row(g, utype(g, u));
    // dimensions = {from: (left, up), to: (right, down)}
    let inner = [r.dim_up, -r.dim_right, -r.dim_down, r.dim_left];

    let c0 = g.t.map.contours[0];
    let c1 = g.t.map.contours[1];
    let c2 = g.t.map.contours[2];
    let c3 = g.t.map.contours[3];

    let mut i0 = c_upper(c0, pos.y.wrapping_sub(inner[0]));
    let mut i1 = c_lower(c1, pos.x.wrapping_sub(inner[1]));
    let mut i2 = c_lower(c2, pos.y.wrapping_sub(inner[2]));
    let mut i3 = c_upper(c3, pos.x.wrapping_sub(inner[3]));

    loop {
        let mut done = true;
        if i0 != 0 {
            done = false;
            i0 -= 1;
            let (c, _) = c_expand(cv(c0, i0), &inner);
            if c[0] >= bounds.from.y {
                if c[2] >= bounds.from.x && c[1] <= bounds.to.x {
                    if pos.x < c[1] && pos.y.wrapping_sub(c[0]) < c[1].wrapping_sub(pos.x) {
                        bounds.to.x = c[1].wrapping_sub(1);
                    } else if pos.x > c[2] && pos.y.wrapping_sub(c[0]) < pos.x.wrapping_sub(c[2]) {
                        bounds.from.x = c[2].wrapping_add(1);
                    } else {
                        bounds.from.y = c[0].wrapping_add(1);
                    }
                }
            } else {
                i0 = 0;
            }
        }
        if i1 != c1.len() {
            done = false;
            let (c, _) = c_expand(cv(c1, i1), &inner);
            i1 += 1;
            if c[0] <= bounds.to.x {
                if c[2] >= bounds.from.y && c[1] <= bounds.to.y {
                    if pos.y < c[1] && c[0].wrapping_sub(pos.x) < c[1].wrapping_sub(pos.y) {
                        bounds.to.y = c[1].wrapping_sub(1);
                    } else if pos.y > c[2] && c[0].wrapping_sub(pos.x) < pos.y.wrapping_sub(c[2]) {
                        bounds.from.y = c[2].wrapping_add(1);
                    } else {
                        bounds.to.x = c[0].wrapping_sub(1);
                    }
                }
            } else {
                i1 = c1.len();
            }
        }
        if i2 != c2.len() {
            done = false;
            let (c, _) = c_expand(cv(c2, i2), &inner);
            i2 += 1;
            if c[0] <= bounds.to.y {
                if c[2] >= bounds.from.x && c[1] <= bounds.to.x {
                    if pos.x < c[1] && c[0].wrapping_sub(pos.y) < c[1].wrapping_sub(pos.x) {
                        bounds.to.x = c[1].wrapping_sub(1);
                    } else if pos.x > c[2] && c[0].wrapping_sub(pos.y) < pos.x.wrapping_sub(c[2]) {
                        bounds.from.x = c[2].wrapping_add(1);
                    } else {
                        bounds.to.y = c[0].wrapping_sub(1);
                    }
                }
            } else {
                i2 = c2.len();
            }
        }
        if i3 != 0 {
            done = false;
            i3 -= 1;
            let (c, _) = c_expand(cv(c3, i3), &inner);
            if c[0] >= bounds.from.x {
                if c[2] >= bounds.from.y && c[1] <= bounds.to.y {
                    if pos.y < c[1] && pos.x.wrapping_sub(c[0]) < c[1].wrapping_sub(pos.y) {
                        bounds.to.y = c[1].wrapping_sub(1);
                    } else if pos.y > c[2] && pos.x.wrapping_sub(c[0]) < pos.y.wrapping_sub(c[2]) {
                        bounds.from.y = c[2].wrapping_add(1);
                    } else {
                        bounds.from.x = c[0].wrapping_add(1);
                    }
                }
            } else {
                i3 = 0;
            }
        }
        if done {
            break;
        }
    }

    g.set_rect(unit::terrain_no_collision_bounds, u, bounds);
    if new_pos.x >= bounds.from.x && new_pos.y >= bounds.from.y {
        if new_pos.x <= bounds.to.x && new_pos.y <= bounds.to.y {
            return false;
        }
    }

    let mut min_pos = pos;
    let mut max_pos = new_pos;
    if max_pos.x < min_pos.x {
        core::mem::swap(&mut min_pos.x, &mut max_pos.x);
    }
    if max_pos.y < min_pos.y {
        core::mem::swap(&mut min_pos.y, &mut max_pos.y);
    }

    if new_pos.y < pos.y {
        let mut i = c_upper(c0, pos.y.wrapping_sub(inner[0]));
        while i != 0 {
            i -= 1;
            let (c, fl) = c_expand(cv(c0, i), &inner);
            if c[0] < new_pos.y {
                break;
            }
            if c[1] <= max_pos.x && c[2] >= min_pos.x {
                if (!fl) & 0x30 != 0 {
                    return true;
                }
                if c[1] <= min_pos.x {
                    return true;
                }
                if c[2] >= max_pos.x {
                    return true;
                }
            }
        }
    }
    if new_pos.x > pos.x {
        let mut i = c_lower(c1, pos.x.wrapping_sub(inner[1]));
        while i < c1.len() {
            let (c, fl) = c_expand(cv(c1, i), &inner);
            if c[0] > new_pos.x {
                break;
            }
            if c[1] <= max_pos.y && c[2] >= min_pos.y {
                if (!fl) & 0x30 != 0 {
                    return true;
                }
                if c[1] <= min_pos.y {
                    return true;
                }
                if c[2] >= max_pos.y {
                    return true;
                }
            }
            i += 1;
        }
    }
    if new_pos.y > pos.y {
        let mut i = c_lower(c2, pos.y.wrapping_sub(inner[2]));
        while i < c2.len() {
            let (c, fl) = c_expand(cv(c2, i), &inner);
            if c[0] > new_pos.y {
                break;
            }
            if c[1] <= max_pos.x && c[2] >= min_pos.x {
                if (!fl) & 0x30 != 0 {
                    return true;
                }
                if c[1] <= min_pos.x {
                    return true;
                }
                if c[2] >= max_pos.x {
                    return true;
                }
            }
            i += 1;
        }
    }
    if new_pos.x < pos.x {
        let mut i = c_upper(c3, pos.x.wrapping_sub(inner[3]));
        while i != 0 {
            i -= 1;
            let (c, fl) = c_expand(cv(c3, i), &inner);
            if c[0] < new_pos.x {
                break;
            }
            if c[1] <= max_pos.y && c[2] >= min_pos.y {
                if (!fl) & 0x30 != 0 {
                    return true;
                }
                if c[1] <= min_pos.y {
                    return true;
                }
                if c[2] >= max_pos.y {
                    return true;
                }
            }
        }
    }
    false
}

/// bwgame.h:8981-8987 (7 lines). C++: `bool check_unit_movement_terrain_collision(unit_t* u, const execute_movement_struct& ems)`
pub fn check_unit_movement_terrain_collision_2<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    #[cfg(feature = "profile")]
    let _pg = crate::prof::Sub::new(crate::prof::Subs::TerrColl);
    if u_ground_unit(g, u) {
        let m = xy_sub(ems.position, spos(g, u));
        check_unit_movement_terrain_collision(g, u, m)
    } else {
        let bb = unit_bounding_box(g, u, ems.position);
        !is_in_map_bounds_2(g, bb)
    }
}

/// bwgame.h:8989-9049 (61 lines). C++: `unit_t* check_unit_movement_unit_collision(unit_t* u, const execute_movement_struct& ems)`
pub fn check_unit_movement_unit_collision<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> UnitId {
    #[cfg(feature = "profile")]
    let _pg = crate::prof::Sub::new(crate::prof::Subs::UnitColl);
    if us_hidden(g, u) {
        return NIL;
    }
    let movement = xy_sub(ems.position, spos(g, u));
    let ubb = g.get_rect(unit::unit_finder_bounding_box, u);
    let new_bb = Rect { from: xy_add(ubb.from, movement), to: xy_add(ubb.to, movement) };

    if movement.x < 0 {
        // upper_bound(x, bb.from.x), walk backwards
        let mut i = f_upper(g, false, ubb.from.x);
        while i != 0 {
            i -= 1;
            if f_val(g, false, i) < new_bb.from.x {
                break;
            }
            let nu = f_unit(g, false, i);
            let nbb = g.get_rect(unit::unit_finder_bounding_box, nu);
            if nbb.from.y <= new_bb.to.y && nbb.to.y >= new_bb.from.y {
                if unit_can_collide_with(g, u, nu) && u_ground_unit(g, nu) {
                    return nu;
                }
            }
        }
    } else if movement.x > 0 {
        let n = f_len(g, false);
        let mut i = f_lower(g, false, ubb.to.x);
        while i < n {
            if f_val(g, false, i) > new_bb.to.x {
                break;
            }
            let nu = f_unit(g, false, i);
            let nbb = g.get_rect(unit::unit_finder_bounding_box, nu);
            if nbb.from.y <= new_bb.to.y && nbb.to.y >= new_bb.from.y {
                if unit_can_collide_with(g, u, nu) && u_ground_unit(g, nu) {
                    return nu;
                }
            }
            i += 1;
        }
    }
    if movement.y < 0 {
        let mut i = f_upper(g, true, ubb.from.y);
        while i != 0 {
            i -= 1;
            if f_val(g, true, i) < new_bb.from.y {
                break;
            }
            let nu = f_unit(g, true, i);
            let nbb = g.get_rect(unit::unit_finder_bounding_box, nu);
            if nbb.from.x <= new_bb.to.x && nbb.to.x >= new_bb.from.x {
                if unit_can_collide_with(g, u, nu) && u_ground_unit(g, nu) {
                    return nu;
                }
            }
        }
    } else if movement.y > 0 {
        let n = f_len(g, true);
        let mut i = f_lower(g, true, ubb.to.y);
        while i < n {
            if f_val(g, true, i) > new_bb.to.y {
                break;
            }
            let nu = f_unit(g, true, i);
            let nbb = g.get_rect(unit::unit_finder_bounding_box, nu);
            if nbb.from.x <= new_bb.to.x && nbb.to.x >= new_bb.from.x {
                if unit_can_collide_with(g, u, nu) && u_ground_unit(g, nu) {
                    return nu;
                }
            }
            i += 1;
        }
    }
    NIL
}

/// bwgame.h:9051-9057 (7 lines). C++: `unit_t* check_ground_unit_movement_unit_collision(unit_t* u, const execute_movement_struct& ems)`
pub fn check_ground_unit_movement_unit_collision<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> UnitId {
    if u_ground_unit(g, u) {
        check_unit_movement_unit_collision(g, u, ems)
    } else {
        NIL
    }
}

/// bwgame.h:9059-9082 (24 lines). C++: `void update_repulse_direction(unit_t* u)`
pub fn update_repulse_direction<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    // direction_t is an int8 with wrapping +/-; `Dir` holds the raw byte, signed tests go through `as i8`.
    let mut repulse_dir: Dir = g.get(unit::repulse_direction, u);
    if !unit_is_at_move_target(g, u) {
        let mt = g.get_xy(flingy::move_target_pos, u);
        let target_dir = xy_direction_2(g, xy_sub(mt, fpos(g, u)));
        // direction_index(d) is the raw byte (0..255)
        let index = repulse_dir.wrapping_sub(target_dir) as u32;
        // direction_from_index(index % 32 + (index < 128 ? 32 : -64)): size_t sum, truncated to int, then
        // from_raw wraps to int8; so only the low byte of the sum matters.
        let v = (index % 32) as i32 + if index < 128 { 32 } else { -64 };
        repulse_dir = target_dir.wrapping_add(v as u8);
    }
    let bb = unit_sprite_bounding_box(g, u);
    let map_w = g.get0(game::map_width);
    let map_h = g.get0(game::map_height);
    let mut flags = g.get(unit::repulse_flags, u);
    if bb.from.x < 32 {
        if (repulse_dir as i8) < 0 {
            repulse_dir = repulse_dir.wrapping_neg();
        }
        flags &= 0xf;
    } else if (bb.to.x as u32) > map_w.wrapping_sub(32) {
        if (repulse_dir as i8) > 0 {
            repulse_dir = repulse_dir.wrapping_neg();
        }
        flags &= 0xf;
    }
    if bb.from.y < 32 {
        if (repulse_dir.wrapping_add(64) as i8) >= 0 {
            repulse_dir = repulse_dir.wrapping_neg().wrapping_sub(128);
        }
        flags &= 0xf;
    } else if (bb.to.y as u32) > map_h.wrapping_sub(32) {
        if (repulse_dir.wrapping_add(64) as i8) < 0 {
            repulse_dir = repulse_dir.wrapping_neg().wrapping_sub(128);
        }
        flags &= 0xf;
    }
    g.set(unit::repulse_flags, u, flags);
    g.set(unit::repulse_direction, u, repulse_dir);
}

/// bwgame.h:9084-9119 (36 lines). C++: `bool apply_repulse_field(unit_t* u, execute_movement_struct& ems)`
pub fn apply_repulse_field<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    #[cfg(feature = "profile")]
    let _pg = crate::prof::Sub::new(crate::prof::Subs::Repulse);
    if !u_can_move(g, u) {
        return false;
    }
    if ut_building(g, utype(g, u)) {
        return false;
    }
    if uis(g, u, unit_types::Protoss_Interceptor) {
        return false;
    }
    if u_order_not_interruptible(g, u) {
        return false;
    }
    if u_iscript_nobrk(g, u) {
        return false;
    }
    let ri = g.get(unit::repulse_index, u);
    if ri >= REPULSE_MAX {
        g.fail(ErrorFlag::Invariant, 9097);
        return false;
    }
    let strength = g.get_at(map::repulse_field, 0u32, ri) as i32;
    let mut flags = g.get(unit::repulse_flags, u);
    if strength <= 1 {
        flags &= !7;
        g.set(unit::repulse_flags, u, flags);
        return false;
    }
    if flags & 7 != 0 {
        flags = flags.wrapping_sub(1);
        g.set(unit::repulse_flags, u, flags);
    } else {
        flags |= 7;
        g.set(unit::repulse_flags, u, flags);
        update_repulse_direction(g, u);
    }
    let d = direction_xy_3(g, g.get(unit::repulse_direction, u));
    // xy_fp8 / 2: raw int division (truncating)
    let mut repulse = Xy { x: d.x / 2, y: d.y / 2 };
    if unit_is_at_move_target(g, u) {
        let m = (strength / 4).wrapping_add(1);
        repulse.x = repulse.x.wrapping_mul(m);
        repulse.y = repulse.y.wrapping_mul(m);
        repulse.x /= 2;
        repulse.y /= 2;
    }
    // `& 15`: repulse_flags is <= 0xff by construction (increment_repulse_field), the mask only guards the table
    let index = ((g.get(unit::repulse_flags, u) >> 4) & 15) as usize;
    let adjust = Xy { x: REPULSE_ADJUST_TABLE[index * 2], y: REPULSE_ADJUST_TABLE[index * 2 + 1] };
    if repulse.x > adjust.x.wrapping_mul(4) {
        repulse.x = repulse.x.wrapping_sub(adjust.x);
    } else if repulse.x > 0 {
        repulse.x = repulse.x.wrapping_add(adjust.x);
    } else if repulse.x < adjust.x.wrapping_mul(4).wrapping_neg() {
        repulse.x = repulse.x.wrapping_add(adjust.x);
    } else if repulse.x < 0 {
        repulse.x = repulse.x.wrapping_sub(adjust.x);
    }
    if repulse.y > adjust.y.wrapping_mul(4) {
        repulse.y = repulse.y.wrapping_sub(adjust.y);
    } else if repulse.y > 0 {
        repulse.y = repulse.y.wrapping_add(adjust.y);
    } else if repulse.y < adjust.y.wrapping_mul(4).wrapping_neg() {
        repulse.y = repulse.y.wrapping_add(adjust.y);
    } else if repulse.y < 0 {
        repulse.y = repulse.y.wrapping_sub(adjust.y);
    }
    ems.exact_position = xy_add(ems.exact_position, repulse);
    ems.position = to_xy(g, ems.exact_position);
    true
}

/// bwgame.h:10933-10939 (7 lines). C++: `void set_unit_immovable(unit_t* u)`
pub fn set_unit_immovable<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    fm::set_next_speed(g, u, 0);
    stop_unit(g, u);
    let p = spos(g, u);
    fm::set_unit_move_target(g, u, p);
    u_set_status_flag(g, u, unit_t::status_flag_immovable);
    let f = g.get(unit::user_action_flags, u);
    g.set(unit::user_action_flags, u, f & !2);
}

/// bwgame.h:10941-10948 (8 lines). C++: `void update_unit_pathing_collision(unit_t* u)`
pub fn update_unit_pathing_collision<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let mf = g.get(flingy::movement_flags, u);
    if (!mf) & 2 != 0 {
        return;
    }
    if g.get(unit::pathing_collision_counter, u) <= 2 {
        return;
    }
    if u_order_not_interruptible(g, u) {
        return;
    }
    if u_iscript_nobrk(g, u) {
        return;
    }
    g.set(flingy::movement_flags, u, mf & !2);
    let s = g.get(thingy::sprite, u);
    isc::sprite_run_anim(g, s, enums::iscript_anims::WalkingToIdle);
}

/// bwgame.h:10951-10965 (15 lines). C++: `int cardinal_direction_from_to(const unit_t* from_u, const unit_t* to_u) const`
pub fn cardinal_direction_from_to<M: Mem>(g: &GameState<'_, M>, from_u: UnitId, to_u: UnitId) -> i32 {
    let a_bb = unit_sprite_inner_bounding_box(g, to_u);
    let b_bb = unit_sprite_inner_bounding_box(g, from_u);
    if a_bb.to.x < b_bb.from.x {
        return 3;
    }
    if a_bb.from.x > b_bb.to.x {
        return 1;
    }
    if a_bb.to.y < b_bb.from.y {
        return 0;
    }
    if a_bb.from.y > b_bb.to.y {
        return 2;
    }
    let up_distance = a_bb.to.y.wrapping_sub(b_bb.from.y).wrapping_abs();
    let right_distance = a_bb.from.x.wrapping_sub(b_bb.to.x).wrapping_abs();
    let down_distance = a_bb.from.y.wrapping_sub(b_bb.to.y).wrapping_abs();
    let left_distance = a_bb.to.x.wrapping_sub(b_bb.from.x).wrapping_abs();
    let distances = [right_distance, left_distance, down_distance, up_distance];
    let r = [1, 3, 2, 0];
    // get_best_score: first minimum (strict `<` keeps the earliest on ties)
    let mut best = 0usize;
    let mut k = 1usize;
    while k < 4 {
        if distances[k] < distances[best] {
            best = k;
        }
        k += 1;
    }
    r[best]
}

/// bwgame.h:10967-11022 (56 lines). C++: `bool collision_get_slide_free_direction(const unit_t* u, const unit_t* collision_unit, direction_t& slide_free_direction) const`
/// SIGNATURE CHANGE: `&mut GameState` (calls is_blocked).
pub fn collision_get_slide_free_direction<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, collision_unit: UnitId, slide_free_direction: &mut Dir) -> bool {
    // raw direction bytes: -1 = 0xff, -64 = 0xc0, -128 = 0x80, 64 = 0x40
    *slide_free_direction = 0xff;
    if us_hidden(g, collision_unit) {
        return false;
    }
    let nmw = g.get_xy(flingy::next_movement_waypoint, u);
    let target_dir = xy_direction_2(g, xy_sub(nmw, spos(g, u)));
    let target_dir_quadrant = (target_dir as u32) / 64;
    let cvd: Dir = g.get(flingy::current_velocity_direction, u);
    // fp8::extend(int8 difference).abs(): the int8 value as an integer (raw), |-128| = 128
    let dir_err = (target_dir.wrapping_sub(cvd) as i8 as i32).abs();
    if dir_err >= 80 {
        return false;
    }
    let r = unit_row(g, utype(g, u));
    let (dl, du, dr, dd) = (r.dim_left, r.dim_up, r.dim_right, r.dim_down);
    let cbb = g.get_rect(unit::unit_finder_bounding_box, collision_unit);
    let left_x = cbb.from.x.wrapping_sub(dr).wrapping_sub(1);
    let right_x = cbb.to.x.wrapping_add(dl).wrapping_add(1);
    let up_y = cbb.from.y.wrapping_sub(dd).wrapping_sub(1);
    let down_y = cbb.to.y.wrapping_add(du).wrapping_add(1);
    let mut target_pos = Xy { x: 0, y: 0 };
    match cardinal_direction_from_to(g, u, collision_unit) {
        0 => {
            target_pos.y = down_y;
            if target_dir_quadrant == 3 {
                *slide_free_direction = 0xc0;
            } else if target_dir_quadrant == 0 {
                *slide_free_direction = 0x40;
            }
        }
        1 => {
            target_pos.x = left_x;
            if target_dir_quadrant == 0 {
                *slide_free_direction = 0;
            } else if target_dir_quadrant == 1 {
                *slide_free_direction = 0x80;
            }
        }
        2 => {
            target_pos.y = up_y;
            if target_dir_quadrant == 1 {
                *slide_free_direction = 0x40;
            } else if target_dir_quadrant == 2 {
                *slide_free_direction = 0xc0;
            }
        }
        3 => {
            target_pos.x = right_x;
            if target_dir_quadrant == 2 {
                *slide_free_direction = 0x80;
            } else if target_dir_quadrant == 3 {
                *slide_free_direction = 0;
            }
        }
        _ => {}
    }
    let mut i = 0;
    while i != 2 {
        if *slide_free_direction == 0 {
            target_pos.y = up_y;
            if !is_blocked(g, u, target_pos).0 {
                return true;
            }
            *slide_free_direction = 0x80;
        } else if *slide_free_direction == 0x80 {
            target_pos.y = down_y;
            if !is_blocked(g, u, target_pos).0 {
                return true;
            }
            *slide_free_direction = 0;
        } else if *slide_free_direction == 0x40 {
            target_pos.x = right_x;
            if !is_blocked(g, u, target_pos).0 {
                return true;
            }
            *slide_free_direction = 0xc0;
        } else if *slide_free_direction == 0xc0 {
            target_pos.x = left_x;
            if !is_blocked(g, u, target_pos).0 {
                return true;
            }
            *slide_free_direction = 0x40;
        }
        i += 1;
    }
    false
}

/// bwgame.h:15843-15847 (5 lines). C++: `void set_unit_tiles_occupied(unit_type_autocast ut, xy position)`
pub fn set_unit_tiles_occupied<M: Mem>(g: &mut GameState<'_, M>, ut: UnitTypeId, position: Xy) {
    let r = unit_row(g, ut);
    // `int / 32u`: the int converts to unsigned first (matters only for negatives)
    let size = Xy { x: ((r.placement_w as u32) / 32) as i32, y: ((r.placement_h as u32) / 32) as i32 };
    let pos = Xy { x: ((position.x as u32) / 32) as i32, y: ((position.y as u32) / 32) as i32 };
    tiles_flags_or(
        g,
        pos.x.wrapping_sub(size.x / 2) as u32,
        pos.y.wrapping_sub(size.y / 2) as u32,
        size.x as u32,
        size.y as u32,
        tile_t::flag_occupied as i32,
    );
}

/// bwgame.h:15849-15853 (5 lines). C++: `void set_unit_tiles_unoccupied(unit_type_autocast ut, xy position)`
pub fn set_unit_tiles_unoccupied<M: Mem>(g: &mut GameState<'_, M>, ut: UnitTypeId, position: Xy) {
    let r = unit_row(g, ut);
    let size = Xy { x: ((r.placement_w as u32) / 32) as i32, y: ((r.placement_h as u32) / 32) as i32 };
    let pos = Xy { x: ((position.x as u32) / 32) as i32, y: ((position.y as u32) / 32) as i32 };
    tiles_flags_and(
        g,
        pos.x.wrapping_sub(size.x / 2) as u32,
        pos.y.wrapping_sub(size.y / 2) as u32,
        size.x as u32,
        size.y as u32,
        !(tile_t::flag_occupied as i32),
    );
}

/// bwgame.h:16966-16972 (7 lines). C++: `bool is_intersecting(rect a, rect b) const`
pub fn is_intersecting<M: Mem>(g: &GameState<'_, M>, a: Rect, b: Rect) -> bool {
    if b.from.x > a.to.x {
        return false;
    }
    if b.from.y > a.to.y {
        return false;
    }
    if a.from.x > b.to.x {
        return false;
    }
    if a.from.y > b.to.y {
        return false;
    }
    true
}

/// bwgame.h:16974-16976 (3 lines). C++: `bool unit_finder_units_intersecting(unit_t* a, unit_t* b) const`
pub fn unit_finder_units_intersecting<M: Mem>(g: &GameState<'_, M>, a: UnitId, b: UnitId) -> bool {
    is_intersecting(g, g.get_rect(unit::unit_finder_bounding_box, a), g.get_rect(unit::unit_finder_bounding_box, b))
}

/// bwgame.h:16978-16980 (3 lines). C++: `bool unit_finder_unit_in_bounds(unit_t* u, rect bounds) const`
pub fn unit_finder_unit_in_bounds<M: Mem>(g: &GameState<'_, M>, u: UnitId, bounds: Rect) -> bool {
    is_intersecting(g, g.get_rect(unit::unit_finder_bounding_box, u), bounds)
}

/// bwgame.h:16982-16993 (12 lines). C++: `void check_unit_collision(unit_t* u)`
pub fn check_unit_collision<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let area = unit_sprite_inner_bounding_box(g, u);
    let mut s = fs_open(g, area, true);
    loop {
        let nu = fs_next(g, &mut s);
        if nu == NIL {
            break;
        }
        if u_grounded_building(g, nu) {
            u_set_status_flag(g, u, unit_t::status_flag_collision);
        } else if !u_flying(g, nu) && (!u_gathering(g, nu) || u_grounded_building(g, u)) {
            if unit_finder_units_intersecting(g, u, nu) {
                u_set_status_flag(g, nu, unit_t::status_flag_collision);
            }
        }
    }
    fs_close(g, &s);
}

/// bwgame.h:16995-17001 (7 lines). C++: `size_t repulse_index(xy pos)`
pub fn repulse_index<M: Mem>(g: &mut GameState<'_, M>, pos: Xy) -> u32 {
    // size_t of a negative int is huge in C++ (and `.at()` then throws); u32 keeps the same "out of range" outcome
    let ux = (pos.x as u32) / 48;
    let uy = (pos.y as u32) / 48;
    uy.wrapping_mul(g.get0(game::repulse_field_width)).wrapping_add(ux)
}

/// bwgame.h:17003-17018 (16 lines). C++: `void increment_repulse_field(unit_t* u)`
pub fn increment_repulse_field<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !u_can_move(g, u) {
        return;
    }
    if ut_building(g, utype(g, u)) {
        return;
    }
    if uis(g, u, unit_types::Protoss_Interceptor) {
        return;
    }
    if g.get(unit::repulse_flags, u) & 0xf0 == 0 {
        let mut v = lcg_rand(g, 37) as u32;
        g.set(unit::repulse_direction, u, (v & 0xff) as u8);
        v = (v >> 8) & 0xf0;
        if v == 0 {
            v = 0xf0;
        }
        g.set(unit::repulse_flags, u, v as i32);
    }
    let f = g.get(unit::repulse_flags, u);
    g.set(unit::repulse_flags, u, f & !7);
    let p = spos(g, u);
    let ri = repulse_index(g, p);
    g.set(unit::repulse_index, u, ri);
    if ri >= REPULSE_MAX {
        // C++ `.at()` throws
        g.fail(ErrorFlag::Invariant, 17013);
        return;
    }
    let v = g.get_at(map::repulse_field, 0u32, ri);
    if v < 0xff {
        g.set_at(map::repulse_field, 0u32, ri, v + 1);
    }
}

/// bwgame.h:17020-17026 (7 lines). C++: `void decrement_repulse_field(unit_t* u)`
pub fn decrement_repulse_field<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if !u_can_move(g, u) {
        return;
    }
    if ut_building(g, utype(g, u)) {
        return;
    }
    if uis(g, u, unit_types::Protoss_Interceptor) {
        return;
    }
    let ri = g.get(unit::repulse_index, u);
    if ri >= REPULSE_MAX {
        g.fail(ErrorFlag::Invariant, 17023);
        return;
    }
    let v = g.get_at(map::repulse_field, 0u32, ri);
    if v > 0 {
        g.set_at(map::repulse_field, 0u32, ri, v - 1);
    }
}
