//! `GameState`: one game's words + the shared static tables, with the minimal typed accessor API.
//! API (everything else is built from these): `get`, `set`, `get_at`, `set_at`, the `List` operations,
//! and `fail`. No method panics in release builds.

use crate::layout::*;
use crate::mem::*;
use crate::tables::Tables;
use crate::types::*;

/// Per-instance scratch that OpenBW keeps in `state_functions` (not part of the hashed state; registers on GPU).
#[derive(Clone, Copy, Debug)]
pub struct Scratch {
    pub iscript_flingy: u16,
    pub iscript_unit: u16,
    pub iscript_bullet: u16,
    /// `update_tiles` of the current frame (bwgame.h:13091)
    pub update_tiles: bool,
    pub unit_finder_search_index: u32,
}
impl Default for Scratch {
    fn default() -> Self {
        Scratch { iscript_flingy: NIL, iscript_unit: NIL, iscript_bullet: NIL, update_tiles: false, unit_finder_search_index: 0 }
    }
}

pub struct GameState<'t, M: Mem> {
    pub mem: M,
    pub t: &'t Tables<'t>,
    pub sc: Scratch,
    /// `skip` feature: caches of provably idle work, outside the hashed state (skip.rs).
    #[cfg(feature = "skip")]
    pub skip: crate::skip::SkipCache,
}

/// An intrusive list head: `f` is a `[u16; 2]` field {front, back} of record `slot`.
/// Nodes carry a `[u16; 2]` link {prev, next}; `NIL` ends the list (C++ sentinel).
/// `remove` leaves the node's link untouched (stale), as `intrusive_list::erase` does: range-for loops
/// that read `next` after the body depend on it.
#[derive(Clone, Copy)]
pub struct List {
    pub f: Fld<u16>,
    pub slot: u32,
}
pub const fn list(f: Fld<u16>, slot: u32) -> List {
    List { f, slot }
}

#[cfg(feature = "std")]
impl<'t> GameState<'t, CpuMem> {
    /// Replace the game with `snap` and reseed it (bench.cpp `Slot::reset`). A reused `GameState` then replays
    /// exactly like a fresh one: `words_mut` renews the memory generation, so the skip caches revalidate.
    pub fn restore(&mut self, snap: &[u32], seed: u32) {
        self.mem.words_mut().copy_from_slice(snap);
        self.sc = Scratch::default();
        self.set0(game::lcg_rand_state, seed);
    }
}

impl<'t, M: Mem> GameState<'t, M> {
    pub fn new(mem: M, t: &'t Tables<'t>) -> Self {
        GameState { mem, t, sc: Scratch::default(), #[cfg(feature = "skip")] skip: crate::skip::SkipCache::new() }
    }

    /// First word of record `slot` of field `f`'s table (wrapping: tables with `first > 0` have a base below zero).
    #[inline(always)]
    fn rec<T>(f: Fld<T>, slot: u32) -> u32 {
        f.base.wrapping_add(slot.wrapping_mul(f.stride))
    }
    /// Singleton-table (`layout::game`) scalar.
    #[inline(always)]
    pub fn get0<T: Word>(&self, f: Fld<T>) -> T {
        self.get(f, 0u32)
    }
    #[inline(always)]
    pub fn set0<T: Word>(&mut self, f: Fld<T>, v: T) {
        self.set(f, 0u32, v)
    }
    #[inline(always)]
    pub fn get<T: Word>(&self, f: Fld<T>, slot: impl Into<u32>) -> T {
        T::from_w(self.mem.rd2(Self::rec(f, slot.into()), f.off))
    }
    #[inline(always)]
    pub fn set<T: Word>(&mut self, f: Fld<T>, slot: impl Into<u32>, v: T) {
        let slot = slot.into();
        #[cfg(feature = "skip")]
        self.skip.unit_written(f.base, slot);
        self.mem.wr2(Self::rec(f, slot), f.off, v.to_w())
    }
    /// Element `i` of an array field (packed `32 / T::BITS` per word).
    #[inline(always)]
    pub fn get_at<T: Word>(&self, f: Fld<T>, slot: impl Into<u32>, i: u32) -> T {
        let r = Self::rec(f, slot.into());
        if T::BITS == 32 {
            T::from_w(self.mem.rd2(r, f.off.wrapping_add(i)))
        } else {
            T::from_w(self.mem.rd_sub(r, f.off, i, T::BITS))
        }
    }
    #[inline(always)]
    pub fn set_at<T: Word>(&mut self, f: Fld<T>, slot: impl Into<u32>, i: u32, v: T) {
        let slot = slot.into();
        #[cfg(feature = "skip")]
        {
            self.skip.unit_written(f.base, slot);
            crate::skip::tile_written(self, f.base, f.off, i, v.to_w());
        }
        let r = Self::rec(f, slot);
        if T::BITS == 32 {
            self.mem.wr2(r, f.off.wrapping_add(i), v.to_w())
        } else {
            self.mem.wr_sub(r, f.off, i, T::BITS, v.to_w())
        }
    }
    /// `[i32; 2]` field as `Xy` (positions, targets; fp8 fields give raw fp8).
    #[inline(always)]
    pub fn get_xy(&self, f: Fld<i32>, slot: impl Into<u32> + Copy) -> Xy {
        Xy { x: self.get_at(f, slot, 0), y: self.get_at(f, slot, 1) }
    }
    #[inline(always)]
    pub fn set_xy(&mut self, f: Fld<i32>, slot: impl Into<u32> + Copy, v: Xy) {
        self.set_at(f, slot, 0, v.x);
        self.set_at(f, slot, 1, v.y);
    }
    /// `[i32; 4]` field as `Rect` (left, top, right, bottom).
    #[inline(always)]
    pub fn get_rect(&self, f: Fld<i32>, slot: impl Into<u32> + Copy) -> Rect {
        Rect {
            from: Xy { x: self.get_at(f, slot, 0), y: self.get_at(f, slot, 1) },
            to: Xy { x: self.get_at(f, slot, 2), y: self.get_at(f, slot, 3) },
        }
    }
    #[inline(always)]
    pub fn set_rect(&mut self, f: Fld<i32>, slot: impl Into<u32> + Copy, v: Rect) {
        self.set_at(f, slot, 0, v.from.x);
        self.set_at(f, slot, 1, v.from.y);
        self.set_at(f, slot, 2, v.to.x);
        self.set_at(f, slot, 3, v.to.y);
    }
    /// Fill the first `n` elements of a packed array field with `v` (word-wise, then the tail).
    pub fn fill<T: Word>(&mut self, f: Fld<T>, slot: impl Into<u32> + Copy, n: u32, v: T) {
        let per = 32 / T::BITS;
        let mut word = 0u32;
        let mut k = 0;
        while k < per {
            word |= (v.to_w() & if T::BITS == 32 { u32::MAX } else { (1u32 << T::BITS) - 1 }) << (k * T::BITS);
            k += 1;
        }
        #[cfg(feature = "skip")]
        self.skip.filled(f.base, f.off, slot.into());
        let full = n / per;
        let base = Self::rec(f, slot.into());
        let mut i = 0;
        while i < full {
            self.mem.wr2(base, f.off + i, word);
            i += 1;
        }
        let mut j = full * per;
        while j < n {
            self.set_at(f, slot, j, v);
            j += 1;
        }
    }

    /// Record the first error (C++ `error(...)` throws; a lane cannot, so it flags and the batcher truncates).
    #[cold]
    pub fn fail(&mut self, e: ErrorFlag, arg: u32) {
        if self.get(game::error, 0u32) == 0 {
            self.set(game::error, 0u32, e as u32);
            self.set(game::error_arg, 0u32, arg);
        }
    }
    #[inline(always)]
    pub fn failed(&self) -> bool {
        self.get(game::error, 0u32) != 0
    }

    // ------------------------------------------------------------------ intrusive lists
    #[inline(always)]
    pub fn list_front(&self, l: List) -> u16 {
        self.get_at(l.f, l.slot, 0)
    }
    #[inline(always)]
    pub fn list_back(&self, l: List) -> u16 {
        self.get_at(l.f, l.slot, 1)
    }
    #[inline(always)]
    pub fn list_empty(&self, l: List) -> bool {
        self.list_front(l) == NIL
    }
    /// `link` is the node table's `[u16; 2]` link field {prev, next}.
    #[inline(always)]
    pub fn link_prev(&self, link: Fld<u16>, n: u16) -> u16 {
        self.get_at(link, n, 0)
    }
    #[inline(always)]
    pub fn link_next(&self, link: Fld<u16>, n: u16) -> u16 {
        self.get_at(link, n, 1)
    }
    /// `intrusive_list::insert(pos, v)`: v goes before `pos`; `pos == NIL` appends (game_types / intrusive_list.h).
    pub fn list_insert_before(&mut self, l: List, link: Fld<u16>, pos: u16, v: u16) {
        let after = if pos == NIL { self.list_back(l) } else { self.link_prev(link, pos) };
        if pos == NIL {
            self.set_at(l.f, l.slot, 1, v);
        } else {
            self.set_at(link, pos, 0, v);
        }
        if after == NIL {
            self.set_at(l.f, l.slot, 0, v);
        } else {
            self.set_at(link, after, 1, v);
        }
        self.set_at(link, v, 0, after);
        self.set_at(link, v, 1, pos);
    }
    pub fn list_push_front(&mut self, l: List, link: Fld<u16>, v: u16) {
        let f = self.list_front(l);
        self.list_insert_before(l, link, f, v)
    }
    pub fn list_push_back(&mut self, l: List, link: Fld<u16>, v: u16) {
        self.list_insert_before(l, link, NIL, v)
    }
    /// `bw_insert_list` (game_types.h:41): empty -> push_front, else insert at position 1.
    pub fn list_insert_second(&mut self, l: List, link: Fld<u16>, v: u16) {
        let f = self.list_front(l);
        if f == NIL {
            self.list_insert_before(l, link, NIL, v)
        } else {
            let second = self.link_next(link, f);
            self.list_insert_before(l, link, second, v)
        }
    }
    /// `intrusive_list::remove`; the removed node's own link is left stale on purpose.
    pub fn list_remove(&mut self, l: List, link: Fld<u16>, v: u16) {
        let p = self.link_prev(link, v);
        let n = self.link_next(link, v);
        if p == NIL {
            self.set_at(l.f, l.slot, 0, n);
        } else {
            self.set_at(link, p, 1, n);
        }
        if n == NIL {
            self.set_at(l.f, l.slot, 1, p);
        } else {
            self.set_at(link, n, 0, p);
        }
    }
    pub fn list_pop_front(&mut self, l: List, link: Fld<u16>) -> u16 {
        let f = self.list_front(l);
        if f != NIL {
            self.list_remove(l, link, f);
        }
        f
    }
}

/// `todo_port!()`: the body of every stub. CPU builds panic with the stub's location; the GPU build traps (spins).
#[macro_export]
macro_rules! todo_port {
    () => {
        $crate::game::todo_trap(file!(), line!())
    };
}
#[cold]
#[inline(never)]
pub fn todo_trap(file: &'static str, line: u32) -> ! {
    #[cfg(not(feature = "gpu"))]
    panic!("todo_port: {}:{}", file, line);
    #[cfg(feature = "gpu")]
    loop {
        let _ = (file, line);
    }
}
