//! Fixed-shape game-major rows (adjacent POVs per game), with game-local reset and fork state.
use crate::action_bridge::{position, CommandQueue, CommandStats, Game};
use crate::scripted::{units, Race, ScriptedBot};
use crate::unit_props::{unit_props, PROPERTIES, UNIT_TYPES};
use anyhow::{anyhow, bail, ensure, Context, Result};
use bincode::Options;
use bw_core::{
    encode_obs_compact_cpu, map_resources, project_bw_sim, ActionPacket, ActionSidecar, CompactObs,
    Pov, StaticMap, WorldSlab, ATTACKER, BUILDING, CELLS, CHANNELS, TERMINAL, TOKENS, WORKER,
};
use bw_sim::enums::{player_t, unit_t, unit_types as ut};
use bw_sim::game::{GameState, Scratch};
use bw_sim::game_init::{self, Setup};
use bw_sim::layout::{game, player, unit, GAME_WORDS};
use bw_sim::mem::{CpuMem, EnvStats};
use bw_sim::owned::Assets;
use bw_sim::tables::Tables;
use bw_sim::types::xy;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, OnceLock};
use std::thread;

#[derive(Clone, Copy, Debug)]
pub enum RaceChoice {
    Fixed(Race),
    Random,
}

impl FromStr for RaceChoice {
    type Err = anyhow::Error;
    fn from_str(value: &str) -> Result<Self> {
        Ok(match value {
            "terran" => Self::Fixed(Race::Terran),
            "zerg" => Self::Fixed(Race::Zerg),
            "protoss" => Self::Fixed(Race::Protoss),
            "random" => Self::Random,
            _ => bail!("invalid race {value:?}"),
        })
    }
}

impl RaceChoice {
    fn pick(self, rng: &mut u32) -> Race {
        match self {
            Self::Fixed(race) => race,
            Self::Random => Race::ALL[(next_seed(rng) % 3) as usize],
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Opponent {
    SelfPlay,
    Scripted(RaceChoice),
    Noop,
}

impl FromStr for Opponent {
    type Err = anyhow::Error;
    fn from_str(value: &str) -> Result<Self> {
        match value {
            "self" => Ok(Self::SelfPlay),
            "noop" => Ok(Self::Noop),
            _ => value
                .strip_prefix("scripted_")
                .and_then(|race| race.parse().ok())
                .map(Self::Scripted)
                .ok_or_else(|| anyhow!("invalid opponent {value:?}")),
        }
    }
}

impl Opponent {
    fn players(self) -> usize {
        match self {
            Self::SelfPlay => 2,
            Self::Scripted(_) | Self::Noop => 1,
        }
    }

    fn snapshot_id(self) -> u32 {
        match self {
            Self::SelfPlay => 0,
            Self::Noop => 1,
            Self::Scripted(_) => 2,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub race0: RaceChoice,
    pub race1: RaceChoice,
    pub opponent: Opponent,
    pub frame_skip: u32,
    pub max_frames: u32,
    pub latency_frames: u32,
    pub seed: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            race0: RaceChoice::Fixed(Race::Terran),
            race1: RaceChoice::Fixed(Race::Terran),
            opponent: Opponent::SelfPlay,
            frame_skip: 8,
            max_frames: 21600,
            latency_frames: 4,
            seed: 0,
        }
    }
}

impl Config {
    fn snapshot_key(self) -> [u32; 4] {
        [
            self.frame_skip,
            self.max_frames,
            self.latency_frames,
            self.opponent.snapshot_id(),
        ]
    }

    fn racers(self, rng: &mut u32) -> [Race; 2] {
        let second = match self.opponent {
            Opponent::Scripted(race) => race,
            Opponent::SelfPlay | Opponent::Noop => self.race1,
        };
        [self.race0.pick(rng), second.pick(rng)]
    }
}

fn next_seed(state: &mut u32) -> u32 {
    // A distinct reset stream per lane, independent of the simulator's combat RNG.
    *state = state.wrapping_add(0x9e37_79b9);
    let mut x = *state;
    x = (x ^ (x >> 16)).wrapping_mul(0x21f0_aaad);
    x = (x ^ (x >> 15)).wrapping_mul(0x735a_2d97);
    x ^ (x >> 15)
}

/// Resolve a map file or a case-insensitive map name such as "destination".
/// BW_DATA_DIR points to the directory containing bw/ and maps/.
pub fn resolve_map(map_name: &str) -> Result<(PathBuf, PathBuf)> {
    let root = if let Some(dir) = std::env::var_os("BW_DATA_DIR") {
        PathBuf::from(dir)
    } else {
        std::env::current_dir()?
            .ancestors()
            .map(|p| p.join("data"))
            .find(|p| p.join("bw").is_dir())
            .context(
                "could not find data/bw; set BW_DATA_DIR to the directory containing bw/ and maps/",
            )?
    };
    let map = Path::new(map_name);
    if map.is_file() {
        return Ok((root.join("bw"), map.to_owned()));
    }
    let mut matches = Vec::new();
    for entry in std::fs::read_dir(root.join("maps"))? {
        let path = entry?.path();
        if !path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("scx") || s.eq_ignore_ascii_case("scm"))
        {
            continue;
        }
        if path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|stem| {
                stem.eq_ignore_ascii_case(map_name)
                    || stem
                        .strip_prefix('(')
                        .and_then(|s| s.split_once(')'))
                        .is_some_and(|(_, name)| name.eq_ignore_ascii_case(map_name))
            })
            || path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case(map_name))
        {
            matches.push(path);
        }
    }
    ensure!(
        matches.len() == 1,
        "expected one map matching {map_name:?}, found {}",
        matches.len()
    );
    Ok((root.join("bw"), matches.swap_remove(0)))
}

/// The melee load used by both batched training and the OpenBW replay oracle.
pub fn load_melee(g: &mut Game<'_>, races: [Race; 2]) -> Result<[i32; 2]> {
    let mut setup = Setup::melee();
    setup.starting_units = 2;
    setup.resource_type = 1;
    setup.setup_f = true;
    setup.lcg_seed = 0;
    let mut slots = [0; 2];
    let mut n = 0;
    for (i, &controller) in g.t.map.player_controller.iter().enumerate() {
        if !matches!(
            i32::from(controller as i8),
            player_t::controller_open | player_t::controller_computer
        ) {
            continue;
        }
        if n < 2 && i < 8 {
            setup.controller_override[i] = player_t::controller_occupied;
            setup.race_override[i] = races[n] as i32;
            slots[n] = i as i32;
            n += 1;
        } else {
            setup.controller_override[i] = player_t::controller_inactive;
        }
    }
    ensure!(n == 2, "map needs two open or computer melee slots");
    game_init::init_empty(g);
    game_init::load_map_data(g, &setup, true);
    check_game(g)?;
    Ok(slots)
}

fn check_game(g: &Game<'_>) -> Result<()> {
    ensure!(
        !g.failed(),
        "bw-sim failed at frame {} (error {} arg {})",
        g.get0(game::current_frame),
        g.get0(game::error),
        g.get0(game::error_arg)
    );
    Ok(())
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
enum End {
    #[default]
    Running,
    Won,
    Timeout,
}

#[derive(Clone, Serialize, Deserialize)]
struct LaneState {
    rng: u32,
    epoch: u32,
    elapsed: u32,
    slots: [i32; 2],
    starts: [[i32; 2]; 2],
    queue: CommandQueue,
    bot: ScriptedBot,
    milestones: [u8; 2],
    end: End,
}

struct Initial {
    words: Vec<u32>,
    stats: EnvStats,
    slots: [i32; 2],
    starts: [[i32; 2]; 2],
}

struct Shared {
    assets: Assets,
    map: StaticMap,
    unit_props: [[f32; PROPERTIES]; UNIT_TYPES],
    starts: [OnceLock<Result<Initial, String>>; 9],
}

impl Shared {
    fn initial(&self, t: &Tables<'_>, races: [Race; 2]) -> Result<&Initial> {
        let idx = races[0] as usize * 3 + races[1] as usize;
        let initial = self.starts[idx].get_or_init(|| {
            let build = || -> Result<_> {
                let mut g = GameState::new(CpuMem::new(), t);
                let slots = load_melee(&mut g, races)?;
                let mut starts = [[0; 2]; 2];
                for (i, &p) in slots.iter().enumerate() {
                    let depot = units(&g, p as u32)
                        .find(|&u| g.get(unit::unit_type, u) == races[i].depot())
                        .context("melee load did not spawn a starting depot")?;
                    let pos = position(&g, depot);
                    starts[i] = [pos.x, pos.y];
                }
                Ok(Initial {
                    words: g.mem.words().to_vec(),
                    stats: g.mem.env_stats,
                    slots,
                    starts,
                })
            };
            build().map_err(|e| format!("{e:#}"))
        });
        initial.as_ref().map_err(|e| anyhow!("{e}"))
    }
}

struct Lane {
    mem: Option<CpuMem>,
    scratch: Scratch,
    #[cfg(feature = "skip")]
    skip: Option<bw_sim::skip::SkipCache>,
    state: LaneState,
    slab: Option<WorldSlab>,
    sidecars: [Option<ActionSidecar>; 2],
    last: [Metrics; 2],
}

impl Lane {
    fn new(mem: CpuMem, scratch: Scratch, state: LaneState) -> Self {
        Self {
            mem: Some(mem),
            scratch,
            state,
            slab: None,
            sidecars: [None, None],
            last: [Metrics::default(); 2],
            #[cfg(feature = "skip")]
            skip: None,
        }
    }

    fn reset(&mut self, shared: &Shared, t: &Tables<'_>, config: Config) -> Result<()> {
        let mut rng = self.state.rng;
        let start = shared.initial(t, config.racers(&mut rng))?;
        let mut mem = self.mem.take().context("lane memory is unavailable")?;
        let mut g = GameState::new(mem, t);
        g.restore(&start.words, next_seed(&mut rng));
        g.mem.env_stats = start.stats;
        mem = g.mem;
        self.mem = Some(mem);
        self.scratch = g.sc;
        self.state = LaneState {
            rng,
            epoch: self.state.epoch.wrapping_add(1),
            elapsed: 0,
            slots: start.slots,
            starts: start.starts,
            queue: CommandQueue::new(config.latency_frames)?,
            bot: ScriptedBot::default(),
            milestones: [0; 2],
            end: End::Running,
        };
        Ok(())
    }

    fn with_game<T>(
        &mut self,
        t: &Tables<'_>,
        f: impl FnOnce(&mut Self, &mut Game<'_>) -> Result<T>,
    ) -> Result<T> {
        let mem = self.mem.take().context("lane memory is unavailable")?;
        let mut g = GameState::new(mem, t);
        g.sc = self.scratch;
        #[cfg(feature = "skip")]
        if let Some(skip) = self.skip.take() {
            g.skip = skip;
        }
        let result = f(self, &mut g);
        self.mem = Some(g.mem);
        self.scratch = g.sc;
        #[cfg(feature = "skip")]
        {
            self.skip = Some(g.skip);
        }
        result
    }

    fn advance(
        &mut self,
        g: &mut Game<'_>,
        config: Config,
        packets: &[ActionPacket],
    ) -> Result<bool> {
        self.state.elapsed = 0;
        if self.state.end != End::Running {
            return Ok(false);
        }
        if let Some(slab) = &self.slab {
            for (pov, packet) in Pov::ALL.into_iter().zip(packets) {
                if let Some(sidecar) = &self.sidecars[pov as usize] {
                    self.state.queue.submit(packet, slab, sidecar, pov);
                }
            }
        }
        for _ in 0..config.frame_skip {
            if matches!(config.opponent, Opponent::Scripted(_)) {
                let [x, y] = self.state.starts[0];
                self.state
                    .bot
                    .tick(g, &mut self.state.queue, self.state.slots[1], xy(x, y));
            }
            self.state.queue.deliver(g, |_, _, _| {});
            bw_sim::frame::next_frame(g);
            check_game(g)?;
            self.state.elapsed += 1;
            if g.get0(game::current_frame) as u32 >= config.max_frames {
                self.state.end = End::Timeout;
            } else if self
                .state
                .slots
                .iter()
                .any(|&p| g.get(player::victory_state, p as u32) >= 3)
                || self
                    .state
                    .slots
                    .iter()
                    .all(|&p| g.get(player::building_counts, p as u32) <= 0)
            {
                self.state.end = End::Won;
            }
            if self.state.end != End::Running {
                break;
            }
        }
        Ok(true)
    }

    fn observe(
        &mut self,
        g: &Game<'_>,
        map: &StaticMap,
        transition: bool,
        out: Option<(&mut OutputRows<'_>, usize)>,
        players: usize,
    ) -> Result<()> {
        let mut slab = project_bw_sim(g, g.t, &map.resources)?;
        ensure!(
            slab.header.players.map(|p| p.source_player as i32) == self.state.slots,
            "snapshot player slots differ"
        );
        slab.header.epoch = self.state.epoch;
        slab.header.elapsed_frames = self.state.elapsed;
        if self.state.end != End::Running {
            slab.header.status |= TERMINAL;
        }
        let metrics = Metrics::collect(g, &slab);
        let kill = |stats: [Metrics; 2]| stats[0].kill_value as i64 - stats[1].kill_value as i64;
        let kill_delta = (kill(metrics) - kill(self.last)) as f32 / 10000.0;
        let victory = |i: usize| {
            (self.state.end == End::Won
                && slab.header.players[i].victory >= 3
                && slab.header.players[i].victory != 5) as i32
        };
        let win = (victory(0) - victory(1)) as f32;
        let mut out = out;
        for pov in Pov::ALL.into_iter().take(players) {
            let i = pov as usize;
            let m = metrics[i];
            let e = metrics[1 - i];
            let flags = u8::from(m.production > 0)
                | (u8::from(m.damage > 0 || e.damage > 0) << 1)
                | (u8::from(m.army >= 12) << 2);
            self.state.milestones[i] |= flags;
            let mut page = encode_obs_compact_cpu(&slab, map, pov, 0, 0);
            page.scalars[18..24].copy_from_slice(&[
                m.upgrade_levels as f32,
                m.tech as f32,
                m.mined as f32,
                m.gathered_gas as f32,
                m.workers as f32,
                m.army as f32,
            ]);
            self.sidecars[i] = Some(ActionSidecar::from_compact_page(&page, &slab, pov)?);
            if let Some((rows, start)) = out.as_mut() {
                let sign = if i == 0 { 1.0 } else { -1.0 };
                rows.write(
                    *start + i,
                    &page,
                    m,
                    e,
                    if transition {
                        [
                            sign * win,
                            sign * kill_delta,
                            m.potential() - self.last[i].potential(),
                        ]
                    } else {
                        [0.0; 3]
                    },
                    &self.state,
                    self.state.milestones[i],
                );
            }
        }
        self.last = metrics;
        self.slab = Some(slab);
        Ok(())
    }
}

#[derive(Clone, Copy, Default)]
struct Metrics {
    minerals: i32,
    gas: i32,
    mined: i32,
    gathered_gas: i32,
    used: i32,
    available: i32,
    workers: u32,
    army: u32,
    army_value: i32,
    army_supply: i32,
    production: u32,
    buildings: u32,
    pending: u32,
    build_progress: f32,
    unique: u32,
    tech: u32,
    upgrade_levels: u32,
    kill_value: u32,
    kills: u32,
    damage: u32,
}

impl Metrics {
    fn collect(g: &Game<'_>, slab: &WorldSlab) -> [Self; 2] {
        let mut lanes = slab.header.players.map(|p| {
            let id = p.source_player as usize;
            let stats = &g.mem.env_stats;
            let production = [
                ut::Terran_Barracks,
                ut::Terran_Factory,
                ut::Terran_Starport,
                ut::Zerg_Spawning_Pool,
                ut::Zerg_Hydralisk_Den,
                ut::Protoss_Gateway,
                ut::Protoss_Robotics_Facility,
                ut::Protoss_Stargate,
            ]
            .into_iter()
            .filter(|&ty| stats.completed_types[id][ty as usize / 32] & (1 << (ty % 32)) != 0)
            .count();
            Self {
                minerals: p.minerals,
                gas: p.gas,
                used: p.supply_used.iter().sum(),
                available: p.supply_max.iter().sum(),
                mined: (g.get(player::total_minerals_gathered, id as u32) - 50).max(0),
                gathered_gas: g.get(player::total_gas_gathered, id as u32).max(0),
                production: production as u32,
                unique: stats.completed_types[id]
                    .iter()
                    .map(|v| v.count_ones())
                    .sum(),
                tech: p.tech.iter().map(|v| v.count_ones()).sum(),
                upgrade_levels: p
                    .upgrade_levels
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .map(u32::from)
                    .sum(),
                kill_value: stats.kill_value[id],
                kills: stats.kills[id],
                damage: stats.damage_dealt_fp8[id],
                ..Self::default()
            }
        });
        for row in &slab.entities {
            let Some(metrics) = lanes.get_mut(row.owner()) else {
                continue;
            };
            if row.hp <= 0 {
                continue;
            }
            let Some(dat) = g.t.units.get(row.unit_type() as usize) else {
                continue;
            };
            if row.status & unit_t::status_flag_completed == 0 {
                metrics.pending += 1;
                let slot = ((row.handle & 0x7ff) - 1) as u16;
                let time = dat.build_time.max(1) as f32;
                let left = g.get(unit::remaining_build_time, slot) as f32;
                metrics.build_progress += (1.0 - left / time).clamp(0.0, 1.0);
            } else if row.type_owner & BUILDING != 0 {
                metrics.buildings += 1;
            } else if row.type_owner & WORKER != 0 {
                metrics.workers += 1;
            } else if row.type_owner & ATTACKER != 0 {
                metrics.army += 1;
                metrics.army_value += dat.mineral_cost + dat.gas_cost;
                metrics.army_supply += dat.supply_required;
            }
        }
        lanes
    }

    fn potential(self) -> f32 {
        0.04 * (self.mined as f32).ln_1p()
            + 0.03 * (self.gathered_gas as f32).ln_1p()
            + 0.02 * self.workers.min(24) as f32
            + 0.04 * (self.army_supply as f32 / 2.0).ln_1p()
            + 0.02 * self.unique as f32
    }

    fn features(self) -> [f32; 20] {
        [
            self.minerals as f32,
            self.gas as f32,
            self.mined as f32,
            self.gathered_gas as f32,
            self.used as f32,
            self.available as f32,
            self.workers as f32,
            self.army as f32,
            self.army_value as f32,
            self.army_supply as f32,
            self.production as f32,
            self.buildings as f32,
            self.pending as f32,
            self.build_progress,
            self.unique as f32,
            self.tech as f32,
            self.upgrade_levels as f32,
            self.kill_value as f32,
            self.kills as f32,
            self.damage as f32 / 256.0,
        ]
    }
}

macro_rules! buffers {
    ($($field:ident: $ty:ty, $width:expr);+ $(;)?) => {
        #[derive(Debug, PartialEq)]
        pub struct BatchOutput { $(pub $field: Vec<$ty>,)+ }
        struct OutputRows<'a> { $($field: &'a mut [$ty],)+ }
        impl BatchOutput {
            fn new(rows: usize) -> Self {
                Self { $($field: vec![<$ty>::default(); rows * $width],)+ }
            }
            fn chunks(&mut self, rows: usize) -> impl Iterator<Item = OutputRows<'_>> {
                let n = self.frame.len().div_ceil(rows);
                $(let mut $field = self.$field.chunks_mut(rows * $width);)+
                (0..n).map(move |_| OutputRows { $($field: $field.next().expect("aligned output rows"),)+ })
            }
        }
    }
}

buffers! {
    entities: u16, TOKENS * CHANNELS;
    binary: u32, 3 * CELLS / 32;
    density: u8, 3 * CELLS;
    scalars: f32, 32;
    verb_masks: u32, TOKENS;
    target_masks: u32, 8 * 8;
    priv_scalars: f32, 64;
    aux_targets: f32, 16;
    reward_win: f32, 1;
    reward_kill_zs: f32, 1;
    reward_econ_pot: f32, 1;
    terminated: bool, 1;
    truncated: bool, 1;
    forced_noop: bool, 1;
    frame: u32, 1;
    milestone_flags: u8, 1;
}

impl OutputRows<'_> {
    fn write(
        &mut self,
        i: usize,
        page: &CompactObs,
        own: Metrics,
        foe: Metrics,
        rewards: [f32; 3],
        state: &LaneState,
        milestones: u8,
    ) {
        fn put<T: Copy>(dst: &mut [T], i: usize, src: &[T]) {
            dst[i * src.len()..(i + 1) * src.len()].copy_from_slice(src);
        }
        put(self.entities, i, page.entities.as_flattened());
        put(self.binary, i, page.binary.as_flattened());
        put(self.density, i, page.density.as_flattened().as_flattened());
        put(self.scalars, i, &page.scalars);
        put(self.verb_masks, i, &page.verb_masks);
        put(self.target_masks, i, page.target_masks.as_flattened());
        let privileged = &mut self.priv_scalars[i * 64..(i + 1) * 64];
        privileged[..20].copy_from_slice(&own.features());
        privileged[20..40].copy_from_slice(&foe.features());
        privileged[40..43].copy_from_slice(&[page.scalars[14], own.potential(), foe.potential()]);
        put(
            self.aux_targets,
            i,
            &[
                own.mined as f32,
                own.gathered_gas as f32,
                own.workers as f32,
                own.army as f32,
                own.army_value as f32,
                own.army_supply as f32,
                own.production as f32,
                own.buildings as f32,
                own.pending as f32,
                own.build_progress,
                own.unique as f32,
                own.kills as f32,
                own.kill_value as f32,
                own.damage as f32 / 256.0,
                foe.kills as f32,
                foe.damage as f32 / 256.0,
            ],
        );
        [
            self.reward_win[i],
            self.reward_kill_zs[i],
            self.reward_econ_pot[i],
        ] = rewards;
        self.terminated[i] = state.end == End::Won;
        self.truncated[i] = state.end == End::Timeout;
        self.forced_noop[i] =
            state.end != End::Running || page.verb_masks.iter().all(|&mask| mask == 0);
        self.frame[i] = page.meta[1];
        self.milestone_flags[i] = milestones;
    }
}

pub struct StaticInfo<'a> {
    pub height: &'a [u8; CELLS],
    pub walkable: &'a [u8; CELLS],
    pub unit_props: &'a [[f32; PROPERTIES]; UNIT_TYPES],
    pub map_width_px: u32,
    pub map_height_px: u32,
}

pub struct BatchEnv {
    shared: Arc<Shared>,
    config: Config,
    lanes: Vec<Lane>,
    map_id: u32,
}

fn validate_size(num_envs: usize, players: usize) -> Result<()> {
    ensure!(
        num_envs > 0 && num_envs <= isize::MAX as usize / (players * TOKENS * CHANNELS * 2),
        "invalid number of environments"
    );
    Ok(())
}

type ScratchWords = (u16, u16, u16, bool, u32);

fn encode_scratch(s: Scratch) -> ScratchWords {
    (
        s.iscript_flingy,
        s.iscript_unit,
        s.iscript_bullet,
        s.update_tiles,
        s.unit_finder_search_index,
    )
}

fn decode_scratch(s: ScratchWords) -> Scratch {
    Scratch {
        iscript_flingy: s.0,
        iscript_unit: s.1,
        iscript_bullet: s.2,
        update_tiles: s.3,
        unit_finder_search_index: s.4,
    }
}

const MAGIC: &[u8; 8] = b"BWENV\x01\r\n";
const MAX_META: u64 = 128 * 1024;

fn codec() -> impl Options {
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(MAX_META)
}

struct Snapshot<'a> {
    meta: LaneState,
    scratch: Scratch,
    words: &'a [u8],
    stats: EnvStats,
}

impl BatchEnv {
    pub fn new(num_envs: usize, data_dir: &Path, map: &Path, config: Config) -> Result<Self> {
        validate_size(num_envs, config.opponent.players())?;
        ensure!(config.frame_skip > 0, "frame_skip must be positive");
        ensure!(
            (1..=i32::MAX as u32).contains(&config.max_frames),
            "max_frames must be in 1..=i32::MAX"
        );
        let queue = CommandQueue::new(config.latency_frames)?;
        let assets = Assets::load(data_dir, map)?;
        let t = assets.tables();
        ensure!(
            (1..=128).contains(&t.map.tile_width) && (1..=128).contains(&t.map.tile_height),
            "the policy ABI supports maps up to 128×128 tiles"
        );
        let geometry = StaticMap::from_tables(&t, map_resources(&t));
        let props = unit_props(&t);
        let shared = Arc::new(Shared {
            assets,
            map: geometry,
            unit_props: props,
            starts: std::array::from_fn(|_| OnceLock::new()),
        });
        let t = shared.assets.tables();
        let mut seed_stream = config.seed;
        let mut lanes = Vec::new();
        lanes.try_reserve_exact(num_envs)?;
        for _ in 0..num_envs {
            let mut lane = Lane::new(
                CpuMem::new(),
                Scratch::default(),
                LaneState {
                    rng: next_seed(&mut seed_stream),
                    epoch: 0,
                    elapsed: 0,
                    slots: [0; 2],
                    starts: [[0; 2]; 2],
                    queue: queue.clone(),
                    bot: ScriptedBot::default(),
                    milestones: [0; 2],
                    end: End::Running,
                },
            );
            lane.reset(&shared, &t, config)?;
            lane.with_game(&t, |lane, g| {
                lane.observe(g, &shared.map, false, None, config.opponent.players())
            })?;
            lanes.push(lane);
        }
        let map_id = lanes
            .first()
            .and_then(|lane| lane.slab.as_ref())
            .context("missing initial observation")?
            .header
            .map_id;
        Ok(Self {
            shared,
            config,
            lanes,
            map_id,
        })
    }

    pub fn rows(&self) -> usize {
        self.lanes.len() * self.config.opponent.players()
    }

    pub fn static_info(&self) -> StaticInfo<'_> {
        let t = self.shared.assets.tables();
        StaticInfo {
            height: &self.shared.map.height,
            walkable: &self.shared.map.walkable,
            unit_props: &self.shared.unit_props,
            map_width_px: t.map.tile_width * 32,
            map_height_px: t.map.tile_height * 32,
        }
    }

    /// Start a new episode in every lane. Rows are game index then POV (POV 0 only for scripted/noop).
    pub fn reset(&mut self) -> Result<BatchOutput> {
        self.run(None)
    }

    /// Ended lanes stay at their final frame and emit zero rewards until reset or restore.
    pub fn step(&mut self, packets: &[ActionPacket]) -> Result<BatchOutput> {
        ensure!(
            packets.len() == self.rows(),
            "expected {} action rows, got {}",
            self.rows(),
            packets.len()
        );
        self.run(Some(packets))
    }

    fn run(&mut self, packets: Option<&[ActionPacket]>) -> Result<BatchOutput> {
        let shared = &*self.shared;
        let t = shared.assets.tables();
        let config = self.config;
        let players = config.opponent.players();
        let mut output = BatchOutput::new(self.rows());
        let threads = thread::available_parallelism().map_or(1, usize::from);
        let chunk = self.lanes.len().div_ceil(threads);
        let work = |lanes: &mut [Lane], mut rows: OutputRows<'_>, start: usize| -> Result<()> {
            for (i, lane) in lanes.iter_mut().enumerate() {
                if packets.is_none() {
                    lane.reset(shared, &t, config)?;
                }
                lane.with_game(&t, |lane, g| {
                    let transition = match packets {
                        Some(p) => lane.advance(
                            g,
                            config,
                            &p[(start + i) * players..(start + i + 1) * players],
                        )?,
                        None => false,
                    };
                    lane.observe(
                        g,
                        &shared.map,
                        transition,
                        Some((&mut rows, i * players)),
                        players,
                    )
                })
                .with_context(|| format!("environment {}", start + i))?;
            }
            Ok(())
        };
        if self.lanes.len() <= chunk {
            work(
                &mut self.lanes,
                output
                    .chunks(chunk * players)
                    .next()
                    .context("empty batch")?,
                0,
            )?;
        } else {
            thread::scope(|s| {
                let jobs: Vec<_> = self
                    .lanes
                    .chunks_mut(chunk)
                    .zip(output.chunks(chunk * players))
                    .enumerate()
                    .map(|(i, (lanes, rows))| {
                        let work = &work;
                        s.spawn(move || work(lanes, rows, i * chunk))
                    })
                    .collect();
                let mut result = Ok(());
                for job in jobs {
                    let done = job
                        .join()
                        .map_err(|_| anyhow!("bw-env worker panicked"))
                        .and_then(|r| r);
                    if result.is_ok() {
                        result = done;
                    }
                }
                result
            })?;
        }
        Ok(output)
    }

    pub fn command_stats(&self, env_idx: usize) -> Result<[CommandStats; 2]> {
        let lane = self
            .lanes
            .get(env_idx)
            .context("environment index out of range")?;
        Ok(lane
            .state
            .slots
            .map(|p| lane.state.queue.stats(p).unwrap_or_default()))
    }

    pub fn snapshot(&self, env_idx: usize) -> Result<Vec<u8>> {
        let lane = self
            .lanes
            .get(env_idx)
            .context("environment index out of range")?;
        let mem = lane.mem.as_ref().context("lane memory is unavailable")?;
        let mut bytes = Vec::with_capacity(GAME_WORDS as usize * 4 + 2048);
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(bytemuck::cast_slice(mem.words()));
        bytes.extend_from_slice(bytemuck::bytes_of(&mem.env_stats));
        codec().serialize_into(
            &mut bytes,
            &(
                self.map_id,
                self.config.snapshot_key(),
                &lane.state,
                encode_scratch(lane.scratch),
            ),
        )?;
        let checksum = crc32fast::hash(&bytes);
        bytes.extend_from_slice(&checksum.to_le_bytes());
        Ok(bytes)
    }

    fn decode_snapshot<'a>(&self, bytes: &'a [u8]) -> Result<Snapshot<'a>> {
        let words_end = MAGIC.len() + GAME_WORDS as usize * 4;
        let stats_end = words_end + std::mem::size_of::<EnvStats>();
        ensure!(
            bytes.len() >= stats_end + 4
                && bytes.len() <= stats_end + MAX_META as usize + 4
                && bytes.starts_with(MAGIC),
            "invalid bw-env snapshot format"
        );
        let (body, checksum) = bytes.split_at(bytes.len() - 4);
        ensure!(
            crc32fast::hash(body).to_le_bytes() == checksum,
            "snapshot checksum mismatch"
        );
        let (map, key, meta, scratch): (u32, [u32; 4], LaneState, ScratchWords) = codec()
            .reject_trailing_bytes()
            .deserialize(&body[stats_end..])
            .context("invalid snapshot metadata")?;
        ensure!(
            map == self.map_id && key == self.config.snapshot_key(),
            "snapshot map or stepping configuration differs"
        );
        ensure!(
            meta.queue.latency() == self.config.latency_frames,
            "snapshot latency queue differs"
        );
        Ok(Snapshot {
            meta,
            scratch: decode_scratch(scratch),
            words: &body[MAGIC.len()..words_end],
            stats: bytemuck::pod_read_unaligned(&body[words_end..stats_end]),
        })
    }

    fn restore_lane(
        &self,
        t: &Tables<'_>,
        snapshot: &Snapshot<'_>,
        seed: Option<u32>,
    ) -> Result<Lane> {
        let mut mem = CpuMem::new();
        bytemuck::cast_slice_mut(mem.words_mut()).copy_from_slice(snapshot.words);
        mem.env_stats = snapshot.stats;
        let mut lane = Lane::new(mem, snapshot.scratch, snapshot.meta.clone());
        lane.with_game(t, |lane, g| {
            if let Some(seed) = seed {
                g.set0(game::lcg_rand_state, seed);
            }
            lane.observe(
                g,
                &self.shared.map,
                false,
                None,
                self.config.opponent.players(),
            )
        })?;
        Ok(lane)
    }

    /// Restore an opaque snapshot produced by this simulator build, optionally replacing only the game RNG.
    pub fn restore(
        &mut self,
        env_idx: usize,
        bytes: &[u8],
        new_rng_seed: Option<u32>,
    ) -> Result<()> {
        ensure!(env_idx < self.lanes.len(), "environment index out of range");
        let snapshot = self.decode_snapshot(bytes)?;
        let t = self.shared.assets.tables();
        self.lanes[env_idx] = self.restore_lane(&t, &snapshot, new_rng_seed)?;
        Ok(())
    }

    /// A new independent batch with one lane per seed and shared immutable assets.
    pub fn fork_batch(&self, bytes: &[u8], seeds: &[u32]) -> Result<Self> {
        validate_size(seeds.len(), self.config.opponent.players())?;
        let snapshot = self.decode_snapshot(bytes)?;
        let t = self.shared.assets.tables();
        let lanes = seeds
            .iter()
            .map(|&seed| self.restore_lane(&t, &snapshot, Some(seed)))
            .collect::<Result<_>>()?;
        Ok(Self {
            shared: self.shared.clone(),
            config: self.config,
            lanes,
            map_id: self.map_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bw_core::{TargetKind, Verb};
    use bytemuck::Zeroable;

    fn env(config: Config) -> BatchEnv {
        let (data, map) = crate::tests::fixture_paths();
        BatchEnv::new(1, &data, &map, config).unwrap()
    }

    #[test]
    fn timeout_has_precedence_and_terminal_rewards_are_one_shot() {
        let mut batch = env(Config {
            max_frames: 5,
            ..Config::default()
        });
        let empty = [ActionPacket::zeroed(); 2];
        let out = batch.step(&empty).unwrap();
        assert_eq!(out.frame, [5; 2]);
        assert_eq!(out.terminated, [false; 2]);
        assert_eq!(out.truncated, [true; 2]);
        assert_eq!(out.reward_win, [0.0; 2]);
        let out = batch.step(&empty).unwrap();
        assert_eq!(out.frame, [5; 2]);
        assert_eq!(out.forced_noop, [true; 2]);
        assert_eq!(out.reward_econ_pot, [0.0; 2]);

        batch.config.max_frames = 20;
        batch.reset().unwrap();
        let t = batch.shared.assets.tables();
        batch.lanes[0]
            .with_game(&t, |lane, g| {
                g.set(player::victory_state, lane.state.slots[0] as u32, 3);
                Ok(())
            })
            .unwrap();
        let out = batch.step(&empty).unwrap();
        assert_eq!(out.terminated, [true; 2]);
        assert_eq!(out.truncated, [false; 2]);
        assert_eq!(out.reward_win, [1.0, -1.0]);
        assert_eq!(batch.step(&empty).unwrap().reward_win, [0.0; 2]);
    }

    #[test]
    fn snapshots_restore_and_fork_bit_identical_rollouts_with_pending_commands() {
        let mut batch = env(Config {
            frame_skip: 1,
            ..Config::default()
        });
        let initial = batch.reset().unwrap();
        let mut packets = [ActionPacket::zeroed(); 2];
        let worker = initial
            .verb_masks
            .iter()
            .take(TOKENS)
            .position(|&mask| mask & Verb::Gather.mask() != 0)
            .unwrap();
        let command = &mut packets[0].commands[0];
        command.source_mask[worker / 32] = 1 << (worker % 32);
        command.verb = Verb::Move as u8;
        command.target_kind = TargetKind::Pixel as u8;
        command.x = 1000;
        command.y = 1000;
        batch.step(&packets).unwrap();
        let snapshot = batch.snapshot(0).unwrap();
        assert_eq!(batch.command_stats(0).unwrap()[0].delivered_groups, 0);
        let empty = [ActionPacket::zeroed(); 2];
        let expected: Vec<_> = (0..12).map(|_| batch.step(&empty).unwrap()).collect();
        let last = batch.snapshot(0).unwrap();
        assert_eq!(batch.command_stats(0).unwrap()[0].delivered_groups, 1);
        batch.restore(0, &snapshot, None).unwrap();
        assert_eq!(batch.snapshot(0).unwrap(), snapshot);
        for out in expected {
            assert_eq!(batch.step(&empty).unwrap(), out);
        }
        assert_eq!(batch.snapshot(0).unwrap(), last);

        let mut forks = batch.fork_batch(&snapshot, &[7, 7, 29]).unwrap();
        assert_eq!(forks.snapshot(0).unwrap(), forks.snapshot(1).unwrap());
        assert_ne!(forks.snapshot(0).unwrap(), forks.snapshot(2).unwrap());
        for _ in 0..24 {
            forks.step(&[ActionPacket::zeroed(); 6]).unwrap();
            assert_eq!(forks.snapshot(0).unwrap(), forks.snapshot(1).unwrap());
        }
        let mut corrupt = snapshot.clone();
        corrupt[32] ^= 1;
        assert!(batch.restore(0, &corrupt, None).is_err());
        assert_eq!(batch.snapshot(0).unwrap(), last);
    }
}
