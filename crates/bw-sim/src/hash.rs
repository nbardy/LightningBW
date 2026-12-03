//! State hash over exactly the fields the golden trace records (docs/golden_trace.md).
//! FNV-1a over u32 words: `h = (h ^ w).wrapping_mul(0x01000193)`, `h0 = 0x811c9dc5`.
//! (The C++ oracle must hash the same words in the same order; words, not bytes, so a lane never unpacks.)

use crate::common::*;
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::types::*;

pub const FNV_INIT: u32 = 0x811c_9dc5;
#[inline(always)]
pub const fn fnv(h: u32, w: u32) -> u32 {
    (h ^ w).wrapping_mul(0x0100_0193)
}

/// One trace record per frame: `TRACE_WORDS` little-endian u32 (see docs/golden_trace.md section 2).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct TraceRecord {
    pub frame: u32,
    pub lcg: u32,
    pub total_random_counts: u32,
    pub players: u32,
    pub units: u32,
    pub bullets: u32,
    /// 0 unless `frame % 8 == 0`
    pub tiles: u32,
    pub n_visible: u32,
    pub n_hidden: u32,
    pub n_dead: u32,
    pub n_bullets: u32,
    pub n_thingies: u32,
}
pub const TRACE_WORDS: usize = 12;
impl TraceRecord {
    pub fn words(&self) -> [u32; TRACE_WORDS] {
        [self.frame, self.lcg, self.total_random_counts, self.players, self.units, self.bullets, self.tiles,
            self.n_visible, self.n_hidden, self.n_dead, self.n_bullets, self.n_thingies]
    }
}

/// Per-unit hash (golden_trace.md section 3). `slot` is the container position, not OpenBW's `index`.
pub fn unit_hash<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> u32 {
    let mut h = fnv(FNV_INIT, u as u32);
    macro_rules! w {
        ($v:expr) => {
            h = fnv(h, ($v) as u32)
        };
    }
    w!(g.get(unit::unit_type, u));
    w!(g.get(unit::owner, u));
    w!(g.get(unit::order_type, u));
    w!(g.get(unit::order_state, u));
    w!(g.get(unit::main_order_timer, u));
    w!(g.get(unit::order_process_timer, u));
    w!(g.get(unit::secondary_order_type, u));
    w!(g.get(unit::secondary_order_state, u));
    w!(g.get(unit::secondary_order_timer, u));
    w!(g.get(unit::movement_state, u));
    let p = g.get_xy(flingy::exact_position, u);
    w!(p.x);
    w!(p.y);
    let v = g.get_xy(flingy::velocity, u);
    w!(v.x);
    w!(v.y);
    w!(g.get(flingy::heading, u));
    w!(g.get(flingy::current_speed, u));
    w!(g.get(thingy::hp, u));
    w!(g.get(unit::shield_points, u));
    w!(g.get(unit::energy, u));
    w!(g.get(unit::ground_weapon_cooldown, u));
    w!(g.get(unit::air_weapon_cooldown, u));
    w!(g.get(unit::spell_cooldown, u));
    w!(g.get(unit::status_flags, u));
    let path = g.get(unit::path, u);
    if path == NIL {
        w!(NIL);
    } else {
        w!(g.get(path::state_flags, path));
        w!(g.get_at(path::next, path, 0));
        w!(g.get_at(path::next, path, 1));
    }
    let bb = g.get_rect(unit::unit_finder_bounding_box, u);
    w!(bb.from.x);
    w!(bb.from.y);
    w!(bb.to.x);
    w!(bb.to.y);
    let sp = g.get(thingy::sprite, u);
    if sp == NIL {
        w!(NIL);
    } else {
        let mut im = g.list_front(list(sprite::images, sp as u32));
        while im != NIL {
            w!(g.get(image::image_type, im));
            w!(g.get(image::program_counter, im));
            w!(g.get(image::wait, im));
            w!(g.get(image::frame_index, im));
            w!(g.get_at(image::offset, im, 0));
            w!(g.get_at(image::offset, im, 1));
            im = g.link_next(image::link, im);
        }
        w!(0xffff_fffeu32); // end of images
    }
    h
}

fn walk_units<M: Mem>(g: &GameState<'_, M>, l: List, h: &mut u32) -> u32 {
    let mut n = 0;
    let mut u = g.list_front(l);
    while u != NIL {
        *h = fnv(*h, unit_hash(g, u));
        n += 1;
        u = g.link_next(thingy::link, u);
    }
    n
}

pub fn trace_record<M: Mem>(g: &GameState<'_, M>) -> TraceRecord {
    let frame = g.get0(game::current_frame) as u32;
    let mut r = TraceRecord { frame, lcg: g.get0(game::lcg_rand_state), total_random_counts: g.get0(game::total_random_counts) as u32, ..TraceRecord::default() };

    // players: minerals, gas, supply, upgrades, tech
    let mut h = FNV_INIT;
    let mut p = 0u32;
    while p < N_PLAYERS {
        h = fnv(h, g.get(player::current_minerals, p) as u32);
        h = fnv(h, g.get(player::current_gas, p) as u32);
        let mut i = 0;
        while i < 3 {
            h = fnv(h, g.get_at(player::supply_used, p, i) as u32);
            h = fnv(h, g.get_at(player::supply_available, p, i) as u32);
            i += 1;
        }
        let mut i = 0;
        while i < N_UPGRADES {
            h = fnv(h, g.get_at(player::upgrade_levels, p, i) as u32);
            i += 1;
        }
        let mut i = 0;
        while i < N_TECHS {
            h = fnv(h, g.get_at(player::tech_researched, p, i) as u32);
            i += 1;
        }
        p += 1;
    }
    r.players = h;

    // units: visible, hidden, dead (list order)
    let mut h = FNV_INIT;
    r.n_visible = walk_units(g, list(game::visible_units, 0), &mut h);
    r.n_hidden = walk_units(g, list(game::hidden_units, 0), &mut h);
    r.n_dead = walk_units(g, list(game::dead_units, 0), &mut h);
    r.units = h;

    // bullets (active_bullets order): slot, state, position, target slot, weapon, remaining_time
    let mut h = FNV_INIT;
    let mut b = g.list_front(list(game::active_bullets, 0));
    while b != NIL {
        // parity fix: bullet slot is the bullet container position (flingy slot - UNIT_CAP), as in OpenBW's bullet container
        h = fnv(h, (b as u32).wrapping_sub(UNIT_CAP));
        h = fnv(h, g.get(bullet::bullet_state, b) as u32);
        h = fnv(h, g.get_at(flingy::position, b, 0) as u32);
        h = fnv(h, g.get_at(flingy::position, b, 1) as u32);
        h = fnv(h, g.get(bullet::bullet_target, b) as u32);
        h = fnv(h, g.get(bullet::weapon_type, b) as u32);
        h = fnv(h, g.get(bullet::remaining_time, b) as u32);
        r.n_bullets += 1;
        b = g.link_next(thingy::link, b);
    }
    r.bullets = h;
    let mut t = g.list_front(list(game::active_thingies, 0));
    while t != NIL {
        r.n_thingies += 1;
        t = g.link_next(thingy::link, t);
    }

    // tile planes every 8 frames: visible, explored, flags per tile in index order
    if frame % 8 == 0 {
        let n = g.get0(game::map_tile_width) * g.get0(game::map_tile_height);
        let mut h = FNV_INIT;
        let mut i = 0;
        while i < n {
            h = fnv(h, g.get_at(map::tile_visible, 0u32, i) as u32);
            h = fnv(h, g.get_at(map::tile_explored, 0u32, i) as u32);
            h = fnv(h, g.get_at(map::tile_flags, 0u32, i) as u32);
            i += 1;
        }
        r.tiles = h;
    }
    r
}
