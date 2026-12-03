//! Tileset pathing data: cv5 (tile groups -> megatile ids) and vf4 (per-megatile walk flags).
//! vx4/vr4 are rendering-only and not loaded. Flag derivation mirrors openbw load_tile_stuff.

use anyhow::{bail, Result};
use bytemuck::{Pod, Zeroable};

pub const TILESET_NAMES: [&str; 8] =
    ["badlands", "platform", "install", "AshWorld", "Jungle", "Desert", "Ice", "Twilight"];

// tile_t flag bits (openbw game_types.h).
pub const TILE_WALKABLE: u32 = 0x1;
pub const TILE_UNWALKABLE: u32 = 0x4;
pub const TILE_HAS_CREEP: u32 = 0x40;
pub const TILE_UNBUILDABLE: u32 = 0x80;
pub const TILE_VERY_HIGH: u32 = 0x100;
pub const TILE_MIDDLE: u32 = 0x200;
pub const TILE_HIGH: u32 = 0x400;
pub const TILE_PARTIALLY_WALKABLE: u32 = 0x2000;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Cv5Row {
    pub flags: u32,
    pub mega: [u32; 16],
}

pub struct Tileset {
    pub cv5: Vec<Cv5Row>,
    /// vf4 per megatile, 16 minitile flags (bit0 walkable, 1 middle, 2 high, 3 very high), widened.
    pub vf4: Vec<[u32; 16]>,
    /// Per-megatile tile_t flags derived from vf4 (walkable/unwalkable/partial/middle/high/very_high).
    pub mega_flags: Vec<u32>,
}

pub fn parse(cv5: &[u8], vf4: &[u8]) -> Result<Tileset> {
    if cv5.len() % 52 != 0 || vf4.len() % 32 != 0 {
        bail!("tileset: cv5 len {} / vf4 len {} not multiples of 52 / 32", cv5.len(), vf4.len());
    }
    let w = |b: &[u8], i: usize| u16::from_le_bytes([b[2 * i], b[2 * i + 1]]) as u32;
    let cv5 = cv5
        .chunks_exact(52)
        .map(|g| {
            let mut mega = [0u32; 16];
            for (i, m) in mega.iter_mut().enumerate() {
                *m = w(g, 10 + i);
            }
            Cv5Row { flags: w(g, 1), mega }
        })
        .collect();
    let vf4: Vec<[u32; 16]> = vf4
        .chunks_exact(32)
        .map(|m| std::array::from_fn(|i| w(m, i)))
        .collect();
    let mega_flags = vf4
        .iter()
        .map(|m| {
            let n = |bit: u32| m.iter().filter(|&&f| f & bit != 0).count();
            let (walk, mid, high, vhigh) = (n(1), n(2), n(4), n(8));
            let mut f = if walk > 12 { TILE_WALKABLE } else { TILE_UNWALKABLE };
            if walk != 0 && walk != 16 {
                f |= TILE_PARTIALLY_WALKABLE;
            }
            if high < 12 && mid + high >= 12 {
                f |= TILE_MIDDLE;
            }
            if high >= 12 {
                f |= TILE_HIGH;
            }
            if vhigh != 0 {
                f |= TILE_VERY_HIGH;
            }
            f
        })
        .collect();
    Ok(Tileset { cv5, vf4, mega_flags })
}
