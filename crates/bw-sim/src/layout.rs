//! Every mutable word of one game (OpenBW `state_base_copyable` + the parts of
//! `state_base_non_copyable` that matter, pointer-free).
//!
//! # Caps (docs/gpu_engine_design.md section 2; exceeding one raises `ErrorFlag::CapExceeded`)
//! * `UNIT_CAP` 384: melee has 100-150 neutrals plus ~200 player objects by mid-game; slot 0 is C++ container
//!   position 0. OpenBW's own `unit_t::index` is `UNIT_INDEX_MAX - pos` (see `ids`) so replay unit ids stay valid.
//! * `SPRITE_CAP` 1024: 384 unit sprites + 100 bullets + 128 thingies + selection/overlay sprites + slack.
//! * `IMAGE_CAP` 2048: ~2.5 images per sprite (main + shadow + overlays) at the sprite cap.
//! * `BULLET_CAP` 100: BW's hard bullet cap (`active_bullets_size >= 80` guard at 14495).
//! * `ORDER_CAP` 512: queued orders; shift-queue depth is small, 1.3 per unit at the unit cap.
//! * `PATH_CAP` 256: only ground units hold a path (<= 2/3 of the unit cap).
//! * `THINGY_CAP` 128: free-standing sprites with an iscript (nuke dot, dust, explosions) are short-lived.
//! * `MAP_TILES_MAX` 128x128 (feature `map256`: 256x256).  * `REGION_CAP` 2048 pathfinder scratch entries.
//! * `FINDER_CAP` 2*UNIT_CAP edges per axis; `CREEP_ENTRIES` 1024 (OpenBW `entry_container`).
//!
//! Words are 4 bytes. Scalars take one word; arrays pack u8/u16 elements. Refs are u16 slots (`NIL` = null).
//! Unit-type/order-type "pointers" are dat ids with the enum `None` value as null.

use crate::mem::*;
use crate::types::*;

pub const UNIT_CAP: u32 = 384;
pub const SPRITE_CAP: u32 = 1024;
pub const IMAGE_CAP: u32 = 2048;
pub const BULLET_CAP: u32 = 100;
pub const ORDER_CAP: u32 = 512;
pub const PATH_CAP: u32 = 256;
pub const THINGY_CAP: u32 = 128;
/// flingy-capable objects: units then bullets.
pub const FLINGY_CAP: u32 = UNIT_CAP + BULLET_CAP;
/// every thingy_t: units, bullets, free-standing thingies.
pub const THINGY_ALL: u32 = FLINGY_CAP + THINGY_CAP;
/// Flingy slot of bullet `b` (`0..BULLET_CAP`).
pub const fn bullet_slot(b: u32) -> u32 {
    UNIT_CAP + b
}
/// Flingy/thingy slot of free-standing thingy `t` (`0..THINGY_CAP`).
pub const fn thingy_slot(t: u32) -> u32 {
    FLINGY_CAP + t
}

#[cfg(not(feature = "map256"))]
pub const MAP_TILE_DIM_MAX: u32 = 128;
#[cfg(feature = "map256")]
pub const MAP_TILE_DIM_MAX: u32 = 256;
pub const MAP_TILES_MAX: u32 = MAP_TILE_DIM_MAX * MAP_TILE_DIM_MAX;
/// (map_width_px + 47) / 48 squared, for the largest map.
pub const REPULSE_DIM_MAX: u32 = (MAP_TILE_DIM_MAX * 32 + 47) / 48;
pub const REPULSE_MAX: u32 = REPULSE_DIM_MAX * REPULSE_DIM_MAX;
pub const REGION_CAP: u32 = 2048;
pub const FINDER_CAP: u32 = 2 * UNIT_CAP;
pub const CREEP_ENTRIES: u32 = 1024;
pub const CREEP_BUCKETS: u32 = 0x200;
pub const LONG_PATH_MAX: u32 = 50;
pub const SHORT_PATH_MAX: u32 = 50;
pub const RANDOM_COUNTS_LEN: u32 = if cfg!(feature = "trace") { 256 } else { 1 };
pub const N_UNIT_TYPES: u32 = 228;
pub const N_UPGRADES: u32 = 61;
pub const N_TECHS: u32 = 44;
pub const N_PLAYERS: u32 = 12;
pub const LURKER_RING: u32 = 32;
pub const LURKER_HITS: u32 = 16;

/// `table!(name, CAP, BASE; field: T, field: [T; N], ...)`: declares `mod name` with `CAP`, `BASE`,
/// `STRIDE`, `END` and one `Fld` const per field. Offsets chain through `Fld::end`.
macro_rules! table {
    ($m:ident, $cap:expr, $base:expr; $($body:tt)*) => {
        table!($m, $cap, $base, first = 0u32; $($body)*);
    };
    // `first`: slot number of the table's first record (bullets are flingy slots UNIT_CAP..), so callers
    // index every table of a shared id space with the same id. Addressing wraps in u32 (see `GameState::get`).
    ($m:ident, $cap:expr, $base:expr, first = $first:expr; $($body:tt)*) => {
        #[allow(non_upper_case_globals, dead_code)]
        pub mod $m {
            use super::*;
            pub const CAP: u32 = $cap;
            pub const BASE: u32 = $base;
            pub const FIRST: u32 = $first;
            /// word offset of each field inside a record, and the record size (no dependency on `Fld`,
            /// which would make the field consts cyclic)
            pub mod off {
                use super::*;
                table!(@w []; $($body)*);
                table!(@o 0usize; $($body)*);
            }
            pub const STRIDE: u32 = off::STRIDE;
            /// word address of slot 0 (wraps below BASE when FIRST > 0)
            pub const FBASE: u32 = BASE.wrapping_sub(FIRST * STRIDE);
            table!(@f; $($body)*);
            pub const END: u32 = BASE + CAP * STRIDE;
        }
    };
    // pass 1: words per field -> WORDS, STRIDE (one const, no dependency chain: deep chains overflow
    // rustc's query depth in downstream crates)
    (@w [$($acc:expr,)*]; ) => {
        pub const WORDS: &[u32] = &[$($acc,)*];
        pub const STRIDE: u32 = sum_words(WORDS);
    };
    (@w [$($acc:expr,)*]; $(#[$a:meta])* $n:ident : [$t:ty; $len:expr], $($rest:tt)*) => {
        table!(@w [$($acc,)* arr_words::<$t>($len),]; $($rest)*);
    };
    (@w [$($acc:expr,)*]; $(#[$a:meta])* $n:ident : $t:ty, $($rest:tt)*) => {
        table!(@w [$($acc,)* 1u32,]; $($rest)*);
    };
    // pass 2: offset of field number $i = prefix sum of WORDS
    (@o $i:expr; ) => {};
    (@o $i:expr; $(#[$a:meta])* $n:ident : [$t:ty; $len:expr], $($rest:tt)*) => {
        pub const $n: u32 = prefix_words(WORDS, $i);
        table!(@o $i + 1; $($rest)*);
    };
    (@o $i:expr; $(#[$a:meta])* $n:ident : $t:ty, $($rest:tt)*) => {
        pub const $n: u32 = prefix_words(WORDS, $i);
        table!(@o $i + 1; $($rest)*);
    };
    (@f; ) => {};
    (@f; $(#[$a:meta])* $n:ident : [$t:ty; $len:expr], $($rest:tt)*) => {
        $(#[$a])*
        pub const $n: Fld<$t> = Fld::new(FBASE, STRIDE, off::$n, $len);
        table!(@f; $($rest)*);
    };
    (@f; $(#[$a:meta])* $n:ident : $t:ty, $($rest:tt)*) => {
        $(#[$a])*
        pub const $n: Fld<$t> = Fld::new(FBASE, STRIDE, off::$n, 0);
        table!(@f; $($rest)*);
    };
}

// ---------------------------------------------------------------- thingy_t / flingy_t / bullet_t
table!(thingy, THINGY_ALL, 0;
    /// default intrusive link {prev, next}: visible/hidden/map_revealer/dead/free units, active/free bullets,
    /// active/free thingies (one list at a time, as in C++).
    link: [u16; 2],
    hp: i32,
    sprite: u16,
);

table!(flingy, FLINGY_CAP, thingy::END;
    move_target_pos: [i32; 2],
    move_target_unit: u16,
    next_movement_waypoint: [i32; 2],
    next_target_waypoint: [i32; 2],
    movement_flags: u32,
    heading: u8,
    flingy_turn_rate: i32,
    next_velocity_direction: u8,
    flingy_type: u16,
    flingy_movement_type: i32,
    position: [i32; 2],
    exact_position: [i32; 2],
    flingy_top_speed: i32,
    current_speed: i32,
    next_speed: i32,
    velocity: [i32; 2],
    flingy_acceleration: i32,
    current_velocity_direction: u8,
    desired_velocity_direction: u8,
    order_signal: u32,
);

// indexed by flingy slot (`UNIT_CAP..UNIT_CAP + BULLET_CAP`), same id as `flingy`/`thingy`.
table!(bullet, BULLET_CAP, flingy::END, first = UNIT_CAP;
    bullet_state: i32,
    bullet_target: u16,
    bullet_target_pos: [i32; 2],
    weapon_type: u16,
    remaining_time: i32,
    hit_flags: u32,
    remaining_bounces: i32,
    owner: u8,
    bullet_owner_unit: u16,
    prev_bounce_unit: u16,
    hit_near_target_position_index: u32,
);

// ---------------------------------------------------------------- unit_t (beyond flingy_t)
table!(unit, UNIT_CAP, bullet::END;
    owner: u8,
    order_type: u16,
    order_state: i32,
    order_unit_type: u16,
    main_order_timer: i32,
    ground_weapon_cooldown: i32,
    air_weapon_cooldown: i32,
    spell_cooldown: i32,
    order_target_pos: [i32; 2],
    order_target_unit: u16,
    shield_points: i32,
    unit_type: u16,
    /// player_units list link
    player_units_link: [u16; 2],
    subunit: u16,
    /// order queue list {front, back} of `order` nodes
    order_queue: [u16; 2],
    auto_target_unit: u16,
    connected_unit: u16,
    order_queue_count: i32,
    order_process_timer: i32,
    unknown_0x086: i32,
    attack_notify_timer: i32,
    previous_unit_type: u16,
    last_event_timer: i32,
    last_event_color: i32,
    rank_increase: i32,
    kill_count: i32,
    last_attacking_player: i32,
    secondary_order_timer: i32,
    user_action_flags: i32,
    cloak_counter: i32,
    movement_state: i32,
    build_queue: [u16; 5],
    build_queue_limbo: [u16; 5],
    energy: i32,
    unit_id_generation: u32,
    secondary_order_type: u16,
    damage_overlay_state: i32,
    hp_construction_rate: i32,
    shield_construction_rate: i32,
    remaining_build_time: i32,
    previous_hp: i32,
    loaded_units: [u16; 8],
    /// C++ anonymous union of vulture/fighter/carrier/reaver/beacon/ghost. Use the `unit_union` aliases.
    union_a: [u32; 6],
    // worker
    worker_powerup: u16,
    worker_target_resource_position: [i32; 2],
    worker_target_resource_unit: u16,
    worker_repair_timer: i32,
    worker_is_gathering: bool,
    worker_resources_carried: i32,
    worker_gather_target: u16,
    worker_gather_link: [u16; 2],
    // building
    building_addon: u16,
    building_addon_build_type: u16,
    building_upgrade_research_time: i32,
    building_researching_type: u16,
    building_upgrading_type: u16,
    building_larva_timer: i32,
    building_is_landing: bool,
    building_creep_timer: i32,
    building_upgrading_level: i32,
    building_rally_pos: [i32; 2],
    building_rally_unit: u16,
    /// C++ building union (resource/nydus/pylon/silo/powerup/hatchery). Use the `building_union` aliases.
    building_union: [u32; 4],
    status_flags: u32,
    carrying_flags: i32,
    wireframe_randomizer: i32,
    secondary_order_state: i32,
    move_target_timer: i32,
    detected_flags: u32,
    current_build_unit: u16,
    cloaked_unit_link: [u16; 2],
    path: u16,
    pathing_collision_counter: i32,
    pathing_flags: i32,
    unused_0x106: i32,
    is_being_healed: bool,
    terrain_no_collision_bounds: [i32; 4],
    remove_timer: i32,
    defensive_matrix_hp: i32,
    defensive_matrix_timer: i32,
    stim_timer: i32,
    ensnare_timer: i32,
    lockdown_timer: i32,
    irradiate_timer: i32,
    stasis_timer: i32,
    plague_timer: i32,
    storm_timer: i32,
    irradiated_by: u16,
    irradiate_owner: i32,
    parasite_flags: i32,
    cycle_counter: i32,
    blinded_by: i32,
    maelstrom_timer: i32,
    acid_spore_count: i32,
    acid_spore_time: [i32; 9],
    next_hit_near_target_position_index: i32,
    air_strength: i32,
    ground_strength: i32,
    repulse_flags: i32,
    repulse_direction: u8,
    repulse_index: u32,
    unit_finder_bounding_box: [i32; 4],
    unit_finder_visited: [bool; 4],
    unit_finder_index_from: u16,
    unit_finder_index_to: u16,
);

/// Aliases of `unit::union_a` (word offsets from bwgame.h unit_t union, game_types.h:~700).
#[allow(non_upper_case_globals, dead_code)]
pub mod unit_union {
    use super::*;
    pub const vulture_spider_mine_count: Fld<u32> = unit::union_a.alias(0, 0);
    pub const fighter_parent: Fld<u16> = unit::union_a.alias(0, 0);
    pub const fighter_link: Fld<u16> = unit::union_a.alias(1, 2);
    pub const fighter_is_outside: Fld<bool> = unit::union_a.alias(2, 0);
    pub const carrier_inside_units: Fld<u16> = unit::union_a.alias(0, 2);
    pub const carrier_outside_units: Fld<u16> = unit::union_a.alias(1, 2);
    pub const carrier_inside_count: Fld<u32> = unit::union_a.alias(2, 0);
    pub const carrier_outside_count: Fld<u32> = unit::union_a.alias(3, 0);
    pub const beacon_unknown_00: Fld<i32> = unit::union_a.alias(0, 0);
    pub const beacon_unknown_04: Fld<i32> = unit::union_a.alias(1, 0);
    pub const beacon_flag_spawn_frame: Fld<i32> = unit::union_a.alias(2, 0);
    pub const ghost_nuke_dot: Fld<u16> = unit::union_a.alias(0, 0);
}
/// Aliases of `unit::building_union`.
#[allow(non_upper_case_globals, dead_code)]
pub mod building_union {
    use super::*;
    pub const resource_resource_count: Fld<i32> = unit::building_union.alias(0, 0);
    pub const resource_resource_iscript: Fld<i32> = unit::building_union.alias(1, 0);
    pub const resource_is_being_gathered: Fld<bool> = unit::building_union.alias(2, 0);
    /// list {front, back} of workers (link = `unit::worker_gather_link`)
    pub const resource_gather_queue: Fld<u16> = unit::building_union.alias(3, 2);
    pub const nydus_exit: Fld<u16> = unit::building_union.alias(0, 0);
    pub const pylon_psi_field_sprite: Fld<u16> = unit::building_union.alias(0, 0);
    /// psionic_matrix_units link
    pub const pylon_psionic_matrix_link: Fld<u16> = unit::building_union.alias(1, 2);
    pub const silo_nuke: Fld<u16> = unit::building_union.alias(0, 0);
    pub const silo_ready: Fld<bool> = unit::building_union.alias(1, 0);
    pub const powerup_origin: Fld<i32> = unit::building_union.alias(0, 2);
    pub const hatchery_larva_spawn_side_values: Fld<i32> = unit::building_union.alias(0, 4);
}

// ---------------------------------------------------------------- sprites, images, orders, paths
table!(sprite, SPRITE_CAP, unit::END;
    link: [u16; 2],
    sprite_type: u16,
    owner: u8,
    selection_index: u8,
    visibility_flags: u32,
    elevation_level: i32,
    flags: u32,
    selection_timer: i32,
    width: u32,
    height: u32,
    position: [i32; 2],
    main_image: u16,
    /// image list {front, back} (link = `image::link`)
    images: [u16; 2],
);

table!(image, IMAGE_CAP, sprite::END;
    link: [u16; 2],
    image_type: u16,
    modifier: i32,
    frame_index_offset: u32,
    flags: u32,
    offset: [i32; 2],
    /// iscript id of the running script (`iscript_state_t::current_script`)
    script_id: u16,
    /// index into `Tables::iscript.program` (0 = null pc)
    program_counter: u32,
    return_address: u32,
    animation: i32,
    wait: i32,
    frame_index_base: u32,
    frame_index: u32,
    modifier_data1: i32,
    modifier_data2: i32,
    sprite: u16,
    frozen_y_value: i32,
);

table!(order, ORDER_CAP, image::END;
    link: [u16; 2],
    order_type: u16,
    target_pos: [i32; 2],
    target_unit: u16,
    target_unit_type: u16,
);

table!(path, PATH_CAP, order::END;
    link: [u16; 2],
    delay: i32,
    creation_frame: i32,
    state_flags: i32,
    long_path_size: u8,
    /// region ids; C++ circular_vector, here front-aligned (push_front shifts, <= 50 entries)
    long_path: [u16; LONG_PATH_MAX],
    full_long_path_size: u32,
    short_path_size: u8,
    /// `pack_xy(x, y)` per waypoint
    short_path: [u32; SHORT_PATH_MAX],
    current_long_path_index: u32,
    current_short_path_index: u32,
    source: [i32; 2],
    destination: [i32; 2],
    next: [i32; 2],
    last_collision_unit: u16,
    last_collision_speed: i32,
    slide_free_direction: u8,
);

// ---------------------------------------------------------------- per-player state
table!(player, N_PLAYERS, path::END;
    controller: i32,
    race: i32,
    force: i32,
    color: i32,
    initially_active: bool,
    victory_state: i32,
    /// parity fix: Melee.trg state (bwgame.h:21706 TRIG / running_triggers): bit0 = defeat trigger still armed
    /// (Command: at most 0 buildings), bit1 = victory trigger still armed (Opponents: at most 0). Only the two
    /// stock melee triggers are modelled (docs/parity_log.md).
    melee_triggers: u8,
    alliances: [u8; 12],
    upgrade_levels: [u8; N_UPGRADES],
    upgrade_upgrading: [bool; N_UPGRADES],
    tech_researched: [bool; N_TECHS],
    tech_researching: [bool; N_TECHS],
    unit_counts: [u16; N_UNIT_TYPES],
    completed_unit_counts: [u16; N_UNIT_TYPES],
    factory_counts: i32,
    building_counts: i32,
    non_building_counts: i32,
    completed_factory_counts: i32,
    completed_building_counts: i32,
    completed_non_building_counts: i32,
    total_buildings_ever_completed: i32,
    total_non_buildings_ever_completed: i32,
    unit_score: i32,
    building_score: i32,
    /// fp1 raw (half-supply units), per race
    supply_used: [i32; 3],
    supply_available: [i32; 3],
    shared_vision: u32,
    current_minerals: i32,
    current_gas: i32,
    total_minerals_gathered: i32,
    total_gas_gathered: i32,
    /// `st.player_units[p]` list {front, back} (link = `unit::player_units_link`)
    units: [u16; 2],
    // action_state (actions.h:8): selection <= 12 units, 10 control groups of <= 12 unit ids
    action_player_id: i32,
    selection_len: u8,
    selection: [u16; 12],
    control_group_len: [u8; 10],
    control_groups: [u16; 120],
);

// ---------------------------------------------------------------- singletons
table!(game, 1, player::END;
    /// first `ErrorFlag` raised (0 = none) and its argument
    error: u32,
    error_arg: u32,
    update_tiles_countdown: i32,
    order_timer_counter: i32,
    secondary_order_timer_counter: i32,
    /// parity fix: bwgame.h `st.trigger_timer` (reset() = 1; process_triggers runs every 31st frame)
    trigger_timer: i32,
    current_frame: i32,
    lcg_rand_state: u32,
    total_random_counts: i32,
    random_counts: [u32; RANDOM_COUNTS_LEN],
    last_error: i32,
    active_orders_size: u32,
    active_bullets_size: u32,
    active_thingies_size: u32,
    /// slots of `path` / free-standing `thingy` handed out so far (C++ `a_list` grows on demand)
    paths_allocated: u32,
    thingies_allocated: u32,
    prev_bullet_heading_offset_clockwise: bool,
    update_psionic_matrix: bool,
    disruption_webbed_units: i32,
    cheats_enabled: bool,
    cheat_operation_cwal: bool,
    recent_lurker_hit_current_index: u32,
    recent_lurker_hit_len: [u8; LURKER_RING],
    /// (first, second) pairs, ring[LURKER_RING][LURKER_HITS][2]
    recent_lurker_hits: [u32; 1024],
    consider_collision_with_unit_bug: u16,
    prev_bullet_source_unit: u16,
    map_tile_width: u32,
    map_tile_height: u32,
    map_width: u32,
    map_height: u32,
    repulse_field_width: u32,
    repulse_field_height: u32,
    // list heads {front, back}
    visible_units: [u16; 2],
    hidden_units: [u16; 2],
    map_revealer_units: [u16; 2],
    dead_units: [u16; 2],
    cloaked_units: [u16; 2],
    psionic_matrix_units: [u16; 2],
    active_bullets: [u16; 2],
    active_thingies: [u16; 2],
    free_thingies: [u16; 2],
    free_paths: [u16; 2],
    /// object_container free lists (OpenBW insert-at-position-1 rule applies on push)
    free_units: [u16; 2],
    free_bullets: [u16; 2],
    free_sprites: [u16; 2],
    free_images: [u16; 2],
    free_orders: [u16; 2],
    // creep_life_t
    creep_recede_timer: i32,
    creep_check_dead_unit_timer: i32,
    creep_free_list: [u16; 2],
    creep_free_list_size: u32,
    // unit finder
    finder_x_len: u32,
    finder_y_len: u32,
);

table!(finder, 1, game::END;
    x_unit: [u16; FINDER_CAP],
    x_value: [i32; FINDER_CAP],
    y_unit: [u16; FINDER_CAP],
    y_value: [i32; FINDER_CAP],
);

// creep_life_t::entry (hash_link, list_link, tile_pos, n_neighboring_creep_tiles)
table!(creep, CREEP_ENTRIES, finder::END;
    hash_link: [u16; 2],
    list_link: [u16; 2],
    tile_pos: [u16; 2],
    n_neighboring_creep_tiles: u8,
);
// creep_life_t::lists[9] {front, back} (link = `creep::list_link`) and their sizes
table!(creep_list, 9, creep::END; list: [u16; 2], size: u32,);
// creep_life_t hash buckets: list {front, back} of `creep` entries (link = `creep::hash_link`)
table!(creep_bucket, CREEP_BUCKETS, creep_list::END; list: [u16; 2],);

// `st.sprites_on_tile_line[row]` list {front, back} (link = `sprite::link`)
table!(tile_line, MAP_TILE_DIM_MAX, creep_bucket::END; sprites: [u16; 2],);

// Region scratch: C++ `region::pathfinder_flag` / `pathfinder_node` moved out of the shared map.
table!(region_scratch, 1, tile_line::END;
    pathfinder_flag: [u8; REGION_CAP],
    pathfinder_node: [u16; REGION_CAP],
);

// Per-tile mutable planes (tile_t.visible/explored/flags, tiles_mega_tile_index) and the repulse field.
table!(map, 1, region_scratch::END;
    tile_visible: [u8; MAP_TILES_MAX],
    tile_explored: [u8; MAP_TILES_MAX],
    tile_flags: [u16; MAP_TILES_MAX],
    tile_mega: [u16; MAP_TILES_MAX],
    repulse_field: [u8; REPULSE_MAX],
);

/// Player command buffer (actions.rs `push_command` / `apply_commands`): up to `CMD_CAP` commands per policy step,
/// applied in slot order before the step's first frame. `kind == 0` marks an empty slot (the producer fills slots
/// 0.. in order; `apply_commands` stops at the first empty one and clears what it applied). Group F.
pub const CMD_CAP: u32 = 32;
table!(command, CMD_CAP, map::END;
    kind: u32,
    owner: i32,
    a: [i32; 4],
    units: [u16; 12],
);

/// Words of mutable state per game. Bytes per game = `GAME_WORDS * 4`.
pub const GAME_WORDS: u32 = command::END;
pub const GAME_BYTES: u32 = GAME_WORDS * 4;
