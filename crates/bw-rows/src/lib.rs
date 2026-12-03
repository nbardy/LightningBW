//! Plain-data row types shared by bw-data (CPU loaders) and bw-sim (CPU + rust-gpu). `no_std`, all fields 32-bit.
#![no_std]
use bytemuck::{Pod, Zeroable};

/// A table element that can be read from a packed `u32` blob (the GPU's only static-table buffer).
/// Element `i` of the table whose first word is `base`. Rows are all-4-byte `repr(C)`, so the blob is just
/// `bytemuck::cast_slice` of the CPU table; `u16` tables pack two per word; `bool`/`u8` are widened to a word.
pub trait Row: Copy {
    fn load(b: &[u32], base: u32, i: u32) -> Self;
}
struct Cur<'a> {
    b: &'a [u32],
    k: usize,
}
impl Cur<'_> {
    #[inline(always)]
    fn u(&mut self) -> u32 {
        let v = self.b[self.k];
        self.k += 1;
        v
    }
    #[inline(always)]
    fn i(&mut self) -> i32 {
        self.u() as i32
    }
    #[inline(always)]
    fn i2(&mut self) -> [i32; 2] {
        [self.i(), self.i()]
    }
    #[inline(always)]
    fn i3(&mut self) -> [i32; 3] {
        [self.i(), self.i(), self.i()]
    }
    #[inline(always)]
    fn i4(&mut self) -> [i32; 4] {
        [self.i(), self.i(), self.i(), self.i()]
    }
}
macro_rules! rows {
    ($(#[$m:meta])* $name:ident { $($f:ident),+ $(,)? }) => {
        $(#[$m])*
        #[repr(C)]
        #[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
        pub struct $name { $(pub $f: i32),+ }
        impl $name {
            pub const WORDS: u32 = [$(stringify!($f)),+].len() as u32;
        }
        impl Row for $name {
            #[inline(always)]
            fn load(b: &[u32], base: u32, i: u32) -> Self {
                let mut c = Cur { b, k: (base + i * Self::WORDS) as usize };
                $name { $($f: c.i()),+ }
            }
        }
    };
}
impl Row for u32 {
    #[inline(always)]
    fn load(b: &[u32], base: u32, i: u32) -> Self { b[(base + i) as usize] }
}
impl Row for i32 {
    #[inline(always)]
    fn load(b: &[u32], base: u32, i: u32) -> Self { b[(base + i) as usize] as i32 }
}
impl Row for u8 {
    #[inline(always)]
    fn load(b: &[u32], base: u32, i: u32) -> Self { b[(base + i) as usize] as u8 }
}
impl Row for bool {
    #[inline(always)]
    fn load(b: &[u32], base: u32, i: u32) -> Self { b[(base + i) as usize] != 0 }
}
impl Row for u16 {
    #[inline(always)]
    fn load(b: &[u32], base: u32, i: u32) -> Self { (b[(base + (i >> 1)) as usize] >> ((i & 1) * 16)) as u16 }
}
impl Row for [u32; 2] {
    #[inline(always)]
    fn load(b: &[u32], base: u32, i: u32) -> Self { let k = (base + i * 2) as usize; [b[k], b[k + 1]] }
}
impl Row for [u32; 4] {
    #[inline(always)]
    fn load(b: &[u32], base: u32, i: u32) -> Self { let k = (base + i * 4) as usize; [b[k], b[k + 1], b[k + 2], b[k + 3]] }
}
impl Row for [i32; 2] {
    #[inline(always)]
    fn load(b: &[u32], base: u32, i: u32) -> Self { let k = (base + i * 2) as usize; [b[k] as i32, b[k + 1] as i32] }
}
impl Row for [i32; 4] {
    #[inline(always)]
    fn load(b: &[u32], base: u32, i: u32) -> Self { let k = (base + i * 4) as usize; [b[k] as i32, b[k + 1] as i32, b[k + 2] as i32, b[k + 3] as i32] }
}
/// `vf4`: 16 minitile flags per megatile, 8 words.
impl Row for [u16; 16] {
    #[inline(always)]
    fn load(b: &[u32], base: u32, i: u32) -> Self {
        let k = (base + i * 8) as usize;
        let mut r = [0u16; 16];
        let mut j = 0;
        while j < 8 {
            let w = b[k + j];
            r[2 * j] = w as u16;
            r[2 * j + 1] = (w >> 16) as u16;
            j += 1;
        }
        r
    }
}

rows!(UnitRow {
    flingy, turret_unit_type, subunit2, infestation_unit, construction_animation, unit_direction,
    has_shield, shield_points, hitpoints, elevation_level, unknown1, sublabel, computer_ai_idle,
    human_ai_idle, return_to_idle, attack_unit, attack_move, ground_weapon, max_ground_hits,
    air_weapon, max_air_hits, ai_internal, flags, target_acquisition_range, sight_range,
    armor_upgrade, unit_size, armor, right_click_action, ready_sound, first_what_sound,
    last_what_sound, first_pissed_sound, last_pissed_sound, first_yes_sound, last_yes_sound,
    placement_w, placement_h, addon_x, addon_y, dim_left, dim_up, dim_right, dim_down, portrait,
    mineral_cost, gas_cost, build_time, unknown2, group_flags, supply_provided, supply_required,
    space_required, space_provided, build_score, destroy_score, unit_map_string_index,
    is_broodwar, staredit_availability_flags,
});
rows!(WeaponRow {
    label, flingy, unused, target_flags, min_range, max_range, damage_upgrade, damage_type,
    bullet_type, lifetime, hit_type, inner_splash_radius, medium_splash_radius,
    outer_splash_radius, damage_amount, damage_bonus, cooldown, bullet_count, attack_angle,
    bullet_heading_offset, forward_offset, upward_offset, target_error_message, icon,
});
rows!(UpgradeRow {
    mineral_cost_base, mineral_cost_factor, gas_cost_base, gas_cost_factor, time_cost_base,
    time_cost_factor, unknown, icon, label, race, max_level, is_broodwar,
});
rows!(TechRow {
    mineral_cost, gas_cost, research_time, energy_cost, unknown, icon, label, race, flags,
});
rows!(FlingyRow { sprite, top_speed, acceleration, halt_distance, turn_rate, unused, movement_type });
rows!(SpriteRow { image, health_bar_size, unk0, visible, selection_circle, selection_circle_vpos });
rows!(ImageRow {
    grp_filename_index, has_directional_frames, is_clickable, has_iscript_animations,
    always_visible, modifier, color_shift, iscript_id, shield_filename_index,
    attack_filename_index, damage_filename_index, special_filename_index,
    landing_dust_filename_index, lift_off_filename_index,
});
rows!(OrderRow {
    label, targets_enemies, background, unused3, valid_for_turret, unused5, can_be_interrupted,
    unk7, can_be_queued, unk9, can_be_obstructed, unk11, unused12, weapon, tech_type, animation,
    highlight, dep_index, target_order,
});

pub const UNIT_COUNT: usize = 228;
pub const WEAPON_COUNT: usize = 130;
pub const UPGRADE_COUNT: usize = 61;
pub const TECH_COUNT: usize = 44;
pub const FLINGY_COUNT: usize = 209;
pub const SPRITE_COUNT: usize = 517;
pub const IMAGE_COUNT: usize = 999;
pub const ORDER_COUNT: usize = 189;

/// regions_t::region (game_types.h:262). Neighbor lists are CSR ranges into `MapGeometry::neighbors`:
/// walkable then non-walkable, region after region.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct RegionRow {
    pub flags: u32,
    pub index: u32,
    pub tile_center: [i32; 2],
    /// [from.x, from.y, to.x, to.y] in tiles
    pub tile_area: [i32; 4],
    /// fp8 raw
    pub center: [i32; 2],
    /// [from.x, from.y, to.x, to.y] in pixels
    pub area: [i32; 4],
    pub tile_count: u32,
    pub group_index: u32,
    pub walkable_first: u32,
    pub walkable_n: u32,
    pub non_walkable_first: u32,
    pub non_walkable_n: u32,
}
/// regions_t::split_region
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct SplitRegionRow {
    pub mask: u32,
    pub a: u32,
    pub b: u32,
}
/// regions_t::contour
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct ContourRow {
    pub v: [i32; 3],
    pub dir: u32,
    pub flags: u32,
}
/// sight_values_t::maskdat_node_t; `prev`/`prev2` are indices relative to the row's `first` (u32::MAX = none).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct MaskNode {
    pub prev: u32,
    pub prev2: u32,
    pub relative_tile_index: i32,
    pub x: i32,
    pub y: i32,
}
/// sight_values_t header; nodes are `MapGeometry::maskdat[first .. first + n]`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct SightRow {
    pub max_width: i32,
    pub max_height: i32,
    pub min_width: i32,
    pub min_height: i32,
    pub min_mask_size: i32,
    pub ext_masked_count: i32,
    pub first: u32,
    pub n: u32,
}


impl RegionRow {
    pub const WORDS: u32 = 20;
}
impl Row for RegionRow {
    #[inline(always)]
    fn load(b: &[u32], base: u32, i: u32) -> Self {
        let mut c = Cur { b, k: (base + i * Self::WORDS) as usize };
        RegionRow { flags: c.u(), index: c.u(), tile_center: c.i2(), tile_area: c.i4(), center: c.i2(), area: c.i4(),
            tile_count: c.u(), group_index: c.u(), walkable_first: c.u(), walkable_n: c.u(), non_walkable_first: c.u(), non_walkable_n: c.u() }
    }
}
impl SplitRegionRow {
    pub const WORDS: u32 = 3;
}
impl Row for SplitRegionRow {
    #[inline(always)]
    fn load(b: &[u32], base: u32, i: u32) -> Self {
        let mut c = Cur { b, k: (base + i * Self::WORDS) as usize };
        SplitRegionRow { mask: c.u(), a: c.u(), b: c.u() }
    }
}
impl ContourRow {
    pub const WORDS: u32 = 5;
}
impl Row for ContourRow {
    #[inline(always)]
    fn load(b: &[u32], base: u32, i: u32) -> Self {
        let mut c = Cur { b, k: (base + i * Self::WORDS) as usize };
        ContourRow { v: c.i3(), dir: c.u(), flags: c.u() }
    }
}
impl MaskNode {
    pub const WORDS: u32 = 5;
}
impl Row for MaskNode {
    #[inline(always)]
    fn load(b: &[u32], base: u32, i: u32) -> Self {
        let mut c = Cur { b, k: (base + i * Self::WORDS) as usize };
        MaskNode { prev: c.u(), prev2: c.u(), relative_tile_index: c.i(), x: c.i(), y: c.i() }
    }
}
impl SightRow {
    pub const WORDS: u32 = 8;
}
impl Row for SightRow {
    #[inline(always)]
    fn load(b: &[u32], base: u32, i: u32) -> Self {
        let mut c = Cur { b, k: (base + i * Self::WORDS) as usize };
        SightRow { max_width: c.i(), max_height: c.i(), min_width: c.i(), min_height: c.i(), min_mask_size: c.i(), ext_masked_count: c.i(), first: c.u(), n: c.u() }
    }
}

/// Initial unit from the map (CHK UNIT section) or a start location, in creation order.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, Pod, Zeroable)]
pub struct MapUnitRow {
    pub unit_type: u32,
    pub x: i32,
    pub y: i32,
    pub owner: u32,
    pub hp_pct: u32,
    pub shield_pct: u32,
    pub energy_pct: u32,
    pub resources: u32,
    pub flags: u32,
    /// UNIT chunk `valid_flags` / `valid_properties` (which of hp/shield/energy/resources/hallucination/invincible apply)
    pub valid_flags: u32,
    pub valid_props: u32,
}
impl MapUnitRow {
    pub const WORDS: u32 = 11;
}
impl Row for MapUnitRow {
    #[inline(always)]
    fn load(b: &[u32], base: u32, i: u32) -> Self {
        let mut c = Cur { b, k: (base + i * Self::WORDS) as usize };
        MapUnitRow { unit_type: c.u(), x: c.i(), y: c.i(), owner: c.u(), hp_pct: c.u(), shield_pct: c.u(), energy_pct: c.u(),
            resources: c.u(), flags: c.u(), valid_flags: c.u(), valid_props: c.u() }
    }
}
/// One THG2 entry (CHK thingy section): `flags & 0x10` = a sprite thingy (`id` = sprite type), else a unit
/// (`id` = unit type). Created before the UNIT section, in order. (bwgame.h THG2 handler, ~21330.)
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, Pod, Zeroable)]
pub struct MapThingRow {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub owner: u32,
    pub flags: u32,
}
impl MapThingRow {
    pub const WORDS: u32 = 5;
}
impl Row for MapThingRow {
    #[inline(always)]
    fn load(b: &[u32], base: u32, i: u32) -> Self {
        let mut c = Cur { b, k: (base + i * Self::WORDS) as usize };
        MapThingRow { id: c.u(), x: c.i(), y: c.i(), owner: c.u(), flags: c.u() }
    }
}
