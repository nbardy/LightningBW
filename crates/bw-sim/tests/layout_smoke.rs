//! Catches addressing bugs everything else builds on: packed arrays straddling words, the bullet table's
//! wrapped `first` base, list ops (OpenBW insert-at-position-1), and that tables do not overlap.
use bw_sim::game::*;
use bw_sim::layout::*;
use bw_sim::mem::*;
use bw_sim::tables::*;
use bw_sim::types::*;

static S: [[i32; 2]; 12] = [[0; 2]; 12];
static C: [u8; 12] = [0; 12];
static FF: [u8; 4] = [0; 4];

fn tables() -> Tables<'static> {
    let m = MapView {
        tile_width: 0, tile_height: 0, tileset_index: 0, max_unit_width: 0, max_unit_height: 0,
        initial_tile_flags: &[], initial_tile_mega: &[], tile_region_index: Tab::new(&[]), regions: Tab::new(&[]), neighbors: Tab::new(&[]),
        split_regions: Tab::new(&[]), contours: [Tab::new(&[]), Tab::new(&[]), Tab::new(&[]), Tab::new(&[])], cv5_mega: Tab::new(&[]),
        cv5_flags: Tab::new(&[]), vf4: Tab::new(&[]), mega_tile_flags: Tab::new(&[]), sight: Tab::new(&[]), maskdat: Tab::new(&[]),
        unit_air_strength: Tab::new(&[]), unit_ground_strength: Tab::new(&[]),
        unit_type_allowed: Tab::new(&[]), max_upgrade_levels: Tab::new(&[]), tech_available: Tab::new(&[]), start_locations: &S,
        initial_units: &[], things: &[], force_flags: &FF, player_controller: &C, player_race: &C, player_force: &C,
        #[cfg(feature = "skip")]
        contour_index: None,
    };
    Tables {
        units: Tab::new(&[]), weapons: Tab::new(&[]), upgrades: Tab::new(&[]), techs: Tab::new(&[]), flingy: Tab::new(&[]),
        sprites: Tab::new(&[]), images: Tab::new(&[]), orders: Tab::new(&[]),
        iscript: IscriptView { program: Tab::new(&[]), scripts: Tab::new(&[]), anim_pc: Tab::new(&[]) },
        geom: ImageGeom { grp: Tab::new(&[]), grp_frames: Tab::new(&[]), lo: Tab::new(&[]), lo_rows: Tab::new(&[]), lo_xy: Tab::new(&[]) },
        map: m,
    }
}

#[test]
fn layout_and_lists() {
    let t = tables();
    let mut g = GameState::new(CpuMem::new(), &t);
    bw_sim::game_init::init_empty(&mut g);
    assert_eq!(g.list_front(list(game::free_units, 0)), 0);
    assert_eq!(g.list_back(list(game::free_bullets, 0)) as u32, bullet_slot(BULLET_CAP - 1));
    println!("GAME_WORDS {} = {} bytes", GAME_WORDS, GAME_BYTES);

    // packed u16 / u8 arrays: neighbours must not clobber each other
    for i in 0..8u32 {
        g.set_at(unit::loaded_units, 5u32, i, 0x1000 + i as u16);
    }
    for i in 0..8u32 {
        assert_eq!(g.get_at(unit::loaded_units, 5u32, i), 0x1000 + i as u16);
    }
    g.set_at(game::recent_lurker_hit_len, 0u32, 3, 0xab);
    g.set_at(game::recent_lurker_hit_len, 0u32, 2, 0xcd);
    assert_eq!(g.get_at(game::recent_lurker_hit_len, 0u32, 3), 0xab);
    g.fill(map::tile_visible, 0u32, 7, 0xffu8);
    assert_eq!(g.get_at(map::tile_visible, 0u32, 6), 0xff);
    assert_eq!(g.get_at(map::tile_visible, 0u32, 7), 0);

    // bullets are addressed by flingy slot, and tables do not overlap
    let b = bullet_slot(BULLET_CAP - 1);
    g.set(bullet::remaining_time, b, 77);
    g.set(unit::owner, UNIT_CAP - 1, 9);
    g.set(bullet::remaining_time, bullet_slot(0), 5);
    assert_eq!(g.get(bullet::remaining_time, b), 77);
    assert_eq!(g.get(unit::owner, UNIT_CAP - 1), 9);
    assert_eq!(bullet::FBASE.wrapping_add(bullet_slot(0) * bullet::STRIDE), bullet::BASE);

    // lists: push_back, insert_second (bw_insert_list), remove leaves the removed link stale
    let l = list(game::visible_units, 0);
    let lk = thingy::link;
    for u in [10u16, 11, 12] {
        g.list_push_back(l, lk, u);
    }
    g.list_insert_second(l, lk, 20); // 10 20 11 12
    let mut seen = std::vec::Vec::new();
    let mut u = g.list_front(l);
    while u != NIL {
        seen.push(u);
        u = g.link_next(lk, u);
    }
    assert_eq!(seen, [10, 20, 11, 12]);
    g.list_remove(l, lk, 11);
    assert_eq!(g.link_next(lk, 11), 12, "removed node keeps its stale link");
    assert_eq!(g.link_next(lk, 20), 12);
    assert_eq!(g.list_back(l), 12);
    assert_eq!(g.list_pop_front(l, lk), 10);
    assert_eq!(g.list_front(l), 20);
}
