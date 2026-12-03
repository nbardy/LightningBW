//! `skip` feature: exact skips of per-unit work whose result is provably unchanged (docs/exact_skip_design.md).
//!
//! The caches live beside the hashed state (`GameState::skip`), never in it: dropping them only costs a re-evaluation.
//! They are kept exact by watching every way the words they describe can change:
//!  * typed writes (`GameState::set` / `set_at` / `fill`): `unit_written`, `tile_written`, `filled` below, called
//!    from those methods (the field is a compile-time constant there, so other fields pay nothing);
//!  * wholesale replacement (`CpuMem::words_mut`, hence `GameState::restore`, or another `CpuMem`): the memory's
//!    `generation` changes and `sync` drops what described the old words;
//!  * another set of static tables in `GameState::t`: `sync` compares the address.
//! Raw `Mem::wr` on `GameState::mem` is below all three; the sim does not use it.
use crate::common::*;
use crate::enums::orders;
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::sprites_images::fp_int;
use crate::tables::Tables;
use crate::types::*;

/// Fog dirty tracking granularity: strips of `1 << STRIP` consecutive tiles (16 tiles of one map row).
const STRIP: u32 = 4;
const STRIPS: usize = (MAP_TILES_MAX >> STRIP) as usize;
/// `unit` records are woken by `slot & WAKE_MASK`: bullets and thingies share the `thingy` / `flingy` id space, so a
/// few of their writes wake a unit that did not need it, which is harmless.
const WAKE_MASK: u32 = 511;
const _: () = assert!(UNIT_CAP <= WAKE_MASK + 1);
/// The `tile_t::flags` bits that decide how sight propagates (vision_fog_creep::reveal_sight_at).
const HEIGHT_BITS: u32 = crate::enums::tile_t::flag_middle | crate::enums::tile_t::flag_high | crate::enums::tile_t::flag_very_high;

/// The last full `update_unit_sprite` of a unit: its inputs, the fog clock when it ran, and the tiles it read
/// (`rows` rows of `len` tiles starting at tile `first`, one map width apart). The sprite position enters only
/// through those tiles, so it is kept as the pixel window `[lo, lo + span)` that selects the same ones.
#[derive(Clone, Copy)]
struct SpriteKey {
    sprite: u16,
    unit_type: u16,
    visibility_flags: u32,
    lo: Xy,
    span: Xy,
    seen: u64,
    first: u32,
    len: u32,
    rows: u32,
}
const NO_KEY: SpriteKey = SpriteKey { sprite: NIL, unit_type: 0, visibility_flags: 0, lo: Xy { x: 0, y: 0 }, span: Xy { x: 0, y: 0 }, seen: 0, first: 0, len: 0, rows: 0 };

pub struct SkipCache {
    /// Counts changes of `map::tile_visible`; `stamp[s]` is its value at the last change inside strip `s`.
    fog_clock: u64,
    fog_stamp: [u64; STRIPS],
    sprite: [SpriteKey; UNIT_CAP as usize],
    /// `dormant[u]`: unit `u` passed `classify` and none of its words has been written since.
    dormant: [bool; WAKE_MASK as usize + 1],
    /// Memory generation and tables address the entries above were recorded under.
    bound: (u64, usize),
    /// Last known finder index of each unit's edges (x.from, x.to, y.from, y.to): only a hint, verified before use
    /// (unit_finder::edge_reinsert).
    pub finder_hint: [[u16; 4]; UNIT_CAP as usize],
    /// `reveal_sight_at` tile lists: key -> (start, len) in `vision_tiles` (vision_fog_creep::reveal_sight_cached).
    pub vision: std::collections::HashMap<(u32, u32, u32), (u32, u32), FastHash>,
    pub vision_tiles: std::vec::Vec<u16>,
    /// What the vision lists were computed from: tables address, map size, height bits of every tile.
    vision_map: (usize, u32, u32),
    vision_heights: std::vec::Vec<u16>,
    /// `(generation, tables)` under which `vision_map` / `vision_heights` were last compared; `NOWHERE` = compare.
    vision_checked: (u64, usize),
}
/// No tables live at address 0.
const NOWHERE: (u64, usize) = (0, 0);

impl SkipCache {
    pub fn new() -> Self {
        SkipCache {
            fog_clock: 0,
            fog_stamp: [0; STRIPS],
            sprite: [NO_KEY; UNIT_CAP as usize],
            dormant: [false; WAKE_MASK as usize + 1],
            bound: NOWHERE,
            finder_hint: [[0; 4]; UNIT_CAP as usize],
            vision: std::collections::HashMap::with_hasher(FastHash),
            vision_tiles: std::vec::Vec::new(),
            vision_map: (0, 0, 0),
            vision_heights: std::vec::Vec::new(),
            vision_checked: NOWHERE,
        }
    }
    /// A typed write to record `slot` of the table based at `base`.
    #[inline(always)]
    pub fn unit_written(&mut self, base: u32, slot: u32) {
        if base == unit::order_type.base || base == thingy::hp.base || base == flingy::heading.base {
            self.dormant[(slot & WAKE_MASK) as usize] = false;
        }
    }
    /// A typed `fill` of the array field at (`base`, `off`) of record `slot`.
    #[inline(always)]
    pub fn filled(&mut self, base: u32, off: u32, slot: u32) {
        self.unit_written(base, slot);
        if base == map::tile_visible.base && off == map::tile_visible.off {
            self.fog_clock += 1;
            self.fog_stamp = [self.fog_clock; STRIPS];
        }
        if base == map::tile_flags.base && off == map::tile_flags.off {
            self.vision_checked = NOWHERE;
        }
    }
}

/// A typed write of `v` to element `i` of the array field at (`base`, `off`), called before the store.
#[inline(always)]
pub(crate) fn tile_written<M: Mem>(g: &mut GameState<'_, M>, base: u32, off: u32, i: u32, v: u32) {
    if base == map::tile_visible.base && off == map::tile_visible.off {
        if g.get_at(map::tile_visible, 0u32, i) as u32 != v & 0xff {
            g.skip.fog_clock += 1;
            let clock = g.skip.fog_clock;
            if let Some(s) = g.skip.fog_stamp.get_mut((i >> STRIP) as usize) {
                *s = clock;
            }
        }
    }
    if base == map::tile_flags.base && off == map::tile_flags.off {
        // in play only occupancy and creep bits change; a height change means other terrain
        if (g.get_at(map::tile_flags, 0u32, i) as u32 ^ v) & HEIGHT_BITS != 0 {
            g.skip.vision_checked = NOWHERE;
        }
    }
}

#[inline(always)]
fn binding<M: Mem>(g: &GameState<'_, M>) -> (u64, usize) {
    (g.mem.generation(), g.t as *const Tables<'_> as usize)
}

/// Start of `update_units`: forget per-unit entries recorded about other words or other tables.
#[inline]
pub fn sync<M: Mem>(g: &mut GameState<'_, M>) {
    let b = binding(g);
    if g.skip.bound != b {
        g.skip.bound = b;
        g.skip.sprite = [NO_KEY; UNIT_CAP as usize];
        g.skip.dormant = [false; WAKE_MASK as usize + 1];
    }
}

/// Before a vision-list lookup on a `w` x `h` map: if the words, tables or terrain may have changed since the last
/// comparison, compare what the lists were computed from and drop them on any difference.
#[inline(always)]
pub fn sync_vision<M: Mem>(g: &mut GameState<'_, M>, w: u32, h: u32) {
    if g.skip.vision_checked != binding(g) {
        revalidate_vision(g, w, h);
    }
}
#[cold]
fn revalidate_vision<M: Mem>(g: &mut GameState<'_, M>, w: u32, h: u32) {
    let b = binding(g);
    let n = w.wrapping_mul(h).min(MAP_TILES_MAX);
    let mut heights = core::mem::take(&mut g.skip.vision_heights);
    let mut same = g.skip.vision_map == (b.1, w, h) && heights.len() == n as usize;
    heights.resize(n as usize, 0);
    for i in 0..n {
        let v = (g.get_at(map::tile_flags, 0u32, i) as u32 & HEIGHT_BITS) as u16;
        same &= heights[i as usize] == v;
        heights[i as usize] = v;
    }
    if !same {
        g.skip.vision.clear();
        g.skip.vision_tiles.clear();
    }
    g.skip.vision_heights = heights;
    g.skip.vision_map = (b.1, w, h);
    g.skip.vision_checked = b;
}

/// Multiplicative hasher for the small integer keys above (no DoS concern: keys are game coordinates).
#[derive(Clone, Copy, Default)]
pub struct FastHash;
pub struct FastHasher(u64);
impl std::hash::BuildHasher for FastHash {
    type Hasher = FastHasher;
    fn build_hasher(&self) -> FastHasher {
        FastHasher(0)
    }
}
impl std::hash::Hasher for FastHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, b: &[u8]) {
        for &x in b {
            self.0 = (self.0.rotate_left(5) ^ x as u64).wrapping_mul(0x51_7cc1_b727_220a_95);
        }
    }
    fn write_u32(&mut self, x: u32) {
        self.0 = (self.0.rotate_left(5) ^ x as u64).wrapping_mul(0x51_7cc1_b727_220a_95);
    }
}

/// Positions `v` with the same `(v - half) / 32` as `p`, as `[lo, lo + span)`. Below `half` the division truncates
/// towards zero, so only `p` itself is claimed.
#[inline(always)]
fn tile_window(p: i32, half: i32) -> (i32, i32) {
    let q = p - half;
    if q >= 0 {
        ((q & !31) + half, 32)
    } else {
        (p, 1)
    }
}
#[inline(always)]
fn inputs_unchanged<M: Mem>(g: &GameState<'_, M>, u: UnitId, sp: SpriteId, k: &SpriteKey) -> bool {
    if k.sprite != sp || k.unit_type != g.get(unit::unit_type, u) || k.visibility_flags != g.get(sprite::visibility_flags, sp) {
        return false;
    }
    let p = g.get_xy(sprite::position, sp);
    (p.x.wrapping_sub(k.lo.x) as u32) < k.span.x as u32 && (p.y.wrapping_sub(k.lo.y) as u32) < k.span.y as u32
}

/// No `tile_visible` byte the key's evaluation read has changed since.
#[inline(always)]
fn fog_unchanged<M: Mem>(g: &GameState<'_, M>, k: &SpriteKey) -> bool {
    if g.skip.fog_clock == k.seen {
        return true;
    }
    let w = g.get0(game::map_tile_width);
    let mut first = k.first;
    let mut r = 0;
    while r < k.rows {
        let mut s = (first >> STRIP) as usize;
        let last = ((first + k.len - 1) >> STRIP) as usize;
        while s <= last {
            if g.skip.fog_stamp[s] > k.seen {
                return false;
            }
            s += 1;
        }
        first += w;
        r += 1;
    }
    true
}

/// The tiles `update_thingy_visibility` reads for a sprite at `p` of unit size `size` (bwgame.h:12439), as
/// (first tile, tiles per row, rows); no rows when it reads none.
fn footprint<M: Mem>(g: &GameState<'_, M>, p: Xy, size: Xy) -> (u32, u32, u32) {
    let (w, h) = (g.get0(game::map_tile_width) as u64, g.get0(game::map_tile_height) as u64);
    let from_x = (p.x - size.x / 2) / 32;
    let from_y = (p.y - size.y / 2) / 32;
    let to_x = (from_x as i64 as u64).wrapping_add(((size.x + 31) as u32 / 32) as u64).min(w);
    let to_y = (from_y as i64 as u64).wrapping_add(((size.y + 31) as u32 / 32) as u64).min(h);
    let (fx, fy) = (from_x.max(0) as u64, from_y.max(0) as u64);
    if to_x <= fx || to_y <= fy {
        return (0, 0, 0);
    }
    ((fy * w + fx) as u32, (to_x - fx) as u32, (to_y - fy) as u32)
}

/// `update_unit_sprite(u)` (bwgame.h:12465) is a no-op when its inputs equal those of its last full evaluation:
/// `update_thingy_visibility` is a pure function of (sprite, unit type size, the footprint tiles its position selects
/// (`tile_window`), the fog bytes of those tiles, the sprite's current `visibility_flags`) and writes only when the
/// computed flags differ from the current ones. That evaluation left `visibility_flags` equal to its result (or took the same early return), so with
/// every input unchanged it computes the same value, finds it equal and returns false; the subunit branch is then not
/// taken either. Hidden sprites are never recorded (the early return does not depend on the other inputs).
#[inline]
pub fn update_unit_sprite<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let sp = g.get(thingy::sprite, u);
    if sp != NIL {
        let k = &g.skip.sprite[u as usize];
        if inputs_unchanged(g, u, sp, k) && fog_unchanged(g, k) {
            return;
        }
    }
    crate::sprites_images::update_unit_sprite(g, u);
    let sp = g.get(thingy::sprite, u);
    g.skip.sprite[u as usize] = if sp != NIL && !s_hidden(g, sp) {
        let unit_type = g.get(unit::unit_type, u);
        let row = unit_row(g, unit_type);
        let size = Xy { x: row.placement_w, y: row.placement_h };
        let p = g.get_xy(sprite::position, sp);
        let (first, len, rows) = footprint(g, p, size);
        let (x, y) = (tile_window(p.x, size.x / 2), tile_window(p.y, size.y / 2));
        SpriteKey {
            sprite: sp,
            unit_type,
            visibility_flags: g.get(sprite::visibility_flags, sp),
            lo: Xy { x: x.0, y: y.0 },
            span: Xy { x: x.1, y: y.1 },
            seen: g.skip.fog_clock,
            first,
            len,
            rows,
        }
    } else {
        NO_KEY
    };
}

/// A unit is *dormant* when `update_unit_values`, `execute_main_order` and `execute_secondary_order` can only move
/// three countdowns (`tick_dormant`): ~150 neutral minerals and geysers per frame, and idle buildings. Every
/// condition reads only this unit's own words and static tables, so it holds until one of those words is written
/// (`SkipCache::unit_written`). Nothing here draws from the RNG.
fn is_dormant<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    // execute_main_order: neither order runs in the first or second switch; in the timed third switch
    // `order_Nothing` acts only on a queued order and `order_Neutral` only on an auto target
    match g.get(unit::order_type, u) {
        orders::Nothing => {
            if !g.list_empty(crate::game::list(unit::order_queue, u as u32)) {
                return false;
            }
        }
        orders::Neutral => {
            if g.get(unit::auto_target_unit, u) != NIL {
                return false;
            }
        }
        _ => return false,
    }
    // execute_secondary_order: Hallucination2 checks for spells, the others listed have handlers
    if matches!(
        g.get(unit::secondary_order_type, u),
        orders::Hallucination2 | orders::BuildAddon | orders::Train | orders::TrainFighter | orders::ShieldBattery | orders::SpawningLarva
            | orders::SpreadCreep | orders::Cloak | orders::Decloak | orders::CloakNearbyUnits
    ) {
        return false;
    }
    if g.get(unit::subunit, u) != NIL || !u_completed(g, u) || unit_is_disabled(g, u) {
        return false;
    }
    // update_unit_values: every other countdown is at rest
    if g.get(unit::ground_weapon_cooldown, u) != 0
        || g.get(unit::air_weapon_cooldown, u) != 0
        || g.get(unit::spell_cooldown, u) != 0
        || g.get(unit::is_being_healed, u)
        || g.get(unit::move_target_timer, u) != 0
        || g.get(unit::remove_timer, u) != 0
    {
        return false;
    }
    // update_unit_status_timers (every 8th frame) has nothing to count
    if g.get(unit::stim_timer, u) != 0
        || g.get(unit::ensnare_timer, u) != 0
        || g.get(unit::defensive_matrix_timer, u) != 0
        || g.get(unit::irradiate_timer, u) != 0
        || g.get(unit::plague_timer, u) != 0
        || g.get(unit::storm_timer, u) != 0
        || g.get(unit::acid_spore_count, u) != 0
    {
        return false;
    }
    let t = g.get(unit::unit_type, u);
    let row = unit_row(g, t);
    // no shield recharge, zergling cooldown reset, hp regeneration, energy, or burning terran building
    if row.has_shield != 0 && g.get(unit::shield_points, u) != fp_int(row.shield_points) {
        return false;
    }
    if t == crate::enums::unit_types::Zerg_Zergling || t == crate::enums::unit_types::Hero_Devouring_One {
        return false;
    }
    let hp = g.get(thingy::hp, u);
    if ut_regens_hp(g, t) && hp > 0 && hp != row.hitpoints {
        return false;
    }
    if ut_has_energy(g, t) {
        return false;
    }
    if crate::orders_combat::unit_race(g, t) == crate::enums::race_t::terran
        && (u_grounded_building(g, u) || ut_flying_building(g, t))
        && unit_hp_percent(g, u) <= 33
    {
        return false;
    }
    true
}

/// After a unit's full update: remember whether the next ones can be `tick_dormant`.
#[inline]
pub fn classify<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let d = is_dormant(g, u);
    g.skip.dormant[(u as u32 & WAKE_MASK) as usize] = d;
}

/// The three updates of a dormant unit. Returns false (and does nothing) if `u` is not known to be dormant.
///  * `update_unit_values`: `main_order_timer` counts down; `cycle_counter` counts to 8 (the status timers it then
///    runs are all at rest).
///  * `execute_main_order`: a unit that can neither move nor attack gets `main_order_timer = 15` whenever it is 0;
///    `order_process_timer` counts down and reloads to 8 (the timed order does nothing).
///  * `execute_secondary_order`: nothing.
/// The stores go straight to memory: these three words are not inputs of `is_dormant`, so they must not wake `u`.
#[inline]
pub fn tick_dormant<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> bool {
    if !g.skip.dormant[(u as u32 & WAKE_MASK) as usize] {
        return false;
    }
    let rec = unit::order_type.base.wrapping_add((u as u32).wrapping_mul(unit::order_type.stride));
    let mut t = g.get(unit::main_order_timer, u);
    t = if t != 0 { t - 1 } else { 0 };
    if t == 0 && !u_can_move(g, u) && u_cannot_attack(g, u) {
        t = 15;
    }
    g.mem.wr2(rec, unit::main_order_timer.off, t as u32);
    let c = g.get(unit::cycle_counter, u) + 1;
    g.mem.wr2(rec, unit::cycle_counter.off, if c >= 8 { 0 } else { c as u32 });
    let p = g.get(unit::order_process_timer, u);
    g.mem.wr2(rec, unit::order_process_timer.off, if p != 0 { p.wrapping_sub(1) as u32 } else { 8 });
    true
}
