//! Brood War 1.16.1 static data as flat 32-bit POD tables (see `dat` for the row types).
//! Pure Rust; reads the original MPQs. Every row type is `bytemuck::Pod`, so
//! `bytemuck::cast_slice(&data.units)` is a ready GPU storage-buffer payload.

pub mod chk;
pub mod dat;
pub mod geom;
pub mod implode;
pub mod iscript;
pub mod mpq;
pub mod regions;
pub mod tileset;

use anyhow::Result;
use std::path::Path;

pub struct GameData {
    pub units: Vec<dat::UnitRow>,
    pub weapons: Vec<dat::WeaponRow>,
    pub upgrades: Vec<dat::UpgradeRow>,
    pub techdata: Vec<dat::TechRow>,
    pub flingy: Vec<dat::FlingyRow>,
    pub sprites: Vec<dat::SpriteRow>,
    pub images: Vec<dat::ImageRow>,
    pub orders: Vec<dat::OrderRow>,
    pub iscript: iscript::Iscript,
    /// GRP / lo-offset geometry per image type (`tables::ImageGeom`).
    pub geom: geom::ImageGeomData,
    /// Indexed by tileset id (`tileset::TILESET_NAMES`).
    pub tilesets: Vec<tileset::Tileset>,
}

impl GameData {
    /// Effective top speed (fp8 px/frame) of a flingy: flingy.dat's value, or for
    /// iscript-driven movers (movement_type 2, top_speed placeholder 1) the walking
    /// animation's `setflspeed`. None if neither yields a speed.
    pub fn flingy_speed(&self, flingy: usize) -> Option<i32> {
        let f = self.flingy.get(flingy)?;
        if f.movement_type != 2 {
            return Some(f.top_speed);
        }
        let image = self.sprites.get(f.sprite as usize)?.image as usize;
        let script = self.images.get(image)?.iscript_id as usize;
        self.iscript.flspeed(script, iscript::ANIM_WALKING).or_else(|| self.iscript.flspeed(script, 0))
    }

    /// `dir` holds Patch_rt.mpq, BrooDat.mpq, StarDat.mpq.
    pub fn load(dir: impl AsRef<Path>) -> Result<GameData> {
        let f = mpq::DataFiles::open(dir)?;
        let tilesets = tileset::TILESET_NAMES
            .iter()
            .map(|n| tileset::parse(&f.read(&format!("Tileset/{n}.cv5"))?, &f.read(&format!("Tileset/{n}.vf4"))?))
            .collect::<Result<_>>()?;
        let images = dat::parse_images(&f.read("arr/images.dat")?)?;
        let geom = geom::load(&f, &images)?;
        Ok(GameData {
            units: dat::parse_units(&f.read("arr/units.dat")?)?,
            weapons: dat::parse_weapons(&f.read("arr/weapons.dat")?)?,
            upgrades: dat::parse_upgrades(&f.read("arr/upgrades.dat")?)?,
            techdata: dat::parse_techdata(&f.read("arr/techdata.dat")?)?,
            flingy: dat::parse_flingy(&f.read("arr/flingy.dat")?)?,
            sprites: dat::parse_sprites(&f.read("arr/sprites.dat")?)?,
            images,
            orders: dat::parse_orders(&f.read("arr/orders.dat")?)?,
            iscript: iscript::parse(&f.read("scripts/iscript.bin")?)?,
            geom,
            tilesets,
        })
    }
}
