//! .scx/.scm map loading: MPQ -> staredit/scenario.chk -> chunks. Only what the
//! simulation needs: DIM, ERA, MTXM, UNIT, OWNR, SIDE (openbw load_map_data semantics).

use crate::mpq::Mpq;
use crate::tileset::*;
use anyhow::{anyhow, bail, Result};
use bytemuck::{Pod, Zeroable};
use std::path::Path;

pub const START_LOCATION: i32 = 214;

/// One UNIT entry (36 bytes on disk), widened to i32 fields.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct MapUnit {
    pub id: i32,
    pub x: i32,
    pub y: i32,
    pub unit_type: i32,
    pub link: i32,
    pub valid_flags: i32,
    pub valid_props: i32,
    pub owner: i32,
    pub hp_pct: i32,
    pub shield_pct: i32,
    pub energy_pct: i32,
    pub resources: i32,
    pub hangar: i32,
    pub flags: i32,
    pub related: i32,
}

/// One THG2 entry (10 bytes): `flags & 0x10` = sprite thingy (`id` = sprite type), else a unit (`id` = unit type).
#[derive(Clone, Copy, Debug, Default)]
pub struct MapThing {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub owner: u32,
    pub flags: u32,
}

pub struct Map {
    pub width: u32,
    pub height: u32,
    /// Index into `TILESET_NAMES`.
    pub tileset: u32,
    /// Raw MTXM tile ids (group<<4 | subtile), widened, row-major, len = width*height.
    pub tiles: Vec<u32>,
    pub units: Vec<MapUnit>,
    pub owner: [u8; 12],
    pub side: [u8; 12],
    /// THG2 entries in file order (created before the UNIT section).
    pub things: Vec<MapThing>,
    /// FORC: force index per player 0..8 (others 0); all zero if the chunk is empty.
    pub forces: [u8; 12],
    /// FORC: per-force flags (bit 8 = allied shared vision).
    pub force_flags: [u8; 4],
}

impl Map {
    pub fn open(path: impl AsRef<Path>) -> Result<Map> {
        let p = path.as_ref();
        let mpq = Mpq::open(p)?;
        let chk = mpq.read("staredit/scenario.chk").map_err(|e| anyhow!("{}: {e}", p.display()))?;
        Map::parse(&chk).map_err(|e| anyhow!("{}: {e}", p.display()))
    }

    pub fn parse(chk: &[u8]) -> Result<Map> {
        let mut chunks: Vec<(&[u8], &[u8])> = Vec::new();
        let mut p = 0;
        while p + 8 <= chk.len() {
            let len = u32::from_le_bytes(chk[p + 4..p + 8].try_into().unwrap()) as usize;
            if len > chk.len() - (p + 8) {
                break;
            }
            chunks.push((&chk[p..p + 4], &chk[p + 8..p + 8 + len]));
            p += 8 + len;
        }
        let all = |tag: &'static [u8; 4]| chunks.iter().filter(move |c| c.0 == tag).map(|c| c.1);
        let one = |tag: &'static [u8; 4]| {
            all(tag).last().ok_or_else(|| anyhow!("map is missing required chunk '{}'", String::from_utf8_lossy(tag)))
        };
        let u16at = |d: &[u8], o: usize| u16::from_le_bytes([d[o], d[o + 1]]) as u32;

        let dim = one(b"DIM ")?;
        let era = one(b"ERA ")?;
        if dim.len() < 4 || era.len() < 2 {
            bail!("DIM/ERA chunk too short");
        }
        let (width, height) = (u16at(dim, 0), u16at(dim, 2));
        let tileset = u16at(era, 0) % 8;

        let mut tiles = vec![0u32; (width * height) as usize];
        for m in all(b"MTXM") {
            for (i, c) in m.chunks(2).enumerate() {
                if i >= tiles.len() {
                    break;
                }
                // A trailing odd byte only replaces the low byte (openbw behaviour).
                tiles[i] = if c.len() == 2 { u16::from_le_bytes([c[0], c[1]]) as u32 } else { (tiles[i] & 0xff00) | c[0] as u32 };
            }
        }
        if all(b"MTXM").next().is_none() {
            bail!("map is missing required chunk 'MTXM'");
        }

        let mut units = Vec::new();
        for u in all(b"UNIT") {
            if u.len() % 36 != 0 {
                bail!("UNIT chunk length {} not a multiple of 36", u.len());
            }
            for e in u.chunks_exact(36) {
                let w = |o| u16at(e, o) as i32;
                let (ut, owner) = (w(8), e[16] as i32);
                units.push(MapUnit {
                    id: u32::from_le_bytes(e[0..4].try_into().unwrap()) as i32,
                    x: w(4),
                    y: w(6),
                    unit_type: ut,
                    link: w(10),
                    valid_flags: w(12),
                    valid_props: w(14),
                    owner,
                    hp_pct: e[17] as i32,
                    shield_pct: e[18] as i32,
                    energy_pct: e[19] as i32,
                    resources: u32::from_le_bytes(e[20..24].try_into().unwrap()) as i32,
                    hangar: w(24),
                    flags: w(26),
                    related: u32::from_le_bytes(e[32..36].try_into().unwrap()) as i32,
                });
            }
        }
        let twelve = |tag: &'static [u8; 4]| {
            let mut a = [0u8; 12];
            if let Some(d) = all(tag).last() {
                let n = d.len().min(12);
                a[..n].copy_from_slice(&d[..n]);
            }
            a
        };
        let mut things = Vec::new();
        for t in all(b"THG2") {
            for e in t.chunks_exact(10) {
                things.push(MapThing { id: u16at(e, 0), x: u16at(e, 2) as i32, y: u16at(e, 4) as i32, owner: e[6] as u32, flags: e[9] as u32 });
            }
        }
        // FORC (bwgame.h tag "FORC"): 8 player forces, 4 u16 name strings, 4 flag bytes; an empty chunk leaves zeros.
        let mut forces = [0u8; 12];
        let mut force_flags = [0u8; 4];
        if let Some(d) = all(b"FORC").last() {
            if d.len() >= 20 {
                forces[..8].copy_from_slice(&d[..8]);
                force_flags.copy_from_slice(&d[16..20]);
            }
        }
        Ok(Map { width, height, tileset, tiles, units, owner: twelve(b"OWNR"), side: twelve(b"SIDE"), things, forces, force_flags })
    }

    pub fn start_locations(&self) -> impl Iterator<Item = &MapUnit> {
        self.units.iter().filter(|u| u.unit_type == START_LOCATION)
    }

    /// Resource patches/geysers: Mineral_Field 176..=178, Vespene_Geyser 188.
    pub fn resources(&self) -> impl Iterator<Item = &MapUnit> {
        self.units.iter().filter(|u| matches!(u.unit_type, 176..=178 | 188))
    }

    /// Per-tile tile_t flags from cv5/vf4, before openbw's map-edge fix-ups
    /// (bottom rows forced unwalkable/unbuildable).
    pub fn tile_flags(&self, ts: &Tileset) -> Vec<u32> {
        const CV5_KEEP: u32 = !(TILE_WALKABLE | TILE_UNWALKABLE | TILE_VERY_HIGH | TILE_MIDDLE | TILE_HIGH | TILE_PARTIALLY_WALKABLE);
        self.tiles
            .iter()
            .map(|&raw| {
                let mut g = ((raw >> 4) & 0x7ff) as usize;
                if g >= ts.cv5.len() {
                    g = 0;
                }
                let row = &ts.cv5[g];
                let mega = row.mega[(raw & 0xf) as usize] as usize;
                ts.mega_flags.get(mega).copied().unwrap_or(0) | (row.flags & CV5_KEEP)
            })
            .collect()
    }
}
