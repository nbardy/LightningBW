//! `bwctl lite-wgsl`: BW-lite L1 as a native WGSL kernel (`crates/bw-lite/gpu/lite_l1.wgsl`). Verifies the first
//! min(batch, 512) games bit-exactly (frames, survivors per side, survivor hp sum) against the CPU reference
//! `lite::run_lite`, then times game-frames/s. `--k 0` runs whole episodes; `--k K` steps every game K frames per
//! dispatch with the state persisted in a storage buffer and finished episodes reset in place (RL stepping).
use crate::{lite, lite_tables, micro};
use anyhow::{ensure, Context, Result};
use bw_lite::consts::{DIRECTION_TABLE, TAN_TABLE};
use bw_lite::{Theta, Unit, N};
use bw_sim::owned::Assets;
use std::time::Instant;

const SRC: &str = include_str!("../../bw-lite/gpu/lite_l1.wgsl");
/// persisted words per lane in K-step mode (`NS` in the shader)
const STATE_WORDS: u64 = 35;
const OUT_WORDS: usize = 8;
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
}

pub(crate) fn gpu() -> Result<Gpu> {
    let inst = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let ad = pollster::block_on(inst.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() })).context("no GPU adapter")?;
    let limits = ad.limits();
    let mut desc = wgpu::DeviceDescriptor::default();
    desc.required_limits = limits.clone();
    let (dev, q) = pollster::block_on(ad.request_device(&desc))?;
    Ok(Gpu { dev, q, name: ad.get_info().name, limits })
}

impl Gpu {
    /// WGSL compute pipeline with auto layout. Runtime bounds checks are off: every index in our kernels is in range by
    /// construction (host-validated types/lanes), and the clamps cost ALU in the hot loops.
    pub fn pipeline(&self, src: &str, entry: &str) -> wgpu::ComputePipeline {
        let sm = unsafe { self.dev.create_shader_module_trusted(wgpu::ShaderModuleDescriptor { label: Some(entry), source: wgpu::ShaderSource::Wgsl(src.into()) }, wgpu::ShaderRuntimeChecks::unchecked()) };
        self.dev.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: Some(entry), layout: None, module: &sm, entry_point: Some(entry), compilation_options: Default::default(), cache: None })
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
        let entries: Vec<_> = bufs.iter().enumerate().map(|(i, b)| wgpu::BindGroupEntry { binding: i as u32, resource: b.as_entire_binding() }).collect();
        self.dev.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &pipe.get_bind_group_layout(0), entries: &entries })
    }

    /// `n` back-to-back dispatches in one pass, submitted and waited for; returns wall seconds.
    pub fn run(&self, pipe: &wgpu::ComputePipeline, bg: &wgpu::BindGroup, wg: (u32, u32), n: u32) -> f64 {
        let t0 = Instant::now();
        let mut e = self.dev.create_command_encoder(&Default::default());
        {
            let mut p = e.begin_compute_pass(&Default::default());
            p.set_pipeline(pipe);
            p.set_bind_group(0, bg, &[]);
            for _ in 0..n {
                p.dispatch_workgroups(wg.0, wg.1, 1);
            }
        }
        self.q.submit([e.finish()]);
        self.dev.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        t0.elapsed().as_secs_f64()
    }

    pub fn read_i32(&self, b: &wgpu::Buffer) -> Vec<i32> {
        let rb = self.dev.create_buffer(&wgpu::BufferDescriptor { label: None, size: b.size(), usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let mut e = self.dev.create_command_encoder(&Default::default());
        e.copy_buffer_to_buffer(b, 0, &rb, 0, b.size());
        self.q.submit([e.finish()]);
        rb.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        self.dev.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let d = rb.slice(..).get_mapped_range().unwrap();
        d.chunks_exact(4).map(|c| i32::from_le_bytes(c.try_into().unwrap())).collect()
    }
}

/// Workgroups for `n` groups of work: x capped at the 65535 dispatch limit, the rest in y.
pub(crate) fn grid(n: u32) -> (u32, u32) {
    let nx = n.clamp(1, 65535);
    (nx, n.div_ceil(nx))
}

/// Workgroup (SRAM) bytes of the kernel for `g` games: s_pos, s_apos, s_meta, s_ev (32 u32 each per game),
/// s_done (1 u32 per game), s_stop.
pub fn smem_bytes(g: u32) -> u32 {
    4 * 32 * 4 * g + 4 * g + 4
}

struct Scen {
    name: String,
    th: Theta,
    tabs: Vec<u8>,
    init: [Unit; N],
    refs: Vec<lite::Outcome>,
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
    // the shader's packed fields: owner 1 bit, type 3 bits, speed 13 bits, pixel coordinates 16 bits signed
    for u in init.iter().filter(|u| u.alive != 0) {
        ensure!(u.owner == 0 || u.owner == 1, "owner {} does not fit the 1-bit meta field", u.owner);
        ensure!((0..8).contains(&u.ty), "type {} does not fit the 3-bit meta field", u.ty);
        ensure!((u.x >> 8).abs() < 30000 && (u.y >> 8).abs() < 30000, "position does not fit 16-bit pixels");
    }
    for r in lt.rows.iter() {
        ensure!(r.top < 8192, "top speed {} does not fit the 13-bit meta field", r.top);
    }
    let mut tabs = bytes(std::slice::from_ref(&lt)).to_vec();
    let dir_flat: Vec<i32> = DIRECTION_TABLE.iter().flatten().copied().collect();
    tabs.extend_from_slice(bytes(&dir_flat));
    tabs.extend_from_slice(bytes(&TAN_TABLE));
    let seeds: Vec<u32> = (0..VERIFY as u32).map(|i| SEED_BASE + i).collect();
    let refs = lite::par(&seeds, |s| lite::run_lite(&lt, &th, &inits, &types, s));
    Ok(Scen { name: name.to_string(), th, tabs, init, refs })
}

struct Res {
    ok: usize,
    nv: usize,
    gfs: f64,
}

fn run_one(gpu: &Gpu, pipe: &wgpu::ComputePipeline, sc: &Scen, batch: u32, gpw: u32, k: u32, reps: u32, label: &str) -> Result<Res> {
    let th = &sc.th;
    let max_frames = micro::MAX_FRAMES;
    let (nx, ny) = grid(batch.div_ceil(gpw));
    let kmode = k > 0;
    // full-episode mode: one reset iteration + max_frames frames
    let iters = if kmode { k } else { max_frames as u32 + 1 };
    let mut params: [i32; 28] = [0; 28];
    params[..8].copy_from_slice(&[batch as i32, max_frames, SEED_BASE as i32, iters as i32, kmode as i32, nx as i32, 0, 0]);
    params[8..27].copy_from_slice(&[th.sep_k, th.air_k, th.dmg_off, th.fly_off, th.fly_turn8, th.miss, th.retaliate, th.walk_pct, th.block, th.block_slack, th.bounce_first, th.bounce_off, th.hit_margin, th.aoe, th.aoe_r, th.halt_range, th.auto_latest, th.hyst, th.box_find]);
    let b_tab = gpu.storage(&sc.tabs);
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

    // verification pass: K mode runs enough dispatches for every game to finish episode 0
    let vd = if kmode { (max_frames as u32 + 1).div_ceil(k) } else { 1 };
    gpu.run(pipe, &bg, (nx, ny), vd);
    let out = gpu.read_i32(&b_out);
    let nv = (batch as usize).min(VERIFY);
    let mut ok = 0;
    let mut shown = 0;
    for gi in 0..nv {
        let r = &sc.refs[gi];
        let o = &out[gi * OUT_WORDS..gi * OUT_WORDS + 4];
        if [r.frames, r.surv[0], r.surv[1], r.hp] == [o[0], o[1], o[2], o[3]] {
            ok += 1;
        } else if shown < 5 {
            shown += 1;
            println!("  MISMATCH game {gi} (seed {}): cpu frames {} surv {:?} hp {} | gpu frames {} surv [{}, {}] hp {}", SEED_BASE + gi as u32, r.frames, r.surv, r.hp, o[0], o[1], o[2], o[3]);
        }
    }

    // timing
    let sim = |v: &[i32]| v.chunks_exact(OUT_WORDS).map(|c| c[5] as f64).sum::<f64>();
    let (frames, dt) = if kmode {
        let reps = if reps == 0 { (4 * max_frames as u32).div_ceil(k) } else { reps };
        let s0 = sim(&out);
        let dt = gpu.run(pipe, &bg, (nx, ny), reps);
        (sim(&gpu.read_i32(&b_out)) - s0, dt)
    } else {
        let reps = if reps == 0 { 5 } else { reps };
        let per = out.chunks_exact(OUT_WORDS).map(|c| c[0] as f64).sum::<f64>();
        (per * reps as f64, gpu.run(pipe, &bg, (nx, ny), reps))
    };
    let gfs = frames / dt;
    let mean_ep = out.chunks_exact(OUT_WORDS).take(nv).map(|c| c[0] as f64).sum::<f64>() / nv as f64;
    println!(
        "{:<11} batch {:>6} gpw {} k {:>3}: verify {:>3}/{:<3} bit-exact | {:.3e} game-frames/s ({:>6.0}x OpenBW 134k) in {:.3} s | mean episode {:.0} fr | smem {} B/wg = {:.0} B/game  [{label}]",
        sc.name, batch, gpw, k, ok, nv, gfs, gfs / OPENBW_GFS, dt, mean_ep, smem_bytes(gpw), smem_bytes(gpw) as f64 / gpw as f64
    );
    Ok(Res { ok, nv, gfs })
}

#[allow(clippy::too_many_arguments)]
pub fn run(dir: &std::path::PathBuf, map: &std::path::PathBuf, scenarios: &str, batch: u32, reps: u32, gpw: u32, k: u32, sweep: bool, theta: &str, label: &str) -> Result<bool> {
    ensure!(matches!(gpw, 1 | 2 | 4), "--gpw must be 1, 2 or 4");
    let gpu = gpu()?;
    println!("adapter: {}  [{label}]  (old rust-gpu kernel: {} B/game workgroup memory)", gpu.name, 2 * N * std::mem::size_of::<Unit>() + N * 2 * std::mem::size_of::<bw_lite::Ev>());
    let scs: Vec<Scen> = scenarios.split(',').filter(|s| !s.is_empty()).map(|s| scenario(dir, map, s, theta)).collect::<Result<_>>()?;
    let gs: Vec<u32> = if sweep { vec![1, 2, 4] } else { vec![gpw] };
    let pipes: Vec<(u32, wgpu::ComputePipeline)> = gs.iter().map(|&g| (g, gpu.pipeline(&SRC.replace("{{G}}", &g.to_string()).replace("{{WG}}", &(32 * g).to_string()), "lite_l1"))).collect();
    let batches: Vec<u32> = if sweep { vec![1024, 4096, 16384, 32768] } else { vec![batch] };
    let mut all_ok = true;
    let mut best: Option<(f64, String)> = None;
    for sc in &scs {
        for &b in &batches {
            for (g, pipe) in &pipes {
                let r = run_one(&gpu, pipe, sc, b, *g, k, reps, label)?;
                all_ok &= r.ok == r.nv;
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
