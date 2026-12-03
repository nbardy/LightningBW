//! Resolve policy tokens at submission and keep full-generation handles until delivery.
use anyhow::{ensure, Result};
use bw_core::{
    decode_commands_cpu, entity_handle, ActionPacket, ActionSidecar, DecodedCmd, Pov, Target, Verb,
    WorldSlab,
};
use bw_sim::actions::{self, Command};
use bw_sim::common as cm;
use bw_sim::enums::{orders as o, unit_types as ut};
use bw_sim::game::GameState;
use bw_sim::layout::{game, sprite, thingy, unit, UNIT_CAP};
use bw_sim::mem::CpuMem;
use bw_sim::types::{xy, UnitId, UnitList, Xy, NIL};
use bw_sim::vision_fog_creep as fog;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

pub type Game<'t> = GameState<'t, CpuMem>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandStats {
    pub invalid_commands: u64,
    pub stale_sources: u64,
    pub stale_targets: u64,
    pub rejected_groups: u64,
    pub delivered_groups: u64,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) enum Payload {
    Move([i16; 2]),
    AttackMove([i16; 2]),
    Attack(u32),
    Build(u16, [i16; 2]),
    Gather(u32),
    Stop,
    Hold,
    Train(u16),
    Load(u32),
    Unload([i16; 2]),
    Rally([i16; 2]),
}

impl Payload {
    fn from_decoded(c: &DecodedCmd) -> Option<Self> {
        match (c.verb, c.target) {
            (Verb::Move, Target::Pixel(x, y)) => Some(Self::Move([x, y])),
            (Verb::AttackMove, Target::Pixel(x, y)) => Some(Self::AttackMove([x, y])),
            (Verb::Attack, Target::Unit(t)) => Some(Self::Attack(t)),
            (Verb::Build, Target::Tile(x, y)) => Some(Self::Build(c.arg, [x, y])),
            (Verb::Gather, Target::Unit(t)) => Some(Self::Gather(t)),
            (Verb::Stop, Target::None) => Some(Self::Stop),
            (Verb::Hold, Target::None) => Some(Self::Hold),
            (Verb::Train, Target::None) => Some(Self::Train(c.arg)),
            (Verb::Load, Target::Unit(t)) => Some(Self::Load(t)),
            (Verb::Unload, Target::Pixel(x, y)) => Some(Self::Unload([x, y])),
            (Verb::Rally, Target::Pixel(x, y)) => Some(Self::Rally([x, y])),
            _ => None,
        }
    }

    fn target(self) -> Option<u32> {
        match self {
            Self::Attack(t) | Self::Gather(t) | Self::Load(t) => Some(t),
            _ => None,
        }
    }

    fn single_source(self) -> bool {
        matches!(
            self,
            Self::Build(..) | Self::Train(..) | Self::Load(..) | Self::Unload(..)
        )
    }

    fn command(
        self,
        g: &mut Game<'_>,
        owner: i32,
        source: UnitId,
        target: UnitId,
        queue: bool,
    ) -> Option<Command> {
        let pixel = |[x, y]: [i16; 2]| xy(i32::from(x), i32::from(y));
        let order = |order, pos, target| Command::Order {
            order,
            pos,
            target,
            target_unit_type: ut::None,
            queue,
        };
        let ty = g.get(unit::unit_type, source);
        Some(match self {
            Self::Move(p) => order(o::Move, pixel(p), NIL),
            Self::AttackMove(p) => order(o::AttackMove, pixel(p), NIL),
            Self::Attack(_) => order(o::AttackDefault, position(g, target), target),
            Self::Build(unit_type, p) => {
                let order_type = build_order(ty)?;
                let tile_pos = pixel(p);
                if !actions::unit_build_order_valid(g, source, order_type, unit_type, owner)
                    || !placeable(g, source, owner, unit_type, tile_pos)
                    || !bw_sim::orders_build_production::player_has_supply_and_resources_for(
                        g, owner, unit_type, false,
                    )
                {
                    return None;
                }
                Command::Build {
                    order_type,
                    unit_type,
                    tile_pos,
                }
            }
            Self::Gather(_) => Command::DefaultOrder {
                pos: position(g, target),
                target,
                target_unit_type: ut::None,
                queue,
            },
            Self::Stop => Command::Stop { queue },
            Self::Hold => Command::HoldPosition { queue },
            Self::Train(unit_type) => match (ty, unit_type) {
                (ut::Zerg_Larva | ut::Zerg_Mutalisk | ut::Zerg_Hydralisk, _) => {
                    Command::Morph { unit_type }
                }
                (ut::Protoss_Carrier, ut::Protoss_Interceptor)
                | (ut::Protoss_Reaver, ut::Protoss_Scarab) => Command::TrainFighter,
                _ => Command::Train { unit_type },
            },
            Self::Load(_) => order(
                if ty == ut::Terran_Bunker {
                    o::PickupBunker
                } else {
                    o::PickupTransport
                },
                position(g, target),
                target,
            ),
            Self::Unload(p) => order(
                if ty == ut::Terran_Bunker {
                    o::Unload
                } else {
                    o::MoveUnload
                },
                pixel(p),
                NIL,
            ),
            Self::Rally(p) => order(o::RallyPointTile, pixel(p), NIL),
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Pending {
    deliver_at: u32,
    owner: i32,
    sources: Vec<u32>,
    payload: Payload,
    queued: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct CommandQueue {
    frames: u32,
    pending: VecDeque<Pending>,
    stats: [CommandStats; 12],
}

impl CommandQueue {
    pub fn new(frames: u32) -> Result<Self> {
        ensure!((2..=6).contains(&frames), "latency_frames must be in 2..=6");
        Ok(Self {
            frames,
            pending: VecDeque::new(),
            stats: [CommandStats::default(); 12],
        })
    }

    pub fn stats(&self, owner: i32) -> Option<CommandStats> {
        self.stats.get(owner as usize).copied()
    }

    pub(crate) fn latency(&self) -> u32 {
        self.frames
    }

    /// Invalid commands are counted independently of their neighbors in the packet.
    pub fn submit(
        &mut self,
        packet: &ActionPacket,
        slab: &WorldSlab,
        sidecar: &ActionSidecar,
        pov: Pov,
    ) {
        let owner = slab.header.players[pov as usize].source_player as i32;
        if !(0..8).contains(&owner) {
            return;
        }
        let Ok(commands) = decode_commands_cpu(packet, sidecar, slab, pov) else {
            self.stats[owner as usize].invalid_commands +=
                packet.commands.iter().filter(|c| c.verb != 0).count() as u64;
            return;
        };
        for cmd in commands {
            match cmd {
                Ok(None) => {}
                Ok(Some(c)) => match Payload::from_decoded(&c) {
                    Some(payload) => {
                        self.push(slab.header.frame, owner, c.sources, payload, c.queued)
                    }
                    None => self.stats[owner as usize].invalid_commands += 1,
                },
                Err(_) => self.stats[owner as usize].invalid_commands += 1,
            }
        }
    }

    pub(crate) fn script(
        &mut self,
        g: &Game<'_>,
        owner: i32,
        sources: &[UnitId],
        payload: Payload,
    ) {
        if !sources.is_empty() {
            self.push(
                g.get0(game::current_frame) as u32,
                owner,
                sources.iter().map(|&u| handle(g, u)).collect(),
                payload,
                false,
            );
        }
    }

    fn push(&mut self, frame: u32, owner: i32, sources: Vec<u32>, payload: Payload, queued: bool) {
        self.pending.push_back(Pending {
            deliver_at: frame + self.frames,
            owner,
            sources,
            payload,
            queued,
        });
    }

    /// Deliver before advancing from the current game frame. A decision at frame t can
    /// first affect the transition t + latency -> t + latency + 1.
    pub fn deliver(&mut self, g: &mut Game<'_>, mut record: impl FnMut(i32, i32, Command)) {
        let frame = g.get0(game::current_frame);
        while self
            .pending
            .front()
            .is_some_and(|entry| entry.deliver_at <= frame as u32)
        {
            let Some(entry) = self.pending.pop_front() else {
                break;
            };
            let Some(stats) = self.stats.get_mut(entry.owner as usize) else {
                continue;
            };
            let target = match entry.payload.target() {
                None => NIL,
                Some(h) => match resolve(g, h)
                    .filter(|&u| target_legal(g, entry.owner, u, entry.payload))
                {
                    Some(u) => u,
                    None => {
                        stats.stale_targets += 1;
                        continue;
                    }
                },
            };
            let mut chunk = UnitList::default();
            let mut send = |g: &mut Game<'_>, group: UnitList| {
                if let Some(order) =
                    entry
                        .payload
                        .command(g, entry.owner, group.ids[0], target, entry.queued)
                {
                    let select = Command::Select { units: group };
                    record(frame, entry.owner, select);
                    if actions::execute_command(g, entry.owner, &select) {
                        record(frame, entry.owner, order);
                        if actions::execute_command(g, entry.owner, &order) {
                            stats.delivered_groups += 1;
                            return;
                        }
                    }
                }
                stats.rejected_groups += 1;
            };
            let mut stale_sources = 0;
            for h in entry.sources {
                let Some(u) = resolve(g, h).filter(|&u| {
                    i32::from(g.get(unit::owner, u)) == entry.owner
                        && cm::u_completed(g, u)
                        && !cm::unit_is_disabled(g, u)
                }) else {
                    stale_sources += 1;
                    continue;
                };
                if entry.payload.single_source() || !actions::unit_can_be_multi_selected(g, u) {
                    if chunk.n != 0 {
                        send(g, chunk);
                        chunk = UnitList::default();
                    }
                    let mut single = UnitList {
                        n: 1,
                        ..UnitList::default()
                    };
                    single.ids[0] = u;
                    send(g, single);
                } else {
                    chunk.ids[chunk.n as usize] = u;
                    chunk.n += 1;
                    if chunk.n as usize == chunk.ids.len() {
                        send(g, chunk);
                        chunk = UnitList::default();
                    }
                }
            }
            if chunk.n != 0 {
                send(g, chunk);
            }
            stats.stale_sources += stale_sources;
        }
    }
}

pub(crate) fn handle(g: &Game<'_>, u: UnitId) -> u32 {
    entity_handle(u as u32, g.get(unit::unit_id_generation, u))
}

fn resolve(g: &Game<'_>, handle: u32) -> Option<UnitId> {
    let slot = (handle & 0x7ff).checked_sub(1)?;
    if slot >= UNIT_CAP {
        return None;
    }
    let u = slot as UnitId;
    (!cm::unit_dying(g, u)
        && g.get(unit::unit_id_generation, u) == handle >> 11
        && g.get(thingy::sprite, u) != NIL
        && !cm::us_hidden(g, u)
        && !cm::u_loaded(g, u))
    .then_some(u)
}

pub(crate) fn position(g: &Game<'_>, u: UnitId) -> Xy {
    g.get_xy(sprite::position, g.get(thingy::sprite, u))
}

fn target_legal(g: &Game<'_>, owner: i32, target: UnitId, payload: Payload) -> bool {
    let target_owner = i32::from(g.get(unit::owner, target));
    let visible = target_owner == owner || {
        let sprite = g.get(thingy::sprite, target);
        g.get(sprite::visibility_flags, sprite) & (1 << owner) != 0
            && !fog::unit_is_undetected(g, target, owner)
    };
    visible
        && match payload {
            Payload::Attack(_) => target_owner != owner && !cm::u_invincible(g, target),
            Payload::Gather(_) => cm::ut_flag(
                g,
                g.get(unit::unit_type, target),
                bw_sim::enums::unit_type_t::flag_resource,
            ),
            Payload::Load(_) => target_owner == owner,
            _ => false,
        }
}

pub(crate) fn build_order(worker_type: u16) -> Option<u16> {
    match worker_type {
        ut::Terran_SCV => Some(o::PlaceBuilding),
        ut::Zerg_Drone => Some(o::DroneStartBuild),
        ut::Protoss_Probe => Some(o::PlaceProtossBuilding),
        _ => None,
    }
}

pub(crate) fn placeable(g: &mut Game<'_>, worker: UnitId, owner: i32, ty: u16, tile: Xy) -> bool {
    let Some(row) = g.t.units.get(ty as usize) else {
        return false;
    };
    if tile.x < 0
        || tile.y < 0
        || row.placement_w <= 0
        || row.placement_h <= 0
        || tile.x * 32 + row.placement_w > g.get0(game::map_width) as i32
        || tile.y * 32 + row.placement_h > g.get0(game::map_height) as i32
    {
        return false;
    }
    let center = xy(
        tile.x * 32 + row.placement_w / 2,
        tile.y * 32 + row.placement_h / 2,
    );
    bw_sim::orders_build_production::can_place_building(g, worker, owner, ty, center, false, false)
}
