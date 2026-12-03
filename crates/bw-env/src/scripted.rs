//! Small deterministic melee policies. Decisions use ordinary selection and player commands.
use crate::action_bridge::{build_order, handle, placeable, position, CommandQueue, Game, Payload};
use bw_sim::actions;
use bw_sim::common as cm;
use bw_sim::enums::{orders as o, race_t, unit_types as ut};
use bw_sim::game::list;
use bw_sim::layout::{game, player, thingy, unit};
use bw_sim::types::{xy, UnitId, Xy, NIL};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Race {
    Zerg = 0,
    Terran = 1,
    Protoss = 2,
}

impl Race {
    pub const ALL: [Self; 3] = [Self::Zerg, Self::Terran, Self::Protoss];

    pub fn depot(self) -> u16 {
        match self {
            Self::Zerg => ut::Zerg_Hatchery,
            Self::Terran => ut::Terran_Command_Center,
            Self::Protoss => ut::Protoss_Nexus,
        }
    }

    fn from_game(g: &Game<'_>, p: u32) -> Option<Self> {
        match g.get(player::race, p) {
            race_t::zerg => Some(Self::Zerg),
            race_t::terran => Some(Self::Terran),
            race_t::protoss => Some(Self::Protoss),
            _ => None,
        }
    }
}

pub(crate) fn units<'a>(g: &'a Game<'_>, p: u32) -> impl Iterator<Item = UnitId> + 'a {
    let start = g.list_front(list(player::units, p));
    std::iter::successors((start != NIL).then_some(start), |&u| {
        let next = g.link_next(unit::player_units_link, u);
        (next != NIL).then_some(next)
    })
    .filter(move |&u| !cm::unit_dying(g, u))
}

fn distance(a: Xy, b: Xy) -> i32 {
    (a.x - b.x).pow(2) + (a.y - b.y).pow(2)
}

fn idle(g: &Game<'_>, u: UnitId) -> bool {
    matches!(
        g.get(unit::order_type, u),
        o::PlayerGuard | o::Guard | o::Nothing
    )
}

fn minerals(ty: u16) -> bool {
    matches!(
        ty,
        ut::Resource_Mineral_Field
            | ut::Resource_Mineral_Field_Type_2
            | ut::Resource_Mineral_Field_Type_3
    )
}

fn pixel(p: Xy) -> [i16; 2] {
    [p.x as i16, p.y as i16]
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub struct ScriptedBot {
    next_build: i32,
    next_overlord: i32,
    attacking: bool,
}

struct Turn<'a, 't> {
    g: &'a mut Game<'t>,
    queue: &'a mut CommandQueue,
    owner: i32,
    now: i32,
    home: Xy,
    own: Vec<UnitId>,
    workers: Vec<UnitId>,
    resources: Vec<UnitId>,
    minerals: i32,
    gas: i32,
    free_half: i32,
}

impl Turn<'_, '_> {
    fn count(&self, ty: u16) -> u16 {
        self.g
            .get_at(player::unit_counts, self.owner as u32, ty as u32)
    }

    fn completed(&self, ty: u16) -> u16 {
        self.g
            .get_at(player::completed_unit_counts, self.owner as u32, ty as u32)
    }

    fn available(&self, ty: u16) -> Vec<UnitId> {
        self.own
            .iter()
            .copied()
            .filter(|&u| {
                self.g.get(unit::unit_type, u) == ty
                    && cm::u_completed(self.g, u)
                    && self.g.get_at(unit::build_queue, u, 0) == ut::None
            })
            .collect()
    }

    fn mine(&mut self, refinery: Option<u16>) {
        let mut patches: Vec<_> = self
            .resources
            .iter()
            .copied()
            .filter(|&u| minerals(self.g.get(unit::unit_type, u)))
            .collect();
        patches.sort_by_key(|&u| (distance(self.home, position(self.g, u)), u));
        patches.truncate(8);
        let gas = refinery.and_then(|ty| {
            self.own
                .iter()
                .copied()
                .find(|&u| self.g.get(unit::unit_type, u) == ty && cm::u_completed(self.g, u))
        });
        let mut gas_workers = self
            .workers
            .iter()
            .filter(|&&u| {
                matches!(
                    self.g.get(unit::order_type, u),
                    o::MoveToGas | o::WaitForGas | o::HarvestGas | o::ReturnGas
                )
            })
            .count();
        for (i, &worker) in self.workers.iter().enumerate() {
            let target = if gas_workers < 3
                && self.gas < 600
                && gas.is_some()
                && (idle(self.g, worker)
                    || self.g.get(unit::order_type, worker) == o::MoveToMinerals)
            {
                gas_workers += 1;
                gas
            } else if idle(self.g, worker) {
                patches.get(i % patches.len().max(1)).copied()
            } else {
                None
            };
            if let Some(t) = target {
                self.queue.script(
                    self.g,
                    self.owner,
                    &[worker],
                    Payload::Gather(handle(self.g, t)),
                );
            }
        }
    }

    fn pay(&mut self, ty: u16) -> bool {
        let Some(row) = self.g.t.units.get(ty as usize) else {
            return false;
        };
        if self.minerals < row.mineral_cost || self.gas < row.gas_cost {
            return false;
        }
        self.minerals -= row.mineral_cost;
        self.gas -= row.gas_cost;
        true
    }

    fn train(&mut self, producer: UnitId, ty: u16) -> bool {
        if !actions::unit_can_build(self.g, producer, ty) {
            return false;
        }
        let Some(row) = self.g.t.units.get(ty as usize) else {
            return false;
        };
        let supply = row.supply_required * if ty == ut::Zerg_Zergling { 2 } else { 1 };
        if supply > self.free_half.max(0) || !self.pay(ty) {
            return false;
        }
        self.free_half -= supply;
        self.queue
            .script(self.g, self.owner, &[producer], Payload::Train(ty));
        true
    }

    fn build(&mut self, bot: &mut ScriptedBot, ty: u16, refinery: bool) -> bool {
        let Some(row) = self.g.t.units.get(ty as usize) else {
            return false;
        };
        if self.now < bot.next_build || self.minerals < row.mineral_cost || self.gas < row.gas_cost
        {
            return false;
        }
        let builder = self
            .workers
            .iter()
            .copied()
            .filter(|&u| {
                !matches!(
                    self.g.get(unit::order_type, u),
                    o::PlaceBuilding
                        | o::ConstructingBuilding
                        | o::DroneStartBuild
                        | o::DroneLand
                        | o::PlaceProtossBuilding
                        | o::CreateProtossBuilding
                        | o::MoveToGas
                        | o::WaitForGas
                        | o::HarvestGas
                        | o::ReturnGas
                )
            })
            .min_by_key(|&u| {
                (
                    !idle(self.g, u),
                    distance(self.home, position(self.g, u)),
                    u,
                )
            });
        let Some(builder) = builder else { return false };
        let Some(order) = build_order(self.g.get(unit::unit_type, builder)) else {
            return false;
        };
        if !actions::unit_build_order_valid(self.g, builder, order, ty, self.owner) {
            return false;
        }
        let tile = if refinery {
            self.resources
                .iter()
                .filter(|&&u| self.g.get(unit::unit_type, u) == ut::Resource_Vespene_Geyser)
                .map(|&u| position(self.g, u))
                .filter(|&p| distance(self.home, p) <= 16 * 32 * 16 * 32)
                .min_by_key(|&p| distance(self.home, p))
                .map(|p| {
                    xy(
                        (p.x - row.placement_w / 2) / 32,
                        (p.y - row.placement_h / 2) / 32,
                    )
                })
                .filter(|&p| placeable(self.g, builder, self.owner, ty, p))
        } else {
            self.build_site(builder, ty, row.placement_w, row.placement_h)
        };
        let Some(tile) = tile else { return false };
        if !self.pay(ty) {
            return false;
        }
        self.queue.script(
            self.g,
            self.owner,
            &[builder],
            Payload::Build(ty, pixel(tile)),
        );
        // Give the worker time to reach the new site before trying another construction order.
        bot.next_build = self.now + 144;
        true
    }

    fn build_site(&mut self, builder: UnitId, ty: u16, w: i32, h: i32) -> Option<Xy> {
        let p = self.home;
        let base = xy((p.x - w / 2) / 32, (p.y - h / 2) / 32);
        let radii: std::ops::RangeInclusive<i32> = if ty == ut::Zerg_Hatchery {
            6..=13
        } else {
            4..=11
        };
        for r in radii {
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx.abs().max(dy.abs()) != r {
                        continue;
                    }
                    let tile = xy(base.x + dx, base.y + dy);
                    let center = xy(tile.x * 32 + w / 2, tile.y * 32 + h / 2);
                    // Leave a lane between the depot and its minerals.
                    if self.resources.iter().any(|&u| {
                        if !minerals(self.g.get(unit::unit_type, u)) {
                            return false;
                        }
                        let m = position(self.g, u);
                        distance(p, m) < 240 * 240
                            && (center.x - (m.x + p.x) / 2).abs() < w / 2 + 28
                            && (center.y - (m.y + p.y) / 2).abs() < h / 2 + 28
                    }) {
                        continue;
                    }
                    if placeable(self.g, builder, self.owner, ty, tile) {
                        return Some(tile);
                    }
                }
            }
        }
        None
    }

    fn terran(&mut self, bot: &mut ScriptedBot) {
        self.mine(None);
        let depots = self.count(ut::Terran_Supply_Depot);
        let barracks = self.count(ut::Terran_Barracks);
        let depot_pending = depots > self.completed(ut::Terran_Supply_Depot);
        if depots == 0 || (self.free_half <= 8 && !depot_pending && depots < 12) {
            self.build(bot, ut::Terran_Supply_Depot, false);
        } else if barracks < 2 || (barracks < 4 && self.minerals >= 325) {
            self.build(bot, ut::Terran_Barracks, false);
        }
        for producer in self.available(ut::Terran_Barracks) {
            self.train(producer, ut::Terran_Marine);
        }
        if self.workers.len() < 14
            && (self.workers.len() < 8 || self.minerals >= 150 || barracks > 0)
        {
            if let Some(cc) = self.available(ut::Terran_Command_Center).first() {
                self.train(*cc, ut::Terran_SCV);
            }
        }
    }

    fn zerg(&mut self, bot: &mut ScriptedBot) {
        use ut::{
            Zerg_Drone as Drone, Zerg_Extractor as Extractor, Zerg_Hatchery as Hatch,
            Zerg_Hydralisk as Hydra, Zerg_Hydralisk_Den as Den, Zerg_Larva as Larva,
            Zerg_Overlord as Overlord, Zerg_Spawning_Pool as Pool, Zerg_Zergling as Ling,
        };
        self.mine(Some(Extractor));
        let pool = self.completed(Pool) > 0;
        if self.count(Pool) == 0 && self.workers.len() >= 7 {
            self.build(bot, Pool, false);
        } else if pool && self.count(Extractor) == 0 {
            self.build(bot, Extractor, true);
        } else if pool && self.count(Den) == 0 {
            self.build(bot, Den, false);
        } else if pool && self.count(Hatch) < 3 {
            self.build(bot, Hatch, false);
        }
        let worker_goal = if pool { 12 } else { 7 };
        let mut planned = self.workers.len();
        for larva in self.available(Larva) {
            if self.free_half <= 6 && self.now >= bot.next_overlord && self.train(larva, Overlord) {
                bot.next_overlord = self.now + 600;
            } else if planned < worker_goal && self.train(larva, Drone) {
                planned += 1;
            } else if pool {
                if self.completed(Den) == 0 || !self.train(larva, Hydra) {
                    self.train(larva, Ling);
                }
            }
        }
    }

    fn protoss(&mut self, bot: &mut ScriptedBot) {
        use ut::{
            Protoss_Assimilator as Gas, Protoss_Cybernetics_Core as Core,
            Protoss_Dragoon as Dragoon, Protoss_Gateway as Gate, Protoss_Nexus as Nexus,
            Protoss_Probe as Probe, Protoss_Pylon as Pylon, Protoss_Zealot as Zealot,
        };
        self.mine(Some(Gas));
        let pylons = self.count(Pylon);
        let gates = self.count(Gate);
        if pylons == 0 || (self.free_half <= 8 && pylons == self.completed(Pylon) && pylons < 12) {
            self.build(bot, Pylon, false);
        } else if self.completed(Pylon) > 0 && gates < 2 {
            self.build(bot, Gate, false);
        } else if gates > 0 && self.count(Gas) == 0 {
            self.build(bot, Gas, true);
        } else if self.completed(Gate) > 0 && self.count(Core) == 0 {
            self.build(bot, Core, false);
        }
        for producer in self.available(Gate) {
            if self.completed(Core) == 0 || !self.train(producer, Dragoon) {
                self.train(producer, Zealot);
            }
        }
        if self.workers.len() < 14 && (self.workers.len() < 7 || self.minerals >= 150 || gates >= 2)
        {
            if let Some(nexus) = self.available(Nexus).first() {
                self.train(*nexus, Probe);
            }
        }
    }
}

impl ScriptedBot {
    /// Tick on exact game frames so decisions stay identical across frame-skip settings.
    pub fn tick(
        &mut self,
        g: &mut Game<'_>,
        queue: &mut CommandQueue,
        owner: i32,
        enemy_start: Xy,
    ) {
        let now = g.get0(game::current_frame);
        if now % 24 != 0 || !(0..8).contains(&owner) {
            return;
        }
        let p = owner as u32;
        let Some(race) = Race::from_game(g, p) else {
            return;
        };
        let own: Vec<_> = units(g, p).collect();
        let Some(&base) = own
            .iter()
            .rev()
            .find(|&&u| cm::ut_resource_depot(g, g.get(unit::unit_type, u)))
        else {
            return;
        };
        let home = position(g, base);
        let workers = own
            .iter()
            .copied()
            .filter(|&u| cm::ut_worker(g, g.get(unit::unit_type, u)) && cm::u_completed(g, u))
            .collect();
        let first = g.list_front(list(game::visible_units, 0));
        let resources = std::iter::successors((first != NIL).then_some(first), |&u| {
            let next = g.link_next(thingy::link, u);
            (next != NIL).then_some(next)
        })
        .filter(|&u| {
            let ty = g.get(unit::unit_type, u);
            (minerals(ty) || ty == ut::Resource_Vespene_Geyser) && !cm::unit_dying(g, u)
        })
        .collect();
        let minerals = g.get(player::current_minerals, p);
        let gas = g.get(player::current_gas, p);
        let r = race as u32;
        let free_half =
            g.get_at(player::supply_available, p, r).min(400) - g.get_at(player::supply_used, p, r);
        let mut turn = Turn {
            g,
            queue,
            owner,
            now,
            home,
            own,
            workers,
            resources,
            minerals,
            gas,
            free_half,
        };
        let (a, b, threshold) = match race {
            Race::Terran => {
                turn.terran(self);
                (ut::Terran_Marine, ut::Terran_Marine, 12)
            }
            Race::Zerg => {
                turn.zerg(self);
                (ut::Zerg_Zergling, ut::Zerg_Hydralisk, 12)
            }
            Race::Protoss => {
                turn.protoss(self);
                (ut::Protoss_Zealot, ut::Protoss_Dragoon, 6)
            }
        };
        let army: Vec<_> = turn
            .own
            .iter()
            .copied()
            .filter(|&u| {
                let ty = turn.g.get(unit::unit_type, u);
                (ty == a || ty == b) && cm::u_completed(turn.g, u)
            })
            .collect();
        self.attacking |= army.len() >= threshold;
        if self.attacking {
            let idle_army: Vec<_> = army.into_iter().filter(|&u| idle(turn.g, u)).collect();
            turn.queue.script(
                turn.g,
                owner,
                &idle_army,
                Payload::AttackMove(pixel(enemy_start)),
            );
        }
    }
}
