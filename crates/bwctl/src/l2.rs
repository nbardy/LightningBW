//! `bwctl lite-l2`: BW-lite L2 (economy + production) closed loop. The bench.cpp Terran macro policy is ported once
//! for the exact engine (this file, `exact_policy`) and once on top of the lite economy (`bw_lite::bot`); both play
//! the same game alone (the opponent idles, nobody attacks) and the curves (minerals, supply, workers, marines,
//! depots, barracks) are compared at 1/3/5/7/9 minutes over seeds. `--inject` snapshots exact at 3k/6k/9k frames,
//! injects the state into lite, and runs 480 frames with the policy in both.
use crate::{econ, lite_tables, replay};
use anyhow::Result;
use bw_lite::bot::{BotParams, Macro, UnitCost};
use bw_sim::actions::{action_build, action_default_order, action_select, action_train};
use bw_sim::enums::{orders, unit_types as ut};
use bw_sim::game::{list, GameState, Scratch};
use bw_sim::layout::*;
use bw_sim::mem::CpuMem;
use bw_sim::orders_build_production::can_place_building;
use bw_sim::owned::Assets;
use bw_sim::types::*;
use bw_sim::{frame, ids};

const CC: u16 = ut::Terran_Command_Center;
const SCV: u16 = ut::Terran_SCV;
const DEPOT: u16 = ut::Terran_Supply_Depot;
const RAX: u16 = ut::Terran_Barracks;
const MARINE: u16 = ut::Terran_Marine;

#[derive(Clone, Copy, Debug, Default)]
pub struct Sample {
    pub minerals: i32,
    pub supply: i32,
    pub workers: i32,
    pub marines: i32,
    pub depots: i32,
    pub rax: i32,
    pub free: i32,
}

fn completed(g: &GameState<'_, CpuMem>, u: UnitId) -> bool {
    g.get(unit::status_flags, u) as u32 & bw_sim::enums::unit_t::status_flag_completed != 0
}

fn queue_len(g: &GameState<'_, CpuMem>, u: UnitId) -> usize {
    (0..5).take_while(|&i| g.get_at(unit::build_queue, u, i as u32) != ut::None).count()
}

#[derive(Default)]
pub struct Brain {
    last_build: i32,
    /// (unit type, frame) of every accepted build / train action, for latency measurement
    pub events: Vec<(u16, i32, i32, i32)>,
    /// frame the policy first wanted to build and failed (None = not currently trying)
    first_try: Option<i32>,
}

fn try_build(g: &mut GameState<'_, CpuMem>, a: &Assets, p: i32, worker: UnitId, order: u16, ty: u16, base: (i32, i32), r0: i32, r1: i32) -> bool {
    let (cx, cy) = (base.0 / 32, base.1 / 32);
    let (mw, mh) = (a.map_tile_width as i32, a.map_tile_height as i32);
    let (pw, ph) = (a.units[ty as usize].placement_w, a.units[ty as usize].placement_h);
    for r in r0..=r1 {
        for dy in -r..=r {
            let step = if dy == -r || dy == r { 1 } else { 2 * r };
            let mut dx = -r;
            while dx <= r {
                let (tx, ty_) = (cx + dx - 2, cy + dy - 1);
                dx += step;
                if tx < 0 || ty_ < 0 || tx + 4 > mw || ty_ + 3 > mh {
                    continue;
                }
                let pos = xy(32 * tx + pw / 2, 32 * ty_ + ph / 2);
                if !can_place_building(g, worker, p, ty, pos, false, false) {
                    continue;
                }
                action_select(g, p, &[worker]);
                return action_build(g, p, order, ty, xy(tx, ty_));
            }
        }
    }
    false
}

/// bench.cpp `think` for a Terran player (macro only: no attack).
pub fn think(g: &mut GameState<'_, CpuMem>, a: &Assets, p: i32, frame: i32, b: &mut Brain) {
    let (mut workers, mut idle_workers, mut depots, mut barracks) = (vec![], vec![], vec![], vec![]);
    let (mut depot_done, mut depot_building, mut rax_n) = (0, 0, 0);
    for u in econ::units_of(g, p) {
        if g.get(thingy::hp, u) <= 0 {
            continue;
        }
        let ty = g.get(unit::unit_type, u) as u16;
        let done = completed(g, u);
        if ty == SCV {
            workers.push(u);
            let o = g.get(unit::order_type, u) as u16;
            if o == orders::PlayerGuard || o == orders::Guard || o == orders::Nothing {
                idle_workers.push(u);
            }
        } else if ty == CC {
            depots.push(u);
        } else if ty == DEPOT {
            depot_done += done as i32;
            depot_building += !done as i32;
        } else if ty == RAX {
            rax_n += 1;
            if done {
                barracks.push(u);
            }
        }
    }
    if depots.is_empty() {
        return;
    }
    let hp = g.get_xy(sprite::position, g.get(thingy::sprite, depots[0]));
    let mut mins: Vec<(i32, u32, UnitId)> = Vec::new();
    for pl in 0..12 {
        for n in econ::units_of(g, pl) {
            if matches!(g.get(unit::unit_type, n) as u16, 176..=178) {
                let q = g.get_xy(sprite::position, g.get(thingy::sprite, n));
                let (dx, dy) = (q.x - hp.x, q.y - hp.y);
                mins.push((dx * dx + dy * dy, ids::unit_index(n as u32), n));
            }
        }
    }
    mins.sort();
    for (i, &w) in idle_workers.iter().enumerate() {
        if mins.is_empty() {
            break;
        }
        let m = mins[i % mins.len().min(8)].2;
        let q = g.get_xy(sprite::position, g.get(thingy::sprite, m));
        let tt = g.get(unit::unit_type, m) as u16;
        action_select(g, p, &[w]);
        action_default_order(g, p, q, m, tt, false);
    }
    let minerals = g.get(player::current_minerals, p as u32);
    let free_half = g.get_at(player::supply_available, p as u32, 1u32) - g.get_at(player::supply_used, p as u32, 1u32);
    for &cc in &depots {
        if !completed(g, cc) || queue_len(g, cc) != 0 {
            continue;
        }
        if workers.len() as i32 >= 18 * depots.len() as i32 {
            break;
        }
        action_select(g, p, &[cc]);
        if action_train(g, p, SCV) {
            b.events.push((SCV, frame, workers.len() as i32, 0));
        }
    }
    let builder = idle_workers.last().or(workers.last()).copied();
    let want_depot = free_half <= 8 && depot_building == 0 && minerals >= 100 && frame - b.last_build > 200;
    let want_rax = !want_depot && depot_done > 0 && rax_n < 4 && minerals >= 150 && frame - b.last_build > 200;
    if want_depot || want_rax {
        let (ty, r0, r1) = if want_depot { (DEPOT, 5, 14) } else { (RAX, 5, 14) };
        let first = *b.first_try.get_or_insert(frame);
        if let Some(w) = builder {
            if try_build(g, a, p, w, orders::PlaceBuilding, ty, (hp.x, hp.y), r0, r1) {
                b.last_build = frame;
                b.events.push((ty, frame, workers.len() as i32, frame - first));
                b.first_try = None;
            }
        }
    } else {
        b.first_try = None;
    }
    for &rx in &barracks {
        if queue_len(g, rx) >= 2 {
            continue;
        }
        action_select(g, p, &[rx]);
        if action_train(g, p, MARINE) {
            b.events.push((MARINE, frame, workers.len() as i32, 0));
        }
    }
}

pub fn sample(g: &GameState<'_, CpuMem>, p: i32) -> Sample {
    let mut s = Sample { minerals: g.get(player::current_minerals, p as u32), supply: g.get_at(player::supply_used, p as u32, 1u32), free: g.get_at(player::supply_available, p as u32, 1u32) - g.get_at(player::supply_used, p as u32, 1u32), ..Default::default() };
    for u in econ::units_of(g, p) {
        if g.get(thingy::hp, u) <= 0 {
            continue;
        }
        let ty = g.get(unit::unit_type, u) as u16;
        let done = completed(g, u);
        match ty {
            SCV if done => s.workers += 1,
            MARINE if done => s.marines += 1,
            DEPOT => s.depots += 1,
            RAX => s.rax += 1,
            _ => {}
        }
    }
    s
}

pub fn exact_policy(a: &Assets, t: &bw_sim::tables::Tables<'_>, snap: &[u32], slot: i32, seed: u32, frames: i32, every: i32) -> Vec<Sample> {
    let mut g = GameState::new(CpuMem::new(), t);
    g.mem.words_mut().copy_from_slice(snap);
    g.sc = Scratch::default();
    g.set0(game::lcg_rand_state, seed);
    let mut b = Brain { last_build: -100000, events: Vec::new(), first_try: None };
    let mut out = Vec::new();
    for f in 0..=frames {
        if f % every == 0 {
            out.push(sample(&g, slot));
        }
        if f < frames {
            if f % 8 == 0 {
                think(&mut g, a, slot, f, &mut b);
            }
            frame::next_frame(&mut g);
        }
    }
    out
}

/// The full bench.cpp TvT game on the exact engine: both players run `think` and attack-move every idle marine at the
/// enemy start once 16 exist. Samples both players every `every` frames.
pub fn exact_tvt(a: &Assets, t: &bw_sim::tables::Tables<'_>, snap: &[u32], slot: [i32; 2], seed: u32, frames: i32, every: i32) -> Vec<[Sample; 2]> {
    let mut g = GameState::new(CpuMem::new(), t);
    g.mem.words_mut().copy_from_slice(snap);
    g.sc = Scratch::default();
    g.set0(game::lcg_rand_state, seed);
    let brain = || Brain { last_build: -100000, events: Vec::new(), first_try: None };
    let mut b = [brain(), brain()];
    let mut attacking = [false; 2];
    let mut out = Vec::new();
    for f in 0..=frames {
        if f % every == 0 {
            out.push([sample(&g, slot[0]), sample(&g, slot[1])]);
        }
        if f == frames {
            break;
        }
        if f % 8 == 0 {
            for p in 0..2 {
                think(&mut g, a, slot[p], f, &mut b[p]);
                let marines: Vec<UnitId> = econ::units_of(&g, slot[p]).into_iter().filter(|&u| g.get(thingy::hp, u) > 0 && g.get(unit::unit_type, u) as u16 == MARINE).collect();
                attacking[p] |= marines.len() >= 16;
                if !attacking[p] {
                    continue;
                }
                let idle: Vec<UnitId> = marines
                    .into_iter()
                    .filter(|&u| {
                        let o = g.get(unit::order_type, u) as u16;
                        completed(&g, u) && (o == orders::PlayerGuard || o == orders::Guard || o == orders::Nothing)
                    })
                    .collect();
                let e = a.start_locations[slot[1 - p] as usize];
                for group in idle.chunks(12) {
                    action_select(&mut g, slot[p], group);
                    bw_sim::actions::action_order(&mut g, slot[p], orders::AttackMove, xy(e[0], e[1]), bw_sim::types::NIL, ut::None, false);
                }
            }
        }
        frame::next_frame(&mut g);
    }
    out
}

pub fn bot_params(a: &Assets, dist: &[i32], lat: &Latency) -> BotParams {
    let c = |ty: u16| {
        let r = &a.units[ty as usize];
        UnitCost { minerals: r.mineral_cost, build_time: r.build_time, supply: if r.supply_provided > 0 { r.supply_provided } else { r.supply_required } }
    };
    let mut mine = bw_lite::econ::MineParams::DEFAULT;
    mine.speed = lite_tables::row(&a.data, &a.units, SCV as usize).top;
    let mut d = [0i32; 8];
    for (i, x) in dist.iter().take(8).enumerate() {
        d[i] = *x;
    }
    BotParams { scv: c(SCV), marine: c(MARINE), depot: c(DEPOT), barracks: c(RAX), lag: lat.lag, lost: lat.lost, acc: lat.acc, unit_extra: 0, bld_extra: 2, seed: 1, mine, dist: d }
}

pub fn lite_policy(bp: &BotParams, frames: i32, every: i32, mut m: Macro) -> Vec<Sample> {
    let mut out = Vec::new();
    for f in 0..=frames {
        if f % every == 0 {
            out.push(Sample { minerals: m.counts()[0], supply: m.counts()[1], workers: m.counts()[2], marines: m.counts()[3], depots: m.counts()[4], rax: m.counts()[5], free: m.counts()[6] });
        }
        if f < frames {
            m.step(bp);
        }
    }
    out
}

fn stats(v: &[f64]) -> (f64, f64) {
    let m = v.iter().sum::<f64>() / v.len() as f64;
    (m, (v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / v.len() as f64).sqrt())
}

pub fn run(dir: &std::path::PathBuf, map: &std::path::PathBuf, seeds: u32, walk: i32) -> Result<()> {
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let (snap, slot) = replay::load(&assets, &t, "tt")?;
    let me = slot[0];
    let dist = {
        let mut g = GameState::new(CpuMem::new(), &t);
        g.mem.words_mut().copy_from_slice(&snap);
        econ::dists(&econ::base_of(&g, me).1)
    };
    let lat = measure_latency(&assets, &t, &snap, me);
    let mut bp = bot_params(&assets, &dist, &lat);
    let _ = walk;
    let frames = 12960;
    if std::env::var("L2_DEBUG").is_ok() {
        let e = exact_policy(&assets, &t, &snap, me, 1, frames, 24);
        let first = |f: &dyn Fn(&Sample) -> bool| e.iter().position(|s| f(s)).map(|i| i * 24);
        eprintln!("exact seed1 first frame with depot {:?}, 2nd depot {:?}, rax {:?}, marine {:?}", first(&|s| s.depots >= 1), first(&|s| s.depots >= 2), first(&|s| s.rax >= 1), first(&|s| s.marines >= 1));
    }
    let every = 1440;
    let seeds_v: Vec<u32> = (101..101 + seeds).collect();
    let ex: Vec<Vec<Sample>> = crate::lite::par(&seeds_v, |s| exact_policy(&assets, &t, &snap, me, s, frames, every));
    let m0 = Macro::new(ex[0][0].minerals, ex[0][0].supply, 20, ex[0][0].workers);
    // lite is stochastic through the sampled latencies: average its runs over the same number of seeds
    let lis: Vec<Vec<Sample>> = (0..seeds).map(|k| { let mut b = bp.clone(); b.seed = 1000 + k; lite_policy(&b, frames, every, m0) }).collect();
    println!("closed loop, Terran macro policy (opponent idle, no attack), {seeds} exact seeds vs lite; exact mean +- std | lite | rel err");
    let mut worst: f64 = 0.0;
    for (ci, mn) in [1usize, 3, 5, 7, 9].iter().enumerate() {
        let k = *mn;
        let _ = ci;
        let mut line = format!("{mn} min:");
        for (name, get) in [
            ("minerals", (|s: &Sample| s.minerals) as fn(&Sample) -> i32),
            ("supply", |s| s.supply),
            ("workers", |s| s.workers),
            ("marines", |s| s.marines),
            ("depots", |s| s.depots),
            ("rax", |s| s.rax),
            ("free", |s| s.free),
        ] {
            let v: Vec<f64> = ex.iter().map(|e| get(&e[k]) as f64).collect();
            let (m, sd) = stats(&v);
            let l = lis.iter().map(|v| get(&v[k]) as f64).sum::<f64>() / lis.len() as f64;
            let rel = (l - m) / m.abs().max(1.0) * 100.0;
            if name != "minerals" && *mn >= 3 {
                worst = worst.max(rel.abs());
            }
            line += &format!("  {name} {m:.0}+-{sd:.0}|{l:.0}|{rel:+.0}%");
        }
        println!("{line}");
    }
    println!("worst |rel err| of supply/workers/marines/depots/rax at 3..9 min: {worst:.1}%");
    Ok(())
}

/// Exact run to `at` with the policy, then (a) inject into lite and run `span` more frames with the policy in both.
/// Returns (exact sample, lite sample) at `at + span`.
pub fn inject_one(a: &Assets, t: &bw_sim::tables::Tables<'_>, snap: &[u32], slot: i32, seed: u32, at: i32, span: i32, bp: &BotParams) -> (Sample, Sample, Sample) {
    let mut g = GameState::new(CpuMem::new(), t);
    g.mem.words_mut().copy_from_slice(snap);
    g.sc = Scratch::default();
    g.set0(game::lcg_rand_state, seed);
    let mut b = Brain { last_build: -100000, events: Vec::new(), first_try: None };
    for f in 0..at {
        if f % 8 == 0 {
            think(&mut g, a, slot, f, &mut b);
        }
        frame::next_frame(&mut g);
    }
    // read the exact state
    let s0 = sample(&g, slot);
    let (mut depots, mut rax) = (Vec::new(), Vec::new());
    let (mut cc_done, mut builders) = (0, 0);
    // queued units are created at queue time; their own remaining_build_time is the training progress
    let mut marine_rem: Vec<i32> = Vec::new();
    let mut scv_rem = 0;
    for u in econ::units_of(&g, slot) {
        if !completed(&g, u) {
            let ty = g.get(unit::unit_type, u) as u16;
            if ty == MARINE {
                marine_rem.push(g.get(unit::remaining_build_time, u));
            } else if ty == SCV {
                scv_rem = g.get(unit::remaining_build_time, u);
            }
        }
    }
    marine_rem.sort();
    let cap = g.get_at(player::supply_available, slot as u32, 1u32);
    for u in econ::units_of(&g, slot) {
        let ty = g.get(unit::unit_type, u) as u16;
        let done = completed(&g, u);
        let rem = g.get(unit::remaining_build_time, u);
        match ty {
            DEPOT => {
                depots.push((if done { 1 } else { at - 1 }, if done { 1 } else { at + rem }));
                if !done {
                    builders += 1;
                }
            }
            RAX => {
                let nq = queue_len(&g, u) as i32;
                let bt = bp.marine.build_time;
                let first = if done && nq > 0 && !marine_rem.is_empty() { marine_rem.remove(0) } else { 0 };
                let q = [if first > 0 { at + first } else { 0 }, 0];
                rax.push((if done { 1 } else { at - 1 }, if done { 1 } else { at + rem }, if done { q } else { [0; 2] }, if done { nq } else { 0 }));
                if !done {
                    builders += 1;
                }
            }
            CC if queue_len(&g, u) > 0 => cc_done = at + scv_rem.max(1),
            _ => {}
        }
    }
    // an order accepted in the last 150 frames whose building does not exist yet is still in flight (a builder is
    // walking): lite must know about it or it would order a second one
    for (k, ty) in [DEPOT, RAX].iter().enumerate() {
        let n_exist = if k == 0 { s0.depots } else { s0.rax } as usize;
        let ev: Vec<i32> = b.events.iter().filter(|e| e.0 == *ty).map(|e| e.1).collect();
        let cellk = bw_lite::bot::cell(at, s0.workers);
        if let Some(&fe) = ev.last() {
            if ev.len() > n_exist && at - fe < 150 && at - fe >= 0 {
                let place = (fe + bp.lag[k][cellk][4]).max(at + 1);
                let c = if k == 0 { bp.depot } else { bp.barracks };
                if k == 0 { depots.push((place, place + c.build_time + bp.bld_extra)); } else { rax.push((place, place + c.build_time + bp.bld_extra, [0; 2], 0)); }
                builders += 1;
            }
        }
    }
    let mut m = Macro::inject(at, s0.minerals, s0.supply, cap, s0.workers, s0.marines, builders, cc_done, b.last_build, &depots, &rax);
    let dbg = std::env::var("L2_TRACE").ok().and_then(|v| v.parse::<u32>().ok()) == Some(seed);
    for f in at..at + span {
        if f % 8 == 0 {
            think(&mut g, a, slot, f, &mut b);
        }
        if dbg && f % 8 == 0 {
            // per-barracks queue lengths, exact vs lite, right after the policy ran
            let q: Vec<usize> = econ::units_of(&g, slot).iter().filter(|&&u| g.get(unit::unit_type, u) as u16 == RAX && completed(&g, u)).map(|&u| queue_len(&g, u)).collect();
            let sm = sample(&g, slot);
            eprintln!("f {f}: exact rax queues {:?} marines {} supply {} free {} minerals {} | lite {:?}", q, sm.marines, sm.supply, sm.free, sm.minerals, m.debug());
        }
        frame::next_frame(&mut g);
        m.step(bp);
    }
    let c = m.counts();
    (sample(&g, slot), Sample { minerals: c[0], supply: c[1], workers: c[2], marines: c[3], depots: c[4], rax: c[5], free: c[6] }, s0)
}

pub fn run_inject(dir: &std::path::PathBuf, map: &std::path::PathBuf, seeds: u32, walk: i32) -> Result<()> {
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let (snap, slot) = replay::load(&assets, &t, "tt")?;
    let me = slot[0];
    let dist = {
        let mut g = GameState::new(CpuMem::new(), &t);
        g.mem.words_mut().copy_from_slice(&snap);
        econ::dists(&econ::base_of(&g, me).1)
    };
    let lat = measure_latency(&assets, &t, &snap, me);
    let mut bp = bot_params(&assets, &dist, &lat);
    let _ = walk;
    let seeds_v: Vec<u32> = (101..101 + seeds).collect();
    println!("state injection: exact policy to frame F, inject into lite, 480 frames with the policy in both; mean exact -> lite per metric (delta over the 480 frames)");
    for at in [3000, 6000, 9000] {
        let r: Vec<(Sample, Sample, Sample)> = crate::lite::par(&seeds_v, |s| { let mut b = bp.clone(); b.seed = s; inject_one(&assets, &t, &snap, me, s, at, 480, &b) });
        let n = r.len() as f64;
        let m = |f: fn(&Sample) -> i32, ex: bool| r.iter().map(|x| f(if ex { &x.0 } else { &x.1 }) as f64).sum::<f64>() / n;
        println!("F={at}: at injection marines {:.1}, free supply {:.1}", r.iter().map(|x| x.2.marines as f64).sum::<f64>() / n, r.iter().map(|x| x.2.free as f64).sum::<f64>() / n);
        let mut line = format!("F={at}:");
        for (name, f) in [("minerals", (|s: &Sample| s.minerals) as fn(&Sample) -> i32), ("supply", |s| s.supply), ("workers", |s| s.workers), ("marines", |s| s.marines), ("depots", |s| s.depots), ("rax", |s| s.rax)] {
            line += &format!("  {name} {:.1}->{:.1}", m(f, true), m(f, false));
        }
        println!("{line}");
    }
    Ok(())
}

/// Latency distributions measured on the exact engine under the policy: order accepted -> unit/building exists ->
/// completed, per type, pooled over seeds.
pub fn run_latency(dir: &std::path::PathBuf, map: &std::path::PathBuf, seeds: u32) -> Result<()> {
    use std::collections::HashMap;
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let (snap, slot) = replay::load(&assets, &t, "tt")?;
    let me = slot[0];
    let seeds_v: Vec<u32> = (1..=seeds).collect();
    // per type: (order -> appear, appear -> done) samples
    type Lat = HashMap<u16, (Vec<i32>, Vec<i32>, usize, usize)>;
    let runs: Vec<Lat> = crate::lite::par(&seeds_v, |seed| {
        let mut g = GameState::new(CpuMem::new(), &t);
        g.mem.words_mut().copy_from_slice(&snap);
        g.sc = Scratch::default();
        g.set0(game::lcg_rand_state, seed);
        let mut b = Brain { last_build: -100000, events: Vec::new(), first_try: None };
        let mut first: HashMap<u32, (u16, i32)> = HashMap::new();
        let mut done: HashMap<u32, i32> = HashMap::new();
        for f in 0..12960 {
            if f % 8 == 0 {
                think(&mut g, &assets, me, f, &mut b);
            }
            frame::next_frame(&mut g);
            for u in econ::units_of(&g, me) {
                let ty = g.get(unit::unit_type, u) as u16;
                if !matches!(ty, DEPOT | RAX | MARINE | SCV) {
                    continue;
                }
                let k = u as u32;
                first.entry(k).or_insert((ty, f + 1));
                if completed(&g, u) {
                    done.entry(k).or_insert(f + 1);
                }
            }
        }
        let mut lat: Lat = HashMap::new();
        for ty in [DEPOT, RAX, MARINE, SCV] {
            let orders: Vec<i32> = b.events.iter().filter(|e| e.0 == ty).map(|e| e.1).collect();
            let mut appear: Vec<(i32, u32)> = first.iter().filter(|(_, v)| v.0 == ty).map(|(k, v)| (v.1, *k)).collect();
            appear.sort();
            let e = lat.entry(ty).or_default();
            e.2 = orders.len();
            e.3 = appear.len();
            // greedy: each appearance takes the latest unmatched order before it
            let mut used = vec![false; orders.len()];
            for &(af, k) in &appear {
                if let Some(i) = (0..orders.len()).rev().find(|&i| !used[i] && orders[i] <= af) {
                    used[i] = true;
                    e.0.push(af - orders[i]);
                }
                if let Some(&d) = done.get(&k) {
                    e.1.push(d - af);
                }
            }
        }
        lat
    });
    let pct = |v: &mut Vec<i32>, q: f64| -> i32 {
        v.sort();
        if v.is_empty() { -1 } else { v[((v.len() - 1) as f64 * q) as usize] }
    };
    println!("latency on exact under the policy, {seeds} seeds (frames): [p10 p50 p90] ; dat build_time for reference");
    for (name, ty) in [("depot", DEPOT), ("barracks", RAX), ("marine", MARINE), ("scv", SCV)] {
        let (mut a, mut d, mut o, mut n) = (vec![], vec![], 0, 0);
        for r in &runs {
            if let Some(e) = r.get(&ty) {
                a.extend(&e.0);
                d.extend(&e.1);
                o += e.2;
                n += e.3;
            }
        }
        println!(
            "{name:>8}: orders {o} appeared {n} | order->exists [{} {} {}] | exists->completed [{} {} {}] (dat {})",
            pct(&mut a, 0.1), pct(&mut a, 0.5), pct(&mut a, 0.9), pct(&mut d, 0.1), pct(&mut d, 0.5), pct(&mut d, 0.9), assets.units[ty as usize].build_time
        );
    }
    Ok(())
}

/// Measured order->exists deciles and lost-order rates for depots and barracks (seeds 1..16; scoring uses 101+).
pub struct Latency {
    pub lag: [[[i32; 9]; 9]; 2],
    pub lost: [[i32; 9]; 2],
    pub acc: [[[i32; 9]; 9]; 2],
}

pub fn measure_latency(a: &Assets, t: &bw_sim::tables::Tables<'_>, snap: &[u32], me: i32) -> Latency {
    use std::collections::HashMap;
    let seeds_v: Vec<u32> = (1..=24).collect();
    // per type: (cell, lag) for placed orders, (cell) for every order
    type Rec = [(Vec<(usize, i32)>, Vec<(usize, i32)>); 2];
    let runs: Vec<Rec> = crate::lite::par(&seeds_v, |seed| {
        let mut g = GameState::new(CpuMem::new(), t);
        g.mem.words_mut().copy_from_slice(snap);
        g.sc = Scratch::default();
        g.set0(game::lcg_rand_state, seed);
        let mut b = Brain { last_build: -100000, events: Vec::new(), first_try: None };
        let mut first: HashMap<u32, (u16, i32)> = HashMap::new();
        for f in 0..12960 {
            if f % 8 == 0 {
                think(&mut g, a, me, f, &mut b);
            }
            frame::next_frame(&mut g);
            for u in econ::units_of(&g, me) {
                let ty = g.get(unit::unit_type, u) as u16;
                if ty == DEPOT || ty == RAX {
                    first.entry(u as u32).or_insert((ty, f + 1));
                }
            }
        }
        let mut out: Rec = Default::default();
        for (k, ty) in [DEPOT, RAX].iter().enumerate() {
            let orders: Vec<(i32, i32, i32)> = b.events.iter().filter(|e| e.0 == *ty).map(|e| (e.1, e.2, e.3)).collect();
            let mut appear: Vec<i32> = first.values().filter(|v| v.0 == *ty).map(|v| v.1).collect();
            appear.sort();
            let mut used = vec![false; orders.len()];
            for &af in &appear {
                if let Some(i) = (0..orders.len()).rev().find(|&i| !used[i] && orders[i].0 <= af) {
                    used[i] = true;
                    out[k].0.push((bw_lite::bot::cell(orders[i].0, orders[i].1), af - orders[i].0));
                }
            }
            for (f, w, d) in &orders {
                out[k].1.push((bw_lite::bot::cell(*f, *w), *d));
            }
        }
        out
    });
    let mut lat = Latency { lag: [[[0; 9]; 9]; 2], lost: [[0; 9]; 2], acc: [[[0; 9]; 9]; 2] };
    for k in 0..2 {
        let pooled: Vec<i32> = { let mut v: Vec<i32> = runs.iter().flat_map(|r| r[k].0.iter().map(|x| x.1)).collect(); v.sort(); v };
        let (po, pp) = (runs.iter().map(|r| r[k].1.len()).sum::<usize>(), pooled.len());
        let plost = if po > 0 { ((po - pp.min(po)) * 1000 / po) as i32 } else { 0 };
        for c in 0..9 {
            let mut v: Vec<i32> = runs.iter().flat_map(|r| r[k].0.iter().filter(|x| x.0 == c).map(|x| x.1)).collect();
            v.sort();
            let o: usize = runs.iter().map(|r| r[k].1.iter().filter(|x| x.0 == c).count()).sum();
            let mut ad: Vec<i32> = runs.iter().flat_map(|r| r[k].1.iter().filter(|x| x.0 == c).map(|x| x.1)).collect();
            if ad.len() < 15 {
                ad = runs.iter().flat_map(|r| r[k].1.iter().map(|x| x.1)).collect();
            }
            ad.sort();
            for d in 0..9 {
                lat.acc[k][c][d] = if ad.is_empty() { 0 } else { ad[(ad.len() - 1) * (d + 1) / 10] };
            }
            // cells with fewer than 15 placed samples fall back to the pooled table (recorded here, not silent)
            let (vv, lost) = if v.len() >= 15 { (v.clone(), ((o - v.len().min(o)) * 1000 / o.max(1)) as i32) } else { (pooled.clone(), plost) };
            for d in 0..9 {
                lat.lag[k][c][d] = if vv.is_empty() { 60 } else { vv[(vv.len() - 1) * (d + 1) / 10] };
            }
            lat.lost[k][c] = lost;
        }
    }
    println!("measured conditional order->placed tables (cell = frame bucket x worker bucket), depot / barracks: median lag, lost per mille");
    for k in 0..2 {
        println!("  {}: (lag, lost, accept-delay) {:?}", if k == 0 { "depot   " } else { "barracks" }, (0..9).map(|c| (lat.lag[k][c][4], lat.lost[k][c], lat.acc[k][c][4])).collect::<Vec<_>>());
    }
    lat
}

/// Late-game audit: how often the exact policy is supply-blocked or builder-starved at 5-9 minutes, vs lite.
pub fn run_audit(dir: &std::path::PathBuf, map: &std::path::PathBuf, seeds: u32) -> Result<()> {
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let (snap, slot) = replay::load(&assets, &t, "tt")?;
    let me = slot[0];
    let seeds_v: Vec<u32> = (101..101 + seeds).collect();
    // per seed: (frames blocked (free<2) in 5-9 min, frames total, mean builders (SCVs constructing), mean depots under construction, depots ordered, depots placed)
    let r: Vec<(f64, f64, f64, f64, usize, usize)> = crate::lite::par(&seeds_v, |seed| {
        let mut g = GameState::new(CpuMem::new(), &t);
        g.mem.words_mut().copy_from_slice(&snap);
        g.sc = Scratch::default();
        g.set0(game::lcg_rand_state, seed);
        let mut b = Brain { last_build: -100000, events: Vec::new(), first_try: None };
        let (mut blocked, mut total, mut bsum, mut dsum) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let (mut rax_s, mut q0, mut could) = (0.0f64, 0.0f64, 0.0f64);
        for f in 0..12960 {
            if f % 8 == 0 {
                think(&mut g, &assets, me, f, &mut b);
            }
            frame::next_frame(&mut g);
            if f >= 7200 && f % 24 == 0 {
                let sm = sample(&g, me);
                total += 1.0;
                if sm.free < 2 {
                    blocked += 1.0;
                }
                let mut cons = 0;
                let mut dep_uc = 0;
                for u in econ::units_of(&g, me) {
                    let ty = g.get(unit::unit_type, u) as u16;
                    if ty == SCV {
                        let o = g.get(unit::order_type, u) as u16;
                        if o == orders::PlaceBuilding || o == orders::ConstructingBuilding {
                            cons += 1;
                        }
                    }
                    if ty == DEPOT && !completed(&g, u) {
                        dep_uc += 1;
                    }
                }
                for u in econ::units_of(&g, me) {
                    if g.get(unit::unit_type, u) as u16 == RAX && completed(&g, u) {
                        rax_s += 1.0;
                        let q = queue_len(&g, u);
                        if q == 0 { q0 += 1.0; }
                        if q < 2 && sm.free >= 2 && sm.minerals >= 50 { could += 1.0; }
                    }
                }
                bsum += cons as f64;
                dsum += dep_uc as f64;
            }
        }
        (blocked, total, bsum / total.max(1.0), dsum / total.max(1.0), b.events.iter().filter(|e| e.0 == DEPOT).count(), (rax_s / total.max(1.0) * 10.0) as usize * 1000000 + (q0 / rax_s.max(1.0) * 1000.0) as usize * 1000 + (could / rax_s.max(1.0) * 1000.0) as usize)
    });
    let n = r.len() as f64;
    println!("exact, 5-9 min: supply-blocked (free<2) {:.0}% of the time; SCVs constructing {:.2}; depots under construction {:.2}; depot orders accepted per game {:.1}; barracks idle (queue 0) {:.0}% of samples, could train (queue<2, free>=2, minerals>=50) {:.0}%",
        r.iter().map(|x| x.0).sum::<f64>() / r.iter().map(|x| x.1).sum::<f64>() * 100.0, r.iter().map(|x| x.2).sum::<f64>() / n, r.iter().map(|x| x.3).sum::<f64>() / n, r.iter().map(|x| x.4 as f64).sum::<f64>() / n, r.iter().map(|x| ((x.5 / 1000) % 1000) as f64).sum::<f64>() / n / 10.0, r.iter().map(|x| (x.5 % 1000) as f64).sum::<f64>() / n / 10.0);
    println!("exact, mean completed barracks in the window: {:.1}", r.iter().map(|x| (x.5 / 1000000) as f64).sum::<f64>() / n / 10.0);
    // lite, same window
    let lat = measure_latency(&assets, &t, &snap, me);
    let dist = {
        let mut g = GameState::new(CpuMem::new(), &t);
        g.mem.words_mut().copy_from_slice(&snap);
        econ::dists(&econ::base_of(&g, me).1)
    };
    let bp0 = bot_params(&assets, &dist, &lat);
    let (mut blocked, mut total, mut bs, mut ds) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for k in 0..seeds {
        let mut bp = bp0;
        bp.seed = 1000 + k;
        let mut m = Macro::new(50, 8, 20, 4);
        for f in 0..12960 {
            m.step(&bp);
            if f >= 7200 && f % 24 == 0 {
                let c = m.counts();
                total += 1.0;
                if c[6] < 2 {
                    blocked += 1.0;
                }
                let a = m.audit();
                bs += a.0 as f64;
                ds += a.1 as f64;
            }
        }
    }
    println!("lite,  5-9 min: supply-blocked {:.0}% of the time; SCVs away from the mine {:.2}; depots under construction {:.2}", blocked / total * 100.0, bs / total, ds / total);
    Ok(())
}

/// Does a queued (not yet started) unit hold supply? Train twice on an idle barracks and read supply_used.
pub fn queue_supply_probe(dir: &std::path::PathBuf, map: &std::path::PathBuf) -> Result<()> {
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let (snap, slot) = replay::load(&assets, &t, "tt")?;
    let me = slot[0];
    let mut g = GameState::new(CpuMem::new(), &t);
    g.mem.words_mut().copy_from_slice(&snap);
    g.sc = Scratch::default();
    g.set0(game::lcg_rand_state, 101u32);
    let mut b = Brain { last_build: -100000, events: Vec::new(), first_try: None };
    for f in 0..7000 {
        if f % 8 == 0 {
            think(&mut g, &assets, me, f, &mut b);
        }
        frame::next_frame(&mut g);
    }
    let rx = econ::units_of(&g, me).into_iter().find(|&u| g.get(unit::unit_type, u) as u16 == RAX && completed(&g, u));
    if let Some(rx) = rx {
        let used = |g: &GameState<'_, CpuMem>| g.get_at(player::supply_used, me as u32, 1u32);
        let avail = g.get_at(player::supply_available, me as u32, 1u32);
        println!("barracks queue {} supply used {} available {} minerals {}", queue_len(&g, rx), used(&g), avail, g.get(player::current_minerals, me as u32));
        // top the queue up to 5 and watch supply
        for i in 0..5 {
            action_select(&mut g, me, &[rx]);
            let ok = action_train(&mut g, me, MARINE);
            println!("train #{i}: accepted {ok}, queue {}, supply used {}", queue_len(&g, rx), used(&g));
        }
    }
    Ok(())
}
