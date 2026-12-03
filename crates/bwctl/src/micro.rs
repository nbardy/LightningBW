//! `bwctl micro`: CPU driver that reproduces bench/bench.cpp's micro scenario through bw-sim and writes the
//! oracle trace format ("BWGT0001"). `bwctl trace-diff` names the first diverging frame/unit/field.
use anyhow::{bail, Context, Result};
use bw_sim::enums::{orders, player_t, race_t, unit_types as ut};
use bw_sim::game::{list, GameState, Scratch};
use bw_sim::game_init::{self, Setup};
use bw_sim::layout::*;
use bw_sim::mem::CpuMem;
use bw_sim::oracle::{record_frame, FIELD_NAMES, REC_WORDS};
use bw_sim::owned::Assets;
use bw_sim::tables::Tables;
use bw_sim::types::*;
use bw_sim::{actions, frame, ids};
use std::path::Path;

pub const MAP: &str = "data/maps/(2)Destination.scx";
pub const MAX_FRAMES: i32 = 2000;

pub struct Run {
    pub final_hash: u64,
    pub frames: i32,
    pub survivors: [i32; 2],
    /// oracle trace words (None unless requested)
    pub trace: Option<(Vec<i32>, u32)>,
    /// first error flag raised by the sim: (frame, code, arg)
    pub error: Option<(i32, u32, u32)>,
    /// surviving units per player: (unit type, hp fp8)
    pub surv: [Vec<(i32, i32)>; 2],
}

/// State after map load + unit creation (bench.cpp `Slot::load`), as a memory snapshot.
pub struct Loaded {
    pub snap: Vec<u32>,
    pub slot: [i32; 2],
    pub scenario: String,
}

fn air(scenario: &str) -> Result<bool> {
    match scenario {
        "wraith_muta" => Ok(true),
        "mvz" => Ok(false),
        s => bail!("unknown scenario {s} (wraith_muta | mvz)"),
    }
}

pub fn load(a: &Assets, t: &Tables<'_>, scenario: &str) -> Result<Loaded> {
    let air = air(scenario)?;
    load_with(a, t, scenario, &|g, c, slot| {
        for i in 0..12i32 {
            let (t0, t1) = if air { (ut::Terran_Wraith, ut::Zerg_Mutalisk) } else { (ut::Terran_Marine, ut::Zerg_Zergling) };
            let u0 = game_init::create_initial_unit(g, t0, xy(c[0] + (i % 4) * 20, c[1] - 20 + (i / 4) * 20), slot[0]);
            if u0 == NIL {
                bail!("micro: player-0 spawn failed");
            }
            let u1 = game_init::create_initial_unit(g, t1, xy(c[0] + 300 + (i % 4) * 16, c[1] - 16 + (i / 4) * 16), slot[1]);
            if u1 == NIL {
                bail!("micro: player-1 spawn failed");
            }
        }
        Ok(())
    })
}

/// Map load + player setup as in `bench.cpp`, then `spawn(game, start_location_of_player0, [slot0, slot1])` places units.
pub fn load_with(a: &Assets, t: &Tables<'_>, scenario: &str, spawn: &dyn Fn(&mut GameState<'_, CpuMem>, [i32; 2], [i32; 2]) -> Result<()>) -> Result<Loaded> {
    let mut g = GameState::new(CpuMem::new(), t);
    game_init::init_empty(&mut g);
    // bench.cpp `setup`: all-zero setup_info (use map settings); first two open/computer slots -> occupied t/z, rest inactive.
    let mut s = Setup::melee();
    s.victory_condition = 0;
    s.tournament_mode = 0;
    s.starting_units = 0;
    s.resource_type = 0;
    s.starting_minerals = 0;
    s.setup_f = true;
    s.lcg_seed = 0; // `st->lcg_rand_state = 0` in setup; the per-game seed is applied after the snapshot
    let mut slot = [0i32; 2];
    let mut n = 0usize;
    for i in 0..12usize {
        let c = a.player_controller[i] as i8 as i32;
        if c == player_t::controller_open || c == player_t::controller_computer {
            if n < 2 {
                s.controller_override[i] = player_t::controller_occupied;
                s.race_override[i] = if n == 0 { race_t::terran } else { race_t::zerg };
                slot[n] = i as i32;
                n += 1;
            } else {
                s.controller_override[i] = player_t::controller_inactive;
            }
        }
    }
    if n < 2 {
        bail!("map has fewer than 2 open/computer player slots");
    }
    game_init::load_map_data(&mut g, &s, true);
    check(&g, 0)?;
    let c = a.start_locations[slot[0] as usize];
    spawn(&mut g, c, slot)?;
    check(&g, 0)?;
    Ok(Loaded { snap: g.mem.words().to_vec(), slot, scenario: scenario.into() })
}

fn check(g: &GameState<'_, CpuMem>, frame: i32) -> Result<()> {
    if g.failed() {
        bail!("sim error at frame {frame}: code {} arg {}", g.get(game::error, 0u32), g.get(game::error_arg, 0u32));
    }
    Ok(())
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

/// bench.cpp `Slot::reset(seed)` + `play_micro`.
pub fn play(t: &Tables<'_>, l: &Loaded, seed: u32, want_trace: bool) -> Run {
    let mut g = GameState::new(CpuMem::new(), t);
    g.mem.words_mut().copy_from_slice(&l.snap);
    g.sc = Scratch::default(); // the Bot is a fresh state_functions
    g.set0(game::lcg_rand_state, seed);
    let slot = l.slot;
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
    let mut words: Vec<i32> = Vec::new();
    let mut nframes = 0u32;
    let mut h;
    h = record_frame(&g, slot[0], slot[1], if want_trace { Some(&mut words) } else { None });
    if want_trace {
        nframes += 1;
    }
    let mut error = None;
    let mut f = 0;
    while f < MAX_FRAMES {
        frame::next_frame(&mut g);
        h = record_frame(&g, slot[0], slot[1], if want_trace { Some(&mut words) } else { None });
        if want_trace {
            nframes += 1;
        }
        if g.failed() {
            error = Some((g.get0(game::current_frame), g.get(game::error, 0u32), g.get(game::error_arg, 0u32)));
            f += 1;
            break;
        }
        if g.get(player::non_building_counts, slot[0] as u32) == 0 || g.get(player::non_building_counts, slot[1] as u32) == 0 {
            f += 1;
            break;
        }
        f += 1;
    }
    let survivors = [g.get(player::non_building_counts, slot[0] as u32), g.get(player::non_building_counts, slot[1] as u32)];
    let mut surv: [Vec<(i32, i32)>; 2] = [Vec::new(), Vec::new()];
    for p in 0..2usize {
        for u in player_units(&g, slot[p]) {
            if g.get(thingy::hp, u) > 0 {
                surv[p].push((g.get(unit::unit_type, u) as i32, g.get(thingy::hp, u)));
            }
        }
    }
    Run { final_hash: h, frames: f, survivors, trace: if want_trace { Some((words, nframes)) } else { None }, error, surv }
}

pub fn write_trace(path: &Path, run: &Run, seed: u32) -> Result<()> {
    let (w, n) = run.trace.as_ref().context("no trace recorded")?;
    let mut b = Vec::with_capacity(24 + w.len() * 4);
    b.extend_from_slice(b"BWGT0001");
    for v in [REC_WORDS as u32, *n, seed, 0] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    for v in w {
        b.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::write(path, b).with_context(|| format!("write {}", path.display()))
}

pub struct Trace {
    pub frames: Vec<(Vec<i32>, Vec<[i32; REC_WORDS]>)>,
    pub seed: u32,
}

pub fn read_trace(path: &Path) -> Result<Trace> {
    let d = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    if d.len() < 24 || &d[..8] != b"BWGT0001" {
        bail!("{}: not a BWGT0001 trace", path.display());
    }
    let w: Vec<i32> = d[8..].chunks_exact(4).map(|c| i32::from_le_bytes(c.try_into().unwrap())).collect();
    if w[0] as usize != REC_WORDS {
        bail!("record width {} != {REC_WORDS}", w[0]);
    }
    let (n, seed) = (w[1] as usize, w[2] as u32);
    let mut p = 4;
    let mut frames = Vec::new();
    for _ in 0..n {
        let head = w[p..p + 5].to_vec();
        let k = head[4] as usize;
        p += 5;
        let mut us = Vec::with_capacity(k);
        for _ in 0..k {
            let mut r = [0i32; REC_WORDS];
            r.copy_from_slice(&w[p..p + REC_WORDS]);
            us.push(r);
            p += REC_WORDS;
        }
        frames.push((head, us));
    }
    Ok(Trace { frames, seed })
}

/// Report the first frame / unit / field where `a` (oracle) and `b` (port) differ.
pub fn trace_diff(a: &Path, b: &Path) -> Result<bool> {
    let (ta, tb) = (read_trace(a)?, read_trace(b)?);
    println!("A {} frames, B {} frames (seeds {} / {})", ta.frames.len(), tb.frames.len(), ta.seed, tb.seed);
    for (i, (fa, fb)) in ta.frames.iter().zip(&tb.frames).enumerate() {
        if fa.0[2] == fb.0[2] && fa.0[3] == fb.0[3] && fa.0[1] == fb.0[1] {
            continue;
        }
        println!("first differing record: index {i} (frame A {} / B {})", fa.0[0], fb.0[0]);
        println!("  lcg A {:#010x}  B {:#010x}{}", fa.0[1] as u32, fb.0[1] as u32, if fa.0[1] == fb.0[1] { "  (lcg equal)" } else { "  (LCG DIVERGED)" });
        println!("  units A {}  B {}", fa.1.len(), fb.1.len());
        let mut shown = 0;
        for ua in &fa.1 {
            match fb.1.iter().find(|x| x[0] == ua[0]) {
                None => println!("  unit index {} missing in B", ua[0]),
                Some(ub) => {
                    for k in 0..REC_WORDS {
                        if ua[k] != ub[k] {
                            println!("  unit index {} type {} field {}: A {} B {}", ua[0], ua[1], FIELD_NAMES[k], ua[k], ub[k]);
                            shown += 1;
                            if shown >= 12 {
                                break;
                            }
                        }
                    }
                }
            }
            if shown >= 12 {
                break;
            }
        }
        for ub in &fb.1 {
            if !fa.1.iter().any(|x| x[0] == ub[0]) {
                println!("  unit index {} missing in A", ub[0]);
            }
        }
        if i > 0 {
            println!("  previous frame (A/B) lcg {:#010x} / {:#010x}", ta.frames[i - 1].0[1] as u32, tb.frames[i - 1].0[1] as u32);
        }
        return Ok(false);
    }
    if ta.frames.len() != tb.frames.len() {
        println!("all common frames equal but lengths differ ({} vs {})", ta.frames.len(), tb.frames.len());
        return Ok(false);
    }
    println!("traces identical: {} frames", ta.frames.len());
    Ok(true)
}
