use crate::*;
use bw_sim::consts::DIRECTION_TABLE;
use bw_sim::enums::{tile_t, unit_t};
use bw_sim::layout::N_UNIT_TYPES;
use bw_sim::tables::Tables;
use bytemuck::{Pod, Zeroable};
use half::f16;
use std::mem::{offset_of, size_of};

pub const OBS_ABI_VERSION: u32 = 1;
pub const TOKENS: usize = 256;
pub const CHANNELS: usize = 24;
pub const MINIMAP_SIDE: usize = 64;
pub const CELLS: usize = MINIMAP_SIDE * MINIMAP_SIDE;
pub const DENSE_OBS_BYTES: usize = 47_504;
pub const COMPACT_OBS_BYTES: usize = 28_560;
pub const MORE_PAGES: u32 = 1 << 31;
pub const TERMINAL_OBS: u32 = 1 << 30;
pub const ELAPSED_FRAME_MASK: u32 = TERMINAL_OBS - 1;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct DenseObs {
    pub entities: [[u16; CHANNELS]; TOKENS],
    pub spatial: [[[u8; MINIMAP_SIDE]; MINIMAP_SIDE]; 8],
    pub scalars: [f32; 32],
    pub verb_masks: [u32; TOKENS],
    pub target_masks: [[u32; 8]; 8],
    pub handle_sidecar: [u32; TOKENS],
    /// Epoch, exact frame, elapsed BW frames and flags, reward bits.
    pub meta: [u32; 4],
}

/// The dynamic policy page. Read height and walkability from the matching static map.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct CompactObs {
    pub entities: [[u16; CHANNELS]; TOKENS],
    /// Visible, explored, and visible creep. Cell (x, y) is bit (y * 64 + x) % 32.
    pub binary: [[u32; CELLS / 32]; 3],
    /// Own density, enemy density, and visible resources.
    pub density: [[[u8; MINIMAP_SIDE]; MINIMAP_SIDE]; 3],
    pub scalars: [f32; 32],
    pub verb_masks: [u32; TOKENS],
    pub target_masks: [[u32; 8]; 8],
    pub handle_sidecar: [u32; TOKENS],
    /// Epoch, exact frame, elapsed BW frames and flags, reward bits.
    pub meta: [u32; 4],
}

const _: () = {
    assert!(size_of::<DenseObs>() == DENSE_OBS_BYTES);
    assert!(offset_of!(DenseObs, spatial) == 12_288);
    assert!(offset_of!(DenseObs, scalars) == 45_056);
    assert!(offset_of!(DenseObs, verb_masks) == 45_184);
    assert!(offset_of!(DenseObs, target_masks) == 46_208);
    assert!(offset_of!(DenseObs, handle_sidecar) == 46_464);
    assert!(offset_of!(DenseObs, meta) == 47_488);
    assert!(size_of::<CompactObs>() == COMPACT_OBS_BYTES);
    assert!(offset_of!(CompactObs, binary) == 12_288);
    assert!(offset_of!(CompactObs, density) == 13_824);
    assert!(offset_of!(CompactObs, scalars) == 26_112);
    assert!(offset_of!(CompactObs, verb_masks) == 26_240);
    assert!(offset_of!(CompactObs, target_masks) == 27_264);
    assert!(offset_of!(CompactObs, handle_sidecar) == 27_520);
    assert!(offset_of!(CompactObs, meta) == 28_544);
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct UnitFeatures {
    pub max_hp: i32,
    pub max_shield: i32,
    pub build_time: i32,
}

pub struct StaticMap {
    pub height: [u8; CELLS],
    pub walkable: [u8; CELLS],
    pub unit_features: [UnitFeatures; N_UNIT_TYPES as usize],
    pub resources: Vec<StaticResource>,
}

impl StaticMap {
    pub fn from_tables(t: &Tables<'_>, resources: Vec<StaticResource>) -> Self {
        let w = t.map.tile_width as usize;
        let h = t.map.tile_height as usize;
        let side = w.max(h).max(MINIMAP_SIDE);
        let mut result = Self {
            height: [0; CELLS],
            walkable: [0; CELLS],
            unit_features: std::array::from_fn(|i| {
                let r = t.units.get(i).unwrap();
                UnitFeatures {
                    max_hp: r.hitpoints,
                    max_shield: r.shield_points << 8,
                    build_time: r.build_time,
                }
            }),
            resources,
        };
        let mut total = [0u8; CELLS];
        let mut walkable = [0u8; CELLS];
        for y in 0..h {
            for x in 0..w {
                let cell = (y * MINIMAP_SIDE / side) * MINIMAP_SIDE + x * MINIMAP_SIDE / side;
                let i = y * w + x;
                let flags = u32::from(t.map.initial_tile_flags[i]);
                result.height[cell] = result.height[cell].max(terrain_height(flags));
                total[cell] += 16;
                walkable[cell] += if flags & tile_t::flag_walkable != 0 {
                    16
                } else if flags & tile_t::flag_partially_walkable != 0 {
                    t.map
                        .vf4
                        .get((t.map.initial_tile_mega[i] & 0x7fff) as usize)
                        .unwrap()
                        .into_iter()
                        .filter(|&f| f & 1 != 0)
                        .count() as u8
                } else {
                    0
                };
            }
        }
        for (i, &n) in total.iter().enumerate().filter(|&(_, &n)| n != 0) {
            result.walkable[i] =
                ((u16::from(walkable[i]) * 255 + u16::from(n) / 2) / u16::from(n)) as u8;
        }
        result
    }

    pub fn gpu_words(&self) -> Vec<u32> {
        let mut out = Vec::new();
        for plane in [&self.height, &self.walkable] {
            out.extend(
                plane
                    .chunks_exact(4)
                    .map(|b| u32::from_le_bytes(b.try_into().unwrap())),
            );
        }
        out.extend_from_slice(bytemuck::cast_slice(&self.unit_features));
        out.extend_from_slice(bytemuck::cast_slice(&DIRECTION_TABLE));
        out.extend(
            self.resources
                .iter()
                .map(|r| u32::from(r.x as u16) | u32::from(r.y as u16) << 16),
        );
        out
    }
}

fn terrain_height(flags: u32) -> u8 {
    if flags & tile_t::flag_very_high != 0 {
        255
    } else if flags & tile_t::flag_high != 0 {
        170
    } else if flags & tile_t::flag_middle != 0 {
        85
    } else {
        0
    }
}

pub(crate) fn visible(row: &DynamicRow, pov: Pov) -> bool {
    row.observer_keys[pov as usize] & OBSERVABLE != 0
}

pub(crate) fn visible_rows(slab: &WorldSlab, pov: Pov) -> impl Iterator<Item = &DynamicRow> {
    slab.entities.iter().filter(move |r| visible(r, pov))
}

pub(crate) fn page_count(n: usize) -> usize {
    n.div_ceil(TOKENS).max(1)
}

pub(crate) fn loaded(row: &DynamicRow) -> bool {
    row.status & unit_t::status_flag_loaded != 0
}

fn target_classes(row: &DynamicRow, pov: Pov) -> [bool; 8] {
    let owner = row.owner();
    let on_map = !loaded(row);
    let air = row.status & unit_t::status_flag_flying != 0;
    [
        owner == pov as usize,
        owner < 2 && owner != pov as usize,
        owner == 2,
        on_map && !air,
        on_map && air,
        on_map && row.type_owner & RESOURCE != 0,
        on_map && row.type_owner & TRANSPORT != 0,
        on_map && owner != pov as usize && row.status & unit_t::status_flag_invincible == 0,
    ]
}

fn fraction(raw: i32, max: i32) -> f32 {
    // Q8 is exactly representable as f16. Downshift unusually large ranges before multiplying.
    let max = max.max(1) as u32;
    let shift = u32::BITS.saturating_sub(max.leading_zeros() + 23);
    let value = (raw.max(0) as u32).min(max) >> shift;
    let max = max >> shift;
    ((value * 256 + max / 2) / max) as f32 * (1.0 / 256.0)
}

fn position(fp8: i32) -> f32 {
    fp8 as f32 * (1.0 / 1_048_576.0)
}

fn features(slab: &WorldSlab, map: &StaticMap, row: &DynamicRow, pov: Pov) -> [u16; CHANNELS] {
    let own = row.owner() == pov as usize;
    let dat = map.unit_features[row.unit_type() as usize];
    let dir = DIRECTION_TABLE[(row.order_phase_heading >> 24) as usize];
    let order = row.order_phase_heading as u16;
    let target = if !own {
        [-1.0; 2]
    } else if row.target_handle != 0 {
        slab.row(row.target_handle)
            .filter(|t| visible(t, pov))
            .map_or([-1.0; 2], |t| [position(t.x), position(t.y)])
    } else {
        let [x, y] = [row.goal as i16, (row.goal >> 16) as i16];
        [position(i32::from(x) << 8), position(i32::from(y) << 8)]
    };
    let (cargo, progress) = if own {
        let (count, left, ty) = slab
            .extension(row.ext_idx, Extension::Unit)
            .map_or((0, 0, row.unit_type() as usize), |e| {
                (e[0], e[1] as i32, e[2] as usize)
            });
        let time = map.unit_features[ty].build_time.max(0);
        (count as f32, fraction(time - left.clamp(0, time), time))
    } else {
        (-1.0, -1.0)
    };
    let private = |value: u32| if own { value.min(32_768) as f32 } else { -1.0 };
    let status = |mask| f32::from(u8::from(row.status & mask != 0));
    [
        1.0,
        f32::from(row.unit_type()),
        if own {
            0.0
        } else if row.owner() == 2 {
            2.0
        } else {
            1.0
        },
        position(row.x),
        position(row.y),
        fraction(row.hp, dat.max_hp),
        fraction(row.shield, dat.max_shield),
        if own {
            row.energy as f32 * (1.0 / 256.0)
        } else {
            -1.0
        },
        dir[0] as f32 * (1.0 / 256.0),
        dir[1] as f32 * (1.0 / 256.0),
        private(row.ground_ready.saturating_sub(slab.header.frame)),
        private(row.air_ready.saturating_sub(slab.header.frame)),
        private(u32::from(order)),
        target[0],
        target[1],
        cargo,
        progress,
        status(unit_t::status_flag_completed),
        status(unit_t::status_flag_flying),
        status(unit_t::status_flag_burrowed),
        status(unit_t::status_flag_cloaked | unit_t::status_flag_requires_detector),
        f32::from(u8::from(row.observer_keys[pov as usize] & DETECTED != 0)),
        f32::from(u8::from(row.type_owner & SIEGED != 0)),
        if loaded(row) {
            2.0
        } else {
            f32::from(u8::from(row.type_owner & TRANSPORT != 0))
        },
    ]
    .map(|v| f16::from_f32(v).to_bits())
}

fn tile_index(slab: &WorldSlab, x: i32, y: i32) -> Option<(usize, usize)> {
    (x >= 0 && y >= 0 && x < slab.header.width as i32 && y < slab.header.height as i32)
        .then_some((x as usize, y as usize))
}

fn cell(x: usize, y: usize, side: usize) -> (usize, usize) {
    (x * MINIMAP_SIDE / side, y * MINIMAP_SIDE / side)
}

/// Encodes an existing page for one observer. Page zero exists even for an empty view.
pub fn encode_obs_cpu(
    slab: &WorldSlab,
    map: &StaticMap,
    pov: Pov,
    page: u16,
    engine_id: u32,
) -> DenseObs {
    let compact = encode_obs_compact_cpu(slab, map, pov, page, engine_id);
    let mut spatial = [[[0; MINIMAP_SIDE]; MINIMAP_SIDE]; 8];
    for (dst, bits) in [0, 1, 4].into_iter().zip(compact.binary) {
        for (cell, byte) in spatial[dst].as_flattened_mut().iter_mut().enumerate() {
            *byte = ((bits[cell / 32] >> (cell % 32)) & 1) as u8 * 255;
        }
    }
    spatial[2].as_flattened_mut().copy_from_slice(&map.height);
    spatial[3].as_flattened_mut().copy_from_slice(&map.walkable);
    spatial[5..].copy_from_slice(&compact.density);
    DenseObs {
        entities: compact.entities,
        spatial,
        scalars: compact.scalars,
        verb_masks: compact.verb_masks,
        target_masks: compact.target_masks,
        handle_sidecar: compact.handle_sidecar,
        meta: compact.meta,
    }
}

/// Encodes an existing page with bit-packed dynamic planes and no static terrain.
pub fn encode_obs_compact_cpu(
    slab: &WorldSlab,
    map: &StaticMap,
    pov: Pov,
    page: u16,
    engine_id: u32,
) -> CompactObs {
    assert_eq!(
        slab.resources.len(),
        map.resources.len(),
        "resource geometry does not match slab"
    );
    let mut out = CompactObs::zeroed();
    let visible: Vec<_> = visible_rows(slab, pov).collect();
    let pages = page_count(visible.len());
    assert!((page as usize) < pages, "observation page out of range");
    let start = page as usize * TOKENS;
    for (token, row) in visible.iter().skip(start).take(TOKENS).enumerate() {
        out.entities[token] = features(slab, map, row, pov);
        out.verb_masks[token] = verb_mask(row, pov);
        out.handle_sidecar[token] = (start + token + 1) as u32;
        for (class, candidate) in target_classes(row, pov).into_iter().enumerate() {
            out.target_masks[class][token / 32] |= u32::from(candidate) << (token % 32);
        }
    }

    let w = slab.header.width as usize;
    let h = slab.header.height as usize;
    let side = w.max(h).max(MINIMAP_SIDE);
    for y in 0..h {
        for x in 0..w {
            let (cx, cy) = cell(x, y, side);
            let vis = slab.bitplanes.get(Plane::Visible, pov, x, y);
            let exp = slab.bitplanes.get(Plane::Explored, pov, x, y);
            let creep = vis && slab.bitplanes.get(Plane::Creep, Pov::First, x, y);
            let cell = cy * MINIMAP_SIDE + cx;
            let shift = cell % 32;
            out.binary[0][cell / 32] |= u32::from(vis) << shift;
            out.binary[1][cell / 32] |= u32::from(exp) << shift;
            out.binary[2][cell / 32] |= u32::from(creep) << shift;
        }
    }
    for row in visible.iter().filter(|r| r.owner() < 2 && !loaded(r)) {
        if let Some((x, y)) = tile_index(slab, row.x >> 13, row.y >> 13) {
            let (cx, cy) = cell(x, y, side);
            let channel = usize::from(row.owner() != pov as usize);
            out.density[channel][cy][cx] = out.density[channel][cy][cx].saturating_add(1);
        }
    }
    for (r, geo) in slab.resources.iter().zip(&map.resources) {
        if let Some((x, y)) = tile_index(slab, geo.x >> 5, geo.y >> 5) {
            if slab.bitplanes.get(Plane::Visible, pov, x, y) {
                let (cx, cy) = cell(x, y, side);
                let amount = (r.amount.max(0) as u32).div_ceil(16).min(255) as u8;
                out.density[2][cy][cx] = out.density[2][cy][cx].saturating_add(amount);
            }
        }
    }

    let h = &slab.header;
    let p = &h.players[pov as usize];
    out.scalars[..18].copy_from_slice(&[
        engine_id as f32,
        h.engine_mode as f32,
        f32::from(page),
        pages as f32,
        visible.len() as f32,
        p.minerals as f32,
        p.gas as f32,
        p.supply_used[0] as f32,
        p.supply_used[1] as f32,
        p.supply_used[2] as f32,
        p.supply_max[0] as f32,
        p.supply_max[1] as f32,
        p.supply_max[2] as f32,
        p.race as f32,
        h.frame as f32,
        h.width as f32,
        h.height as f32,
        pov as usize as f32,
    ]);
    out.meta = [
        h.epoch,
        h.frame,
        (h.elapsed_frames & ELAPSED_FRAME_MASK)
            | u32::from(h.status & TERMINAL != 0) * TERMINAL_OBS
            | u32::from(page as usize + 1 < pages) * MORE_PAGES,
        p.reward_bits,
    ];
    out
}
