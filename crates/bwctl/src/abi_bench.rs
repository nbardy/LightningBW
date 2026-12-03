use crate::{
    econ,
    lite_wgsl::{self, Gpu},
    micro, replay,
};
use anyhow::{ensure, Context, Result};
use bw_core::*;
use bw_sim::actions::{self, apply_commands, push_command};
use bw_sim::enums::{bullet_t, orders, player_t, race_t, tile_t, unit_t, unit_types as ut};
use bw_sim::game::{list, GameState};
use bw_sim::game_init::{self, Setup};
use bw_sim::layout::*;
use bw_sim::mem::{CpuMem, Mem};
use bw_sim::owned::Assets;
use bw_sim::tables::Tables;
use bw_sim::types::{xy, NIL};
use bw_sim::{frame, orders_combat};
use bytemuck::{bytes_of, cast_slice, Pod, Zeroable};
use std::mem::size_of;
use std::path::Path;

const ENGINE_EXACT: u32 = 1;
const MID_GAME: i32 = 6_000;
const FORECAST_INPUT_BYTES: usize = 35_840;

type Game<'a> = GameState<'a, CpuMem>;

struct Fixture {
    name: &'static str,
    slab: WorldSlab,
}

fn restore<'t>(t: &'t Tables<'t>, words: &[u32]) -> Game<'t> {
    let mut g = GameState::new(CpuMem::new(), t);
    g.mem.words_mut().copy_from_slice(words);
    g.set0(game::lcg_rand_state, 1);
    g
}

fn step(g: &mut Game<'_>) -> Result<()> {
    frame::next_frame(g);
    ensure!(
        !g.failed(),
        "bw-sim error at frame {}: {} ({})",
        g.get0(game::current_frame),
        g.get0(game::error),
        g.get0(game::error_arg)
    );
    Ok(())
}

fn source_slot(handle: u32) -> u16 {
    ((handle & 0x7ff) - 1) as u16
}

fn check_records(g: &Game<'_>, slab: &WorldSlab, geom: &[StaticResource]) -> Result<()> {
    let mut words = Vec::new();
    slab.write_words(slab.bucket(), &mut words);
    let h = &slab.header;
    ensure!(h.entity_count as usize == slab.entities.len() && h.slab_words as usize == words.len());
    ensure!(
        h.frame == g.get0(game::current_frame) as u32 && h.seed == g.get0(game::lcg_rand_state)
    );
    let mut active = Vec::new();
    for head in [
        game::visible_units,
        game::hidden_units,
        game::map_revealer_units,
    ] {
        let mut u = g.list_front(list(head, 0));
        while u != NIL {
            active.push(u);
            u = g.link_next(thingy::link, u);
        }
    }
    for i in 0..active.len() {
        let sub = g.get(unit::subunit, active[i]);
        if sub != NIL && !active.contains(&sub) {
            active.push(sub);
        }
    }
    for &u in &active {
        let gen = g.get(unit::unit_id_generation, u);
        let handle = entity_handle(u as u32, gen);
        let r = slab
            .row(handle)
            .context("entity missing from identity map")?;
        let p = g.get_xy(flingy::exact_position, u);
        let v = g.get_xy(flingy::velocity, u);
        ensure!(
            (r.x, r.y, r.vx, r.vy) == (p.x, p.y, v.x, v.y),
            "unit {u} fp8 movement"
        );
        ensure!(
            (r.hp, r.shield, r.energy, r.speed)
                == (
                    g.get(thingy::hp, u),
                    g.get(unit::shield_points, u),
                    g.get(unit::energy, u),
                    g.get(flingy::current_speed, u)
                ),
            "unit {u} fp8 combat state"
        );
        ensure!(
            (
                r.unit_type(),
                r.status,
                (r.order_phase_heading >> 24) as u8,
                r.order_phase_heading as u16,
                (r.order_phase_heading >> 16) as u8
            ) == (
                g.get(unit::unit_type, u),
                g.get(unit::status_flags, u),
                g.get(flingy::heading, u),
                g.get(unit::order_type, u),
                g.get(unit::order_state, u) as u8
            ),
            "unit {u} order/type/status"
        );
        let goal = g.get_xy(unit::order_target_pos, u);
        ensure!((r.goal as i16 as i32, (r.goal >> 16) as i16 as i32) == (goal.x, goal.y));
        ensure!(r.ground_ready == h.frame + g.get(unit::ground_weapon_cooldown, u).max(0) as u32);
        ensure!(r.air_ready == h.frame + g.get(unit::air_weapon_cooldown, u).max(0) as u32);
        ensure!(r.wake_frame == h.frame + g.get(unit::main_order_timer, u).max(0) as u32);
        let target = g.get(unit::order_target_unit, u);
        if target == NIL {
            ensure!(r.target_handle == 0);
        } else {
            ensure!(slab.row(r.target_handle).is_some() && source_slot(r.target_handle) == target);
        }
        let ext = slab
            .extension(r.ext_idx, Extension::Unit)
            .context("unit continuation")?;
        ensure!(ext[3..5] == [u as u32, gen]);
        let at = unit::BASE + unit::STRIDE * u as u32;
        ensure!(
            ext[16 + thingy::STRIDE as usize + flingy::STRIDE as usize..]
                .iter()
                .copied()
                .eq((at..at + unit::STRIDE).map(|i| g.mem.rd(i)))
        );
    }
    ensure!(active.len() == slab.entities.len());
    for (i, r) in slab.entities.iter().enumerate() {
        for (f, &word) in cast_slice::<_, u32>(std::slice::from_ref(r))
            .iter()
            .enumerate()
        {
            ensure!(words[h.entities_offset as usize + f * h.row_capacity as usize + i] == word);
        }
        for handle in [r.target_handle, r.carrier_handle] {
            ensure!(handle == 0 || slab.row(handle).is_some());
        }
    }
    for p in &h.players {
        let at = p.source_player;
        ensure!(
            [p.minerals, p.gas]
                == [
                    g.get(player::current_minerals, at),
                    g.get(player::current_gas, at)
                ]
        );
        for i in 0..3u32 {
            ensure!(p.supply_used[i as usize] == g.get_at(player::supply_used, at, i));
            ensure!(p.supply_max[i as usize] == g.get_at(player::supply_available, at, i));
        }
        for i in 0..N_UPGRADES {
            ensure!(
                p.upgrade_levels[i as usize / 4] >> (8 * (i % 4)) & 255
                    == g.get_at(player::upgrade_levels, at, i) as u32
            );
        }
        for i in 0..N_TECHS {
            ensure!(
                (p.tech[i as usize / 32] >> (i % 32) & 1 != 0)
                    == g.get_at(player::tech_researched, at, i)
            );
        }
    }
    for pov in Pov::ALL {
        let mask = 1 << h.players[pov as usize].source_player;
        for y in 0..h.height as usize {
            for x in 0..h.width as usize {
                let tile = (y * h.width as usize + x) as u32;
                let flags = g.get_at(map::tile_flags, 0u32, tile) as u32;
                ensure!(
                    slab.bitplanes.get(Plane::Visible, pov, x, y)
                        == (!g.get_at(map::tile_visible, 0u32, tile) & mask != 0)
                );
                ensure!(
                    slab.bitplanes.get(Plane::Explored, pov, x, y)
                        == (!g.get_at(map::tile_explored, 0u32, tile) & mask != 0)
                );
                ensure!(
                    slab.bitplanes.get(Plane::Creep, Pov::First, x, y)
                        == (flags & tile_t::flag_has_creep != 0)
                );
                ensure!(
                    slab.bitplanes.get(Plane::Blocking, Pov::First, x, y)
                        == (flags & tile_t::flag_occupied != 0)
                );
            }
        }
    }
    ensure!(slab.resources.len() == geom.len());
    for r in &slab.resources {
        let attached = r.attachment_state & RESOURCE_ATTACHMENT;
        ensure!((r.attachment_state & RESOURCE_DEPLETED != 0) == (r.amount <= 0));
        if attached != 0 {
            ensure!(slab.row(attached).is_some());
            ensure!(
                r.amount
                    == g.get(
                        building_union::resource_resource_count,
                        source_slot(attached)
                    )
            );
        }
        let first = r.gather_queue & 0xffff;
        let last = r.gather_queue >> 16;
        if first != 0 {
            ensure!(first <= last && last <= slab.queues.len() as u32);
            for i in first..=last {
                let node = &slab.queues[i as usize - 1];
                ensure!(node.owner == r.handle && node.next_kind >> 16 == QUEUE_GATHER);
                ensure!(slab.row(node.target_arg).is_some());
            }
            ensure!(slab.queues[last as usize - 1].next_kind & 0xffff == 0);
        }
    }
    ensure!(h.event_count == g.get0(game::active_bullets_size));
    let mut b = g.list_front(list(game::active_bullets, 0));
    for (i, e) in slab.events.iter().enumerate() {
        ensure!(b != NIL && e.sequence == (i + 1) as u32 && e.due_frame == h.frame + 1);
        ensure!(
            e.weapon == g.get(bullet::weapon_type, b) as u32 && e.kind & 255 == EVENT_PROJECTILE
        );
        let ext = slab
            .extension(e.kind >> 8, Extension::Projectile)
            .context("projectile continuation")?;
        let off = 5 + thingy::STRIDE as usize + flingy::STRIDE as usize;
        let at = bullet::BASE + bullet::STRIDE * (b as u32 - UNIT_CAP);
        ensure!(
            ext[..2] == [e.sequence, b as u32]
                && ext[off..]
                    .iter()
                    .copied()
                    .eq((at..at + bullet::STRIDE).map(|i| g.mem.rd(i)))
        );
        ensure!(slab.extension(ext[2], Extension::Image).is_some());
        for (canonical, source) in [
            (e.source, g.get(bullet::bullet_owner_unit, b)),
            (e.target, g.get(bullet::bullet_target, b)),
        ] {
            ensure!(if source == NIL {
                canonical == 0
            } else {
                slab.row(canonical).is_some() && source_slot(canonical) == source
            });
        }
        b = g.link_next(thingy::link, b);
    }
    ensure!(b == NIL);
    Ok(())
}

fn capture(g: &Game<'_>, map: &StaticMap, name: &'static str) -> Result<Fixture> {
    let slab = project_bw_sim(g, g.t, &map.resources).with_context(|| name)?;
    check_records(g, &slab, &map.resources).with_context(|| name)?;
    Ok(Fixture { name, slab })
}

fn micro_fixtures(a: &Assets, t: &Tables<'_>, map: &StaticMap) -> Result<Vec<Fixture>> {
    let mut fixtures = Vec::new();
    for (name, inflight) in [
        ("wraith_muta", "wraith_muta in flight"),
        ("mvz", "mvz in flight"),
    ] {
        let l = micro::load(a, t, name)?;
        let mut g = restore(t, &l.snap);
        if name == "wraith_muta" {
            fixtures.push(capture(&g, map, "frame 0")?);
        }
        for p in 0..2 {
            let mut sources = econ::units_of(&g, l.slot[p]);
            sources.sort_by_key(|&u| bw_sim::ids::unit_index(u as u32));
            let target = econ::units_of(&g, l.slot[1 - p])[0];
            let pos = g.get_xy(sprite::position, g.get(thingy::sprite, target));
            actions::action_select(&mut g, l.slot[p], &sources);
            actions::action_order(
                &mut g,
                l.slot[p],
                orders::AttackMove,
                pos,
                NIL,
                ut::None,
                false,
            );
        }
        let mut observed = false;
        for _ in 0..micro::MAX_FRAMES {
            step(&mut g)?;
            let mut b = g.list_front(list(game::active_bullets, 0));
            while b != NIL {
                let state = g.get(bullet::bullet_state, b);
                if name == "mvz"
                    || matches!(
                        state,
                        bullet_t::state_move | bullet_t::state_follow | bullet_t::state_bounce
                    )
                {
                    observed = true;
                    break;
                }
                b = g.link_next(thingy::link, b);
            }
            if observed {
                break;
            }
        }
        ensure!(observed, "no active bullet in {name}");
        fixtures.push(capture(&g, map, inflight)?);
    }
    Ok(fixtures)
}

fn replay_fixture(
    a: &Assets,
    t: &Tables<'_>,
    map: &StaticMap,
    name: &'static str,
    races: &str,
    parity: &Path,
) -> Result<Fixture> {
    let (snap, _) = replay::load(a, t, races)?;
    let (commands, end) = replay::parse_cmds(&parity.join(format!("{name}.cmds")))?;
    ensure!(end > MID_GAME);
    let mut g = restore(t, &snap);
    // Same pre-frame command ordering as replay-cmds.
    let mut cmds = commands.iter().peekable();
    for f in 0..MID_GAME {
        while cmds.peek().is_some_and(|c| c.frame == f) {
            let c = cmds.next().unwrap();
            push_command(&mut g, c.owner, &c.c);
            apply_commands(&mut g);
        }
        step(&mut g).with_context(|| name)?;
    }
    let fixture = capture(&g, map, name)?;
    for pov in Pov::ALL {
        ensure!(
            fixture
                .slab
                .entities
                .iter()
                .any(|r| r.owner() == 1 - pov as usize
                    && r.observer_keys[pov as usize] & OBSERVABLE == 0),
            "{name} has no fog-hidden enemy for {pov:?}"
        );
    }
    Ok(fixture)
}

fn synthetic(t: &Tables<'_>, map: &StaticMap) -> Result<Fixture> {
    let mut g = GameState::new(CpuMem::new(), t);
    game_init::init_empty(&mut g);
    let mut setup = Setup::melee();
    setup.setup_f = true;
    setup.create_no_units = true;
    setup.controller_override = [player_t::controller_inactive; 12];
    setup.controller_override[11] = player_t::controller_neutral;
    setup.controller_override[..2].fill(player_t::controller_occupied);
    setup.race_override[0] = race_t::terran;
    setup.race_override[1] = race_t::protoss;
    game_init::load_map_data(&mut g, &setup, true);
    ensure!(!g.failed(), "synthetic map setup failed");
    let width = t.map.tile_width as usize;
    let walkable: Vec<_> = t
        .map
        .initial_tile_flags
        .iter()
        .enumerate()
        .filter(|&(_, &flags)| u32::from(flags) & tile_t::flag_walkable != 0)
        .take(260)
        .collect();
    ensure!(walkable.len() == 260, "map needs 260 walkable tiles");
    for (tile, _) in walkable {
        let x = (tile % width * 32) as i32 + 16;
        let y = (tile / width * 32) as i32 + 16;
        let marine = game_init::create_completed_unit(&mut g, ut::Terran_Marine, xy(x, y), 0);
        ensure!(marine != NIL, "synthetic marine on tile {tile}");
        let sp = g.get(thingy::sprite, marine);
        g.set(sprite::visibility_flags, sp, 3);
    }
    let dropship = game_init::create_completed_unit(&mut g, ut::Terran_Dropship, xy(700, 300), 0);
    let cargo = game_init::create_completed_unit(&mut g, ut::Terran_Marine, xy(700, 350), 0);
    let worker = game_init::create_completed_unit(&mut g, ut::Terran_SCV, xy(720, 350), 0);
    let enemy = game_init::create_completed_unit(&mut g, ut::Protoss_Zealot, xy(750, 350), 1);
    let pylon = game_init::create_completed_unit(&mut g, ut::Protoss_Pylon, xy(850, 360), 1);
    let observer = game_init::create_completed_unit(&mut g, ut::Protoss_Observer, xy(760, 380), 1);
    let tank =
        game_init::create_completed_unit(&mut g, ut::Terran_Siege_Tank_Tank_Mode, xy(540, 580), 0);
    ensure!(![dropship, cargo, worker, enemy, pylon, observer, tank].contains(&NIL));
    let turret = g.get(unit::subunit, tank);
    ensure!(turret != NIL);
    bw_sim::orders_build_production::order_InitializePsiProvider(&mut g, pylon);
    let geo = map.resources[0];
    let resource = game_init::create_initial_unit(&mut g, geo.unit_type, xy(geo.x, geo.y), 11);
    ensure!(resource != NIL);
    g.set(building_union::resource_resource_count, resource, 80_000);
    let enemy_sprite = g.get(thingy::sprite, enemy);
    g.set(sprite::visibility_flags, enemy_sprite, 3);
    orders_combat::unit_load_target(&mut g, dropship, cargo);
    let marine = econ::units_of(&g, 0)
        .into_iter()
        .find(|&u| u != cargo && g.get(unit::unit_type, u) == ut::Terran_Marine)
        .unwrap();
    g.set(unit::order_target_unit, marine, enemy);
    let tile = 11 * g.get0(game::map_tile_width) + 24;
    g.set_at(map::tile_visible, 0u32, tile, 0u8);
    g.set_at(map::tile_explored, 0u32, tile, 0u8);
    bw_sim::spells_tech::update_psionic_matrix(&mut g);
    let mut fixture = capture(&g, map, "overflow, cargo, 32-bit resources")?;
    let ship = entity_handle(dropship as u32, g.get(unit::unit_id_generation, dropship));
    let loaded = entity_handle(cargo as u32, g.get(unit::unit_id_generation, cargo));
    let turret_handle = entity_handle(turret as u32, g.get(unit::unit_id_generation, turret));
    let gun = fixture.slab.row(turret_handle).context("attached turret")?;
    ensure!(gun.observer_keys == [0; 2]);
    let child = fixture.slab.row(loaded).context("loaded unit")?;
    ensure!(child.carrier_handle == ship && child.status & unit_t::status_flag_loaded != 0);
    let ship_ext = fixture
        .slab
        .extension(fixture.slab.row(ship).unwrap().ext_idx, Extension::Unit)
        .unwrap();
    ensure!(ship_ext[0] == 1 && ship_ext[8..16].contains(&loaded));
    ensure!(
        fixture.slab.resources[0].amount == 80_000
            && fixture.slab.resources[0].attachment_state & RESOURCE_DEPLETED == 0
    );
    ensure!(fixture
        .slab
        .resources
        .iter()
        .skip(1)
        .all(|r| r.attachment_state == RESOURCE_DEPLETED));
    ensure!(
        fixture.slab.bitplanes.0[Plane::Psi as usize + Pov::Second as usize]
            .iter()
            .any(|&w| w != 0)
    );
    ensure!(
        fixture.slab.bitplanes.0[Plane::Detected as usize + Pov::Second as usize]
            .iter()
            .any(|&w| w != 0)
    );

    let visible: Vec<_> = fixture
        .slab
        .entities
        .iter()
        .filter(|r| r.observer_keys[0] & OBSERVABLE != 0)
        .collect();
    ensure!(
        visible.len() > TOKENS,
        "overflow fixture has only {} visible tokens",
        visible.len()
    );
    g.set(unit::order_target_unit, marine, UNIT_CAP as u16);
    let malformed = project_bw_sim(&g, t, &map.resources)
        .err()
        .context("bad reference projected successfully")?;
    ensure!(
        malformed.slot == marine as u32
            && malformed.field == "unit.order_target_unit"
            && malformed.reason == ProjectReason::MissingIdentity(UNIT_CAP)
    );
    fixture.slab.header.epoch = 7;
    fixture.slab.header.elapsed_frames = 8;
    Ok(fixture)
}

fn pages(slab: &WorldSlab, map: &StaticMap, pov: Pov) -> Vec<DenseObs> {
    let zero = encode_obs_cpu(slab, map, pov, 0, ENGINE_EXACT);
    let count = zero.scalars[3] as u16;
    std::iter::once(zero)
        .chain((1..count).map(|i| encode_obs_cpu(slab, map, pov, i, ENGINE_EXACT)))
        .collect()
}

fn fog_fixture(fixture: &Fixture, map: &StaticMap, pov: Pov) -> Result<Fixture> {
    let mut before = fixture.slab.clone();
    let hidden: Vec<_> = before
        .entities
        .iter()
        .filter(|r| {
            r.owner() == 1 - pov as usize && r.observer_keys[pov as usize] & OBSERVABLE == 0
        })
        .map(|r| r.handle)
        .collect();
    ensure!(!hidden.is_empty(), "no hidden entities in {}", fixture.name);
    let observer = before
        .entities
        .iter_mut()
        .find(|r| r.owner() == pov as usize && r.observer_keys[pov as usize] & OBSERVABLE != 0)
        .context("fog fixture has no own observer")?;
    observer.target_handle = hidden[0];
    let width = before.header.width as usize;
    let dark: Vec<_> = (0..width * before.header.height as usize)
        .filter(|&i| {
            !before
                .bitplanes
                .get(Plane::Visible, pov, i % width, i / width)
        })
        .collect();
    ensure!(!dark.is_empty(), "no fogged terrain in {}", fixture.name);
    let mut after = before.clone();
    for (i, r) in after.entities.iter_mut().enumerate() {
        if hidden.contains(&r.handle) {
            let tile = dark[(i * 137) % dark.len()];
            r.x = ((tile % width * 32 + 16) << 8) as i32;
            r.y = ((tile / width * 32 + 16) << 8) as i32;
            r.hp ^= 500;
            r.energy ^= 1500;
            r.type_owner ^= ATTACKER;
        }
    }
    let handle = (1..=2048).find(|&h| before.row(h).is_none()).unwrap();
    let mut extra = *after.row(hidden[0]).unwrap();
    extra.handle = handle;
    extra.observer_keys = [handle; 2];
    after.entities.push(extra);
    for (r, geo) in after.resources.iter_mut().zip(&map.resources) {
        let (x, y) = ((geo.x >> 5) as usize, (geo.y >> 5) as usize);
        if !before.bitplanes.get(Plane::Visible, pov, x, y) {
            r.amount ^= 0x4000;
            r.attachment_state ^= RESOURCE_DEPLETED;
            after.bitplanes.set(Plane::Creep, Pov::First, x, y);
            after.bitplanes.set(Plane::Blocking, Pov::First, x, y);
        }
    }
    after.finish();
    let lhs = pages(&before, map, pov);
    let rhs = pages(&after, map, pov);
    ensure!(lhs.len() == rhs.len());
    for (a, b) in lhs.iter().zip(&rhs) {
        let changed = bytes_of(a)
            .iter()
            .zip(bytes_of(b))
            .filter(|(x, y)| x != y)
            .count();
        ensure!(
            changed == 0,
            "{} {pov:?}: {changed} fog-leaking bytes",
            fixture.name
        );
    }
    Ok(Fixture {
        name: "fog mutation",
        slab: after,
    })
}

fn action_round_trip(fixtures: &[Fixture], map: &StaticMap) -> Result<[Fixture; 2]> {
    let slab = &fixtures
        .iter()
        .find(|f| f.slab.bucket() == Bucket::Overflow && f.name.starts_with("overflow"))
        .context("overflow fixture")?
        .slab;
    let pov = Pov::First;
    let pages = pages(slab, map, pov);
    ensure!(pages.len() == 2 && pages[1].handle_sidecar[0] == 257);
    ensure!(pages[0].meta[2] == 8 | MORE_PAGES && pages[1].meta[2] == 8);
    let sidecar = ActionSidecar::from_pages(&pages, slab, pov)?;
    let visible: Vec<_> = slab
        .entities
        .iter()
        .filter(|r| r.observer_keys[0] & OBSERVABLE != 0)
        .collect();
    let worker = visible
        .iter()
        .position(|r| r.type_owner & WORKER != 0)
        .context("worker token")?;
    let marine = visible
        .iter()
        .position(|r| {
            r.unit_type() == ut::Terran_Marine && r.status & unit_t::status_flag_loaded == 0
        })
        .context("marine token")?;
    let enemy = visible
        .iter()
        .position(|r| r.unit_type() == ut::Protoss_Zealot)
        .context("enemy token")?;
    let second_page = visible
        .iter()
        .enumerate()
        .skip(TOKENS)
        .find(|&(i, r)| {
            r.owner() == 0 && pages[i / TOKENS].verb_masks[i % TOKENS] & Verb::Move.mask() != 0
        })
        .context("move source on second page")?
        .0;
    let attacker = if enemy < TOKENS { second_page } else { marine };
    let command = |i: usize, verb: Verb, kind: TargetKind| {
        let mut c = ActionCommand {
            verb: verb as u8,
            target_kind: kind as u8,
            page: (i / TOKENS) as u16,
            ..ActionCommand::zeroed()
        };
        let token = i % TOKENS;
        c.source_mask[token / 32] = 1 << (token % 32);
        c
    };
    let mut packet = ActionPacket {
        commands: [
            ActionCommand {
                x: 649,
                y: 231,
                queued: 1,
                ..command(marine, Verb::Move, TargetKind::Pixel)
            },
            ActionCommand {
                x: 15,
                y: 11,
                arg: ut::Terran_Supply_Depot,
                ..command(worker, Verb::Build, TargetKind::Tile)
            },
            ActionCommand {
                target_page: (enemy / TOKENS) as u16,
                target_token: (enemy % TOKENS) as u16,
                ..command(attacker, Verb::Attack, TargetKind::Unit)
            },
            ActionCommand {
                x: 301,
                y: 219,
                ..command(second_page, Verb::Move, TargetKind::Pixel)
            },
        ],
    };
    ensure!(
        packet.commands[2].page != packet.commands[2].target_page,
        "cross-page command fixture lost coverage"
    );
    let decoded = decode_action_cpu(&packet, &sidecar, slab, pov)?;
    ensure!(
        decoded
            == [
                DecodedCmd {
                    sources: vec![visible[marine].handle],
                    verb: Verb::Move,
                    target: Target::Pixel(649, 231),
                    arg: 0,
                    queued: true
                },
                DecodedCmd {
                    sources: vec![visible[worker].handle],
                    verb: Verb::Build,
                    target: Target::Tile(15, 11),
                    arg: ut::Terran_Supply_Depot,
                    queued: false
                },
                DecodedCmd {
                    sources: vec![visible[attacker].handle],
                    verb: Verb::Attack,
                    target: Target::Unit(visible[enemy].handle),
                    arg: 0,
                    queued: false
                },
                DecodedCmd {
                    sources: vec![visible[second_page].handle],
                    verb: Verb::Move,
                    target: Target::Pixel(301, 219),
                    arg: 0,
                    queued: false
                },
            ]
    );
    let mut ended = slab.clone();
    ended.header.status |= TERMINAL;
    ended.header.elapsed_frames = 3;
    ended.header.players[0].reward_bits = 1.0f32.to_bits();
    let terminal = encode_obs_cpu(&ended, map, pov, 0, ENGINE_EXACT);
    ensure!(
        terminal.meta
            == [
                slab.header.epoch,
                slab.header.frame,
                3 | TERMINAL_OBS | MORE_PAGES,
                1.0f32.to_bits()
            ]
    );
    ensure!(decode_action_cpu(&packet, &sidecar, &ended, pov) == Err(ActionError::Terminal));
    let terminal_fixture = Fixture {
        name: "terminal page",
        slab: ended.clone(),
    };
    ended.header.status = 0;
    ended.header.epoch += 1;
    ended.header.frame = 0;
    ended.header.elapsed_frames = 0;
    ended.header.players[0].reward_bits = 0;
    ensure!(decode_action_cpu(&packet, &sidecar, &ended, pov) == Err(ActionError::StaleSidecar));
    packet.commands[2].target_token = 256;
    ensure!(decode_action_cpu(&packet, &sidecar, slab, pov) == Err(ActionError::Target));
    Ok([
        terminal_fixture,
        Fixture {
            name: "reset page",
            slab: ended,
        },
    ])
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct View {
    slab_base: u32,
    pov: u32,
    page: u32,
    engine_id: u32,
}

#[derive(Clone, Copy)]
enum Layout {
    Dense,
    Compact,
}

impl Layout {
    fn entry(self) -> &'static str {
        match self {
            Self::Dense => "encode",
            Self::Compact => "encode_compact",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Dense => "dense",
            Self::Compact => "compact",
        }
    }

    fn bytes(self) -> usize {
        match self {
            Self::Dense => DENSE_OBS_BYTES,
            Self::Compact => COMPACT_OBS_BYTES,
        }
    }

    fn logical_bytes(self) -> usize {
        FORECAST_INPUT_BYTES
            + self.bytes()
            + match self {
                Self::Dense => 2 * CELLS,
                Self::Compact => 0,
            }
    }
}

fn output_buffer(gpu: &Gpu, views: usize, bytes: usize, readback: bool) -> wgpu::Buffer {
    gpu.dev.create_buffer(&wgpu::BufferDescriptor {
        label: Some("observations"),
        size: (views * bytes) as u64,
        usage: if readback {
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC
        } else {
            wgpu::BufferUsages::STORAGE
        },
        mapped_at_creation: false,
    })
}

fn check_gpu<T: Pod>(
    gpu: &Gpu,
    pipe: &wgpu::ComputePipeline,
    fixtures: &[Fixture],
    map: &StaticMap,
    encode: fn(&WorldSlab, &StaticMap, Pov, u16, u32) -> T,
) -> Result<usize> {
    let mut slabs = Vec::new();
    let mut views = Vec::new();
    let mut expected = Vec::new();
    for fixture in fixtures {
        let slab_base = slabs.len() as u32;
        ensure!(fixture.slab.entities.len() <= MAX_GPU_ROWS);
        fixture.slab.write_words(fixture.slab.bucket(), &mut slabs);
        for pov in Pov::ALL {
            let visible = fixture
                .slab
                .entities
                .iter()
                .filter(|r| r.observer_keys[pov as usize] & OBSERVABLE != 0)
                .count();
            for page in 0..visible.div_ceil(TOKENS).max(1) {
                views.push(View {
                    slab_base,
                    pov: pov as u32,
                    page: page as u32,
                    engine_id: ENGINE_EXACT,
                });
                let obs = encode(&fixture.slab, map, pov, page as u16, ENGINE_EXACT);
                expected.push((fixture.name, pov, page, obs));
            }
        }
    }
    let b_world = gpu.upload(cast_slice(&slabs), wgpu::BufferUsages::STORAGE);
    let b_map = gpu.upload(cast_slice(&map.gpu_words()), wgpu::BufferUsages::STORAGE);
    let b_views = gpu.upload(cast_slice(&views), wgpu::BufferUsages::STORAGE);
    let output = output_buffer(gpu, views.len(), size_of::<T>(), true);
    let bind = gpu.bind(pipe, &[&b_world, &b_map, &b_views, &output]);
    // Force a two-dimensional grid and leave a partial last row to exercise linear dispatch IDs.
    let dispatch_x = 3;
    gpu.run(
        pipe,
        &bind,
        (dispatch_x, (views.len() as u32).div_ceil(dispatch_x)),
        1,
    );
    let got = gpu.read_i32(&output);
    ensure!(got.len() * 4 == views.len() * size_of::<T>());
    for ((fixture, pov, page, want), actual) in expected
        .iter()
        .zip(cast_slice::<_, u8>(&got).chunks_exact(size_of::<T>()))
    {
        if let Some(i) = bytes_of(want).iter().zip(actual).position(|(a, b)| a != b) {
            anyhow::bail!("{fixture} {pov:?} page {page}: CPU/GPU mismatch at byte {i}, CPU {:02x}, GPU {:02x}", bytes_of(want)[i], actual[i]);
        }
    }
    Ok(views.len())
}

fn reference(map: &StaticMap, width: u32, height: u32) -> (WorldSlab, StaticMap) {
    let mut map = StaticMap {
        height: map.height,
        walkable: map.walkable,
        unit_features: map.unit_features,
        resources: map.resources.clone(),
    };
    let mut slab = WorldSlab::new(width, height);
    map.resources
        .resize_with(RESOURCE_CAPACITY, || StaticResource {
            x: 0,
            y: 0,
            unit_type: ut::Resource_Mineral_Field,
            footprint: [64, 32],
        });
    for (i, r) in map.resources.iter_mut().enumerate() {
        if r.x == 0 && r.y == 0 {
            r.x = ((i % width as usize) as i32 * 32) + 16;
            r.y = ((i / width as usize) as i32 * 32) + 16;
        }
        slab.resources.push(ResourceRow {
            handle: 0x80000000 | (i as u32 + 1),
            amount: 1500,
            ..ResourceRow::zeroed()
        });
    }
    for y in 0..height as usize {
        for x in 0..width as usize {
            slab.bitplanes.set(Plane::Explored, Pov::First, x, y);
            if x < width as usize * 3 / 4 {
                slab.bitplanes.set(Plane::Visible, Pov::First, x, y);
            }
            if (x + y) % 23 == 0 {
                slab.bitplanes.set(Plane::Creep, Pov::First, x, y);
            }
        }
    }
    for i in 0..128u32 {
        let ty = if i < 64 {
            ut::Terran_Marine
        } else {
            ut::Zerg_Zergling
        };
        let owner = u32::from(i >= 64);
        let handle = entity_handle(i, 0);
        let (x, y) = (
            16 + (i * 17 % (width * 24 - 16)),
            16 + (i * 53 % (height * 32 - 16)),
        );
        slab.entities.push(DynamicRow {
            x: (x << 8) as i32,
            y: (y << 8) as i32,
            hp: map.unit_features[ty as usize].max_hp,
            status: unit_t::status_flag_completed | unit_t::status_flag_can_move,
            handle,
            type_owner: ty as u32 | (owner << 16) | ATTACKER,
            observer_keys: [OBSERVABLE | DETECTED | handle, 0],
            order_phase_heading: (i * 2) << 24,
            ..DynamicRow::zeroed()
        });
    }
    slab.finish();
    (slab, map)
}

fn density_edge_fixture(map: &StaticMap) -> (Fixture, StaticMap) {
    let (mut slab, mut map) = reference(map, 100, 71);
    let mut row = slab.entities[0];
    row.x = (32 * 32) << 8;
    row.y = (31 * 32) << 8;
    row.target_handle = entity_handle(1023, 1);
    slab.entities.resize(MAX_GPU_ROWS, row);
    for (i, row) in slab.entities.iter_mut().enumerate() {
        row.handle = entity_handle((i % 1024) as u32, (i / 1024) as u32);
        row.observer_keys[0] |= OBSERVABLE;
    }
    let origin = StaticResource {
        x: 32 * 32,
        y: 31 * 32,
        ..map.resources[0]
    };
    map.resources.resize(259, origin);
    slab.resources.resize(
        259,
        ResourceRow {
            amount: 32_768,
            ..ResourceRow::zeroed()
        },
    );
    slab.bitplanes.set(Plane::Visible, Pov::First, 32, 31);
    // The 40th cell spans native x=63..=64. Adjacent creep and vision must not combine.
    slab.bitplanes.set(Plane::Creep, Pov::First, 63, 31);
    slab.bitplanes.set(Plane::Visible, Pov::Second, 64, 31);
    slab.bitplanes.set(Plane::Explored, Pov::Second, 63, 31);
    slab.bitplanes.set(Plane::Visible, Pov::Second, 100, 31);
    slab.bitplanes.set(Plane::Visible, Pov::Second, 64, 71);
    slab.bitplanes.set(Plane::Creep, Pov::First, 32, 31);
    slab.finish();
    (
        Fixture {
            name: "100x71, saturated density, 2048 rows",
            slab,
        },
        map,
    )
}

fn measure(
    gpu: &Gpu,
    pipe: &wgpu::ComputePipeline,
    slab: &WorldSlab,
    map: &StaticMap,
    batch: u32,
    reps: u32,
    label: &str,
    layout: Layout,
) -> Result<()> {
    let mut words = Vec::new();
    slab.write_words(Bucket::Rows128, &mut words);
    ensure!(words.len() * 4 == SMALL_SLAB_BYTES);
    let limit = (u64::from(gpu.limits.max_storage_buffer_binding_size)
        .min(gpu.limits.max_buffer_size) as usize
        / SMALL_SLAB_BYTES.max(layout.bytes())) as u32;
    ensure!(limit != 0, "adapter cannot bind an ABI slab");
    let chunk = batch.min(limit);
    let b_map = gpu.upload(cast_slice(&map.gpu_words()), wgpu::BufferUsages::STORAGE);
    let b_world = gpu.upload(
        cast_slice(&words.repeat(chunk as usize)),
        wgpu::BufferUsages::STORAGE,
    );
    let mut remaining = batch;
    let (mut gpu_sec, mut wall_sec) = (0.0, 0.0);
    while remaining != 0 {
        let n = remaining.min(chunk);
        let views: Vec<_> = (0..n)
            .map(|i| View {
                slab_base: i * words.len() as u32,
                pov: 0,
                page: 0,
                engine_id: ENGINE_EXACT,
            })
            .collect();
        let b_views = gpu.upload(cast_slice(&views), wgpu::BufferUsages::STORAGE);
        let output = output_buffer(gpu, n as usize, layout.bytes(), false);
        let bind = gpu.bind(pipe, &[&b_world, &b_map, &b_views, &output]);
        let grid = lite_wgsl::grid(n);
        gpu.run(pipe, &bind, grid, 2);
        let timing = gpu.run(pipe, &bind, grid, reps);
        gpu_sec += timing
            .gpu
            .context("adapter produced no usable GPU timestamps")?;
        wall_sec += timing.wall;
        remaining -= n;
    }
    let decisions = f64::from(batch) * f64::from(reps);
    let ns = gpu_sec * 1e9 / decisions;
    println!("{label} batch {batch} × {reps} (binding {chunk}): GPU {:.3} ms, wall {:.3} ms, {:.2} GB/s, {:.1} ns/decision, K8 {:.2} ns/gf ({:.3}M gf/s), K24 {:.2} ns/gf ({:.3}M gf/s)",
        gpu_sec * 1000.0, wall_sec * 1000.0, layout.logical_bytes() as f64 / ns, ns, ns / 8.0, 8000.0 / ns, ns / 24.0, 24000.0 / ns);
    Ok(())
}

pub fn run(
    data: &Path,
    map_path: &Path,
    parity: &Path,
    batches: &[u32],
    reps: u32,
    label: &str,
    cpu_only: bool,
    density_sweep: bool,
) -> Result<()> {
    ensure!(
        reps != 0 && !batches.is_empty() && batches.iter().all(|&n| n != 0),
        "batch and reps must be positive"
    );
    validate_shader(OBS_ENCODE_WGSL)?;
    let assets = Assets::load(data, map_path)?;
    let t = assets.tables();
    let map = StaticMap::from_tables(&t, map_resources(&t));
    let mut fixtures = micro_fixtures(&assets, &t, &map)?;
    fixtures.push(replay_fixture(&assets, &t, &map, "tt_1", "tt", parity)?);
    fixtures.push(replay_fixture(&assets, &t, &map, "tz_1", "tz", parity)?);
    fixtures.push(synthetic(&t, &map)?);
    for f in &fixtures {
        println!(
            "{} frame {}: {} entities, {} resources, {} queues, {} events",
            f.name,
            f.slab.header.frame,
            f.slab.entities.len(),
            f.slab.resources.len(),
            f.slab.queues.len(),
            f.slab.events.len()
        );
    }
    let mutations = [3, 4]
        .into_iter()
        .flat_map(|i| Pov::ALL.map(|p| (i, p)))
        .map(|(i, p)| fog_fixture(&fixtures[i], &map, p))
        .collect::<Result<Vec<_>>>()?;
    fixtures.extend(mutations);
    println!("fog: 0 changed bytes per page across 4 hidden-enemy mutation cases");
    fixtures.extend(action_round_trip(&fixtures, &map)?);
    println!("actions: pixel, build tile, cross-page target, terminal and stale epoch passed");
    let dummy = WorldSlab::new(128, 128);
    let mut words = Vec::new();
    dummy.write_words(Bucket::Rows128, &mut words);
    dummy.write_words(Bucket::Rows256, &mut words);
    ensure!(words.len() * 4 == SMALL_SLAB_BYTES + LARGE_SLAB_BYTES);
    println!("ABI bytes: header {}, row {}, resource {}, bitplanes {}, queue {}, event {}, dense {}, action {}",
        size_of::<SlabHeader>(), size_of::<DynamicRow>(), size_of::<ResourceRow>(), size_of::<Bitplanes>(),
        size_of::<QueueNode>(), size_of::<TimedEvent>(), size_of::<DenseObs>(), size_of::<ActionPacket>());
    if cpu_only {
        return Ok(());
    }

    let gpu = lite_wgsl::gpu()?;
    println!("adapter {} [{label}]", gpu.name);
    let (slab, timing_map) = reference(&map, t.map.tile_width, t.map.tile_height);
    let timing_fixture = [Fixture {
        name: "128-row timing reference",
        slab,
    }];
    let (odd_fixture, odd_map) = density_edge_fixture(&map);
    let (small_slab, small_map) = reference(&map, 43, 61);
    let small_fixture = [Fixture {
        name: "43x61, padded minimap",
        slab: small_slab,
    }];
    let odd_fixture = [odd_fixture];

    let mut variants = vec![("2k", OBS_ENCODE_WGSL)];
    let four_k;
    if density_sweep {
        four_k = OBS_ENCODE_WGSL.replace(
            "const DENSITY_WORDS: u32 = 512u;",
            "const DENSITY_WORDS: u32 = 1024u;",
        );
        ensure!(
            four_k != OBS_ENCODE_WGSL,
            "density sweep did not specialize the shader"
        );
        validate_shader(&four_k)?;
        variants.push(("4k", &four_k));
    }
    let mut encoders = Vec::new();
    for (scratch, source) in variants {
        for layout in [Layout::Dense, Layout::Compact] {
            let name = format!("{}-{scratch}", layout.name());
            let pipe = gpu.pipeline(source, layout.entry());
            let verify = |fixtures: &[Fixture], map: &StaticMap| match layout {
                Layout::Dense => check_gpu(&gpu, &pipe, fixtures, map, encode_obs_cpu),
                Layout::Compact => check_gpu(&gpu, &pipe, fixtures, map, encode_obs_compact_cpu),
            };
            let parity = verify(&fixtures, &map)? + verify(&timing_fixture, &timing_map)?;
            let edge = verify(&odd_fixture, &odd_map)? + verify(&small_fixture, &small_map)?;
            println!(
                "CPU/GPU parity {name}: {parity}/{parity} pages × {} bytes, plus {edge} edge pages",
                layout.bytes()
            );
            encoders.push((name, layout, pipe));
        }
    }
    for (i, &batch) in batches.iter().enumerate() {
        // Reverse the order on alternating batches. The A/B runner also reverses the batch order.
        for j in 0..encoders.len() {
            let j = if i % 2 == 0 {
                j
            } else {
                encoders.len() - 1 - j
            };
            let (name, layout, pipe) = &encoders[j];
            measure(
                &gpu,
                pipe,
                &timing_fixture[0].slab,
                &timing_map,
                batch,
                reps,
                name,
                *layout,
            )?;
        }
    }
    Ok(())
}

fn validate_shader(source: &str) -> Result<()> {
    let module = wgpu::naga::front::wgsl::parse_str(source)
        .map_err(|e| anyhow::anyhow!("{}", e.emit_to_string(source)))?;
    wgpu::naga::valid::Validator::new(
        wgpu::naga::valid::ValidationFlags::all(),
        // The core WGSL pack2x16float builtin does not require the optional f16 type.
        wgpu::naga::valid::Capabilities::default()
            | wgpu::naga::valid::Capabilities::SHADER_FLOAT16_IN_FLOAT32,
    )
    .validate(&module)
    .map_err(|e| anyhow::anyhow!("{}", e.emit_to_string(source)))?;
    Ok(())
}
