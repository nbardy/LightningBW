//! A reused `GameState` must replay exactly like a fresh one, whatever replaced its words (bw_sim::skip).
//! Needs the game data under `data/` (like every parity gate).
use crate::replay::{self, Cmd};
use bw_sim::enums::tile_t;
use bw_sim::game::{list, GameState};
use bw_sim::layout::*;
use bw_sim::mem::CpuMem;
use bw_sim::owned::Assets;
use bw_sim::types::*;
use bw_sim::{actions, frame};
use std::path::PathBuf;

type G<'t> = GameState<'t, CpuMem>;

/// Step `n` frames from the current frame, feeding the recorded commands.
fn run(g: &mut G<'_>, cmds: &[Cmd], n: i32) {
    for _ in 0..n {
        let f = g.get0(game::current_frame);
        for c in cmds.iter().filter(|c| c.frame == f) {
            actions::push_command(g, c.owner, &c.c);
            actions::apply_commands(g);
        }
        frame::next_frame(g);
    }
}

#[derive(Clone)]
struct Snap {
    words: Vec<u32>,
    lcg: u32,
}
fn snap(g: &G<'_>) -> Snap {
    Snap { words: g.mem.words().to_vec(), lcg: g.get0(game::lcg_rand_state) }
}

fn assert_same(a: &G<'_>, b: &G<'_>, what: &str) {
    let d = a.mem.words().iter().zip(b.mem.words()).position(|(x, y)| x != y);
    assert_eq!(d, None, "{what}: reused state differs from a fresh one (first differing word)");
}

/// Bugs caught: a sprite key or dormant-unit mark surviving a snapshot replacement at the next frame; vision tile
/// lists surviving a change of terrain.
#[test]
fn replaced_words_never_hit_stale_caches() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let a = Assets::load(root.join("data/bw"), root.join(replay::MAP)).expect("game data under data/");
    let t = a.tables();
    let (start, _) = replay::load(&a, &t, "tt").unwrap();
    let rec = |s: u32| replay::parse_cmds(&root.join(format!("data/parity/tt_{s}.cmds"))).unwrap().0;
    let (c1, c2) = (rec(1), rec(2));

    // game 1 at frames F and F+1, game 2 at frame F+1; F is late enough for armies and early enough for both games
    const F: i32 = 6000;
    let play = |seed: u32, cmds: &[Cmd], n: i32| {
        let mut g = GameState::new(CpuMem::new(), &t);
        g.restore(&start, seed);
        run(&mut g, cmds, n);
        g
    };
    let mut g1 = play(1, &c1, F);
    let at_f = snap(&g1);
    run(&mut g1, &c1, 1);
    let next = snap(&g1);
    let other = snap(&play(2, &c2, F + 1));

    // the same instant with everything lit, and with a different terrain-height plane
    let edit = |s: &Snap, f: &dyn Fn(&mut G<'_>, u32)| {
        let mut g = GameState::new(CpuMem::new(), &t);
        g.restore(&s.words, s.lcg);
        let n = g.get0(game::map_tile_width) * g.get0(game::map_tile_height);
        f(&mut g, n);
        snap(&g)
    };
    let lit = edit(&next, &|g, n| g.fill(map::tile_visible, 0u32, n, 0u8));
    let raise = |g: &mut G<'_>, n: u32| {
        for i in 0..n {
            if (i / 7) % 3 == 0 {
                let v = g.get_at(map::tile_flags, 0u32, i);
                g.set_at(map::tile_flags, 0u32, i, v ^ tile_t::flag_very_high as u16);
            }
        }
    };
    let hills = edit(&next, &raise);
    // every unit, dormant ones included, with a countdown running
    let cooling = edit(&next, &|g, _| {
        let mut u = g.list_front(list(game::visible_units, 0));
        while u != NIL {
            g.set(unit::spell_cooldown, u, 50);
            u = g.link_next(thingy::link, u);
        }
    });

    const K: i32 = 230; // two fog resets
    let fresh_for = |s: &Snap, cmds: &[Cmd], n: i32| {
        let mut g = GameState::new(CpuMem::new(), &t);
        g.restore(&s.words, s.lcg);
        run(&mut g, cmds, n);
        g
    };
    let fresh = |s: &Snap, cmds: &[Cmd]| fresh_for(s, cmds, K);
    // compare after the first frame (a stale entry shows at once; a fog reset would heal some) and after K
    let check = |g: &mut G<'_>, s: &Snap, cmds: &[Cmd], what: &str| {
        run(g, cmds, 1);
        assert_same(g, &fresh_for(s, cmds, 1), what);
        run(g, cmds, K - 1);
        assert_same(g, &fresh(s, cmds), what);
    };
    // `g` has just evaluated frame F+1 of game 1 from `at_f`: its caches describe the frame right before `s`
    let warmed = || {
        let mut g = GameState::new(CpuMem::new(), &t);
        g.restore(&at_f.words, at_f.lcg);
        run(&mut g, &c1, K);
        g.restore(&at_f.words, at_f.lcg);
        run(&mut g, &c1, 1);
        g
    };
    let cases = [("next frame", &next, &c1), ("other game", &other, &c2), ("all lit", &lit, &c1), ("countdowns", &cooling, &c1), ("new terrain", &hills, &c1)];
    for (what, s, cmds) in cases {
        let mut g = warmed();
        g.restore(&s.words, s.lcg);
        check(&mut g, s, cmds, what);
        // the same replacement without `restore`
        let mut g = warmed();
        g.mem.words_mut().copy_from_slice(&s.words);
        g.sc = Default::default();
        check(&mut g, s, cmds, what);
    }
    // terrain edited in place through the typed accessors
    let mut g = warmed();
    let n = g.get0(game::map_tile_width) * g.get0(game::map_tile_height);
    raise(&mut g, n);
    let edited = snap(&g);
    check(&mut g, &edited, &c1, "terrain edited in place");
    // the terrain edit is one the sim can see
    let plain = fresh(&next, &c1);
    let hilly = fresh(&hills, &c1);
    let seen = |g: &G<'_>| (0..n).map(|i| g.get_at(map::tile_explored, 0u32, i)).collect::<Vec<u8>>();
    assert_ne!(seen(&plain), seen(&hilly), "terrain edit changes no sight: the test would not catch stale lists");
}
