//! `bwctl gpu-probe`: native WGSL microbenchmarks that expose the GPU memory hierarchy we tune BW-lite against.
//! (a) pointer chase over a random cyclic permutation of 128 B lines, working sets 4 KB .. 64 MB: one chain gives the
//!     dependent-load latency (L1 / L2 / SLC / DRAM cliffs), 40,960 independent chains give the loaded throughput.
//! (b) workgroup-memory occupancy: 32-thread workgroups that each allocate S bytes of workgroup memory and run a
//!     barrier-heavy dependent-load loop on it (the BW-lite frame pattern). When S exceeds the per-core budget for the
//!     number of resident workgroups needed to hide latency, throughput falls: the knee is the SRAM budget per game.
use crate::lite_wgsl::{bytes, gpu, grid, Gpu};
use anyhow::Result;

const CHASE: &str = r#"
struct P { steps: u32, nchains: u32, nlines: u32, spread: u32 }
@group(0) @binding(0) var<storage, read> chain: array<u32>;
@group(0) @binding(1) var<storage, read_write> sink: array<u32>;
@group(0) @binding(2) var<uniform> p: P;
@compute @workgroup_size(64)
fn chase(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.nchains) { return; }
    var i = ((gid.x * p.spread) % p.nlines) * 32u;
    for (var s = 0u; s < p.steps; s++) { i = chain[i]; }
    sink[gid.x] = i;
}
"#;

const SMEM: &str = r#"
const W: u32 = {{W}}u;
struct P { rounds: u32, a: u32, b: u32, c: u32 }
var<workgroup> sm: array<u32, W>;
@group(0) @binding(0) var<storage, read_write> sink: array<u32>;
@group(0) @binding(1) var<uniform> p: P;
@compute @workgroup_size(32)
fn smem(@builtin(local_invocation_index) li: u32, @builtin(workgroup_id) wid: vec3<u32>) {
    for (var i = li; i < W; i += 32u) { sm[i] = (i * 97u + 31u) & (W - 1u); }
    workgroupBarrier();
    var v = li;
    for (var r = 0u; r < p.rounds; r++) {
        for (var s = 0u; s < 8u; s++) { v = sm[(v + s) & (W - 1u)]; }
        workgroupBarrier();
        sm[(li * 33u + r) & (W - 1u)] = v ^ r;
        workgroupBarrier();
    }
    sink[wid.x * 32u + li] = v;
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

fn best_of(n: usize, mut f: impl FnMut() -> f64) -> f64 {
    (0..n).map(|_| f()).fold(f64::INFINITY, f64::min)
}

fn chase_probe(g: &Gpu) {
    let pipe = g.pipeline(CHASE, "chase");
    let st = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC;
    println!("(a) pointer chase, random 128 B lines");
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
            best_of(3, || g.run(&pipe, &bg, grid(nchains.div_ceil(64)), 1))
        };
        // latency: one chain; subtract the empty-dispatch overhead
        let steps = 1u32 << 17;
        let t0 = time(0, 1);
        let lat = (time(steps, 1) - t0).max(0.0) / steps as f64 * 1e9;
        // throughput: many independent chains
        let wsteps = 2048u32;
        let tw = (time(wsteps, wide) - t0).max(1e-9);
        let gl = wide as f64 * wsteps as f64 / tw / 1e9;
        let set = if kb >= 1024 { format!("{} MB", kb / 1024) } else { format!("{kb} KB") };
        println!("  {:>8} | {:>12.1} | {:>14.2} {:>12.1}", set, lat, gl, gl * 128.0);
    }
}

fn smem_probe(g: &Gpu) {
    println!("(b) workgroup memory occupancy: 32-thread workgroups, 64 rounds of 8 dependent loads + 2 barriers");
    println!("  {:>8} | {:>12} | {:>10} | {:>8}", "smem/wg", "ns / wg", "Mwg/s", "rel 512B");
    let nwg = 65_536u32;
    let st = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC;
    let sink = g.upload(&vec![0u8; nwg as usize * 32 * 4], st);
    let pb = g.upload(bytes(&[64u32, 0, 0, 0]), wgpu::BufferUsages::UNIFORM);
    let mut base = 0.0;
    for b in [512u32, 1024, 2048, 4096, 8192, 16384] {
        if b > g.limits.max_compute_workgroup_storage_size {
            println!("  {:>6} B | over the adapter limit ({} B)", b, g.limits.max_compute_workgroup_storage_size);
            continue;
        }
        let pipe = g.pipeline(&SMEM.replace("{{W}}", &(b / 4).to_string()), "smem");
        let bg = g.bind(&pipe, &[&sink, &pb]);
        g.run(&pipe, &bg, grid(nwg), 1);
        let t = best_of(3, || g.run(&pipe, &bg, grid(nwg), 1));
        let rate = nwg as f64 / t / 1e6;
        if b == 512 {
            base = rate;
        }
        println!("  {:>6} B | {:>12.2} | {:>10.2} | {:>8.2}", b, t * 1e9 / nwg as f64, rate, rate / base);
    }
}

pub fn run(label: &str) -> Result<()> {
    let g = gpu()?;
    println!(
        "adapter: {}  [{label}]  max workgroup storage {} B, max invocations/wg {}, max storage binding {} MB",
        g.name,
        g.limits.max_compute_workgroup_storage_size,
        g.limits.max_compute_invocations_per_workgroup,
        g.limits.max_storage_buffer_binding_size >> 20
    );
    chase_probe(&g);
    smem_probe(&g);
    Ok(())
}
