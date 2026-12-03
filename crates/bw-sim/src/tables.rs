//! Read-only static tables: bw-data's row types (`bw_data::dat`) plus the map-derived views.
//! These live outside the per-game words and are shared by every game on a scenario
//! (one packed storage buffer on the GPU, see `Tab`). Unit/weapon/upgrade/tech rows are the *per-map* versions
//! (maps may override stats), exactly as OpenBW's `game_state::unit_types` etc.
//!
//! OWNERSHIP: `bw_data::GameData` already provides the dat rows and iscript. The map views
//! (regions, contours, cv5/vf4, sight masks, strengths) are produced by bw-data's map loader,
//! which should expose `fn view(&self) -> bw_sim::tables::MapView<'_>`; the row types below are the contract.

pub use bw_rows::{FlingyRow, ImageRow, MapThingRow, MapUnitRow, OrderRow, Row, SpriteRow, TechRow, UnitRow, UpgradeRow, WeaponRow};

use core::marker::PhantomData;

/// A read-only static table. Two representations, one API (all reads return the element by value):
/// * default: a plain slice (CPU).
/// * `blob_tables` (implied by `gpu`): one `&[u32]` blob for all tables, because Metal passes at most 31 buffers to a
///   kernel and rust-gpu cannot store `&[T]` in a struct. Word `2k`/`2k+1` of the blob are table `k`'s base word and
///   element count (`tab::*` ids); `Row::load` decodes element `i`.
#[derive(Clone, Copy)]
pub struct Tab<'a, T> {
    #[cfg(not(feature = "blob_tables"))]
    s: &'a [T],
    #[cfg(feature = "blob_tables")]
    b: &'a [u32],
    #[cfg(feature = "blob_tables")]
    k: u32,
    _t: PhantomData<(&'a (), T)>,
}
#[cfg(not(feature = "blob_tables"))]
impl<'a, T: Row> Tab<'a, T> {
    pub const fn new(s: &'a [T]) -> Self {
        Tab { s, _t: PhantomData }
    }
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.s.len()
    }
    #[inline(always)]
    pub fn get(&self, i: usize) -> Option<T> {
        self.s.get(i).copied()
    }
    /// # Safety
    /// `i < len()`.
    #[inline(always)]
    pub unsafe fn get_unchecked(&self, i: usize) -> T {
        *self.s.get_unchecked(i)
    }
}
#[cfg(feature = "blob_tables")]
impl<'a, T: Row> Tab<'a, T> {
    pub const fn new(b: &'a [u32], k: u32) -> Self {
        Tab { b, k, _t: PhantomData }
    }
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.b[(2 * self.k + 1) as usize] as usize
    }
    #[inline(always)]
    pub fn get(&self, i: usize) -> Option<T> {
        if i < self.len() {
            Some(T::load(self.b, self.b[(2 * self.k) as usize], i as u32))
        } else {
            None
        }
    }
    /// # Safety
    /// `i < len()`.
    #[inline(always)]
    pub unsafe fn get_unchecked(&self, i: usize) -> T {
        T::load(self.b, self.b[(2 * self.k) as usize], i as u32)
    }
}
impl<T: Row> Tab<'_, T> {
    /// Element `i`; callers have range-checked `i` (same contract as the C++ vector indexing it ports).
    #[inline(always)]
    pub fn at(&self, i: usize) -> T {
        debug_assert!(i < self.len());
        unsafe { self.get_unchecked(i) }
    }
    /// `std::partition_point` (binary search over a table sorted by the predicate).
    pub fn partition_point(&self, mut pred: impl FnMut(&T) -> bool) -> usize {
        let (mut lo, mut hi) = (0usize, self.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            if pred(&self.at(mid)) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }
}

/// Table ids (blob header slots). Packed by `owned::Assets::blob`, read by `Tables::from_blob`.
pub mod tab {
    pub const UNITS: u32 = 0;
    pub const WEAPONS: u32 = 1;
    pub const UPGRADES: u32 = 2;
    pub const TECHS: u32 = 3;
    pub const FLINGY: u32 = 4;
    pub const SPRITES: u32 = 5;
    pub const IMAGES: u32 = 6;
    pub const ORDERS: u32 = 7;
    pub const ISC_PROGRAM: u32 = 8;
    pub const ISC_SCRIPTS: u32 = 9;
    pub const ISC_ANIM_PC: u32 = 10;
    pub const GRP: u32 = 11;
    pub const GRP_FRAMES: u32 = 12;
    pub const LO: u32 = 13;
    pub const LO_ROWS: u32 = 14;
    pub const LO_XY: u32 = 15;
    pub const REGIONS: u32 = 16;
    pub const NEIGHBORS: u32 = 17;
    pub const SPLIT_REGIONS: u32 = 18;
    /// 4 consecutive ids
    pub const CONTOURS: u32 = 19;
    pub const TILE_REGION_INDEX: u32 = 23;
    pub const CV5_MEGA: u32 = 24;
    pub const CV5_FLAGS: u32 = 25;
    pub const VF4: u32 = 26;
    pub const MEGA_TILE_FLAGS: u32 = 27;
    pub const SIGHT: u32 = 28;
    pub const MASKDAT: u32 = 29;
    pub const AIR_STRENGTH: u32 = 30;
    pub const GROUND_STRENGTH: u32 = 31;
    /// flat `[player * 228 + unit_type]`
    pub const UNIT_TYPE_ALLOWED: u32 = 32;
    /// flat `[player * 61 + upgrade]`
    pub const MAX_UPGRADE_LEVELS: u32 = 33;
    /// flat `[player * 44 + tech]`
    pub const TECH_AVAILABLE: u32 = 34;
    pub const COUNT: u32 = 35;
    /// scalars follow the header: tile_width, tile_height, tileset_index, max_unit_width, max_unit_height
    pub const SCALARS: u32 = 2 * COUNT;
    pub const N_SCALARS: u32 = 5;
    pub const DATA: u32 = SCALARS + N_SCALARS;
}

/// Same layout as `bw_data::iscript::Iscript`.
/// `program` holds opcode words with operands inline (see bw-data/src/iscript.rs); pc 0 is null.
#[derive(Clone, Copy)]
pub struct IscriptView<'a> {
    pub program: Tab<'a, i32>,
    /// per iscript id: (first index into `anim_pc`, animation count); count 0 = absent
    pub scripts: Tab<'a, [u32; 2]>,
    pub anim_pc: Tab<'a, u32>,
}
impl IscriptView<'_> {
    /// Entry pc of `anim` in script `id`; 0 if the script or animation does not exist.
    #[inline]
    pub fn entry(&self, id: u32, anim: u32) -> u32 {
        match self.scripts.get(id as usize) {
            Some([first, n]) if anim < n => self.anim_pc.get((first + anim) as usize).unwrap_or(0),
            _ => 0,
        }
    }
}

/// Map precompute rows (regions, split tiles, contours, sight masks) are produced by `bw_data::regions::MapGeometry`
/// (bit-exact port of OpenBW `regions_create` / `generate_sight_values`); see `MapView::with_geometry`.
pub use bw_rows::{ContourRow, MaskNode, RegionRow, SightRow, SplitRegionRow};
#[cfg(feature = "std")]
pub use bw_data::regions::MapGeometry;

#[derive(Clone, Copy)]
pub struct MapView<'a> {
    pub tile_width: u32,
    pub tile_height: u32,
    pub tileset_index: u32,
    pub max_unit_width: i32,
    pub max_unit_height: i32,
    /// per tile: initial `tile_t::flags`, `visible`/`explored` start 0 / 0 and are written by game_init (CPU only: GPU lanes start from snapshots)
    #[cfg(not(feature = "gpu"))]
    pub initial_tile_flags: &'a [u16],
    /// per tile: initial `tiles_mega_tile_index`
    #[cfg(not(feature = "gpu"))]
    pub initial_tile_mega: &'a [u16],
    /// tile_region_index (regions_t, game_types.h:~290): values < 0x2000 region (or 0x1ffd..), >= 0x2000 split
    pub tile_region_index: Tab<'a, u16>,
    pub regions: Tab<'a, RegionRow>,
    pub neighbors: Tab<'a, u16>,
    pub split_regions: Tab<'a, SplitRegionRow>,
    pub contours: [Tab<'a, ContourRow>; 4],
    /// cv5 mega tile index per (group, subtile): `cv5_mega[group*16 + sub]`, group flags in `cv5_flags`
    pub cv5_mega: Tab<'a, u16>,
    pub cv5_flags: Tab<'a, u16>,
    /// vf4: 16 minitile flag words per megatile
    pub vf4: Tab<'a, [u16; 16]>,
    pub mega_tile_flags: Tab<'a, u16>,
    pub sight: Tab<'a, SightRow>,
    pub maskdat: Tab<'a, MaskNode>,
    /// UnitTypes-indexed, per map: `unit_air_strength`, `unit_ground_strength` (calculate_unit_strengths)
    pub unit_air_strength: Tab<'a, i32>,
    pub unit_ground_strength: Tab<'a, i32>,
    /// flat [player][unit type] (`unit_type_allowed`), [player][upgrade] (`max_upgrade_levels`), [player][tech] (`tech_available`)
    pub unit_type_allowed: Tab<'a, bool>,
    pub max_upgrade_levels: Tab<'a, u8>,
    pub tech_available: Tab<'a, bool>,
    #[cfg(not(feature = "gpu"))]
    pub start_locations: &'a [[i32; 2]; 12],
    #[cfg(not(feature = "gpu"))]
    pub initial_units: &'a [MapUnitRow],
    /// THG2 entries in file order (see `MapThingRow`)
    #[cfg(not(feature = "gpu"))]
    pub things: &'a [MapThingRow],
    /// FORC `forces[i].flags` (bit 8 = allied shared vision)
    #[cfg(not(feature = "gpu"))]
    pub force_flags: &'a [u8; 4],
    #[cfg(not(feature = "gpu"))]
    pub player_controller: &'a [u8; 12],
    #[cfg(not(feature = "gpu"))]
    pub player_race: &'a [u8; 12],
    #[cfg(not(feature = "gpu"))]
    pub player_force: &'a [u8; 12],
    /// `skip`: per-map contour buckets for the short-path terrain scan (pathfinding::ContourIndex); None = scan.
    #[cfg(feature = "skip")]
    pub contour_index: Option<&'a crate::pathfinding::ContourIndex>,
}

#[cfg(all(feature = "std", not(feature = "blob_tables")))]
impl<'a> MapView<'a> {
    /// Point the map-precompute fields (tile flags/mega, regions, neighbors, split tiles, contours, sight masks,
    /// unit strengths) at `g`. Everything else (cv5/vf4, CHK-derived unit lists, players) is left as given.
    pub fn with_geometry(mut self, g: &'a MapGeometry) -> Self {
        self.tile_width = g.tile_width;
        self.tile_height = g.tile_height;
        self.initial_tile_flags = &g.tile_flags;
        self.initial_tile_mega = &g.tile_mega;
        self.tile_region_index = Tab::new(&g.tile_region_index);
        self.regions = Tab::new(&g.regions);
        self.neighbors = Tab::new(&g.neighbors);
        self.split_regions = Tab::new(&g.split_regions);
        self.contours = [Tab::new(&g.contours[0]), Tab::new(&g.contours[1]), Tab::new(&g.contours[2]), Tab::new(&g.contours[3])];
        self.sight = Tab::new(&g.sight);
        self.maskdat = Tab::new(&g.maskdat);
        self.unit_air_strength = Tab::new(&g.unit_air_strength);
        self.unit_ground_strength = Tab::new(&g.unit_ground_strength);
        // an index describes the contours it was built from; these are new ones
        #[cfg(feature = "skip")]
        {
            self.contour_index = None;
        }
        self
    }
}

/// Per image type (999 rows, id = image type id): GRP and lo-offset geometry, which OpenBW keeps in
/// `global_state::image_grp` / `image_lo_offsets` (bwgame.h:117-119). Produced by bw-data's loader (GROUP C shared change).
/// All rows are flat CSR ranges so a lane indexes them without pointers.
#[derive(Clone, Copy)]
pub struct ImageGeom<'a> {
    /// per image type: [grp width, grp height, first index into `grp_frames`, frame count]
    pub grp: Tab<'a, [u32; 4]>,
    /// per GRP frame: [offset.x, offset.y, size.x, size.y]
    pub grp_frames: Tab<'a, [i32; 4]>,
    /// per `image_type * 6 + lo_index` (0 attack, 1 damage, 2 special, 3 landing dust, 4 lift off, 5 shield):
    /// [first index into `lo_rows`, number of frames]
    pub lo: Tab<'a, [u32; 2]>,
    /// per lo frame: [first index into `lo_xy`, number of offsets]
    pub lo_rows: Tab<'a, [u32; 2]>,
    pub lo_xy: Tab<'a, [i32; 2]>,
}

/// Everything read-only the sim needs. `Copy`: it is a bundle of table views.
#[derive(Clone, Copy)]
pub struct Tables<'a> {
    pub units: Tab<'a, UnitRow>,
    pub weapons: Tab<'a, WeaponRow>,
    pub upgrades: Tab<'a, UpgradeRow>,
    pub techs: Tab<'a, TechRow>,
    pub flingy: Tab<'a, FlingyRow>,
    pub sprites: Tab<'a, SpriteRow>,
    pub images: Tab<'a, ImageRow>,
    pub orders: Tab<'a, OrderRow>,
    pub iscript: IscriptView<'a>,
    pub geom: ImageGeom<'a>,
    pub map: MapView<'a>,
}

#[cfg(feature = "blob_tables")]
impl<'a> Tables<'a> {
    /// All tables from one packed blob (`owned::Assets::blob`). CPU-only init fields (`not(gpu)`) are empty here.
    pub fn from_blob(b: &'a [u32]) -> Tables<'a> {
        use tab::*;
        let sc = |i: u32| b[(SCALARS + i) as usize];
        Tables {
            units: Tab::new(b, UNITS),
            weapons: Tab::new(b, WEAPONS),
            upgrades: Tab::new(b, UPGRADES),
            techs: Tab::new(b, TECHS),
            flingy: Tab::new(b, FLINGY),
            sprites: Tab::new(b, SPRITES),
            images: Tab::new(b, IMAGES),
            orders: Tab::new(b, ORDERS),
            iscript: IscriptView { program: Tab::new(b, ISC_PROGRAM), scripts: Tab::new(b, ISC_SCRIPTS), anim_pc: Tab::new(b, ISC_ANIM_PC) },
            geom: ImageGeom { grp: Tab::new(b, GRP), grp_frames: Tab::new(b, GRP_FRAMES), lo: Tab::new(b, LO), lo_rows: Tab::new(b, LO_ROWS), lo_xy: Tab::new(b, LO_XY) },
            map: MapView {
                tile_width: sc(0),
                tile_height: sc(1),
                tileset_index: sc(2),
                max_unit_width: sc(3) as i32,
                max_unit_height: sc(4) as i32,
                #[cfg(not(feature = "gpu"))]
                initial_tile_flags: &[],
                #[cfg(not(feature = "gpu"))]
                initial_tile_mega: &[],
                tile_region_index: Tab::new(b, TILE_REGION_INDEX),
                regions: Tab::new(b, REGIONS),
                neighbors: Tab::new(b, NEIGHBORS),
                split_regions: Tab::new(b, SPLIT_REGIONS),
                contours: [Tab::new(b, CONTOURS), Tab::new(b, CONTOURS + 1), Tab::new(b, CONTOURS + 2), Tab::new(b, CONTOURS + 3)],
                cv5_mega: Tab::new(b, CV5_MEGA),
                cv5_flags: Tab::new(b, CV5_FLAGS),
                vf4: Tab::new(b, VF4),
                mega_tile_flags: Tab::new(b, MEGA_TILE_FLAGS),
                sight: Tab::new(b, SIGHT),
                maskdat: Tab::new(b, MASKDAT),
                unit_air_strength: Tab::new(b, AIR_STRENGTH),
                unit_ground_strength: Tab::new(b, GROUND_STRENGTH),
                unit_type_allowed: Tab::new(b, UNIT_TYPE_ALLOWED),
                max_upgrade_levels: Tab::new(b, MAX_UPGRADE_LEVELS),
                tech_available: Tab::new(b, TECH_AVAILABLE),
                #[cfg(not(feature = "gpu"))]
                start_locations: &[[0; 2]; 12],
                #[cfg(not(feature = "gpu"))]
                initial_units: &[],
                #[cfg(not(feature = "gpu"))]
                things: &[],
                #[cfg(not(feature = "gpu"))]
                force_flags: &[0; 4],
                #[cfg(not(feature = "gpu"))]
                player_controller: &[0; 12],
                #[cfg(not(feature = "gpu"))]
                player_race: &[0; 12],
                #[cfg(not(feature = "gpu"))]
                player_force: &[0; 12],
                #[cfg(feature = "skip")]
                contour_index: None,
            },
        }
    }
}
