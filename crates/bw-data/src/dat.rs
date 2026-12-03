//! The .dat tables. Each parses into `Vec<Row>` where every field of `Row` is a
//! 32-bit integer (u8/u16/i8/i16 columns are widened), so a row is directly
//! a WGSL-compatible struct / strided `array<u32>` with no padding. Layouts mirror
//! `load_*_dat` in third_party/openbw/data_loading.h; leftover bytes are an error.

use anyhow::{bail, Result};

struct Rd<'a> {
    d: &'a [u8],
    p: usize,
    file: &'static str,
}

trait Le: Copy {
    const N: usize;
    fn rd(b: &[u8]) -> i64;
}
macro_rules! le {
    ($t:ty) => {
        impl Le for $t {
            const N: usize = std::mem::size_of::<$t>();
            fn rd(b: &[u8]) -> i64 {
                <$t>::from_le_bytes(b.try_into().unwrap()) as i64
            }
        }
    };
}
le!(u8);
le!(i8);
le!(u16);
le!(i16);
le!(u32);
le!(i32);

impl Rd<'_> {
    fn get<T: Le>(&mut self) -> Result<i64> {
        match self.d.get(self.p..self.p + T::N) {
            Some(b) => {
                self.p += T::N;
                Ok(T::rd(b))
            }
            None => bail!("{}: attempt to read past end", self.file),
        }
    }
    fn done(&self) -> Result<()> {
        if self.p != self.d.len() {
            bail!("{}: {} bytes left (incorrect version?)", self.file, self.d.len() - self.p);
        }
        Ok(())
    }
}

/// `col!(rd, rows, field: ty)` reads one column for every row;
/// `col!(rd, rows, field: ty, n ; off)` reads `n` entries into rows[off..off+n];
/// `col!(rd, rows, [a, b]: ty)` reads interleaved multi-field entries (xy / rect).
macro_rules! col {
    ($rd:expr, $rows:expr, $f:ident : $t:ty) => { col!($rd, $rows, $f: $t, $rows.len() ; 0) };
    ($rd:expr, $rows:expr, $f:ident : $t:ty, $n:expr ; $off:expr) => {
        for i in 0..$n { $rows[$off + i].$f = $rd.get::<$t>()? as _; }
    };
    ($rd:expr, $rows:expr, [$($f:ident),+] : $t:ty) => {
        col!($rd, $rows, [$($f),+] : $t, $rows.len() ; 0)
    };
    ($rd:expr, $rows:expr, [$($f:ident),+] : $t:ty, $n:expr ; $off:expr) => {
        for i in 0..$n { $( $rows[$off + i].$f = $rd.get::<$t>()? as _; )+ }
    };
}

pub use bw_rows::{UnitRow, WeaponRow, UpgradeRow, TechRow, FlingyRow, SpriteRow, ImageRow, OrderRow,
    UNIT_COUNT, WEAPON_COUNT, UPGRADE_COUNT, TECH_COUNT, FLINGY_COUNT, SPRITE_COUNT, IMAGE_COUNT, ORDER_COUNT};

pub fn parse_units(d: &[u8]) -> Result<Vec<UnitRow>> {
    const TOTAL: usize = UNIT_COUNT;
    const UNITS: usize = 106;
    const BUILDINGS: usize = 96;
    let mut r = Rd { d, p: 0, file: "units.dat" };
    let mut a = vec![UnitRow::default(); TOTAL];
    col!(r, a, flingy: u8);
    col!(r, a, turret_unit_type: u16);
    col!(r, a, subunit2: u16);
    col!(r, a, infestation_unit: u16, BUILDINGS ; UNITS);
    col!(r, a, construction_animation: u32);
    col!(r, a, unit_direction: u8);
    col!(r, a, has_shield: u8);
    col!(r, a, shield_points: u16);
    col!(r, a, hitpoints: i32);
    col!(r, a, elevation_level: u8);
    col!(r, a, unknown1: u8);
    col!(r, a, sublabel: u8);
    col!(r, a, computer_ai_idle: u8);
    col!(r, a, human_ai_idle: u8);
    col!(r, a, return_to_idle: u8);
    col!(r, a, attack_unit: u8);
    col!(r, a, attack_move: u8);
    col!(r, a, ground_weapon: u8);
    col!(r, a, max_ground_hits: u8);
    col!(r, a, air_weapon: u8);
    col!(r, a, max_air_hits: u8);
    col!(r, a, ai_internal: u8);
    col!(r, a, flags: u32);
    col!(r, a, target_acquisition_range: u8);
    col!(r, a, sight_range: u8);
    col!(r, a, armor_upgrade: u8);
    col!(r, a, unit_size: u8);
    col!(r, a, armor: u8);
    col!(r, a, right_click_action: u8);
    col!(r, a, ready_sound: u16, UNITS ; 0);
    col!(r, a, first_what_sound: u16);
    col!(r, a, last_what_sound: u16);
    col!(r, a, first_pissed_sound: u16, UNITS ; 0);
    col!(r, a, last_pissed_sound: u16, UNITS ; 0);
    col!(r, a, first_yes_sound: u16, UNITS ; 0);
    col!(r, a, last_yes_sound: u16, UNITS ; 0);
    col!(r, a, [placement_w, placement_h]: i16);
    col!(r, a, [addon_x, addon_y]: i16, BUILDINGS ; UNITS);
    col!(r, a, [dim_left, dim_up, dim_right, dim_down]: i16);
    col!(r, a, portrait: u16);
    col!(r, a, mineral_cost: u16);
    col!(r, a, gas_cost: u16);
    col!(r, a, build_time: u16);
    col!(r, a, unknown2: u16);
    col!(r, a, group_flags: u8);
    col!(r, a, supply_provided: u8);
    col!(r, a, supply_required: u8);
    col!(r, a, space_required: u8);
    col!(r, a, space_provided: u8);
    col!(r, a, build_score: u16);
    col!(r, a, destroy_score: u16);
    col!(r, a, unit_map_string_index: u16);
    col!(r, a, is_broodwar: u8);
    col!(r, a, staredit_availability_flags: u16);
    r.done()?;
    Ok(a)
}

pub fn parse_weapons(d: &[u8]) -> Result<Vec<WeaponRow>> {
    let mut r = Rd { d, p: 0, file: "weapons.dat" };
    let mut a = vec![WeaponRow::default(); WEAPON_COUNT];
    col!(r, a, label: u16);
    col!(r, a, flingy: u32);
    col!(r, a, unused: u8);
    col!(r, a, target_flags: u16);
    col!(r, a, min_range: u32);
    col!(r, a, max_range: u32);
    col!(r, a, damage_upgrade: u8);
    col!(r, a, damage_type: u8);
    col!(r, a, bullet_type: u8);
    col!(r, a, lifetime: u8);
    col!(r, a, hit_type: u8);
    col!(r, a, inner_splash_radius: u16);
    col!(r, a, medium_splash_radius: u16);
    col!(r, a, outer_splash_radius: u16);
    col!(r, a, damage_amount: u16);
    col!(r, a, damage_bonus: u16);
    col!(r, a, cooldown: u8);
    col!(r, a, bullet_count: u8);
    col!(r, a, attack_angle: u8);
    col!(r, a, bullet_heading_offset: i8);
    col!(r, a, forward_offset: i8);
    col!(r, a, upward_offset: i8);
    col!(r, a, target_error_message: u16);
    col!(r, a, icon: u16);
    r.done()?;
    Ok(a)
}

pub fn parse_upgrades(d: &[u8]) -> Result<Vec<UpgradeRow>> {
    let mut r = Rd { d, p: 0, file: "upgrades.dat" };
    let mut a = vec![UpgradeRow::default(); UPGRADE_COUNT];
    col!(r, a, mineral_cost_base: u16);
    col!(r, a, mineral_cost_factor: u16);
    col!(r, a, gas_cost_base: u16);
    col!(r, a, gas_cost_factor: u16);
    col!(r, a, time_cost_base: u16);
    col!(r, a, time_cost_factor: u16);
    col!(r, a, unknown: u16);
    col!(r, a, icon: u16);
    col!(r, a, label: u16);
    col!(r, a, race: u8);
    col!(r, a, max_level: u8);
    col!(r, a, is_broodwar: u8);
    r.done()?;
    Ok(a)
}

pub fn parse_techdata(d: &[u8]) -> Result<Vec<TechRow>> {
    let mut r = Rd { d, p: 0, file: "techdata.dat" };
    let mut a = vec![TechRow::default(); TECH_COUNT];
    col!(r, a, mineral_cost: u16);
    col!(r, a, gas_cost: u16);
    col!(r, a, research_time: u16);
    col!(r, a, energy_cost: u16);
    col!(r, a, unknown: u32);
    col!(r, a, icon: u16);
    col!(r, a, label: u16);
    col!(r, a, race: u8);
    col!(r, a, flags: u16);
    r.done()?;
    Ok(a)
}

pub fn parse_flingy(d: &[u8]) -> Result<Vec<FlingyRow>> {
    let mut r = Rd { d, p: 0, file: "flingy.dat" };
    let mut a = vec![FlingyRow::default(); FLINGY_COUNT];
    col!(r, a, sprite: u16);
    col!(r, a, top_speed: i32);
    col!(r, a, acceleration: i16);
    col!(r, a, halt_distance: i32);
    col!(r, a, turn_rate: u8);
    col!(r, a, unused: u8);
    col!(r, a, movement_type: u8);
    r.done()?;
    Ok(a)
}

pub fn parse_sprites(d: &[u8]) -> Result<Vec<SpriteRow>> {
    const SELECTABLE: usize = 387;
    const NON_SELECTABLE: usize = 130;
    let mut r = Rd { d, p: 0, file: "sprites.dat" };
    let mut a = vec![SpriteRow::default(); SPRITE_COUNT];
    col!(r, a, image: u16);
    col!(r, a, health_bar_size: u8, SELECTABLE ; NON_SELECTABLE);
    col!(r, a, unk0: u8);
    col!(r, a, visible: u8);
    col!(r, a, selection_circle: u8, SELECTABLE ; NON_SELECTABLE);
    col!(r, a, selection_circle_vpos: u8, SELECTABLE ; NON_SELECTABLE);
    r.done()?;
    Ok(a)
}

pub fn parse_images(d: &[u8]) -> Result<Vec<ImageRow>> {
    let mut r = Rd { d, p: 0, file: "images.dat" };
    let mut a = vec![ImageRow::default(); IMAGE_COUNT];
    col!(r, a, grp_filename_index: u32);
    col!(r, a, has_directional_frames: u8);
    col!(r, a, is_clickable: u8);
    col!(r, a, has_iscript_animations: u8);
    col!(r, a, always_visible: u8);
    col!(r, a, modifier: u8);
    col!(r, a, color_shift: u8);
    col!(r, a, iscript_id: u32);
    col!(r, a, shield_filename_index: u32);
    col!(r, a, attack_filename_index: u32);
    col!(r, a, damage_filename_index: u32);
    col!(r, a, special_filename_index: u32);
    col!(r, a, landing_dust_filename_index: u32);
    col!(r, a, lift_off_filename_index: u32);
    r.done()?;
    Ok(a)
}

pub fn parse_orders(d: &[u8]) -> Result<Vec<OrderRow>> {
    let mut r = Rd { d, p: 0, file: "orders.dat" };
    let mut a = vec![OrderRow::default(); ORDER_COUNT];
    col!(r, a, label: u16);
    col!(r, a, targets_enemies: u8);
    col!(r, a, background: u8);
    col!(r, a, unused3: u8);
    col!(r, a, valid_for_turret: u8);
    col!(r, a, unused5: u8);
    col!(r, a, can_be_interrupted: u8);
    col!(r, a, unk7: u8);
    col!(r, a, can_be_queued: u8);
    col!(r, a, unk9: u8);
    col!(r, a, can_be_obstructed: u8);
    col!(r, a, unk11: u8);
    col!(r, a, unused12: u8);
    col!(r, a, weapon: u8);
    col!(r, a, tech_type: u8);
    col!(r, a, animation: u8);
    col!(r, a, highlight: i16);
    col!(r, a, dep_index: u16);
    col!(r, a, target_order: u8);
    r.done()?;
    Ok(a)
}
