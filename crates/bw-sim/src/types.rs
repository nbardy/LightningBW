//! Handle and value types shared by every signature. All handles are slot indices into a
//! fixed-size table (never pointers); `NIL` is the null handle (C++ `nullptr`).

/// Null handle for every u16 slot reference.
pub const NIL: u16 = 0xFFFF;

/// Slot in `layout::unit` (and `thingy`/`flingy`: a unit slot is also its flingy/thingy slot).
pub type UnitId = u16;
/// Slot in `layout::thingy` / `layout::flingy`. Units are `0..UNIT_CAP`, bullets `UNIT_CAP..UNIT_CAP+BULLET_CAP`
/// (use `bullet_slot`), free-standing thingies after that. C++ `thingy_t*` / `flingy_t*`.
pub type FlingyId = u16;
pub type ThingyId = u16;
/// Flingy slot of a bullet (`layout::bullet` is indexed by `id - UNIT_CAP`).
pub type BulletId = u16;
pub type SpriteId = u16;
pub type ImageId = u16;
/// Node of a unit's order queue (`layout::order`).
pub type OrderId = u16;
pub type PathId = u16;
/// Index into `MapView::regions` (C++ `const regions_t::region*`).
pub type RegionId = u16;

/// Ids into the dat tables. C++ holds `const X_type_t*`; null pointer = the enum's `None` value
/// (`enums::unit_types::None`, ...). Ids index `Tables::units` etc. directly.
pub type UnitTypeId = u16;
pub type WeaponTypeId = u16;
pub type UpgradeTypeId = u16;
pub type TechTypeId = u16;
pub type FlingyTypeId = u16;
pub type SpriteTypeId = u16;
pub type ImageTypeId = u16;
pub type OrderTypeId = u16;

/// fp8: signed 24.8 fixed point, raw value (`fixed_point<24,8,true>::raw_value`).
pub type Fp8 = i32;
/// direction_t: 8-bit wrapping angle, 0 = up, 64 = right (raw, 0..=255).
pub type Dir = u8;
/// unit_id (generation << 11 | index+1) as sent in actions; see `ids::unit_id`.
pub type UnitIdRaw = u16;

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Xy {
    pub x: i32,
    pub y: i32,
}
/// `xy_fp8` uses the same struct with fp8 raw values.
pub type XyFp8 = Xy;
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Rect {
    pub from: Xy,
    pub to: Xy,
}
pub const fn xy(x: i32, y: i32) -> Xy {
    Xy { x, y }
}
pub const fn rect(l: i32, t: i32, r: i32, b: i32) -> Rect {
    Rect { from: Xy { x: l, y: t }, to: Xy { x: r, y: b } }
}

/// What `execute_main_order`-style code reports instead of C++ `error()` (which throws).
/// First error wins; stored in `layout::game::error`. The batcher truncates the game.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum ErrorFlag {
    None = 0,
    /// A fixed table is full. Payload in `error_arg` is the `layout::CapKind`.
    CapExceeded = 1,
    /// iscript opcode not implemented for this scenario (arg = opcode).
    Opcode = 2,
    /// Order id not implemented for this scenario (arg = order).
    Order = 3,
    /// C++ `error(...)` call: an invariant OpenBW itself rejects (arg = bwgame.h line).
    Invariant = 4,
    /// Call nesting exceeded `mem::REC_LEVELS` (GPU builds unroll OpenBW's recursion; arg = which call, `mem::Rec`).
    Depth = 5,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum CapKind {
    Unit = 0,
    Sprite = 1,
    Image = 2,
    Bullet = 3,
    Order = 4,
    Path = 5,
    Thingy = 6,
    FinderEntry = 7,
    Region = 8,
    Map = 9,
    CreepEntry = 10,
}

// ---------------------------------------------------------------- value structs from bwgame.h / actions.h
/// C++ `target_t`: a position and an optional unit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Target {
    pub pos: Xy,
    pub unit: UnitId,
}
/// C++ `order_target_t` (game_types.h): `unit_type` is the dat id or `unit_types::None`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct OrderTarget {
    pub pos: Xy,
    pub unit: UnitId,
    pub unit_type: UnitTypeId,
}
/// C++ `iscript_state_t` (game_types.h): the interpreter state of one image, by value.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct IscriptState {
    pub script_id: u16,
    pub program_counter: u32,
    pub return_address: u32,
    pub animation: i32,
    pub wait: i32,
}
/// bwgame.h:8749 `execute_movement_struct`: per-unit movement scratch for one `execute_movement`.
#[derive(Clone, Copy, Default, Debug)]
pub struct ExecuteMovement {
    pub refresh_vision: bool,
    pub starting_movement: bool,
    pub stopping_movement: bool,
    pub speed: Fp8,
    pub position: Xy,
    pub exact_position: Xy,
    pub pre_movement_flags: i32,
    pub post_movement_flags: i32,
}
/// actions.h:99 `group_move_t`.
#[derive(Clone, Copy, Default, Debug)]
pub struct GroupMove {
    pub original_target_pos: Xy,
    pub target_pos: Xy,
    pub move_offset: Xy,
    pub has_move_offset: bool,
    pub target_is_in_unit_bounds: bool,
}
/// bwgame.h:9162 `pathfinder`: request and result of one path query (the yield-on-path payload).
/// Region lists are fixed (50), as in `layout::path`.
pub const PF_SHORT_MAX: usize = 250;
#[derive(Clone, Copy, Debug)]
pub struct Pathfinder {
    pub u: UnitId,
    pub target_unit: UnitId,
    pub source: Xy,
    pub source_region: RegionId,
    pub destination_region: RegionId,
    pub unit_bb: Rect,
    pub target_unit_bb: Rect,
    pub destination: Xy,
    pub long_path: [RegionId; 50],
    pub long_path_size: u32,
    pub full_long_path_size: u32,
    /// Group B: 250 (not 50): `pathfinder_find_short_path` can emit up to `all_nodes` (250) waypoints; `path_progress`
    /// trims to <= 48 before storing into `layout::path` (bwgame.h:10837).
    pub short_path: [Xy; PF_SHORT_MAX],
    pub short_path_size: u32,
    pub current_long_path_index: u32,
    pub current_short_path_index: u32,
    pub short_highest_open_size: u32,
    pub short_all_nodes_size: u32,
    pub long_highest_open_size: u32,
    pub long_all_nodes_size: u32,
    pub destination_reached: bool,
    pub is_stuck: bool,
    pub consider_collision_with_unit: UnitId,
    pub consider_collision_with_moving_units: bool,
}
impl Pathfinder {
    pub const fn new() -> Self {
        Pathfinder {
            u: NIL,
            target_unit: NIL,
            source: Xy { x: 0, y: 0 },
            source_region: NIL,
            destination_region: NIL,
            unit_bb: Rect { from: Xy { x: 0, y: 0 }, to: Xy { x: 0, y: 0 } },
            target_unit_bb: Rect { from: Xy { x: 0, y: 0 }, to: Xy { x: 0, y: 0 } },
            destination: Xy { x: 0, y: 0 },
            long_path: [NIL; 50],
            long_path_size: 0,
            full_long_path_size: 0,
            short_path: [Xy { x: 0, y: 0 }; PF_SHORT_MAX],
            short_path_size: 0,
            current_long_path_index: 0,
            current_short_path_index: 0,
            short_highest_open_size: 0,
            short_all_nodes_size: 0,
            long_highest_open_size: 0,
            long_all_nodes_size: 0,
            destination_reached: false,
            is_stuck: false,
            consider_collision_with_unit: NIL,
            consider_collision_with_moving_units: false,
        }
    }
}
/// bwgame.h:15580 `unit_finder_search`: an in-progress region query over the sorted edge arrays.
/// `search_index` is the `unit_finder_visited` slot (0..4, nesting depth); `Scratch::unit_finder_search_index`
/// counts the open searches.
#[derive(Clone, Copy, Debug)]
pub struct FinderSearch {
    pub area: Rect,
    pub search_index: u32,
    /// cursor into the x edge array
    pub i: u32,
    pub end: u32,
}
/// Result of `get_default_priority_targets`: the first non-empty priority bucket only (the only one every caller
/// reads), up to 16 candidates (C++ `static_vector<unit_t*, 0x10>`) in scan order.
/// Group A shared change: was `[UnitId; 8]`.
#[derive(Clone, Copy, Debug)]
pub struct PriorityTargets {
    pub n: u32,
    pub ids: [UnitId; 16],
}
/// A C++ type with no state-model equivalent; the porting agent replaces it (see the comment at the use).
#[derive(Clone, Copy, Debug)]
pub struct Unmapped;

/// Up to 12 unit ids (selection / control-group limit); `ids` are slots, or raw unit ids for control groups.
#[derive(Clone, Copy, Debug, Default)]
pub struct UnitList {
    pub n: u8,
    pub ids: [UnitId; 12],
}
impl UnitList {
    pub fn as_slice(&self) -> &[UnitId] {
        &self.ids[..(self.n as usize).min(12)]
    }
}

