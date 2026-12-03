//! AoSoA-32 variant of the idiomatic kernel: same logic as `lib.rs`, different addressing.
//! Unit word w of slot s of game (tile, lane): u[((tile*MAXU + s)*16 + w)*32 + lane]. Game word w: g[(tile*16 + w)*32 + lane].
use super::*;

#[derive(Copy, Clone)]
pub struct B { gb: usize, ub: usize } // gb = tile*16*32 + lane, ub = tile*MAXU*16*32 + lane

#[inline(always)] fn gw(g: &[u32], b: B, w: usize) -> u32 { g[b.gb + w * 32] }
#[inline(always)] fn gs(g: &mut [u32], b: B, w: usize, v: u32) { g[b.gb + w * 32] = v }
#[inline(always)] fn uw(u: &[u32], b: B, s: u32, w: usize) -> u32 { u[b.ub + (s as usize * 16 + w) * 32] }
#[inline(always)] fn us_(u: &mut [u32], b: B, s: u32, w: usize, v: u32) { u[b.ub + (s as usize * 16 + w) * 32] = v }
// unit words
const X: usize = 0; const Y: usize = 1; const VX: usize = 2; const VY: usize = 3; const HP: usize = 4; const PC: usize = 5;
const WAIT: usize = 6; const NEXT: usize = 7; const PREV: usize = 8; const RET: usize = 9; const VA: usize = 10; const VB: usize = 11; const ALIVE: usize = 12;
// game words
const RAND: usize = 0; const HEAD: usize = 1; const FREE: usize = 2; const HASH: usize = 3; const FRAME: usize = 4; const LIVE: usize = 5;
const T_SCRIPT: usize = 6; const N_HASH: usize = 7; const T_FIRST: usize = 8; const N_FOLD: usize = 9;

#[inline(always)]
fn rnd(g: &mut [u32], b: B) -> u32 {
    let r = gw(g, b, RAND).wrapping_mul(22695477).wrapping_add(1);
    gs(g, b, RAND, r);
    (r >> 16) & 0x7fff
}
#[inline(always)]
fn byte(code: &[u32], i: u32) -> u32 { (code[(i >> 2) as usize] >> ((i & 3) * 8)) & 0xff }
#[inline(always)]
fn u16at(code: &[u32], i: u32) -> u32 { byte(code, i) | (byte(code, i + 1) << 8) }
#[inline(always)]
fn i16at(code: &[u32], i: u32) -> i32 { ((u16at(code, i) << 16) as i32) >> 16 }
#[inline(always)]
fn getv(u: &[u32], b: B, s: u32, v: u32) -> i32 { (if v == 0 { uw(u, b, s, VA) } else { uw(u, b, s, VB) }) as i32 }
#[inline(always)]
fn setv(u: &mut [u32], b: B, s: u32, v: u32, val: i32) { us_(u, b, s, if v == 0 { VA } else { VB }, val as u32) }

fn unlink_kill(g: &mut [u32], u: &mut [u32], b: B, i: u32) {
    let (p, n) = (uw(u, b, i, PREV), uw(u, b, i, NEXT));
    if p == NIL { gs(g, b, HEAD, n) } else { us_(u, b, p, NEXT, n) }
    if n != NIL { us_(u, b, n, PREV, p) }
    us_(u, b, i, ALIVE, 0); us_(u, b, i, NEXT, gw(g, b, FREE)); us_(u, b, i, PREV, NIL);
    gs(g, b, FREE, i); gs(g, b, LIVE, gw(g, b, LIVE) - 1);
}

fn spawn(g: &mut [u32], u: &mut [u32], b: B, parent: u32, pc: u32) {
    let f = gw(g, b, FREE);
    if f == NIL { return; }
    gs(g, b, FREE, uw(u, b, f, NEXT));
    let (px, py) = (uw(u, b, parent, X), uw(u, b, parent, Y));
    let vx = rnd(g, b) as i32 - 16384; let vy = rnd(g, b) as i32 - 16384;
    let old = gw(g, b, HEAD);
    us_(u, b, f, X, px); us_(u, b, f, Y, py); us_(u, b, f, VX, (vx >> 8) as u32); us_(u, b, f, VY, (vy >> 8) as u32);
    us_(u, b, f, HP, 100); us_(u, b, f, PC, pc); us_(u, b, f, WAIT, 0); us_(u, b, f, NEXT, old); us_(u, b, f, PREV, NIL);
    us_(u, b, f, RET, 0); us_(u, b, f, VA, 0); us_(u, b, f, VB, 0); us_(u, b, f, ALIVE, 1);
    us_(u, b, f, 13, 0); us_(u, b, f, 14, 0); us_(u, b, f, 15, 0);
    if old != NIL { us_(u, b, old, PREV, f) }
    gs(g, b, HEAD, f); gs(g, b, LIVE, gw(g, b, LIVE) + 1);
}

fn run_unit(g: &mut [u32], u: &mut [u32], b: B, i: u32, code: &[u32]) {
    let w = uw(u, b, i, WAIT);
    if w > 0 { us_(u, b, i, WAIT, w - 1); return; }
    run_script(g, u, b, i, code);
}

fn run_script(g: &mut [u32], u: &mut [u32], b: B, i: u32, code: &[u32]) {
    let mut pc = uw(u, b, i, PC);
    let mut n = 0u32;
    while n < BUDGET {
        n += 1;
        let o = byte(code, pc);
        match o {
            op::NOP => { pc += 1 }
            op::WAIT => { us_(u, b, i, WAIT, byte(code, pc + 1)); us_(u, b, i, PC, pc + 2); return; }
            op::GOTO => { pc = u16at(code, pc + 1) }
            op::SET => { let v = byte(code, pc + 1); setv(u, b, i, v, i16at(code, pc + 2)); pc += 4 }
            op::ADD => { let v = byte(code, pc + 1); let c = getv(u, b, i, v); setv(u, b, i, v, c.wrapping_add(i16at(code, pc + 2))); pc += 4 }
            op::MOVE => {
                us_(u, b, i, X, uw(u, b, i, X).wrapping_add(uw(u, b, i, VX)));
                us_(u, b, i, Y, uw(u, b, i, Y).wrapping_add(uw(u, b, i, VY))); pc += 1
            }
            op::RANDGOTO => {
                if rnd(g, b) % 100 < byte(code, pc + 1) { pc = u16at(code, pc + 2) } else { pc += 4 }
            }
            op::MULSH => {
                let v = byte(code, pc + 1); let c = getv(u, b, i, v);
                setv(u, b, i, v, c.wrapping_mul(i16at(code, pc + 2)) >> byte(code, pc + 4)); pc += 5
            }
            op::DIV => {
                let v = byte(code, pc + 1); let d = i16at(code, pc + 2); let c = getv(u, b, i, v);
                if d != 0 { setv(u, b, i, v, c.wrapping_div(d)) } pc += 4
            }
            op::REM => {
                let v = byte(code, pc + 1); let d = i16at(code, pc + 2); let c = getv(u, b, i, v);
                if d != 0 { setv(u, b, i, v, c.wrapping_rem(d)) } pc += 4
            }
            op::RNDVEL => {
                let m = byte(code, pc + 1);
                let a = (rnd(g, b) & m) as i32 - (m >> 1) as i32; let c = (rnd(g, b) & m) as i32 - (m >> 1) as i32;
                us_(u, b, i, VX, a as u32); us_(u, b, i, VY, c as u32); pc += 2
            }
            op::DMG => { us_(u, b, i, HP, uw(u, b, i, HP).wrapping_sub(i16at(code, pc + 1) as u32)); pc += 3 }
            op::JHP => { if (uw(u, b, i, HP) as i32) <= 0 { pc = u16at(code, pc + 1) } else { pc += 3 } }
            op::KILL => { unlink_kill(g, u, b, i); return; }
            op::SPAWN => { spawn(g, u, b, i, u16at(code, pc + 1)); pc += 3 }
            op::JNZ => { let v = byte(code, pc + 1); if getv(u, b, i, v) != 0 { pc = u16at(code, pc + 2) } else { pc += 4 } }
            op::DEC => { let v = byte(code, pc + 1); let c = getv(u, b, i, v); setv(u, b, i, v, c.wrapping_sub(1)); pc += 2 }
            op::BOUNCE => {
                let lim = i16at(code, pc + 1);
                let mut x = uw(u, b, i, X) as i32; let mut vx = uw(u, b, i, VX) as i32;
                let mut y = uw(u, b, i, Y) as i32; let mut vy = uw(u, b, i, VY) as i32;
                if x < 0 { x = -x; vx = -vx } else if x > lim { x = 2 * lim - x; vx = -vx }
                if y < 0 { y = -y; vy = -vy } else if y > lim { y = 2 * lim - y; vy = -vy }
                us_(u, b, i, X, x as u32); us_(u, b, i, VX, vx as u32); us_(u, b, i, Y, y as u32); us_(u, b, i, VY, vy as u32);
                pc += 3
            }
            op::ABS => { let v = byte(code, pc + 1); let c = getv(u, b, i, v); setv(u, b, i, v, c.wrapping_abs()); pc += 2 }
            op::SAR => { let v = byte(code, pc + 1); let c = getv(u, b, i, v); setv(u, b, i, v, c >> byte(code, pc + 2)); pc += 3 }
            op::CALL => { us_(u, b, i, RET, pc + 3); pc = u16at(code, pc + 1) }
            op::RET => { pc = uw(u, b, i, RET) }
            op::HASH => {
                let v = byte(code, pc + 1);
                let h = (gw(g, b, HASH) ^ getv(u, b, i, v) as u32).wrapping_mul(16777619); gs(g, b, HASH, h);
                let nh = gw(g, b, N_HASH); if nh == 0 { gs(g, b, T_FIRST, h) } gs(g, b, N_HASH, nh + 1); pc += 2
            }
            op::CMPLT => {
                let v = byte(code, pc + 1);
                if getv(u, b, i, v) < i16at(code, pc + 2) { pc = u16at(code, pc + 4) } else { pc += 6 }
            }
            op::COPY => { let d = byte(code, pc + 1); let s = byte(code, pc + 2); let c = getv(u, b, i, s); setv(u, b, i, d, c); pc += 3 }
            op::HPSUB => { let v = byte(code, pc + 1); let c = getv(u, b, i, v); us_(u, b, i, HP, uw(u, b, i, HP).wrapping_sub((c & 3) as u32)); pc += 2 }
            _ => { pc += 1 }
        }
    }
    us_(u, b, i, PC, pc);
}

pub fn step_frame(g: &mut [u32], u: &mut [u32], b: B, code: &[u32]) {
    let mut cur = gw(g, b, HEAD);
    while cur != NIL {
        let next = uw(u, b, cur, NEXT);
        run_unit(g, u, b, cur, code);
        cur = next;
    }
    gs(g, b, T_SCRIPT, gw(g, b, HASH));
    gs(g, b, HASH, gw(g, b, HASH) ^ gw(g, b, FRAME));
    let mut c = gw(g, b, HEAD);
    while c != NIL {
        let (x, y, hp, nx) = (uw(u, b, c, X), uw(u, b, c, Y), uw(u, b, c, HP), uw(u, b, c, NEXT));
        c = nx;
        gs(g, b, N_FOLD, gw(g, b, N_FOLD) + 1);
        gs(g, b, HASH, (gw(g, b, HASH) ^ x ^ (y << 1) ^ hp.rotate_left(7)).wrapping_mul(16777619));
    }
    gs(g, b, FRAME, gw(g, b, FRAME) + 1);
}

pub fn run_game(g: &mut [u32], u: &mut [u32], code: &[u32], gid: usize, frames: u32) {
    let (tile, lane) = (gid >> 5, gid & 31);
    let b = B { gb: tile * 16 * 32 + lane, ub: tile * MAXU * 16 * 32 + lane };
    let mut f = 0;
    while f < frames { step_frame(g, u, b, code); f += 1; }
}
