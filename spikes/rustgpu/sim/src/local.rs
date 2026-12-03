//! Experiment: idiomatic kernel with the whole Unit held in locals during a script (registers), written back at exits.
use super::*;

fn run_unit(g: &mut Game, us: &mut [Unit], b: usize, i: u32, code: &[u32]) {
    let ui = b + i as usize;
    if us[ui].wait > 0 { us[ui].wait -= 1; return; }
    run_script_local(g, us, b, i, code);
}

fn run_script_local(g: &mut Game, us: &mut [Unit], b: usize, i: u32, code: &[u32]) {
    let ui = b + i as usize;
    let mut u = us[ui]; // whole unit lives in registers for the script; written back on every exit
    let mut pc = u.pc;
    let mut n = 0u32;
    while n < BUDGET {
        n += 1;
        let o = byte(code, pc);
        match o {
            op::NOP => { pc += 1 }
            op::WAIT => { u.wait = byte(code, pc + 1); u.pc = pc + 2; us[ui] = u; return; }
            op::GOTO => { pc = u16at(code, pc + 1) }
            op::SET => { let v = byte(code, pc + 1); setv(&mut u, v, i16at(code, pc + 2)); pc += 4 }
            op::ADD => { let v = byte(code, pc + 1); let c = getv(&u, v); setv(&mut u, v, c.wrapping_add(i16at(code, pc + 2))); pc += 4 }
            op::MOVE => { let u = &mut u; u.x = u.x.wrapping_add(u.vx); u.y = u.y.wrapping_add(u.vy); pc += 1 }
            op::RANDGOTO => {
                if rnd(g) % 100 < byte(code, pc + 1) { pc = u16at(code, pc + 2) } else { pc += 4 }
            }
            op::MULSH => {
                let v = byte(code, pc + 1); let c = getv(&u, v);
                setv(&mut u, v, c.wrapping_mul(i16at(code, pc + 2)) >> byte(code, pc + 4)); pc += 5
            }
            op::DIV => {
                let v = byte(code, pc + 1); let d = i16at(code, pc + 2); let c = getv(&u, v);
                if d != 0 { setv(&mut u, v, c.wrapping_div(d)) } pc += 4
            }
            op::REM => {
                let v = byte(code, pc + 1); let d = i16at(code, pc + 2); let c = getv(&u, v);
                if d != 0 { setv(&mut u, v, c.wrapping_rem(d)) } pc += 4
            }
            op::RNDVEL => {
                let m = byte(code, pc + 1);
                let a = (rnd(g) & m) as i32 - (m >> 1) as i32; let c = (rnd(g) & m) as i32 - (m >> 1) as i32;
                u.vx = a; u.vy = c; pc += 2
            }
            op::DMG => { u.hp = u.hp.wrapping_sub(i16at(code, pc + 1)); pc += 3 }
            op::JHP => { if u.hp <= 0 { pc = u16at(code, pc + 1) } else { pc += 3 } }
            op::KILL => { us[ui] = u; unlink_kill(g, us, b, i); return; }
            op::SPAWN => { us[ui] = u; spawn(g, us, b, i, u16at(code, pc + 1)); u = us[ui]; pc += 3 }
            op::JNZ => { let v = byte(code, pc + 1); if getv(&u, v) != 0 { pc = u16at(code, pc + 2) } else { pc += 4 } }
            op::DEC => { let v = byte(code, pc + 1); let c = getv(&u, v); setv(&mut u, v, c.wrapping_sub(1)); pc += 2 }
            op::BOUNCE => {
                let lim = i16at(code, pc + 1); let u = &mut u;
                if u.x < 0 { u.x = -u.x; u.vx = -u.vx } else if u.x > lim { u.x = 2 * lim - u.x; u.vx = -u.vx }
                if u.y < 0 { u.y = -u.y; u.vy = -u.vy } else if u.y > lim { u.y = 2 * lim - u.y; u.vy = -u.vy }
                pc += 3
            }
            op::ABS => { let v = byte(code, pc + 1); let c = getv(&u, v); setv(&mut u, v, c.wrapping_abs()); pc += 2 }
            op::SAR => { let v = byte(code, pc + 1); let c = getv(&u, v); setv(&mut u, v, c >> byte(code, pc + 2)); pc += 3 }
            op::CALL => { u.ret = pc + 3; pc = u16at(code, pc + 1) }
            op::RET => { pc = u.ret }
            op::HASH => { let v = byte(code, pc + 1); g.hash = (g.hash ^ getv(&u, v) as u32).wrapping_mul(16777619); if g.n_hash == 0 { g.t_first = g.hash } g.n_hash += 1; pc += 2 }
            op::CMPLT => {
                let v = byte(code, pc + 1);
                if getv(&u, v) < i16at(code, pc + 2) { pc = u16at(code, pc + 4) } else { pc += 6 }
            }
            op::COPY => { let d = byte(code, pc + 1); let s = byte(code, pc + 2); let c = getv(&u, s); setv(&mut u, d, c); pc += 3 }
            op::HPSUB => { let v = byte(code, pc + 1); let c = getv(&u, v); u.hp = u.hp.wrapping_sub(c & 3); pc += 2 }
            _ => { pc += 1 }
        }
    }
    u.pc = pc; us[ui] = u;
}


pub fn step_frame(g: &mut Game, us: &mut [Unit], b: usize, code: &[u32]) {
    let mut cur = g.head;
    while cur != NIL {
        let next = us[b + cur as usize].next;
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

pub fn run_game(games: &mut [Game], us: &mut [Unit], code: &[u32], gid: usize, frames: u32) {
    let mut f = 0;
    while f < frames {
        step_frame(&mut games[gid], us, gid * MAXU, code);
        f += 1;
    }
}
