//! `bwctl replay-cmds`: full-game parity. Loads the same melee setup as bench.cpp `Slot::load`, feeds the command
//! stream recorded by `openbw_bench --mode record` (`<prefix>.cmds`) through `push_command`/`apply_commands` at the
//! same frame and order, steps the game and compares the 12-word golden record (`<prefix>.bin`, docs/golden_trace.md)
//! every frame. On the first mismatch it re-runs the C++ side with a text dump of frames f-1..f, dumps the same lines
//! from bw-sim, and names the first differing unit/field.
use anyhow::{anyhow, bail, Context, Result};
use bw_sim::enums::{player_t, race_t, unit_types as ut};
use bw_sim::game::{list, GameState, Scratch};
use bw_sim::game_init::{self, Setup};
use bw_sim::hash::{fnv, trace_record, unit_hash, FNV_INIT};
use bw_sim::layout::*;
use bw_sim::mem::CpuMem;
use bw_sim::owned::Assets;
use bw_sim::tables::Tables;
use bw_sim::types::*;
use bw_sim::actions::{apply_commands, push_command, Command};
use bw_sim::{frame, ids};
use std::fmt::Write as _;
use std::path::Path;
use std::time::Instant;

pub const MAP: &str = "data/maps/(2)Destination.scx";

/// bench.cpp `Slot::load` for the melee (non-micro) game. Returns the post-load memory snapshot and the two slots.
pub fn load(a: &Assets, t: &Tables<'_>, races: &str) -> Result<(Vec<u32>, [i32; 2])> {
    let mut g = GameState::new(CpuMem::new(), t);
    game_init::init_empty(&mut g);
    let mut s = Setup::melee();
    s.victory_condition = 1; // melee: Melee.trg + starting units + resource_type
    s.tournament_mode = 0;
    s.starting_units = 2;
    s.resource_type = 1;
    s.starting_minerals = 50;
    s.setup_f = true;
    s.lcg_seed = 0;
    let mut slot = [0i32; 2];
    let mut n = 0usize;
    let rb = races.as_bytes();
    for i in 0..12usize {
        let c = a.player_controller[i] as i8 as i32;
        if c == player_t::controller_open || c == player_t::controller_computer {
            if n < 2 {
                s.controller_override[i] = player_t::controller_occupied;
                let ch = if n < rb.len() { rb[n] } else { b't' };
                s.race_override[i] = match ch {
                    b'z' => race_t::zerg,
                    b'p' => race_t::protoss,
                    _ => race_t::terran,
                };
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
    if g.failed() {
        bail!("sim error during load: code {} arg {}", g.get(game::error, 0u32), g.get(game::error_arg, 0u32));
    }
    Ok((g.mem.words().to_vec(), slot))
}

pub struct Cmd {
    pub frame: i32,
    pub owner: i32,
    pub c: Command,
}

fn slot_of(idx: i64) -> UnitId {
    if idx < 0 {
        NIL
    } else {
        ids::unit_slot(idx as u32)
    }
}

/// Parse `<prefix>.cmds` (see bench.cpp Bot::log_head). Returns the commands and the END frame count.
pub fn parse_cmds(path: &Path) -> Result<(Vec<Cmd>, i32)> {
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let mut out = Vec::new();
    let mut end = -1;
    for (ln, line) in text.lines().enumerate() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.is_empty() {
            continue;
        }
        if f[0] == "END" {
            end = f[1].parse()?;
            continue;
        }
        let err = || anyhow!("{}:{}: bad command line {line:?}", path.display(), ln + 1);
        let n = |i: usize| -> Result<i64> { f.get(i).ok_or_else(err)?.parse::<i64>().map_err(|_| err()) };
        let frame = n(0)? as i32;
        let owner = n(1)? as i32;
        let ty = |v: i64| -> u16 { if v < 0 { ut::None } else { v as u16 } };
        let c = match f[2] {
            "S" => {
                let k = n(3)? as usize;
                if k > 12 {
                    bail!("{}:{}: selection of {k} units", path.display(), ln + 1);
                }
                let mut l = UnitList::default();
                for i in 0..k {
                    l.ids[i] = slot_of(n(4 + i)?);
                }
                l.n = k as u8;
                Command::Select { units: l }
            }
            "T" => Command::Train { unit_type: n(3)? as u16 },
            "B" => Command::Build { order_type: n(3)? as u16, unit_type: n(4)? as u16, tile_pos: xy(n(5)? as i32, n(6)? as i32) },
            "D" => Command::DefaultOrder { pos: xy(n(3)? as i32, n(4)? as i32), target: slot_of(n(5)?), target_unit_type: ty(n(6)?), queue: n(7)? != 0 },
            "O" => Command::Order { order: n(3)? as u16, pos: xy(n(4)? as i32, n(5)? as i32), target: slot_of(n(6)?), target_unit_type: ty(n(7)?), queue: n(8)? != 0 },
            "M" => Command::Morph { unit_type: n(3)? as u16 },
            op => bail!("{}:{}: unknown op {op}", path.display(), ln + 1),
        };
        out.push(Cmd { frame, owner, c });
    }
    if end < 0 {
        bail!("{}: no END line (truncated recording)", path.display());
    }
    Ok((out, end))
}

pub fn read_golden(path: &Path) -> Result<Vec<[u32; 12]>> {
    let d = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    if d.len() < 8 || &d[..4] != b"BWT1" {
        bail!("{}: not a BWT1 trace", path.display());
    }
    let n = u32::from_le_bytes(d[4..8].try_into().unwrap()) as usize;
    if d.len() != 8 + n * 48 {
        bail!("{}: size {} != header {}", path.display(), d.len(), 8 + n * 48);
    }
    Ok((0..n)
        .map(|i| {
            let mut r = [0u32; 12];
            for k in 0..12 {
                let o = 8 + i * 48 + k * 4;
                r[k] = u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
            }
            r
        })
        .collect())
}

const WORD_NAMES: [&str; 12] = ["frame", "lcg", "total_random_counts", "players", "units", "bullets", "tiles", "n_visible", "n_hidden", "n_dead", "n_bullets", "n_thingies"];
const UNIT_FIELDS: [&str; 23] = [
    "unit_type", "owner", "order_type", "order_state", "main_order_timer", "order_process_timer", "secondary_order_type",
    "secondary_order_state", "secondary_order_timer", "movement_state", "exact.x", "exact.y", "vel.x", "vel.y", "heading",
    "current_speed", "hp", "shield", "energy", "ground_cd", "air_cd", "spell_cd", "status_flags",
];

/// The word list of golden_trace.md section 3 (without the leading slot), mirroring hash::unit_hash exactly.
fn unit_words(g: &GameState<'_, CpuMem>, u: UnitId) -> Vec<u32> {
    let mut w: Vec<u32> = Vec::with_capacity(64);
    w.push(u as u32);
    macro_rules! push {
        ($($f:expr),* $(,)?) => { $( w.push(g.get($f, u) as u32); )* };
    }
    push!(unit::unit_type, unit::owner, unit::order_type, unit::order_state, unit::main_order_timer, unit::order_process_timer,
        unit::secondary_order_type, unit::secondary_order_state, unit::secondary_order_timer, unit::movement_state);
    let p = g.get_xy(flingy::exact_position, u);
    let v = g.get_xy(flingy::velocity, u);
    w.extend([p.x as u32, p.y as u32, v.x as u32, v.y as u32]);
    w.push(g.get(flingy::heading, u) as u32);
    w.push(g.get(flingy::current_speed, u) as u32);
    w.push(g.get(thingy::hp, u) as u32);
    w.push(g.get(unit::shield_points, u) as u32);
    w.push(g.get(unit::energy, u) as u32);
    w.push(g.get(unit::ground_weapon_cooldown, u) as u32);
    w.push(g.get(unit::air_weapon_cooldown, u) as u32);
    w.push(g.get(unit::spell_cooldown, u) as u32);
    w.push(g.get(unit::status_flags, u) as u32);
    let path = g.get(unit::path, u);
    if path == NIL {
        w.push(NIL as u32);
    } else {
        w.push(g.get(path::state_flags, path) as u32);
        w.push(g.get_at(path::next, path, 0) as u32);
        w.push(g.get_at(path::next, path, 1) as u32);
    }
    let bb = g.get_rect(unit::unit_finder_bounding_box, u);
    w.extend([bb.from.x as u32, bb.from.y as u32, bb.to.x as u32, bb.to.y as u32]);
    let sp = g.get(thingy::sprite, u);
    if sp == NIL {
        w.push(NIL as u32);
    } else {
        let mut im = g.list_front(list(sprite::images, sp as u32));
        while im != NIL {
            w.push(g.get(image::image_type, im) as u32);
            w.push(g.get(image::program_counter, im) as u32);
            w.push(g.get(image::wait, im) as u32);
            w.push(g.get(image::frame_index, im) as u32);
            w.push(g.get_at(image::offset, im, 0) as u32);
            w.push(g.get_at(image::offset, im, 1) as u32);
            im = g.link_next(image::link, im);
        }
        w.push(0xffff_fffe);
    }
    w
}

/// Text dump of one frame, same lines as bench.cpp `Golden` with a dump sink.
fn dump_frame(g: &GameState<'_, CpuMem>, out: &mut String) {
    let r = trace_record(g);
    let _ = writeln!(out, "F {} {} {}", r.frame, r.lcg, r.total_random_counts);
    for p in 0..N_PLAYERS {
        let _ = write!(out, "P - {p} {} {}", g.get(player::current_minerals, p) as u32, g.get(player::current_gas, p) as u32);
        for i in 0..3 {
            let _ = write!(out, " {} {}", g.get_at(player::supply_used, p, i) as u32, g.get_at(player::supply_available, p, i) as u32);
        }
        for i in 0..N_UPGRADES {
            let _ = write!(out, " {}", g.get_at(player::upgrade_levels, p, i) as u32);
        }
        for i in 0..N_TECHS {
            let _ = write!(out, " {}", g.get_at(player::tech_researched, p, i) as u32);
        }
        out.push('\n');
    }
    for (name, l) in [("vis", game::visible_units), ("hid", game::hidden_units), ("dead", game::dead_units)] {
        let mut u = g.list_front(list(l, 0));
        while u != NIL {
            let w = unit_words(g, u);
            // the dump and the hash must be the same definition
            let mut h = FNV_INIT;
            for &x in &w {
                h = fnv(h, x);
            }
            debug_assert_eq!(h, unit_hash(g, u));
            let _ = write!(out, "U {name} {}", w[0]);
            for x in &w[1..] {
                let _ = write!(out, " {x}");
            }
            out.push('\n');
            u = g.link_next(thingy::link, u);
        }
    }
    let mut b = g.list_front(list(game::active_bullets, 0));
    while b != NIL {
        let _ = writeln!(
            out,
            "B - {} {} {} {} {} {} {}",
            b as u32 - UNIT_CAP, g.get(bullet::bullet_state, b) as u32, g.get_at(flingy::position, b, 0) as u32, g.get_at(flingy::position, b, 1) as u32,
            g.get(bullet::bullet_target, b) as u32, g.get(bullet::weapon_type, b) as u32, g.get(bullet::remaining_time, b) as u32
        );
        b = g.link_next(thingy::link, b);
    }
}

pub struct Outcome {
    pub frames: i32,
    pub secs: f64,
    /// first mismatching frame (record index) and the differing record words
    pub diverged: Option<(usize, Vec<usize>)>,
    pub error: Option<(i32, u32, u32)>,
    pub final_words: [u32; 12],
}

/// Replay `cmds` from the post-load snapshot for `frames` frames. `golden` = per-frame expected records (None: no
/// per-frame hashing, pure speed). `dump` = (first, last) frames to text-dump into the string.
pub fn run(t: &Tables<'_>, snap: &[u32], cmds: &[Cmd], frames: i32, seed: u32, golden: Option<&[[u32; 12]]>, mut dump: Option<(i32, i32, &mut String)>) -> Outcome {
    let mut g = GameState::new(CpuMem::new(), t);
    g.mem.words_mut().copy_from_slice(snap);
    g.sc = Scratch::default(); // bench.cpp reset(): fresh Bot / action_state
    g.set0(game::lcg_rand_state, seed);
    let mut o = Outcome { frames: 0, secs: 0.0, diverged: None, error: None, final_words: [0; 12] };
    let t0 = Instant::now();
    let mut ci = 0usize;
    let mut check = |g: &GameState<'_, CpuMem>, idx: usize, o: &mut Outcome, dump: &mut Option<(i32, i32, &mut String)>| -> bool {
        if let Some((a, b, s)) = dump {
            let f = g.get0(game::current_frame);
            if f >= *a && f <= *b {
                dump_frame(g, s);
            }
        }
        if let Some(gold) = golden {
            let r = trace_record(g).words();
            o.final_words = r;
            if idx < gold.len() && r != gold[idx] {
                o.diverged = Some((idx, (0..12).filter(|&k| r[k] != gold[idx][k]).collect()));
                return false;
            }
        }
        true
    };
    if !check(&g, 0, &mut o, &mut dump) {
        return o;
    }
    for f in 0..frames {
        // bench.cpp: the policy acts before next_frame() at current_frame == f
        while ci < cmds.len() && cmds[ci].frame <= f {
            if cmds[ci].frame == f {
                // push_command then apply_commands: one action at a time keeps OpenBW's immediate-effect order
                push_command(&mut g, cmds[ci].owner, &cmds[ci].c);
                apply_commands(&mut g);
            }
            ci += 1;
        }
        frame::next_frame(&mut g);
        o.frames = f + 1;
        if g.failed() {
            o.error = Some((g.get0(game::current_frame), g.get(game::error, 0u32), g.get(game::error_arg, 0u32)));
            break;
        }
        if !check(&g, (f + 1) as usize, &mut o, &mut dump) {
            break;
        }
    }
    o.secs = t0.elapsed().as_secs_f64();
    o
}

/// Compare two text dumps line by line; print the first differing line with field names. Returns true if equal.
fn diff_dumps(cpp: &str, rs: &str) -> bool {
    let (a, b): (Vec<&str>, Vec<&str>) = (cpp.lines().collect(), rs.lines().collect());
    for i in 0..a.len().max(b.len()) {
        let (la, lb) = (a.get(i).copied().unwrap_or("<eof>"), b.get(i).copied().unwrap_or("<eof>"));
        if la == lb {
            continue;
        }
        println!("first differing dump line #{i}:\n  openbw: {la}\n  bw-sim: {lb}");
        let (wa, wb): (Vec<&str>, Vec<&str>) = (la.split(' ').collect(), lb.split(' ').collect());
        if wa.len() > 3 && wb.len() > 3 && wa[0] == "U" && wa[..3] == wb[..3] {
            let (xa, xb) = (&wa[3..], &wb[3..]);
            for k in 0..xa.len().max(xb.len()) {
                if xa.get(k) != xb.get(k) {
                    let name = if k < UNIT_FIELDS.len() { UNIT_FIELDS[k].to_string() } else { format!("tail word {} (path/bbox/images)", k - UNIT_FIELDS.len()) };
                    println!("  unit slot {} ({}): field {name}: openbw {:?} bw-sim {:?}", wa[2], wa[1], xa.get(k), xb.get(k));
                    break;
                }
            }
        } else if wa[0] == "P" && wa.len() > 3 && wb.len() > 3 {
            for k in 3..wa.len().max(wb.len()) {
                if wa.get(k) != wb.get(k) {
                    println!("  player {} word {} (0 minerals, 1 gas, 2..7 supply, 8.. upgrades, then tech): openbw {:?} bw-sim {:?}", wa[2], k - 3, wa.get(k), wb.get(k));
                    break;
                }
            }
        }
        return false;
    }
    true
}

pub fn replay_cmd(data_dir: &Path, map: &Path, prefix: &Path, races: &str, seed: u32, bench: &Path, time_only: bool) -> Result<bool> {
    let assets = Assets::load(data_dir, map)?;
    let t = assets.tables();
    let (snap, _slot) = load(&assets, &t, races)?;
    let cmds_path = prefix.with_extension("cmds");
    let (cmds, end) = parse_cmds(&cmds_path)?;
    let gold = read_golden(&prefix.with_extension("bin"))?;
    if gold.len() as i32 != end + 1 {
        bail!("{}: {} records but END {end}", prefix.display(), gold.len());
    }
    if time_only {
        // `profile` feature: classify pass, then timing pass, then the report (docs/exact_skip_design.md)
        #[cfg(feature = "profile")]
        {
            bw_sim::prof::start(true);
            run(&t, &snap, &cmds, end, seed, None, None);
            bw_sim::prof::start(false);
            run(&t, &snap, &cmds, end, seed, None, None);
            print!("{}", bw_sim::prof::report(&format!("{} seed {seed}", prefix.display())));
            if let Ok(dir) = std::env::var("BWSIM_PROF_FRAMES") {
                let name = prefix.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                std::fs::write(Path::new(&dir).join(format!("{name}.frames")), bw_sim::prof::frames_bytes())?;
            }
        }
        let o = run(&t, &snap, &cmds, end, seed, None, None);
        println!("TIME rust frames={} sec={:.4} fps={:.1}{}", o.frames, o.secs, o.frames as f64 / o.secs, o.error.map_or(String::new(), |e| format!(" SIM ERROR frame {} code {} arg {}", e.0, e.1, e.2)));
        return Ok(o.error.is_none());
    }
    let o = run(&t, &snap, &cmds, end, seed, Some(&gold), None);
    if let Some(e) = o.error {
        println!("SIM ERROR at frame {} code {} arg {}", e.0, e.1, e.2);
    }
    match o.diverged {
        None if o.error.is_none() => {
            println!("MATCH {} races={races} seed={seed}: {} frames, {} commands, rust {:.1} fps", prefix.display(), o.frames, cmds.len(), o.frames as f64 / o.secs);
            Ok(true)
        }
        None => Ok(false),
        Some((idx, words)) => {
            let names: Vec<&str> = words.iter().map(|&k| WORD_NAMES[k]).collect();
            println!("DIVERGED {} races={races} seed={seed} at frame {idx}: words {:?}", prefix.display(), names);
            let a = (idx as i32 - 1).max(0);
            let (cpp_txt, rs_txt) = (prefix.with_extension("txt"), prefix.with_extension("rs.txt"));
            // C++ re-run (deterministic) with a text dump of frames idx-1..idx
            let out = std::process::Command::new(bench)
                .args(["--data", &data_dir.to_string_lossy(), "--map", &map.to_string_lossy(), "--races", races, "--mode", "record", "--seed", &seed.to_string(),
                    "--out", &prefix.to_string_lossy(), "--dump", &format!("{a}:{idx}")])
                .output()
                .with_context(|| format!("run {}", bench.display()))?;
            if !out.status.success() {
                bail!("bench dump failed: {}", String::from_utf8_lossy(&out.stderr));
            }
            let mut s = String::new();
            run(&t, &snap, &cmds, end.min(idx as i32), seed, None, Some((a, idx as i32, &mut s)));
            std::fs::write(&rs_txt, &s)?;
            let cpp = std::fs::read_to_string(&cpp_txt)?;
            // frame idx-1 equal? then the bug is in the step idx-1 -> idx (or its commands)
            let split = |t: &str, f: i32| -> String {
                let mut keep = false;
                let mut o = String::new();
                for l in t.lines() {
                    if l.starts_with("F ") {
                        keep = l.split(' ').nth(1).and_then(|x| x.parse::<i32>().ok()) == Some(f);
                    }
                    if keep {
                        o.push_str(l);
                        o.push('\n');
                    }
                }
                o
            };
            if a < idx as i32 {
                let (ca, ra) = (split(&cpp, a), split(&s, a));
                println!("-- frame {a} (previous): {}", if ca == ra { "dumps equal" } else { "DIFFERENT" });
                if ca != ra {
                    diff_dumps(&ca, &ra);
                }
            }
            println!("-- frame {idx}:");
            diff_dumps(&split(&cpp, idx as i32), &split(&s, idx as i32));
            println!("dumps: {} {}", cpp_txt.display(), rs_txt.display());
            Ok(false)
        }
    }
}
