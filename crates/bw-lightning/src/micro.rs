//! Lightning-Micro: 12 v 12 combat at one tick per `DT` = 4 BW frames, one game per GPU lane (48 words of state).
//! What it drops against BW-lite L1: projectile flight (damage lands in the tick it is fired), iscript locks and order
//! timers, retaliation bookkeeping, separation, turning. What it keeps: damage arithmetic (host table from
//! `bw_lite::damage_of`), cooldowns with jitter and their sub-tick remainder, box-gap ranges, glaive bounces, and
//! ground units blocking each other (the surround limit).

pub const N: usize = 24;
pub const HALF: usize = 12;
pub const DT: i32 = 4;
pub const MAX_FRAMES: i32 = 2000;
pub const MAX_TICKS: i32 = MAX_FRAMES / DT;
pub const TICK: usize = 2 * N;
/// per unit: [x | y << 16 (fp3 px around the scenario origin, biased 32768), hp fp8 | (cd + 16) << 16 | (target + 1) << 24]
pub const NW: usize = 2 * N + 1;
pub const BIAS: i32 = 32768;

pub type State = [u32; NW];

/// One scenario (all i32). Two unit types: type 0 is team 0, type 1 is team 1; pair index = attacker * 2 + defender.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Tab {
    pub init_pos: [i32; N],
    pub hp: [i32; 2],
    pub flying: [i32; 2],
    /// attack-move goal per team, fp3 biased
    pub goal_x: [i32; 2],
    pub goal_y: [i32; 2],
    /// per pair: damage fp8 for bounce stage 0, 1, 2 (0 = cannot attack)
    pub dmg: [i32; 12],
    pub cooldown: [i32; 4],
    /// squared box-gap range, px
    pub range2: [i32; 4],
    /// box half-widths sums: gap = max(|dx| - hx, 0)
    pub hx: [i32; 4],
    pub hy: [i32; 4],
    pub bounce: [i32; 4],
    /// squared acquisition radius per type, px
    pub acq2: [i32; 2],
    /// per type: step per tick for 5 first-quadrant directions (0 = along x, 4 = along y), fp3
    pub step_x: [i32; 10],
    pub step_y: [i32; 10],
    /// px of box overlap tolerated before a ground move is blocked
    pub slack: i32,
    /// retarget when out of range every `rt + 1` ticks (power of two minus one)
    pub rt: i32,
    /// random initial cooldown in 0..=stagger (power of two minus one)
    pub stagger: i32,
}

impl Tab {
    pub fn zeroed() -> Tab {
        // every field is an i32 or an array of i32
        unsafe { core::mem::zeroed() }
    }
}

fn pack_unit(hp: i32, cd: i32, tgt: i32) -> u32 {
    hp as u32 | (((cd + 16) as u32) << 16) | (((tgt + 1) as u32) << 24)
}

pub fn init(t: &Tab, seed: u32) -> State {
    let mut s = [0u32; NW];
    let mut i = 0;
    while i < N {
        s[2 * i] = t.init_pos[i] as u32;
        let cd = (crate::rng(seed, 0, i as i32, 3) as i32) & t.stagger;
        s[2 * i + 1] = pack_unit(t.hp[i / HALF], cd, -1);
        i += 1;
    }
    s
}

#[inline]
fn ux(w: u32) -> i32 {
    (w & 0xffff) as i32
}
#[inline]
fn uy(w: u32) -> i32 {
    (w >> 16) as i32
}
#[inline]
fn hp_of(s: &State, i: usize) -> i32 {
    (s[2 * i + 1] & 0xffff) as i32
}

/// squared box gap (px) between positions `a` and `b` for pair `k`
#[inline]
fn gap2(t: &Tab, k: usize, a: u32, b: u32) -> i32 {
    let gx = (((ux(a) - ux(b)).abs() >> 3) - t.hx[k]).max(0);
    let gy = (((uy(a) - uy(b)).abs() >> 3) - t.hy[k]).max(0);
    gx * gx + gy * gy
}

#[inline]
fn center2(a: u32, b: u32) -> i32 {
    let dx = (ux(a) - ux(b)) >> 3;
    let dy = (uy(a) - uy(b)) >> 3;
    dx * dx + dy * dy
}

/// 0..=4: which of five first-quadrant directions is closest to (ax, ay) >= 0. No divide: slope compares in /256.
#[inline]
fn dir5(ax: i32, ay: i32) -> usize {
    if ay * 256 < ax * 51 {
        0
    } else if ay * 256 < ax * 171 {
        1
    } else if ax * 256 < ay * 51 {
        4
    } else if ax * 256 < ay * 171 {
        3
    } else {
        2
    }
}

/// Would ground unit `i` moving from `old` to `new` push into another ground unit's box?
fn blocked(s: &State, t: &Tab, i: usize, old: u32, new: u32) -> bool {
    let ty = i / HALF;
    let mut m = 0;
    while m < N {
        let o = m / HALF;
        if m != i && t.flying[o] == 0 && hp_of(s, m) != 0 {
            let p = s[2 * m];
            let k = ty * 2 + o;
            let dx = (ux(new) - ux(p)).abs();
            let dy = (uy(new) - uy(p)).abs();
            // only moves that close the distance are refused, so units that already overlap can part
            if (dx >> 3) < t.hx[k] - t.slack && (dy >> 3) < t.hy[k] - t.slack && dx + dy < (ux(old) - ux(p)).abs() + (uy(old) - uy(p)).abs() {
                return true;
            }
        }
        m += 1;
    }
    false
}

fn step_to(old: u32, sx: i32, sy: i32) -> u32 {
    ((ux(old) + sx) & 0xffff) as u32 | ((((uy(old) + sy) & 0xffff) as u32) << 16)
}

fn walk(s: &State, t: &Tab, i: usize, gx: i32, gy: i32) -> u32 {
    let old = s[2 * i];
    let ty = i / HALF;
    let dx = gx - ux(old);
    let dy = gy - uy(old);
    if dx.abs() < 64 && dy.abs() < 64 {
        return old;
    }
    let k = ty * 5 + dir5(dx.abs(), dy.abs());
    let sx = if dx < 0 { -t.step_x[k] } else { t.step_x[k] };
    let sy = if dy < 0 { -t.step_y[k] } else { t.step_y[k] };
    let full = step_to(old, sx, sy);
    if t.flying[ty] != 0 || !blocked(s, t, i, old, full) {
        return full;
    }
    // blocked: half step, then slide 45 degrees to either side
    let mut a = 0;
    while a < 3 {
        let (vx, vy) = if a == 0 {
            (sx >> 1, sy >> 1)
        } else if a == 1 {
            (((sx - sy) * 181) >> 8, ((sx + sy) * 181) >> 8)
        } else {
            (((sx + sy) * 181) >> 8, ((sy - sx) * 181) >> 8)
        };
        let n = step_to(old, vx, vy);
        if !blocked(s, t, i, old, n) {
            return n;
        }
        a += 1;
    }
    old
}

/// first living enemy of `i` (other than `a`, `b`) within a 96 px square of unit `a`
fn next_victim(s: &State, t: &Tab, i: usize, snap: &[u32; N], a: usize, b: usize) -> i32 {
    let ty = i / HALF;
    let lo = if ty == 0 { HALF } else { 0 };
    let mut m = lo;
    while m < lo + HALF {
        if m != a && m != b && hp_of(s, m) != 0 && t.dmg[(ty * 2 + (1 - ty)) * 3] != 0 && (ux(snap[m]) - ux(snap[a])).abs() <= 96 * 8 && (uy(snap[m]) - uy(snap[a])).abs() <= 96 * 8 {
            return m as i32;
        }
        m += 1;
    }
    -1
}

pub fn alive(s: &State, team: usize) -> i32 {
    let mut n = 0;
    let mut i = team * HALF;
    while i < (team + 1) * HALF {
        if hp_of(s, i) != 0 {
            n += 1;
        }
        i += 1;
    }
    n
}

pub fn hp_sum(s: &State) -> i32 {
    let mut n = 0;
    let mut i = 0;
    while i < N {
        n += hp_of(s, i);
        i += 1;
    }
    n
}

pub fn done(s: &State) -> bool {
    alive(s, 0) == 0 || alive(s, 1) == 0 || s[TICK] as i32 >= MAX_TICKS
}

/// One tick: units act in turn against the start-of-tick positions (targets, ranges) and the live ones (blocking);
/// damage is accumulated and applied at the end, so who acts first cannot decide who dies first.
pub fn tick(s: &mut State, t: &Tab, seed: u32) {
    let tk = s[TICK] as i32;
    let mut snap = [0u32; N];
    let mut dmg = [0i32; N];
    let mut i = 0;
    while i < N {
        snap[i] = s[2 * i];
        i += 1;
    }
    let mut n = 0;
    while n < N {
        // alternate which team moves first
        let i = if tk & 1 == 0 { n } else if n < HALF { n + HALF } else { n - HALF };
        n += 1;
        let hp = hp_of(s, i);
        if hp == 0 {
            continue;
        }
        let w = s[2 * i + 1];
        let ty = i / HALF;
        let k = ty * 2 + (1 - ty);
        let lo = if ty == 0 { HALF } else { 0 };
        // the cooldown may run up to DT - 1 frames negative: that remainder shortens the next one
        let mut cd = (((w >> 16) & 255) as i32 - 16 - DT).max(1 - DT);
        let mut tgt = (w >> 24) as i32 - 1;
        if tgt >= 0 && hp_of(s, tgt as usize) == 0 {
            tgt = -1;
        }
        let me = snap[i];
        let mut inr = tgt >= 0 && gap2(t, k, me, snap[tgt as usize]) <= t.range2[k];
        if t.dmg[k * 3] != 0 && (tgt < 0 || (!inr && ((tk + i as i32) & t.rt) == 0)) {
            let mut best = -1;
            let mut bd = i32::MAX;
            let mut m = lo;
            while m < lo + HALF {
                if hp_of(s, m) != 0 {
                    let d = center2(me, snap[m]);
                    if d < bd {
                        bd = d;
                        best = m as i32;
                    }
                }
                m += 1;
            }
            if best >= 0 && (bd <= t.acq2[ty] || gap2(t, k, me, snap[best as usize]) <= t.range2[k]) {
                tgt = best;
                inr = gap2(t, k, me, snap[best as usize]) <= t.range2[k];
            }
        }
        if inr {
            if cd <= 0 {
                let a = tgt as usize;
                dmg[a] += t.dmg[k * 3];
                cd += t.cooldown[k] + (crate::rng(seed, tk, i as i32, 0) & 3) as i32 - 1;
                if t.bounce[k] != 0 {
                    let v1 = next_victim(s, t, i, &snap, a, a);
                    if v1 >= 0 {
                        dmg[v1 as usize] += t.dmg[k * 3 + 1];
                        let v2 = next_victim(s, t, i, &snap, v1 as usize, a);
                        if v2 >= 0 {
                            dmg[v2 as usize] += t.dmg[k * 3 + 2];
                        }
                    }
                }
            }
        } else {
            let (gx, gy) = if tgt >= 0 { (ux(snap[tgt as usize]), uy(snap[tgt as usize])) } else { (t.goal_x[ty], t.goal_y[ty]) };
            s[2 * i] = walk(s, t, i, gx, gy);
        }
        s[2 * i + 1] = pack_unit(hp, cd, tgt);
    }
    i = 0;
    while i < N {
        if dmg[i] != 0 {
            let w = s[2 * i + 1];
            let hp = ((w & 0xffff) as i32 - dmg[i]).max(0);
            s[2 * i + 1] = (w & !0xffff) | hp as u32;
        }
        i += 1;
    }
    s[TICK] += 1;
}

pub fn run(t: &Tab, seed: u32) -> State {
    let mut s = init(t, seed);
    while !done(&s) {
        tick(&mut s, t, seed);
    }
    s
}
