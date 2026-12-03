//! wgpu compute harness: upload the static BW tables once, run a placeholder `step`
//! kernel over N parallel games for K frames, read back a per-game checksum, time it.

use anyhow::{anyhow, bail, Result};
use bw_data::{dat, GameData};
use std::mem::{offset_of, size_of};
use std::time::Instant;
use wgpu::util::DeviceExt;

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter: wgpu::AdapterInfo,
}

impl Gpu {
    pub fn new() -> Result<Gpu> {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("bw"),
            required_limits: adapter.limits(),
            ..Default::default()
        }))?;
        Ok(Gpu { adapter: adapter.get_info(), device, queue })
    }
}

/// Static tables as storage buffers, uploaded once. Row layouts are the `bw_data::dat` rows
/// (all-32-bit, no padding), so WGSL reads them as `array<i32>` with a row stride.
pub struct Tables {
    pub buffers: Vec<(&'static str, wgpu::Buffer)>,
    pub bytes: usize,
}

impl Tables {
    pub fn upload(gpu: &Gpu, d: &GameData) -> Tables {
        let mut t = Tables { buffers: Vec::new(), bytes: 0 };
        let mut put = |name: &'static str, data: &[u8]| {
            let buf = gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(name),
                contents: data,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            });
            t.bytes += data.len();
            t.buffers.push((name, buf));
        };
        put("units", bytemuck::cast_slice(&d.units));
        put("weapons", bytemuck::cast_slice(&d.weapons));
        put("upgrades", bytemuck::cast_slice(&d.upgrades));
        put("techdata", bytemuck::cast_slice(&d.techdata));
        put("flingy", bytemuck::cast_slice(&d.flingy));
        let speeds: Vec<i32> = (0..d.flingy.len()).map(|i| d.flingy_speed(i).unwrap_or(0)).collect();
        put("flingy_speed", bytemuck::cast_slice(&speeds));
        put("sprites", bytemuck::cast_slice(&d.sprites));
        put("images", bytemuck::cast_slice(&d.images));
        put("orders", bytemuck::cast_slice(&d.orders));
        put("iscript_program", bytemuck::cast_slice(&d.iscript.program));
        put("iscript_scripts", bytemuck::cast_slice(&d.iscript.scripts));
        put("iscript_anim_pc", bytemuck::cast_slice(&d.iscript.anim_pc));
        for ts in &d.tilesets {
            put("tileset_cv5", bytemuck::cast_slice(&ts.cv5));
            put("tileset_vf4", bytemuck::cast_slice(&ts.vf4));
            put("tileset_mega_flags", bytemuck::cast_slice(&ts.mega_flags));
        }
        t
    }
    pub fn get(&self, name: &str) -> &wgpu::Buffer {
        &self.buffers.iter().find(|b| b.0 == name).expect("unknown table").1
    }
}

pub struct Harness {
    pub gpu: Gpu,
    pub tables: Tables,
    mobile: wgpu::Buffer,
    n_mobile: u32,
    bgl: wgpu::BindGroupLayout,
    init: wgpu::ComputePipeline,
    step: wgpu::ComputePipeline,
    sum: wgpu::ComputePipeline,
}

#[derive(Debug)]
pub struct RunStats {
    pub games: u32,
    pub units: u32,
    pub frames: u32,
    /// Wall time of the `frames` step dispatches (submit to completion), excluding init and readback.
    pub seconds: f64,
    pub checksums: Vec<u32>,
}

impl RunStats {
    pub fn game_frames_per_sec(&self) -> f64 {
        self.games as f64 * self.frames as f64 / self.seconds
    }
    pub fn unit_steps_per_sec(&self) -> f64 {
        self.game_frames_per_sec() * self.units as f64
    }
    /// Order-dependent fold of all per-game checksums.
    pub fn digest(&self) -> u32 {
        self.checksums.iter().fold(0x811C9DC5u32, |h, &c| (h ^ c).wrapping_mul(16777619))
    }
}

fn wait(device: &wgpu::Device) -> Result<()> {
    device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| anyhow!("poll: {e:?}"))?;
    Ok(())
}

impl Harness {
    pub fn new(data: &GameData) -> Result<Harness> {
        let gpu = Gpu::new()?;
        let tables = Tables::upload(&gpu, data);
        let mobile_ids: Vec<u32> = (0..106u32)
            .filter(|&i| data.flingy_speed(data.units[i as usize].flingy as usize).unwrap_or(0) > 0)
            .collect();
        let n_mobile = mobile_ids.len() as u32;
        let mobile = gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mobile"),
            contents: bytemuck::cast_slice(&mobile_ids),
            usage: wgpu::BufferUsages::STORAGE,
        });

        let src = include_str!("step.wgsl")
            .replace("@UNIT_STRIDE@", &(size_of::<dat::UnitRow>() / 4).to_string())
            .replace("@UNIT_FLINGY@", &(offset_of!(dat::UnitRow, flingy) / 4).to_string())
            .replace("@FLINGY_STRIDE@", &(size_of::<dat::FlingyRow>() / 4).to_string())
            .replace("@FL_MOVEMENT@", &(offset_of!(dat::FlingyRow, movement_type) / 4).to_string())
            .replace("@FL_ACCEL@", &(offset_of!(dat::FlingyRow, acceleration) / 4).to_string());
        let module = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("step.wgsl"),
            source: wgpu::ShaderSource::Wgsl(src.into()),
        });

        let entry = |binding, read_only| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let bgl = gpu.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bgl"),
            entries: &[entry(0, true), entry(1, true), entry(2, true), entry(3, true), entry(4, false), entry(5, false), entry(6, true)],
        });
        let layout = gpu.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pl"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipe = |entry_point: &str| {
            gpu.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry_point),
                layout: Some(&layout),
                module: &module,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let (init, step, sum) = (pipe("init"), pipe("step"), pipe("sum"));
        Ok(Harness { gpu, tables, mobile, n_mobile, bgl, init, step, sum })
    }

    /// Run `frames` steps of `games` independent games with `units` movers each.
    pub fn run(&self, games: u32, units: u32, frames: u32, seed: u32) -> Result<RunStats> {
        let dev = &self.gpu.device;
        let q = &self.gpu.queue;
        let threads = games as u64 * units as u64;
        let state_bytes = threads * 8 * 4;
        let lim = dev.limits();
        if state_bytes > lim.max_storage_buffer_binding_size as u64 || state_bytes > lim.max_buffer_size {
            bail!("state buffer {state_bytes} B exceeds device limit {} B", lim.max_storage_buffer_binding_size);
        }
        let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC;
        let state = dev.create_buffer(&wgpu::BufferDescriptor {
            label: Some("state"),
            size: state_bytes,
            usage,
            mapped_at_creation: false,
        });
        let sums = dev.create_buffer(&wgpu::BufferDescriptor {
            label: Some("checksum"),
            size: games as u64 * 4,
            usage,
            mapped_at_creation: false,
        });
        let read = dev.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: games as u64 * 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let params = dev.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("params"),
            contents: bytemuck::cast_slice(&[games, units, seed, self.n_mobile]),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let bg = dev.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bg"),
            layout: &self.bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.tables.get("units").as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: self.tables.get("flingy").as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: self.mobile.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: state.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: sums.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 6, resource: self.tables.get("flingy_speed").as_entire_binding() },
            ],
        });

        // Workgroups of 64; spill into y past the 65535 per-dimension limit.
        let dims = |n: u64| {
            let groups = n.div_ceil(64).max(1);
            let x = groups.min(65535);
            (x as u32, groups.div_ceil(x) as u32)
        };
        let (ux, uy) = dims(threads);
        let (gx, gy) = dims(games as u64);

        let pass_of = |pipe: &wgpu::ComputePipeline, n: u32, (x, y): (u32, u32)| {
            let mut enc = dev.create_command_encoder(&Default::default());
            {
                let mut p = enc.begin_compute_pass(&Default::default());
                p.set_pipeline(pipe);
                p.set_bind_group(0, &bg, &[]);
                for _ in 0..n {
                    p.dispatch_workgroups(x, y, 1);
                }
            }
            enc.finish()
        };

        q.submit([pass_of(&self.init, 1, (ux, uy))]);
        wait(dev)?;

        let t0 = Instant::now();
        let mut left = frames;
        while left > 0 {
            let n = left.min(256);
            q.submit([pass_of(&self.step, n, (ux, uy))]);
            left -= n;
        }
        wait(dev)?;
        let seconds = t0.elapsed().as_secs_f64();

        let mut enc = dev.create_command_encoder(&Default::default());
        {
            let mut p = enc.begin_compute_pass(&Default::default());
            p.set_pipeline(&self.sum);
            p.set_bind_group(0, &bg, &[]);
            p.dispatch_workgroups(gx, gy, 1);
        }
        enc.copy_buffer_to_buffer(&sums, 0, &read, 0, games as u64 * 4);
        q.submit([enc.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        read.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            tx.send(r).ok();
        });
        wait(dev)?;
        rx.recv()?.map_err(|e| anyhow!("map: {e:?}"))?;
        let view = read.slice(..).get_mapped_range().map_err(|e| anyhow!("mapped range: {e:?}"))?;
        let checksums = bytemuck::cast_slice::<u8, u32>(&view).to_vec();
        drop(view);
        read.unmap();
        Ok(RunStats { games, units, frames, seconds, checksums })
    }
}
