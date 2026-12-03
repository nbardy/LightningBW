//! Flingy physics, the 36-state unit movement FSM, turn/speed upgrades.
//!
//! Wave-2 group: W2-B movement: pathfinding + flingy FSM. Every `pub fn` below mirrors one OpenBW function of the same name;
//! the doc comment gives its source lines.
//!
//! Numeric conventions (OpenBW `fixed_point`): `Fp8` is the raw `int` (24.8); `direction_t` is a raw wrapping `u8`
//! whose signed reading is `as i8`. `fp8::extend(d).abs()` is `(d as i8 as i32).abs()`; `direction_t::truncate(fp8)`
//! is `raw as u8`; `N_fp8` / `N_dir` literals are RAW values (`32_fp8` = raw 32). `fp8 * int` / `fp8 / int` act on raw.
//! Pointer comparisons of C++ (`collision_unit != next_collision_unit`) are slot comparisons (`NIL` = nullptr).

#![allow(unused_variables, unused_mut, unused_imports, clippy::too_many_arguments, clippy::needless_return)]
use crate::common as c;
use crate::enums::movement_states as ms;
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::pathfinding as pf;
use crate::types::*;

// ------------------------------------------------------------------------------------------------ local helpers
/// `a - b` for `direction_t` (wraps in 8 bits)
#[inline(always)]
fn dsub(a: Dir, b: Dir) -> Dir {
    a.wrapping_sub(b)
}
/// `fp8::extend(d).abs()` raw
#[inline(always)]
fn dabs(d: Dir) -> i32 {
    (d as i8 as i32).abs()
}
/// C++ int division; a zero divisor is UB (SIGFPE) in OpenBW, so it yields 0 here instead of trapping.
#[inline(always)]
fn idiv(a: i32, b: i32) -> i32 {
    if b == 0 { 0 } else { a.wrapping_div(b) }
}
#[inline(always)]
fn vel_dir_index(d: Dir) -> u32 {
    d as u32 // direction_index(): raw 0..255
}
#[inline(always)]
fn sp<M: Mem>(g: &GameState<'_, M>, u: ThingyId) -> Xy {
    pf::sprite_pos(g, u)
}
#[inline(always)]
fn fpos<M: Mem>(g: &GameState<'_, M>, u: FlingyId) -> Xy {
    g.get_xy(flingy::position, u)
}
#[inline(always)]
fn mflag<M: Mem>(g: &GameState<'_, M>, u: FlingyId, f: i32) -> bool {
    c::u_movement_flag(g, u, f)
}
/// `u->path` for the sites where C++ dereferences it unchecked (a null path would segfault there): flag and use slot 0
/// so the access stays inside the table.
#[inline(always)]
fn upath<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, line: u32) -> PathId {
    let p = g.get(unit::path, u);
    if p == NIL {
        g.fail(ErrorFlag::Invariant, line);
        return 0;
    }
    p
}
/// `unit_type_t::dimensions` as (from, to) = ((left, up), (right, down))
#[inline(always)]
fn dims<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> (Xy, Xy) {
    let r = c::unit_row(g, ut);
    (Xy { x: r.dim_left, y: r.dim_up }, Xy { x: r.dim_right, y: r.dim_down })
}
#[inline(always)]
fn utype<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitTypeId {
    g.get(unit::unit_type, u)
}
/// `(1 | 2)` style pathing flag edits
#[inline(always)]
fn pflags_or<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, v: i32) {
    let x = g.get(unit::pathing_flags, u);
    g.set(unit::pathing_flags, u, x | v);
}
#[inline(always)]
fn pflags_and<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, v: i32) {
    let x = g.get(unit::pathing_flags, u);
    g.set(unit::pathing_flags, u, x & v);
}
#[inline(always)]
fn mflags_or<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, v: u32) {
    let x = g.get(flingy::movement_flags, u);
    g.set(flingy::movement_flags, u, x | v);
}
#[inline(always)]
fn mflags_and<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, v: u32) {
    let x = g.get(flingy::movement_flags, u);
    g.set(flingy::movement_flags, u, x & v);
}
#[inline(always)]
fn bump_collision_counter<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let x = g.get(unit::pathing_collision_counter, u);
    if x < 255 {
        g.set(unit::pathing_collision_counter, u, x + 1);
    }
}
/// `if (counter) { if (counter > 2) counter = 2; else --counter; }`
#[inline(always)]
fn decay_collision_counter<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let x = g.get(unit::pathing_collision_counter, u);
    if x != 0 {
        if x > 2 {
            g.set(unit::pathing_collision_counter, u, 2);
        } else {
            g.set(unit::pathing_collision_counter, u, x - 1);
        }
    }
}
/// `order_queue.front().order_type->unk7`-style check used by both set_unit_move_target overloads (8587, 8601).
fn set_move_target_order_flag<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let front = g.get_at(unit::order_queue, u, 0);
    let mut unk7 = true;
    if front != NIL {
        let ot = g.get(order::order_type, front);
        unk7 = g.t.orders.at(ot as usize).unk7 != 0;
    }
    if front != NIL && !unk7 {
        c::u_set_movement_flag(g, u, 0x20);
    } else {
        c::u_unset_movement_flag(g, u, 0x20);
    }
}

/// bwgame.h:1935-1949 (15 lines). C++: `void stop_flingy(flingy_t* u)`
pub fn stop_flingy<M: Mem>(g: &mut GameState<'_, M>, u: FlingyId) {
    if mflag(g, u, 4) {
        return;
    }
    c::u_unset_movement_flag(g, u, 0x10);
    c::u_unset_movement_flag(g, u, 0x20);
    c::u_unset_movement_flag(g, u, 0x40);
    let p = fpos(g, u);
    g.set_xy(flingy::move_target_pos, u, p);
    g.set(flingy::move_target_unit, u, NIL);
    g.set_xy(flingy::next_movement_waypoint, u, p);
    if mflag(g, u, 2) && g.get(flingy::flingy_movement_type, u) == 0 {
        let d = unit_halt_distance(g, u);
        let dxy = c::direction_xy(g, g.get(flingy::next_velocity_direction, u), d);
        let ex = g.get_xy(flingy::exact_position, u);
        let t = pf::bto_xy(pf::bxy_add(ex, dxy));
        g.set_xy(flingy::move_target_pos, u, t);
        g.set_xy(flingy::next_movement_waypoint, u, t);
        if !c::unit_is_at_move_target(g, u) {
            c::u_set_movement_flag(g, u, 4);
        }
    }
}

/// bwgame.h:1969-1972 (4 lines). C++: `void set_next_target_waypoint(flingy_t* u, xy pos)`
pub fn set_next_target_waypoint<M: Mem>(g: &mut GameState<'_, M>, u: FlingyId, pos: Xy) {
    if g.get_xy(flingy::next_target_waypoint, u) == pos {
        return;
    }
    g.set_xy(flingy::next_target_waypoint, u, pos);
}

/// bwgame.h:2070-2074 (5 lines). C++: `bool is_facing_next_target_waypoint(const unit_t* u, fp8 angle = 0_fp8) const`
pub fn is_facing_next_target_waypoint<M: Mem>(g: &GameState<'_, M>, u: UnitId, angle: Fp8) -> bool {
    let ntw = g.get_xy(flingy::next_target_waypoint, u);
    if fpos(g, u) == ntw {
        return true;
    }
    let dir = c::xy_direction_2(g, pf::bxy_sub(ntw, sp(g, u)));
    if dabs(dsub(g.get(flingy::heading, u), dir)) <= angle {
        return true;
    }
    false
}

/// bwgame.h:8571-8578 (8 lines). C++: `void set_flingy_move_target(flingy_t* u, xy target_pos, unit_t* target_unit = nullptr)`
pub fn set_flingy_move_target<M: Mem>(g: &mut GameState<'_, M>, u: FlingyId, target_pos: Xy, target_unit: UnitId) {
    if g.get_xy(flingy::move_target_pos, u) == target_pos && (target_unit == NIL || g.get(flingy::move_target_unit, u) == target_unit) {
        return;
    }
    g.set_xy(flingy::move_target_pos, u, target_pos);
    g.set(flingy::move_target_unit, u, target_unit);
    g.set_xy(flingy::next_movement_waypoint, u, target_pos);
    c::u_unset_movement_flag(g, u, 4);
    c::u_set_movement_flag(g, u, 1);
}

/// bwgame.h:8580-8592 (13 lines). C++: `void set_unit_move_target(unit_t* u, xy move_target)`
pub fn set_unit_move_target<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, move_target: Xy) {
    if g.get_xy(flingy::move_target_pos, u) == move_target {
        return;
    }
    let p = g.get(unit::path, u);
    if p != NIL {
        let f = g.get(path::state_flags, p);
        g.set(path::state_flags, p, f | 1);
    }
    let move_target = c::restrict_move_target_to_valid_bounds(g, utype(g, u), move_target);
    set_flingy_move_target(g, u, move_target, NIL);
    if c::u_immovable(g, u) {
        c::u_unset_status_flag(g, u, crate::enums::unit_t::status_flag_immovable);
    }
    g.set(unit::move_target_timer, u, 15);
    set_move_target_order_flag(g, u);
}

/// bwgame.h:8594-8606 (13 lines). C++: `void set_unit_move_target(unit_t* u, unit_t* target)`
pub fn set_unit_move_target_2<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId) {
    let target_pos = sp(g, target);
    if g.get_xy(flingy::move_target_pos, u) == target_pos && g.get(flingy::move_target_unit, u) == target {
        return;
    }
    let p = g.get(unit::path, u);
    if p != NIL {
        let f = g.get(path::state_flags, p);
        g.set(path::state_flags, p, f | 1);
    }
    set_flingy_move_target(g, u, target_pos, target);
    if c::u_immovable(g, u) {
        c::u_unset_status_flag(g, u, crate::enums::unit_t::status_flag_immovable);
    }
    g.set(unit::move_target_timer, u, 15);
    set_move_target_order_flag(g, u);
}

/// bwgame.h:8608-8612 (5 lines). C++: `void set_current_velocity_direction(flingy_t* u, direction_t current_velocity_direction)`
pub fn set_current_velocity_direction<M: Mem>(g: &mut GameState<'_, M>, u: FlingyId, current_velocity_direction: Dir) {
    if g.get(flingy::current_velocity_direction, u) == current_velocity_direction {
        return;
    }
    g.set(flingy::current_velocity_direction, u, current_velocity_direction);
    let v = c::direction_xy(g, current_velocity_direction, g.get(flingy::current_speed, u));
    g.set_xy(flingy::velocity, u, v);
}

/// bwgame.h:8613-8617 (5 lines). C++: `void set_current_speed(flingy_t* u, fp8 current_speed)`
pub fn set_current_speed<M: Mem>(g: &mut GameState<'_, M>, u: FlingyId, current_speed: Fp8) {
    if g.get(flingy::current_speed, u) == current_speed {
        return;
    }
    g.set(flingy::current_speed, u, current_speed);
    let v = c::direction_xy(g, g.get(flingy::current_velocity_direction, u), current_speed);
    g.set_xy(flingy::velocity, u, v);
}

/// bwgame.h:8619-8622 (4 lines). C++: `void set_next_speed(flingy_t* u, fp8 next_speed)`
pub fn set_next_speed<M: Mem>(g: &mut GameState<'_, M>, u: FlingyId, next_speed: Fp8) {
    g.set(flingy::next_speed, u, next_speed);
    set_current_speed(g, u, next_speed);
}

/// bwgame.h:8624-8632 (9 lines). C++: `direction_t unit_turn_rate(const flingy_t* u, direction_t desired_turn) const`
pub fn unit_turn_rate<M: Mem>(g: &GameState<'_, M>, u: FlingyId, desired_turn: Dir) -> Dir {
    let mut uturn_rate = g.get(flingy::flingy_turn_rate, u) as u32; // ufp8 (as_unsigned)
    if g.get(flingy::flingy_movement_type, u) != 2 {
        uturn_rate /= 2;
    }
    let turn_rate = uturn_rate as i32; // as_signed
    let mut turn = desired_turn as i8 as i32; // fp8::extend
    if turn > turn_rate {
        turn = turn_rate;
    } else if turn < turn_rate.wrapping_neg() {
        turn = turn_rate.wrapping_neg();
    }
    turn as u8 // direction_t::truncate
}

/// bwgame.h:8634-8642 (9 lines). C++: `void set_desired_velocity_direction(flingy_t* u, direction_t desired_velocity_direction)`
pub fn set_desired_velocity_direction<M: Mem>(g: &mut GameState<'_, M>, u: FlingyId, desired_velocity_direction: Dir) {
    g.set(flingy::desired_velocity_direction, u, desired_velocity_direction);
    let nvd = g.get(flingy::next_velocity_direction, u);
    if nvd != desired_velocity_direction {
        let turn = unit_turn_rate(g, u, dsub(desired_velocity_direction, nvd));
        set_current_velocity_direction(g, u, nvd.wrapping_add(turn));
    } else {
        set_current_velocity_direction(g, u, desired_velocity_direction);
    }
}

/// bwgame.h:8644-8654 (11 lines). C++: `void update_current_velocity_direction_towards_waypoint(flingy_t* u)`
pub fn update_current_velocity_direction_towards_waypoint<M: Mem>(g: &mut GameState<'_, M>, u: FlingyId) {
    let pos = fpos(g, u);
    let nmw = g.get_xy(flingy::next_movement_waypoint, u);
    if pos != nmw {
        let d = c::xy_direction_2(g, pf::bxy_sub(nmw, pos));
        set_desired_velocity_direction(g, u, d);
    } else {
        let ntw = g.get_xy(flingy::next_target_waypoint, u);
        if pos != ntw {
            let d = c::xy_direction_2(g, pf::bxy_sub(ntw, pos));
            set_desired_velocity_direction(g, u, d);
        } else {
            let h = g.get(flingy::heading, u);
            set_desired_velocity_direction(g, u, h);
        }
    }
}

/// bwgame.h:8656-8678 (23 lines). C++: `void update_unit_heading(flingy_t* u, direction_t velocity_direction)`
pub fn update_unit_heading<M: Mem>(g: &mut GameState<'_, M>, u: FlingyId, velocity_direction: Dir) {
    g.set(flingy::next_velocity_direction, u, velocity_direction);
    if !mflag(g, u, 2) || mflag(g, u, 1) {
        let desired = g.get(flingy::desired_velocity_direction, u);
        let mut heading = g.get(flingy::heading, u);
        let mut turn = dsub(desired, heading) as i8;
        let rate = g.get(flingy::flingy_turn_rate, u);
        let t_pos = rate as u8 as i8; // direction_t::truncate(rate)
        let t_neg = rate.wrapping_neg() as u8 as i8; // direction_t::truncate(-rate); also == -truncate(rate) mod 256
        if turn > t_pos {
            turn = t_pos;
        } else if turn < t_neg {
            turn = (t_pos as u8).wrapping_neg() as i8; // -direction_t::truncate(rate)
        }
        heading = heading.wrapping_add(turn as u8);
        g.set(flingy::heading, u, heading);
        let ft = g.get(flingy::flingy_type, u);
        if ft >= 0x8d && ft <= 0xab {
            g.set(flingy::flingy_turn_rate, u, rate.wrapping_add(1));
        } else if ft >= 0xc9 && ft <= 0xce {
            g.set(flingy::flingy_turn_rate, u, rate.wrapping_add(1));
        }
        if velocity_direction == desired {
            if heading == desired {
                c::u_unset_movement_flag(g, u, 1);
            }
        }
    }
    let heading = g.get(flingy::heading, u);
    // `for (image_t* image : ptr(u->sprite->images))`
    let s = g.get(thingy::sprite, u);
    let mut i = g.get_at(sprite::images, s, 0);
    while i != NIL {
        crate::sprites_images::set_image_heading(g, i, heading);
        i = g.link_next(image::link, i);
    }
}

/// bwgame.h:8680-8747 (68 lines). C++: `void update_current_speed_towards_waypoint(flingy_t* u)`
pub fn update_current_speed_towards_waypoint<M: Mem>(g: &mut GameState<'_, M>, u: FlingyId) {
    let mt = g.get(flingy::flingy_movement_type, u);
    if mt == 0 {
        if c::unit_is_at_move_target(g, u) {
            if g.get(flingy::next_speed, u) < 192 {
                if !mflag(g, u, 0x20) && !mflag(g, u, 0x10) {
                    c::u_unset_movement_flag(g, u, 4);
                    set_current_speed(g, u, 0);
                    return;
                }
            }
        }
    } else if mt == 1 {
        if c::unit_is_at_move_target(g, u) {
            c::u_unset_movement_flag(g, u, 4);
            set_current_speed(g, u, 0);
            return;
        }
    } else if mt == 2 {
        if c::unit_is_at_move_target(g, u) {
            c::u_unset_movement_flag(g, u, 4);
            set_current_speed(g, u, 0);
        } else {
            if !mflag(g, u, 1) {
                let ns = g.get(flingy::next_speed, u);
                set_current_speed(g, u, ns);
            } else {
                let heading_error = dabs(dsub(g.get(flingy::heading, u), g.get(flingy::desired_velocity_direction, u)));
                if heading_error >= 32 {
                    if mflag(g, u, 2) {
                        c::u_unset_movement_flag(g, u, 2);
                        c::u_unset_movement_flag(g, u, 4);
                        set_current_speed(g, u, 0);
                    }
                } else {
                    let ns = g.get(flingy::next_speed, u);
                    set_current_speed(g, u, ns);
                }
            }
        }
        return;
    }
    let ns = g.get(flingy::next_speed, u);
    set_current_speed(g, u, ns);
    let d = pf::bxy_len(pf::bxy_sub(g.get_xy(flingy::next_movement_waypoint, u), fpos(g, u)));
    let mut accelerate = false;
    let cvd = g.get(flingy::current_velocity_direction, u);
    let dvd = g.get(flingy::desired_velocity_direction, u);
    if cvd == dvd {
        accelerate = true;
    } else if d >= 32 {
        accelerate = true;
    } else {
        let turn_rate = g.get(flingy::flingy_turn_rate, u);
        let diff = dabs(dsub(dvd, cvd));
        // fp8::divide_multiply(a, b, c) = a.raw / b.raw * c.raw ; `.integer_part()` = raw >> 8 ; stored as unsigned
        let a = diff.wrapping_mul(2).wrapping_add(turn_rate).wrapping_sub(1);
        let r = idiv(a, turn_rate).wrapping_mul(ns);
        let val = (r >> 8) as u32;
        if val.wrapping_mul(3) / 2 <= d as u32 {
            accelerate = true;
        }
    }
    if accelerate {
        if mt == 0 {
            if !mflag(g, u, 0x20) || g.get_xy(flingy::next_movement_waypoint, u) != g.get_xy(flingy::move_target_pos, u) {
                if !mflag(g, u, 0x10) || mflag(g, u, 0x40) {
                    let remaining_d = pf::bxy_len(pf::bxy_sub(pf::bto_fp8(g.get_xy(flingy::next_movement_waypoint, u)), g.get_xy(flingy::exact_position, u)));
                    if unit_halt_distance(g, u) >= remaining_d {
                        accelerate = false;
                    }
                }
            }
        }
    }
    let mut speed = g.get(flingy::current_speed, u);
    let acc = g.get(flingy::flingy_acceleration, u);
    if accelerate {
        speed = speed.wrapping_add(acc);
    } else {
        speed = speed.wrapping_sub(acc);
    }
    if speed < 0 {
        speed = 0;
    } else if speed > g.get(flingy::flingy_top_speed, u) {
        speed = g.get(flingy::flingy_top_speed, u);
    }
    set_current_speed(g, u, speed);
}

/// bwgame.h:8760-8774 (15 lines). C++: `void set_movement_flags(flingy_t* u, execute_movement_struct& ems)`
pub fn set_movement_flags<M: Mem>(g: &mut GameState<'_, M>, u: FlingyId, ems: &mut ExecuteMovement) {
    ems.starting_movement = false;
    ems.stopping_movement = false;
    if !c::unit_is_at_move_target(g, u) {
        if !mflag(g, u, 2) {
            if g.get(flingy::flingy_movement_type, u) != 2 || !mflag(g, u, 8) {
                c::u_set_movement_flag(g, u, 2);
            }
            if !mflag(g, u, 8) {
                ems.starting_movement = true;
            }
        }
    } else {
        if mflag(g, u, 2) {
            c::u_unset_movement_flag(g, u, 2);
            if !mflag(g, u, 8) {
                ems.stopping_movement = true;
            }
        }
    }
}

/// bwgame.h:8776-8795 (20 lines). C++: `void set_movement_values(flingy_t* u, execute_movement_struct& ems)`
pub fn set_movement_values<M: Mem>(g: &mut GameState<'_, M>, u: FlingyId, ems: &mut ExecuteMovement) {
    let cs = g.get(flingy::current_speed, u);
    ems.speed = cs;
    if !mflag(g, u, 2) || cs == 0 {
        ems.position = fpos(g, u);
        ems.exact_position = g.get_xy(flingy::exact_position, u);
    } else {
        let nmw = g.get_xy(flingy::next_movement_waypoint, u);
        let remaining_d = pf::bxy_len(pf::bxy_sub(pf::bto_fp8(nmw), g.get_xy(flingy::exact_position, u)));
        if cs >= remaining_d {
            ems.position = nmw;
            ems.exact_position = pf::bto_fp8(ems.position);
            ems.speed = remaining_d;
        } else {
            ems.exact_position = pf::bxy_add(g.get_xy(flingy::exact_position, u), g.get_xy(flingy::velocity, u));
            ems.position = pf::bto_xy(ems.exact_position);
        }
        if g.get(flingy::flingy_movement_type, u) == 2 {
            set_current_speed(g, u, 0);
        }
    }
}

/// bwgame.h:8797-8805 (9 lines). C++: `void update_unit_movement_values(flingy_t* u, execute_movement_struct& ems)`
pub fn update_unit_movement_values<M: Mem>(g: &mut GameState<'_, M>, u: FlingyId, ems: &mut ExecuteMovement) {
    #[cfg(feature = "profile")]
    let _pg = crate::prof::Sub::new(crate::prof::Subs::MoveValues);
    ems.pre_movement_flags = g.get(flingy::movement_flags, u) as i32;
    update_current_velocity_direction_towards_waypoint(g, u);
    update_current_speed_towards_waypoint(g, u);
    set_movement_flags(g, u, ems);
    set_movement_values(g, u, ems);
    ems.post_movement_flags = g.get(flingy::movement_flags, u) as i32;
    g.set(flingy::movement_flags, u, ems.pre_movement_flags as u32);
}

/// Shared tail of `UM_AtRest` / `UM_LumpWannabe` (8913-8925 / 12056-12066): apply the post flags, turn, run the anim.
fn halt_with_ems<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &ExecuteMovement) {
    g.set(flingy::movement_flags, u, ems.post_movement_flags as u32);
    let cvd = g.get(flingy::current_velocity_direction, u);
    update_unit_heading(g, u, cvd);
    let s = g.get(thingy::sprite, u);
    if ems.stopping_movement {
        if !c::s_flag(g, s, crate::enums::sprite_t::flag_iscript_nobrk) {
            crate::iscript::sprite_run_anim(g, s, crate::enums::iscript_anims::WalkingToIdle);
        }
    } else if ems.starting_movement {
        crate::iscript::sprite_run_anim(g, s, crate::enums::iscript_anims::Walking);
    }
}

/// bwgame.h:9121-9137 (17 lines). C++: `bool finish_flingy_movement(flingy_t* u, execute_movement_struct& ems)`
pub fn finish_flingy_movement<M: Mem>(g: &mut GameState<'_, M>, u: FlingyId, ems: &mut ExecuteMovement) -> bool {
    let moved = fpos(g, u) != ems.position;
    g.set(flingy::movement_flags, u, ems.post_movement_flags as u32);
    let cs = g.get(flingy::current_speed, u);
    g.set(flingy::next_speed, u, cs);
    g.set_xy(flingy::position, u, ems.position);
    g.set_xy(flingy::exact_position, u, ems.exact_position);
    let s = g.get(thingy::sprite, u);
    crate::sprites_images::move_sprite(g, s, ems.position);
    let cvd = g.get(flingy::current_velocity_direction, u);
    update_unit_heading(g, u, cvd);
    if ems.stopping_movement {
        if !c::s_flag(g, s, crate::enums::sprite_t::flag_iscript_nobrk) {
            crate::iscript::sprite_run_anim(g, s, crate::enums::iscript_anims::WalkingToIdle);
        }
    } else if ems.starting_movement {
        crate::iscript::sprite_run_anim(g, s, crate::enums::iscript_anims::Walking);
    }
    moved
}

/// bwgame.h:9139-9145 (7 lines). C++: `bool finish_unit_movement(unit_t* u, execute_movement_struct& ems)`
pub fn finish_unit_movement<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    let prev_pos = fpos(g, u);
    if !finish_flingy_movement(g, u, ems) {
        return false;
    }
    if crate::vision_fog_creep::tile_index(g, prev_pos) != crate::vision_fog_creep::tile_index(g, fpos(g, u)) {
        ems.refresh_vision = true;
    }
    crate::unit_finder::unit_finder_reinsert(g, u);
    true
}

/// bwgame.h:11024-11029 (6 lines). C++: `void reset_movement_state(unit_t* u)`
pub fn reset_movement_state<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    pf::free_path(g, u);
    g.set(unit::movement_state, u, ms::UM_Init);
    let s = g.get(thingy::sprite, u);
    if g.get(sprite::elevation_level, s) < 12 {
        pflags_or(g, u, 1);
    } else {
        pflags_and(g, u, !1);
    }
}

/// bwgame.h:11031-11060 (30 lines). C++: `bool movement_UM_Init(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_Init<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    pflags_and(g, u, !(1 | 2));
    let s = g.get(thingy::sprite, u);
    // `u->sprite->elevation_level`: a null sprite would crash C++; the `!u->sprite` test below is the guard it has
    if s != NIL && g.get(sprite::elevation_level, s) < 12 {
        pflags_or(g, u, 1);
    }
    g.set_rect(unit::terrain_no_collision_bounds, u, Rect { from: Xy { x: 0, y: 0 }, to: Xy { x: 0, y: 0 } });
    let mut next_state = ms::UM_Lump;
    if !c::ut_turret(g, utype(g, u)) && c::u_iscript_nobrk(g, u) {
        next_state = ms::UM_InitSeq;
    } else if s == NIL || c::unit_dead(g, u) {
        next_state = ms::UM_Lump;
    } else if c::u_in_bunker(g, u) {
        next_state = ms::UM_Bunker;
    } else if c::us_hidden(g, u) {
        if mflag(g, u, 2) || !c::unit_is_at_move_target(g, u) {
            crate::collision_repulse::set_unit_immovable(g, u);
            update_unit_movement_values(g, u, ems);
            finish_unit_movement(g, u, ems);
        }
        next_state = ms::UM_Hidden;
    } else if c::u_burrowed(g, u) {
        next_state = ms::UM_Lump;
    } else if c::u_can_move(g, u) {
        next_state = if g.get(unit::pathing_flags, u) & 1 != 0 { ms::UM_AtRest } else { ms::UM_Flyer };
    } else if c::u_can_turn(g, u) {
        next_state = if c::ut_turret(g, utype(g, u)) { ms::UM_Turret } else { ms::UM_BldgTurret };
    } else if g.get(unit::pathing_flags, u) & 1 != 0 && (mflag(g, u, 2) || !c::unit_is_at_move_target(g, u)) {
        next_state = ms::UM_LumpWannabe;
    }
    g.set(unit::movement_state, u, next_state);
    true
}

/// bwgame.h:11062-11121 (60 lines). C++: `bool movement_UM_AtRest(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_AtRest<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    if !c::unit_is_at_move_target(g, u) {
        decay_collision_counter(g, u);
    } else {
        g.set(unit::pathing_collision_counter, u, 0);
    }
    // `go_to_next_waypoint` lambda (11072)
    let go_to_next_waypoint = |g: &GameState<'_, M>| -> bool {
        if mflag(g, u, 4) {
            return true;
        }
        if c::unit_is_at_move_target(g, u) {
            if mflag(g, u, 2) {
                return true;
            }
            let ntw = g.get_xy(flingy::next_target_waypoint, u);
            if fpos(g, u) != ntw {
                let dir = c::xy_direction_2(g, pf::bxy_sub(ntw, fpos(g, u)));
                if g.get(flingy::heading, u) != dir {
                    return true;
                }
                if g.get(flingy::next_velocity_direction, u) != dir {
                    return true;
                }
            }
        }
        false
    };
    let mut going_to_next_waypoint = false;
    if go_to_next_waypoint(&*g) {
        going_to_next_waypoint = true;
        update_unit_movement_values(g, u, ems);
        if crate::collision_repulse::check_ground_unit_movement_unit_collision(g, u, ems) != NIL || crate::collision_repulse::check_unit_movement_terrain_collision_2(g, u, ems) {
            set_next_speed(g, u, 0);
            halt_with_ems(g, u, ems);

            let p = sp(g, u);
            set_flingy_move_target(g, u, p, NIL);
            c::stop_unit(g, u);
        } else {
            finish_unit_movement(g, u, ems);
        }
    }
    if c::u_collision(g, u) && c::u_ground_unit(g, u) {
        g.set(unit::movement_state, u, ms::UM_CheckIllegal);
        return false;
    }
    if !c::unit_is_at_move_target(g, u) && !mflag(g, u, 4) {
        g.set(unit::movement_state, u, ms::UM_StartPath);
        return true;
    }
    if !going_to_next_waypoint {
        g.set(flingy::next_speed, u, 0);
        if g.get(flingy::current_speed, u) != 0 {
            g.set(flingy::current_speed, u, 0);
            g.set_xy(flingy::velocity, u, Xy { x: 0, y: 0 });
        }
        let p = sp(g, u);
        set_next_target_waypoint(g, u, p);
        g.set(unit::movement_state, u, ms::UM_Dormant);
    }
    false
}

/// bwgame.h:11123-11173 (51 lines). C++: `bool get_unique_sided_positions_within_bounds(xy& from, xy& to, rect bounds) const`
pub fn get_unique_sided_positions_within_bounds<M: Mem>(g: &GameState<'_, M>, from: &mut Xy, to: &mut Xy, bounds: Rect) -> bool {
    let get_flags = |pos: Xy| -> i32 {
        let mut r = 0;
        if pos.y < bounds.from.y {
            r |= 8;
        }
        if pos.y > bounds.to.y {
            r |= 4;
        }
        if pos.x > bounds.to.x {
            r |= 2;
        }
        if pos.x < bounds.from.x {
            r |= 1;
        }
        r
    };

    let initial_from = *from;
    let initial_to = *to;

    let mut from_flags = get_flags(*from);
    let mut to_flags = get_flags(*to);

    loop {
        if (from_flags | to_flags) == 0 {
            return true;
        }
        if from_flags & to_flags != 0 {
            *from = initial_from;
            *to = initial_to;
            return false;
        }
        // `visit` lambda (11154): intersect the segment from-to with one bounds edge
        let visit = |flags: i32, from: Xy, to: Xy| -> Xy {
            let mut pos = Xy { x: 0, y: 0 };
            if flags & 8 != 0 {
                pos.x = from.x.wrapping_add(idiv(bounds.from.y.wrapping_sub(from.y).wrapping_mul(to.x.wrapping_sub(from.x)), to.y.wrapping_sub(from.y)));
                pos.y = bounds.from.y;
            } else if flags & 4 != 0 {
                pos.x = from.x.wrapping_add(idiv(bounds.to.y.wrapping_sub(from.y).wrapping_mul(to.x.wrapping_sub(from.x)), to.y.wrapping_sub(from.y)));
                pos.y = bounds.to.y;
            } else if flags & 2 != 0 {
                pos.x = bounds.to.x;
                pos.y = from.y.wrapping_add(idiv(bounds.to.x.wrapping_sub(from.x).wrapping_mul(to.y.wrapping_sub(from.y)), to.x.wrapping_sub(from.x)));
            } else {
                pos.x = bounds.from.x;
                pos.y = from.y.wrapping_add(idiv(bounds.from.x.wrapping_sub(from.x).wrapping_mul(to.y.wrapping_sub(from.y)), to.x.wrapping_sub(from.x)));
            }
            pos
        };
        if from_flags != 0 {
            *from = visit(from_flags, *from, *to);
            from_flags = get_flags(*from);
        } else {
            *to = visit(to_flags, *from, *to);
            to_flags = get_flags(*to);
        }
    }
}

/// Up to 4 candidate rects (`static_vector<rect, 4>`).
#[derive(Clone, Copy)]
struct Rects4 {
    r: [Rect; 4],
    n: usize,
}
/// `find_rects` lambda (11221): keep the rects that survive `get_unique_sided_positions_within_bounds`.
fn find_rects<M: Mem>(g: &GameState<'_, M>, rects: &Rects4, bounds: Rect) -> Rects4 {
    let mut out = Rects4 { r: [Rect { from: Xy { x: 0, y: 0 }, to: Xy { x: 0, y: 0 } }; 4], n: 0 };
    let mut i = 0;
    while i < rects.n {
        let mut v = rects.r[i]; // `for (auto v : rects)` copies
        if get_unique_sided_positions_within_bounds(g, &mut v.from, &mut v.to, bounds) {
            out.r[out.n] = Rect { from: v.from, to: v.to };
            out.n += 1;
        }
        i += 1;
    }
    out
}
/// `super_bb` lambda (11196)
fn super_bb<M: Mem>(g: &GameState<'_, M>, a: UnitId, b: UnitId) -> Rect {
    let mut r = c::unit_sprite_inner_bounding_box(g, a);
    let (bf, bt) = dims(g, utype(g, b));
    r.from.x = r.from.x.wrapping_sub(bt.x + 1);
    r.from.y = r.from.y.wrapping_sub(bt.y + 1);
    r.to.x = r.to.x.wrapping_add(bf.x + 1);
    r.to.y = r.to.y.wrapping_add(bf.y + 1);
    r
}
/// `direction_t + 16_dir * k` (raw wrap)
#[inline(always)]
fn dir_plus16(d: Dir, k: i32) -> Dir {
    d.wrapping_add(16i32.wrapping_mul(k) as u8)
}

/// `find_move_to` lambda (11182-11297). Leaves `move_to` as C++ does on each early `return`.
fn check_illegal_find_move_to<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, blocking_unit: UnitId, move_to: &mut Xy) {
    use crate::rng::{lcg_rand, lcg_rand_ranged};
    let mut other_unit_is_moving = false;
    let bs = g.get(unit::movement_state, blocking_unit);
    if c::u_can_move(g, blocking_unit) && (!c::unit_is_at_move_target(g, blocking_unit) || bs == ms::UM_CheckIllegal || bs == ms::UM_MoveToLegal) {
        other_unit_is_moving = true;
        if lcg_rand_ranged(g, 50, 0, 31) < 24 {
            return;
        }
    } else {
        let initial_rect = super_bb(g, blocking_unit, u);
        let mut initial_rects = Rects4 { r: [initial_rect; 4], n: 4 };
        initial_rects.r[0].to.y = initial_rect.from.y;
        initial_rects.r[1].from.x = initial_rect.to.x;
        initial_rects.r[2].from.y = initial_rect.to.y;
        initial_rects.r[3].to.x = initial_rect.from.x;

        let tnc = g.get_rect(unit::terrain_no_collision_bounds, u);
        let vec0 = find_rects(g, &initial_rects, tnc);

        let (uf, ut) = dims(g, utype(g, u));
        let mut find_bb = initial_rect;
        find_bb.from.x = find_bb.from.x.wrapping_sub(uf.x);
        find_bb.from.y = find_bb.from.y.wrapping_sub(uf.y);
        find_bb.to.x = find_bb.to.x.wrapping_add(ut.x);
        find_bb.to.y = find_bb.to.y.wrapping_add(ut.y);
        // `for (const unit_t* n : find_units_noexpand(find_bb))`: the predicate never matches, so the finder visits
        // every unit in scan order and the Cell accumulates `vec = find_rects(vec, bounds)`.
        let vec = core::cell::Cell::new(vec0);
        crate::unit_finder::find_unit_noexpand(g, find_bb, |g, n| {
            if pf::pathfinder_unit_can_collide_with(g, u, n, NIL, true) {
                let bounds = super_bb(g, n, u);
                vec.set(find_rects(g, &vec.get(), bounds));
            }
            false
        });
        let vec = vec.get();

        let upos = sp(g, u);
        let mut best_pos = upos;
        let mut best_distance = 9999;
        let mut i = 0;
        while i < vec.n {
            let v = vec.r[i];
            let mut pos = upos;
            if pos.x > v.to.x {
                pos.x = v.to.x;
            } else if pos.x < v.from.x {
                pos.x = v.from.x;
            }
            if pos.y > v.to.y {
                pos.y = v.to.y;
            } else if pos.y < v.from.y {
                pos.y = v.from.y;
            }
            let distance = pf::bxy_len(pf::bxy_sub(pos, upos));
            if distance < best_distance {
                best_distance = distance;
                best_pos = pos;
            }
            i += 1;
        }
        if best_distance != 9999 {
            if crate::collision_repulse::unit_type_can_fit_at(g, utype(g, u), best_pos) && !crate::collision_repulse::is_blocked(g, u, best_pos).0 && pf::is_reachable(g, upos, best_pos) {
                *move_to = best_pos;
                return;
            }
        }
    }
    let upos = sp(g, u);
    let r = lcg_rand_ranged(g, 50, -3, 3);
    let mut dir = dir_plus16(g.get(flingy::next_velocity_direction, u), r);
    let r = lcg_rand_ranged(g, 50, 2, 4);
    let mut length: Fp8 = ((r * 4) as u32).wrapping_shl(8) as i32;
    if !other_unit_is_moving && c::u_grounded_building(g, blocking_unit) {
        length = length.wrapping_mul(3);
    }
    *move_to = pf::bxy_add(upos, pf::bto_xy(c::direction_xy(g, dir, length)));
    if !crate::collision_repulse::is_blocked(g, u, *move_to).0 && pf::is_reachable(g, upos, *move_to) {
        return;
    }
    let mtp = g.get_xy(flingy::move_target_pos, u);
    if pf::bxy_len(pf::bxy_sub(mtp, upos)) <= 32 || lcg_rand_ranged(g, 50, 0, 31) >= 24 {
        *move_to = upos;
        let rx = lcg_rand_ranged(g, 50, -2, 2);
        move_to.x = move_to.x.wrapping_add(16i32.wrapping_mul(rx));
        let ry = lcg_rand_ranged(g, 50, -2, 2);
        move_to.y = move_to.y.wrapping_add(16i32.wrapping_mul(ry));
    } else {
        let r = lcg_rand_ranged(g, 50, -1, 1);
        dir = dir_plus16(c::xy_direction_2(g, pf::bxy_sub(mtp, upos)), r);
        let r = lcg_rand_ranged(g, 50, 0, 2);
        length = ((8 + r * 4) as u32).wrapping_shl(8) as i32;
        if !other_unit_is_moving && c::u_grounded_building(g, blocking_unit) {
            length = length.wrapping_mul(3);
        }
        *move_to = pf::bxy_add(upos, pf::bto_xy(c::direction_xy(g, dir, length)));
    }
    let bb = c::unit_inner_bounding_box(g, u, *move_to);
    if !c::is_in_inner_map_bounds(g, bb) || !pf::is_reachable(g, upos, *move_to) {
        *move_to = upos;
    } else {
        let is_blocked_r = crate::collision_repulse::is_blocked(g, u, *move_to);
        if is_blocked_r.0 {
            if is_blocked_r.1 == NIL {
                *move_to = upos;
            } else if other_unit_is_moving && !c::u_can_move(g, is_blocked_r.1) {
                *move_to = upos;
            }
        }
    }
}

/// `check_illegal` lambda (11182-11360)
fn check_illegal<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> bool {
    use crate::rng::{lcg_rand, lcg_rand_ranged};
    if !c::u_ground_unit(g, u) {
        return false;
    }
    let upos = sp(g, u);
    let (blocked, blocking_unit) = crate::collision_repulse::is_blocked(g, u, upos);
    if !blocked {
        return false;
    }
    if c::u_order_not_interruptible(g, u) || c::u_iscript_nobrk(g, u) || mflag(g, u, 8) {
        c::u_set_status_flag(g, u, crate::enums::unit_t::status_flag_collision);
        return false;
    }
    let mut move_to = upos;

    if crate::collision_repulse::unit_type_can_fit_at(g, utype(g, u), move_to) {
        if blocking_unit != NIL {
            crate::collision_repulse::check_unit_movement_terrain_collision(g, u, Xy { x: 0, y: 0 });
            check_illegal_find_move_to(g, u, blocking_unit, &mut move_to);
        }
    } else {
        let r = pf::get_region_at(g, upos);
        if pf::region_walkable(g, r) {
            let center = pf::bto_xy(pf::region_center(g, r));
            let d0 = c::xy_direction_2(g, pf::bxy_sub(center, upos));
            let rr = lcg_rand_ranged(g, 50, -2, 2);
            let dir = dir_plus16(d0, rr);
            let rr = lcg_rand_ranged(g, 50, 2, 4);
            let mut length: Fp8 = ((rr * 8) as u32).wrapping_shl(8) as i32;
            let center_length: Fp8 = (pf::bxy_len(pf::bxy_sub(center, upos)) as u32).wrapping_shl(8) as i32;
            if length > center_length.wrapping_sub(1) {
                length = center_length.wrapping_sub(1);
            }
            move_to = pf::bxy_add(upos, pf::bto_xy(c::direction_xy(g, dir, length)));
            if !pf::is_reachable(g, upos, move_to) {
                move_to = upos;
            }
        } else {
            let mut best_distance = i32::MAX;
            let mut best_region: RegionId = NIL;
            let mut last_center_pos = Xy { x: 0, y: 0 };
            let wn = pf::region_row(g, r).walkable_n;
            let mut i = 0;
            while i < wn {
                let n = pf::region_walkable_neighbor(g, r, i);
                last_center_pos = pf::bto_xy(pf::region_center(g, n));
                let distance = pf::bxy_len(pf::bxy_sub(pf::bto_xy(pf::region_center(g, n)), upos));
                if distance < best_distance {
                    best_distance = distance;
                    best_region = n;
                }
                i += 1;
            }
            if best_region != NIL {
                let mut maybe_outside = false;
                let area = pf::region_area(g, best_region);
                if upos.x + 32 < area.from.x {
                    maybe_outside = true;
                }
                if upos.x - 32 >= area.to.x {
                    maybe_outside = true;
                }
                if upos.y + 32 < area.from.y {
                    maybe_outside = true;
                }
                if upos.y - 32 >= area.to.y {
                    maybe_outside = true;
                }
                if maybe_outside {
                    // bug? seems like it should be best_region->center, not last_center_pos
                    let dir = c::xy_direction_2(g, pf::bxy_sub(last_center_pos, upos));
                    move_to = pf::bxy_add(upos, pf::bto_xy(c::direction_xy_2(g, dir, 64)));
                } else {
                    move_to = pf::pathfinder_adjust_destination(g, best_region, upos);
                    if move_to == upos {
                        move_to = pf::bxy_sub(upos, Xy { x: 0, y: 64 });
                    }
                }
            } else {
                let nn = pf::region_row(g, r).non_walkable_n;
                if nn != 0 {
                    let random_index = lcg_rand_ranged(g, 50, 0, nn as i32 - 1);
                    let n = pf::region_non_walkable_neighbor(g, r, random_index as u32);
                    let ncenter = pf::bto_xy(pf::region_center(g, n));
                    let mut length = pf::bxy_len(pf::bxy_sub(ncenter, upos));
                    if length > 64 {
                        length = 64;
                    }
                    let dir = c::xy_direction_2(g, pf::bxy_sub(ncenter, upos));
                    move_to = pf::bxy_add(upos, pf::bto_xy(c::direction_xy_2(g, dir, length)));
                }
            }
        }
    }

    move_to = c::restrict_move_target_to_valid_bounds(g, utype(g, u), move_to);
    if move_to != upos {
        pf::free_path(g, u);
        if c::unit_is_at_move_target(g, u) || g.get(flingy::movement_flags, u) & 4 != 0 {
            set_unit_move_target(g, u, move_to);
        } else {
            set_next_target_waypoint(g, u, move_to);
            if g.get_xy(flingy::next_movement_waypoint, u) != move_to {
                g.set_xy(flingy::next_movement_waypoint, u, move_to);
                c::u_set_movement_flag(g, u, 1);
            }
        }
        let p = pf::create_single_step_path(g, upos, move_to);
        g.set(unit::path, u, p);
        g.set_rect(unit::terrain_no_collision_bounds, u, Rect { from: Xy { x: 0, y: 0 }, to: Xy { x: 0, y: 0 } });
        return true;
    } else {
        c::u_set_status_flag(g, u, crate::enums::unit_t::status_flag_collision);
        return false;
    }
}

/// bwgame.h:11175-11380 (206 lines). C++: `bool movement_UM_CheckIllegal(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_CheckIllegal<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    c::u_unset_status_flag(g, u, crate::enums::unit_t::status_flag_collision);
    if check_illegal(g, u) {
        pflags_or(g, u, 2);
        g.set(unit::movement_state, u, ms::UM_MoveToLegal);
        false
    } else {
        pflags_and(g, u, !(2 | 4));
        if c::unit_is_at_move_target(g, u) || mflag(g, u, 4) {
            g.set(unit::movement_state, u, ms::UM_AtRest);
        } else {
            g.set(unit::movement_state, u, ms::UM_AnotherPath);
        }
        true
    }
}

/// bwgame.h:11382-11392 (11 lines). C++: `bool movement_UM_Dormant(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_Dormant<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    let mut rest = false;
    if c::u_collision(g, u) && c::u_ground_unit(g, u) {
        rest = true;
    }
    if !c::unit_is_at_move_target(g, u) {
        rest = true;
    }
    if fpos(g, u) != g.get_xy(flingy::next_target_waypoint, u) {
        rest = true;
    }
    if rest {
        g.set(unit::movement_state, u, ms::UM_AtRest);
        return true;
    }
    false
}

/// bwgame.h:11394-11411 (18 lines). C++: `bool movement_UM_Turret(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_Turret<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    ems.refresh_vision = false;
    let p = sp(g, u);
    set_unit_move_target(g, u, p);
    let dir_error = dsub(g.get(flingy::desired_velocity_direction, u), g.get(flingy::heading, u));
    if dir_error != 0x80 {
        // -10_dir <= dir_error <= 10_dir (signed)
        let e = dir_error as i8;
        if e >= -10 && e <= 10 {
            c::u_unset_movement_flag(g, u, 1);
        }
    }
    if c::u_status_flag(g, u, 0x2000000) {
        set_movement_flags(g, u, ems);
    } else {
        update_current_velocity_direction_towards_waypoint(g, u);
        set_movement_flags(g, u, ems);
        let cvd = g.get(flingy::current_velocity_direction, u);
        update_unit_heading(g, u, cvd);
    }
    false
}

/// bwgame.h:11413-11439 (27 lines). C++: `bool movement_UM_Flyer(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_Flyer<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    if sp(g, u) != g.get_xy(flingy::move_target_pos, u) {
        let mtp = g.get_xy(flingy::move_target_pos, u);
        let bounds = c::map_bounds(g);
        let move_target = c::restrict_unit_pos_to_bounds(g, mtp, utype(g, u), bounds);
        if move_target != mtp {
            set_flingy_move_target(g, u, move_target, NIL);
            c::u_set_status_flag(g, u, crate::enums::unit_t::status_flag_immovable);
        }
    }
    update_unit_movement_values(g, u, ems);
    let being_repulsed = crate::collision_repulse::apply_repulse_field(g, u, ems);
    let bounds = c::map_bounds(g);
    ems.position = c::restrict_unit_pos_to_bounds(g, ems.position, utype(g, u), bounds);
    finish_unit_movement(g, u, ems);
    if c::u_can_move(g, u) && !c::ut_building(g, utype(g, u)) && utype(g, u) != crate::enums::unit_types::Protoss_Interceptor {
        let fp = fpos(g, u);
        let index = crate::collision_repulse::repulse_index(g, fp);
        if index != g.get(unit::repulse_index, u) {
            crate::collision_repulse::decrement_repulse_field(g, u);
            crate::collision_repulse::increment_repulse_field(g, u);
        }
        if being_repulsed {
            let mtp = g.get_xy(flingy::move_target_pos, u);
            let p = fpos(g, u);
            if core::cmp::max(mtp.x.wrapping_sub(p.x).wrapping_abs(), mtp.y.wrapping_sub(p.y).wrapping_abs()) < 24 {
                g.set_xy(flingy::move_target_pos, u, p);
                g.set_xy(flingy::next_movement_waypoint, u, p);
            }
        }
    }
    false
}

#[inline(always)]
fn collision_bug<M: Mem>(g: &GameState<'_, M>) -> UnitId {
    g.get0(game::consider_collision_with_unit_bug)
}

/// bwgame.h:11441-11445 (5 lines). C++: `bool movement_UM_AnotherPath(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_AnotherPath<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    let mtp = g.get_xy(flingy::move_target_pos, u);
    let bug = collision_bug(g);
    if pf::unit_path_to(g, u, mtp, bug, false) {
        g.set(unit::movement_state, u, ms::UM_FollowPath);
    } else {
        g.set(unit::movement_state, u, ms::UM_FailedPath);
    }
    false
}

/// bwgame.h:11447-11463 (17 lines). C++: `bool movement_UM_StartPath(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_StartPath<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    let mtp = g.get_xy(flingy::move_target_pos, u);
    let bug = collision_bug(g);
    if pf::unit_path_to(g, u, mtp, bug, false) {
        let mut next_movement_state = ms::UM_FollowPath;
        let uaf = g.get(unit::user_action_flags, u);
        if uaf & 2 != 0 {
            g.set(unit::user_action_flags, u, uaf & !2);
            if g.get(flingy::flingy_movement_type, u) == 2 {
                let p = upath(g, u, 11454);
                let d = crate::rng::lcg_rand_ranged(g, 51, 0, 2);
                g.set(path::delay, p, d);
                next_movement_state = ms::UM_UIOrderDelay;
            }
        }
        g.set(unit::movement_state, u, next_movement_state);
        true
    } else {
        g.set(unit::movement_state, u, ms::UM_FailedPath);
        false
    }
}

/// bwgame.h:11465-11528 (64 lines). C++: `bool movement_UM_FollowPath(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_FollowPath<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    if pf::unit_update_path_movement_state(g, u, true) {
        return true;
    }
    let mtp = g.get_xy(flingy::move_target_pos, u);
    let bug = collision_bug(g);
    if !pf::unit_path_to(g, u, mtp, bug, false) {
        g.set(unit::movement_state, u, ms::UM_AnotherPath);
        return true;
    }
    let mut speed = g.get(flingy::next_speed, u);
    update_unit_movement_values(g, u, ems);
    if g.get(flingy::flingy_movement_type, u) == 0 {
        speed = g.get(flingy::current_speed, u);
    }
    let collision_unit = crate::collision_repulse::check_ground_unit_movement_unit_collision(g, u, ems);
    if collision_unit != NIL {
        let mut fix_collision = false;
        let vel = g.get_xy(flingy::velocity, u);
        if crate::collision_repulse::check_unit_movement_terrain_collision_2(g, u, ems) {
            fix_collision = true;
        } else if vel.x < 32 && vel.y < 32 {
            fix_collision = true;
        } else if ems.speed != g.get(flingy::current_speed, u) {
            fix_collision = true;
        } else {
            let pos = ems.position;
            let exact_pos = ems.exact_position;
            let ex = g.get_xy(flingy::exact_position, u);
            ems.exact_position = pf::bxy_add(ex, Xy { x: vel.x / 2, y: vel.y / 2 });
            ems.position = pf::bto_xy(ems.exact_position);
            if crate::collision_repulse::check_unit_movement_unit_collision(g, u, ems) != NIL {
                ems.exact_position = pf::bxy_add(ex, Xy { x: vel.x / 4, y: vel.y / 4 });
                ems.position = pf::bto_xy(ems.exact_position);
                if crate::collision_repulse::check_unit_movement_unit_collision(g, u, ems) != NIL {
                    ems.position = pos;
                    ems.exact_position = exact_pos;
                    fix_collision = true;
                }
            }
        }
        if fix_collision {
            let p = upath(g, u, 11510);
            let id = c::get_unit_id(g, collision_unit);
            g.set(path::last_collision_unit, p, id);
            g.set(path::last_collision_speed, p, speed);
            g.set(unit::movement_state, u, ms::UM_FixCollision);
            return true;
        }
    } else {
        if crate::collision_repulse::check_unit_movement_terrain_collision_2(g, u, ems) {
            let p = upath(g, u, 11517);
            g.set(path::last_collision_speed, p, speed);
            g.set(unit::movement_state, u, ms::UM_FixTerrain);
            return true;
        }
    }
    if sp(g, u) != ems.position {
        decay_collision_counter(g, u);
    }
    finish_unit_movement(g, u, ems);
    if c::unit_is_at_move_target(g, u) {
        g.set(unit::movement_state, u, ms::UM_AtMoveTarget);
    } else {
        let p = g.get(unit::path, u);
        if p != NIL {
            let d = g.get(path::delay, p);
            if d != 0 {
                g.set(path::delay, p, d - 1);
            } else {
                g.set(path::delay, p, 30);
                g.set(unit::movement_state, u, ms::UM_ScoutPath);
            }
        }
    }
    false
}

/// bwgame.h:11530-11535 (6 lines). C++: `bool movement_UM_ScoutPath(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_ScoutPath<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    if pf::unit_update_path_movement_state(g, u, true) {
        return true;
    }

    g.set(unit::movement_state, u, ms::UM_FollowPath);
    true
}

/// bwgame.h:11537-11549 (13 lines). C++: `bool movement_UM_AtMoveTarget(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_AtMoveTarget<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    pf::free_path(g, u);
    let mtp = g.get_xy(flingy::move_target_pos, u);
    if g.get_xy(flingy::next_movement_waypoint, u) != mtp {
        g.set_xy(flingy::next_movement_waypoint, u, mtp);
    }
    if !c::u_ground_unit(g, u) || mflag(g, u, 4) {
        g.set(unit::movement_state, u, ms::UM_AtRest);
    } else {
        g.set(unit::movement_state, u, ms::UM_CheckIllegal);
    }
    true
}

/// bwgame.h:11551-11561 (11 lines). C++: `bool movement_UM_NewMoveTarget(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_NewMoveTarget<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    let p = upath(g, u, 11552);
    let f = g.get(path::state_flags, p);
    g.set(path::state_flags, p, f & !1);
    if !pf::unit_update_path_movement_state(g, u, true) {
        pf::free_path(g, u);
        g.set(unit::movement_state, u, ms::UM_Repath);
    }
    true
}

/// bwgame.h:11563-11574 (12 lines). C++: `bool movement_UM_Repath(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_Repath<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    let mut collision_unit = collision_bug(g);
    let p = g.get(unit::path, u);
    if p != NIL {
        let id = g.get(path::last_collision_unit, p);
        collision_unit = c::get_unit_2(g, id as u32);
        pf::free_path(g, u);
    }
    g.set0(game::consider_collision_with_unit_bug, NIL);
    let mtp = g.get_xy(flingy::move_target_pos, u);
    if pf::unit_path_to(g, u, mtp, collision_unit, false) {
        g.set(unit::movement_state, u, ms::UM_FollowPath);
    } else {
        g.set(unit::movement_state, u, ms::UM_FailedPath);
    }
    true
}

/// bwgame.h:11576-11584 (9 lines). C++: `bool movement_UM_UIOrderDelay(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_UIOrderDelay<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    if pf::unit_update_path_movement_state(g, u, true) {
        return true;
    }
    let p = upath(g, u, 11578);
    let d = g.get(path::delay, p);
    if d == 0 {
        g.set(unit::movement_state, u, ms::UM_FollowPath);
        return true;
    }
    g.set(path::delay, p, d - 1);
    false
}

/// bwgame.h:11586-11626 (41 lines). C++: `bool movement_UM_FixTerrain(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_FixTerrain<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    bump_collision_counter(g, u);
    if pf::unit_update_path_movement_state(g, u, true) {
        return true;
    }
    let p = upath(g, u, 11589);
    let lcs = g.get(path::last_collision_speed, p);
    set_next_speed(g, u, lcs);
    update_unit_movement_values(g, u, ems);
    if crate::collision_repulse::check_unit_movement_terrain_collision_2(g, u, ems) || crate::collision_repulse::check_unit_movement_unit_collision(g, u, ems) != NIL {
        crate::collision_repulse::update_unit_pathing_collision(g, u);
        let upos = sp(g, u);
        if g.get(flingy::next_velocity_direction, u) == c::xy_direction_2(g, pf::bxy_sub(g.get_xy(flingy::next_movement_waypoint, u), upos)) {
            let mut slide_free_direction: Dir = 0xff; // -1_dir
            let movement = pf::bxy_sub(ems.position, upos);
            let desired_quadrant = vel_dir_index(g.get(flingy::current_velocity_direction, u)) / 64;
            if ems.position.x != upos.x && (ems.position.y == upos.y || crate::collision_repulse::check_unit_movement_terrain_collision(g, u, Xy { x: movement.x, y: 0 })) {
                if movement.x >= 0 {
                    if desired_quadrant == 0 {
                        slide_free_direction = 0;
                    }
                    if desired_quadrant == 1 {
                        slide_free_direction = 0x80; // -128_dir
                    }
                } else {
                    if desired_quadrant == 3 {
                        slide_free_direction = 0;
                    }
                    if desired_quadrant == 2 {
                        slide_free_direction = 0x80;
                    }
                }
            } else {
                if movement.y < 0 {
                    if desired_quadrant == 0 {
                        slide_free_direction = 64;
                    }
                    if desired_quadrant == 3 {
                        slide_free_direction = 192; // -64_dir
                    }
                } else {
                    if desired_quadrant == 1 {
                        slide_free_direction = 64;
                    }
                    if desired_quadrant == 2 {
                        slide_free_direction = 192;
                    }
                }
            }
            g.set(path::slide_free_direction, p, slide_free_direction);

            g.set(unit::movement_state, u, ms::UM_TerrainSlide);
        } else {
            let cvd = g.get(flingy::current_velocity_direction, u);
            update_unit_heading(g, u, cvd);
        }
    } else {
        finish_unit_movement(g, u, ems);
        mflags_or(g, u, 1);
        g.set(unit::movement_state, u, ms::UM_FollowPath);
    }
    false
}

/// bwgame.h:11628-11633 (6 lines). C++: `bool movement_UM_FailedPath(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_FailedPath<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    g.set(unit::pathing_collision_counter, u, 10);
    crate::collision_repulse::update_unit_pathing_collision(g, u);
    g.set(unit::movement_state, u, ms::UM_RetryPath);
    false
}

/// `move` lambda of UM_TerrainSlide (11639): like `update_unit_movement_values` but with an explicit direction.
fn terrain_slide_move<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement, direction: Dir) {
    ems.pre_movement_flags = g.get(flingy::movement_flags, u) as i32;
    set_current_velocity_direction(g, u, direction);
    update_current_speed_towards_waypoint(g, u);
    set_movement_flags(g, u, ems);
    set_movement_values(g, u, ems);
    ems.post_movement_flags = g.get(flingy::movement_flags, u) as i32;
    g.set(flingy::movement_flags, u, ems.pre_movement_flags as u32);
}

/// bwgame.h:11635-11667 (33 lines). C++: `bool movement_UM_TerrainSlide(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_TerrainSlide<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    bump_collision_counter(g, u);
    if pf::unit_update_path_movement_state(g, u, true) {
        return true;
    }
    let p = upath(g, u, 11638);
    mflags_and(g, u, !1);
    let next_velocity_direction = g.get(flingy::next_velocity_direction, u);
    let sfd = g.get(path::slide_free_direction, p);
    terrain_slide_move(g, u, ems, sfd);
    mflags_or(g, u, 1);
    g.set(flingy::next_velocity_direction, u, next_velocity_direction);
    set_desired_velocity_direction(g, u, sfd);
    if crate::collision_repulse::check_unit_movement_unit_collision(g, u, ems) != NIL || crate::collision_repulse::check_unit_movement_terrain_collision_2(g, u, ems) {
        g.set(unit::movement_state, u, ms::UM_ForceMoveFree);
    } else {
        finish_unit_movement(g, u, ems);
        let next_speed = g.get(flingy::next_speed, u);
        let lcs = g.get(path::last_collision_speed, p);
        set_next_speed(g, u, lcs);
        let d = c::xy_direction_2(g, pf::bxy_sub(g.get_xy(flingy::next_movement_waypoint, u), sp(g, u)));
        terrain_slide_move(g, u, ems, d);
        set_next_speed(g, u, next_speed);
        if !crate::collision_repulse::check_unit_movement_terrain_collision_2(g, u, ems) {
            mflags_or(g, u, 1);
            g.set(unit::movement_state, u, ms::UM_FollowPath);
        }
    }
    false
}

/// bwgame.h:11669-11689 (21 lines). C++: `bool movement_UM_TurnAndStart(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_TurnAndStart<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    let mut collision_unit = collision_bug(g);
    let p = g.get(unit::path, u);
    if p != NIL {
        let id = g.get(path::last_collision_unit, p);
        collision_unit = c::get_unit_2(g, id as u32);
        pf::free_path(g, u);
        g.set0(game::consider_collision_with_unit_bug, collision_unit);
    }
    if c::unit_is_at_move_target(g, u) || g.get(flingy::movement_flags, u) & 4 != 0 {
        g.set(unit::movement_state, u, ms::UM_AtMoveTarget);
        return true;
    }
    g.set0(game::consider_collision_with_unit_bug, NIL);
    let mtp = g.get_xy(flingy::move_target_pos, u);
    if pf::unit_path_to(g, u, mtp, collision_unit, false) {
        g.set(unit::movement_state, u, ms::UM_FaceTarget);
        false
    } else {
        g.set(unit::movement_state, u, ms::UM_FailedPath);
        true
    }
}

/// bwgame.h:11691-11706 (16 lines). C++: `bool movement_UM_FaceTarget(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_FaceTarget<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    if pf::unit_update_path_movement_state(g, u, true) {
        return true;
    }
    if c::unit_is_at_move_target(g, u) || g.get(flingy::movement_flags, u) & 4 != 0 {
        g.set(unit::movement_state, u, ms::UM_AtMoveTarget);
        return true;
    }
    let d = c::xy_direction_2(g, pf::bxy_sub(g.get_xy(flingy::next_movement_waypoint, u), sp(g, u)));
    if g.get(flingy::next_velocity_direction, u) == d {
        let p = upath(g, u, 11699);
        if g.get(path::state_flags, p) & 1 != 0 {
            g.set(unit::movement_state, u, ms::UM_NewMoveTarget);
        } else {
            g.set(unit::movement_state, u, ms::UM_FollowPath);
        }
        true
    } else {
        update_unit_movement_values(g, u, ems);
        let cvd = g.get(flingy::current_velocity_direction, u);
        update_unit_heading(g, u, cvd);
        false
    }
}

/// bwgame.h:11708-11721 (14 lines). C++: `bool movement_UM_RetryPath(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_RetryPath<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    if pf::unit_update_path_movement_state(g, u, false) {
        return true;
    }
    let pcc = g.get(unit::pathing_collision_counter, u);
    if pcc < 20 {
        g.set(unit::pathing_collision_counter, u, pcc + 1);
        return false;
    }
    let mtp = g.get_xy(flingy::move_target_pos, u);
    let bug = collision_bug(g);
    if pf::unit_path_to(g, u, mtp, bug, false) {
        g.set(unit::movement_state, u, ms::UM_FollowPath);
        return true;
    }
    crate::collision_repulse::set_unit_immovable(g, u);
    g.set(unit::movement_state, u, ms::UM_AtMoveTarget);
    false
}

/// bwgame.h:11723-11727 (5 lines). C++: `bool movement_UM_InitSeq(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_InitSeq<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    if c::u_status_flag(g, u, crate::enums::unit_t::status_flag_iscript_nobrk) {
        return false;
    }
    g.set(unit::movement_state, u, ms::UM_Init);
    true
}

/// bwgame.h:11729-11739 (11 lines). C++: `bool movement_UM_ForceMoveFree(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_ForceMoveFree<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    bump_collision_counter(g, u);
    if c::unit_is_at_move_target(g, u) || mflag(g, u, 4) {
        g.set(unit::movement_state, u, ms::UM_AtMoveTarget);
        return false;
    }
    set_next_speed(g, u, 0);
    pf::free_path(g, u);
    g.set(unit::movement_state, u, ms::UM_TurnAndStart);
    true
}

/// bwgame.h:11741-11850 (110 lines). C++: `bool movement_UM_FixCollision(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_FixCollision<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    if pf::unit_update_path_movement_state(g, u, false) {
        return true;
    }
    bump_collision_counter(g, u);
    let p = upath(g, u, 11745);
    let id = g.get(path::last_collision_unit, p);
    let collision_unit = c::get_unit_2(g, id as u32);
    if collision_unit == NIL || c::us_hidden(g, collision_unit) || !crate::collision_repulse::unit_can_collide_with(g, u, collision_unit) {
        g.set(unit::movement_state, u, ms::UM_FollowPath);
        return false;
    }
    let mut slide_free_direction: Dir = 0;
    let mut state = 1;
    let mtu = g.get(flingy::move_target_unit, u);
    let mtp = g.get_xy(flingy::move_target_pos, u);
    if mtu == NIL || !crate::collision_repulse::is_intersecting(g, c::unit_sprite_bounding_box(g, c::unit_main_unit(g, u)), c::unit_sprite_bounding_box(g, mtu)) {
        if crate::collision_repulse::is_intersecting(g, c::unit_sprite_inner_bounding_box(g, collision_unit), c::unit_inner_bounding_box(g, u, mtp)) {
            if g.get(unit::pathing_collision_counter, collision_unit) >= 30 {
                state = if mtu != NIL { 3 } else { 2 };
            } else if crate::collision_repulse::is_intersecting(
                g,
                c::unit_inner_bounding_box(g, collision_unit, g.get_xy(flingy::move_target_pos, collision_unit)),
                c::unit_inner_bounding_box(g, u, mtp),
            ) {
                state = if mtu != NIL { 3 } else { 2 };
            }
        } else {
            let nmw = g.get_xy(flingy::next_movement_waypoint, u);
            if !crate::collision_repulse::is_intersecting(g, c::unit_sprite_inner_bounding_box(g, collision_unit), c::unit_inner_bounding_box(g, u, nmw)) {
                if c::u_movement_flag(g, collision_unit, 2) {
                    let index = vel_dir_index(g.get(flingy::next_velocity_direction, collision_unit));
                    match crate::collision_repulse::cardinal_direction_from_to(g, u, collision_unit) {
                        0 => {
                            if index <= 64 || index >= 192 {
                                state = 6;
                            }
                        }
                        1 => {
                            if index <= 128 {
                                state = 6;
                            }
                        }
                        2 => {
                            if index >= 64 && index <= 192 {
                                state = 6;
                            }
                        }
                        3 => {
                            if index == 0 || index >= 128 {
                                state = 6;
                            }
                        }
                        _ => {}
                    }
                    if state == 1 {
                        if g.get(unit::pathing_collision_counter, collision_unit) <= 2 {
                            if !c::unit_is_at_move_target(g, collision_unit) {
                                let cs = g.get(unit::movement_state, collision_unit);
                                if cs == ms::UM_FollowPath || cs == ms::UM_ScoutPath {
                                    state = 6;
                                } else if cs != ms::UM_WaitFree {
                                    state = 4;
                                }
                            }
                        }
                    }
                }
                if state == 1 {
                    if crate::collision_repulse::collision_get_slide_free_direction(g, u, collision_unit, &mut slide_free_direction) {
                        state = 7;
                    } else {
                        state = 5;
                    }
                }
            }
            if state == 1 {
                if g.get(unit::pathing_collision_counter, collision_unit) >= 30 {
                    state = 3;
                } else if crate::collision_repulse::is_intersecting(
                    g,
                    c::unit_inner_bounding_box(g, collision_unit, g.get_xy(flingy::move_target_pos, collision_unit)),
                    c::unit_inner_bounding_box(g, u, g.get_xy(flingy::next_movement_waypoint, u)),
                ) {
                    state = 3;
                }
            }
        }
        if state == 1 {
            let collision_dir = c::xy_direction_2(g, pf::bxy_sub(sp(g, collision_unit), sp(g, u)));
            let mut cmp_dir: Dir = 0;
            let index = vel_dir_index(g.get(flingy::next_velocity_direction, collision_unit));
            if index < 32 {
                cmp_dir = 0;
            } else if index < 96 {
                cmp_dir = 64;
            } else if index < 160 {
                cmp_dir = 0x80;
            } else if index < 224 {
                cmp_dir = 192;
            }
            if dabs(dsub(cmp_dir, collision_dir)) > 64 {
                state = 4;
            } else {
                state = 6;
            }
        }
    }
    let cf = g.get0(game::current_frame);
    if cf.wrapping_sub(g.get(path::creation_frame, p)) >= 7 || state < 3 || state > 5 {
        match state {
            1 => {
                crate::collision_repulse::set_unit_immovable(g, u);
                c::u_unset_status_flag(g, u, crate::enums::unit_t::status_flag_immovable);
                g.set(unit::movement_state, u, ms::UM_AtMoveTarget);
            }
            2 => {
                crate::collision_repulse::set_unit_immovable(g, u);
                g.set(unit::movement_state, u, ms::UM_AtMoveTarget);
            }
            3 => g.set(unit::movement_state, u, ms::UM_Repath),
            4 => g.set(unit::movement_state, u, ms::UM_RepathMovers),
            5 => {
                g.set(unit::movement_state, u, ms::UM_TurnAndStart);
                set_next_speed(g, u, 0);
            }
            6 => g.set(unit::movement_state, u, ms::UM_WaitFree),
            7 => {
                g.set(path::slide_free_direction, p, slide_free_direction);
                g.set(unit::movement_state, u, ms::UM_SlidePrep);
            }
            8 => g.set(unit::movement_state, u, ms::UM_GetFree),
            _ => {}
        }
    } else {
        crate::collision_repulse::update_unit_pathing_collision(g, u);
    }
    false
}

/// bwgame.h:11852-11879 (28 lines). C++: `bool movement_UM_WaitFree(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_WaitFree<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    bump_collision_counter(g, u);
    if pf::unit_update_path_movement_state(g, u, true) {
        return true;
    }
    let p = upath(g, u, 11855);
    let lcs = g.get(path::last_collision_speed, p);
    set_next_speed(g, u, lcs);
    update_unit_movement_values(g, u, ems);
    if crate::collision_repulse::check_unit_movement_unit_collision(g, u, ems) != NIL {
        crate::collision_repulse::update_unit_pathing_collision(g, u);
        set_next_speed(g, u, 0);
        let d = c::xy_direction_2(g, pf::bxy_sub(g.get_xy(flingy::next_movement_waypoint, u), sp(g, u)));
        if g.get(flingy::next_velocity_direction, u) != d {
            let cvd = g.get(flingy::current_velocity_direction, u);
            update_unit_heading(g, u, cvd);
        }
        if g.get(unit::pathing_collision_counter, u) >= 25 {
            if crate::rng::lcg_rand(g, 51) < 0x7fff / 2 {
                g.set(unit::movement_state, u, ms::UM_ForceMoveFree);
            } else {
                g.set(unit::movement_state, u, ms::UM_RepathMovers);
            }
        }
    } else {
        if crate::collision_repulse::check_unit_movement_terrain_collision_2(g, u, ems) {
            g.set(unit::movement_state, u, ms::UM_Repath);
        } else {
            finish_unit_movement(g, u, ems);
            g.set(unit::movement_state, u, ms::UM_FollowPath);
        }
    }
    false
}

/// bwgame.h:11881-11891 (11 lines). C++: `bool movement_UM_SlidePrep(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_SlidePrep<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    if pf::unit_update_path_movement_state(g, u, true) {
        return true;
    }
    let p = upath(g, u, 11883);
    if g.get(flingy::flingy_movement_type, u) == 0 {
        let lcs = g.get(path::last_collision_speed, p);
        if lcs >= 2 << 8 {
            g.set(path::last_collision_speed, p, lcs / 2);
        } else if lcs > 1 << 8 {
            g.set(path::last_collision_speed, p, 1 << 8);
        }
    }
    let nvd = g.get(flingy::next_velocity_direction, u);
    set_current_velocity_direction(g, u, nvd);
    let lcs = g.get(path::last_collision_speed, p);
    set_next_speed(g, u, lcs);
    g.set(unit::movement_state, u, ms::UM_SlideFree);
    true
}

/// `move` lambda of UM_SlideFree (11906)
fn slide_free_move<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) {
    ems.pre_movement_flags = g.get(flingy::movement_flags, u) as i32;
    set_movement_flags(g, u, ems);
    set_movement_values(g, u, ems);
    ems.post_movement_flags = g.get(flingy::movement_flags, u) as i32;
    g.set(flingy::movement_flags, u, ems.pre_movement_flags as u32);
}

/// bwgame.h:11893-11948 (56 lines). C++: `bool movement_UM_SlideFree(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_SlideFree<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    bump_collision_counter(g, u);
    if pf::unit_update_path_movement_state(g, u, true) {
        return true;
    }
    let p = upath(g, u, 11896);
    mflags_or(g, u, 1);
    let sfd = g.get(path::slide_free_direction, p);
    set_desired_velocity_direction(g, u, sfd);
    let cvd = g.get(flingy::current_velocity_direction, u);
    update_unit_heading(g, u, cvd);
    if g.get(flingy::flingy_movement_type, u) == 2 {
        let ts = g.get(flingy::flingy_top_speed, u);
        g.set(flingy::current_speed, u, ts);
    } else {
        update_current_speed_towards_waypoint(g, u);
    }

    let original_speed = g.get(flingy::current_speed, u);
    let original_velocity_direction = g.get(flingy::next_velocity_direction, u);
    let id = g.get(path::last_collision_unit, p);
    let collision_unit = c::get_unit_2(g, id as u32);
    let mut next_collision_unit: UnitId = NIL;
    let mut force_move_free = false;
    let mut speed = original_speed;
    while speed > 0 {
        c::u_unset_movement_flag(g, u, 1);
        let sfd = g.get(path::slide_free_direction, p);
        set_current_velocity_direction(g, u, sfd);
        set_next_speed(g, u, core::cmp::min(speed, 1 << 8));
        slide_free_move(g, u, ems);
        if crate::collision_repulse::check_unit_movement_unit_collision(g, u, ems) != NIL || crate::collision_repulse::check_unit_movement_terrain_collision_2(g, u, ems) {
            force_move_free = true;
            break;
        }
        finish_unit_movement(g, u, ems);
        g.set(flingy::next_velocity_direction, u, original_velocity_direction);
        update_current_velocity_direction_towards_waypoint(g, u);
        set_next_speed(g, u, original_speed);
        slide_free_move(g, u, ems);
        next_collision_unit = crate::collision_repulse::check_unit_movement_unit_collision(g, u, ems);
        if next_collision_unit != collision_unit {
            break;
        }
        speed = speed.wrapping_sub(1 << 8);
    }
    g.set(flingy::next_velocity_direction, u, original_velocity_direction);
    set_current_velocity_direction(g, u, original_velocity_direction);
    set_next_speed(g, u, original_speed);
    if force_move_free {
        g.set(unit::movement_state, u, ms::UM_ForceMoveFree);
        return false;
    }
    if next_collision_unit == NIL {
        c::u_set_movement_flag(g, u, 1);
        let cf = g.get0(game::current_frame);
        if cf.wrapping_sub(g.get(path::creation_frame, p)) < 150 {
            g.set(unit::movement_state, u, ms::UM_FollowPath);
        } else {
            g.set(unit::movement_state, u, ms::UM_TurnAndStart);
        }
    }
    false
}

/// bwgame.h:11950-11961 (12 lines). C++: `bool movement_UM_RepathMovers(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_RepathMovers<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    pf::free_path(g, u);
    let move_target_pos = g.get_xy(flingy::move_target_pos, u);
    let move_target_unit = g.get(flingy::move_target_unit, u);
    let bug = collision_bug(g);
    if !pf::unit_path_to(g, u, move_target_pos, bug, true) || c::u_immovable(g, u) {
        g.set_xy(flingy::move_target_pos, u, move_target_pos);
        g.set(flingy::move_target_unit, u, move_target_unit);
        g.set(unit::movement_state, u, ms::UM_TurnAndStart);
        false
    } else {
        g.set(unit::movement_state, u, ms::UM_FaceTarget);
        true
    }
}

/// bwgame.h:11963-11983 (21 lines). C++: `bool movement_UM_GetFree(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_GetFree<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    bump_collision_counter(g, u);
    if pf::unit_update_path_movement_state(g, u, true) {
        return true;
    }
    let p = upath(g, u, 11966);
    let lcs = g.get(path::last_collision_speed, p);
    set_next_speed(g, u, lcs);
    update_unit_movement_values(g, u, ems);
    let collision_unit = crate::collision_repulse::check_unit_movement_unit_collision(g, u, ems);
    if collision_unit != NIL {
        let d = c::xy_direction_2(g, pf::bxy_sub(g.get_xy(flingy::next_movement_waypoint, u), sp(g, u)));
        if g.get(flingy::next_velocity_direction, u) == d {
            pf::free_path(g, u);
        }
    } else {
        if crate::collision_repulse::check_unit_movement_terrain_collision_2(g, u, ems) {
            g.set(unit::movement_state, u, ms::UM_Repath);
        } else {
            finish_unit_movement(g, u, ems);
            g.set(unit::movement_state, u, ms::UM_FollowPath);
        }
    }
    false
}

/// bwgame.h:11985-11987 (3 lines). C++: `bool movement_UM_Lump(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_Lump<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    false
}

/// `move` lambda of UM_MoveToLegal (11997): true = give up on the path.
fn move_to_legal_move<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    if !pf::is_moving_along_path(g, u) {
        return true;
    }
    update_unit_movement_values(g, u, ems);
    if c::is_in_map_bounds(g, utype(g, u), ems.position) {
        finish_unit_movement(g, u, ems);
        false
    } else {
        let d = c::xy_direction_2(g, pf::bxy_sub(g.get_xy(flingy::next_movement_waypoint, u), sp(g, u)));
        if g.get(flingy::next_velocity_direction, u) == d {
            true
        } else {
            update_unit_movement_values(g, u, ems);
            let cvd = g.get(flingy::current_velocity_direction, u);
            update_unit_heading(g, u, cvd);
            false
        }
    }
}

/// bwgame.h:11989-12036 (48 lines). C++: `bool movement_UM_MoveToLegal(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_MoveToLegal<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    let p = g.get(unit::path, u);
    if p == NIL {
        g.set(unit::movement_state, u, ms::UM_CheckIllegal);
        return true;
    }

    if g.get(unit::pathing_flags, u) & 4 != 0 {
        pflags_and(g, u, !4);
        c::u_set_status_flag(g, u, crate::enums::unit_t::status_flag_collision);
        pf::free_path(g, u);
        g.set(unit::movement_state, u, ms::UM_AtRest);
        true
    } else {
        let pnext = g.get_xy(path::next, p);
        if g.get(path::state_flags, p) & 1 != 0 || pnext != g.get_xy(flingy::next_movement_waypoint, u) {
            g.set_xy(flingy::next_movement_waypoint, u, pnext);
        }
        if move_to_legal_move(g, u, ems) {
            pf::free_path(g, u);
            crate::collision_repulse::check_unit_collision(g, u);
            c::u_set_status_flag(g, u, crate::enums::unit_t::status_flag_collision);
            g.set(unit::movement_state, u, ms::UM_CheckIllegal);
        }
        false
    }
}

/// bwgame.h:12038-12041 (4 lines). C++: `bool movement_UM_Hidden(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_Hidden<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    ems.refresh_vision = false;
    false
}

/// bwgame.h:12043-12049 (7 lines). C++: `bool movement_UM_Bunker(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_Bunker<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    ems.refresh_vision = false;
    update_current_velocity_direction_towards_waypoint(g, u);
    set_movement_flags(g, u, ems);
    let cvd = g.get(flingy::current_velocity_direction, u);
    update_unit_heading(g, u, cvd);
    false
}

/// bwgame.h:12051-12076 (26 lines). C++: `bool movement_UM_LumpWannabe(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_LumpWannabe<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    if !c::unit_is_at_move_target(g, u) || mflag(g, u, 2) {
        update_unit_movement_values(g, u, ems);
        if crate::collision_repulse::check_ground_unit_movement_unit_collision(g, u, ems) != NIL || crate::collision_repulse::check_unit_movement_terrain_collision_2(g, u, ems) {
            set_next_speed(g, u, 0);
            halt_with_ems(g, u, ems);

            let p = sp(g, u);
            set_flingy_move_target(g, u, p, NIL);
            c::stop_unit(g, u);
        } else {
            finish_unit_movement(g, u, ems);
        }
        false
    } else {
        g.set(unit::movement_state, u, ms::UM_Lump);
        true
    }
}

/// bwgame.h:12078-12083 (6 lines). C++: `bool movement_UM_BldgTurret(unit_t* u, execute_movement_struct& ems)`
pub fn movement_UM_BldgTurret<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, ems: &mut ExecuteMovement) -> bool {
    update_current_velocity_direction_towards_waypoint(g, u);
    set_movement_flags(g, u, ems);
    let cvd = g.get(flingy::current_velocity_direction, u);
    update_unit_heading(g, u, cvd);
    false
}

/// bwgame.h:12085-12202 (118 lines). C++: `bool execute_movement(unit_t* u)`
/// One exhaustive dispatcher over `movement_states`; each arm is the handler of the same name.
/// `UM_FakeFlyer` / `UM_ScoutFree` have no case in C++ either and reach its `error("fixme: movement state")`.
pub fn execute_movement<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) -> bool {
    let mut ems = ExecuteMovement::default();
    ems.refresh_vision = g.sc.update_tiles;

    loop {
        let st = g.get(unit::movement_state, u);
        let cont = match st {
            ms::UM_Init => movement_UM_Init(g, u, &mut ems),
            ms::UM_InitSeq => movement_UM_InitSeq(g, u, &mut ems),
            ms::UM_Lump => movement_UM_Lump(g, u, &mut ems),
            ms::UM_Turret => movement_UM_Turret(g, u, &mut ems),
            ms::UM_Bunker => movement_UM_Bunker(g, u, &mut ems),
            ms::UM_BldgTurret => movement_UM_BldgTurret(g, u, &mut ems),
            ms::UM_Hidden => movement_UM_Hidden(g, u, &mut ems),
            ms::UM_Flyer => movement_UM_Flyer(g, u, &mut ems),

            ms::UM_AtRest => movement_UM_AtRest(g, u, &mut ems),
            ms::UM_Dormant => movement_UM_Dormant(g, u, &mut ems),
            ms::UM_AtMoveTarget => movement_UM_AtMoveTarget(g, u, &mut ems),
            ms::UM_CheckIllegal => movement_UM_CheckIllegal(g, u, &mut ems),
            ms::UM_MoveToLegal => movement_UM_MoveToLegal(g, u, &mut ems),
            ms::UM_LumpWannabe => movement_UM_LumpWannabe(g, u, &mut ems),
            ms::UM_FailedPath => movement_UM_FailedPath(g, u, &mut ems),
            ms::UM_RetryPath => movement_UM_RetryPath(g, u, &mut ems),
            ms::UM_StartPath => movement_UM_StartPath(g, u, &mut ems),
            ms::UM_UIOrderDelay => movement_UM_UIOrderDelay(g, u, &mut ems),
            ms::UM_TurnAndStart => movement_UM_TurnAndStart(g, u, &mut ems),
            ms::UM_FaceTarget => movement_UM_FaceTarget(g, u, &mut ems),
            ms::UM_NewMoveTarget => movement_UM_NewMoveTarget(g, u, &mut ems),
            ms::UM_AnotherPath => movement_UM_AnotherPath(g, u, &mut ems),
            ms::UM_Repath => movement_UM_Repath(g, u, &mut ems),
            ms::UM_RepathMovers => movement_UM_RepathMovers(g, u, &mut ems),
            ms::UM_FollowPath => movement_UM_FollowPath(g, u, &mut ems),
            ms::UM_ScoutPath => movement_UM_ScoutPath(g, u, &mut ems),
            ms::UM_FixCollision => movement_UM_FixCollision(g, u, &mut ems),
            ms::UM_WaitFree => movement_UM_WaitFree(g, u, &mut ems),
            ms::UM_GetFree => movement_UM_GetFree(g, u, &mut ems),
            ms::UM_SlidePrep => movement_UM_SlidePrep(g, u, &mut ems),
            ms::UM_SlideFree => movement_UM_SlideFree(g, u, &mut ems),
            ms::UM_ForceMoveFree => movement_UM_ForceMoveFree(g, u, &mut ems),
            ms::UM_FixTerrain => movement_UM_FixTerrain(g, u, &mut ems),
            ms::UM_TerrainSlide => movement_UM_TerrainSlide(g, u, &mut ems),

            _ => {
                // bwgame.h:12199 error("fixme: movement state %d")
                g.fail(ErrorFlag::Invariant, 12199);
                false
            }
        };
        if !cont {
            break;
        }
    }
    ems.refresh_vision
}

/// bwgame.h:12387-12405 (19 lines). C++: `void turn_turret(unit_t* u, direction_t turn)`
pub fn turn_turret<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, turn: Dir) {
    let sub = g.get(unit::subunit, u);
    if g.get(unit::order_target_unit, u) != NIL {
        c::u_unset_status_flag(g, u, 0x2000000);
    } else {
        if g.get(flingy::heading, u) == g.get(flingy::heading, sub) {
            c::u_set_status_flag(g, u, 0x2000000);
        }
    }
    if c::u_status_flag(g, u, 0x2000000) {
        let h = g.get(flingy::heading, sub);
        crate::unit_lifecycle::set_unit_heading(g, u, h);
    } else {
        let nvd = g.get(flingy::next_velocity_direction, u).wrapping_add(turn);
        g.set(flingy::next_velocity_direction, u, nvd);
        g.set(flingy::heading, u, nvd);
    }
    let ut = utype(g, u);
    if ut == crate::enums::unit_types::Terran_Goliath_Turret || ut == crate::enums::unit_types::Hero_Alan_Schezar_Turret {
        let sh = g.get(flingy::heading, sub);
        let diff = dsub(sh, g.get(flingy::heading, u)) as i8;
        if diff > 32 {
            g.set(flingy::heading, u, sh.wrapping_sub(32));
        } else if diff < -32 {
            g.set(flingy::heading, u, sh.wrapping_add(32));
        }
    }
}

/// bwgame.h:12407-12437 (31 lines). C++: `void update_unit_movement(unit_t* u)`
/// The C++ recurses once per subunit (`update_unit_movement(u->subunit)`) as its last statement; it is a loop here
/// (no recursion on the GPU). `iscript_unit` is set for the subunit part and restored at the end (the C++ RAII setters
/// unwind to the outermost previous value).
pub fn update_unit_movement<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let saved_iscript_unit = g.sc.iscript_unit;
    let mut cur = u;
    loop {
        let prev_velocity_direction = g.get(flingy::next_velocity_direction, cur);
        let refresh_vision = execute_movement(g, cur);
        if refresh_vision {
            crate::vision_fog_creep::refresh_unit_vision(g, cur);
        }

        let sub = g.get(unit::subunit, cur);
        if !(c::u_completed(g, cur) && sub != NIL && !c::ut_turret(g, utype(g, cur))) {
            break;
        }
        let nvd = g.get(flingy::next_velocity_direction, cur);
        turn_turret(g, sub, dsub(nvd, prev_velocity_direction));
        let ex = g.get_xy(flingy::exact_position, cur);
        g.set_xy(flingy::exact_position, sub, ex);
        let spos = pf::bto_xy(ex);
        g.set_xy(flingy::position, sub, spos);
        let ssprite = g.get(thingy::sprite, sub);
        crate::sprites_images::move_sprite(g, ssprite, spos);
        let main_image = g.get(sprite::main_image, g.get(thingy::sprite, cur));
        let off = crate::sprites_images::get_image_lo_offset(g, main_image, 2, 0, false);
        let ssprite_main = g.get(sprite::main_image, ssprite);
        crate::sprites_images::set_image_offset(g, ssprite_main, off);
        g.sc.iscript_unit = sub; // make_thingy_setter(iscript_unit, u->subunit)
        if !mflag(g, cur, 2) {
            if c::u_status_flag(g, sub, crate::enums::unit_t::status_flag_turret_walking) {
                c::u_unset_status_flag(g, sub, crate::enums::unit_t::status_flag_turret_walking);
                if c::u_can_move(g, cur) && !mflag(g, sub, 8) {
                    crate::iscript::sprite_run_anim(g, ssprite, crate::enums::iscript_anims::WalkingToIdle);
                }
            }
        } else {
            if !c::u_status_flag(g, sub, crate::enums::unit_t::status_flag_turret_walking) {
                c::u_set_status_flag(g, sub, crate::enums::unit_t::status_flag_turret_walking);
                if c::u_can_move(g, cur) && !mflag(g, sub, 8) {
                    crate::iscript::sprite_run_anim(g, ssprite, crate::enums::iscript_anims::Walking);
                }
            }
        }
        cur = sub; // update_unit_movement(u->subunit)
    }
    g.sc.iscript_unit = saved_iscript_unit;
}

/// Shared by the three `get_modified_unit_*` (13359-13398): `+1 stim, +1 speed upgrade, -1 ensnare`.
fn speed_mod<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> i32 {
    let mut m = 0;
    if g.get(unit::stim_timer, u) != 0 {
        m += 1;
    }
    if c::u_speed_upgrade(g, u) {
        m += 1;
    }
    if g.get(unit::ensnare_timer, u) != 0 {
        m -= 1;
    }
    m
}

/// bwgame.h:13359-13376 (18 lines). C++: `fp8 get_modified_unit_speed(const unit_t* u, fp8 base_speed) const`
pub fn get_modified_unit_speed<M: Mem>(g: &GameState<'_, M>, u: UnitId, base_speed: Fp8) -> Fp8 {
    let mut speed = base_speed as u32; // ufp8
    let m = speed_mod(g, u);
    if m < 0 {
        speed /= 2;
    }
    if m > 0 {
        if c::unit_is_scout(g, utype(g, u)) {
            // ufp8::integer(6) + (ufp8::integer(1) - ufp8::integer(1) / 3u)
            speed = (6u32 << 8).wrapping_add((1u32 << 8).wrapping_sub((1u32 << 8) / 3));
        } else {
            speed = speed.wrapping_add(speed / 2);
            let min_speed = (3u32 << 8).wrapping_add((1u32 << 8) / 3);
            if speed < min_speed {
                speed = min_speed;
            }
        }
    }
    speed as i32
}

/// bwgame.h:13378-13387 (10 lines). C++: `fp8 get_modified_unit_acceleration(const unit_t* u, fp8 base_acceleration) const`
pub fn get_modified_unit_acceleration<M: Mem>(g: &GameState<'_, M>, u: UnitId, base_acceleration: Fp8) -> Fp8 {
    let mut acceleration = base_acceleration as u32;
    let m = speed_mod(g, u);
    if m < 0 {
        acceleration = acceleration.wrapping_sub(acceleration / 4);
    }
    if m > 0 {
        acceleration = acceleration.wrapping_mul(2);
    }
    acceleration as i32
}

/// bwgame.h:13389-13398 (10 lines). C++: `fp8 get_modified_unit_turn_rate(const unit_t* u, fp8 base_turn_rate) const`
pub fn get_modified_unit_turn_rate<M: Mem>(g: &GameState<'_, M>, u: UnitId, base_turn_rate: Fp8) -> Fp8 {
    let mut turn_rate = base_turn_rate as u32;
    let m = speed_mod(g, u);
    if m < 0 {
        turn_rate = turn_rate.wrapping_sub(turn_rate / 4);
    }
    if m > 0 {
        turn_rate = turn_rate.wrapping_mul(2);
    }
    turn_rate as i32
}

/// bwgame.h:13416-13425 (10 lines). C++: `fp8 unit_halt_distance(const flingy_t* u) const`
pub fn unit_halt_distance<M: Mem>(g: &GameState<'_, M>, u: FlingyId) -> Fp8 {
    let speed = g.get(flingy::next_speed, u) as u32; // ufp8
    if speed == 0 {
        return 0;
    }
    if g.get(flingy::flingy_movement_type, u) != 0 {
        return 0;
    }
    let ft = g.get(flingy::flingy_type, u) as usize;
    let row = g.t.flingy.at(ft);
    let acc = g.get(flingy::flingy_acceleration, u);
    if speed == row.top_speed as u32 && acc == row.acceleration {
        row.halt_distance
    } else {
        // ufp8::multiply_divide(speed, speed, accel): 64-bit `a * b / c` (tmp_t is native), then `/ 2u`
        let c64 = acc as u32 as u64;
        let q = if c64 == 0 { 0 } else { (speed as u64).wrapping_mul(speed as u64) / c64 };
        ((q as u32) / 2) as i32
    }
}

/// bwgame.h:15342-15368 (27 lines). C++: `bool initialize_flingy(flingy_t* f, const flingy_type_t* flingy_type, xy pos, int owner, direction_t heading)`
pub fn initialize_flingy<M: Mem>(g: &mut GameState<'_, M>, f: FlingyId, flingy_type: FlingyTypeId, pos: Xy, owner: i32, heading: Dir) -> bool {
    let row = g.t.flingy.at(flingy_type as usize);
    g.set(flingy::flingy_type, f, flingy_type);
    g.set(flingy::movement_flags, f, 0);
    g.set(flingy::next_speed, f, 0);
    g.set(flingy::flingy_top_speed, f, row.top_speed);
    g.set(flingy::flingy_acceleration, f, row.acceleration);
    g.set(flingy::flingy_turn_rate, f, row.turn_rate);
    g.set(flingy::flingy_movement_type, f, row.movement_type);

    g.set_xy(flingy::position, f, pos);
    g.set_xy(flingy::exact_position, f, pf::bto_fp8(pos));

    set_flingy_move_target(g, f, pos, NIL);
    set_next_target_waypoint(g, f, pos);
    g.set(flingy::heading, f, heading);
    g.set(flingy::next_velocity_direction, f, heading);
    g.set(thingy::hp, f, 1); // 1_fp8

    let s = crate::sprites_images::create_sprite(g, row.sprite as SpriteTypeId, pos, owner);
    g.set(thingy::sprite, f, s);
    if s == NIL {
        return false;
    }
    let dir = g.get(flingy::heading, f);
    let mut i = g.get_at(sprite::images, s, 0);
    while i != NIL {
        crate::sprites_images::set_image_heading(g, i, dir);
        i = g.link_next(image::link, i);
    }

    true
}

/// bwgame.h:15370-15413 (44 lines). C++: `void update_unit_speed_upgrades(unit_t* u)`
pub fn update_unit_speed_upgrades<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    use crate::enums::unit_types as ut;
    use crate::enums::upgrade_types as up;
    let t = utype(g, u);
    let speed_upgrade = match t {
        ut::Terran_Vulture | ut::Hero_Jim_Raynor_Vulture => up::Ion_Thrusters,
        ut::Zerg_Overlord => up::Pneumatized_Carapace,
        ut::Zerg_Zergling => up::Metabolic_Boost,
        ut::Zerg_Hydralisk => up::Muscular_Augments,
        ut::Protoss_Zealot => up::Leg_Enhancements,
        ut::Protoss_Scout => up::Gravitic_Thrusters,
        ut::Protoss_Shuttle => up::Gravitic_Drive,
        ut::Protoss_Observer => up::Gravitic_Boosters,
        ut::Zerg_Ultralisk => up::Anabolic_Synthesis,
        _ => up::None,
    };
    let owner = g.get(unit::owner, u) as i32;
    let mut cooldown = false;
    if t == ut::Hero_Devouring_One {
        cooldown = true;
    }
    if t == ut::Zerg_Zergling && c::player_has_upgrade(g, owner, up::Adrenal_Glands) {
        cooldown = true;
    }
    let mut speed = false;
    let speed_upg = speed_upgrade;
    if speed_upg != up::None && c::player_has_upgrade(g, owner, speed_upg) {
        speed = true;
    }
    if t == ut::Hero_Hunter_Killer {
        speed = true;
    }
    if t == ut::Hero_Yggdrasill {
        speed = true;
    }
    if t == ut::Hero_Fenix_Zealot {
        speed = true;
    }
    if t == ut::Hero_Mojo {
        speed = true;
    }
    if t == ut::Hero_Artanis {
        speed = true;
    }
    if t == ut::Zerg_Lurker {
        speed = true;
    }
    if cooldown != c::u_cooldown_upgrade(g, u) || speed != c::u_speed_upgrade(g, u) {
        if cooldown {
            c::u_set_status_flag(g, u, crate::enums::unit_t::status_flag_cooldown_upgrade);
        }
        if speed {
            c::u_set_status_flag(g, u, crate::enums::unit_t::status_flag_speed_upgrade);
        }
        update_unit_speed(g, u);
    }
}

/// bwgame.h:15415-15450 (36 lines). C++: `void update_unit_speed(unit_t* u)`
pub fn update_unit_speed<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    if g.get(flingy::flingy_movement_type, u) == 2 {
        // ground units: top speed is the average distance the Walking animation moves in 32 steps (from iscript)
        let s = g.get(thingy::sprite, u);
        let image = g.get(sprite::main_image, s);
        if image == NIL {
            g.fail(ErrorFlag::Invariant, 15420); // error("null image")
            return;
        }
        let script_id = g.get(image::script_id, image);
        let anim = crate::enums::iscript_anims::Walking;
        let pc = g.t.iscript.entry(script_id as u32, anim as u32); // 0 when absent: `anims_pc[anim] != 0`
        if pc != 0 {
            let saved = g.sc.iscript_unit;
            g.sc.iscript_unit = u; // make_thingy_setter(iscript_unit, u)
            let mut st = IscriptState { script_id, program_counter: pc, return_address: 0, animation: anim, wait: 0 };
            let mut total_distance_moved: Fp8 = 0;
            let mut i = 0;
            while i < 32 {
                let mut distance_moved: Fp8 = 0;
                if !M::rec_iscript_execute(g, image, &mut st, true, &mut distance_moved, false) {
                    g.fail(ErrorFlag::Invariant, 15434); // error("update_unit_speed: image destroyed")
                    g.sc.iscript_unit = saved;
                    return;
                }
                // This get_modified_unit_acceleration is very out of place, and it makes the stored flingy_top_speed
                // value wrong. But BroodWar does it (bwgame.h:15437 comment).
                total_distance_moved = total_distance_moved.wrapping_add(get_modified_unit_acceleration(g, u, distance_moved));
                i += 1;
            }
            let avg_distance_moved = total_distance_moved / 32;
            g.set(flingy::flingy_top_speed, u, avg_distance_moved);
            g.sc.iscript_unit = saved;
        }
    } else {
        let row = g.t.flingy.at(g.get(flingy::flingy_type, u) as usize);
        let ts = get_modified_unit_speed(g, u, row.top_speed);
        g.set(flingy::flingy_top_speed, u, ts);
        let ac = get_modified_unit_acceleration(g, u, row.acceleration);
        g.set(flingy::flingy_acceleration, u, ac);
        let tr = get_modified_unit_turn_rate(g, u, row.turn_rate);
        g.set(flingy::flingy_turn_rate, u, tr);
    }
}
