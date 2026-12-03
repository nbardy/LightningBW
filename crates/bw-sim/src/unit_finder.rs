//! Sorted edge arrays and region queries (bwgame.h:15486).
//!
//! Wave-2 group F. `st.unit_finder_x/y` are two arrays of (unit, value) edges sorted by value; every non-turret unit
//! owns two edges per axis (bounding box `from`/`to`). The arrays are ported exactly, including the tie order that
//! `lower_bound` insertion produces, because the x-scan order decides which unit a predicate search finds first.
//!
//! Searches are READ-ONLY here (`&GameState`): `find_units` returns a `FinderSearch` cursor and `finder_next` yields
//! units in C++ iterator order. The C++ iterator marks `unit_finder_visited[depth]` so a unit whose two x edges both
//! fall in the range is yielded once, at its first in-range edge. That is reproduced without state by `edge_seen`
//! (the unit's other edge lies earlier in the range), so searches nest to any depth and need no close step. Group A's
//! `collision_repulse::fs_open/fs_next/fs_close` is the flag-based variant of the same iteration order.
//! Usage: `let mut s = find_units(g, area); loop { let u = finder_next(g, &mut s); if u == NIL { break } ... }`.

#![allow(unused_variables, unused_mut, unused_imports, clippy::too_many_arguments, clippy::needless_return)]
use crate::common::*;
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::types::*;

/// One axis of the finder: its edge arrays and length word.
#[derive(Clone, Copy)]
struct Axis {
    unit: Fld<u16>,
    value: Fld<i32>,
    len: Fld<u32>,
}
const AX: Axis = Axis { unit: finder::x_unit, value: finder::x_value, len: game::finder_x_len };
const AY: Axis = Axis { unit: finder::y_unit, value: finder::y_value, len: game::finder_y_len };

#[inline(always)]
fn a_len<M: Mem>(g: &GameState<'_, M>, a: Axis) -> u32 {
    g.get0(a.len)
}
#[inline(always)]
fn a_unit<M: Mem>(g: &GameState<'_, M>, a: Axis, i: u32) -> UnitId {
    g.get_at(a.unit, 0u32, i)
}
#[inline(always)]
fn a_val<M: Mem>(g: &GameState<'_, M>, a: Axis, i: u32) -> i32 {
    g.get_at(a.value, 0u32, i)
}
#[inline(always)]
fn a_set<M: Mem>(g: &mut GameState<'_, M>, a: Axis, i: u32, u: UnitId, v: i32) {
    g.set_at(a.unit, 0u32, i, u);
    g.set_at(a.value, 0u32, i, v);
}
/// `std::lower_bound` by value: first index with value >= v.
fn lower_bound<M: Mem>(g: &GameState<'_, M>, a: Axis, v: i32) -> u32 {
    let (mut lo, mut hi) = (0u32, a_len(g, a));
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if a_val(g, a, mid) < v {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}
/// `lower_bound(value)` then `while (i->u != u) ++i`. Returns the array length if `u` has no such edge (C++ would
/// read past the end); callers treat that as an invariant violation.
fn find_edge<M: Mem>(g: &GameState<'_, M>, a: Axis, u: UnitId, v: i32) -> u32 {
    let len = a_len(g, a);
    let mut i = lower_bound(g, a, v);
    while i < len && a_unit(g, a, i) != u {
        i += 1;
    }
    i
}
/// `vec.insert(lower_bound(v), {u, v})`
fn edge_insert<M: Mem>(g: &mut GameState<'_, M>, a: Axis, u: UnitId, v: i32) {
    let len = a_len(g, a);
    if len >= FINDER_CAP {
        g.fail(ErrorFlag::CapExceeded, CapKind::FinderEntry as u32);
        return;
    }
    let at = lower_bound(g, a, v);
    let mut j = len;
    while j > at {
        let (pu, pv) = (a_unit(g, a, j - 1), a_val(g, a, j - 1));
        a_set(g, a, j, pu, pv);
        j -= 1;
    }
    a_set(g, a, at, u, v);
    g.set0(a.len, len + 1);
}
/// `vec.erase(i)`
fn edge_erase<M: Mem>(g: &mut GameState<'_, M>, a: Axis, i: u32) {
    let len = a_len(g, a);
    let mut j = i;
    while j + 1 < len {
        let (nu, nv) = (a_unit(g, a, j + 1), a_val(g, a, j + 1));
        a_set(g, a, j, nu, nv);
        j += 1;
    }
    g.set0(a.len, len - 1);
}
/// `remove` lambda of unit_finder_remove.
fn edge_remove<M: Mem>(g: &mut GameState<'_, M>, a: Axis, u: UnitId, v: i32) {
    let i = find_edge(g, a, u, v);
    if i >= a_len(g, a) {
        g.fail(ErrorFlag::Invariant, 15506);
        return;
    }
    edge_erase(g, a, i);
}
/// `find_edge(a, u, v)` with a position hint (`skip`). `other` is the value of `u`'s other edge on this axis. When
/// `other != v`, `(u, v)` is the only entry of `u` with value `v`, and `find_edge` returns exactly it: every entry in
/// `[lower_bound(v), k]` has value `v`, so `u`'s other edge cannot precede it there. A hint is used only after checking
/// `(unit, value) == (u, v)` at that index, so a stale hint just falls back to the search.
#[inline(always)]
fn find_edge_hinted<M: Mem>(g: &GameState<'_, M>, a: Axis, u: UnitId, v: i32, other: i32, hint: u32) -> u32 {
    #[cfg(feature = "skip")]
    if other != v {
        let len = a_len(g, a);
        let mut d = 0usize;
        while d < 5 {
            let h = hint.wrapping_add([0u32, 1, u32::MAX, 2, u32::MAX - 1][d]);
            if h < len && a_unit(g, a, h) == u && a_val(g, a, h) == v {
                return h;
            }
            d += 1;
        }
    }
    find_edge(g, a, u, v)
}
/// `reinsert` lambda of unit_finder_reinsert(u, bb): moves u's edge from `old` to `new` by rotating the entries in
/// between (so entries with equal values keep their relative order exactly as in C++). Returns the edge's new index
/// (`hint` when nothing moved); `other`/`hint` only speed up the search (`find_edge_hinted`).
fn edge_reinsert<M: Mem>(g: &mut GameState<'_, M>, a: Axis, u: UnitId, old: i32, new: i32, other: i32, hint: u32) -> u32 {
    if old == new {
        return hint;
    }
    let len = a_len(g, a);
    let mut i = find_edge_hinted(g, a, u, old, other, hint);
    if i >= len {
        g.fail(ErrorFlag::Invariant, 15551);
        return hint;
    }
    if new > old {
        let mut ni = i + 1;
        while ni < len && a_val(g, a, ni) < new {
            let (nu, nv) = (a_unit(g, a, ni), a_val(g, a, ni));
            a_set(g, a, i, nu, nv);
            i += 1;
            ni += 1;
        }
        a_set(g, a, i, u, new);
    } else {
        while i != 0 {
            let ni = i;
            i -= 1;
            if a_val(g, a, i) <= new {
                i += 1;
                break;
            }
            let (pu, pv) = (a_unit(g, a, i), a_val(g, a, i));
            a_set(g, a, ni, pu, pv);
        }
        a_set(g, a, i, u, new);
    }
    i
}

/// bwgame.h:15486-15491 (6 lines). C++: `void unit_finder_insert(unit_t* u)`
pub fn unit_finder_insert<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    // bwgame.h:15487
    let ut = g.get(unit::unit_type, u);
    if ut_turret(g, ut) {
        return;
    }
    let bb = unit_sprite_inner_bounding_box(g, u);
    unit_finder_insert_2(g, u, bb);
}

/// bwgame.h:15493-15497 (5 lines). C++: `void unit_finder_reinsert(unit_t* u)`
pub fn unit_finder_reinsert<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    #[cfg(feature = "profile")]
    let _pg = crate::prof::Sub::new(crate::prof::Subs::FinderReinsert);
    // bwgame.h:15494: to.x == -1 marks "not in the finder"
    if g.get_at(unit::unit_finder_bounding_box, u, 2) == -1 {
        return;
    }
    let bb = unit_sprite_inner_bounding_box(g, u);
    unit_finder_reinsert_2(g, u, bb);
}

/// bwgame.h:15499-15515 (17 lines). C++: `void unit_finder_remove(unit_t* u)`
pub fn unit_finder_remove<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let bb = g.get_rect(unit::unit_finder_bounding_box, u);
    if bb.to.x == -1 {
        return;
    }
    // C++ also errors if a search is open; searches are read-only here so the check has no equivalent.
    // order of the four removals is the C++ order: x.from, x.to, y.from, y.to
    edge_remove(g, AX, u, bb.from.x);
    edge_remove(g, AX, u, bb.to.x);
    edge_remove(g, AY, u, bb.from.y);
    edge_remove(g, AY, u, bb.to.y);
    g.set_rect(unit::unit_finder_bounding_box, u, rect(-1, -1, -1, -1));
}

/// bwgame.h:15517-15531 (15 lines). C++: `void unit_finder_insert(unit_t* u, rect bb)`
pub fn unit_finder_insert_2<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, bb: Rect) {
    // `from` first, then `to` (the second lower_bound sees the first insertion: equal values put `to` before `from`)
    edge_insert(g, AX, u, bb.from.x);
    edge_insert(g, AX, u, bb.to.x);
    edge_insert(g, AY, u, bb.from.y);
    edge_insert(g, AY, u, bb.to.y);
    g.set_rect(unit::unit_finder_bounding_box, u, bb);
}

/// bwgame.h:15532-15577 (46 lines). C++: `void unit_finder_reinsert(unit_t* u, rect bb)`
pub fn unit_finder_reinsert_2<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, bb: Rect) {
    let old = g.get_rect(unit::unit_finder_bounding_box, u);
    #[cfg(feature = "skip")]
    let h = g.skip.finder_hint[u as usize];
    #[cfg(not(feature = "skip"))]
    let h = [0u16; 4];
    let mut n = [h[0] as u32, h[1] as u32, h[2] as u32, h[3] as u32];
    // Edge order matters for equal values: when the box moves toward -x the `from` edge is moved first.
    // (`other` = the value the unit's other edge on that axis has at the time of the call)
    if bb.from.x <= old.from.x {
        n[0] = edge_reinsert(g, AX, u, old.from.x, bb.from.x, old.to.x, n[0]);
        n[1] = edge_reinsert(g, AX, u, old.to.x, bb.to.x, bb.from.x, n[1]);
    } else {
        n[1] = edge_reinsert(g, AX, u, old.to.x, bb.to.x, old.from.x, n[1]);
        n[0] = edge_reinsert(g, AX, u, old.from.x, bb.from.x, bb.to.x, n[0]);
    }
    if bb.from.y <= old.from.y {
        n[2] = edge_reinsert(g, AY, u, old.from.y, bb.from.y, old.to.y, n[2]);
        n[3] = edge_reinsert(g, AY, u, old.to.y, bb.to.y, bb.from.y, n[3]);
    } else {
        n[3] = edge_reinsert(g, AY, u, old.to.y, bb.to.y, old.from.y, n[3]);
        n[2] = edge_reinsert(g, AY, u, old.from.y, bb.from.y, bb.to.y, n[2]);
    }
    #[cfg(feature = "skip")]
    {
        g.skip.finder_hint[u as usize] = [n[0] as u16, n[1] as u16, n[2] as u16, n[3] as u16];
    }
    let _ = n;
    g.set_rect(unit::unit_finder_bounding_box, u, bb);
}

/// bwgame.h:15616-15638, the `unit_finder_search` constructor, without the visited-flag bookkeeping.
fn search_new<M: Mem>(g: &GameState<'_, M>, area: Rect, expand: bool) -> FinderSearch {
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
    let i = lower_bound(g, AX, begin_x);
    let end = lower_bound(g, AX, end_x);
    FinderSearch { area: a, search_index: 0, i, end }
}

/// bwgame.h:15681-15683 (3 lines). C++: `unit_finder_search find_units(rect area) const`
pub fn find_units<M: Mem>(g: &GameState<'_, M>, area: Rect) -> FinderSearch {
    #[cfg(feature = "profile")]
    let _pg = crate::prof::Sub::new(crate::prof::Subs::FinderSearch);
    search_new(g, area, true)
}

/// bwgame.h:15685-15687 (3 lines). C++: `unit_finder_search find_units_noexpand(rect area) const`
pub fn find_units_noexpand<M: Mem>(g: &GameState<'_, M>, area: Rect) -> FinderSearch {
    #[cfg(feature = "profile")]
    let _pg = crate::prof::Sub::new(crate::prof::Subs::FinderSearch);
    search_new(g, area, false)
}

/// True if the other x edge of `u` sits earlier in the search range `[begin, idx)` (so C++'s visited flag is set).
/// `from.x < to.x`: the `from` edge is strictly before the `to` edge, so only a `to` edge can have it earlier, and
/// that edge is in the range iff `from.x >= area.from.x` (range begin is `lower_bound(area.from.x)`; `expand` only
/// widens `area.to`). `from.x == to.x` (zero-width box): the order of the two equal edges is history-dependent, so
/// scan the range.
fn edge_seen<M: Mem>(g: &GameState<'_, M>, s: &FinderSearch, u: UnitId, idx: u32, bb: Rect) -> bool {
    if bb.from.x < bb.to.x {
        return a_val(g, AX, idx) == bb.to.x && bb.from.x >= s.area.from.x;
    }
    let mut j = lower_bound(g, AX, s.area.from.x);
    while j < idx {
        if a_unit(g, AX, j) == u {
            return true;
        }
        j += 1;
    }
    false
}

/// `iterator::operator++` / `begin()` of unit_finder_search (bwgame.h:15584-15600, 15655-15662) as a generator:
/// the next unit of the range that passes `in_bounds` and was not yielded yet, or NIL at the end.
pub fn finder_next<M: Mem>(g: &GameState<'_, M>, s: &mut FinderSearch) -> UnitId {
    while s.i < s.end {
        let idx = s.i;
        s.i += 1;
        let u = a_unit(g, AX, idx);
        let bb = g.get_rect(unit::unit_finder_bounding_box, u);
        // in_bounds()
        if bb.from.x >= s.area.to.x || bb.from.y >= s.area.to.y || bb.to.y < s.area.from.y {
            continue;
        }
        if edge_seen(g, s, u, idx, bb) {
            continue;
        }
        return u;
    }
    NIL
}

/// bwgame.h:15689-15695 (7 lines). C++: `template<typename F> unit_t* find_unit(rect area, F&& predicate) const` (template; generic arguments become concrete ids)
pub fn find_unit<M: Mem, F: Fn(&GameState<'_, M>, UnitId) -> bool>(g: &GameState<'_, M>, area: Rect, predicate: F) -> UnitId {
    let mut s = find_units(g, area);
    loop {
        let u = finder_next(g, &mut s);
        if u == NIL || predicate(g, u) {
            return u;
        }
    }
}

/// bwgame.h:15697-15703 (7 lines). C++: `template<typename F> unit_t* find_unit_noexpand(rect area, F&& predicate) const` (template; generic arguments become concrete ids)
pub fn find_unit_noexpand<M: Mem, F: Fn(&GameState<'_, M>, UnitId) -> bool>(g: &GameState<'_, M>, area: Rect, predicate: F) -> UnitId {
    let mut s = find_units_noexpand(g, area);
    loop {
        let u = finder_next(g, &mut s);
        if u == NIL || predicate(g, u) {
            return u;
        }
    }
}

/// bwgame.h:15705-15792 (88 lines). C++: `template<typename F, typename i_T> unit_t* find_nearest_unit(xy pos, rect search_area, i_T left_i, i_T up_i, i_T right_i, i_T down_i, F&& predicate) const` (template; generic arguments become concrete ids)
/// `*_i` are indices into the x (left/right) and y (up/down) edge arrays; `x_begin` is 0 and `x_end` the array length.
pub fn find_nearest_unit<M: Mem, F: Fn(&GameState<'_, M>, UnitId) -> bool>(g: &GameState<'_, M>, pos: Xy, search_area: Rect, left_i: u32, up_i: u32, right_i: u32, down_i: u32, predicate: F) -> UnitId {
    let mut search_area = search_area;
    let (mut left_i, mut up_i, mut right_i, mut down_i) = (left_i, up_i, right_i, down_i);
    let x_end = a_len(g, AX);
    let y_end = a_len(g, AY);

    // bwgame.h:15711
    let mut best_distance = xy_length(
        g,
        xy(
            core::cmp::max(pos.x.wrapping_sub(search_area.from.x), search_area.to.x.wrapping_sub(pos.x)),
            core::cmp::max(pos.y.wrapping_sub(search_area.from.y), search_area.to.y.wrapping_sub(pos.y)),
        ),
    );
    let mut best_unit = NIL;

    loop {
        let mut done = true;
        let prev_best_distance = best_distance;
        if left_i != 0 {
            left_i -= 1;
            done = false;
            let u = a_unit(g, AX, left_i);
            let p = unit_pos(g, u);
            if p.x >= search_area.from.x {
                if p.y >= search_area.from.y && p.y < search_area.to.y {
                    let d = xy_length(g, xy(pos.x.wrapping_sub(p.x), pos.y.wrapping_sub(p.y)));
                    if d < best_distance && predicate(g, u) {
                        best_distance = d;
                        best_unit = u;
                    }
                }
            } else {
                left_i = 0;
            }
        }
        if right_i != x_end {
            done = false;
            let u = a_unit(g, AX, right_i);
            let p = unit_pos(g, u);
            if p.x < search_area.to.x {
                if p.y >= search_area.from.y && p.y < search_area.to.y {
                    let d = xy_length(g, xy(pos.x.wrapping_sub(p.x), pos.y.wrapping_sub(p.y)));
                    if d < best_distance && predicate(g, u) {
                        best_distance = d;
                        best_unit = u;
                    }
                }
                right_i += 1;
            } else {
                right_i = x_end;
            }
        }
        if up_i != 0 {
            done = false;
            up_i -= 1;
            let u = a_unit(g, AY, up_i);
            let p = unit_pos(g, u);
            if p.y >= search_area.from.y {
                if p.x >= search_area.from.x && p.x < search_area.to.x {
                    let d = xy_length(g, xy(pos.x.wrapping_sub(p.x), pos.y.wrapping_sub(p.y)));
                    if d < best_distance && predicate(g, u) {
                        best_distance = d;
                        best_unit = u;
                    }
                }
            } else {
                up_i = 0;
            }
        }
        if down_i != y_end {
            done = false;
            let u = a_unit(g, AY, down_i);
            let p = unit_pos(g, u);
            if p.y < search_area.to.y {
                if p.x >= search_area.from.x && p.x < search_area.to.x {
                    let d = xy_length(g, xy(pos.x.wrapping_sub(p.x), pos.y.wrapping_sub(p.y)));
                    if d < best_distance && predicate(g, u) {
                        best_distance = d;
                        best_unit = u;
                    }
                }
                down_i += 1;
            } else {
                down_i = y_end;
            }
        }
        if best_distance != prev_best_distance {
            if search_area.from.x < pos.x.wrapping_sub(best_distance) {
                search_area.from.x = pos.x.wrapping_sub(best_distance);
            }
            if search_area.from.y < pos.y.wrapping_sub(best_distance) {
                search_area.from.y = pos.y.wrapping_sub(best_distance);
            }
            if search_area.to.x > pos.x.wrapping_add(best_distance) {
                search_area.to.x = pos.x.wrapping_add(best_distance);
            }
            if search_area.to.y > pos.y.wrapping_add(best_distance) {
                search_area.to.y = pos.y.wrapping_add(best_distance);
            }
        }
        if done {
            break;
        }
    }
    best_unit
}

/// `u->sprite->position`
#[inline(always)]
fn unit_pos<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Xy {
    let sp = g.get(thingy::sprite, u);
    g.get_xy(sprite::position, sp)
}

/// bwgame.h:15794-15804 (11 lines). C++: `template<typename F> unit_t* find_nearest_unit(xy pos, rect search_area, F&& predicate) const` (template; generic arguments become concrete ids)
pub fn find_nearest_unit_2<M: Mem, F: Fn(&GameState<'_, M>, UnitId) -> bool>(g: &GameState<'_, M>, pos: Xy, search_area: Rect, predicate: F) -> UnitId {
    let x_i = lower_bound(g, AX, pos.x);
    let y_i = lower_bound(g, AY, pos.y);
    find_nearest_unit(g, pos, search_area, x_i, y_i, x_i, y_i, predicate)
}

/// bwgame.h:15806-15825 (20 lines). C++: `template<typename F> unit_t* find_nearest_unit(const unit_t* u, rect search_area, F&& predicate) const` (template; generic arguments become concrete ids)
pub fn find_nearest_unit_3<M: Mem, F: Fn(&GameState<'_, M>, UnitId) -> bool>(g: &GameState<'_, M>, u: UnitId, search_area: Rect, predicate: F) -> UnitId {
    if us_hidden(g, u) {
        return find_nearest_unit_2(g, unit_pos(g, u), search_area, predicate);
    }
    let bb = g.get_rect(unit::unit_finder_bounding_box, u);
    // `while (i->u != u) ++i` from lower_bound(value); a missing edge reads past the end in C++, here it
    // yields the array length (the search then simply starts at the end).
    let left_i = find_edge(g, AX, u, bb.to.x);
    let up_i = find_edge(g, AY, u, bb.to.y);
    let right_i = find_edge(g, AX, u, bb.from.x).wrapping_add(1).min(a_len(g, AX));
    let down_i = find_edge(g, AY, u, bb.from.y).wrapping_add(1).min(a_len(g, AY));
    find_nearest_unit(g, unit_pos(g, u), search_area, left_i, up_i, right_i, down_i, predicate)
}
