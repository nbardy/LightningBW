use sim::{op, Game, Unit, MAXU, NIL};
use std::time::Instant;

struct Asm { b: Vec<u8>, fix: Vec<(usize, String)>, lab: std::collections::HashMap<String, u16> }
impl Asm {
    fn new() -> Self { Asm { b: vec![], fix: vec![], lab: Default::default() } }
    fn l(&mut self, n: &str) { self.lab.insert(n.into(), self.b.len() as u16); }
    fn o(&mut self, o: u32) -> &mut Self { self.b.push(o as u8); self }
    fn u8(&mut self, v: u32) -> &mut Self { self.b.push(v as u8); self }
    fn i16(&mut self, v: i32) -> &mut Self { self.b.extend_from_slice(&(v as i16).to_le_bytes()); self }
    fn a(&mut self, n: &str) -> &mut Self { self.fix.push((self.b.len(), n.into())); self.b.extend([0, 0]); self }
    fn done(mut self) -> Vec<u32> {
        for (p, n) in std::mem::take(&mut self.fix) { let v = self.lab[&n]; self.b[p..p + 2].copy_from_slice(&v.to_le_bytes()); }
        while self.b.len() % 4 != 0 { self.b.push(0) }
        self.b.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
    }
}

fn program() -> Vec<u32> {
    let mut s = Asm::new();
    // script A at 0: wanderer
    s.l("A"); s.o(op::RNDVEL).u8(63);
    s.l("loop");
    s.o(op::MOVE); s.o(op::BOUNCE).i16(30000);
    s.o(op::ADD).u8(0).i16(12345); s.o(op::MULSH).u8(0).i16(1717).u8(3); // i32 wrapping mul + arithmetic shift
    s.o(op::COPY).u8(1).u8(0); s.o(op::DIV).u8(1).i16(-7); s.o(op::REM).u8(1).i16(13);
    s.o(op::ABS).u8(1); s.o(op::SAR).u8(0).u8(2); s.o(op::HASH).u8(0);
    s.o(op::CALL).a("sub");
    s.o(op::RANDGOTO).u8(2).a("spawn");
    s.o(op::RANDGOTO).u8(1).a("die");
    s.o(op::HPSUB).u8(1); s.o(op::JHP).a("die");
    s.o(op::WAIT).u8(1); s.o(op::GOTO).a("loop");
    s.l("spawn"); s.o(op::SPAWN).a("B"); s.o(op::WAIT).u8(2); s.o(op::GOTO).a("loop");
    s.l("die"); s.o(op::KILL);
    // script B: counted loop, then becomes a wanderer
    s.l("B"); s.o(op::SET).u8(0).i16(5);
    s.l("bl"); s.o(op::DEC).u8(0); s.o(op::MOVE); s.o(op::SET).u8(1).i16(3); s.o(op::CMPLT).u8(1).i16(2).a("bskip");
    s.o(op::NOP); s.l("bskip"); s.o(op::HPSUB).u8(0);
    s.o(op::JNZ).u8(0).a("bl");
    s.o(op::NOP); s.o(op::GOTO).a("A");
    s.l("sub"); s.o(op::SAR).u8(1).u8(1); s.o(op::ADD).u8(1).i16(-3); s.o(op::RET);
    s.done()
}

fn lcg(s: &mut u32) -> u32 { *s = s.wrapping_mul(22695477).wrapping_add(1); (*s >> 16) & 0x7fff }

fn init(n: usize) -> (Vec<Game>, Vec<Unit>) {
    let mut games = vec![Game::default(); n];
    let mut units = vec![Unit::default(); n * MAXU];
    for g in 0..n {
        let tile_same = std::env::var("TILE_SAME").is_ok(); // TILE_SAME=1: 32 games of a tile share scenario, differ only in RNG
        let sg = if std::env::var("SAME_SEED").is_ok() { 0 } else if tile_same { g / 32 } else { g }; // SAME_SEED=1: every game identical -> zero SIMD divergence (experiment)
        let mut r = 0x1234_5678u32 ^ (sg as u32).wrapping_mul(2654435761);
        let u = &mut units[g * MAXU..(g + 1) * MAXU];
        let init_n = 64usize;
        for i in 0..MAXU {
            u[i].next = if i + 1 < MAXU && i + 1 != init_n { (i + 1) as u32 } else { NIL };
            u[i].prev = if i > 0 && i != init_n { (i - 1) as u32 } else { NIL };
            if i < init_n {
                u[i].alive = 1; u[i].hp = 100; u[i].x = (lcg(&mut r) * 1) as i32; u[i].y = lcg(&mut r) as i32;
                u[i].vx = lcg(&mut r) as i32 % 31 - 15; u[i].vy = lcg(&mut r) as i32 % 31 - 15; u[i].pc = 0;
                u[i].va = lcg(&mut r) as i32;
            }
        }
        if tile_same { r ^= ((g & 31) as u32 + 1).wrapping_mul(2654435761); }
        games[g] = Game { rand: r, head: 0, free: init_n as u32, hash: 0x811c9dc5, frame: 0, live: init_n as u32, ..Default::default() };
    }
    (games, units)
}

/// AoSoA-32: unit word w of slot s of game (tile,lane) at ((tile*MAXU+s)*16+w)*32+lane; game word w at (tile*16+w)*32+lane.
fn to_aosoa(g: &[Game], u: &[Unit]) -> (Vec<u32>, Vec<u32>) {
    let n = g.len();
    let mut ga = vec![0u32; n * 16]; let mut ua = vec![0u32; n * MAXU * 16];
    for i in 0..n {
        let gw: [u32; 16] = unsafe { std::mem::transmute_copy(&g[i]) };
        for w in 0..16 { ga[((i / 32) * 16 + w) * 32 + i % 32] = gw[w]; }
        for s in 0..MAXU {
            let uw: [u32; 16] = unsafe { std::mem::transmute_copy(&u[i * MAXU + s]) };
            for w in 0..16 { ua[(((i / 32) * MAXU + s) * 16 + w) * 32 + i % 32] = uw[w]; }
        }
    }
    (ga, ua)
}
fn from_aosoa(n: usize, ga: &[u32], ua: &[u32]) -> (Vec<Game>, Vec<[i32; 16]>) {
    let mut g = Vec::with_capacity(n); let mut u = vec![[0i32; 16]; n * MAXU];
    for i in 0..n {
        let mut gw = [0u32; 16];
        for w in 0..16 { gw[w] = ga[((i / 32) * 16 + w) * 32 + i % 32]; }
        g.push(unsafe { std::mem::transmute::<[u32; 16], Game>(gw) });
        for s in 0..MAXU { for w in 0..16 { u[i * MAXU + s][w] = ua[(((i / 32) * MAXU + s) * 16 + w) * 32 + i % 32] as i32; } }
    }
    (g, u)
}

fn bytes<T: Copy>(v: &[T]) -> &[u8] { unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) } }

fn rd<T: Copy>(dev: &wgpu::Device, q: &wgpu::Queue, src: &wgpu::Buffer) -> Vec<T> {
    let rb = dev.create_buffer(&wgpu::BufferDescriptor { label: None, size: src.size(), usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    let mut e = dev.create_command_encoder(&Default::default());
    e.copy_buffer_to_buffer(src, 0, &rb, 0, src.size()); q.submit([e.finish()]);
    rb.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    dev.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let d = rb.slice(..).get_mapped_range().unwrap();
    (0..src.size() as usize / std::mem::size_of::<T>()).map(|i| unsafe { std::ptr::read_unaligned((d.as_ptr() as *const T).add(i)) }).collect()
}

/// usage: host <shader.spv|shader.metal> <entry> [n_games=4096] [frames=1000] [frames_per_dispatch=frames] [sync=end|each] [cpu=1]
/// `.metal` goes through wgpu MSL passthrough (SPIRV-Cross output); `.spv` goes through wgpu's naga SPIR-V frontend.
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let path = &a[1]; let entry = a[2].as_str();
    let n: usize = a.get(3).map_or(4096, |s| s.parse().unwrap());
    let total_frames: u32 = a.get(4).map_or(1000, |s| s.parse().unwrap());
    let per_dispatch: u32 = a.get(5).map_or(total_frames, |s| s.parse().unwrap());
    let buf = entry == "sim_bufstate"; let loc = entry == "sim_local"; // CPU reference = the same kernel variant (dead units' stale `pc` differs between variants)
    let sync_each = a.get(6).map_or(false, |s| s == "each");
    let do_cpu = a.get(7).map_or(true, |s| s != "0");
    let code = program();
    let (g0, u0) = init(n);

    let (mut cg, mut cu) = (g0.clone(), u0.clone());
    if do_cpu {
        let t = Instant::now();
        let nt: usize = std::env::var("CPU_THREADS").ok().map_or(4, |v| v.parse().unwrap()).min(n);
        std::thread::scope(|sc| {
            let per = (n + nt - 1) / nt;
            for (gs, us) in cg.chunks_mut(per).zip(cu.chunks_mut(per * MAXU)) {
                let code = &code;
                sc.spawn(move || { for gid in 0..gs.len() { if buf { sim::bufstate::run_game(gs, us, code, gid, total_frames) } else if loc { sim::local::run_game(gs, us, code, gid, total_frames) } else { sim::run_game(gs, us, code, gid, total_frames) } } });
            }
        });
        let d = t.elapsed();
        println!("CPU {nt} threads: {:.1} ms total, {:.3} ms/frame; mean live={:.1}", d.as_secs_f64() * 1e3, d.as_secs_f64() * 1e3 / total_frames as f64, cg.iter().map(|g| g.live as f64).sum::<f64>() / n as f64);
    }

    if std::env::var("CPU_ONLY").is_ok() { println!("PASS bit-exact (cpu only)"); return; }
    let aos = entry == "sim_aosoa";
    assert!(!aos || n % 32 == 0);
    let inst = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let ad = pollster::block_on(inst.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
    println!("adapter: {}", ad.get_info().name);
    let is_msl = path.ends_with(".metal");
    let mut desc = wgpu::DeviceDescriptor::default();
    desc.required_limits = ad.limits(); // default 128 MiB binding limit is too small for >5k games
    if is_msl { desc.required_features |= wgpu::Features::PASSTHROUGH_SHADERS; }
    let (dev, q) = pollster::block_on(ad.request_device(&desc)).unwrap();

    // Explicit layout: passthrough modules carry no reflection, so `layout: None` cannot work.
    // Bindings 0..3 are the kernel's buffers; binding 4 (MSL path only) feeds SPIRV-Cross's OpArrayLength sizes.
    let nb = if is_msl { 5 } else { 4 };
    let bgl = dev.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &(0..nb).map(|i| wgpu::BindGroupLayoutEntry {
        binding: i, visibility: wgpu::ShaderStages::COMPUTE, count: None,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: i >= 2 }, has_dynamic_offset: false, min_binding_size: None } }).collect::<Vec<_>>() });
    let pl = dev.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
    let t = Instant::now();
    let sm = if is_msl {
        let src = std::fs::read_to_string(path).unwrap();
        unsafe { dev.create_shader_module_passthrough(wgpu::ShaderModuleDescriptorPassthrough {
            label: None, msl: Some(src.into()),
            entry_points: std::borrow::Cow::Owned(vec![wgpu::PassthroughShaderEntryPoint { name: entry.to_string().into(), workgroup_size: (64, 1, 1) }]),
            ..Default::default() }) }
    } else {
        let spv = std::fs::read(path).unwrap();
        let words: Vec<u32> = spv.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        dev.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::SpirV(std::borrow::Cow::Owned(words)) })
    };
    let pipe = dev.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: None, layout: Some(&pl), module: &sm, entry_point: Some(entry), compilation_options: Default::default(), cache: None });
    println!("pipeline creation {:.0} ms ({})", t.elapsed().as_secs_f64() * 1e3, if is_msl { "MSL passthrough" } else { "naga" });
    let mk = |data: &[u8], usage: wgpu::BufferUsages| {
        let b = dev.create_buffer(&wgpu::BufferDescriptor { label: None, size: data.len() as u64, usage, mapped_at_creation: false });
        q.write_buffer(&b, 0, data); b
    };
    let st = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST;
    let (ga, ua) = if aos { to_aosoa(&g0, &u0) } else { (vec![], vec![]) };
    let bg_ = if aos { mk(bytes(&ga), st) } else { mk(bytes(&g0), st) }; let bu = if aos { mk(bytes(&ua), st) } else { mk(bytes(&u0), st) }; let bc = mk(bytes(&code), st);
    let bp = mk(bytes(&[n as u32, per_dispatch, 0, 0]), st);
    // byte sizes of buffers 0..3, indexed like SPIRV-Cross's spvBufferSizeConstants
    let bs = mk(bytes(&[bg_.size() as u32, bu.size() as u32, bc.size() as u32, bp.size() as u32]), st);
    let bufs = [&bg_, &bu, &bc, &bp, &bs];
    let entries: Vec<_> = (0..nb as usize).map(|i| wgpu::BindGroupEntry { binding: i as u32, resource: bufs[i].as_entire_binding() }).collect();
    let bgrp = dev.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &bgl, entries: &entries });

    let dispatches = total_frames / per_dispatch;
    let groups = (n as u32 + 63) / 64;
    let t = Instant::now();
    if sync_each {
        for _ in 0..dispatches {
            let mut e = dev.create_command_encoder(&Default::default());
            { let mut p = e.begin_compute_pass(&Default::default()); p.set_pipeline(&pipe); p.set_bind_group(0, &bgrp, &[]); p.dispatch_workgroups(groups, 1, 1); }
            q.submit([e.finish()]);
            dev.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
    } else {
        let mut e = dev.create_command_encoder(&Default::default());
        { let mut p = e.begin_compute_pass(&Default::default()); p.set_pipeline(&pipe); p.set_bind_group(0, &bgrp, &[]); for _ in 0..dispatches { p.dispatch_workgroups(groups, 1, 1); } }
        q.submit([e.finish()]);
        dev.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    }
    let gt = t.elapsed().as_secs_f64();

    let (gg, gu): (Vec<Game>, Vec<[i32; 16]>) = if aos {
        from_aosoa(n, &rd::<u32>(&dev, &q, &bg_), &rd::<u32>(&dev, &q, &bu))
    } else { (rd(&dev, &q, &bg_), rd(&dev, &q, &bu)) };
    let bad = (0..n).filter(|&i| gg[i].hash != cg[i].hash || gg[i].rand != cg[i].rand || gg[i].live != cg[i].live || gg[i].frame != cg[i].frame || gg[i].n_fold != cg[i].n_fold).count();
    let ubad = (0..n * MAXU).filter(|&i| { let c: [i32; 16] = unsafe { std::mem::transmute_copy(&cu[i]) }; c[..13] != gu[i][..13] }).count();
    println!("GPU {} dispatches x {} frames (sync {}): {:.1} ms total, {:.3} ms/frame; bad games {bad}/{n}, bad units {ubad}; hash[0] cpu={:08x} gpu={:08x}",
        dispatches, per_dispatch, if sync_each { "each" } else { "end" }, gt * 1e3, gt * 1e3 / total_frames as f64, cg[0].hash, gg[0].hash);
    println!("{}", if !do_cpu { "NO-CPU-REF" } else if bad == 0 && ubad == 0 { "PASS bit-exact" } else { "FAIL" });
}
