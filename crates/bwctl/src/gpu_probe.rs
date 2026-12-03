//! `bwctl gpu-probe`: native WGSL microbenchmarks that expose the GPU memory hierarchy we tune BW-lite against.
//! (a) pointer chase over a random cyclic permutation of 128 B lines, working sets 4 KB .. 64 MB: one chain gives the
//!     dependent-load latency (L1 / L2 / SLC / DRAM cliffs), 40,960 independent chains give the loaded throughput.
//! (b) workgroup-memory occupancy: 32-thread workgroups run one FIXED barrier-heavy dependent-load loop on a 256 B
//!     array (the BW-lite frame pattern); only the declared size of a second, never-touched array changes. Any slowdown
//!     is therefore due to the allocation (fewer resident workgroups per core), not to the addresses.
//! (c) workgroup-memory bank stride: fixed 4 KB allocation and fixed instruction stream, only the address stride between
//!     lanes changes.
use crate::lite_wgsl::{bytes, gpu, grid, Gpu, Timing};
use anyhow::Result;

const CHASE: &str = r#"
struct P { steps: u32, nchains: u32, nlines: u32, spread: u32 }
@group(0) @binding(0) var<storage, read> chain: array<u32>;
@group(0) @binding(1) var<storage, read_write> sink: array<u32>;
@group(0) @binding(2) var<uniform> p: P;
@compute @workgroup_size(64)
fn chase(@builtin(local_invocation_index) li: u32, @builtin(workgroup_id) wid: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let id = (wid.y * nw.x + wid.x) * 64u + li;
    if (id >= p.nchains) { return; }
    var i = ((id * p.spread) % p.nlines) * 32u;
    for (var s = 0u; s < p.steps; s++) { i = chain[i]; }
    sink[id] = i;
}
"#;

/// `guard` is 0 at run time but unknown to the compiler: it keeps `pad` referenced (so it stays allocated) and never
/// executes the access.
const OCCUPANCY: &str = r#"
const ACT: u32 = 64u;
const PAD: u32 = {{PAD}}u;
struct P { rounds: u32, nwg: u32, guard: u32, zero: u32 }
var<workgroup> sm: array<u32, ACT>;
var<workgroup> pad: array<u32, PAD>;
@group(0) @binding(0) var<storage, read_write> sink: array<u32>;
@group(0) @binding(1) var<uniform> p: P;
@compute @workgroup_size(32)
fn smem(@builtin(local_invocation_index) li: u32, @builtin(workgroup_id) wid: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    // every invocation of a surplus workgroup returns, so the barriers below stay uniform within each workgroup
    let wg = wid.y * nw.x + wid.x;
    if (wg >= p.nwg) { return; }
    for (var i = li; i < ACT; i += 32u) { sm[i] = (i * 97u + 31u) & (ACT - 1u); }
    workgroupBarrier();
    var v = li;
    for (var r = 0u; r < p.rounds; r++) {
        for (var s = 0u; s < 8u; s++) { v = sm[(v + s) & (ACT - 1u)]; }
        workgroupBarrier();
        sm[(li * 33u + r) & (ACT - 1u)] = v ^ r;
        workgroupBarrier();
    }
    if (p.guard != 0u) {
        pad[(v + p.guard) % PAD] = v;
        v ^= pad[(li * 7u + p.guard) % PAD];
    }
    sink[wg * 32u + li] = v;
}
"#;

/// The array holds zeros (`p.zero`), so lane `li` loads `li * STRIDE + s`; the loaded value feeds the next address, so
/// the eight loads of a round stay dependent.
const STRIDE: &str = r#"
const WORDS: u32 = 1024u;
const STRIDE: u32 = {{STRIDE}}u;
struct P { rounds: u32, nwg: u32, guard: u32, zero: u32 }
var<workgroup> sm: array<u32, WORDS>;
@group(0) @binding(0) var<storage, read_write> sink: array<u32>;
@group(0) @binding(1) var<uniform> p: P;
@compute @workgroup_size(32)
fn smem(@builtin(local_invocation_index) li: u32, @builtin(workgroup_id) wid: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let wg = wid.y * nw.x + wid.x;
    if (wg >= p.nwg) { return; }
    for (var i = li; i < WORDS; i += 32u) { sm[i] = p.zero; }
    workgroupBarrier();
    var v = 0u;
    for (var r = 0u; r < p.rounds; r++) {
        for (var s = 0u; s < 8u; s++) { v += sm[(li * STRIDE + s + v) & (WORDS - 1u)]; }
        workgroupBarrier();
        sm[(li * STRIDE) & (WORDS - 1u)] = v;
        workgroupBarrier();
    }
    sink[wg * 32u + li] = v + li;
}
"#;

/// Sattolo's algorithm: a single random cycle through all lines; chain[line * 32] = next line * 32.
fn chain(nlines: usize, seed: u64) -> Vec<u32> {
    let mut perm: Vec<u32> = (0..nlines as u32).collect();
    let mut x = seed | 1;
    for i in (1..nlines).rev() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let j = (x % i as u64) as usize;
        perm.swap(i, j);
    }
    let mut c = vec![0u32; nlines * 32];
    for i in 0..nlines {
        c[perm[i] as usize * 32] = perm[(i + 1) % nlines] * 32;
    }
    c
}

/// The pass's GPU time where the adapter provides it, else wall time (the header line says which).
fn secs(t: Timing) -> f64 {
    t.gpu.unwrap_or(t.wall)
}

fn chase_probe(g: &Gpu) {
    let pipe = g.pipeline(CHASE, "chase");
    let st = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC;
    println!("(a) pointer chase, random 128 B lines (best of 3)");
    println!("  {:>8} | {:>12} | {:>14} {:>12}", "set", "latency ns", "Gloads/s", "line GB/s");
    let wide = 40_960u32;
    let sink = g.upload(&vec![0u8; wide as usize * 4], st);
    for kb in [4u64, 16, 32, 64, 256, 1024, 2048, 4096, 8192, 16384, 32768, 65536] {
        let nlines = (kb * 1024 / 128) as usize;
        let c = chain(nlines, 0x9E37_79B9_7F4A_7C15 ^ kb);
        let b = g.upload(bytes(&c), st);
        let time = |steps: u32, nchains: u32| {
            let pb = g.upload(bytes(&[steps, nchains, nlines as u32, 7919]), wgpu::BufferUsages::UNIFORM);
            let bg = g.bind(&pipe, &[&b, &sink, &pb]);
            g.run(&pipe, &bg, grid(nchains.div_ceil(64)), 1); // warm (and page in) once
            (0..3).map(|_| secs(g.run(&pipe, &bg, grid(nchains.div_ceil(64)), 1))).fold(f64::INFINITY, f64::min)
        };
        // latency: one chain; subtract the empty-dispatch overhead
        let steps = 1u32 << 17;
        let lat = (time(steps, 1) - time(0, 1)).max(0.0) / steps as f64 * 1e9;
        // throughput: many independent chains
        let wsteps = 2048u32;
        let tw = (time(wsteps, wide) - time(0, wide)).max(1e-9);
        let gl = wide as f64 * wsteps as f64 / tw / 1e9;
        let set = if kb >= 1024 { format!("{} MB", kb / 1024) } else { format!("{kb} KB") };
        println!("  {:>8} | {:>12.1} | {:>14.2} {:>12.1}", set, lat, gl, gl * 128.0);
    }
}

const NWG: u32 = 65_536;
const ROUNDS: u32 = 64;
const PASSES: usize = 5;

/// Times each variant once per pass, in turn, so that drifting contention hits all of them alike; prints best and
/// median ns per workgroup and the ratio of bests to the first row.
fn sweep(g: &Gpu, title: &str, column: &str, variants: &[(String, String)]) {
    println!("{title}");
    println!("  {column:>10} | {:>10} {:>10} | {:>10}", "best ns/wg", "med ns/wg", "rel first");
    let st = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC;
    let sink = g.upload(&vec![0u8; NWG as usize * 32 * 4], st);
    let pb = g.upload(bytes(&[ROUNDS, NWG, 0, 0]), wgpu::BufferUsages::UNIFORM);
    let built: Vec<_> = variants
        .iter()
        .map(|(_, src)| {
            let pipe = g.pipeline(src, "smem");
            let bg = g.bind(&pipe, &[&sink, &pb]);
            g.run(&pipe, &bg, grid(NWG), 1); // warm
            (pipe, bg)
        })
        .collect();
    let mut times = vec![Vec::new(); built.len()];
    for _ in 0..PASSES {
        for (i, (pipe, bg)) in built.iter().enumerate() {
            times[i].push(secs(g.run(pipe, bg, grid(NWG), 1)) * 1e9 / NWG as f64);
        }
    }
    let mut first = 0.0;
    for (i, ts) in times.iter_mut().enumerate() {
        ts.sort_by(|a, b| a.total_cmp(b));
        if i == 0 {
            first = ts[0];
        }
        println!("  {:>10} | {:>10.2} {:>10.2} | {:>10.2}", variants[i].0, ts[0], ts[PASSES / 2], first / ts[0]);
    }
}

fn occupancy_probe(g: &Gpu) {
    let limit = g.limits.max_compute_workgroup_storage_size;
    let variants: Vec<(String, String)> = [512u32, 1024, 2048, 4096, 8192, 16384, 24576]
        .into_iter()
        .filter(|&b| {
            if b > limit {
                println!("  {b} B is over the adapter limit ({limit} B)");
            }
            b <= limit
        })
        // total declared = 256 B accessed array + pad
        .map(|b| (format!("{b} B"), OCCUPANCY.replace("{{PAD}}", &(b / 4 - 64).to_string())))
        .collect();
    sweep(g, "(b) workgroup memory occupancy: fixed trace on 256 B, only the declared allocation varies (rate relative to 512 B)", "smem/wg", &variants);
}

fn stride_probe(g: &Gpu) {
    let variants: Vec<(String, String)> = [1u32, 2, 4, 8, 16, 32].into_iter().map(|s| (format!("{s} words"), STRIDE.replace("{{STRIDE}}", &s.to_string()))).collect();
    sweep(g, "(c) workgroup memory bank stride: fixed 4 KB allocation, lane li loads word li * stride + s (rate relative to stride 1)", "stride", &variants);
}

pub fn run(label: &str) -> Result<()> {
    let g = gpu()?;
    let timer = if g.features.contains(wgpu::Features::TIMESTAMP_QUERY) { "GPU timestamps" } else { "wall clock (no TIMESTAMP_QUERY)" };
    println!(
        "adapter: {}  [{label}]  timer: {timer}  max workgroup storage {} B, max invocations/wg {}, max storage binding {} MB",
        g.name,
        g.limits.max_compute_workgroup_storage_size,
        g.limits.max_compute_invocations_per_workgroup,
        g.limits.max_storage_buffer_binding_size >> 20
    );
    occupancy_probe(&g);
    stride_probe(&g);
    chase_probe(&g);
    Ok(())
}
