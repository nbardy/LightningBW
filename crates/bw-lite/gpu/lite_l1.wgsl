// BW-lite L1 as native WGSL, v2: a bit-exact port of `bw_lite::{lane_act, lane_sep, lane_damage, lane_react}`
// (crates/bw-lite/src/lib.rs). Template: the host replaces {{G}} (games per workgroup) and {{WG}} (= 32 * G).
// Requires wgpu `SUBGROUP` + `SUBGROUP_BARRIER` and a subgroup size of 32 (Apple simdgroup); the kernel reports its
// subgroup size in out word 6 and the host rejects anything but 32.
//
// One game = one subgroup (32 lanes = 32 unit slots). Lanes of a game only ever talk to each other, so every
// synchronisation is a `subgroupBarrier` and every game loops independently: no workgroup barrier, no stop flag.
//
// Subgroup-uniform masks (registers, one bit per lane, built by `subgroupBallot`):
//   own1  owner == 1          (static: the init template is the same for every game and episode)
//   flym  type is flying       (static)
//   am    alive                (after every damage phase and every reset)
//   evm   lane emitted a hit event this frame;  hm  lane is alive and was hit this frame (`hsrc >= 0`)
// Every O(32) scan iterates only the set bits of the relevant mask, in ascending lane order (so first/last-wins
// tie-breaks are unchanged); damage is skipped when evm == 0, retaliation when hm == 0, separation unless two ground
// units are alive, and the end-of-episode test is two popcounts. `nearest_enemy` runs across lanes instead of over
// candidates (`nearest_all`: each candidate lane scores itself, three subgroup reductions pick the winner).
//
// Workgroup memory per lane (5 words = 640 B per game):
//   s_pos   start/end-of-frame pixel position, x | y << 16 (signed 16-bit halves)
//   s_apos  post-act pixel position (separation input; written only when separation runs)
//   s_meta  = the lane's u_f word: alive | owner << 1 | ty << 2 | hd << 5 | (hsrc + 1) << 13 | sp << 19
//   s_ev    the lane's two hit events, 16 bits each: (tgt + 1) | w << 6 | stage << 7 | shooter ty << 9; 0 = none
//   s_dim   static bounding box dl | du << 8 | dr << 16 | dd << 24 (written once; separation reads it instead of
//           s_meta, so damage may rewrite s_meta without a barrier after separation)
//
// Frame: act -> SB1 -> [sep] -> write s_pos, damage, write s_meta, ballots -> SB2 -> react.
//   act    reads s_pos, s_meta, s_dim        writes s_apos, s_ev
//   sep    reads s_apos, s_dim               (registers only)
//   damage reads s_ev                        writes s_pos, s_meta (own slot; nobody reads them before SB2)
//   react  reads s_pos, s_meta               writes nothing shared
//
// Game states: RUN; RESET (the iteration loads the initial units; the episode starts at frame 0 on the next
// iteration); FROZEN (full-episode mode, finished); OFF (padding).

const G: u32 = {{G}}u;
const N: u32 = 32u;
const NONE: i32 = -1;
const IMAX: i32 = 2147483647;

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

// persisted per-lane state words (K-step mode), field-major: state[f * lanes + game * 32 + j]
const NS: u32 = 11u;
// `bw_lite::Unit` (repr(C), 39 x i32) offsets in the init template
const UNIT_WORDS: u32 = 39u;

// Tables in the uniform (constant) address space. Each `bw_lite::TypeRow` is padded by the host to 48 words =
// 12 vec4: words 0..15 the scalars (dims dl, du, dr, dd = vec4 3), then weapon w at vec4 4 + 4 w (15 fields + pad).
// dir: OpenBW DIRECTION_TABLE as (x[2i], y[2i], x[2i+1], y[2i+1]); tan: TAN_TABLE.
struct Tabs { rows: array<vec4<i32>, 96>, dir: array<vec4<i32>, 128>, tan: array<vec4<u32>, 16> }
const R_ARMOR: u32 = 4u;
const R_SIZE: u32 = 5u;
const R_HAS_SHIELD: u32 = 3u;
const R_FLYING: u32 = 6u;
const R_TOP: u32 = 7u;
const R_ACC: u32 = 8u;
const R_TURN: u32 = 9u;
const R_MTYPE: u32 = 10u;
const R_ACQ: u32 = 11u;
// derived per-type values the host stores in the weapon pad words: top * walk_pct / 100, and the turn limit
// (turn for walkers, turn * fly_turn8 / 8 otherwise)
const R_WALK: u32 = 31u;
const R_TURNL: u32 = 47u;
const W_KIND: u32 = 0u;
const W_DMG: u32 = 1u;
const W_DTYPE: u32 = 2u;
const W_CD: u32 = 3u;
const W_MINR: u32 = 4u;
const W_MAXR: u32 = 5u;
const W_TDMG: u32 = 6u;
const W_TSPAN: u32 = 7u;
const W_TLOCK: u32 = 8u;
const W_SPEED: u32 = 9u;
const W_ACC: u32 = 10u;
const W_TINIT: u32 = 11u;
const W_FWD: u32 = 12u;
const W_ANGLE: u32 = 14u;

struct Params {
    n_games: u32, max_frames: i32, seed_base: u32, iters: u32,
    kmode: u32, nx: u32, pad0: u32, pad1: u32,
    sep_k: i32, air_k: i32, dmg_off: i32, fly_off: i32, fly_turn8: i32, miss: i32, retaliate: i32, walk_pct: i32,
    block: i32, block_slack: i32, bounce_first: i32, bounce_off: i32, hit_margin: i32, aoe: i32, aoe_r: i32,
    halt_range: i32, auto_latest: i32, hyst: i32, box_find: i32,
}

@group(0) @binding(0) var<uniform> T: Tabs;
@group(0) @binding(1) var<uniform> P: Params;
@group(0) @binding(2) var<storage, read> init: array<i32>;
@group(0) @binding(3) var<storage, read_write> state: array<u32>;
// per game: frame, episode, game state, unused
@group(0) @binding(4) var<storage, read_write> hdr: array<i32>;
// per game: frames, survivors 0, survivors 1, survivor hp sum (fp8) of episode 0; episodes done; frames simulated;
// subgroup size
@group(0) @binding(5) var<storage, read_write> outb: array<atomic<i32>>;

var<workgroup> s_pos: array<u32, {{WG}}>;
var<workgroup> s_apos: array<u32, {{WG}}>;
var<workgroup> s_meta: array<u32, {{WG}}>;
var<workgroup> s_ev: array<u32, {{WG}}>;
var<workgroup> s_dim: array<u32, {{WG}}>;

// ---- lane registers (one unit), 11 persisted words. Ranges are checked on the host (`lite_wgsl::scenario`).
var<private> u_x: i32;      // fp8 position
var<private> u_y: i32;
var<private> u_f: u32;      // alive:1 @0 | owner:1 @1 | ty:3 @2 | hd:8 @5 | hsrc+1:6 @13 | sp:13 @19  (= s_meta)
var<private> u_t: u32;      // tgt+1:6 @0 | auto+1:6 @6 | rdir:8 @12 | rcnt:3 @20 | rinit:1 @23 | mode:1 @24 | moving:1 @25
var<private> u_hpsh: u32;   // hp:16 | sh:16 (fp8)
var<private> u_fire: u32;   // nfire:i16 | lock:i16 (absolute frames)
var<private> u_tim: u32;    // ptimer:i16 | mtimer:i16
var<private> u_m: u32;      // move/face point mx:i16 | my:i16 (px), same packing as s_pos
var<private> u_hdue: vec2<i32>; // pending hit due frames (-1 = free)
var<private> u_hit: u32;    // per pending slot k, 16 bits at 16 k: tgt+1:6 | prev+1:6 @6 | stage:2 @12 | w:1 @14
// ---- per-game constants / masks (subgroup-uniform)
var<private> gb: u32;       // this game's base index in the shared arrays
var<private> own1: u32;
var<private> flym: u32;
var<private> am: u32;

// ---------------------------------------------------------------------------------------------------------------
// packing

fn pk(x: i32, y: i32) -> u32 { return (bitcast<u32>(x) & 0xFFFFu) | (bitcast<u32>(y) << 16u); }
fn wx(w: u32) -> i32 { return bitcast<i32>(w << 16u) >> 16u; }
fn wy(w: u32) -> i32 { return bitcast<i32>(w) >> 16u; }
fn m_ty(m: u32) -> i32 { return i32((m >> 2u) & 7u); }
fn m_hd(m: u32) -> i32 { return i32((m >> 5u) & 255u); }
fn m_hsrc(m: u32) -> i32 { return i32((m >> 13u) & 63u) - 1; }
fn m_sp(m: u32) -> i32 { return i32(m >> 19u); }
fn px(v: i32) -> i32 { return v >> 8u; }
fn own_pos() -> u32 { return pk(px(u_x), px(u_y)); }
fn bit(m: u32, k: u32) -> bool { return ((m >> k) & 1u) != 0u; }
fn lbit(k: i32) -> u32 { return select(0u, 1u << u32(k), k >= 0); }

fn alive() -> bool { return (u_f & 1u) != 0u; }
fn owner() -> u32 { return (u_f >> 1u) & 1u; }
fn ty() -> i32 { return m_ty(u_f); }
fn hd() -> i32 { return m_hd(u_f); }
fn sp() -> i32 { return m_sp(u_f); }
fn set_hd(v: i32) { u_f = insertBits(u_f, u32(v), 5u, 8u); }
fn set_sp(v: i32) { u_f = insertBits(u_f, u32(v), 19u, 13u); }
fn set_hsrc(v: i32) { u_f = insertBits(u_f, u32(v + 1), 13u, 6u); }

fn tgt() -> i32 { return i32(u_t & 63u) - 1; }
fn aut() -> i32 { return i32((u_t >> 6u) & 63u) - 1; }
fn rdir() -> i32 { return i32((u_t >> 12u) & 255u); }
fn rcnt() -> i32 { return i32((u_t >> 20u) & 7u); }
fn rinit() -> bool { return bit(u_t, 23u); }
fn mode() -> i32 { return i32((u_t >> 24u) & 1u); }
fn moving() -> bool { return bit(u_t, 25u); }
fn set_tgt(v: i32) { u_t = insertBits(u_t, u32(v + 1), 0u, 6u); }
fn set_aut(v: i32) { u_t = insertBits(u_t, u32(v + 1), 6u, 6u); }
fn set_rdir(v: i32) { u_t = insertBits(u_t, u32(v), 12u, 8u); }
fn set_rcnt(v: i32) { u_t = insertBits(u_t, u32(v), 20u, 3u); }
fn set_mode(v: i32) { u_t = insertBits(u_t, u32(v), 24u, 1u); }
fn set_moving(v: bool) { u_t = insertBits(u_t, select(0u, 1u, v), 25u, 1u); }

fn nfire() -> i32 { return wx(u_fire); }
fn lock() -> i32 { return wy(u_fire); }
fn ptimer() -> i32 { return wx(u_tim); }
fn mtimer() -> i32 { return wy(u_tim); }
fn set_ptimer(v: i32) { u_tim = insertBits(u_tim, bitcast<u32>(v), 0u, 16u); }
fn set_mtimer(v: i32) { u_tim = insertBits(u_tim, bitcast<u32>(v), 16u, 16u); }

// static template fields (identical for every game and episode), read on demand
fn serial(j: u32) -> i32 { return init[j * UNIT_WORDS + 28u]; }

// ---------------------------------------------------------------------------------------------------------------
// tables

fn rf(t: i32, f: u32) -> i32 { return T.rows[u32(t) * 12u + (f >> 2u)][f & 3u]; }
fn wf(t: i32, w: i32, f: u32) -> i32 { return T.rows[u32(t) * 12u + 4u + u32(w) * 4u + (f >> 2u)][f & 3u]; }
fn tdims(t: i32) -> vec4<i32> { return T.rows[u32(t) * 12u + 3u]; }
fn ud(w: u32) -> vec4<i32> { return vec4<i32>((vec4<u32>(w, w >> 8u, w >> 16u, w >> 24u)) & vec4<u32>(255u)); }
fn dirv(h: i32) -> vec2<i32> {
    let v = T.dir[u32(h & 255) >> 1u];
    return select(v.xy, v.zw, (h & 1) != 0);
}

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
        if (T.tan[mid >> 2u][mid & 3u] < uv) {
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

// units_distance between box a = (dl, du, dr, dd) at pixel (ax, ay) and box b at (bx, by)
fn edist(a: vec4<i32>, ax: i32, ay: i32, b: vec4<i32>, bx: i32, by: i32) -> i32 {
    let afx = ax - a.x;
    let atx = ax + a.z + 1;
    let afy = ay - a.y;
    let aty = ay + a.w + 1;
    let bfx = bx - b.x;
    let btx = bx + b.z + 1;
    let bfy = by - b.y;
    let bty = by + b.w + 1;
    var dx = 0;
    if (afx > btx) { dx = afx - btx; } else if (bfx > atx) { dx = bfx - atx; }
    var dy = 0;
    if (afy > bty) { dy = afy - bty; } else if (bfy > aty) { dy = bfy - aty; }
    return xy_length(dx, dy);
}

fn box_in_square(d: vec4<i32>, ox: i32, oy: i32, cx: i32, cy: i32, r: i32) -> bool {
    return ox - d.x < cx + r && ox + d.z + 1 > cx - r && oy - d.y < cy + r && oy + d.w + 1 > cy - r;
}

// weapon of `me_ty` against a target that is flying or not; -1 = cannot attack it
fn wsel(me_ty: i32, tg_fly: bool) -> i32 {
    let w = select(0, 1, tg_fly);
    return select(w, -1, wf(me_ty, w, W_KIND) == WK_NONE);
}

// lanes `me_ty` has a weapon against (wsel >= 0)
fn targetable(me_ty: i32) -> u32 {
    return select(0u, flym, wf(me_ty, 1, W_KIND) != WK_NONE) | select(0u, ~flym, wf(me_ty, 0, W_KIND) != WK_NONE);
}

fn enemies() -> u32 { return am & select(own1, ~own1, owner() == 1u); }

fn flight_frames(t: i32, wi: i32, need0: i32) -> i32 {
    let need = need0 * 256;
    let acc = wf(t, wi, W_ACC);
    let speed = wf(t, wi, W_SPEED);
    var cov = 0;
    var s = 0;
    var k = 0;
    while (cov < need && k < 64) {
        k += 1;
        s += acc;
        if (s > speed) { s = speed; }
        cov += s;
    }
    return k;
}

fn halt_px(t: i32, s: i32) -> i32 {
    let acc = rf(t, R_ACC);
    if (rf(t, R_MTYPE) != 0 || s == 0 || acc == 0) { return 0; }
    return (((s * s) / acc) / 2) >> 8u;
}

// ---------------------------------------------------------------------------------------------------------------
// Target selection. "me" is always this lane's registers; peers come from s_pos / s_meta / s_dim and the masks.

// `nearest_enemy` for every lane with `need`, evaluated in parallel across the subgroup: per needing lane n (uniform
// loop over the ballot), every lane scores ITSELF as a candidate for n and three subgroup reductions pick the winner.
// Must be called in subgroup-uniform control flow (all 32 lanes). The serial reference scans k ascending and replaces
// the best when `sc < bs || (sc == bs && left <= bx)`; the result is the lexicographic minimum of (sc, left) and, among
// exact ties, the LARGEST k -- hence min sc, then min left, then max k. Needer data comes from shared memory: its
// start-of-frame position s_pos[n] equals px(u_x) of that lane at this point (nothing moves before motion).
fn nearest_all(j: u32, need: bool) -> i32 {
    var res = NONE;
    var nm = subgroupBallot(need).x;
    let cw = s_pos[gb + j];
    let cx = wx(cw);
    let cy = wy(cw);
    let cd = ud(s_dim[gb + j]);
    while (nm != 0u) {
        let n = countTrailingZeros(nm);
        nm &= nm - 1u;
        let nty = m_ty(s_meta[gb + n]);
        let cand = am & select(own1, ~own1, bit(own1, n)) & targetable(nty);
        var sc = IMAX;
        var left = IMAX;
        if (bit(cand, j)) {
            let nw = s_pos[gb + n];
            let nx = wx(nw);
            let ny = wy(nw);
            if (edist(tdims(nty), nx, ny, cd, cx, cy) <= rf(nty, R_ACQ) * 32) {
                sc = xy_length(cx - nx, cy - ny);
                left = cx - cd.x;
            }
        }
        let msc = subgroupMin(sc);
        let ml = subgroupMin(select(IMAX, left, sc == msc));
        let mk = subgroupMax(select(0u, j + 1u, sc == msc && left == ml && sc != IMAX));
        if (j == n) {
            res = i32(mk) - 1;
        }
    }
    return res;
}

fn move_range_k(m: u32) -> i32 {
    if (P.halt_range == 0) { return 0; }
    let s = sp();
    if (s == 0) { return 0; }
    if (m_sp(m) != 0 && dir_err(m_hd(m), hd()) <= 32) { return 0; }
    return halt_px(ty(), s);
}

fn in_move_range(k: i32) -> bool {
    let me_ty = ty();
    let wi = wsel(me_ty, bit(flym, u32(k)));
    if (wi < 0) { return false; }
    let w = s_pos[gb + u32(k)];
    let d = edist(tdims(me_ty), px(u_x), px(u_y), ud(s_dim[gb + u32(k)]), wx(w), wy(w));
    let minr = wf(me_ty, wi, W_MINR);
    if (minr != 0 && d <= minr) { return false; }
    return d <= wf(me_ty, wi, W_MAXR) + move_range_k(s_meta[gb + u32(k)]);
}

fn should_change(old: i32, nw: i32) -> bool {
    if (old == nw) { return false; }
    if (old < 0 || P.auto_latest != 0) { return true; }
    if (!bit(am, u32(old)) || wsel(ty(), bit(flym, u32(old))) < 0) { return true; }
    return in_move_range(nw) && !in_move_range(old);
}

// ---------------------------------------------------------------------------------------------------------------
// Phase A: act

// `want` = dir_of(move point - position), computed once per frame in lane_act
fn move_toward(want: i32) {
    let t = ty();
    let tl = rf(t, R_TURNL);
    let h0 = hd();
    let err = ((want - h0 + 128) & 255) - 128;
    let h = (h0 + clampi(err, -tl, tl)) & 255;
    set_hd(h);
    if (rf(t, R_MTYPE) == 2) {
        set_sp(select(0, rf(t, R_WALK), dir_err(want, h) < 32));
    } else {
        set_sp(clampi(sp() + rf(t, R_ACC), 0, rf(t, R_TOP)));
    }
}

fn stop_unit() {
    let t = ty();
    let acc = rf(t, R_ACC);
    let s = sp();
    if (rf(t, R_MTYPE) == 2) {
        set_sp(0);
    } else {
        set_sp(select(0, s - acc, s > acc));
    }
}

fn face(want: i32) {
    let tl = rf(ty(), R_TURN);
    let h0 = hd();
    let err = ((want - h0 + 128) & 255) - 128;
    set_hd((h0 + clampi(err, -tl, tl)) & 255);
}

fn advance() {
    let d = dirv(hd());
    let s = sp();
    u_x += (d.x * s) >> 8u;
    u_y += (d.y * s) >> 8u;
}

// `apply_repulse_field` (Theta.air_k); (sx, sy) = this lane's start-of-frame pixel position
fn air_repulse(j: u32, sx: i32, sy: i32, f: i32, seed: u32) {
    let cx = sx / 48;
    let cy = sy / 48;
    var strength = 0;
    var c = am & flym;
    while (c != 0u) {
        let m = countTrailingZeros(c);
        c &= c - 1u;
        let w = s_pos[gb + m];
        if (wx(w) / 48 == cx && wy(w) / 48 == cy) {
            strength += 1;
        }
    }
    if (strength <= 1) {
        set_rcnt(0);
        return;
    }
    if (!rinit()) {
        set_rdir(i32(rng(seed, f, serial(j), 200u) & 255u));
        u_t |= 1u << 23u;
        set_rcnt(0);
    }
    if (rcnt() > 0) {
        set_rcnt(rcnt() - 1);
    } else {
        set_rcnt(7);
        if (moving()) {
            let td = dir_of(wx(u_m) - px(u_x), wy(u_m) - px(u_y));
            let idx = (rdir() - td) & 255;
            let v = (idx % 32) + select(-64, 32, idx < 128);
            set_rdir((td + v) & 255);
        }
    }
    let d = dirv(rdir());
    var rx = d.x / 2;
    var ry = d.y / 2;
    if (!moving()) {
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
    set_hsrc(NONE);
    let me_ty = ty();
    // ---- pending hits (bullets outlive their owner; bounces need a living owner)
    for (var k = 0u; k < 2u; k++) {
        if (u_hdue[k] == f) {
            let hs = u_hit >> (16u * k);
            let tg = i32(hs & 63u) - 1;
            let prev = i32((hs >> 6u) & 63u) - 1;
            let stage = i32((hs >> 12u) & 3u);
            let wi = i32((hs >> 14u) & 1u);
            let kind = wf(me_ty, wi, W_KIND);
            let miss = stage == 0 && P.miss != 0 && kind != WK_MELEE && (rng(seed, f, serial(j), 8u + k) & 255u) == 0u;
            if (!miss) {
                // a missed event deals nothing and sets no hsrc in lane_damage, so it is simply not emitted
                evw |= (u32(tg + 1) | (u32(wi) << 6u) | (u32(stage) << 7u) | (u32(me_ty) << 9u)) << (16u * k);
            }
            u_hdue[k] = -1;
            if (kind == WK_BOUNCE && stage < 2 && alive() && !miss) {
                let tw = s_pos[gb + u32(tg)];
                let tpx = wx(tw);
                let tpy = wy(tw);
                var nb = NONE;
                var bd = IMAX;
                var bkey = IMAX;
                var bdist = 0;
                let from_x = tpx - 96;
                var c = enemies() & targetable(me_ty) & ~(lbit(tg) | lbit(prev));
                while (c != 0u) {
                    let m = countTrailingZeros(c);
                    c &= c - 1u;
                    let ow = s_pos[gb + m];
                    let ox = wx(ow);
                    let oy = wy(ow);
                    let od = ud(s_dim[gb + m]);
                    let dx = abs(ox - tpx);
                    let dy = abs(oy - tpy);
                    var inside = dx <= 96 && dy <= 96;
                    if (P.box_find != 0) { inside = box_in_square(od, ox, oy, tpx, tpy, 96); }
                    if (inside) {
                        let d = xy_length(dx, dy);
                        let left = ox - od.x;
                        let key = select(ox + od.z + 1, left, left >= from_x);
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
                if (nb >= 0) {
                    let speed = wf(me_ty, wi, W_SPEED);
                    let fl = select(0, (bdist * 256 + speed - 1) / speed, speed > 0);
                    u_hdue[k] = f + select(fl, 1, fl < 1);
                    let slot = u32(nb + 1) | (u32(tg + 1) << 6u) | (u32(stage + 1) << 12u) | (u32(wi) << 14u);
                    u_hit = insertBits(u_hit, slot, 16u * k, 16u);
                }
            }
        }
    }
    // ---- orders, part 1: decide who needs `nearest_enemy` (every lane must reach nearest_all, so no early return)
    let live = alive();
    var order = 0; // 1 AttackMove, 2 AttackUnit (this frame executes that order)
    var need = false;
    var nt = NONE;
    var tg = NONE;
    var locked = false;
    if (live) {
        if (tgt() >= 0 && !bit(am, u32(tgt()))) {
            set_tgt(NONE);
        }
        if (aut() >= 0 && !bit(am, u32(aut()))) {
            set_aut(NONE);
        }
        let attacking = mode() == MODE_ATTACK;
        locked = f < lock();
        if (mtimer() > 0) {
            set_mtimer(mtimer() - 1);
        }
        var execute = false;
        if (ptimer() == 0) {
            execute = true;
            set_ptimer(8);
        } else {
            set_ptimer(ptimer() - 1);
        }
        if (execute && !attacking) {
            // ---- AttackMove
            order = 1;
            if (aut() >= 0) {
                nt = aut();
                set_aut(NONE);
            } else if (mtimer() == 0) {
                set_mtimer(15);
                need = true;
            }
        } else if (execute) {
            // ---- AttackUnit (attack_unit_reacquire_target)
            order = 2;
            tg = tgt();
            var prio = 2;
            if (tg >= 0) {
                if (wsel(me_ty, bit(flym, u32(tg))) >= 0) {
                    prio = select(1, 0, in_move_range(tg));
                } else {
                    tg = NONE;
                }
            }
            let a = aut();
            if (prio != 0 && a >= 0) {
                if (bit(am, u32(a)) && wsel(me_ty, bit(flym, u32(a))) >= 0) {
                    let pa = select(1, 0, in_move_range(a));
                    if (pa < prio) {
                        prio = pa;
                        tg = a;
                    }
                } else {
                    set_aut(NONE);
                }
            }
            need = prio != 0;
        }
    }
    let nn = nearest_all(j, need);
    if (!live) {
        return evw;
    }
    // ---- orders, part 2
    var fire = false;
    var d = 0;
    var wi = 0;
    if (order == 1) {
        if (need) {
            nt = nn;
        }
        if (nt >= 0) {
            set_tgt(nt);
            set_mode(MODE_ATTACK);
            set_aut(NONE);
            set_moving(false);
            set_ptimer(0);
        } else {
            set_moving(true);
            u_m = pk(init[j * UNIT_WORDS + 12u], init[j * UNIT_WORDS + 13u]);
        }
    } else if (order == 2) {
        if (need && nn >= 0) {
            tg = nn;
        }
        set_tgt(tg);
        if (tg < 0) {
            set_mode(0);
            set_aut(NONE);
            set_moving(false);
            set_ptimer(0);
        } else {
            let ow = s_pos[gb + u32(tg)];
            wi = wsel(me_ty, bit(flym, u32(tg)));
            d = edist(tdims(me_ty), px(u_x), px(u_y), ud(s_dim[gb + u32(tg)]), wx(ow), wy(ow));
            let out = d > wf(me_ty, wi, W_MAXR) + move_range_k(s_meta[gb + u32(tg)]) + select(0, P.hyst, !moving());
            u_m = ow;
            set_moving(out);
            let nf = nfire();
            if (f < nf) {
                let cd = nf - f;
                if (ptimer() > cd - 1) { set_ptimer(cd - 1); }
            } else if (f >= lock()) {
                fire = true;
            }
        }
    }
    // One direction for fire, move and face: all three aim at the move point u_m from the unmoved position. Computed
    // after the order branches reconverge, so the subgroup runs dir_of (a division + 6-step search) once per frame.
    let want = dir_of(wx(u_m) - px(u_x), wy(u_m) - px(u_y));
    // ---- fire (attack_unit_fire_weapon)
    if (fire) {
        let max_range = wf(me_ty, wi, W_MAXR);
        let min_range = wf(me_ty, wi, W_MINR);
        let faced = dir_err(want, hd()) <= wf(me_ty, wi, W_ANGLE);
        let in_rng = d <= max_range && (min_range == 0 || d >= min_range);
        if (in_rng && !faced) {
            set_ptimer(0);
        } else if (in_rng) {
            let jit = i32(rng(seed, f, serial(j), 0u) & 3u);
            let nfn = f + wf(me_ty, wi, W_CD) + jit - 1;
            u_fire = pk(nfn, f + wf(me_ty, wi, W_TLOCK));
            let tspan = wf(me_ty, wi, W_TSPAN);
            var span = 0;
            if (tspan > 0) { span = i32(rng(seed, f, serial(j), 1u) % (u32(tspan) + 1u)); }
            let kind = wf(me_ty, wi, W_KIND);
            var fl = 0;
            if (kind == WK_FLY || kind == WK_BOUNCE) {
                let md = tdims(me_ty);
                let half = (md.x + md.z + 1) / 2;
                let v = d + half - wf(me_ty, wi, W_FWD);
                let fneed = select(0, v + P.hit_margin, v > 0);
                fl = wf(me_ty, wi, W_TINIT) + flight_frames(me_ty, wi, fneed) + P.fly_off + select(0, P.bounce_off, kind == WK_BOUNCE);
            } else if (kind == WK_APPEAR) {
                fl = wf(me_ty, wi, W_TINIT);
            }
            let due = f + wf(me_ty, wi, W_TDMG) + P.dmg_off + span + select(fl, 0, fl < 0);
            var slot = 2u;
            if (u_hdue[0] < 0) { slot = 0u; } else if (u_hdue[1] < 0) { slot = 1u; }
            if (slot < 2u) {
                u_hdue[slot] = select(due, f + 1, due <= f);
                // target, prev NONE, stage 0, weapon
                u_hit = insertBits(u_hit, u32(tg + 1) | (u32(wi) << 14u), 16u * slot, 16u);
            }
            let cd = nfn - f;
            if (ptimer() > cd - 1) { set_ptimer(cd - 1); }
        }
    }
    // ---- motion
    if (locked) {
        stop_unit();
    } else if (moving()) {
        move_toward(want);
    } else {
        stop_unit();
        if (mode() == MODE_ATTACK) {
            face(want);
        }
    }
    let ox = u_x;
    let oy = u_y;
    advance();
    let flying = bit(flym, j);
    if (flying && P.air_k != 0) {
        air_repulse(j, px(ox), px(oy), f, seed);
    }
    if (P.block != 0 && !flying && (u_x != ox || u_y != oy)) {
        let mpx = px(u_x);
        let mpy = px(u_y);
        let md = tdims(me_ty);
        let wr = md.x + md.z + 1;
        let hr = md.y + md.w + 1;
        var c = am & ~flym & ~(1u << j);
        while (c != 0u) {
            let m = countTrailingZeros(c);
            c &= c - 1u;
            let od = ud(s_dim[gb + m]);
            let hx = (wr + od.x + od.z + 1) / 2;
            let hy = (hr + od.y + od.w + 1) / 2;
            let w = s_pos[gb + m];
            if (abs(mpx - wx(w)) < hx - P.block_slack && abs(mpy - wy(w)) < hy - P.block_slack) {
                u_x = ox;
                u_y = oy;
                set_sp(0);
                break;
            }
        }
    }
    return evw;
}

// ---------------------------------------------------------------------------------------------------------------
// Phase S: separation (reads post-act positions s_apos). Runs only when >= 2 ground units are alive.

fn lane_sep(j: u32) -> vec2<i32> {
    if (!alive() || bit(flym, j)) { return vec2<i32>(0, 0); }
    let k = P.sep_k;
    let mx = px(u_x);
    let my = px(u_y);
    let md = tdims(ty());
    let wr = md.x + md.z + 1;
    let hr = md.y + md.w + 1;
    var acc = vec2<i32>(0, 0);
    var c = am & ~flym & ~(1u << j);
    while (c != 0u) {
        let m = countTrailingZeros(c);
        c &= c - 1u;
        let od = ud(s_dim[gb + m]);
        let hx = (wr + od.x + od.z + 1) / 2;
        let hy = (hr + od.y + od.w + 1) / 2;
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
    return acc;
}

// ---------------------------------------------------------------------------------------------------------------
// Phase D: damage (weapon_deal_damage, verbatim fp8 arithmetic). evm: lanes that emitted events.

fn fp_mul(a: i32, b: i32) -> i32 { return (a * b) >> 8u; }

fn lane_damage(j: u32, evm: u32) {
    if (!alive()) { return; }
    let me_ty = ty();
    let armor = rf(me_ty, R_ARMOR) * 256;
    let size = rf(me_ty, R_SIZE);
    let has_shield = rf(me_ty, R_HAS_SHIELD) != 0;
    var hp = i32(u_hpsh & 0xFFFFu);
    var sh = i32(u_hpsh >> 16u);
    var c = evm;
    while (c != 0u) {
        let s = countTrailingZeros(c);
        c &= c - 1u;
        let ew = s_ev[gb + s];
        for (var k = 0u; k < 2u; k++) {
            let e = (ew >> (16u * k)) & 0xFFFFu;
            if (e != 0u && (e & 63u) == j + 1u && alive()) {
                let wi = i32((e >> 6u) & 1u);
                let stage = (e >> 7u) & 3u;
                let sty = i32((e >> 9u) & 7u);
                let div = select(select(9, 3, stage == 1u), 1, stage == 0u);
                let dtype = wf(sty, wi, W_DTYPE);
                var damage = wf(sty, wi, W_DMG) / div;
                if (damage < 128) { damage = 128; }
                var sd = 0;
                if (has_shield && sh >= 256) {
                    sd = select(damage, sh, damage > sh);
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
                set_hsrc(i32(s));
                if (sd != 0) { sh -= sd; }
                if (damage < hp) {
                    hp -= damage;
                } else {
                    hp = 0;
                    u_f &= ~1u;
                }
            }
        }
    }
    u_hpsh = u32(hp) | (u32(sh) << 16u);
}

// ---------------------------------------------------------------------------------------------------------------
// Phase R: retaliation (reads final s_pos / s_meta). hm: lanes alive and hit this frame (hsrc >= 0).

fn lane_react(j: u32, hm: u32) -> i32 {
    var a = aut();
    if (!alive()) { return a; }
    let mx = px(u_x);
    let my = px(u_y);
    let me_ty = ty();
    let me_own = owner();
    var c = hm;
    while (c != 0u) {
        let q = countTrailingZeros(c);
        c &= c - 1u;
        let src = m_hsrc(s_meta[gb + q]);
        if (((own1 >> u32(src)) & 1u) != me_own) {
            var near = q == j;
            if (!near && P.aoe != 0 && ((own1 >> q) & 1u) == me_own) {
                let w = s_pos[gb + q];
                if (P.box_find != 0) {
                    near = box_in_square(tdims(me_ty), mx, my, wx(w), wy(w), P.aoe_r);
                } else {
                    near = abs(wx(w) - mx) <= P.aoe_r && abs(wy(w) - my) <= P.aoe_r;
                }
            }
            if (near && wsel(me_ty, bit(flym, u32(src))) >= 0 && bit(am, u32(src))) {
                if (should_change(a, src)) {
                    a = src;
                }
            }
        }
    }
    return a;
}

// ---------------------------------------------------------------------------------------------------------------
// state movement

fn hslot(tg: i32, prev: i32, st: i32, w: i32) -> u32 {
    return u32(tg + 1) | (u32(prev + 1) << 6u) | (u32(st) << 12u) | (u32(w) << 14u);
}

fn load_init(j: u32) {
    let b = j * UNIT_WORDS;
    u_x = init[b + 3u];
    u_y = init[b + 4u];
    // hsrc = NONE (field 0)
    u_f = u32(init[b + 0u] != 0) | (u32(init[b + 1u]) << 1u) | (u32(init[b + 2u]) << 2u) | (u32(init[b + 8u] & 255) << 5u) | (u32(init[b + 7u]) << 19u);
    u_t = u32(init[b + 10u] + 1) | (u32(init[b + 11u] + 1) << 6u) | (u32(init[b + 35u]) << 12u) | (u32(init[b + 36u]) << 20u) | (u32(init[b + 37u]) << 23u) | (u32(init[b + 9u]) << 24u) | (u32(init[b + 32u]) << 25u);
    u_hpsh = u32(init[b + 5u]) | (u32(init[b + 6u]) << 16u);
    u_fire = pk(init[b + 14u], init[b + 15u]);
    u_tim = pk(init[b + 30u], init[b + 31u]);
    u_m = pk(init[b + 33u], init[b + 34u]);
    u_hdue = vec2<i32>(init[b + 16u], init[b + 17u]);
    u_hit = hslot(init[b + 18u], init[b + 24u], init[b + 20u], init[b + 22u]) | (hslot(init[b + 19u], init[b + 25u], init[b + 21u], init[b + 23u]) << 16u);
    // 12/13 goal and 28 serial are read from `init` on demand; 27 dead_f, 29 ovf, 38 path: debug-only, not simulated
}

fn load_state(i: u32, lanes: u32) {
    u_x = bitcast<i32>(state[0u * lanes + i]);
    u_y = bitcast<i32>(state[1u * lanes + i]);
    u_f = state[2u * lanes + i];
    u_t = state[3u * lanes + i];
    u_hpsh = state[4u * lanes + i];
    u_fire = state[5u * lanes + i];
    u_tim = state[6u * lanes + i];
    u_m = state[7u * lanes + i];
    u_hdue = bitcast<vec2<i32>>(vec2<u32>(state[8u * lanes + i], state[9u * lanes + i]));
    u_hit = state[10u * lanes + i];
}

fn store_state(i: u32, lanes: u32) {
    state[0u * lanes + i] = bitcast<u32>(u_x);
    state[1u * lanes + i] = bitcast<u32>(u_y);
    state[2u * lanes + i] = u_f;
    state[3u * lanes + i] = u_t;
    state[4u * lanes + i] = u_hpsh;
    state[5u * lanes + i] = u_fire;
    state[6u * lanes + i] = u_tim;
    state[7u * lanes + i] = u_m;
    state[8u * lanes + i] = bitcast<u32>(u_hdue.x);
    state[9u * lanes + i] = bitcast<u32>(u_hdue.y);
    state[10u * lanes + i] = u_hit;
}

fn game_seed(game: u32, ep: i32) -> u32 {
    return P.seed_base + game + bitcast<u32>(ep) * P.n_games;
}

// ---------------------------------------------------------------------------------------------------------------

@compute @workgroup_size({{WG}})
fn lite_l1(@builtin(subgroup_id) gl: u32, @builtin(subgroup_invocation_id) j: u32, @builtin(subgroup_size) sgs: u32, @builtin(workgroup_id) wid: vec3<u32>) {
    gb = gl * N;
    let game = (wid.y * P.nx + wid.x) * G + gl;
    let in_batch = game < P.n_games;
    let lanes = P.n_games * N;
    let kmode = P.kmode != 0u;
    // static per-lane data from the template (same for every game and episode): team, flying, bounding box
    let ty0 = init[j * UNIT_WORDS + 2u];
    own1 = subgroupBallot(init[j * UNIT_WORDS + 1u] == 1).x;
    flym = subgroupBallot(rf(ty0, R_FLYING) != 0).x;
    let d0 = tdims(ty0);
    s_dim[gb + j] = u32(d0.x) | (u32(d0.y) << 8u) | (u32(d0.z) << 16u) | (u32(d0.w) << 24u);
    var st = ST_FROZEN; // padding games never run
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
                s_meta[gb + j] = u_f;
            }
        }
    }
    var seed = game_seed(game, ep);
    am = subgroupBallot(st == ST_RUN && alive()).x;
    subgroupBarrier();
    for (var it = 0u; it < P.iters; it++) {
        if (st == ST_FROZEN) {
            break;
        }
        if (st == ST_RESET) {
            load_init(j);
            gf = 0;
            seed = game_seed(game, ep);
            subgroupBarrier(); // the previous frame's react may still be reading s_pos / s_meta
            s_pos[gb + j] = own_pos();
            s_meta[gb + j] = u_f;
            am = subgroupBallot(alive()).x;
            subgroupBarrier();
            st = ST_RUN;
            continue;
        }
        // A: reads s_pos, s_meta, s_dim; writes s_apos, s_ev
        let evw = lane_act(j, gf, seed);
        let sepn = P.sep_k != 0 && countOneBits(am & ~flym) >= 2u;
        if (sepn) {
            s_apos[gb + j] = own_pos();
        }
        if (evw != 0u) {
            s_ev[gb + j] = evw;
        }
        let evm = subgroupBallot(evw != 0u).x;
        subgroupBarrier();
        // S: reads s_apos, s_dim
        if (sepn) {
            let d = lane_sep(j);
            u_x += d.x;
            u_y += d.y;
        }
        // D: reads s_ev; writes own s_pos / s_meta (read again only after the barrier)
        s_pos[gb + j] = own_pos();
        if (evm != 0u) {
            lane_damage(j, evm);
        }
        s_meta[gb + j] = u_f;
        am = subgroupBallot(alive()).x;
        let hm = subgroupBallot(alive() && m_hsrc(u_f) >= 0).x;
        subgroupBarrier();
        // R: reads s_pos, s_meta
        if (hm != 0u && P.retaliate != 0) {
            set_aut(lane_react(j, hm));
        }
        gf += 1;
        sim += 1;
        let c0 = i32(countOneBits(am & ~own1));
        let c1 = i32(countOneBits(am & own1));
        if (c0 == 0 || c1 == 0 || gf >= P.max_frames) {
            if (ep == 0) {
                let o = game * 8u;
                if (j == 0u) {
                    atomicStore(&outb[o], gf);
                    atomicStore(&outb[o + 1u], c0);
                    atomicStore(&outb[o + 2u], c1);
                }
                if (alive()) {
                    atomicAdd(&outb[o + 3u], i32(u_hpsh & 0xFFFFu));
                }
            }
            ep += 1;
            st = select(ST_FROZEN, ST_RESET, kmode);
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
            atomicStore(&outb[game * 8u + 6u], i32(sgs));
        }
    }
}
