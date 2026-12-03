//! `bwctl lite-tables` and `bwctl lite-fidelity`: BW-lite L1 against the exact engine (design section 6).
use crate::{lite_tables, micro};
use anyhow::Result;
use bw_lite::{Game, Theta, Tables, Unit, N, NONE};
use bw_sim::enums::{orders, unit_types as ut};
use bw_sim::game::{list, GameState};
use bw_sim::layout::*;
use bw_sim::mem::CpuMem;
use bw_sim::owned::Assets;
use bw_sim::types::*;
use bw_sim::{actions, frame, game_init};

pub fn scenario_types(s: &str) -> Vec<usize> {
    match s {
        "wraith_muta" => vec![8, 43],
        _ => vec![0, 37],
    }
}

/// One scenario game start, read from the exact engine's post-load snapshot (identical for every seed).
pub struct Init {
    pub owner: i32,
    pub ty: usize,
    pub x: i32,
    pub y: i32,
    pub hd: i32,
    pub hp: i32,
}

pub fn initial(t: &bw_sim::tables::Tables<'_>, l: &micro::Loaded) -> Vec<Init> {
    let mut g = GameState::new(CpuMem::new(), t);
    g.mem.words_mut().copy_from_slice(&l.snap);
    let mut v: Vec<(u32, Init)> = Vec::new();
    for (p, &slot) in l.slot.iter().enumerate() {
        let mut u = g.list_front(list(player::units, slot as u32));
        while u != NIL {
            let e = g.get_xy(flingy::exact_position, u);
            v.push((
                bw_sim::ids::unit_index(u as u32),
                Init { owner: p as i32, ty: g.get(unit::unit_type, u) as usize, x: e.x, y: e.y, hd: g.get(flingy::heading, u) as i32, hp: g.get(thingy::hp, u) },
            ));
            u = g.link_next(unit::player_units_link, u);
        }
    }
    v.sort_by_key(|a| a.0);
    v.into_iter().map(|a| a.1).collect()
}

pub fn make_game(inits: &[Init], types: &[usize], seed: u32) -> Game {
    let mut g = Game::new(seed);
    for (i, s) in inits.iter().enumerate() {
        let enemy = inits.iter().find(|o| o.owner != s.owner).unwrap();
        g.u[i] = Unit {
            alive: 1,
            owner: s.owner,
            ty: types.iter().position(|&t| t == s.ty).unwrap() as i32,
            x: s.x,
            y: s.y,
            hp: s.hp,
            hd: s.hd,
            gx: enemy.x >> 8,
            gy: enemy.y >> 8,
            serial: i as i32,
            ..g.u[i]
        };
    }
    g
}

#[derive(Clone, Default, Debug)]
pub struct Outcome {
    pub frames: i32,
    pub surv: [i32; 2],
    /// hp / max hp of each survivor
    pub hp_frac: Vec<f64>,
    /// survivor hp sum, fp8 (both sides)
    pub hp: i32,
}

/// One whole episode: the final state and the number of frames stepped.
pub(crate) fn play_lite(t: &Tables, th: &Theta, inits: &[Init], types: &[usize], seed: u32) -> (Game, i32) {
    let mut g = make_game(inits, types, seed);
    let mut f = 0;
    while f < micro::MAX_FRAMES {
        g.step(t, th);
        f += 1;
        if g.count(0) == 0 || g.count(1) == 0 {
            break;
        }
    }
    (g, f)
}

pub fn run_lite(t: &Tables, th: &Theta, inits: &[Init], types: &[usize], seed: u32) -> Outcome {
    let (g, f) = play_lite(t, th, inits, types, seed);
    let mut hp_frac = Vec::new();
    let mut hp = 0;
    for u in g.u.iter().take(N) {
        if u.alive != 0 {
            hp_frac.push(u.hp as f64 / t.rows[u.ty as usize].hp as f64);
            hp += u.hp;
        }
    }
    Outcome { frames: f, surv: [g.count(0), g.count(1)], hp_frac, hp }
}

pub fn run_exact(d: &bw_data::GameData, t: &bw_sim::tables::Tables<'_>, l: &micro::Loaded, seed: u32) -> Outcome {
    let r = micro::play(t, l, seed, false);
    let mut hp_frac = Vec::new();
    let mut hp_sum = 0;
    for p in 0..2 {
        for &(ty, hp) in &r.surv[p] {
            hp_frac.push(hp as f64 / d.units[ty as usize].hitpoints as f64);
            hp_sum += hp;
        }
    }
    Outcome { frames: r.frames, surv: r.survivors, hp_frac, hp: hp_sum }
}

pub(crate) fn par<T: Send, F: Fn(u32) -> T + Sync>(seeds: &[u32], f: F) -> Vec<T> {
    // BWCTL_THREADS keeps a run inside the CPU budget it declared to agent-build
    let nt = std::env::var("BWCTL_THREADS").ok().and_then(|v| v.parse().ok()).unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(10)).max(1);
    let chunk = (seeds.len() + nt - 1) / nt;
    let mut out: Vec<Vec<T>> = Vec::new();
    std::thread::scope(|sc| {
        let hs: Vec<_> = seeds.chunks(chunk).map(|c| sc.spawn(|| c.iter().map(|&s| f(s)).collect::<Vec<T>>())).collect();
        for h in hs {
            out.push(h.join().unwrap());
        }
    });
    out.into_iter().flatten().collect()
}

fn quantile(v: &[f64], q: f64) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p = q * (s.len() - 1) as f64;
    let (lo, hi) = (p.floor() as usize, p.ceil() as usize);
    s[lo] + (s[hi] - s[lo]) * (p - lo as f64)
}

/// Wasserstein-1 between two equal-size samples = mean |sorted_a - sorted_b|.
fn w1(a: &[f64], b: &[f64]) -> f64 {
    let n = 256;
    (0..n).map(|i| (quantile(a, (i as f64 + 0.5) / n as f64) - quantile(b, (i as f64 + 0.5) / n as f64)).abs()).sum::<f64>() / n as f64
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len().max(1) as f64
}

pub struct Report {
    pub rows: Vec<(String, String, bool)>,
}

pub fn compare(ex: &[Outcome], li: &[Outcome]) -> Report {
    let mut rows = Vec::new();
    let win = |o: &[Outcome]| o.iter().filter(|x| x.surv[0] > 0 && x.surv[1] == 0).count() as f64 / o.len() as f64;
    let (we, wl) = (win(ex), win(li));
    rows.push(("win rate (p0)".into(), format!("exact {:.1}%  lite {:.1}%  |d| {:.1} pp  (<= 5)", we * 100., wl * 100., (we - wl).abs() * 100.), (we - wl).abs() * 100. <= 5.0));
    for p in 0..2 {
        let a: Vec<f64> = ex.iter().map(|o| o.surv[p] as f64).collect();
        let b: Vec<f64> = li.iter().map(|o| o.surv[p] as f64).collect();
        let w = w1(&a, &b);
        rows.push((format!("survivors p{p} W1"), format!("exact mean {:.2}  lite mean {:.2}  W1 {:.2}  (<= 1.0)", mean(&a), mean(&b), w), w <= 1.0));
    }
    let fm = |o: &[Outcome]| {
        let v: Vec<f64> = o.iter().filter(|x| !x.hp_frac.is_empty()).map(|x| mean(&x.hp_frac)).collect();
        mean(&v)
    };
    let (he, hl) = (fm(ex), fm(li));
    rows.push(("survivor hp fraction".into(), format!("exact {:.3}  lite {:.3}  |d| {:.3}  (<= 0.05)", he, hl, (he - hl).abs()), (he - hl).abs() <= 0.05));
    let ta: Vec<f64> = ex.iter().map(|o| o.frames as f64).collect();
    let tb: Vec<f64> = li.iter().map(|o| o.frames as f64).collect();
    let (me, ml) = (quantile(&ta, 0.5), quantile(&tb, 0.5));
    let rel = (me - ml).abs() / me;
    rows.push(("time-to-kill median".into(), format!("exact {:.0}  lite {:.0}  rel {:.1}%  (<= 10%)", me, ml, rel * 100.), rel <= 0.10));
    let (ie, il) = (quantile(&ta, 0.75) - quantile(&ta, 0.25), quantile(&tb, 0.75) - quantile(&tb, 0.25));
    let ratio = il / ie;
    rows.push(("time-to-kill IQR ratio".into(), format!("exact {:.1}  lite {:.1}  ratio {:.2}  (in [0.8,1.25])", ie, il, ratio), (0.8..=1.25).contains(&ratio)));
    Report { rows }
}

pub fn parse_theta(s: &str) -> Theta {
    let mut th = Theta::DEFAULT;
    for kv in s.split(',').filter(|x| !x.is_empty()) {
        let (k, v) = kv.split_once('=').expect("theta k=v");
        let v: i32 = v.parse().unwrap();
        match k {
            "sep_k" => th.sep_k = v,
            "air_k" => th.air_k = v,
            "dmg_off" => th.dmg_off = v,
            "fly_off" => th.fly_off = v,
            "fly_turn8" => th.fly_turn8 = v,
            "miss" => th.miss = v,
            "retaliate" => th.retaliate = v,
            "walk_pct" => th.walk_pct = v,
            "block" => th.block = v,
            "aoe" => th.aoe = v,
            "box_find" => th.box_find = v,
            "hyst" => th.hyst = v,
            "auto_latest" => th.auto_latest = v,
            "halt_range" => th.halt_range = v,
            "aoe_r" => th.aoe_r = v,
            "hit_margin" => th.hit_margin = v,
            "bounce_off" => th.bounce_off = v,
            "bounce_first" => th.bounce_first = v,
            "block_slack" => th.block_slack = v,
            _ => panic!("unknown theta {k}"),
        }
    }
    th
}

pub fn fidelity(dir: &std::path::PathBuf, map: &std::path::PathBuf, scenario: &str, nseeds: u32, seed_from: u32, theta: &str) -> Result<bool> {
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let l = micro::load(&assets, &t, scenario)?;
    let types = scenario_types(scenario);
    let lt = lite_tables::build(&assets.data, &assets.units, &types)?;
    let th = parse_theta(theta);
    let inits = initial(&t, &l);
    let seeds: Vec<u32> = (seed_from..seed_from + nseeds).collect();
    let t0 = std::time::Instant::now();
    let ex = par(&seeds, |s| run_exact(&assets.data, &t, &l, s));
    let te = t0.elapsed().as_secs_f64();
    let t1 = std::time::Instant::now();
    let li = par(&seeds, |s| run_lite(&lt, &th, &inits, &types, s));
    let tl = t1.elapsed().as_secs_f64();
    let gf = |o: &[Outcome]| o.iter().map(|x| x.frames as f64).sum::<f64>();
    println!("scenario {scenario}, seeds {seed_from}..{} ({} seeds), theta {:?}", seed_from + nseeds - 1, nseeds, th);
    println!(
        "exact: {:.2}s ({:.0} gf/s all threads)   lite CPU: {:.3}s ({:.0} gf/s all threads)",
        te, gf(&ex) / te, tl, gf(&li) / tl
    );
    // golden subset and full set
    let mut ok = true;
    for (name, n) in [("first 64 seeds", 64usize.min(ex.len())), ("all seeds", ex.len())] {
        let rep = compare(&ex[..n], &li[..n]);
        println!("-- {name} (n = {n})");
        for (m, s, p) in &rep.rows {
            println!("  {} {:<24} {}", if *p { "PASS" } else { "FAIL" }, m, s);
            if name == "all seeds" {
                ok &= *p;
            }
        }
    }
    println!("L1 {scenario}: {}", if ok { "ALL PASS" } else { "FAILED" });
    Ok(ok)
}

// ---------------------------------------------------------------------------------------------------------------
// lite-tables: print the extracted tables and validate attack timing on the exact engine

/// Attack `dummy` with `attacker` on bw-sim; returns the fire-to-damage delays of the first shots and the mean interval.
fn exact_timing(a: &Assets, t: &bw_sim::tables::Tables<'_>, attacker: u16, dummy: u16, d: &bw_data::GameData) -> Result<(Vec<i32>, f64)> {
    let ra = &d.units[attacker as usize];
    let rd = &d.units[dummy as usize];
    let gap = ra.dim_right + 1 + rd.dim_left + 6; // ~6 px of edge distance
    let l = micro::load_with(a, t, "dummy", &|g, c, slot| {
        let u0 = game_init::create_initial_unit(g, attacker, xy(c[0], c[1]), slot[0]);
        let u1 = game_init::create_initial_unit(g, dummy, xy(c[0] + gap, c[1]), slot[1]);
        anyhow::ensure!(u0 != NIL && u1 != NIL, "dummy spawn failed");
        Ok(())
    })?;
    let mut g = GameState::new(CpuMem::new(), t);
    g.mem.words_mut().copy_from_slice(&l.snap);
    g.set0(game::lcg_rand_state, 1u32);
    let list_of = |g: &GameState<'_, CpuMem>, p: i32| g.list_front(list(player::units, p as u32));
    let (ua, ud) = (list_of(&g, l.slot[0]), list_of(&g, l.slot[1]));
    actions::action_select(&mut g, l.slot[0], &[ua]);
    let tp = g.get_xy(sprite::position, g.get(thingy::sprite, ud));
    actions::action_order(&mut g, l.slot[0], orders::AttackUnit, tp, ud, ut::None, false);
    let (mut fires, mut hits) = (Vec::new(), Vec::new());
    let (mut pc, mut ph) = (0, g.get(thingy::hp, ud) + g.get(unit::shield_points, ud));
    for f in 0..160 {
        frame::next_frame(&mut g);
        let cd = g.get(unit::ground_weapon_cooldown, ua).max(g.get(unit::air_weapon_cooldown, ua));
        let hp = g.get(thingy::hp, ud) + g.get(unit::shield_points, ud);
        if cd > pc {
            fires.push(f);
        }
        if hp < ph {
            hits.push(f);
        }
        pc = cd;
        ph = hp;
    }
    let delays: Vec<i32> = fires.iter().zip(&hits).map(|(a, b)| b - a).collect();
    let iv = if fires.len() > 1 { (fires[fires.len() - 1] - fires[0]) as f64 / (fires.len() - 1) as f64 } else { 0.0 };
    Ok((delays, iv))
}

pub fn tables_cmd(dir: &std::path::PathBuf, map: &std::path::PathBuf) -> Result<bool> {
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let d = &assets.data;
    let types = [8usize, 43, 0, 37];
    let lt = lite_tables::build(d, &assets.units, &types)?;
    print!("{}", lite_tables::describe(&lt, types.len()));
    for &ty in &types {
        println!("map-table acq {} sight {} (data acq {})", assets.units[ty].target_acquisition_range, assets.units[ty].sight_range, d.units[ty].target_acquisition_range);
    }
    for &ty in &types {
        for (i, wid) in [assets.units[ty].ground_weapon, assets.units[ty].air_weapon].iter().enumerate() {
            let wid = *wid as usize;
            if wid < d.weapons.len() && wid != 130 {
                let w = &d.weapons[wid];
                let f = &d.flingy[w.flingy as usize];
                println!("unit {ty} w{i}: bullet_type {} fwd {} up {} lifetime {} | flingy top {} acc {} halt {} turn {} mt {}", w.bullet_type, w.forward_offset, w.upward_offset, w.lifetime, f.top_speed, f.acceleration, f.halt_distance, f.turn_rate, f.movement_type);
            }
        }
    }
    println!("\nattack timing check on bw-sim (dummy target ~6 px away; delay = damage frame - cooldown-set frame):");
    let mut ok = true;
    // (attacker, dummy, air weapon?)
    let cases = [(8u16, ut::Zerg_Hatchery, false), (8, ut::Zerg_Overlord, true), (43, ut::Zerg_Hatchery, false), (43, ut::Zerg_Overlord, true), (0, ut::Zerg_Hatchery, false), (0, ut::Zerg_Overlord, true), (37, ut::Zerg_Hatchery, false)];
    for (a, dm, air) in cases {
        let i = types.iter().position(|&x| x == a as usize).unwrap();
        let w = lt.rows[i].w[air as usize];
        let (delays, iv) = exact_timing(&assets, &t, a, dm, d)?;
        let flight = match w.kind {
            bw_lite::WK_FLY | bw_lite::WK_BOUNCE => w.t_init + bw_lite::flight_frames(&w, bw_lite::bullet_need(&w, (assets.units[a as usize].dim_left + assets.units[a as usize].dim_right + 1) / 2, 6 + assets.units[a as usize].dim_right + 1 - (assets.units[a as usize].dim_left + assets.units[a as usize].dim_right + 1) / 2, bw_lite::Theta::DEFAULT.hit_margin)),
            bw_lite::WK_APPEAR => w.t_init,
            _ => 0,
        };
        let want = w.t_dmg + flight;
        let first = delays.first().copied().unwrap_or(-99);
        let good = (first - want).abs() <= 1 && (iv - (w.cooldown as f64 + 0.5)).abs() <= 0.5;
        ok &= good;
        println!(
            "  {} unit {:>2} vs {:<3} {}: exact first delay {:>2} (all {:?}) lite t_dmg {}+flight {} = {}  interval exact {:.2} want {:.1}",
            if good { "PASS" } else { "FAIL" }, a, if air { "air" } else { "gnd" }, if air { "(air weapon)" } else { "(gnd weapon)" },
            first, &delays[..delays.len().min(4)], w.t_dmg, flight, want, iv, w.cooldown as f64 + 0.5
        );
    }
    Ok(ok)
}

#[allow(dead_code)]
pub fn _unused() -> i32 {
    NONE
}

/// Alive counts per side every `every` frames, exact vs lite, averaged over seeds 1..=n (calibration aid).
pub fn curve(dir: &std::path::PathBuf, map: &std::path::PathBuf, scenario: &str, n: u32, every: usize, theta: &str) -> Result<()> {
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let l = micro::load(&assets, &t, scenario)?;
    let types = scenario_types(scenario);
    let lt = lite_tables::build(&assets.data, &assets.units, &types)?;
    let th = parse_theta(theta);
    let inits = initial(&t, &l);
    let len = 400usize;
    let mut ex = vec![[0f64; 2]; len];
    let mut li = vec![[0f64; 2]; len];
    for seed in 1..=n {
        let r = micro::play(&t, &l, seed, true);
        let (w, nf) = r.trace.unwrap();
        let mut p = 0;
        let rec = bw_sim::oracle::REC_WORDS;
        let mut last = [0f64; 2];
        for i in 0..len {
            if i < nf as usize {
                let k = w[p + 4] as usize;
                let mut c = [0f64; 2];
                for q in 0..k {
                    let o = w[p + 5 + q * rec + 2];
                    let hp = w[p + 5 + q * rec + 10];
                    if hp > 0 {
                        c[if o == l.slot[0] { 0 } else { 1 }] += 1.0;
                    }
                }
                last = c;
                p += 5 + k * rec;
            }
            ex[i][0] += last[0];
            ex[i][1] += last[1];
        }
        let mut g = make_game(&inits, &types, seed);
        for i in 0..len {
            if i > 0 {
                g.step(&lt, &th);
            }
            li[i][0] += g.count(0) as f64;
            li[i][1] += g.count(1) as f64;
        }
    }
    println!("frame  exact(p0,p1)   lite(p0,p1)");
    for i in (0..len).step_by(every) {
        println!("{:>4}  {:>5.1} {:>5.1}   {:>5.1} {:>5.1}", i, ex[i][0] / n as f64, ex[i][1] / n as f64, li[i][0] / n as f64, li[i][1] / n as f64);
    }
    Ok(())
}


/// Unclamped normalized deviation of the section 6 metrics (sum of |d|/threshold); the fitter minimizes this.
fn loss(ex: &[Outcome], li: &[Outcome]) -> f64 {
    let rep = compare_raw(ex, li);
    rep.iter().sum()
}

fn compare_raw(ex: &[Outcome], li: &[Outcome]) -> Vec<f64> {
    let win = |o: &[Outcome]| o.iter().filter(|x| x.surv[0] > 0 && x.surv[1] == 0).count() as f64 / o.len() as f64;
    let mut v = vec![(win(ex) - win(li)).abs() * 100. / 5.0];
    for p in 0..2 {
        let a: Vec<f64> = ex.iter().map(|o| o.surv[p] as f64).collect();
        let b: Vec<f64> = li.iter().map(|o| o.surv[p] as f64).collect();
        v.push(w1(&a, &b) / 1.0);
    }
    let fm = |o: &[Outcome]| mean(&o.iter().filter(|x| !x.hp_frac.is_empty()).map(|x| mean(&x.hp_frac)).collect::<Vec<_>>());
    v.push((fm(ex) - fm(li)).abs() / 0.05);
    let ta: Vec<f64> = ex.iter().map(|o| o.frames as f64).collect();
    let tb: Vec<f64> = li.iter().map(|o| o.frames as f64).collect();
    v.push((quantile(&ta, 0.5) - quantile(&tb, 0.5)).abs() / quantile(&ta, 0.5) / 0.10);
    let r = (quantile(&tb, 0.75) - quantile(&tb, 0.25)) / (quantile(&ta, 0.75) - quantile(&ta, 0.25));
    v.push(if r < 0.8 { (0.8 - r) / 0.2 } else if r > 1.25 { (r - 1.25) / 0.25 } else { 0.0 });
    v
}

/// Coordinate descent on theta over both scenarios, fitted on seeds `from..from+n` only.
pub fn fit(dir: &std::path::PathBuf, map: &std::path::PathBuf, from: u32, n: u32, start: &str) -> Result<()> {
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let seeds: Vec<u32> = (from..from + n).collect();
    struct Sc {
        types: Vec<usize>,
        lt: Tables,
        inits: Vec<Init>,
        ex: Vec<Outcome>,
    }
    let mut scs = Vec::new();
    for name in ["wraith_muta", "mvz"] {
        let l = micro::load(&assets, &t, name)?;
        let types = scenario_types(name);
        let lt = lite_tables::build(&assets.data, &assets.units, &types)?;
        let inits = initial(&t, &l);
        let ex = par(&seeds, |s| run_exact(&assets.data, &t, &l, s));
        scs.push(Sc { types, lt, inits, ex });
    }
    let eval = |th: &Theta| -> f64 {
        scs.iter().map(|sc| loss(&sc.ex, &par(&seeds, |s| run_lite(&sc.lt, th, &sc.inits, &sc.types, s)))).sum()
    };
    let mut th = parse_theta(start);
    // (name, lo, hi, step)
    let space: [(&str, i32, i32, i32); 6] = [
        ("sep_k", 0, 256, 20), ("walk_pct", 50, 100, 5), ("block_slack", 0, 8, 1), ("hit_margin", 0, 6, 1), ("fly_turn8", 2, 8, 1), ("retaliate", 0, 1, 1),
    ];
    let get = |th: &Theta, k: &str| match k {
        "sep_k" => th.sep_k, "walk_pct" => th.walk_pct, "block_slack" => th.block_slack, "fly_off" => th.fly_off,
        "bounce_off" => th.bounce_off, "hit_margin" => th.hit_margin, "dmg_off" => th.dmg_off, "fly_turn8" => th.fly_turn8,
        _ => th.retaliate,
    };
    let set = |th: &mut Theta, k: &str, v: i32| match k {
        "sep_k" => th.sep_k = v, "walk_pct" => th.walk_pct = v, "block_slack" => th.block_slack = v, "fly_off" => th.fly_off = v,
        "bounce_off" => th.bounce_off = v, "hit_margin" => th.hit_margin = v, "dmg_off" => th.dmg_off = v, "fly_turn8" => th.fly_turn8 = v,
        _ => th.retaliate = v,
    };
    let mut best = eval(&th);
    println!("fit on seeds {from}..{}: start loss {best:.3}", from + n - 1);
    for pass in 0..3 {
        let mut improved = false;
        for (k, lo, hi, step) in space {
            let cur = get(&th, k);
            let mut v = lo;
            while v <= hi {
                if v != cur {
                    let mut c = th;
                    set(&mut c, k, v);
                    let l = eval(&c);
                    if l < best - 1e-9 {
                        best = l;
                        th = c;
                        improved = true;
                    }
                }
                v += step;
            }
        }
        println!("pass {pass}: loss {best:.3} theta {:?}", th);
        if !improved {
            break;
        }
    }
    println!("FITTED {:?}", th);
    Ok(())
}

/// State injection (design section 6): at every `every`-th frame of the exact run, build a lite game from the exact
/// per-unit records, step lite `every` frames, and diff positions and hp against the exact run `every` frames later.
/// Position error without hp error points at movement (air repulse / stacking); hp error with matching positions
/// points at the damage chain.
pub fn inject(dir: &std::path::PathBuf, map: &std::path::PathBuf, scenario: &str, seeds: u32, every: usize, theta: &str) -> Result<()> {
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let l = micro::load(&assets, &t, scenario)?;
    let types = scenario_types(scenario);
    let lt = lite_tables::build(&assets.data, &assets.units, &types)?;
    let th = parse_theta(theta);
    let rec = bw_sim::oracle::REC_WORDS;
    // per window index: sums
    let nwin = 40usize;
    let mut pos_err = vec![0f64; nwin];
    let mut hp_err = vec![0f64; nwin];
    let mut dmg_ex = vec![0f64; nwin];
    let mut dmg_li = vec![0f64; nwin];
    let mut cnt = vec![0f64; nwin];
    let mut pos_by_type = [[0f64; 2]; 2];
    for seed in 1..=seeds {
        let r = micro::play(&t, &l, seed, true);
        let (w, nf) = r.trace.unwrap();
        // index frames
        let mut off = Vec::new();
        let mut p = 0usize;
        for _ in 0..nf {
            off.push(p);
            p += 5 + w[p + 4] as usize * rec;
        }
        let units_at = |fi: usize| -> Vec<&[i32]> {
            let p = off[fi];
            (0..w[p + 4] as usize).map(|q| &w[p + 5 + q * rec..p + 5 + (q + 1) * rec]).collect()
        };
        let first = units_at(0);
        let mut ids: Vec<i32> = first.iter().map(|u| u[0]).collect();
        ids.sort();
        let lane_of = |idx: i32| ids.iter().position(|&x| x == idx);
        let goal = |owner: i32| -> (i32, i32) {
            let e = first.iter().filter(|u| u[2] != owner).min_by_key(|u| u[0]).unwrap();
            (e[5] >> 8, e[6] >> 8)
        };
        let mut k = every;
        let mut wi = 0;
        while k + every < nf as usize && wi < nwin {
            let now = units_at(k);
            let mut g = Game::new(seed);
            g.frame = k as i32;
            for u in &now {
                let lane = lane_of(u[0]).unwrap();
                let side = if u[2] == l.slot[0] { 0 } else { 1 };
                let enemy = if u[2] == l.slot[0] { l.slot[1] } else { l.slot[0] };
                let (gx, gy) = goal(u[2]);
                let _ = enemy;
                let tgt = if u[12] == 10 && u[25] >= 0 { lane_of(u[25]).map_or(NONE, |x| x as i32) } else { NONE };
                g.u[lane] = Unit {
                    alive: 1, owner: side, ty: types.iter().position(|&x| x == u[1] as usize).unwrap() as i32,
                    x: u[5], y: u[6], hp: u[10], sh: 0, sp: u[24], hd: u[9],
                    mode: if u[12] == 10 { 1 } else { 0 }, tgt, auto: NONE, gx, gy,
                    nfire: k as i32 + u[15].max(u[16]), lock: 0, hdue: [-1; 2], htgt: [NONE; 2], hprev: [NONE; 2], hsrc: NONE, dead_f: -1,
                    serial: lane as i32, mtimer: u[14], ..g.u[lane]
                };
            }
            let before: Vec<(i32, i32)> = (0..N).map(|i| (g.u[i].alive, g.u[i].hp)).collect();
            for _ in 0..every {
                g.step(&lt, &th);
            }
            let later = units_at(k + every);
            let (mut de, mut dl) = (0f64, 0f64);
            for u in &now {
                let lane = lane_of(u[0]).unwrap();
                let after_ex = later.iter().find(|x| x[0] == u[0]);
                let hp_ex = after_ex.map_or(0, |x| x[10]);
                de += (u[10] - hp_ex) as f64 / 256.0;
                dl += (before[lane].1 - g.u[lane].hp.max(0)) as f64 / 256.0;
                if let Some(x) = after_ex {
                    let gl = &g.u[lane];
                    if gl.alive != 0 {
                        let pe = xy_len_f((x[5] - gl.x) as f64 / 256.0, (x[6] - gl.y) as f64 / 256.0);
                        pos_err[wi] += pe;
                        hp_err[wi] += ((x[10] - gl.hp) as f64 / 256.0).abs();
                        cnt[wi] += 1.0;
                        let ty = if u[1] == 8 || u[1] == 0 { 0 } else { 1 };
                        pos_by_type[ty][0] += pe;
                        pos_by_type[ty][1] += 1.0;
                    }
                }
            }
            dmg_ex[wi] += de;
            dmg_li[wi] += dl;
            k += every;
            wi += 1;
        }
    }
    println!("state injection, {scenario}, {seeds} seeds, window {every} frames (inject exact state, step lite, compare exact {every} frames later)");
    println!("window  frames      mean pos err (px)  mean |hp err|  damage dealt: exact  lite  (lite/exact)");
    let (mut te, mut tl) = (0.0, 0.0);
    for i in 0..nwin {
        if cnt[i] > 0.0 {
            te += dmg_ex[i];
            tl += dmg_li[i];
            println!("{:>4}  {:>5}-{:<5}  {:>8.1}          {:>8.1}      {:>9.0} {:>8.0}  {:.2}", i, (i + 1) * every, (i + 2) * every, pos_err[i] / cnt[i], hp_err[i] / cnt[i], dmg_ex[i], dmg_li[i], dmg_li[i] / dmg_ex[i].max(1.0));
        }
    }
    println!("overall damage lite/exact {:.3}; mean pos err by side-type: wraith/marine {:.1} px, muta/zergling {:.1} px", tl / te, pos_by_type[0][0] / pos_by_type[0][1].max(1.0), pos_by_type[1][0] / pos_by_type[1][1].max(1.0));
    Ok(())
}

fn xy_len_f(x: f64, y: f64) -> f64 {
    (x * x + y * y).sqrt()
}

/// How exact units choose targets: for every unit in AttackUnit at every frame, the rank of its target among the
/// enemies sorted by center distance (0 = nearest). Histogram per unit type.
pub fn target_ranks(dir: &std::path::PathBuf, map: &std::path::PathBuf, scenario: &str, seeds: u32, theta: &str) -> Result<()> {
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let l = micro::load(&assets, &t, scenario)?;
    let rec = bw_sim::oracle::REC_WORDS;
    let mut hist = std::collections::BTreeMap::<(i32, usize), u64>::new();
    let mut ra_ex = std::collections::BTreeMap::<(i32, usize), u64>::new();
    let mut sw_ex = std::collections::BTreeMap::<i32, (u64, u64, u64)>::new(); // (switches, unit-frames, switches while old target alive)
    let mut in_range_hist = std::collections::BTreeMap::<(i32, bool), u64>::new();
    for seed in 1..=seeds {
        let r = micro::play(&t, &l, seed, true);
        let (w, nf) = r.trace.unwrap();
        let mut p = 0usize;
        let mut prev: std::collections::HashMap<i32, i32> = Default::default();
        for _ in 0..nf {
            let n = w[p + 4] as usize;
            let us: Vec<&[i32]> = (0..n).map(|q| &w[p + 5 + q * rec..p + 5 + (q + 1) * rec]).collect();
            let alive: std::collections::HashSet<i32> = us.iter().map(|u| u[0]).collect();
            for u in &us {
                if u[12] == 10 && u[25] >= 0 {
                    let e = sw_ex.entry(u[1]).or_default();
                    e.1 += 1;
                    if let Some(&pt) = prev.get(&u[0]) {
                        if pt != u[25] {
                            e.0 += 1;
                            if alive.contains(&pt) {
                                e.2 += 1;
                            } else {
                                let mut en: Vec<(i32, i32)> = us.iter().filter(|o| o[2] != u[2]).map(|o| (bw_lite::xy_length((o[5] - u[5]) >> 8, (o[6] - u[6]) >> 8), o[0])).collect();
                                en.sort();
                                if let Some(rk) = en.iter().position(|x| x.1 == u[25]) {
                                    *ra_ex.entry((u[1], rk.min(4))).or_default() += 1;
                                }
                            }
                        }
                    }
                    prev.insert(u[0], u[25]);
                }
            }
            for u in &us {
                if u[12] == 10 && u[25] >= 0 {
                    let mut en: Vec<(i32, i32)> = us.iter().filter(|o| o[2] != u[2]).map(|o| (bw_lite::xy_length((o[5] - u[5]) >> 8, (o[6] - u[6]) >> 8), o[0])).collect();
                    en.sort();
                    if let Some(rk) = en.iter().position(|e| e.1 == u[25]) {
                        *hist.entry((u[1], rk.min(6))).or_default() += 1;
                        // is the nearest enemy within the unit's weapon range (edge distance approximated by center - 40)?
                        *in_range_hist.entry((u[1], en[0].0 < 160)).or_default() += 1;
                    }
                }
            }
            p += 5 + n * rec;
        }
    }
    // the same statistic on lite
    let types = scenario_types(scenario);
    let lt = lite_tables::build(&assets.data, &assets.units, &types)?;
    let inits = initial(&t, &l);
    let th = parse_theta(theta);
    let mut lh = std::collections::BTreeMap::<(usize, usize), u64>::new();
    let mut sw_li = std::collections::BTreeMap::<usize, (u64, u64, u64)>::new();
    let mut ra_li = std::collections::BTreeMap::<(usize, usize), u64>::new();
    let mut path_li = std::collections::BTreeMap::<(usize, i32, usize), u64>::new();
    for seed in 1..=seeds {
        let mut g = make_game(&inits, &types, seed);
        let mut prev = [NONE; N];
        for _ in 0..micro::MAX_FRAMES {
            g.step(&lt, &th);
            for (i, u) in g.u.iter().enumerate() {
                if u.alive != 0 && u.mode == 1 && u.tgt >= 0 {
                    let e = sw_li.entry(u.ty as usize).or_default();
                    e.1 += 1;
                    if prev[i] != NONE && prev[i] != u.tgt {
                        e.0 += 1;
                        if g.u[prev[i] as usize].alive != 0 {
                            e.2 += 1;
                        } else {
                            let mut en: Vec<(i32, i32)> = g.u.iter().enumerate().filter(|(_, o)| o.alive != 0 && o.owner != u.owner).map(|(k, o)| (bw_lite::xy_length((o.x - u.x) >> 8, (o.y - u.y) >> 8), k as i32)).collect();
                            en.sort();
                            if let Some(rk) = en.iter().position(|x| x.1 == u.tgt) {
                                *ra_li.entry((u.ty as usize, rk.min(4))).or_default() += 1;
                                *path_li.entry((u.ty as usize, u.path, rk.min(4))).or_default() += 1;
                            }
                        }
                    }
                    prev[i] = u.tgt;
                }
            }
            for u in g.u.iter() {
                if u.alive != 0 && u.mode == 1 && u.tgt >= 0 {
                    let mut en: Vec<(i32, i32)> = g.u.iter().enumerate().filter(|(_, o)| o.alive != 0 && o.owner != u.owner).map(|(i, o)| (bw_lite::xy_length((o.x - u.x) >> 8, (o.y - u.y) >> 8), i as i32)).collect();
                    en.sort();
                    if let Some(rk) = en.iter().position(|e| e.1 == u.tgt) {
                        *lh.entry((u.ty as usize, rk.min(6))).or_default() += 1;
                    }
                }
            }
            if g.count(0) == 0 || g.count(1) == 0 {
                break;
            }
        }
    }
    for (i, ty) in types.iter().enumerate() {
        let row: Vec<u64> = (0..7).map(|k| lh.get(&(i, k)).copied().unwrap_or(0)).collect();
        let tot = row.iter().sum::<u64>().max(1) as f64;
        println!("LITE  type {ty:>2}: {:?}  ({:.0}% nearest)", row, row[0] as f64 / tot * 100.0);
    }
    for (ty, e) in &sw_ex {
        println!("EXACT type {ty:>2}: target switches {} over {} attack unit-frames ({:.2}/100f), {} while the old target was alive", e.0, e.1, e.0 as f64 / e.1 as f64 * 100.0, e.2);
    }
    for (i, e) in &sw_li {
        println!("LITE  type {:>2}: target switches {} over {} attack unit-frames ({:.2}/100f), {} while the old target was alive", types[*i], e.0, e.1, e.0 as f64 / e.1 as f64 * 100.0, e.2);
    }
    for ty in [8, 43, 0, 37] {
        let r: Vec<u64> = (0..5).map(|k| ra_ex.get(&(ty, k)).copied().unwrap_or(0)).collect();
        if r.iter().sum::<u64>() > 0 {
            println!("EXACT type {ty:>2}: rank of the new target right after the old one died (0..4+): {:?}", r);
        }
    }
    for (i, ty) in types.iter().enumerate() {
        let r: Vec<u64> = (0..5).map(|k| ra_li.get(&(i, k)).copied().unwrap_or(0)).collect();
        println!("LITE  type {ty:>2}: rank of the new target right after the old one died (0..4+): {:?}", r);
    }
    for ((ty, path, rk), n) in &path_li {
        println!("LITE type {} path {} (1 amove-auto, 2 amove-scan, 3 reacq-auto, 4 reacq-nearest) rank {}: {}", types[*ty], path, rk, n);
    }
    println!("rank of the exact target among enemies by center distance (type: count per rank 0..6+)");
    for ty in [8, 43, 0, 37] {
        let row: Vec<u64> = (0..7).map(|k| hist.get(&(ty, k)).copied().unwrap_or(0)).collect();
        if row.iter().sum::<u64>() > 0 {
            let tot = row.iter().sum::<u64>() as f64;
            println!("type {ty:>2}: {:?}  ({:.0}% nearest)", row, row[0] as f64 / tot * 100.0);
        }
    }
    Ok(())
}

/// Free-run drift: per-frame mean position error of units alive in both runs (matched by slot), plus the mean
/// distance from a unit to its nearest same-side neighbour (small = stacking) in exact and lite.
pub fn drift(dir: &std::path::PathBuf, map: &std::path::PathBuf, scenario: &str, seeds: u32, theta: &str) -> Result<()> {
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let l = micro::load(&assets, &t, scenario)?;
    let types = scenario_types(scenario);
    let lt = lite_tables::build(&assets.data, &assets.units, &types)?;
    let th = parse_theta(theta);
    let inits = initial(&t, &l);
    let rec = bw_sim::oracle::REC_WORDS;
    let step = 20usize;
    let nb = 20usize;
    let mut err = vec![(0f64, 0f64); nb];
    let mut nn_ex = vec![(0f64, 0f64); nb];
    let mut nn_li = vec![(0f64, 0f64); nb];
    for seed in 1..=seeds {
        let r = micro::play(&t, &l, seed, true);
        let (w, nf) = r.trace.unwrap();
        let mut off = Vec::new();
        let mut p = 0usize;
        for _ in 0..nf {
            off.push(p);
            p += 5 + w[p + 4] as usize * rec;
        }
        let mut ids: Vec<i32> = { let p = off[0]; (0..w[p + 4] as usize).map(|q| w[p + 5 + q * rec]).collect() };
        ids.sort();
        let mut g = make_game(&inits, &types, seed);
        for f in 0..(nb * step).min(nf as usize) {
            if f > 0 {
                g.step(&lt, &th);
            }
            if f % step != 0 {
                continue;
            }
            let b = f / step;
            let p = off[f];
            let us: Vec<&[i32]> = (0..w[p + 4] as usize).map(|q| &w[p + 5 + q * rec..p + 5 + (q + 1) * rec]).collect();
            for u in &us {
                let lane = ids.iter().position(|&x| x == u[0]).unwrap();
                let lu = &g.u[lane];
                if lu.alive != 0 {
                    let d = (((u[5] - lu.x) as f64 / 256.0).powi(2) + ((u[6] - lu.y) as f64 / 256.0).powi(2)).sqrt();
                    err[b].0 += d;
                    err[b].1 += 1.0;
                }
                // nearest same-side neighbour
                let nn = us.iter().filter(|o| o[2] == u[2] && o[0] != u[0]).map(|o| (((u[5] - o[5]) as f64 / 256.0).powi(2) + ((u[6] - o[6]) as f64 / 256.0).powi(2)).sqrt()).fold(f64::MAX, f64::min);
                if nn < 1e9 {
                    nn_ex[b].0 += nn;
                    nn_ex[b].1 += 1.0;
                }
                if lu.alive != 0 {
                    let nl = g.u.iter().enumerate().filter(|(i, o)| *i != lane && o.alive != 0 && o.owner == lu.owner).map(|(_, o)| (((lu.x - o.x) as f64 / 256.0).powi(2) + ((lu.y - o.y) as f64 / 256.0).powi(2)).sqrt()).fold(f64::MAX, f64::min);
                    if nl < 1e9 {
                        nn_li[b].0 += nl;
                        nn_li[b].1 += 1.0;
                    }
                }
            }
        }
    }
    println!("free-run drift on {scenario} ({seeds} seeds): frame | mean pos err (px) | nearest same-side neighbour distance exact / lite (px)");
    for b in 0..nb {
        if err[b].1 > 0.0 {
            println!("{:>5} | {:>6.1} | {:>6.1} / {:>6.1}", b * step, err[b].0 / err[b].1, nn_ex[b].0 / nn_ex[b].1.max(1.0), nn_li[b].0 / nn_li[b].1.max(1.0));
        }
    }
    Ok(())
}

/// After a kill: does the unit hold an auto target when it reacquires, and does it pick it? Read straight from the
/// exact engine's unit fields every frame (auto_target_unit, order_target_unit), diffed against lite's `auto`/`tgt`.
pub fn auto_events(dir: &std::path::PathBuf, map: &std::path::PathBuf, scenario: &str, seeds: u32) -> Result<()> {
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let l = micro::load(&assets, &t, scenario)?;
    let types = scenario_types(scenario);
    let lt = lite_tables::build(&assets.data, &assets.units, &types)?;
    let inits = initial(&t, &l);
    let th = Theta::DEFAULT;
    let th = if let Ok(v) = std::env::var("LITE_THETA") { parse_theta(&v) } else { th };
    // (type) -> [events, auto held, picked auto, picked nearest]
    let mut ex: std::collections::BTreeMap<i32, [u64; 5]> = Default::default();
    let mut li: std::collections::BTreeMap<i32, [u64; 5]> = Default::default();
    // per-frame auto-target state: type -> [unit-frames in AttackUnit, auto set, rank 0, rank 1, rank 2, rank 3+]
    let mut ax: std::collections::BTreeMap<i32, [u64; 6]> = Default::default();
    let mut al: std::collections::BTreeMap<i32, [u64; 6]> = Default::default();
    let mut win_x = [(0f64, 0f64); 10];
    let mut win_l = [(0f64, 0f64); 10];
    let mut dx: std::collections::BTreeMap<i32, (f64, f64)> = Default::default();
    let mut dl: std::collections::BTreeMap<i32, (f64, f64)> = Default::default();
    for seed in 1..=seeds {
        // ---- exact
        let mut g = GameState::new(CpuMem::new(), &t);
        g.mem.words_mut().copy_from_slice(&l.snap);
        g.sc = bw_sim::game::Scratch::default();
        g.set0(game::lcg_rand_state, seed);
        for p in 0..2usize {
            let mut us = Vec::new();
            let mut u = g.list_front(list(player::units, l.slot[p] as u32));
            while u != NIL {
                us.push(u);
                u = g.link_next(unit::player_units_link, u);
            }
            us.sort_by_key(|&u| bw_sim::ids::unit_index(u as u32));
            let enemy = {
                let mut v = Vec::new();
                let mut u = g.list_front(list(player::units, l.slot[1 - p] as u32));
                while u != NIL {
                    v.push(u);
                    u = g.link_next(unit::player_units_link, u);
                }
                v.sort_by_key(|&u| bw_sim::ids::unit_index(u as u32));
                v[0]
            };
            let tgt = g.get_xy(sprite::position, g.get(thingy::sprite, enemy));
            actions::action_select(&mut g, l.slot[p], &us);
            actions::action_order(&mut g, l.slot[p], orders::AttackMove, tgt, NIL, ut::None, false);
        }
        let mut prev: std::collections::HashMap<UnitId, (UnitId, UnitId)> = Default::default(); // unit -> (order target, auto) of the previous frame
        let mut fx = 0usize;
        for _ in 0..micro::MAX_FRAMES {
            fx += 1;
            frame::next_frame(&mut g);
            let mut alive: std::collections::HashSet<UnitId> = Default::default();
            let mut all: Vec<UnitId> = Vec::new();
            for p in 0..2usize {
                let mut u = g.list_front(list(player::units, l.slot[p] as u32));
                while u != NIL {
                    if g.get(thingy::hp, u) > 0 {
                        alive.insert(u);
                        all.push(u);
                    }
                    u = g.link_next(unit::player_units_link, u);
                }
            }
            for &u in &all {
                let tg = g.get(unit::order_target_unit, u);
                let au = g.get(unit::auto_target_unit, u);
                let ord = g.get(unit::order_type, u);
                if ord == 10 && tg != NIL && alive.contains(&tg) {
                    let a = g.get_xy(flingy::exact_position, u);
                    let b = g.get_xy(flingy::exact_position, tg);
                    let d = dx.entry(g.get(unit::unit_type, u) as i32).or_default();
                    d.0 += bw_lite::xy_length((a.x - b.x) >> 8, (a.y - b.y) >> 8) as f64;
                    d.1 += 1.0;
                    if g.get(unit::unit_type, u) as i32 == 43 {
                        let w = &mut win_x[(fx / 40).min(9)];
                        w.0 += bw_lite::xy_length((a.x - b.x) >> 8, (a.y - b.y) >> 8) as f64;
                        w.1 += 1.0;
                    }
                }
                if ord == 10 {
                    let e = ax.entry(g.get(unit::unit_type, u) as i32).or_default();
                    e[0] += 1;
                    if au != NIL && alive.contains(&au) {
                        e[1] += 1;
                        let pos = g.get_xy(flingy::exact_position, u);
                        let me_owner = g.get(unit::owner, u);
                        let mut en: Vec<(i32, UnitId)> = all.iter().filter(|&&o| g.get(unit::owner, o) != me_owner).map(|&o| { let q = g.get_xy(flingy::exact_position, o); (bw_lite::xy_length((q.x - pos.x) >> 8, (q.y - pos.y) >> 8), o) }).collect();
                        en.sort();
                        let rk = en.iter().position(|x| x.1 == au).unwrap_or(9);
                        e[2 + rk.min(3)] += 1;
                    }
                }
                if let Some(&(pt, pa)) = prev.get(&u) {
                    if pt != NIL && !alive.contains(&pt) && ord == 10 && tg != NIL && tg != pt {
                        let e = ex.entry(g.get(unit::unit_type, u) as i32).or_default();
                        e[0] += 1;
                        if pa != NIL {
                            e[1] += 1;
                            if tg == pa {
                                e[2] += 1;
                            }
                        }
                        // nearest enemy?
                        let pos = g.get_xy(flingy::exact_position, u);
                        let me_owner = g.get(unit::owner, u);
                        let near = all.iter().filter(|&&o| g.get(unit::owner, o) != me_owner).min_by_key(|&&o| {
                            let q = g.get_xy(flingy::exact_position, o);
                            bw_lite::xy_length((q.x - pos.x) >> 8, (q.y - pos.y) >> 8)
                        });
                        if near == Some(&tg) {
                            e[3] += 1;
                        }
                    }
                }
                prev.insert(u, (tg, au));
            }
            let (c0, c1) = (all.iter().filter(|&&u| g.get(unit::owner, u) as i32 == l.slot[0]).count(), all.iter().filter(|&&u| g.get(unit::owner, u) as i32 == l.slot[1]).count());
            if c0 == 0 || c1 == 0 {
                break;
            }
        }
        // ---- lite
        let mut gl = make_game(&inits, &types, seed);
        let mut prevl = [(NONE, NONE); N];
        let mut fl = 0usize;
        for _ in 0..micro::MAX_FRAMES {
            fl += 1;
            let before = gl.u;
            gl.step(&lt, &th);
            for i in 0..N {
                let u = &gl.u[i];
                if u.alive == 0 {
                    continue;
                }
                if u.mode == 1 && u.tgt >= 0 && gl.u[u.tgt as usize].alive != 0 {
                    let o = &gl.u[u.tgt as usize];
                    let d = dl.entry(types[u.ty as usize] as i32).or_default();
                    d.0 += bw_lite::xy_length((u.x - o.x) >> 8, (u.y - o.y) >> 8) as f64;
                    d.1 += 1.0;
                    if types[u.ty as usize] == 43 {
                        let w = &mut win_l[(fl / 40).min(9)];
                        w.0 += bw_lite::xy_length((u.x - o.x) >> 8, (u.y - o.y) >> 8) as f64;
                        w.1 += 1.0;
                    }
                }
                if u.mode == 1 {
                    let e = al.entry(types[u.ty as usize] as i32).or_default();
                    e[0] += 1;
                    if u.auto >= 0 && gl.u[u.auto as usize].alive != 0 {
                        e[1] += 1;
                        let mut en: Vec<(i32, usize)> = (0..N).filter(|&o| gl.u[o].alive != 0 && gl.u[o].owner != u.owner).map(|o| (bw_lite::xy_length((gl.u[o].x - u.x) >> 8, (gl.u[o].y - u.y) >> 8), o)).collect();
                        en.sort();
                        let rk = en.iter().position(|x| x.1 == u.auto as usize).unwrap_or(9);
                        e[2 + rk.min(3)] += 1;
                    }
                }
                let (pt, pa) = prevl[i];
                if pt >= 0 && gl.u[pt as usize].alive == 0 && u.mode == 1 && u.tgt >= 0 && u.tgt != pt {
                    let e = li.entry(types[u.ty as usize] as i32).or_default();
                    e[0] += 1;
                    if pa >= 0 {
                        e[1] += 1;
                        if u.tgt == pa {
                            e[2] += 1;
                        }
                    }
                    let near = (0..N).filter(|&o| gl.u[o].alive != 0 && gl.u[o].owner != u.owner).min_by_key(|&o| bw_lite::xy_length((gl.u[o].x - u.x) >> 8, (gl.u[o].y - u.y) >> 8));
                    if near == Some(u.tgt as usize) {
                        e[3] += 1;
                    }
                }
                prevl[i] = (u.tgt, before[i].auto);
            }
            if gl.count(0) == 0 || gl.count(1) == 0 {
                break;
            }
        }
    }
    println!("muta mean distance to target by 40-frame window: exact {:?}", win_x.iter().map(|w| (w.0 / w.1.max(1.0)) as i32).collect::<Vec<_>>());
    println!("muta mean distance to target by 40-frame window: lite  {:?}", win_l.iter().map(|w| (w.0 / w.1.max(1.0)) as i32).collect::<Vec<_>>());
    for (name, m) in [("EXACT", &dx), ("LITE ", &dl)] {
        for (ty, d) in m {
            println!("{name} type {ty:>2}: mean center distance to its target while attacking: {:.1} px", d.0 / d.1);
        }
    }
    for (name, m) in [("EXACT", &ax), ("LITE ", &al)] {
        for (ty, e) in m {
            println!("{name} type {ty:>2}: per frame in attack: auto set {:.0}% ; its rank by distance 0/1/2/3+ = {:?}", e[1] as f64 / e[0].max(1) as f64 * 100.0, &e[2..]);
        }
    }
    for (name, m) in [("EXACT", &ex), ("LITE ", &li)] {
        for (ty, e) in m {
            println!("{name} type {ty:>2}: {} reacquisitions after a kill; auto target held {} ({:.0}%), picked the auto {} ({:.0}% of held), picked the nearest {} ({:.0}%)", e[0], e[1], e[1] as f64 / e[0].max(1) as f64 * 100.0, e[2], e[2] as f64 / e[1].max(1) as f64 * 100.0, e[3], e[3] as f64 / e[0].max(1) as f64 * 100.0);
        }
    }
    Ok(())
}

/// Geometry check: lite's box-gap distance against bw-sim's `units_distance` for every enemy pair, every 10 frames.
pub fn geom(dir: &std::path::PathBuf, map: &std::path::PathBuf, scenario: &str) -> Result<()> {
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let l = micro::load(&assets, &t, scenario)?;
    let types = scenario_types(scenario);
    let lt = lite_tables::build(&assets.data, &assets.units, &types)?;
    let mut g = GameState::new(CpuMem::new(), &t);
    g.mem.words_mut().copy_from_slice(&l.snap);
    g.sc = bw_sim::game::Scratch::default();
    g.set0(game::lcg_rand_state, 1u32);
    let (mut n, mut bad, mut maxd) = (0, 0, 0);
    for p in 0..2usize {
        let mut us = Vec::new();
        let mut u = g.list_front(list(player::units, l.slot[p] as u32));
        while u != NIL {
            us.push(u);
            u = g.link_next(unit::player_units_link, u);
        }
        let e = g.list_front(list(player::units, l.slot[1 - p] as u32));
        let tgt = g.get_xy(sprite::position, g.get(thingy::sprite, e));
        actions::action_select(&mut g, l.slot[p], &us);
        actions::action_order(&mut g, l.slot[p], orders::AttackMove, tgt, NIL, ut::None, false);
    }
    for f in 0..300 {
        frame::next_frame(&mut g);
        if f % 10 != 0 {
            continue;
        }
        let mut all = Vec::new();
        for p in 0..2usize {
            let mut u = g.list_front(list(player::units, l.slot[p] as u32));
            while u != NIL {
                if g.get(thingy::hp, u) > 0 {
                    all.push(u);
                }
                u = g.link_next(unit::player_units_link, u);
            }
        }
        let mk = |u: UnitId| {
            let e = g.get_xy(flingy::exact_position, u);
            Unit { alive: 1, ty: types.iter().position(|&x| x == g.get(unit::unit_type, u) as usize).unwrap() as i32, x: e.x, y: e.y, ..Unit::default() }
        };
        for &a in &all {
            for &b in &all {
                if a == b {
                    continue;
                }
                let d_ex = bw_sim::common::units_distance(&g, a, b);
                let d_li = bw_lite::edist(&lt, &mk(a), &mk(b));
                n += 1;
                if d_ex != d_li {
                    bad += 1;
                    maxd = maxd.max((d_ex - d_li).abs());
                }
            }
        }
    }
    println!("box-gap distance, lite vs bw-sim units_distance: {n} pairs, {bad} differ (max {maxd} px)");
    Ok(())
}

/// Damage-event audit of the muta glaive chain, exact vs lite: per hit index (0, 1, 2 = divisor 1, 3, 9) count,
/// mean damage, and which enemy the bounce picked (rank by distance from the previous victim).
#[cfg(feature = "dmglog")]
pub fn dmg_audit(dir: &std::path::PathBuf, map: &std::path::PathBuf, seeds: u32) -> Result<()> {
    use bw_sim::weapons_bullets_damage::dmglog;
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    let l = micro::load(&assets, &t, "wraith_muta")?;
    let types = scenario_types("wraith_muta");
    let lt = lite_tables::build(&assets.data, &assets.units, &types)?;
    let inits = initial(&t, &l);
    let th = Theta::DEFAULT;
    // per idx: [count, sum final damage fp8, sum divisor, rank0, rank1, rank2, rank3+]
    let mut ex = [[0f64; 7]; 3];
    let mut li = [[0f64; 7]; 3];
    let mut ex_chain = [0u64; 3]; // chains by their last index
    let (mut mf_ex, mut mf_li) = (0f64, 0f64); // muta alive-frames
    let mut ex_back = [0f64; 2];
    let mut cand_ex = [0f64; 3];
    let mut cand_ex_n = [0f64; 3];
    let mut cand_li = [0f64; 3];
    let mut cand_li_n = [0f64; 3];
    let mut li_back = [0f64; 2];
    let mut wr = [[0f64; 2]; 2]; // wraith missile hits, damage: [exact, lite]
    let (mut wf_ex, mut wf_li) = (0f64, 0f64); // wraith alive-frames
    for seed in 1..=seeds {
        let _ = dmglog::take();
        let mut g = GameState::new(CpuMem::new(), &t);
        g.mem.words_mut().copy_from_slice(&l.snap);
        g.sc = bw_sim::game::Scratch::default();
        g.set0(game::lcg_rand_state, seed);
        for p in 0..2usize {
            let mut us = Vec::new();
            let mut u = g.list_front(list(player::units, l.slot[p] as u32));
            while u != NIL {
                us.push(u);
                u = g.link_next(unit::player_units_link, u);
            }
            us.sort_by_key(|&u| bw_sim::ids::unit_index(u as u32));
            let e = g.list_front(list(player::units, l.slot[1 - p] as u32));
            let tgt = g.get_xy(sprite::position, g.get(thingy::sprite, e));
            actions::action_select(&mut g, l.slot[p], &us);
            actions::action_order(&mut g, l.slot[p], orders::AttackMove, tgt, NIL, ut::None, false);
        }
        let mut last_victim: std::collections::HashMap<i32, (i32, i32)> = Default::default(); // bullet -> (victim idx, hit idx)
        let mut first_victim: std::collections::HashMap<i32, i32> = Default::default();
        for _ in 0..micro::MAX_FRAMES {
            frame::next_frame(&mut g);
            let evs = dmglog::take();
            {
                let mut u = g.list_front(list(player::units, l.slot[1] as u32));
                while u != NIL {
                    if g.get(thingy::hp, u) > 0 {
                        mf_ex += 1.0;
                    }
                    u = g.link_next(unit::player_units_link, u);
                }
            }
            // unit positions by index after the frame (approximate hit-time positions)
            let mut pos: std::collections::HashMap<i32, (i32, i32, i32)> = Default::default();
            for p in 0..2usize {
                let mut u = g.list_front(list(player::units, l.slot[p] as u32));
                while u != NIL {
                    let e = g.get_xy(flingy::exact_position, u);
                    pos.insert(bw_sim::ids::unit_index(u as u32) as i32, (e.x >> 8, e.y >> 8, p as i32));
                    u = g.link_next(unit::player_units_link, u);
                }
            }
            {
                let mut u = g.list_front(list(player::units, l.slot[0] as u32));
                while u != NIL {
                    if g.get(thingy::hp, u) > 0 {
                        wf_ex += 1.0;
                    }
                    u = g.link_next(unit::player_units_link, u);
                }
            }
            for e in evs {
                if e.raw == 20 * 256 {
                    wr[0][0] += 1.0;
                    wr[0][1] += (e.hp_lost + e.shield_lost) as f64;
                    continue;
                }
                // only mutalisk glaives: divisor chain, owner is a muta (bounce weapon = remaining_bounces <= 2 on hit)
                let idx = (2 - e.remaining_bounces).clamp(0, 2) as usize;
                if e.divisor != [1, 3, 9][idx] {
                    continue; // not a glaive chain
                }
                let r = &mut ex[idx];
                r[0] += 1.0;
                r[1] += (e.hp_lost + e.shield_lost) as f64;
                r[2] += e.divisor as f64;
                if idx > 0 {
                    if let (Some(&(pv, _)), Some(&(_, _, tp0))) = (last_victim.get(&e.bullet), pos.get(&e.target)) {
                        if let Some(&(pxx, pyy, _)) = pos.get(&pv) {
                            let excl_first = first_victim.get(&e.bullet).copied().unwrap_or(-1);
                            let n = pos.iter().filter(|(k, v)| v.2 == tp0 && **k != pv && (idx < 2 || **k != excl_first) && (v.0 - pxx).abs() <= 96 + 22 && (v.1 - pyy).abs() <= 96 + 22).count();
                            cand_ex[idx] += n as f64;
                            cand_ex_n[idx] += 1.0;
                        }
                    }
                    if let (Some(&(pv, _)), Some(&(tx, ty_, tp))) = (last_victim.get(&e.bullet), pos.get(&e.target)) {
                        if let Some(&(px_, py_, _)) = pos.get(&pv) {
                            let mut en: Vec<(i32, i32)> = pos.iter().filter(|(_, v)| v.2 == tp).map(|(k, v)| (bw_lite::xy_length(v.0 - px_, v.1 - py_), *k)).collect();
                            en.retain(|x| x.1 != pv);
                            en.sort();
                            let rk = en.iter().position(|x| x.1 == e.target).unwrap_or(9).min(3);
                            r[3 + rk] += 1.0;
                            let _ = (tx, ty_);
                        }
                    }
                }
                if idx == 0 {
                    first_victim.insert(e.bullet, e.target);
                }
                if idx == 2 {
                    ex_back[1] += 1.0;
                    if first_victim.get(&e.bullet) == Some(&e.target) {
                        ex_back[0] += 1.0;
                    }
                }
                last_victim.insert(e.bullet, (e.target, idx as i32));
                ex_chain[idx] += 1;
            }
            if g.get(player::non_building_counts, l.slot[0] as u32) == 0 || g.get(player::non_building_counts, l.slot[1] as u32) == 0 {
                break;
            }
        }
        // lite
        let mut gl = make_game(&inits, &types, seed);
        let mut last_l: std::collections::HashMap<(i32, i32), i32> = Default::default(); // (attacker lane, due) unused
        let _ = &mut last_l;
        let mut prev_victim: [i32; 64] = [-1; 64]; // per attacker lane*2+slot: previous victim
        let mut first_l: [i32; 64] = [-1; 64];
        for _ in 0..micro::MAX_FRAMES {
            let snap = gl.u;
            wf_li += gl.u.iter().filter(|u| u.alive != 0 && types[u.ty as usize] == 8).count() as f64;
            mf_li += gl.u.iter().filter(|u| u.alive != 0 && types[u.ty as usize] == 43).count() as f64;
            let mut evs: Vec<(bw_lite::Ev, i32)> = Vec::new();
            gl.step_with(&lt, &th, &mut |e, d| evs.push((*e, d)));
            for (e, d) in evs {
                if types[e.ty as usize] == 8 && e.w == 1 {
                    wr[1][0] += 1.0;
                    wr[1][1] += d as f64;
                    continue;
                }
                if types[e.ty as usize] != 43 {
                    continue;
                }
                let idx = match e.div { 1 => 0, 3 => 1, _ => 2 };
                let r = &mut li[idx];
                r[0] += 1.0;
                r[1] += d as f64;
                r[2] += e.div as f64;
                let key = (e.src * 2) as usize;
                if idx > 0 && prev_victim[key] >= 0 {
                    let pv = prev_victim[key] as usize;
                    let (px_, py_) = (snap[pv].x >> 8, snap[pv].y >> 8);
                    let tp = snap[e.tgt as usize].owner;
                    let mut en: Vec<(i32, usize)> = (0..N).filter(|&o| snap[o].alive != 0 && snap[o].owner == tp && o != pv).map(|o| (bw_lite::xy_length((snap[o].x >> 8) - px_, (snap[o].y >> 8) - py_), o)).collect();
                    en.sort();
                    let rk = en.iter().position(|x| x.1 == e.tgt as usize).unwrap_or(9).min(3);
                    r[3 + rk] += 1.0;
                    let fl = first_l[key];
                    let n = (0..N).filter(|&o| snap[o].alive != 0 && snap[o].owner == tp && o != pv && (idx < 2 || o as i32 != fl) && (snap[o].x >> 8).abs_diff(px_) as i32 <= 96 + 22 && (snap[o].y >> 8).abs_diff(py_) as i32 <= 96 + 22).count();
                    cand_li[idx] += n as f64;
                    cand_li_n[idx] += 1.0;
                }
                if idx == 0 {
                    first_l[key] = e.tgt;
                }
                if idx == 2 {
                    li_back[1] += 1.0;
                    if first_l[key] == e.tgt {
                        li_back[0] += 1.0;
                    }
                }
                prev_victim[key] = e.tgt;
            }
            if gl.count(0) == 0 || gl.count(1) == 0 {
                break;
            }
        }
    }
    println!("muta glaive chain, {seeds} seeds. per hit index (0 = first hit, divisor 1; 1 = divisor 3; 2 = divisor 9):");
    println!("             hits/game   mean final dmg   bounce target rank by distance from previous victim (0/1/2/3+)");
    for (name, m) in [("exact", &ex), ("lite ", &li)] {
        for i in 0..3 {
            let r = &m[i];
            println!("{name} idx {i}: {:>8.1}   {:>8.2}        {:?}", r[0] / seeds as f64, r[1] / r[0].max(1.0) / 256.0, [r[3] as i64, r[4] as i64, r[5] as i64, r[6] as i64]);
        }
    }
    println!("muta alive-frames per game: exact {:.0}, lite {:.0}; glaive attacks per 100 muta-frames: exact {:.2}, lite {:.2} (cooldown 30.5 allows 3.28)", mf_ex / seeds as f64, mf_li / seeds as f64, ex[0][0] / mf_ex * 100.0, li[0][0] / mf_li * 100.0);
    for (n, i, wf) in [("exact", 0, wf_ex), ("lite ", 1, wf_li)] {
        println!("{n} wraith missiles: {:.1} hits/game, mean damage {:.2}, per 100 wraith-frames {:.2} (alive-frames/game {:.0}; cooldown 22.5 allows 4.44)", wr[i][0] / seeds as f64, wr[i][1] / wr[i][0].max(1.0) / 256.0, wr[i][0] / wf * 100.0, wf / seeds as f64);
    }
    for i in 1..3 {
        println!("bounce {i}: mean candidates in the 96 px area (box slack 22): exact {:.2}, lite {:.2}", cand_ex[i] / cand_ex_n[i].max(1.0), cand_li[i] / cand_li_n[i].max(1.0));
    }
    println!("third hit lands on the FIRST victim again: exact {:.1}% of {}, lite {:.1}% of {}", ex_back[0] / ex_back[1].max(1.0) * 100.0, ex_back[1], li_back[0] / li_back[1].max(1.0) * 100.0, li_back[1]);
    let _ = ex_chain;
    Ok(())
}

#[cfg(not(feature = "dmglog"))]
pub fn dmg_audit(_: &std::path::PathBuf, _: &std::path::PathBuf, _: u32) -> Result<()> {
    anyhow::bail!("build bwctl with --features dmglog")
}
