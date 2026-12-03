//! Spike sim: compiled for CPU (std host) and for SPIR-V (rust-gpu). Storage uses only 32-bit scalars.
//! Idiomatic kernel here (loop-carried locals, early returns, zero-trip `while`); `bufstate` is the naga-workaround copy.
#![no_std]
pub mod bufstate;
pub mod local;
pub mod aosoa;

pub const MAXU: usize = 384;
pub const NIL: u32 = 0xffff;
pub const BUDGET: u32 = 48; // max opcodes per unit per frame (bounds data-dependent loops)

#[derive(Copy, Clone, Default)]
#[repr(C)]
pub struct Unit {
    pub x: i32, pub y: i32, pub vx: i32, pub vy: i32,
    pub hp: i32, pub pc: u32, pub wait: u32, pub next: u32,
    pub prev: u32, pub ret: u32, pub va: i32, pub vb: i32,
    pub alive: u32, pub _p0: u32, pub _p1: u32,
    /// Scratch word: only the `bufstate` kernel uses it (op counter in memory).
    pub scratch: u32,
}

#[derive(Copy, Clone, Default)]
#[repr(C)]
pub struct Game {
    pub rand: u32, pub head: u32, pub free: u32, pub hash: u32,
    pub frame: u32, pub live: u32, pub t_script: u32, pub n_hash: u32,
    pub t_first: u32, pub n_fold: u32,
    /// Scratch words: only the `bufstate` kernel uses them (loop state kept in memory).
    pub cur: u32, pub cur2: u32, pub left: u32, pub _p0: u32, pub _p1: u32, pub _p2: u32,
}

pub mod op {
    pub const NOP: u32 = 0; pub const WAIT: u32 = 1; pub const GOTO: u32 = 2; pub const SET: u32 = 3;
    pub const ADD: u32 = 4; pub const MOVE: u32 = 5; pub const RANDGOTO: u32 = 6; pub const MULSH: u32 = 7;
    pub const DIV: u32 = 8; pub const REM: u32 = 9; pub const RNDVEL: u32 = 10; pub const DMG: u32 = 11;
    pub const JHP: u32 = 12; pub const KILL: u32 = 13; pub const SPAWN: u32 = 14; pub const JNZ: u32 = 15;
    pub const DEC: u32 = 16; pub const BOUNCE: u32 = 17; pub const ABS: u32 = 18; pub const SAR: u32 = 19;
    pub const CALL: u32 = 20; pub const RET: u32 = 21; pub const HASH: u32 = 22; pub const CMPLT: u32 = 23;
    pub const COPY: u32 = 24; pub const HPSUB: u32 = 25;
}

#[inline(always)]
pub fn rnd(g: &mut Game) -> u32 {
    g.rand = g.rand.wrapping_mul(22695477).wrapping_add(1);
    let r = (g.rand >> 16) & 0x7fff;
    r
}

#[inline(always)]
fn byte(code: &[u32], i: u32) -> u32 { (code[(i >> 2) as usize] >> ((i & 3) * 8)) & 0xff }
#[inline(always)]
fn u16at(code: &[u32], i: u32) -> u32 { byte(code, i) | (byte(code, i + 1) << 8) }
#[inline(always)]
fn i16at(code: &[u32], i: u32) -> i32 { ((u16at(code, i) << 16) as i32) >> 16 }

#[inline(always)]
fn getv(u: &Unit, v: u32) -> i32 { match v { 0 => u.va, _ => u.vb } }
#[inline(always)]
fn setv(u: &mut Unit, v: u32, val: i32) { match v { 0 => u.va = val, _ => u.vb = val } }


fn unlink_kill(g: &mut Game, us: &mut [Unit], b: usize, i: u32) {
    let (p, n) = (us[b + i as usize].prev, us[b + i as usize].next);
    if p == NIL { g.head = n } else { us[b + p as usize].next = n }
    if n != NIL { us[b + n as usize].prev = p }
    let u = &mut us[b + i as usize];
    u.alive = 0; u.next = g.free; u.prev = NIL;
    g.free = i; g.live -= 1;
}

fn spawn(g: &mut Game, us: &mut [Unit], b: usize, parent: u32, pc: u32) {
    let f = g.free;
    if f == NIL { return; } // early return
    g.free = us[b + f as usize].next;
    let (px, py) = (us[b + parent as usize].x, us[b + parent as usize].y);
    let vx = rnd(g) as i32 - 16384; let vy = rnd(g) as i32 - 16384;
    let old = g.head;
    us[b + f as usize] = Unit { x: px, y: py, vx: vx >> 8, vy: vy >> 8, hp: 100, pc, wait: 0, next: old, prev: NIL, ret: 0, va: 0, vb: 0, alive: 1, _p0: 0, _p1: 0, scratch: 0 };
    if old != NIL { us[b + old as usize].prev = f }
    g.head = f; g.live += 1;
}

fn run_unit(g: &mut Game, us: &mut [Unit], b: usize, i: u32, code: &[u32]) {
    let ui = b + i as usize;
    if us[ui].wait > 0 { us[ui].wait -= 1; return; }
    run_script(g, us, b, i, code);
}

/// Run one unit's script until it yields (WAIT/KILL) or exhausts BUDGET. `pc` and `n` are loop-carried locals;
/// WAIT/KILL leave by `return` from inside the loop.
fn run_script(g: &mut Game, us: &mut [Unit], b: usize, i: u32, code: &[u32]) {
    let ui = b + i as usize;
    let mut pc = us[ui].pc;
    let mut n = 0u32;
    while n < BUDGET {
        n += 1;
        let o = byte(code, pc);
        match o {
            op::NOP => { pc += 1 }
            op::WAIT => { us[ui].wait = byte(code, pc + 1); us[ui].pc = pc + 2; return; }
            op::GOTO => { pc = u16at(code, pc + 1) }
            op::SET => { let v = byte(code, pc + 1); setv(&mut us[ui], v, i16at(code, pc + 2)); pc += 4 }
            op::ADD => { let v = byte(code, pc + 1); let c = getv(&us[ui], v); setv(&mut us[ui], v, c.wrapping_add(i16at(code, pc + 2))); pc += 4 }
            op::MOVE => { let u = &mut us[ui]; u.x = u.x.wrapping_add(u.vx); u.y = u.y.wrapping_add(u.vy); pc += 1 }
            op::RANDGOTO => {
                if rnd(g) % 100 < byte(code, pc + 1) { pc = u16at(code, pc + 2) } else { pc += 4 }
            }
            op::MULSH => {
                let v = byte(code, pc + 1); let c = getv(&us[ui], v);
                setv(&mut us[ui], v, c.wrapping_mul(i16at(code, pc + 2)) >> byte(code, pc + 4)); pc += 5
            }
            op::DIV => {
                let v = byte(code, pc + 1); let d = i16at(code, pc + 2); let c = getv(&us[ui], v);
                if d != 0 { setv(&mut us[ui], v, c.wrapping_div(d)) } pc += 4
            }
            op::REM => {
                let v = byte(code, pc + 1); let d = i16at(code, pc + 2); let c = getv(&us[ui], v);
                if d != 0 { setv(&mut us[ui], v, c.wrapping_rem(d)) } pc += 4
            }
            op::RNDVEL => {
                let m = byte(code, pc + 1);
                let a = (rnd(g) & m) as i32 - (m >> 1) as i32; let c = (rnd(g) & m) as i32 - (m >> 1) as i32;
                us[ui].vx = a; us[ui].vy = c; pc += 2
            }
            op::DMG => { us[ui].hp = us[ui].hp.wrapping_sub(i16at(code, pc + 1)); pc += 3 }
            op::JHP => { if us[ui].hp <= 0 { pc = u16at(code, pc + 1) } else { pc += 3 } }
            op::KILL => { unlink_kill(g, us, b, i); return; }
            op::SPAWN => { spawn(g, us, b, i, u16at(code, pc + 1)); pc += 3 }
            op::JNZ => { let v = byte(code, pc + 1); if getv(&us[ui], v) != 0 { pc = u16at(code, pc + 2) } else { pc += 4 } }
            op::DEC => { let v = byte(code, pc + 1); let c = getv(&us[ui], v); setv(&mut us[ui], v, c.wrapping_sub(1)); pc += 2 }
            op::BOUNCE => {
                let lim = i16at(code, pc + 1); let u = &mut us[ui];
                if u.x < 0 { u.x = -u.x; u.vx = -u.vx } else if u.x > lim { u.x = 2 * lim - u.x; u.vx = -u.vx }
                if u.y < 0 { u.y = -u.y; u.vy = -u.vy } else if u.y > lim { u.y = 2 * lim - u.y; u.vy = -u.vy }
                pc += 3
            }
            op::ABS => { let v = byte(code, pc + 1); let c = getv(&us[ui], v); setv(&mut us[ui], v, c.wrapping_abs()); pc += 2 }
            op::SAR => { let v = byte(code, pc + 1); let c = getv(&us[ui], v); setv(&mut us[ui], v, c >> byte(code, pc + 2)); pc += 3 }
            op::CALL => { us[ui].ret = pc + 3; pc = u16at(code, pc + 1) }
            op::RET => { pc = us[ui].ret }
            op::HASH => { let v = byte(code, pc + 1); g.hash = (g.hash ^ getv(&us[ui], v) as u32).wrapping_mul(16777619); if g.n_hash == 0 { g.t_first = g.hash } g.n_hash += 1; pc += 2 }
            op::CMPLT => {
                let v = byte(code, pc + 1);
                if getv(&us[ui], v) < i16at(code, pc + 2) { pc = u16at(code, pc + 4) } else { pc += 6 }
            }
            op::COPY => { let d = byte(code, pc + 1); let s = byte(code, pc + 2); let c = getv(&us[ui], s); setv(&mut us[ui], d, c); pc += 3 }
            op::HPSUB => { let v = byte(code, pc + 1); let c = getv(&us[ui], v); us[ui].hp = us[ui].hp.wrapping_sub(c & 3); pc += 2 }
            _ => { pc += 1 }
        }
    }
    us[ui].pc = pc;
}

/// One game frame: walk the active linked list (data-dependent length, zero-trip when empty), run scripts, fold state.
pub fn step_frame(g: &mut Game, us: &mut [Unit], b: usize, code: &[u32]) {
    let mut cur = g.head;
    while cur != NIL {
        let next = us[b + cur as usize].next; // read first: the script may KILL `cur`
        run_unit(g, us, b, cur, code);
        cur = next;
    }
    g.t_script = g.hash;
    g.hash ^= g.frame;
    let mut c = g.head;
    while c != NIL {
        let u = us[b + c as usize];
        c = u.next;
        g.n_fold += 1;
        g.hash = (g.hash ^ (u.x as u32) ^ ((u.y as u32) << 1) ^ (u.hp as u32).rotate_left(7)).wrapping_mul(16777619);
    }
    g.frame += 1;
}

/// Entry shared by CPU and GPU: `frames` frames of game `gid` (zero-trip when frames == 0).
pub fn run_game(games: &mut [Game], us: &mut [Unit], code: &[u32], gid: usize, frames: u32) {
    let mut f = 0;
    while f < frames {
        step_frame(&mut games[gid], us, gid * MAXU, code);
        f += 1;
    }
}
