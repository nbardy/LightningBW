//! The spike's naga-workaround kernel, kept for comparison: no loop-carried locals, every cursor/counter lives in a
//! storage-buffer struct field (g.cur, g.cur2, g.left, us[].scratch, us[].pc), no early `return`, no zero-trip loops.
use super::*;

fn unlink_kill(g: &mut Game, us: &mut [Unit], b: usize, i: u32) {
    let (p, n) = (us[b + i as usize].prev, us[b + i as usize].next);
    if p == NIL { g.head = n } else { us[b + p as usize].next = n }
    if n != NIL { us[b + n as usize].prev = p }
    let u = &mut us[b + i as usize];
    u.alive = 0; u.next = g.free; u.prev = NIL;
    g.free = i; g.live -= 1;
}

fn spawn(g: &mut Game, us: &mut [Unit], b: usize, parent: u32, pc: u32) {
    // Single-exit style (no early `return`): rust-gpu->naga lowers early returns inside loops to flag phis that naga mis-routes.
    let f = g.free;
    if f != NIL {
        g.free = us[b + f as usize].next;
        let (px, py) = (us[b + parent as usize].x, us[b + parent as usize].y);
        let vx = rnd(g) as i32 - 16384; let vy = rnd(g) as i32 - 16384;
        let old = g.head;
        us[b + f as usize] = Unit { x: px, y: py, vx: vx >> 8, vy: vy >> 8, hp: 100, pc, wait: 0, next: old, prev: NIL, ret: 0, va: 0, vb: 0, alive: 1, _p0: 0, _p1: 0, scratch: 0 };
        if old != NIL { us[b + old as usize].prev = f }
        g.head = f; g.live += 1;
    }
}

/// Run one unit's script until it yields (WAIT/KILL) or exhausts BUDGET.
fn run_unit(g: &mut Game, us: &mut [Unit], b: usize, i: u32, code: &[u32]) {
    let ui = b + i as usize;
    if us[ui].wait > 0 { us[ui].wait -= 1; } else { run_script(g, us, b, i, code); }
}

fn run_script(g: &mut Game, us: &mut [Unit], b: usize, i: u32, code: &[u32]) {
    let ui = b + i as usize;
    us[ui].scratch = 0; // op counter lives in memory (not a loop phi)
    loop {
        if us[ui].scratch >= BUDGET { break; }
        us[ui].scratch += 1;
        let mut pc = us[ui].pc;
        let o = byte(code, pc);
        match o {
            op::NOP => { pc += 1 }
            op::WAIT => { us[ui].wait = byte(code, pc + 1); us[ui].pc = pc + 2; break; }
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
            op::KILL => { unlink_kill(g, us, b, i); break; } // not `return`: naga mis-routes flag-encoded early exits (see note)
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
        us[ui].pc = pc; // pc persisted every op (see naga note above): never read the loop-header phi after the loop
    }
}

/// One game frame: walk the active linked list (data-dependent length), run scripts, fold state into the hash.
///
/// naga v30 (SPIR-V frontend, MSL/WGSL backends) mis-lowers loop-carried SSA values: the exit test runs at the end of the
/// previous iteration on the next-state phis (zeroed on a zero-trip entry), single-use expressions are re-inlined AFTER the
/// phi variables are reassigned, and phis read after the loop come out one iteration stale. Rule used throughout this
/// crate: no loop-carried state in locals. Cursors, counters and accumulators live in the storage-buffer structs
/// (g.cur, g.cur2, g.left, us[].pc, us[].scratch, g.hash), and every list walk is a guarded do-while (never zero-trip).
pub fn step_frame(g: &mut Game, us: &mut [Unit], b: usize, code: &[u32]) {
    g.cur = g.head;
    if g.cur != NIL {
        loop {
            let cur = g.cur;
            g.cur = us[b + cur as usize].next; // advance first: the script may KILL `cur`
            run_unit(g, us, b, cur, code);
            if g.cur == NIL { break; }
        }
    }
    g.t_script = g.hash;
    g.hash ^= g.frame;
    g.cur2 = g.head;
    if g.cur2 != NIL {
        loop {
            let c = g.cur2;
            let u = us[b + c as usize];
            g.cur2 = u.next;
            g.n_fold += 1;
            g.hash = (g.hash ^ (u.x as u32) ^ ((u.y as u32) << 1) ^ (u.hp as u32).rotate_left(7)).wrapping_mul(16777619);
            if g.cur2 == NIL { break; }
        }
    }
    g.frame += 1;
}

/// Entry shared by CPU and GPU: `frames` frames of game `gid`.
pub fn run_game(games: &mut [Game], us: &mut [Unit], code: &[u32], gid: usize, frames: u32) {
    games[gid].left = frames; // frames >= 1; counter in memory, see step_frame note
    loop {
        step_frame(&mut games[gid], us, gid * MAXU, code);
        games[gid].left -= 1;
        if games[gid].left == 0 { break; }
    }
}
