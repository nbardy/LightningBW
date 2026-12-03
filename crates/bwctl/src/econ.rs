//! BW-lite L2 economy fidelity: mining curves on the exact engine (`bwctl lite-econ`), the reference the lite
//! mining model (`bw_lite::econ`) is fitted to and scored against (design section 6, L2 rows).
use crate::replay;
use anyhow::Result;
use bw_sim::actions::{apply_commands, push_command, Command};
use bw_sim::enums::unit_types as ut;
use bw_sim::game::{list, GameState};
use bw_sim::layout::*;
use bw_sim::mem::CpuMem;
use bw_sim::owned::Assets;
use bw_sim::types::*;
use bw_sim::{frame, game_init};

pub struct Base {
    /// command center box center (px) and half extents
    pub depot: (i32, i32),
    /// mineral patch centers (px), nearest first
    pub patches: Vec<(i32, i32)>,
}

pub fn units_of(g: &GameState<'_, CpuMem>, p: i32) -> Vec<UnitId> {
    let mut v = Vec::new();
    let mut u = g.list_front(list(player::units, p as u32));
    while u != NIL {
        v.push(u);
        u = g.link_next(unit::player_units_link, u);
    }
    v
}

/// The player's command center and its 8 nearest mineral patches in the game state `g`.
pub fn base_of(g: &GameState<'_, CpuMem>, me: i32) -> (UnitId, Base) {
    let mine = units_of(g, me);
    let cc = *mine.iter().find(|&&u| g.get(unit::unit_type, u) as u16 == ut::Terran_Command_Center).unwrap();
    let ccp = g.get_xy(sprite::position, g.get(thingy::sprite, cc));
    let mut patches: Vec<(i32, (i32, i32))> = Vec::new();
    for p in 0..12 {
        for u in units_of(g, p) {
            if matches!(g.get(unit::unit_type, u) as u16, 176..=178) {
                let q = g.get_xy(sprite::position, g.get(thingy::sprite, u));
                patches.push(((q.x - ccp.x).abs().max((q.y - ccp.y).abs()), (q.x, q.y)));
            }
        }
    }
    patches.sort_by_key(|x| x.0);
    patches.truncate(8);
    (cc, Base { depot: (ccp.x, ccp.y), patches: patches.iter().map(|p| p.1).collect() })
}

/// Run `n` SCVs mining one base for `frames` frames on bw-sim; returns minerals mined at each checkpoint.
pub fn exact_mining(a: &Assets, t: &bw_sim::tables::Tables<'_>, side: usize, n: usize, checkpoints: &[i32]) -> Result<(Vec<i32>, Base)> {
    let (snap, slot) = replay::load(a, t, "tt")?;
    let mut g = GameState::new(CpuMem::new(), t);
    g.mem.words_mut().copy_from_slice(&snap);
    let me = slot[side];
    let mine = units_of(&g, me);
    let cc = *mine.iter().find(|&&u| g.get(unit::unit_type, u) as u16 == ut::Terran_Command_Center).unwrap();
    let ccp = g.get_xy(sprite::position, g.get(thingy::sprite, cc));
    // every mineral field in the game (neutral), nearest to the depot first
    let mut patches: Vec<(i32, UnitId, (i32, i32))> = Vec::new();
    for p in 0..12 {
        for u in units_of(&g, p) {
            if matches!(g.get(unit::unit_type, u) as u16, 176..=178) {
                let q = g.get_xy(sprite::position, g.get(thingy::sprite, u));
                patches.push(((q.x - ccp.x).abs().max((q.y - ccp.y).abs()), u, (q.x, q.y)));
            }
        }
    }
    patches.sort_by_key(|x| x.0);
    patches.truncate(8);
    // workers: the 4 starting SCVs plus extras spawned beside the depot; surplus start SCVs are not removed, so n >= 4
    let mut scv: Vec<UnitId> = mine.iter().copied().filter(|&u| g.get(unit::unit_type, u) as u16 == ut::Terran_SCV).collect();
    let mut i = 0;
    while scv.len() < n {
        let u = game_init::create_initial_unit(&mut g, ut::Terran_SCV, xy(ccp.x - 60 + (i % 6) * 14, ccp.y + 70 + (i / 6) * 14), me);
        anyhow::ensure!(u != NIL, "spawn failed");
        scv.push(u);
        i += 1;
    }
    scv.truncate(n);
    for (k, &u) in scv.iter().enumerate() {
        let (_, pu, pp) = patches[k % patches.len()];
        let mut l = bw_sim::types::UnitList::default();
        l.ids[0] = u;
        l.n = 1;
        push_command(&mut g, me, &Command::Select { units: l });
        apply_commands(&mut g);
        let tt = g.get(unit::unit_type, pu) as u16;
        push_command(&mut g, me, &Command::DefaultOrder { pos: xy(pp.0, pp.1), target: pu, target_unit_type: tt, queue: false });
        apply_commands(&mut g);
    }
    let m0 = g.get(player::current_minerals, me as u32);
    let mut out = Vec::new();
    let last = *checkpoints.last().unwrap();
    for f in 1..=last {
        frame::next_frame(&mut g);
        if checkpoints.contains(&f) {
            out.push(g.get(player::current_minerals, me as u32) - m0);
        }
    }
    Ok((out, Base { depot: (ccp.x, ccp.y), patches: patches.iter().map(|p| p.2).collect() }))
}

const NS: [usize; 6] = [4, 6, 8, 12, 16, 24];
const CPS: [i32; 4] = [1440, 4320, 8640, 12960];

pub fn dists(b: &Base) -> Vec<i32> {
    // box-to-box distance: command center 128x96 px, mineral field 64x32 px
    b.patches.iter().map(|p| bw_lite::xy_length(((p.0 - b.depot.0).abs() - 96).max(0), ((p.1 - b.depot.1).abs() - 64).max(0))).collect()
}

fn err(p: &bw_lite::econ::MineParams, d: &[i32], ex: &[Vec<i32>]) -> f64 {
    let mut e = 0.0;
    for (i, &n) in NS.iter().enumerate() {
        for (j, &c) in CPS.iter().enumerate() {
            let m = bw_lite::econ::mined_by(p, d, n, c) as f64;
            e += ((m - ex[i][j] as f64) / ex[i][j] as f64).abs();
        }
    }
    e / (NS.len() * CPS.len()) as f64
}

pub fn run(dir: &std::path::PathBuf, map: &std::path::PathBuf) -> Result<()> {
    use bw_lite::econ::MineParams;
    let assets = Assets::load(dir, map)?;
    let t = assets.tables();
    // fit on base A (side 0), score on base B (side 1: different patch layout), both at 1/3/6/9 minutes
    let mut tab: Vec<(Vec<Vec<i32>>, Vec<i32>)> = Vec::new();
    for side in 0..2 {
        let mut rows = Vec::new();
        let mut d = Vec::new();
        for &n in &NS {
            let (v, b) = exact_mining(&assets, &t, side, n, &CPS)?;
            d = dists(&b);
            println!("base {side} N={n:>2}: exact {:?}", v);
            rows.push(v);
        }
        tab.push((rows, d));
    }
    let mut best = MineParams::DEFAULT;
    best.speed = crate::lite_tables::row(&assets.data, &assets.units, ut::Terran_SCV as usize).top;
    println!("SCV speed {} fp8 (flingy/iscript derived)", best.speed);
    let mut be = err(&best, &tab[0].1, &tab[0].0);
    for _ in 0..4 {
        for (k, lo, hi, st) in [(0, 0, 140, 2), (2, 60, 130, 1), (3, 0, 120, 2), (4, 0, 240, 10)] {
            let mut v = lo;
            while v <= hi {
                let mut c = best;
                match k { 0 => c.trip_a = v, 2 => c.service = v, 3 => c.crowd = v, _ => c.start = v }
                let e = err(&c, &tab[0].1, &tab[0].0);
                if e < be {
                    be = e;
                    best = c;
                }
                v += st;
            }
        }
    }
    println!("fitted on base 0: {:?}  mean |err| {:.2}%", best, be * 100.0);
    for side in 0..2 {
        println!("-- base {side} ({}):", if side == 0 { "fit" } else { "HELD OUT" });
        let mut worst: f64 = 0.0;
        for (i, &n) in NS.iter().enumerate() {
            let lite: Vec<i32> = CPS.iter().map(|&c| bw_lite::econ::mined_by(&best, &tab[side].1, n, c)).collect();
            let errs: Vec<f64> = lite.iter().zip(&tab[side].0[i]).map(|(l, e)| (*l as f64 - *e as f64) / *e as f64 * 100.0).collect();
            worst = worst.max(errs.iter().skip(1).fold(0.0, |a, x| a.max(x.abs())));
            println!("  N={n:>2} exact {:?} lite {:?} err% {:?}", tab[side].0[i], lite, errs.iter().map(|x| (x * 10.0).round() / 10.0).collect::<Vec<_>>());
        }
        println!("  worst |err| at 3/6/9 min: {:.1}% (threshold 3%)", worst);
    }
    Ok(())
}
