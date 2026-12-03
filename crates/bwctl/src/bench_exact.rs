//! `bwctl bench-exact`: multi-threaded throughput of the exact engine, timed exactly like `bench/bench.cpp`
//! `--mode scale` (full games) and `--mode micro`, so the two binaries can be A/B'd under the same load.
//!
//! * Shared and immutable: `Assets`/`Tables`, the post-load snapshot, the recorded command streams.
//! * Per thread: one `CpuMem`, restored from the snapshot per game (bench.cpp `Slot::reset`).
//! * Game `i` runs on thread `i % T`; the clock covers go -> all threads joined (load excluded, restore included).
//! * Full games: `--games` is per thread (bench.cpp scale), game `i` replays `data/parity/<races>_<seed+i>` (the policy's
//!   recorded commands; C++ additionally runs the policy, so C++ does slightly more work). Each game's final golden
//!   record is checked against the recording.
//! * Micro: `--games` is the total (bench.cpp micro). The per-game checksum is the same FNV fold as bench.cpp
//!   `play_micro` (frame hash every 16 frames + the final one), so `combined_checksum` must equal C++'s.
use crate::replay::{self, Cmd};
use anyhow::{bail, Result};
use bw_sim::enums::{orders, unit_types as ut};
use bw_sim::game::{list, GameState, Scratch};
use bw_sim::hash::trace_record;
use bw_sim::layout::*;
use bw_sim::mem::CpuMem;
use bw_sim::oracle::{record_hash, Fnv64};
use bw_sim::owned::Assets;
use bw_sim::tables::Tables;
use bw_sim::types::*;
use bw_sim::{actions, frame, ids};
use std::path::Path;
use std::sync::Barrier;
use std::time::Instant;

struct Full {
    cmds: Vec<Cmd>,
    end: i32,
    last: [u32; 12],
}

/// Per-game outcome: frames stepped, checksum, and whether it matched its reference (full games only).
type Res = (i32, u64, bool);

pub fn run(data_dir: &Path, map: &Path, parity_dir: &Path, scenario: &str, threads: usize, games: u32, seed: u32) -> Result<bool> {
    let assets = Assets::load(data_dir, map)?;
    let t = assets.tables();
    let micro = matches!(scenario, "wraith_muta" | "mvz");
    let total = if micro { games as usize } else { games as usize * threads };
    // load everything shared before the clock starts
    let (snap, slot, recs) = if micro {
        let l = crate::micro::load(&assets, &t, scenario)?;
        (l.snap, l.slot, Vec::new())
    } else {
        let (snap, slot) = replay::load(&assets, &t, scenario)?;
        let mut recs = Vec::with_capacity(total);
        for i in 0..total as u32 {
            let p = parity_dir.join(format!("{scenario}_{}", seed + i));
            let (cmds, end) = replay::parse_cmds(&p.with_extension("cmds"))?;
            let gold = replay::read_golden(&p.with_extension("bin"))?;
            if gold.len() as i32 != end + 1 {
                bail!("{}: {} records but END {end}", p.display(), gold.len());
            }
            recs.push(Full { cmds, end, last: gold[end as usize] });
        }
        (snap, slot, recs)
    };
    let mut res: Vec<Res> = vec![(0, 0, false); total];
    let c0 = cpu_counters();
    let go = Barrier::new(threads + 1);
    let wall = std::thread::scope(|s| {
        let mut hs = Vec::new();
        for th in 0..threads {
            let (t, snap, recs, go) = (&t, &snap, &recs, &go);
            hs.push(s.spawn(move || {
                let mut mem = Some(CpuMem::new());
                let mut out = Vec::new();
                go.wait();
                let mut i = th;
                while i < total {
                    let sd = seed + i as u32;
                    let r = if micro { play_micro(t, &mut mem, snap, slot, sd) } else { play_full(t, &mut mem, snap, &recs[i], sd) };
                    out.push((i, r));
                    i += threads;
                }
                out
            }));
        }
        go.wait();
        let w0 = Instant::now();
        for h in hs {
            for (i, r) in h.join().expect("bench thread panicked") {
                res[i] = r;
            }
        }
        w0.elapsed().as_secs_f64()
    });
    let c1 = cpu_counters();
    let frames: f64 = res.iter().map(|r| r.0 as f64).sum();
    let mut all = Fnv64::new();
    for r in &res {
        all.add(r.1);
    }
    let ok = micro || res.iter().all(|r| r.2);
    println!(
        "RESULT engine=bw-sim scenario={scenario} threads={threads} games={total} frames={frames:.0} wall_sec={wall:.4} agg_fps={:.1} fps_per_thread={:.1} games_per_sec={:.1} combined_checksum={:016x}{}",
        frames / wall,
        frames / wall / threads as f64,
        total as f64 / wall,
        all.0,
        if micro { String::new() } else { format!(" golden_final={}/{}", res.iter().filter(|r| r.2).count(), total) }
    );
    // process-wide counters over the timed section: independent of machine load and P/E-core placement (dev metric)
    let (cy, ins) = (c1.0.wrapping_sub(c0.0) as f64, c1.1.wrapping_sub(c0.1) as f64);
    println!("COUNTERS scenario={scenario} threads={threads} kcycles_per_frame={:.2} kinstr_per_frame={:.2} ipc={:.2}", cy / frames / 1e3, ins / frames / 1e3, ins / cy);
    Ok(ok)
}

/// One recorded full game from the post-load snapshot; checksum = FNV of the final golden record.
fn play_full(t: &Tables<'_>, mem: &mut Option<CpuMem>, snap: &[u32], r: &Full, seed: u32) -> Res {
    let mut g = GameState::new(mem.take().unwrap(), t);
    g.mem.buf.copy_from_slice(snap);
    g.sc = Scratch::default();
    g.set0(game::lcg_rand_state, seed);
    let mut ci = 0usize;
    let mut f = 0;
    while f < r.end {
        while ci < r.cmds.len() && r.cmds[ci].frame <= f {
            if r.cmds[ci].frame == f {
                actions::push_command(&mut g, r.cmds[ci].owner, &r.cmds[ci].c);
                actions::apply_commands(&mut g);
            }
            ci += 1;
        }
        frame::next_frame(&mut g);
        f += 1;
        if g.failed() {
            break;
        }
    }
    let w = trace_record(&g).words();
    let mut h = Fnv64::new();
    for x in w {
        h.add(x as u64);
    }
    let ok = w == r.last && !g.failed();
    *mem = Some(g.mem);
    (f, h.0, ok)
}

/// bench.cpp `Slot::reset(seed)` + `play_micro(s, nullptr, 2000)`.
fn play_micro(t: &Tables<'_>, mem: &mut Option<CpuMem>, snap: &[u32], slot: [i32; 2], seed: u32) -> Res {
    let mut g = GameState::new(mem.take().unwrap(), t);
    g.mem.buf.copy_from_slice(snap);
    g.sc = Scratch::default();
    g.set0(game::lcg_rand_state, seed);
    for p in 0..2usize {
        let mut us = player_units(&g, slot[p]);
        us.sort_by_key(|&u| ids::unit_index(u as u32));
        let enemy = player_units(&g, slot[1 - p]);
        let tgt = match enemy.first() {
            Some(&e) => g.get_xy(sprite::position, g.get(thingy::sprite, e)),
            None => xy(0, 0),
        };
        actions::action_select(&mut g, slot[p], &us);
        actions::action_order(&mut g, slot[p], orders::AttackMove, tgt, NIL, ut::None, false);
    }
    let mut all = Fnv64::new();
    let mut f = 0;
    while f < crate::micro::MAX_FRAMES {
        frame::next_frame(&mut g);
        if (f & 15) == 15 {
            all.add(record_hash(&mut g, slot[0], slot[1]));
        }
        if g.get(player::non_building_counts, slot[0] as u32) == 0 || g.get(player::non_building_counts, slot[1] as u32) == 0 {
            f += 1;
            break;
        }
        f += 1;
    }
    all.add(record_hash(&mut g, slot[0], slot[1]));
    *mem = Some(g.mem);
    (f, all.0, true)
}

fn player_units(g: &GameState<'_, CpuMem>, p: i32) -> Vec<UnitId> {
    let mut v = Vec::new();
    let mut u = g.list_front(list(player::units, p as u32));
    while u != NIL {
        v.push(u);
        u = g.link_next(unit::player_units_link, u);
    }
    v
}

/// (cycles, instructions) retired by this process so far: `proc_pid_rusage(RUSAGE_INFO_V4)` fields `ri_cycles`,
/// `ri_instructions` (u64 words 30 and 29 after the 16-byte uuid). (0, 0) where unavailable.
fn cpu_counters() -> (u64, u64) {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
        }
        let mut b = [0u64; 64];
        let ok = unsafe { proc_pid_rusage(std::process::id() as i32, 4, b.as_mut_ptr()) } == 0;
        if ok {
            return (b[2 + 30], b[2 + 29]);
        }
    }
    (0, 0)
}
