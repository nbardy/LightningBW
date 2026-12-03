//! `bwctl lite-gpu`: run the BW-lite L1 kernel (rust-gpu -> SPIR-V -> SPIRV-Cross -> MSL -> wgpu passthrough,
//! docs/gpu_toolchain.md), verify it bit-exactly against the CPU reference, and time game-frames/s.
use crate::{lite, lite_tables, micro};
use anyhow::{Context, Result};
use bw_lite::{Theta, Unit, N};
use bw_sim::owned::Assets;
use std::time::Instant;

fn bytes<T>(v: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) }
}

pub fn run(dir: &std::path::PathBuf, map: &std::path::PathBuf, scenario: &str, batch: u32, msl: &std::path::PathBuf, reps: u32, theta: &str, label: &str) -> Result<()> {
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let l = micro::load(&assets, &t, scenario)?;
    let types = lite::scenario_types(scenario);
    let lt = lite_tables::build(&assets.data, &assets.units, &types)?;
    let th: Theta = lite::parse_theta(theta);
    let inits = lite::initial(&t, &l);
    let g0 = lite::make_game(&inits, &types, 0);
    let seed_base = 1u32;
    let max_frames = micro::MAX_FRAMES;
    let params: [i32; 22] = [batch as i32, max_frames, seed_base as i32, th.sep_k, th.air_k, th.dmg_off, th.fly_off, th.fly_turn8, th.miss, th.retaliate, th.walk_pct, th.block, th.block_slack, th.bounce_first, th.bounce_off, th.hit_margin, th.aoe, th.aoe_r, th.halt_range, th.auto_latest, th.hyst, th.box_find];

    let inst = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let ad = pollster::block_on(inst.request_adapter(&wgpu::RequestAdapterOptions::default())).context("adapter")?;
    println!("adapter: {}  [{label}]", ad.get_info().name);
    let mut desc = wgpu::DeviceDescriptor::default();
    desc.required_limits = ad.limits();
    desc.required_features |= wgpu::Features::PASSTHROUGH_SHADERS;
    let (dev, q) = pollster::block_on(ad.request_device(&desc))?;
    let bgl = dev.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &(0..5)
            .map(|i| wgpu::BindGroupLayoutEntry {
                binding: i,
                visibility: wgpu::ShaderStages::COMPUTE,
                count: None,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: i != 3 }, has_dynamic_offset: false, min_binding_size: None },
            })
            .collect::<Vec<_>>(),
    });
    let pl = dev.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
    let src = std::fs::read_to_string(msl).with_context(|| format!("read {} (run crates/bw-lite/gpu/build_gpu.sh)", msl.display()))?;
    let sm = unsafe {
        dev.create_shader_module_passthrough(wgpu::ShaderModuleDescriptorPassthrough {
            label: None,
            msl: Some(src.into()),
            entry_points: std::borrow::Cow::Owned(vec![wgpu::PassthroughShaderEntryPoint { name: "lite_l1".into(), workgroup_size: (32, 1, 1) }]),
            ..Default::default()
        })
    };
    let pipe = dev.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: None, layout: Some(&pl), module: &sm, entry_point: Some("lite_l1"), compilation_options: Default::default(), cache: None });
    let st = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST;
    let mk = |data: &[u8]| {
        let b = dev.create_buffer(&wgpu::BufferDescriptor { label: None, size: data.len() as u64, usage: st, mapped_at_creation: false });
        q.write_buffer(&b, 0, data);
        b
    };
    let b_init = mk(bytes(&g0.u));
    let b_tab = mk(bytes(std::slice::from_ref(&lt)));
    let b_par = mk(bytes(&params));
    let out0 = vec![0i32; batch as usize * 4];
    let b_out = mk(bytes(&out0));
    let sizes: [u32; 4] = [b_init.size() as u32, b_tab.size() as u32, b_par.size() as u32, b_out.size() as u32];
    let b_sz = mk(bytes(&sizes));
    let bufs = [&b_init, &b_tab, &b_par, &b_out, &b_sz];
    let entries: Vec<_> = (0..5).map(|i| wgpu::BindGroupEntry { binding: i as u32, resource: bufs[i].as_entire_binding() }).collect();
    let bg = dev.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &bgl, entries: &entries });
    let go = |n: u32| {
        let mut e = dev.create_command_encoder(&Default::default());
        {
            let mut p = e.begin_compute_pass(&Default::default());
            p.set_pipeline(&pipe);
            p.set_bind_group(0, &bg, &[]);
            for _ in 0..n {
                p.dispatch_workgroups(batch, 1, 1);
            }
        }
        q.submit([e.finish()]);
        dev.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    };
    go(1); // warm-up + results for verification
    let rb = dev.create_buffer(&wgpu::BufferDescriptor { label: None, size: b_out.size(), usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    let mut e = dev.create_command_encoder(&Default::default());
    e.copy_buffer_to_buffer(&b_out, 0, &rb, 0, b_out.size());
    q.submit([e.finish()]);
    rb.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    dev.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let out: Vec<i32> = {
        let d = rb.slice(..).get_mapped_range().unwrap();
        d.chunks_exact(4).map(|c| i32::from_le_bytes(c.try_into().unwrap())).collect()
    };
    // bit-exact check against the CPU reference on the first games
    let nv = (batch as usize).min(512);
    let mut bad = 0;
    for gi in 0..nv {
        let o = lite::run_lite(&lt, &th, &inits, &types, seed_base + gi as u32);
        if (o.frames, o.surv[0], o.surv[1]) != (out[gi * 4], out[gi * 4 + 1], out[gi * 4 + 2]) {
            bad += 1;
        }
    }
    println!("verify: {} / {} games identical to the CPU reference (frames, survivors)", nv - bad, nv);
    let sim_frames: f64 = out.chunks_exact(4).map(|c| c[0] as f64).sum();
    let t0 = Instant::now();
    go(reps);
    let dt = t0.elapsed().as_secs_f64();
    let gf = sim_frames * reps as f64 / dt;
    println!(
        "{scenario} batch {batch}: {reps} dispatches in {:.3} s, {:.1} mean frames/game -> {:.3e} game-frames/s ({:.0}x the 134k C++ OpenBW micro baseline)  [{label}]",
        dt, sim_frames / batch as f64, gf, gf / 134_000.0
    );
    let _ = (Unit::default(), N);
    Ok(())
}
