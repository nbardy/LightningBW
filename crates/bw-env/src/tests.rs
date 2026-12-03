use crate::action_bridge::{position, CommandQueue, Game};
use crate::batch::load_melee;
use crate::scripted::{units, Race, ScriptedBot};
use bw_core::{
    encode_obs_compact_cpu, map_resources, project_bw_sim, ActionPacket, ActionSidecar, Pov,
    StaticMap, TargetKind, Verb, COMPACT_OBS_BYTES,
};
use bw_sim::actions::Command;
use bw_sim::enums::unit_types as ut;
use bw_sim::game::{list, GameState};
use bw_sim::layout::{game, player, thingy, unit};
use bw_sim::mem::CpuMem;
use bw_sim::owned::Assets;
use bw_sim::types::{xy, NIL};
use bytemuck::Zeroable;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub(crate) fn fixture_paths() -> (PathBuf, PathBuf) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
    (root.join("bw"), root.join("maps/(2)Destination.scx"))
}

fn assets() -> &'static Assets {
    static ASSETS: OnceLock<Assets> = OnceLock::new();
    ASSETS.get_or_init(|| {
        let (data, map) = fixture_paths();
        Assets::load(data, map).expect("Destination and BW DAT fixtures are required")
    })
}

#[test]
fn unit_properties_use_dat_values_and_race_ids() {
    let props = crate::unit_props::unit_props(&assets().tables());
    let marine = props[ut::Terran_Marine as usize];
    assert_eq!((marine[0], marine[5], marine[15]), (0.4, 0.5, 1.0));
    assert!((marine[3] - 0.192).abs() < 1e-6);
    assert_eq!(props[ut::Terran_SCV as usize][8], 1.0);
    let overlord = props[ut::Zerg_Overlord as usize];
    assert_eq!((overlord[7], overlord[9], overlord[15]), (1.0, 1.0, 0.0));
    let dragoon = props[ut::Protoss_Dragoon as usize];
    assert_eq!((dragoon[0], dragoon[1], dragoon[15]), (1.0, 0.8, 2.0));
}

#[test]
fn selection_chunks_and_fifo_at_every_supported_latency() {
    let t = assets().tables();
    let map = StaticMap::from_tables(&t, map_resources(&t));
    let mut g = GameState::new(CpuMem::new(), &t);
    let [p, _] = load_melee(&mut g, [Race::Terran; 2]).unwrap();
    let base = units(&g, p as u32)
        .find(|&u| g.get(unit::unit_type, u) == ut::Terran_Command_Center)
        .unwrap();
    let pos = position(&g, base);
    let sign = if pos.y < 2048 { 1 } else { -1 };
    for i in 0..25 {
        let at = xy(
            pos.x + (i % 5 - 2) * 24,
            pos.y + sign * (128 + (i / 5) * 24),
        );
        assert_ne!(
            bw_sim::game_init::create_completed_unit(&mut g, ut::Terran_Marine, at, p),
            NIL
        );
    }
    for latency in 2..=6 {
        g.set0(game::current_frame, 0);
        let mut queue = CommandQueue::new(latency).unwrap();
        for f in 0..=latency + 1 {
            g.set0(game::current_frame, f as i32);
            if f < 2 {
                let slab = project_bw_sim(&g, &t, &map.resources).unwrap();
                let page = encode_obs_compact_cpu(&slab, &map, Pov::First, 0, 0);
                let sidecar = ActionSidecar::from_compact_page(&page, &slab, Pov::First).unwrap();
                let mut packet = ActionPacket::zeroed();
                let c = &mut packet.commands[0];
                c.verb = Verb::Move as u8;
                c.target_kind = TargetKind::Pixel as u8;
                c.x = (pos.x + f as i32) as i16;
                c.y = pos.y as i16;
                for (i, entity) in page.entities.iter().enumerate() {
                    // IEEE f16 representation of Marine type ID (zero). Only use owned movable units.
                    if entity[1] == 0 && page.verb_masks[i] & Verb::Move.mask() != 0 {
                        c.source_mask[i / 32] |= 1 << (i % 32);
                    }
                }
                assert_eq!(
                    c.source_mask.iter().map(|w| w.count_ones()).sum::<u32>(),
                    25
                );
                packet.commands[1].verb = u8::MAX;
                queue.submit(&packet, &slab, &sidecar, Pov::First);
            }
            let mut selection = Vec::new();
            let mut orders = Vec::new();
            queue.deliver(&mut g, |frame, owner, c| {
                assert_eq!((frame, owner), (f as i32, p));
                match c {
                    Command::Select { units } => selection.push(units.n),
                    Command::Order { pos, .. } => orders.push(pos.x),
                    _ => panic!("unexpected command {c:?}"),
                }
            });
            if f < latency {
                assert!(selection.is_empty() && orders.is_empty());
            } else {
                assert_eq!(selection, [12, 12, 1]);
                assert_eq!(orders, [pos.x + (f - latency) as i32; 3]);
            }
        }
        let stats = queue.stats(p).unwrap();
        assert_eq!((stats.invalid_commands, stats.delivered_groups), (2, 6));
    }

    let slab = project_bw_sim(&g, &t, &map.resources).unwrap();
    let page = encode_obs_compact_cpu(&slab, &map, Pov::First, 0, 0);
    let sidecar = ActionSidecar::from_compact_page(&page, &slab, Pov::First).unwrap();
    let token = page
        .verb_masks
        .iter()
        .position(|&mask| mask & Verb::Move.mask() != 0)
        .unwrap();
    let selected = slab
        .entities
        .iter()
        .filter(|row| row.observer_keys[0] & bw_core::OBSERVABLE != 0)
        .nth(token)
        .unwrap();
    let slot = ((selected.handle & 0x7ff) - 1) as u16;
    let mut packet = ActionPacket::zeroed();
    packet.commands[0].verb = Verb::Stop as u8;
    packet.commands[0].source_mask[token / 32] = 1 << (token % 32);
    let mut queue = CommandQueue::new(2).unwrap();
    queue.submit(&packet, &slab, &sidecar, Pov::First);
    // A selection referring to the old generation must not issue an order to
    // the unit now occupying that simulator slot.
    g.set(unit::unit_id_generation, slot, (selected.handle >> 11) + 1);
    g.set0(game::current_frame, slab.header.frame as i32 + 2);
    queue.deliver(&mut g, |_, _, _| panic!("a stale source emitted a command"));
    assert_eq!(queue.stats(p).unwrap().stale_sources, 1);
}

#[test]
fn hidden_enemy_mutations_change_zero_compact_bytes() {
    let t = assets().tables();
    let map = StaticMap::from_tables(&t, map_resources(&t));
    let mut g = GameState::new(CpuMem::new(), &t);
    let [p, foe] = load_melee(&mut g, [Race::Terran, Race::Protoss]).unwrap();
    let hidden: Vec<_> = units(&g, foe as u32).collect();
    assert!(!hidden.is_empty());
    let own = units(&g, p as u32).next().unwrap();
    g.set(unit::order_target_unit, own, hidden[0]);
    let encode = |g: &Game<'_>| {
        let slab = project_bw_sim(g, &t, &map.resources).unwrap();
        assert!(slab
            .entities
            .iter()
            .all(|row| row.owner() != 1 || row.observer_keys[0] & bw_core::OBSERVABLE == 0));
        encode_obs_compact_cpu(&slab, &map, Pov::First, 0, 0)
    };
    let before = encode(&g);
    for u in hidden {
        g.set(thingy::hp, u, g.get(thingy::hp, u) / 2);
        g.set(unit::shield_points, u, 1234);
        g.set(unit::energy, u, 321);
    }
    g.set(player::current_minerals, foe as u32, 10000);
    let after = encode(&g);
    assert_eq!(bytemuck::bytes_of(&before).len(), COMPACT_OBS_BYTES);
    let changed = bytemuck::bytes_of(&before)
        .iter()
        .zip(bytemuck::bytes_of(&after))
        .filter(|(a, b)| a != b)
        .count();
    assert_eq!(changed, 0, "{changed}/{COMPACT_OBS_BYTES} bytes leaked");
}

#[test]
fn destroying_the_head_pylon_revokes_its_power() {
    let t = assets().tables();
    let mut g = GameState::new(CpuMem::new(), &t);
    let [p, _] = load_melee(&mut g, [Race::Protoss, Race::Terran]).unwrap();
    let start = units(&g, p as u32)
        .find(|&u| g.get(unit::unit_type, u) == ut::Protoss_Nexus)
        .unwrap();
    let p0 = position(&g, start);
    let sign = if p0.y < 2048 { 1 } else { -1 };
    let pylon = bw_sim::game_init::create_completed_unit(
        &mut g,
        ut::Protoss_Pylon,
        xy(p0.x - 96, p0.y + 112 * sign),
        p,
    );
    let gateway = bw_sim::game_init::create_completed_unit(
        &mut g,
        ut::Protoss_Gateway,
        xy(p0.x + 16, p0.y + 144 * sign),
        p,
    );
    assert_ne!(pylon, NIL);
    assert_ne!(gateway, NIL);
    let list = list(game::psionic_matrix_units, 0);
    for _ in 0..32 {
        bw_sim::frame::next_frame(&mut g);
    }
    let center = position(&g, gateway);
    assert_eq!(g.list_front(list), pylon);
    assert!(bw_sim::orders_build_production::is_in_psionic_matrix(
        &g, p, center
    ));
    assert!(!bw_sim::common::u_disabled(&g, gateway));
    bw_sim::common::kill_unit(&mut g, pylon);
    for _ in 0..32 {
        bw_sim::frame::next_frame(&mut g);
        if g.list_front(list) == NIL {
            break;
        }
    }
    assert_eq!(g.list_front(list), NIL);
    assert!(!bw_sim::orders_build_production::is_in_psionic_matrix(
        &g, p, center
    ));
    assert!(bw_sim::common::u_disabled(&g, gateway));
    assert!(!g.failed());
}

#[test]
fn scripted_races_mine_build_train_and_engage_on_destination() {
    let t = assets().tables();
    for (race, required) in [
        (
            Race::Terran,
            &[
                ut::Terran_Supply_Depot,
                ut::Terran_Barracks,
                ut::Terran_Marine,
            ][..],
        ),
        (
            Race::Zerg,
            &[
                ut::Zerg_Spawning_Pool,
                ut::Zerg_Hydralisk_Den,
                ut::Zerg_Zergling,
                ut::Zerg_Hydralisk,
            ][..],
        ),
        (
            Race::Protoss,
            &[
                ut::Protoss_Pylon,
                ut::Protoss_Gateway,
                ut::Protoss_Cybernetics_Core,
                ut::Protoss_Zealot,
                ut::Protoss_Dragoon,
            ][..],
        ),
    ] {
        let mut g = GameState::new(CpuMem::new(), &t);
        let [p, foe] = load_melee(&mut g, [race, Race::Terran]).unwrap();
        let enemy = units(&g, foe as u32)
            .find(|&u| g.get(unit::unit_type, u) == ut::Terran_Command_Center)
            .unwrap();
        let start = position(&g, enemy);
        let mut bot = ScriptedBot::default();
        let mut queue = CommandQueue::new(4).unwrap();
        g.set0(game::lcg_rand_state, 1);
        let mut hit_frame = 0;
        let mut reached = false;
        for f in 1..=21600 {
            bot.tick(&mut g, &mut queue, p, start);
            queue.deliver(&mut g, |_, _, _| {});
            bw_sim::frame::next_frame(&mut g);
            assert!(
                !g.failed(),
                "{race:?} frame={f} error={} arg={}",
                g.get0(game::error),
                g.get0(game::error_arg)
            );
            let stats = &g.mem.env_stats;
            if hit_frame == 0 && stats.damage_dealt_fp8[p as usize] > 0 {
                hit_frame = f;
            }
            let built = |ty: u16| {
                stats.completed_types[p as usize][ty as usize / 32] & (1 << (ty % 32)) != 0
            };
            if hit_frame > 0
                && required.iter().copied().all(built)
                && g.get(player::total_minerals_gathered, p as u32) > 250
                && (race != Race::Zerg
                    || g.get_at(
                        player::completed_unit_counts,
                        p as u32,
                        ut::Zerg_Hatchery as u32,
                    ) >= 2)
                && (race != Race::Protoss
                    || g.get_at(
                        player::completed_unit_counts,
                        p as u32,
                        ut::Protoss_Gateway as u32,
                    ) >= 2)
            {
                println!(
                    "{race:?} frame={f} first_hit={hit_frame} mined={} gas={} dmg={} queue={:?}",
                    g.get(player::total_minerals_gathered, p as u32) - 50,
                    g.get(player::total_gas_gathered, p as u32),
                    stats.damage_dealt_fp8[p as usize] / 256,
                    queue.stats(p).unwrap()
                );
                reached = true;
                break;
            }
        }
        assert!(
            reached,
            "{race:?}: first_hit={hit_frame}, mined={}, gas={}, counts={:?}, queue={:?}",
            g.get(player::total_minerals_gathered, p as u32) - 50,
            g.get(player::total_gas_gathered, p as u32),
            required
                .iter()
                .map(|&ty| (
                    ty,
                    g.get_at(player::completed_unit_counts, p as u32, ty as u32)
                ))
                .collect::<Vec<_>>(),
            queue.stats(p)
        );
    }
}
