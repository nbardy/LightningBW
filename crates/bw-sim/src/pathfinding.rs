//! Regions, long A*, short path, path lifecycle (yield-on-path in the GPU build).
//!
//! Wave-2 group: W2-B movement: pathfinding + flingy FSM. Every `pub fn` below mirrors one OpenBW function of the same name;
//! the doc comment gives its source lines. Replace `todo_port!()` with the port; keep the name and the call order.

#![allow(unused_variables, unused_mut, unused_imports, clippy::too_many_arguments, clippy::needless_return)]
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::types::*;

// ---------------------------------------------------------------------------------------------------------------
// Region access (map regions are static `MapView` data built by bw-data; `RegionId` = `regions_t::region::index`).
// The mutable `region::pathfinder_flag` / `pathfinder_node` live in `layout::region_scratch` (per game).
// `pathfinder_node` stores (node index + 1), 0 = C++ nullptr. Both are zero at game start and are reset by the
// same code paths as in C++.
// ---------------------------------------------------------------------------------------------------------------

/// `regions_t::region` of id `r` (debug builds assert the range; GPU builds never trap).
#[inline(always)]
pub fn region_row<'a, M: Mem>(g: &'a GameState<'_, M>, r: RegionId) -> crate::tables::RegionRow {
    debug_assert!((r as usize) < g.t.map.regions.len());
    unsafe { g.t.map.regions.get_unchecked(r as usize) }
}
/// `region::walkable()`
#[inline(always)]
pub fn region_walkable<M: Mem>(g: &GameState<'_, M>, r: RegionId) -> bool {
    region_row(g, r).flags != 0x1ffd
}
/// `r->walkable_neighbors[i]`; count is `region_row(g, r).walkable_n`.
#[inline(always)]
pub fn region_walkable_neighbor<M: Mem>(g: &GameState<'_, M>, r: RegionId, i: u32) -> RegionId {
    let row = region_row(g, r);
    let k = (row.walkable_first + i) as usize;
    debug_assert!(k < g.t.map.neighbors.len());
    unsafe { g.t.map.neighbors.get_unchecked(k) }
}
/// `r->non_walkable_neighbors[i]`; count is `region_row(g, r).non_walkable_n`.
#[inline(always)]
pub fn region_non_walkable_neighbor<M: Mem>(g: &GameState<'_, M>, r: RegionId, i: u32) -> RegionId {
    let row = region_row(g, r);
    let k = (row.non_walkable_first + i) as usize;
    debug_assert!(k < g.t.map.neighbors.len());
    unsafe { g.t.map.neighbors.get_unchecked(k) }
}
/// `r->pathfinder_flag`. Regions beyond `REGION_CAP` read 0 and ignore writes (cap documented in layout.rs).
#[inline(always)]
pub fn region_pathfinder_flag<M: Mem>(g: &GameState<'_, M>, r: RegionId) -> u8 {
    if (r as u32) < REGION_CAP { g.get_at(region_scratch::pathfinder_flag, 0u32, r as u32) } else { 0 }
}
#[inline(always)]
pub fn set_region_pathfinder_flag<M: Mem>(g: &mut GameState<'_, M>, r: RegionId, v: u8) {
    if (r as u32) < REGION_CAP { g.set_at(region_scratch::pathfinder_flag, 0u32, r as u32, v) }
}
/// `r->pathfinder_node` as (node index + 1); 0 = null.
#[inline(always)]
pub fn region_pathfinder_node<M: Mem>(g: &GameState<'_, M>, r: RegionId) -> u16 {
    if (r as u32) < REGION_CAP { g.get_at(region_scratch::pathfinder_node, 0u32, r as u32) } else { 0 }
}
#[inline(always)]
pub fn set_region_pathfinder_node<M: Mem>(g: &mut GameState<'_, M>, r: RegionId, v: u16) {
    if (r as u32) < REGION_CAP { g.set_at(region_scratch::pathfinder_node, 0u32, r as u32, v) }
}
/// `u->sprite->position` (any thingy: unit, bullet, free-standing thingy).
#[inline(always)]
pub fn sprite_pos<M: Mem>(g: &GameState<'_, M>, u: ThingyId) -> Xy {
    g.get_xy(sprite::position, g.get(thingy::sprite, u))
}


// ---------------------------------------------------------------------------------------------------------------
// Small pure helpers (same arithmetic as bwgame.h; local so this module does not wait on group E's stubs).
// ---------------------------------------------------------------------------------------------------------------

/// `xy + xy` (C++ int, wrapping).
#[inline(always)]
pub fn bxy_add(a: Xy, b: Xy) -> Xy {
    Xy { x: a.x.wrapping_add(b.x), y: a.y.wrapping_add(b.y) }
}
/// `xy - xy`
#[inline(always)]
pub fn bxy_sub(a: Xy, b: Xy) -> Xy {
    Xy { x: a.x.wrapping_sub(b.x), y: a.y.wrapping_sub(b.y) }
}
/// bwgame.h:1607 `int xy_length(xy vec)`; also the fp8 overload (1615) when applied to raw fp8 components.
#[inline]
pub fn bxy_len(v: Xy) -> i32 {
    let mut x = v.x.unsigned_abs();
    let mut y = v.y.unsigned_abs();
    if x < y {
        core::mem::swap(&mut x, &mut y);
    }
    if x / 4 < y {
        x = x.wrapping_sub(x / 16).wrapping_add(y.wrapping_mul(3) / 8).wrapping_sub(x / 64).wrapping_add(y.wrapping_mul(3) / 256);
    }
    x as i32
}
/// bwgame.h:1619 `to_xy_fp8(xy)`: `fp8::integer(v)` = `(unsigned)v << 8`.
#[inline(always)]
pub fn bto_fp8(p: Xy) -> Xy {
    Xy { x: ((p.x as u32) << 8) as i32, y: ((p.y as u32) << 8) as i32 }
}
/// bwgame.h:1622 `to_xy(xy_fp8)`: `integer_part()` = arithmetic `>> 8`.
#[inline(always)]
pub fn bto_xy(p: Xy) -> Xy {
    Xy { x: p.x >> 8, y: p.y >> 8 }
}
/// Region center / `region::area` as C++ types.
#[inline(always)]
pub fn region_center<M: Mem>(g: &GameState<'_, M>, r: RegionId) -> Xy {
    let c = region_row(g, r).center;
    Xy { x: c[0], y: c[1] }
}
#[inline(always)]
pub fn region_area<M: Mem>(g: &GameState<'_, M>, r: RegionId) -> Rect {
    let a = region_row(g, r).area;
    Rect { from: Xy { x: a[0], y: a[1] }, to: Xy { x: a[2], y: a[3] } }
}
/// `tile_region_index.at(i)`. C++ throws `out_of_range` for `i >= size`; positions that reach that are outside
/// any valid game state (negative or beyond-256-tile coordinates), so the index is clamped instead of trapping.
#[inline(always)]
fn tile_region_at<M: Mem>(g: &GameState<'_, M>, i: usize) -> u32 {
    let t = g.t.map.tile_region_index;
    let i = if i < t.len() { i } else { t.len().wrapping_sub(1) };
    debug_assert!(i < t.len());
    unsafe { t.get_unchecked(i) as u32 }
}
#[inline(always)]
fn tile_region_index_of(pos: Xy) -> usize {
    // (size_t)pos.y / 32 * 256 + (size_t)pos.x / 32; u32 wrapping gives the same low bits and a clamped overflow
    ((pos.y as u32 / 32) as usize).wrapping_mul(256).wrapping_add((pos.x as u32 / 32) as usize)
}
#[inline(always)]
fn split_region_row<M: Mem>(g: &GameState<'_, M>, i: u32) -> crate::tables::SplitRegionRow {
    let s = g.t.map.split_regions;
    let i = i as usize;
    let i = if i < s.len() { i } else { s.len().wrapping_sub(1) };
    debug_assert!(i < s.len());
    unsafe { s.get_unchecked(i) }
}
/// Read element `i` of the unit's path long_path (stale/out-of-range reads return NIL instead of reading a neighbour).
#[inline(always)]
fn path_long_at<M: Mem>(g: &GameState<'_, M>, p: PathId, i: u32) -> RegionId {
    if i < LONG_PATH_MAX { g.get_at(path::long_path, p, i) } else { NIL }
}
#[inline(always)]
fn path_short_at<M: Mem>(g: &GameState<'_, M>, p: PathId, i: u32) -> Xy {
    let (x, y) = unpack_xy(g.get_at(path::short_path, p, i.min(SHORT_PATH_MAX - 1)));
    Xy { x, y }
}

/// bwgame.h:1500-1508 (9 lines). C++: `const regions_t::region* get_region_at(xy pos) const`
pub fn get_region_at<M: Mem>(g: &GameState<'_, M>, pos: Xy) -> RegionId {
    let index = tile_region_at(g, tile_region_index_of(pos));
    if index >= 0x2000 {
        let mask_index = ((pos.y as u32 / 8) & 3) * 4 + ((pos.x as u32 / 8) & 3);
        let split = split_region_row(g, index - 0x2000);
        if split.mask & (1u32 << mask_index) != 0 { split.b as RegionId } else { split.a as RegionId }
    } else {
        index as RegionId
    }
}

/// bwgame.h:1510-1516 (7 lines). C++: `const regions_t::region* get_region_at_prefer_walkable(xy pos) const`
pub fn get_region_at_prefer_walkable<M: Mem>(g: &GameState<'_, M>, pos: Xy) -> RegionId {
    let index = tile_region_at(g, tile_region_index_of(pos));
    if index >= 0x2000 {
        split_region_row(g, index - 0x2000).a as RegionId
    } else {
        index as RegionId
    }
}

/// bwgame.h:1518-1520 (3 lines). C++: `bool is_reachable(xy from, xy to) const`
pub fn is_reachable<M: Mem>(g: &GameState<'_, M>, from: Xy, to: Xy) -> bool {
    region_row(g, get_region_at(g, from)).group_index == region_row(g, get_region_at(g, to)).group_index
}

/// bwgame.h:1522-1525 (4 lines). C++: `bool is_reachable(const unit_t* u, xy to) const`
pub fn is_reachable_2<M: Mem>(g: &GameState<'_, M>, u: UnitId, to: Xy) -> bool {
    if (!g.get(unit::pathing_flags, u)) & 1 != 0 {
        return true;
    }
    is_reachable(g, sprite_pos(g, u), to)
}

/// bwgame.h:1528-1530 (3 lines). C++: `bool is_reachable(const unit_t* from_u, const unit_t* to_u) const`
/// (inconsistent pathing_flags check in the original, kept)
pub fn is_reachable_3<M: Mem>(g: &GameState<'_, M>, from_u: UnitId, to_u: UnitId) -> bool {
    is_reachable(g, sprite_pos(g, from_u), sprite_pos(g, to_u))
}

/// bwgame.h:2076-2089 (14 lines). C++: `int long_path_distance(xy from, xy to) const`
/// SIGNATURE CHANGE: takes `&mut` (was `&`): the long A* marks `region_scratch::pathfinder_node` (C++ mutable members).
pub fn long_path_distance<M: Mem>(g: &mut GameState<'_, M>, from: Xy, to: Xy) -> i32 {
    if !is_reachable(g, from, to) {
        return 0x7fff;
    }
    let mut pf = Pathfinder::new();
    if !pathfinder_find_long_path_2(g, &mut pf, from, to) {
        return 0x7ffe;
    }
    if pf.long_path_size <= 2 {
        return bxy_len(bxy_sub(to, from));
    }
    let mut pos = bto_xy(region_center(g, pf.long_path[0]));
    let mut r: i32 = 0;
    let mut i = 1usize;
    while i < pf.long_path_size as usize {
        let next_pos = bto_xy(region_center(g, pf.long_path[i]));
        r = r.wrapping_add(bxy_len(bxy_sub(next_pos, pos)));
        pos = next_pos;
        i += 1;
    }
    r
}

/// bwgame.h:2091-2094 (4 lines). C++: `int unit_long_path_distance(const unit_t* u, xy from, xy to) const`
/// SIGNATURE CHANGE: `&mut`, see `long_path_distance`.
pub fn unit_long_path_distance<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, from: Xy, to: Xy) -> i32 {
    if (!g.get(unit::pathing_flags, u)) & 1 != 0 {
        return bxy_len(bxy_sub(to, from));
    }
    long_path_distance(g, from, to)
}

/// bwgame.h:9147-9160 (14 lines). C++: `bool is_moving_along_path(const unit_t* u) const`
pub fn is_moving_along_path<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    let p = g.get(unit::path, u);
    if p == NIL {
        return false;
    }
    let pos = sprite_pos(g, u);
    let next = g.get_xy(path::next, p);
    if next == pos {
        return false;
    }
    if next == g.get_xy(flingy::move_target_pos, u) {
        return true;
    }
    if g.get(flingy::flingy_movement_type, u) != 0 {
        return true;
    }
    let remaining_distance = bxy_len(bxy_sub(next, pos));
    if remaining_distance > 16 {
        return true;
    }
    // fp8::extend(direction_t diff).abs(): |(int8)(a - b)|
    let remaining_turn = (g.get(flingy::desired_velocity_direction, u).wrapping_sub(g.get(flingy::next_velocity_direction, u)) as i8 as i32).abs();
    if remaining_turn <= remaining_distance.wrapping_mul(2) {
        return true;
    }
    // size_t compare: `short_path.size() - 1` wraps to SIZE_MAX when the path has no short path (size 0): index >= huge is false
    let ssz = g.get(path::short_path_size, p) as u32;
    if ssz != 0 && g.get(path::current_short_path_index, p) >= ssz - 1 {
        if get_region_at(g, pos) != path_long_at(g, p, g.get(path::current_long_path_index, p)) {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------------------------------------------
// Long path: A* over regions (bwgame.h:9191-9371).
// Caps are OpenBW's own: `open` stops at 125 entries and `all_nodes` at 350 (the `add` lambda returns at those sizes),
// so fixed arrays of exactly that size reproduce it with no truncation.
// ---------------------------------------------------------------------------------------------------------------
const LONG_OPEN_CAP: usize = 125;
const LONG_NODES_CAP: usize = 350;

/// `node_t` array (SoA) and the `open` heap of node ids. Node `prev` is a node id (`NIL` = nullptr).
struct LongSearch {
    prev: [u16; LONG_NODES_CAP],
    pos: [Xy; LONG_NODES_CAP],
    region: [u16; LONG_NODES_CAP],
    total_cost: [i32; LONG_NODES_CAP],
    est_remaining: [i32; LONG_NODES_CAP],
    est_final: [i32; LONG_NODES_CAP],
    visited: [u8; LONG_NODES_CAP],
    n: usize,
    open: [u16; LONG_OPEN_CAP],
    open_len: usize,
}
impl LongSearch {
    fn new() -> Self {
        LongSearch {
            prev: [NIL; LONG_NODES_CAP],
            pos: [Xy { x: 0, y: 0 }; LONG_NODES_CAP],
            region: [NIL; LONG_NODES_CAP],
            total_cost: [0; LONG_NODES_CAP],
            est_remaining: [0; LONG_NODES_CAP],
            est_final: [0; LONG_NODES_CAP],
            visited: [0u8; LONG_NODES_CAP],
            n: 0,
            open: [NIL; LONG_OPEN_CAP],
            open_len: 0,
        }
    }
    /// `binary_heap_up(open[index], open.begin(), open.end(), cmp_node())`
    fn heap_up<M: Mem>(&mut self, g: &GameState<'_, M>, index: usize) {
        let est = &self.est_final;
        let len = self.open_len;
        binary_heap_up(g, &mut self.open, len, index as u32, |a, b| est[a as usize] < est[b as usize]);
    }
    /// `binary_heap_down(open.begin(), ...)` from `index`
    fn heap_down<M: Mem>(&mut self, g: &GameState<'_, M>, index: usize) {
        let est = &self.est_final;
        let len = self.open_len;
        binary_heap_down(g, &mut self.open, len, index as u32, |a, b| est[a as usize] < est[b as usize]);
    }
    fn push_open<M: Mem>(&mut self, g: &GameState<'_, M>, node: u16) {
        self.open[self.open_len] = node;
        self.open_len += 1;
        self.heap_up(g, self.open_len - 1);
    }
}

/// `region_pos` lambda (9181)
fn long_region_pos<M: Mem>(g: &GameState<'_, M>, pf: &Pathfinder, r: RegionId) -> Xy {
    if r == pf.source_region {
        bto_fp8(pf.source)
    } else if r == pf.destination_region {
        bto_fp8(pf.destination)
    } else {
        region_center(g, r)
    }
}

/// `add` lambda (9229-9272) for neighbour `r` of node `cur`. Returns false on the C++ `error()` (state is flagged).
fn long_add<M: Mem>(g: &mut GameState<'_, M>, pf: &Pathfinder, s: &mut LongSearch, cur: u16, r: RegionId, to_pos: Xy) -> bool {
    if s.open_len == LONG_OPEN_CAP {
        return true;
    }
    if s.n == LONG_NODES_CAP {
        return true;
    }
    let pos = long_region_pos(g, pf, r);
    let mut cost = bxy_len(bxy_sub(pos, s.pos[cur as usize]));
    if region_row(g, r).group_index != region_row(g, pf.source_region).group_index {
        cost = cost.wrapping_mul(2); // fp8 *= 2
    }
    let total_cost = s.total_cost[cur as usize].wrapping_add(cost);
    let nn = region_pathfinder_node(g, r);
    if nn == 0 {
        let id = s.n as u16;
        s.n += 1;
        s.prev[id as usize] = cur;
        s.pos[id as usize] = pos;
        s.region[id as usize] = r;
        s.total_cost[id as usize] = total_cost;
        s.est_remaining[id as usize] = bxy_len(bxy_sub(to_pos, pos));
        s.est_final[id as usize] = total_cost.wrapping_add(s.est_remaining[id as usize]);
        s.visited[id as usize] = 0;
        set_region_pathfinder_node(g, r, id + 1);
        s.push_open(g, id);
    } else {
        let n = nn - 1;
        if s.prev[cur as usize] != n {
            if total_cost < s.total_cost[n as usize] {
                s.prev[n as usize] = cur;
                s.total_cost[n as usize] = total_cost;
                let estimated_final_cost = s.total_cost[n as usize].wrapping_add(s.est_remaining[n as usize]);
                if s.visited[n as usize] != 0 {
                    s.est_final[n as usize] = estimated_final_cost;
                    s.visited[n as usize] = 0;
                    s.push_open(g, n);
                } else {
                    if estimated_final_cost >= s.est_final[n as usize] {
                        // bwgame.h:9265 error("unreachable; cost did not decrease")
                        g.fail(ErrorFlag::Invariant, 9265);
                        return false;
                    }
                    s.est_final[n as usize] = estimated_final_cost;
                    // std::find(open.begin(), open.end(), n)
                    let mut k = 0usize;
                    while k < s.open_len && s.open[k] != n {
                        k += 1;
                    }
                    if k == s.open_len {
                        g.fail(ErrorFlag::Invariant, 9266); // C++: heap_up(end) is UB; unreachable
                        return false;
                    }
                    s.heap_up(g, k);
                }
            }
        }
    }
    true
}

/// `find` lambda (9190-9298): A* from `from_region` to `to_region`. Returns the goal node id, or `None` after `fail`.
fn long_find<M: Mem>(g: &mut GameState<'_, M>, pf: &mut Pathfinder, s: &mut LongSearch, from_region: RegionId, to_region: RegionId) -> Option<u16> {
    let to_pos = long_region_pos(g, pf, to_region);
    s.n = 0; // all_nodes.clear()
    s.open_len = 0; // open.clear()
    let mut goal_node: u16 = NIL;

    s.n = 1;
    s.prev[0] = NIL;
    s.pos[0] = long_region_pos(g, pf, from_region);
    s.region[0] = from_region;
    s.total_cost[0] = 0;
    s.est_remaining[0] = 128 * 128 << 8; // fp8::integer(128 * 128)
    s.est_final[0] = s.est_remaining[0];
    s.visited[0] = 0;
    set_region_pathfinder_node(g, from_region, 1);
    s.push_open(g, 0);

    while s.open_len > 0 {
        let cur = s.open[0];
        // std::swap(open.front(), open.back()); open.pop_back(); binary_heap_down(begin, begin, end)
        s.open[0] = s.open[s.open_len - 1];
        s.open_len -= 1;
        s.heap_down(g, 0);

        if s.region[cur as usize] == to_region {
            goal_node = cur;
            break;
        }
        s.visited[cur as usize] = 1;

        let cur_region = s.region[cur as usize];
        let wn = region_row(g, cur_region).walkable_n;
        let mut i = 0;
        while i < wn {
            let n = region_walkable_neighbor(g, cur_region, i);
            if !long_add(g, pf, s, cur, n, to_pos) {
                return None;
            }
            i += 1;
        }
        if region_row(g, cur_region).group_index != region_row(g, pf.source_region).group_index {
            let nw = region_row(g, cur_region).non_walkable_n;
            let mut i = 0;
            while i < nw {
                let n = region_non_walkable_neighbor(g, cur_region, i);
                if !long_add(g, pf, s, cur, n, to_pos) {
                    return None;
                }
                i += 1;
            }
        }
        if s.open_len as u32 > pf.long_highest_open_size {
            pf.long_highest_open_size = s.open_len as u32;
        }
        if s.open_len == LONG_OPEN_CAP {
            break;
        }
        if s.n == LONG_NODES_CAP {
            break;
        }
    }
    if goal_node == NIL && s.open_len > 0 {
        goal_node = s.open[0];
    }
    if goal_node == NIL {
        // start_node->estimated_remaining_cost = xy_length(to_pos - start_node->region->center)
        s.est_remaining[0] = bxy_len(bxy_sub(to_pos, region_center(g, s.region[0])));
        let mut best_cost = s.est_remaining[0];
        let mut best_node: u16 = 0;
        let mut i = 1usize;
        while i < s.n {
            if s.est_remaining[i] < best_cost {
                best_cost = s.est_remaining[i];
                best_node = i as u16;
            }
            i += 1;
        }
        goal_node = best_node;
    }
    Some(goal_node)
}

/// bwgame.h:9191-9371 (181 lines). C++: `bool pathfinder_find_long_path(pathfinder& pf) const`
/// SIGNATURE: `&mut GameState` (C++ const method mutates `region::pathfinder_node`, which lives in game scratch here).
pub fn pathfinder_find_long_path<M: Mem>(g: &mut GameState<'_, M>, pf: &mut Pathfinder) -> bool {
    if pf.source_region == pf.destination_region {
        return false;
    }
    // `skip` (CPU): one reused per-thread search (~8 KB) instead of a fresh one per call. Exact: `long_find` resets
    // `n`/`open_len` and every array is read only below them.
    #[cfg(feature = "skip")]
    return LONG_SEARCH.with(|s| find_long_path_in(g, pf, &mut s.borrow_mut()));
    #[cfg(not(feature = "skip"))]
    {
        let mut s = LongSearch::new();
        find_long_path_in(g, pf, &mut s)
    }
}
#[cfg(feature = "skip")]
std::thread_local! {
    static LONG_SEARCH: core::cell::RefCell<std::boxed::Box<LongSearch>> = core::cell::RefCell::new(std::boxed::Box::new(LongSearch::new()));
}

fn find_long_path_in<M: Mem>(g: &mut GameState<'_, M>, pf: &mut Pathfinder, s: &mut LongSearch) -> bool {
    let mut goal_node: u16;
    let path_is_reversed;
    if region_row(g, pf.source_region).group_index == region_row(g, pf.destination_region).group_index {
        let (sr, dr) = (pf.source_region, pf.destination_region);
        goal_node = match long_find(g, pf, s, sr, dr) {
            Some(v) => v,
            None => return false,
        };
        path_is_reversed = false;
    } else {
        let (sr, dr) = (pf.source_region, pf.destination_region);
        goal_node = match long_find(g, pf, s, dr, sr) {
            Some(v) => v,
            None => return false,
        };
        if s.region[goal_node as usize] != pf.source_region {
            let mut i = 0usize;
            while i < s.n {
                set_region_pathfinder_node(g, s.region[i], 0);
                i += 1;
            }
            let goal_region = s.region[goal_node as usize]; // read before `find` clears all_nodes
            let sr = pf.source_region;
            goal_node = match long_find(g, pf, s, sr, goal_region) {
                Some(v) => v,
                None => return false,
            };
            path_is_reversed = false;
        } else {
            path_is_reversed = true;
        }
    }

    pf.long_all_nodes_size = s.n as u32;

    pf.long_path_size = 0;
    pf.full_long_path_size = 0;
    pf.current_long_path_index = u32::MAX; // (size_t)0 - 1; `+ 1` wraps to 0
    let mut full_path_size: u32 = 0;
    if path_is_reversed {
        let goal_group_index = region_row(g, s.region[goal_node as usize]).group_index;
        let mut n = goal_node;
        while n != NIL {
            if region_row(g, s.region[n as usize]).group_index != goal_group_index {
                break;
            }
            if pf.long_path_size != 50 {
                pf.long_path[pf.long_path_size as usize] = s.region[n as usize];
                pf.long_path_size += 1;
            }
            full_path_size += 1;
            n = s.prev[n as usize];
        }
    } else {
        let mut n = goal_node;
        while n != NIL {
            full_path_size += 1;
            n = s.prev[n as usize];
        }
        let mut i = full_path_size;
        while i > 50 {
            goal_node = s.prev[goal_node as usize];
            i -= 1;
        }
        // push_front walk goal -> start: the goal ends up last, the start first
        let mut cnt = 0u32;
        let mut n = goal_node;
        while n != NIL {
            cnt += 1;
            n = s.prev[n as usize];
        }
        pf.long_path_size = cnt;
        let mut n = goal_node;
        let mut k = cnt;
        while n != NIL {
            k -= 1;
            pf.long_path[k as usize] = s.region[n as usize];
            n = s.prev[n as usize];
        }
    }
    pf.full_long_path_size = full_path_size;
    let mut i = 0usize;
    while i < s.n {
        set_region_pathfinder_node(g, s.region[i], 0);
        i += 1;
    }
    pf.long_path_size != 0
}

/// bwgame.h:9373-9384 (12 lines). C++: `binary_heap_up(element, begin, end, compare)`; `heap` is `[begin, end)`,
/// `element` its index.
/// `heap` is the whole backing array (rust-gpu cannot lower array -> slice unsizing); `[begin, end)` = `heap[..len]`.
pub fn binary_heap_up<M: Mem, const N: usize>(g: &GameState<'_, M>, heap: &mut [u16; N], _len: usize, element: u32, compare: impl Fn(u16, u16) -> bool) {
    let mut index = element as usize;
    while index != 0 {
        let parent_index = (index - 1) / 2;
        if compare(heap[parent_index], heap[index]) {
            break;
        }
        let t = heap[parent_index];
        heap[parent_index] = heap[index];
        heap[index] = t;
        index = parent_index;
    }
}

/// bwgame.h:9385-9404 (20 lines). C++: `binary_heap_down(element, begin, end, compare)`
pub fn binary_heap_down<M: Mem, const N: usize>(g: &GameState<'_, M>, heap: &mut [u16; N], len: usize, element: u32, compare: impl Fn(u16, u16) -> bool) {
    let mut index = element as usize;
    let end_index = len;
    loop {
        let mut child_index = index * 2 + 1;
        if child_index >= end_index {
            break;
        }
        if child_index + 1 != end_index {
            if compare(heap[child_index + 1], heap[child_index]) {
                child_index += 1;
            }
        }
        if !compare(heap[child_index], heap[index]) {
            break;
        }
        let t = heap[index];
        heap[index] = heap[child_index];
        heap[child_index] = t;
        index = child_index;
    }
}

/// bwgame.h:9406-9415 (10 lines). C++: `bool pathfinder_unit_can_collide_with(u, target, consider_collision_with_unit, consider_collision_with_moving_units) const`
/// SIGNATURE CHANGE: `&GameState` (was `&mut`): it only reads, and callers inside finder predicates hold `&`.
pub fn pathfinder_unit_can_collide_with<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId, consider_collision_with_unit: UnitId, consider_collision_with_moving_units: bool) -> bool {
    if target != consider_collision_with_unit && !consider_collision_with_moving_units {
        if !crate::common::unit_is_at_move_target(g, target) {
            return false;
        }
    }
    let tt = g.get(unit::unit_type, target);
    use crate::enums::unit_types as ut;
    if tt == ut::Special_Upper_Level_Door {
        return false;
    }
    if tt == ut::Special_Right_Upper_Level_Door {
        return false;
    }
    if tt == ut::Special_Pit_Door {
        return false;
    }
    if tt == ut::Special_Right_Pit_Door {
        return false;
    }
    crate::collision_repulse::unit_can_collide_with(g, u, target)
}

/// bwgame.h:9417-9419 (3 lines). C++: `bool pathfinder_unit_can_collide_with(const pathfinder& pf, const unit_t* target) const`
pub fn pathfinder_unit_can_collide_with_2<M: Mem>(g: &GameState<'_, M>, pf: &Pathfinder, target: UnitId) -> bool {
    pathfinder_unit_can_collide_with(g, pf.u, target, pf.consider_collision_with_unit, pf.consider_collision_with_moving_units)
}

// bwgame.h:9421-10560 `pathfinder_find_short_path` (1140 lines) lives in the included file below.
include!("pathfinding_short.inc.rs");

/// bwgame.h:10562-10594 (33 lines). C++: `std::pair<bool, xy> pathfinder_adjust_target_pos(rect unit_inner_bb, xy target) const`
pub fn pathfinder_adjust_target_pos<M: Mem>(g: &GameState<'_, M>, unit_inner_bb: Rect, target: Xy) -> (bool, Xy) {
    let mut target = target;
    let mut width: u32 = 1;
    while width < 10 {
        let mut dir = 0usize;
        while dir != 4 {
            let mut n = 0;
            while n != width {
                let bb = crate::common::translate_rect(g, unit_inner_bb, target);
                if crate::common::is_in_inner_map_bounds(g, bb) {
                    let mut entirely_walkable = true;
                    let from_x = bb.from.x as u32 / 32;
                    let from_y = bb.from.y as u32 / 32;
                    let to_x = bb.to.x as u32 / 32;
                    let to_y = bb.to.y as u32 / 32;
                    let mut y = from_y;
                    while entirely_walkable && y <= to_y {
                        let mut x = from_x;
                        while x <= to_x {
                            let index = tile_region_at(g, (256 * y + x) as usize);
                            if index < 0x2000 {
                                if !region_walkable(g, index as RegionId) {
                                    entirely_walkable = false;
                                    break;
                                }
                            }
                            x += 1;
                        }
                        y += 1;
                    }
                    if entirely_walkable {
                        return (true, target);
                    }
                }
                target.x = target.x.wrapping_add(crate::consts::CARDINAL_DIRECTION_XY[dir][0].wrapping_mul(8));
                target.y = target.y.wrapping_add(crate::consts::CARDINAL_DIRECTION_XY[dir][1].wrapping_mul(8));
                n += 1;
            }
            target.x = target.x.wrapping_sub(crate::consts::CARDINAL_DIRECTION_XY[dir][0].wrapping_mul(8));
            target.y = target.y.wrapping_sub(crate::consts::CARDINAL_DIRECTION_XY[dir][1].wrapping_mul(8));
            dir += 1;
        }
        target = bxy_sub(target, Xy { x: 8, y: 8 });
        width += 2;
    }
    (false, target)
}

/// bwgame.h:10596-10612 (17 lines). C++: `xy pathfinder_adjust_destination(const regions_t::region* source_region, xy destination) const`
pub fn pathfinder_adjust_destination<M: Mem>(g: &GameState<'_, M>, source_region: RegionId, destination: Xy) -> Xy {
    let np = crate::common::nearest_pos_in_rect(g, destination, region_area(g, source_region));
    let mut target = Xy { x: np.x / 32, y: np.y / 32 };
    let mut width: u32 = 1;
    while width < 16 {
        let mut dir = 0usize;
        while dir != 4 {
            let mut n = 0;
            while n != width {
                if (target.x as u32) < g.get0(game::map_tile_width) && (target.y as u32) < g.get0(game::map_tile_height) {
                    let r = get_region_at_prefer_walkable(g, Xy { x: target.x.wrapping_mul(32), y: target.y.wrapping_mul(32) });
                    if r == source_region {
                        return Xy { x: target.x.wrapping_mul(32).wrapping_add(16), y: target.y.wrapping_mul(32).wrapping_add(16) };
                    }
                }
                target.x = target.x.wrapping_add(crate::consts::CARDINAL_DIRECTION_XY[dir][0]);
                target.y = target.y.wrapping_add(crate::consts::CARDINAL_DIRECTION_XY[dir][1]);
                n += 1;
            }
            target.x = target.x.wrapping_sub(crate::consts::CARDINAL_DIRECTION_XY[dir][0]);
            target.y = target.y.wrapping_sub(crate::consts::CARDINAL_DIRECTION_XY[dir][1]);
            dir += 1;
        }
        target = bxy_sub(target, Xy { x: 1, y: 1 });
        width += 2;
    }
    bto_xy(region_center(g, source_region))
}

/// bwgame.h:10614-10708 (95 lines). C++: `bool pathfinder_find_next_short_path(pathfinder& pf) const`
pub fn pathfinder_find_next_short_path<M: Mem>(g: &mut GameState<'_, M>, pf: &mut Pathfinder) -> bool {
    pf.current_long_path_index = pf.current_long_path_index.wrapping_add(1);
    if pf.current_long_path_index >= pf.long_path_size {
        return false;
    }
    let mut source_region = pf.long_path[pf.current_long_path_index as usize];
    while source_region != pf.source_region {
        pf.current_long_path_index = pf.current_long_path_index.wrapping_add(1);
        if pf.current_long_path_index >= pf.long_path_size {
            return false;
        }
        source_region = pf.long_path[pf.current_long_path_index as usize];
    }
    let mut target = pf.destination;
    let mut is_near_destination = true;
    if pf.long_path_size - pf.current_long_path_index > 3 {
        target = bto_xy(region_center(g, pf.long_path[(pf.current_long_path_index + 2) as usize]));
        is_near_destination = false;
    }
    let mut target_region: RegionId = NIL;
    if pf.current_long_path_index != pf.long_path_size - 1 {
        target_region = pf.long_path[(pf.current_long_path_index + 1) as usize];
    } else {
        if source_region != pf.destination_region {
            pf.destination = pathfinder_adjust_destination(g, source_region, pf.destination);
            pf.is_stuck = true;
            is_near_destination = true;
            target_region = NIL;
        }
    }
    if is_near_destination {
        pf.target_unit = g.get(flingy::move_target_unit, pf.u);
        if pf.target_unit == NIL {
            let unit_bb = crate::common::unit_bounding_box(g, pf.u, pf.destination);
            let add = Xy { x: g.t.map.max_unit_width / 2 + 1, y: g.t.map.max_unit_height / 2 + 1 };
            let search_bb = Rect { from: bxy_sub(pf.destination, add), to: bxy_add(pf.destination, add) };
            let pfc = *pf;
            pf.target_unit = crate::unit_finder::find_unit_noexpand(g, search_bb, |g, u| {
                crate::collision_repulse::is_intersecting(g, unit_bb, crate::common::unit_sprite_bounding_box(g, u)) && pathfinder_unit_can_collide_with_2(g, &pfc, u)
            });
        }
        if pf.target_unit != NIL {
            if crate::common::unit_is_special_beacon(g, g.get(unit::unit_type, pf.target_unit)) {
                pf.target_unit = NIL;
            }
        }
        if pf.target_unit != NIL {
            pf.target_unit_bb = crate::common::unit_sprite_inner_bounding_box(g, pf.target_unit);
            let urow = crate::common::unit_row(g, g.get(unit::unit_type, pf.u));
            // dimensions.from = (dim_left, dim_up), dimensions.to = (dim_right, dim_down)
            let dim_from = Xy { x: urow.dim_left, y: urow.dim_up };
            let dim_to = Xy { x: urow.dim_right, y: urow.dim_down };
            pf.target_unit_bb.from = bxy_sub(pf.target_unit_bb.from, bxy_add(dim_to, Xy { x: 1, y: 1 }));
            pf.target_unit_bb.to = bxy_add(pf.target_unit_bb.to, bxy_add(dim_from, Xy { x: 1, y: 1 }));
            let mut is_goal = false;
            if pf.source.x == pf.target_unit_bb.from.x || pf.source.x == pf.target_unit_bb.to.x {
                if pf.source.y >= pf.target_unit_bb.from.y && pf.source.y <= pf.target_unit_bb.to.y {
                    is_goal = true;
                }
            }
            if pf.source.y == pf.target_unit_bb.from.y || pf.source.y == pf.target_unit_bb.to.y {
                if pf.source.x >= pf.target_unit_bb.from.x && pf.source.x <= pf.target_unit_bb.to.x {
                    is_goal = true;
                }
            }
            if is_goal {
                pf.short_path[0] = pf.source;
                pf.short_path_size = 1;
                pf.destination = pf.source;
                pf.current_short_path_index = 0;
                pf.destination_reached = true;
                pf.is_stuck = false;
                return true;
            }
        } else {
            pf.target_unit_bb = Rect { from: Xy { x: -32000, y: -32000 }, to: Xy { x: -32000, y: -32000 } };
            let adjusted_target = pathfinder_adjust_target_pos(g, pf.unit_bb, target);
            if adjusted_target.0 && adjusted_target.1 != target {
                target = adjusted_target.1;
                pf.destination = target;
            }
        }
    }
    pathfinder_find_short_path(g, pf, target, target_region);
    if pf.short_path_size != 0 {
        let last_path_pos = pf.short_path[(pf.short_path_size - 1) as usize];
        if pf.destination_reached {
            if is_near_destination || last_path_pos != target {
                pf.destination = last_path_pos;
            } else {
                pf.destination_reached = false;
            }
        } else {
            if target_region == NIL {
                pf.destination = last_path_pos;
                pf.destination_reached = true;
                pf.is_stuck = true;
            }
        }
        true
    } else {
        false
    }
}

/// bwgame.h:10710-10727 (18 lines). C++: `bool pathfinder_find_long_path(pathfinder& pf, xy from, xy to) const`
pub fn pathfinder_find_long_path_2<M: Mem>(g: &mut GameState<'_, M>, pf: &mut Pathfinder, from: Xy, to: Xy) -> bool {
    pf.source = from;
    pf.destination = to;
    pf.source_region = get_region_at(g, pf.source);
    pf.destination_region = get_region_at(g, pf.destination);
    pf.long_all_nodes_size = 0;
    pf.long_highest_open_size = 0;
    pf.destination_reached = false;
    pf.is_stuck = false;
    if pf.source_region == pf.destination_region {
        pf.long_path[0] = pf.source_region;
        pf.long_path_size = 1;
        pf.full_long_path_size = 1;
        pf.current_long_path_index = u32::MAX;
        true
    } else {
        pathfinder_find_long_path(g, pf)
    }
}

/// bwgame.h:10729-10749 (21 lines). C++: `bool pathfinder_find(pathfinder& pf, bool short_path_only = false)`
/// YIELD-ON-PATH SEAM (docs/gpu_engine_design.md section 4): this is the one entry the path kernel will serve.
/// Its inputs are `pf.{u, source, destination, consider_*}` plus frozen game state; its outputs are the
/// `Pathfinder` value (long_path, short_path, flags). `path_progress` is the only caller that consumes the result,
/// so the later split is: save `pf` request, yield, resume after this call with the filled `pf`.
pub fn pathfinder_find<M: Mem>(g: &mut GameState<'_, M>, pf: &mut Pathfinder, short_path_only: bool) -> bool {
    pf.source_region = get_region_at(g, pf.source);
    pf.destination_region = get_region_at(g, pf.destination);
    pf.unit_bb = crate::common::unit_type_inner_bounding_box(g, g.get(unit::unit_type, pf.u));
    pf.short_highest_open_size = 0;
    pf.short_all_nodes_size = 0;
    pf.long_all_nodes_size = 0;
    pf.long_highest_open_size = 0;
    pf.destination_reached = false;
    pf.is_stuck = false;
    if short_path_only {
        return pathfinder_find_next_short_path(g, pf);
    }
    if pf.source_region == pf.destination_region {
        pf.long_path[0] = pf.source_region;
        pf.long_path_size = 1;
        pf.full_long_path_size = 1;
        pf.current_long_path_index = u32::MAX;
        pathfinder_find_next_short_path(g, pf)
    } else {
        if !pathfinder_find_long_path(g, pf) {
            return false;
        }
        pathfinder_find_next_short_path(g, pf)
    }
}

/// bwgame.h:10751-10761 (11 lines). C++: `path_t* new_path()`
/// C++ grows `st.paths` to 1024; here slots are the fixed `PATH_CAP`. Running out raises `CapExceeded{Path}`
/// (and returns NIL like C++'s nullptr at 1024) instead of diverging silently.
pub fn new_path<M: Mem>(g: &mut GameState<'_, M>) -> PathId {
    // first-in-last-out free list of paths since last_collision_unit is reused
    let fl = list(game::free_paths, 0);
    if !g.list_empty(fl) {
        let r = g.list_front(fl);
        g.list_pop_front(fl, path::link);
        return r;
    }
    let n = g.get0(game::paths_allocated);
    if n >= PATH_CAP {
        g.fail(ErrorFlag::CapExceeded, CapKind::Path as u32);
        return NIL;
    }
    g.set0(game::paths_allocated, n + 1);
    n as PathId
}

/// bwgame.h:10763-10767 (5 lines). C++: `void free_path(unit_t* u)`
pub fn free_path<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let p = g.get(unit::path, u);
    if p == NIL {
        return;
    }
    free_path_2(g, p);
    g.set(unit::path, u, NIL);
}

/// bwgame.h:10769-10771 (3 lines). C++: `void free_path(path_t* path)`
pub fn free_path_2<M: Mem>(g: &mut GameState<'_, M>, path: PathId) {
    g.list_push_front(list(game::free_paths, 0), path::link, path);
}

/// bwgame.h:10773-10859 (87 lines). C++: `bool path_progress(unit_t* u, xy to, const unit_t* consider_collision_with_unit = nullptr, bool consider_collision_with_moving_units = false)`
pub fn path_progress<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, to: Xy, consider_collision_with_unit: UnitId, consider_collision_with_moving_units: bool) -> bool {
    let mut to = to;
    crate::common::u_unset_movement_flag(g, u, 0x40);
    crate::common::u_set_movement_flag(g, u, 0x10);
    let mut pf = Pathfinder::new();
    pf.consider_collision_with_unit = consider_collision_with_unit;
    pf.consider_collision_with_moving_units = consider_collision_with_moving_units;
    let mut find_new_path = true;
    let upath = g.get(unit::path, u);
    if upath != NIL {
        let idx = g.get(path::current_short_path_index, upath).wrapping_add(1);
        g.set(path::current_short_path_index, upath, idx);
        if idx < g.get(path::short_path_size, upath) as u32 {
            find_new_path = false;
        } else {
            pf.u = u;
            pf.source = sprite_pos(g, u);
            pf.destination = g.get_xy(path::destination, upath);
            // pf.long_path = std::move(u->path->long_path): move-assign is a swap with pf's empty vector, so the
            // path is left with size 0 (matters: create_single_step_path reads stale slots by size)
            let lsz = g.get(path::long_path_size, upath) as u32;
            let mut i = 0;
            while i < lsz {
                pf.long_path[i as usize] = g.get_at(path::long_path, upath, i);
                i += 1;
            }
            pf.long_path_size = lsz;
            g.set(path::long_path_size, upath, 0u8);
            pf.full_long_path_size = g.get(path::full_long_path_size, upath);
            pf.current_long_path_index = g.get(path::current_long_path_index, upath);
            let ssz = g.get(path::short_path_size, upath) as u32;
            let mut i = 0;
            while i < ssz {
                pf.short_path[i as usize] = path_short_at(g, upath, i);
                i += 1;
            }
            pf.short_path_size = ssz;
            g.set(path::short_path_size, upath, 0u8);
            pf.current_short_path_index = g.get(path::current_short_path_index, upath);
            free_path(g, u);
            if pf.current_long_path_index.wrapping_add(1) < pf.long_path_size {
                if pf.full_long_path_size == pf.long_path_size || pf.current_long_path_index.wrapping_add(4) < pf.long_path_size {
                    if pf.source != pf.destination {
                        if pathfinder_find(g, &mut pf, true) {
                            if pf.long_path_size != 0 && pf.short_path_size != 0 {
                                find_new_path = false;
                            }
                        }
                    }
                }
            }
        }
    }
    if find_new_path {
        pf.u = u;
        pf.source = sprite_pos(g, u);
        pf.destination = to;
        pathfinder_find(g, &mut pf, false);
        if pf.long_path_size == 0 || pf.short_path_size == 0 {
            return false;
        }
    }
    let mut p = g.get(unit::path, u);
    if p == NIL {
        if pf.destination_reached {
            if to != pf.destination {
                to = pf.destination;
                let mut move_target = to;
                let move_target_unit = g.get(flingy::move_target_unit, u);
                if move_target_unit != NIL && crate::common::u_movement_flag(g, move_target_unit, 2) {
                    let halt_distance = crate::flingy_movement::unit_halt_distance(g, u);
                    let d = crate::common::direction_xy(g, g.get(flingy::next_velocity_direction, move_target_unit), halt_distance.wrapping_mul(3));
                    let pos = bxy_add(sprite_pos(g, move_target_unit), bto_xy(d));
                    if crate::common::is_in_map_bounds_3(g, pos) {
                        move_target = pos;
                    }
                }
                crate::flingy_movement::set_flingy_move_target(g, u, move_target, NIL);
                g.set(flingy::move_target_unit, u, move_target_unit);
                crate::common::u_set_status_flag_2(g, u, crate::enums::unit_t::status_flag_immovable, pf.is_stuck);
            }
        }

        // keep the stored path within 48 waypoints/regions (path_t is a 50-entry record here)
        if (pf.long_path_size as usize + pf.short_path_size as usize * 2 + 2 - 1) / 2 * 2 > 48 {
            if pf.short_path_size >= 24 {
                pf.short_path_size = 23; // short_path.resize(23) (shrinks: size >= 24)
                pf.long_path_size = 1; // long_path.resize(1)
            } else {
                let n = (24 - pf.short_path_size) * 2;
                // resize(n): n <= current size by the condition above, so this only shrinks; grow value-inits to NIL
                let mut i = pf.long_path_size;
                while i < n {
                    pf.long_path[i as usize] = NIL;
                    i += 1;
                }
                pf.long_path_size = n;
            }
        }
        p = new_path(g);
        if p == NIL {
            return false;
        }
        g.set(path::delay, p, 0);
        let cf = g.get0(game::current_frame);
        g.set(path::creation_frame, p, cf);
        g.set(path::state_flags, p, 0);
        let lsz = pf.long_path_size;
        let mut i = 0;
        while i < lsz {
            g.set_at(path::long_path, p, i, pf.long_path[i as usize]);
            i += 1;
        }
        g.set(path::long_path_size, p, lsz as u8);
        g.set(path::full_long_path_size, p, pf.full_long_path_size);
        g.set(path::current_long_path_index, p, pf.current_long_path_index.min(lsz));
        let ssz = pf.short_path_size;
        let mut i = 0;
        while i < ssz {
            let w = pack_xy(pf.short_path[i as usize].x, pf.short_path[i as usize].y);
            g.set_at(path::short_path, p, i, w);
            i += 1;
        }
        g.set(path::short_path_size, p, ssz as u8);
        g.set(path::current_short_path_index, p, 0);

        g.set_xy(path::source, p, sprite_pos(g, u));
        g.set_xy(path::destination, p, to);

        g.set(unit::path, u, p);
    }
    // path->short_path.at(current_short_path_index): C++ throws out_of_range
    let csi = g.get(path::current_short_path_index, p);
    if csi >= g.get(path::short_path_size, p) as u32 {
        g.fail(ErrorFlag::Invariant, 10852);
        return false;
    }
    let next = path_short_at(g, p, csi);
    g.set_xy(path::next, p, next);
    if next == g.get_xy(flingy::move_target_pos, u) {
        crate::common::u_unset_movement_flag(g, u, 0x10);
    } else if bxy_len(bxy_sub(g.get_xy(path::destination, p), next)) < 16 {
        crate::common::u_set_movement_flag(g, u, 0x40);
    }
    true
}

/// bwgame.h:10861-10888 (28 lines). C++: `path_t* create_single_step_path(xy source, xy destination)`
pub fn create_single_step_path<M: Mem>(g: &mut GameState<'_, M>, source: Xy, destination: Xy) -> PathId {
    let p = new_path(g);
    if p == NIL {
        return NIL;
    }
    g.set(path::delay, p, 0);
    // creation_frame is not set here :(
    g.set(path::state_flags, p, 0);

    // long_path[0] is uninitialized here, so we reproduce the uninitialized behavior: a recycled path keeps its
    // old arrays (front-aligned here, circular in C++, same logical indices)
    if g.get(path::short_path_size, p) <= 1 {
        // long_path.resize(1): a new element is value-initialized (nullptr); an existing [0] is kept
        if g.get(path::long_path_size, p) == 0 {
            g.set_at(path::long_path, p, 0, NIL);
        }
        g.set(path::long_path_size, p, 1u8);
    } else {
        let index = path_short_at(g, p, 1).x; // (size_t)short_path[1].x
        if index >= 0 && (index as usize) < g.t.map.regions.len() {
            g.set_at(path::long_path, p, 0, index as RegionId);
        } else {
            g.set_at(path::long_path, p, 0, NIL);
        }
        g.set(path::long_path_size, p, 1u8);
    }

    g.set(path::full_long_path_size, p, 1);
    g.set(path::current_long_path_index, p, 0);
    g.set_at(path::short_path, p, 0, pack_xy(destination.x, destination.y));
    g.set(path::short_path_size, p, 1u8);
    g.set(path::current_short_path_index, p, 0);

    g.set_xy(path::source, p, source);
    g.set_xy(path::destination, p, destination);
    g.set_xy(path::next, p, destination);

    p
}

/// bwgame.h:10890-10906 (17 lines). C++: `bool unit_path_to(unit_t* u, xy to, const unit_t* consider_collision_with_unit = nullptr, bool consider_collision_with_moving_units = false)`
pub fn unit_path_to<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, to: Xy, consider_collision_with_unit: UnitId, consider_collision_with_moving_units: bool) -> bool {
    #[cfg(feature = "profile")]
    let _pg = crate::prof::Sub::new(crate::prof::Subs::PathTo);
    if is_moving_along_path(g, u) {
        return true;
    }
    if !crate::common::u_ground_unit(g, u) {
        crate::flingy_movement::set_unit_move_target(g, u, to);
        free_path(g, u);
        let spos = sprite_pos(g, u);
        let sp = create_single_step_path(g, spos, to);
        g.set(unit::path, u, sp);
        if sp == NIL {
            return false;
        }
        return true;
    }
    if !path_progress(g, u, to, consider_collision_with_unit, consider_collision_with_moving_units) {
        return false;
    }
    let p = g.get(unit::path, u);
    let pnext = g.get_xy(path::next, p);
    crate::flingy_movement::set_next_target_waypoint(g, u, pnext);
    if g.get_xy(flingy::next_movement_waypoint, u) != pnext {
        g.set_xy(flingy::next_movement_waypoint, u, pnext);
        crate::common::u_set_movement_flag(g, u, 1);
    }
    true
}

/// bwgame.h:10908-10931 (24 lines). C++: `bool unit_update_path_movement_state(unit_t* u, bool allow_new_path)`
pub fn unit_update_path_movement_state<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, allow_new_path: bool) -> bool {
    #[cfg(feature = "profile")]
    let _pg = crate::prof::Sub::new(crate::prof::Subs::PathState);
    use crate::enums::movement_states as ms;
    if crate::common::unit_is_at_move_target(g, u) || crate::common::u_movement_flag(g, u, 4) {
        g.set(unit::movement_state, u, ms::UM_AtMoveTarget);
        return true;
    }
    if crate::common::u_collision(g, u) && crate::common::u_ground_unit(g, u) {
        free_path(g, u); // `if (u->path) { free_path(u->path); u->path = nullptr; }`
        g.set(unit::movement_state, u, ms::UM_CheckIllegal);
        return true;
    }
    let mut next_movement_state = ms::UM_AnotherPath;
    let p = g.get(unit::path, u);
    if !allow_new_path || p != NIL {
        if p == NIL || (!g.get(path::state_flags, p)) & 1 != 0 {
            return false;
        }
        next_movement_state = ms::UM_NewMoveTarget;
    }
    let st = g.get(unit::movement_state, u);
    if st >= ms::UM_FixCollision && st <= ms::UM_TerrainSlide {
        next_movement_state = ms::UM_TurnAndStart;
    }
    g.set(unit::movement_state, u, next_movement_state);
    true
}

/// bwgame.h:13535-13548 (14 lines). C++: `bool unit_can_move_from_to_region(int owner, const regions_t::region* from, const regions_t::region* to)`
pub fn unit_can_move_from_to_region<M: Mem>(g: &mut GameState<'_, M>, owner: i32, from: RegionId, to: RegionId) -> bool {
    if from == to {
        return true;
    }
    if owner >= 8 {
        return true;
    }
    if region_row(g, from).group_index != region_row(g, to).group_index {
        return false;
    }
    let from_group = region_row(g, from).group_index;
    let wn = region_row(g, to).walkable_n;
    let mut i = 0;
    while i < wn {
        let r = region_walkable_neighbor(g, to, i);
        if r == from {
            return true;
        }
        if region_row(g, r).group_index == from_group {
            return true;
        }
        i += 1;
    }
    let nn = region_row(g, to).non_walkable_n;
    let mut i = 0;
    while i < nn {
        let r = region_non_walkable_neighbor(g, to, i);
        if r == 0 {
            // `r == &regions.front()`
            i += 1;
            continue;
        }
        if r == to {
            return true;
        }
        i += 1;
    }
    false
}
