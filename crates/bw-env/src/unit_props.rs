use bw_sim::enums::{group_flags, unit_type_t, weapon_types};
use bw_sim::layout::N_UNIT_TYPES;
use bw_sim::tables::Tables;

pub const UNIT_TYPES: usize = N_UNIT_TYPES as usize;
pub const PROPERTIES: usize = 16;

/// Column order is the policy ABI. Continuous features use fixed reference scales so the
/// same DAT row has the same representation on every map. Race is Z/T/P/neutral = 0/1/2/3.
pub fn unit_props(t: &Tables<'_>) -> [[f32; PROPERTIES]; UNIT_TYPES] {
    std::array::from_fn(|i| {
        let u = t.units.get(i).expect("complete units.dat");
        let weapon = |id, hits: i32| {
            if id == i32::from(weapon_types::None) {
                return (0.0, 0);
            }
            t.weapons.get(id as usize).map_or((0.0, 0), |w| {
                (
                    24.0 * w.damage_amount as f32 * hits.max(1) as f32 / w.cooldown.max(1) as f32,
                    w.max_range,
                )
            })
        };
        let (ground, gr) = weapon(u.ground_weapon, u.max_ground_hits);
        let (air, ar) = weapon(u.air_weapon, u.max_air_hits);
        let speed = t.flingy.get(u.flingy as usize).map_or(0, |f| f.top_speed);
        let flag = |mask| f32::from(u8::from(u.flags as u32 & mask != 0));
        let race_flags =
            u.group_flags as u32 & (group_flags::Zerg | group_flags::Terran | group_flags::Protoss);
        let race = race_flags.trailing_zeros().min(3);
        [
            u.hitpoints as f32 / (256.0 * 100.0),
            if u.has_shield != 0 {
                u.shield_points as f32 / 100.0
            } else {
                0.0
            },
            u.armor as f32 / 5.0,
            ground / 50.0,
            air / 50.0,
            gr.max(ar) as f32 / 256.0,
            speed as f32 / (256.0 * 8.0),
            flag(unit_type_t::flag_flyer),
            flag(unit_type_t::flag_worker),
            flag(unit_type_t::flag_detector),
            flag(unit_type_t::flag_building),
            u.mineral_cost as f32 / 100.0,
            u.gas_cost as f32 / 100.0,
            u.supply_required as f32 / 16.0,
            u.build_time as f32 / 1200.0,
            race as f32,
        ]
    })
}
