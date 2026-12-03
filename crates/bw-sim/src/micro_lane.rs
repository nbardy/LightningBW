//! One micro-scenario game on one lane: the frame loop of `bwctl/src/micro.rs::play` after its setup, with the golden
//! hash of the last frame. The setup (map load, unit creation, select + attack-move, lcg seed) is a CPU snapshot.
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::oracle::record_hash;

/// bwctl `MAX_FRAMES`
pub const MICRO_MAX_FRAMES: u32 = 2000;

pub struct MicroResult {
    pub hash: u64,
    /// frames stepped (bwctl `Run::frames`)
    pub frames: u32,
    /// first sim error code (0 = none)
    pub error: u32,
}

/// Step until a side has no non-building units, the sim fails, or `max_frames`; return the record hash of the last frame.
pub fn run_micro<M: Mem>(g: &mut GameState<'_, M>, s0: i32, s1: i32, max_frames: u32) -> MicroResult {
    let mut f = 0u32;
    while f < max_frames {
        crate::frame::next_frame(g);
        f += 1;
        if g.failed() {
            break;
        }
        if g.get(player::non_building_counts, s0 as u32) == 0 || g.get(player::non_building_counts, s1 as u32) == 0 {
            break;
        }
    }
    let hash = record_hash(g, s0, s1);
    MicroResult { hash, frames: f, error: g.get(game::error, 0u32) }
}
