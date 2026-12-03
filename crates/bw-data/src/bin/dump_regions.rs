//! `dump_regions <map.scx> <out.bin> [data_dir]`: writes `MapGeometry::dump_words` (little-endian u32 stream),
//! the format bench/bench.cpp `--mode dump-regions` writes from OpenBW. Compare with `cmp`.
use anyhow::Result;
use bw_data::{chk::Map, regions::MapGeometry, GameData};

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        anyhow::bail!("usage: dump_regions <map> <out.bin> [data_dir]");
    }
    let data = GameData::load(a.get(3).map_or("data/bw", |s| s.as_str()))?;
    let map = Map::open(&a[1])?;
    let g = MapGeometry::build(&map, &data.tilesets[map.tileset as usize], &data.units, &data.weapons)?;
    let words = g.dump_words();
    std::fs::write(&a[2], bytemuck::cast_slice::<u32, u8>(&words))?;
    eprintln!(
        "{}: {}x{} regions={} neighbors={} splits={} contours={:?} maskdat={}",
        a[1], g.tile_width, g.tile_height, g.regions.len(), g.neighbors.len(), g.split_regions.len(),
        g.contours.iter().map(|c| c.len()).collect::<Vec<_>>(), g.maskdat.len()
    );
    Ok(())
}
