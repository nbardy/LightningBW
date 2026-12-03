// Included into pathfinding.rs (shares its imports). Port of bwgame.h:9421-10560 `pathfinder_find_short_path`.
//
// Fixed-size replacements for the C++ heap containers (all on the lane's stack/private memory; overflow of any
// cap that C++ does NOT itself bound sets `ErrorFlag::CapExceeded` and aborts the search; never silent):
//   open            static_vector<node_t*,150>  -> [u16;150]   (C++ cap, exact)
//   all_nodes       static_vector<node_t,250>   -> [SpNode;250] (C++ cap, exact)
//   neighbors       static_vector<neighbor,32>  -> [SpNeighbor;32] (C++ cap, exact; visit_area pushes unchecked in C++)
//   pf_area_visited a_vector<visited>, C++ stops inserting at 128+1 entries -> [SpVisited;129] (exact)
//   visited.y       a_vector<pair>, C++ stops inserting at 10 entries       -> [[i32;2];10]   (exact)
//   local_edges     a_vector<contour> x4 (unbounded in C++)  -> 128 per direction (window is 128x128 px)
//   visited_areas   a_vector<rect> (<= 2 per direction = 8 per generate) -> 16
// Pointers into local_edges / all_nodes become indices; `-1` / `NIL` is nullptr.

use crate::tables::ContourRow;

/// Per-map buckets of contour indices by cross-axis extent (`skip`, built by `owned::Assets`). Direction `d` scans
/// contours sorted by `v[0]` and keeps those with `v[1] + inf <= hi && v[2] + inf2 >= lo`, where `inf`/`inf2` are
/// unit dimensions of magnitude <= `d`. Contour `i` is listed (in index order) in every bucket of `1 << SHIFT` px
/// that meets `[min(v1, v2) - d, max(v1, v2) + d]`; any contour passing the test meets `[lo, hi]` inside that
/// interval, so it is listed in a bucket that `[lo, hi]` touches.
#[cfg(not(feature = "skip"))]
pub struct ContourIndex;
#[cfg(feature = "skip")]
#[derive(Default)]
pub struct ContourIndex {
    pub d: i32,
    pub buckets: [std::vec::Vec<std::vec::Vec<u32>>; 4],
    /// the contours the buckets list
    source: [std::vec::Vec<ContourRow>; 4],
}
#[cfg(feature = "skip")]
impl ContourIndex {
    /// 256 px: a short-path window is at most 129 px wide, so it touches at most two buckets.
    pub const SHIFT: i32 = 8;
    fn max_dim(units: &[crate::tables::UnitRow]) -> i32 {
        units.iter().fold(0, |d, u| d.max(u.dim_left.abs()).max(u.dim_up.abs()).max(u.dim_right.abs()).max(u.dim_down.abs()))
    }
    /// Does this index still cover exactly `contours` and every unit dimension in `units`?
    pub fn built_for(&self, contours: &[std::vec::Vec<ContourRow>; 4], units: &[crate::tables::UnitRow]) -> bool {
        self.d >= Self::max_dim(units) && self.source.iter().zip(contours).all(|(a, b)| {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.v == b.v && a.dir == b.dir && a.flags == b.flags)
        })
    }
    pub fn build(contours: &[std::vec::Vec<ContourRow>; 4], units: &[crate::tables::UnitRow]) -> Self {
        let d = Self::max_dim(units);
        let mut ci = ContourIndex { d, buckets: Default::default(), source: contours.clone() };
        for (k, cs) in contours.iter().enumerate() {
            let b = &mut ci.buckets[k];
            for (i, c) in cs.iter().enumerate() {
                let (a, z) = (c.v[1].min(c.v[2]) - d, c.v[1].max(c.v[2]) + d);
                let (ba, bz) = ((a.max(0) >> Self::SHIFT) as usize, (z.max(0) >> Self::SHIFT) as usize);
                if b.len() <= bz {
                    b.resize(bz + 1, std::vec::Vec::new());
                }
                for bk in ba..=bz {
                    b[bk].push(i as u32);
                }
            }
        }
        ci
    }
}

const SP_LOCAL_EDGE_CAP: usize = 128;
const SP_NEIGHBOR_CAP: usize = 32;
const SP_VISITED_AREA_CAP: usize = 16;
const SP_AREA_X_CAP: usize = 129;
const SP_AREA_Y_CAP: usize = 10;
const SP_OPEN_CAP: usize = 150;
const SP_NODE_CAP: usize = 250;

#[derive(Clone, Copy)]
struct SpNeighbor {
    pos: Xy,
    flags: i32,
    is_goal: bool,
}
#[derive(Clone, Copy)]
struct SpVisited {
    x: i32,
    n: u8,
    /// (first, second) pairs
    y: [[i32; 2]; SP_AREA_Y_CAP],
}
#[derive(Clone, Copy)]
struct SpNode {
    prev: u16,
    pos: Xy,
    total_cost: Fp8,
    estimated_remaining_cost: Fp8,
    estimated_final_cost: Fp8,
    is_goal: bool,
    depth: i32,
    directional_flags: i32,
    region: RegionId,
    is_target_region: bool,
    is_neighbor_region: bool,
    visited: bool,
}
impl SpNode {
    const fn new() -> Self {
        SpNode {
            prev: NIL,
            pos: Xy { x: 0, y: 0 },
            total_cost: 0,
            estimated_remaining_cost: 0,
            estimated_final_cost: 0,
            is_goal: false,
            depth: 0,
            directional_flags: 0,
            region: NIL,
            is_target_region: false,
            is_neighbor_region: false,
            visited: false,
        }
    }
}

/// `pf_search w` plus the `pf_area_visited` structure and the lambdas that only touch them.
struct SpW {
    target_unit: UnitId,
    inner: [i32; 4],
    outer: [i32; 4],
    target_unit_bb: Rect,
    target: Xy,
    has_found_goal: bool,
    cur_pos: Xy,
    cur_pos_max: Xy,
    cur_pos_min: Xy,
    le: [[ContourRow; SP_LOCAL_EDGE_CAP]; 4],
    le_len: [usize; 4],
    /// index into `le[k]` of `nearest_edge[k]`, -1 = nullptr
    ne: [i32; 4],
    nb: [SpNeighbor; SP_NEIGHBOR_CAP],
    nb_len: usize,
    va: [Rect; SP_VISITED_AREA_CAP],
    va_len: usize,
    av: [SpVisited; SP_AREA_X_CAP + 1],
    av_len: usize,
    /// a fixed cap was hit (C++ would have had unbounded or UB behaviour); caller raises CapExceeded
    ovf: bool,
}

#[inline(always)]
fn sp_cf(c: &ContourRow) -> i32 {
    c.flags as i32
}

impl SpW {
    #[inline(always)]
    fn inf(&self, flags: u32) -> i32 {
        self.inner[(flags & 3) as usize]
    }
    #[inline(always)]
    fn inf2(&self, flags: u32) -> i32 {
        self.inner[((flags >> 2) & 3) as usize]
    }
    fn expand_inner(&self, mut c: ContourRow) -> ContourRow {
        c.v[0] += self.inner[(c.dir & 3) as usize];
        c.v[1] += self.inner[(c.flags & 3) as usize];
        c.v[2] += self.inner[((c.flags >> 2) & 3) as usize];
        c
    }
    fn expand_outer(&self, mut c: ContourRow) -> ContourRow {
        c.v[0] += self.outer[(c.dir & 3) as usize];
        c.v[1] += self.outer[(c.flags & 3) as usize];
        c.v[2] += self.outer[((c.flags >> 2) & 3) as usize];
        c
    }

    /// `std::upper_bound` over `av[..av_len].x` (first element with `x < av.x`). `pf_area_visited` is strictly
    /// increasing in x (every insert goes at its upper bound), so a binary search equals C++'s linear one.
    #[inline(always)]
    fn av_upper_bound(&self, x: i32) -> usize {
        pp(&self.av, self.av_len, |a| !(x < a.x))
    }

    // bwgame.h:9582 pf_remove_visited_flags
    fn remove_visited_flags(&self, pos: Xy, flags: i32) -> i32 {
        // upper_bound over x: first element with pos.x < b.x; then --cur
        let ub = self.av_upper_bound(pos.x);
        let cur = if ub > 0 { ub - 1 } else { 0 }; // (saturating_sub is not implemented in rust-gpu)
        let c = &self.av[cur];
        let mut i = 0usize;
        while i < c.n as usize {
            if pos.y <= c.y[i][1] {
                break;
            }
            i += 1;
        }
        if i == c.n as usize {
            return flags;
        }
        let mut mask = 0;
        if pos.y <= c.y[i][0] {
            mask |= 0x19;
        }
        if pos.y >= c.y[i][1] {
            mask |= 0x46;
        }
        if pos.x == c.x {
            mask |= 0x8c;
            if cur != 0 {
                let p = &self.av[cur - 1];
                let mut j = 0usize;
                while j < p.n as usize {
                    if pos.y <= p.y[j][1] {
                        break;
                    }
                    j += 1;
                }
                if j != p.n as usize {
                    if pos.y >= p.y[j][0] && pos.y <= p.y[j][1] {
                        mask &= 0x7f;
                        if pos.y > p.y[j][0] {
                            mask &= 0xf7;
                        }
                        if pos.y < p.y[j][1] {
                            mask &= 0xfb;
                        }
                    }
                }
            }
        }
        // `next` always exists: the sentinel at map_width is the last element
        if cur + 1 < self.av_len {
            let nx = &self.av[cur + 1];
            if pos.x == nx.x - 1 {
                mask |= 0x23;
                let mut j = 0usize;
                while j < nx.n as usize {
                    if pos.y <= nx.y[j][1] {
                        break;
                    }
                    j += 1;
                }
                if j != nx.n as usize {
                    if pos.y >= nx.y[j][0] && pos.y <= nx.y[j][1] {
                        mask &= 0xdf;
                        if pos.y > nx.y[j][0] {
                            mask &= 0xfe;
                        }
                        if pos.y < nx.y[j][1] {
                            mask &= 0xfd;
                        }
                    }
                }
            }
        }
        flags & mask
    }

    // bwgame.h:9612 merge_local_edge: merge contour `c` into le[n][i]
    fn merge_local_edge(&mut self, n: usize, i: usize, c: &ContourRow) -> bool {
        let e = self.le[n][i];
        if c.v[1] + self.inf(c.flags) <= e.v[2] + self.inf2(e.flags) {
            if c.v[2] + self.inf2(c.flags) >= e.v[1] + self.inf(e.flags) - 1 {
                if c.v[1] < e.v[1] {
                    self.le[n][i].v[1] = c.v[1];
                }
                if c.v[2] > e.v[2] {
                    self.le[n][i].v[2] = c.v[2];
                }
                return true;
            }
        }
        false
    }
    fn insert_edge(&mut self, n: usize, at: usize, c: ContourRow) {
        let len = self.le_len[n];
        if len == SP_LOCAL_EDGE_CAP {
            self.ovf = true;
            return;
        }
        let mut k = len;
        while k > at {
            self.le[n][k] = self.le[n][k - 1];
            k -= 1;
        }
        self.le[n][at] = c;
        self.le_len[n] = len + 1;
    }
    // bwgame.h:9622 pf_add_local_edge
    fn add_local_edge(&mut self, n: usize, c: ContourRow) {
        let len = self.le_len[n];
        // lower_bound by v[0]
        let mut i = pp(&self.le[n], len, |e| e.v[0] < c.v[0]);
        while i != len && self.le[n][i].v[0] == c.v[0] {
            if self.merge_local_edge(n, i, &c) {
                return;
            }
            let e = self.le[n][i];
            if c.v[1] + self.inf(c.flags) <= e.v[2] + self.inf2(e.flags) {
                break;
            }
            i += 1;
        }
        self.insert_edge(n, i, c);
    }
    // bwgame.h:9636 pf_push_back_local_edge
    fn push_back_local_edge(&mut self, n: usize, c: ContourRow) {
        let len = self.le_len[n];
        if len != 0 && self.le[n][len - 1].v[0] == c.v[0] {
            if self.merge_local_edge(n, len - 1, &c) {
                return;
            }
            let e = self.le[n][len - 1];
            if c.v[1] + self.inf(c.flags) <= e.v[2] + self.inf2(e.flags) {
                self.insert_edge(n, len - 1, c);
            } else {
                self.insert_edge(n, len, c);
            }
        } else {
            self.insert_edge(n, len, c);
        }
    }

    // bwgame.h:9647 pf_add_local_terrain
    fn add_local_terrain(&mut self, contours: &[crate::tables::Tab<'_, ContourRow>; 4], #[allow(unused)] ci: Option<&ContourIndex>) {
        #[cfg(feature = "skip")]
        if let Some(ci) = ci {
            if self.add_local_terrain_indexed(contours, ci) {
                return;
            }
        }
        let (cp, cmax, cmin) = (self.cur_pos, self.cur_pos_max, self.cur_pos_min);
        let inn = self.inner;
        // dir 0
        let c0 = contours[0];
        let mut i = c0.partition_point(|c| c.v[0] < cmin.y - inn[0] - 1);
        while i < c0.len() {
            let c = c0.at(i);
            if c.v[0] > cp.y - inn[0] - 1 {
                break;
            }
            if c.v[1] + self.inf(c.flags) <= cmax.x {
                if c.v[2] + self.inf2(c.flags) >= cmin.x {
                    self.push_back_local_edge(0, c);
                }
            }
            i += 1;
        }
        // dir 1 (upper_bound)
        let c1 = contours[1];
        let mut i = c1.partition_point(|c| !(cp.x - inn[1] < c.v[0]));
        while i < c1.len() {
            let c = c1.at(i);
            if c.v[0] > cmax.x - inn[1] + 1 {
                break;
            }
            if c.v[1] + self.inf(c.flags) <= cmax.y {
                if c.v[2] + self.inf2(c.flags) >= cmin.y {
                    self.push_back_local_edge(1, c);
                }
            }
            i += 1;
        }
        // dir 2 (upper_bound)
        let c2 = contours[2];
        let mut i = c2.partition_point(|c| !(cp.y - inn[2] < c.v[0]));
        while i < c2.len() {
            let c = c2.at(i);
            if c.v[0] > cmax.y - inn[2] + 1 {
                break;
            }
            if c.v[1] + self.inf(c.flags) <= cmax.x {
                if c.v[2] + self.inf2(c.flags) >= cmin.x {
                    self.push_back_local_edge(2, c);
                }
            }
            i += 1;
        }
        // dir 3
        let c3 = contours[3];
        let mut i = c3.partition_point(|c| c.v[0] < cmin.x - inn[3] - 1);
        while i < c3.len() {
            let c = c3.at(i);
            if c.v[0] > cp.x - inn[3] - 1 {
                break;
            }
            if c.v[1] + self.inf(c.flags) <= cmax.y {
                if c.v[2] + self.inf2(c.flags) >= cmin.y {
                    self.push_back_local_edge(3, c);
                }
            }
            i += 1;
        }
    }

    /// `skip`: `add_local_terrain` visiting only the contours of the (at most two) cross-axis buckets the window
    /// touches. Same start index, same overlap test, same break, same order (bucket lists are in table order and
    /// are merged), and a contour outside those buckets cannot pass the overlap test (ContourIndex). Returns false,
    /// having pushed nothing, when a precondition fails (the caller then scans).
    #[cfg(feature = "skip")]
    fn add_local_terrain_indexed(&mut self, contours: &[crate::tables::Tab<'_, ContourRow>; 4], ci: &ContourIndex) -> bool {
        let (cp, cmax, cmin) = (self.cur_pos, self.cur_pos_max, self.cur_pos_min);
        let inn = self.inner;
        let mut k = 0;
        while k < 4 {
            if inn[k] > ci.d || inn[k] < -ci.d {
                return false;
            }
            k += 1;
        }
        // (start predicate, last v[0], cross-axis window) per direction, as in the scan
        let lo_hi = [(cmin.x, cmax.x), (cmin.y, cmax.y), (cmin.x, cmax.x), (cmin.y, cmax.y)];
        let mut d = 0;
        while d < 4 {
            let (lo, hi) = lo_hi[d];
            if lo < 0 || hi < lo || (hi >> ContourIndex::SHIFT) - (lo >> ContourIndex::SHIFT) > 1 {
                return false;
            }
            d += 1;
        }
        let mut d = 0;
        while d < 4 {
            let c = contours[d];
            let (start, last) = match d {
                0 => (c.partition_point(|c| c.v[0] < cmin.y - inn[0] - 1), cp.y - inn[0] - 1),
                1 => (c.partition_point(|c| !(cp.x - inn[1] < c.v[0])), cmax.x - inn[1] + 1),
                2 => (c.partition_point(|c| !(cp.y - inn[2] < c.v[0])), cmax.y - inn[2] + 1),
                _ => (c.partition_point(|c| c.v[0] < cmin.x - inn[3] - 1), cp.x - inn[3] - 1),
            };
            let (lo, hi) = lo_hi[d];
            let (b0, b1) = ((lo >> ContourIndex::SHIFT) as usize, (hi >> ContourIndex::SHIFT) as usize);
            let empty: &[u32] = &[];
            let bl = &ci.buckets[d];
            let la: &[u32] = if b0 < bl.len() { &bl[b0] } else { empty };
            let lb: &[u32] = if b1 != b0 && b1 < bl.len() { &bl[b1] } else { empty };
            let (mut ia, mut ib) = (la.partition_point(|&i| (i as usize) < start), lb.partition_point(|&i| (i as usize) < start));
            loop {
                let a = if ia < la.len() { la[ia] } else { u32::MAX };
                let b = if ib < lb.len() { lb[ib] } else { u32::MAX };
                let i = if a <= b { a } else { b };
                if i == u32::MAX {
                    break;
                }
                if a == i {
                    ia += 1;
                }
                if b == i {
                    ib += 1;
                }
                let e = c.at(i as usize);
                if e.v[0] > last {
                    break;
                }
                if e.v[1] + self.inf(e.flags) <= hi && e.v[2] + self.inf2(e.flags) >= lo {
                    self.push_back_local_edge(d, e);
                }
            }
            d += 1;
        }
        true
    }

    // bwgame.h:9690 pf_add_local_units
    fn add_local_units<M: Mem>(&mut self, g: &mut GameState<'_, M>, pf: &mut Pathfinder) {
        let (cp, cmax, cmin) = (self.cur_pos, self.cur_pos_max, self.cur_pos_min);
        let inn = self.inner;
        let ylen = g.get0(game::finder_y_len);
        let xlen = g.get0(game::finder_x_len);
        // dir 0, y axis
        let mut i = sp_finder_lower_bound(g, true, ylen, cmin.y - inn[0] - 1);
        while i < ylen {
            let u = g.get_at(finder::y_unit, 0u32, i);
            let value = g.get_at(finder::y_value, 0u32, i);
            let bb = g.get_rect(unit::unit_finder_bounding_box, u);
            if value >= cp.y - inn[0] {
                break;
            }
            if value == bb.to.y {
                let c = ContourRow { v: [bb.to.y, bb.from.x, bb.to.x], dir: 0, flags: 0x3d };
                if c.v[1] + inn[1] <= cmax.x && c.v[2] + inn[3] >= cmin.x {
                    if u == self.target_unit || pathfinder_unit_can_collide_with_2(g, pf, u) {
                        self.add_local_edge(0, c);
                    }
                }
            }
            i += 1;
        }
        // dir 1, x axis
        let mut i = sp_finder_lower_bound(g, false, xlen, cp.x - inn[1]);
        while i < xlen {
            let u = g.get_at(finder::x_unit, 0u32, i);
            let value = g.get_at(finder::x_value, 0u32, i);
            let bb = g.get_rect(unit::unit_finder_bounding_box, u);
            if value > cmax.x - inn[1] + 1 {
                break;
            }
            if value == bb.from.x {
                let c = ContourRow { v: [bb.from.x, bb.from.y, bb.to.y], dir: 1, flags: 0x32 };
                if c.v[1] + inn[2] <= cmax.y && c.v[2] + inn[0] >= cmin.y {
                    if u == self.target_unit || pathfinder_unit_can_collide_with_2(g, pf, u) {
                        self.add_local_edge(1, c);
                    }
                }
            }
            i += 1;
        }
        // dir 2, y axis
        let mut i = sp_finder_lower_bound(g, true, ylen, cp.y - inn[2]);
        while i < ylen {
            let u = g.get_at(finder::y_unit, 0u32, i);
            let value = g.get_at(finder::y_value, 0u32, i);
            let bb = g.get_rect(unit::unit_finder_bounding_box, u);
            if value > cmax.y - inn[2] + 1 {
                break;
            }
            if value == bb.from.y {
                let c = ContourRow { v: [bb.from.y, bb.from.x, bb.to.x], dir: 2, flags: 0x3d };
                if c.v[1] + inn[1] <= cmax.x && c.v[2] + inn[3] >= cmin.x {
                    if u == self.target_unit || pathfinder_unit_can_collide_with_2(g, pf, u) {
                        self.add_local_edge(2, c);
                    }
                }
            }
            i += 1;
        }
        // dir 3, x axis
        let mut i = sp_finder_lower_bound(g, false, xlen, cmin.x - inn[3] - 1);
        while i < xlen {
            let u = g.get_at(finder::x_unit, 0u32, i);
            let value = g.get_at(finder::x_value, 0u32, i);
            let bb = g.get_rect(unit::unit_finder_bounding_box, u);
            if value >= cp.x - inn[3] {
                break;
            }
            if value == bb.to.x {
                let c = ContourRow { v: [bb.to.x, bb.from.y, bb.to.y], dir: 3, flags: 0x32 };
                if c.v[1] + inn[2] <= cmax.y && c.v[2] + inn[0] >= cmin.y {
                    if u == self.target_unit || pathfinder_unit_can_collide_with_2(g, pf, u) {
                        self.add_local_edge(3, c);
                    }
                }
            }
            i += 1;
        }
    }

    // bwgame.h:9715 pf_local_edges_find; returns index into le[dir] or -1
    fn find(&self, dir: usize, v: i32, v0: i32, v1: i32, v2: i32) -> i32 {
        let len = self.le_len[dir];
        let e = &self.le[dir];
        let inn = self.inner[dir];
        if dir == 0 || dir == 3 {
            // upper_bound, then walk backwards
            let mut i = pp(e, len, |c| !(v - inn < c.v[0]));
            while i != 0 {
                i -= 1;
                let c = &e[i];
                if c.v[0] + inn < v2 {
                    break;
                }
                if core::cmp::max(c.v[1] + self.inf(c.flags), v0) <= core::cmp::min(c.v[2] + self.inf2(c.flags), v1) {
                    return i as i32;
                }
            }
        } else {
            let mut i = pp(e, len, |c| c.v[0] < v - inn);
            while i < len {
                let c = &e[i];
                if c.v[0] + inn > v2 {
                    break;
                }
                if core::cmp::max(c.v[1] + self.inf(c.flags), v0) <= core::cmp::min(c.v[2] + self.inf2(c.flags), v1) {
                    return i as i32;
                }
                i += 1;
            }
        }
        -1
    }

    // bwgame.h:9760 pf_add_neighbor
    fn an<M: Mem>(&mut self, g: &GameState<'_, M>, x: i32, y: i32, flags: i32) {
        let pos = Xy { x, y };
        let mut flags = flags;
        if !crate::common::is_in_map_bounds_3(g, pos) {
            return;
        }
        if pos == self.cur_pos {
            return;
        }
        let mut is_goal = false;
        if self.target_unit != NIL {
            let bb = self.target_unit_bb;
            if pos.x == bb.from.x || pos.x == bb.to.x {
                if pos.y >= bb.from.y && pos.y <= bb.to.y {
                    is_goal = true;
                }
            }
            if pos.y == bb.from.y || pos.y == bb.to.y {
                if pos.x >= bb.from.x && pos.x <= bb.to.x {
                    is_goal = true;
                }
            }
        }
        if pos == self.target {
            is_goal = true;
        }
        if is_goal {
            flags = 0xff;
            self.has_found_goal = true;
        }
        if self.nb_len < 32 {
            if is_goal || self.nb_len == 0 {
                self.nb[self.nb_len] = SpNeighbor { pos, flags, is_goal };
                self.nb_len += 1;
            } else {
                let mut k = 0;
                while k < self.nb_len && self.nb[k].pos != pos {
                    k += 1;
                }
                if k != self.nb_len {
                    self.nb[k].flags &= flags;
                } else {
                    self.nb[self.nb_len] = SpNeighbor { pos, flags, is_goal };
                    self.nb_len += 1;
                }
            }
        }
    }

    // bwgame.h:9795 visit_area
    fn visit_area(&mut self, from_x: i32, from_y: i32, to_x: i32, to_y: i32) {
        let (mut from_x, mut from_y, mut to_x, mut to_y) = (from_x, from_y, to_x, to_y);
        if to_x < from_x {
            core::mem::swap(&mut from_x, &mut to_x);
        }
        if to_y < from_y {
            core::mem::swap(&mut from_y, &mut to_y);
        }
        if self.target.x >= from_x && self.target.x <= to_x {
            if self.target.y >= from_y && self.target.y <= to_y {
                // C++ static_vector::push_back without a size check; 32 is its hard cap
                if self.nb_len >= SP_NEIGHBOR_CAP {
                    self.ovf = true;
                } else {
                    self.nb[self.nb_len] = SpNeighbor { pos: self.target, flags: 0xff, is_goal: true };
                    self.nb_len += 1;
                }
                self.has_found_goal = true;
            }
        }
        if self.va_len >= SP_VISITED_AREA_CAP {
            self.ovf = true;
            return;
        }
        self.va[self.va_len] = Rect { from: Xy { x: from_x, y: from_y }, to: Xy { x: to_x, y: to_y } };
        self.va_len += 1;
    }

    // bwgame.h:9809 add_neighbors (always returns false in C++)
    fn add_neighbors<M: Mem>(&mut self, g: &GameState<'_, M>, n: i32) -> bool {
        let mut c = ContourRow::default();
        let mut pos = self.cur_pos;
        let mut pos_max = self.cur_pos_max;
        let mut pos_min = self.cur_pos_min;
        if n == 0 {
            if pos.x < pos_max.x {
                let xval = pos_max.x;
                let mut yval = pos_min.y;
                let mut edge_y = pos_min.y;
                if self.ne[1] >= 0 {
                    let e = self.le[1][self.ne[1] as usize];
                    edge_y = e.v[1] + self.inf(e.flags) - 1;
                    if edge_y > yval {
                        yval = edge_y;
                    }
                }
                let mut flags = 0x3b;
                let mut i = self.find(0, pos.y - 1, pos.x, xval, yval - 1);
                if i >= 0 {
                    c = self.expand_outer(self.le[0][i as usize]);
                    yval = c.v[0];
                    if xval == c.v[2] {
                        if sp_cf(&c) & 0x20 != 0 {
                            flags = 0x33;
                        } else {
                            flags = 0;
                        }
                    } else if xval < c.v[2] {
                        flags = 0x22;
                    }
                }
                if self.ne[1] >= 0 {
                    flags &= 0xfd;
                    if edge_y < yval {
                        flags &= 0xde;
                    }
                }
                if yval >= pos.y {
                    flags |= 0x44;
                } else {
                    self.an(g, xval, pos.y, 0xe7);
                }
                self.an(g, xval, yval, flags);
                if yval == pos_min.y {
                    self.an(g, pos.x, yval, 0xdd);
                }
                if i >= 0 {
                    if xval > c.v[2] {
                        self.an(g, c.v[2], c.v[0], 0x11);
                    }
                    loop {
                        if c.v[1] < pos.x {
                            pos_max.x = pos.x;
                            break;
                        }
                        pos_max.x = c.v[1];
                        self.an(g, c.v[1], c.v[0], 0x18);
                        if i == 0 {
                            break;
                        }
                        i -= 1;
                        c = self.expand_outer(self.le[0][i as usize]);
                        if c.v[0] != yval {
                            break;
                        }
                        if c.v[2] < pos.x {
                            break;
                        }
                        if c.v[2] <= xval {
                            self.an(g, c.v[2], c.v[0], 0x11);
                        }
                    }
                }
                self.visit_area(pos.x, pos.y, xval, yval);
                pos.y = yval;
            }
            if pos.y > pos_min.y {
                let mut xval = pos_max.x;
                let yval = pos_min.y;
                // (sic) C++ initialises edge_x from pos_min.y
                let mut edge_x = pos_min.y;
                if self.ne[0] >= 0 {
                    let e = self.le[0][self.ne[0] as usize];
                    edge_x = e.v[2] + self.inf2(e.flags) + 1;
                    if edge_x < xval {
                        xval = edge_x;
                    }
                }
                let mut flags = 0x3b;
                let mut i = self.find(1, pos.x + 1, yval, pos.y, xval + 1);
                if i >= 0 {
                    c = self.expand_outer(self.le[1][i as usize]);
                    xval = c.v[0];
                    if yval == c.v[1] {
                        if sp_cf(&c) & 0x10 != 0 {
                            flags = 0x39;
                        } else {
                            flags = 0;
                        }
                    } else if yval > c.v[1] {
                        flags = 0x18;
                    }
                }
                if self.ne[0] >= 0 {
                    flags &= 0xf7;
                    if edge_x > xval {
                        flags &= 0xde;
                    }
                }
                if xval <= pos.x {
                    flags |= 0x84;
                } else {
                    self.an(g, pos.x, yval, 0xdd);
                }
                self.an(g, xval, yval, flags);
                if xval < pos_max.x {
                    self.an(g, xval, pos.y, 1);
                }
                if i >= 0 {
                    if yval < c.v[1] {
                        self.an(g, c.v[0], c.v[1], 0x21);
                    }
                    while c.v[2] <= pos.y {
                        self.an(g, c.v[0], c.v[2], 0x22);
                        if i as usize == self.le_len[1] - 1 {
                            break;
                        }
                        i += 1;
                        c = self.expand_outer(self.le[1][i as usize]);
                        if c.v[0] != xval || c.v[1] > pos.y {
                            self.an(g, xval, pos.y, 0x21);
                            break;
                        }
                        if c.v[1] >= yval {
                            self.an(g, c.v[0], c.v[1], 0x21);
                        }
                    }
                }
                self.visit_area(pos.x, pos.y, xval, yval);
            }
            return false;
        } else if n == 1 {
            if pos.x < pos_max.x {
                let xval = pos_max.x;
                let mut yval = pos_max.y;
                let mut edge_y = pos_max.y;
                if self.ne[1] >= 0 {
                    let e = self.le[1][self.ne[1] as usize];
                    edge_y = e.v[2] + self.inf2(e.flags) + 1;
                    if edge_y < yval {
                        yval = edge_y;
                    }
                }
                let mut flags = 0x67;
                let mut i = self.find(2, pos.y + 1, pos.x, xval, yval + 1);
                if i >= 0 {
                    c = self.expand_outer(self.le[2][i as usize]);
                    if pos.x < c.v[1] {
                        self.an(g, c.v[1], c.v[0], 0x44);
                    }
                    yval = c.v[0];
                    pos_max.x = c.v[1];
                    while c.v[2] < xval {
                        self.an(g, c.v[2], c.v[0], 0x42);
                        if i as usize == self.le_len[2] - 1 {
                            break;
                        }
                        i += 1;
                        let ic = self.expand_inner(self.le[2][i as usize]);
                        if ic.v[0] - 1 != yval {
                            break;
                        }
                        if ic.v[1] - 1 >= xval {
                            break;
                        }
                        c = self.expand_outer(self.le[2][i as usize]);
                        if c.v[1] <= xval {
                            self.an(g, c.v[1], c.v[0], 0x44);
                        }
                    }
                    if xval == c.v[2] {
                        if sp_cf(&c) & 0x20 != 0 {
                            flags = 0x63;
                        } else {
                            flags = 0;
                        }
                    } else if xval < c.v[2] {
                        flags = 0x21;
                    }
                }
                if self.ne[1] >= 0 {
                    flags &= 0xfe;
                    if edge_y > yval {
                        flags &= 0xdd;
                    }
                }
                if yval <= pos.y {
                    flags |= 0x18;
                } else {
                    self.an(g, xval, pos.y, 0xbb);
                }
                self.an(g, xval, yval, flags);
                if yval == pos_max.y {
                    self.an(g, pos.x, yval, 0xde);
                }
                self.visit_area(pos.x, pos.y, xval, yval);
                pos.y = yval;
            }
            if pos.y < pos_max.y {
                let mut xval = pos_max.x;
                let yval = pos_max.y;
                let mut edge_x = pos_max.x;
                if self.ne[2] >= 0 {
                    let e = self.le[2][self.ne[2] as usize];
                    edge_x = e.v[2] + self.inf2(e.flags) + 1;
                    if edge_x < xval {
                        xval = edge_x;
                    }
                }
                let mut flags = 0x67;
                let mut i = self.find(1, pos.x + 1, pos.y, yval, xval + 1);
                if i >= 0 {
                    c = self.expand_outer(self.le[1][i as usize]);
                    if c.v[0] < pos_max.x {
                        self.an(g, c.v[0], pos.y, 2);
                    }
                    if c.v[1] > pos.y {
                        self.an(g, c.v[0], c.v[1], 0x21);
                    }
                    xval = c.v[0];
                    while c.v[2] < yval {
                        self.an(g, c.v[0], c.v[2], 0x22);
                        if i as usize == self.le_len[1] - 1 {
                            break;
                        }
                        i += 1;
                        let ic = self.expand_inner(self.le[1][i as usize]);
                        if ic.v[0] - 1 != xval {
                            break;
                        }
                        if ic.v[1] - 1 >= yval {
                            break;
                        }
                        c = self.expand_outer(self.le[1][i as usize]);
                        if pos.y <= c.v[1] && c.v[1] <= pos_max.y {
                            self.an(g, c.v[0], c.v[1], 0x21);
                        }
                    }
                    if yval == c.v[2] {
                        if sp_cf(&c) & 0x20 != 0 {
                            flags = 0x66;
                        } else {
                            flags = 0;
                        }
                    } else if yval < c.v[2] {
                        flags = 0x44;
                    }
                }
                if self.ne[2] >= 0 {
                    flags &= 0xfb;
                    if edge_x > xval {
                        flags &= 0xbd;
                    }
                }
                if xval <= pos.x {
                    flags |= 0x88;
                } else {
                    self.an(g, pos.x, yval, 0xde);
                }
                self.an(g, xval, yval, flags);
                self.visit_area(pos.x, pos.y, xval, yval);
            }
            return false;
        } else if n == 2 {
            if pos.x > pos_min.x {
                let xval = pos_min.x;
                let mut yval = pos_max.y;
                let mut edge_y = pos_max.y;
                if self.ne[3] >= 0 {
                    let e = self.le[3][self.ne[3] as usize];
                    edge_y = e.v[2] + self.inf2(e.flags) + 1;
                    if edge_y < yval {
                        yval = edge_y;
                    }
                }
                let mut flags = 0xce;
                let mut i = self.find(2, pos.y + 1, xval, pos.x, yval + 1);
                if i >= 0 {
                    c = self.expand_outer(self.le[2][i as usize]);
                    yval = c.v[0];
                    if xval == c.v[1] {
                        if sp_cf(&c) & 0x10 != 0 {
                            flags = 0xcc;
                        } else {
                            flags = 0;
                        }
                    } else if xval > c.v[1] {
                        flags = 0x88;
                    }
                }
                if self.ne[3] >= 0 {
                    flags &= 0xf7;
                    if edge_y > yval {
                        flags &= 0x7b;
                    }
                }
                if yval <= pos.y {
                    flags |= 0x11;
                } else {
                    self.an(g, xval, pos.y, 0xbd);
                }
                self.an(g, xval, yval, flags);
                if yval == pos_max.y {
                    self.an(g, pos.x, yval, 0x77);
                }
                if i >= 0 {
                    if xval < c.v[1] {
                        self.an(g, c.v[1], c.v[0], 0x44);
                    }
                    loop {
                        if c.v[2] > pos.x {
                            self.an(g, pos.x, c.v[0], 0x21);
                            pos_min.x = pos.x;
                            break;
                        }
                        pos_min.x = c.v[2];
                        self.an(g, c.v[2], c.v[0], 0x42);
                        if i as usize == self.le_len[2] - 1 {
                            break;
                        }
                        i += 1;
                        c = self.expand_outer(self.le[2][i as usize]);
                        if c.v[0] != yval {
                            break;
                        }
                        if c.v[1] > pos.x {
                            break;
                        }
                        self.an(g, c.v[1], c.v[0], 0x44);
                    }
                }
                self.visit_area(pos.x, pos.y, xval, yval);
                pos.y = yval;
            }
            if pos.y < pos_max.y {
                let mut xval = pos_min.x;
                let yval = pos_max.y;
                // (sic) C++ initialises edge_x from pos_min.y
                let mut edge_x = pos_min.y;
                if self.ne[2] >= 0 {
                    let e = self.le[2][self.ne[2] as usize];
                    edge_x = e.v[1] + self.inf(e.flags) - 1;
                    if edge_x > xval {
                        xval = edge_x;
                    }
                }
                let mut flags = 0xce;
                let mut i = self.find(3, pos.x - 1, pos.y, yval, xval - 1);
                if i >= 0 {
                    c = self.expand_outer(self.le[3][i as usize]);
                    xval = c.v[0];
                    if yval == c.v[2] {
                        if sp_cf(&c) & 0x20 != 0 {
                            flags = 0xc6;
                        } else {
                            flags = 0;
                        }
                    } else if yval < c.v[2] {
                        flags = 0x42;
                    }
                }
                if self.ne[2] >= 0 {
                    flags &= 0xfd;
                    if edge_x < xval {
                        flags &= 0xbb;
                    }
                }
                if xval >= pos.x {
                    flags |= 0x22;
                } else {
                    self.an(g, pos.x, yval, 0x77);
                }
                self.an(g, xval, yval, flags);
                if xval > pos_min.x {
                    self.an(g, xval, pos.y, 4);
                }
                if i >= 0 {
                    if yval > c.v[2] {
                        self.an(g, c.v[0], c.v[2], 0x84);
                    }
                    while c.v[1] >= pos.y {
                        self.an(g, c.v[0], c.v[1], 0x88);
                        if i == 0 {
                            break;
                        }
                        i -= 1;
                        c = self.expand_outer(self.le[3][i as usize]);
                        if c.v[0] != xval || c.v[2] < pos.y {
                            self.an(g, xval, pos.y, 0x84);
                            break;
                        }
                        if c.v[2] <= yval {
                            self.an(g, c.v[0], c.v[2], 0x84);
                        }
                    }
                }
                self.visit_area(pos.x, pos.y, xval, yval);
            }
            return false;
        } else {
            if pos.x > pos_min.x {
                let xval = pos_min.x;
                let mut yval = pos_min.y;
                let mut edge_y = pos_min.y;
                if self.ne[3] >= 0 {
                    let e = self.le[3][self.ne[3] as usize];
                    edge_y = e.v[1] + self.inf(e.flags) - 1;
                    if edge_y > yval {
                        yval = edge_y;
                    }
                }
                let mut flags = 0x9d;
                let mut i = self.find(0, pos.y - 1, xval, pos.x, yval - 1);
                if i >= 0 {
                    c = self.expand_outer(self.le[0][i as usize]);
                    if pos.x <= c.v[2] {
                        self.an(g, pos.x, c.v[0], 0x22);
                    } else {
                        self.an(g, c.v[2], c.v[0], 0x11);
                    }
                    yval = c.v[0];
                    pos_min.x = c.v[2];
                    while c.v[1] > xval {
                        self.an(g, c.v[1], c.v[0], 0x18);
                        if i == 0 {
                            break;
                        }
                        i -= 1;
                        let ic = self.expand_inner(self.le[0][i as usize]);
                        if ic.v[0] + 1 != yval {
                            break;
                        }
                        if ic.v[2] + 1 <= xval {
                            break;
                        }
                        c = self.expand_outer(self.le[0][i as usize]);
                        if c.v[2] >= xval {
                            self.an(g, c.v[2], c.v[0], 0x11);
                        }
                    }
                    if xval == c.v[1] {
                        if sp_cf(&c) & 0x10 != 0 {
                            flags = 0x9c;
                        } else {
                            flags = 0;
                        }
                    } else if xval > c.v[1] {
                        flags = 0x84;
                    }
                }
                if self.ne[3] >= 0 {
                    flags &= 0xfb;
                    if edge_y < yval {
                        flags &= 0x77;
                    }
                }
                if yval >= pos.y {
                    flags |= 0x44;
                } else {
                    self.an(g, xval, pos.y, 0xee);
                }
                self.an(g, xval, yval, flags);
                if yval == pos_min.y {
                    self.an(g, pos.x, yval, 0x7b);
                }
                self.visit_area(pos.x, pos.y, xval, yval);
                pos.y = yval;
            }
            if pos.y > pos_min.y {
                let mut xval = pos_min.x;
                let yval = pos_min.y;
                let mut edge_x = pos_min.x;
                if self.ne[0] >= 0 {
                    let e = self.le[0][self.ne[0] as usize];
                    edge_x = e.v[1] + self.inf(e.flags) - 1;
                    if edge_x > xval {
                        xval = edge_x;
                    }
                }
                let mut flags = 0x9d;
                let mut i = self.find(3, pos.x - 1, yval, pos.y, xval - 1);
                if i >= 0 {
                    c = self.expand_outer(self.le[3][i as usize]);
                    if c.v[0] > pos_min.x {
                        self.an(g, c.v[0], pos.y, 8);
                    }
                    if c.v[2] < pos.y {
                        self.an(g, c.v[0], c.v[2], 0x84);
                    }
                    xval = c.v[0];
                    while c.v[1] > yval {
                        self.an(g, c.v[0], c.v[1], 0x88);
                        if i == 0 {
                            break;
                        }
                        i -= 1;
                        let ic = self.expand_inner(self.le[3][i as usize]);
                        if ic.v[0] + 1 != xval {
                            break;
                        }
                        if ic.v[2] + 1 <= yval {
                            break;
                        }
                        c = self.expand_outer(self.le[3][i as usize]);
                        if c.v[2] >= yval {
                            self.an(g, c.v[0], c.v[2], 0x84);
                        }
                    }
                    if yval == c.v[1] {
                        if sp_cf(&c) & 0x10 != 0 {
                            flags = 0x99;
                        } else {
                            flags = 0;
                        }
                    } else if yval > c.v[1] {
                        flags = 0x11;
                    }
                }
                if self.ne[0] >= 0 {
                    flags &= 0xfe;
                    if edge_x < xval {
                        flags &= 0xe7;
                    }
                }
                if xval >= pos.x {
                    flags |= 0x21;
                } else {
                    self.an(g, pos.x, yval, 0x7b);
                }
                self.an(g, xval, yval, flags);
                self.visit_area(pos.x, pos.y, xval, yval);
            }
            return false;
        }
    }

    fn av_insert(&mut self, at: usize, v: SpVisited) {
        // callers check `av_len == 129` first (C++ returns silently there)
        let mut k = self.av_len;
        while k > at {
            self.av[k] = self.av[k - 1];
            k -= 1;
        }
        self.av[at] = v;
        self.av_len += 1;
    }

    // bwgame.h:10196 pf_mark_visited
    fn mark_visited(&mut self, area: Rect) {
        let mut next = self.av_upper_bound(area.from.x);
        let mut cur = if next > 0 { next - 1 } else { 0 };
        if area.from.x > self.av[cur].x {
            if self.av_len == SP_AREA_X_CAP {
                return;
            }
            let src = self.av[cur];
            self.av_insert(next, SpVisited { x: area.from.x, n: src.n, y: src.y });
            cur = next;
            next = cur + 1;
        }
        if area.from.x > area.to.x {
            return;
        }
        loop {
            if next >= self.av_len {
                // C++ would dereference end(); the map_width sentinel makes this unreachable for in-bounds areas
                self.ovf = true;
                return;
            }
            if self.av[next].x > area.to.x + 1 {
                if self.av_len == SP_AREA_X_CAP {
                    return;
                }
                let src = self.av[cur];
                // inserted at `next`; cur = prev(next) is the same element as before
                self.av_insert(next, SpVisited { x: area.to.x + 1, n: src.n, y: src.y });
            }
            let v = &mut self.av[cur];
            let n = v.n as usize;
            let mut i = 0usize;
            while i < n {
                if area.from.y <= v.y[i][1] + 1 {
                    break;
                }
                i += 1;
            }
            let mut do_insert = false;
            if i == n {
                if n == SP_AREA_Y_CAP {
                    return;
                }
                do_insert = true;
            } else if area.to.y < v.y[i][0] - 1 || area.from.y > v.y[i][1] + 1 {
                if n == SP_AREA_Y_CAP {
                    return;
                }
                do_insert = true;
            } else {
                if v.y[i][0] > area.from.y {
                    v.y[i][0] = area.from.y;
                }
                if v.y[i][1] < area.to.y {
                    v.y[i][1] = area.to.y;
                }
                // merge overlapping neighbours; `t` stays when the next element is erased
                let mut t = 0usize;
                let mut nn = 1usize;
                while nn < v.n as usize {
                    if v.y[nn][0] - 1 <= v.y[t][1] {
                        if v.y[nn][1] > v.y[t][1] {
                            v.y[t][1] = v.y[nn][1];
                        }
                        let mut k = nn;
                        while k + 1 < v.n as usize {
                            v.y[k] = v.y[k + 1];
                            k += 1;
                        }
                        v.n -= 1;
                    } else {
                        t = nn;
                    }
                    nn = t + 1;
                }
            }
            if do_insert {
                let mut k = n;
                while k > i {
                    v.y[k] = v.y[k - 1];
                    k -= 1;
                }
                v.y[i] = [area.from.y, area.to.y];
                v.n += 1;
            }
            cur += 1;
            next += 1;
            if cur >= self.av_len {
                self.ovf = true;
                return;
            }
            if !(self.av[cur].x <= area.to.x) {
                break;
            }
        }
    }

    // bwgame.h:10260 pf_generate_neighbors
    fn generate_neighbors<M: Mem>(&mut self, g: &mut GameState<'_, M>, pf: &mut Pathfinder, contours: &[crate::tables::Tab<'_, ContourRow>; 4], pos: Xy, flags: i32) {
        let mut flags = flags;
        self.has_found_goal = false;
        self.nb_len = 0;
        self.va_len = 0;

        self.cur_pos = pos;
        self.cur_pos_max = Xy { x: pos.x + 64, y: pos.y + 64 };
        self.cur_pos_min = Xy { x: pos.x - 64, y: pos.y - 64 };
        let map_w = g.get0(game::map_width) as u64;
        let map_h = g.get0(game::map_height) as u64;
        if pos.x < 64 {
            self.cur_pos_min.x = 0;
        }
        if pos.y < 64 {
            self.cur_pos_min.y = 0;
        }
        // (size_t)pos.x + 64 >= map_width: size_t arithmetic, negative pos wraps huge
        if (pos.x as i64 as u64).wrapping_add(64) >= map_w {
            self.cur_pos_max.x = map_w as i32 - 1;
        }
        if (pos.y as i64 as u64).wrapping_add(64) >= map_h {
            self.cur_pos_max.y = map_h as i32 - 1;
        }
        if (flags & (0x10 | (8 | 1))) == 0 {
            self.cur_pos_min.y = pos.y;
        }
        if (flags & (0x20 | (1 | 2))) == 0 {
            self.cur_pos_max.x = pos.x;
        }
        if (flags & (0x40 | (2 | 4))) == 0 {
            self.cur_pos_max.y = pos.y;
        }
        if (flags & (0x80 | (4 | 8))) == 0 {
            self.cur_pos_min.x = pos.x;
        }

        self.le_len = [0; 4];

        #[cfg(feature = "skip")]
        let ci = g.t.map.contour_index;
        #[cfg(not(feature = "skip"))]
        let ci: Option<&ContourIndex> = None;
        self.add_local_terrain(contours, ci);
        self.add_local_units(g, pf);
        if self.ovf {
            return;
        }

        let inn = self.inner;
        self.ne[0] = self.find(0, pos.y, pos.x, pos.x, self.cur_pos_min.y - 1);
        if self.ne[0] >= 0 {
            self.cur_pos_min.y = self.le[0][self.ne[0] as usize].v[0] + inn[0] + 1;
        }
        self.ne[1] = self.find(1, pos.x, pos.y, pos.y, self.cur_pos_max.x + 1);
        if self.ne[1] >= 0 {
            self.cur_pos_max.x = self.le[1][self.ne[1] as usize].v[0] + inn[1] - 1;
        }
        self.ne[2] = self.find(2, pos.y, pos.x, pos.x, self.cur_pos_max.y + 1);
        if self.ne[2] >= 0 {
            self.cur_pos_max.y = self.le[2][self.ne[2] as usize].v[0] + inn[2] - 1;
        }
        self.ne[3] = self.find(3, pos.x, pos.y, pos.y, self.cur_pos_min.x - 1);
        if self.ne[3] >= 0 {
            self.cur_pos_min.x = self.le[3][self.ne[3] as usize].v[0] + inn[3] + 1;
        }

        if self.cur_pos_min.y == pos.y && self.cur_pos_max.x == pos.x {
            flags &= !1;
        }
        if self.cur_pos_max.y == pos.y {
            if self.cur_pos_max.x == pos.x {
                flags &= !2;
            }
            if self.cur_pos_min.x == pos.x {
                flags &= !4;
            }
        }
        if self.cur_pos_min.y == pos.y {
            if self.cur_pos_min.x == pos.x {
                flags &= !8;
            }
            if self.cur_pos_min.y == pos.y {
                flags &= !0x10;
            }
        }
        if self.cur_pos_max.x == pos.x {
            flags &= !0x20;
        }
        if self.cur_pos_max.y == pos.y {
            flags &= !0x40;
        }
        if self.cur_pos_min.x == pos.x {
            flags &= !0x80;
        }

        if flags & 0x10 != 0 {
            flags |= 9;
            let f = if self.ne[0] >= 0 { 0xa6 } else { 0xbf };
            self.an(g, pos.x, self.cur_pos_min.y, f);
        }
        if flags & 0x20 != 0 {
            flags |= 3;
            let f = if self.ne[1] >= 0 { 0x5c } else { 0x7f };
            self.an(g, self.cur_pos_max.x, pos.y, f);
        }
        if flags & 0x40 != 0 {
            flags |= 6;
            let f = if self.ne[2] >= 0 { 0xa9 } else { 0xef };
            self.an(g, pos.x, self.cur_pos_max.y, f);
        }
        if flags & 0x80 != 0 {
            flags |= 0xc;
            let f = if self.ne[3] >= 0 { 0x53 } else { 0xdf };
            self.an(g, self.cur_pos_min.x, pos.y, f);
        }

        let mut dir = 0;
        while dir != 4 {
            if flags & (1 << dir) != 0 {
                if self.add_neighbors(g, dir) {
                    break;
                }
            }
            dir += 1;
        }

        let mut k = 0;
        while k < self.va_len {
            let a = self.va[k];
            self.mark_visited(a);
            k += 1;
        }
    }
}

/// `std::lower_bound` over the unit finder's y (or x) edge array by `value`; returns the index in 0..=len.
fn sp_finder_lower_bound<M: Mem>(g: &GameState<'_, M>, y_axis: bool, len: u32, v: i32) -> u32 {
    let (mut lo, mut hi) = (0u32, len);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let val = if y_axis { g.get_at(finder::y_value, 0u32, mid) } else { g.get_at(finder::x_value, 0u32, mid) };
        if val < v {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

/// `xy_length(to_xy_fp8(a) - to_xy_fp8(b))`
fn sp_len<M: Mem>(g: &GameState<'_, M>, a: Xy, b: Xy) -> Fp8 {
    let fa = crate::common::to_xy_fp8(g, a);
    let fb = crate::common::to_xy_fp8(g, b);
    crate::common::xy_length_2(g, Xy { x: fa.x.wrapping_sub(fb.x), y: fa.y.wrapping_sub(fb.y) })
}

/// bwgame.h:9421-10560 (1140 lines). C++: `void pathfinder_find_short_path(pathfinder& pf, xy target, const regions_t::region* target_region) const`
/// `target_region == NIL` is nullptr.
pub fn pathfinder_find_short_path<M: Mem>(g: &mut GameState<'_, M>, pf: &mut Pathfinder, target: Xy, target_region: RegionId) {
    // `skip` (CPU): reuse one per-thread scratch instead of initializing ~30 KB of arrays per search. Exact: every
    // array is read only below its length (`le_len`, `nb_len`, `va_len`, `av_len`, `nn`, `open_len`), all of which
    // are reset below, and every node is written whole on creation.
    #[cfg(feature = "skip")]
    {
        SP_BUFS.with(|b| find_short_path_in(g, pf, target, target_region, &mut b.borrow_mut()));
    }
    #[cfg(not(feature = "skip"))]
    {
        let mut b = SpBufs::new();
        find_short_path_in(g, pf, target, target_region, &mut b);
    }
}

/// Arrays of one short-path search (`pf_search` containers, `all_nodes`, `open`).
struct SpBufs {
    w: SpW,
    nodes: [SpNode; SP_NODE_CAP],
    open: [u16; SP_OPEN_CAP],
    /// `skip`: position -> node index for `nodes[1..nn]` (replaces the linear de-dup scan; see `PosIndex`)
    #[cfg(feature = "skip")]
    index: PosIndex,
}

/// Open-addressing map from node position to node index, entries valid only when `stamp == gen` (one `gen` per
/// search, so nothing is cleared between searches). Exact replacement of the C++ linear `find` over
/// `all_nodes[1..]`: a node is created only when its position is not found, so positions in `nodes[1..nn]` are
/// unique and the first match is the only match; node positions never change after creation.
#[cfg(feature = "skip")]
struct PosIndex {
    gen: u32,
    stamp: [u32; PosIndex::N],
    pos: [Xy; PosIndex::N],
    node: [u16; PosIndex::N],
}
#[cfg(feature = "skip")]
impl PosIndex {
    const N: usize = 1024; // > 4x SP_NODE_CAP: short probe chains
    fn new() -> Self {
        PosIndex { gen: 0, stamp: [0; Self::N], pos: [Xy { x: 0, y: 0 }; Self::N], node: [0; Self::N] }
    }
    fn reset(&mut self) {
        self.gen = self.gen.wrapping_add(1);
        if self.gen == 0 {
            self.stamp = [0; Self::N];
            self.gen = 1;
        }
    }
    #[inline(always)]
    fn slot(p: Xy) -> usize {
        ((p.x as u32).wrapping_mul(0x9E37_79B1) ^ (p.y as u32).wrapping_mul(0x85EB_CA77)).rotate_right(16) as usize & (Self::N - 1)
    }
    /// Node index with position `p`, or 0 (the start node is never indexed, as in the C++ search from `begin() + 1`).
    #[inline(always)]
    fn find(&self, p: Xy) -> usize {
        let mut i = Self::slot(p);
        while self.stamp[i] == self.gen {
            if self.pos[i] == p {
                return self.node[i] as usize;
            }
            i = (i + 1) & (Self::N - 1);
        }
        0
    }
    #[inline(always)]
    fn insert(&mut self, p: Xy, n: usize) {
        let mut i = Self::slot(p);
        while self.stamp[i] == self.gen {
            i = (i + 1) & (Self::N - 1);
        }
        self.stamp[i] = self.gen;
        self.pos[i] = p;
        self.node[i] = n as u16;
    }
}
impl SpBufs {
    fn new() -> Self {
        let empty_edge = ContourRow { v: [0; 3], dir: 0, flags: 0 };
        SpBufs {
            w: SpW {
                target_unit: NIL,
                inner: [0; 4],
                outer: [0; 4],
                target_unit_bb: Rect { from: Xy { x: 0, y: 0 }, to: Xy { x: 0, y: 0 } },
                target: Xy { x: 0, y: 0 },
                has_found_goal: false,
                cur_pos: Xy { x: 0, y: 0 },
                cur_pos_max: Xy { x: 0, y: 0 },
                cur_pos_min: Xy { x: 0, y: 0 },
                le: [[empty_edge; SP_LOCAL_EDGE_CAP]; 4],
                le_len: [0; 4],
                ne: [-1; 4],
                nb: [SpNeighbor { pos: Xy { x: 0, y: 0 }, flags: 0, is_goal: false }; SP_NEIGHBOR_CAP],
                nb_len: 0,
                va: [Rect { from: Xy { x: 0, y: 0 }, to: Xy { x: 0, y: 0 } }; SP_VISITED_AREA_CAP],
                va_len: 0,
                av: [SpVisited { x: 0, n: 0, y: [[0; 2]; SP_AREA_Y_CAP] }; SP_AREA_X_CAP + 1],
                av_len: 0,
                ovf: false,
            },
            nodes: [SpNode::new(); SP_NODE_CAP],
            open: [0u16; SP_OPEN_CAP],
            #[cfg(feature = "skip")]
            index: PosIndex::new(),
        }
    }
}
#[cfg(feature = "skip")]
std::thread_local! {
    static SP_BUFS: core::cell::RefCell<std::boxed::Box<SpBufs>> = core::cell::RefCell::new(std::boxed::Box::new(SpBufs::new()));
}

fn find_short_path_in<M: Mem>(g: &mut GameState<'_, M>, pf: &mut Pathfinder, target: Xy, target_region: RegionId, b: &mut SpBufs) {
    // bwgame.h:9422
    let target_is_destination = target == pf.destination;
    let target_region_walkable = target_region != NIL && region_walkable(g, target_region);

    let source_region = pf.source_region;
    let destination_region = get_region_at(g, pf.destination);

    let move_to_region = if target_region != NIL { target_region } else { destination_region };

    let mtr_n = region_row(g, move_to_region).walkable_n;
    let mut k = 0;
    while k < mtr_n {
        let nr = region_walkable_neighbor(g, move_to_region, k);
        k += 1;
        if nr == source_region {
            continue;
        }
        set_region_pathfinder_flag(g, nr, 1);
    }

    // bwgame.h:9437 pf_search setup
    let ut = g.get(unit::unit_type, pf.u);
    let row = crate::common::unit_row(g, ut);
    let (dl, du, dr, dd) = (row.dim_left, row.dim_up, row.dim_right, row.dim_down);
    let contours: [crate::tables::Tab<'_, ContourRow>; 4] = {
        let t = g.t;
        [t.map.contours[0], t.map.contours[1], t.map.contours[2], t.map.contours[3]]
    };
    #[cfg(feature = "skip")]
    let SpBufs { w, nodes, open, index } = b;
    #[cfg(feature = "skip")]
    index.reset();
    #[cfg(not(feature = "skip"))]
    let SpBufs { w, nodes, open } = b;
    // every non-array field of `pf_search w` starts fresh (the arrays are only read below their lengths)
    w.target_unit = pf.target_unit;
    w.inner = [du, -dr, -dd, dl];
    w.outer = [du + 1, -dr - 1, -dd - 1, dl + 1];
    w.target_unit_bb = pf.target_unit_bb;
    w.target = target;
    w.has_found_goal = false;
    w.cur_pos = Xy { x: 0, y: 0 };
    w.cur_pos_max = Xy { x: 0, y: 0 };
    w.cur_pos_min = Xy { x: 0, y: 0 };
    w.le_len = [0; 4];
    w.ne = [-1; 4];
    w.nb_len = 0;
    w.va_len = 0;
    w.av_len = 0;
    w.ovf = false;

    // bwgame.h:9468 nodes
    let mut open_len = 0usize;
    let mut nn = 1usize;
    nodes[0] = SpNode::new();
    {
        let s = &mut nodes[0];
        s.pos = pf.source;
        s.estimated_remaining_cost = 128 * 128 << 8; // fp8::integer(128 * 128)
        s.estimated_final_cost = s.estimated_remaining_cost;
        s.directional_flags = 0xff;
        s.region = source_region;
    }
    // heap helpers: compare by estimated_final_cost, `open` holds node indices
    macro_rules! heap_up {
        ($e:expr) => {{
            let nd = &nodes;
            binary_heap_up(&*g, open, open_len, $e as u32, |a: u16, b: u16| {
                nd[a as usize].estimated_final_cost < nd[b as usize].estimated_final_cost
            });
        }};
    }
    open[0] = 0;
    open_len = 1;
    heap_up!(open_len - 1);

    // bwgame.h:9475 pf_area_visited = {{0,{}},{map_width,{}}}
    w.av[0] = SpVisited { x: 0, n: 0, y: [[0; 2]; SP_AREA_Y_CAP] };
    w.av[1] = SpVisited { x: g.get0(game::map_width) as i32, n: 0, y: [[0; 2]; SP_AREA_Y_CAP] };
    w.av_len = 2;

    // bwgame.h:10345
    let mut has_found_goal = false;
    let mut is_tired = false;
    let mut n_open_nodes_in_neighbor_region: i32 = 0;
    let mut n_open_nodes_in_target_region: i32 = 0;

    let mut goal_node: u16 = NIL;
    while open_len != 0 {
        // pop front
        let cur = open[0] as usize;
        {
            let t = open[0];
            open[0] = open[open_len - 1];
            open[open_len - 1] = t;
        }
        open_len -= 1;
        {
            let nd = &nodes;
            binary_heap_down(&*g, open, open_len, 0, |a: u16, b: u16| {
                nd[a as usize].estimated_final_cost < nd[b as usize].estimated_final_cost
            });
        }
        if nodes[cur].is_goal {
            goal_node = cur as u16;
            pf.destination_reached = true;
            break;
        }

        if nodes[cur].directional_flags != 0 {
            nodes[cur].directional_flags = w.remove_visited_flags(nodes[cur].pos, nodes[cur].directional_flags);
        }

        let mut is_exhausted;
        if n_open_nodes_in_target_region <= 0 || has_found_goal || (target_is_destination && nn < 150) {
            is_exhausted = is_tired;
        } else {
            is_exhausted = true;
            is_tired = true;
        }
        if n_open_nodes_in_neighbor_region != 0 && !has_found_goal {
            if nn >= 200 {
                is_exhausted = true;
                is_tired = true;
            }
        }
        if nodes[cur].is_target_region && is_exhausted {
            goal_node = cur as u16;
            break;
        }
        nodes[cur].visited = true;
        if nodes[cur].is_target_region {
            n_open_nodes_in_target_region -= 1;
        }
        if nodes[cur].is_neighbor_region {
            n_open_nodes_in_neighbor_region -= 1;
            if is_exhausted {
                break;
            }
        }
        if has_found_goal || is_exhausted || nodes[cur].directional_flags == 0 {
            continue;
        }
        w.generate_neighbors(g, pf, &contours, nodes[cur].pos, nodes[cur].directional_flags);
        if w.ovf {
            g.fail(ErrorFlag::CapExceeded, CapKind::Region as u32);
            return;
        }

        let mut found_goal = false;
        let mut ni = 0usize;
        while ni < w.nb_len {
            let mut v = w.nb[ni];
            ni += 1;
            if v.is_goal {
                found_goal = true;
            } else if v.flags != 0 {
                v.flags = w.remove_visited_flags(v.pos, v.flags);
                if v.flags == 0 {
                    continue;
                }
            }
            let n_region = get_region_at(g, v.pos);
            let mut cost = sp_len(g, v.pos, nodes[cur].pos);
            if target_region_walkable && n_region != target_region && n_region != source_region {
                cost = cost.wrapping_mul(2);
            }
            let total_cost = nodes[cur].total_cost.wrapping_add(cost);
            // linear search skipping the start node
            #[cfg(feature = "skip")]
            let found: usize = index.find(v.pos);
            #[cfg(not(feature = "skip"))]
            let mut found: usize = 0;
            #[cfg(not(feature = "skip"))]
            {
                let mut j = 1usize;
                while j < nn {
                    if nodes[j].pos == v.pos {
                        found = j;
                        break;
                    }
                    j += 1;
                }
            }
            if found == 0 {
                if nn == SP_NODE_CAP || open_len == SP_OPEN_CAP {
                    // C++ static_vector overflow (unreachable in OpenBW: both caps break before the next add)
                    g.fail(ErrorFlag::CapExceeded, CapKind::Region as u32);
                    return;
                }
                let ni_ = nn;
                nn += 1;
                let mut n = SpNode::new();
                n.prev = cur as u16;
                n.pos = v.pos;
                n.region = n_region;
                n.depth = nodes[cur].depth + 1;
                n.directional_flags = v.flags;
                n.total_cost = total_cost;
                n.estimated_remaining_cost = sp_len(g, target, n.pos);
                n.estimated_final_cost = n.total_cost.wrapping_add(n.estimated_remaining_cost);
                // (sic) is_goal is still false here: C++ assigns it after computing `visited`
                n.visited = n.directional_flags == 0 && !n.is_goal;
                n.is_target_region = n.region == target_region;
                n.is_neighbor_region = region_pathfinder_flag(g, n.region) != 0;
                n.is_goal = v.is_goal;
                nodes[ni_] = n;
                #[cfg(feature = "skip")]
                index.insert(n.pos, ni_);
                if !n.visited {
                    open[open_len] = ni_ as u16;
                    open_len += 1;
                    heap_up!(open_len - 1);
                    if n.is_target_region {
                        n_open_nodes_in_target_region += 1;
                    }
                    if n.is_neighbor_region {
                        n_open_nodes_in_neighbor_region += 1;
                    }
                }
                if open_len == 150 {
                    break;
                }
                if nn == 250 {
                    break;
                }
            } else if nodes[cur].prev != found as u16 {
                let n = found;
                if total_cost < nodes[n].total_cost {
                    nodes[n].prev = cur as u16;
                    nodes[n].depth = nodes[cur].depth + 1;
                    nodes[n].total_cost = total_cost;
                    let estimated_final_cost = nodes[n].total_cost.wrapping_add(nodes[n].estimated_remaining_cost);
                    if nodes[n].visited {
                        nodes[n].directional_flags = v.flags;
                        nodes[n].estimated_final_cost = estimated_final_cost;
                        nodes[n].visited = false;
                        nodes[n].is_goal = v.is_goal;
                        if open_len == SP_OPEN_CAP {
                            g.fail(ErrorFlag::CapExceeded, CapKind::Region as u32);
                            return;
                        }
                        open[open_len] = n as u16;
                        open_len += 1;
                        heap_up!(open_len - 1);
                        if nodes[n].is_target_region {
                            n_open_nodes_in_target_region += 1;
                        }
                        if nodes[n].is_neighbor_region {
                            n_open_nodes_in_neighbor_region += 1;
                        }
                    } else {
                        nodes[n].estimated_final_cost = estimated_final_cost;
                        // std::find(open, n)
                        let mut p = 0usize;
                        while p < open_len && open[p] != n as u16 {
                            p += 1;
                        }
                        heap_up!(p);
                    }
                    if open_len == 150 {
                        break;
                    }
                } else if !nodes[n].visited {
                    nodes[n].directional_flags &= v.flags;
                }
            }
        }

        if open_len as u32 > pf.short_highest_open_size {
            pf.short_highest_open_size = open_len as u32;
        }

        has_found_goal = found_goal;
        if open_len == 150 || nn == 250 {
            if !found_goal && n_open_nodes_in_target_region == 0 {
                break;
            }
        }
    }

    // bwgame.h:10483
    if goal_node == NIL {
        let mut n_unvisited_nodes: i32 = 0;
        let mut n_unvisited_destination_region_nodes: i32 = 0;

        let mut i = 1usize;
        while i < nn {
            let r = nodes[i].region;
            let fl = region_pathfinder_flag(g, r);
            if fl != 0 {
                set_region_pathfinder_flag(g, r, fl.wrapping_add(1));
            }
            if !nodes[i].visited {
                if nodes[i].directional_flags != 0 {
                    nodes[i].directional_flags = w.remove_visited_flags(nodes[i].pos, nodes[i].directional_flags);
                }
                if nodes[i].directional_flags != 0 {
                    n_unvisited_nodes += 1;
                    if nodes[i].region == destination_region {
                        n_unvisited_destination_region_nodes += 1;
                    }
                } else {
                    nodes[i].visited = true;
                    if nodes[i].is_target_region {
                        n_open_nodes_in_target_region -= 1;
                    }
                }
            }
            i += 1;
        }

        if target_is_destination {
            n_unvisited_nodes = n_unvisited_destination_region_nodes;
            let mut k = 0;
            while k < mtr_n {
                let nr = region_walkable_neighbor(g, move_to_region, k);
                k += 1;
                if nr == source_region {
                    continue;
                }
                let f = region_pathfinder_flag(g, nr) as i32;
                if f < 2 {
                    n_unvisited_nodes += 1;
                    break;
                } else {
                    n_unvisited_nodes -= f / 2;
                    if n_unvisited_nodes < 0 {
                        n_unvisited_nodes = 0;
                    }
                }
            }
        }
        goal_node = 0;
        let diff = Xy { x: target.x - nodes[0].pos.x, y: target.y - nodes[0].pos.y };
        nodes[0].estimated_remaining_cost = crate::common::xy_length_2(g, crate::common::to_xy_fp8(g, diff));
        if n_unvisited_nodes == 0 && n_open_nodes_in_target_region == 0 {
            let mut best_cost: Fp8 = 128 * 128 << 8;
            if n_open_nodes_in_target_region == 0 {
                best_cost = nodes[0].estimated_remaining_cost;
            }
            let mut best_node = 0usize;
            let mut i = 1usize;
            while i < nn {
                if nodes[i].estimated_remaining_cost < best_cost {
                    if target_is_destination || nodes[i].region == source_region || (n_open_nodes_in_target_region != 0 && nodes[i].region == destination_region) {
                        best_cost = nodes[i].estimated_remaining_cost;
                        best_node = i;
                    }
                }
                i += 1;
            }
            goal_node = best_node as u16;
            pf.destination_reached = true;
            pf.is_stuck = true;
        } else {
            let mut best_cost: Fp8 = 128 * 128 << 8;
            let mut best_node = 0usize;
            let mut i = 1usize;
            while i < nn {
                let mut cost = nodes[i].estimated_remaining_cost;
                if nodes[i].region == destination_region || nodes[i].region == target_region {
                    cost = cost.wrapping_add(nodes[i].total_cost / 2);
                } else {
                    if region_pathfinder_flag(g, nodes[i].region) != 0 {
                        cost = cost.wrapping_mul(3) / 2;
                    } else {
                        if nodes[i].region == source_region {
                            cost = cost.wrapping_mul(2);
                        } else {
                            cost = cost.wrapping_mul(4);
                        }
                    }
                }
                if nodes[i].visited {
                    cost = cost.wrapping_mul(32);
                }
                if cost < best_cost {
                    best_cost = cost;
                    best_node = i;
                }
                i += 1;
            }
            goal_node = best_node as u16;
        }
    }

    // bwgame.h:10543
    pf.short_all_nodes_size = nn as u32;

    pf.short_path_size = 0;
    pf.current_short_path_index = 0;
    // walk goal -> start collecting up to 128 positions (reverse order of push_front)
    let mut tmp = [Xy { x: 0, y: 0 }; 128];
    let mut tn = 0usize;
    let mut n = goal_node;
    while n != 0 && n != NIL && tn < 128 {
        tmp[tn] = nodes[n as usize].pos;
        tn += 1;
        n = nodes[n as usize].prev;
    }
    // push_front order: final path[i] = tmp[tn - 1 - i]; if > 50: path[49] = back() = tmp[0], resize(50)
    let keep = if tn > 50 { 50 } else { tn };
    let mut i = 0usize;
    while i < keep {
        pf.short_path[i] = tmp[tn - 1 - i];
        i += 1;
    }
    if tn > 50 {
        pf.short_path[49] = tmp[0];
    }
    pf.short_path_size = keep as u32;
    let mut k = 0;
    while k < mtr_n {
        let nr = region_walkable_neighbor(g, move_to_region, k);
        k += 1;
        if nr == source_region {
            continue;
        }
        set_region_pathfinder_flag(g, nr, 0);
    }
}

/// `std::partition_point` over `a[..len]` (array, not slice: rust-gpu cannot unsize arrays).
#[inline(always)]
fn pp<T: Copy, const N: usize>(a: &[T; N], len: usize, mut pred: impl FnMut(&T) -> bool) -> usize {
    let (mut lo, mut hi) = (0usize, len);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if pred(&a[mid]) {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}
