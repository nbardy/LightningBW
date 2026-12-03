use crate::*;
use bw_sim::common as cm;
use bw_sim::enums::{bullet_t, player_t, tile_t, unit_t, unit_type_t, unit_types, weapon_types};
use bw_sim::game::{list, GameState};
use bw_sim::layout::*;
use bw_sim::mem::{Fld, Mem};
use bw_sim::orders_build_production::is_in_psionic_matrix_range;
use bw_sim::tables::Tables;
use bw_sim::types::{xy, Xy, NIL};
use bw_sim::vision_fog_creep::{unit_can_detect, unit_sight_range};
use bytemuck::Zeroable;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectReason {
    SourceError(u32),
    InvalidValue(i64),
    InvalidList(u16),
    MissingIdentity(u32),
    DuplicateIdentity(u32),
    MissingResourceGeometry,
    UnsupportedMap,
    UnsupportedPlayers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectError {
    pub slot: u32,
    pub field: &'static str,
    pub reason: ProjectReason,
}

impl fmt::Display for ProjectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "bw-sim slot {} field {}: {:?}",
            self.slot, self.field, self.reason
        )
    }
}

impl std::error::Error for ProjectError {}

fn err(slot: impl Into<u32>, field: &'static str, reason: ProjectReason) -> ProjectError {
    ProjectError {
        slot: slot.into(),
        field,
        reason,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StaticResource {
    pub x: i32,
    pub y: i32,
    pub unit_type: u16,
    pub footprint: [u16; 2],
}

pub fn map_resources(tables: &Tables<'_>) -> Vec<StaticResource> {
    tables
        .map
        .initial_units
        .iter()
        .filter_map(|r| {
            let unit_type = r.unit_type as u16;
            let row = tables.units.get(unit_type as usize)?;
            (row.flags as u32 & unit_type_t::flag_resource != 0).then_some(StaticResource {
                x: r.x,
                y: r.y,
                unit_type,
                footprint: [row.placement_w as u16, row.placement_h as u16],
            })
        })
        .collect()
}

pub(crate) fn map_identity(t: &Tables<'_>, resources: &[StaticResource]) -> u32 {
    let m = &t.map;
    let mut hash = 0x811c9dc5u32;
    for word in [m.tile_width, m.tile_height, m.tileset_index]
        .into_iter()
        .chain(m.initial_tile_flags.iter().map(|&v| u32::from(v)))
        .chain(m.initial_tile_mega.iter().map(|&v| u32::from(v)))
        .chain(
            resources
                .iter()
                .flat_map(|r| [r.x as u32, r.y as u32, r.unit_type as u32]),
        )
    {
        hash = (hash ^ word).wrapping_mul(0x01000193);
    }
    hash
}

fn slots<M: Mem>(
    g: &GameState<'_, M>,
    head: bw_sim::game::List,
    link: Fld<u16>,
    bounds: std::ops::Range<u32>,
    field: &'static str,
) -> Result<Vec<u16>, ProjectError> {
    let mut result = Vec::new();
    let mut seen = vec![false; bounds.len()];
    let mut at = g.list_front(head);
    let mut prev = NIL;
    while at != NIL {
        let pos = u32::from(at);
        if !bounds.contains(&pos)
            || seen[(pos - bounds.start) as usize]
            || g.get_at(link, at, 0) != prev
        {
            return Err(err(head.slot, field, ProjectReason::InvalidList(at)));
        }
        seen[(pos - bounds.start) as usize] = true;
        result.push(at);
        prev = at;
        at = g.link_next(link, at);
    }
    if g.get_at(head.f, head.slot, 1) != prev {
        return Err(err(head.slot, field, ProjectReason::InvalidList(prev)));
    }
    Ok(result)
}

fn reference(
    ids: &[u32],
    source: u16,
    field: &'static str,
    target: u16,
) -> Result<u32, ProjectError> {
    if target == NIL {
        return Ok(0);
    }
    ids.get(target as usize)
        .copied()
        .filter(|&id| id != 0)
        .ok_or_else(|| err(source, field, ProjectReason::MissingIdentity(target as u32)))
}

fn point(slot: u16, field: &'static str, p: Xy) -> Result<u32, ProjectError> {
    let x = i16::try_from(p.x)
        .map_err(|_| err(slot, field, ProjectReason::InvalidValue(p.x as i64)))?;
    let y = i16::try_from(p.y)
        .map_err(|_| err(slot, field, ProjectReason::InvalidValue(p.y as i64)))?;
    Ok(x as u16 as u32 | (y as u16 as u32) << 16)
}

fn raw<M: Mem>(g: &GameState<'_, M>, out: &mut Vec<u32>, base: u32, stride: u32, index: u32) {
    let start = base + index * stride;
    out.extend((start..start + stride).map(|i| g.mem.rd(i)));
}

fn sprite_continuation<M: Mem>(
    g: &GameState<'_, M>,
    slab: &mut WorldSlab,
    sp: u16,
) -> Result<u32, ProjectError> {
    let images = slots(
        g,
        list(sprite::images, sp as u32),
        image::link,
        0..IMAGE_CAP,
        "sprite.images",
    )?;
    let mut data = vec![sp as u32, images.len() as u32];
    raw(g, &mut data, sprite::BASE, sprite::STRIDE, sp as u32);
    for i in images {
        data.push(i as u32);
        raw(g, &mut data, image::BASE, image::STRIDE, i as u32);
    }
    Ok(slab.push_extension(Extension::Image, &data))
}

fn player_record<M: Mem>(g: &GameState<'_, M>, p: u32) -> PlayerRecord {
    let mut record = PlayerRecord {
        minerals: g.get(player::current_minerals, p),
        gas: g.get(player::current_gas, p),
        supply_used: std::array::from_fn(|i| g.get_at(player::supply_used, p, i as u32)),
        supply_max: std::array::from_fn(|i| g.get_at(player::supply_available, p, i as u32)),
        source_player: p,
        race: g.get(player::race, p) as u32,
        victory: g.get(player::victory_state, p),
        timing: [
            g.get0(game::order_timer_counter),
            g.get0(game::secondary_order_timer_counter),
            g.get0(game::trigger_timer),
            g.get0(game::update_tiles_countdown),
            0,
            0,
        ],
        ..PlayerRecord::zeroed()
    };
    for i in 0..N_TECHS {
        let mask = 1 << (i % 32);
        record.tech[i as usize / 32] |= u32::from(g.get_at(player::tech_researched, p, i)) * mask;
        record.tech_researching[i as usize / 32] |=
            u32::from(g.get_at(player::tech_researching, p, i)) * mask;
    }
    for i in 0..N_UPGRADES {
        let level = g.get_at(player::upgrade_levels, p, i) as u32;
        let mask = 1 << (i % 32);
        record.upgrade_levels[i as usize / 4] |= level << (8 * (i % 4));
        record.upgraded[i as usize / 32] |= u32::from(level != 0) * mask;
        record.upgrading[i as usize / 32] |=
            u32::from(g.get_at(player::upgrade_upgrading, p, i)) * mask;
    }
    record
}

fn queue<M: Mem>(
    g: &GameState<'_, M>,
    slab: &mut WorldSlab,
    ids: &[u32],
    u: u16,
) -> Result<u32, ProjectError> {
    let orders = slots(
        g,
        list(unit::order_queue, u as u32),
        order::link,
        0..ORDER_CAP,
        "unit.order_queue",
    )?;
    let first = slab.queues.len();
    for slot in orders {
        let order_type = u32::from(g.get(order::order_type, slot));
        let target = reference(ids, u, "order.target_unit", g.get(order::target_unit, slot))?;
        let arg = u32::from(g.get(order::target_unit_type, slot));
        let index = slab.queues.len() as u32 + 1;
        slab.queues.push(QueueNode {
            next_kind: (index + 1) | QUEUE_ORDER << 16 | order_type << 18,
            owner: ids[u as usize],
            target_arg: if target == 0 { arg | 1 << 31 } else { target },
            time_point: point(u, "order.target_pos", g.get_xy(order::target_pos, slot))?,
        });
        if target != 0 && arg != unit_types::None as u32 {
            slab.push_extension(Extension::Order, &[index, arg]);
        }
    }
    for i in 0..5 {
        let ty = g.get_at(unit::build_queue, u, i);
        if ty == unit_types::None {
            break;
        }
        slab.queues.push(QueueNode {
            next_kind: (slab.queues.len() as u32 + 2) | (QUEUE_BUILD << 16),
            owner: ids[u as usize],
            target_arg: ty as u32,
            time_point: i,
        });
    }
    if slab.queues.len() == first {
        return Ok(0);
    }
    slab.queues.last_mut().unwrap().next_kind &= !0xffff;
    Ok(first as u32 + 1)
}

fn entity<M: Mem>(
    g: &GameState<'_, M>,
    t: &Tables<'_>,
    slab: &mut WorldSlab,
    ids: &[u32],
    players: &[u32; 2],
    u: u16,
    inaccessible: bool,
) -> Result<DynamicRow, ProjectError> {
    let unit_type = g.get(unit::unit_type, u);
    let dat = t.units.get(unit_type as usize).ok_or_else(|| {
        err(
            u,
            "unit.unit_type",
            ProjectReason::InvalidValue(unit_type as i64),
        )
    })?;
    let sp = g.get(thingy::sprite, u);
    if u32::from(sp) >= SPRITE_CAP {
        return Err(err(
            u,
            "unit.sprite",
            ProjectReason::InvalidValue(sp as i64),
        ));
    }
    let source_owner = g.get(unit::owner, u) as u32;
    if source_owner >= N_PLAYERS {
        return Err(err(
            u,
            "unit.owner",
            ProjectReason::InvalidValue(source_owner as i64),
        ));
    }
    let owner = players.iter().position(|&p| p == source_owner).unwrap_or(2);
    let status = g.get(unit::status_flags, u);
    let mut caps = 0;
    let flags = dat.flags as u32;
    caps |= u32::from(flags & unit_type_t::flag_worker != 0) * WORKER;
    caps |= u32::from(flags & unit_type_t::flag_building != 0) * BUILDING;
    caps |= u32::from(flags & unit_type_t::flag_resource != 0) * RESOURCE;
    caps |= u32::from(dat.space_provided > 0) * TRANSPORT;
    caps |= u32::from(is_producer(unit_type)) * PRODUCER;
    caps |= u32::from(unit_type == unit_types::Terran_Siege_Tank_Siege_Mode) * SIEGED;
    let raw_subunit = g.get(unit::subunit, u);
    let subunit = reference(ids, u, "unit.subunit", raw_subunit)?;
    caps |= u32::from(
        cm::unit_or_subunit_ground_weapon(g, u) != weapon_types::None
            || cm::unit_or_subunit_air_weapon(g, u) != weapon_types::None
            || matches!(
                unit_type,
                unit_types::Protoss_Carrier | unit_types::Protoss_Reaver
            ),
    ) * ATTACKER;
    let target = reference(
        ids,
        u,
        "unit.order_target_unit",
        g.get(unit::order_target_unit, u),
    )?;
    let loaded = status & unit_t::status_flag_loaded != 0;
    let fighter = matches!(
        unit_type,
        unit_types::Protoss_Interceptor | unit_types::Protoss_Scarab
    );
    let carrier = match (loaded, fighter) {
        (true, _) => reference(
            ids,
            u,
            "unit.connected_unit",
            g.get(unit::connected_unit, u),
        )?,
        (false, true) => reference(
            ids,
            u,
            "fighter.parent",
            g.get(unit_union::fighter_parent, u),
        )?,
        (false, false) => 0,
    };
    if loaded && carrier == 0 {
        return Err(err(
            u,
            "unit.connected_unit",
            ProjectReason::MissingIdentity(NIL as u32),
        ));
    }
    let mut cargo = [0; 8];
    if caps & TRANSPORT != 0 {
        for (i, raw_id) in cm::loaded_units(g, u).into_iter().enumerate() {
            let child = cm::get_unit_2(g, raw_id as u32);
            if child != NIL {
                cargo[i] = reference(ids, u, "transport.loaded_units", child)?;
                if g.get(unit::connected_unit, child) != u {
                    return Err(err(
                        u,
                        "transport.loaded_units",
                        ProjectReason::MissingIdentity(raw_id as u32),
                    ));
                }
            }
        }
    }
    let hp = g.get(thingy::hp, u);
    let phase = g.get(unit::order_state, u);
    let phase = u8::try_from(phase).map_err(|_| {
        err(
            u,
            "unit.order_state",
            ProjectReason::InvalidValue(phase as i64),
        )
    })?;
    let ground = g.get(unit::ground_weapon_cooldown, u);
    let air = g.get(unit::air_weapon_cooldown, u);
    let wake = g.get(unit::main_order_timer, u);
    let locked = status
        & (unit_t::status_flag_order_not_interruptible | unit_t::status_flag_iscript_nobrk)
        != 0;
    let remaining = g.get(unit::remaining_build_time, u);
    let build = g.get(unit::current_build_unit, u);
    let (prod_left, prod_type) = if build == NIL {
        (remaining, unit_type)
    } else {
        reference(ids, u, "unit.current_build_unit", build)?;
        (
            g.get(unit::remaining_build_time, build),
            g.get(unit::unit_type, build),
        )
    };
    let mut count = cargo.iter().filter(|&&h| h != 0).count() as u32;
    if matches!(
        unit_type,
        unit_types::Protoss_Carrier | unit_types::Protoss_Reaver
    ) {
        count = g
            .get(unit_union::carrier_inside_count, u)
            .wrapping_add(g.get(unit_union::carrier_outside_count, u));
    }
    let path_slot = g.get(unit::path, u);
    let path_ext = if path_slot == NIL {
        0
    } else {
        if u32::from(path_slot) >= PATH_CAP {
            return Err(err(
                u,
                "unit.path",
                ProjectReason::InvalidValue(path_slot as i64),
            ));
        }
        let mut data = vec![path_slot as u32];
        raw(g, &mut data, path::BASE, path::STRIDE, path_slot as u32);
        slab.push_extension(Extension::Path, &data)
    };
    let image_ext = if locked {
        sprite_continuation(g, slab, sp)?
    } else {
        0
    };
    let timers = [
        g.get(unit::defensive_matrix_hp, u),
        g.get(unit::defensive_matrix_timer, u),
        g.get(unit::stim_timer, u),
        g.get(unit::ensnare_timer, u),
        g.get(unit::lockdown_timer, u),
        g.get(unit::irradiate_timer, u),
        g.get(unit::stasis_timer, u),
        g.get(unit::plague_timer, u),
        g.get(unit::storm_timer, u),
        g.get(unit::maelstrom_timer, u),
        g.get(unit::acid_spore_count, u),
        g.get(unit::remove_timer, u),
    ];
    let effect_idx = if timers.iter().any(|&v| v != 0) {
        let mut data = timers.map(|v| v as u32).to_vec();
        data.extend((0..9).map(|i| g.get_at(unit::acid_spore_time, u, i) as u32));
        data.extend([
            reference(ids, u, "unit.irradiated_by", g.get(unit::irradiated_by, u))?,
            g.get(unit::irradiate_owner, u) as u32,
        ]);
        slab.push_extension(Extension::Status, &data)
    } else {
        0
    };

    // Raw source records preserve the exact semantics of unit-specific unions and timers.
    // The canonical handles above and in the prefix serve cross-entity consumers.
    let mut data = vec![
        count,
        prod_left as u32,
        prod_type as u32,
        u as u32,
        g.get(unit::unit_id_generation, u),
        path_ext,
        image_ext,
        subunit,
    ];
    data.extend(cargo);
    raw(g, &mut data, thingy::BASE, thingy::STRIDE, u as u32);
    raw(g, &mut data, flingy::BASE, flingy::STRIDE, u as u32);
    raw(g, &mut data, unit::BASE, unit::STRIDE, u as u32);
    let ext_idx = slab.push_extension(Extension::Unit, &data);
    let queue_idx = queue(g, slab, ids, u)?;
    let pose = g.get_xy(flingy::exact_position, u);
    let velocity = g.get_xy(flingy::velocity, u);
    let handle = ids[u as usize];
    let v = g.get(sprite::visibility_flags, sp);
    let observer_keys = std::array::from_fn(|i| {
        if inaccessible || flags & unit_type_t::flag_turret != 0 {
            return 0;
        }
        let detected = !cm::u_cloaked(g, u) && !cm::u_requires_detector(g, u)
            || g.get(unit::detected_flags, u) & (1 << players[i]) != 0;
        let exposed = owner == i || !loaded && v & (1 << players[i]) != 0 && detected;
        handle | (u32::from(exposed) * OBSERVABLE) | (u32::from(detected) * DETECTED)
    });
    let frame = slab.header.frame;
    Ok(DynamicRow {
        x: pose.x,
        y: pose.y,
        vx: velocity.x,
        vy: velocity.y,
        hp,
        shield: g.get(unit::shield_points, u),
        energy: g.get(unit::energy, u),
        status,
        handle,
        type_owner: u32::from(unit_type) | (owner as u32) << 16 | caps,
        order_phase_heading: u32::from(g.get(unit::order_type, u))
            | u32::from(phase) << 16
            | u32::from(g.get(flingy::heading, u)) << 24,
        target_handle: target,
        goal: point(
            u,
            "unit.order_target_pos",
            g.get_xy(unit::order_target_pos, u),
        )?,
        wake_frame: frame + wake.max(0) as u32,
        ground_ready: frame + ground.max(0) as u32,
        air_ready: frame + air.max(0) as u32,
        lock_expiry: if locked { SCRIPT_DEADLINE } else { frame },
        queue_idx,
        carrier_handle: carrier,
        effect_idx,
        observer_keys,
        speed: g.get(flingy::current_speed, u),
        ext_idx,
    })
}

fn is_producer(ty: u16) -> bool {
    matches!(
        ty,
        unit_types::Terran_Command_Center
            | unit_types::Terran_Barracks
            | unit_types::Terran_Factory
            | unit_types::Terran_Starport
            | unit_types::Protoss_Nexus
            | unit_types::Protoss_Gateway
            | unit_types::Protoss_Robotics_Facility
            | unit_types::Protoss_Stargate
            | unit_types::Protoss_Carrier
            | unit_types::Protoss_Reaver
            | unit_types::Zerg_Larva
            | unit_types::Zerg_Hydralisk
            | unit_types::Zerg_Mutalisk
    )
}

fn is_mineral_type(ty: u16) -> bool {
    matches!(
        ty,
        unit_types::Resource_Mineral_Field
            | unit_types::Resource_Mineral_Field_Type_2
            | unit_types::Resource_Mineral_Field_Type_3
    )
}

fn resources<M: Mem>(
    g: &GameState<'_, M>,
    slab: &mut WorldSlab,
    ids: &[u32],
    geometry: &[StaticResource],
) -> Result<(), ProjectError> {
    slab.resources = geometry
        .iter()
        .enumerate()
        .map(|(i, _)| ResourceRow {
            handle: (3 << 30) | (i as u32 + 1),
            attachment_state: RESOURCE_DEPLETED,
            ..ResourceRow::zeroed()
        })
        .collect();
    let mut live_resources: Vec<_> = slab
        .entities
        .iter()
        .copied()
        .filter(|r| r.type_owner & RESOURCE != 0)
        .collect();
    live_resources.sort_unstable_by_key(|r| r.handle);
    for row in live_resources {
        let u = ((row.handle & 0x7ff) - 1) as u16;
        let p = g.get_xy(flingy::position, u);
        let compatible = |r: &StaticResource| {
            (p.x, p.y) == (r.x, r.y)
                && if is_mineral_type(row.unit_type()) {
                    r.unit_type == row.unit_type()
                } else {
                    !is_mineral_type(r.unit_type)
                }
        };
        let at = geometry
            .iter()
            .zip(&slab.resources)
            .position(|(geo, r)| compatible(geo) && r.attachment_state & RESOURCE_ATTACHMENT == 0)
            .ok_or_else(|| {
                err(
                    u,
                    "resource.position",
                    ProjectReason::MissingResourceGeometry,
                )
            })?;
        let stacked = geometry.iter().filter(|r| compatible(r)).nth(1).is_some();
        let r = &mut slab.resources[at];
        // Stacked map patches share geometry. Keep each live patch's exact identity
        // when a different member of the stack depletes and its row becomes free.
        if stacked {
            r.handle = (1 << 31) | row.handle;
        }
        r.amount = g.get(building_union::resource_resource_count, u);
        r.attachment_state = row.handle
            | (u32::from(r.amount <= 0) * RESOURCE_DEPLETED)
            | (u32::from(g.get(building_union::resource_is_being_gathered, u))
                * RESOURCE_GATHERING);
        let gathered = slots(
            g,
            list(building_union::resource_gather_queue, u as u32),
            unit::worker_gather_link,
            0..UNIT_CAP,
            "resource.gather_queue",
        )?;
        let first = slab.queues.len() as u32 + 1;
        for worker in &gathered {
            slab.queues.push(QueueNode {
                next_kind: (slab.queues.len() as u32 + 2) | QUEUE_GATHER << 16,
                owner: r.handle,
                target_arg: reference(ids, u, "resource.gather_worker", *worker)?,
                time_point: 0,
            });
        }
        if !gathered.is_empty() {
            slab.queues.last_mut().unwrap().next_kind &= !0xffff;
            let last = slab.queues.len() as u32;
            r.gather_queue = first | last << 16;
        }
    }
    Ok(())
}

fn events<M: Mem>(
    g: &GameState<'_, M>,
    slab: &mut WorldSlab,
    ids: &[u32],
    t: &Tables<'_>,
) -> Result<(), ProjectError> {
    let active = slots(
        g,
        list(game::active_bullets, 0),
        thingy::link,
        UNIT_CAP..FLINGY_CAP,
        "game.active_bullets",
    )?;
    if active.len() as u32 != g.get0(game::active_bullets_size) {
        return Err(err(
            0u32,
            "game.active_bullets_size",
            ProjectReason::InvalidValue(active.len() as i64),
        ));
    }
    for b in active {
        let state = g.get(bullet::bullet_state, b);
        if !(bullet_t::state_init..=bullet_t::state_hit_near_target).contains(&state) {
            return Err(err(
                b,
                "bullet.state",
                ProjectReason::InvalidValue(state as i64),
            ));
        }
        let sp = g.get(thingy::sprite, b);
        if u32::from(sp) >= SPRITE_CAP {
            return Err(err(
                b,
                "bullet.sprite",
                ProjectReason::InvalidValue(sp as i64),
            ));
        }
        let w = g.get(bullet::weapon_type, b) as u32;
        if w as usize >= t.weapons.len() {
            return Err(err(
                b,
                "bullet.weapon_type",
                ProjectReason::InvalidValue(w as i64),
            ));
        }
        let sequence = slab.events.len() as u32 + 1;
        let image_ext = sprite_continuation(g, slab, sp)?;
        let previous = reference(
            ids,
            b,
            "bullet.prev_bounce_unit",
            g.get(bullet::prev_bounce_unit, b),
        )?;
        let move_target = reference(
            ids,
            b,
            "bullet.move_target_unit",
            g.get(flingy::move_target_unit, b),
        )?;
        let mut data = vec![sequence, b as u32, image_ext, previous, move_target];
        raw(g, &mut data, thingy::BASE, thingy::STRIDE, b as u32);
        raw(g, &mut data, flingy::BASE, flingy::STRIDE, b as u32);
        raw(
            g,
            &mut data,
            bullet::BASE,
            bullet::STRIDE,
            b as u32 - UNIT_CAP,
        );
        let ext = slab.push_extension(Extension::Projectile, &data);
        let kind = EVENT_PROJECTILE | ext << 8;
        slab.events.push(TimedEvent {
            kind,
            // Homing, bounce and iscript can impact before the lifetime expires.
            // The first guaranteed deadline is the next exact projectile tick.
            due_frame: slab.header.frame + 1,
            source: reference(
                ids,
                b,
                "bullet.owner_unit",
                g.get(bullet::bullet_owner_unit, b),
            )?,
            target: reference(ids, b, "bullet.target", g.get(bullet::bullet_target, b))?,
            position: point(b, "bullet.position", g.get_xy(flingy::position, b))?,
            goal: point(
                b,
                "bullet.target_pos",
                g.get_xy(bullet::bullet_target_pos, b),
            )?,
            weapon: w,
            sequence,
        });
    }
    Ok(())
}

fn project_planes<M: Mem>(
    g: &GameState<'_, M>,
    slab: &mut WorldSlab,
    players: [u32; 2],
    active: &[(u16, bool)],
) -> Result<(), ProjectError> {
    let pylons = slots(
        g,
        list(game::psionic_matrix_units, 0),
        building_union::pylon_psionic_matrix_link,
        0..UNIT_CAP,
        "game.psionic_matrix_units",
    )?;
    let detectors: Vec<_> = active
        .iter()
        .filter_map(|&(u, hidden)| {
            let owner = g.get(unit::owner, u) as u32;
            if hidden || !unit_can_detect(g, u) || cm::u_hallucination(g, u) {
                return None;
            }
            let range = if cm::u_grounded_building(g, u) {
                224
            } else {
                unit_sight_range(g, u, false)
            };
            let recipients = (1u32 << owner)
                | g.get(player::shared_vision, owner)
                | g.get(unit::parasite_flags, u) as u32;
            Some((u, u32::from(range as u16), recipients))
        })
        .collect();
    let w = slab.header.width as usize;
    let h = slab.header.height as usize;
    for y in 0..h {
        for x in 0..w {
            let tile = (y * w + x) as u32;
            let flags = g.get_at(map::tile_flags, 0u32, tile) as u32;
            if flags & tile_t::flag_has_creep != 0 {
                slab.bitplanes.set(Plane::Creep, Pov::First, x, y);
            }
            if flags & tile_t::flag_occupied != 0 {
                slab.bitplanes.set(Plane::Blocking, Pov::First, x, y);
            }
            let visible = !g.get_at(map::tile_visible, 0u32, tile);
            let explored = !g.get_at(map::tile_explored, 0u32, tile);
            let p = xy(x as i32 * 32 + 16, y as i32 * 32 + 16);
            for pov in Pov::ALL {
                let owner = players[pov as usize];
                let mask = 1u32 << owner;
                if u32::from(explored) & mask != 0 {
                    slab.bitplanes.set(Plane::Explored, pov, x, y);
                }
                if u32::from(visible) & mask != 0 {
                    slab.bitplanes.set(Plane::Visible, pov, x, y);
                    if detectors.iter().any(|&(u, range, to)| {
                        to & mask != 0 && cm::unit_distance_to(g, u, p) < range as i32
                    }) {
                        slab.bitplanes.set(Plane::Detected, pov, x, y);
                    }
                }
                if pylons.iter().any(|&u| {
                    g.get(unit::owner, u) as u32 == owner && {
                        let at = g.get_xy(flingy::position, u);
                        is_in_psionic_matrix_range(g, xy(p.x - at.x, p.y - at.y))
                    }
                }) {
                    slab.bitplanes.set(Plane::Psi, pov, x, y);
                }
            }
        }
    }
    Ok(())
}

/// Project a two-player snapshot. Scene geometry is supplied once per map in map resource order.
pub fn project_bw_sim<M: Mem>(
    g: &GameState<'_, M>,
    tables: &Tables<'_>,
    geometry: &[StaticResource],
) -> Result<WorldSlab, ProjectError> {
    if g.failed() {
        return Err(err(
            g.get0(game::error_arg),
            "game.error",
            ProjectReason::SourceError(g.get0(game::error)),
        ));
    }
    let w = g.get0(game::map_tile_width);
    let h = g.get0(game::map_tile_height);
    if !(1..=128).contains(&w)
        || !(1..=128).contains(&h)
        || (w, h) != (tables.map.tile_width, tables.map.tile_height)
    {
        return Err(err(
            0u32,
            "game.map_dimensions",
            ProjectReason::UnsupportedMap,
        ));
    }
    let players: [u32; 2] = (0..8u32)
        .filter(|&p| {
            g.get(player::initially_active, p)
                || matches!(
                    g.get(player::controller, p),
                    player_t::controller_occupied | player_t::controller_computer_game
                )
        })
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| err(0u32, "game.players", ProjectReason::UnsupportedPlayers))?;
    let mut slab = WorldSlab::new(w, h);
    let frame = g.get0(game::current_frame);
    slab.header.frame = u32::try_from(frame).map_err(|_| {
        err(
            0u32,
            "game.current_frame",
            ProjectReason::InvalidValue(frame as i64),
        )
    })?;
    slab.header.seed = g.get0(game::lcg_rand_state);
    slab.header.map_id = map_identity(tables, geometry);
    slab.header.players = players.map(|p| player_record(g, p));
    slab.header.timing = [
        g.get0(game::update_tiles_countdown),
        g.get0(game::order_timer_counter),
        g.get0(game::secondary_order_timer_counter),
        g.get0(game::trigger_timer),
    ];
    if slab.header.players.iter().any(|p| p.victory >= 3) {
        slab.header.status |= TERMINAL;
        for p in &mut slab.header.players {
            p.reward_bits = (if p.victory >= 3 { 1.0f32 } else { -1.0f32 }).to_bits();
        }
    }

    let mut active = Vec::new();
    let mut ids = [0; UNIT_CAP as usize];
    for (head, name, hidden) in [
        (game::visible_units, "game.visible_units", false),
        (game::hidden_units, "game.hidden_units", true),
        (game::map_revealer_units, "game.map_revealer_units", true),
    ] {
        for u in slots(g, list(head, 0), thingy::link, 0..UNIT_CAP, name)? {
            let gen = g.get(unit::unit_id_generation, u);
            if gen >= 1 << 19 {
                return Err(err(
                    u,
                    "unit.generation",
                    ProjectReason::InvalidValue(gen as i64),
                ));
            }
            let id = entity_handle(u as u32, gen);
            if std::mem::replace(&mut ids[u as usize], id) != 0 {
                return Err(err(u, name, ProjectReason::DuplicateIdentity(id)));
            }
            active.push((u, hidden));
        }
    }
    let listed = active.len();
    for i in 0..listed {
        let (parent, _) = active[i];
        let sub = g.get(unit::subunit, parent);
        if sub == NIL {
            continue;
        }
        let identity = ids.get_mut(sub as usize).ok_or_else(|| {
            err(
                parent,
                "unit.subunit",
                ProjectReason::MissingIdentity(sub as u32),
            )
        })?;
        if *identity != 0 {
            continue;
        }
        // OpenBW allocates attached turrets from the same pool without inserting
        // them into the visible or hidden unit lists.
        let ty = g.get(unit::unit_type, sub);
        let turret = tables
            .units
            .get(ty as usize)
            .is_some_and(|r| r.flags as u32 & unit_type_t::flag_turret != 0);
        let gen = g.get(unit::unit_id_generation, sub);
        if !turret || g.get(unit::subunit, sub) != parent || gen >= 1 << 19 {
            return Err(err(
                parent,
                "unit.subunit",
                ProjectReason::MissingIdentity(sub as u32),
            ));
        }
        *identity = entity_handle(sub as u32, gen);
        active.push((sub, true));
    }
    for &(u, hidden) in &active {
        let c = g.get(unit::owner, u) as u32;
        let hidden_from_policy = hidden && (!players.contains(&c) || !cm::u_loaded(g, u));
        let mut row = entity(g, tables, &mut slab, &ids, &players, u, hidden_from_policy)?;
        if hidden && !hidden_from_policy {
            for p in Pov::ALL {
                if row.owner() != p as usize {
                    row.observer_keys[p as usize] &= !OBSERVABLE;
                }
            }
        }
        slab.entities.push(row);
    }
    resources(g, &mut slab, &ids, geometry)?;
    events(g, &mut slab, &ids, tables)?;
    project_planes(g, &mut slab, players, &active)?;
    slab.finish();
    Ok(slab)
}
