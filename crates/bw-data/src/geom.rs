//! Image geometry (GRP headers + lo-offset files) as flat CSR tables, mirroring `global_init`'s `load_images`
//! (bwgame.h:22197-22285). Only the geometry the simulation reads is kept: GRP width/height and per-frame
//! offset/size; lo files as per-frame offset lists. Pixel data is never loaded.
//!
//! Layout (same as `bw_sim::tables::ImageGeom`): index 0 of every filename column means "none" and maps to the
//! empty entry (`[0,0,0,0]` / `[0,0]`), exactly as C++'s `grps[0]` / `lo_offsets[0]` null entries.

use crate::dat::{ImageRow, IMAGE_COUNT};
use crate::mpq::DataFiles;
use anyhow::{anyhow, bail, Result};
use std::collections::HashMap;

#[derive(Default, Clone)]
pub struct ImageGeomData {
    /// per image type: [grp width, grp height, first index into `grp_frames`, frame count]
    pub grp: Vec<[u32; 4]>,
    /// per GRP frame: [offset.x, offset.y, size.x, size.y]
    pub grp_frames: Vec<[i32; 4]>,
    /// per `image_type * 6 + lo_index` (0 attack, 1 damage, 2 special, 3 landing dust, 4 lift off, 5 shield)
    pub lo: Vec<[u32; 2]>,
    /// per lo frame: [first index into `lo_xy`, number of offsets]
    pub lo_rows: Vec<[u32; 2]>,
    pub lo_xy: Vec<[i32; 2]>,
}

fn u16at(d: &[u8], o: usize) -> Result<u32> {
    d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32).ok_or_else(|| anyhow!("geom: read past end"))
}
fn u32at(d: &[u8], o: usize) -> Result<u32> {
    d.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).ok_or_else(|| anyhow!("geom: read past end"))
}

/// images.tbl string `index` (1-based): u16 count, then u16 offsets, then NUL-terminated strings.
fn tbl_name(tbl: &[u8], index: u32) -> Result<String> {
    let off = u16at(tbl, 2 + (index as usize - 1) * 2)? as usize;
    let s = tbl.get(off..).ok_or_else(|| anyhow!("images.tbl: bad offset"))?;
    let end = s.iter().position(|&c| c == 0).ok_or_else(|| anyhow!("images.tbl: unterminated string"))?;
    Ok(String::from_utf8_lossy(&s[..end]).into_owned())
}

pub fn load(f: &DataFiles, images: &[ImageRow]) -> Result<ImageGeomData> {
    if images.len() != IMAGE_COUNT {
        bail!("geom: expected {IMAGE_COUNT} image rows");
    }
    let tbl = f.read("arr/images.tbl")?;
    let mut out = ImageGeomData::default();
    // grp_index / lo_index: filename index -> (first, n) in the CSR tables (memoised like C++'s `loaded` map)
    let mut grp_of: HashMap<u32, [u32; 4]> = HashMap::new();
    let mut lo_of: HashMap<u32, [u32; 2]> = HashMap::new();
    let mut load_grp = |out: &mut ImageGeomData, idx: u32| -> Result<[u32; 4]> {
        if idx == 0 {
            return Ok([0; 4]);
        }
        if let Some(v) = grp_of.get(&idx) {
            return Ok(*v);
        }
        let name = tbl_name(&tbl, idx)?;
        let d = f.read(&format!("unit/{name}"))?;
        let n = u16at(&d, 0)?;
        let first = out.grp_frames.len() as u32;
        for i in 0..n as usize {
            let o = 6 + i * 8;
            let b = d.get(o..o + 4).ok_or_else(|| anyhow!("{name}: truncated"))?;
            out.grp_frames.push([b[0] as i32, b[1] as i32, b[2] as i32, b[3] as i32]);
        }
        let v = [u16at(&d, 2)?, u16at(&d, 4)?, first, n];
        grp_of.insert(idx, v);
        Ok(v)
    };
    let mut load_lo = |out: &mut ImageGeomData, idx: u32| -> Result<[u32; 2]> {
        if idx == 0 {
            return Ok([0; 2]);
        }
        if let Some(v) = lo_of.get(&idx) {
            return Ok(*v);
        }
        let name = tbl_name(&tbl, idx)?;
        let d = f.read(&format!("unit/{name}"))?;
        let frames = u32at(&d, 0)? as usize;
        let count = u32at(&d, 4)? as usize;
        let first = out.lo_rows.len() as u32;
        for fr in 0..frames {
            let fo = u32at(&d, 8 + fr * 4)? as usize;
            out.lo_rows.push([out.lo_xy.len() as u32, count as u32]);
            for i in 0..count {
                let b = d.get(fo + i * 2..fo + i * 2 + 2).ok_or_else(|| anyhow!("{name}: truncated"))?;
                out.lo_xy.push([b[0] as i8 as i32, b[1] as i8 as i32]);
            }
        }
        let v = [first, frames as u32];
        lo_of.insert(idx, v);
        Ok(v)
    };
    for im in images {
        let g = load_grp(&mut out, im.grp_filename_index as u32)?;
        out.grp.push(g);
        // order = lo_indices 0..6: attack, damage, special, landing dust, lift off, shield
        for idx in [
            im.attack_filename_index, im.damage_filename_index, im.special_filename_index,
            im.landing_dust_filename_index, im.lift_off_filename_index, im.shield_filename_index,
        ] {
            let v = load_lo(&mut out, idx as u32)?;
            out.lo.push(v);
        }
    }
    Ok(out)
}
