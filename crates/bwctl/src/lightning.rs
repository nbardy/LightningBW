//! `bwctl lightning-gpu`: host of the BW-Lightning engines (crates/bw-lightning). Builds their tables from the .dat
//! files and the map, checks the first 512 games GPU-vs-CPU on every state word, times equivalent BW game-frames/s
//! (GPU timestamps and wall clock) and compares each engine with the exact engine on the CPU.
use crate::lite_wgsl::{bytes, grid, Gpu};
use crate::{econ, l2, lite, lite_tables, micro, replay};
use anyhow::{bail, ensure, Result};
use bw_lightning::{hash, mac, micro as lm};
use bw_lite::econ::{cycle, MineParams};
use bw_lite::{damage_of, TypeRow, Weap, WK_BOUNCE, WK_NONE};
use bw_sim::enums::unit_types as ut;
use bw_sim::game::GameState;
use bw_sim::mem::CpuMem;
use bw_sim::owned::Assets;
use std::path::PathBuf;
use std::time::Instant;

const MACRO_SRC: &str = include_str!("../../bw-lightning/gpu/macro.wgsl");
const MICRO_SRC: &str = include_str!("../../bw-lightning/gpu/micro.wgsl");
const VERIFY: usize = 512;
const SEED_BASE: u32 = 1;
const OUT_WORDS: usize = 8;
const WG: u32 = 64;
const OPENBW_MACRO: f64 = 81_700.0;
const OPENBW_MICRO: f64 = 134_000.0;

pub struct Opts {
    pub batch: u32,
    pub reps: u32,
    pub k: u32,
    pub theta: String,
    pub cpu_only: bool,
    pub fidelity: bool,
    pub label: String,
}

// ---------------------------------------------------------------------------------------------------------------
// GPU driver shared by both engines

/// `n` dispatches, `per` to a submission (long submissions trip the macOS GPU watchdog). Returns wall seconds and, when
/// the adapter has timestamp queries, the seconds between each pass's begin and end timestamps.
fn dispatch(gpu: &Gpu, pipe: &wgpu::ComputePipeline, bg: &wgpu::BindGroup, wg: (u32, u32), n: u32, per: u32) -> (f64, Option<f64>) {
    let stamps = gpu.features.contains(wgpu::Features::TIMESTAMP_QUERY).then(|| {
        let qs = gpu.dev.create_query_set(&wgpu::QuerySetDescriptor { label: None, ty: wgpu::QueryType::Timestamp, count: 2 });
        let res = gpu.dev.create_buffer(&wgpu::BufferDescriptor { label: None, size: 16, usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
        let rb = gpu.dev.create_buffer(&wgpu::BufferDescriptor { label: None, size: 16, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        (qs, res, rb)
    });
    let (mut wall, mut ts, mut ts_ok) = (0.0, 0.0, stamps.is_some());
    let mut left = n;
    while left > 0 {
        let m = left.min(per);
        left -= m;
        let t0 = Instant::now();
        let mut e = gpu.dev.create_command_encoder(&Default::default());
        {
            let writes = stamps.as_ref().map(|s| wgpu::ComputePassTimestampWrites { query_set: &s.0, beginning_of_pass_write_index: Some(0), end_of_pass_write_index: Some(1) });
            let mut p = e.begin_compute_pass(&wgpu::ComputePassDescriptor { label: None, timestamp_writes: writes });
            p.set_pipeline(pipe);
            p.set_bind_group(0, bg, &[]);
            for _ in 0..m {
                p.dispatch_workgroups(wg.0, wg.1, 1);
            }
        }
        if let Some((qs, res, rb)) = &stamps {
            e.resolve_query_set(qs, 0..2, res, 0);
            e.copy_buffer_to_buffer(res, 0, rb, 0, 16);
        }
        gpu.q.submit([e.finish()]);
        gpu.dev.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        wall += t0.elapsed().as_secs_f64();
        if let Some((_, _, rb)) = &stamps {
            rb.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
            gpu.dev.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let v: Vec<u64> = rb.slice(..).get_mapped_range().unwrap().chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect();
            rb.unmap();
            if v[1] > v[0] {
                ts += (v[1] - v[0]) as f64 * gpu.q.get_timestamp_period() as f64 * 1e-9;
            } else {
                ts_ok = false;
            }
        }
    }
    (wall, ts_ok.then_some(ts))
}

struct Job<'a> {
    name: String,
    src: &'a str,
    tab: Vec<u8>,
    /// uniform words after [batch, kticks, seed_base, nverify]
    extra: [i32; 4],
    nw: usize,
    max_ticks: u32,
    frames_per_tick: i32,
    openbw: f64,
    /// CPU reference of games 0..512: final state words and ticks
    refs: Vec<(Vec<u32>, u32)>,
}

fn gpu_run(gpu: &Gpu, job: &Job, batch: u32, o: &Opts) -> Result<bool> {
    let pipe = gpu.pipeline(job.src, "main");
    let k = o.k;
    let nv = (batch as usize).min(VERIFY);
    let params: [i32; 8] = [batch as i32, k as i32, SEED_BASE as i32, nv as i32, job.extra[0], job.extra[1], job.extra[2], job.extra[3]];
    let b_tab = gpu.storage(&job.tab);
    let b_par = gpu.upload(bytes(&params), wgpu::BufferUsages::UNIFORM);
    // K mode: nw state words + episode + initialised flag per game, field major
    let state_bytes = if k > 0 { batch as u64 * (job.nw as u64 + 2) * 4 } else { 16 };
    ensure!(state_bytes <= gpu.limits.max_storage_buffer_binding_size as u64, "state buffer of {state_bytes} B exceeds the binding limit: lower --batch");
    let b_state = gpu.dev.create_buffer(&wgpu::BufferDescriptor { label: None, size: state_bytes, usage: wgpu::BufferUsages::STORAGE, mapped_at_creation: false });
    let b_out = gpu.storage(bytes(&vec![0i32; batch as usize * OUT_WORDS]));
    let b_dump = gpu.storage(bytes(&vec![0i32; nv * job.nw]));
    let bg = gpu.bind(&pipe, &[&b_tab, &b_par, &b_state, &b_out, &b_dump]);
    let wg = grid(batch.div_ceil(WG));
    let per = if k > 0 { (256 / k).max(1) } else { 1 };
    let episode = if k > 0 { job.max_ticks.div_ceil(k) } else { 1 };

    // parity: every game finishes episode 0, then the first nv are compared word by word
    dispatch(gpu, &pipe, &bg, wg, episode, per);
    let out: Vec<u32> = gpu.read_i32(&b_out).into_iter().map(|v| v as u32).collect();
    let dump: Vec<u32> = gpu.read_i32(&b_dump).into_iter().map(|v| v as u32).collect();
    let mut ok = 0;
    let mut shown = 0;
    for g in 0..nv {
        let (st, ticks) = &job.refs[g];
        let gst = &dump[g * job.nw..(g + 1) * job.nw];
        let rec = &out[g * OUT_WORDS..(g + 1) * OUT_WORDS];
        if gst == &st[..] && rec[0] == hash(st) && rec[3] == *ticks {
            ok += 1;
        } else if shown < 3 {
            shown += 1;
            let w = (0..job.nw).find(|&i| gst[i] != st[i]);
            println!("  MISMATCH game {g}: cpu ticks {ticks} hash {:08x} | gpu ticks {} hash {:08x} | first differing word {:?} {:?}", hash(st), rec[3], rec[0], w, w.map(|i| (st[i], gst[i])));
        }
    }
    let sim = |v: &[u32]| v.chunks_exact(OUT_WORDS).map(|c| c[1] as u64).sum::<u64>();
    let reps = if o.reps > 0 { o.reps } else if k > 0 { episode } else { 3 };
    let (wall, ts, ticks) = {
        let s0 = sim(&out);
        let (wall, ts) = dispatch(gpu, &pipe, &bg, wg, reps, per);
        // K mode accumulates ticks; a full-game dispatch rewrites the same per-game counts
        let ticks = if k > 0 { sim(&gpu.read_i32(&b_out).into_iter().map(|v| v as u32).collect::<Vec<_>>()) - s0 } else { s0 * reps as u64 };
        (wall, ts, ticks)
    };
    let frames = ticks as f64 * job.frames_per_tick as f64;
    let (gw, wallx) = (frames / wall, frames / wall / job.openbw);
    let gpu_s = match ts {
        Some(t) => format!("gpu-time {:.3e} gf/s ({:.0}x)", frames / t, frames / t / job.openbw),
        None => "gpu-time n/a".to_string(),
    };
    println!(
        "{:<17} batch {batch:>6} k {k:>3}: parity {ok}/{nv} | wall {gw:.3e} gf/s ({wallx:.0}x OpenBW {:.1}k) | {gpu_s} | {frames:.2e} frames in {wall:.3} s | mean game {:.0} fr  [{}]",
        job.name,
        job.openbw / 1000.0,
        job.refs.iter().map(|r| r.1 as f64).sum::<f64>() / job.refs.len() as f64 * job.frames_per_tick as f64,
        o.label
    );
    Ok(ok == nv)
}

// ---------------------------------------------------------------------------------------------------------------
// Macro tables

/// units.dat ids of the unit classes and building kinds, in `mac` order
const UNIT_ID: [u16; mac::NC] = [ut::Terran_SCV, ut::Terran_Marine, ut::Terran_Firebat, ut::Terran_Medic, ut::Terran_Vulture, ut::Terran_Siege_Tank_Tank_Mode, ut::Terran_Goliath, ut::Terran_Wraith];
const BLD_ID: [u16; mac::NB] = [ut::Terran_Command_Center, ut::Terran_Supply_Depot, ut::Terran_Refinery, ut::Terran_Barracks, ut::Terran_Academy, ut::Terran_Factory, ut::Terran_Starport, ut::Terran_Machine_Shop, ut::Terran_Engineering_Bay, ut::Terran_Armory];
/// upgrades.dat: infantry weapons, infantry armor, vehicle weapons
const UPG_ID: [usize; mac::NG] = [7, 0, 8];
/// Assumed, not measured: Medic heal rate 200/256 hp per frame, and a gas worker returning 8 gas every 110 frames.
const HEAL_FP8_PER_FRAME: i32 = 200;
const GAS_CYCLE: i32 = 110;

/// The unit that carries `id`'s weapon (tanks and goliaths shoot through their turret subunit).
fn weapon_of(a: &Assets, id: usize, air: bool) -> Option<(usize, i32)> {
    let u = &a.units[id];
    let pick = |u: &bw_data::dat::UnitRow| if air { (u.air_weapon as usize, u.max_air_hits) } else { (u.ground_weapon as usize, u.max_ground_hits) };
    let mut w = pick(u);
    if w.0 >= 130 && (u.turret_unit_type as usize) < a.units.len() {
        w = pick(&a.units[u.turret_unit_type as usize]);
    }
    (w.0 < 130).then_some((w.0, (w.1 as i32).max(1)))
}

/// fp4 hp per tick of `n`-hit weapon `wid` at weapon level `wl` against `def` with armor level `al`
fn dps(a: &Assets, wid: usize, hits: i32, wl: i32, def: usize, al: i32) -> i32 {
    let w = &a.data.weapons[wid];
    let d = &a.units[def];
    let wp = Weap { dmg: (w.damage_amount as i32 + wl * w.damage_bonus as i32) * 256, dtype: w.damage_type as i32, ..Weap::default() };
    let tr = TypeRow { armor: d.armor as i32 + al, size: d.unit_size as i32, ..TypeRow::default() };
    let hit = damage_of(&wp, 1, &tr, 0).0;
    (hit * hits * mac::DT / (w.cooldown as i32).max(1) + 8) / 16
}

struct Graph {
    names: Vec<(i32, i32)>,
    /// walk distance (px) between nodes along the graph
    dist: Vec<Vec<i32>>,
}

fn walk_field(w: usize, h: usize, walk: &[bool], src: (usize, usize)) -> Vec<i32> {
    let mut d = vec![i32::MAX; w * h];
    let mut heap = std::collections::BinaryHeap::new();
    d[src.1 * w + src.0] = 0;
    heap.push(std::cmp::Reverse((0, src.1 * w + src.0)));
    while let Some(std::cmp::Reverse((c, i))) = heap.pop() {
        if c > d[i] {
            continue;
        }
        let (x, y) = ((i % w) as i32, (i / w) as i32);
        for (dx, dy) in [(-1, -1), (0, -1), (1, -1), (-1, 0), (1, 0), (-1, 1), (0, 1), (1, 1)] {
            let (nx, ny) = (x + dx, y + dy);
            if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                continue;
            }
            let j = ny as usize * w + nx as usize;
            let nc = c + if dx != 0 && dy != 0 { 45 } else { 32 };
            if walk[j] && nc < d[j] {
                d[j] = nc;
                heap.push(std::cmp::Reverse((nc, j)));
            }
        }
    }
    d
}

fn nearest_walkable(w: usize, h: usize, walk: &[bool], p: (i32, i32)) -> (usize, usize) {
    let mut best = (i64::MAX, (0, 0));
    for y in 0..h {
        for x in 0..w {
            if walk[y * w + x] {
                let (dx, dy) = ((x as i32 * 32 + 16 - p.0) as i64, (y as i32 * 32 + 16 - p.1) as i64);
                if dx * dx + dy * dy < best.0 {
                    best = (dx * dx + dy * dy, (x, y));
                }
            }
        }
    }
    best.1
}

/// Strategic nodes of the map: the two mains, every other mineral cluster, and the center. Edges form the relative
/// neighborhood graph of the ground walking distances, so adjacent nodes have no third node "between" them.
fn region_graph(a: &Assets, slot: [i32; 2]) -> Result<Graph> {
    let (w, h) = (a.map_tile_width as usize, a.map_tile_height as usize);
    let walk: Vec<bool> = a.geometry.tile_flags.iter().map(|&f| f as u32 & (bw_data::tileset::TILE_WALKABLE | bw_data::tileset::TILE_PARTIALLY_WALKABLE) != 0).collect();
    let mut clusters: Vec<Vec<(i32, i32)>> = Vec::new();
    for u in a.initial_units.iter().filter(|u| (176..=178).contains(&u.unit_type)) {
        let near = |c: &Vec<(i32, i32)>| c.iter().any(|q| (q.0 - u.x).abs() < 200 && (q.1 - u.y).abs() < 200);
        let mut merged = vec![(u.x, u.y)];
        let mut rest = Vec::new();
        for c in clusters.drain(..) {
            if near(&c) { merged.extend(c) } else { rest.push(c) }
        }
        rest.push(merged);
        clusters = rest;
    }
    let mains: Vec<(i32, i32)> = (0..2).map(|p| { let s = a.start_locations[slot[p] as usize]; (s[0], s[1]) }).collect();
    let mut pts = mains.clone();
    let mut bases: Vec<(i32, i32)> = clusters
        .iter()
        .filter(|c| c.len() >= 5)
        .map(|c| (c.iter().map(|q| q.0).sum::<i32>() / c.len() as i32, c.iter().map(|q| q.1).sum::<i32>() / c.len() as i32))
        .filter(|c| mains.iter().all(|m| (m.0 - c.0).abs().max((m.1 - c.1).abs()) > 500))
        .collect();
    let field = |p: (i32, i32)| walk_field(w, h, &walk, nearest_walkable(w, h, &walk, p));
    let at = |f: &[i32], p: (i32, i32)| { let t = nearest_walkable(w, h, &walk, p); f[t.1 * w + t.0] };
    let mf = [field(mains[0]), field(mains[1])];
    ensure!(at(&mf[0], mains[1]) != i32::MAX, "the two mains are not connected on the walk grid");
    bases.retain(|&b| at(&mf[0], b) != i32::MAX);
    bases.sort_by_key(|&b| (at(&mf[0], b).min(at(&mf[1], b)), b));
    bases.truncate(mac::NR - 3);
    pts.extend(bases);
    pts.push((w as i32 * 16, h as i32 * 16));
    let n = pts.len();
    let fields: Vec<Vec<i32>> = pts.iter().map(|&p| field(p)).collect();
    let d: Vec<Vec<i32>> = (0..n).map(|i| (0..n).map(|j| at(&fields[i], pts[j])).collect()).collect();
    let mut g = vec![vec![i32::MAX / 4; n]; n];
    for i in 0..n {
        g[i][i] = 0;
        for j in 0..n {
            if i != j && !(0..n).any(|c| c != i && c != j && d[i][c].max(d[c][j]) < d[i][j]) {
                g[i][j] = d[i][j].max(32);
            }
        }
    }
    Ok(Graph { names: pts, dist: g })
}

struct Macro {
    tab: Box<mac::Tab>,
    graph: Graph,
    info: String,
}

fn macro_tables(a: &Assets, t: &bw_sim::tables::Tables<'_>) -> Result<Macro> {
    let (snap, slot) = replay::load(a, t, "tt")?;
    let mut tab = Box::new(mac::Tab::zeroed());
    let bit = |bs: &[usize]| bs.iter().fold(0, |m, &b| m | 1 << b);
    use mac::*;
    let reqs_u = [bit(&[CC]), bit(&[RAX]), bit(&[RAX, ACADEMY]), bit(&[RAX, ACADEMY]), bit(&[FACTORY]), bit(&[FACTORY, SHOP]), bit(&[FACTORY, ARMORY]), bit(&[STARPORT])];
    let reqs_b = [0, bit(&[CC]), bit(&[CC]), bit(&[CC]), bit(&[RAX]), bit(&[RAX]), bit(&[FACTORY]), bit(&[FACTORY]), bit(&[CC]), bit(&[FACTORY])];
    let wg = [NG, 0, 0, NG, 2, 2, 2, NG];
    let ag = [NG, 1, 1, 1, NG, NG, NG, NG];
    for c in 0..NC {
        let id = UNIT_ID[c] as usize;
        let u = &a.units[id];
        tab.u_min[c] = u.mineral_cost as i32;
        tab.u_gas[c] = u.gas_cost as i32;
        tab.u_sup[c] = u.supply_required as i32;
        tab.u_time[c] = u.build_time as i32 + 1;
        tab.u_req[c] = reqs_u[c];
        tab.u_hp[c] = u.hitpoints as i32 / 16;
        tab.u_rhp[c] = 65536 / tab.u_hp[c];
        tab.u_air[c] = (u.flags & 4 != 0) as i32;
        tab.u_fast[c] = (c == VULTURE || c == WRAITH) as i32;
        tab.u_wg[c] = wg[c] as i32;
        tab.u_ag[c] = ag[c] as i32;
        if c == SCV {
            continue;
        }
        tab.u_hits[c] = weapon_of(a, id, false).is_some() as i32 | (weapon_of(a, id, true).is_some() as i32) << 1;
        for d in 0..NC {
            let def = UNIT_ID[d] as usize;
            if let Some((wid, hits)) = weapon_of(a, id, a.units[def].flags & 4 != 0) {
                let base = dps(a, wid, hits, 0, def, 0);
                tab.dps[c * NC + d] = base;
                tab.dps_w[c * NC + d] = dps(a, wid, hits, 1, def, 0) - base;
                tab.dps_a[c * NC + d] = base - dps(a, wid, hits, 0, def, 1);
            }
        }
        if let Some((wid, hits)) = weapon_of(a, id, false) {
            tab.vs_bld[c] = dps(a, wid, hits, 0, ut::Terran_Command_Center as usize, 0);
        }
    }
    for b in 0..NB {
        let u = &a.units[BLD_ID[b] as usize];
        tab.b_min[b] = u.mineral_cost as i32;
        tab.b_gas[b] = u.gas_cost as i32;
        tab.b_time[b] = u.build_time as i32 + 2;
        tab.b_sup[b] = u.supply_provided as i32;
        tab.b_hp[b] = u.hitpoints as i32 / 256;
        tab.b_req[b] = reqs_b[b];
    }
    for (i, b) in [RAX, FACTORY, STARPORT, SHOP, ARMORY, ACADEMY, EBAY, REFINERY, DEPOT, CC].into_iter().enumerate() {
        tab.b_kill[i] = b as i32;
    }
    for g in 0..NG {
        let u = &a.data.upgrades[UPG_ID[g]];
        tab.g_min[g] = u.mineral_cost_base as i32;
        tab.g_minf[g] = u.mineral_cost_factor as i32;
        tab.g_gas[g] = u.gas_cost_base as i32;
        tab.g_gasf[g] = u.gas_cost_factor as i32;
        tab.g_time[g] = u.time_cost_base as i32;
        tab.g_timef[g] = u.time_cost_factor as i32;
        tab.g_bld[g] = if g == 2 { ARMORY } else { EBAY } as i32;
    }
    // strategies: 0 = bench.cpp TvT (barracks marines, attack at 16), 1 = bio, 2 = mech, 3 = air
    let plans: [&[(usize, i32)]; NSTRAT] = [
        &[(RAX, 4)],
        &[(RAX, 1), (REFINERY, 1), (RAX, 2), (ACADEMY, 1), (EBAY, 1), (CC, 2), (RAX, 4)],
        &[(RAX, 1), (REFINERY, 1), (FACTORY, 1), (SHOP, 1), (FACTORY, 2), (ARMORY, 1), (CC, 2), (FACTORY, 3)],
        &[(RAX, 1), (REFINERY, 1), (FACTORY, 1), (STARPORT, 1), (CC, 2), (STARPORT, 2), (RAX, 2)],
    ];
    let mixes: [[[usize; 4]; 3]; NSTRAT] = [
        [[MARINE; 4], [VULTURE; 4], [WRAITH; 4]],
        [[MARINE, MARINE, FIREBAT, MEDIC], [VULTURE; 4], [WRAITH; 4]],
        [[MARINE; 4], [VULTURE, TANK, TANK, GOLIATH], [WRAITH; 4]],
        [[MARINE; 4], [VULTURE; 4], [WRAITH; 4]],
    ];
    for s in 0..NSTRAT {
        // unused plan rows repeat the always-satisfied (command center, 0)
        for (i, &(b, n)) in plans[s].iter().enumerate() {
            tab.plan_b[s * PLAN + i] = b as i32;
            tab.plan_n[s * PLAN + i] = n;
        }
        for pk in 0..3 {
            for i in 0..4 {
                tab.mix[s * 12 + pk * 4 + i] = mixes[s][pk][i] as i32;
            }
        }
    }
    tab.attack_at = [16, 20, 14, 10];
    tab.workers_per_base = [18, 18, 18, 18];
    tab.upg_max = [0, 0, 0, 3, 3, 0, 0, 0, 3, 0, 0, 0];
    for n in 1..512 {
        tab.recip[n] = 65536 / n as i32;
    }
    // mining: bw_lite's calibrated per-worker cycle on the main's patches; bases share the workers evenly. Summed in
    // floating point here: bw_lite::econ::rate_fp8 truncates each worker to whole fp8/frame, losing several percent.
    let dist = {
        let mut g = GameState::new(CpuMem::new(), t);
        g.mem.words_mut().copy_from_slice(&snap);
        econ::dists(&econ::base_of(&g, slot[0]).1)
    };
    let mut mp = MineParams::DEFAULT;
    mp.speed = lite_tables::row(&a.data, &a.units, ut::Terran_SCV as usize).top;
    let rate = |n: usize| -> f64 { (0..n).map(|k| mp.load as f64 * 256.0 / cycle(&mp, &dist, k % dist.len(), n) as f64).sum() };
    let mut best = [0f64; INC_N];
    for n in 1..INC_N {
        best[n] = best[n - 1].max(rate(n));
    }
    for b in 1..4 {
        for n in 0..INC_N {
            let r: f64 = (0..b).map(|i| best[n / b + (i < n % b) as usize]).sum();
            tab.inc[b * INC_N + n] = (r * DT as f64).round() as i32;
        }
    }
    tab.mine_start = mp.start;
    tab.gas_inc = 8 * 256 * DT / GAS_CYCLE;
    tab.heal = HEAL_FP8_PER_FRAME * DT / 16;
    let lat = l2::measure_latency(a, t, &snap, slot[0]);
    for k in 0..2 {
        for c in 0..9 {
            for q in 0..9 {
                tab.lag[k * 81 + c * 9 + q] = lat.lag[k][c][q];
                tab.acc[k * 81 + c * 9 + q] = lat.acc[k][c][q];
            }
            tab.lost[k * 9 + c] = lat.lost[k][c];
        }
    }
    let graph = region_graph(a, slot)?;
    let n = graph.names.len();
    let mut d = graph.dist.clone();
    let mut next = vec![vec![0usize; n]; n];
    for i in 0..n {
        for j in 0..n {
            next[i][j] = j;
        }
    }
    for m in 0..n {
        for i in 0..n {
            for j in 0..n {
                if d[i][m] + d[m][j] < d[i][j] {
                    d[i][j] = d[i][m] + d[m][j];
                    next[i][j] = next[i][m];
                }
            }
        }
    }
    let speed = [lite_tables::row(&a.data, &a.units, ut::Terran_Marine as usize).top, lite_tables::row(&a.data, &a.units, ut::Terran_Vulture as usize).top];
    for i in 0..n {
        for j in 0..n {
            ensure!(d[i][j] < i32::MAX / 4, "region graph is disconnected ({i} -> {j})");
            tab.next[i * NR + j] = next[i][j] as i32;
            for (s, v) in speed.iter().enumerate() {
                tab.ticks[s * NR * NR + i * NR + j] = ((graph.dist[i][next[i][j]] * 256 + v * DT / 2) / (v * DT)).clamp(1, 4095);
            }
        }
    }
    tab.main = [0, 1];
    for p in 0..2 {
        tab.nat[p] = (2..n - 1).min_by_key(|&j| d[p][j]).unwrap() as i32;
    }
    let info = format!(
        "map graph: {n} nodes, main-to-main walk {} px = {} ticks at marine speed, naturals {:?} ({} / {} px) | mining {} minerals/tick at 18 SCVs",
        d[0][1], (d[0][1] * 256) / (speed[0] * DT), tab.nat, d[0][tab.nat[0] as usize], d[1][tab.nat[1] as usize], tab.inc[INC_N + 18] as f64 / 256.0
    );
    let mut graph = graph;
    graph.dist = d;
    Ok(Macro { tab, graph, info })
}

fn macro_at(t: &mac::Tab, c: &mac::Cfg, seed: u32, frames: &[i32]) -> Vec<mac::State> {
    let mut s = mac::init(t, c, seed);
    frames
        .iter()
        .map(|&f| {
            while (s[mac::FRAME] as i32) < f && s[mac::RESULT] == 0 {
                mac::tick(&mut s, t, c, seed);
            }
            s
        })
        .collect()
}

/// [minerals, supply (half units), workers, marines, depots, barracks] of player `p`, counted as `l2::sample` counts
fn macro_sample(s: &mac::State, p: usize) -> [f64; 6] {
    let mut marines = mac::units(s, p, mac::MARINE);
    for j in 3..7 {
        let v = s[p * mac::PW + 21 + j];
        marines += (v & 15 == mac::MARINE as u32 + 1 && (v >> 8) & 1 == 0) as i32;
    }
    [mac::minerals(s, p), mac::supply(s, p).0, mac::workers(s, p), marines, mac::existing(s, p, mac::DEPOT), mac::existing(s, p, mac::RAX)].map(|v| v as f64)
}

fn exact_cols(s: &l2::Sample) -> [f64; 6] {
    [s.minerals, s.supply, s.workers, s.marines, s.depots, s.rax].map(|v| v as f64)
}

fn mean6(v: &[[f64; 6]]) -> [f64; 6] {
    std::array::from_fn(|i| v.iter().map(|x| x[i]).sum::<f64>() / v.len() as f64)
}

fn macro_fidelity(a: &Assets, t: &bw_sim::tables::Tables<'_>, m: &Macro) -> Result<()> {
    let (snap, slot) = replay::load(a, t, "tt")?;
    let seeds: Vec<u32> = (101..133).collect();
    let marks = [4320, 7200, 10080, 12960];
    let names = ["minerals", "supply/2", "workers", "marines", "depots", "rax"];
    for (title, peace) in [("macro only (opponent idle) vs bw-sim, player 0", true), ("full bench TvT (both attack at 16) vs bw-sim, mean of both players", false)] {
        let c = mac::Cfg { strat: [0, 0], peace: peace as i32 };
        let ex: Vec<Vec<[[f64; 6]; 2]>> = if peace {
            lite::par(&seeds, |s| l2::exact_policy(a, t, &snap, slot[0], s, 12960, 1440).iter().map(|x| [exact_cols(x), exact_cols(x)]).collect())
        } else {
            lite::par(&seeds, |s| l2::exact_tvt(a, t, &snap, slot, s, 12960, 1440).iter().map(|x| [exact_cols(&x[0]), exact_cols(&x[1])]).collect())
        };
        let li: Vec<Vec<mac::State>> = lite::par(&seeds, |s| macro_at(&m.tab, &c, s, &marks));
        println!("{title}: exact | lightning, {} seeds", seeds.len());
        for (j, &f) in marks.iter().enumerate() {
            let k = (f / 1440) as usize;
            let np = if peace { 1 } else { 2 };
            let e = mean6(&ex.iter().flat_map(|r| (0..np).map(move |p| r[k][p])).collect::<Vec<_>>());
            let l = mean6(&li.iter().flat_map(|r| (0..np).map(move |p| macro_sample(&r[j], p))).collect::<Vec<_>>());
            let mut line = format!("  {} min:", f / 1440);
            for i in 0..6 {
                let h = if i == 1 { 0.5 } else { 1.0 };
                line += &format!("  {} {:.0}|{:.0} ({:+.0}%)", names[i], e[i] * h, l[i] * h, (l[i] - e[i]) / e[i].abs().max(1.0) * 100.0);
            }
            println!("{line}");
        }
    }
    Ok(())
}

fn macro_job(m: &Macro, name: &str, strat: i32) -> Job<'static> {
    let c = mac::Cfg { strat: [strat, strat], peace: 0 };
    let seeds: Vec<u32> = (0..VERIFY as u32).map(|i| SEED_BASE + i).collect();
    let refs: Vec<(Vec<u32>, u32)> = lite::par(&seeds, |s| {
        let st = mac::run(&m.tab, &c, s);
        (st.to_vec(), (st[mac::FRAME] as i32 / mac::DT) as u32)
    });
    Job { name: name.into(), src: MACRO_SRC, tab: bytes(std::slice::from_ref(&*m.tab)).to_vec(), extra: [strat, strat, 0, 0], nw: mac::NW, max_ticks: mac::MAX_TICKS as u32, frames_per_tick: mac::DT, openbw: OPENBW_MACRO, refs }
}

fn macro_outcomes(m: &Macro, job: &Job) {
    let n = job.refs.len() as f64;
    let st: Vec<mac::State> = job.refs.iter().map(|r| r.0.as_slice().try_into().unwrap()).collect();
    let share = |r: u32| st.iter().filter(|s| s[mac::RESULT] == r).count() as f64 / n * 100.0;
    let army = |p: usize| st.iter().map(|s| (1..mac::NC).map(|c| mac::units(s, p, c)).sum::<i32>() as f64).sum::<f64>() / n;
    let classes: Vec<String> = (0..mac::NC).map(|c| format!("{:.1}", st.iter().map(|s| (mac::units(s, 0, c) + mac::units(s, 1, c)) as f64).sum::<f64>() / n)).collect();
    let mut by_region = vec![0.0; m.graph.names.len()];
    for s in &st {
        for (r, v) in by_region.iter_mut().enumerate() {
            *v += (0..2).map(|p| (1..mac::NC).map(|c| mac::units_in(s, p, r as i32, c)).sum::<i32>()).sum::<i32>() as f64 / n;
        }
    }
    println!(
        "  {} outcomes (512 CPU games): p0 {:.0}% p1 {:.0}% time limit {:.0}% | final army {:.1}/{:.1} | units by class [scv(in squads) mar bat med vul tank gol wra] {} | army by region {}",
        job.name, share(1), share(2), share(3), army(0), army(1), classes.join(" "),
        by_region.iter().map(|v| format!("{v:.1}")).collect::<Vec<_>>().join(" ")
    );
}

// ---------------------------------------------------------------------------------------------------------------
// Micro tables

#[derive(Clone, Copy)]
struct MicroTheta {
    walk: i32,
    slack: i32,
    rt: i32,
    stagger: i32,
    range: i32,
}

fn micro_theta(s: &str) -> Result<MicroTheta> {
    let mut t = MicroTheta { walk: 95, slack: 5, rt: 1, stagger: 7, range: 0 };
    for kv in s.split(',').filter(|x| !x.is_empty()) {
        let Some((k, v)) = kv.split_once('=') else { bail!("--theta wants k=v, got {kv}") };
        let v: i32 = v.parse()?;
        match k {
            "walk" => t.walk = v,
            "slack" => t.slack = v,
            "rt" => t.rt = v,
            "stagger" => t.stagger = v,
            "range" => t.range = v,
            _ => bail!("unknown micro theta {k}"),
        }
    }
    ensure!((t.rt + 1) & t.rt == 0 && (t.stagger + 1) & t.stagger == 0 && t.stagger < 64, "rt and stagger must be 2^n - 1");
    Ok(t)
}

fn micro_tables(a: &Assets, t: &bw_sim::tables::Tables<'_>, l: &micro::Loaded, name: &str, th: MicroTheta) -> Result<Box<lm::Tab>> {
    let types = lite::scenario_types(name);
    let lt = lite_tables::build(&a.data, &a.units, &types)?;
    let mut inits = lite::initial(t, l);
    inits.sort_by_key(|i| i.owner);
    ensure!(inits.len() == lm::N && inits.iter().enumerate().all(|(i, u)| u.owner as usize == i / lm::HALF && u.ty == types[i / lm::HALF]), "scenario {name} is not 12 v 12 of one type per side");
    let ox = inits.iter().map(|u| u.x >> 8).sum::<i32>() / lm::N as i32;
    let oy = inits.iter().map(|u| u.y >> 8).sum::<i32>() / lm::N as i32;
    let rel = |v: i32, o: i32| (v >> 5) - o * 8 + lm::BIAS;
    let mut m = Box::new(lm::Tab::zeroed());
    for (i, u) in inits.iter().enumerate() {
        m.init_pos[i] = rel(u.x, ox) | rel(u.y, oy) << 16;
    }
    for s in 0..2 {
        let r = &lt.rows[s];
        // units.dat gives every unit a shield number; only `has_shield` types use it
        ensure!(r.hp < 65536 && r.has_shield == 0, "unit {name}/{s}: hp {} (shielded: {}) does not fit the micro state", r.hp, r.has_shield);
        m.hp[s] = r.hp;
        m.flying[s] = r.flying;
        let enemy = &inits[(1 - s) * lm::HALF];
        m.goal_x[s] = rel(enemy.x, ox);
        m.goal_y[s] = rel(enemy.y, oy);
        m.acq2[s] = (r.acq * 32).pow(2);
        let speed = if r.mtype == 2 { r.top * th.walk / 100 } else { r.top };
        let step = (speed * lm::DT) as f64 / 32.0;
        for k in 0..5 {
            let ang = k as f64 * std::f64::consts::PI / 8.0;
            m.step_x[s * 5 + k] = (ang.cos() * step).round() as i32;
            m.step_y[s * 5 + k] = (ang.sin() * step).round() as i32;
        }
        for d in 0..2 {
            let (rd, k) = (&lt.rows[d], s * 2 + d);
            let w = &r.w[(rd.flying != 0) as usize];
            m.hx[k] = (r.dl + r.dr + rd.dl + rd.dr) / 2 + 1;
            m.hy[k] = (r.du + r.dd + rd.du + rd.dd) / 2 + 1;
            if w.kind != WK_NONE {
                m.bounce[k] = (w.kind == WK_BOUNCE) as i32;
                m.cooldown[k] = w.cooldown;
                m.range2[k] = (w.max_range + th.range).pow(2);
                for (stage, div) in [1, 3, 9].into_iter().enumerate() {
                    m.dmg[k * 3 + stage] = damage_of(w, div, rd, 0).0;
                }
                ensure!(w.cooldown + 2 + 16 < 256 && w.min_range == 0, "weapon timing/min range outside the micro model");
            }
        }
    }
    m.slack = th.slack;
    m.rt = th.rt;
    m.stagger = th.stagger;
    Ok(m)
}

fn micro_outcome(s: &lm::State) -> lite::Outcome {
    lite::Outcome { frames: s[lm::TICK] as i32 * lm::DT, surv: [lm::alive(s, 0), lm::alive(s, 1)], hp_frac: Vec::new(), hp: lm::hp_sum(s) }
}

fn summary(o: &[lite::Outcome]) -> [f64; 4] {
    let n = o.len() as f64;
    let mut f: Vec<i32> = o.iter().map(|x| x.frames).collect();
    f.sort();
    [
        o.iter().filter(|x| x.surv[0] > 0 && x.surv[1] == 0).count() as f64 / n * 100.0,
        o.iter().map(|x| x.surv[0] as f64).sum::<f64>() / n,
        o.iter().map(|x| x.surv[1] as f64).sum::<f64>() / n,
        (f[(f.len() - 1) / 2] + f[f.len() / 2]) as f64 / 2.0,
    ]
}

fn micro_fidelity(a: &Assets, t: &bw_sim::tables::Tables<'_>, l: &micro::Loaded, name: &str, tab: &lm::Tab) -> Result<()> {
    let types = lite::scenario_types(name);
    let lt = lite_tables::build(&a.data, &a.units, &types)?;
    let inits = lite::initial(t, l);
    let seeds: Vec<u32> = (1..=64).collect();
    let ex = summary(&lite::par(&seeds, |s| lite::run_exact(&a.data, t, l, s)));
    let l1 = summary(&lite::par(&seeds, |s| lite::run_lite(&lt, &bw_lite::Theta::DEFAULT, &inits, &types, s)));
    let li = summary(&lite::par(&seeds, |s| micro_outcome(&lm::run(tab, s))));
    println!("{name} fidelity, 64 golden seeds        win(p0)  surv p0  surv p1  median TTK fr");
    for (n, v) in [("bw-sim (exact)", ex), ("BW-NearExact L1", l1), ("Lightning-Micro", li)] {
        println!("  {n:<34} {:>6.1}%  {:>7.2}  {:>7.2}  {:>8.0}", v[0], v[1], v[2], v[3]);
    }
    Ok(())
}

fn micro_job(tab: &lm::Tab, name: &str) -> Job<'static> {
    let seeds: Vec<u32> = (0..VERIFY as u32).map(|i| SEED_BASE + i).collect();
    let refs: Vec<(Vec<u32>, u32)> = lite::par(&seeds, |s| {
        let st = lm::run(tab, s);
        (st.to_vec(), st[lm::TICK])
    });
    Job { name: name.into(), src: MICRO_SRC, tab: bytes(std::slice::from_ref(tab)).to_vec(), extra: [0; 4], nw: lm::NW, max_ticks: lm::MAX_TICKS as u32, frames_per_tick: lm::DT, openbw: OPENBW_MICRO, refs }
}

pub fn run(dir: &PathBuf, map: &PathBuf, mode: &str, o: &Opts) -> Result<bool> {
    let (do_macro, do_micro) = match mode {
        "macro" => (true, false),
        "micro" => (false, true),
        "all" => (true, true),
        m => bail!("--mode {m}: macro, micro or all"),
    };
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let gpu = if o.cpu_only {
        // no dispatch: only prove both shaders pass naga and Metal pipeline creation
        let g = crate::lite_wgsl::gpu()?;
        g.pipeline(MACRO_SRC, "main");
        g.pipeline(MICRO_SRC, "main");
        println!("shaders compile on {}", g.name);
        None
    } else {
        Some(crate::lite_wgsl::gpu()?)
    };
    if let Some(g) = &gpu {
        println!("adapter: {} (timestamps: {})  [{}]", g.name, g.features.contains(wgpu::Features::TIMESTAMP_QUERY), o.label);
    }
    let mut ok = true;
    if do_macro {
        let m = macro_tables(&assets, &t)?;
        println!("{}", m.info);
        println!("macro state {} words = {} B per lane, tables {} B, workgroup memory 0", mac::NW, mac::NW * 4, std::mem::size_of::<mac::Tab>());
        if o.fidelity {
            macro_fidelity(&assets, &t, &m)?;
        }
        for (name, strat) in [("macro tvt", 0), ("macro mixed", -1)] {
            let job = macro_job(&m, name, strat);
            if o.fidelity {
                macro_outcomes(&m, &job);
            }
            if let Some(g) = &gpu {
                ok &= gpu_run(g, &job, if o.batch == 0 { 65536 } else { o.batch }, o)?;
            }
        }
    }
    if do_micro {
        let th = micro_theta(&o.theta)?;
        println!("micro state {} words = {} B per lane (+ {} B scratch), workgroup memory 0", lm::NW, lm::NW * 4, lm::N * 8);
        for name in ["wraith_muta", "mvz"] {
            let l = micro::load(&assets, &t, name)?;
            let tab = micro_tables(&assets, &t, &l, name, th)?;
            if o.fidelity {
                micro_fidelity(&assets, &t, &l, name, &tab)?;
            }
            if let Some(g) = &gpu {
                let job = micro_job(&tab, &format!("micro {name}"));
                ok &= gpu_run(g, &job, if o.batch == 0 { 32768 } else { o.batch }, o)?;
            }
        }
    }
    Ok(ok)
}
