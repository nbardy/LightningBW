//! Record delivered player commands from the exact Rust bots, then run the same stream in C++.
use crate::replay;
use anyhow::{bail, ensure, Context, Result};
use bw_env::{
    action_bridge::CommandQueue,
    batch::load_melee,
    scripted::{Race, ScriptedBot},
};
use bw_sim::enums::unit_types as ut;
use bw_sim::{
    actions::Command,
    frame,
    game::{list, GameState},
    hash::trace_record,
    ids,
    layout::{game, player, sprite, thingy, unit},
    mem::CpuMem,
    owned::Assets,
    types::{xy, UnitId, NIL},
};
use std::{
    io::{BufWriter, Write},
    path::Path,
    time::Instant,
};

fn write_command(out: &mut impl Write, f: i32, p: i32, c: Command) -> Result<()> {
    let slot = |u: UnitId| {
        if u == NIL {
            -1
        } else {
            ids::unit_index(u as u32) as i32
        }
    };
    let ty = |u: u16| if u == ut::None { -1 } else { i32::from(u) };
    write!(out, "{f} {p} ")?;
    match c {
        Command::Select { units } => {
            write!(out, "S {}", units.n)?;
            for &u in units.as_slice() {
                write!(out, " {}", slot(u))?;
            }
            writeln!(out)?;
        }
        Command::Build {
            order_type,
            unit_type,
            tile_pos,
        } => writeln!(
            out,
            "B {order_type} {unit_type} {} {}",
            tile_pos.x, tile_pos.y
        )?,
        Command::Train { unit_type } => writeln!(out, "T {unit_type}")?,
        Command::Morph { unit_type } => writeln!(out, "M {unit_type}")?,
        Command::DefaultOrder {
            pos,
            target,
            target_unit_type,
            queue,
        } => writeln!(
            out,
            "D {} {} {} {} {}",
            pos.x,
            pos.y,
            slot(target),
            ty(target_unit_type),
            u8::from(queue)
        )?,
        Command::Order {
            order,
            pos,
            target,
            target_unit_type,
            queue,
        } => writeln!(
            out,
            "O {order} {} {} {} {} {}",
            pos.x,
            pos.y,
            slot(target),
            ty(target_unit_type),
            u8::from(queue)
        )?,
        _ => bail!("scripted bot emitted an unsupported replay command: {c:?}"),
    }
    Ok(())
}

pub fn run(data: &Path, map: &Path, bench: &Path, seeds: u32, limit: u32) -> Result<bool> {
    ensure!(
        seeds > 0 && (1..=i32::MAX as u32).contains(&limit),
        "need positive seeds and frame count"
    );
    let bench = bench
        .canonicalize()
        .with_context(|| format!("locate {} (build with bench/build.sh)", bench.display()))?;
    let dir = tempfile::tempdir()?;
    let assets = Assets::load(data, map)?;
    let tables = assets.tables();
    let mut matched_games = 0u64;
    let mut checked_frames = 0u64;
    let mut game_frames = 0u64;
    let mut rust_secs = 0.0;
    for (races, foe) in [
        ("pp", Race::Protoss),
        ("pt", Race::Terran),
        ("pz", Race::Zerg),
    ] {
        for seed in 1..=seeds {
            let prefix = dir.path().join(format!("{races}_{seed}"));
            let mut out = BufWriter::new(std::fs::File::create(prefix.with_extension("cmds"))?);
            let mut g = GameState::new(CpuMem::new(), &tables);
            let sides = [Race::Protoss, foe];
            let slots = load_melee(&mut g, sides)?;
            g.set0(game::lcg_rand_state, seed);
            let mut bases = [xy(0, 0); 2];
            for (i, &p) in slots.iter().enumerate() {
                let mut u = g.list_front(list(player::units, p as u32));
                while u != NIL && g.get(unit::unit_type, u) != sides[i].depot() {
                    u = g.link_next(unit::player_units_link, u);
                }
                ensure!(u != NIL, "no starting depot for player {p}");
                bases[i] = g.get_xy(sprite::position, g.get(thingy::sprite, u));
            }
            let mut bots = [ScriptedBot::default(); 2];
            let mut queue = CommandQueue::new(4)?;
            let mut trace = vec![trace_record(&g).words()];
            let mut cmd_result = Ok(());
            let mut end = 0;
            let mut commands = 0;
            let start = Instant::now();
            for f in 0..limit {
                for (i, bot) in bots.iter_mut().enumerate() {
                    bot.tick(&mut g, &mut queue, slots[i], bases[1 - i]);
                }
                queue.deliver(&mut g, |frame, owner, c| {
                    if cmd_result.is_ok() {
                        cmd_result = write_command(&mut out, frame, owner, c);
                        commands += 1;
                    }
                });
                frame::next_frame(&mut g);
                end = f + 1;
                ensure!(
                    !g.failed(),
                    "Rust {races} seed={seed} frame={end}: sim error {} arg {}",
                    g.get0(game::error),
                    g.get0(game::error_arg)
                );
                trace.push(trace_record(&g).words());
                if slots
                    .iter()
                    .any(|&p| g.get(player::victory_state, p as u32) >= 3)
                {
                    break;
                }
            }
            rust_secs += start.elapsed().as_secs_f64();
            game_frames += u64::from(end);
            cmd_result?;
            writeln!(out, "END {end}")?;
            out.flush()?;
            let cpp = std::process::Command::new(&bench)
                .arg("--mode")
                .arg("trace-cmds")
                .arg("--data")
                .arg(data)
                .arg("--map")
                .arg(map)
                .arg("--races")
                .arg(races)
                .arg("--seed")
                .arg(seed.to_string())
                .arg("--out")
                .arg(&prefix)
                .output()?;
            ensure!(
                cpp.status.success(),
                "C++ {races} seed={seed}: {}",
                String::from_utf8_lossy(&cpp.stderr)
            );
            let reference = replay::read_golden(&prefix.with_extension("bin"))?;
            ensure!(
                trace.len() == reference.len(),
                "C++ trace length differs for {races} seed={seed}"
            );
            let first_diff = trace.iter().zip(&reference).position(|(a, b)| a != b);
            checked_frames += first_diff.unwrap_or(trace.len()) as u64;
            let stats = &g.mem.env_stats;
            let activity = slots.map(|p| stats.damage_dealt_fp8[p as usize] / 256);
            if let Some(idx) = first_diff {
                let fields: Vec<_> = trace[idx]
                    .iter()
                    .zip(reference[idx])
                    .enumerate()
                    .filter_map(|(k, (a, b))| (a != &b).then_some((replay::WORD_NAMES[k], *a, b)))
                    .collect();
                println!("DIVERGED {races} seed={seed} frame={idx} fields(rust,cpp)={fields:?} commands={commands} damage={activity:?}");
            } else if activity.contains(&0) {
                println!("INACTIVE {races} seed={seed} frames={end} commands={commands} damage={activity:?}");
            } else {
                matched_games += 1;
                println!("MATCH {races} seed={seed} frames={end} records={} commands={commands} damage={activity:?}", trace.len());
            }
        }
    }
    let games = 3 * u64::from(seeds);
    println!("RESULT games={matched_games}/{games} records_matched={checked_frames} frames={game_frames} rust_trace_gf_s={:.1}",
        game_frames as f64 / rust_secs);
    if matched_games != games {
        eprintln!("Preserved replay inputs in {}", dir.keep().display());
    }
    Ok(matched_games == games)
}
