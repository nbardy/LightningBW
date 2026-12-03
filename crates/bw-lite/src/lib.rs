//! BW-lite L1: approximate Brood War combat micro, <= 32 units per game, integer only, `no_std`.
//! Design: docs/bw_lite_design.md. One lane = one unit slot; a frame is four lane-parallel phases that read only a
//! start-of-phase snapshot of the other lanes (so a simdgroup port needs only `simd_shuffle` for peer reads):
//!   A  `lane_act`    orders, acquisition, movement, firing; emits <= 2 hit events per lane
//!   S  `lane_sep`    ground box separation (Jacobi, from post-A positions)
//!   D  `lane_damage` gathers the events aimed at this lane, applies `weapon_deal_damage` arithmetic in lane order
//!   R  `lane_react`  retaliation: damaged units and allies within 96 px adopt the attacker as `auto` target
//! Randomness is counter based: `rng(seed, frame, serial, site)`, so a game replays exactly from `(seed, frame)`.
#![no_std]

pub mod consts;
pub mod bot;
pub mod econ;
use consts::{DIRECTION_TABLE, TAN_TABLE};

pub const N: usize = 32;
pub const MAXT: usize = 8;
pub const NONE: i32 = -1;

pub const MODE_AMOVE: i32 = 0;
pub const MODE_ATTACK: i32 = 1;

/// weapon `kind`: how the damage reaches the target.
pub const WK_NONE: i32 = 0;
/// melee: damage at `t_dmg`, no miss roll
pub const WK_MELEE: i32 = 1;
/// bullet appears at the target (instant after `t_dmg`), miss roll
pub const WK_APPEAR: i32 = 2;
/// flying bullet: flight = ceil(edge distance / speed)
pub const WK_FLY: i32 = 3;
/// flying bullet that bounces to two more enemies within 96 px: damage / 1, / 3, / 9
pub const WK_BOUNCE: i32 = 4;

// damage types (weapons.dat)
pub const DT_NONE: i32 = 0;
pub const DT_EXPLOSIVE: i32 = 1;
pub const DT_CONCUSSIVE: i32 = 2;
pub const DT_NORMAL: i32 = 3;
pub const DT_IGNORE_ARMOR: i32 = 4;

/// One weapon of one unit type. Timing numbers come from walking the iscript (`bwctl lite-tables`).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Weap {
    pub kind: i32,
    /// damage per hit, fp8
    pub dmg: i32,
    pub dtype: i32,
    pub cooldown: i32,
    pub min_range: i32,
    pub max_range: i32,
    /// frames from attack start (the frame the cooldown is set) to the first damage point
    pub t_dmg: i32,
    /// extra random frames before the damage point (waitrand span); drawn uniformly in 0..=span
    pub t_dmg_span: i32,
    /// frames until the unit may act again (`gotorepeatattk`)
    pub t_lock: i32,
    /// projectile top speed and acceleration (fp8 px/frame, px/frame^2) from the bullet's flingy; 0 for instant kinds
    pub speed: i32,
    pub acc: i32,
    /// frames the bullet's Init script runs before it may move (`sigorder`)
    pub t_init: i32,
    /// px the bullet starts ahead of the shooter (weapons.dat forward offset)
    pub fwd: i32,
    /// hits per attack (zealot 2); every hit is a separate event `hit_gap` frames apart
    pub hits: i32,
    /// facing tolerance (256 = full circle) before the unit may fire
    pub angle: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct TypeRow {
    /// unit type id in units.dat (for display / the host only)
    pub id: i32,
    pub hp: i32,
    pub shield: i32,
    pub has_shield: i32,
    pub armor: i32,
    /// 0 independent, 1 small, 2 medium, 3 large
    pub size: i32,
    pub flying: i32,
    /// fp8 px/frame
    pub top: i32,
    pub acc: i32,
    pub turn: i32,
    /// 0: flyer-style (accelerates, turns at turn/2), 2: iscript driven (constant speed, turns at `turn`)
    pub mtype: i32,
    pub acq: i32,
    pub dl: i32,
    pub du: i32,
    pub dr: i32,
    pub dd: i32,
    /// [0] ground weapon, [1] air weapon
    pub w: [Weap; 2],
}

/// Static data: the only thing the kernel reads besides per-game state.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Tables {
    pub rows: [TypeRow; MAXT],
}

/// Calibration parameters (design section 6, "free parameters theta"); all integers.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Theta {
    /// ground separation stiffness, /256 of the penetration per frame
    pub sep_k: i32,
    /// 1: flyers get the engine's air repulse (48 px cells, per-unit fan-out direction); 0: they stack
    pub air_k: i32,
    /// added to every `t_dmg` (timing offset)
    pub dmg_off: i32,
    /// added to every projectile flight
    pub fly_off: i32,
    /// flyer turn rate numerator over 8 (4 = turn/2, as in the engine's velocity direction)
    pub fly_turn8: i32,
    /// 1: draw the 1/256 flat-ground miss roll
    pub miss: i32,
    /// 1: units hit by an enemy (and allies within 96 px) adopt it as `auto` target
    pub retaliate: i32,
    /// iscript walkers: percent of the iscript-derived speed actually achieved (stop-start pulses)
    pub walk_pct: i32,
    /// 1: ground units cannot move into another ground unit's box
    pub block: i32,
    /// px of box overlap tolerated before a move is blocked
    pub block_slack: i32,
    /// 1: bounce to the lowest-lane eligible enemy (approximates the engine's finder order), 0: the nearest
    pub bounce_first: i32,
    /// added to bounce-bullet flights on top of `fly_off`
    pub bounce_off: i32,
    /// px of bullet travel past the target box edge before it counts as a hit
    pub hit_margin: i32,
    /// 1: allies within 96 px of a damaged unit also adopt the attacker (`on_hit_aoe_change_target`)
    pub aoe: i32,
    /// ally-reaction half-width in px (engine: 96)
    pub aoe_r: i32,
    /// 1: weapon movement range adds the coast distance while moving (engine); 0: plain weapon range
    pub halt_range: i32,
    /// 1: a hit always replaces the auto target (experiment)
    pub auto_latest: i32,
    /// px of extra slack before a unit that has decided to stop starts moving again
    pub hyst: i32,
    /// 1: unit-finder searches (bounce victims, ally reaction) match units whose box overlaps the area (engine)
    pub box_find: i32,
}

impl Theta {
    pub const DEFAULT: Theta = Theta { sep_k: 40, air_k: 0, dmg_off: 0, fly_off: 0, fly_turn8: 4, miss: 1, retaliate: 1, walk_pct: 95, block: 1, block_slack: 5, bounce_first: 1, bounce_off: 0, hit_margin: 4, aoe: 1, aoe_r: 96, halt_range: 1, auto_latest: 0, hyst: 0, box_find: 1 };
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Unit {
    pub alive: i32,
    pub owner: i32,
    /// compact type index into `Tables::rows`
    pub ty: i32,
    /// position, fp8 px
    pub x: i32,
    pub y: i32,
    /// hp / shields, fp8
    pub hp: i32,
    pub sh: i32,
    /// current speed, fp8 px/frame
    pub sp: i32,
    /// heading 0..255 (0 = up, 64 = right)
    pub hd: i32,
    pub mode: i32,
    pub tgt: i32,
    pub auto: i32,
    /// attack-move goal, px
    pub gx: i32,
    pub gy: i32,
    /// absolute frame the weapon is ready again
    pub nfire: i32,
    /// absolute frame until which the unit may not act (attack animation)
    pub lock: i32,
    /// pending hits (projectiles in flight): due frame (-1 = free slot), target lane, bounce stage, weapon, previous
    pub hdue: [i32; 2],
    pub htgt: [i32; 2],
    pub hst: [i32; 2],
    pub hw: [i32; 2],
    pub hprev: [i32; 2],
    /// last lane that damaged me this frame (transient)
    pub hsrc: i32,
    /// frame of death (or -1)
    pub dead_f: i32,
    /// stable serial for RNG keying (slot reuse cannot correlate streams)
    pub serial: i32,
    /// CapExceeded counter: hits dropped because both pending slots were busy
    pub ovf: i32,
    /// `order_process_timer`, `main_order_timer`
    pub ptimer: i32,
    pub mtimer: i32,
    /// 1 = moving toward (mx, my) px, else standing (and facing it when attacking)
    pub moving: i32,
    pub mx: i32,
    pub my: i32,
    /// air repulse state (collision_repulse.rs): fan-out direction, 7-frame counter, initialized flag
    pub rdir: i32,
    pub rcnt: i32,
    pub rinit: i32,
    /// debug: which rule chose the current target (1 amove-auto, 2 amove-scan, 3 reacquire-auto, 4 reacquire-nearest)
    pub path: i32,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Ev {
    /// target lane or -1
    pub tgt: i32,
    /// type index of the attacker and weapon slot (0 ground, 1 air)
    pub ty: i32,
    pub w: i32,
    pub div: i32,
    pub miss: i32,
    pub src: i32,
}

#[derive(Clone, Copy)]
pub struct Game {
    pub u: [Unit; N],
    pub frame: i32,
    pub seed: u32,
}

// ---------------------------------------------------------------------------------------------------------------
// RNG

#[inline]
fn fmix(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846ca68b);
    x ^= x >> 16;
    x
}

/// Counter-based RNG: `h = hash(seed, frame, serial, site)`, two avalanche rounds.
#[inline]
pub fn rng(seed: u32, frame: i32, serial: i32, site: u32) -> u32 {
    let a = fmix(seed ^ (frame as u32).wrapping_mul(0x9E37_79B1));
    fmix(a ^ (serial as u32).wrapping_mul(0x85EB_CA6B) ^ site.wrapping_mul(0xC2B2_AE35))
}

// ---------------------------------------------------------------------------------------------------------------
// BW geometry (bwgame.h xy_length, xy_direction, units_distance)

#[inline]
pub fn xy_length(dx: i32, dy: i32) -> i32 {
    let mut x = dx.unsigned_abs();
    let mut y = dy.unsigned_abs();
    if x < y {
        core::mem::swap(&mut x, &mut y);
    }
    if x / 4 < y {
        x = x.wrapping_sub(x / 16).wrapping_add(y.wrapping_mul(3) / 8).wrapping_sub(x / 64).wrapping_add(y.wrapping_mul(3) / 256);
    }
    x as i32
}

fn atan_dir(x: i32) -> i32 {
    let neg = x < 0;
    let uv = if neg { x.wrapping_neg() } else { x } as u32;
    let mut lo = 0usize;
    let mut hi = 64usize;
    while lo < hi {
        let mid = (lo + hi) / 2;
        if TAN_TABLE[mid] < uv {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let r = lo as i32;
    if neg { (-r) & 255 } else { r }
}

/// `xy_direction_2`: heading of vector (dx, dy) in px, 0 = up.
pub fn dir_of(dx: i32, dy: i32) -> i32 {
    if dx == 0 {
        return if dy <= 0 { 0 } else { 128 };
    }
    let q = ((dy as u32) << 8) as i32;
    let r = atan_dir(q.wrapping_div(dx));
    if dx > 0 { (64 + r) & 255 } else { (192 + r) & 255 }
}

#[inline]
fn dir_err(a: i32, b: i32) -> i32 {
    let d = (a - b) & 255;
    if d > 128 { 256 - d } else { d }
}

#[inline]
fn clampi(v: i32, lo: i32, hi: i32) -> i32 {
    if v < lo { lo } else if v > hi { hi } else { v }
}

#[inline]
fn px(v: i32) -> i32 {
    v >> 8
}

/// Edge distance between the two sprite boxes (units_distance).
pub fn edist(t: &Tables, a: &Unit, b: &Unit) -> i32 {
    let ra = &t.rows[a.ty as usize];
    let rb = &t.rows[b.ty as usize];
    let (ax, ay, bx, by) = (px(a.x), px(a.y), px(b.x), px(b.y));
    let (af_x, at_x) = (ax - ra.dl, ax + ra.dr + 1);
    let (af_y, at_y) = (ay - ra.du, ay + ra.dd + 1);
    let (bf_x, bt_x) = (bx - rb.dl, bx + rb.dr + 1);
    let (bf_y, bt_y) = (by - rb.du, by + rb.dd + 1);
    let dx = if af_x > bt_x { af_x - bt_x } else if bf_x > at_x { bf_x - at_x } else { 0 };
    let dy = if af_y > bt_y { af_y - bt_y } else if bf_y > at_y { bf_y - at_y } else { 0 };
    xy_length(dx, dy)
}

/// Does unit `o`'s sprite box intersect the square of half-width `r` centered on (cx, cy) px? The engine's unit finder
/// (`fs_open(area, false)`) returns units whose box overlaps the area, not units whose center lies inside it.
fn box_in_square(t: &Tables, o: &Unit, cx: i32, cy: i32, r: i32) -> bool {
    let ro = &t.rows[o.ty as usize];
    let (ox, oy) = (px(o.x), px(o.y));
    ox - ro.dl < cx + r && ox + ro.dr + 1 > cx - r && oy - ro.du < cy + r && oy + ro.dd + 1 > cy - r
}

/// Weapon slot `me` uses against `tg` (0 ground, 1 air), or -1 if it cannot attack it. (An index, not an
/// `Option<&Weap>`: rust-gpu cannot lower pointers hidden in enums.)
#[inline]
fn wsel(t: &Tables, me: &Unit, tg: &Unit) -> i32 {
    let w = if t.rows[tg.ty as usize].flying != 0 { 1 } else { 0 };
    if t.rows[me.ty as usize].w[w].kind == WK_NONE { -1 } else { w as i32 }
}

/// Frames a bullet needs to cover `need` px: it starts at rest and gains `acc` per frame up to `speed` (bullet
/// flingy, movement type 1). `need` is measured from the bullet's start (`fwd` px ahead of the shooter) to the
/// target's box, so adjacent shooters hit in 0-1 frames and long shots take a few frames of acceleration.
pub fn flight_frames(w: &Weap, need: i32) -> i32 {
    let need = need * 256;
    let mut cov = 0;
    let mut sp = 0;
    let mut k = 0;
    while cov < need && k < 64 {
        k += 1;
        sp += w.acc;
        if sp > w.speed {
            sp = w.speed;
        }
        cov += sp;
    }
    k
}

/// Bullet path length: shooter center -> `fwd` ahead -> target box (+ `margin` px if any path remains).
pub fn bullet_need(w: &Weap, shooter_half: i32, edge_dist: i32, margin: i32) -> i32 {
    let v = edge_dist + shooter_half - w.fwd;
    if v > 0 { v + margin } else { 0 }
}

/// Distance travelled while halting from speed `sp` (unit_halt_distance), in px.
#[inline]
pub fn halt_px(r: &TypeRow, sp: i32) -> i32 {
    if r.mtype != 0 || sp == 0 || r.acc == 0 {
        return 0;
    }
    (((sp * sp) / r.acc) / 2) >> 8
}

// ---------------------------------------------------------------------------------------------------------------
// Target selection

/// `find_acquire_target`: the nearest enemy (center `xy_length`) the unit can attack within acquisition range. The
/// engine scans its x-sorted unit finder and keeps the *first* minimum, so ties (stacked air units share a pixel)
/// go to the smallest box-left x, then to the unit whose finder edge was inserted last (modelled as the higher lane).
fn nearest_enemy(t: &Tables, s: &[Unit; N], j: usize) -> i32 {
    let me = &s[j];
    let acq = t.rows[me.ty as usize].acq * 32;
    let mut best = NONE;
    let mut bs = i32::MAX;
    let mut bx = i32::MAX;
    let mut k = 0;
    while k < N {
        let o = &s[k];
        if o.alive != 0 && o.owner != me.owner {
            if wsel(t, me, o) >= 0 {
                if edist(t, me, o) <= acq {
                    let sc = xy_length(px(o.x) - px(me.x), px(o.y) - px(me.y));
                    let left = px(o.x) - t.rows[o.ty as usize].dl;
                    if sc < bs || (sc == bs && left <= bx) {
                        bs = sc;
                        bx = left;
                        best = k as i32;
                    }
                }
            }
        }
        k += 1;
    }
    best
}

/// `unit_target_in_weapon_movement_range`: edge distance within max range plus the coast distance if moving.
fn in_move_range(t: &Tables, th: &Theta, me: &Unit, tg: &Unit) -> bool {
    let wi = wsel(t, me, tg);
    if wi < 0 {
        return false;
    }
    let w = &t.rows[me.ty as usize].w[wi as usize];
    let d = edist(t, me, tg);
    if w.min_range != 0 && d <= w.min_range {
        return false;
    }
    d <= w.max_range + move_range(t, th, me, tg)
}

fn move_range(t: &Tables, th: &Theta, me: &Unit, tg: &Unit) -> i32 {
    if th.halt_range == 0 {
        return 0;
    }
    if me.sp == 0 {
        return 0;
    }
    if tg.sp != 0 && dir_err(tg.hd, me.hd) <= 32 {
        return 0;
    }
    halt_px(&t.rows[me.ty as usize], me.sp)
}

/// `on_hit_should_change_target`.
fn should_change(t: &Tables, th: &Theta, s: &[Unit; N], me: &Unit, old: i32, new: i32) -> bool {
    if old == new {
        return false;
    }
    if old < 0 || th.auto_latest != 0 {
        return true;
    }
    let o = &s[old as usize];
    if o.alive == 0 || wsel(t, me, o) < 0 {
        return true;
    }
    in_move_range(t, th, me, &s[new as usize]) && !in_move_range(t, th, me, o)
}

// ---------------------------------------------------------------------------------------------------------------
// Phase A: act

/// Per-lane turn limit for the unit's movement type.
fn turn_limit(r: &TypeRow, th: &Theta) -> i32 {
    if r.mtype == 2 { r.turn } else { r.turn * th.fly_turn8 / 8 }
}

fn move_toward(t: &Tables, th: &Theta, u: &mut Unit, gx: i32, gy: i32) {
    let r = &t.rows[u.ty as usize];
    let want = dir_of(gx - px(u.x), gy - px(u.y));
    let tl = turn_limit(r, th);
    let err = ((want - u.hd + 128) & 255) - 128;
    u.hd = (u.hd + clampi(err, -tl, tl)) & 255;
    if r.mtype == 2 {
        // iscript-driven walker: constant average speed, only while facing roughly the right way
        u.sp = if dir_err(want, u.hd) < 32 { r.top * th.walk_pct / 100 } else { 0 };
    } else {
        u.sp = clampi(u.sp + r.acc, 0, r.top);
    }
}

fn stop_unit(t: &Tables, u: &mut Unit) {
    let r = &t.rows[u.ty as usize];
    if r.mtype == 2 {
        u.sp = 0;
    } else {
        u.sp = if u.sp > r.acc { u.sp - r.acc } else { 0 };
    }
}

fn face(t: &Tables, th: &Theta, u: &mut Unit, gx: i32, gy: i32) {
    let r = &t.rows[u.ty as usize];
    let want = dir_of(gx - px(u.x), gy - px(u.y));
    // heading turns at the full flingy turn rate (only the velocity direction of flyers is halved)
    let tl = r.turn;
    let err = ((want - u.hd + 128) & 255) - 128;
    u.hd = (u.hd + clampi(err, -tl, tl)) & 255;
}

fn advance(u: &mut Unit) {
    let e = DIRECTION_TABLE[(u.hd & 255) as usize];
    u.x += (e[0] * u.sp) >> 8; // |e| <= 256, sp < 2^13: no i64 needed
    u.y += (e[1] * u.sp) >> 8;
}

/// `apply_repulse_field`: flyers sharing a 48 px cell get pushed along a per-unit direction that fans out 32..63 degrees
/// to one side of their travel direction (re-picked every 8 frames), so a clump spreads laterally while it moves.
fn air_repulse(j: usize, s: &[Unit; N], t: &Tables, _th: &Theta, f: i32, seed: u32, u: &mut Unit) {
    let (cx, cy) = (px(s[j].x) / 48, px(s[j].y) / 48);
    let mut strength = 0;
    let mut m = 0;
    while m < N {
        let o = &s[m];
        if o.alive != 0 && t.rows[o.ty as usize].flying != 0 && px(o.x) / 48 == cx && px(o.y) / 48 == cy {
            strength += 1;
        }
        m += 1;
    }
    if strength <= 1 {
        u.rcnt = 0;
        return;
    }
    if u.rinit == 0 {
        u.rdir = (rng(seed, f, u.serial, 200) & 255) as i32;
        u.rinit = 1;
        u.rcnt = 0;
    }
    if u.rcnt > 0 {
        u.rcnt -= 1;
    } else {
        u.rcnt = 7;
        if u.moving != 0 {
            let td = dir_of(u.mx - px(u.x), u.my - px(u.y));
            let idx = (u.rdir - td) & 255;
            let v = (idx % 32) + if idx < 128 { 32 } else { -64 };
            u.rdir = (td + v) & 255;
        }
    }
    let e = DIRECTION_TABLE[(u.rdir & 255) as usize];
    let (mut rx, mut ry) = (e[0] / 2, e[1] / 2);
    if u.moving == 0 {
        let mm = strength / 4 + 1;
        rx = rx * mm / 2;
        ry = ry * mm / 2;
    }
    u.x += rx;
    u.y += ry;
}

/// Phase A for lane `j`. Reads only `s` (start-of-frame snapshot); returns the new own state and hit events.
pub fn lane_act(j: usize, s: &[Unit; N], t: &Tables, th: &Theta, f: i32, seed: u32, ev: &mut [Ev; 2]) -> Unit {
    let mut u = s[j];
    u.hsrc = NONE;
    ev[0].tgt = NONE;
    ev[1].tgt = NONE;
    // ---- pending hits (bullets outlive their owner; bounces need a living owner)
    let mut k = 0;
    while k < 2 {
        if u.hdue[k] == f {
            let w = &t.rows[u.ty as usize].w[u.hw[k] as usize];
            let stage = u.hst[k];
            let tg = u.htgt[k];
            let div = if stage == 0 { 1 } else if stage == 1 { 3 } else { 9 };
            // miss roll once per attack (stage 0), engine: r & 0xff <= dodge (0 on flat ground / vs air)
            let miss = if stage == 0 && th.miss != 0 && w.kind != WK_MELEE && (rng(seed, f, u.serial, 8 + k as u32) & 255) <= 0 { 1 } else { 0 };
            ev[k] = Ev { tgt: tg, ty: u.ty, w: u.hw[k], div, miss, src: j as i32 };
            u.hdue[k] = -1;
            if w.kind == WK_BOUNCE && stage < 2 && u.alive != 0 && miss == 0 {
                // next victim: first enemy (lowest lane here; the engine walks its unit finder) within 96 px of
                // the bullet, not the current or previous victim
                let tp = &s[tg as usize];
                let mut nb = NONE;
                let mut bd = i32::MAX;
                let mut bkey = i32::MAX;
                let mut bdist = 0;
                let from_x = px(tp.x) - 96;
                let mut m = 0;
                while m < N {
                    let o = &s[m];
                    if o.alive != 0 && o.owner != u.owner && m as i32 != tg && m as i32 != u.hprev[k] && wsel(t, &u, o) >= 0 {
                        let dx = (px(o.x) - px(tp.x)).abs();
                        let dy = (px(o.y) - px(tp.y)).abs();
                        if if th.box_find != 0 { box_in_square(t, o, px(tp.x), px(tp.y), 96) } else { dx <= 96 && dy <= 96 } {
                            let d = xy_length(dx, dy);
                            // engine order: the unit finder yields units by their first edge inside the search area
                            // (left edge, or right edge if the unit starts left of the area); first match wins
                            let ro = &t.rows[o.ty as usize];
                            let left = px(o.x) - ro.dl;
                            let key = if left >= from_x { left } else { px(o.x) + ro.dr + 1 };
                            if th.bounce_first != 0 {
                                if key < bkey {
                                    bkey = key;
                                    bdist = d;
                                    nb = m as i32;
                                }
                            } else if d < bd {
                                bd = d;
                                bdist = d;
                                nb = m as i32;
                            }
                        }
                    }
                    m += 1;
                }
                if nb >= 0 {
                    let fl = if w.speed > 0 { (bdist * 256 + w.speed - 1) / w.speed } else { 0 }; // the bullet keeps its speed between victims
                    u.hdue[k] = f + if fl < 1 { 1 } else { fl };
                    u.hprev[k] = tg;
                    u.htgt[k] = nb;
                    u.hst[k] = stage + 1;
                }
            }
        }
        k += 1;
    }
    if u.alive == 0 {
        return u;
    }
    let r = &t.rows[u.ty as usize];
    if u.tgt >= 0 && s[u.tgt as usize].alive == 0 {
        u.tgt = NONE;
    }
    if u.auto >= 0 && s[u.auto as usize].alive == 0 {
        u.auto = NONE;
    }
    let attacking = u.mode == MODE_ATTACK;
    let locked = f < u.lock;
    // BW runs timed orders (AttackMove, AttackUnit) once per 9 frames (`order_process_timer`), and AttackMove scans
    // once per `main_order_timer` = 15; both quirks set when units retarget and how quickly a kill is followed up.
    if u.mtimer > 0 {
        u.mtimer -= 1;
    }
    let mut execute = false;
    if u.ptimer == 0 {
        execute = true;
        u.ptimer = 8;
    } else {
        u.ptimer -= 1;
    }
    if execute && !attacking {
        // ---- AttackMove: retaliation target first, else scan, else keep walking to the goal
        let mut nt = NONE;
        if u.auto >= 0 {
            nt = u.auto;
            u.auto = NONE;
            u.path = 1;
        } else if u.mtimer == 0 {
            u.mtimer = 15;
            nt = nearest_enemy(t, s, j);
            u.path = 2;
        }
        if nt >= 0 {
            u.tgt = nt;
            u.mode = MODE_ATTACK;
            // activate_next_order clears `auto_target_unit` on every order change
            u.auto = NONE;
            u.moving = 0;
            u.ptimer = 0; // the new order runs next frame
        } else {
            u.moving = 1;
            u.mx = u.gx;
            u.my = u.gy;
        }
    } else if execute {
        // ---- AttackUnit
        // attack_unit_reacquire_target
        let mut tg = u.tgt;
        let mut prio = 2; // 2 = none, 1 = valid but out of range, 0 = valid and in range
        if tg >= 0 {
            if wsel(t, &u, &s[tg as usize]) >= 0 {
                prio = if in_move_range(t, th, &u, &s[tg as usize]) { 0 } else { 1 };
            } else {
                tg = NONE;
            }
        }
        if prio != 0 && u.auto >= 0 {
            let a = u.auto as usize;
            if s[a].alive != 0 && wsel(t, &u, &s[a]) >= 0 {
                let pa = if in_move_range(t, th, &u, &s[a]) { 0 } else { 1 };
                if pa < prio {
                    prio = pa;
                    tg = u.auto;
                    u.path = 3;
                }
            } else {
                u.auto = NONE;
            }
        }
        if prio != 0 {
            let nt = nearest_enemy(t, s, j);
            if nt >= 0 {
                tg = nt;
                u.path = 4;
            }
        }
        u.tgt = tg;
        if tg < 0 {
            // order done: back to AttackMove (runs next frame)
            u.mode = MODE_AMOVE;
            u.auto = NONE; // order change: auto target cleared (activate_next_order)
            u.moving = 0;
            u.ptimer = 0;
        } else {
            let o = &s[tg as usize];
            let wi = wsel(t, &u, o) as usize;
            let w = &t.rows[u.ty as usize].w[wi];
            let d = edist(t, &u, o);
            let out = d > w.max_range + move_range(t, th, &u, o) + if u.moving == 0 { th.hyst } else { 0 };
            u.mx = px(o.x);
            u.my = px(o.y);
            u.moving = if out { 1 } else { 0 };
            // ---- fire (attack_unit_fire_weapon)
            if f < u.nfire {
                // sleep until the cooldown ends
                let cd = u.nfire - f;
                if u.ptimer > cd - 1 {
                    u.ptimer = cd - 1;
                }
            } else if f >= u.lock {
                let want = dir_of(u.mx - px(u.x), u.my - px(u.y));
                let faced = dir_err(want, u.hd) <= w.angle;
                let in_rng = d <= w.max_range && (w.min_range == 0 || d >= w.min_range);
                if in_rng && !faced {
                    u.ptimer = 0;
                } else if in_rng {
                    let jit = (rng(seed, f, u.serial, 0) & 3) as i32;
                    u.nfire = f + w.cooldown + jit - 1;
                    u.lock = f + w.t_lock;
                    let span = if w.t_dmg_span > 0 { (rng(seed, f, u.serial, 1) % (w.t_dmg_span as u32 + 1)) as i32 } else { 0 };
                    // bullet weapons: kinematic flight (acceleration from rest) to the target's box
                    let fl = if w.kind == WK_FLY || w.kind == WK_BOUNCE {
                        let half = (r.dl + r.dr + 1) / 2;
                        w.t_init + flight_frames(w, bullet_need(w, half, d, th.hit_margin)) + th.fly_off + if w.kind == WK_BOUNCE { th.bounce_off } else { 0 }
                    } else if w.kind == WK_APPEAR {
                        w.t_init
                    } else {
                        0
                    };
                    let due = f + w.t_dmg + th.dmg_off + span + if fl < 0 { 0 } else { fl };
                    let slot = if u.hdue[0] < 0 { 0 } else if u.hdue[1] < 0 { 1 } else { 2 };
                    if slot < 2 {
                        u.hdue[slot] = if due <= f { f + 1 } else { due };
                        u.htgt[slot] = tg;
                        u.hst[slot] = 0;
                        u.hw[slot] = wi as i32;
                        u.hprev[slot] = NONE;
                    } else {
                        u.ovf += 1;
                    }
                    // next execution when the cooldown ends
                    let cd = u.nfire - f;
                    if u.ptimer > cd - 1 {
                        u.ptimer = cd - 1;
                    }
                }
            }
        }
    }
    // ---- motion, every frame, toward the target position stored at the last order execution
    if locked {
        stop_unit(t, &mut u);
    } else if u.moving != 0 {
        let (mx, my) = (u.mx, u.my);
        move_toward(t, th, &mut u, mx, my);
    } else {
        stop_unit(t, &mut u);
        if u.mode == MODE_ATTACK {
            let (mx, my) = (u.mx, u.my);
            face(t, th, &mut u, mx, my);
        }
    }
    let (ox, oy) = (u.x, u.y);
    advance(&mut u);
    if r.flying != 0 && th.air_k != 0 {
        air_repulse(j, s, t, th, f, seed, &mut u);
    }
    // Ground units cannot enter another ground unit's box (BW's collision wait; produces the surround jams that
    // limit how many zerglings reach a marine line). Judged against the start-of-frame snapshot.
    if th.block != 0 && r.flying == 0 && (u.x != ox || u.y != oy) {
        let mut m = 0;
        while m < N {
            let o = &s[m];
            if m != j && o.alive != 0 {
                let ro = &t.rows[o.ty as usize];
                if ro.flying == 0 {
                    let hx = (r.dl + r.dr + 1 + ro.dl + ro.dr + 1) / 2;
                    let hy = (r.du + r.dd + 1 + ro.du + ro.dd + 1) / 2;
                    if (px(u.x) - px(o.x)).abs() < hx - th.block_slack && (px(u.y) - px(o.y)).abs() < hy - th.block_slack {
                        u.x = ox;
                        u.y = oy;
                        u.sp = 0;
                        break;
                    }
                }
            }
            m += 1;
        }
    }
    u
}

// ---------------------------------------------------------------------------------------------------------------
// Phase S: separation

/// Ground units push apart (Jacobi, reads `p` = positions after phase A). Flyers optionally repulse softly.
pub fn lane_sep(j: usize, p: &[Unit; N], t: &Tables, th: &Theta) -> (i32, i32) {
    let me = &p[j];
    let mut dx_acc = 0;
    let mut dy_acc = 0;
    if me.alive == 0 {
        return (0, 0);
    }
    let rm = &t.rows[me.ty as usize];
    let k = if rm.flying != 0 { 0 } else { th.sep_k };
    if k == 0 {
        return (0, 0);
    }
    let mut m = 0;
    while m < N {
        let o = &p[m];
        if m != j && o.alive != 0 && t.rows[o.ty as usize].flying == rm.flying {
            let ro = &t.rows[o.ty as usize];
            // overlap of the two boxes (px)
            let hx = (rm.dl + rm.dr + 1 + ro.dl + ro.dr + 1) / 2;
            let hy = (rm.du + rm.dd + 1 + ro.du + ro.dd + 1) / 2;
            let ddx = px(me.x) - px(o.x);
            let ddy = px(me.y) - px(o.y);
            let ox = hx - ddx.abs();
            let oy = hy - ddy.abs();
            if ox > 0 && oy > 0 {
                // push along the axis of least penetration; ties and exact stacks broken by lane order
                if ox < oy {
                    let sgn = if ddx > 0 { 1 } else if ddx < 0 { -1 } else if j < m { -1 } else { 1 };
                    dx_acc += sgn * ox * k / 2;
                } else {
                    let sgn = if ddy > 0 { 1 } else if ddy < 0 { -1 } else if j < m { -1 } else { 1 };
                    dy_acc += sgn * oy * k / 2;
                }
            }
        }
        m += 1;
    }
    // k is /256 of the overlap, accumulated in fp8 already because px() overlaps are integers: scale by 256/256
    (dx_acc, dy_acc)
}

// ---------------------------------------------------------------------------------------------------------------
// Phase D: damage (weapon_deal_damage, verbatim fp8 arithmetic)

#[inline]
fn fp_mul(a: i32, b: i32) -> i32 {
    (a * b) >> 8
}

/// Returns (hp damage, shield damage) in fp8 for one hit of weapon `w` (`div` = bounce divisor) on target row `tr`.
pub fn damage_of(w: &Weap, div: i32, tr: &TypeRow, shield_now: i32) -> (i32, i32) {
    let mut damage = w.dmg;
    if div != 0 {
        damage /= div;
    }
    if damage < 128 {
        damage = 128;
    }
    let mut shield_damage = 0;
    if tr.has_shield != 0 && shield_now >= 256 {
        // plasma shield upgrades: level 0 in L1
        shield_damage = if damage > shield_now { shield_now } else { damage };
        damage -= shield_damage;
    }
    if w.dtype != DT_IGNORE_ARMOR {
        let armor = tr.armor * 256;
        damage = if damage > armor { damage - armor } else { 0 };
    }
    match w.dtype {
        DT_NONE => damage = 0,
        DT_EXPLOSIVE => {
            if tr.size == 0 {
                damage = 0;
            } else if tr.size == 1 {
                damage = fp_mul(damage, 128);
            } else if tr.size == 2 {
                damage = fp_mul(damage, 192);
            }
        }
        DT_CONCUSSIVE => {
            if tr.size == 0 {
                damage = 0;
            } else if tr.size == 2 {
                damage = fp_mul(damage, 128);
            } else if tr.size == 3 {
                damage = fp_mul(damage, 64);
            }
        }
        _ => {}
    }
    if shield_damage == 0 && damage < 128 {
        damage = 128;
    }
    (damage, shield_damage)
}

/// Phase D for lane `m`: apply every event aimed at me in lane order.
pub fn lane_damage(m: usize, u0: &Unit, evs: &[[Ev; 2]; N], t: &Tables, f: i32) -> Unit {
    let mut u = *u0;
    u.hsrc = NONE;
    if u.alive == 0 {
        return u;
    }
    let tr = &t.rows[u.ty as usize];
    let mut j = 0;
    while j < N {
        let mut k = 0;
        while k < 2 {
            let e = &evs[j][k];
            if e.tgt == m as i32 && e.miss == 0 && u.alive != 0 {
                let w = &t.rows[e.ty as usize].w[e.w as usize];
                let (dmg, sd) = damage_of(w, e.div, tr, u.sh);
                u.hsrc = e.src;
                if sd != 0 {
                    u.sh -= sd;
                }
                if dmg < u.hp {
                    u.hp -= dmg;
                } else {
                    u.hp = 0;
                    u.alive = 0;
                    u.dead_f = f;
                }
            }
            k += 1;
        }
        j += 1;
    }
    u
}

/// Phase R for lane `m`: retaliation targets (`on_unit_damage` + `on_hit_aoe_change_target`).
pub fn lane_react(m: usize, p: &[Unit; N], t: &Tables, th: &Theta) -> i32 {
    let me = &p[m];
    let mut auto = me.auto;
    if th.retaliate == 0 || me.alive == 0 {
        return auto;
    }
    let mut j = 0;
    while j < N {
        let src = p[j].hsrc;
        if src >= 0 && p[j].alive != 0 && p[src as usize].owner != me.owner {
            let near = j == m || (th.aoe != 0 && p[j].owner == me.owner && if th.box_find != 0 { box_in_square(t, me, px(p[j].x), px(p[j].y), th.aoe_r) } else { (px(p[j].x) - px(me.x)).abs() <= th.aoe_r && (px(p[j].y) - px(me.y)).abs() <= th.aoe_r });
            if near && wsel(t, me, &p[src as usize]) >= 0 && p[src as usize].alive != 0 {
                if should_change(t, th, p, me, auto, src) {
                    auto = src;
                }
            }
        }
        j += 1;
    }
    auto
}

// ---------------------------------------------------------------------------------------------------------------
// Whole-game step (the CPU driver; the GPU kernel runs the same lane functions with shuffles)

impl Game {
    pub fn new(seed: u32) -> Game {
        Game { u: [Unit { alive: 0, tgt: NONE, auto: NONE, hdue: [-1; 2], htgt: [NONE; 2], hprev: [NONE; 2], hsrc: NONE, dead_f: -1, ..Unit::default() }; N], frame: 0, seed }
    }

    pub fn count(&self, owner: i32) -> i32 {
        let mut c = 0;
        for u in self.u.iter() {
            if u.alive != 0 && u.owner == owner {
                c += 1;
            }
        }
        c
    }

    /// Advance one frame.
    pub fn step(&mut self, t: &Tables, th: &Theta) {
        self.step_with(t, th, &mut |_, _| {});
    }

    /// `step`, reporting every landed hit as (event, final hp+shield damage in fp8) for damage-chain audits.
    pub fn step_with(&mut self, t: &Tables, th: &Theta, cb: &mut dyn FnMut(&Ev, i32)) {
        let f = self.frame;
        let snap = self.u;
        let mut evs = [[Ev::default(); 2]; N];
        let mut a = snap;
        let mut j = 0;
        while j < N {
            a[j] = lane_act(j, &snap, t, th, f, self.seed, &mut evs[j]);
            j += 1;
        }
        // separation from post-A positions
        let mut b = a;
        j = 0;
        while j < N {
            let (dx, dy) = lane_sep(j, &a, t, th);
            b[j].x += dx;
            b[j].y += dy;
            j += 1;
        }
        // damage log (read-only audit of what `lane_damage` is about to apply)
        {
            let mut j = 0;
            while j < N {
                let mut k = 0;
                while k < 2 {
                    let e = &evs[j][k];
                    if e.tgt >= 0 && e.miss == 0 && b[e.tgt as usize].alive != 0 {
                        let w = &t.rows[e.ty as usize].w[e.w as usize];
                        let tg = &b[e.tgt as usize];
                        let (d, sd) = damage_of(w, e.div, &t.rows[tg.ty as usize], tg.sh);
                        cb(e, d + sd);
                    }
                    k += 1;
                }
                j += 1;
            }
        }
        // damage
        let mut c = b;
        j = 0;
        while j < N {
            c[j] = lane_damage(j, &b[j], &evs, t, f);
            j += 1;
        }
        // reaction
        let mut d = c;
        j = 0;
        while j < N {
            d[j].auto = lane_react(j, &c, t, th);
            j += 1;
        }
        self.u = d;
        self.frame = f + 1;
    }
}
