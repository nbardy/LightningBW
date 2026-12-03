//! The oracle's per-frame record (bench/bench.cpp `record_frame`, format "BWGT0001"), emitted from a `GameState`.
//! Distinct from `hash.rs` (the GPU-side digest): this one is what `data/golden/micro_*.bin` contains, so the CPU
//! port can be diffed against OpenBW field by field. std only.
use crate::game::*;
use crate::ids::unit_index;
use crate::layout::*;
use crate::mem::*;
use crate::types::*;
#[cfg(feature = "std")]
use std::vec::Vec;

pub const REC_WORDS: usize = 28;
pub const FIELD_NAMES: [&str; REC_WORDS] = [
    "index", "unit_type", "owner", "sprite.x", "sprite.y", "exact.x", "exact.y", "vel.x", "vel.y", "heading", "hp",
    "shield", "order_type", "order_state", "main_order_timer", "ground_cd", "air_cd", "iscript.pc", "iscript.wait",
    "iscript.anim", "frame_index", "frame_index_base", "status_flags", "movement_flags", "current_speed",
    "order_target.unit", "order_target.x", "order_target.y",
];

/// FNV-1a 64 over the 8 little-endian bytes of each value (bench.cpp `Fnv::add`).
pub struct Fnv64(pub u64);
impl Fnv64 {
    pub fn new() -> Self {
        Fnv64(1469598103934665603)
    }
    pub fn add(&mut self, v: u64) {
        let mut i = 0;
        while i < 8 {
            self.0 ^= (v >> (8 * i)) & 0xff;
            self.0 = self.0.wrapping_mul(1099511628211);
            i += 1;
        }
    }
}

/// One unit's 28 words (`index` is OpenBW's `unit_t::index`).
pub fn unit_words<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> [i32; REC_WORDS] {
    let sp = g.get(thingy::sprite, u);
    let pos = g.get_xy(sprite::position, sp);
    let im = g.get(sprite::main_image, sp);
    let (pc, wait, anim, fi, fib) = if im == NIL {
        (-1, -1, -1, -1, -1)
    } else {
        (
            g.get(image::program_counter, im) as i32,
            g.get(image::wait, im),
            g.get(image::animation, im),
            g.get(image::frame_index, im) as i32,
            g.get(image::frame_index_base, im) as i32,
        )
    };
    let tu = g.get(unit::order_target_unit, u);
    let tp = g.get_xy(unit::order_target_pos, u);
    let ex = g.get_xy(flingy::exact_position, u);
    let v = g.get_xy(flingy::velocity, u);
    [
        unit_index(u as u32) as i32,
        g.get(unit::unit_type, u) as i32,
        g.get(unit::owner, u) as i32,
        pos.x,
        pos.y,
        ex.x,
        ex.y,
        v.x,
        v.y,
        g.get(flingy::heading, u) as i32,
        g.get(thingy::hp, u),
        g.get(unit::shield_points, u),
        g.get(unit::order_type, u) as i32,
        g.get(unit::order_state, u),
        g.get(unit::main_order_timer, u),
        g.get(unit::ground_weapon_cooldown, u),
        g.get(unit::air_weapon_cooldown, u),
        pc,
        wait,
        anim,
        fi,
        fib,
        g.get(unit::status_flags, u) as i32,
        g.get(flingy::movement_flags, u) as i32,
        g.get(flingy::current_speed, u),
        if tu == NIL { -1 } else { unit_index(tu as u32) as i32 },
        tp.x,
        tp.y,
    ]
}

#[cfg(feature = "std")]
/// bench.cpp `record_frame`: combatants of players `s0`/`s1` (visible then hidden list, sorted by OpenBW index).
/// Returns the frame hash; if `out` is given, appends `[frame, lcg, hash_lo, hash_hi, n]` + the unit records.
pub fn record_frame<M: Mem>(g: &GameState<'_, M>, s0: i32, s1: i32, out: Option<&mut Vec<i32>>) -> u64 {
    let mut us: Vec<UnitId> = Vec::new();
    for l in [game::visible_units, game::hidden_units] {
        let mut u = g.list_front(list(l, 0));
        while u != NIL {
            let o = g.get(unit::owner, u) as i32;
            if o == s0 || o == s1 {
                us.push(u);
            }
            u = g.link_next(thingy::link, u);
        }
    }
    us.sort_by_key(|&u| unit_index(u as u32));
    let frame = g.get0(game::current_frame);
    let lcg = g.get0(game::lcg_rand_state);
    let mut h = Fnv64::new();
    h.add(frame as i64 as u64);
    h.add(lcg as u64);
    let mut recs: Vec<i32> = Vec::with_capacity(us.len() * REC_WORDS);
    for &u in &us {
        let w = unit_words(g, u);
        for &x in &w {
            h.add(x as u32 as u64);
        }
        recs.extend_from_slice(&w);
    }
    if let Some(o) = out {
        o.extend_from_slice(&[frame as i32, lcg as i32, h.0 as u32 as i32, (h.0 >> 32) as u32 as i32, us.len() as i32]);
        o.extend_from_slice(&recs);
    }
    h.0
}

/// Max combatant records `record_hash` sorts (micro scenarios have 24).
pub const HASH_UNITS_MAX: usize = 96;

/// `record_frame`'s return value without allocating (the GPU lane's golden hash): the same FNV-1a 64 over
/// frame, lcg and the 28 words of every unit of players `s0`/`s1` in OpenBW unit-index order.
/// More than `HASH_UNITS_MAX` combatants raises `ErrorFlag::CapExceeded` and the hash is of the first ones.
pub fn record_hash<M: Mem>(g: &mut GameState<'_, M>, s0: i32, s1: i32) -> u64 {
    let mut us = [NIL; HASH_UNITS_MAX];
    let mut n = 0usize;
    let mut li = 0;
    while li < 2 {
        let l = if li == 0 { game::visible_units } else { game::hidden_units };
        let mut u = g.list_front(list(l, 0));
        while u != NIL {
            let o = g.get(unit::owner, u) as i32;
            if o == s0 || o == s1 {
                if n < HASH_UNITS_MAX {
                    // insertion sort by OpenBW index (slot 0 -> 0, slot p -> 1700 - p)
                    let k = unit_index(u as u32);
                    let mut j = n;
                    while j > 0 && unit_index(us[j - 1] as u32) > k {
                        us[j] = us[j - 1];
                        j -= 1;
                    }
                    us[j] = u;
                    n += 1;
                } else {
                    g.fail(ErrorFlag::CapExceeded, CapKind::Unit as u32);
                }
            }
            u = g.link_next(thingy::link, u);
        }
        li += 1;
    }
    let mut h = Fnv64::new();
    h.add(g.get0(game::current_frame) as i64 as u64);
    h.add(g.get0(game::lcg_rand_state) as u64);
    let mut i = 0;
    while i < n {
        let w = unit_words(g, us[i]);
        let mut k = 0;
        while k < REC_WORDS {
            h.add(w[k] as u32 as u64);
            k += 1;
        }
        i += 1;
    }
    h.0
}
