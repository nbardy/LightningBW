//! `skip` feature: exact skips of per-unit work whose result is provably unchanged (docs/exact_skip_design.md).
//!
//! The cache lives beside the hashed state (`GameState::skip`), never in it: dropping it only costs a re-evaluation.
//! Every entry also records the frame it was last confirmed at, so an entry is trusted only on the very next frame;
//! a state reload, a rewind or a unit that was not evaluated last frame falls back to the full call.
use crate::common::*;
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::types::*;

#[derive(Clone, Copy, PartialEq, Eq)]
struct SpriteKey {
    frame: u32,
    epoch: u32,
    sprite: u16,
    unit_type: u16,
    pos: Xy,
    visibility_flags: u32,
}
const NO_KEY: SpriteKey = SpriteKey { frame: u32::MAX, epoch: 0, sprite: NIL, unit_type: 0, pos: Xy { x: 0, y: 0 }, visibility_flags: 0 };

pub struct SkipCache {
    /// Bumped whenever a `map::tile_visible` byte changes value (vision_fog_creep::reveal_sight_at, the fog reset).
    pub tv_epoch: u32,
    sprite: [SpriteKey; UNIT_CAP as usize],
    /// Last known finder index of each unit's edges (x.from, x.to, y.from, y.to): only a hint, verified before use
    /// (unit_finder::edge_reinsert).
    pub finder_hint: [[u16; 4]; UNIT_CAP as usize],
    /// `reveal_sight_at` tile lists: key -> (start, len) in `vision_tiles` (vision_fog_creep::reveal_sight_cached).
    pub vision: std::collections::HashMap<(u32, u32, u32), (u32, u32), FastHash>,
    pub vision_tiles: std::vec::Vec<u16>,
}
impl SkipCache {
    pub fn new() -> Self {
        SkipCache {
            tv_epoch: 0,
            sprite: [NO_KEY; UNIT_CAP as usize],
            finder_hint: [[0; 4]; UNIT_CAP as usize],
            vision: std::collections::HashMap::with_hasher(FastHash),
            vision_tiles: std::vec::Vec::new(),
        }
    }
    /// A snapshot restore: sprite keys must go (frame numbers repeat across games). The vision lists stay (they are
    /// a function of the map alone) and so do the finder hints (verified before use).
    pub fn new_game(&mut self) {
        self.sprite = [NO_KEY; UNIT_CAP as usize];
    }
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

fn sprite_key<M: Mem>(g: &GameState<'_, M>, u: UnitId, sp: SpriteId) -> SpriteKey {
    SpriteKey {
        frame: g.get0(game::current_frame) as u32,
        epoch: g.skip.tv_epoch,
        sprite: sp,
        unit_type: g.get(unit::unit_type, u),
        pos: g.get_xy(sprite::position, sp),
        visibility_flags: g.get(sprite::visibility_flags, sp),
    }
}

/// `update_unit_sprite(u)` (bwgame.h:12465) is a no-op when its inputs equal those of last frame's evaluation:
/// `update_thingy_visibility` is a pure function of (sprite, unit type size, sprite position, the fog tiles under the
/// footprint, the sprite's current `visibility_flags`) and writes only when the computed flags differ from the
/// current ones. Last frame it left `visibility_flags` equal to its result (or took the same early return), so with
/// every input unchanged it computes the same value, finds it equal and returns false; the subunit branch is then not
/// taken either. Hidden sprites are never recorded (the early return does not depend on the other inputs).
#[inline]
pub fn update_unit_sprite<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let sp = g.get(thingy::sprite, u);
    if sp != NIL {
        let mut k = sprite_key(g, u, sp);
        let c = g.skip.sprite[u as usize];
        k.frame = k.frame.wrapping_sub(1);
        if c == k {
            g.skip.sprite[u as usize].frame = k.frame.wrapping_add(1);
            return;
        }
    }
    crate::sprites_images::update_unit_sprite(g, u);
    let sp = g.get(thingy::sprite, u);
    g.skip.sprite[u as usize] = if sp != NIL && !s_hidden(g, sp) { sprite_key(g, u, sp) } else { NO_KEY };
}
