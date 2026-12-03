//! `profile` feature: per-call effect classification and timing of every per-entity update in the frame driver
//! (docs/exact_skip_design.md). CPU only, single-threaded (global state).
//!
//! Two deterministic passes over the same replay:
//! 1. `Mode::Classify`: `CpuMem::wr` reports every value-changing write; each bracketed call is classified by what it
//!    changed: `NOOP` (nothing), `TIMER` (only countdown words of its own unit, or image `wait`), `REGEN` (also its
//!    own shields / energy / hp), `WORK` (anything else, incl. the LCG). The category goes on a tape.
//! 2. `Mode::Time`: no write tracking; each call is timed and charged to the category read back from the tape
//!    (same call sequence, the sim is deterministic).
//!
//! "pred" marks calls whose idleness is knowable *before* the call from cheap state (the precondition a skip would
//! test): main order gated by `order_process_timer != 0` on a non-per-frame order; every image of the sprite waiting;
//! sprite footprint and fog unchanged since the unit's last evaluation; secondary order without a handler. Sites
//! that read only their own unit (values, movement, hidden) count as predictable when their effect is idle.
#![allow(static_mut_refs)]
use crate::enums::orders;
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::types::NIL;
use std::vec::Vec;
use std::string::String;
use std::fmt::Write as _;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Site {
    Dead,
    Move,
    Sprite,
    Values,
    Main,
    Second,
    Iscript,
    Hidden,
    Bullet,
    Thingy,
}
pub const N_SITE: usize = 10;
const SITE_NAMES: [&str; N_SITE] =
    ["dead_unit", "unit_movement", "unit_sprite", "unit_values", "main_order", "secondary_order", "unit_iscript", "hidden_unit", "bullet", "thingy"];
const KEY_NAMES: [&str; N_SITE] = ["-", "movement_state", "fog/pos clean", "-", "order_type", "secondary_order", "images running", "order_type", "-", "-"];
pub const NOOP: u8 = 0;
pub const TIMER: u8 = 1;
pub const REGEN: u8 = 2;
pub const WORK: u8 = 3;
const CAT_NAMES: [&str; 4] = ["noop", "timer", "regen", "work"];
const NK: usize = 256;
const WMAX: usize = 64;
const RUN_MAX: usize = 4096;

pub struct Prof {
    mode: u8,
    nw: usize,
    w: [u32; WMAX],
    tv_epoch: u64,
    tape: Vec<u8>,
    tape_i: usize,
    /// [site][key][cat]: calls / ticks; `pc`/`pt`: predictable-idle calls / ticks per site
    cnt: Vec<[u64; 4]>,
    tim: Vec<[u64; 4]>,
    pc: [u64; N_SITE],
    viol: [u64; N_SITE],
    pt: [u64; N_SITE],
    frame_ticks: u64,
    frame_t0: u64,
    calls: u64,
    images: u64,
    images_waiting: u64,
    images_fixed: u64,
    /// per unit, this frame: bit0 touched, bit1 effect work (WORK), bit2 not strict-idle (REGEN|WORK), bit3 not pred-idle
    uf: [u8; UNIT_CAP as usize],
    run: [u32; UNIT_CAP as usize],
    run_hist: Vec<u64>,
    /// per frame: touched, effect-busy, strict-busy, pred-busy, bullets, thingies
    pub frames: Vec<[u16; 6]>,
    nb: u16,
    nt: u16,
    // sprite clean-cache (what a skip would keep)
    last_sp: [u16; UNIT_CAP as usize],
    last_pos: [(i32, i32); UNIT_CAP as usize],
    last_epoch: [u64; UNIT_CAP as usize],
    last_vf: [u32; UNIT_CAP as usize],
    // per-key extra
    key: u32,
    pred: bool,
}

static mut OPC: [u64; 256] = [0; 256];
static mut P: Option<std::boxed::Box<Prof>> = None;

#[inline(always)]
fn p() -> Option<&'static mut Prof> {
    unsafe { P.as_deref_mut() }
}

extern "C" {
    fn mach_absolute_time() -> u64;
}
#[inline(always)]
fn now() -> u64 {
    unsafe { mach_absolute_time() }
}

/// Start a pass. `classify = true` clears everything; `false` keeps the tape and clears the timers.
pub fn start(classify: bool) {
    unsafe {
        if classify || P.is_none() {
            P = Some(std::boxed::Box::new(Prof {
                mode: 0,
                nw: 0,
                w: [0; WMAX],
                tv_epoch: 0,
                tape: Vec::new(),
                tape_i: 0,
                cnt: std::vec![[0; 4]; N_SITE * NK],
                tim: std::vec![[0; 4]; N_SITE * NK],
                pc: [0; N_SITE],
                viol: [0; N_SITE],
                pt: [0; N_SITE],
                frame_ticks: 0,
                frame_t0: 0,
                calls: 0,
                images: 0,
                images_waiting: 0,
                images_fixed: 0,
                uf: [0; UNIT_CAP as usize],
                run: [0; UNIT_CAP as usize],
                run_hist: std::vec![0; RUN_MAX + 1],
                frames: Vec::new(),
                nb: 0,
                nt: 0,
                last_sp: [NIL; UNIT_CAP as usize],
                last_pos: [(0, 0); UNIT_CAP as usize],
                last_epoch: [u64::MAX; UNIT_CAP as usize],
                last_vf: [0; UNIT_CAP as usize],
                key: 0,
                pred: false,
            }));
        }
        let q = P.as_deref_mut().unwrap();
        q.mode = if classify { 1 } else { 2 };
        q.tape_i = 0;
        if !classify {
            for c in q.tim.iter_mut() {
                *c = [0; 4];
            }
            q.pt = [0; N_SITE];
            q.frame_ticks = 0;
        }
    }
}

/// Hook in `CpuMem::wr`.
#[inline(always)]
pub fn on_write(addr: u32, old: u32, new: u32) {
    if old == new {
        return;
    }
    if let Some(q) = p() {
        if q.mode != 1 {
            return;
        }
        let tv0 = map::tile_visible.base.wrapping_add(map::tile_visible.off);
        if addr.wrapping_sub(tv0) < arr_words::<u8>(MAP_TILES_MAX) {
            q.tv_epoch += 1;
        }
        if q.nw < WMAX {
            q.w[q.nw] = addr;
        }
        q.nw += 1;
    }
}

fn addr<T>(f: Fld<T>, slot: u32) -> u32 {
    f.base.wrapping_add(slot.wrapping_mul(f.stride)).wrapping_add(f.off)
}
fn in_field<T: Word>(f: Fld<T>, slot: u32, a: u32) -> bool {
    a.wrapping_sub(addr(f, slot)) < arr_words::<T>(f.len)
}

fn classify_write(u: u32, a: u32) -> u8 {
    // image wait of any image (only the call's own images are ever touched by a countdown)
    let rel = a.wrapping_sub(image::wait.base.wrapping_add(image::wait.off));
    if rel % image::wait.stride == 0 && rel / image::wait.stride < IMAGE_CAP {
        return TIMER;
    }
    if u >= UNIT_CAP {
        return WORK;
    }
    macro_rules! any {
        ($($f:expr),*) => { false $(|| in_field($f, u, a))* };
    }
    if any!(unit::main_order_timer, unit::ground_weapon_cooldown, unit::air_weapon_cooldown, unit::spell_cooldown,
        unit::order_process_timer, unit::secondary_order_timer, unit::cycle_counter, unit::move_target_timer,
        unit::remove_timer, unit::attack_notify_timer, unit::last_event_timer, unit::stasis_timer, unit::stim_timer,
        unit::ensnare_timer, unit::defensive_matrix_timer, unit::irradiate_timer, unit::lockdown_timer,
        unit::maelstrom_timer, unit::plague_timer, unit::storm_timer, unit::remaining_build_time)
        || in_field(unit::acid_spore_time, u, a)
    {
        return TIMER;
    }
    if in_field(unit::shield_points, u, a) || in_field(unit::energy, u, a) || in_field(thingy::hp, u, a) {
        return REGEN;
    }
    WORK
}

/// Orders handled before the `order_process_timer` gate (execute_main_order's first and second switch).
fn per_frame_order(o: u16) -> bool {
    use orders::*;
    matches!(
        o,
        Die | IncompleteWarping | NukeTrack | WarpIn | TurretGuard | TurretAttack | DroneBuild | PlaceBuilding | PlaceProtossBuilding
            | ConstructingBuilding | Repair | ZergBirth | ZergUnitMorph | IncompleteBuilding | IncompleteMorphing | ScarabAttack
            | RechargeShieldsUnit | BuildingLand | BuildingLiftoff | ResearchTech | Upgrade | GatheringInterrupted | GatherWaitInterrupted
            | RechargeShieldsUnitRemoveOverlay | Sieging | Unsieging | ArchonWarp | CompletingArchonSummon | NukeTrain | InitializeArbiter
            | ResetCollision | ResetHarvestCollision | CTFCOP2 | SelfDestructing | Critter | MedicHeal | HealMove | MedicHoldPosition
            | MedicHealToIdle | DarkArchonMeld
    )
}
/// Secondary orders with a handler (execute_secondary_order).
fn secondary_has_handler(o: u16) -> bool {
    use orders::*;
    matches!(o, Hallucination2 | BuildAddon | Train | TrainFighter | ShieldBattery | SpawningLarva | SpreadCreep | Cloak | Decloak | CloakNearbyUnits)
}

/// An image with wait 0 whose script from `pc` is only `followmaingraphic` / `goto` up to a `wait 1` that resumes at
/// `pc` (shadows, overlays: "L: wait 1; followmaingraphic; goto L"), and whose frame already equals the main image's:
/// running it writes nothing (a fixed point of iscript_execute).
pub fn image_fixed_point<M: Mem>(g: &GameState<'_, M>, image: u16) -> bool {
    use crate::enums::iscript_opcodes::*;
    let pr = &g.t.iscript.program;
    let at = |i: u32| pr.get(i as usize).copied().unwrap_or(-1);
    let pc0 = g.get(image::program_counter, image);
    let mut pc = pc0;
    let mut follows = false;
    for _ in 0..6 {
        match at(pc) {
            x if x == opc_followmaingraphic => {
                follows = true;
                pc += 1;
            }
            x if x == opc_goto => pc = at(pc + 1) as u32,
            x if x == opc_wait => {
                // `wait 1` suspends with wait 0 at pc + 2: a fixed point only if that is pc0 itself
                if at(pc + 1) != 1 || pc + 2 != pc0 {
                    return false;
                }
                if !follows {
                    return true;
                }
                let main = g.get(sprite::main_image, g.get(image::sprite, image));
                if main == NIL || main == image {
                    return false;
                }
                let fl = crate::enums::image_t::flag_horizontally_flipped;
                return g.get(image::frame_index, image) == g.get(image::frame_index, main)
                    && (g.get(image::flags, image) & fl) == (g.get(image::flags, main) & fl);
            }
            _ => return false,
        }
    }
    false
}

/// Before the call: compute the key and the "predictably idle" precondition. Returns the start tick.
#[inline(never)]
pub fn begin<M: Mem>(g: &GameState<'_, M>, site: Site, u: u32) -> u64 {
    let q = match p() {
        Some(q) => q,
        None => return 0,
    };
    if q.mode == 1 {
        q.nw = 0;
        let (key, pred) = match site {
            Site::Move => (g.get(unit::movement_state, u) as u32, true),
            Site::Main => {
                let o = g.get(unit::order_type, u);
                // order_Nothing with an empty queue does nothing when the timer fires either
                let nothing = o == orders::Nothing && g.list_empty(list(unit::order_queue, u as u32));
                (o as u32, !per_frame_order(o) && (g.get(unit::order_process_timer, u) != 0 || nothing))
            }
            Site::Second => {
                let o = g.get(unit::secondary_order_type, u);
                (o as u32, !secondary_has_handler(o))
            }
            Site::Iscript => {
                let sp = g.get(thingy::sprite, u);
                let mut running = 0u32;
                let mut idle = true;
                if sp != NIL {
                    let mut i = g.list_front(list(sprite::images, sp as u32));
                    while i != NIL {
                        q.images += 1;
                        let pc = g.get(image::program_counter, i);
                        if g.get(image::wait, i) != 0 {
                            q.images_waiting += 1;
                        } else if image_fixed_point(g, i) {
                            q.images_fixed += 1;
                        } else {
                            running += 1;
                            let op = g.t.iscript.program.get(pc as usize).copied().unwrap_or(255) as usize;
                            unsafe { OPC[op.min(255)] += 1 };
                        }
                        idle &= !matches!(g.get(image::modifier, i), 2 | 4 | 5 | 7 | 17);
                        i = g.link_next(image::link, i);
                    }
                }
                (running.min(3), running == 0 && idle)
            }
            Site::Sprite => {
                let sp = g.get(thingy::sprite, u);
                let ui = u as usize;
                let (pos, vf) = if sp != NIL {
                    let x = g.get_xy(sprite::position, sp);
                    ((x.x, x.y), g.get(sprite::visibility_flags, sp))
                } else {
                    ((0, 0), 0)
                };
                let clean = sp == q.last_sp[ui] && pos == q.last_pos[ui] && q.tv_epoch == q.last_epoch[ui] && vf == q.last_vf[ui];
                ((!clean) as u32, clean)
            }
            Site::Hidden => (g.get(unit::order_type, u) as u32, true),
            _ => (0, true),
        };
        q.key = key.min(NK as u32 - 1);
        q.pred = pred;
    }
    now()
}

/// After the call: classify (pass 1) or time (pass 2).
#[inline(never)]
pub fn end<M: Mem>(g: &GameState<'_, M>, site: Site, u: u32, t0: u64) {
    let t1 = now();
    let q = match p() {
        Some(q) => q,
        None => return,
    };
    let s = site as usize;
    q.calls += 1;
    if q.mode == 1 {
        let mut cat = NOOP;
        if q.nw > WMAX {
            cat = WORK;
        } else {
            for k in 0..q.nw {
                cat = cat.max(classify_write(u, q.w[k]));
            }
        }
        if q.pred && cat > TIMER {
            q.viol[s] += 1;
        }
        let pred = match site {
            Site::Main | Site::Iscript | Site::Sprite | Site::Second => q.pred && cat <= TIMER,
            _ => cat <= TIMER,
        };
        if site == Site::Sprite && u < UNIT_CAP {
            let sp = g.get(thingy::sprite, u);
            let ui = u as usize;
            q.last_sp[ui] = sp;
            if sp != NIL {
                let x = g.get_xy(sprite::position, sp);
                q.last_pos[ui] = (x.x, x.y);
                q.last_vf[ui] = g.get(sprite::visibility_flags, sp);
            }
            q.last_epoch[ui] = q.tv_epoch;
        }
        // a site predicted idle must have been idle: a counterexample is a design bug, so it is counted as WORK
        q.tape.push(cat | (pred as u8) << 2);
        q.cnt[s * NK + q.key as usize][cat as usize] += 1;
        if pred {
            q.pc[s] += 1;
        }
        if u < UNIT_CAP {
            let f = &mut q.uf[u as usize];
            *f |= 1;
            if cat == WORK {
                *f |= 2;
            }
            if cat > TIMER {
                *f |= 4;
            }
            // sleepable: every site idle and predictable, except the sprite pass (kept running; see the design doc)
            if !pred && site != Site::Sprite {
                *f |= 8;
            }
        } else if site == Site::Bullet {
            q.nb += 1;
        } else if site == Site::Thingy {
            q.nt += 1;
        }
    } else if q.mode == 2 {
        let b = q.tape.get(q.tape_i).copied().unwrap_or(WORK);
        q.tape_i += 1;
        let dt = t1.wrapping_sub(t0);
        // key is not re-derived in pass 2: time goes to key 0 of the category; per-key time comes from pass-1 counts
        q.tim[s * NK][(b & 3) as usize] += dt;
        if b & 4 != 0 {
            q.pt[s] += dt;
        }
    }
}

pub fn frame_begin() {
    if let Some(q) = p() {
        q.frame_t0 = now();
    }
}

pub fn frame_end() {
    let t1 = now();
    let q = match p() {
        Some(q) => q,
        None => return,
    };
    q.frame_ticks += t1.wrapping_sub(q.frame_t0);
    if q.mode != 1 {
        return;
    }
    let mut c = [0u16; 6];
    for u in 0..UNIT_CAP as usize {
        let f = q.uf[u];
        if f & 1 != 0 {
            c[0] += 1;
            c[1] += (f >> 1 & 1) as u16;
            c[2] += (f >> 2 & 1) as u16;
            c[3] += (f >> 3 & 1) as u16;
            if f & 8 == 0 {
                q.run[u] += 1;
            } else {
                flush(q, u);
            }
        } else {
            flush(q, u);
        }
        q.uf[u] = 0;
    }
    c[4] = q.nb;
    c[5] = q.nt;
    q.nb = 0;
    q.nt = 0;
    q.frames.push(c);
}

fn flush(q: &mut Prof, u: usize) {
    if q.run[u] > 0 {
        q.run_hist[(q.run[u] as usize).min(RUN_MAX)] += 1;
        q.run[u] = 0;
    }
}

/// Text report of both passes; `extra` names the replay. `tick_ns` converts ticks.
pub fn report(extra: &str) -> String {
    let q = match p() {
        Some(q) => q,
        None => return String::new(),
    };
    let mut tb = (0u32, 0u32);
    #[repr(C)]
    struct Tb(u32, u32);
    extern "C" {
        fn mach_timebase_info(i: *mut Tb) -> i32;
    }
    let mut x = Tb(1, 1);
    unsafe { mach_timebase_info(&mut x) };
    tb.0 = x.0;
    tb.1 = x.1;
    let ns = |t: u64| t as f64 * tb.0 as f64 / tb.1 as f64;
    // overhead of one empty bracket (pass-2 cost of begin/end with no body)
    let n = 200_000u64;
    let mut oh = 0u64;
    for _ in 0..n {
        let a = now();
        let b = now();
        oh += b.wrapping_sub(a);
    }
    let oh_ns = ns(oh) / n as f64;
    let frame_ns = ns(q.frame_ticks);
    let nfr = q.frames.len().max(1);
    let mut s = String::new();
    let _ = writeln!(s, "== profile {extra}: {} frames, frame time {:.1} us/frame (instrumented), {} bracketed calls, clock overhead {:.1} ns/call",
        q.frames.len(), frame_ns / 1e3 / nfr as f64, q.calls / 2, oh_ns);
    let _ = writeln!(s, "{:<16} {:>10} {:>6} {:>6} {:>6} {:>6} {:>6} | {:>7} {:>6} {:>6} {:>6} {:>6} {:>6}",
        "site", "calls", "noop%", "timr%", "regn%", "work%", "pred%", "time%", "noop", "timer", "regen", "work", "pred");
    let mut sum_t = 0.0;
    let mut sum_pred_t = 0.0;
    for st in 0..N_SITE {
        let mut c = [0u64; 4];
        for k in 0..NK {
            for j in 0..4 {
                c[j] += q.cnt[st * NK + k][j];
            }
        }
        let calls: u64 = c.iter().sum();
        if calls == 0 {
            continue;
        }
        let t = q.tim[st * NK];
        let tn: [f64; 4] = core::array::from_fn(|j| (ns(t[j]) - oh_ns * c[j] as f64).max(0.0));
        let tt: f64 = tn.iter().sum();
        let pt = (ns(q.pt[st]) - oh_ns * q.pc[st] as f64).max(0.0);
        sum_t += tt;
        sum_pred_t += pt;
        let pc = |v: u64| 100.0 * v as f64 / calls as f64;
        let pf = |v: f64| 100.0 * v / frame_ns;
        let _ = writeln!(s, "{:<16} {:>10} {:>6.1} {:>6.1} {:>6.1} {:>6.1} {:>6.1} | {:>7.2} {:>6.2} {:>6.2} {:>6.2} {:>6.2} {:>6.2}",
            SITE_NAMES[st], calls, pc(c[0]), pc(c[1]), pc(c[2]), pc(c[3]), pc(q.pc[st]), pf(tt), pf(tn[0]), pf(tn[1]), pf(tn[2]), pf(tn[3]), pf(pt));
    }
    let bracket_oh = oh_ns * (q.calls / 2) as f64;
    let _ = writeln!(s, "(time% columns: share of instrumented frame time with the clock overhead removed; outside brackets {:.1}%, clock overhead {:.1}%)",
        100.0 * (frame_ns - sum_t - bracket_oh) / frame_ns, 100.0 * bracket_oh / frame_ns);
    let _ = writeln!(s, "predictable-idle time (upper bound on what per-site skips remove): {:.1}% of frame time", 100.0 * sum_pred_t / frame_ns);
    let _ = writeln!(s, "precondition violations (pred but not idle) per site: {:?}", q.viol);
    {
        let mut v: Vec<(usize, u64)> = unsafe { OPC.iter().copied().enumerate().filter(|x| x.1 > 0).collect() };
        v.sort_by_key(|x| core::cmp::Reverse(x.1));
        let _ = writeln!(s, "opcode at pc of running (wait 0) images, per frame: {:?}", v.iter().take(8).map(|x| (x.0, x.1 / nfr as u64)).collect::<Vec<_>>());
        unsafe { OPC = [0; 256] };
    }
    let _ = writeln!(s, "images: {} executed per frame, {:.1}% waiting (pure wait-- path), {:.1}% fixed-point (follower loop, no write)", q.images / nfr as u64, 100.0 * q.images_waiting as f64 / q.images.max(1) as f64, 100.0 * q.images_fixed as f64 / q.images.max(1) as f64);
    // per-key breakdown for the keyed sites
    for st in [Site::Move as usize, Site::Main as usize, Site::Second as usize, Site::Iscript as usize, Site::Sprite as usize] {
        let mut rows: Vec<(usize, [u64; 4])> = (0..NK).map(|k| (k, q.cnt[st * NK + k])).filter(|r| r.1.iter().sum::<u64>() > 0).collect();
        rows.sort_by_key(|r| core::cmp::Reverse(r.1.iter().sum::<u64>()));
        let _ = write!(s, "{} by {} (calls/frame: noop timer regen work):", SITE_NAMES[st], KEY_NAMES[st]);
        for (k, c) in rows.iter().take(12) {
            let f = |v: u64| v as f64 / nfr as f64;
            let _ = write!(s, " [{k}: {:.1} {:.1} {:.1} {:.1}]", f(c[0]), f(c[1]), f(c[2]), f(c[3]));
        }
        let _ = writeln!(s);
    }
    sub_report(&mut s, &ns, oh_ns, frame_ns, nfr);
    // unit-level idleness
    let (mut tch, mut b1, mut b2, mut b3) = (0u64, 0u64, 0u64, 0u64);
    for c in &q.frames {
        tch += c[0] as u64;
        b1 += c[1] as u64;
        b2 += c[2] as u64;
        b3 += c[3] as u64;
    }
    let _ = writeln!(s, "unit-frames {} ({:.1}/frame): effect-busy {:.1}%, not strict-idle (regen/work) {:.1}%, not pred-idle {:.1}%",
        tch, tch as f64 / nfr as f64, 100.0 * b1 as f64 / tch.max(1) as f64, 100.0 * b2 as f64 / tch.max(1) as f64, 100.0 * b3 as f64 / tch.max(1) as f64);
    // idle run lengths (pred-idle), weighted by frames
    let tot: u64 = q.run_hist.iter().enumerate().map(|(l, c)| l as u64 * c).sum();
    let mut acc = 0u64;
    let _ = write!(s, "pred-idle runs: {} runs, {} unit-frames; share of idle unit-frames in runs >= L:", q.run_hist.iter().sum::<u64>(), tot);
    let mut cum = std::vec![0u64; RUN_MAX + 2];
    for l in (0..=RUN_MAX).rev() {
        acc += l as u64 * q.run_hist[l];
        cum[l] = acc;
    }
    for l in [2usize, 4, 8, 16, 32, 64, 128, 512] {
        let _ = write!(s, " L{l} {:.0}%", 100.0 * cum[l] as f64 / tot.max(1) as f64);
    }
    let _ = writeln!(s);
    s
}

/// Per-frame counts for the GPU tile analysis: 6 little-endian u16 per frame.
pub fn frames_bytes() -> Vec<u8> {
    let mut v = Vec::new();
    if let Some(q) = p() {
        for c in &q.frames {
            for w in c {
                v.extend_from_slice(&w.to_le_bytes());
            }
        }
    }
    v
}

/// Time-only inclusive sub-timers (pass 2), for the movement / global breakdown.
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum Subs { TerrColl, UnitColl, Repulse, MoveValues, Triggers, PathTo, PathState, FinderReinsert, FinderSearch, Vision, Creep, IscriptImage }
const SUB_NAMES: [&str; 12] = ["TerrColl", "UnitColl", "Repulse", "MoveValues", "Triggers", "PathTo", "PathState", "FinderReinsert", "FinderSearch", "Vision", "Creep", "IscriptImage"];
static mut SUB_T: [u64; 12] = [0; 12];
static mut SUB_N: [u64; 12] = [0; 12];
pub struct Sub(u8, u64);
impl Sub {
    #[inline(always)]
    pub fn new(id: Subs) -> Sub {
        Sub(id as u8, now())
    }
}
impl Drop for Sub {
    #[inline(always)]
    fn drop(&mut self) {
        if let Some(q) = p() {
            if q.mode == 2 {
                unsafe {
                    SUB_T[self.0 as usize] += now().wrapping_sub(self.1);
                    SUB_N[self.0 as usize] += 1;
                }
            }
        }
    }
}
fn sub_report(s: &mut String, ns: &dyn Fn(u64) -> f64, oh_ns: f64, frame_ns: f64, nfr: usize) {
    let _ = write!(s, "sub-timers (inclusive, % of instrumented frame, calls/frame):");
    for i in 0..SUB_NAMES.len() {
        let (t, n) = unsafe { (SUB_T[i], SUB_N[i]) };
        let _ = write!(s, " {} {:.2}% {:.1}/f;", SUB_NAMES[i], 100.0 * (ns(t) - oh_ns * n as f64).max(0.0) / frame_ns, n as f64 / nfr as f64);
        unsafe {
            SUB_T[i] = 0;
            SUB_N[i] = 0;
        }
    }
    let _ = writeln!(s);
}
