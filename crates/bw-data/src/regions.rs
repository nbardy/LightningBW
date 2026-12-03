//! Map precompute ported bit-exactly from OpenBW (third_party/openbw/bwgame.h): `regions_create`
//! (incl. `get_new_region`, split tiles, contours), `generate_sight_values`, `calculate_unit_strengths`,
//! `get_unit_strength`, and the tile flag part of `load_tile_stuff`. CPU only, runs once per map.
//! Output is flat POD (`Pod` rows, u16/i32 arrays) that `bw_sim::tables::MapView` borrows and the GPU uploads as is.
//!
//! Region numbering, order, split tiles and neighbor order follow the C++ line by line: the pathfinder's results and
//! the `non_walkable_neighbors` random pick depend on them. Comments say where a C++ quirk is reproduced on purpose.

use crate::chk::Map;
use crate::dat::{UnitRow, WeaponRow};
use crate::tileset::*;
use anyhow::{anyhow, bail, Result};
use bytemuck::{Pod, Zeroable};

pub use bw_rows::{RegionRow, SplitRegionRow, ContourRow, MaskNode, SightRow};

/// Everything the map precompute produces. `tile_region_index` has the C++ layout: 256x256, stride 256.
pub struct MapGeometry {
    pub tile_width: u32,
    pub tile_height: u32,
    /// per tile `tile_t::flags` after load_tile_stuff's edge fix-ups (what `regions_create` saw)
    pub tile_flags: Vec<u16>,
    /// per tile `tiles_mega_tile_index`
    pub tile_mega: Vec<u16>,
    /// values < 5000 region, 0x2000 + k split region k
    pub tile_region_index: Vec<u16>,
    pub regions: Vec<RegionRow>,
    pub neighbors: Vec<u16>,
    pub split_regions: Vec<SplitRegionRow>,
    pub contours: [Vec<ContourRow>; 4],
    /// 12 rows (vision range 0..=11)
    pub sight: Vec<SightRow>,
    pub maskdat: Vec<MaskNode>,
    /// per UnitTypes id (228)
    pub unit_air_strength: Vec<i32>,
    pub unit_ground_strength: Vec<i32>,
}

impl MapGeometry {
    /// `units`/`weapons` are the dat rows the strengths are computed from (OpenBW computes them before any
    /// per-map UNIx override is applied, so pass the stock tables).
    pub fn build(map: &Map, ts: &Tileset, units: &[UnitRow], weapons: &[WeaponRow]) -> Result<MapGeometry> {
        let (w, h) = (map.width as usize, map.height as usize);
        if w == 0 || h == 0 || w > 256 || h > 256 {
            bail!("map size {w}x{h} unsupported");
        }
        let (tile_flags, tile_mega) = load_tile_flags(map, ts)?;
        let mut b = Builder {
            w,
            h,
            flags: &tile_flags,
            mega: &tile_mega,
            vf4: &ts.vf4,
            tri: vec![0; 256 * 256],
            regs: Vec::new(),
            splits: Vec::new(),
            uf: vec![0; UF_STRIDE * UF_STRIDE],
        };
        b.regions_create()?;
        let contours = b.create_contours()?;
        let (regions, neighbors) = b.export_regions();
        let split_regions =
            b.splits.iter().map(|&(mask, a, bb)| SplitRegionRow { mask: mask as u32, a: a as u32, b: bb as u32 }).collect();
        let tile_region_index = b
            .tri
            .iter()
            .map(|&v| u16::try_from(v).map_err(|_| anyhow!("tile_region_index {v} exceeds u16")))
            .collect::<Result<Vec<u16>>>()?;
        let (sight, maskdat) = generate_sight_values(w as i32)?;
        let (unit_air_strength, unit_ground_strength) = calculate_unit_strengths(units, weapons)?;
        Ok(MapGeometry {
            tile_width: w as u32,
            tile_height: h as u32,
            tile_flags,
            tile_mega,
            tile_region_index,
            regions,
            neighbors,
            split_regions,
            contours,
            sight,
            maskdat,
            unit_air_strength,
            unit_ground_strength,
        })
    }

    /// Flat u32 stream compared against bench.cpp `--mode dump-regions` (see `bin/dump_regions.rs`).
    pub fn dump_words(&self) -> Vec<u32> {
        let (w, h) = (self.tile_width as usize, self.tile_height as usize);
        let mut o = vec![0x314e4752, w as u32, h as u32];
        o.push((w * h) as u32);
        for y in 0..h {
            for x in 0..w {
                o.push(self.tile_region_index[y * 256 + x] as u32);
            }
        }
        o.push(self.regions.len() as u32 * 20);
        for r in &self.regions {
            o.push(r.flags);
            o.push(r.index);
            o.extend(r.tile_center.iter().map(|&v| v as u32));
            o.extend(r.tile_area.iter().map(|&v| v as u32));
            o.extend(r.center.iter().map(|&v| v as u32));
            o.extend(r.area.iter().map(|&v| v as u32));
            o.extend([r.tile_count, r.group_index, r.walkable_first, r.walkable_n, r.non_walkable_first, r.non_walkable_n]);
        }
        o.push(self.neighbors.len() as u32);
        o.extend(self.neighbors.iter().map(|&v| v as u32));
        o.push(self.split_regions.len() as u32 * 3);
        for s in &self.split_regions {
            o.extend([s.mask, s.a, s.b]);
        }
        for c in &self.contours {
            o.push(c.len() as u32 * 5);
            for r in c {
                o.extend(r.v.iter().map(|&v| v as u32));
                o.extend([r.dir, r.flags]);
            }
        }
        o.push(self.sight.len() as u32 * 7);
        for s in &self.sight {
            o.extend([s.max_width, s.max_height, s.min_width, s.min_height, s.min_mask_size, s.ext_masked_count].map(|v| v as u32));
            o.push(s.n);
        }
        o.push(self.maskdat.len() as u32 * 5);
        for n in &self.maskdat {
            o.extend([n.prev, n.prev2, n.relative_tile_index as u32, n.x as u32, n.y as u32]);
        }
        o.push((self.unit_air_strength.len() + self.unit_ground_strength.len()) as u32);
        o.extend(self.unit_air_strength.iter().map(|&v| v as u32));
        o.extend(self.unit_ground_strength.iter().map(|&v| v as u32));
        o
    }
}

// ---------------------------------------------------------------------------------------------------------------
// load_tile_stuff (tile flag part, bwgame.h:21080-21370)
// ---------------------------------------------------------------------------------------------------------------

fn load_tile_flags(map: &Map, ts: &Tileset) -> Result<(Vec<u16>, Vec<u16>)> {
    const CV5_KEEP: u32 = !(TILE_WALKABLE | TILE_UNWALKABLE | TILE_VERY_HIGH | TILE_MIDDLE | TILE_HIGH | TILE_PARTIALLY_WALKABLE);
    let (w, h) = (map.width as usize, map.height as usize);
    if w < 5 || h < 2 {
        bail!("map {w}x{h} too small for the bottom-row fix-ups");
    }
    let mut flags = Vec::with_capacity(w * h);
    let mut mega = Vec::with_capacity(w * h);
    for &raw in &map.tiles {
        // tile_id: group = bits 4..14; a group beyond cv5 resets the whole id (subtile 0 too).
        // (has_creep() tests (raw >> 4) & 0x8000 on a 16-bit raw value, so it is never set.)
        let (mut g, mut sub) = (((raw >> 4) & 0x7ff) as usize, (raw & 0xf) as usize);
        if g >= ts.cv5.len() {
            g = 0;
            sub = 0;
        }
        let row = &ts.cv5[g];
        let m = row.mega[sub] as usize;
        let mf = *ts.mega_flags.get(m).ok_or_else(|| anyhow!("megatile {m} out of range"))?;
        mega.push(m as u16);
        flags.push((mf | (row.flags & CV5_KEEP)) as u16);
    }
    let clear = !((TILE_WALKABLE | TILE_HAS_CREEP | TILE_PARTIALLY_WALKABLE) as u16);
    let mut fix = |x0: usize, y: usize, n: usize| {
        for x in x0..x0 + n {
            let f = &mut flags[y * w + x];
            *f &= clear;
            *f |= TILE_UNBUILDABLE as u16;
        }
    };
    fix(0, h - 2, 5);
    fix(w - 5, h - 2, 5);
    fix(0, h - 1, w);
    Ok((flags, mega))
}

// ---------------------------------------------------------------------------------------------------------------
// regions_create
// ---------------------------------------------------------------------------------------------------------------

const UF_STRIDE: usize = 256 * 4;
const MAX_REGIONS: usize = 5000;

#[derive(Clone)]
struct Reg {
    flags: u16,
    index: usize,
    tile_center: [usize; 2],
    tile_area: [usize; 4],
    center: [i32; 2],
    area: [i32; 4],
    tile_count: usize,
    group_index: usize,
    walk: Vec<usize>,
    nonwalk: Vec<usize>,
}
impl Reg {
    fn walkable(&self) -> bool {
        self.flags != 0x1ffd
    }
}

struct Builder<'a> {
    w: usize,
    h: usize,
    flags: &'a [u16],
    mega: &'a [u16],
    vf4: &'a [[u32; 16]],
    /// regions_t::tile_region_index (size_t, 256 stride, zero outside the map exactly like the C++ vector)
    tri: Vec<usize>,
    regs: Vec<Reg>,
    /// (mask, a, b)
    splits: Vec<(u16, usize, usize)>,
    /// unwalkable_flags: bit 7 = unwalkable minitile, bits 0..3 = direction d is an edge
    uf: Vec<u8>,
}

impl Builder<'_> {
    // ---- unwalkable_flags accessors (i64 coordinates; reads outside the array give 0, never hit on valid maps)
    fn ufi(x: i64, y: i64) -> Option<usize> {
        if x < 0 || y < 0 || x as usize >= UF_STRIDE || y as usize >= UF_STRIDE {
            None
        } else {
            Some(y as usize * UF_STRIDE + x as usize)
        }
    }
    fn uf_get(&self, x: i64, y: i64) -> u8 {
        Self::ufi(x, y).map_or(0, |i| self.uf[i])
    }
    fn uf_or(&mut self, x: i64, y: i64, v: u8) {
        let i = Self::ufi(x, y).expect("unwalkable_flags index out of range");
        self.uf[i] |= v;
    }
    fn is_unwalkable(&self, x: i64, y: i64) -> bool {
        self.uf_get(x, y) & 0x80 != 0
    }
    fn is_walkable(&self, x: i64, y: i64) -> bool {
        !self.is_unwalkable(x, y)
    }
    fn is_dir_walkable(&self, x: i64, y: i64, d: i64) -> bool {
        self.uf_get(x, y) & (1 << d) == 0
    }
    fn is_dir_unwalkable(&self, x: i64, y: i64, d: i64) -> bool {
        !self.is_dir_walkable(x, y, d)
    }
    fn flip_dir(&mut self, x: i64, y: i64, d: i64) {
        let i = Self::ufi(x, y).expect("unwalkable_flags index out of range");
        self.uf[i] ^= 1 << d;
    }
    fn is_every_dir_walkable(&self, x: i64, y: i64) -> bool {
        self.uf_get(x, y) & 0x7f == 0
    }

    fn set_unwalkable_flags(&mut self) -> Result<()> {
        let (w, h) = (self.w, self.h);
        for y in 0..h {
            for x in 0..w {
                let m = (self.mega[y * w + x] & 0x7fff) as usize;
                let mt = self.vf4.get(m).ok_or_else(|| anyhow!("vf4 megatile {m} out of range"))?;
                for s in 0..16 {
                    if mt[s] & 1 == 0 {
                        self.uf_or((x * 4 + s % 4) as i64, (y * 4 + s / 4) as i64, 0x80);
                    }
                }
            }
        }
        let (ww, wh) = ((w * 4) as i64, (h * 4) as i64);
        // Mark bottom part of map which is covered by the UI as unwalkable.
        if wh >= 8 {
            for y in wh - 8..wh {
                for x in 0..20 {
                    self.uf_or(x, y, 0x80);
                }
                if ww >= 20 {
                    for x in ww - 20..ww {
                        self.uf_or(x, y, 0x80);
                    }
                }
                if y >= wh - 4 {
                    for x in 0..ww {
                        self.uf_or(x, y, 0x80);
                    }
                }
            }
        }
        for y in 0..wh {
            for x in 0..ww {
                if self.is_unwalkable(x, y) {
                    continue;
                }
                if y == 0 || self.is_unwalkable(x, y - 1) {
                    self.uf_or(x, y, 1);
                }
                if x == ww - 1 || self.is_unwalkable(x + 1, y) {
                    self.uf_or(x, y, 2);
                }
                if y == wh - 1 || self.is_unwalkable(x, y + 1) {
                    self.uf_or(x, y, 4);
                }
                if x == 0 || self.is_unwalkable(x - 1, y) {
                    self.uf_or(x, y, 8);
                }
            }
        }
        Ok(())
    }

    /// get_new_region
    fn new_region(&mut self) -> Result<usize> {
        if self.regs.len() >= MAX_REGIONS {
            bail!("too many regions");
        }
        let index = self.regs.len();
        self.regs.push(Reg {
            flags: 0x1ffd,
            index,
            tile_center: [0; 2],
            tile_area: [0; 4],
            center: [0; 2],
            area: [0; 4],
            tile_count: 0,
            group_index: 0,
            walk: Vec::new(),
            nonwalk: Vec::new(),
        });
        Ok(index)
    }

    /// area = [from.x, from.y, to.x, to.y] (tiles)
    fn create_region(&mut self, area: [usize; 4]) -> Result<usize> {
        let ri = self.new_region()?;
        let flags = self.tri[area[1] * 256 + area[0]] as u16;
        if flags < 5000 {
            bail!("attempt to create region inside another region");
        }
        let mut tile_count = 0;
        for y in area[1]..area[3] {
            for x in area[0]..area[2] {
                if self.tri[y * 256 + x] < 5000 {
                    bail!("attempt to create overlapping region");
                }
                self.tri[y * 256 + x] = ri;
                tile_count += 1;
            }
        }
        let r = &mut self.regs[ri];
        r.flags = flags;
        r.tile_area = area;
        r.tile_center = [(area[0] + area[2]) / 2, (area[1] + area[3]) / 2];
        r.tile_count = tile_count;
        Ok(ri)
    }

    fn create_unreachable_bottom_region(&mut self) -> Result<()> {
        let (w, h) = (self.w, self.h);
        let ri = self.create_region([0, h - 1, w, h])?;
        let r = &mut self.regs[ri];
        r.area = [0, (h * 32) as i32 - 32, (w * 32) as i32, (h * 32) as i32];
        r.center = [((r.area[0] + r.area[2]) * 256) / 2, ((r.area[1] + r.area[3]) * 256) / 2];
        r.flags = 0x1ffd;
        r.group_index = 0x4000;
        Ok(())
    }

    /// out = [region_tile_index, region_x, region_y]; written only on success (like the C++ captured variables).
    fn find_empty(&self, mut x: usize, mut y: usize, out: &mut [usize; 3]) -> bool {
        let (w, h) = (self.w, self.h);
        if x >= w {
            x = 0;
            y = if y + 1 >= h { 0 } else { y + 1 };
        }
        let (sx, sy) = (x, y);
        loop {
            let index = self.tri[y * 256 + x];
            if index >= 5000 {
                *out = [index, x, y];
                return true;
            }
            x += 1;
            if x >= w {
                x = 0;
                y = if y + 1 >= h { 0 } else { y + 1 };
            }
            if x == sx && y == sy {
                return false;
            }
        }
    }

    fn find_area(&self, bx: usize, by: usize, index: usize) -> [usize; 4] {
        let max_end_x = (bx + 8).min(self.w);
        let max_end_y = (by + 7).min(self.h);
        let (mut end_x, mut end_y) = (bx + 1, by + 1);
        let (mut x_good, mut y_good, mut all_good) = (true, true, true);
        while (x_good || y_good) && (end_x != max_end_x && end_y != max_end_y) {
            if x_good {
                for y in by..end_y {
                    if self.tri[y * 256 + end_x] != index {
                        x_good = false;
                        break;
                    }
                }
            }
            if y_good {
                for x in bx..end_x {
                    if self.tri[end_y * 256 + x] != index {
                        y_good = false;
                        break;
                    }
                }
            }
            if self.tri[end_y * 256 + end_x] != index {
                all_good = false;
            }
            if all_good {
                if y_good {
                    end_y += 1;
                }
                if x_good {
                    end_x += 1;
                }
            } else if y_good {
                end_y += 1;
            } else if x_good {
                end_x += 1;
            }
        }
        let (mut width, mut height) = (end_x - bx, end_y - by);
        if width > height * 3 {
            width = height * 3;
        } else if height > width * 3 {
            height = width * 3;
        }
        [bx, by, bx + width, by + height]
    }

    fn neighbors8(&self, tx: usize, ty: usize) -> [usize; 8] {
        let (w, h) = (self.w, self.h);
        let mut r = [0x1fffusize; 8];
        let at = |x: usize, y: usize| self.tri[y * 256 + x];
        if ty > 0 {
            r[0] = at(tx, ty - 1);
        }
        if tx > 0 {
            r[1] = at(tx - 1, ty);
        }
        if tx + 1 < w {
            r[2] = at(tx + 1, ty);
        }
        if ty + 1 < h {
            r[3] = at(tx, ty + 1);
        }
        if ty > 0 && tx > 0 {
            r[4] = at(tx - 1, ty - 1);
        }
        if ty > 0 && tx + 1 < w {
            r[5] = at(tx + 1, ty - 1);
        }
        if ty + 1 < h && tx > 0 {
            r[6] = at(tx - 1, ty + 1);
        }
        if ty + 1 < h && tx + 1 < w {
            r[7] = at(tx + 1, ty + 1);
        }
        r
    }

    fn expand(&mut self, ri: usize) {
        let (w, h) = (self.w, self.h);
        let r = &mut self.regs[ri];
        if r.tile_area[0] > 0 {
            r.tile_area[0] -= 1;
        }
        if r.tile_area[1] > 0 {
            r.tile_area[1] -= 1;
        }
        if r.tile_area[2] < w {
            r.tile_area[2] += 1;
        }
        if r.tile_area[3] < h {
            r.tile_area[3] += 1;
        }
        let (bx, by, ex, ey) = (r.tile_area[0], r.tile_area[1], r.tile_area[2], r.tile_area[3]);
        let flags = r.flags as usize;
        for _ in 0..2 {
            for y in by..ey {
                for x in bx..ex {
                    if self.tri[y * 256 + x] == flags {
                        let nb = (x != 0 && self.tri[y * 256 + x - 1] == ri)
                            || (x != w - 1 && self.tri[y * 256 + x + 1] == ri)
                            || (y != 0 && self.tri[(y - 1) * 256 + x] == ri)
                            || (y != h - 1 && self.tri[(y + 1) * 256 + x] == ri);
                        if nb {
                            self.tri[y * 256 + x] = ri;
                        }
                    }
                }
            }
        }
    }

    fn is_2x2_walkable(&self, x: i64, y: i64) -> bool {
        self.is_walkable(x, y) && self.is_walkable(x + 1, y) && self.is_walkable(x, y + 1) && self.is_walkable(x + 1, y + 1)
    }
    fn count_4x1(&self, x: i64, y: i64) -> usize {
        (0..4).filter(|&i| self.is_walkable(x + i, y)).count()
    }
    fn count_1x4(&self, x: i64, y: i64) -> usize {
        (0..4).filter(|&i| self.is_walkable(x, y + i)).count()
    }

    /// refresh_regions (bwgame.h:20434)
    fn refresh_regions(&mut self) {
        let (w, h) = (self.w, self.h);
        for r in &mut self.regs {
            r.area = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
            r.tile_count = 0;
        }
        for y in 0..h {
            for x in 0..w {
                let index = self.tri[y * 256 + x];
                if index < 5000 {
                    let r = &mut self.regs[index];
                    r.tile_count += 1;
                    let (x32, y32) = (x as i32 * 32, y as i32 * 32);
                    if r.area[0] > x32 {
                        r.area[0] = x32;
                    }
                    if r.area[1] > y32 {
                        r.area[1] = y32;
                    }
                    if r.area[2] < x32 + 32 {
                        r.area[2] = x32 + 32;
                    }
                    if r.area[3] < y32 + 32 {
                        r.area[3] = y32 + 32;
                    }
                }
            }
        }
        for r in &mut self.regs {
            if r.tile_count == 0 {
                r.flags = 0x1fff;
            }
        }
        for ri in 0..self.regs.len() {
            if self.regs[ri].tile_count == 0 {
                continue;
            }
            let mut walk: Vec<usize> = Vec::new();
            let mut nonwalk: Vec<usize> = Vec::new();
            let area = self.regs[ri].area;
            let r_walkable = self.regs[ri].walkable();
            for y in area[1] / 32..area[3] / 32 {
                for x in area[0] / 32..area[2] / 32 {
                    if self.tri[y as usize * 256 + x as usize] != ri {
                        continue;
                    }
                    let (x, y) = (x as usize, y as usize);
                    let nbs = self.neighbors8(x, y);
                    for i in 0..8 {
                        let ni = nbs[i];
                        if ni == 0x1fff || ni == ri {
                            continue;
                        }
                        let nr_walkable = self.regs[ni].walkable();
                        let mut add = false;
                        if i < 4 || !r_walkable || !nr_walkable {
                            add = true;
                        } else {
                            let (wx, wy) = ((x * 4) as i64, (y * 4) as i64);
                            match i {
                                4 => {
                                    if self.is_2x2_walkable(wx - 2, wy - 2) && self.is_2x2_walkable(wx, wy) {
                                        if self.is_2x2_walkable(wx - 2, wy) {
                                            add = true;
                                        } else if self.is_2x2_walkable(wx, wy - 2) {
                                            add = true;
                                        }
                                    }
                                }
                                5 => {
                                    if self.is_2x2_walkable(wx + 4, wy - 2) && self.is_2x2_walkable(wx + 2, wy) {
                                        if self.is_2x2_walkable(wx + 2, wy - 2) {
                                            add = true;
                                        } else if self.is_2x2_walkable(wx + 4, wy) {
                                            add = true;
                                        }
                                    }
                                }
                                6 => {
                                    if self.is_2x2_walkable(wx, wy + 2) && self.is_2x2_walkable(wx - 2, wy + 4) {
                                        if self.is_2x2_walkable(wx - 2, wy + 2) {
                                            add = true;
                                        } else if self.is_2x2_walkable(wx, wy + 4) {
                                            add = true;
                                        }
                                    }
                                }
                                _ => {
                                    if self.is_2x2_walkable(wx + 2, wy + 2) && self.is_2x2_walkable(wx + 4, wy + 4) {
                                        if self.is_2x2_walkable(wx + 4, wy + 2) {
                                            add = true;
                                        } else if self.is_2x2_walkable(wx + 2, wy + 4) {
                                            add = true;
                                        }
                                    }
                                }
                            }
                        }
                        if add {
                            let list = if nr_walkable { &mut walk } else { &mut nonwalk };
                            if !list.contains(&ni) {
                                list.push(ni);
                            }
                        }
                    }
                }
            }
            // Region 0 (the unreachable bottom region) is moved to the back of the non-walkable list.
            // (C++ swaps inside a range-for; the swapped-in element is never region 0 again.)
            if let Some(p) = nonwalk.iter().position(|&v| v == 0) {
                let last = nonwalk.len() - 1;
                if p != last {
                    nonwalk.swap(p, last);
                }
            }
            self.regs[ri].walk = walk;
            self.regs[ri].nonwalk = nonwalk;
        }
        for r in &mut self.regs {
            r.center = [(r.tile_center[0] * 32 + 16) as i32 * 256, (r.tile_center[1] * 32 + 16) as i32 * 256];
        }
        for r in &mut self.regs {
            if r.group_index < 0x4000 {
                r.group_index = 0;
            }
        }
        let mut next_group = 1;
        let mut stack: Vec<usize> = Vec::new();
        for ri in 0..self.regs.len() {
            if self.regs[ri].group_index == 0 && self.regs[ri].tile_count != 0 {
                let gi = next_group;
                next_group += 1;
                self.regs[ri].group_index = gi;
                stack.push(ri);
                while let Some(ci) = stack.pop() {
                    let list = if self.regs[ci].walkable() { self.regs[ci].walk.clone() } else { self.regs[ci].nonwalk.clone() };
                    for ni in list {
                        if self.regs[ni].group_index == 0 {
                            self.regs[ni].group_index = gi;
                            stack.push(ni);
                        }
                    }
                }
            }
        }
    }

    fn create_regions(&mut self) -> Result<()> {
        let (w, h) = (self.w, self.h);
        let (mut next_x, mut next_y) = (0usize, 0usize);
        let mut has_expanded_all = false;
        let initial_regions_size = self.regs.len();
        let mut prev_size = 7 * 8usize;
        let mut found = [0usize; 3];
        let area_size = |a: [usize; 4]| (a[2] - a[0]) * (a[3] - a[1]);
        loop {
            let (mut sx, mut sy) = (next_x, next_y);
            if sx >= w {
                sx = 0;
                sy += 1;
                if sy >= h {
                    sy = 0;
                }
            }
            if !self.find_empty(sx, sy, &mut found) {
                if self.regs.len() >= MAX_REGIONS {
                    bail!("too many regions (nooks and crannies)");
                }
                break;
            }
            let mut area = self.find_area(found[1], found[2], found[0]);
            let mut size = area_size(area);
            if size < prev_size {
                let mut best_area = area;
                let mut best_size = size;
                for _ in 0..25 {
                    // region_y is the y of the last successful search (== found[2])
                    if !self.find_empty(area[2], found[2], &mut found) {
                        break;
                    }
                    area = self.find_area(found[1], found[2], found[0]);
                    let s = area_size(area);
                    if s > best_size {
                        best_size = s;
                        best_area = area;
                        if s >= prev_size {
                            break;
                        }
                    }
                }
                area = best_area;
                size = best_size;
            }
            prev_size = size;
            next_x = area[2];
            next_y = area[1];
            if self.regs.len() >= MAX_REGIONS {
                bail!("too many regions (nooks and crannies)");
            }
            let ri = self.create_region(area)?;
            self.expand(ri);
            if size <= 6 && !has_expanded_all {
                has_expanded_all = true;
                for i in initial_regions_size..self.regs.len() {
                    self.expand(i);
                }
            }
        }

        self.refresh_regions();

        let mut n = 6usize;
        loop {
            for ri in (0..self.regs.len()).rev() {
                let r = &self.regs[ri];
                if r.tile_count == 0 || r.tile_count >= n || r.group_index >= 0x4000 {
                    continue;
                }
                let mut smallest: Option<usize> = None;
                for &ni in r.walk.iter().chain(r.nonwalk.iter()) {
                    let nr = &self.regs[ni];
                    if nr.tile_count == 0 || nr.group_index >= 0x4000 || nr.flags != r.flags {
                        continue;
                    }
                    if smallest.map_or(true, |s| nr.tile_count < self.regs[s].tile_count) {
                        smallest = Some(ni);
                    }
                }
                if let Some(mi) = smallest {
                    let (area, tc, idx) = (r.area, r.tile_count, r.index);
                    for y in (area[1] / 32) as usize..(area[3] / 32) as usize {
                        for x in (area[0] / 32) as usize..(area[2] / 32) as usize {
                            if self.tri[y * 256 + x] == idx {
                                self.tri[y * 256 + x] = mi;
                            }
                        }
                    }
                    // Neighbor lists of `mi` stay stale within this pass (as in C++).
                    let m = &mut self.regs[mi];
                    m.tile_count += tc;
                    m.area[0] = m.area[0].min(area[0]);
                    m.area[1] = m.area[1].min(area[1]);
                    m.area[2] = m.area[2].max(area[2]);
                    m.area[3] = m.area[3].max(area[3]);
                    let r = &mut self.regs[ri];
                    r.tile_count = 0;
                    r.flags = 0x1fff;
                }
            }
            let non_empty = self.regs.iter().filter(|r| r.tile_count != 0).count();
            if non_empty < 2500 {
                break;
            }
            n += 2;
        }

        // compact: drop empty regions, renumber in order
        let mut reindex = vec![0usize; MAX_REGIONS];
        let mut kept: Vec<Reg> = Vec::new();
        for (i, r) in self.regs.iter().enumerate() {
            if r.tile_count == 0 {
                continue;
            }
            let ni = kept.len();
            reindex[i] = ni;
            let mut r = r.clone();
            r.walk.clear();
            r.nonwalk.clear();
            r.index = ni;
            kept.push(r);
        }
        self.regs = kept;
        for y in 0..h {
            for x in 0..w {
                let v = self.tri[y * 256 + x];
                if v >= MAX_REGIONS {
                    bail!("unmapped tile ({x},{y}) after region creation");
                }
                self.tri[y * 256 + x] = reindex[v];
            }
        }

        self.refresh_regions();
        self.create_split_tiles()
    }

    fn create_split_tiles(&mut self) -> Result<()> {
        let (w, h) = (self.w, self.h);
        self.splits.clear();
        for y in 0..h {
            for x in 0..w {
                let index = y * w + x;
                if self.flags[index] as u32 & TILE_PARTIALLY_WALKABLE == 0 {
                    continue;
                }
                let neighbors = self.neighbors8(x, y);
                let r = self.tri[y * 256 + x];
                if r >= self.regs.len() {
                    bail!("split tile ({x},{y}) is not in a plain region");
                }
                let r_walkable = self.regs[r].walkable();
                let mut mask: u16 = 0;
                // C++ uses vf4.at(tiles_mega_tile_index) without the 0x8000 creep mask here.
                let m = self.mega[index] as usize;
                let mt = self.vf4.get(m).ok_or_else(|| anyhow!("vf4.at({m}) out of range (creep bit?)"))?;
                for s in 0..16 {
                    mask >>= 1;
                    if mt[s] & 1 == 0 {
                        mask |= 0x8000;
                    }
                }
                let (wx, wy) = ((x * 4) as i64, (y * 4) as i64);
                let mut r2: Option<usize> = None;
                if !r_walkable {
                    let nw = [self.count_4x1(wx, wy), self.count_1x4(wx, wy), self.count_1x4(wx + 3, wy), self.count_4x1(wx, wy + 3)];
                    let mut highest_n = 0;
                    let mut highest_nindex = 0usize;
                    for i in (0..4).rev() {
                        let n = nw[i];
                        if n <= highest_n {
                            continue;
                        }
                        let ni = neighbors[i];
                        if ni == r {
                            continue;
                        }
                        if ni < 0x2000 {
                            if ni >= 5000 {
                                continue;
                            }
                            if self.regs[ni].walkable() {
                                highest_n = n;
                                highest_nindex = ni;
                            }
                        } else {
                            let set = (i == 0 && self.count_4x1(wx, wy - 1) != 0)
                                || (i == 1 && self.count_1x4(wx - 1, wy) != 0)
                                || (i == 2 && self.count_1x4(wx + 4, wy) != 0)
                                || (i == 3 && self.count_4x1(wx, wy + 4) != 0);
                            if set {
                                highest_n = n;
                                highest_nindex = ni;
                            }
                        }
                    }
                    if highest_n != 0 {
                        r2 = Some(if highest_nindex < 0x2000 { highest_nindex } else { self.splits[highest_nindex - 0x2000].1 });
                    }
                } else {
                    let uw = |b: bool| if b { 0usize } else { 1 };
                    let nu = [
                        4 - self.count_4x1(wx, wy),
                        4 - self.count_1x4(wx, wy),
                        4 - self.count_1x4(wx + 3, wy),
                        4 - self.count_4x1(wx, wy + 3),
                        uw(self.is_walkable(wx, wy)),
                        uw(self.is_walkable(wx + 3, wy)),
                        uw(self.is_walkable(wx, wy + 3)),
                        uw(self.is_walkable(wx + 3, wy + 3)),
                    ];
                    let mut highest_n = 0;
                    let mut highest_nindex = 0usize;
                    for i in (0..8).rev() {
                        let n = nu[i];
                        if n <= highest_n {
                            continue;
                        }
                        let ni = neighbors[i];
                        if ni == r {
                            continue;
                        }
                        if ni < 0x2000 {
                            if ni >= 5000 {
                                continue;
                            }
                            if !self.regs[ni].walkable() {
                                highest_n = n;
                                highest_nindex = ni;
                            }
                        } else {
                            let set = (i == 0 && self.count_4x1(wx, wy - 1) != 4)
                                || (i == 1 && self.count_1x4(wx - 1, wy) != 4)
                                || (i == 2 && self.count_1x4(wx + 4, wy) != 4)
                                || (i == 3 && self.count_4x1(wx, wy + 4) != 4)
                                || (i == 4 && !self.is_walkable(wx - 1, wy - 1))
                                || (i == 5 && !self.is_walkable(wx + 4, wy - 1))
                                || (i == 6 && !self.is_walkable(wx - 1, wy + 4))
                                || (i == 7 && !self.is_walkable(wx + 4, wy + 4));
                            if set {
                                highest_n = n;
                                highest_nindex = ni;
                            }
                        }
                    }
                    if highest_n != 0 {
                        r2 = Some(if highest_nindex < 0x2000 { highest_nindex } else { self.splits[highest_nindex - 0x2000].2 });
                    }
                }
                match r2 {
                    None => mask = if r_walkable { 0 } else { 0xffff },
                    Some(r2i) if r2i == r => mask = if r_walkable { 0 } else { 0xffff },
                    Some(r2i) => {
                        if !r_walkable && !self.regs[r2i].walkable() {
                            mask = 0xffff;
                        }
                    }
                }
                self.tri[y * 256 + x] = 0x2000 + self.splits.len();
                let other = r2.unwrap_or(r);
                if r_walkable {
                    self.splits.push((mask, r, other));
                } else {
                    self.splits.push((mask, other, r));
                }
            }
        }
        Ok(())
    }

    fn regions_create(&mut self) -> Result<()> {
        let (w, h) = (self.w, self.h);
        self.set_unwalkable_flags()?;
        for y in 0..h {
            for x in 0..w {
                let f = self.flags[y * w + x] as u32;
                self.tri[y * 256 + x] = if f & TILE_WALKABLE == 0 {
                    0x1ffd
                } else if f & TILE_MIDDLE != 0 {
                    0x1ff9
                } else if f & TILE_HIGH != 0 {
                    0x1ffa
                } else {
                    0x1ffb
                };
            }
        }
        self.create_unreachable_bottom_region()?;
        self.create_regions()
    }

    fn create_contours(&mut self) -> Result<[Vec<ContourRow>; 4]> {
        const CLUT: [i64; 16] = [-1, -1, 8, -1, 8, 8, -1, 8, 0, -1, 8, 0, 7, 8, -1, 7];
        const NLUT: [i64; 16] = [8, -1, 8, 8, -1, 8, -1, -1, 7, -1, 8, 7, 0, 8, -1, 0];
        const NREL: [[i64; 2]; 4] = [[1, -1], [1, 1], [-1, 1], [-1, -1]];
        let (ww, wh) = ((self.w * 4) as i64, (self.h * 4) as i64);
        let mut out: [Vec<ContourRow>; 4] = Default::default();
        let (mut next_x, mut next_y) = (0i64, 0i64);
        loop {
            // next()
            {
                let (mut x, mut y) = (next_x, next_y);
                if x >= ww {
                    bail!("create_contours::next: unreachable");
                }
                x = x / 4 * 4;
                let (sx, sy) = (x, y);
                let mut done = false;
                while self.is_every_dir_walkable(x, y)
                    && self.is_every_dir_walkable(x + 1, y)
                    && self.is_every_dir_walkable(x + 2, y)
                    && self.is_every_dir_walkable(x + 3, y)
                {
                    x += 4;
                    if x == ww {
                        x = 0;
                        y += 1;
                        if y == wh {
                            y = 0;
                        }
                    }
                    if x == sx && y == sy {
                        done = true;
                        break;
                    }
                }
                if done {
                    break;
                }
                while !self.is_walkable(x, y) || self.is_every_dir_walkable(x, y) {
                    x += 1;
                    if x == ww {
                        bail!("create_contours: out of bounds");
                    }
                }
                next_x = x;
                next_y = y;
            }

            let (mut x, mut y) = (next_x, next_y);
            if self.is_dir_walkable(x, y, 0) && self.is_dir_walkable(x, y, 1) && self.is_dir_unwalkable(x, y, 2) {
                y += 1;
                x -= 1;
            }
            let mut first_unwalkable_dir = 0i64;
            let mut lut1val: i64 = if self.is_dir_unwalkable(x, y, 0) && self.is_dir_unwalkable(x, y, 3) { 0 } else { 1 };
            for i in 0..4 {
                if self.is_dir_unwalkable(x, y, i) {
                    first_unwalkable_dir = i;
                    break;
                }
            }
            let clut_index = (first_unwalkable_dir + 4 * lut1val) as usize;
            let start_cx = CLUT[clut_index * 2] + x * 8;
            let start_cy = CLUT[clut_index * 2 + 1] + y * 8;
            self.flip_dir(x, y, first_unwalkable_dir);
            let (mut cx, mut cy) = (start_cx, start_cy);
            let mut cur_dir = first_unwalkable_dir;
            loop {
                let next_dir = (cur_dir + 1) & 3;
                let relx = if next_dir == 1 { 1 } else if next_dir == 3 { -1 } else { 0 };
                let rely = if next_dir == 0 { -1 } else if next_dir == 2 { 1 } else { 0 };
                self.flip_dir(x, y, cur_dir);
                let mut next_walkable = 0i64;
                if self.is_dir_walkable(x, y, next_dir) {
                    next_walkable = 1;
                    while self.is_dir_unwalkable(x + relx, y + rely, cur_dir) {
                        x += relx;
                        y += rely;
                        self.flip_dir(x, y, cur_dir);
                        if self.is_dir_unwalkable(x, y, next_dir) {
                            next_walkable = 0;
                            break;
                        }
                    }
                }
                let nlut_index = (cur_dir + 4 * next_walkable) as usize;
                let nx = NLUT[nlut_index * 2] + x * 8;
                let ny = NLUT[nlut_index * 2 + 1] + y * 8;
                let flags0 = (cur_dir ^ (2 * lut1val) ^ (!(2 * cur_dir) & 3)) as u8;
                let flags1 = (cur_dir ^ (2 * (next_walkable ^ (cur_dir & 1))) ^ 1) as u8;
                let (f0, f1) = ((flags0 & 3) as i64, (flags1 & 3) as i64);
                let (v, flags) = match cur_dir {
                    0 => ([cy, cx, nx], f0 | 4 * (f1 | 4 * (lut1val | 2 * next_walkable))),
                    1 => ([cx, cy, ny], f0 | 4 * (f1 | 4 * (lut1val | 2 * next_walkable))),
                    2 => ([cy, nx, cx], f1 | 4 * (f0 | 4 * (next_walkable | 2 * lut1val))),
                    _ => ([cx, ny, cy], f1 | 4 * (f0 | 4 * (next_walkable | 2 * lut1val))),
                };
                out[cur_dir as usize].push(ContourRow { v: v.map(|a| a as i32), dir: cur_dir as u32, flags: (flags as u8) as u32 });
                if next_walkable == 0 {
                    cur_dir = next_dir;
                } else {
                    x += NREL[cur_dir as usize][0];
                    y += NREL[cur_dir as usize][1];
                    cur_dir = if cur_dir == 0 { 3 } else { cur_dir - 1 };
                }
                cx = nx;
                cy = ny;
                lut1val = next_walkable;
                if cx == start_cx && cy == start_cy {
                    break;
                }
            }
            self.flip_dir(x, y, cur_dir);
        }
        // std::sort by (v[0], v[1]) in C++ (unstable); ties would be identical segments.
        for v in &mut out {
            v.sort_by(|a, b| (a.v[0], a.v[1]).cmp(&(b.v[0], b.v[1])));
        }
        Ok(out)
    }

    fn export_regions(&self) -> (Vec<RegionRow>, Vec<u16>) {
        let mut nb: Vec<u16> = Vec::new();
        let mut rows = Vec::with_capacity(self.regs.len());
        for r in &self.regs {
            let walkable_first = nb.len() as u32;
            nb.extend(r.walk.iter().map(|&v| v as u16));
            let non_walkable_first = nb.len() as u32;
            nb.extend(r.nonwalk.iter().map(|&v| v as u16));
            rows.push(RegionRow {
                flags: r.flags as u32,
                index: r.index as u32,
                tile_center: r.tile_center.map(|v| v as i32),
                tile_area: r.tile_area.map(|v| v as i32),
                center: r.center,
                area: r.area,
                tile_count: r.tile_count as u32,
                group_index: r.group_index as u32,
                walkable_first,
                walkable_n: r.walk.len() as u32,
                non_walkable_first,
                non_walkable_n: r.nonwalk.len() as u32,
            });
        }
        (rows, nb)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// generate_sight_values (bwgame.h:20912)
// ---------------------------------------------------------------------------------------------------------------

/// `map_tile_width` feeds `relative_tile_index`, so the result is per map width.
pub fn generate_sight_values(map_tile_width: i32) -> Result<(Vec<SightRow>, Vec<MaskNode>)> {
    let mut rows = Vec::new();
    let mut all = Vec::new();
    for i in 0..12i32 {
        let (max_width, max_height, min_width, min_height) = (3 + i * 2, 3 + i * 2, 3, 3);
        let min_mask_size = min_width * min_height;
        let size = (max_width * max_height) as usize;
        let mut masked = vec![false; size];
        let mut mask = |index: i32| -> Result<()> {
            if index < 0 || index as usize >= size {
                bail!("attempt to mask invalid base mask index {index} (size {size})");
            }
            masked[index as usize] = true;
            Ok(())
        };
        let offx = max_width / 2 - min_width / 2;
        let offy = max_height / 2 - min_height / 2;
        for y in 0..min_height {
            for x in 0..min_width {
                mask((offy + y) * max_width + offx + x)?;
            }
        }
        // generate_base_mask
        {
            let offset = max_height / 2 - max_width / 2;
            let half_width = max_width / 2;
            let mut max_x2 = half_width;
            let mut max_x1 = half_width * 2;
            let mut cur_x1 = 0;
            let mut cur_x2 = half_width;
            let mut i2 = 0;
            let mut max_i = half_width;
            let mut cursize1 = 0;
            let mut cursize2 = half_width * half_width;
            let mut min_cursize2 = half_width * (half_width - 1);
            let mut min_cursize2_chg = half_width * 2;
            loop {
                if cur_x1 <= max_x1 {
                    for k in 0..=max_x1 - cur_x1 {
                        mask((offset + cur_x2) * max_width + cur_x1 + k)?;
                        mask((offset + max_x2) * max_width + cur_x1 + k)?;
                    }
                }
                if cur_x2 <= max_x2 {
                    for k in 0..=max_x2 - cur_x2 {
                        mask((offset + cur_x1) * max_width + cur_x2 + k)?;
                        mask((offset + max_x1) * max_width + cur_x2 + k)?;
                    }
                }
                cursize2 += 1 - cursize1 - 2;
                cursize1 += 2;
                cur_x2 -= 1;
                max_x2 += 1;
                if cursize2 <= min_cursize2 {
                    max_i -= 1;
                    cur_x1 += 1;
                    max_x1 -= 1;
                    min_cursize2 -= min_cursize2_chg - 2;
                    min_cursize2_chg -= 2;
                }
                i2 += 1;
                if i2 > max_i {
                    break;
                }
            }
        }
        let masked_count = masked.iter().filter(|&&m| m).count() as i32;
        let ext_masked_count = masked_count - min_mask_size;
        let mut maskdat = vec![MaskNode::default(); masked_count as usize];
        const NONE: u32 = u32::MAX;
        let mut node: Vec<u32> = vec![NONE; size];
        let center_index = (max_height / 2 * max_width + max_width / 2) as i64;
        node[center_index as usize] = 0;
        let at = |rel: i64| -> Result<usize> {
            let idx = center_index + rel;
            if idx < 0 || idx as usize >= size {
                bail!("attempt to access invalid base mask center-relative index {idx} (size {size})");
            }
            Ok(idx as usize)
        };
        let mut next_entry_index = 1usize;
        let (mut cur_x, mut cur_y) = (-1i32, -1i32);
        let mut added_count = 1;
        const DX: [i32; 4] = [1, 0, -1, 0];
        const DY: [i32; 4] = [0, 1, 0, -1];
        let mut ii = 2;
        while added_count < masked_count {
            for dir in 0..4usize {
                let max_i = [max_height, max_width, max_height, max_width];
                let (mut this_x, mut this_y, n);
                if ii > max_i[dir] {
                    this_x = cur_x + ii * DX[dir];
                    this_y = cur_y + ii * DY[dir];
                    n = 1;
                } else {
                    this_x = cur_x + DX[dir];
                    this_y = cur_y + DY[dir];
                    n = (max_i[(dir + 1) % 4] - 1).min(ii);
                }
                for _ in 0..n {
                    let slot = at((this_y * max_width + this_x) as i64)?;
                    if masked[slot] && (this_x != 0 || this_y != 0) {
                        let entry = next_entry_index;
                        next_entry_index += 1;
                        if entry >= maskdat.len() {
                            bail!("maskdat.at({entry}) out of range");
                        }
                        let (mut prev_x, mut prev_y) = (this_x, this_y);
                        if prev_x > 0 {
                            prev_x -= 1;
                        } else if prev_x < 0 {
                            prev_x += 1;
                        }
                        if prev_y > 0 {
                            prev_y -= 1;
                        } else if prev_y < 0 {
                            prev_y += 1;
                        }
                        let (prev, prev2);
                        if prev_x.abs() == prev_y.abs() || (this_x == 0 && DX[dir] != 0) || (this_y == 0 && DY[dir] != 0) {
                            prev = node[at((prev_y * max_width + prev_x) as i64)?];
                            prev2 = NONE;
                        } else {
                            prev = node[at((prev_y * max_width + prev_x) as i64)?];
                            let (mut p2x, mut p2y) = (prev_x, prev_y);
                            if p2x.abs() <= p2y.abs() {
                                if this_x >= 0 {
                                    p2x += 1;
                                } else {
                                    p2x -= 1;
                                }
                            } else if this_y >= 0 {
                                p2y += 1;
                            } else {
                                p2y -= 1;
                            }
                            prev2 = node[at((p2y * max_width + p2x) as i64)?];
                        }
                        maskdat[entry] = MaskNode {
                            prev,
                            prev2,
                            relative_tile_index: this_y * map_tile_width + this_x,
                            x: this_x,
                            y: this_y,
                        };
                        node[slot] = entry as u32;
                        added_count += 1;
                    }
                    this_x += DX[dir];
                    this_y += DY[dir];
                }
                cur_x = this_x - DX[dir];
                cur_y = this_y - DY[dir];
            }
            if ii < max_width - 1 {
                cur_x -= 1;
            }
            if ii < max_height - 1 {
                cur_y -= 1;
            }
            ii += 2;
        }
        rows.push(SightRow {
            max_width,
            max_height,
            min_width,
            min_height,
            min_mask_size,
            ext_masked_count,
            first: all.len() as u32,
            n: maskdat.len() as u32,
        });
        all.extend(maskdat);
    }
    Ok((rows, all))
}

// ---------------------------------------------------------------------------------------------------------------
// calculate_unit_strengths / get_unit_strength (bwgame.h:20828-20910)
// ---------------------------------------------------------------------------------------------------------------

fn isqrt_u32(mut n: u32) -> u32 {
    let mut r = 0u32;
    let mut p = 1u32 << 30;
    while p > n {
        p /= 4;
    }
    while p != 0 {
        if n >= r + p {
            n -= r + p;
            r += 2 * p;
        }
        r /= 2;
        p /= 4;
    }
    r
}

/// `unit` is the dat row of unit type `id`; `weapon` the weapon row (caller resolves the null weapon).
fn get_unit_strength(id: usize, unit: &UnitRow, weapon: &WeaponRow) -> Result<i32> {
    match id {
        13 | 73 | 85 => return Ok(0), // Vulture_Spider_Mine, Interceptor, Scarab
        _ => {}
    }
    let mut hp = unit.hitpoints >> 8; // fp8 integer_part
    if unit.has_shield != 0 {
        hp += unit.shield_points;
    }
    if hp == 0 {
        return Ok(0);
    }
    let (bullet_count, cd, dmg, range) = (weapon.bullet_count, weapon.cooldown, weapon.damage_amount, weapon.max_range);
    if cd == 0 {
        bail!("get_unit_strength: zero cooldown (unit {id}); OpenBW would divide by zero");
    }
    let a = (range as u32 / cd as u32).wrapping_mul(bullet_count as u32).wrapping_mul(dmg as u32);
    let b = (((hp as i64).wrapping_mul((bullet_count.wrapping_mul(dmg).wrapping_shl(11)) as i64 / cd as i64)) >> 8) as u32;
    let x = a.wrapping_add(b);
    // (int)(sqrt(x) * 7.58)
    let score = if x == 0 {
        0u32
    } else {
        let mut value = isqrt_u32(x).wrapping_mul(758) / 100;
        let mut n = 8u32;
        while n > 0 {
            let nv = value + n / 2 + 1;
            let r = ((nv as u64 * nv as u64 * 10000) / (758 * 758)) as u32;
            if r < x {
                value = nv;
                n -= n / 2 + 1;
            } else {
                n /= 2;
            }
        }
        value
    } as i32;
    Ok(match id {
        7 | 41 | 64 => score / 4,  // SCV, Drone, Probe
        32 | 43 | 65 => score * 2, // Firebat, Mutalisk, Zealot
        47 | 50 => score / 16,     // Scourge, Infested_Terran
        83 => score / 10,          // Reaver
        _ => score,
    })
}

/// Returns (air, ground) strength per unit type id (228 entries each).
pub fn calculate_unit_strengths(units: &[UnitRow], weapons: &[WeaponRow]) -> Result<(Vec<i32>, Vec<i32>)> {
    const N: usize = 228;
    if units.len() < N {
        bail!("units table has {} rows, need {N}", units.len());
    }
    let weapon = |id: i32| -> Option<&WeaponRow> {
        if id >= 0 && (id as usize) < weapons.len() {
            Some(&weapons[id as usize])
        } else {
            None
        }
    };
    let mut air = vec![0i32; N];
    let mut ground = vec![0i32; N];
    for idx in 0..N {
        let unit = &units[idx];
        let (mut air_s, mut ground_s) = (0i32, 0i32);
        let is_egg = matches!(idx, 36 | 59 | 97);
        if idx != 35 && !is_egg {
            // attacking type: carrier -> interceptor, reaver -> scarab, else turret (if any)
            let at = match idx {
                72 | 82 => 73,
                83 | 81 => 85,
                _ => {
                    let t = unit.turret_unit_type;
                    if t >= 0 && (t as usize) < N {
                        t as usize
                    } else {
                        idx
                    }
                }
            };
            let au = &units[at];
            air_s = match weapon(au.air_weapon) {
                None => 1,
                Some(w) => get_unit_strength(idx, unit, w)?,
            };
            ground_s = match weapon(au.ground_weapon) {
                None => 1,
                Some(w) => get_unit_strength(idx, unit, w)?,
            };
        }
        if air_s == 1 && ground_s > air_s {
            air_s = 0;
        }
        if ground_s == 1 && air_s > ground_s {
            ground_s = 0;
        }
        air[idx] = air_s;
        ground[idx] = ground_s;
    }
    Ok((air, ground))
}
