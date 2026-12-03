//! Player commands (actions.h) and the validation predicates they use (unit_can_build etc.).
//!
//! Wave-2 group F. Every `pub fn` mirrors one OpenBW function of the same name (doc comment = source lines).
//!
//! # Action interface (the RL / replay input)
//! A player command is a `Command` (one variant per `action_*`). The per-game input is the fixed command buffer
//! `layout::command` (`CMD_CAP` = 32 slots, POD words: kind, owner, 4 ints, 12 unit slots). The env writes it with
//! `push_command` and the frame driver calls `apply_commands(g)` immediately BEFORE `frame::next_frame` of the first
//! frame of a policy step, which is where OpenBW's `execute_actions` runs (it executes the frame's actions, then
//! `next_frame`). Commands run in slot order, so a command can rely on the selection a previous `Select` made, exactly
//! as in a replay. Per-player selection (<= 12 unit slots) and control groups (10 x <= 12 unit ids) live in
//! `layout::player` (`selection`, `control_groups`).

#![allow(unused_variables, unused_mut, unused_imports, unreachable_code, unused_parens, clippy::too_many_arguments, clippy::needless_return)]
use crate::collision_repulse::*;
use crate::common::*;
use crate::enums;
use crate::flingy_movement::*;
use crate::game::*;
use crate::game_init::*;
use crate::layout::*;
use crate::mem::*;
use crate::orders_build_production::*;
use crate::orders_combat::*;
use crate::pathfinding::*;
use crate::spells_tech::*;
use crate::types::*;
use crate::unit_finder::*;
use crate::vision_fog_creep::*;
use crate::weapons_bullets_damage::*;
use crate::iscript::*;
use crate::rng::*;

// ------------------------------------------------------------------ small local helpers

/// `order_target_t{}`: position 0, no unit, no unit type.
const OT_NONE: OrderTarget = OrderTarget { pos: Xy { x: 0, y: 0 }, unit: NIL, unit_type: enums::unit_types::None };
/// `order_target_t(unit_t*)`
#[inline(always)]
fn ot_unit(u: UnitId) -> OrderTarget {
    OrderTarget { pos: Xy { x: 0, y: 0 }, unit: u, unit_type: enums::unit_types::None }
}
/// `order_target_t(xy)` plus `unit_type` (None = nullptr)
#[inline(always)]
fn ot_pos(pos: Xy, unit_type: UnitTypeId) -> OrderTarget {
    OrderTarget { pos, unit: NIL, unit_type }
}
#[inline(always)]
fn uowner<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> i32 {
    g.get(unit::owner, u) as i32
}
#[inline(always)]
fn utype<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitTypeId {
    g.get(unit::unit_type, u)
}
/// `u->sprite->position`
#[inline(always)]
fn upos<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Xy {
    let sp = g.get(thingy::sprite, u);
    g.get_xy(sprite::position, sp)
}
#[inline(always)]
fn order_row<'a, M: Mem>(g: &'a GameState<'_, M>, id: OrderTypeId) -> crate::tables::OrderRow {
    debug_assert!((id as usize) < g.t.orders.len());
    unsafe { g.t.orders.get_unchecked(id as usize) }
}
#[inline(always)]
fn tech_row<'a, M: Mem>(g: &'a GameState<'_, M>, id: TechTypeId) -> crate::tables::TechRow {
    debug_assert!((id as usize) < g.t.techs.len());
    unsafe { g.t.techs.get_unchecked(id as usize) }
}
/// `g.t.map.unit_type_allowed[owner][ut]` (`game_st.unit_type_allowed`), false when out of range.
fn type_allowed<M: Mem>(g: &GameState<'_, M>, owner: i32, ut: UnitTypeId) -> bool {
    if owner < 0 || owner >= 12 || ut as usize >= 228 {
        return false;
    }
    g.t.map.unit_type_allowed.get(owner as usize * 228 + ut as usize).unwrap_or(false)
}
/// util.h:807 `isqrt<unsigned>`
fn isqrt_u32(mut n: u32) -> u32 {
    let mut r: u32 = 0;
    let mut p: u32 = 1u32 << 30;
    while p > n {
        p /= 4;
    }
    while p != 0 {
        if n >= r.wrapping_add(p) {
            n = n.wrapping_sub(r.wrapping_add(p));
            r = r.wrapping_add(2u32.wrapping_mul(p));
        }
        r /= 2;
        p /= 4;
    }
    r
}

// ------------------------------------------------------------------ selection state (`action_st.selection`)
#[inline(always)]
fn sel_len<M: Mem>(g: &GameState<'_, M>, owner: i32) -> u32 {
    core::cmp::min(g.get(player::selection_len, owner as u32) as u32, 12)
}
#[inline(always)]
fn sel_at<M: Mem>(g: &GameState<'_, M>, owner: i32, i: u32) -> UnitId {
    g.get_at(player::selection, owner as u32, i)
}
fn sel_contains<M: Mem>(g: &GameState<'_, M>, owner: i32, u: UnitId) -> bool {
    let n = sel_len(g, owner);
    let mut i = 0;
    while i < n {
        if sel_at(g, owner, i) == u {
            return true;
        }
        i += 1;
    }
    false
}
fn sel_push<M: Mem>(g: &mut GameState<'_, M>, owner: i32, u: UnitId) {
    let n = sel_len(g, owner);
    g.set_at(player::selection, owner as u32, n, u);
    g.set(player::selection_len, owner as u32, (n + 1) as u8);
}
/// `selection.erase(selection.begin() + i)`
fn sel_erase<M: Mem>(g: &mut GameState<'_, M>, owner: i32, i: u32) {
    let n = sel_len(g, owner);
    let mut j = i;
    while j + 1 < n {
        let v = sel_at(g, owner, j + 1);
        g.set_at(player::selection, owner as u32, j, v);
        j += 1;
    }
    g.set(player::selection_len, owner as u32, (n - 1) as u8);
}
// control group `group_n` of `owner`: elements at `group_n * 12 + i`, length in `control_group_len[group_n]`
#[inline(always)]
fn cg_len<M: Mem>(g: &GameState<'_, M>, owner: i32, n: u32) -> u32 {
    core::cmp::min(g.get_at(player::control_group_len, owner as u32, n) as u32, 12)
}
#[inline(always)]
fn cg_at<M: Mem>(g: &GameState<'_, M>, owner: i32, n: u32, i: u32) -> UnitIdRaw {
    g.get_at(player::control_groups, owner as u32, n * 12 + i)
}
#[inline(always)]
fn cg_set<M: Mem>(g: &mut GameState<'_, M>, owner: i32, n: u32, i: u32, v: UnitIdRaw) {
    g.set_at(player::control_groups, owner as u32, n * 12 + i, v)
}
#[inline(always)]
fn cg_set_len<M: Mem>(g: &mut GameState<'_, M>, owner: i32, n: u32, len: u32) {
    g.set_at(player::control_group_len, owner as u32, n, len as u8)
}

/// actions.h:42-60 `unit_can_be_multi_selected`
pub fn unit_can_be_multi_selected<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    let tid = utype(g, u);
    if ut_building(g, tid) {
        return false;
    }
    if ut_flag(g, tid, 0x800) {
        return false;
    }
    if unit_is_disabled(g, u) {
        return false;
    }
    if tid >= enums::unit_types::Special_Floor_Missile_Trap && tid <= enums::unit_types::Special_Right_Wall_Flame_Trap {
        return false;
    }
    if tid == enums::unit_types::Terran_Vulture_Spider_Mine {
        return false;
    }
    if tid == enums::unit_types::Zerg_Egg {
        return false;
    }
    if tid == enums::unit_types::Critter_Rhynadon
        || tid == enums::unit_types::Critter_Bengalaas
        || tid == enums::unit_types::Critter_Scantid
        || tid == enums::unit_types::Critter_Kakaru
        || tid == enums::unit_types::Critter_Ragnasaur
        || tid == enums::unit_types::Critter_Ursadon
    {
        return false;
    }
    if tid == enums::unit_types::Spell_Dark_Swarm || tid == enums::unit_types::Spell_Disruption_Web {
        return false;
    }
    true
}

/// actions.h:91-98 `on_unit_deselect` (virtual hook called from bwgame.h:3381, 16207, 17069 when a unit is destroyed,
/// hidden or loaded): erases `u` from every player's selection. Group E must call this wherever C++ calls
/// `on_unit_deselect(u)`.
pub fn on_unit_deselect<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let mut p = 0i32;
    while p < N_PLAYERS as i32 {
        let n = sel_len(g, p);
        let mut i = 0;
        while i < n {
            if sel_at(g, p, i) == u {
                sel_erase(g, p, i);
                break;
            }
            i += 1;
        }
        p += 1;
    }
}

/// actions.h:62-66 (5 lines). C++: `auto selected_units(int owner) const`
/// Snapshot of the filtered range (`u && !unit_dead(u)`), in selection order.
pub fn selected_units<M: Mem>(g: &GameState<'_, M>, owner: i32) -> UnitList {
    let mut r = UnitList::default();
    let n = sel_len(g, owner);
    let mut i = 0;
    while i < n {
        let u = sel_at(g, owner, i);
        if u != NIL && !unit_dead(g, u) {
            r.ids[r.n as usize] = u;
            r.n += 1;
        }
        i += 1;
    }
    r
}

/// actions.h:68-74 (7 lines). C++: `auto control_group(int owner, size_t group_n) const`
/// Slots of the group's units that still resolve through `get_unit` (raw ids that do not are skipped).
pub fn control_group<M: Mem>(g: &GameState<'_, M>, owner: i32, group_n: u32) -> UnitList {
    let mut r = UnitList::default();
    if group_n >= 10 {
        return r;
    }
    let n = cg_len(g, owner, group_n);
    let mut i = 0;
    while i < n {
        let u = get_unit_2(g, cg_at(g, owner, group_n, i) as u32);
        if u != NIL {
            r.ids[r.n as usize] = u;
            r.n += 1;
        }
        i += 1;
    }
    r
}

/// actions.h:76-81 (6 lines). C++: `unit_t* get_first_selected_unit(int owner) const`
pub fn get_first_selected_unit<M: Mem>(g: &GameState<'_, M>, owner: i32) -> UnitId {
    let s = selected_units(g, owner);
    if s.n == 0 { NIL } else { s.ids[0] }
}

/// actions.h:83-89 (7 lines). C++: `unit_t* get_single_selected_unit(int owner) const`
pub fn get_single_selected_unit<M: Mem>(g: &GameState<'_, M>, owner: i32) -> UnitId {
    let s = selected_units(g, owner);
    if s.n != 1 { NIL } else { s.ids[0] }
}

/// `get_region_at(..)->group_index`
fn region_group<M: Mem>(g: &GameState<'_, M>, r: RegionId) -> u32 {
    match g.t.map.regions.get(r as usize) {
        Some(row) => row.group_index,
        None => 0,
    }
}
/// actions.h:128-141, the `find_target` lambda of `calc_group_move`; returns the new `target_pos`.
fn group_find_target<M: Mem>(g: &mut GameState<'_, M>, bb: Rect, source_pos: Xy, target_pos: Xy) -> Xy {
    let source_region = get_region_at_prefer_walkable(g, source_pos);
    let mut target_region = get_region_at_prefer_walkable(g, target_pos);
    if !is_walkable(g, target_pos) || region_group(g, source_region) != region_group(g, target_region) {
        let mut pf = Pathfinder::new();
        if pathfinder_find_long_path_2(g, &mut pf, source_pos, target_pos) && pf.long_path_size != 0 {
            target_region = pf.long_path[(pf.long_path_size - 1) as usize];
        }
    }
    let tp = pathfinder_adjust_destination(g, target_region, target_pos);
    pathfinder_adjust_target_pos(g, bb, tp).1
}

/// actions.h:107-181 (75 lines). C++: `void calc_group_move(group_move_t& g, int owner, xy target_pos, bool can_be_obstructed)`
pub fn calc_group_move<M: Mem>(g: &mut GameState<'_, M>, g_: &mut GroupMove, owner: i32, target_pos: Xy, can_be_obstructed: bool) {
    let mut target_pos = target_pos;
    g_.original_target_pos = target_pos;
    g_.has_move_offset = false;
    g_.target_is_in_unit_bounds = false;

    let mut area = rect(i32::MAX, i32::MAX, 0, 0);
    let mut any_collision_enabled_units = false;
    let mut n_units: u32 = 0;
    let mut sum_pos = xy(0, 0);
    let mut units_area: u32 = 0;
    let sel = selected_units(g, owner);
    let mut k = 0;
    while k < sel.n as usize {
        let u = sel.ids[k];
        k += 1;
        n_units += 1;
        if g.get(unit::pathing_flags, u) & 1 != 0 {
            any_collision_enabled_units = true;
        }
        let pos = upos(g, u);
        if pos.x < area.from.x {
            area.from.x = pos.x;
        }
        if pos.y < area.from.y {
            area.from.y = pos.y;
        }
        if pos.x > area.to.x {
            area.to.x = pos.x;
        }
        if pos.y > area.to.y {
            area.to.y = pos.y;
        }
        sum_pos.x = sum_pos.x.wrapping_add(pos.x);
        sum_pos.y = sum_pos.y.wrapping_add(pos.y);
        let row = unit_row(g, utype(g, u));
        let w = row.dim_left.wrapping_add(row.dim_right).wrapping_add(1);
        let h = row.dim_up.wrapping_add(row.dim_down).wrapping_add(1);
        units_area = units_area.wrapping_add((w as u32).wrapping_mul(h as u32));
    }
    if n_units == 0 {
        return;
    }

    if any_collision_enabled_units && can_be_obstructed {
        if n_units == 1 {
            let u = sel.ids[0];
            let ut = utype(g, u);
            if !unit_type_can_fit_at(g, ut, target_pos) {
                let bb = unit_type_inner_bounding_box(g, ut);
                target_pos = group_find_target(g, bb, upos(g, u), target_pos);
            }
        } else {
            let units_area_square_width = isqrt_u32(units_area.wrapping_mul(2)) as i32;
            if !rectangle_can_fit_at(g, target_pos, units_area_square_width, units_area_square_width) {
                let from_x = -units_area_square_width / 2;
                let from_y = -units_area_square_width / 2;
                let bb = rect(from_x, from_y, from_x + units_area_square_width, from_y + units_area_square_width);
                let source = xy(sum_pos.x / n_units as i32, sum_pos.y / n_units as i32);
                target_pos = group_find_target(g, bb, source, target_pos);
            }
        }
        target_pos = restrict_pos_to_map_bounds(g, target_pos);
    }
    if n_units >= 2 {
        if is_in_inner_bounds_2(g, g_.original_target_pos, area) {
            g_.target_is_in_unit_bounds = true;
            g_.move_offset = xy(0, 0);
        } else if any_collision_enabled_units {
            if area.to.x - area.from.x <= 192 && area.to.y - area.from.y <= 192 {
                g_.move_offset = xy(
                    g_.original_target_pos.x.wrapping_sub(sum_pos.x / n_units as i32),
                    g_.original_target_pos.y.wrapping_sub(sum_pos.y / n_units as i32),
                );
                g_.has_move_offset = true;
            }
        } else if area.to.x - area.from.x <= 256 && area.to.y - area.from.y <= 256 {
            g_.move_offset = xy(
                g_.original_target_pos.x.wrapping_sub(sum_pos.x / n_units as i32),
                g_.original_target_pos.y.wrapping_sub(sum_pos.y / n_units as i32),
            );
            g_.has_move_offset = true;
        }
    }

    g_.target_pos = target_pos;
}

/// `std::any_of(region->walkable_neighbors, == n)`
fn is_walkable_neighbor<M: Mem>(g: &GameState<'_, M>, region: RegionId, n: RegionId) -> bool {
    if let Some(r) = g.t.map.regions.get(region as usize) {
        let mut i = r.walkable_first;
        let end = r.walkable_first.wrapping_add(r.walkable_n);
        while i < end {
            if g.t.map.neighbors.get(i as usize) == Some(n) {
                return true;
            }
            i += 1;
        }
    }
    false
}

/// actions.h:183-229 (47 lines). C++: `xy get_group_move_pos(const unit_t* u, xy pos, const group_move_t& g) const`
pub fn get_group_move_pos<M: Mem>(g: &GameState<'_, M>, u: UnitId, pos: Xy, g_: &GroupMove) -> Xy {
    let mut pos = pos;
    let collides = g.get(unit::pathing_flags, u) & 1 != 0;
    let target_pos = if collides { g_.target_pos } else { g_.original_target_pos };
    if g_.target_is_in_unit_bounds {
        pos = upos(g, u);
        if pos.x <= target_pos.x - 32 {
            pos.x = target_pos.x - 32;
        } else if pos.x >= target_pos.x + 32 {
            pos.x = target_pos.x + 32;
        }
        if pos.y <= target_pos.y - 32 {
            pos.y = target_pos.y - 32;
        } else if pos.y >= target_pos.y + 32 {
            pos.y = target_pos.y + 32;
        }
    } else if g_.has_move_offset {
        let p = upos(g, u);
        pos.x = p.x.wrapping_add(g_.move_offset.x);
        pos.y = p.y.wrapping_add(g_.move_offset.y);
    }

    let ut = utype(g, u);
    pos = restrict_move_target_to_valid_bounds(g, ut, pos);
    if !collides {
        return pos;
    }
    let source_region = get_region_at(g, target_pos);
    if unit_type_can_fit_at(g, ut, pos) {
        let pos_region = get_region_at(g, pos);
        if pos_region == source_region || is_walkable_neighbor(g, source_region, pos_region) {
            return pos;
        }
    }
    let mut distance_to_target = xy_length(g, xy(target_pos.x.wrapping_sub(pos.x), target_pos.y.wrapping_sub(pos.y)));
    if distance_to_target == 0 {
        distance_to_target = 1;
    }
    let mut step_distance = core::cmp::min(distance_to_target / 4, 16);
    if step_distance < 2 {
        step_distance = distance_to_target;
    }
    let mut distance = step_distance;
    while distance <= distance_to_target {
        // `pos + (target_pos - pos) * distance / distance_to_target`: xy * int then / int, per component
        let npos = xy(
            pos.x.wrapping_add((target_pos.x.wrapping_sub(pos.x)).wrapping_mul(distance) / distance_to_target),
            pos.y.wrapping_add((target_pos.y.wrapping_sub(pos.y)).wrapping_mul(distance) / distance_to_target),
        );
        if unit_type_can_fit_at(g, ut, npos) {
            let npos_region = get_region_at(g, npos);
            if npos_region == source_region || is_walkable_neighbor(g, source_region, npos_region) {
                return npos;
            }
        }
        distance += step_distance;
    }
    target_pos
}

/// actions.h:230-265 (36 lines). C++: `bool morph_archon_impl(int owner, bool is_dark_archon)`
pub fn morph_archon_impl<M: Mem>(g: &mut GameState<'_, M>, owner: i32, is_dark_archon: bool) -> bool {
    let sel = selected_units(g, owner);
    if sel.n == 0 {
        return false;
    }
    let tech = if is_dark_archon { enums::tech_types::Dark_Archon_Meld } else { enums::tech_types::Archon_Warp };
    if !unit_can_use_tech(g, sel.ids[0], tech, owner) {
        return false;
    }
    let mut retval = false;
    let want = if is_dark_archon { enums::unit_types::Protoss_Dark_Templar } else { enums::unit_types::Protoss_High_Templar };
    let mut units = [NIL; 12];
    let mut n = 0usize;
    let mut i = 0usize;
    while i < sel.n as usize {
        let u = sel.ids[i];
        if unit_is(g, utype(g, u), want) {
            units[n] = u;
            n += 1;
        }
        i += 1;
    }
    if n < 2 {
        return false;
    }
    let order = if is_dark_archon { enums::orders::DarkArchonMeld } else { enums::orders::ArchonWarp };
    let mut index = 0usize;
    while index != n {
        let u = units[index];
        if u != NIL {
            let mut nearest_distance = i32::MAX;
            let mut nearest_unit = NIL;
            let mut index2 = index + 1;
            while index2 != n {
                let u2 = units[index2];
                if u2 != NIL {
                    let (a, b) = (upos(g, u), upos(g, u2));
                    let rx = a.x.wrapping_sub(b.x);
                    let ry = a.y.wrapping_sub(b.y);
                    let d = rx.wrapping_mul(rx).wrapping_add(ry.wrapping_mul(ry));
                    if d < nearest_distance {
                        // the previous nearest goes back into the list slot of the new nearest (bwgame quirk kept)
                        units[index2] = nearest_unit;
                        nearest_distance = d;
                        nearest_unit = u2;
                    }
                }
                index2 += 1;
            }
            if nearest_unit != NIL {
                set_unit_order_3(g, u, order, nearest_unit);
                set_unit_order_3(g, nearest_unit, order, u);
                retval = true;
            }
        }
        index += 1;
    }
    retval
}

/// actions.h:267-284 (18 lines). C++: `template<typename units_T> bool action_select(int owner, units_T&& units)` (template; generic arguments become concrete ids)
pub fn action_select<M: Mem>(g: &mut GameState<'_, M>, owner: i32, units: &[UnitId]) -> bool {
    g.set(player::selection_len, owner as u32, 0u8);
    let mut retval = false;
    for &u in units {
        if u != NIL && utype(g, u) != enums::unit_types::Terran_Nuclear_Missile {
            if !sel_contains(g, owner, u) {
                if !us_hidden(g, u) && (sel_len(g, owner) == 0 || unit_can_be_multi_selected(g, u)) {
                    if sel_len(g, owner) == 12 {
                        g.fail(ErrorFlag::Invariant, 277); // "action_select: attempt to select more than 12 units"
                        return retval;
                    }
                    sel_push(g, owner, u);
                    retval = true;
                }
            }
        }
    }
    retval
}

/// actions.h:290-307 (18 lines). C++: `template<typename units_T> bool action_shift_select(int owner, units_T&& units)` (template; generic arguments become concrete ids)
pub fn action_shift_select<M: Mem>(g: &mut GameState<'_, M>, owner: i32, units: &[UnitId]) -> bool {
    if sel_len(g, owner) as usize + units.len() > 12 {
        return false;
    }
    let mut retval = false;
    for &u in units {
        if u != NIL {
            if !sel_contains(g, owner, u) {
                if !us_hidden(g, u) && (sel_len(g, owner) == 0 || unit_can_be_multi_selected(g, u)) {
                    if sel_len(g, owner) == 12 {
                        g.fail(ErrorFlag::Invariant, 300); // "action_shift_select: attempt to select more than 12 units"
                        return retval;
                    }
                    sel_push(g, owner, u);
                    retval = true;
                }
            }
        }
    }
    retval
}

/// actions.h:313-327 (15 lines). C++: `template<typename units_T> bool action_deselect(int owner, units_T&& units)` (template; generic arguments become concrete ids)
pub fn action_deselect<M: Mem>(g: &mut GameState<'_, M>, owner: i32, units: &[UnitId]) -> bool {
    let mut retval = false;
    for &u in units {
        if u != NIL {
            let n = sel_len(g, owner);
            let mut i = 0;
            while i < n {
                if sel_at(g, owner, i) == u {
                    sel_erase(g, owner, i);
                    retval = true;
                    break;
                }
                i += 1;
            }
        }
    }
    retval
}

/// actions.h:333-342 (10 lines). C++: `bool action_train(int owner, const unit_type_t* unit_type)`
pub fn action_train<M: Mem>(g: &mut GameState<'_, M>, owner: i32, unit_type: UnitTypeId) -> bool {
    let u = get_single_selected_unit(g, owner);
    if u == NIL {
        return false;
    }
    if uowner(g, u) != owner {
        return false;
    }
    if !unit_can_build(g, u, unit_type) {
        return false;
    }
    if unit_type > enums::unit_types::Spell_Disruption_Web {
        return false;
    }
    if !build_queue_push(g, u, unit_type) {
        return false;
    }
    set_secondary_order(g, u, enums::orders::Train);
    true
}

/// actions.h:344-366 (23 lines). C++: `bool action_build(int owner, const order_type_t* order_type, const unit_type_t* unit_type, xy_t<size_t> tile_pos)`
pub fn action_build<M: Mem>(g: &mut GameState<'_, M>, owner: i32, order_type: OrderTypeId, unit_type: UnitTypeId, tile_pos: Xy) -> bool {
    let u = get_single_selected_unit(g, owner);
    if u == NIL {
        return false;
    }
    if uowner(g, u) != owner {
        return false;
    }
    if !unit_build_order_valid(g, u, order_type, unit_type, owner) {
        return false;
    }
    let (pw, ph) = {
        let r = unit_row(g, unit_type);
        (r.placement_w, r.placement_h)
    };
    let pos = xy(32i32.wrapping_mul(tile_pos.x).wrapping_add(pw / 2), 32i32.wrapping_mul(tile_pos.y).wrapping_add(ph / 2));
    if ut_addon(g, unit_type) {
        if can_place_building(g, u, owner, unit_type, pos, false, false) {
            let uut = utype(g, u);
            let (bw, bh) = {
                let r = unit_row(g, uut);
                (r.placement_w, r.placement_h)
            };
            let (ax, ay) = {
                let r = unit_row(g, unit_type);
                (r.addon_x, r.addon_y)
            };
            let mut builder_pos = xy(32i32.wrapping_mul(tile_pos.x).wrapping_add(bw / 2), 32i32.wrapping_mul(tile_pos.y).wrapping_add(bh / 2));
            builder_pos.x = builder_pos.x.wrapping_sub(ax / 32 * 32);
            builder_pos.y = builder_pos.y.wrapping_sub(ay / 32 * 32);
            if can_place_building(g, u, owner, uut, builder_pos, false, false) {
                place_building(g, u, order_type, unit_type, builder_pos);
            }
        }
    } else if can_place_building(g, u, owner, unit_type, pos, false, false) {
        place_building(g, u, order_type, unit_type, pos);
    }
    true
}

/// actions.h:368-436 (69 lines). C++: `bool action_default_order(int owner, xy pos, unit_t* target, const unit_type_t* target_unit_type, bool queue)`
/// `target_unit_type == unit_types::None` stands for the C++ null pointer.
pub fn action_default_order<M: Mem>(g: &mut GameState<'_, M>, owner: i32, pos: Xy, target: UnitId, target_unit_type: UnitTypeId, queue: bool) -> bool {
    let mut target = target;
    let mut target_unit_type = target_unit_type;
    if !is_in_map_bounds_3(g, pos) {
        return false;
    }
    if target != NIL {
        target_unit_type = enums::unit_types::None;
    } else if target_unit_type != enums::unit_types::None {
        if player_position_is_visible(g, owner, pos) {
            let tut = target_unit_type;
            target = find_unit_noexpand(g, rect(pos.x - 96, pos.y - 96, pos.x + 96, pos.y + 96), |gg: &GameState<'_, M>, n: UnitId| {
                let nut = utype(gg, n);
                if nut != tut {
                    return false;
                }
                let p = upos(gg, n);
                let r = unit_row(gg, nut);
                // unsigned arithmetic in C++: (int + int - unsigned) >= unsigned
                if ((p.x.wrapping_add(r.placement_w / 2)) as u32).wrapping_sub(pos.x as u32) >= r.placement_w as u32 {
                    return false;
                }
                if ((p.y.wrapping_add(r.placement_h / 2)) as u32).wrapping_sub(pos.y as u32) >= r.placement_h as u32 {
                    return false;
                }
                true
            });
            target_unit_type = enums::unit_types::None;
        }
    }
    let mut gm = GroupMove::default();
    let mut has_calculated_group_move = false;
    let mut retval = false;
    let sel = selected_units(g, owner);
    let mut k = 0usize;
    while k < sel.n as usize {
        let u = sel.ids[k];
        k += 1;
        let da = default_action(g, u);
        let mut order = get_default_order(g, da, u, pos, target, target_unit_type);
        if order != enums::orders::None {
            if order == enums::orders::RallyPointUnit {
                if unit_is_factory(g, u) {
                    retval = true;
                    if target == NIL {
                        target = u;
                    }
                    g.set(unit::building_rally_unit, u, target);
                    let tp = upos(g, target);
                    g.set_xy(unit::building_rally_pos, u, tp);
                }
            } else if target != u {
                if order == enums::orders::RallyPointTile {
                    if unit_is_factory(g, u) {
                        retval = true;
                        g.set(unit::building_rally_unit, u, NIL);
                        g.set_xy(unit::building_rally_pos, u, pos);
                    }
                } else {
                    if order == enums::orders::AttackDefault {
                        let sub = g.get(unit::subunit, u);
                        if sub != NIL {
                            let sub_attack = unit_row(g, utype(g, sub)).attack_unit as OrderTypeId;
                            issue_order(g, sub, queue, sub_attack, ot_unit(target));
                        }
                        order = unit_row(g, utype(g, u)).attack_unit as OrderTypeId;
                    }
                    if unit_can_receive_order(g, u, order, owner) {
                        retval = true;
                        if target != NIL {
                            issue_order(g, u, queue, order, ot_unit(target));
                        } else {
                            let mut ot = ot_pos(pos, target_unit_type);
                            if target_unit_type == enums::unit_types::None {
                                if !has_calculated_group_move {
                                    has_calculated_group_move = true;
                                    calc_group_move(g, &mut gm, owner, pos, true);
                                }
                                ot.pos = get_group_move_pos(g, u, pos, &gm);
                            }
                            issue_order(g, u, queue, order, ot);
                        }
                        let f = g.get(unit::user_action_flags, u);
                        g.set(unit::user_action_flags, u, f | 2);
                    }
                }
            }
        }
    }
    retval
}

/// actions.h:438-543 (106 lines). C++: `bool action_order(int owner, const order_type_t* input_order, xy pos, unit_t* target, const unit_type_t* target_unit_type, bool queue)`
pub fn action_order<M: Mem>(g: &mut GameState<'_, M>, owner: i32, input_order: OrderTypeId, pos: Xy, target: UnitId, target_unit_type: UnitTypeId, queue: bool) -> bool {
    use enums::orders as o;
    let mut target = target;
    if !is_in_map_bounds_3(g, pos) {
        return false;
    }
    match input_order {
        o::Die | o::InfestedCommandCenter | o::SpiderMine | o::DroneStartBuild | o::InfestingCommandCenter | o::PlaceBuilding
        | o::PlaceProtossBuilding | o::CreateProtossBuilding | o::ConstructingBuilding | o::PlaceAddon | o::BuildNydusExit
        | o::BuildingLand | o::BuildingLiftoff | o::DroneLiftOff | o::Harvest2 | o::MoveToGas | o::WaitForGas | o::HarvestGas
        | o::MoveToMinerals | o::WaitForMinerals | o::MiningMinerals | o::GatheringInterrupted | o::GatherWaitInterrupted
        | o::CTFCOP2 => return false,
        _ => {}
    }
    let can_be_obstructed = order_row(g, input_order).can_be_obstructed != 0;
    let mut gm = GroupMove::default();
    let mut has_calculated_group_move = false;
    let mut retval = false;
    let sel = selected_units(g, owner);
    let mut k = 0usize;
    while k < sel.n as usize {
        let u = sel.ids[k];
        k += 1;
        let mut order = input_order;
        let tech = order_row(g, order).tech_type as TechTypeId;
        if tech == enums::tech_types::None {
            if !unit_can_receive_order(g, u, order, owner) {
                continue;
            }
        } else if !unit_can_use_tech(g, u, tech, owner) {
            continue;
        }
        if u == target {
            if !unit_order_can_target_self(g, u, order) {
                continue;
            }
        }
        if g.get(unit::order_type, u) == o::NukeLaunch {
            continue;
        }
        if default_action(g, u) == 0 {
            let oid = order;
            if oid != o::RallyPointUnit && oid != o::RallyPointTile && oid != o::RechargeShieldsBattery && oid != o::PickupBunker {
                continue;
            }
        }
        if unit_is(g, utype(g, u), enums::unit_types::Terran_Medic) {
            if order == o::AttackMove || order == o::AttackDefault {
                order = o::HealMove;
            }
        }
        let mut subunit_order = o::Nothing;
        if order == o::AttackDefault {
            let ur = unit_row(g, utype(g, u));
            order = if target != NIL { ur.attack_unit } else { ur.attack_move } as OrderTypeId;
            if order == o::Nothing {
                continue;
            }
            let sub = g.get(unit::subunit, u);
            if sub != NIL {
                let sr = unit_row(g, utype(g, sub));
                subunit_order = if target != NIL { sr.attack_unit } else { sr.attack_move } as OrderTypeId;
            }
        }
        if order == o::RallyPointUnit {
            if unit_is_factory(g, u) {
                retval = true;
                if target == NIL {
                    target = u;
                }
                g.set(unit::building_rally_unit, u, target);
                let tp = upos(g, target);
                g.set_xy(unit::building_rally_pos, u, tp);
            }
            let f = g.get(unit::user_action_flags, u);
            g.set(unit::user_action_flags, u, f | 2);
        } else if order == o::RallyPointTile {
            if unit_is_factory(g, u) {
                retval = true;
                g.set(unit::building_rally_unit, u, NIL);
                g.set_xy(unit::building_rally_pos, u, pos);
            }
            let f = g.get(unit::user_action_flags, u);
            g.set(unit::user_action_flags, u, f | 2);
        } else {
            retval = true;
            let sub = g.get(unit::subunit, u);
            if target != NIL {
                let ot = ot_unit(target);
                issue_order(g, u, queue, order, ot);
                if subunit_order != o::Nothing {
                    issue_order(g, sub, queue, subunit_order, ot);
                }
            } else {
                let mut ot = ot_pos(pos, target_unit_type);
                if target_unit_type == enums::unit_types::None {
                    if !has_calculated_group_move {
                        has_calculated_group_move = true;
                        calc_group_move(g, &mut gm, owner, pos, can_be_obstructed);
                    }
                    ot.pos = get_group_move_pos(g, u, pos, &gm);
                }
                issue_order(g, u, queue, order, ot);
                if subunit_order != o::Nothing {
                    issue_order(g, sub, queue, subunit_order, ot);
                }
            }
            let f = g.get(unit::user_action_flags, u);
            g.set(unit::user_action_flags, u, f | 2);
        }
    }
    retval
}

/// actions.h:545-554 (10 lines). C++: `bool action_stop(int owner, bool queue)`
pub fn action_stop<M: Mem>(g: &mut GameState<'_, M>, owner: i32, queue: bool) -> bool {
    let mut retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        if unit_can_receive_order(g, u, enums::orders::Stop, owner) {
            retval = true;
            issue_order(g, u, queue, enums::orders::Stop, OT_NONE);
        }
    }
    retval
}

/// actions.h:556-561 (6 lines). C++: `bool action_cancel_building_unit(int owner)`
pub fn action_cancel_building_unit<M: Mem>(g: &mut GameState<'_, M>, owner: i32) -> bool {
    let u = get_single_selected_unit(g, owner);
    if u == NIL || uowner(g, u) != owner {
        return false;
    }
    cancel_building_unit(g, u);
    true
}

/// actions.h:563-579 (17 lines). C++: `bool action_cancel_build_queue(int owner, size_t slot)`
pub fn action_cancel_build_queue<M: Mem>(g: &mut GameState<'_, M>, owner: i32, slot: u32) -> bool {
    use enums::unit_types as t;
    let mut slot = slot;
    let u = get_single_selected_unit(g, owner);
    if u == NIL || uowner(g, u) != owner {
        return false;
    }
    if !u_completed(g, u) {
        return false;
    }
    let ut = utype(g, u);
    if unit_is(g, ut, t::Zerg_Larva)
        || unit_is(g, ut, t::Zerg_Mutalisk)
        || unit_is(g, ut, t::Zerg_Hydralisk)
        || unit_is(g, ut, t::Zerg_Hatchery)
        || unit_is(g, ut, t::Zerg_Lair)
        || unit_is(g, ut, t::Zerg_Spire)
        || unit_is(g, ut, t::Zerg_Creep_Colony)
    {
        return false;
    }
    let len = bq_len(g, u) as u32;
    if len == 0 {
        return false;
    }
    if slot == 254 {
        slot = len - 1;
    }
    if slot >= len {
        return false;
    }
    cancel_build_queue(g, u, slot);
    true
}

/// actions.h:581-641 (61 lines). C++: `bool action_control_group(int owner, size_t group_n, int subaction)`
pub fn action_control_group<M: Mem>(g: &mut GameState<'_, M>, owner: i32, group_n: u32, subaction: i32) -> bool {
    if group_n >= 10 {
        return false;
    }
    let mut retval = false;
    if subaction == 1 {
        if cg_len(g, owner, group_n) != 0 {
            g.set(player::selection_len, owner as u32, 0u8);
            // `for (i = 0; i != group.size(); ++i)` with swap-remove and `--i`: i is signed so `--i` from 0 wraps like C++
            let mut i: i32 = 0;
            while i as u32 != cg_len(g, owner, group_n) {
                let uid = cg_at(g, owner, group_n, i as u32);
                let u = get_unit_2(g, uid as u32);
                if u != NIL && !us_hidden(g, u) && uowner(g, u) == owner && (cg_len(g, owner, group_n) == 1 || unit_can_be_multi_selected(g, u)) {
                    sel_push(g, owner, u);
                    retval = true;
                } else {
                    let last = cg_len(g, owner, group_n) - 1;
                    if i as u32 != last {
                        // std::swap(group[i], group[last])
                        let a = cg_at(g, owner, group_n, i as u32);
                        let b = cg_at(g, owner, group_n, last);
                        cg_set(g, owner, group_n, i as u32, b);
                        cg_set(g, owner, group_n, last, a);
                    }
                    cg_set_len(g, owner, group_n, last);
                    i -= 1;
                }
                i += 1;
            }
        }
    } else if subaction == 0 || subaction == 2 {
        let sel = selected_units(g, owner);
        if subaction == 0 {
            cg_set_len(g, owner, group_n, 0);
            for &u in sel.as_slice() {
                if uowner(g, u) != owner {
                    break;
                }
                let uid = get_unit_id(g, u);
                if cg_len(g, owner, group_n) == 12 {
                    g.fail(ErrorFlag::Invariant, 609); // "attempt to control group more than 12 units"
                    return retval;
                }
                let n = cg_len(g, owner, group_n);
                cg_set(g, owner, group_n, n, uid);
                cg_set_len(g, owner, group_n, n + 1);
                retval = true;
            }
        } else {
            if cg_len(g, owner, group_n) != 0 {
                let u = get_unit_2(g, cg_at(g, owner, group_n, 0) as u32);
                if u != NIL && !unit_dead(g, u) && !unit_can_be_multi_selected(g, u) {
                    return false;
                }
            }
            for &u in sel.as_slice() {
                if uowner(g, u) != owner {
                    break;
                }
                let uid = get_unit_id(g, u);
                if cg_len(g, owner, group_n) == 0 || unit_can_be_multi_selected(g, u) {
                    let n = cg_len(g, owner, group_n);
                    let mut found = false;
                    let mut j = 0;
                    while j < n {
                        if cg_at(g, owner, group_n, j) == uid {
                            found = true;
                            break;
                        }
                        j += 1;
                    }
                    if !found {
                        if n == 12 {
                            // original buffer overflow bug: the 13th unit lands in the next group (actions.h:626)
                            if group_n != 9 {
                                let nn = group_n + 1;
                                if cg_len(g, owner, nn) == 0 {
                                    cg_set(g, owner, nn, 0, uid);
                                    cg_set_len(g, owner, nn, 1);
                                } else {
                                    cg_set(g, owner, nn, 0, uid);
                                }
                            }
                            break;
                        }
                        cg_set(g, owner, group_n, n, uid);
                        cg_set_len(g, owner, group_n, n + 1);
                        retval = true;
                        if n + 1 == 12 {
                            break;
                        }
                    }
                }
            }
        }
    } else {
        g.fail(ErrorFlag::Invariant, 639); // "action_control_group: unknown subaction"
    }
    retval
}

/// actions.h:643-651 (9 lines). C++: `bool action_unload_all(int owner, bool queue)`
/// Returns false always, as OpenBW does (`retval` is never set).
pub fn action_unload_all<M: Mem>(g: &mut GameState<'_, M>, owner: i32, queue: bool) -> bool {
    let retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        if !unit_can_receive_order(g, u, enums::orders::Unload, owner) {
            continue;
        }
        // `loaded_units(u).empty()`: no entry resolves through get_unit (raw id 0 / dead / stale generation)
        let lu = loaded_units(g, u);
        let mut any = false;
        for &id in lu.iter() {
            if get_unit_2(g, id as u32) != NIL {
                any = true;
            }
        }
        if !any {
            continue;
        }
        issue_order(g, u, queue, enums::orders::Unload, OT_NONE);
    }
    retval
}

/// actions.h:653-658 (6 lines). C++: `bool action_unload(int owner, unit_t* target)`
pub fn action_unload<M: Mem>(g: &mut GameState<'_, M>, owner: i32, target: UnitId) -> bool {
    if target == NIL {
        return false;
    }
    if uowner(g, target) != owner {
        return false;
    }
    if g.get(unit::connected_unit, target) == NIL || !u_loaded(g, target) {
        return false;
    }
    unit_unload(g, target)
}

/// actions.h:660-670 (11 lines). C++: `bool action_liftoff(int owner, xy pos)`
pub fn action_liftoff<M: Mem>(g: &mut GameState<'_, M>, owner: i32, pos: Xy) -> bool {
    if !is_in_map_bounds_3(g, pos) {
        return false;
    }
    let u = get_single_selected_unit(g, owner);
    if u == NIL {
        return false;
    }
    if unit_is_constructing(g, u) {
        return false;
    }
    if unit_is_researching(g, u) || unit_is_upgrading(g, u) {
        return false;
    }
    if !unit_can_receive_order(g, u, enums::orders::BuildingLiftoff, owner) {
        return false;
    }
    set_unit_order_4(g, u, enums::orders::BuildingLiftoff, pos);
    let idle = unit_row(g, utype(g, u)).return_to_idle as OrderTypeId;
    set_queued_order(g, u, false, idle, ot_pos(xy(pos.x, pos.y.wrapping_sub(42)), enums::unit_types::None));
    true
}

/// actions.h:672-685 (14 lines). C++: `bool action_research(int owner, const tech_type_t* tech)`
pub fn action_research<M: Mem>(g: &mut GameState<'_, M>, owner: i32, tech: TechTypeId) -> bool {
    let u = get_single_selected_unit(g, owner);
    if u == NIL {
        return false;
    }
    if !unit_can_research(g, u, tech, owner) {
        return false;
    }
    let uo = uowner(g, u);
    if !has_available_resources_for_2(g, uo, tech, true) {
        return false;
    }
    let (mc, gc, rt) = {
        let r = tech_row(g, tech);
        (r.mineral_cost, r.gas_cost, r.research_time)
    };
    let m = g.get(player::current_minerals, uo as u32);
    g.set(player::current_minerals, uo as u32, m.wrapping_sub(mc));
    let gas = g.get(player::current_gas, uo as u32);
    g.set(player::current_gas, uo as u32, gas.wrapping_sub(gc));
    g.set(unit::building_researching_type, u, tech);
    g.set(unit::building_upgrade_research_time, u, rt);
    g.set_at(player::tech_researching, uo as u32, tech as u32, true);
    let sp = g.get(thingy::sprite, u);
    sprite_run_anim(g, sp, enums::iscript_anims::IsWorking);
    set_unit_order(g, u, enums::orders::ResearchTech);
    true
}

/// actions.h:687-695 (9 lines). C++: `bool action_cancel_research(int owner)`
pub fn action_cancel_research<M: Mem>(g: &mut GameState<'_, M>, owner: i32) -> bool {
    let u = get_single_selected_unit(g, owner);
    if u == NIL || uowner(g, u) != owner {
        return false;
    }
    if !ut_building(g, utype(g, u)) {
        return false;
    }
    if !u_completed(g, u) {
        return false;
    }
    if !unit_is_researching(g, u) {
        return false;
    }
    cancel_research(g, u, false);
    true
}

/// actions.h:697-711 (15 lines). C++: `bool action_upgrade(int owner, const upgrade_type_t* upgrade)`
pub fn action_upgrade<M: Mem>(g: &mut GameState<'_, M>, owner: i32, upgrade: UpgradeTypeId) -> bool {
    let u = get_single_selected_unit(g, owner);
    if u == NIL {
        return false;
    }
    if !unit_can_upgrade(g, u, upgrade, owner) {
        return false;
    }
    let uo = uowner(g, u);
    if !has_available_resources_for_3(g, uo, upgrade, true) {
        return false;
    }
    let mc = upgrade_mineral_cost(g, owner, upgrade);
    let gc = upgrade_gas_cost(g, owner, upgrade);
    let m = g.get(player::current_minerals, uo as u32);
    g.set(player::current_minerals, uo as u32, m.wrapping_sub(mc));
    let gas = g.get(player::current_gas, uo as u32);
    g.set(player::current_gas, uo as u32, gas.wrapping_sub(gc));
    g.set(unit::building_upgrading_type, u, upgrade);
    let tc = upgrade_time_cost(g, owner, upgrade);
    g.set(unit::building_upgrade_research_time, u, tc);
    let lvl = player_upgrade_level(g, owner, upgrade);
    g.set(unit::building_upgrading_level, u, lvl.wrapping_add(1));
    g.set_at(player::upgrade_upgrading, uo as u32, upgrade as u32, true);
    let sp = g.get(thingy::sprite, u);
    sprite_run_anim(g, sp, enums::iscript_anims::IsWorking);
    set_unit_order(g, u, enums::orders::Upgrade);
    true
}

/// actions.h:713-721 (9 lines). C++: `bool action_cancel_upgrade(int owner)`
pub fn action_cancel_upgrade<M: Mem>(g: &mut GameState<'_, M>, owner: i32) -> bool {
    let u = get_single_selected_unit(g, owner);
    if u == NIL || uowner(g, u) != owner {
        return false;
    }
    if !ut_building(g, utype(g, u)) {
        return false;
    }
    if !u_completed(g, u) {
        return false;
    }
    if !unit_is_upgrading(g, u) {
        return false;
    }
    cancel_upgrade(g, u, false);
    true
}

/// actions.h:723-734 (12 lines). C++: `bool action_unsiege(int owner, bool queue)`
pub fn action_unsiege<M: Mem>(g: &mut GameState<'_, M>, owner: i32, queue: bool) -> bool {
    let mut retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        if uowner(g, u) != owner {
            continue;
        }
        if !unit_is_sieged_tank(g, utype(g, u)) {
            continue;
        }
        if g.get(unit::order_type, u) == enums::orders::Unsieging {
            continue;
        }
        if !unit_can_use_tech_2(g, u, enums::tech_types::Tank_Siege_Mode) {
            continue;
        }
        issue_order(g, u, queue, enums::orders::Unsieging, OT_NONE);
        retval = true;
    }
    retval
}

/// actions.h:736-747 (12 lines). C++: `bool action_siege(int owner, bool queue)`
pub fn action_siege<M: Mem>(g: &mut GameState<'_, M>, owner: i32, queue: bool) -> bool {
    let mut retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        if uowner(g, u) != owner {
            continue;
        }
        if !unit_is_unsieged_tank(g, utype(g, u)) {
            continue;
        }
        if g.get(unit::order_type, u) == enums::orders::Sieging {
            continue;
        }
        if !unit_can_use_tech_2(g, u, enums::tech_types::Tank_Siege_Mode) {
            continue;
        }
        issue_order(g, u, queue, enums::orders::Sieging, OT_NONE);
        retval = true;
    }
    retval
}

/// actions.h:749-761 (13 lines). C++: `bool action_return_cargo(int owner, bool queue)`
pub fn action_return_cargo<M: Mem>(g: &mut GameState<'_, M>, owner: i32, queue: bool) -> bool {
    let mut retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        let cf = g.get(unit::carrying_flags, u);
        let order = if cf & 2 != 0 {
            enums::orders::ReturnMinerals
        } else if cf & 1 != 0 {
            enums::orders::ReturnGas
        } else {
            enums::orders::None
        };
        if order == enums::orders::None {
            continue;
        }
        if !unit_can_receive_order(g, u, order, owner) {
            continue;
        }
        issue_order(g, u, queue, order, OT_NONE);
        retval = true;
    }
    retval
}

/// actions.h:763-777 (15 lines). C++: `bool action_hold_position(int owner, bool queue)`
pub fn action_hold_position<M: Mem>(g: &mut GameState<'_, M>, owner: i32, queue: bool) -> bool {
    use enums::unit_types as t;
    let mut retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        let ut = utype(g, u);
        let order = if unit_is_carrier(g, ut) {
            enums::orders::CarrierHoldPosition
        } else if unit_is_reaver(g, ut) {
            enums::orders::ReaverHoldPosition
        } else if unit_is_queen(g, ut) {
            enums::orders::QueenHoldPosition
        } else if unit_is(g, ut, t::Zerg_Scourge) || unit_is(g, ut, t::Zerg_Infested_Terran) {
            enums::orders::SuicideHoldPosition
        } else if unit_is(g, ut, t::Terran_Medic) {
            enums::orders::MedicHoldPosition
        } else {
            enums::orders::HoldPosition
        };
        if !unit_can_receive_order(g, u, order, owner) {
            continue;
        }
        issue_order(g, u, queue, order, OT_NONE);
        retval = true;
    }
    retval
}

/// `unit_is_ghost ? Personnel_Cloaking : unit_is_wraith ? Cloaking_Field : null` (actions.h:783-785, 800-802)
fn cloak_tech<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> TechTypeId {
    let ut = utype(g, u);
    if unit_is_ghost(g, ut) {
        enums::tech_types::Personnel_Cloaking
    } else if unit_is_wraith(g, ut) {
        enums::tech_types::Cloaking_Field
    } else {
        enums::tech_types::None
    }
}

/// actions.h:779-794 (16 lines). C++: `bool action_cloak(int owner)`
/// Returns false always (`retval` is never set in OpenBW).
pub fn action_cloak<M: Mem>(g: &mut GameState<'_, M>, owner: i32) -> bool {
    let retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        if uowner(g, u) != owner {
            continue;
        }
        let tech = cloak_tech(g, u);
        if tech == enums::tech_types::None {
            continue;
        }
        if !unit_can_use_tech_2(g, u, tech) {
            continue;
        }
        if u_requires_detector(g, u) {
            continue;
        }
        let cost = tech_row(g, tech).energy_cost.wrapping_shl(8); // fp8::integer
        let e = g.get(unit::energy, u);
        if e < cost {
            continue;
        }
        g.set(unit::energy, u, e.wrapping_sub(cost));
        set_secondary_order(g, u, enums::orders::Cloak);
    }
    retval
}

/// actions.h:796-808 (13 lines). C++: `bool action_decloak(int owner)`
pub fn action_decloak<M: Mem>(g: &mut GameState<'_, M>, owner: i32) -> bool {
    let retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        if uowner(g, u) != owner {
            continue;
        }
        let tech = cloak_tech(g, u);
        if tech == enums::tech_types::None {
            continue;
        }
        if !unit_can_use_tech_2(g, u, tech) {
            continue;
        }
        set_secondary_order(g, u, enums::orders::Decloak);
    }
    retval
}

/// actions.h:810-820 (11 lines). C++: `bool action_set_alliances(int owner, std::array<int, 12> alliances)`
pub fn action_set_alliances<M: Mem>(g: &mut GameState<'_, M>, owner: i32, alliances: [i32; 12]) -> bool {
    let mut i = 0u32;
    while i < 12 {
        g.set_at(player::alliances, owner as u32, i, alliances[i as usize] as u8);
        i += 1;
    }
    let l = list(player::units, owner as u32);
    let mut u = g.list_front(l);
    while u != NIL {
        let t = g.get(unit::order_target_unit, u);
        if t != NIL && order_row(g, g.get(unit::order_type, u)).targets_enemies != 0 {
            let to = uowner(g, t);
            if alliances.get(to as usize).copied().unwrap_or(0) != 0 && !unit_target_is_enemy(g, u, t) {
                g.set(unit::order_target_unit, u, NIL);
            }
        }
        u = g.link_next(unit::player_units_link, u);
    }
    true
}

/// actions.h:822-827 (6 lines). C++: `bool action_set_shared_vision(int owner, uint32_t flags)`
pub fn action_set_shared_vision<M: Mem>(g: &mut GameState<'_, M>, owner: i32, flags: u32) -> bool {
    let mut flags = flags & 0xff;
    flags |= g.get(player::shared_vision, owner as u32) & 0xff00;
    g.set(player::shared_vision, owner as u32, flags);
    true
}

/// actions.h:829-840 (12 lines). C++: `bool action_cancel_addon(int owner)`
pub fn action_cancel_addon<M: Mem>(g: &mut GameState<'_, M>, owner: i32) -> bool {
    let u = get_single_selected_unit(g, owner);
    if u == NIL || uowner(g, u) != owner {
        return false;
    }
    if !u_completed(g, u) {
        return false;
    }
    if !u_grounded_building(g, u) {
        return false;
    }
    if g.get(unit::secondary_order_type, u) != enums::orders::BuildAddon {
        return false;
    }
    let addon = g.get(unit::current_build_unit, u);
    if addon == NIL {
        return false;
    }
    if u_completed(g, addon) {
        return false;
    }
    cancel_building_unit(g, addon);
    true
}

/// actions.h:842-857 (16 lines). C++: `bool action_stim_pack(int owner)`
pub fn action_stim_pack<M: Mem>(g: &mut GameState<'_, M>, owner: i32) -> bool {
    let mut retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        if uowner(g, u) != owner {
            continue;
        }
        if !unit_can_use_tech_2(g, u, enums::tech_types::Stim_Packs) {
            continue;
        }
        if g.get(thingy::hp, u) <= (10i32 << 8) {
            continue;
        }
        // `play_sound(lcg_rand(31, 278, 279), u)`: the sound is UI-only but the RNG draw is part of the state
        let _sound = lcg_rand_ranged(g, 31, 278, 279);
        unit_deal_damage(g, u, 10i32 << 8, NIL, !0, true);
        if g.get(unit::stim_timer, u) < 37 {
            g.set(unit::stim_timer, u, 37);
            update_unit_speed(g, u);
        }
        retval = true;
    }
    retval
}

/// actions.h:859-869 (11 lines). C++: `bool action_cancel_nuke(int owner)`
pub fn action_cancel_nuke<M: Mem>(g: &mut GameState<'_, M>, owner: i32) -> bool {
    let mut retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        if !unit_is_ghost(g, utype(g, u)) {
            continue;
        }
        let c = g.get(unit::connected_unit, u);
        if c == NIL || !unit_is(g, utype(g, c), enums::unit_types::Terran_Nuclear_Missile) {
            continue;
        }
        g.set(unit::connected_unit, c, NIL);
        g.set(unit::connected_unit, u, NIL);
        retval = true;
    }
    retval
}

/// actions.h:871-886 (16 lines). C++: `bool action_morph(int owner, const unit_type_t* unit_type)`
pub fn action_morph<M: Mem>(g: &mut GameState<'_, M>, owner: i32, unit_type: UnitTypeId) -> bool {
    use enums::unit_types as t;
    let mut retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        if uowner(g, u) != owner {
            continue;
        }
        let ut = utype(g, u);
        if unit_is(g, ut, t::Zerg_Hydralisk) && unit_is(g, unit_type, t::Zerg_Lurker) {
            if !unit_can_use_tech_2(g, u, enums::tech_types::Lurker_Aspect) {
                continue;
            }
        } else if unit_is(g, ut, t::Zerg_Larva) || unit_is(g, ut, t::Zerg_Mutalisk) {
            if !unit_can_build(g, u, unit_type) {
                continue;
            }
        } else {
            continue;
        }
        if g.get(unit::order_type, u) == enums::orders::ZergUnitMorph {
            continue;
        }
        if !build_queue_push(g, u, unit_type) {
            continue;
        }
        set_unit_order(g, u, enums::orders::ZergUnitMorph);
        retval = true;
    }
    retval
}

/// actions.h:888-900 (13 lines). C++: `bool action_morph_building(int owner, const unit_type_t* unit_type)`
pub fn action_morph_building<M: Mem>(g: &mut GameState<'_, M>, owner: i32, unit_type: UnitTypeId) -> bool {
    if !unit_is_zerg_building(g, unit_type) {
        return false;
    }
    let mut retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        if uowner(g, u) != owner {
            continue;
        }
        if !unit_is_zerg_building(g, utype(g, u)) {
            continue;
        }
        if !unit_can_build(g, u, unit_type) {
            continue;
        }
        if !build_queue_push(g, u, unit_type) {
            continue;
        }
        if g.get(unit::order_type, u) != enums::orders::ZergBuildingMorph {
            set_unit_order(g, u, enums::orders::ZergBuildingMorph);
        }
        retval = true;
    }
    retval
}

/// actions.h:901-912 (12 lines). C++: `bool action_burrow(int owner, bool queue)`
pub fn action_burrow<M: Mem>(g: &mut GameState<'_, M>, owner: i32, queue: bool) -> bool {
    let mut retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        if !unit_can_use_tech(g, u, enums::tech_types::Burrowing, owner) {
            continue;
        }
        if u_burrowed(g, u) {
            continue;
        }
        if g.get(unit::order_type, u) == enums::orders::Burrowing {
            continue;
        }
        issue_order(g, u, queue, enums::orders::Burrowing, OT_NONE);
        retval = true;
    }
    retval
}

/// actions.h:913-923 (11 lines). C++: `bool action_unburrow(int owner)`
pub fn action_unburrow<M: Mem>(g: &mut GameState<'_, M>, owner: i32) -> bool {
    let mut retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        if !unit_can_use_tech(g, u, enums::tech_types::Burrowing, owner) {
            continue;
        }
        if !ut_can_burrow(g, utype(g, u)) {
            continue;
        }
        unburrow_unit(g, u);
        retval = true;
    }
    retval
}

/// actions.h:924-932 (9 lines). C++: `bool action_cancel_morph(int owner)`
pub fn action_cancel_morph<M: Mem>(g: &mut GameState<'_, M>, owner: i32) -> bool {
    let mut retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        // returns false (not `continue`) on the first foreign unit, as C++ does
        if uowner(g, u) != owner {
            return false;
        }
        if cancel_building_unit(g, u) {
            retval = true;
        }
    }
    retval
}

/// actions.h:933-936 (4 lines). C++: `bool action_morph_archon(int owner)`
pub fn action_morph_archon<M: Mem>(g: &mut GameState<'_, M>, owner: i32) -> bool {
    morph_archon_impl(g, owner, false)
}

/// actions.h:937-946 (10 lines). C++: `bool action_carrier_stop(int owner)`
pub fn action_carrier_stop<M: Mem>(g: &mut GameState<'_, M>, owner: i32) -> bool {
    let mut retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        if !unit_can_receive_order(g, u, enums::orders::CarrierStop, owner) {
            continue;
        }
        set_unit_order(g, u, enums::orders::CarrierStop);
        retval = true;
    }
    retval
}

/// actions.h:947-965 (19 lines). C++: `bool action_train_fighter(int owner)`
pub fn action_train_fighter<M: Mem>(g: &mut GameState<'_, M>, owner: i32) -> bool {
    let mut retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        if uowner(g, u) != owner {
            continue;
        }
        let ut = utype(g, u);
        let build_type = if unit_is_carrier(g, ut) {
            enums::unit_types::Protoss_Interceptor
        } else if unit_is_reaver(g, ut) {
            enums::unit_types::Protoss_Scarab
        } else {
            enums::unit_types::None
        };
        if build_type == enums::unit_types::None {
            continue;
        }
        if !unit_can_build(g, u, build_type) {
            continue;
        }
        if !build_queue_push(g, u, build_type) {
            continue;
        }
        if g.get(unit::secondary_order_state, u) != 2 {
            g.set(unit::secondary_order_type, u, enums::orders::None);
            set_secondary_order(g, u, enums::orders::TrainFighter);
        }
        retval = true;
    }
    retval
}

/// actions.h:966-969 (4 lines). C++: `bool action_morph_dark_archon(int owner)`
pub fn action_morph_dark_archon<M: Mem>(g: &mut GameState<'_, M>, owner: i32) -> bool {
    morph_archon_impl(g, owner, true)
}

/// actions.h:970-979 (10 lines). C++: `bool action_reaver_stop(int owner)`
pub fn action_reaver_stop<M: Mem>(g: &mut GameState<'_, M>, owner: i32) -> bool {
    let mut retval = false;
    let sel = selected_units(g, owner);
    for &u in sel.as_slice() {
        if !unit_can_receive_order(g, u, enums::orders::ReaverStop, owner) {
            continue;
        }
        set_unit_order(g, u, enums::orders::ReaverStop);
        retval = true;
    }
    retval
}

/// actions.h:980-985 (6 lines). C++: `bool action_player_leave(int owner, int reason)`
pub fn action_player_leave<M: Mem>(g: &mut GameState<'_, M>, owner: i32, reason: i32) -> bool {
    if reason == 6 {
        player_dropped(g, owner);
    } else {
        player_left(g, owner);
    }
    true
}

/// actions.h:986-1002 (17 lines). C++: `bool action_cheat(int owner, int flags)`
pub fn action_cheat<M: Mem>(g: &mut GameState<'_, M>, owner: i32, flags: i32) -> bool {
    let mut flags = flags;
    if !g.get0(game::cheats_enabled) {
        return false;
    }
    g.set0(game::cheat_operation_cwal, (flags & 2) != 0);
    if flags & 2 != 0 {
        flags &= !2;
    }
    if flags & 0x10 != 0 {
        flags &= !0x10;
        let mut i = 0u32;
        while i != 12 {
            if g.get(player::controller, i) == enums::player_t::controller_occupied {
                let m = g.get(player::current_minerals, i);
                g.set(player::current_minerals, i, m.wrapping_add(10000));
                let gas = g.get(player::current_gas, i);
                g.set(player::current_gas, i, gas.wrapping_add(10000));
            }
            i += 1;
        }
    }
    if flags != 0 {
        g.fail(ErrorFlag::Invariant, 1000); // "unknown cheat flag(s)"
    }
    true
}

// ------------------------------------------------------------------ validation predicates (bwgame.h:17324-18783)
// The big switch bodies below were translated mechanically from bwgame.h (one arm per `case`, same order of checks).
// `ut` is `u->unit_type->id`, `owner` is `u->owner`.

/// bwgame.h:17324-17748 (425 lines). C++: `bool unit_can_build(const unit_t* u, const unit_type_t* unit_type) const`
pub fn unit_can_build<M: Mem>(g: &GameState<'_, M>, u: UnitId, unit_type: UnitTypeId) -> bool {
    if !u_completed(g, u) {
        return false;
    }
    if unit_is_disabled(g, u) {
        return false;
    }
    if u_hallucination(g, u) {
        return false;
    }
    let owner = uowner(g, u);
    let ut = utype(g, u);
    if !type_allowed(g, owner, unit_type) {
        return false;
    }
    if bq_len(g, u) as u32 >= 5 {
        if bq_get(g, u, 4) <= enums::unit_types::Spell_Disruption_Web {
            return false;
        }
    }
    match unit_type {
        enums::unit_types::Terran_Marine => {
            if !unit_is(g, ut, enums::unit_types::Terran_Barracks) { return false; }
            if unit_is_building_addon(g, u) || unit_is_building_protoss_thing(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::unit_types::Terran_Ghost => {
            if !unit_is(g, ut, enums::unit_types::Terran_Barracks) { return false; }
            if unit_is_building_addon(g, u) || unit_is_building_protoss_thing(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Covert_Ops) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Academy) { return false; }
            return true;
        }
        enums::unit_types::Terran_Vulture => {
            if !unit_is(g, ut, enums::unit_types::Terran_Factory) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if unit_is_building_addon(g, u) || unit_is_building_protoss_thing(g, u) { return false; }
            return true;
        }
        enums::unit_types::Terran_Goliath => {
            if !unit_is(g, ut, enums::unit_types::Terran_Factory) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if unit_is_building_addon(g, u) || unit_is_building_protoss_thing(g, u) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Armory) { return false; }
            return true;
        }
        enums::unit_types::Terran_Siege_Tank_Tank_Mode => {
            if !unit_is(g, ut, enums::unit_types::Terran_Factory) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if unit_is_building_addon(g, u) || unit_is_building_protoss_thing(g, u) { return false; }
            if !unit_has_addon(g, u, enums::unit_types::Terran_Machine_Shop) { return false; }
            return true;
        }
        enums::unit_types::Terran_SCV => {
            if !unit_is(g, ut, enums::unit_types::Terran_Command_Center) { return false; }
            if unit_is_building_addon(g, u) || unit_is_building_protoss_thing(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::unit_types::Terran_Wraith => {
            if !unit_is(g, ut, enums::unit_types::Terran_Starport) { return false; }
            if unit_is_building_addon(g, u) || unit_is_building_protoss_thing(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::unit_types::Terran_Science_Vessel => {
            if !unit_is(g, ut, enums::unit_types::Terran_Starport) { return false; }
            if unit_is_building_addon(g, u) || unit_is_building_protoss_thing(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if !unit_has_addon(g, u, enums::unit_types::Terran_Control_Tower) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Science_Facility) { return false; }
            return true;
        }
        enums::unit_types::Terran_Dropship => {
            if !unit_is(g, ut, enums::unit_types::Terran_Starport) { return false; }
            if unit_is_building_addon(g, u) || unit_is_building_protoss_thing(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if !unit_has_addon(g, u, enums::unit_types::Terran_Control_Tower) { return false; }
            return true;
        }
        enums::unit_types::Terran_Battlecruiser => {
            if !unit_is(g, ut, enums::unit_types::Terran_Starport) { return false; }
            if unit_is_building_addon(g, u) || unit_is_building_protoss_thing(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if !unit_has_addon(g, u, enums::unit_types::Terran_Control_Tower) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Physics_Lab) { return false; }
            return true;
        }
        enums::unit_types::Terran_Firebat => {
            if !unit_is(g, ut, enums::unit_types::Terran_Barracks) { return false; }
            if unit_is_building_addon(g, u) || unit_is_building_protoss_thing(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Academy) { return false; }
            return true;
        }
        enums::unit_types::Terran_Nuclear_Missile => {
            if !unit_is(g, ut, enums::unit_types::Terran_Nuclear_Silo) { return false; }
            if ut_building(g, ut) && (g.get(building_union::silo_nuke, u) != NIL) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::unit_types::Terran_Medic => {
            if !unit_is(g, ut, enums::unit_types::Terran_Barracks) { return false; }
            if unit_is_building_addon(g, u) || unit_is_building_protoss_thing(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Academy) { return false; }
            return true;
        }
        enums::unit_types::Terran_Valkyrie => {
            if !unit_is(g, ut, enums::unit_types::Terran_Starport) { return false; }
            if unit_is_building_addon(g, u) || unit_is_building_protoss_thing(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if !unit_has_addon(g, u, enums::unit_types::Terran_Control_Tower) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Armory) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Zergling => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Larva) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Spawning_Pool) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Hydralisk => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Larva) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Hydralisk_Den) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Ultralisk => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Larva) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Ultralisk_Cavern) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Drone => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Larva) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Overlord => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Larva) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Mutalisk => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Larva) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Spire) && !player_has_unit(g, owner, enums::unit_types::Zerg_Greater_Spire) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Guardian => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Mutalisk) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Greater_Spire) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Queen => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Larva) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Queens_Nest) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Defiler => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Larva) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Defiler_Mound) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Scourge => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Larva) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Spire) && !player_has_unit(g, owner, enums::unit_types::Zerg_Greater_Spire) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Infested_Terran => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Infested_Command_Center) { return false; }
            if !u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Devourer => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Mutalisk) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Greater_Spire) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Lurker => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Hydralisk) { return false; }
            if !player_has_researched(g, owner, enums::tech_types::Lurker_Aspect) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Probe => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Nexus) { return false; }
            if unit_is_building_addon(g, u) || unit_is_building_protoss_thing(g, u) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Zealot => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Gateway) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Dragoon => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Gateway) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Cybernetics_Core) { return false; }
            return true;
        }
        enums::unit_types::Protoss_High_Templar => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Gateway) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Templar_Archives) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Shuttle => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Robotics_Facility) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Scout => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Stargate) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Arbiter => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Stargate) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Arbiter_Tribunal) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Carrier => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Stargate) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Fleet_Beacon) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Interceptor => {
            if !unit_is_carrier(g, ut) { return false; }
            if unit_interceptor_count(g, u) + unit_queued_fighter_units(g, u) >= unit_max_interceptor_count(g, u) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Reaver => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Robotics_Facility) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Robotics_Support_Bay) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Scarab => {
            if !unit_is_reaver(g, ut) { return false; }
            if unit_scarab_count(g, u) + unit_queued_fighter_units(g, u) >= unit_max_scarab_count(g, u) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Observer => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Robotics_Facility) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Observatory) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Corsair => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Stargate) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Dark_Templar => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Gateway) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Templar_Archives) { return false; }
            return true;
        }
        enums::unit_types::Terran_Command_Center => {
            if !unit_is(g, ut, enums::unit_types::Terran_SCV) { return false; }
            if unit_is(g, ut, enums::unit_types::Terran_SCV) && g.get(unit::order_type, u) == enums::orders::ConstructingBuilding { return false; }
            return true;
        }
        enums::unit_types::Terran_Comsat_Station => {
            if !unit_is(g, ut, enums::unit_types::Terran_Command_Center) { return false; }
            if (unit_addon(g, u) != NIL) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Academy) { return false; }
            return true;
        }
        enums::unit_types::Terran_Nuclear_Silo => {
            if !unit_is(g, ut, enums::unit_types::Terran_Command_Center) { return false; }
            if (unit_addon(g, u) != NIL) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Covert_Ops) { return false; }
            return true;
        }
        enums::unit_types::Terran_Supply_Depot => {
            if !unit_is(g, ut, enums::unit_types::Terran_SCV) { return false; }
            if unit_is(g, ut, enums::unit_types::Terran_SCV) && g.get(unit::order_type, u) == enums::orders::ConstructingBuilding { return false; }
            return true;
        }
        enums::unit_types::Terran_Refinery => {
            if !unit_is(g, ut, enums::unit_types::Terran_SCV) { return false; }
            if unit_is(g, ut, enums::unit_types::Terran_SCV) && g.get(unit::order_type, u) == enums::orders::ConstructingBuilding { return false; }
            return true;
        }
        enums::unit_types::Terran_Barracks => {
            if !unit_is(g, ut, enums::unit_types::Terran_SCV) { return false; }
            if unit_is(g, ut, enums::unit_types::Terran_SCV) && g.get(unit::order_type, u) == enums::orders::ConstructingBuilding { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Command_Center) { return false; }
            return true;
        }
        enums::unit_types::Terran_Academy => {
            if !unit_is(g, ut, enums::unit_types::Terran_SCV) { return false; }
            if unit_is(g, ut, enums::unit_types::Terran_SCV) && g.get(unit::order_type, u) == enums::orders::ConstructingBuilding { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Barracks) { return false; }
            return true;
        }
        enums::unit_types::Terran_Factory => {
            if !unit_is(g, ut, enums::unit_types::Terran_SCV) { return false; }
            if unit_is(g, ut, enums::unit_types::Terran_SCV) && g.get(unit::order_type, u) == enums::orders::ConstructingBuilding { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Barracks) { return false; }
            return true;
        }
        enums::unit_types::Terran_Starport => {
            if !unit_is(g, ut, enums::unit_types::Terran_SCV) { return false; }
            if unit_is(g, ut, enums::unit_types::Terran_SCV) && g.get(unit::order_type, u) == enums::orders::ConstructingBuilding { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Factory) { return false; }
            return true;
        }
        enums::unit_types::Terran_Control_Tower => {
            if !unit_is(g, ut, enums::unit_types::Terran_Starport) { return false; }
            if (unit_addon(g, u) != NIL) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::unit_types::Terran_Science_Facility => {
            if !unit_is(g, ut, enums::unit_types::Terran_SCV) { return false; }
            if unit_is(g, ut, enums::unit_types::Terran_SCV) && g.get(unit::order_type, u) == enums::orders::ConstructingBuilding { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Starport) { return false; }
            return true;
        }
        enums::unit_types::Terran_Covert_Ops => {
            if !unit_is(g, ut, enums::unit_types::Terran_Science_Facility) { return false; }
            if (unit_addon(g, u) != NIL) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::unit_types::Terran_Physics_Lab => {
            if !unit_is(g, ut, enums::unit_types::Terran_Science_Facility) { return false; }
            if (unit_addon(g, u) != NIL) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::unit_types::Terran_Machine_Shop => {
            if !unit_is(g, ut, enums::unit_types::Terran_Factory) { return false; }
            if (unit_addon(g, u) != NIL) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::unit_types::Terran_Engineering_Bay => {
            if !unit_is(g, ut, enums::unit_types::Terran_SCV) { return false; }
            if unit_is(g, ut, enums::unit_types::Terran_SCV) && g.get(unit::order_type, u) == enums::orders::ConstructingBuilding { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Command_Center) { return false; }
            return true;
        }
        enums::unit_types::Terran_Armory => {
            if !unit_is(g, ut, enums::unit_types::Terran_SCV) { return false; }
            if unit_is(g, ut, enums::unit_types::Terran_SCV) && g.get(unit::order_type, u) == enums::orders::ConstructingBuilding { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Factory) { return false; }
            return true;
        }
        enums::unit_types::Terran_Missile_Turret => {
            if !unit_is(g, ut, enums::unit_types::Terran_SCV) { return false; }
            if unit_is(g, ut, enums::unit_types::Terran_SCV) && g.get(unit::order_type, u) == enums::orders::ConstructingBuilding { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Engineering_Bay) { return false; }
            return true;
        }
        enums::unit_types::Terran_Bunker => {
            if !unit_is(g, ut, enums::unit_types::Terran_SCV) { return false; }
            if unit_is(g, ut, enums::unit_types::Terran_SCV) && g.get(unit::order_type, u) == enums::orders::ConstructingBuilding { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Barracks) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Hatchery => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Drone) { return false; }
            if u_burrowed(g, u) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Lair => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Hatchery) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Spawning_Pool) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Hive => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Lair) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Queens_Nest) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Spawning_Pool => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Drone) { return false; }
            if u_burrowed(g, u) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Hatchery) && !player_has_unit(g, owner, enums::unit_types::Zerg_Lair) && !player_has_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Hydralisk_Den => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Drone) { return false; }
            if u_burrowed(g, u) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Spawning_Pool) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Defiler_Mound => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Drone) { return false; }
            if u_burrowed(g, u) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Greater_Spire => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Spire) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Queens_Nest => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Drone) { return false; }
            if u_burrowed(g, u) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Lair) && !player_has_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Evolution_Chamber => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Drone) { return false; }
            if u_burrowed(g, u) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Hatchery) && !player_has_unit(g, owner, enums::unit_types::Zerg_Lair) && !player_has_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Ultralisk_Cavern => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Drone) { return false; }
            if u_burrowed(g, u) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Spire => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Drone) { return false; }
            if u_burrowed(g, u) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Lair) && !player_has_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Nydus_Canal => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Drone) { return false; }
            if u_burrowed(g, u) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Creep_Colony => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Drone) { return false; }
            if u_burrowed(g, u) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Spore_Colony => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Creep_Colony) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Evolution_Chamber) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Sunken_Colony => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Creep_Colony) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Spawning_Pool) { return false; }
            return true;
        }
        enums::unit_types::Zerg_Extractor => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Drone) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Nexus => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Robotics_Facility => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Cybernetics_Core) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Pylon => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Assimilator => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Observatory => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Robotics_Facility) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Gateway => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Nexus) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Photon_Cannon => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Forge) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Citadel_of_Adun => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Cybernetics_Core) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Cybernetics_Core => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Gateway) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Templar_Archives => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Citadel_of_Adun) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Forge => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Nexus) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Stargate => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Cybernetics_Core) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Fleet_Beacon => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Stargate) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Arbiter_Tribunal => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Stargate) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Templar_Archives) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Robotics_Support_Bay => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Robotics_Facility) { return false; }
            return true;
        }
        enums::unit_types::Protoss_Shield_Battery => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Gateway) { return false; }
            return true;
        }
        _ => {
            return false;
        }
    }
}

/// bwgame.h:17750-17765 (16 lines). C++: `bool unit_can_receive_order(const unit_t* u, const order_type_t* order, int owner) const`
pub fn unit_can_receive_order<M: Mem>(g: &GameState<'_, M>, u: UnitId, order: OrderTypeId, owner: i32) -> bool {
    use enums::orders as o;
    if uowner(g, u) != owner {
        return false;
    }
    if order != o::RallyPointUnit && order != o::RallyPointTile {
        if !u_completed(g, u) {
            return false;
        }
    }
    if unit_is_disabled(g, u) {
        return false;
    }
    let ut = utype(g, u);
    let cur = g.get(unit::order_type, u);
    if !unit_is(g, ut, enums::unit_types::Zerg_Lurker) && u_burrowed(g, u) {
        if order != o::Unburrowing {
            return false;
        }
    }
    if unit_is(g, ut, enums::unit_types::Terran_SCV) && cur == o::ConstructingBuilding && order != o::Stop {
        return false;
    }
    if unit_is_ghost(g, ut) && cur == o::NukeTrack {
        return false;
    }
    if unit_is(g, ut, enums::unit_types::Protoss_Archon) || unit_is(g, ut, enums::unit_types::Protoss_Dark_Archon) {
        if cur == o::CompletingArchonSummon {
            return false;
        }
    }
    unit_order_allowed(g, u, order)
}

/// bwgame.h:17767-18171 (405 lines). C++: `bool unit_order_allowed(const unit_t* u, const order_type_t* order) const`
pub fn unit_order_allowed<M: Mem>(g: &GameState<'_, M>, u: UnitId, order: OrderTypeId) -> bool {
    let ut = utype(g, u);
    match order {
        enums::orders::Die => {
            return true;
        }
        enums::orders::Stop => {
            return true;
        }
        enums::orders::Guard => {
            if u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::orders::PlayerGuard => {
            if u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::orders::TurretGuard => {
            if !ut_turret(g, ut) { return false; }
            return true;
        }
        enums::orders::BunkerGuard => {
            if !unit_is(g, ut, enums::unit_types::Terran_Bunker) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::Move => {
            if !unit_can_move(g, u) { return false; }
            return true;
        }
        enums::orders::InterceptorAttack => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Interceptor) { return false; }
            return true;
        }
        enums::orders::ScarabAttack => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Scarab) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::SpiderMine => {
            if !unit_is(g, ut, enums::unit_types::Terran_Vulture_Spider_Mine) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::Carrier => {
            if !unit_is_carrier(g, ut) { return false; }
            return true;
        }
        enums::orders::Reaver => {
            if !unit_is_reaver(g, ut) { return false; }
            return true;
        }
        enums::orders::ReaverCarrierMove => {
            if !unit_is_carrier(g, ut) && !unit_is_reaver(g, ut) { return false; }
            return true;
        }
        enums::orders::CarrierStop => {
            if !unit_is_carrier(g, ut) { return false; }
            return true;
        }
        enums::orders::ReaverStop => {
            if !unit_is_reaver(g, ut) { return false; }
            return true;
        }
        enums::orders::CarrierHoldPosition => {
            if !unit_is_carrier(g, ut) { return false; }
            return true;
        }
        enums::orders::ReaverHoldPosition => {
            if !unit_is_reaver(g, ut) { return false; }
            return true;
        }
        enums::orders::CarrierAttack => {
            if !unit_is_carrier(g, ut) { return false; }
            return true;
        }
        enums::orders::ReaverAttack => {
            if !unit_is_reaver(g, ut) { return false; }
            return true;
        }
        enums::orders::CarrierMoveToAttack => {
            if !unit_is_carrier(g, ut) { return false; }
            return true;
        }
        enums::orders::ReaverMoveToAttack => {
            if !unit_is_reaver(g, ut) { return false; }
            return true;
        }
        enums::orders::CarrierIgnore2 => {
            if !unit_is_carrier(g, ut) && !unit_is_reaver(g, ut) { return false; }
            return true;
        }
        enums::orders::CarrierFight => {
            if !unit_is_carrier(g, ut) { return false; }
            return true;
        }
        enums::orders::ReaverFight => {
            if !unit_is_reaver(g, ut) { return false; }
            return true;
        }
        enums::orders::AttackDefault => {
            if u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::orders::MoveToAttack => {
            if u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::orders::AttackUnit => {
            if !unit_can_move(g, u) { return false; }
            return true;
        }
        enums::orders::AttackFixedRange => {
            if u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::orders::AttackTile => {
            if u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::orders::Hover => {
            if !unit_can_move(g, u) { return false; }
            return true;
        }
        enums::orders::AttackMove => {
            if !unit_can_move(g, u) { return false; }
            return true;
        }
        enums::orders::AtkMoveEP => {
            if !unit_can_move(g, u) { return false; }
            return true;
        }
        enums::orders::StayInRange => {
            if !unit_can_move(g, u) { return false; }
            return true;
        }
        enums::orders::TowerGuard => {
            if !unit_is(g, ut, enums::unit_types::Terran_Missile_Turret) && !unit_is(g, ut, enums::unit_types::Zerg_Spore_Colony) && !unit_is(g, ut, enums::unit_types::Zerg_Sunken_Colony) && !unit_is(g, ut, enums::unit_types::Protoss_Photon_Cannon) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::TowerAttack => {
            if !unit_is(g, ut, enums::unit_types::Terran_Missile_Turret) && !unit_is(g, ut, enums::unit_types::Zerg_Spore_Colony) && !unit_is(g, ut, enums::unit_types::Zerg_Sunken_Colony) && !unit_is(g, ut, enums::unit_types::Protoss_Photon_Cannon) && !unit_is_trap(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::TurretAttack => {
            if !ut_turret(g, ut) { return false; }
            return true;
        }
        enums::orders::Nothing => {
            return true;
        }
        enums::orders::DroneStartBuild => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Drone) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::DroneBuild => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Drone) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::DroneLand => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Drone) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::PlaceBuilding => {
            if !unit_is(g, ut, enums::unit_types::Terran_SCV) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::PlaceProtossBuilding => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::CreateProtossBuilding => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Probe) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::PlaceAddon => {
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::RallyPointUnit => {
            if !u_grounded_building(g, u) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::RallyPointTile => {
            if !u_grounded_building(g, u) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::InfestedCommandCenter => {
            if !unit_is(g, ut, enums::unit_types::Terran_Command_Center) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::BuildNydusExit => {
            if !unit_is_nydus(g, ut) { return false; }
            if (g.get(building_union::nydus_exit, u) != NIL) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::QueenHoldPosition => {
            if !unit_is_queen(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::CastInfestation => {
            if !unit_is_queen(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::MoveToInfest => {
            if !unit_is_queen(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::InfestingCommandCenter => {
            if !unit_is_queen(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::ConstructingBuilding => {
            if !unit_is(g, ut, enums::unit_types::Terran_SCV) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::Repair => {
            if !unit_is(g, ut, enums::unit_types::Terran_SCV) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::MoveToRepair => {
            if !unit_is(g, ut, enums::unit_types::Terran_SCV) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::ZergBirth => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Egg) && !unit_is(g, ut, enums::unit_types::Zerg_Cocoon) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::Follow => {
            if !unit_can_move(g, u) { return false; }
            return true;
        }
        enums::orders::InterceptorReturn => {
            if !ut_worker(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::BuildingLand => {
            if !ut_flying_building(g, ut) { return false; }
            if u_grounded_building(g, u) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::BuildingLiftoff => {
            if !ut_flying_building(g, ut) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::LiftingOff => {
            if !ut_flying_building(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::CTFCOP2 => {
            if !unit_is(g, ut, enums::unit_types::Special_Zerg_Flag_Beacon) && !unit_is(g, ut, enums::unit_types::Special_Terran_Flag_Beacon) && !unit_is(g, ut, enums::unit_types::Special_Protoss_Flag_Beacon) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::Larva => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Larva) { return false; }
            return true;
        }
        enums::orders::SpawningLarva => {
            if unit_is_hatchery(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::Harvest1 => {
            if !ut_worker(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::Harvest2 => {
            if !ut_worker(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::MoveToGas => {
            if !ut_worker(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::WaitForGas => {
            if !ut_worker(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::ReturnGas => {
            if !ut_worker(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::MoveToMinerals => {
            if !ut_worker(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::WaitForMinerals => {
            if !ut_worker(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::ReturnMinerals => {
            if !ut_worker(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::EnterTransport => {
            return true;
        }
        enums::orders::Unload => {
            if !unit_provides_space(g, u) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::MoveUnload => {
            if !unit_provides_space(g, u) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::PickupTransport => {
            if !unit_provides_space(g, u) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::PickupBunker => {
            if !unit_is(g, ut, enums::unit_types::Terran_Bunker) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::PickupIdle => {
            if !unit_provides_space(g, u) && !unit_is(g, ut, enums::unit_types::Zerg_Overlord) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::PowerupIdle => {
            if !ut_powerup(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::WatchTarget => {
            return true;
        }
        enums::orders::InitCreepGrowth => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Creep_Colony) && !unit_is(g, ut, enums::unit_types::Zerg_Hatchery) && !unit_is(g, ut, enums::unit_types::Zerg_Lair) && !unit_is(g, ut, enums::unit_types::Zerg_Hive) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::StoppingCreepGrowth => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Spore_Colony) && !unit_is(g, ut, enums::unit_types::Zerg_Sunken_Colony) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::SpreadCreep => {
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::GuardianAspect => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Mutalisk) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::HoldPosition => {
            if !unit_can_hold_position(g, u) { return false; }
            return true;
        }
        enums::orders::Patrol => {
            if !unit_can_move(g, u) { return false; }
            return true;
        }
        enums::orders::RechargeShieldsBattery => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Shield_Battery) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::Scanner => {
            if !unit_is(g, ut, enums::unit_types::Spell_Scanner_Sweep) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::NukeWait => {
            if !unit_is(g, ut, enums::unit_types::Terran_Nuclear_Missile) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::NukeLaunch => {
            if !unit_is(g, ut, enums::unit_types::Terran_Nuclear_Missile) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::NukePaint => {
            if !unit_is(g, ut, enums::unit_types::Terran_Ghost) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::NukeUnit => {
            if !unit_is(g, ut, enums::unit_types::Terran_Nuclear_Missile) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::CastNuclearStrike => {
            if !unit_is(g, ut, enums::unit_types::Terran_Nuclear_Missile) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::NukeTrack => {
            if !unit_is(g, ut, enums::unit_types::Terran_Nuclear_Missile) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::InitializeArbiter => {
            if !unit_is_arbiter(g, ut) { return false; }
            return true;
        }
        enums::orders::CloakNearbyUnits => {
            if !unit_is_arbiter(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::RightClickAction => {
            return true;
        }
        enums::orders::SuicideUnit => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Infested_Terran) { return false; }
            return true;
        }
        enums::orders::SuicideLocation => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Infested_Terran) { return false; }
            return true;
        }
        enums::orders::SuicideHoldPosition => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Infested_Terran) && !unit_is(g, ut, enums::unit_types::Zerg_Scourge) { return false; }
            return true;
        }
        enums::orders::SelfDestructing => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Scarab) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::Critter => {
            if !unit_is_critter(g, ut) { return false; }
            return true;
        }
        enums::orders::HiddenGun => {
            if !unit_is_trap(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::OpenDoor => {
            if !unit_is(g, ut, enums::unit_types::Special_Upper_Level_Door) && !unit_is(g, ut, enums::unit_types::Special_Right_Upper_Level_Door) && !unit_is(g, ut, enums::unit_types::Special_Pit_Door) && !unit_is(g, ut, enums::unit_types::Special_Right_Pit_Door) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::CloseDoor => {
            if !unit_is(g, ut, enums::unit_types::Special_Upper_Level_Door) && !unit_is(g, ut, enums::unit_types::Special_Right_Upper_Level_Door) && !unit_is(g, ut, enums::unit_types::Special_Pit_Door) && !unit_is(g, ut, enums::unit_types::Special_Right_Pit_Door) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::HideTrap => {
            if !unit_is_trap(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::RevealTrap => {
            if !unit_is_trap(g, ut) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::MedicIdle => {
            if !unit_is(g, ut, enums::unit_types::Terran_Medic) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::MedicHeal => {
            if !unit_is(g, ut, enums::unit_types::Terran_Medic) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::HealMove => {
            if !unit_is(g, ut, enums::unit_types::Terran_Medic) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::MedicHoldPosition => {
            if !unit_is(g, ut, enums::unit_types::Terran_Medic) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        enums::orders::CastMindControl => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Dark_Archon) { return false; }
            if u_hallucination(g, u) { return false; }
            return true;
        }
        _ => {
            return false;
        }
    }
}

/// bwgame.h:18173-18196 (24 lines). C++: `bool unit_build_order_valid(const unit_t* u, const order_type_t* order, const unit_type_t* unit_type, int owner) const`
pub fn unit_build_order_valid<M: Mem>(g: &GameState<'_, M>, u: UnitId, order: OrderTypeId, unit_type: UnitTypeId, owner: i32) -> bool {
    use enums::orders as o;
    match order {
        o::DroneStartBuild | o::PlaceBuilding | o::PlaceProtossBuilding | o::CreateProtossBuilding | o::PlaceAddon => {
            if !unit_can_build(g, u, unit_type) {
                return false;
            }
            if !unit_can_receive_order(g, u, order, owner) {
                return false;
            }
            true
        }
        o::CTFCOP2 => {
            if g.get0(game::current_frame) > 600 {
                return false;
            }
            if !unit_is(g, utype(g, u), unit_type) {
                return false;
            }
            if !unit_can_receive_order(g, u, order, owner) {
                return false;
            }
            true
        }
        o::BuildNydusExit | o::BuildingLand => {
            if !unit_is(g, utype(g, u), unit_type) {
                return false;
            }
            if !unit_can_receive_order(g, u, order, owner) {
                return false;
            }
            true
        }
        _ => false,
    }
}

/// bwgame.h:18198-18201 (4 lines). C++: `bool unit_can_research(const unit_t* u, const tech_type_t* tech, int owner) const`
pub fn unit_can_research<M: Mem>(g: &GameState<'_, M>, u: UnitId, tech: TechTypeId, owner: i32) -> bool {
    if uowner(g, u) != owner {
        return false;
    }
    unit_can_research_2(g, u, tech)
}

/// bwgame.h:18203-18331 (129 lines). C++: `bool unit_can_research(const unit_t* u, const tech_type_t* tech) const`
pub fn unit_can_research_2<M: Mem>(g: &GameState<'_, M>, u: UnitId, tech: TechTypeId) -> bool {
    if !u_completed(g, u) {
        return false;
    }
    if u_hallucination(g, u) {
        return false;
    }
    if unit_is_disabled(g, u) {
        return false;
    }
    let owner = uowner(g, u);
    let ut = utype(g, u);
    if !player_tech_available(g, owner, tech) {
        return false;
    }
    if player_has_researched(g, owner, tech) {
        return false;
    }
    if player_is_researching(g, owner, tech) {
        return false;
    }
    match tech {
        enums::tech_types::Stim_Packs => {
            if !unit_is(g, ut, enums::unit_types::Terran_Academy) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::tech_types::Lockdown => {
            if !unit_is(g, ut, enums::unit_types::Terran_Covert_Ops) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::tech_types::Spider_Mines => {
            if !unit_is(g, ut, enums::unit_types::Terran_Machine_Shop) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::tech_types::Tank_Siege_Mode => {
            if !unit_is(g, ut, enums::unit_types::Terran_Machine_Shop) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::tech_types::EMP_Shockwave => {
            if !unit_is(g, ut, enums::unit_types::Terran_Science_Facility) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::tech_types::Irradiate => {
            if !unit_is(g, ut, enums::unit_types::Terran_Science_Facility) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::tech_types::Yamato_Gun => {
            if !unit_is(g, ut, enums::unit_types::Terran_Physics_Lab) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::tech_types::Cloaking_Field => {
            if !unit_is(g, ut, enums::unit_types::Terran_Control_Tower) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::tech_types::Personnel_Cloaking => {
            if !unit_is(g, ut, enums::unit_types::Terran_Covert_Ops) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::tech_types::Restoration => {
            if !unit_is(g, ut, enums::unit_types::Terran_Academy) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::tech_types::Optical_Flare => {
            if !unit_is(g, ut, enums::unit_types::Terran_Academy) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if !u_grounded_building(g, u) { return false; }
            return true;
        }
        enums::tech_types::Burrowing => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Hatchery) && !unit_is(g, ut, enums::unit_types::Zerg_Lair) && !unit_is(g, ut, enums::unit_types::Zerg_Hive) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::tech_types::Spawn_Broodlings => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Queens_Nest) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::tech_types::Parasite => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Queens_Nest) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::tech_types::Plague => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Defiler_Mound) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::tech_types::Consume => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Defiler_Mound) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::tech_types::Ensnare => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Queens_Nest) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::tech_types::Lurker_Aspect => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Hydralisk_Den) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Lair) && !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::tech_types::Psionic_Storm => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Templar_Archives) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::tech_types::Hallucination => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Templar_Archives) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::tech_types::Recall => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Arbiter_Tribunal) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::tech_types::Stasis_Field => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Arbiter_Tribunal) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::tech_types::Disruption_Web => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Fleet_Beacon) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::tech_types::Mind_Control => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Templar_Archives) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::tech_types::Feedback => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Templar_Archives) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::tech_types::Maelstrom => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Templar_Archives) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        _ => {
            return false;
        }
    }
}

/// bwgame.h:18333-18336 (4 lines). C++: `bool unit_can_upgrade(const unit_t* u, const upgrade_type_t* upgrade, int owner) const`
pub fn unit_can_upgrade<M: Mem>(g: &GameState<'_, M>, u: UnitId, upgrade: UpgradeTypeId, owner: i32) -> bool {
    if uowner(g, u) != owner {
        return false;
    }
    unit_can_upgrade_2(g, u, upgrade)
}

/// bwgame.h:18338-18638 (301 lines). C++: `bool unit_can_upgrade(const unit_t* u, const upgrade_type_t* upgrade) const`
pub fn unit_can_upgrade_2<M: Mem>(g: &GameState<'_, M>, u: UnitId, upgrade: UpgradeTypeId) -> bool {
    if !u_completed(g, u) {
        return false;
    }
    if u_hallucination(g, u) {
        return false;
    }
    if unit_is_disabled(g, u) {
        return false;
    }
    let owner = uowner(g, u);
    let ut = utype(g, u);
    if player_upgrade_level(g, owner, upgrade) >= player_max_upgrade_level(g, owner, upgrade) {
        return false;
    }
    if player_is_upgrading(g, owner, upgrade) {
        return false;
    }
    match upgrade {
        enums::upgrade_types::Terran_Infantry_Armor => {
            if !unit_is(g, ut, enums::unit_types::Terran_Engineering_Bay) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if player_upgrade_level(g, owner, enums::upgrade_types::Terran_Infantry_Armor) != 0 {
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Science_Facility) { return false; }
            }
            return true;
        }
        enums::upgrade_types::Terran_Vehicle_Plating => {
            if !unit_is(g, ut, enums::unit_types::Terran_Armory) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if player_upgrade_level(g, owner, enums::upgrade_types::Terran_Vehicle_Plating) != 0 {
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Science_Facility) { return false; }
            }
            return true;
        }
        enums::upgrade_types::Terran_Ship_Plating => {
            if !unit_is(g, ut, enums::unit_types::Terran_Armory) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if player_upgrade_level(g, owner, enums::upgrade_types::Terran_Ship_Plating) != 0 {
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Science_Facility) { return false; }
            }
            return true;
        }
        enums::upgrade_types::Zerg_Carapace => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Evolution_Chamber) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            match player_upgrade_level(g, owner, enums::upgrade_types::Zerg_Carapace) {
                1 => {
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Lair) && !player_has_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
                }
                2 => {
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
                }
                _ => {}
            }
            return true;
        }
        enums::upgrade_types::Zerg_Flyer_Carapace => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Spire) && !unit_is(g, ut, enums::unit_types::Zerg_Greater_Spire) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            match player_upgrade_level(g, owner, enums::upgrade_types::Zerg_Flyer_Carapace) {
                1 => {
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Lair) && !player_has_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
                }
                2 => {
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
                }
                _ => {}
            }
            return true;
        }
        enums::upgrade_types::Protoss_Ground_Armor => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Forge) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if player_upgrade_level(g, owner, enums::upgrade_types::Protoss_Ground_Armor) != 0 {
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Templar_Archives) { return false; }
            }
            return true;
        }
        enums::upgrade_types::Protoss_Air_Armor => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Cybernetics_Core) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if player_upgrade_level(g, owner, enums::upgrade_types::Protoss_Air_Armor) != 0 {
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Fleet_Beacon) { return false; }
            }
            return true;
        }
        enums::upgrade_types::Terran_Infantry_Weapons => {
            if !unit_is(g, ut, enums::unit_types::Terran_Engineering_Bay) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if player_upgrade_level(g, owner, enums::upgrade_types::Terran_Infantry_Weapons) != 0 {
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Science_Facility) { return false; }
            }
            return true;
        }
        enums::upgrade_types::Terran_Vehicle_Weapons => {
            if !unit_is(g, ut, enums::unit_types::Terran_Armory) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if player_upgrade_level(g, owner, enums::upgrade_types::Terran_Vehicle_Weapons) != 0 {
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Science_Facility) { return false; }
            }
            return true;
        }
        enums::upgrade_types::Terran_Ship_Weapons => {
            if !unit_is(g, ut, enums::unit_types::Terran_Armory) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if player_upgrade_level(g, owner, enums::upgrade_types::Terran_Ship_Weapons) != 0 {
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Science_Facility) { return false; }
            }
            return true;
        }
        enums::upgrade_types::Zerg_Melee_Attacks => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Evolution_Chamber) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            match player_upgrade_level(g, owner, enums::upgrade_types::Zerg_Melee_Attacks) {
                1 => {
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Lair) && !player_has_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
                }
                2 => {
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
                }
                _ => {}
            }
            return true;
        }
        enums::upgrade_types::Zerg_Missile_Attacks => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Evolution_Chamber) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            match player_upgrade_level(g, owner, enums::upgrade_types::Zerg_Missile_Attacks) {
                1 => {
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Lair) && !player_has_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
                }
                2 => {
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
                }
                _ => {}
            }
            return true;
        }
        enums::upgrade_types::Zerg_Flyer_Attacks => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Spire) && !unit_is(g, ut, enums::unit_types::Zerg_Greater_Spire) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            match player_upgrade_level(g, owner, enums::upgrade_types::Zerg_Flyer_Attacks) {
                1 => {
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Lair) && !player_has_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
                }
                2 => {
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
                }
                _ => {}
            }
            return true;
        }
        enums::upgrade_types::Protoss_Ground_Weapons => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Forge) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if player_upgrade_level(g, owner, enums::upgrade_types::Protoss_Ground_Weapons) != 0 {
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Templar_Archives) { return false; }
            }
            return true;
        }
        enums::upgrade_types::Protoss_Air_Weapons => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Cybernetics_Core) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if player_upgrade_level(g, owner, enums::upgrade_types::Protoss_Air_Weapons) != 0 {
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Fleet_Beacon) { return false; }
            }
            return true;
        }
        enums::upgrade_types::Protoss_Plasma_Shields => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Forge) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if player_upgrade_level(g, owner, enums::upgrade_types::Protoss_Plasma_Shields) != 0 {
            if !player_has_completed_unit(g, owner, enums::unit_types::Protoss_Cybernetics_Core) { return false; }
            }
            return true;
        }
        enums::upgrade_types::U_238_Shells => {
            if !unit_is(g, ut, enums::unit_types::Terran_Academy) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Ion_Thrusters => {
            if !unit_is(g, ut, enums::unit_types::Terran_Machine_Shop) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Titan_Reactor => {
            if !unit_is(g, ut, enums::unit_types::Terran_Science_Facility) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Ocular_Implants => {
            if !unit_is(g, ut, enums::unit_types::Terran_Covert_Ops) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Moebius_Reactor => {
            if !unit_is(g, ut, enums::unit_types::Terran_Covert_Ops) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Apollo_Reactor => {
            if !unit_is(g, ut, enums::unit_types::Terran_Control_Tower) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Colossus_Reactor => {
            if !unit_is(g, ut, enums::unit_types::Terran_Physics_Lab) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Ventral_Sacs => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Lair) && !unit_is(g, ut, enums::unit_types::Zerg_Hive) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Antennae => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Lair) && !unit_is(g, ut, enums::unit_types::Zerg_Hive) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Pneumatized_Carapace => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Lair) && !unit_is(g, ut, enums::unit_types::Zerg_Hive) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Metabolic_Boost => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Spawning_Pool) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Adrenal_Glands => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Spawning_Pool) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Zerg_Hive) { return false; }
            return true;
        }
        enums::upgrade_types::Muscular_Augments => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Hydralisk_Den) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Grooved_Spines => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Hydralisk_Den) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Gamete_Meiosis => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Queens_Nest) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Metasynaptic_Node => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Defiler_Mound) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Singularity_Charge => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Cybernetics_Core) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Leg_Enhancements => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Citadel_of_Adun) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Scarab_Damage => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Robotics_Support_Bay) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Reaver_Capacity => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Robotics_Support_Bay) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Gravitic_Drive => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Robotics_Support_Bay) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Sensor_Array => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Observatory) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Gravitic_Boosters => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Observatory) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Khaydarin_Amulet => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Templar_Archives) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Apial_Sensors => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Fleet_Beacon) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Gravitic_Thrusters => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Fleet_Beacon) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Carrier_Capacity => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Fleet_Beacon) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Khaydarin_Core => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Arbiter_Tribunal) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Argus_Jewel => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Fleet_Beacon) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Caduceus_Reactor => {
            if !unit_is(g, ut, enums::unit_types::Terran_Academy) { return false; }
            if !u_grounded_building(g, u) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Argus_Talisman => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Templar_Archives) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Chitinous_Plating => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Ultralisk_Cavern) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Anabolic_Synthesis => {
            if !unit_is(g, ut, enums::unit_types::Zerg_Ultralisk_Cavern) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            return true;
        }
        enums::upgrade_types::Charon_Boosters => {
            if !unit_is(g, ut, enums::unit_types::Terran_Machine_Shop) { return false; }
            if unit_is_constructing(g, u) || unit_is_researching(g, u) || unit_is_upgrading(g, u) { return false; }
            if !player_has_completed_unit(g, owner, enums::unit_types::Terran_Armory) { return false; }
            return true;
        }
        _ => {
            return false;
        }
    }
}

/// bwgame.h:18640-18643 (4 lines). C++: `bool unit_can_use_tech(const unit_t* u, const tech_type_t* tech, int owner) const`
pub fn unit_can_use_tech<M: Mem>(g: &GameState<'_, M>, u: UnitId, tech: TechTypeId, owner: i32) -> bool {
    if uowner(g, u) != owner {
        return false;
    }
    unit_can_use_tech_2(g, u, tech)
}

/// bwgame.h:18645-18783 (139 lines). C++: `bool unit_can_use_tech(const unit_t* u, const tech_type_t* tech) const`
pub fn unit_can_use_tech_2<M: Mem>(g: &GameState<'_, M>, u: UnitId, tech: TechTypeId) -> bool {
    if !u_completed(g, u) {
        return false;
    }
    if u_hallucination(g, u) {
        return false;
    }
    if unit_is_disabled(g, u) {
        return false;
    }
    let owner = uowner(g, u);
    let ut = utype(g, u);
    if !player_tech_available(g, owner, tech) {
        return false;
    }
    match tech {
        enums::tech_types::Stim_Packs => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::Stim_Packs) { return false; }
            if !unit_is_marine(g, ut) && !unit_is_firebat(g, ut) { return false; }
            return true;
        }
        enums::tech_types::Lockdown => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::Lockdown) { return false; }
            if !unit_is_ghost(g, ut) { return false; }
            return true;
        }
        enums::tech_types::Spider_Mines => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::Spider_Mines) { return false; }
            if unit_spider_mine_count(g, u) == 0 { return false; }
            if !unit_is_vulture(g, ut) { return false; }
            return true;
        }
        enums::tech_types::Scanner_Sweep => {
            if !unit_is(g, ut, enums::unit_types::Terran_Comsat_Station) { return false; }
            return true;
        }
        enums::tech_types::Tank_Siege_Mode => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::Tank_Siege_Mode) { return false; }
            if !unit_is_tank(g, ut) { return false; }
            return true;
        }
        enums::tech_types::EMP_Shockwave => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::EMP_Shockwave) { return false; }
            if !unit_is(g, ut, enums::unit_types::Terran_Science_Vessel) && !unit_is(g, ut, enums::unit_types::Hero_Magellan) { return false; }
            return true;
        }
        enums::tech_types::Defensive_Matrix => {
            if !unit_is(g, ut, enums::unit_types::Terran_Science_Vessel) && !unit_is(g, ut, enums::unit_types::Hero_Magellan) { return false; }
            return true;
        }
        enums::tech_types::Irradiate => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::Irradiate) { return false; }
            if !unit_is(g, ut, enums::unit_types::Terran_Science_Vessel) && !unit_is(g, ut, enums::unit_types::Hero_Magellan) { return false; }
            return true;
        }
        enums::tech_types::Yamato_Gun => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::Yamato_Gun) { return false; }
            if !unit_is(g, ut, enums::unit_types::Terran_Battlecruiser) && !unit_is(g, ut, enums::unit_types::Hero_Hyperion) && !unit_is(g, ut, enums::unit_types::Hero_Norad_II) && !unit_is(g, ut, enums::unit_types::Hero_Gerard_DuGalle) { return false; }
            return true;
        }
        enums::tech_types::Cloaking_Field => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::Cloaking_Field) { return false; }
            if !unit_is_wraith(g, ut) { return false; }
            return true;
        }
        enums::tech_types::Personnel_Cloaking => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::Personnel_Cloaking) { return false; }
            if !unit_is_ghost(g, ut) { return false; }
            return true;
        }
        enums::tech_types::Restoration => {
            if !player_has_researched(g, owner, enums::tech_types::Restoration) { return false; }
            if !unit_is(g, ut, enums::unit_types::Terran_Medic) { return false; }
            return true;
        }
        enums::tech_types::Healing => {
            if !unit_is(g, ut, enums::unit_types::Terran_Medic) { return false; }
            return true;
        }
        enums::tech_types::Burrowing => {
            if !ut_hero(g, ut) && !unit_is(g, ut, enums::unit_types::Zerg_Lurker) && !player_has_researched(g, owner, enums::tech_types::Burrowing) { return false; }
            if !unit_is(g, ut, enums::unit_types::Zerg_Lurker) && !unit_is(g, ut, enums::unit_types::Zerg_Drone) && !unit_is(g, ut, enums::unit_types::Zerg_Infested_Terran) && !unit_is(g, ut, enums::unit_types::Zerg_Defiler) && !unit_is(g, ut, enums::unit_types::Zerg_Zergling) && !unit_is(g, ut, enums::unit_types::Zerg_Hydralisk) && !unit_is(g, ut, enums::unit_types::Hero_Unclean_One) && !unit_is(g, ut, enums::unit_types::Hero_Devouring_One) && !unit_is(g, ut, enums::unit_types::Hero_Hunter_Killer) { return false; }
            return true;
        }
        enums::tech_types::Infestation => {
            if !unit_is_queen(g, ut) { return false; }
            return true;
        }
        enums::tech_types::Spawn_Broodlings => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::Spawn_Broodlings) { return false; }
            if !unit_is_queen(g, ut) { return false; }
            return true;
        }
        enums::tech_types::Parasite => {
            if !unit_is_queen(g, ut) { return false; }
            return true;
        }
        enums::tech_types::Dark_Swarm => {
            if !unit_is_defiler(g, ut) { return false; }
            if u_burrowed(g, u) { return false; }
            return true;
        }
        enums::tech_types::Plague => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::Plague) { return false; }
            if !unit_is_defiler(g, ut) { return false; }
            if u_burrowed(g, u) { return false; }
            return true;
        }
        enums::tech_types::Consume => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::Consume) { return false; }
            if !unit_is_defiler(g, ut) && !unit_is(g, ut, enums::unit_types::Hero_Infested_Duran) && !unit_is(g, ut, enums::unit_types::Hero_Infested_Kerrigan) { return false; }
            if u_burrowed(g, u) { return false; }
            return true;
        }
        enums::tech_types::Ensnare => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::Ensnare) { return false; }
            if !unit_is_queen(g, ut) && !unit_is(g, ut, enums::unit_types::Hero_Infested_Kerrigan) { return false; }
            if u_burrowed(g, u) { return false; }
            return true;
        }
        enums::tech_types::Psionic_Storm => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::Psionic_Storm) { return false; }
            if !unit_is(g, ut, enums::unit_types::Protoss_High_Templar) && !unit_is(g, ut, enums::unit_types::Hero_Tassadar) && !unit_is(g, ut, enums::unit_types::Hero_Infested_Kerrigan) { return false; }
            return true;
        }
        enums::tech_types::Hallucination => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::Hallucination) { return false; }
            if !unit_is(g, ut, enums::unit_types::Protoss_High_Templar) && !unit_is(g, ut, enums::unit_types::Hero_Tassadar) { return false; }
            return true;
        }
        enums::tech_types::Archon_Warp => {
            if !unit_is(g, ut, enums::unit_types::Protoss_High_Templar) { return false; }
            return true;
        }
        enums::tech_types::Recall => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::Recall) { return false; }
            if !unit_is_arbiter(g, ut) { return false; }
            return true;
        }
        enums::tech_types::Stasis_Field => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::Stasis_Field) { return false; }
            if !unit_is_arbiter(g, ut) { return false; }
            return true;
        }
        enums::tech_types::Disruption_Web => {
            if !ut_hero(g, ut) && !player_has_researched(g, owner, enums::tech_types::Disruption_Web) { return false; }
            if !unit_is(g, ut, enums::unit_types::Protoss_Corsair) && !unit_is(g, ut, enums::unit_types::Hero_Raszagal) { return false; }
            return true;
        }
        enums::tech_types::Dark_Archon_Meld => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Dark_Templar) { return false; }
            return true;
        }
        enums::tech_types::Mind_Control => {
            if !player_has_researched(g, owner, enums::tech_types::Mind_Control) { return false; }
            if !unit_is(g, ut, enums::unit_types::Protoss_Dark_Archon) { return false; }
            return true;
        }
        enums::tech_types::Feedback => {
            if !unit_is(g, ut, enums::unit_types::Protoss_Dark_Archon) { return false; }
            return true;
        }
        enums::tech_types::Optical_Flare => {
            if !unit_is(g, ut, enums::unit_types::Terran_Medic) { return false; }
            if !player_has_researched(g, owner, enums::tech_types::Optical_Flare) { return false; }
            return true;
        }
        enums::tech_types::Maelstrom => {
            if !player_has_researched(g, owner, enums::tech_types::Maelstrom) { return false; }
            if !unit_is(g, ut, enums::unit_types::Protoss_Dark_Archon) { return false; }
            return true;
        }
        enums::tech_types::Lurker_Aspect => {
            if !player_has_researched(g, owner, enums::tech_types::Lurker_Aspect) { return false; }
            if !unit_is(g, ut, enums::unit_types::Zerg_Hydralisk) { return false; }
            return true;
        }
        _ => {
            return false;
        }
    }
}

// ------------------------------------------------------------------ commands
/// One player command, already decoded (actions.h `read_action_*` is CPU-side: replay bytes or the policy head
/// produce this). One variant per `action_*` function; `execute_command` is the single dispatcher.
/// `UnitId`s are unit SLOTS (NIL = no unit), `*_unit_type` fields use `unit_types::None` for "no type".
#[derive(Clone, Copy, Debug)]
pub enum Command {
    Select { units: UnitList },
    ShiftSelect { units: UnitList },
    Deselect { units: UnitList },
    Train { unit_type: UnitTypeId },
    Build { order_type: OrderTypeId, unit_type: UnitTypeId, tile_pos: Xy },
    DefaultOrder { pos: Xy, target: UnitId, target_unit_type: UnitTypeId, queue: bool },
    Order { order: OrderTypeId, pos: Xy, target: UnitId, target_unit_type: UnitTypeId, queue: bool },
    Stop { queue: bool },
    CancelBuildingUnit,
    CancelBuildQueue { slot: u32 },
    ControlGroup { group_n: u32, subaction: i32 },
    UnloadAll { queue: bool },
    Unload { target: UnitId },
    Liftoff { pos: Xy },
    Research { tech: TechTypeId },
    CancelResearch,
    Upgrade { upgrade: UpgradeTypeId },
    CancelUpgrade,
    Unsiege { queue: bool },
    Siege { queue: bool },
    ReturnCargo { queue: bool },
    HoldPosition { queue: bool },
    Cloak,
    Decloak,
    SetAlliances { alliances: [i32; 12] },
    SetSharedVision { flags: u32 },
    CancelAddon,
    StimPack,
    CancelNuke,
    Morph { unit_type: UnitTypeId },
    MorphBuilding { unit_type: UnitTypeId },
    Burrow { queue: bool },
    Unburrow,
    CancelMorph,
    MorphArchon,
    CarrierStop,
    TrainFighter,
    MorphDarkArchon,
    ReaverStop,
    PlayerLeave { reason: i32 },
    Cheat { flags: i32 },
}

/// The thin exhaustive dispatcher (actions.h:1347 `read_action(owner, r)` after decoding). Returns the action's bool.
pub fn execute_command<M: Mem>(g: &mut GameState<'_, M>, owner: i32, c: &Command) -> bool {
    match *c {
        Command::Select { units } => action_select(g, owner, units.as_slice()),
        Command::ShiftSelect { units } => action_shift_select(g, owner, units.as_slice()),
        Command::Deselect { units } => action_deselect(g, owner, units.as_slice()),
        Command::Train { unit_type } => action_train(g, owner, unit_type),
        Command::Build { order_type, unit_type, tile_pos } => action_build(g, owner, order_type, unit_type, tile_pos),
        Command::DefaultOrder { pos, target, target_unit_type, queue } => action_default_order(g, owner, pos, target, target_unit_type, queue),
        Command::Order { order, pos, target, target_unit_type, queue } => action_order(g, owner, order, pos, target, target_unit_type, queue),
        Command::Stop { queue } => action_stop(g, owner, queue),
        Command::CancelBuildingUnit => action_cancel_building_unit(g, owner),
        Command::CancelBuildQueue { slot } => action_cancel_build_queue(g, owner, slot),
        Command::ControlGroup { group_n, subaction } => action_control_group(g, owner, group_n, subaction),
        Command::UnloadAll { queue } => action_unload_all(g, owner, queue),
        Command::Unload { target } => action_unload(g, owner, target),
        Command::Liftoff { pos } => action_liftoff(g, owner, pos),
        Command::Research { tech } => action_research(g, owner, tech),
        Command::CancelResearch => action_cancel_research(g, owner),
        Command::Upgrade { upgrade } => action_upgrade(g, owner, upgrade),
        Command::CancelUpgrade => action_cancel_upgrade(g, owner),
        Command::Unsiege { queue } => action_unsiege(g, owner, queue),
        Command::Siege { queue } => action_siege(g, owner, queue),
        Command::ReturnCargo { queue } => action_return_cargo(g, owner, queue),
        Command::HoldPosition { queue } => action_hold_position(g, owner, queue),
        Command::Cloak => action_cloak(g, owner),
        Command::Decloak => action_decloak(g, owner),
        Command::SetAlliances { alliances } => action_set_alliances(g, owner, alliances),
        Command::SetSharedVision { flags } => action_set_shared_vision(g, owner, flags),
        Command::CancelAddon => action_cancel_addon(g, owner),
        Command::StimPack => action_stim_pack(g, owner),
        Command::CancelNuke => action_cancel_nuke(g, owner),
        Command::Morph { unit_type } => action_morph(g, owner, unit_type),
        Command::MorphBuilding { unit_type } => action_morph_building(g, owner, unit_type),
        Command::Burrow { queue } => action_burrow(g, owner, queue),
        Command::Unburrow => action_unburrow(g, owner),
        Command::CancelMorph => action_cancel_morph(g, owner),
        Command::MorphArchon => action_morph_archon(g, owner),
        Command::CarrierStop => action_carrier_stop(g, owner),
        Command::TrainFighter => action_train_fighter(g, owner),
        Command::MorphDarkArchon => action_morph_dark_archon(g, owner),
        Command::ReaverStop => action_reaver_stop(g, owner),
        Command::PlayerLeave { reason } => action_player_leave(g, owner, reason),
        Command::Cheat { flags } => action_cheat(g, owner, flags),
    }
}

// ------------------------------------------------------------------ the command buffer (`layout::command`)
// Slot layout: kind = variant index + 1 (0 = empty); a[0..4] and `units` carry the payload:
//   Select/ShiftSelect/Deselect: a0 = n, units = slots          Train/Morph/MorphBuilding: a0 = unit type
//   Build: a0 = order, a1 = unit type, a2 = tile x, a3 = tile y  DefaultOrder: a0,a1 = pos, a2 = target | type << 16, a3 = queue
//   Order: a0,a1 = pos, a2 = target | type << 16, a3 = order | queue << 16
//   Stop/Unload/Burrow/...: a0 = queue / target / reason / flags  CancelBuildQueue: a0 = slot
//   ControlGroup: a0 = group, a1 = subaction      SetAlliances: a0 = 2 bits per player (12 players)
//   Liftoff: a0,a1 = pos     Research/Upgrade: a0 = id
fn encode(c: &Command) -> (u32, [i32; 4], [u16; 12]) {
    let mut a = [0i32; 4];
    let mut us = [NIL; 12];
    let pk = |t: u16, u: u16| (u as i32) | ((t as i32) << 16);
    let kind = match *c {
        Command::Select { units } | Command::ShiftSelect { units } | Command::Deselect { units } => {
            a[0] = units.n as i32;
            us = units.ids;
            match *c {
                Command::Select { .. } => 1,
                Command::ShiftSelect { .. } => 2,
                _ => 3,
            }
        }
        Command::Train { unit_type } => {
            a[0] = unit_type as i32;
            4
        }
        Command::Build { order_type, unit_type, tile_pos } => {
            a = [order_type as i32, unit_type as i32, tile_pos.x, tile_pos.y];
            5
        }
        Command::DefaultOrder { pos, target, target_unit_type, queue } => {
            a = [pos.x, pos.y, pk(target_unit_type, target), queue as i32];
            6
        }
        Command::Order { order, pos, target, target_unit_type, queue } => {
            a = [pos.x, pos.y, pk(target_unit_type, target), (order as i32) | ((queue as i32) << 16)];
            7
        }
        Command::Stop { queue } => {
            a[0] = queue as i32;
            8
        }
        Command::CancelBuildingUnit => 9,
        Command::CancelBuildQueue { slot } => {
            a[0] = slot as i32;
            10
        }
        Command::ControlGroup { group_n, subaction } => {
            a[0] = group_n as i32;
            a[1] = subaction;
            11
        }
        Command::UnloadAll { queue } => {
            a[0] = queue as i32;
            12
        }
        Command::Unload { target } => {
            a[0] = target as i32;
            13
        }
        Command::Liftoff { pos } => {
            a[0] = pos.x;
            a[1] = pos.y;
            14
        }
        Command::Research { tech } => {
            a[0] = tech as i32;
            15
        }
        Command::CancelResearch => 16,
        Command::Upgrade { upgrade } => {
            a[0] = upgrade as i32;
            17
        }
        Command::CancelUpgrade => 18,
        Command::Unsiege { queue } => {
            a[0] = queue as i32;
            19
        }
        Command::Siege { queue } => {
            a[0] = queue as i32;
            20
        }
        Command::ReturnCargo { queue } => {
            a[0] = queue as i32;
            21
        }
        Command::HoldPosition { queue } => {
            a[0] = queue as i32;
            22
        }
        Command::Cloak => 23,
        Command::Decloak => 24,
        Command::SetAlliances { alliances } => {
            let mut i = 0;
            while i < 12 {
                a[0] |= (alliances[i] & 3) << (2 * i);
                i += 1;
            }
            25
        }
        Command::SetSharedVision { flags } => {
            a[0] = flags as i32;
            26
        }
        Command::CancelAddon => 27,
        Command::StimPack => 28,
        Command::CancelNuke => 29,
        Command::Morph { unit_type } => {
            a[0] = unit_type as i32;
            30
        }
        Command::MorphBuilding { unit_type } => {
            a[0] = unit_type as i32;
            31
        }
        Command::Burrow { queue } => {
            a[0] = queue as i32;
            32
        }
        Command::Unburrow => 33,
        Command::CancelMorph => 34,
        Command::MorphArchon => 35,
        Command::CarrierStop => 36,
        Command::TrainFighter => 37,
        Command::MorphDarkArchon => 38,
        Command::ReaverStop => 39,
        Command::PlayerLeave { reason } => {
            a[0] = reason;
            40
        }
        Command::Cheat { flags } => {
            a[0] = flags;
            41
        }
    };
    (kind, a, us)
}

/// Inverse of `encode`; `None` for an unknown kind (a corrupt slot is skipped, never executed).
fn decode_slot(kind: u32, a: [i32; 4], us: [u16; 12]) -> Option<Command> {
    let queue = a[0] != 0;
    let units = UnitList { n: core::cmp::min(a[0].max(0), 12) as u8, ids: us };
    let t_of = |v: i32| ((v >> 16) & 0xffff) as u16;
    let u_of = |v: i32| (v & 0xffff) as u16;
    Some(match kind {
        1 => Command::Select { units },
        2 => Command::ShiftSelect { units },
        3 => Command::Deselect { units },
        4 => Command::Train { unit_type: a[0] as u16 },
        5 => Command::Build { order_type: a[0] as u16, unit_type: a[1] as u16, tile_pos: xy(a[2], a[3]) },
        6 => Command::DefaultOrder { pos: xy(a[0], a[1]), target: u_of(a[2]), target_unit_type: t_of(a[2]), queue: a[3] != 0 },
        7 => Command::Order { order: (a[3] & 0xffff) as u16, pos: xy(a[0], a[1]), target: u_of(a[2]), target_unit_type: t_of(a[2]), queue: (a[3] >> 16) != 0 },
        8 => Command::Stop { queue },
        9 => Command::CancelBuildingUnit,
        10 => Command::CancelBuildQueue { slot: a[0] as u32 },
        11 => Command::ControlGroup { group_n: a[0] as u32, subaction: a[1] },
        12 => Command::UnloadAll { queue },
        13 => Command::Unload { target: a[0] as u16 },
        14 => Command::Liftoff { pos: xy(a[0], a[1]) },
        15 => Command::Research { tech: a[0] as u16 },
        16 => Command::CancelResearch,
        17 => Command::Upgrade { upgrade: a[0] as u16 },
        18 => Command::CancelUpgrade,
        19 => Command::Unsiege { queue },
        20 => Command::Siege { queue },
        21 => Command::ReturnCargo { queue },
        22 => Command::HoldPosition { queue },
        23 => Command::Cloak,
        24 => Command::Decloak,
        25 => {
            let mut al = [0i32; 12];
            let mut i = 0;
            while i < 12 {
                al[i] = (a[0] >> (2 * i)) & 3;
                i += 1;
            }
            Command::SetAlliances { alliances: al }
        }
        26 => Command::SetSharedVision { flags: a[0] as u32 },
        27 => Command::CancelAddon,
        28 => Command::StimPack,
        29 => Command::CancelNuke,
        30 => Command::Morph { unit_type: a[0] as u16 },
        31 => Command::MorphBuilding { unit_type: a[0] as u16 },
        32 => Command::Burrow { queue },
        33 => Command::Unburrow,
        34 => Command::CancelMorph,
        35 => Command::MorphArchon,
        36 => Command::CarrierStop,
        37 => Command::TrainFighter,
        38 => Command::MorphDarkArchon,
        39 => Command::ReaverStop,
        40 => Command::PlayerLeave { reason: a[0] },
        41 => Command::Cheat { flags: a[0] },
        _ => return None,
    })
}

/// Append `c` for player `owner` to the command buffer. Returns false (command dropped) if the buffer is full or
/// `owner >= 12`; a full buffer is a policy-side overrun, not a sim error.
pub fn push_command<M: Mem>(g: &mut GameState<'_, M>, owner: i32, c: &Command) -> bool {
    if owner < 0 || owner >= N_PLAYERS as i32 {
        return false;
    }
    let mut i = 0u32;
    while i < CMD_CAP {
        if g.get(command::kind, i) == 0 {
            let (kind, a, us) = encode(c);
            g.set(command::owner, i, owner);
            let mut k = 0u32;
            while k < 4 {
                g.set_at(command::a, i, k, a[k as usize]);
                k += 1;
            }
            let mut k = 0u32;
            while k < 12 {
                g.set_at(command::units, i, k, us[k as usize]);
                k += 1;
            }
            g.set(command::kind, i, kind);
            return true;
        }
        i += 1;
    }
    false
}

/// Execute and clear every buffered command, in slot order. Call once per policy step, right before
/// `frame::next_frame` of the step's first frame (where OpenBW's `execute_actions` runs).
pub fn apply_commands<M: Mem>(g: &mut GameState<'_, M>) {
    let mut i = 0u32;
    while i < CMD_CAP {
        let kind = g.get(command::kind, i);
        if kind == 0 {
            break;
        }
        let owner = g.get(command::owner, i);
        let mut a = [0i32; 4];
        let mut k = 0u32;
        while k < 4 {
            a[k as usize] = g.get_at(command::a, i, k);
            k += 1;
        }
        let mut us = [NIL; 12];
        let mut k = 0u32;
        while k < 12 {
            us[k as usize] = g.get_at(command::units, i, k);
            k += 1;
        }
        g.set(command::kind, i, 0u32);
        // boundary classification: a bad owner or kind is skipped, never executed
        if owner >= 0 && owner < N_PLAYERS as i32 {
            if let Some(c) = decode_slot(kind, a, us) {
                execute_command(g, owner, &c);
            }
        }
        i += 1;
    }
}

// ------------------------------------------------------------------ replay decoding (CPU side)
struct Rd<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> Rd<'a> {
    fn u8(&mut self) -> Option<u8> {
        let v = *self.b.get(self.p)?;
        self.p += 1;
        Some(v)
    }
    fn u16(&mut self) -> Option<u16> {
        let lo = self.u8()? as u16;
        let hi = self.u8()? as u16;
        Some(lo | (hi << 8))
    }
    fn u32(&mut self) -> Option<u32> {
        let lo = self.u16()? as u32;
        let hi = self.u16()? as u32;
        Some(lo | (hi << 16))
    }
}

/// `n` unit ids -> unit slots via `get_unit` (NIL for stale/dead ids), as `read_action_select` does (actions.h:1004-1013).
fn rd_units<M: Mem>(g: &GameState<'_, M>, r: &mut Rd<'_>) -> Option<UnitList> {
    let n = r.u8()? as usize;
    if n > 12 {
        return None; // error("invalid selection of %d units")
    }
    let mut l = UnitList::default();
    let mut i = 0;
    while i != n {
        let uid = r.u16()?;
        l.ids[i] = get_unit_2(g, uid as u32);
        i += 1;
    }
    l.n = n as u8;
    Some(l)
}

/// actions.h:1004-1455 (`read_action_*`, `read_action`, ~450 lines). Decode one action record (replay/network
/// bytes: action id, then its payload) into `(owner, Command)`; `None` for ignored actions (chat, minimap ping, ext
/// cheat), `group_n > 10`, and malformed input (C++ `error(...)`).
/// CPU-only. Takes the state because unit ids resolve to slots through `get_unit` (generation + liveness check).
pub fn decode_action<M: Mem>(g: &GameState<'_, M>, bytes: &[u8], owner: i32) -> Option<(i32, Command)> {
    let mut r = Rd { b: bytes, p: 0 };
    let action_id = r.u8()?;
    let c = match action_id {
        9 => Command::Select { units: rd_units(g, &mut r)? },
        10 => Command::ShiftSelect { units: rd_units(g, &mut r)? },
        11 => Command::Deselect { units: rd_units(g, &mut r)? },
        12 => {
            let order_type = r.u8()? as u16;
            let tx = r.u16()? as i32;
            let ty = r.u16()? as i32;
            let unit_type = r.u16()?;
            Command::Build { order_type, unit_type, tile_pos: xy(tx, ty) }
        }
        13 => Command::SetSharedVision { flags: r.u16()? as u32 },
        14 => {
            let mut vals = r.u32()?;
            let mut al = [0i32; 12];
            let mut i = 0;
            while i != 12 {
                al[i] = (vals & 3) as i32;
                vals >>= 2;
                i += 1;
            }
            Command::SetAlliances { alliances: al }
        }
        18 => Command::Cheat { flags: r.u32()? as i32 },
        19 => {
            let subaction = r.u8()? as i32;
            let group_n = r.u8()? as u32;
            if group_n > 10 {
                return None;
            }
            Command::ControlGroup { group_n, subaction }
        }
        20 => {
            let x = r.u16()? as i16 as i32;
            let y = r.u16()? as i16 as i32;
            let target = get_unit_2(g, r.u16()? as u32);
            let target_unit_type = r.u16()?;
            let queue = r.u8()? != 0;
            Command::DefaultOrder { pos: xy(x, y), target, target_unit_type, queue }
        }
        21 => {
            let x = r.u16()? as i16 as i32;
            let y = r.u16()? as i16 as i32;
            let target = get_unit_2(g, r.u16()? as u32);
            let target_unit_type = r.u16()?;
            let order = r.u8()? as u16;
            let queue = r.u8()? != 0;
            Command::Order { order, pos: xy(x, y), target, target_unit_type, queue }
        }
        24 => Command::CancelBuildingUnit,
        25 => Command::CancelMorph,
        26 => Command::Stop { queue: r.u8()? != 0 },
        27 => Command::CarrierStop,
        28 => Command::ReaverStop,
        30 => Command::ReturnCargo { queue: r.u8()? != 0 },
        31 => Command::Train { unit_type: r.u16()? },
        32 => Command::CancelBuildQueue { slot: r.u16()? as u32 },
        33 => {
            r.u8()?;
            Command::Cloak
        }
        34 => {
            r.u8()?;
            Command::Decloak
        }
        35 => Command::Morph { unit_type: r.u16()? },
        37 => Command::Unsiege { queue: r.u8()? != 0 },
        38 => Command::Siege { queue: r.u8()? != 0 },
        39 => Command::TrainFighter,
        40 => Command::UnloadAll { queue: r.u8()? != 0 },
        41 => Command::Unload { target: get_unit_2(g, r.u16()? as u32) },
        42 => Command::MorphArchon,
        43 => Command::HoldPosition { queue: r.u8()? != 0 },
        44 => Command::Burrow { queue: r.u8()? != 0 },
        45 => {
            r.u8()?;
            Command::Unburrow
        }
        46 => Command::CancelNuke,
        47 => {
            let x = r.u16()? as i16 as i32;
            let y = r.u16()? as i16 as i32;
            Command::Liftoff { pos: xy(x, y) }
        }
        48 => Command::Research { tech: r.u8()? as u16 },
        49 => Command::CancelResearch,
        50 => Command::Upgrade { upgrade: r.u8()? as u16 },
        51 => Command::CancelUpgrade,
        52 => Command::CancelAddon,
        53 => Command::MorphBuilding { unit_type: r.u16()? },
        54 => Command::StimPack,
        87 => Command::PlayerLeave { reason: r.u8()? as i8 as i32 },
        90 => Command::MorphDarkArchon,
        // 88 minimap ping, 92 chat, 210 ext cheat: no effect on the replayed game state we model
        _ => return None,
    };
    Some((owner, c))
}
