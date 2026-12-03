//! `bwctl lite-wgsl`: BW-lite L1 as a native WGSL kernel (`crates/bw-lite/gpu/lite_l1.wgsl`). First checks the kernel's
//! division-free helpers and tables against the CPU functions, then verifies the first min(batch, 512) games bit-exactly
//! (frames, survivors per side, survivor hp sum, hash of every unit's final alive/x/y/hp/shield) against the CPU
//! reference, and times game-frames/s. `--k 0` runs whole episodes; `--k K` steps every game K frames per dispatch with
//! the state persisted in a storage buffer and finished episodes reset in place (RL stepping); it verifies episodes 0
//! and 1, so the reset and the second episode's seed are covered.
use crate::{lite, lite_tables, micro};
use anyhow::{ensure, Context, Result};
use bw_lite::consts::{DIRECTION_TABLE, TAN_TABLE};
use bw_lite::{Tables, Theta, Unit, MAXT, N, WK_BOUNCE, WK_FLY};
use bw_sim::owned::Assets;
use std::time::Instant;

const SRC: &str = include_str!("../../bw-lite/gpu/lite_l1.wgsl");
/// persisted words per lane in K-step mode (`NS` in the shader)
const STATE_WORDS: u64 = 11;
/// `bw_lite::TypeRow` words, and the shader's padded uniform row (scalars, then each weapon padded to 16 words)
const ROW_WORDS: usize = 46;
const UROW_WORDS: usize = 48;
/// bullet-flight table entries per weapon, one byte each (`FL_N` in the shader; the uniform array holds 16 x 512)
const FL_N: usize = 512;
/// out words per game and the offsets inside them (see the shader)
const OUT_WORDS: usize = 16;
const EP_WORDS: usize = 5;
const O_EPS: usize = 10;
const O_SIM: usize = 11;
const O_SGS: usize = 12;
const O_OVF: usize = 13;
const VERIFY: usize = 512;
const SEED_BASE: u32 = 1;
const OPENBW_GFS: f64 = 134_000.0;

pub(crate) fn bytes<T>(v: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) }
}

pub(crate) struct Gpu {
    pub dev: wgpu::Device,
    pub q: wgpu::Queue,
    pub name: String,
    pub limits: wgpu::Limits,
    pub features: wgpu::Features,
}

pub(crate) fn gpu() -> Result<Gpu> {
    let inst = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let ad = pollster::block_on(inst.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() })).context("no GPU adapter")?;
    let limits = ad.limits();
    let mut desc = wgpu::DeviceDescriptor::default();
    desc.required_limits = limits.clone();
    // the lite-wgsl kernel needs subgroup ballots and barriers (one game = one 32-lane subgroup)
    desc.required_features = ad.features() & (wgpu::Features::SUBGROUP | wgpu::Features::SUBGROUP_BARRIER | wgpu::Features::TIMESTAMP_QUERY);
    let features = desc.required_features;
    let (dev, q) = pollster::block_on(ad.request_device(&desc))?;
    Ok(Gpu { dev, q, name: ad.get_info().name, limits, features })
}

/// Seconds for one submission: host wall clock (submit to idle), and the pass's own GPU timestamps when the adapter
/// has `TIMESTAMP_QUERY`.
#[derive(Clone, Copy)]
pub(crate) struct Timing {
    pub wall: f64,
    pub gpu: Option<f64>,
}

impl Timing {
    pub fn gpu_ms(&self) -> String {
        self.gpu.map_or("n/a".to_string(), |s| format!("{:.1}", s * 1e3))
    }
}

impl Gpu {
    /// WGSL compute pipeline with auto layout. Runtime bounds checks are off: every index in our kernels is in range by
    /// construction (host-validated types/lanes), and the clamps cost ALU in the hot loops. Workgroup memory is not
    /// zero-initialised: every kernel here writes each shared slot before reading it, and the zero fill (plus its
    /// barrier) is a per-workgroup cost that K-step dispatches pay every K frames.
    pub fn pipeline(&self, src: &str, entry: &str) -> wgpu::ComputePipeline {
        let sm = unsafe { self.dev.create_shader_module_trusted(wgpu::ShaderModuleDescriptor { label: Some(entry), source: wgpu::ShaderSource::Wgsl(src.into()) }, wgpu::ShaderRuntimeChecks::unchecked()) };
        let compilation_options = wgpu::PipelineCompilationOptions { zero_initialize_workgroup_memory: false, ..Default::default() };
        self.dev.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: Some(entry), layout: None, module: &sm, entry_point: Some(entry), compilation_options, cache: None })
    }

    pub fn upload(&self, data: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
        let size = (data.len() as u64).max(16).next_multiple_of(16);
        let b = self.dev.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        self.q.write_buffer(&b, 0, data);
        b
    }

    pub fn storage(&self, data: &[u8]) -> wgpu::Buffer {
        self.upload(data, wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC)
    }

    pub fn bind(&self, pipe: &wgpu::ComputePipeline, bufs: &[&wgpu::Buffer]) -> wgpu::BindGroup {
        let entries: Vec<_> = bufs.iter().enumerate().map(|(i, b)| (i as u32, *b)).collect();
        self.bind_at(pipe, &entries)
    }

    pub fn bind_at(&self, pipe: &wgpu::ComputePipeline, bufs: &[(u32, &wgpu::Buffer)]) -> wgpu::BindGroup {
        let entries: Vec<_> = bufs.iter().map(|&(binding, b)| wgpu::BindGroupEntry { binding, resource: b.as_entire_binding() }).collect();
        self.dev.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &pipe.get_bind_group_layout(0), entries: &entries })
    }

    /// `n` back-to-back dispatches in one pass, submitted and waited for.
    pub fn run(&self, pipe: &wgpu::ComputePipeline, bg: &wgpu::BindGroup, wg: (u32, u32), n: u32) -> Timing {
        let stamps = self.features.contains(wgpu::Features::TIMESTAMP_QUERY).then(|| {
            let set = self.dev.create_query_set(&wgpu::QuerySetDescriptor { label: None, ty: wgpu::QueryType::Timestamp, count: 2 });
            let buf = |usage| self.dev.create_buffer(&wgpu::BufferDescriptor { label: None, size: 16, usage, mapped_at_creation: false });
            (set, buf(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC), buf(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST))
        });
        let t0 = Instant::now();
        let mut e = self.dev.create_command_encoder(&Default::default());
        {
            let timestamp_writes = stamps.as_ref().map(|s| wgpu::ComputePassTimestampWrites { query_set: &s.0, beginning_of_pass_write_index: Some(0), end_of_pass_write_index: Some(1) });
            let mut p = e.begin_compute_pass(&wgpu::ComputePassDescriptor { label: None, timestamp_writes });
            p.set_pipeline(pipe);
            p.set_bind_group(0, bg, &[]);
            for _ in 0..n {
                p.dispatch_workgroups(wg.0, wg.1, 1);
            }
        }
        if let Some((set, resolve, read)) = &stamps {
            e.resolve_query_set(set, 0..2, resolve, 0);
            e.copy_buffer_to_buffer(resolve, 0, read, 0, 16);
        }
        self.q.submit([e.finish()]);
        self.dev.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let wall = t0.elapsed().as_secs_f64();
        let gpu = stamps.as_ref().and_then(|(_, _, read)| {
            let w = self.map_words(read);
            let at = |i: usize| w[i] as u32 as u64 | (w[i + 1] as u32 as u64) << 32;
            let (a, b) = (at(0), at(2));
            (b > a).then(|| (b - a) as f64 * self.q.get_timestamp_period() as f64 * 1e-9)
        });
        Timing { wall, gpu }
    }

    fn map_words(&self, rb: &wgpu::Buffer) -> Vec<i32> {
        rb.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        self.dev.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let d = rb.slice(..).get_mapped_range().unwrap();
        d.chunks_exact(4).map(|c| i32::from_le_bytes(c.try_into().unwrap())).collect()
    }

    pub fn read_i32(&self, b: &wgpu::Buffer) -> Vec<i32> {
        let rb = self.dev.create_buffer(&wgpu::BufferDescriptor { label: None, size: b.size(), usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let mut e = self.dev.create_command_encoder(&Default::default());
        e.copy_buffer_to_buffer(b, 0, &rb, 0, b.size());
        self.q.submit([e.finish()]);
        self.map_words(&rb)
    }
}

/// Dispatch size for `n` workgroups: x capped at the 65535 limit, the rest in y. The product can exceed `n`, so every
/// kernel dispatched with this must linearise `workgroup_id` (y * num_x + x) and return for ids >= n.
pub(crate) fn grid(n: u32) -> (u32, u32) {
    let nx = n.clamp(1, 65535);
    (nx, n.div_ceil(nx))
}

/// Workgroup (SRAM) bytes of the kernel for `g` games: s_pos, s_apos, s_meta, s_ev, s_dim (32 u32 each per game).
pub fn smem_bytes(g: u32) -> u32 {
    5 * 32 * 4 * g
}

struct Scen {
    name: String,
    th: Theta,
    lt: Tables,
    inits: Vec<lite::Init>,
    types: Vec<usize>,
    tabs: Vec<u8>,
    init: [Unit; N],
    /// ground peer cell filter: (reach x, reach y, shift x, shift y) for the block scan and for separation
    cells: [[i32; 4]; 2],
    /// compile the cell filter in: some ground scan can have a peer (>= 2 ground units, blocking or separation on)
    filter: bool,
    /// CPU records of episode 0 (seeds do not depend on the batch)
    ep0: Vec<[i32; EP_WORDS]>,
}

fn fmix(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846ca68b);
    x ^ (x >> 16)
}

/// The shader's `unit_hash` summed over lanes.
fn state_hash(u: &[Unit; N]) -> u32 {
    u.iter().enumerate().fold(0u32, |acc, (j, u)| {
        let mut h = fmix((j as u32).wrapping_mul(0x9E37_79B1).wrapping_add(u.alive as u32));
        for v in [u.x, u.y, u.hp, u.sh] {
            h = fmix(h ^ v as u32);
        }
        acc.wrapping_add(h)
    })
}

/// CPU records (frames, survivors 0, survivors 1, survivor hp sum, state hash) for `n` seeds from `seed0`.
fn reference(sc_lt: &Tables, th: &Theta, inits: &[lite::Init], types: &[usize], seed0: u32, n: usize) -> Vec<[i32; EP_WORDS]> {
    let seeds: Vec<u32> = (0..n as u32).map(|i| seed0.wrapping_add(i)).collect();
    lite::par(&seeds, |s| {
        let (g, f) = lite::play_lite(sc_lt, th, inits, types, s);
        let hp: i32 = g.u.iter().filter(|u| u.alive != 0).map(|u| u.hp).sum();
        [f, g.count(0), g.count(1), hp, state_hash(&g.u) as i32]
    })
}

/// Bullet path length a weapon can ask the flight table for, at most.
fn max_need(r: &bw_lite::TypeRow, w: &bw_lite::Weap, th: &Theta) -> i64 {
    w.max_range as i64 + ((r.dl + r.dr + 1) / 2) as i64 - w.fwd as i64 + th.hit_margin.max(0) as i64
}

/// The uniform block: padded rows, direction table, atan thresholds, stage damage and bullet flight tables.
fn uniform_tables(lt: &Tables, th: &Theta) -> Result<Vec<u8>> {
    let words: Vec<i32> = bytes(std::slice::from_ref(lt)).chunks_exact(4).map(|c| i32::from_le_bytes(c.try_into().unwrap())).collect();
    ensure!(words.len() == MAXT * ROW_WORDS && MAXT == 8, "Tables layout changed: {} words", words.len());
    let mut tab: Vec<i32> = Vec::new();
    // the weapon pad words carry two per-type values the kernel would otherwise divide for every frame:
    // word 31 = walking speed top * walk_pct / 100, word 47 = turn limit (turn for walkers, turn * fly_turn8 / 8)
    for (r, row) in words.chunks_exact(ROW_WORDS).zip(lt.rows.iter()) {
        let (top, turn, mtype) = (row.top, row.turn, row.mtype);
        ensure!(row.acc >= 0, "negative acceleration {}", row.acc);
        // word 0: reciprocal for `halt_px`; 0 marks the types that never coast
        tab.push(if mtype == 0 && row.acc > 0 { (1.0f32 / row.acc as f32).to_bits() as i32 } else { 0 });
        tab.extend_from_slice(&r[1..16]);
        tab.extend_from_slice(&r[16..31]);
        tab.push(top * th.walk_pct / 100);
        tab.extend_from_slice(&r[31..46]);
        tab.push(if mtype == 2 { turn } else { turn * th.fly_turn8 / 8 });
    }
    assert_eq!(tab.len(), MAXT * UROW_WORDS);
    tab.extend(DIRECTION_TABLE.iter().flatten().copied());
    // thresholds t + 1; the last (infinite) entry wraps to 0 and is never read
    tab.extend(TAN_TABLE.iter().map(|&v| v.wrapping_add(1) as i32));
    for r in lt.rows.iter() {
        for w in r.w.iter() {
            tab.extend([1, 3, 9].map(|div| (w.dmg / div).max(128)));
        }
    }
    let mut flight = vec![0u8; MAXT * 2 * FL_N];
    for (t, r) in lt.rows.iter().enumerate() {
        for (wi, w) in r.w.iter().enumerate() {
            if w.kind == WK_FLY || w.kind == WK_BOUNCE {
                let need = max_need(r, w, th);
                ensure!(need < FL_N as i64, "type {t} weapon {wi}: bullet path {need} px does not fit the {FL_N}-entry flight table");
            }
            for need in 0..FL_N {
                flight[(t * 2 + wi) * FL_N + need] = bw_lite::flight_frames(w, need as i32) as u8; // <= 64
            }
        }
    }
    tab.extend(flight.chunks_exact(4).map(|c| i32::from_le_bytes(c.try_into().unwrap())));
    Ok(bytes(&tab).to_vec())
}

/// Cell filter for one ground scan: `reach` = largest centre offset that can still pass the exact test, per axis, and
/// the smallest cell width 1 << shift >= 2 * reach + 1 (so two cells per axis always cover [p - reach, p + reach]).
fn cell(reach_x: i32, reach_y: i32) -> [i32; 4] {
    let (rx, ry) = (reach_x.max(0), reach_y.max(0));
    let shift = |r: i32| (2 * r as u32 + 1).next_power_of_two().trailing_zeros() as i32;
    [rx, ry, shift(rx), shift(ry)]
}

fn scenario(dir: &std::path::PathBuf, map: &std::path::PathBuf, name: &str, theta: &str) -> Result<Scen> {
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let l = micro::load(&assets, &t, name)?;
    let types = lite::scenario_types(name);
    let lt = lite_tables::build(&assets.data, &assets.units, &types)?;
    let th = lite::parse_theta(theta);
    let inits = lite::initial(&t, &l);
    let init = lite::make_game(&inits, &types, 0).u;
    // The shader's packed lane registers (see `lite_l1.wgsl`). Each bound below keeps every value the episode can
    // produce inside its field: frames < 16384 and weapon timings < 8192 keep nfire/lock in i16; hp and shields only
    // fall; speed is clamped to top (or top * walk_pct / 100). Positions are the one quantity a Theta can drive
    // without a static bound; the kernel saturates them and raises an overflow flag that fails the run.
    ensure!(micro::MAX_FRAMES <= 16384, "max_frames {} does not fit the i16 frame fields", micro::MAX_FRAMES);
    // k is the share of the box overlap pushed apart per frame, /256; beyond a whole overlap it only flings units
    ensure!((0..=256).contains(&th.sep_k), "sep_k {} outside 0..=256", th.sep_k);
    ensure!(th.block_slack.abs() < 4096, "block_slack {} outside +-4095", th.block_slack);
    ensure!(th.hit_margin.abs() < FL_N as i32, "hit_margin {} outside the flight table", th.hit_margin);
    let px16 = |v: i32| v.abs() < 30000;
    let i16ok = |v: i32| v.abs() < 8192;
    let lane = |v: i32| (-1..32).contains(&v);
    for u in init.iter() {
        ensure!((0..8).contains(&u.ty), "type {} does not fit the 3-bit field", u.ty);
        ensure!(u.alive == 0 || u.alive == 1, "alive {}", u.alive);
        if u.alive == 0 {
            continue;
        }
        ensure!(u.owner == 0 || u.owner == 1, "owner {} does not fit the 1-bit field", u.owner);
        ensure!(px16(u.x >> 8) && px16(u.y >> 8) && px16(u.mx) && px16(u.my) && px16(u.gx) && px16(u.gy), "position does not fit 16-bit pixels");
        ensure!((0..65536).contains(&u.hp) && (0..65536).contains(&u.sh), "hp/shield {} {} does not fit 16 bits", u.hp, u.sh);
        ensure!((0..8192).contains(&u.sp) && (0..256).contains(&u.hd), "speed/heading out of range");
        ensure!([u.mode, u.moving, u.rinit].iter().all(|v| *v == 0 || *v == 1) && (0..8).contains(&u.rcnt) && (0..256).contains(&u.rdir), "mode/moving/repulse state out of range");
        ensure!(lane(u.tgt) && lane(u.auto) && u.htgt.iter().chain(&u.hprev).all(|v| lane(*v)), "lane reference out of range");
        ensure!(u.hst.iter().all(|v| (0..3).contains(v)) && u.hw.iter().all(|v| *v == 0 || *v == 1), "pending hit stage/weapon out of range");
        ensure!(i16ok(u.nfire) && i16ok(u.lock) && i16ok(u.ptimer) && i16ok(u.mtimer), "timers do not fit i16");
    }
    for r in lt.rows.iter() {
        ensure!(r.top * th.walk_pct.max(100) / 100 < 8192 && th.walk_pct >= 0, "top speed {} does not fit the 13-bit field", r.top);
        ensure!(r.hp < 65536 && r.shield < 65536, "hp/shield does not fit 16 bits");
        ensure!([r.dl, r.du, r.dr, r.dd].iter().all(|d| (0..256).contains(d)), "unit box does not fit 8-bit dims");
        for w in r.w.iter() {
            ensure!((0..8192).contains(&w.cooldown) && (0..8192).contains(&w.t_lock), "weapon timing does not fit i16 frames");
        }
    }
    // widest and tallest live ground box: the largest pairwise half-extent sum (hx, hy) equals it
    let ground = || init.iter().filter(|u| u.alive != 0).map(|u| &lt.rows[u.ty as usize]).filter(|r| r.flying == 0);
    let wmax = ground().map(|r| r.dl + r.dr + 1).max().unwrap_or(1);
    let hmax = ground().map(|r| r.du + r.dd + 1).max().unwrap_or(1);
    // units never change type or revive, so with < 2 ground units at the start every ground scan stays empty
    let filter = ground().count() >= 2 && (th.block != 0 || th.sep_k != 0);
    // block passes while |d| < hx - slack, separation while |d| < hx
    let cells = [cell(wmax - th.block_slack - 1, hmax - th.block_slack - 1), cell(wmax - 1, hmax - 1)];
    let tabs = uniform_tables(&lt, &th)?;
    let ep0 = reference(&lt, &th, &inits, &types, SEED_BASE, VERIFY);
    Ok(Scen { name: name.to_string(), th, lt, inits, types, tabs, init, cells, filter, ep0 })
}

fn source(gpw: u32, filter: bool) -> String {
    SRC.replace("{{G}}", &gpw.to_string()).replace("{{WG}}", &(32 * gpw).to_string()).replace("{{FL_N}}", &FL_N.to_string()).replace("{{CELLS}}", &filter.to_string())
}

/// Runs the kernel's `dir_of`, `flight_frames`, `halt_px` and `stage_damage` on the GPU over the inputs below and
/// compares every result with the CPU: all (dx, dy) in [-768, 768]^2, both sides of every atan threshold for long
/// vectors in all four quadrants, and the whole domain of each table.
fn check_tables(gpu: &Gpu, sc: &Scen) -> Result<()> {
    let mut q: Vec<[i32; 4]> = Vec::new();
    for dx in -768..=768 {
        for dy in -768..=768 {
            q.push([0, dx, dy, 0]);
        }
    }
    for dx in (1..=65535i64).step_by(97).chain([65535]) {
        for &t in &TAN_TABLE[..63] {
            let edge = ((t as i64 + 1) * dx + 255) / 256; // smallest dy whose quotient exceeds t
            for dy in [edge - 1, edge, edge + 1] {
                if dy <= 65535 {
                    for (sx, sy) in [(1, 1), (1, -1), (-1, 1), (-1, -1)] {
                        q.push([0, (sx * dx) as i32, (sy * dy) as i32, 0]);
                    }
                }
            }
        }
    }
    let ndir = q.len();
    for t in 0..MAXT as i32 {
        for w in 0..2 {
            q.extend((0..FL_N as i32).map(|need| [1, t, w, need]));
        }
    }
    let nfl = q.len() - ndir;
    for t in 0..MAXT as i32 {
        q.extend((0..8192).map(|s| [2, t, s, 0]));
    }
    let nhalt = q.len() - ndir - nfl;
    for t in 0..MAXT as i32 {
        for w in 0..2 {
            q.extend((0..3).map(|stage| [3, t, w, stage]));
        }
    }
    let nsd = q.len() - ndir - nfl - nhalt;

    let pipe = gpu.pipeline(&source(1, false), "table_check");
    let b_tab = gpu.upload(&sc.tabs, wgpu::BufferUsages::UNIFORM);
    let b_chk = gpu.storage(bytes(&q));
    // the binding covers exactly the queries (16 B each, no padding), so `arrayLength` is the query count
    let bg = gpu.bind_at(&pipe, &[(0, &b_tab), (6, &b_chk)]);
    gpu.run(&pipe, &bg, grid((q.len() as u32).div_ceil(64)), 1);
    let got = gpu.read_i32(&b_chk);
    let rows = &sc.lt.rows;
    for (i, c) in q.iter().enumerate() {
        let want = match c[0] {
            0 => bw_lite::dir_of(c[1], c[2]),
            1 => bw_lite::flight_frames(&rows[c[1] as usize].w[c[2] as usize], c[3]),
            2 => bw_lite::halt_px(&rows[c[1] as usize], c[2]),
            _ => (rows[c[1] as usize].w[c[2] as usize].dmg / [1, 3, 9][c[3] as usize]).max(128),
        };
        ensure!(got[i * 4] == want, "table_check {}: query {:?}: gpu {} cpu {}", sc.name, c, got[i * 4], want);
    }
    println!("{:<11} tables: GPU = CPU on dir_of {ndir}, flight_frames {nfl}, halt_px {nhalt}, stage_damage {nsd} inputs", sc.name);
    Ok(())
}

struct Res {
    ok: bool,
    gfs: f64,
}

fn run_one(gpu: &Gpu, pipe: &wgpu::ComputePipeline, sc: &Scen, batch: u32, gpw: u32, k: u32, reps: u32, label: &str) -> Result<Res> {
    let th = &sc.th;
    let max_frames = micro::MAX_FRAMES;
    let (nx, ny) = grid(batch.div_ceil(gpw));
    let kmode = k > 0;
    // full-episode mode: one reset iteration + max_frames frames
    let iters = if kmode { k } else { max_frames as u32 + 1 };
    let mut params: [i32; 36] = [0; 36];
    params[..8].copy_from_slice(&[batch as i32, max_frames, SEED_BASE as i32, iters as i32, kmode as i32, nx as i32, 0, 0]);
    params[8..27].copy_from_slice(&[th.sep_k, th.air_k, th.dmg_off, th.fly_off, th.fly_turn8, th.miss, th.retaliate, th.walk_pct, th.block, th.block_slack, th.bounce_first, th.bounce_off, th.hit_margin, th.aoe, th.aoe_r, th.halt_range, th.auto_latest, th.hyst, th.box_find]);
    params[28..32].copy_from_slice(&sc.cells[0]);
    params[32..36].copy_from_slice(&sc.cells[1]);
    let b_tab = gpu.upload(&sc.tabs, wgpu::BufferUsages::UNIFORM);
    let b_par = gpu.upload(bytes(&params), wgpu::BufferUsages::UNIFORM);
    let b_init = gpu.storage(bytes(&sc.init));
    let lanes = batch as u64 * N as u64;
    let b_state = if kmode {
        gpu.dev.create_buffer(&wgpu::BufferDescriptor { label: None, size: lanes * STATE_WORDS * 4, usage: wgpu::BufferUsages::STORAGE, mapped_at_creation: false })
    } else {
        gpu.storage(&[0u8; 16])
    };
    // per game: frame 0, episode 0, state RESET
    let hdr: Vec<i32> = if kmode { (0..batch).flat_map(|_| [0, 0, 1, 0]).collect() } else { vec![0; 4] };
    let b_hdr = gpu.storage(bytes(&hdr));
    let b_out = gpu.storage(bytes(&vec![0i32; batch as usize * OUT_WORDS]));
    let bg = gpu.bind(pipe, &[&b_tab, &b_par, &b_init, &b_state, &b_hdr, &b_out]);
    let nv = (batch as usize).min(VERIFY);
    let sim = |v: &[i32]| v.chunks_exact(OUT_WORDS).map(|c| c[O_SIM] as f64).sum::<f64>();

    // Warm-up, then the timed window, then (K mode) whatever is still needed for every game to finish episodes 0 and
    // 1. Verification reads the buffer last, so in full-episode mode it also covers re-running the dispatch.
    // K mode: the window starts after ceil((max_frames + 1) / k) dispatches (every game has finished episode 0).
    let warm = if kmode { (max_frames as u32 + 1).div_ceil(k) } else { 1 };
    gpu.run(pipe, &bg, (nx, ny), warm);
    let out0 = gpu.read_i32(&b_out);
    let sgs = out0.chunks_exact(OUT_WORDS).take(nv).map(|c| c[O_SGS]).find(|&s| s != 32);
    ensure!(sgs.is_none(), "kernel needs 32-lane subgroups, got {}", sgs.unwrap_or(0));
    let reps = match (reps, kmode) {
        (0, true) => (4 * max_frames as u32).div_ceil(k),
        (0, false) => 5,
        (r, _) => r,
    };
    let t = gpu.run(pipe, &bg, (nx, ny), reps);
    let out1 = gpu.read_i32(&b_out);
    // full-episode dispatches all simulate the same frames and overwrite the counter; K-step dispatches accumulate it
    let frames = if kmode { sim(&out1) - sim(&out0) } else { sim(&out1) * reps as f64 };
    if kmode {
        let need = (2 * (max_frames as u32 + 1)).div_ceil(k);
        if need > warm + reps {
            gpu.run(pipe, &bg, (nx, ny), need - warm - reps);
        }
    }
    let out = gpu.read_i32(&b_out);
    ensure!(out.chunks_exact(OUT_WORDS).all(|c| c[O_OVF] == 0), "a unit left the 16-bit pixel range (theta too extreme for the packed kernel)");

    let episodes = if kmode { 2 } else { 1 };
    let mut passed = Vec::new();
    for ep in 0..episodes {
        let later;
        let refs = if ep == 0 {
            &sc.ep0
        } else {
            later = reference(&sc.lt, th, &sc.inits, &sc.types, SEED_BASE.wrapping_add(ep as u32 * batch), nv);
            &later
        };
        let mut ok = 0;
        let mut shown = 0;
        for gi in 0..nv {
            let c = &out[gi * OUT_WORDS..(gi + 1) * OUT_WORDS];
            let o = &c[ep * EP_WORDS..(ep + 1) * EP_WORDS];
            if c[O_EPS] > ep as i32 && refs[gi] == o {
                ok += 1;
            } else if shown < 5 {
                shown += 1;
                println!("  MISMATCH episode {ep} game {gi}: cpu [frames, surv0, surv1, hp, hash] {:?} | gpu {:?} ({} episodes done)", refs[gi], o, c[O_EPS]);
            }
        }
        passed.push(ok);
    }
    // frames simulated by one full-episode dispatch must equal the episode lengths: nothing accumulates across reruns
    if !kmode {
        ensure!(out.chunks_exact(OUT_WORDS).all(|c| c[O_SIM] == c[0]), "full-episode frame counter accumulated across dispatches");
    }

    let gfs = frames / t.wall;
    let mean_ep = out.chunks_exact(OUT_WORDS).take(nv).map(|c| c[0] as f64).sum::<f64>() / nv as f64;
    let verdict = passed.iter().enumerate().map(|(e, ok)| format!("ep{e} {ok}/{nv}")).collect::<Vec<_>>().join(" ");
    let gpu_gfs = t.gpu.map_or("n/a".to_string(), |s| format!("{:.3e}", frames / s));
    println!(
        "{:<11} batch {:>6} gpw {} k {:>3}: verify {verdict} bit-exact | {:.3e} game-frames/s ({:>4.0}x OpenBW 134k) wall_ms {:.1} gpu_ms {} (gpu-time gf/s {gpu_gfs}) | mean episode {:.0} fr | smem {} B/wg | cell filter {}  [{label}]",
        sc.name, batch, gpw, k, gfs, gfs / OPENBW_GFS, t.wall * 1e3, t.gpu_ms(), mean_ep, smem_bytes(gpw), if sc.filter { "on" } else { "off" }
    );
    Ok(Res { ok: passed.iter().all(|&ok| ok == nv), gfs })
}

#[allow(clippy::too_many_arguments)]
pub fn run(dir: &std::path::PathBuf, map: &std::path::PathBuf, scenarios: &str, batch: u32, reps: u32, gpw: u32, k: u32, sweep: bool, theta: &str, label: &str) -> Result<bool> {
    ensure!(matches!(gpw, 1 | 2 | 4), "--gpw must be 1, 2 or 4");
    let gpu = gpu()?;
    ensure!(gpu.features.contains(wgpu::Features::SUBGROUP | wgpu::Features::SUBGROUP_BARRIER), "adapter lacks SUBGROUP + SUBGROUP_BARRIER");
    let timer = if gpu.features.contains(wgpu::Features::TIMESTAMP_QUERY) { "wall + GPU timestamps" } else { "wall only (no TIMESTAMP_QUERY)" };
    println!("adapter: {}  [{label}]  timers: {timer}", gpu.name);
    let scs: Vec<Scen> = scenarios.split(',').filter(|s| !s.is_empty()).map(|s| scenario(dir, map, s, theta)).collect::<Result<_>>()?;
    for sc in &scs {
        check_tables(&gpu, sc)?;
    }
    let gs: Vec<u32> = if sweep { vec![1, 2, 4] } else { vec![gpw] };
    let batches: Vec<u32> = if sweep { vec![1024, 4096, 16384, 32768] } else { vec![batch] };
    let mut all_ok = true;
    let mut best: Option<(f64, String)> = None;
    for sc in &scs {
        let pipes: Vec<(u32, wgpu::ComputePipeline)> = gs.iter().map(|&g| (g, gpu.pipeline(&source(g, sc.filter), "lite_l1"))).collect();
        for &b in &batches {
            for (g, pipe) in &pipes {
                let r = run_one(&gpu, pipe, sc, b, *g, k, reps, label)?;
                all_ok &= r.ok;
                if best.as_ref().map_or(true, |(v, _)| r.gfs > *v) {
                    best = Some((r.gfs, format!("{} batch {b} gpw {g} k {k}", sc.name)));
                }
            }
        }
    }
    if let Some((v, s)) = best {
        println!("best: {v:.3e} game-frames/s ({:.0}x OpenBW) at {s}; parity {}", v / OPENBW_GFS, if all_ok { "PASS" } else { "FAIL" });
    }
    Ok(all_ok)
}
