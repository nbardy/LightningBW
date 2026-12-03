//! BW-lite L2 closed loop: the bench.cpp scripted Terran macro policy (SCVs up to 18 per depot, a supply depot when
//! free supply <= 4, barracks up to 4, marines while the barracks queue is short) running on top of the lite
//! economy: closed-form mining (`econ`), serial producer queues, supply, and builders that leave the mine while they
//! walk to the site and construct. One `think` every 8 frames, as bench.cpp (`current_frame % K == 0`).
use crate::econ::{rate_fp8, MineParams};

pub const MAX_D: usize = 16;

/// Conditioning cell of a build order: game-frame bucket (<2400, <5400, later) x worker bucket (<=12, <18, 18).
pub fn cell(frame: i32, workers: i32) -> usize {
    let fb = if frame < 2400 { 0 } else if frame < 5400 { 1 } else { 2 };
    let wb = if workers <= 12 { 0 } else if workers < 18 { 1 } else { 2 };
    fb * 3 + wb
}

/// dat numbers the policy needs (units.dat, per-map rows): cost, build time, supply.
#[derive(Clone, Copy, Debug, Default)]
pub struct UnitCost {
    pub minerals: i32,
    pub build_time: i32,
    /// supply used (half units) or provided (buildings)
    pub supply: i32,
}

#[derive(Clone, Copy, Debug)]
pub struct BotParams {
    pub scv: UnitCost,
    pub marine: UnitCost,
    pub depot: UnitCost,
    pub barracks: UnitCost,
    /// measured on the exact engine (`bwctl lite-l2 --latency`): order -> building exists, deciles p10..p90 in frames,
    /// for [depot, barracks]; and the fraction of accepted build orders that never place (per 1000)
    /// indexed [type][cell], cell = frame bucket * 3 + worker bucket (see `cell`)
    pub lag: [[[i32; 9]; 9]; 2],
    pub lost: [[i32; 9]; 2],
    /// frames between the policy first wanting to build and the engine accepting the order (failed placement tries)
    pub acc: [[[i32; 9]; 9]; 2],
    /// frames from the order to the unit existing, and from existing to completed beyond `build_time`
    pub unit_extra: i32,
    pub bld_extra: i32,
    pub seed: u32,
    pub mine: MineParams,
    /// depot-to-patch distances (px) of the base's 8 nearest patches
    pub dist: [i32; 8],
}

#[derive(Clone, Copy, Debug, Default)]
struct Bld {
    /// frame construction starts / finishes (0 = slot free)
    place_at: i32,
    done_at: i32,
    /// barracks only: completion frames of queued marines
    q: [i32; 2],
    nq: i32,
}

#[derive(Clone, Copy)]
pub struct Macro {
    pub frame: i32,
    pub minerals_fp8: i32,
    pub supply_used: i32,
    pub supply_cap: i32,
    pub workers: i32,
    pub marines: i32,
    /// SCVs currently walking to or constructing a building
    builders: i32,
    /// command center queue: completion frame of the SCV in production (0 = idle)
    cc_done: i32,
    /// an SCV is queued but waits for supply (the engine charges supply when production starts)
    cc_wait: bool,
    depots: [Bld; MAX_D],
    rax: [Bld; MAX_D],
    last_build: i32,
    /// return frames of builders whose order was lost
    lost_ret: [i32; 4],
    rate: i32,
    rate_n: i32,
}

impl Macro {
    pub fn new(minerals: i32, supply_used: i32, supply_cap: i32, workers: i32) -> Macro {
        Macro { frame: 0, minerals_fp8: minerals << 8, supply_used, supply_cap, workers, marines: 0, builders: 0, cc_done: 0, cc_wait: false, depots: [Bld::default(); MAX_D], rax: [Bld::default(); MAX_D], last_build: -100000, lost_ret: [0; 4], rate: 0, rate_n: -1 }
    }

    /// State injection: build a game state from an exact snapshot. Buildings are `(done_at)` frames of those under
    /// construction plus counts of finished ones; barracks queues are the completion frames of queued marines.
    #[allow(clippy::too_many_arguments)]
    pub fn inject(frame: i32, minerals: i32, supply_used: i32, supply_cap: i32, workers: i32, marines: i32, builders: i32, cc_done: i32, last_build: i32, depots: &[(i32, i32)], rax: &[(i32, i32, [i32; 2], i32)]) -> Macro {
        let mut m = Macro::new(minerals, supply_used, supply_cap, workers);
        m.frame = frame;
        m.marines = marines;
        m.builders = builders;
        m.cc_done = cc_done;
        m.last_build = last_build;
        for (i, d) in depots.iter().enumerate().take(MAX_D) {
            m.depots[i] = Bld { place_at: d.0, done_at: d.1, q: [0; 2], nq: 0 };
        }
        for (i, r) in rax.iter().enumerate().take(MAX_D) {
            m.rax[i] = Bld { place_at: r.0, done_at: r.1, q: r.2, nq: r.3 };
        }
        m
    }

    /// The curves the fidelity harness compares (L2 closed loop).
    pub fn counts(&self) -> [i32; 7] {
        [self.minerals(), self.supply_used, self.workers, self.marines, self.depots.iter().filter(|b| b.place_at != 0 && b.place_at <= self.frame).count() as i32, self.rax_started(), self.supply_cap - self.supply_used]
    }

    /// (barracks queue lengths, marines, supply used, free supply, minerals) for tracing against the exact engine
    pub fn debug(&self) -> ([i32; 4], i32, i32, i32, i32) {
        let mut q = [0; 4];
        let mut k = 0;
        for b in self.rax.iter() {
            if b.place_at != 0 && b.done_at != 0 && b.done_at <= self.frame && k < 4 {
                q[k] = b.nq;
                k += 1;
            }
        }
        (q, self.marines, self.supply_used, self.supply_cap - self.supply_used, self.minerals())
    }

    /// (SCVs away from the mine, depots under construction, depot orders so far is tracked by the caller)
    pub fn audit(&self) -> (i32, i32) {
        let f = self.frame;
        (self.builders, self.depots.iter().filter(|b| b.place_at != 0 && b.place_at <= f && b.done_at > f).count() as i32)
    }

    pub fn minerals(&self) -> i32 {
        self.minerals_fp8 >> 8
    }

    pub fn depots_done(&self) -> i32 {
        self.depots.iter().filter(|b| b.done_at != 0 && b.done_at <= self.frame).count() as i32
    }

    pub fn rax_started(&self) -> i32 {
        self.rax.iter().filter(|b| b.place_at != 0 && b.place_at <= self.frame).count() as i32
    }

    fn think(&mut self, bp: &BotParams) {
        let f = self.frame;
        // bench.cpp reads minerals and free supply once, before training the SCV
        let m0 = self.minerals();
        let free0 = self.supply_cap - self.supply_used;
        // (mining assignment is implicit: every idle SCV mines)
        // command center: train an SCV when idle and workers < 18 (one depot)
        if self.cc_done == 0 && !self.cc_wait && self.workers < 18 && self.minerals() >= bp.scv.minerals {
            // queueing costs minerals but not supply: supply is taken when production starts (bw-sim probe, `lite-l2 --probe`)
            self.minerals_fp8 -= bp.scv.minerals << 8;
            self.cc_wait = true;
        }
        let depot_building = self.depots.iter().filter(|b| b.place_at != 0 && b.place_at <= f && b.done_at > f).count();
        let rax_n = self.rax.iter().filter(|b| b.place_at != 0 && b.place_at <= f).count();
        let mut slot_d = MAX_D;
        let mut slot_r = MAX_D;
        let mut i = 0;
        while i < MAX_D {
            if self.depots[i].place_at == 0 && slot_d == MAX_D {
                slot_d = i;
            }
            if self.rax[i].place_at == 0 && slot_r == MAX_D {
                slot_r = i;
            }
            i += 1;
        }
        if free0 <= 8 && depot_building == 0 && m0 >= bp.depot.minerals && f - self.last_build > 200 {
            if slot_d < MAX_D {
                self.start_build(true, slot_d, bp);
            }
        } else if self.depots_done() > 0 && rax_n < 4 && m0 >= bp.barracks.minerals && f - self.last_build > 200 && slot_r < MAX_D {
            self.start_build(false, slot_r, bp);
        }
        // barracks: queue marines while the queue holds < 2
        let mut i = 0;
        while i < MAX_D {
            let b = self.rax[i];
            if b.place_at != 0 && b.done_at <= f && b.done_at != 0 && b.nq < 2 && self.minerals() >= bp.marine.minerals {
                self.minerals_fp8 -= bp.marine.minerals << 8;
                let r = &mut self.rax[i];
                r.q[r.nq as usize] = 0; // waiting to start
                r.nq += 1;
            }
            i += 1;
        }
    }

    fn start_build(&mut self, depot: bool, slot: usize, bp: &BotParams) {
        let c = if depot { bp.depot } else { bp.barracks };
        let k = if depot { 0 } else { 1 };
        let f = self.frame;
        self.builders += 1;
        // order -> exists: a measured decile table, sampled with counter-based randomness; some orders never place
        let r = crate::rng(bp.seed, f, 0, 100 + k as u32);
        let ce = cell(f, self.workers);
        let lag = bp.lag[k][ce][(r % 9) as usize];
        let acc = bp.acc[k][ce][((r >> 16) % 9) as usize];
        let lost = (((r >> 8) % 1000) as i32) < bp.lost[k][ce];
        self.last_build = f + acc;
        let lag = lag + acc;
        if lost {
            let mut i = 0;
            while i < 4 {
                if self.lost_ret[i] == 0 {
                    self.lost_ret[i] = f + lag;
                    break;
                }
                i += 1;
            }
            return;
        }
        let b = Bld { place_at: f + lag, done_at: f + lag + c.build_time + bp.bld_extra, q: [0; 2], nq: 0 };
        if depot {
            self.depots[slot] = b;
        } else {
            self.rax[slot] = b;
        }
    }

    /// Advance one frame: events due now, the policy every 8th frame, then income.
    pub fn step(&mut self, bp: &BotParams) {
        let f = self.frame;
        if self.cc_done != 0 && self.cc_done <= f {
            self.cc_done = 0;
            self.workers += 1;
        }
        if self.cc_wait && self.supply_cap - self.supply_used >= bp.scv.supply {
            self.supply_used += bp.scv.supply;
            self.cc_wait = false;
            self.cc_done = f + 1 + bp.unit_extra + bp.scv.build_time;
        }
        let mut i = 0;
        while i < 4 {
            if self.lost_ret[i] != 0 && self.lost_ret[i] <= f {
                self.lost_ret[i] = 0;
                self.builders -= 1;
            }
            i += 1;
        }
        let mut i = 0;
        while i < MAX_D {
            // construction starts: the cost is paid now
            if self.depots[i].place_at == f && f != 0 {
                self.minerals_fp8 -= bp.depot.minerals << 8;
            }
            if self.rax[i].place_at == f && f != 0 {
                self.minerals_fp8 -= bp.barracks.minerals << 8;
            }
            if self.depots[i].done_at != 0 && self.depots[i].done_at == f {
                self.supply_cap += bp.depot.supply;
                self.builders -= 1;
            }
            if self.rax[i].done_at != 0 && self.rax[i].done_at == f {
                self.builders -= 1;
            }
            let r = &mut self.rax[i];
            if r.nq > 0 && r.q[0] != 0 && r.q[0] <= f {
                self.marines += 1;
                r.q[0] = 0;
                r.q[0] = r.q[1];
                r.q[1] = 0;
                r.nq -= 1;
            }
            // production starts when supply is free; queued units hold none
            let r = &mut self.rax[i];
            if r.nq > 0 && r.q[0] == 0 && self.supply_cap - self.supply_used >= bp.marine.supply {
                self.supply_used += bp.marine.supply;
                r.q[0] = f + 1 + bp.unit_extra + bp.marine.build_time;
            }
            i += 1;
        }
        if f % 8 == 0 {
            self.think(bp);
        }
        let n = self.workers - self.builders;
        if n != self.rate_n {
            self.rate_n = n;
            self.rate = rate_fp8(&bp.mine, &bp.dist, if n > 0 { n as usize } else { 0 });
        }
        if f >= bp.mine.start {
            self.minerals_fp8 += self.rate;
        }
        self.frame = f + 1;
    }
}

