//! Lightning-Macro: a whole Terran-vs-Terran melee game at one tick per game second (`DT` = 24 BW frames).
//! Economy (calibrated mining curve), supply, serial producers, builder walk latency (measured on the exact engine),
//! tech and upgrades, squads on a region graph, and Lanchester combat through a class-vs-class damage table.
//! The state is `NW` packed words, small enough to live in one GPU lane for the whole game.

pub const DT: i32 = 24;
pub const MAX_FRAMES: i32 = 14400;
pub const MAX_TICKS: i32 = MAX_FRAMES / DT;

/// unit classes
pub const NC: usize = 8;
pub const SCV: usize = 0;
pub const MARINE: usize = 1;
pub const FIREBAT: usize = 2;
pub const MEDIC: usize = 3;
pub const VULTURE: usize = 4;
pub const TANK: usize = 5;
pub const GOLIATH: usize = 6;
pub const WRAITH: usize = 7;

/// building kinds
pub const NB: usize = 10;
pub const CC: usize = 0;
pub const DEPOT: usize = 1;
pub const REFINERY: usize = 2;
pub const RAX: usize = 3;
pub const ACADEMY: usize = 4;
pub const FACTORY: usize = 5;
pub const STARPORT: usize = 6;
pub const SHOP: usize = 7;
pub const EBAY: usize = 8;
pub const ARMORY: usize = 9;

/// upgrades: infantry weapons, infantry armor, vehicle weapons (index 3 = "no upgrade", always level 0)
pub const NG: usize = 3;
pub const NR: usize = 16;
pub const NSTRAT: usize = 4;
pub const PLAN: usize = 8;
pub const NSQ: usize = 4;
pub const NCONS: usize = 4;
/// producer slots: 0..3 command centers, 3..7 barracks, 7..10 factories, 10..12 starports
pub const NPROD: usize = 12;
pub const INC_N: usize = 96;

// player block word offsets
const MIN: usize = 0;
const GAS: usize = 1;
const SUPU: usize = 2;
const SUPC: usize = 3;
const WORK: usize = 4;
const LAST: usize = 5;
const FLAGS: usize = 6;
const UPG: usize = 7;
const RES: usize = 8;
const BDMG: usize = 9;
const WDMG: usize = 10;
const HAVE: usize = 11;
const CONS: usize = 13;
const PROD: usize = 21;
const SQ: usize = 33;
const SQW: usize = 7;
pub const PW: usize = SQ + NSQ * SQW;
pub const FRAME: usize = 2 * PW;
/// 0 running, 1 player 0 won, 2 player 1 won, 3 time limit
pub const RESULT: usize = 2 * PW + 1;
pub const NW: usize = 2 * PW + 2;

pub type State = [u32; NW];

/// Static data (all i32, so the WGSL struct has the same layout).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Tab {
    pub u_min: [i32; NC],
    pub u_gas: [i32; NC],
    /// supply used, half units
    pub u_sup: [i32; NC],
    pub u_time: [i32; NC],
    /// completed-building mask a unit needs
    pub u_req: [i32; NC],
    /// hp, fp4
    pub u_hp: [i32; NC],
    /// 65536 / u_hp
    pub u_rhp: [i32; NC],
    pub u_air: [i32; NC],
    /// bit 0: attacks ground, bit 1: attacks air
    pub u_hits: [i32; NC],
    /// 1: fast mover (vulture, wraith)
    pub u_fast: [i32; NC],
    /// weapon / armor upgrade index, NG = none
    pub u_wg: [i32; NC],
    pub u_ag: [i32; NC],
    pub b_min: [i32; NB],
    pub b_gas: [i32; NB],
    pub b_time: [i32; NB],
    pub b_sup: [i32; NB],
    pub b_hp: [i32; NB],
    pub b_req: [i32; NB],
    /// order in which attackers destroy buildings
    pub b_kill: [i32; NB],
    pub g_min: [i32; NG],
    pub g_minf: [i32; NG],
    pub g_gas: [i32; NG],
    pub g_gasf: [i32; NG],
    pub g_time: [i32; NG],
    pub g_timef: [i32; NG],
    pub g_bld: [i32; NG],
    /// strategies: build plan, per-producer unit rotation (barracks, factory, starport x 4)
    pub plan_b: [i32; NSTRAT * PLAN],
    pub plan_n: [i32; NSTRAT * PLAN],
    pub mix: [i32; NSTRAT * 12],
    pub attack_at: [i32; NSTRAT],
    pub workers_per_base: [i32; NSTRAT],
    pub upg_max: [i32; NSTRAT * NG],
    /// damage fp4 hp per tick of one attacker (row) against one defender class, level 0
    pub dps: [i32; NC * NC],
    /// ... added per attacker weapon level, removed per defender armor level
    pub dps_w: [i32; NC * NC],
    pub dps_a: [i32; NC * NC],
    pub vs_bld: [i32; NC],
    /// 65536 / n
    pub recip: [i32; 512],
    /// minerals fp8 per tick, [bases 0..4][mining workers]
    pub inc: [i32; 4 * INC_N],
    pub gas_inc: i32,
    pub mine_start: i32,
    /// fp4 hp healed per medic per tick
    pub heal: i32,
    /// build order latency on the exact engine: [depot | other][cell 0..9][decile 0..9], lost per mille [kind][cell]
    pub lag: [i32; 162],
    pub acc: [i32; 162],
    pub lost: [i32; 18],
    /// region graph
    pub main: [i32; 2],
    pub nat: [i32; 2],
    /// next hop [from][to]
    pub next: [i32; NR * NR],
    /// ticks for the first hop of [from][to], [slow | fast]
    pub ticks: [i32; 2 * NR * NR],
}

impl Tab {
    pub fn zeroed() -> Tab {
        // every field is an i32 or an array of i32
        unsafe { core::mem::zeroed() }
    }
}

/// Per-run switches (mirrored into the shader's uniform).
#[derive(Clone, Copy)]
pub struct Cfg {
    /// strategy of each player, -1 = drawn from the game seed
    pub strat: [i32; 2],
    /// 1: never attack (the macro-only comparison against the exact engine)
    pub peace: i32,
}

#[inline]
fn mini(a: i32, b: i32) -> i32 {
    if a < b { a } else { b }
}
#[inline]
fn maxi(a: i32, b: i32) -> i32 {
    if a > b { a } else { b }
}

#[inline]
fn gi(s: &State, i: usize) -> i32 {
    s[i] as i32
}
#[inline]
fn si(s: &mut State, i: usize, v: i32) {
    s[i] = v as u32;
}
#[inline]
fn add(s: &mut State, i: usize, v: i32) {
    s[i] = (s[i] as i32).wrapping_add(v) as u32;
}

pub fn have(s: &State, o: usize, b: usize) -> i32 {
    let (w, k) = if b >= 5 { (1, b - 5) } else { (0, b) };
    ((s[o + HAVE + w] >> (6 * k)) & 63) as i32
}
fn set_have(s: &mut State, o: usize, b: usize, v: i32) {
    let (w, k) = if b >= 5 { (1, b - 5) } else { (0, b) };
    let i = o + HAVE + w;
    s[i] = (s[i] & !(63 << (6 * k))) | ((mini(maxi(v, 0), 63) as u32) << (6 * k));
}
fn have_mask(s: &State, o: usize) -> i32 {
    let mut m = 0;
    let mut b = 0;
    while b < NB {
        if have(s, o, b) > 0 {
            m |= 1 << b;
        }
        b += 1;
    }
    m
}

pub fn count(s: &State, q: usize, c: usize) -> i32 {
    ((s[q + 1 + (c >> 2)] >> (8 * (c & 3))) & 255) as i32
}
fn set_count(s: &mut State, q: usize, c: usize, v: i32) {
    let i = q + 1 + (c >> 2);
    let sh = 8 * (c & 3);
    s[i] = (s[i] & !(255 << sh)) | ((mini(v, 255) as u32) << sh);
}
fn acc(s: &State, q: usize, c: usize) -> i32 {
    ((s[q + 3 + (c >> 1)] >> (16 * (c & 1))) & 0xffff) as i32
}
fn set_acc(s: &mut State, q: usize, c: usize, v: i32) {
    let i = q + 3 + (c >> 1);
    let sh = 16 * (c & 1);
    s[i] = (s[i] & !(0xffff << sh)) | ((mini(v, 0xffff) as u32) << sh);
}
fn empty(s: &State, q: usize) -> bool {
    s[q + 1] == 0 && s[q + 2] == 0
}
fn reg(s: &State, q: usize) -> i32 {
    (s[q] & 15) as i32
}
fn dest(s: &State, q: usize) -> i32 {
    ((s[q] >> 4) & 15) as i32
}
fn eta(s: &State, q: usize) -> i32 {
    ((s[q] >> 8) & 0xfff) as i32
}
fn set_loc(s: &mut State, q: usize, r: i32, d: i32, e: i32) {
    s[q] = r as u32 | ((d as u32) << 4) | ((e as u32) << 8);
}
pub fn sq(p: usize, i: usize) -> usize {
    p * PW + SQ + i * SQW
}

pub fn minerals(s: &State, p: usize) -> i32 {
    gi(s, p * PW + MIN) >> 8
}
pub fn supply(s: &State, p: usize) -> (i32, i32) {
    (gi(s, p * PW + SUPU), gi(s, p * PW + SUPC))
}
pub fn workers(s: &State, p: usize) -> i32 {
    gi(s, p * PW + WORK)
}
/// completed units of class `c` of player `p`, over all squads
pub fn units(s: &State, p: usize, c: usize) -> i32 {
    let mut n = 0;
    let mut i = 0;
    while i < NSQ {
        n += count(s, sq(p, i), c);
        i += 1;
    }
    n
}
/// units of class `c` of player `p` located in region `r`
pub fn units_in(s: &State, p: usize, r: i32, c: usize) -> i32 {
    let mut n = 0;
    let mut i = 0;
    while i < NSQ {
        if reg(s, sq(p, i)) == r {
            n += count(s, sq(p, i), c);
        }
        i += 1;
    }
    n
}
/// buildings of kind `b` that exist on the map (completed plus under construction)
pub fn existing(s: &State, p: usize, b: usize) -> i32 {
    let o = p * PW;
    have(s, o, b) + cons_count(s, o, b, gi(s, FRAME))
}

/// construction orders for `b` that have been placed by frame `f` (use `i32::MAX` for all live orders)
fn cons_count(s: &State, o: usize, b: usize, f: i32) -> i32 {
    let mut n = 0;
    let mut k = 0;
    while k < NCONS {
        let w = s[o + CONS + 2 * k];
        if (w & 15) as usize == b + 1 && (w >> 4) & 1 == 0 && (w >> 8) as i32 <= f {
            n += 1;
        }
        k += 1;
    }
    n
}

pub fn init(t: &Tab, c: &Cfg, seed: u32) -> State {
    let mut s = [0u32; NW];
    let mut p = 0;
    while p < 2 {
        let o = p * PW;
        let strat = if c.strat[p] >= 0 { c.strat[p] } else { (crate::rng(seed, 0, p as i32, 50) & 3) as i32 };
        si(&mut s, o + MIN, 50 << 8);
        si(&mut s, o + SUPU, 4 * t.u_sup[SCV]);
        si(&mut s, o + SUPC, t.b_sup[CC]);
        si(&mut s, o + WORK, 4);
        si(&mut s, o + LAST, -100000);
        si(&mut s, o + FLAGS, strat << 1);
        set_have(&mut s, o, CC, 1);
        let mut i = 0;
        while i < NSQ {
            set_loc(&mut s, sq(p, i), t.main[p], t.main[p], 0);
            i += 1;
        }
        p += 1;
    }
    s
}

fn prod_building(slot: usize) -> (usize, i32) {
    if slot < 3 {
        (CC, slot as i32)
    } else if slot < 7 {
        (RAX, slot as i32 - 3)
    } else if slot < 10 {
        (FACTORY, slot as i32 - 7)
    } else {
        (STARPORT, slot as i32 - 10)
    }
}

/// Producer word: cur (class + 1, 4 bits) | next << 4 | waiting-for-supply << 8 | frames left (i16) << 16.
fn pack_prod(cur: i32, next: i32, wait: i32, left: i32) -> u32 {
    cur as u32 | ((next as u32) << 4) | ((wait as u32) << 8) | ((left as u32) << 16)
}

/// Supply is taken when production starts (queued units hold none). `left` carries the sub-tick remainder.
fn try_start(s: &mut State, t: &Tab, o: usize, w: usize) {
    let v = s[w];
    let cur = (v & 15) as i32;
    if cur == 0 || (v >> 8) & 1 == 0 {
        return;
    }
    let c = (cur - 1) as usize;
    let next = ((v >> 4) & 15) as i32;
    if mini(gi(s, o + SUPC), 400) - gi(s, o + SUPU) >= t.u_sup[c] {
        add(s, o + SUPU, t.u_sup[c]);
        s[w] = pack_prod(cur, next, 0, t.u_time[c] + ((v as i32) >> 16));
    } else {
        s[w] = pack_prod(cur, next, 1, 0);
    }
}

fn enqueue(s: &mut State, t: &Tab, o: usize, w: usize, c: usize) {
    add(s, o + MIN, -(t.u_min[c] << 8));
    add(s, o + GAS, -(t.u_gas[c] << 8));
    let v = s[w];
    if v & 15 == 0 {
        s[w] = pack_prod(c as i32 + 1, 0, 1, 0);
        try_start(s, t, o, w);
    } else {
        s[w] = v | ((c as u32 + 1) << 4);
    }
}

fn economy(s: &mut State, t: &Tab, cfg: &Cfg, seed: u32, p: usize, f: i32) {
    let o = p * PW;
    let f1 = f + DT;
    // ---- construction: pay when the building is placed, count it when it completes
    let mut builders = 0;
    let mut k = 0;
    while k < NCONS {
        let i = o + CONS + 2 * k;
        let w = s[i];
        if w & 15 != 0 {
            let b = (w & 15) as usize - 1;
            let lost = (w >> 4) & 1;
            let tp = (w >> 8) as i32;
            let td = gi(s, i + 1);
            if lost == 0 && tp > f && tp <= f1 {
                add(s, o + MIN, -(t.b_min[b] << 8));
                add(s, o + GAS, -(t.b_gas[b] << 8));
            }
            if td <= f1 {
                if lost == 0 {
                    let h = have(s, o, b);
                    set_have(s, o, b, h + 1);
                    add(s, o + SUPC, t.b_sup[b]);
                }
                s[i] = 0;
                s[i + 1] = 0;
            } else {
                builders += 1;
            }
        }
        k += 1;
    }
    // ---- producers
    let mut j = 0;
    while j < NPROD {
        let w = o + PROD + j;
        let v = s[w];
        let cur = (v & 15) as i32;
        if cur != 0 {
            let (b, idx) = prod_building(j);
            if idx >= have(s, o, b) {
                // the building was destroyed
                if (v >> 8) & 1 == 0 {
                    add(s, o + SUPU, -t.u_sup[cur as usize - 1]);
                }
                s[w] = 0;
            } else if (v >> 8) & 1 == 0 {
                let left = ((v as i32) >> 16) - DT;
                let next = ((v >> 4) & 15) as i32;
                if left <= 0 {
                    let c = cur as usize - 1;
                    if c == SCV {
                        add(s, o + WORK, 1);
                    } else {
                        let q = sq(p, 0);
                        let n = count(s, q, c);
                        set_count(s, q, c, n + 1);
                    }
                    s[w] = if next != 0 { pack_prod(next, 0, 1, left) } else { 0 };
                    try_start(s, t, o, w);
                } else {
                    s[w] = pack_prod(cur, next, 0, left);
                }
            } else {
                try_start(s, t, o, w);
            }
        }
        j += 1;
    }
    // ---- research
    let res = s[o + RES];
    if res != 0 {
        let left = ((res >> 16) as i32) - DT;
        if left <= 0 {
            let g = (res & 15) - 1;
            s[o + UPG] += 1 << (4 * g);
            s[o + RES] = 0;
        } else {
            s[o + RES] = (res & 15) | ((left as u32) << 16);
        }
    }
    // ---- policy (bench.cpp `think`, generalized by the strategy's build plan and unit rotation)
    let strat = ((s[o + FLAGS] >> 1) & 3) as usize;
    let m0 = gi(s, o + MIN) >> 8;
    let gas0 = gi(s, o + GAS) >> 8;
    let free0 = mini(gi(s, o + SUPC), 400) - gi(s, o + SUPU);
    let ncc = have(s, o, CC);
    let mut wtot = gi(s, o + WORK);
    j = 0;
    while j < 3 {
        let v = s[o + PROD + j];
        if v & 15 == 1 {
            wtot += 1;
        }
        if (v >> 4) & 15 == 1 {
            wtot += 1;
        }
        j += 1;
    }
    j = 0;
    while j < 3 {
        let w = o + PROD + j;
        if (j as i32) < ncc && s[w] & 15 == 0 && wtot < t.workers_per_base[strat] * ncc && (gi(s, o + MIN) >> 8) >= t.u_min[SCV] {
            enqueue(s, t, o, w, SCV);
            wtot += 1;
        }
        j += 1;
    }
    let mut slot = NCONS;
    k = 0;
    while k < NCONS {
        if s[o + CONS + 2 * k] == 0 && slot == NCONS {
            slot = k;
        }
        k += 1;
    }
    let mut want = -1;
    if f - gi(s, o + LAST) > 200 && slot < NCONS {
        if free0 <= 8 && gi(s, o + SUPC) < 400 && cons_count(s, o, DEPOT, f) == 0 && m0 >= t.b_min[DEPOT] {
            want = DEPOT as i32;
        } else if have(s, o, DEPOT) > 0 {
            let mask = have_mask(s, o);
            let mut i = 0;
            while i < PLAN {
                let b = t.plan_b[strat * PLAN + i] as usize;
                // barracks count as bench.cpp counts them (placed only); the others also count orders still walking
                let n = have(s, o, b) + cons_count(s, o, b, if b == RAX { f } else { i32::MAX });
                if n < t.plan_n[strat * PLAN + i] && (t.b_req[b] & mask) == t.b_req[b] {
                    if m0 >= t.b_min[b] && gas0 >= t.b_gas[b] {
                        want = b as i32;
                    }
                    break;
                }
                i += 1;
            }
        }
    }
    if want >= 0 {
        let b = want as usize;
        let kk = if b == DEPOT { 0 } else { 1 };
        let wk = gi(s, o + WORK);
        let fb = if f < 2400 { 0 } else if f < 5400 { 1 } else { 2 };
        let wb = if wk <= 12 { 0 } else if wk < 18 { 1 } else { 2 };
        let ce = fb * 3 + wb;
        let r = crate::rng(seed, f, p as i32, 100 + kk as u32);
        let lag = t.lag[kk * 81 + ce * 9 + (((r & 0xffff) * 9) >> 16) as usize];
        let ac = t.acc[kk * 81 + ce * 9 + (((r >> 16) * 9) >> 16) as usize];
        let lost = (((((r >> 8) & 0xffff) * 1000) >> 16) as i32) < t.lost[kk * 9 + ce];
        si(s, o + LAST, f + ac);
        // the next tick pays for placements in (f + DT, f + 2 DT]: an earlier placement would never be charged
        let at = f + maxi(lag + ac, DT + 1);
        let i = o + CONS + 2 * slot;
        s[i] = (b as u32 + 1) | ((lost as u32) << 4) | ((at as u32) << 8);
        si(s, i + 1, if lost { at } else { at + t.b_time[b] });
        builders += 1;
    }
    let mask = have_mask(s, o);
    j = 3;
    while j < NPROD {
        let w = o + PROD + j;
        let (b, idx) = prod_building(j);
        let v = s[w];
        if idx < have(s, o, b) && (v >> 4) & 15 == 0 {
            let pk = if b == RAX { 0 } else if b == FACTORY { 1 } else { 2 };
            let sh = 4 + 2 * pk;
            let ctr = ((s[o + FLAGS] >> sh) & 3) as usize;
            let base = strat * 12 + pk * 4;
            let mut c = t.mix[base + ctr] as usize;
            if (t.u_req[c] & mask) != t.u_req[c] {
                c = t.mix[base] as usize;
            }
            if (t.u_req[c] & mask) == t.u_req[c] && (gi(s, o + MIN) >> 8) >= t.u_min[c] && (gi(s, o + GAS) >> 8) >= t.u_gas[c] {
                enqueue(s, t, o, w, c);
                s[o + FLAGS] = (s[o + FLAGS] & !(3 << sh)) | (((ctr as u32 + 1) & 3) << sh);
            }
        }
        j += 1;
    }
    if s[o + RES] == 0 {
        let mut g = 0;
        while g < NG {
            let lv = ((s[o + UPG] >> (4 * g)) & 15) as i32;
            let cm = t.g_min[g] + t.g_minf[g] * lv;
            let cg = t.g_gas[g] + t.g_gasf[g] * lv;
            if lv < t.upg_max[strat * NG + g] && have(s, o, t.g_bld[g] as usize) > 0 && (gi(s, o + MIN) >> 8) >= cm && (gi(s, o + GAS) >> 8) >= cg {
                add(s, o + MIN, -(cm << 8));
                add(s, o + GAS, -(cg << 8));
                s[o + RES] = (g as u32 + 1) | (((t.g_time[g] + t.g_timef[g] * lv) as u32) << 16);
                break;
            }
            g += 1;
        }
    }
    // ---- income
    let wk = gi(s, o + WORK);
    let gw = if have(s, o, REFINERY) > 0 && wk >= 10 { 3 } else { 0 };
    if f >= t.mine_start {
        let mining = mini(maxi(wk - builders - gw, 0), INC_N as i32 - 1);
        add(s, o + MIN, t.inc[mini(have(s, o, CC), 3) as usize * INC_N + mining as usize]);
        add(s, o + GAS, gw * t.gas_inc);
    }
    // ---- attack: once the army (finished or in production) reaches the threshold, the home pool leaves in waves
    let home = sq(p, 0);
    if s[o + FLAGS] & 1 == 0 {
        let mut army = 0;
        let mut c = 1;
        while c < NC {
            army += units(s, p, c);
            c += 1;
        }
        j = 3;
        while j < NPROD {
            let v = s[o + PROD + j];
            if v & 15 != 0 && (v >> 8) & 1 == 0 {
                army += 1;
            }
            j += 1;
        }
        if army >= t.attack_at[strat] && cfg.peace == 0 {
            s[o + FLAGS] |= 1;
        }
    }
    if s[o + FLAGS] & 1 != 0 && !empty(s, home) {
        let mut tgt = 0;
        let mut i = 1;
        while i < NSQ {
            let q = sq(p, i);
            if tgt == 0 && (empty(s, q) || (reg(s, q) == t.main[p] && eta(s, q) == 0)) {
                tgt = i;
            }
            i += 1;
        }
        if tgt != 0 {
            let q = sq(p, tgt);
            merge(s, q, home);
            set_loc(s, q, t.main[p], t.main[1 - p], 0);
        }
    }
}

/// Move every unit (and its pending damage) of squad `from` into squad `into`.
fn merge(s: &mut State, into: usize, from: usize) {
    let was_empty = empty(s, into);
    let mut c = 0;
    while c < NC {
        let n = count(s, into, c) + count(s, from, c);
        set_count(s, into, c, n);
        let a = if was_empty { 0 } else { acc(s, into, c) } + acc(s, from, c);
        set_acc(s, into, c, a);
        c += 1;
    }
    let mut i = 1;
    while i < SQW {
        s[from + i] = 0;
        i += 1;
    }
}

/// The first enemy squad that squad (p, i) fights: same region, or meeting head-on on the same edge.
fn opponent(s: &State, t: &Tab, p: usize, i: usize) -> i32 {
    let a = sq(p, i);
    let mut j = 0;
    while j < NSQ {
        let b = sq(1 - p, j);
        if !empty(s, b) {
            if reg(s, a) == reg(s, b) {
                return j as i32;
            }
            if eta(s, a) > 0 && eta(s, b) > 0 && t.next[(reg(s, a) * 16 + dest(s, a)) as usize] == reg(s, b) && t.next[(reg(s, b) * 16 + dest(s, b)) as usize] == reg(s, a) {
                return j as i32;
            }
        }
        j += 1;
    }
    -1
}

fn upg_level(s: &State, p: usize, g: i32) -> i32 {
    if g >= NG as i32 { 0 } else { ((s[p * PW + UPG] >> (4 * g)) & 15) as i32 }
}

/// Buildings of player `q` stand in its main, and its second command center at its natural.
fn has_buildings_in(s: &State, t: &Tab, q: usize, r: i32) -> bool {
    (r == t.main[q] && have_mask(s, q * PW) != 0) || (r == t.nat[q] && have(s, q * PW, CC) >= 2)
}

/// Lanchester step. Pass 1 only adds to damage accumulators, so every attacker sees the same pre-combat counts.
fn combat(s: &mut State, t: &Tab, seed: u32, f: i32) {
    let mut p = 0;
    while p < 2 {
        let q = 1 - p;
        let mut i = 0;
        while i < NSQ {
            let a = sq(p, i);
            if !empty(s, a) {
                let jit = 240 + (crate::rng(seed, f, (p * 4 + i) as i32, 7) & 31) as i32;
                let j = opponent(s, t, p, i);
                if j >= 0 {
                    let b = sq(q, j as usize);
                    let mut tg = 0;
                    let mut ta = 0;
                    let mut d = 0;
                    while d < NC {
                        if t.u_air[d] != 0 { ta += count(s, b, d) } else { tg += count(s, b, d) }
                        d += 1;
                    }
                    let mut c = 0;
                    while c < NC {
                        let n = count(s, a, c);
                        let hits = t.u_hits[c];
                        let total = if hits & 1 != 0 { tg } else { 0 } + if hits & 2 != 0 { ta } else { 0 };
                        if n != 0 && total != 0 {
                            let r = t.recip[mini(total, 511) as usize];
                            let wl = upg_level(s, p, t.u_wg[c]);
                            d = 0;
                            while d < NC {
                                let nd = count(s, b, d);
                                let k = c * NC + d;
                                if nd != 0 && t.dps[k] != 0 {
                                    let per = maxi(t.dps[k] + wl * t.dps_w[k] - upg_level(s, q, t.u_ag[d]) * t.dps_a[k], 1);
                                    // damage is spread over the targetable enemies in proportion to their numbers
                                    let share = nd * r;
                                    let dm = (((n * per * (share >> 4)) >> 12) * jit) >> 8;
                                    let v = acc(s, b, d) + dm;
                                    set_acc(s, b, d, v);
                                }
                                d += 1;
                            }
                        }
                        c += 1;
                    }
                } else if eta(s, a) == 0 && has_buildings_in(s, t, q, reg(s, a)) {
                    let mut power = 0;
                    let mut c = 0;
                    while c < NC {
                        power += count(s, a, c) * t.vs_bld[c];
                        c += 1;
                    }
                    power = (power * jit) >> 8;
                    let e = q * PW;
                    if reg(s, a) == t.main[q] && gi(s, e + WORK) > 0 {
                        add(s, e + WDMG, power >> 1);
                        add(s, e + BDMG, power >> 1);
                    } else {
                        add(s, e + BDMG, power);
                    }
                }
            }
            i += 1;
        }
        p += 1;
    }
    // ---- apply: deaths, medic healing, workers, buildings
    p = 0;
    while p < 2 {
        let o = p * PW;
        let mut i = 0;
        while i < NSQ {
            let a = sq(p, i);
            let mut c = 0;
            while c < NC {
                let v = acc(s, a, c);
                if v != 0 {
                    let n = count(s, a, c);
                    let hp = t.u_hp[c];
                    let dead = mini(quot(v, hp, t.u_rhp[c]), n);
                    set_count(s, a, c, n - dead);
                    set_acc(s, a, c, if n == dead { 0 } else { v - dead * hp });
                    add(s, o + SUPU, -(dead * t.u_sup[c]));
                }
                c += 1;
            }
            let mut heal = count(s, a, MEDIC) * t.heal;
            c = MARINE;
            while c <= FIREBAT {
                let v = acc(s, a, c);
                let k = mini(v, heal);
                set_acc(s, a, c, v - k);
                heal -= k;
                c += 1;
            }
            i += 1;
        }
        let wd = mini(gi(s, o + WDMG), 0xffff);
        if wd != 0 {
            let n = gi(s, o + WORK);
            let hp = t.u_hp[SCV];
            let dead = mini(quot(wd, hp, t.u_rhp[SCV]), n);
            add(s, o + WORK, -dead);
            add(s, o + SUPU, -(dead * t.u_sup[SCV]));
            si(s, o + WDMG, if n == dead { 0 } else { wd - dead * hp });
        }
        let bd = mini(gi(s, o + BDMG), 1 << 20);
        if bd != 0 {
            let mut k = 0;
            while k < NB {
                let b = t.b_kill[k] as usize;
                let h = have(s, o, b);
                if h > 0 {
                    let hp = t.b_hp[b] << 4;
                    if bd >= hp {
                        set_have(s, o, b, h - 1);
                        add(s, o + SUPC, -t.b_sup[b]);
                        si(s, o + BDMG, bd - hp);
                    } else {
                        si(s, o + BDMG, bd);
                    }
                    break;
                }
                k += 1;
            }
        }
        p += 1;
    }
}

/// floor(v / d) for v < 65536 from the table reciprocal `r` = floor(65536 / d): the estimate is at most 2 low.
fn quot(v: i32, d: i32, r: i32) -> i32 {
    let mut q = (v * r) >> 16;
    if (q + 1) * d <= v {
        q += 1;
    }
    if (q + 1) * d <= v {
        q += 1;
    }
    q
}

fn movement(s: &mut State, t: &Tab) {
    let mut p = 0;
    while p < 2 {
        let q = 1 - p;
        let mut i = 1;
        while i < NSQ {
            let a = sq(p, i);
            if !empty(s, a) && opponent(s, t, p, i) < 0 {
                let r = reg(s, a);
                let d = dest(s, a);
                if r == d {
                    if !has_buildings_in(s, t, q, r) {
                        let nd = if r == t.main[q] && have(s, q * PW, CC) >= 2 { t.nat[q] } else { t.main[q] };
                        set_loc(s, a, r, nd, 0);
                    }
                } else {
                    let k = (r * 16 + d) as usize;
                    let mut e = eta(s, a);
                    if e == 0 {
                        let mut fast = 1;
                        let mut c = 0;
                        while c < NC {
                            if count(s, a, c) != 0 && t.u_fast[c] == 0 {
                                fast = 0;
                            }
                            c += 1;
                        }
                        e = t.ticks[fast * 256 + k];
                    }
                    e -= 1;
                    set_loc(s, a, if e == 0 { t.next[k] } else { r }, d, e);
                }
            }
            i += 1;
        }
        // waves with the same place and goal regroup
        i = 1;
        while i < NSQ {
            let a = sq(p, i);
            let mut j = i + 1;
            while j < NSQ {
                let b = sq(p, j);
                if !empty(s, a) && !empty(s, b) && reg(s, a) == reg(s, b) && dest(s, a) == dest(s, b) {
                    let e = maxi(eta(s, a), eta(s, b));
                    merge(s, a, b);
                    let (r, d) = (reg(s, a), dest(s, a));
                    set_loc(s, a, r, d, e);
                }
                j += 1;
            }
            i += 1;
        }
        p += 1;
    }
}

/// Advance one game second. A finished game (`s[RESULT] != 0`) must not be stepped.
pub fn tick(s: &mut State, t: &Tab, cfg: &Cfg, seed: u32) {
    let f = gi(s, FRAME);
    economy(s, t, cfg, seed, 0, f);
    economy(s, t, cfg, seed, 1, f);
    combat(s, t, seed, f);
    movement(s, t);
    si(s, FRAME, f + DT);
    let dead0 = have_mask(s, 0) == 0;
    let dead1 = have_mask(s, PW) == 0;
    s[RESULT] = if dead0 && !dead1 {
        2
    } else if dead1 && !dead0 {
        1
    } else if dead0 || f + DT >= MAX_FRAMES {
        3
    } else {
        0
    };
}

pub fn run(t: &Tab, cfg: &Cfg, seed: u32) -> State {
    let mut s = init(t, cfg, seed);
    while s[RESULT] == 0 {
        tick(&mut s, t, cfg, seed);
    }
    s
}
