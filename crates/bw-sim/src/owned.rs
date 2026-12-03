//! CPU-side owner of everything a `Tables` borrows: loads the MPQs + one map through bw-data and hands out
//! `Tables<'_>`. std only. This is the "bw-data fills `Tables`" glue (geom, THG2, FORC, UNIT valid_*).
//!
//! Group G (regions / sight values / unit strengths) plugs in through the `pub` Vec fields at the bottom; they
//! default to empty (air-only scenarios do not path).
use crate::tables::*;
use bw_data::{chk::Map, tileset, GameData};
use std::path::Path;
use std::vec::Vec;

pub struct Assets {
    pub data: GameData,
    pub units: Vec<UnitRow>,
    pub map_tile_width: u32,
    pub map_tile_height: u32,
    pub tileset_index: u32,
    pub max_unit_width: i32,
    pub max_unit_height: i32,
    pub cv5_mega: Vec<u16>,
    pub cv5_flags: Vec<u16>,
    pub vf4: Vec<[u16; 16]>,
    pub mega_tile_flags: Vec<u16>,
    pub unit_type_allowed: [[bool; 228]; 12],
    pub max_upgrade_levels: [[u8; 61]; 12],
    pub tech_available: [[bool; 44]; 12],
    pub start_locations: [[i32; 2]; 12],
    pub initial_units: Vec<MapUnitRow>,
    pub things: Vec<MapThingRow>,
    pub force_flags: [u8; 4],
    pub player_controller: [u8; 12],
    pub player_race: [u8; 12],
    pub player_force: [u8; 12],
    /// group G: regions, contours, sight masks, strengths, tile flags/mega (bw_data::regions)
    pub geometry: bw_data::regions::MapGeometry,
    /// `pack_blob()` result, kept for `blob_tables` builds and the GPU upload
    pub blob: Vec<u32>,
    /// `skip`: contour buckets for the short-path terrain scan
    #[cfg(feature = "skip")]
    pub contour_index: crate::pathfinding::ContourIndex,
}

impl Assets {
    pub fn load(data_dir: impl AsRef<Path>, map_path: impl AsRef<Path>) -> anyhow::Result<Assets> {
        let data = GameData::load(data_dir)?;
        let map = Map::open(map_path)?;
        Assets::new(data, &map)
    }

    pub fn new(data: GameData, map: &Map) -> anyhow::Result<Assets> {
        let ts = &data.tilesets[map.tileset as usize];
        // strengths use the stock dat rows (OpenBW computes them before any per-map override)
        let geometry = bw_data::regions::MapGeometry::build(map, ts, &data.units, &data.weapons)?;
        // per-map unit rows (reset(): pos_coord clamps + acquisition ranges)
        let mut units = data.units.clone();
        let (mw, mh) = crate::game_init::prepare_unit_rows(&mut units, &data.weapons);
        let mut start_locations = [[0i32; 2]; 12];
        let initial_units: Vec<MapUnitRow> = map
            .units
            .iter()
            .map(|u| {
                if u.unit_type == 214 && (u.owner as usize) < 12 {
                    start_locations[u.owner as usize] = [u.x, u.y];
                }
                MapUnitRow {
                    unit_type: u.unit_type as u32,
                    x: u.x,
                    y: u.y,
                    owner: u.owner as u32,
                    hp_pct: u.hp_pct as u32,
                    shield_pct: u.shield_pct as u32,
                    energy_pct: u.energy_pct as u32,
                    resources: u.resources as u32,
                    flags: u.flags as u32,
                    valid_flags: u.valid_flags as u32,
                    valid_props: u.valid_props as u32,
                }
            })
            .collect();
        let things = map
            .things
            .iter()
            .map(|t| MapThingRow { id: t.id, x: t.x, y: t.y, owner: t.owner, flags: t.flags })
            .collect();
        // reset(): everything allowed / available, upgrade caps from upgrades.dat
        let mut max_upgrade_levels = [[0u8; 61]; 12];
        for p in max_upgrade_levels.iter_mut() {
            for (i, v) in p.iter_mut().enumerate() {
                *v = data.upgrades.get(i).map_or(0, |u| u.max_level as u8);
            }
        }
        let mut a = Assets {
            map_tile_width: map.width,
            map_tile_height: map.height,
            tileset_index: map.tileset,
            max_unit_width: mw,
            max_unit_height: mh,
            cv5_mega: ts.cv5.iter().flat_map(|r| r.mega.iter().map(|&m| m as u16)).collect(),
            cv5_flags: ts.cv5.iter().map(|r| r.flags as u16).collect(),
            vf4: ts.vf4.iter().map(|m| core::array::from_fn(|i| m[i] as u16)).collect(),
            mega_tile_flags: ts.mega_flags.iter().map(|&f| f as u16).collect(),
            unit_type_allowed: [[true; 228]; 12],
            max_upgrade_levels,
            tech_available: [[true; 44]; 12],
            start_locations,
            initial_units,
            things,
            force_flags: map.force_flags,
            player_controller: map.owner,
            player_race: map.side,
            player_force: map.forces,
            geometry,
            units,
            data,
            blob: Vec::new(),
            #[cfg(feature = "skip")]
            contour_index: crate::pathfinding::ContourIndex::default(),
        };
        #[cfg(feature = "skip")]
        {
            a.contour_index = crate::pathfinding::ContourIndex::build(&a.geometry.contours, &a.units);
        }
        a.blob = a.pack_blob();
        Ok(a)
    }

    /// Slice-backed tables (default build).
    #[cfg(not(feature = "blob_tables"))]
    pub fn tables(&self) -> Tables<'_> {
        let d = &self.data;
        #[allow(unused_mut)]
        let mut t = Tables {
            units: Tab::new(&self.units),
            weapons: Tab::new(&d.weapons),
            upgrades: Tab::new(&d.upgrades),
            techs: Tab::new(&d.techdata),
            flingy: Tab::new(&d.flingy),
            sprites: Tab::new(&d.sprites),
            images: Tab::new(&d.images),
            orders: Tab::new(&d.orders),
            iscript: IscriptView { program: Tab::new(&d.iscript.program), scripts: Tab::new(&d.iscript.scripts), anim_pc: Tab::new(&d.iscript.anim_pc) },
            geom: ImageGeom {
                grp: Tab::new(&d.geom.grp),
                grp_frames: Tab::new(&d.geom.grp_frames),
                lo: Tab::new(&d.geom.lo),
                lo_rows: Tab::new(&d.geom.lo_rows),
                lo_xy: Tab::new(&d.geom.lo_xy),
            },
            map: MapView {
                tile_width: self.map_tile_width,
                tile_height: self.map_tile_height,
                tileset_index: self.tileset_index,
                max_unit_width: self.max_unit_width,
                max_unit_height: self.max_unit_height,
                initial_tile_flags: &[],
                initial_tile_mega: &[],
                tile_region_index: Tab::new(&[]),
                regions: Tab::new(&[]),
                neighbors: Tab::new(&[]),
                split_regions: Tab::new(&[]),
                contours: [Tab::new(&[]), Tab::new(&[]), Tab::new(&[]), Tab::new(&[])],
                cv5_mega: Tab::new(&self.cv5_mega),
                cv5_flags: Tab::new(&self.cv5_flags),
                vf4: Tab::new(&self.vf4),
                mega_tile_flags: Tab::new(&self.mega_tile_flags),
                sight: Tab::new(&[]),
                maskdat: Tab::new(&[]),
                unit_air_strength: Tab::new(&[]),
                unit_ground_strength: Tab::new(&[]),
                unit_type_allowed: Tab::new(self.unit_type_allowed.as_flattened()),
                max_upgrade_levels: Tab::new(self.max_upgrade_levels.as_flattened()),
                tech_available: Tab::new(self.tech_available.as_flattened()),
                start_locations: &self.start_locations,
                initial_units: &self.initial_units,
                things: &self.things,
                force_flags: &self.force_flags,
                player_controller: &self.player_controller,
                player_race: &self.player_race,
                player_force: &self.player_force,
                #[cfg(feature = "skip")]
                contour_index: None,
            }
            .with_geometry(&self.geometry),
        };
        #[cfg(feature = "skip")]
        {
            t.map.contour_index = self.contour_index();
        }
        t
    }

    /// Blob-backed tables (`blob_tables`): the same decoding the GPU runs, on the CPU.
    #[cfg(feature = "blob_tables")]
    pub fn tables(&self) -> Tables<'_> {
        let mut t = Tables::from_blob(&self.blob);
        t.map.initial_tile_flags = &self.geometry.tile_flags;
        t.map.initial_tile_mega = &self.geometry.tile_mega;
        t.map.start_locations = &self.start_locations;
        t.map.initial_units = &self.initial_units;
        t.map.things = &self.things;
        t.map.force_flags = &self.force_flags;
        t.map.player_controller = &self.player_controller;
        t.map.player_race = &self.player_race;
        t.map.player_force = &self.player_force;
        #[cfg(feature = "skip")]
        {
            t.map.contour_index = self.contour_index();
        }
        t
    }

    /// The contour buckets, only while they still describe `geometry` and `units` (both are `pub`).
    #[cfg(feature = "skip")]
    fn contour_index(&self) -> Option<&crate::pathfinding::ContourIndex> {
        self.contour_index.built_for(&self.geometry.contours, &self.units).then_some(&self.contour_index)
    }

    /// All static tables as one `u32` blob in `tab::*` order (header: base word + element count per table, then the
    /// scalars, then the data). This is the GPU's single static-table buffer. Layout is documented in `tables::Tab`.
    pub fn pack_blob(&self) -> Vec<u32> {
        use crate::tables::tab;
        let (d, g) = (&self.data, &self.geometry);
        let mut out = vec![0u32; tab::DATA as usize];
        out[tab::SCALARS as usize..(tab::SCALARS + tab::N_SCALARS) as usize].copy_from_slice(&[
            self.map_tile_width, self.map_tile_height, self.tileset_index, self.max_unit_width as u32, self.max_unit_height as u32,
        ]);
        fn words<T: bytemuck::Pod>(s: &[T]) -> Vec<u32> {
            bytemuck::cast_slice::<T, u32>(s).to_vec()
        }
        fn halves(s: &[u16]) -> Vec<u32> {
            s.chunks(2).map(|c| c[0] as u32 | (c.get(1).copied().unwrap_or(0) as u32) << 16).collect()
        }
        let mut put = |k: u32, w: Vec<u32>, len: usize| {
            out[2 * k as usize] = 0; // patched below once the data start is known
            out[2 * k as usize + 1] = len as u32;
            (k, w)
        };
        let widen = |s: &[bool]| s.iter().map(|&b| b as u32).collect::<Vec<u32>>();
        let widen8 = |s: &[u8]| s.iter().map(|&b| b as u32).collect::<Vec<u32>>();
        let mut tabs: Vec<(u32, Vec<u32>)> = vec![
            put(tab::UNITS, words(&self.units), self.units.len()),
            put(tab::WEAPONS, words(&d.weapons), d.weapons.len()),
            put(tab::UPGRADES, words(&d.upgrades), d.upgrades.len()),
            put(tab::TECHS, words(&d.techdata), d.techdata.len()),
            put(tab::FLINGY, words(&d.flingy), d.flingy.len()),
            put(tab::SPRITES, words(&d.sprites), d.sprites.len()),
            put(tab::IMAGES, words(&d.images), d.images.len()),
            put(tab::ORDERS, words(&d.orders), d.orders.len()),
            put(tab::ISC_PROGRAM, words(&d.iscript.program), d.iscript.program.len()),
            put(tab::ISC_SCRIPTS, words(&d.iscript.scripts), d.iscript.scripts.len()),
            put(tab::ISC_ANIM_PC, words(&d.iscript.anim_pc), d.iscript.anim_pc.len()),
            put(tab::GRP, words(&d.geom.grp), d.geom.grp.len()),
            put(tab::GRP_FRAMES, words(&d.geom.grp_frames), d.geom.grp_frames.len()),
            put(tab::LO, words(&d.geom.lo), d.geom.lo.len()),
            put(tab::LO_ROWS, words(&d.geom.lo_rows), d.geom.lo_rows.len()),
            put(tab::LO_XY, words(&d.geom.lo_xy), d.geom.lo_xy.len()),
            put(tab::REGIONS, words(&g.regions), g.regions.len()),
            put(tab::NEIGHBORS, halves(&g.neighbors), g.neighbors.len()),
            put(tab::SPLIT_REGIONS, words(&g.split_regions), g.split_regions.len()),
        ];
        for i in 0..4 {
            tabs.push(put(tab::CONTOURS + i as u32, words(&g.contours[i]), g.contours[i].len()));
        }
        tabs.push(put(tab::TILE_REGION_INDEX, halves(&g.tile_region_index), g.tile_region_index.len()));
        tabs.push(put(tab::CV5_MEGA, halves(&self.cv5_mega), self.cv5_mega.len()));
        tabs.push(put(tab::CV5_FLAGS, halves(&self.cv5_flags), self.cv5_flags.len()));
        let vf: Vec<u16> = self.vf4.iter().flatten().copied().collect();
        tabs.push(put(tab::VF4, halves(&vf), self.vf4.len()));
        tabs.push(put(tab::MEGA_TILE_FLAGS, halves(&self.mega_tile_flags), self.mega_tile_flags.len()));
        tabs.push(put(tab::SIGHT, words(&g.sight), g.sight.len()));
        tabs.push(put(tab::MASKDAT, words(&g.maskdat), g.maskdat.len()));
        tabs.push(put(tab::AIR_STRENGTH, words(&g.unit_air_strength), g.unit_air_strength.len()));
        tabs.push(put(tab::GROUND_STRENGTH, words(&g.unit_ground_strength), g.unit_ground_strength.len()));
        tabs.push(put(tab::UNIT_TYPE_ALLOWED, widen(self.unit_type_allowed.as_flattened()), 12 * 228));
        tabs.push(put(tab::MAX_UPGRADE_LEVELS, widen8(self.max_upgrade_levels.as_flattened()), 12 * 61));
        tabs.push(put(tab::TECH_AVAILABLE, widen(self.tech_available.as_flattened()), 12 * 44));
        tabs.sort_by_key(|t| t.0);
        assert_eq!(tabs.len() as u32, tab::COUNT);
        for (k, w) in tabs {
            out[2 * k as usize] = out.len() as u32;
            out.extend_from_slice(&w);
        }
        out
    }
}
