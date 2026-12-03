//! OpenBW identity rules the port keeps byte-for-byte so replays and traces line up.
//!
//! `object_container` (game_types.h:48) numbers container position `p` as `index = (p == 0) ? 0 : max_size - p`
//! with max_size 1700 for units. Unit ids in actions are `(index+1) | generation << 11` (bwgame.h:643).
//! Our slot is the container position `p`; these two functions convert.
use crate::layout::UNIT_CAP;
use crate::types::*;

pub const UNIT_INDEX_MAX: u32 = 1700;

/// OpenBW `unit_t::index` of slot `p`.
pub const fn unit_index(slot: u32) -> u32 {
    if slot == 0 {
        0
    } else {
        UNIT_INDEX_MAX - slot
    }
}
/// Slot of OpenBW unit index `index`, or `NIL` if it is beyond our cap (`get_unit` returns null then).
pub const fn unit_slot(index: u32) -> u16 {
    // check the range first: `UNIT_INDEX_MAX - index` would wrap for index > 1700
    if index > UNIT_INDEX_MAX {
        return NIL;
    }
    let p = if index == 0 { 0 } else { UNIT_INDEX_MAX - index };
    if p >= UNIT_CAP {
        NIL
    } else {
        p as u16
    }
}
/// `get_unit_id`: raw u16 id for slot `slot` with `generation` (bwgame.h:643).
pub const fn unit_id(slot: u32, generation: u32) -> UnitIdRaw {
    ((unit_index(slot) + 1) | ((generation % 32) << 11)) as u16
}
