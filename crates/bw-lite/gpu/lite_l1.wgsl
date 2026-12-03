// BW-lite L1 as native WGSL: a bit-exact port of `bw_lite::{lane_act, lane_sep, lane_damage, lane_react}`
// (crates/bw-lite/src/lib.rs). Template: the host replaces {{G}} (games per workgroup) and {{WG}} (= 32 * G).
//
// SRAM layout. Every per-unit field lives in lane-private registers (`u_*`). Cross-lane reads in the four phases only
// ever touch pixel positions (`x >> 8`), alive, owner, type, speed, heading and the transient `hsrc`, so the shared
// (workgroup) state per lane is four u32 words:
//   s_pos   start-of-frame (and end-of-frame) pixel position, x | y << 16 (signed 16-bit halves)
//   s_apos  post-act pixel position (read by separation)
//   s_meta  alive | owner << 1 | ty << 2 | hd << 5 | (hsrc + 1) << 13 | sp << 19
//   s_ev    the lane's two hit events, 16 bits each: (tgt + 1) | w << 6 | stage << 7 | shooter ty << 9; 0 = none
// = 512 B per game (+ 4 B per game done flag + 4 B per workgroup). The old rust-gpu kernel held two full `Unit`
// arrays and `[[Ev; 2]; 32]` per game: 2 * 32 * 156 + 32 * 48 = 11,520 B.
//
// Barriers per frame: act -> B1 -> sep -> B2 (uniform stop load) -> damage -> B3 -> react. Phases never write an
// array that another lane reads in the same phase: act reads s_pos/s_meta and writes s_apos/s_ev; sep reads
// s_apos/s_meta and writes s_pos; damage reads s_ev and writes s_meta; react reads s_pos/s_meta and writes nothing
// shared (auto is private).
//
// Game states: RUN; RESET (the next iteration loads the initial units: an idle iteration that writes the shared
// state, the episode starts at frame 0 on the iteration after); FROZEN (full-episode mode, finished); OFF (padding).

const G: u32 = {{G}}u;
const N: u32 = 32u;
const NONE: i32 = -1;
const IMAX: i32 = 2147483647;

const MODE_AMOVE: i32 = 0;
const MODE_ATTACK: i32 = 1;
const WK_NONE: i32 = 0;
const WK_MELEE: i32 = 1;
const WK_APPEAR: i32 = 2;
const WK_FLY: i32 = 3;
const WK_BOUNCE: i32 = 4;
const DT_NONE: i32 = 0;
const DT_EXPLOSIVE: i32 = 1;
const DT_CONCUSSIVE: i32 = 2;
const DT_IGNORE_ARMOR: i32 = 4;

const ST_RUN: u32 = 0u;
const ST_RESET: u32 = 1u;
const ST_FROZEN: u32 = 2u;
const ST_OFF: u32 = 3u;

// persisted per-lane state words (K-step mode), field-major: state[f * lanes + game * 32 + j]
const NS: u32 = 35u;
// `bw_lite::Unit` (repr(C), 39 x i32) offsets in the init template
const UNIT_WORDS: u32 = 39u;

struct Weap { kind: i32, dmg: i32, dtype: i32, cooldown: i32, min_range: i32, max_range: i32, t_dmg: i32, t_dmg_span: i32, t_lock: i32, speed: i32, acc: i32, t_init: i32, fwd: i32, hits: i32, angle: i32 }
struct Row { id: i32, hp: i32, shield: i32, has_shield: i32, armor: i32, size: i32, flying: i32, top: i32, acc: i32, turn: i32, mtype: i32, acq: i32, dl: i32, du: i32, dr: i32, dd: i32, w: array<Weap, 2> }
// `bw_lite::Tables` followed by OpenBW's DIRECTION_TABLE (256 x [x, y]) and TAN_TABLE
struct Tabs { rows: array<Row, 8>, dir: array<i32, 512>, tan: array<u32, 64> }

struct Params {
    n_games: u32, max_frames: i32, seed_base: u32, iters: u32,
    kmode: u32, nx: u32, pad0: u32, pad1: u32,
    sep_k: i32, air_k: i32, dmg_off: i32, fly_off: i32, fly_turn8: i32, miss: i32, retaliate: i32, walk_pct: i32,
    block: i32, block_slack: i32, bounce_first: i32, bounce_off: i32, hit_margin: i32, aoe: i32, aoe_r: i32,
    halt_range: i32, auto_latest: i32, hyst: i32, box_find: i32,
}

@group(0) @binding(0) var<storage, read> T: Tabs;
@group(0) @binding(1) var<uniform> P: Params;
@group(0) @binding(2) var<storage, read> init: array<i32>;
@group(0) @binding(3) var<storage, read_write> state: array<i32>;
// per game: frame, episode, game state, unused
@group(0) @binding(4) var<storage, read_write> hdr: array<i32>;
// per game: frames, survivors 0, survivors 1, survivor hp sum (fp8) of episode 0; episodes done; frames simulated
@group(0) @binding(5) var<storage, read_write> outb: array<atomic<i32>>;

var<workgroup> s_pos: array<u32, {{WG}}>;
var<workgroup> s_apos: array<u32, {{WG}}>;
var<workgroup> s_meta: array<u32, {{WG}}>;
var<workgroup> s_ev: array<u32, {{WG}}>;
var<workgroup> s_done: array<u32, G>;
var<workgroup> s_stop: u32;

// ---- lane registers (one unit)
var<private> gb: u32; // this game's base index in the shared arrays
var<private> u_alive: i32;
var<private> u_owner: i32;
var<private> u_ty: i32;
var<private> u_x: i32;
var<private> u_y: i32;
var<private> u_hp: i32;
var<private> u_sh: i32;
var<private> u_sp: i32;
var<private> u_hd: i32;
var<private> u_mode: i32;
var<private> u_tgt: i32;
var<private> u_auto: i32;
var<private> u_gx: i32;
var<private> u_gy: i32;
var<private> u_nfire: i32;
var<private> u_lock: i32;
var<private> u_hdue: vec2<i32>;
var<private> u_htgt: vec2<i32>;
var<private> u_hst: vec2<i32>;
var<private> u_hw: vec2<i32>;
var<private> u_hprev: vec2<i32>;
var<private> u_hsrc: i32;
var<private> u_serial: i32;
var<private> u_ptimer: i32;
var<private> u_mtimer: i32;
var<private> u_moving: i32;
var<private> u_mx: i32;
var<private> u_my: i32;
var<private> u_rdir: i32;
var<private> u_rcnt: i32;
var<private> u_rinit: i32;

// ---------------------------------------------------------------------------------------------------------------
// packing

fn pk(x: i32, y: i32) -> u32 { return (bitcast<u32>(x) & 0xFFFFu) | (bitcast<u32>(y) << 16u); }
fn wx(w: u32) -> i32 { return bitcast<i32>(w << 16u) >> 16u; }
fn wy(w: u32) -> i32 { return bitcast<i32>(w) >> 16u; }
fn m_alive(m: u32) -> bool { return (m & 1u) != 0u; }
fn m_owner(m: u32) -> i32 { return i32((m >> 1u) & 1u); }
fn m_ty(m: u32) -> i32 { return i32((m >> 2u) & 7u); }
fn m_hd(m: u32) -> i32 { return i32((m >> 5u) & 255u); }
fn m_hsrc(m: u32) -> i32 { return i32((m >> 13u) & 63u) - 1; }
fn m_sp(m: u32) -> i32 { return i32(m >> 19u); }
fn own_meta() -> u32 {
    return u32(u_alive != 0) | (u32(u_owner) << 1u) | (u32(u_ty) << 2u) | (u32(u_hd & 255) << 5u) | (u32(u_hsrc + 1) << 13u) | (u32(u_sp) << 19u);
}
fn px(v: i32) -> i32 { return v >> 8u; }
fn own_pos() -> u32 { return pk(px(u_x), px(u_y)); }

// ---------------------------------------------------------------------------------------------------------------
// RNG and geometry (verbatim integer semantics: i32/u32 wrap, division truncates toward zero, >> is arithmetic)

fn fmix(x0: u32) -> u32 {
    var x = x0;
    x ^= x >> 16u;
    x *= 0x7feb352du;
    x ^= x >> 15u;
    x *= 0x846ca68bu;
    x ^= x >> 16u;
    return x;
}

fn rng(seed: u32, frame: i32, serial: i32, site: u32) -> u32 {
    let a = fmix(seed ^ (bitcast<u32>(frame) * 0x9E3779B1u));
    return fmix(a ^ (bitcast<u32>(serial) * 0x85EBCA6Bu) ^ (site * 0xC2B2AE35u));
}

fn xy_length(dx: i32, dy: i32) -> i32 {
    var x = bitcast<u32>(abs(dx));
    var y = bitcast<u32>(abs(dy));
    if (x < y) {
        let t = x;
        x = y;
        y = t;
    }
    if (x / 4u < y) {
        x = x - x / 16u + (y * 3u) / 8u - x / 64u + (y * 3u) / 256u;
    }
    return bitcast<i32>(x);
}

fn atan_dir(x: i32) -> i32 {
    let neg = x < 0;
    let uv = bitcast<u32>(select(x, -x, neg));
    var lo = 0u;
    var hi = 64u;
    while (lo < hi) {
        let mid = (lo + hi) / 2u;
        if (T.tan[mid] < uv) {
            lo = mid + 1u;
        } else {
            hi = mid;
        }
    }
    let r = i32(lo);
    return select(r, (-r) & 255, neg);
}

fn dir_of(dx: i32, dy: i32) -> i32 {
    if (dx == 0) {
        return select(128, 0, dy <= 0);
    }
    let q = bitcast<i32>(bitcast<u32>(dy) << 8u);
    let r = atan_dir(q / dx);
    return select((192 + r) & 255, (64 + r) & 255, dx > 0);
}

fn dir_err(a: i32, b: i32) -> i32 {
    let d = (a - b) & 255;
    return select(d, 256 - d, d > 128);
}

fn clampi(v: i32, lo: i32, hi: i32) -> i32 {
    if (v < lo) { return lo; }
    if (v > hi) { return hi; }
    return v;
}

// units_distance between type ta at pixel (ax, ay) and type tb at (bx, by)
fn edist(ta: i32, ax: i32, ay: i32, tb: i32, bx: i32, by: i32) -> i32 {
    let afx = ax - T.rows[ta].dl;
    let atx = ax + T.rows[ta].dr + 1;
    let afy = ay - T.rows[ta].du;
    let aty = ay + T.rows[ta].dd + 1;
    let bfx = bx - T.rows[tb].dl;
    let btx = bx + T.rows[tb].dr + 1;
    let bfy = by - T.rows[tb].du;
    let bty = by + T.rows[tb].dd + 1;
    var dx = 0;
    if (afx > btx) { dx = afx - btx; } else if (bfx > atx) { dx = bfx - atx; }
    var dy = 0;
    if (afy > bty) { dy = afy - bty; } else if (bfy > aty) { dy = bfy - aty; }
    return xy_length(dx, dy);
}

fn box_in_square(ty: i32, ox: i32, oy: i32, cx: i32, cy: i32, r: i32) -> bool {
    return ox - T.rows[ty].dl < cx + r && ox + T.rows[ty].dr + 1 > cx - r && oy - T.rows[ty].du < cy + r && oy + T.rows[ty].dd + 1 > cy - r;
}

fn wsel(me_ty: i32, tg_ty: i32) -> i32 {
    let w = select(0, 1, T.rows[tg_ty].flying != 0);
    return select(w, -1, T.rows[me_ty].w[w].kind == WK_NONE);
}

fn flight_frames(ty: i32, wi: i32, need0: i32) -> i32 {
    let need = need0 * 256;
    let acc = T.rows[ty].w[wi].acc;
    let speed = T.rows[ty].w[wi].speed;
    var cov = 0;
    var sp = 0;
    var k = 0;
    while (cov < need && k < 64) {
        k += 1;
        sp += acc;
        if (sp > speed) { sp = speed; }
        cov += sp;
    }
    return k;
}

fn halt_px(ty: i32, sp: i32) -> i32 {
    let acc = T.rows[ty].acc;
    if (T.rows[ty].mtype != 0 || sp == 0 || acc == 0) { return 0; }
    return (((sp * sp) / acc) / 2) >> 8u;
}

// ---------------------------------------------------------------------------------------------------------------
// Target selection. "me" is always this lane's registers; peers come from s_pos / s_meta.

fn nearest_enemy() -> i32 {
    let acq = T.rows[u_ty].acq * 32;
    let mx = px(u_x);
    let my = px(u_y);
    var best = NONE;
    var bs = IMAX;
    var bx = IMAX;
    for (var k = 0u; k < N; k++) {
        let m = s_meta[gb + k];
        if (m_alive(m) && m_owner(m) != u_owner) {
            let oty = m_ty(m);
            if (wsel(u_ty, oty) >= 0) {
                let w = s_pos[gb + k];
                let ox = wx(w);
                let oy = wy(w);
                if (edist(u_ty, mx, my, oty, ox, oy) <= acq) {
                    let sc = xy_length(ox - mx, oy - my);
                    let left = ox - T.rows[oty].dl;
                    if (sc < bs || (sc == bs && left <= bx)) {
                        bs = sc;
                        bx = left;
                        best = i32(k);
                    }
                }
            }
        }
    }
    return best;
}

fn move_range_k(m: u32) -> i32 {
    if (P.halt_range == 0) { return 0; }
    if (u_sp == 0) { return 0; }
    if (m_sp(m) != 0 && dir_err(m_hd(m), u_hd) <= 32) { return 0; }
    return halt_px(u_ty, u_sp);
}

fn in_move_range(k: i32) -> bool {
    let m = s_meta[gb + u32(k)];
    let tty = m_ty(m);
    let wi = wsel(u_ty, tty);
    if (wi < 0) { return false; }
    let w = s_pos[gb + u32(k)];
    let d = edist(u_ty, px(u_x), px(u_y), tty, wx(w), wy(w));
    let minr = T.rows[u_ty].w[wi].min_range;
    if (minr != 0 && d <= minr) { return false; }
    return d <= T.rows[u_ty].w[wi].max_range + move_range_k(m);
}

fn should_change(old: i32, nw: i32) -> bool {
    if (old == nw) { return false; }
    if (old < 0 || P.auto_latest != 0) { return true; }
    let o = s_meta[gb + u32(old)];
    if (!m_alive(o) || wsel(u_ty, m_ty(o)) < 0) { return true; }
    return in_move_range(nw) && !in_move_range(old);
}

// ---------------------------------------------------------------------------------------------------------------
// Phase A: act

fn turn_limit() -> i32 {
    let r = T.rows[u_ty].turn;
    return select(r * P.fly_turn8 / 8, r, T.rows[u_ty].mtype == 2);
}

fn move_toward(gx: i32, gy: i32) {
    let want = dir_of(gx - px(u_x), gy - px(u_y));
    let tl = turn_limit();
    let err = ((want - u_hd + 128) & 255) - 128;
    u_hd = (u_hd + clampi(err, -tl, tl)) & 255;
    if (T.rows[u_ty].mtype == 2) {
        u_sp = select(0, T.rows[u_ty].top * P.walk_pct / 100, dir_err(want, u_hd) < 32);
    } else {
        u_sp = clampi(u_sp + T.rows[u_ty].acc, 0, T.rows[u_ty].top);
    }
}

fn stop_unit() {
    let acc = T.rows[u_ty].acc;
    if (T.rows[u_ty].mtype == 2) {
        u_sp = 0;
    } else {
        u_sp = select(0, u_sp - acc, u_sp > acc);
    }
}

fn face(gx: i32, gy: i32) {
    let want = dir_of(gx - px(u_x), gy - px(u_y));
    let tl = T.rows[u_ty].turn;
    let err = ((want - u_hd + 128) & 255) - 128;
    u_hd = (u_hd + clampi(err, -tl, tl)) & 255;
}

fn advance() {
    let h = u32(u_hd & 255);
    u_x += (T.dir[2u * h] * u_sp) >> 8u;
    u_y += (T.dir[2u * h + 1u] * u_sp) >> 8u;
}

// `apply_repulse_field` (Theta.air_k); (sx, sy) = this lane's start-of-frame pixel position
fn air_repulse(sx: i32, sy: i32, f: i32, seed: u32) {
    let cx = sx / 48;
    let cy = sy / 48;
    var strength = 0;
    for (var m = 0u; m < N; m++) {
        let mm = s_meta[gb + m];
        let w = s_pos[gb + m];
        if (m_alive(mm) && T.rows[m_ty(mm)].flying != 0 && wx(w) / 48 == cx && wy(w) / 48 == cy) {
            strength += 1;
        }
    }
    if (strength <= 1) {
        u_rcnt = 0;
        return;
    }
    if (u_rinit == 0) {
        u_rdir = i32(rng(seed, f, u_serial, 200u) & 255u);
        u_rinit = 1;
        u_rcnt = 0;
    }
    if (u_rcnt > 0) {
        u_rcnt -= 1;
    } else {
        u_rcnt = 7;
        if (u_moving != 0) {
            let td = dir_of(u_mx - px(u_x), u_my - px(u_y));
            let idx = (u_rdir - td) & 255;
            let v = (idx % 32) + select(-64, 32, idx < 128);
            u_rdir = (td + v) & 255;
        }
    }
    let h = u32(u_rdir & 255);
    var rx = T.dir[2u * h] / 2;
    var ry = T.dir[2u * h + 1u] / 2;
    if (u_moving == 0) {
        let mm = strength / 4 + 1;
        rx = rx * mm / 2;
        ry = ry * mm / 2;
    }
    u_x += rx;
    u_y += ry;
}

// Returns the lane's packed hit events.
fn lane_act(j: u32, f: i32, seed: u32) -> u32 {
    var evw = 0u;
    u_hsrc = NONE;
    // ---- pending hits (bullets outlive their owner; bounces need a living owner)
    for (var k = 0u; k < 2u; k++) {
        if (u_hdue[k] == f) {
            let wi = u_hw[k];
            let kind = T.rows[u_ty].w[wi].kind;
            let stage = u_hst[k];
            let tg = u_htgt[k];
            let miss = stage == 0 && P.miss != 0 && kind != WK_MELEE && (rng(seed, f, u_serial, 8u + k) & 255u) == 0u;
            if (!miss) {
                // a missed event deals nothing and sets no hsrc in lane_damage, so it is simply not emitted
                evw |= (u32(tg + 1) | (u32(wi) << 6u) | (u32(stage) << 7u) | (u32(u_ty) << 9u)) << (16u * k);
            }
            u_hdue[k] = -1;
            if (kind == WK_BOUNCE && stage < 2 && u_alive != 0 && !miss) {
                let tw = s_pos[gb + u32(tg)];
                let tpx = wx(tw);
                let tpy = wy(tw);
                var nb = NONE;
                var bd = IMAX;
                var bkey = IMAX;
                var bdist = 0;
                let from_x = tpx - 96;
                for (var m = 0u; m < N; m++) {
                    let mm = s_meta[gb + m];
                    let oty = m_ty(mm);
                    if (m_alive(mm) && m_owner(mm) != u_owner && i32(m) != tg && i32(m) != u_hprev[k] && wsel(u_ty, oty) >= 0) {
                        let ow = s_pos[gb + m];
                        let ox = wx(ow);
                        let oy = wy(ow);
                        let dx = abs(ox - tpx);
                        let dy = abs(oy - tpy);
                        var inside = dx <= 96 && dy <= 96;
                        if (P.box_find != 0) { inside = box_in_square(oty, ox, oy, tpx, tpy, 96); }
                        if (inside) {
                            let d = xy_length(dx, dy);
                            let left = ox - T.rows[oty].dl;
                            let key = select(ox + T.rows[oty].dr + 1, left, left >= from_x);
                            if (P.bounce_first != 0) {
                                if (key < bkey) {
                                    bkey = key;
                                    bdist = d;
                                    nb = i32(m);
                                }
                            } else if (d < bd) {
                                bd = d;
                                bdist = d;
                                nb = i32(m);
                            }
                        }
                    }
                }
                if (nb >= 0) {
                    let speed = T.rows[u_ty].w[wi].speed;
                    let fl = select(0, (bdist * 256 + speed - 1) / speed, speed > 0);
                    u_hdue[k] = f + select(fl, 1, fl < 1);
                    u_hprev[k] = tg;
                    u_htgt[k] = nb;
                    u_hst[k] = stage + 1;
                }
            }
        }
    }
    if (u_alive == 0) {
        return evw;
    }
    if (u_tgt >= 0 && !m_alive(s_meta[gb + u32(u_tgt)])) {
        u_tgt = NONE;
    }
    if (u_auto >= 0 && !m_alive(s_meta[gb + u32(u_auto)])) {
        u_auto = NONE;
    }
    let attacking = u_mode == MODE_ATTACK;
    let locked = f < u_lock;
    if (u_mtimer > 0) {
        u_mtimer -= 1;
    }
    var execute = false;
    if (u_ptimer == 0) {
        execute = true;
        u_ptimer = 8;
    } else {
        u_ptimer -= 1;
    }
    if (execute && !attacking) {
        // ---- AttackMove
        var nt = NONE;
        if (u_auto >= 0) {
            nt = u_auto;
            u_auto = NONE;
        } else if (u_mtimer == 0) {
            u_mtimer = 15;
            nt = nearest_enemy();
        }
        if (nt >= 0) {
            u_tgt = nt;
            u_mode = MODE_ATTACK;
            u_auto = NONE;
            u_moving = 0;
            u_ptimer = 0;
        } else {
            u_moving = 1;
            u_mx = u_gx;
            u_my = u_gy;
        }
    } else if (execute) {
        // ---- AttackUnit (attack_unit_reacquire_target)
        var tg = u_tgt;
        var prio = 2;
        if (tg >= 0) {
            if (wsel(u_ty, m_ty(s_meta[gb + u32(tg)])) >= 0) {
                prio = select(1, 0, in_move_range(tg));
            } else {
                tg = NONE;
            }
        }
        if (prio != 0 && u_auto >= 0) {
            let am = s_meta[gb + u32(u_auto)];
            if (m_alive(am) && wsel(u_ty, m_ty(am)) >= 0) {
                let pa = select(1, 0, in_move_range(u_auto));
                if (pa < prio) {
                    prio = pa;
                    tg = u_auto;
                }
            } else {
                u_auto = NONE;
            }
        }
        if (prio != 0) {
            let nt = nearest_enemy();
            if (nt >= 0) {
                tg = nt;
            }
        }
        u_tgt = tg;
        if (tg < 0) {
            u_mode = MODE_AMOVE;
            u_auto = NONE;
            u_moving = 0;
            u_ptimer = 0;
        } else {
            let om = s_meta[gb + u32(tg)];
            let ow = s_pos[gb + u32(tg)];
            let oty = m_ty(om);
            let wi = wsel(u_ty, oty);
            let d = edist(u_ty, px(u_x), px(u_y), oty, wx(ow), wy(ow));
            let max_range = T.rows[u_ty].w[wi].max_range;
            let min_range = T.rows[u_ty].w[wi].min_range;
            let out = d > max_range + move_range_k(om) + select(0, P.hyst, u_moving == 0);
            u_mx = wx(ow);
            u_my = wy(ow);
            u_moving = select(0, 1, out);
            // ---- fire (attack_unit_fire_weapon)
            if (f < u_nfire) {
                let cd = u_nfire - f;
                if (u_ptimer > cd - 1) { u_ptimer = cd - 1; }
            } else if (f >= u_lock) {
                let want = dir_of(u_mx - px(u_x), u_my - px(u_y));
                let faced = dir_err(want, u_hd) <= T.rows[u_ty].w[wi].angle;
                let in_rng = d <= max_range && (min_range == 0 || d >= min_range);
                if (in_rng && !faced) {
                    u_ptimer = 0;
                } else if (in_rng) {
                    let jit = i32(rng(seed, f, u_serial, 0u) & 3u);
                    u_nfire = f + T.rows[u_ty].w[wi].cooldown + jit - 1;
                    u_lock = f + T.rows[u_ty].w[wi].t_lock;
                    let tspan = T.rows[u_ty].w[wi].t_dmg_span;
                    var span = 0;
                    if (tspan > 0) { span = i32(rng(seed, f, u_serial, 1u) % (u32(tspan) + 1u)); }
                    let kind = T.rows[u_ty].w[wi].kind;
                    var fl = 0;
                    if (kind == WK_FLY || kind == WK_BOUNCE) {
                        let half = (T.rows[u_ty].dl + T.rows[u_ty].dr + 1) / 2;
                        let v = d + half - T.rows[u_ty].w[wi].fwd;
                        let need = select(0, v + P.hit_margin, v > 0);
                        fl = T.rows[u_ty].w[wi].t_init + flight_frames(u_ty, wi, need) + P.fly_off + select(0, P.bounce_off, kind == WK_BOUNCE);
                    } else if (kind == WK_APPEAR) {
                        fl = T.rows[u_ty].w[wi].t_init;
                    }
                    let due = f + T.rows[u_ty].w[wi].t_dmg + P.dmg_off + span + select(fl, 0, fl < 0);
                    var slot = 2u;
                    if (u_hdue[0] < 0) { slot = 0u; } else if (u_hdue[1] < 0) { slot = 1u; }
                    if (slot < 2u) {
                        u_hdue[slot] = select(due, f + 1, due <= f);
                        u_htgt[slot] = tg;
                        u_hst[slot] = 0;
                        u_hw[slot] = wi;
                        u_hprev[slot] = NONE;
                    }
                    let cd = u_nfire - f;
                    if (u_ptimer > cd - 1) { u_ptimer = cd - 1; }
                }
            }
        }
    }
    // ---- motion
    if (locked) {
        stop_unit();
    } else if (u_moving != 0) {
        move_toward(u_mx, u_my);
    } else {
        stop_unit();
        if (u_mode == MODE_ATTACK) {
            face(u_mx, u_my);
        }
    }
    let ox = u_x;
    let oy = u_y;
    advance();
    let flying = T.rows[u_ty].flying != 0;
    if (flying && P.air_k != 0) {
        air_repulse(px(ox), px(oy), f, seed);
    }
    if (P.block != 0 && !flying && (u_x != ox || u_y != oy)) {
        let mpx = px(u_x);
        let mpy = px(u_y);
        let wr = T.rows[u_ty].dl + T.rows[u_ty].dr + 1;
        let hr = T.rows[u_ty].du + T.rows[u_ty].dd + 1;
        for (var m = 0u; m < N; m++) {
            let mm = s_meta[gb + m];
            if (m != j && m_alive(mm)) {
                let oty = m_ty(mm);
                if (T.rows[oty].flying == 0) {
                    let hx = (wr + T.rows[oty].dl + T.rows[oty].dr + 1) / 2;
                    let hy = (hr + T.rows[oty].du + T.rows[oty].dd + 1) / 2;
                    let w = s_pos[gb + m];
                    if (abs(mpx - wx(w)) < hx - P.block_slack && abs(mpy - wy(w)) < hy - P.block_slack) {
                        u_x = ox;
                        u_y = oy;
                        u_sp = 0;
                        break;
                    }
                }
            }
        }
    }
    return evw;
}

// ---------------------------------------------------------------------------------------------------------------
// Phase S: separation (reads post-act positions s_apos)

fn lane_sep(j: u32) -> vec2<i32> {
    if (u_alive == 0) { return vec2<i32>(0, 0); }
    if (T.rows[u_ty].flying != 0) { return vec2<i32>(0, 0); }
    let k = P.sep_k;
    if (k == 0) { return vec2<i32>(0, 0); }
    let mx = px(u_x);
    let my = px(u_y);
    let wr = T.rows[u_ty].dl + T.rows[u_ty].dr + 1;
    let hr = T.rows[u_ty].du + T.rows[u_ty].dd + 1;
    var acc = vec2<i32>(0, 0);
    for (var m = 0u; m < N; m++) {
        let mm = s_meta[gb + m];
        let oty = m_ty(mm);
        if (m != j && m_alive(mm) && T.rows[oty].flying == 0) {
            let hx = (wr + T.rows[oty].dl + T.rows[oty].dr + 1) / 2;
            let hy = (hr + T.rows[oty].du + T.rows[oty].dd + 1) / 2;
            let w = s_apos[gb + m];
            let ddx = mx - wx(w);
            let ddy = my - wy(w);
            let ovx = hx - abs(ddx);
            let ovy = hy - abs(ddy);
            if (ovx > 0 && ovy > 0) {
                let tie = select(1, -1, j < m);
                if (ovx < ovy) {
                    let sgn = select(select(tie, -1, ddx < 0), 1, ddx > 0);
                    acc.x += sgn * ovx * k / 2;
                } else {
                    let sgn = select(select(tie, -1, ddy < 0), 1, ddy > 0);
                    acc.y += sgn * ovy * k / 2;
                }
            }
        }
    }
    return acc;
}

// ---------------------------------------------------------------------------------------------------------------
// Phase D: damage (weapon_deal_damage, verbatim fp8 arithmetic)

fn fp_mul(a: i32, b: i32) -> i32 { return (a * b) >> 8u; }

fn lane_damage(j: u32) {
    u_hsrc = NONE;
    if (u_alive == 0) { return; }
    let armor = T.rows[u_ty].armor * 256;
    let size = T.rows[u_ty].size;
    let has_shield = T.rows[u_ty].has_shield != 0;
    for (var s = 0u; s < N; s++) {
        let ew = s_ev[gb + s];
        for (var k = 0u; k < 2u; k++) {
            let e = (ew >> (16u * k)) & 0xFFFFu;
            if (e != 0u && (e & 63u) == j + 1u && u_alive != 0) {
                let wi = i32((e >> 6u) & 1u);
                let stage = (e >> 7u) & 3u;
                let sty = i32((e >> 9u) & 7u);
                let div = select(select(9, 3, stage == 1u), 1, stage == 0u);
                let dtype = T.rows[sty].w[wi].dtype;
                var damage = T.rows[sty].w[wi].dmg / div;
                if (damage < 128) { damage = 128; }
                var sd = 0;
                if (has_shield && u_sh >= 256) {
                    sd = select(damage, u_sh, damage > u_sh);
                    damage -= sd;
                }
                if (dtype != DT_IGNORE_ARMOR) {
                    damage = select(0, damage - armor, damage > armor);
                }
                if (dtype == DT_NONE) {
                    damage = 0;
                } else if (dtype == DT_EXPLOSIVE) {
                    if (size == 0) { damage = 0; } else if (size == 1) { damage = fp_mul(damage, 128); } else if (size == 2) { damage = fp_mul(damage, 192); }
                } else if (dtype == DT_CONCUSSIVE) {
                    if (size == 0) { damage = 0; } else if (size == 2) { damage = fp_mul(damage, 128); } else if (size == 3) { damage = fp_mul(damage, 64); }
                }
                if (sd == 0 && damage < 128) { damage = 128; }
                u_hsrc = i32(s);
                if (sd != 0) { u_sh -= sd; }
                if (damage < u_hp) {
                    u_hp -= damage;
                } else {
                    u_hp = 0;
                    u_alive = 0;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Phase R: retaliation (reads final s_pos / s_meta)

fn lane_react(j: u32) -> i32 {
    var a = u_auto;
    if (P.retaliate == 0 || u_alive == 0) { return a; }
    let mx = px(u_x);
    let my = px(u_y);
    for (var q = 0u; q < N; q++) {
        let mq = s_meta[gb + q];
        let src = m_hsrc(mq);
        if (src >= 0 && m_alive(mq)) {
            let ms = s_meta[gb + u32(src)];
            if (m_owner(ms) != u_owner) {
                var near = q == j;
                if (!near && P.aoe != 0 && m_owner(mq) == u_owner) {
                    let w = s_pos[gb + q];
                    if (P.box_find != 0) {
                        near = box_in_square(u_ty, mx, my, wx(w), wy(w), P.aoe_r);
                    } else {
                        near = abs(wx(w) - mx) <= P.aoe_r && abs(wy(w) - my) <= P.aoe_r;
                    }
                }
                if (near && wsel(u_ty, m_ty(ms)) >= 0 && m_alive(ms)) {
                    if (should_change(a, src)) {
                        a = src;
                    }
                }
            }
        }
    }
    return a;
}

// ---------------------------------------------------------------------------------------------------------------
// state movement

fn load_init(j: u32) {
    let b = j * UNIT_WORDS;
    u_alive = init[b + 0u];
    u_owner = init[b + 1u];
    u_ty = init[b + 2u];
    u_x = init[b + 3u];
    u_y = init[b + 4u];
    u_hp = init[b + 5u];
    u_sh = init[b + 6u];
    u_sp = init[b + 7u];
    u_hd = init[b + 8u];
    u_mode = init[b + 9u];
    u_tgt = init[b + 10u];
    u_auto = init[b + 11u];
    u_gx = init[b + 12u];
    u_gy = init[b + 13u];
    u_nfire = init[b + 14u];
    u_lock = init[b + 15u];
    u_hdue = vec2<i32>(init[b + 16u], init[b + 17u]);
    u_htgt = vec2<i32>(init[b + 18u], init[b + 19u]);
    u_hst = vec2<i32>(init[b + 20u], init[b + 21u]);
    u_hw = vec2<i32>(init[b + 22u], init[b + 23u]);
    u_hprev = vec2<i32>(init[b + 24u], init[b + 25u]);
    u_hsrc = NONE;
    // 27 dead_f, 29 ovf, 38 path: debug-only fields, not simulated here
    u_serial = init[b + 28u];
    u_ptimer = init[b + 30u];
    u_mtimer = init[b + 31u];
    u_moving = init[b + 32u];
    u_mx = init[b + 33u];
    u_my = init[b + 34u];
    u_rdir = init[b + 35u];
    u_rcnt = init[b + 36u];
    u_rinit = init[b + 37u];
}

fn st_get(f: u32, i: u32, lanes: u32) -> i32 { return state[f * lanes + i]; }

fn load_state(i: u32, lanes: u32) {
    u_alive = st_get(0u, i, lanes);
    u_owner = st_get(1u, i, lanes);
    u_ty = st_get(2u, i, lanes);
    u_x = st_get(3u, i, lanes);
    u_y = st_get(4u, i, lanes);
    u_hp = st_get(5u, i, lanes);
    u_sh = st_get(6u, i, lanes);
    u_sp = st_get(7u, i, lanes);
    u_hd = st_get(8u, i, lanes);
    u_mode = st_get(9u, i, lanes);
    u_tgt = st_get(10u, i, lanes);
    u_auto = st_get(11u, i, lanes);
    u_gx = st_get(12u, i, lanes);
    u_gy = st_get(13u, i, lanes);
    u_nfire = st_get(14u, i, lanes);
    u_lock = st_get(15u, i, lanes);
    u_hdue = vec2<i32>(st_get(16u, i, lanes), st_get(17u, i, lanes));
    u_htgt = vec2<i32>(st_get(18u, i, lanes), st_get(19u, i, lanes));
    u_hst = vec2<i32>(st_get(20u, i, lanes), st_get(21u, i, lanes));
    u_hw = vec2<i32>(st_get(22u, i, lanes), st_get(23u, i, lanes));
    u_hprev = vec2<i32>(st_get(24u, i, lanes), st_get(25u, i, lanes));
    u_serial = st_get(26u, i, lanes);
    u_ptimer = st_get(27u, i, lanes);
    u_mtimer = st_get(28u, i, lanes);
    u_moving = st_get(29u, i, lanes);
    u_mx = st_get(30u, i, lanes);
    u_my = st_get(31u, i, lanes);
    u_rdir = st_get(32u, i, lanes);
    u_rcnt = st_get(33u, i, lanes);
    u_rinit = st_get(34u, i, lanes);
    u_hsrc = NONE;
}

fn store_state(i: u32, lanes: u32) {
    state[0u * lanes + i] = u_alive;
    state[1u * lanes + i] = u_owner;
    state[2u * lanes + i] = u_ty;
    state[3u * lanes + i] = u_x;
    state[4u * lanes + i] = u_y;
    state[5u * lanes + i] = u_hp;
    state[6u * lanes + i] = u_sh;
    state[7u * lanes + i] = u_sp;
    state[8u * lanes + i] = u_hd;
    state[9u * lanes + i] = u_mode;
    state[10u * lanes + i] = u_tgt;
    state[11u * lanes + i] = u_auto;
    state[12u * lanes + i] = u_gx;
    state[13u * lanes + i] = u_gy;
    state[14u * lanes + i] = u_nfire;
    state[15u * lanes + i] = u_lock;
    state[16u * lanes + i] = u_hdue.x;
    state[17u * lanes + i] = u_hdue.y;
    state[18u * lanes + i] = u_htgt.x;
    state[19u * lanes + i] = u_htgt.y;
    state[20u * lanes + i] = u_hst.x;
    state[21u * lanes + i] = u_hst.y;
    state[22u * lanes + i] = u_hw.x;
    state[23u * lanes + i] = u_hw.y;
    state[24u * lanes + i] = u_hprev.x;
    state[25u * lanes + i] = u_hprev.y;
    state[26u * lanes + i] = u_serial;
    state[27u * lanes + i] = u_ptimer;
    state[28u * lanes + i] = u_mtimer;
    state[29u * lanes + i] = u_moving;
    state[30u * lanes + i] = u_mx;
    state[31u * lanes + i] = u_my;
    state[32u * lanes + i] = u_rdir;
    state[33u * lanes + i] = u_rcnt;
    state[34u * lanes + i] = u_rinit;
}

fn game_seed(game: u32, ep: i32) -> u32 {
    return P.seed_base + game + bitcast<u32>(ep) * P.n_games;
}

// ---------------------------------------------------------------------------------------------------------------

@compute @workgroup_size({{WG}})
fn lite_l1(@builtin(local_invocation_index) li: u32, @builtin(workgroup_id) wid: vec3<u32>) {
    let gl = li / N;
    let j = li % N;
    gb = gl * N;
    let game = (wid.y * P.nx + wid.x) * G + gl;
    let in_batch = game < P.n_games;
    let lanes = P.n_games * N;
    let kmode = P.kmode != 0u;
    var st = ST_OFF;
    var gf = 0;
    var ep = 0;
    var sim = 0;
    if (in_batch) {
        st = ST_RESET; // full-episode mode: every game starts with the reset iteration
        if (kmode) {
            gf = hdr[game * 4u];
            ep = hdr[game * 4u + 1u];
            st = u32(hdr[game * 4u + 2u]);
            if (st == ST_RUN) {
                load_state(game * N + j, lanes);
                s_pos[gb + j] = own_pos();
                s_meta[gb + j] = own_meta();
            }
        }
    }
    var seed = game_seed(game, ep);
    if (j == 0u) {
        s_done[gl] = select(1u, 0u, in_batch);
    }
    if (li == 0u) {
        s_stop = 0u;
    }
    workgroupBarrier();
    for (var it = 0u; it < P.iters; it++) {
        // A: reads s_pos, s_meta; writes s_apos, s_ev
        if (st == ST_RUN) {
            let evw = lane_act(j, gf, seed);
            s_apos[gb + j] = own_pos();
            s_ev[gb + j] = evw;
        } else if (st == ST_RESET) {
            load_init(j);
            gf = 0;
            seed = game_seed(game, ep);
        }
        workgroupBarrier();
        if (li == 0u) {
            var all = 1u;
            for (var g = 0u; g < G; g++) {
                all &= s_done[g];
            }
            s_stop = all;
        }
        // S: reads s_apos, s_meta; writes s_pos
        if (st == ST_RUN) {
            let d = lane_sep(j);
            u_x += d.x;
            u_y += d.y;
        }
        if (st == ST_RUN || st == ST_RESET) {
            s_pos[gb + j] = own_pos();
        }
        if (workgroupUniformLoad(&s_stop) != 0u) {
            break;
        }
        // D: reads s_ev; writes s_meta
        if (st == ST_RUN) {
            lane_damage(j);
        }
        if (st == ST_RUN || st == ST_RESET) {
            s_meta[gb + j] = own_meta();
        }
        workgroupBarrier();
        // R: reads s_pos, s_meta
        if (st == ST_RUN) {
            u_auto = lane_react(j);
            gf += 1;
            sim += 1;
            var c0 = 0;
            var c1 = 0;
            for (var q = 0u; q < N; q++) {
                let m = s_meta[gb + q];
                if (m_alive(m)) {
                    if (m_owner(m) == 0) { c0 += 1; } else { c1 += 1; }
                }
            }
            if (c0 == 0 || c1 == 0 || gf >= P.max_frames) {
                if (ep == 0) {
                    let o = game * 8u;
                    if (j == 0u) {
                        atomicStore(&outb[o], gf);
                        atomicStore(&outb[o + 1u], c0);
                        atomicStore(&outb[o + 2u], c1);
                    }
                    if (u_alive != 0) {
                        atomicAdd(&outb[o + 3u], u_hp);
                    }
                }
                ep += 1;
                if (kmode) {
                    st = ST_RESET;
                } else {
                    st = ST_FROZEN;
                    if (j == 0u) {
                        s_done[gl] = 1u;
                    }
                }
            }
        } else if (st == ST_RESET) {
            st = ST_RUN;
        }
    }
    if (in_batch) {
        if (kmode && st == ST_RUN) {
            store_state(game * N + j, lanes);
        }
        if (j == 0u) {
            if (kmode) {
                hdr[game * 4u] = gf;
                hdr[game * 4u + 1u] = ep;
                hdr[game * 4u + 2u] = i32(st);
            }
            atomicStore(&outb[game * 8u + 4u], ep);
            atomicAdd(&outb[game * 8u + 5u], sim);
        }
    }
}
