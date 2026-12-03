use anyhow::Result;
use bw_data::{chk::Map, tileset::TILESET_NAMES, GameData};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

mod abi_bench;
mod bench_exact;
#[cfg(test)]
mod cache_tests;
mod econ;
mod gpu_probe;
mod l2;
mod lightning;
mod lite;
mod lite_gpu;
mod lite_tables;
mod lite_wgsl;
mod micro;
mod parity_protoss;
mod replay;

#[derive(Parser)]
struct Cli {
    /// Directory holding StarDat.mpq, BrooDat.mpq, Patch_rt.mpq.
    #[arg(long, default_value = "data/bw", global = true)]
    data_dir: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print unit/weapon/flingy stats (default: Marine, Zergling, Dragoon) and table sizes.
    DumpData {
        /// unit ids to print
        #[arg(long = "unit")]
        units: Vec<usize>,
    },
    /// Parse every .scx/.scm in a directory and summarize.
    Maps {
        #[arg(default_value = "data/maps")]
        dir: PathBuf,
    },
    /// Run a micro scenario through bw-sim on the CPU (bit-exactness oracle comparison).
    Micro {
        #[arg(long, default_value = "wraith_muta")]
        scenario: String,
        #[arg(long, default_value_t = 1)]
        seed: u32,
        /// write the oracle-format trace here
        #[arg(long)]
        trace: Option<PathBuf>,
        /// run seeds 1..=64 and compare against a golden *_seeds.txt
        #[arg(long)]
        check_seeds: Option<PathBuf>,
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
    },
    /// Full-game parity: replay a command stream recorded by `openbw_bench --mode record` and compare the golden hash every frame.
    ReplayCmds {
        /// path prefix of the recording (`<prefix>.cmds`, `<prefix>.bin`)
        #[arg(long)]
        prefix: PathBuf,
        #[arg(long, default_value = "tt")]
        races: String,
        #[arg(long, default_value_t = 1)]
        seed: u32,
        #[arg(long, default_value = replay::MAP)]
        map: PathBuf,
        /// C++ bench binary, re-run with a text dump on divergence
        #[arg(long, default_value = "bench/build/openbw_bench")]
        bench: PathBuf,
        /// no per-frame hashing: just time the replay
        #[arg(long)]
        time_only: bool,
    },
    /// Run active scripted PvP, PvT and PvZ and compare each frame with C++ OpenBW.
    ParityProtoss {
        #[arg(long, default_value_t = 6)]
        seeds: u32,
        #[arg(long, default_value_t = 21600)]
        frames: u32,
        #[arg(long, default_value = replay::MAP)]
        map: PathBuf,
        #[arg(long, default_value = "bench/build/openbw_bench")]
        bench: PathBuf,
    },
    /// Exact-engine throughput timed like bench.cpp `--mode scale` / `--mode micro` (A/B against openbw_bench).
    BenchExact {
        /// `tt`/`tz`/... (recorded full games from --parity-dir) or `wraith_muta`/`mvz`
        #[arg(long, default_value = "tt")]
        scenario: String,
        #[arg(long, default_value_t = 1)]
        threads: usize,
        /// full games: per thread (bench.cpp scale); micro: total (bench.cpp micro)
        #[arg(long, default_value_t = 1)]
        games: u32,
        #[arg(long, default_value_t = 1)]
        seed: u32,
        #[arg(long, default_value = "data/parity")]
        parity_dir: PathBuf,
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
    },
    /// First differing frame/unit/field between two oracle-format traces.
    TraceDiff { a: PathBuf, b: PathBuf },
    /// BW-lite static tables (iscript-derived timing) and their validation against bw-sim.
    LiteTables {
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
    },
    /// BW-lite L1 fidelity: lite vs exact over seeds 1..=N (design section 6).
    LiteFidelity {
        #[arg(long, default_value = "wraith_muta")]
        scenario: String,
        #[arg(long, default_value_t = 1088)]
        seeds: u32,
        /// first seed (1 = the golden seeds first)
        #[arg(long, default_value_t = 1)]
        seed_from: u32,
        /// calibration overrides, e.g. sep_k=128,dmg_off=1
        #[arg(long, default_value = "")]
        theta: String,
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
    },
    /// Fit BW-lite theta by coordinate descent on seeds from..from+n (both L1 scenarios).
    LiteFit {
        #[arg(long, default_value_t = 1)]
        from: u32,
        #[arg(long, default_value_t = 512)]
        n: u32,
        #[arg(long, default_value = "")]
        start: String,
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
    },
    /// Exact-engine mining curves (L2 reference).
    LiteEcon {
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
    },
    /// BW-lite L2 closed loop: the bench.cpp Terran macro policy on exact vs lite, curves over seeds.
    LiteL2 {
        #[arg(long, default_value_t = 32)]
        seeds: u32,
        /// frames from a build order to construction starting
        #[arg(long, default_value_t = 100)]
        walk: i32,
        /// probe whether queued units hold supply
        #[arg(long)]
        probe: bool,
        /// audit supply blocks and builder use of the exact policy at 5-9 minutes
        #[arg(long)]
        audit: bool,
        /// measure order/placement/completion latencies on exact instead
        #[arg(long)]
        latency: bool,
        /// instead of the full curves: inject exact state at 3k/6k/9k frames and run 480 frames in both
        #[arg(long)]
        inject: bool,
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
    },
    /// State injection: exact state -> lite for N frames -> diff (per-mechanic error).
    LiteInject {
        #[arg(long, default_value = "wraith_muta")]
        scenario: String,
        #[arg(long, default_value_t = 32)]
        seeds: u32,
        #[arg(long, default_value_t = 24)]
        every: usize,
        #[arg(long, default_value = "")]
        theta: String,
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
    },
    /// Rank of the exact engine's chosen target among enemies by distance (target-rule check).
    LiteTargets {
        #[arg(long, default_value = "wraith_muta")]
        scenario: String,
        #[arg(long, default_value_t = 16)]
        seeds: u32,
        #[arg(long, default_value = "")]
        theta: String,
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
    },
    /// Free-run position drift and stacking, exact vs lite.
    LiteDrift {
        #[arg(long, default_value = "wraith_muta")]
        scenario: String,
        #[arg(long, default_value_t = 32)]
        seeds: u32,
        #[arg(long, default_value = "")]
        theta: String,
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
    },
    /// Auto-target state at post-kill reacquisition, read from exact's unit fields vs lite.
    LiteAuto {
        #[arg(long, default_value = "wraith_muta")]
        scenario: String,
        #[arg(long, default_value_t = 32)]
        seeds: u32,
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
    },
    /// Check lite's box-gap distance against bw-sim units_distance.
    LiteGeom {
        #[arg(long, default_value = "wraith_muta")]
        scenario: String,
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
    },
    /// Muta glaive damage-chain audit, exact (feature dmglog) vs lite.
    LiteDmg {
        #[arg(long, default_value_t = 32)]
        seeds: u32,
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
    },
    /// Alive counts over time, exact vs lite (calibration aid).
    LiteCurve {
        #[arg(long, default_value = "mvz")]
        scenario: String,
        #[arg(long, default_value_t = 32)]
        seeds: u32,
        #[arg(long, default_value_t = 10)]
        every: usize,
        #[arg(long, default_value = "")]
        theta: String,
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
    },
    /// BW-lite L1 on the GPU: verify against the CPU reference and time game-frames/s.
    LiteGpu {
        #[arg(long, default_value = "wraith_muta")]
        scenario: String,
        #[arg(long, default_value_t = 4096)]
        batch: u32,
        #[arg(long, default_value_t = 20)]
        reps: u32,
        #[arg(long, default_value = "")]
        theta: String,
        #[arg(long, default_value = "crates/bw-lite/gpu/out/lite_l1.metal")]
        msl: PathBuf,
        /// free text recorded next to the number, e.g. "contended: other job holds 50% GPU"
        #[arg(long, default_value = "unlabeled")]
        label: String,
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
    },
    /// Check the canonical simulation and policy ABI, then time the native GPU encoder.
    AbiBench {
        #[arg(long, value_delimiter = ',', default_value = "1024,4096")]
        batch: Vec<u32>,
        #[arg(long, default_value_t = 20)]
        reps: u32,
        #[arg(long, default_value = "unlabeled")]
        label: String,
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
        #[arg(long, default_value = "data/parity")]
        parity: PathBuf,
        /// Run the exact projection, fog and action acceptance checks without opening a GPU.
        #[arg(long)]
        cpu_only: bool,
        /// Also verify and time the 4 KiB density scratch variant.
        #[arg(long)]
        density_sweep: bool,
    },
    /// BW-lite L1 as a native WGSL kernel: bit-exact check against the CPU reference, then game-frames/s.
    LiteWgsl {
        /// comma-separated: wraith_muta, mvz
        #[arg(long, default_value = "wraith_muta,mvz")]
        scenario: String,
        #[arg(long, default_value_t = 4096)]
        batch: u32,
        /// timed dispatches (0 = 5 full episodes, or 4 * 2000 / k K-frame steps)
        #[arg(long, default_value_t = 0)]
        reps: u32,
        /// games per workgroup (workgroup size 32 * gpw): 1, 2 or 4
        #[arg(long, default_value_t = 1)]
        gpw: u32,
        /// 0 = whole episodes per dispatch; K > 0 = K frames per dispatch, state persisted, finished games reset
        #[arg(long, default_value_t = 0)]
        k: u32,
        /// sweep batch 1024, 4096, 16384, 32768 x gpw 1, 2, 4
        #[arg(long)]
        sweep: bool,
        #[arg(long, default_value = "")]
        theta: String,
        /// free text recorded next to the number, e.g. "contended: other job holds 50% GPU"
        #[arg(long, default_value = "unlabeled")]
        label: String,
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
    },
    /// BW-Lightning GPU engines (macro: whole TvT games; micro: 12 v 12): CPU/GPU parity, equivalent game-frames/s and
    /// fidelity against the exact engine.
    LightningGpu {
        /// macro, micro or all
        #[arg(long, default_value = "all")]
        mode: String,
        /// games in flight (0 = 65536 macro, 32768 micro)
        #[arg(long, default_value_t = 0)]
        batch: u32,
        /// timed dispatches (0 = 3 full-game dispatches, or one episode's worth of K-tick steps)
        #[arg(long, default_value_t = 0)]
        reps: u32,
        /// 0 = whole games per dispatch; K > 0 = K ticks per dispatch, state persisted, finished games reset
        #[arg(long, default_value_t = 0)]
        k: u32,
        /// micro calibration overrides: walk, slack, rt, stagger, range
        #[arg(long, default_value = "")]
        theta: String,
        /// fidelity against the exact engine only, no GPU
        #[arg(long)]
        cpu_only: bool,
        /// skip the exact-engine comparisons
        #[arg(long)]
        no_fidelity: bool,
        /// free text recorded next to the number, e.g. "contended: other job holds 50% GPU"
        #[arg(long, default_value = "unlabeled")]
        label: String,
        #[arg(long, default_value = micro::MAP)]
        map: PathBuf,
    },
    /// GPU memory-hierarchy probe (native WGSL): pointer-chase latency/throughput 4 KB..64 MB, workgroup-memory occupancy.
    GpuProbe {
        #[arg(long, default_value = "unlabeled")]
        label: String,
    },
    /// Run the placeholder step kernel on the GPU and report throughput.
    Bench {
        #[arg(long, default_value_t = 1024)]
        games: u32,
        #[arg(long, default_value_t = 256)]
        units: u32,
        #[arg(long, default_value_t = 1000)]
        frames: u32,
        #[arg(long, default_value_t = 1)]
        seed: u32,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::DumpData { units } => dump_data(&cli.data_dir, units),
        Cmd::Maps { dir } => maps(&dir),
        Cmd::Micro { scenario, seed, trace, check_seeds, map } => micro_cmd(&cli.data_dir, &map, &scenario, seed, trace, check_seeds),
        Cmd::ReplayCmds { prefix, races, seed, map, bench, time_only } => {
            if !replay::replay_cmd(&cli.data_dir, &map, &prefix, &races, seed, &bench, time_only)? {
                std::process::exit(1);
            }
            Ok(())
        }
        Cmd::ParityProtoss { seeds, frames, map, bench } => {
            if !parity_protoss::run(&cli.data_dir, &map, &bench, seeds, frames)? {
                std::process::exit(1);
            }
            Ok(())
        }
        Cmd::LiteTables { map } => {
            lite::tables_cmd(&cli.data_dir, &map)?;
            Ok(())
        }
        Cmd::LiteFidelity { scenario, seeds, seed_from, theta, map } => {
            if !lite::fidelity(&cli.data_dir, &map, &scenario, seeds, seed_from, &theta)? {
                std::process::exit(1);
            }
            Ok(())
        }
        Cmd::LiteFit { from, n, start, map } => lite::fit(&cli.data_dir, &map, from, n, &start),
        Cmd::LiteEcon { map } => econ::run(&cli.data_dir, &map),
        Cmd::LiteL2 { seeds, walk, probe, audit, latency, inject, map } => if probe { l2::queue_supply_probe(&cli.data_dir, &map) } else if audit { l2::run_audit(&cli.data_dir, &map, seeds) } else if latency { l2::run_latency(&cli.data_dir, &map, seeds) } else if inject { l2::run_inject(&cli.data_dir, &map, seeds, walk) } else { l2::run(&cli.data_dir, &map, seeds, walk) },
        Cmd::LiteInject { scenario, seeds, every, theta, map } => lite::inject(&cli.data_dir, &map, &scenario, seeds, every, &theta),
        Cmd::LiteTargets { scenario, seeds, theta, map } => lite::target_ranks(&cli.data_dir, &map, &scenario, seeds, &theta),
        Cmd::LiteDrift { scenario, seeds, theta, map } => lite::drift(&cli.data_dir, &map, &scenario, seeds, &theta),
        Cmd::LiteAuto { scenario, seeds, map } => lite::auto_events(&cli.data_dir, &map, &scenario, seeds),
        Cmd::LiteGeom { scenario, map } => lite::geom(&cli.data_dir, &map, &scenario),
        Cmd::LiteDmg { seeds, map } => lite::dmg_audit(&cli.data_dir, &map, seeds),
        Cmd::LiteCurve { scenario, seeds, every, theta, map } => lite::curve(&cli.data_dir, &map, &scenario, seeds, every, &theta),
        Cmd::LiteGpu { scenario, batch, reps, theta, msl, label, map } => lite_gpu::run(&cli.data_dir, &map, &scenario, batch, &msl, reps, &theta, &label),
        Cmd::AbiBench { batch, reps, label, map, parity, cpu_only, density_sweep } =>
            abi_bench::run(&cli.data_dir, &map, &parity, &batch, reps, &label, cpu_only, density_sweep),
        Cmd::LiteWgsl { scenario, batch, reps, gpw, k, sweep, theta, label, map } => {
            if !lite_wgsl::run(&cli.data_dir, &map, &scenario, batch, reps, gpw, k, sweep, &theta, &label)? {
                std::process::exit(1);
            }
            Ok(())
        }
        Cmd::BenchExact { scenario, threads, games, seed, parity_dir, map } => {
            if !bench_exact::run(&cli.data_dir, &map, &parity_dir, &scenario, threads, games, seed)? {
                std::process::exit(1);
            }
            Ok(())
        }
        Cmd::LightningGpu { mode, batch, reps, k, theta, cpu_only, no_fidelity, label, map } => {
            let o = lightning::Opts { batch, reps, k, theta, cpu_only, fidelity: !no_fidelity, label };
            if !lightning::run(&cli.data_dir, &map, &mode, &o)? {
                std::process::exit(1);
            }
            Ok(())
        }
        Cmd::GpuProbe { label } => gpu_probe::run(&label),
        Cmd::TraceDiff { a, b } => {
            if !micro::trace_diff(&a, &b)? {
                std::process::exit(1);
            }
            Ok(())
        }
        Cmd::Bench { games, units, frames, seed } => bench(&cli.data_dir, games, units, frames, seed),
    }
}

fn name(id: usize) -> &'static str {
    match id {
        0 => "Terran Marine",
        37 => "Zerg Zergling",
        66 => "Protoss Dragoon",
        _ => "unit",
    }
}

fn dump_data(dir: &PathBuf, mut ids: Vec<usize>) -> Result<()> {
    let d = GameData::load(dir)?;
    println!(
        "tables: units {} weapons {} upgrades {} tech {} flingy {} sprites {} images {} orders {}",
        d.units.len(), d.weapons.len(), d.upgrades.len(), d.techdata.len(), d.flingy.len(),
        d.sprites.len(), d.images.len(), d.orders.len()
    );
    println!(
        "iscript: {} program words, {} script slots ({} with animations), {} anim entries",
        d.iscript.program.len(),
        d.iscript.scripts.len(),
        d.iscript.scripts.iter().filter(|s| s[1] > 0).count(),
        d.iscript.anim_pc.len()
    );
    for (n, t) in TILESET_NAMES.iter().zip(&d.tilesets) {
        println!("tileset {n}: {} cv5 groups, {} megatiles", t.cv5.len(), t.vf4.len());
    }
    if ids.is_empty() {
        ids = vec![0, 37, 66];
    }
    println!("flingy rows 0..3: {:?}", &d.flingy[..3]);
    for id in ids {
        let u = &d.units[id];
        let f = &d.flingy[u.flingy as usize];
        println!("\n== {} (id {id}) ==", name(id));
        println!(
            "hp {}  shields {} (has_shield {})  armor {}  sight {}  size {}x{}  cost {}m/{}g  build {} frames  supply {}",
            u.hitpoints / 256, u.shield_points, u.has_shield, u.armor, u.sight_range,
            u.dim_left + u.dim_right + 1, u.dim_up + u.dim_down + 1,
            u.mineral_cost, u.gas_cost, u.build_time, u.supply_required as f32 / 2.0
        );
        println!(
            "flingy {}: top_speed {} ({:.3} px/frame) accel {} halt {} turn {} movement {}",
            u.flingy, f.top_speed, f.top_speed as f32 / 256.0, f.acceleration, f.halt_distance,
            f.turn_rate, f.movement_type
        );
        println!("effective speed (iscript-aware): {:?} fp8 px/frame", d.flingy_speed(u.flingy as usize));
        for (kind, w) in [("ground", u.ground_weapon), ("air", u.air_weapon)] {
            if w as usize >= d.weapons.len() || w == 130 {
                println!("{kind} weapon: none");
                continue;
            }
            let wp = &d.weapons[w as usize];
            println!(
                "{kind} weapon {w}: damage {} (+{}/upgrade) x{} cooldown {} range {}..{} px type {} splash {}/{}/{}",
                wp.damage_amount, wp.damage_bonus, u.max_ground_hits.max(1), wp.cooldown, wp.min_range,
                wp.max_range, wp.damage_type, wp.inner_splash_radius, wp.medium_splash_radius,
                wp.outer_splash_radius
            );
        }
    }
    // Known-value cross-check (Liquipedia / in-game 1.16.1).
    let m = &d.units[0];
    let mw = &d.weapons[m.ground_weapon as usize];
    let z = &d.units[37];
    let zw = &d.weapons[z.ground_weapon as usize];
    let dr = &d.units[66];
    let dw = &d.weapons[dr.ground_weapon as usize];
    let checks = [
        ("Marine hp 40", m.hitpoints / 256 == 40),
        ("Gauss Rifle dmg 6", mw.damage_amount == 6),
        ("Gauss Rifle cooldown 15", mw.cooldown == 15),
        ("Gauss Rifle range 128", mw.max_range == 128),
        ("Zergling hp 35", z.hitpoints / 256 == 35),
        ("Claws dmg 5 cooldown 8", zw.damage_amount == 5 && zw.cooldown == 8),
        ("Dragoon hp 100 shields 80", dr.hitpoints / 256 == 100 && dr.shield_points == 80),
        ("Phase Disruptor dmg 20 cooldown 30 range 128", dw.damage_amount == 20 && dw.cooldown == 30 && dw.max_range == 128),
    ];
    println!();
    for (n, ok) in checks {
        println!("check {n}: {}", if ok { "OK" } else { "MISMATCH" });
    }
    Ok(())
}

fn maps(dir: &PathBuf) -> Result<()> {
    let mut paths: Vec<_> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| matches!(p.extension().and_then(|e| e.to_str()), Some("scx" | "scm")))
        .collect();
    paths.sort();
    for p in paths {
        match Map::open(&p) {
            Ok(m) => println!(
                "{:<28} {}x{} tileset {} units {} starts {} resources {}",
                p.file_name().unwrap().to_string_lossy(), m.width, m.height,
                TILESET_NAMES[m.tileset as usize], m.units.len(), m.start_locations().count(),
                m.resources().count()
            ),
            Err(e) => println!("{:<28} ERROR {e:#}", p.file_name().unwrap().to_string_lossy()),
        }
    }
    Ok(())
}

fn bench(dir: &PathBuf, games: u32, units: u32, frames: u32, seed: u32) -> Result<()> {
    let d = GameData::load(dir)?;
    let h = bw_gpu::Harness::new(&d)?;
    let a = &h.gpu.adapter;
    println!("adapter: {} ({:?}, {:?}); static tables {} KiB in {} buffers", a.name, a.backend, a.device_type, h.tables.bytes / 1024, h.tables.buffers.len());
    let s = h.run(games, units, frames, seed)?;
    println!(
        "{} games x {} units x {} frames: {:.3} s  =>  {:.3e} game-frames/s, {:.3e} unit-steps/s",
        s.games, s.units, s.frames, s.seconds, s.game_frames_per_sec(), s.unit_steps_per_sec()
    );
    println!("checksum digest {:08x} (game0 {:08x}, last {:08x})", s.digest(), s.checksums[0], s.checksums[s.checksums.len() - 1]);
    Ok(())
}

fn micro_cmd(dir: &PathBuf, map: &PathBuf, scenario: &str, seed: u32, trace: Option<PathBuf>, check: Option<PathBuf>) -> Result<()> {
    let assets = bw_sim::owned::Assets::load(dir, map)?;
    let t = assets.tables();
    let l = micro::load(&assets, &t, scenario)?;
    if let Some(gold) = check {
        let text = std::fs::read_to_string(&gold)?;
        let (mut ok, mut n) = (0, 0);
        for line in text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
            let f: Vec<&str> = line.split_whitespace().collect();
            let sd: u32 = f[0].parse()?;
            let want = u64::from_str_radix(f[1], 16)?;
            let r = micro::play(&t, &l, sd, false);
            n += 1;
            let good = r.final_hash == want && r.frames.to_string() == f[2] && r.survivors[0].to_string() == f[3] && r.survivors[1].to_string() == f[4];
            ok += good as u32;
            println!(
                "seed {sd:>2}: {} hash {:016x} (want {want:016x}) frames {} (want {}) surv {}/{} (want {}/{}){}",
                if good { "OK  " } else { "FAIL" }, r.final_hash, r.frames, f[2], r.survivors[0], r.survivors[1], f[3], f[4],
                r.error.map_or(String::new(), |e| format!("  SIM ERROR frame {} code {} arg {}", e.0, e.1, e.2))
            );
        }
        println!("{ok}/{n} seeds match");
        if ok != n {
            std::process::exit(1);
        }
        return Ok(());
    }
    #[cfg(feature = "profile")]
    {
        bw_sim::prof::start(true);
        micro::play(&t, &l, seed, false);
        bw_sim::prof::start(false);
        micro::play(&t, &l, seed, false);
        print!("{}", bw_sim::prof::report(&format!("micro {scenario} seed {seed}")));
    }
    let r = micro::play(&t, &l, seed, trace.is_some());
    println!(
        "scenario {scenario} seed {seed}: frames {} survivors {}/{} final_hash {:016x}{}",
        r.frames, r.survivors[0], r.survivors[1], r.final_hash,
        r.error.map_or(String::new(), |e| format!("  SIM ERROR frame {} code {} arg {}", e.0, e.1, e.2))
    );
    if let Some(p) = trace {
        micro::write_trace(&p, &r, seed)?;
    }
    Ok(())
}
