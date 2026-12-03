//! LCG (bwgame.h:13197). One 32-bit state per game; `source` is the call-site id (OpenBW's `random_counts` index,
//! e.g. 50 movement/collision, 12 weapon cooldown jitter, 37 repulse, 27 creep recede). Every call site keeps its
//! original order, including the ones that only drive sounds (docs/gpu_engine_design.md section 3).
use crate::game::*;
use crate::layout::*;
use crate::mem::*;

/// bwgame.h:13197-13202. Returns bits 16..30 of the new state.
#[inline]
pub fn lcg_rand<M: Mem>(g: &mut GameState<'_, M>, source: i32) -> i32 {
    // per-source counters exist only under `trace` (they find the first diverging subsystem)
    #[cfg(feature = "trace")]
    {
        let i = (source as u32) & 0xff;
        let c = g.get_at(game::random_counts, 0u32, i);
        g.set_at(game::random_counts, 0u32, i, c.wrapping_add(1));
    }
    #[cfg(not(feature = "trace"))]
    let _ = source;
    let t = g.get0(game::total_random_counts);
    g.set0(game::total_random_counts, t.wrapping_add(1));
    let s = g.get0(game::lcg_rand_state).wrapping_mul(22695477).wrapping_add(1);
    g.set0(game::lcg_rand_state, s);
    ((s >> 16) & 0x7fff) as i32
}

/// bwgame.h:13203-13205: `from + ((rand * (to - from + 1)) >> 15)`.
#[inline]
pub fn lcg_rand_ranged<M: Mem>(g: &mut GameState<'_, M>, source: i32, from: i32, to: i32) -> i32 {
    from.wrapping_add(lcg_rand(g, source).wrapping_mul(to - from + 1) >> 15)
}
