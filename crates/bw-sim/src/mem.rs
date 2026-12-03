//! Word memory, typed fields, and the two storage back-ends.
//!
//! The whole mutable state of one game is `GAME_WORDS` u32 words. A table (units, sprites, ...) is
//! `CAP` records of `STRIDE` words at word `BASE`; a field is a word offset inside the record.
//! Everything above this file addresses state as `(Fld, slot[, index])`, so the same sim code runs on
//!  * `CpuMem`  : word `w` is `buf[w]` (parity tests, lldb), and
//!  * `Aosoa`   : word `w` of lane `l` of tile `t` is `buf[(t*GAME_WORDS + w)*32 + l]`
//!    (docs/gpu_engine_design.md section 2: one 128 B line per simdgroup access).
//! Every public method is memory-safe for every address and nothing here is `unsafe`: `CpuMem` takes addresses modulo
//! its power-of-two capacity, `Aosoa` panics outside its buffer.

use crate::game::GameState;
use crate::types::*;
use core::marker::PhantomData;

/// A value that lives in a u32 word (scalars) or in a packed lane of a word (arrays).
pub trait Word: Copy {
    /// Bits per element when packed in an array (32 for scalars of any type).
    const BITS: u32;
    fn from_w(w: u32) -> Self;
    fn to_w(self) -> u32;
}
macro_rules! word_int {
    ($t:ty, $bits:expr) => {
        impl Word for $t {
            const BITS: u32 = $bits;
            #[inline(always)]
            fn from_w(w: u32) -> Self {
                w as $t
            }
            #[inline(always)]
            fn to_w(self) -> u32 {
                self as u32
            }
        }
    };
}
word_int!(u8, 8);
word_int!(i8, 8);
word_int!(u16, 16);
word_int!(i16, 16);
word_int!(u32, 32);
word_int!(i32, 32);
impl Word for bool {
    const BITS: u32 = 8;
    #[inline(always)]
    fn from_w(w: u32) -> Self {
        w & 0xff != 0
    }
    #[inline(always)]
    fn to_w(self) -> u32 {
        self as u32
    }
}

/// Words occupied by an array of `len` elements (`len == 0` marks a scalar: one word).
pub const fn arr_words<T: Word>(len: u32) -> u32 {
    if len == 0 {
        1
    } else {
        (len * T::BITS + 31) / 32
    }
}

/// A typed field of a table record. All members are compile-time constants.
/// `len == 0`: scalar (whole word). `len > 0`: array of `len` elements packed `32/T::BITS` per word.
#[derive(Clone, Copy)]
pub struct Fld<T> {
    pub base: u32,
    pub stride: u32,
    pub off: u32,
    pub len: u32,
    /// First word after this field inside the record (chains the next field of the `table!` macro).
    pub end: u32,
    _t: PhantomData<T>,
}
impl<T: Word> Fld<T> {
    pub const fn new(base: u32, stride: u32, off: u32, len: u32) -> Self {
        Fld { base, stride, off, len, end: off + arr_words::<T>(len), _t: PhantomData }
    }
    /// Chain anchor: `end == 0`.
    pub const fn start(base: u32) -> Self {
        Fld { base, stride: 0, off: 0, len: 0, end: 0, _t: PhantomData }
    }
    /// Reinterpret `len` elements of `U` starting at word `word` of this field (union members).
    pub const fn alias<U: Word>(self, word: u32, len: u32) -> Fld<U> {
        Fld::new(self.base, self.stride, self.off + word, len)
    }
}

/// Which recursion breaker ran out of levels (`ErrorFlag::Depth` arg).
#[derive(Clone, Copy)]
#[repr(u32)]
pub enum Rec {
    IscriptExecute = 1,
    DestroyUnit = 2,
    SetUnitOrder2 = 3,
    SetUnitOwner = 4,
}
/// Recursion levels a GPU lane can nest through the breakers below (rust-gpu forbids recursion, so each level is a
/// separate monomorphized copy of the call tree). OpenBW nests deeper only if a game raises `ErrorFlag::Depth`.
pub const REC_LEVELS: u32 = 4;

/// Word-addressed storage of one game.
///
/// The `rec_*` methods are the call edges that close OpenBW's call-graph cycles (iscript -> image creation -> iscript,
/// kill -> effects -> kill, order change -> next order -> order change, owner change -> ...): every call of these four
/// functions from sim code goes through them. The provided bodies call straight through (the CPU recurses natively);
/// `Aosoa` and the `DownN` wrappers call one level down instead, and `Down4` stops with `ErrorFlag::Depth`.
pub trait Mem: Sized {
    #[cfg(feature = "env_stats")]
    fn record_completion(&mut self, _owner: u32, _ty: u16) {}

    #[cfg(feature = "env_stats")]
    fn record_combat(&mut self, _source: u32, _victim: u32, _damage: u32, _kill_value: Option<u32>) {}

    /// Changes whenever the words may have been replaced behind the engine's back (`CpuMem::words_mut`). Memories
    /// without wholesale replacement keep 0.
    #[inline(always)]
    fn generation(&self) -> u64 {
        0
    }
    fn rd(&self, w: u32) -> u32;
    fn wr(&mut self, w: u32, v: u32);
    /// Word `rec + off`: `rec` is a record's first word (computed from the slot), `off` a compile-time field offset.
    /// Same word as `rd(rec + off)`; split so `CpuMem` can fold `off` into the load's addressing mode (one `ldr`
    /// per field instead of `mov`/`add`/`ldr` on a u32-wrapped index).
    #[inline(always)]
    fn rd2(&self, rec: u32, off: u32) -> u32 {
        self.rd(rec.wrapping_add(off))
    }
    #[inline(always)]
    fn wr2(&mut self, rec: u32, off: u32, v: u32) {
        self.wr(rec.wrapping_add(off), v)
    }
    /// Element `i` of a packed array of `bits`-bit lanes (8 or 16) starting at word `rec + off`, zero-extended.
    #[inline(always)]
    fn rd_sub(&self, rec: u32, off: u32, i: u32, bits: u32) -> u32 {
        let per = 32 / bits;
        (self.rd2(rec, off.wrapping_add(i / per)) >> ((i % per) * bits)) & ((1u32 << bits) - 1)
    }
    /// Store the low `bits` of `v` into element `i` (read-modify-write of its word).
    #[inline(always)]
    fn wr_sub(&mut self, rec: u32, off: u32, i: u32, bits: u32, v: u32) {
        let per = 32 / bits;
        let o = off.wrapping_add(i / per);
        let sh = (i % per) * bits;
        let m = ((1u32 << bits) - 1) << sh;
        let old = self.rd2(rec, o);
        self.wr2(rec, o, (old & !m) | ((v << sh) & m));
    }

    fn rec_iscript_execute(g: &mut GameState<'_, Self>, image: ImageId, state: &mut IscriptState, noop: bool, distance_moved: &mut Fp8, allow_main_image_destruction: bool) -> bool {
        crate::iscript::iscript_execute(g, image, state, noop, distance_moved, allow_main_image_destruction)
    }
    fn rec_destroy_unit(g: &mut GameState<'_, Self>, u: UnitId) {
        crate::unit_lifecycle::destroy_unit(g, u)
    }
    fn rec_set_unit_order_2(g: &mut GameState<'_, Self>, u: UnitId, order_type: OrderTypeId, target: OrderTarget) {
        crate::orders_combat::set_unit_order_2(g, u, order_type, target)
    }
    fn rec_set_unit_owner(g: &mut GameState<'_, Self>, u: UnitId, owner: i32, increment_score: bool) {
        crate::unit_lifecycle::set_unit_owner(g, u, owner, increment_score)
    }
}

/// Run `$body` on a view of `$g` one recursion level down: same words, memory `$W(&mut $g.mem)`. Scratch (and the
/// skip cache) are handed to the view and taken back. A macro, not a closure: closures over the wrapper's borrow
/// do not type-check for every lifetime.
macro_rules! down_call {
    ($g:ident, $W:ident, $g2:ident => $body:expr) => {{
        let mut $g2 = GameState {
            mem: $W(&mut $g.mem),
            t: $g.t,
            sc: $g.sc,
            #[cfg(feature = "skip")]
            skip: core::mem::replace(&mut $g.skip, crate::skip::SkipCache::new()),
        };
        let r = $body;
        $g.sc = $g2.sc;
        #[cfg(feature = "skip")]
        {
            $g.skip = $g2.skip;
        }
        r
    }};
}

/// Overrides of the four `rec_*` methods that call one level down through wrapper `$W`.
macro_rules! rec_down {
    ($W:ident) => {
        fn rec_iscript_execute(g: &mut GameState<'_, Self>, image: ImageId, state: &mut IscriptState, noop: bool, distance_moved: &mut Fp8, allow_main_image_destruction: bool) -> bool {
            down_call!(g, $W, g2 => crate::iscript::iscript_execute(&mut g2, image, state, noop, distance_moved, allow_main_image_destruction))
        }
        fn rec_destroy_unit(g: &mut GameState<'_, Self>, u: UnitId) {
            down_call!(g, $W, g2 => crate::unit_lifecycle::destroy_unit(&mut g2, u))
        }
        fn rec_set_unit_order_2(g: &mut GameState<'_, Self>, u: UnitId, order_type: OrderTypeId, target: OrderTarget) {
            down_call!(g, $W, g2 => crate::orders_combat::set_unit_order_2(&mut g2, u, order_type, target))
        }
        fn rec_set_unit_owner(g: &mut GameState<'_, Self>, u: UnitId, owner: i32, increment_score: bool) {
            down_call!(g, $W, g2 => crate::unit_lifecycle::set_unit_owner(&mut g2, u, owner, increment_score))
        }
    };
}
/// `Down1..Down4`: `&mut` views of an inner memory, one recursion level each (distinct types, so the monomorphized
/// call tree is finite). `Down4` is the floor: its breakers raise `ErrorFlag::Depth` and return.
macro_rules! down_level {
    ($W:ident, $next:ident) => {
        pub struct $W<'a, M: Mem>(pub &'a mut M);
        impl<M: Mem> Mem for $W<'_, M> {
            #[cfg(feature = "env_stats")]
            fn record_completion(&mut self, owner: u32, ty: u16) {
                self.0.record_completion(owner, ty);
            }
            #[cfg(feature = "env_stats")]
            fn record_combat(&mut self, source: u32, victim: u32, damage: u32, kill_value: Option<u32>) {
                self.0.record_combat(source, victim, damage, kill_value);
            }
            #[inline(always)]
            fn generation(&self) -> u64 {
                self.0.generation()
            }
            #[inline(always)]
            fn rd(&self, w: u32) -> u32 {
                self.0.rd(w)
            }
            #[inline(always)]
            fn wr(&mut self, w: u32, v: u32) {
                self.0.wr(w, v)
            }
            #[inline(always)]
            fn rd2(&self, rec: u32, off: u32) -> u32 {
                self.0.rd2(rec, off)
            }
            #[inline(always)]
            fn wr2(&mut self, rec: u32, off: u32, v: u32) {
                self.0.wr2(rec, off, v)
            }
            #[inline(always)]
            fn rd_sub(&self, rec: u32, off: u32, i: u32, bits: u32) -> u32 {
                self.0.rd_sub(rec, off, i, bits)
            }
            #[inline(always)]
            fn wr_sub(&mut self, rec: u32, off: u32, i: u32, bits: u32, v: u32) {
                self.0.wr_sub(rec, off, i, bits, v)
            }
            rec_down!($next);
        }
    };
}
/// The floor of the chain: its breakers raise `ErrorFlag::Depth` and return.
macro_rules! down_floor {
    ($W:ident) => {
        pub struct $W<'a, M: Mem>(pub &'a mut M);
        impl<M: Mem> Mem for $W<'_, M> {
            #[inline(always)]
            fn generation(&self) -> u64 {
                self.0.generation()
            }
            #[inline(always)]
            fn rd(&self, w: u32) -> u32 {
                self.0.rd(w)
            }
            #[inline(always)]
            fn wr(&mut self, w: u32, v: u32) {
                self.0.wr(w, v)
            }
            #[inline(always)]
            fn rd2(&self, rec: u32, off: u32) -> u32 {
                self.0.rd2(rec, off)
            }
            #[inline(always)]
            fn wr2(&mut self, rec: u32, off: u32, v: u32) {
                self.0.wr2(rec, off, v)
            }
            #[inline(always)]
            fn rd_sub(&self, rec: u32, off: u32, i: u32, bits: u32) -> u32 {
                self.0.rd_sub(rec, off, i, bits)
            }
            #[inline(always)]
            fn wr_sub(&mut self, rec: u32, off: u32, i: u32, bits: u32, v: u32) {
                self.0.wr_sub(rec, off, i, bits, v)
            }
            fn rec_iscript_execute(g: &mut GameState<'_, Self>, _: ImageId, _: &mut IscriptState, _: bool, _: &mut Fp8, _: bool) -> bool {
                g.fail(ErrorFlag::Depth, Rec::IscriptExecute as u32);
                false
            }
            fn rec_destroy_unit(g: &mut GameState<'_, Self>, _: UnitId) {
                g.fail(ErrorFlag::Depth, Rec::DestroyUnit as u32);
            }
            fn rec_set_unit_order_2(g: &mut GameState<'_, Self>, _: UnitId, _: OrderTypeId, _: OrderTarget) {
                g.fail(ErrorFlag::Depth, Rec::SetUnitOrder2 as u32);
            }
            fn rec_set_unit_owner(g: &mut GameState<'_, Self>, _: UnitId, _: i32, _: bool) {
                g.fail(ErrorFlag::Depth, Rec::SetUnitOwner as u32);
            }
        }
    };
}
// Chain length is 4 levels by default; features `rec1`/`rec2`/`rec3` shorten it (compile-time scaling experiments:
// rust-gpu unrolls every level into its own copy of the call tree).
#[cfg(feature = "rec1")]
down_floor!(Down1);
#[cfg(all(feature = "rec2", not(feature = "rec1")))]
down_level!(Down1, Down2);
#[cfg(all(feature = "rec2", not(feature = "rec1")))]
down_floor!(Down2);
#[cfg(all(feature = "rec3", not(any(feature = "rec1", feature = "rec2"))))]
down_level!(Down1, Down2);
#[cfg(all(feature = "rec3", not(any(feature = "rec1", feature = "rec2"))))]
down_level!(Down2, Down3);
#[cfg(all(feature = "rec3", not(any(feature = "rec1", feature = "rec2"))))]
down_floor!(Down3);
#[cfg(not(any(feature = "rec1", feature = "rec2", feature = "rec3")))]
down_level!(Down1, Down2);
#[cfg(not(any(feature = "rec1", feature = "rec2", feature = "rec3")))]
down_level!(Down2, Down3);
#[cfg(not(any(feature = "rec1", feature = "rec2", feature = "rec3")))]
down_level!(Down3, Down4);
#[cfg(not(any(feature = "rec1", feature = "rec2", feature = "rec3")))]
down_floor!(Down4);

/// Words of one game, and the capacity of a `CpuMem`: the next power of two.
#[cfg(feature = "std")]
const WORDS: usize = crate::layout::GAME_WORDS as usize;
#[cfg(feature = "std")]
const CAP: usize = WORDS.next_power_of_two();
// byte addresses of the packed lanes are formed in u32 before masking
#[cfg(feature = "std")]
const _: () = assert!(CAP <= 1 << 30);

/// Plain CPU memory: one game, `buf[w]`.
///
/// **Addresses wrap modulo the capacity** (`CAP`, a power of two >= `GAME_WORDS`): word `w` is `buf[w % CAP]`, so
/// every `u32` address is valid, the words past `GAME_WORDS` are padding no table maps, and `rd2(rec, off)` is
/// `rd(rec.wrapping_add(off))` for every input. The buffer is a fixed array and the index is masked, so the compiler
/// proves each access in bounds: no check, no branch, no `unsafe`. (It costs an `and` per access over unchecked
/// pointer arithmetic, docs/exact_cpu_turbo_report.md. Record slots come from state words, so nothing weaker is sound.)
///
/// Reading words is free access (`words`); replacing them wholesale goes through `words_mut`, which gives the memory
/// a new `generation` so that a `GameState` holding caches about the old words drops them (skip.rs).
#[cfg(feature = "std")]
pub struct CpuMem {
    buf: std::boxed::Box<[u32; CAP]>,
    generation: u64,
    #[cfg(feature = "env_stats")]
    pub env_stats: EnvStats,
}

#[cfg(feature = "env_stats")]
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct EnvStats {
    pub completed_types: [[u32; 8]; 12],
    pub damage_dealt_fp8: [u32; 12],
    pub kill_value: [u32; 12],
    pub kills: [u32; 12],
}
#[cfg(feature = "std")]
fn next_generation() -> u64 {
    // process-wide, so that swapping one `CpuMem` for another is also seen as new words
    static NEXT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed)
}
#[cfg(feature = "std")]
impl CpuMem {
    pub fn new() -> Self {
        let b = std::vec![0u32; CAP].into_boxed_slice();
        CpuMem {
            buf: b.try_into().expect("CAP words"),
            generation: next_generation(),
            #[cfg(feature = "env_stats")]
            env_stats: EnvStats::default(),
        }
    }
    /// The `GAME_WORDS` words of the game (snapshots).
    pub fn words(&self) -> &[u32] {
        &self.buf[..WORDS]
    }
    /// Mutable access to the game's words, for loading a snapshot.
    pub fn words_mut(&mut self) -> &mut [u32] {
        self.generation = next_generation();
        #[cfg(feature = "env_stats")]
        { self.env_stats = EnvStats::default(); }
        &mut self.buf[..WORDS]
    }
    /// Index of word `rec + off`.
    #[inline(always)]
    fn at(rec: u32, off: u32) -> usize {
        rec.wrapping_add(off) as usize & (CAP - 1)
    }
    /// Index of lane `i` (`per` lanes to a word) of the packed array at word `rec + off`: the lane the word-level
    /// `Mem::rd_sub` default addresses, word `(rec + off + i / per) % CAP` (`CAP * per` divides 2^32).
    #[cfg(all(target_endian = "little", not(feature = "profile")))]
    #[inline(always)]
    fn lane(rec: u32, off: u32, i: u32, per: u32) -> usize {
        rec.wrapping_add(off).wrapping_mul(per).wrapping_add(i) as usize & (CAP * per as usize - 1)
    }
}
#[cfg(feature = "std")]
impl Mem for CpuMem {
    #[cfg(feature = "env_stats")]
    fn record_completion(&mut self, owner: u32, ty: u16) {
        if let Some(bits) = self.env_stats.completed_types.get_mut(owner as usize) {
            if let Some(word) = bits.get_mut(ty as usize / 32) {
                *word |= 1 << (ty % 32);
            }
        }
    }

    #[cfg(feature = "env_stats")]
    fn record_combat(&mut self, source: u32, victim: u32, damage: u32, kill_value: Option<u32>) {
        let source = source as usize;
        if source >= 12 || victim >= 12 || source == victim as usize {
            return;
        }
        let stats = &mut self.env_stats;
        stats.damage_dealt_fp8[source] = stats.damage_dealt_fp8[source].saturating_add(damage);
        if let Some(value) = kill_value {
            stats.kill_value[source] = stats.kill_value[source].saturating_add(value);
            stats.kills[source] = stats.kills[source].saturating_add(1);
        }
    }

    #[cfg(feature = "gpu_path")]
    rec_down!(Down1);
    #[inline(always)]
    fn generation(&self) -> u64 {
        self.generation
    }
    #[inline(always)]
    fn rd(&self, w: u32) -> u32 {
        self.buf[Self::at(w, 0)]
    }
    #[inline(always)]
    fn wr(&mut self, w: u32, v: u32) {
        self.wr2(w, 0, v)
    }
    #[inline(always)]
    fn rd2(&self, rec: u32, off: u32) -> u32 {
        self.buf[Self::at(rec, off)]
    }
    #[inline(always)]
    fn wr2(&mut self, rec: u32, off: u32, v: u32) {
        let i = Self::at(rec, off);
        #[cfg(feature = "profile")]
        crate::prof::on_write(i as u32, self.buf[i], v);
        self.buf[i] = v
    }
    // Little-endian: lane `i` of a packed 8/16-bit array is simply byte/halfword `i` after the array's first word
    // (lane k of a word is bits k*bits.., i.e. the k-th byte/halfword in memory). One ldrb/ldrh/strb/strh instead of
    // shift/mask and a read-modify-write. (`profile` keeps the word-level RMW: its write hook wants whole words.)
    #[cfg(all(target_endian = "little", not(feature = "profile")))]
    #[inline(always)]
    fn rd_sub(&self, rec: u32, off: u32, i: u32, bits: u32) -> u32 {
        if bits == 8 {
            let b: &[u8; CAP * 4] = bytemuck::cast_ref(&*self.buf);
            b[Self::lane(rec, off, i, 4)] as u32
        } else {
            debug_assert!(bits == 16);
            let h: &[u16; CAP * 2] = bytemuck::cast_ref(&*self.buf);
            h[Self::lane(rec, off, i, 2)] as u32
        }
    }
    #[cfg(all(target_endian = "little", not(feature = "profile")))]
    #[inline(always)]
    fn wr_sub(&mut self, rec: u32, off: u32, i: u32, bits: u32, v: u32) {
        if bits == 8 {
            let b: &mut [u8; CAP * 4] = bytemuck::cast_mut(&mut *self.buf);
            b[Self::lane(rec, off, i, 4)] = v as u8
        } else {
            debug_assert!(bits == 16);
            let h: &mut [u16; CAP * 2] = bytemuck::cast_mut(&mut *self.buf);
            h[Self::lane(rec, off, i, 2)] = v as u16
        }
    }
}

/// One lane of an AoSoA-32 buffer. `base = tile * GAME_WORDS * 32 + lane`.
pub struct Aosoa<'a> {
    pub buf: &'a mut [u32],
    pub base: usize,
}
impl<'a> Aosoa<'a> {
    pub fn lane(buf: &'a mut [u32], game: usize) -> Self {
        let (tile, lane) = (game / 32, game % 32);
        Aosoa { buf, base: tile * crate::layout::GAME_WORDS as usize * 32 + lane }
    }
}
impl Mem for Aosoa<'_> {
    // rust-gpu: no recursion, so the breakers go one level down (see `Mem`)
    rec_down!(Down1);
    #[inline(always)]
    fn rd(&self, w: u32) -> u32 {
        self.buf[self.base.wrapping_add((w as usize).wrapping_mul(32))]
    }
    #[inline(always)]
    fn wr(&mut self, w: u32, v: u32) {
        let i = self.base.wrapping_add((w as usize).wrapping_mul(32));
        self.buf[i] = v
    }
}

/// Pack two i16 into one u32 (short paths store `xy` this way).
#[inline(always)]
pub const fn pack_xy(x: i32, y: i32) -> u32 {
    (x as u16 as u32) | ((y as u16 as u32) << 16)
}
#[inline(always)]
pub const fn unpack_xy(w: u32) -> (i32, i32) {
    (w as u16 as i16 as i32, (w >> 16) as u16 as i16 as i32)
}

/// Sum of all field sizes (record stride in words); used by `table!`.
pub const fn sum_words(w: &[u32]) -> u32 {
    prefix_words(w, w.len())
}
/// Offset in words of field number `i` = sum of the sizes before it; used by `table!`.
pub const fn prefix_words(w: &[u32], i: usize) -> u32 {
    let mut s = 0;
    let mut k = 0;
    while k < i {
        s += w[k];
        k += 1;
    }
    s
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    /// Bug caught: `CpuMem` used `get_unchecked` / raw pointer adds behind these safe methods (release UB).
    #[test]
    fn adversarial_addresses_stay_inside_the_memory() {
        let mut m = CpuMem::new();
        let cap = CAP as u32;
        m.wr(0, 0x1111_2222);
        m.wr(7, 0x3333_4444);
        assert_eq!(m.rd2(u32::MAX, 1), 0x1111_2222);
        assert_eq!(m.rd2(8, u32::MAX), 0x3333_4444);
        assert_eq!(m.rd(cap + 7), 0x3333_4444);
        assert_eq!(m.rd_sub(u32::MAX, 1, 1, 16), 0x1111);
        assert_eq!(m.rd_sub(u32::MAX, 0, 4, 8), 0x22);
        assert_eq!(m.rd_sub(0, 0, cap * 4 + 3, 8), 0x11);
        // every method, every extreme: no panic, and the word named is `rec + off + lane` modulo the capacity
        let ext = [0, 1, cap - 1, cap, crate::layout::GAME_WORDS, i32::MAX as u32, u32::MAX - 1, u32::MAX];
        for rec in ext {
            for off in ext {
                let w = rec.wrapping_add(off) % cap;
                m.wr2(rec, off, 0xa5a5_0000 ^ w);
                assert_eq!(m.rd(w), 0xa5a5_0000 ^ w);
                assert_eq!(m.rd2(rec, off), m.rd(rec.wrapping_add(off)));
                for i in ext {
                    for (bits, per) in [(8, 4), (16, 2)] {
                        let lw = rec.wrapping_add(off).wrapping_add(i / per) % cap;
                        m.wr_sub(rec, off, i, bits, 0x5a);
                        assert_eq!(m.rd_sub(rec, off, i, bits), 0x5a);
                        assert_eq!((m.rd(lw) >> ((i % per) * bits)) & ((1 << bits) - 1), 0x5a);
                    }
                }
            }
        }
        assert_eq!(m.words().len() as u32, crate::layout::GAME_WORDS);
        let mut buf = [0u32; 64];
        let a = Aosoa::lane(&mut buf, 1);
        assert!(catch_unwind(AssertUnwindSafe(|| a.rd(u32::MAX))).is_err());
        assert!(catch_unwind(AssertUnwindSafe(|| a.rd(2))).is_err());
    }
}
