//! Shared predicates and geometry used by every other module (flag getters, unit-type tests, bounds, atan/direction, hp helpers).
//!
//! Wave-2 group: W2-E lifecycle: units create/destroy, game_init, common helpers. Every `pub fn` below mirrors one OpenBW function of the same name;
//! the doc comment gives its source lines. Replace `todo_port!()` with the port; keep the name and the call order.

#![allow(unused_variables, unused_mut, unused_imports, clippy::too_many_arguments, clippy::needless_return)]
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::types::*;

/// bwgame.h:381-383 (3 lines). C++: `void u_set_status_flag(unit_t* u, unit_t::status_flags_t flag)`
#[inline]
pub fn u_set_status_flag<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, flag: u32) {
    let v = g.get(unit::status_flags, u); g.set(unit::status_flags, u, v | flag);
}

/// bwgame.h:384-386 (3 lines). C++: `void u_unset_status_flag(unit_t* u, unit_t::status_flags_t flag)`
#[inline]
pub fn u_unset_status_flag<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, flag: u32) {
    let v = g.get(unit::status_flags, u); g.set(unit::status_flags, u, v & !flag);
}

/// bwgame.h:388-391 (4 lines). C++: `void u_set_status_flag(unit_t* u, unit_t::status_flags_t flag, bool value)`
#[inline]
pub fn u_set_status_flag_2<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, flag: u32, value: bool) {
    let v = g.get(unit::status_flags, u); g.set(unit::status_flags, u, if value { v | flag } else { v & !flag });
}

/// bwgame.h:393-395 (3 lines). C++: `void u_set_movement_flag(flingy_t* u, int flag)`
#[inline]
pub fn u_set_movement_flag<M: Mem>(g: &mut GameState<'_, M>, u: FlingyId, flag: i32) {
    let v = g.get(flingy::movement_flags, u); g.set(flingy::movement_flags, u, v | flag as u32);
}

/// bwgame.h:396-398 (3 lines). C++: `void u_unset_movement_flag(flingy_t* u, int flag)`
#[inline]
pub fn u_unset_movement_flag<M: Mem>(g: &mut GameState<'_, M>, u: FlingyId, flag: i32) {
    let v = g.get(flingy::movement_flags, u); g.set(flingy::movement_flags, u, v & !(flag as u32));
}

/// bwgame.h:400-402 (3 lines). C++: `void i_set_flag(image_t* i, image_t::flags_t flag)`
#[inline]
pub fn i_set_flag<M: Mem>(g: &mut GameState<'_, M>, i: ImageId, flag: u32) {
    let v = g.get(image::flags, i); g.set(image::flags, i, v | flag);
}

/// bwgame.h:403-405 (3 lines). C++: `void i_unset_flag(image_t* i, image_t::flags_t flag)`
#[inline]
pub fn i_unset_flag<M: Mem>(g: &mut GameState<'_, M>, i: ImageId, flag: u32) {
    let v = g.get(image::flags, i); g.set(image::flags, i, v & !flag);
}

/// bwgame.h:406-409 (4 lines). C++: `void i_set_flag(image_t* i, image_t::flags_t flag, bool value)`
#[inline]
pub fn i_set_flag_2<M: Mem>(g: &mut GameState<'_, M>, i: ImageId, flag: u32, value: bool) {
    let v = g.get(image::flags, i); g.set(image::flags, i, if value { v | flag } else { v & !flag });
}

/// bwgame.h:411-413 (3 lines). C++: `bool ut_flag(unit_type_autocast ut, unit_type_t::flags_t flag) const`
#[inline]
pub fn ut_flag<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId, flag: u32) -> bool {
    (unit_row(g, ut).flags as u32 & flag) != 0
}

/// bwgame.h:414-416 (3 lines). C++: `bool u_status_flag(const unit_t* u, unit_t::status_flags_t flag) const`
#[inline]
pub fn u_status_flag<M: Mem>(g: &GameState<'_, M>, u: UnitId, flag: u32) -> bool {
    (g.get(unit::status_flags, u) & flag) != 0
}

/// bwgame.h:417-419 (3 lines). C++: `bool us_flag(const thingy_t* u, sprite_t::flags_t flag) const`
#[inline]
pub fn us_flag<M: Mem>(g: &GameState<'_, M>, u: ThingyId, flag: u32) -> bool {
    (g.get(sprite::flags, g.get(thingy::sprite, u)) & flag) != 0
}

/// bwgame.h:420-422 (3 lines). C++: `bool s_flag(const sprite_t* s, sprite_t::flags_t flag) const`
#[inline]
pub fn s_flag<M: Mem>(g: &GameState<'_, M>, s: SpriteId, flag: u32) -> bool {
    (g.get(sprite::flags, s) & flag) != 0
}

/// bwgame.h:423-425 (3 lines). C++: `bool u_movement_flag(const flingy_t* u, int flag) const`
#[inline]
pub fn u_movement_flag<M: Mem>(g: &GameState<'_, M>, u: FlingyId, flag: i32) -> bool {
    (g.get(flingy::movement_flags, u) & flag as u32) != 0
}

/// bwgame.h:426-428 (3 lines). C++: `bool i_flag(const image_t* i, image_t::flags_t flag) const`
#[inline]
pub fn i_flag<M: Mem>(g: &GameState<'_, M>, i: ImageId, flag: u32) -> bool {
    (g.get(image::flags, i) & flag) != 0
}

/// bwgame.h:430-432 (3 lines). C++: `bool u_completed(const unit_t* u) const`
#[inline]
pub fn u_completed<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_completed)
}

/// bwgame.h:433-435 (3 lines). C++: `bool u_in_bunker(const unit_t* u) const`
#[inline]
pub fn u_in_bunker<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_in_bunker)
}

/// bwgame.h:436-438 (3 lines). C++: `bool u_loaded(const unit_t* u) const`
#[inline]
pub fn u_loaded<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_loaded)
}

/// bwgame.h:439-441 (3 lines). C++: `bool u_immovable(const unit_t* u) const`
#[inline]
pub fn u_immovable<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_immovable)
}

/// bwgame.h:442-444 (3 lines). C++: `bool u_disabled(const unit_t* u) const`
#[inline]
pub fn u_disabled<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_disabled)
}

/// bwgame.h:445-447 (3 lines). C++: `bool u_burrowed(const unit_t* u) const`
#[inline]
pub fn u_burrowed<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_burrowed)
}

/// bwgame.h:448-450 (3 lines). C++: `bool u_can_turn(const unit_t* u) const`
#[inline]
pub fn u_can_turn<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_can_turn)
}

/// bwgame.h:451-453 (3 lines). C++: `bool u_can_move(const unit_t* u) const`
#[inline]
pub fn u_can_move<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_can_move)
}

/// bwgame.h:454-456 (3 lines). C++: `bool u_grounded_building(const unit_t* u) const`
#[inline]
pub fn u_grounded_building<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_grounded_building)
}

/// bwgame.h:457-459 (3 lines). C++: `bool u_hallucination(const unit_t* u) const`
#[inline]
pub fn u_hallucination<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_hallucination)
}

/// bwgame.h:460-462 (3 lines). C++: `bool u_lifetime_expired(const unit_t* u) const`
#[inline]
pub fn u_lifetime_expired<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_lifetime_expired)
}

/// bwgame.h:463-465 (3 lines). C++: `bool u_flying(const unit_t* u) const`
#[inline]
pub fn u_flying<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_flying)
}

/// bwgame.h:466-468 (3 lines). C++: `bool u_speed_upgrade(const unit_t* u) const`
#[inline]
pub fn u_speed_upgrade<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_speed_upgrade)
}

/// bwgame.h:469-471 (3 lines). C++: `bool u_cooldown_upgrade(const unit_t* u) const`
#[inline]
pub fn u_cooldown_upgrade<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_cooldown_upgrade)
}

/// bwgame.h:472-474 (3 lines). C++: `bool u_gathering(const unit_t* u) const`
#[inline]
pub fn u_gathering<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_gathering)
}

/// bwgame.h:475-477 (3 lines). C++: `bool u_requires_detector(const unit_t* u) const`
#[inline]
pub fn u_requires_detector<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_requires_detector)
}

/// bwgame.h:478-480 (3 lines). C++: `bool u_cloaked(const unit_t* u) const`
#[inline]
pub fn u_cloaked<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_cloaked)
}

/// bwgame.h:481-483 (3 lines). C++: `bool u_cannot_attack(const unit_t* u) const`
#[inline]
pub fn u_cannot_attack<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_cannot_attack)
}

/// bwgame.h:484-486 (3 lines). C++: `bool u_order_not_interruptible(const unit_t* u) const`
#[inline]
pub fn u_order_not_interruptible<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_order_not_interruptible)
}

/// bwgame.h:487-489 (3 lines). C++: `bool u_iscript_nobrk(const unit_t* u) const`
#[inline]
pub fn u_iscript_nobrk<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_iscript_nobrk)
}

/// bwgame.h:490-492 (3 lines). C++: `bool u_collision(const unit_t* u) const`
#[inline]
pub fn u_collision<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_collision)
}

/// bwgame.h:493-495 (3 lines). C++: `bool u_ground_unit(const unit_t* u) const`
#[inline]
pub fn u_ground_unit<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_ground_unit)
}

/// bwgame.h:496-498 (3 lines). C++: `bool u_no_collide(const unit_t* u) const`
#[inline]
pub fn u_no_collide<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_no_collide)
}

/// bwgame.h:499-501 (3 lines). C++: `bool u_invincible(const unit_t* u) const`
#[inline]
pub fn u_invincible<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_invincible)
}

/// bwgame.h:502-504 (3 lines). C++: `bool u_ready_to_attack(const unit_t* u) const`
#[inline]
pub fn u_ready_to_attack<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_ready_to_attack)
}

/// bwgame.h:505-507 (3 lines). C++: `bool u_passively_cloaked(const unit_t* u) const`
#[inline]
pub fn u_passively_cloaked<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    u_status_flag(g, u, crate::enums::unit_t::status_flag_passively_cloaked)
}

/// bwgame.h:509-511 (3 lines). C++: `bool ut_turret(unit_type_autocast ut) const`
#[inline]
pub fn ut_turret<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_turret)
}

/// bwgame.h:512-514 (3 lines). C++: `bool ut_worker(unit_type_autocast ut) const`
#[inline]
pub fn ut_worker<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_worker)
}

/// bwgame.h:515-517 (3 lines). C++: `bool ut_hero(unit_type_autocast ut) const`
#[inline]
pub fn ut_hero<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_hero)
}

/// bwgame.h:518-520 (3 lines). C++: `bool ut_building(unit_type_autocast ut) const`
#[inline]
pub fn ut_building<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_building)
}

/// bwgame.h:521-523 (3 lines). C++: `bool ut_addon(unit_type_autocast ut) const`
#[inline]
pub fn ut_addon<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_addon)
}

/// bwgame.h:524-526 (3 lines). C++: `bool ut_flyer(unit_type_autocast ut) const`
#[inline]
pub fn ut_flyer<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_flyer)
}

/// bwgame.h:527-529 (3 lines). C++: `bool ut_can_turn(unit_type_autocast ut) const`
#[inline]
pub fn ut_can_turn<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_can_turn)
}

/// bwgame.h:530-532 (3 lines). C++: `bool ut_can_move(unit_type_autocast ut) const`
#[inline]
pub fn ut_can_move<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_can_move)
}

/// bwgame.h:533-535 (3 lines). C++: `bool ut_invincible(unit_type_autocast ut) const`
#[inline]
pub fn ut_invincible<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_invincible)
}

/// bwgame.h:536-538 (3 lines). C++: `bool ut_two_units_in_one_egg(unit_type_autocast ut) const`
#[inline]
pub fn ut_two_units_in_one_egg<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_two_units_in_one_egg)
}

/// bwgame.h:539-541 (3 lines). C++: `bool ut_regens_hp(unit_type_autocast ut) const`
#[inline]
pub fn ut_regens_hp<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_regens_hp)
}

/// bwgame.h:542-544 (3 lines). C++: `bool ut_flying_building(unit_type_autocast ut) const`
#[inline]
pub fn ut_flying_building<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_flying_building)
}

/// bwgame.h:545-547 (3 lines). C++: `bool ut_requires_psionic_matrix(unit_type_autocast ut) const`
#[inline]
pub fn ut_requires_psionic_matrix<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_requires_psionic_matrix)
}

/// bwgame.h:548-550 (3 lines). C++: `bool ut_can_burrow(unit_type_autocast ut) const`
#[inline]
pub fn ut_can_burrow<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_can_burrow)
}

/// bwgame.h:551-553 (3 lines). C++: `bool ut_has_energy(unit_type_autocast ut) const`
#[inline]
pub fn ut_has_energy<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_has_energy)
}

/// bwgame.h:554-556 (3 lines). C++: `bool ut_resource_depot(unit_type_autocast ut) const`
#[inline]
pub fn ut_resource_depot<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_resource_depot)
}

/// bwgame.h:557-559 (3 lines). C++: `bool ut_resource(unit_type_autocast ut) const`
#[inline]
pub fn ut_resource<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_resource)
}

/// bwgame.h:560-562 (3 lines). C++: `bool ut_initially_cloaked(unit_type_autocast ut) const`
#[inline]
pub fn ut_initially_cloaked<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_initially_cloaked)
}

/// bwgame.h:563-565 (3 lines). C++: `bool ut_detector(unit_type_autocast ut) const`
#[inline]
pub fn ut_detector<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_detector)
}

/// bwgame.h:566-568 (3 lines). C++: `bool ut_requires_creep(unit_type_autocast ut) const`
#[inline]
pub fn ut_requires_creep<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_requires_creep)
}

/// bwgame.h:569-571 (3 lines). C++: `bool ut_mechanical(unit_type_autocast ut) const`
#[inline]
pub fn ut_mechanical<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_mechanical)
}

/// bwgame.h:572-574 (3 lines). C++: `bool ut_organic(unit_type_autocast ut) const`
#[inline]
pub fn ut_organic<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_organic)
}

/// bwgame.h:575-577 (3 lines). C++: `bool ut_robotic(unit_type_autocast ut) const`
#[inline]
pub fn ut_robotic<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_robotic)
}

/// bwgame.h:578-580 (3 lines). C++: `bool ut_powerup(unit_type_autocast ut) const`
#[inline]
pub fn ut_powerup<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut_flag(g, ut, crate::enums::unit_type_t::flag_powerup)
}

/// bwgame.h:582-584 (3 lines). C++: `bool us_hidden(const thingy_t* u) const`
#[inline]
pub fn us_hidden<M: Mem>(g: &GameState<'_, M>, u: ThingyId) -> bool {
    us_flag(g, u, crate::enums::sprite_t::flag_hidden)
}

/// bwgame.h:585-587 (3 lines). C++: `bool s_hidden(const sprite_t* u) const`
#[inline]
pub fn s_hidden<M: Mem>(g: &GameState<'_, M>, u: SpriteId) -> bool {
    s_flag(g, u, crate::enums::sprite_t::flag_hidden)
}

/// bwgame.h:626-631 (6 lines). C++: `unit_t* get_unit(size_t index) const`
pub fn get_unit<M: Mem>(g: &GameState<'_, M>, index: u32) -> UnitId {
    // bwgame.h:626-631. `index` is OpenBW's unit_t::index; ids::unit_slot maps it to our container position.
    let s = crate::ids::unit_slot(index);
    if s == NIL {
        return NIL;
    }
    if unit_dead(g, s) {
        return NIL;
    }
    s
}

/// bwgame.h:633-641 (9 lines). C++: `template<typename T> unit_t* get_unit(unit_id_t<T> id) const` (template; generic arguments become concrete ids)
pub fn get_unit_2<M: Mem>(g: &GameState<'_, M>, id: u32) -> UnitId {
    // bwgame.h:633-641 for the 16-bit `unit_id` (int_bits<T> - 11 = 5 generation bits).
    let idx = id & 0x7ff;
    if idx == 0 {
        return NIL;
    }
    let u = get_unit(g, idx - 1);
    if u == NIL {
        return NIL;
    }
    if g.get(unit::unit_id_generation, u) % (1u32 << 5) != (id >> 11) {
        return NIL;
    }
    u
}

/// bwgame.h:643-646 (4 lines). C++: `unit_id get_unit_id(const unit_t* u) const`
pub fn get_unit_id<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitIdRaw {
    if u == NIL {
        return 0;
    }
    crate::ids::unit_id(u as u32, g.get(unit::unit_id_generation, u))
}

/// bwgame.h:648-651 (4 lines). C++: `unit_id_32 get_unit_id_32(const unit_t* u) const`
pub fn get_unit_id_32<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> u32 {
    if u == NIL {
        return 0;
    }
    // unit_id_32(index + 1, generation % 2^21): generation lives above the 11 index bits
    (crate::ids::unit_index(u as u32) + 1) | ((g.get(unit::unit_id_generation, u) % (1u32 << 21)) << 11)
}

/// bwgame.h:653-659 (7 lines). C++: `bool is_in_map_bounds(const unit_type_t* unit_type, xy pos) const`
pub fn is_in_map_bounds<M: Mem>(g: &GameState<'_, M>, unit_type: UnitTypeId, pos: Xy) -> bool {
    let d = dims(g, unit_type);
    let (mw, mh) = (g.get0(game::map_width), g.get0(game::map_height));
    if pos.x.wrapping_sub(d.from.x) < 0 {
        return false;
    }
    if pos.y.wrapping_sub(d.from.y) < 0 {
        return false;
    }
    // (size_t)(int): a negative sum becomes huge, i.e. `as u32` also fails the < test
    if (pos.x.wrapping_add(d.to.x)) as u32 >= mw {
        return false;
    }
    if (pos.y.wrapping_add(d.to.y)) as u32 >= mh {
        return false;
    }
    true
}

/// bwgame.h:660-666 (7 lines). C++: `bool is_in_map_bounds(rect area) const`
pub fn is_in_map_bounds_2<M: Mem>(g: &GameState<'_, M>, area: Rect) -> bool {
    if area.from.x < 0 {
        return false;
    }
    if area.to.x as u32 > g.get0(game::map_width) {
        return false;
    }
    if area.from.y < 0 {
        return false;
    }
    if area.to.y as u32 > g.get0(game::map_height) {
        return false;
    }
    true
}

/// bwgame.h:667-673 (7 lines). C++: `bool is_in_inner_map_bounds(rect area) const`
pub fn is_in_inner_map_bounds<M: Mem>(g: &GameState<'_, M>, area: Rect) -> bool {
    if area.from.x < 0 {
        return false;
    }
    if area.to.x as u32 >= g.get0(game::map_width) {
        return false;
    }
    if area.from.y < 0 {
        return false;
    }
    if area.to.y as u32 >= g.get0(game::map_height) {
        return false;
    }
    true
}

/// bwgame.h:674-676 (3 lines). C++: `bool is_in_map_bounds(xy pos) const`
pub fn is_in_map_bounds_3<M: Mem>(g: &GameState<'_, M>, pos: Xy) -> bool {
    (pos.x as u32) < g.get0(game::map_width) && (pos.y as u32) < g.get0(game::map_height)
}

/// bwgame.h:678-684 (7 lines). C++: `bool is_in_bounds(rect area, rect bounds) const`
pub fn is_in_bounds<M: Mem>(g: &GameState<'_, M>, area: Rect, bounds: Rect) -> bool {
    if area.from.x < bounds.from.x {
        return false;
    }
    if area.to.x > bounds.to.x {
        return false;
    }
    if area.from.y < bounds.from.y {
        return false;
    }
    if area.to.y > bounds.to.y {
        return false;
    }
    true
}

/// bwgame.h:686-692 (7 lines). C++: `bool is_in_inner_bounds(rect area, rect bounds) const`
pub fn is_in_inner_bounds<M: Mem>(g: &GameState<'_, M>, area: Rect, bounds: Rect) -> bool {
    if area.from.x < bounds.from.x {
        return false;
    }
    if area.to.x >= bounds.to.x {
        return false;
    }
    if area.from.y < bounds.from.y {
        return false;
    }
    if area.to.y >= bounds.to.y {
        return false;
    }
    true
}

/// bwgame.h:694-696 (3 lines). C++: `bool is_in_bounds(xy pos, rect bounds) const`
pub fn is_in_bounds_2<M: Mem>(g: &GameState<'_, M>, pos: Xy, bounds: Rect) -> bool {
    pos.x >= bounds.from.x && pos.y >= bounds.from.y && pos.x < bounds.to.x && pos.y < bounds.to.y
}

/// bwgame.h:698-700 (3 lines). C++: `bool is_in_inner_bounds(xy pos, rect bounds) const`
pub fn is_in_inner_bounds_2<M: Mem>(g: &GameState<'_, M>, pos: Xy, bounds: Rect) -> bool {
    pos.x >= bounds.from.x && pos.y >= bounds.from.y && pos.x <= bounds.to.x && pos.y <= bounds.to.y
}

/// bwgame.h:702-704 (3 lines). C++: `rect translate_rect(rect src, xy translation) const`
pub fn translate_rect<M: Mem>(g: &GameState<'_, M>, src: Rect, translation: Xy) -> Rect {
    rect(
        src.from.x.wrapping_add(translation.x),
        src.from.y.wrapping_add(translation.y),
        src.to.x.wrapping_add(translation.x),
        src.to.y.wrapping_add(translation.y),
    )
}

/// bwgame.h:706-708 (3 lines). C++: `rect square_at(xy pos, int half_width) const`
pub fn square_at<M: Mem>(g: &GameState<'_, M>, pos: Xy, half_width: i32) -> Rect {
    rect(
        pos.x.wrapping_sub(half_width),
        pos.y.wrapping_sub(half_width),
        pos.x.wrapping_add(half_width),
        pos.y.wrapping_add(half_width),
    )
}

/// bwgame.h:710-712 (3 lines). C++: `rect unit_type_bounding_box(const unit_type_t* unit_type) const`
pub fn unit_type_bounding_box<M: Mem>(g: &GameState<'_, M>, unit_type: UnitTypeId) -> Rect {
    let d = dims(g, unit_type);
    rect(d.from.x.wrapping_neg(), d.from.y.wrapping_neg(), d.to.x.wrapping_add(1), d.to.y.wrapping_add(1))
}

/// bwgame.h:713-715 (3 lines). C++: `rect unit_type_bounding_box(const unit_type_t* unit_type, xy origin) const`
pub fn unit_type_bounding_box_2<M: Mem>(g: &GameState<'_, M>, unit_type: UnitTypeId, origin: Xy) -> Rect {
    let d = dims(g, unit_type);
    rect(
        origin.x.wrapping_sub(d.from.x),
        origin.y.wrapping_sub(d.from.y),
        origin.x.wrapping_add(d.to.x).wrapping_add(1),
        origin.y.wrapping_add(d.to.y).wrapping_add(1),
    )
}

/// bwgame.h:716-718 (3 lines). C++: `rect unit_bounding_box(const unit_t* u, xy origin) const`
pub fn unit_bounding_box<M: Mem>(g: &GameState<'_, M>, u: UnitId, origin: Xy) -> Rect {
    unit_type_bounding_box_2(g, g.get(unit::unit_type, u), origin)
}

/// bwgame.h:720-722 (3 lines). C++: `rect unit_sprite_bounding_box(const unit_t* u) const`
pub fn unit_sprite_bounding_box<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Rect {
    unit_type_bounding_box_2(g, g.get(unit::unit_type, u), sprite_pos(g, u))
}

/// bwgame.h:724-726 (3 lines). C++: `rect unit_type_inner_bounding_box(const unit_type_t* unit_type) const`
pub fn unit_type_inner_bounding_box<M: Mem>(g: &GameState<'_, M>, unit_type: UnitTypeId) -> Rect {
    let d = dims(g, unit_type);
    rect(d.from.x.wrapping_neg(), d.from.y.wrapping_neg(), d.to.x, d.to.y)
}

/// bwgame.h:727-729 (3 lines). C++: `rect unit_type_inner_bounding_box(const unit_type_t* unit_type, xy origin) const`
pub fn unit_type_inner_bounding_box_2<M: Mem>(g: &GameState<'_, M>, unit_type: UnitTypeId, origin: Xy) -> Rect {
    let d = dims(g, unit_type);
    rect(origin.x.wrapping_sub(d.from.x), origin.y.wrapping_sub(d.from.y), origin.x.wrapping_add(d.to.x), origin.y.wrapping_add(d.to.y))
}

/// bwgame.h:730-732 (3 lines). C++: `rect unit_inner_bounding_box(const unit_t* u, xy origin) const`
pub fn unit_inner_bounding_box<M: Mem>(g: &GameState<'_, M>, u: UnitId, origin: Xy) -> Rect {
    unit_type_inner_bounding_box_2(g, g.get(unit::unit_type, u), origin)
}

/// bwgame.h:734-736 (3 lines). C++: `rect unit_sprite_inner_bounding_box(const unit_t* u) const`
pub fn unit_sprite_inner_bounding_box<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Rect {
    unit_type_inner_bounding_box_2(g, g.get(unit::unit_type, u), sprite_pos(g, u))
}

/// bwgame.h:738-740 (3 lines). C++: `rect map_bounds() const`
pub fn map_bounds<M: Mem>(g: &GameState<'_, M>) -> Rect {
    rect(0, 0, g.get0(game::map_width) as i32, g.get0(game::map_height) as i32)
}

/// bwgame.h:742-749 (8 lines). C++: `xy restrict_unit_pos_to_bounds(xy pos, const unit_type_t* ut, rect bounds) const`
pub fn restrict_unit_pos_to_bounds<M: Mem>(g: &GameState<'_, M>, pos: Xy, ut: UnitTypeId, bounds: Rect) -> Xy {
    let mut pos = pos;
    let bb = unit_type_bounding_box_2(g, ut, pos);
    if bb.from.x < bounds.from.x {
        pos.x = pos.x.wrapping_sub(bb.from.x.wrapping_sub(bounds.from.x));
    } else if bb.to.x >= bounds.to.x {
        pos.x = pos.x.wrapping_sub(bb.to.x.wrapping_sub(bounds.to.x));
    }
    if bb.from.y < bounds.from.y {
        pos.y = pos.y.wrapping_sub(bb.from.y.wrapping_sub(bounds.from.y));
    } else if bb.to.y >= bounds.to.y {
        pos.y = pos.y.wrapping_sub(bb.to.y.wrapping_sub(bounds.to.y));
    }
    pos
}

/// bwgame.h:751-757 (7 lines). C++: `xy restrict_pos_to_map_bounds(xy pos) const`
pub fn restrict_pos_to_map_bounds<M: Mem>(g: &GameState<'_, M>, pos: Xy) -> Xy {
    let mut pos = pos;
    let (mw, mh) = (g.get0(game::map_width) as i32, g.get0(game::map_height) as i32);
    if pos.x < 0 {
        pos.x = 0;
    } else if pos.x >= mw {
        pos.x = mw - 1;
    }
    if pos.y < 0 {
        pos.y = 0;
    } else if pos.y >= mh {
        pos.y = mh - 1;
    }
    pos
}

/// bwgame.h:759-761 (3 lines). C++: `bool is_inner_bb_move_target_in_valid_bounds(rect bb) const`
pub fn is_inner_bb_move_target_in_valid_bounds<M: Mem>(g: &GameState<'_, M>, bb: Rect) -> bool {
    is_in_inner_bounds(g, bb, valid_move_bounds(g))
}

/// bwgame.h:763-765 (3 lines). C++: `xy restrict_move_target_to_valid_bounds(unit_type_autocast ut, xy move_target) const`
pub fn restrict_move_target_to_valid_bounds<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId, move_target: Xy) -> Xy {
    restrict_unit_pos_to_bounds(g, move_target, ut, valid_move_bounds(g))
}

/// bwgame.h:767-780 (14 lines). C++: `bool is_walkable(xy pos) const`
pub fn is_walkable<M: Mem>(g: &GameState<'_, M>, pos: Xy) -> bool {
    // bwgame.h:767-780. C++ `tile_index` throws for an off-map position; &GameState cannot flag, so it is "not walkable".
    let (tw, th) = (g.get0(game::map_tile_width), g.get0(game::map_tile_height));
    let (ux, uy) = ((pos.x as u32) / 32, (pos.y as u32) / 32);
    if ux >= tw || uy >= th {
        return false;
    }
    let index = uy * tw + ux;
    let flags = g.get_at(map::tile_flags, 0u32, index) as u32;
    if flags & crate::enums::tile_t::flag_has_creep != 0 {
        return true;
    }
    if flags & crate::enums::tile_t::flag_partially_walkable != 0 {
        let (px, py) = (pos.x as u32, pos.y as u32);
        let megatile_index = g.get_at(map::tile_mega, 0u32, index) as usize;
        let f = match g.t.map.vf4.get(megatile_index) {
            Some(e) => e[((py / 8 % 4) * 4 + px / 8 % 4) as usize] as u32,
            None => 0,
        };
        return f & crate::enums::vf4_entry::flag_walkable != 0;
    }
    if flags & crate::enums::tile_t::flag_walkable != 0 {
        return true;
    }
    false
}

/// bwgame.h:782-792 (11 lines). C++: `void tiles_flags_and(size_t offset_x, size_t offset_y, size_t width, size_t height, int flags)`
pub fn tiles_flags_and<M: Mem>(g: &mut GameState<'_, M>, offset_x: u32, offset_y: u32, width: u32, height: u32, flags: i32) {
    // bwgame.h:782-792: every error() here is an out-of-bounds mask request.
    let (tw, th) = (g.get0(game::map_tile_width), g.get0(game::map_tile_height));
    if offset_x >= tw || offset_y >= th || width > tw || offset_x + width > tw || height > th || offset_y + height > th {
        g.fail(ErrorFlag::Invariant, 782);
        return;
    }
    for y in offset_y..offset_y + height {
        for x in offset_x..offset_x + width {
            let i = x + y * tw;
            let v = g.get_at(map::tile_flags, 0u32, i);
            g.set_at(map::tile_flags, 0u32, i, v & (flags as u16));
        }
    }
}

/// bwgame.h:793-803 (11 lines). C++: `void tiles_flags_or(size_t offset_x, size_t offset_y, size_t width, size_t height, int flags)`
pub fn tiles_flags_or<M: Mem>(g: &mut GameState<'_, M>, offset_x: u32, offset_y: u32, width: u32, height: u32, flags: i32) {
    let (tw, th) = (g.get0(game::map_tile_width), g.get0(game::map_tile_height));
    if offset_x >= tw || offset_y >= th || width > tw || offset_x + width > tw || height > th || offset_y + height > th {
        g.fail(ErrorFlag::Invariant, 793);
        return;
    }
    for y in offset_y..offset_y + height {
        for x in offset_x..offset_x + width {
            let i = x + y * tw;
            let v = g.get_at(map::tile_flags, 0u32, i);
            g.set_at(map::tile_flags, 0u32, i, v | (flags as u16));
        }
    }
}

/// bwgame.h:815-820 (6 lines). C++: `int visible_hp_plus_shields(const unit_t* u) const`
pub fn visible_hp_plus_shields<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> i32 {
    let mut r: i32 = 0;
    if unit_row(g, g.get(unit::unit_type, u)).has_shield != 0 {
        r = r.wrapping_add(g.get(unit::shield_points, u) >> 8);
    }
    // hp.ceil().integer_part() == (raw + 255) >> 8
    r.wrapping_add(g.get(thingy::hp, u).wrapping_add(255) >> 8)
}

/// bwgame.h:821-826 (6 lines). C++: `int max_visible_hp(const unit_t* u) const`
pub fn max_visible_hp<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> i32 {
    let mut hp = unit_row(g, g.get(unit::unit_type, u)).hitpoints >> 8;
    if hp == 0 {
        hp = g.get(thingy::hp, u).wrapping_add(255) >> 8;
    }
    if hp == 0 {
        hp = 1;
    }
    hp
}

/// bwgame.h:827-831 (5 lines). C++: `int max_visible_hp_plus_shields(const unit_t* u) const`
pub fn max_visible_hp_plus_shields<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> i32 {
    let row = unit_row(g, g.get(unit::unit_type, u));
    let mut shields = 0i32;
    if row.has_shield != 0 {
        shields = shields.wrapping_add(row.shield_points);
    }
    max_visible_hp(g, u).wrapping_add(shields)
}

/// bwgame.h:833-839 (7 lines). C++: `auto loaded_units(const unit_t* u) const`
pub fn loaded_units<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> [UnitIdRaw; 8] {
    // The raw 16-bit unit ids; resolve each with `get_unit_2` (C++ filters out the null ones).
    let mut r = [0u16; 8];
    let mut i = 0u32;
    while i < 8 {
        r[i as usize] = g.get_at(unit::loaded_units, u, i);
        i += 1;
    }
    r
}

/// bwgame.h:841-847 (7 lines). C++: `size_t unit_space_occupied(const unit_t* u) const`
pub fn unit_space_occupied<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> u32 {
    let mut r = 0u32;
    let mut i = 0u32;
    while i < 8 {
        let nu = get_unit_2(g, g.get_at(unit::loaded_units, u, i) as u32);
        if nu != NIL {
            r = r.wrapping_add(unit_row(g, g.get(unit::unit_type, nu)).space_required as u32);
        }
        i += 1;
    }
    r
}

/// bwgame.h:926-934 (9 lines). C++: `void set_unit_hp(unit_t* u, fp8 hitpoints)`
pub fn set_unit_hp<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, hitpoints: Fp8) {
    let max = unit_row(g, g.get(unit::unit_type, u)).hitpoints;
    g.set(thingy::hp, u, if hitpoints < max { hitpoints } else { max });
    if u_completed(g, u) {
        crate::sprites_images::update_unit_damage_overlay(g, u);
        let a = get_unit_strength(g, u, false);
        g.set(unit::air_strength, u, a);
        let s = get_unit_strength(g, u, true);
        g.set(unit::ground_strength, u, s);
    }
}

/// bwgame.h:936-938 (3 lines). C++: `void set_unit_shield_points(unit_t* u, fp8 shield_points)`
pub fn set_unit_shield_points<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, shield_points: Fp8) {
    let max = unit_row(g, g.get(unit::unit_type, u)).shield_points << 8;
    g.set(unit::shield_points, u, if shield_points < max { shield_points } else { max });
}

/// bwgame.h:940-942 (3 lines). C++: `void set_unit_energy(unit_t* u, fp8 energy)`
pub fn set_unit_energy<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, energy: Fp8) {
    let max = unit_max_energy(g, u);
    g.set(unit::energy, u, if energy < max { energy } else { max });
}

/// bwgame.h:966-972 (7 lines). C++: `bool unit_is_disabled(const unit_t* u) const`
pub fn unit_is_disabled<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    if u_disabled(g, u) {
        return true;
    }
    if g.get(unit::lockdown_timer, u) != 0 {
        return true;
    }
    if g.get(unit::stasis_timer, u) != 0 {
        return true;
    }
    if g.get(unit::maelstrom_timer, u) != 0 {
        return true;
    }
    false
}

/// bwgame.h:1176-1181 (6 lines). C++: `void set_secondary_order(unit_t* u, const order_type_t* order_type)`
pub fn set_secondary_order<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, order_type: OrderTypeId) {
    if g.get(unit::secondary_order_type, u) == order_type {
        return;
    }
    g.set(unit::secondary_order_type, u, order_type);
    g.set(unit::secondary_order_state, u, 0);
    g.set(unit::current_build_unit, u, NIL);
}

/// bwgame.h:1203-1207 (5 lines). C++: `int unit_hp_percent(const unit_t* u) const`
pub fn unit_hp_percent<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> i32 {
    let max_hp = max_visible_hp(g, u);
    let hp = g.get(thingy::hp, u).wrapping_add(255) >> 8;
    hp.wrapping_mul(100).wrapping_div(max_hp)
}

/// bwgame.h:1254-1258 (5 lines). C++: `unit_t* unit_turret(const unit_t* u) const`
pub fn unit_turret<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitId {
    let s = g.get(unit::subunit, u);
    if s == NIL {
        return NIL;
    }
    if !ut_turret(g, g.get(unit::unit_type, s)) {
        return NIL;
    }
    s
}

/// bwgame.h:1260-1262 (3 lines). C++: `const unit_t* unit_main_unit(const unit_t* u) const`
pub fn unit_main_unit<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitId {
    if ut_turret(g, g.get(unit::unit_type, u)) { g.get(unit::subunit, u) } else { u }
}

/// bwgame.h:1264-1266 (3 lines). C++: `const unit_t* unit_attacking_unit(const unit_t* u) const`
pub fn unit_attacking_unit<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitId {
    let s = g.get(unit::subunit, u);
    if s != NIL && ut_turret(g, g.get(unit::unit_type, s)) { s } else { u }
}

/// bwgame.h:1268-1270 (3 lines). C++: `unit_t* unit_main_unit(unit_t* u) const`
pub fn unit_main_unit_2<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitId {
    unit_main_unit(g, u)
}

/// bwgame.h:1272-1274 (3 lines). C++: `unit_t* unit_attacking_unit(unit_t* u) const`
pub fn unit_attacking_unit_2<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitId {
    unit_attacking_unit(g, u)
}

/// bwgame.h:1276-1279 (4 lines). C++: `const weapon_type_t* unit_ground_weapon(const unit_t* u) const`
pub fn unit_ground_weapon<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> WeaponTypeId {
    let ut = g.get(unit::unit_type, u);
    if unit_is(g, ut, crate::enums::unit_types::Zerg_Lurker) && !u_burrowed(g, u) {
        return crate::enums::weapon_types::None;
    }
    unit_row(g, ut).ground_weapon as WeaponTypeId
}

/// bwgame.h:1281-1283 (3 lines). C++: `const weapon_type_t* unit_air_weapon(const unit_t* u) const`
pub fn unit_air_weapon<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> WeaponTypeId {
    unit_row(g, g.get(unit::unit_type, u)).air_weapon as WeaponTypeId
}

/// bwgame.h:1285-1289 (5 lines). C++: `const weapon_type_t* unit_or_subunit_ground_weapon(const unit_t* u) const`
pub fn unit_or_subunit_ground_weapon<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> WeaponTypeId {
    let w = unit_ground_weapon(g, u);
    let s = g.get(unit::subunit, u);
    if w != crate::enums::weapon_types::None || s == NIL {
        return w;
    }
    unit_ground_weapon(g, s)
}

/// bwgame.h:1291-1295 (5 lines). C++: `const weapon_type_t* unit_or_subunit_air_weapon(const unit_t* u) const`
pub fn unit_or_subunit_air_weapon<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> WeaponTypeId {
    let w = unit_air_weapon(g, u);
    let s = g.get(unit::subunit, u);
    if w != crate::enums::weapon_types::None || s == NIL {
        return w;
    }
    unit_air_weapon(g, s)
}

/// bwgame.h:1297-1299 (3 lines). C++: `const weapon_type_t* unit_target_weapon(const unit_t* u, const unit_t* target) const`
pub fn unit_target_weapon<M: Mem>(g: &GameState<'_, M>, u: UnitId, target: UnitId) -> WeaponTypeId {
    if u_flying(g, target) {
        unit_air_weapon(g, unit_attacking_unit(g, u))
    } else {
        unit_ground_weapon(g, unit_attacking_unit(g, u))
    }
}

/// bwgame.h:1301-1303 (3 lines). C++: `bool unit_is_carrier(unit_type_autocast ut) const`
pub fn unit_is_carrier<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut == crate::enums::unit_types::Protoss_Carrier || ut == crate::enums::unit_types::Hero_Gantrithor
}

/// bwgame.h:1305-1307 (3 lines). C++: `bool unit_is_reaver(unit_type_autocast ut) const`
pub fn unit_is_reaver<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut == crate::enums::unit_types::Protoss_Reaver || ut == crate::enums::unit_types::Hero_Warbringer
}

/// bwgame.h:1309-1311 (3 lines). C++: `bool unit_is_queen(unit_type_autocast ut) const`
pub fn unit_is_queen<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut == crate::enums::unit_types::Zerg_Queen || ut == crate::enums::unit_types::Hero_Matriarch
}

/// bwgame.h:1313-1318 (6 lines). C++: `bool unit_is_hatchery(unit_type_autocast ut) const`
pub fn unit_is_hatchery<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut == crate::enums::unit_types::Zerg_Hatchery || ut == crate::enums::unit_types::Zerg_Lair || ut == crate::enums::unit_types::Zerg_Hive
}

/// bwgame.h:1320-1324 (5 lines). C++: `bool unit_is_marine(unit_type_autocast ut) const`
pub fn unit_is_marine<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut == crate::enums::unit_types::Terran_Marine || ut == crate::enums::unit_types::Hero_Jim_Raynor_Marine
}

/// bwgame.h:1326-1330 (5 lines). C++: `bool unit_is_firebat(unit_type_autocast ut) const`
pub fn unit_is_firebat<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut == crate::enums::unit_types::Terran_Firebat || ut == crate::enums::unit_types::Hero_Gui_Montag
}

/// bwgame.h:1332-1339 (8 lines). C++: `bool unit_is_ghost(unit_type_autocast ut) const`
pub fn unit_is_ghost<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    use crate::enums::unit_types as t;
    ut == t::Terran_Ghost || ut == t::Hero_Sarah_Kerrigan || ut == t::Hero_Alexei_Stukov || ut == t::Hero_Samir_Duran || ut == t::Hero_Infested_Duran
}

/// bwgame.h:1341-1345 (5 lines). C++: `bool unit_is_wraith(unit_type_autocast ut) const`
pub fn unit_is_wraith<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut == crate::enums::unit_types::Terran_Wraith || ut == crate::enums::unit_types::Hero_Tom_Kazansky
}

/// bwgame.h:1347-1351 (5 lines). C++: `bool unit_is_map_revealer(unit_type_autocast ut) const`
pub fn unit_is_map_revealer<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut == crate::enums::unit_types::Spell_Scanner_Sweep || ut == crate::enums::unit_types::Special_Map_Revealer
}

/// bwgame.h:1353-1358 (6 lines). C++: `bool unit_is_refinery(unit_type_autocast ut) const`
pub fn unit_is_refinery<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    use crate::enums::unit_types as t;
    ut == t::Terran_Refinery || ut == t::Protoss_Assimilator || ut == t::Zerg_Extractor
}

/// bwgame.h:1360-1362 (3 lines). C++: `bool unit_is_non_flag_beacon(unit_type_autocast ut) const`
pub fn unit_is_non_flag_beacon<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut >= crate::enums::unit_types::Special_Zerg_Beacon && ut <= crate::enums::unit_types::Special_Protoss_Beacon
}

/// bwgame.h:1364-1366 (3 lines). C++: `bool unit_is_special_beacon(unit_type_autocast ut) const`
pub fn unit_is_special_beacon<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut >= crate::enums::unit_types::Special_Zerg_Beacon && ut <= crate::enums::unit_types::Special_Protoss_Flag_Beacon
}

/// bwgame.h:1368-1370 (3 lines). C++: `bool unit_is_scout(unit_type_autocast ut) const`
pub fn unit_is_scout<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    use crate::enums::unit_types as t;
    ut == t::Protoss_Scout || ut == t::Hero_Mojo || ut == t::Hero_Artanis
}

/// bwgame.h:1372-1374 (3 lines). C++: `bool unit_is_vulture(unit_type_autocast ut) const`
pub fn unit_is_vulture<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut == crate::enums::unit_types::Terran_Vulture || ut == crate::enums::unit_types::Hero_Jim_Raynor_Vulture
}

/// bwgame.h:1376-1378 (3 lines). C++: `bool unit_is_nydus(unit_type_autocast ut) const`
pub fn unit_is_nydus<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut == crate::enums::unit_types::Zerg_Nydus_Canal
}

/// bwgame.h:1380-1384 (5 lines). C++: `bool unit_is_defiler(unit_type_autocast ut) const`
pub fn unit_is_defiler<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut == crate::enums::unit_types::Zerg_Defiler || ut == crate::enums::unit_types::Hero_Unclean_One
}

/// bwgame.h:1386-1390 (5 lines). C++: `bool unit_is_ultralisk(unit_type_autocast ut) const`
pub fn unit_is_ultralisk<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut == crate::enums::unit_types::Zerg_Ultralisk || ut == crate::enums::unit_types::Hero_Torrasque
}

/// bwgame.h:1392-1396 (5 lines). C++: `bool unit_is_arbiter(unit_type_autocast ut) const`
pub fn unit_is_arbiter<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut == crate::enums::unit_types::Protoss_Arbiter || ut == crate::enums::unit_types::Hero_Danimoth
}

/// bwgame.h:1398-1403 (6 lines). C++: `bool unit_is_egg(unit_type_autocast ut) const`
pub fn unit_is_egg<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    use crate::enums::unit_types as t;
    ut == t::Zerg_Egg || ut == t::Zerg_Cocoon || ut == t::Zerg_Lurker_Egg
}

/// bwgame.h:1405-1409 (5 lines). C++: `bool unit_is_goliath(unit_type_autocast ut) const`
pub fn unit_is_goliath<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut == crate::enums::unit_types::Terran_Goliath || ut == crate::enums::unit_types::Hero_Alan_Schezar
}

/// bwgame.h:1411-1419 (9 lines). C++: `bool unit_is_critter(unit_type_autocast ut) const`
pub fn unit_is_critter<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    use crate::enums::unit_types as t;
    ut == t::Critter_Rhynadon || ut == t::Critter_Bengalaas || ut == t::Critter_Ragnasaur || ut == t::Critter_Scantid || ut == t::Critter_Kakaru || ut == t::Critter_Ursadon
}

/// bwgame.h:1421-1425 (5 lines). C++: `bool unit_is_sieged_tank(unit_type_autocast ut) const`
pub fn unit_is_sieged_tank<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut == crate::enums::unit_types::Terran_Siege_Tank_Siege_Mode || ut == crate::enums::unit_types::Hero_Edmund_Duke_Siege_Mode
}

/// bwgame.h:1427-1431 (5 lines). C++: `bool unit_is_unsieged_tank(unit_type_autocast ut) const`
pub fn unit_is_unsieged_tank<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut == crate::enums::unit_types::Terran_Siege_Tank_Tank_Mode || ut == crate::enums::unit_types::Hero_Edmund_Duke_Tank_Mode
}

/// bwgame.h:1433-1435 (3 lines). C++: `bool unit_is_tank(unit_type_autocast ut) const`
pub fn unit_is_tank<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    unit_is_sieged_tank(g, ut) || unit_is_unsieged_tank(g, ut)
}

/// bwgame.h:1437-1439 (3 lines). C++: `bool unit_is_trap(unit_type_autocast ut) const`
pub fn unit_is_trap<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut >= crate::enums::unit_types::Special_Floor_Missile_Trap && ut <= crate::enums::unit_types::Special_Right_Wall_Flame_Trap
}

/// bwgame.h:1441-1443 (3 lines). C++: `bool unit_is_zerg_building(unit_type_autocast ut) const`
pub fn unit_is_zerg_building<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut >= crate::enums::unit_types::Zerg_Infested_Command_Center && ut <= crate::enums::unit_types::Special_Cerebrate_Daggoth
}

/// bwgame.h:1445-1449 (5 lines). C++: `bool unit_is_fighter(unit_type_autocast ut) const`
pub fn unit_is_fighter<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    ut == crate::enums::unit_types::Protoss_Interceptor || ut == crate::enums::unit_types::Protoss_Scarab
}

/// bwgame.h:1587-1597 (11 lines). C++: `xy rect_difference(rect a, rect b) const`
pub fn rect_difference<M: Mem>(g: &GameState<'_, M>, a: Rect, b: Rect) -> Xy {
    let x = if a.from.x > b.to.x {
        a.from.x.wrapping_sub(b.to.x)
    } else if b.from.x > a.to.x {
        b.from.x.wrapping_sub(a.to.x)
    } else {
        0
    };
    let y = if a.from.y > b.to.y {
        a.from.y.wrapping_sub(b.to.y)
    } else if b.from.y > a.to.y {
        b.from.y.wrapping_sub(a.to.y)
    } else {
        0
    };
    xy(x, y)
}

/// bwgame.h:1599-1605 (7 lines). C++: `xy nearest_pos_in_rect(xy pos, rect area) const`
pub fn nearest_pos_in_rect<M: Mem>(g: &GameState<'_, M>, pos: Xy, area: Rect) -> Xy {
    let mut pos = pos;
    if area.from.x > pos.x {
        pos.x = area.from.x;
    } else if area.to.x < pos.x {
        pos.x = area.to.x;
    }
    if area.from.y > pos.y {
        pos.y = area.from.y;
    } else if area.to.y < pos.y {
        pos.y = area.to.y;
    }
    pos
}

/// bwgame.h:1607-1613 (7 lines). C++: `int xy_length(xy vec) const`
pub fn xy_length<M: Mem>(g: &GameState<'_, M>, vec: Xy) -> i32 {
    // unsigned arithmetic, as in C++ (`unsigned int x = std::abs(vec.x)`)
    let mut x = vec.x.unsigned_abs();
    let mut y = vec.y.unsigned_abs();
    if x < y {
        core::mem::swap(&mut x, &mut y);
    }
    if x / 4 < y {
        x = x
            .wrapping_sub(x / 16)
            .wrapping_add(y.wrapping_mul(3) / 8)
            .wrapping_sub(x / 64)
            .wrapping_add(y.wrapping_mul(3) / 256);
    }
    x as i32
}

/// bwgame.h:1615-1617 (3 lines). C++: `fp8 xy_length(xy_fp8 vec) const`
pub fn xy_length_2<M: Mem>(g: &GameState<'_, M>, vec: XyFp8) -> Fp8 {
    xy_length(g, xy(vec.x, vec.y))
}

/// bwgame.h:1619-1621 (3 lines). C++: `xy_fp8 to_xy_fp8(xy position) const`
pub fn to_xy_fp8<M: Mem>(g: &GameState<'_, M>, position: Xy) -> XyFp8 {
    xy(position.x.wrapping_shl(8), position.y.wrapping_shl(8))
}

/// bwgame.h:1622-1624 (3 lines). C++: `xy to_xy(xy_fp8 position) const`
pub fn to_xy<M: Mem>(g: &GameState<'_, M>, position: XyFp8) -> Xy {
    xy(position.x >> 8, position.y >> 8)
}

/// bwgame.h:1626-1630 (5 lines). C++: `int units_distance(const unit_t* a, const unit_t* b) const`
pub fn units_distance<M: Mem>(g: &GameState<'_, M>, a: UnitId, b: UnitId) -> i32 {
    let a_rect = unit_sprite_bounding_box(g, a);
    let b_rect = unit_sprite_bounding_box(g, b);
    xy_length(g, rect_difference(g, a_rect, b_rect))
}

/// bwgame.h:1632-1634 (3 lines). C++: `int unit_distance_to(const unit_t* u, xy pos) const`
pub fn unit_distance_to<M: Mem>(g: &GameState<'_, M>, u: UnitId, pos: Xy) -> i32 {
    let bb = unit_sprite_bounding_box(g, u);
    let n = nearest_pos_in_rect(g, pos, bb);
    xy_length(g, xy(pos.x.wrapping_sub(n.x), pos.y.wrapping_sub(n.y)))
}

/// bwgame.h:1636-1643 (8 lines). C++: `template<size_t integer_bits> direction_t atan(fixed_point<integer_bits, 8, true> x) const` (template; generic arguments become concrete ids)
pub fn atan<M: Mem>(g: &GameState<'_, M>, x: Fp8) -> Dir {
    use crate::consts::TAN_TABLE;
    let negative = x < 0;
    let x = if negative { x.wrapping_neg() } else { x };
    let uv = x as u32;
    // std::lower_bound: first index whose entry is >= uv (the last entry is UINT_MAX)
    let (mut lo, mut hi) = (0usize, 64usize);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if TAN_TABLE[mid] < uv {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let r = lo as u8;
    if negative { r.wrapping_neg() } else { r }
}

/// bwgame.h:1645-1651 (7 lines). C++: `direction_t xy_direction(xy_fp8 pos) const`
pub fn xy_direction<M: Mem>(g: &GameState<'_, M>, pos: XyFp8) -> Dir {
    if pos.x == 0 {
        return if pos.y <= 0 { 0 } else { 128 }; // 0_dir : -128_dir
    }
    // fp8 / fp8 = ((y << 8) / x) in 64 bits, truncated toward zero (util.h:677)
    let q = (((pos.y as i64) << 8) / (pos.x as i64)) as i32;
    let r = atan(g, q);
    if pos.x > 0 { r.wrapping_add(64) } else { 192u8.wrapping_add(r) } // -64_dir = 192
}

/// bwgame.h:1653-1659 (7 lines). C++: `direction_t xy_direction(xy pos) const`
pub fn xy_direction_2<M: Mem>(g: &GameState<'_, M>, pos: Xy) -> Dir {
    if pos.x == 0 {
        return if pos.y <= 0 { 0 } else { 128 };
    }
    // fp8::integer(y) / int: raw / int in 32-bit
    let q = ((pos.y as u32) << 8) as i32;
    let r = atan(g, q.wrapping_div(pos.x));
    if pos.x > 0 { 64u8.wrapping_add(r) } else { 192u8.wrapping_add(r) }
}

/// bwgame.h:1661-1663 (3 lines). C++: `xy_fp8 direction_xy(direction_t dir, fp8 length) const`
pub fn direction_xy<M: Mem>(g: &GameState<'_, M>, dir: Dir, length: Fp8) -> XyFp8 {
    let e = crate::consts::DIRECTION_TABLE[dir as usize];
    // fp8 * fp8: 64-bit product, arithmetic >> 8 (rounds toward -inf), truncated to 32 bits
    xy((((e[0] as i64) * (length as i64)) >> 8) as i32, (((e[1] as i64) * (length as i64)) >> 8) as i32)
}

/// bwgame.h:1665-1667 (3 lines). C++: `xy_fp8 direction_xy(direction_t dir, int length) const`
pub fn direction_xy_2<M: Mem>(g: &GameState<'_, M>, dir: Dir, length: i32) -> XyFp8 {
    let e = crate::consts::DIRECTION_TABLE[dir as usize];
    xy(e[0].wrapping_mul(length), e[1].wrapping_mul(length))
}

/// bwgame.h:1669-1671 (3 lines). C++: `xy_fp8 direction_xy(direction_t dir) const`
pub fn direction_xy_3<M: Mem>(g: &GameState<'_, M>, dir: Dir) -> XyFp8 {
    let e = crate::consts::DIRECTION_TABLE[dir as usize];
    xy(e[0], e[1])
}

/// bwgame.h:1673-1677 (5 lines). C++: `size_t direction_index(direction_t dir) const`
pub fn direction_index<M: Mem>(g: &GameState<'_, M>, dir: Dir) -> u32 {
    dir as u32
}

/// bwgame.h:1679-1683 (5 lines). C++: `direction_t direction_from_index(size_t index) const`
pub fn direction_from_index<M: Mem>(g: &GameState<'_, M>, index: u32) -> Dir {
    index as u8
}

/// bwgame.h:1685-1688 (4 lines). C++: `direction_t units_direction(const unit_t* from, const unit_t* to) const`
pub fn units_direction<M: Mem>(g: &GameState<'_, M>, from: UnitId, to: UnitId) -> Dir {
    let a = sprite_pos(g, from);
    let b = sprite_pos(g, to);
    xy_direction_2(g, xy(b.x.wrapping_sub(a.x), b.y.wrapping_sub(a.y)))
}

/// bwgame.h:1690-1700 (11 lines). C++: `bool unit_target_in_attack_angle(const unit_t* u, xy target_pos, const weapon_type_t* weapon) const`
pub fn unit_target_in_attack_angle<M: Mem>(g: &GameState<'_, M>, u: UnitId, target_pos: Xy, weapon: WeaponTypeId) -> bool {
    let sp = sprite_pos(g, u);
    let dir = xy_direction_2(g, xy(target_pos.x.wrapping_sub(sp.x), target_pos.y.wrapping_sub(sp.y)));
    if unit_is(g, g.get(unit::unit_type, u), crate::enums::unit_types::Zerg_Lurker) {
        // C++ error("unit_target_in_attack_angle lurker: unreachable?") (bwgame.h:1693); it never returns normally.
        return true;
    }
    // fp8::extend(direction diff) is the signed 8-bit difference as an fp8 raw value
    let diff = dir.wrapping_sub(g.get(flingy::heading, u)) as i8 as i32;
    diff.abs() <= weapon_row(g, weapon).attack_angle
}

/// bwgame.h:1951-1960 (10 lines). C++: `void stop_unit(unit_t* u)`
pub fn stop_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let pf = g.get(unit::pathing_flags, u);
    if pf & 2 != 0 {
        g.set(unit::pathing_flags, u, pf | 4);
    }
    crate::flingy_movement::stop_flingy(g, u);
    let cur = g.get_xy(flingy::move_target_pos, u);
    let move_target = restrict_move_target_to_valid_bounds(g, g.get(unit::unit_type, u), cur);
    if cur != move_target {
        g.set_xy(flingy::move_target_pos, u, move_target);
        g.set_xy(flingy::next_movement_waypoint, u, move_target);
    }
    g.set(unit::move_target_timer, u, 15);
}

/// bwgame.h:1962-1967 (6 lines). C++: `void order_done(unit_t* u, order_target_t target = {})`
pub fn order_done<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: OrderTarget) {
    if !g.list_empty(list(unit::order_queue, u as u32)) {
        let f = g.get(unit::user_action_flags, u);
        g.set(unit::user_action_flags, u, f | 1);
        crate::orders_combat::activate_next_order(g, u);
    } else {
        let idle = unit_row(g, g.get(unit::unit_type, u)).return_to_idle as OrderTypeId;
        M::rec_set_unit_order_2(g, u, idle, target);
    }
}

/// bwgame.h:1980-2010 (31 lines). C++: `bool any_neighbor_tile_unoccupied(const unit_t* u) const`
pub fn any_neighbor_tile_unoccupied<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    let occ = crate::enums::tile_t::flag_occupied;
    let (tw, th) = (g.get0(game::map_tile_width), g.get0(game::map_tile_height));
    let unit_bb = unit_sprite_inner_bounding_box(g, u);
    // `x / 32u - 1` is unsigned 32-bit arithmetic that wraps to 0xffffffff, then widens to size_t
    let mut from_x = (unit_bb.from.x as u32) / 32u32;
    from_x = from_x.wrapping_sub(1);
    let mut from_y = ((unit_bb.from.y as u32) / 32u32).wrapping_sub(1);
    let mut to_x = ((unit_bb.to.x as u32) / 32u32).wrapping_add(1);
    let mut to_y = ((unit_bb.to.y as u32) / 32u32).wrapping_add(1);
    if from_x >= tw {
        from_x = 0;
    }
    if from_y >= th {
        from_y = 0;
    }
    if to_x >= tw {
        to_x = tw.wrapping_sub(1);
    }
    if to_y >= th {
        to_y = th.wrapping_sub(1);
    }
    let d = dims(g, g.get(unit::unit_type, u));
    let tile_width = (d.from.x.wrapping_add(d.to.x).wrapping_add(1) as u32) / 32u32;
    let tile_height = (d.from.y.wrapping_add(d.to.y).wrapping_add(1) as u32) / 32u32;
    let unoccupied = |g: &GameState<'_, M>, i: u32| -> bool {
        // st.tiles.at(i) throws when out of range; &GameState cannot flag, treat as occupied
        if i >= tw * th {
            return false;
        }
        (g.get_at(map::tile_flags, 0u32, i) as u32) & occ == 0
    };
    let mut top_index = from_y.wrapping_mul(tw).wrapping_add(from_x.wrapping_add(1));
    let mut bottom_index = to_y.wrapping_mul(tw).wrapping_add(from_x.wrapping_add(1));
    let mut i = 0;
    while i != tile_width {
        if unoccupied(g, top_index) {
            return true;
        }
        if unoccupied(g, bottom_index) {
            return true;
        }
        top_index = top_index.wrapping_add(1);
        bottom_index = bottom_index.wrapping_add(1);
        i += 1;
    }
    let mut left_index = from_y.wrapping_add(1).wrapping_mul(tw).wrapping_add(from_x);
    let mut right_index = from_y.wrapping_add(1).wrapping_mul(tw).wrapping_add(to_x);
    let mut i = 0;
    while i != tile_height {
        if unoccupied(g, left_index) {
            return true;
        }
        if unoccupied(g, right_index) {
            return true;
        }
        left_index = left_index.wrapping_add(tw);
        right_index = right_index.wrapping_add(tw);
        i += 1;
    }
    false
}

/// bwgame.h:2012-2028 (17 lines). C++: `bool unit_pos_is_bordering_target(const unit_t* u, xy pos, const unit_t* target)`
pub fn unit_pos_is_bordering_target<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, pos: Xy, target: UnitId) -> bool {
    let d = dims(g, g.get(unit::unit_type, u));
    let mut bb = unit_sprite_inner_bounding_box(g, target);
    bb.from.x = bb.from.x.wrapping_sub(d.to.x.wrapping_add(1));
    bb.from.y = bb.from.y.wrapping_sub(d.to.y.wrapping_add(1));
    bb.to.x = bb.to.x.wrapping_add(d.from.x).wrapping_add(1);
    // This is an original bug (bwgame.h:2020: dimensions.from.y is added to to.x). Don't fix.
    bb.to.x = bb.to.x.wrapping_add(d.from.y).wrapping_add(1);
    if pos.x == bb.from.x || pos.x == bb.to.x {
        if pos.y >= bb.from.y && pos.y <= bb.to.y {
            return true;
        }
    } else if pos.y == bb.from.y || pos.y == bb.to.y {
        if pos.x >= bb.from.x && pos.x <= bb.to.x {
            return true;
        }
    }
    false
}

/// bwgame.h:2030-2036 (7 lines). C++: `void move_to_target(unit_t* u, unit_t* target)`
pub fn move_to_target<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId) {
    let mt = g.get_xy(flingy::move_target_pos, u);
    if g.get(flingy::move_target_unit, u) == target
        && (mt == sprite_pos(g, target) || unit_pos_is_bordering_target(g, u, mt, target))
    {
        u_unset_status_flag(g, u, crate::enums::unit_t::status_flag_immovable);
    } else {
        crate::flingy_movement::set_unit_move_target_2(g, u, target);
    }
}

/// bwgame.h:2038-2041 (4 lines). C++: `void move_to_target_reset(unit_t* u, unit_t* target)`
pub fn move_to_target_reset<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, target: UnitId) {
    move_to_target(g, u, target);
    let p = sprite_pos(g, target);
    crate::flingy_movement::set_next_target_waypoint(g, u, p);
}

/// bwgame.h:2625-2632 (8 lines). C++: `void kill_unit(unit_t* u)`
pub fn kill_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    crate::orders_worker::drop_carried_items(g, u);
    while !g.list_empty(list(unit::order_queue, u as u32)) {
        let front = g.list_front(list(unit::order_queue, u as u32));
        crate::orders_combat::remove_queued_order(g, u, front);
    }
    let pos = g.get_xy(unit::order_target_pos, u);
    crate::orders_combat::set_unit_order_4(g, u, crate::enums::orders::Die, pos);
    // on_kill_unit(u): UI callback, no state effect
}

/// bwgame.h:2660-2664 (5 lines). C++: `bool unit_is_rescuable(const unit_t* u) const`
pub fn unit_is_rescuable<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    let c = g.get(player::controller, g.get(unit::owner, u));
    c == crate::enums::player_t::controller_rescue_passive || c == crate::enums::player_t::controller_unused_rescue_active
}

/// bwgame.h:3767-3770 (4 lines). C++: `bool unit_can_see_order_target(const unit_t* u) const`
pub fn unit_can_see_order_target<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    let t = g.get(unit::order_target_unit, u);
    if t != NIL {
        return crate::vision_fog_creep::unit_can_see_target(g, u, t);
    }
    crate::vision_fog_creep::player_position_is_visible(g, g.get(unit::owner, u) as i32, g.get_xy(unit::order_target_pos, u))
}

/// bwgame.h:8469-8471 (3 lines). C++: `bool unit_is_at_move_target(const flingy_t* u) const`
pub fn unit_is_at_move_target<M: Mem>(g: &GameState<'_, M>, u: FlingyId) -> bool {
    sprite_pos(g, u) == g.get_xy(flingy::move_target_pos, u)
}

/// bwgame.h:8473-8476 (4 lines). C++: `bool unit_dead(const unit_t* u) const`
pub fn unit_dead<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    // a null order_type (never-used slot, `orders::None`) counts as dead, as `!u->order_type` does
    let o = g.get(unit::order_type, u);
    if o == crate::enums::orders::None {
        return true;
    }
    o == crate::enums::orders::Die && g.get(unit::order_state, u) == 1
}

/// bwgame.h:8478-8481 (4 lines). C++: `bool unit_dying(const unit_t* u) const`
pub fn unit_dying<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    let o = g.get(unit::order_type, u);
    o == crate::enums::orders::None || o == crate::enums::orders::Die
}

/// bwgame.h:12204-12211 (8 lines). C++: `bool unit_type_is_morphing_building(unit_type_autocast ut) const`
pub fn unit_type_is_morphing_building<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> bool {
    use crate::enums::unit_types as t;
    ut == t::Zerg_Hive || ut == t::Zerg_Lair || ut == t::Zerg_Greater_Spire || ut == t::Zerg_Spore_Colony || ut == t::Zerg_Sunken_Colony
}

/// bwgame.h:12213-12217 (5 lines). C++: `bool unit_is_morphing_building(const unit_t* u) const`
pub fn unit_is_morphing_building<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    if u_completed(g, u) {
        return false;
    }
    let f = build_queue_front(g, u);
    if f == crate::enums::unit_types::None {
        return false;
    }
    unit_type_is_morphing_building(g, f)
}

/// bwgame.h:12248-12269 (22 lines). C++: `fp8 unit_max_energy(const unit_t* u) const`
pub fn unit_max_energy<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> Fp8 {
    use crate::enums::unit_types as t;
    use crate::enums::upgrade_types as up;
    let ut = g.get(unit::unit_type, u);
    if ut_hero(g, ut) {
        return 250 << 8;
    }
    let upg = match ut {
        t::Terran_Ghost => up::Moebius_Reactor,
        t::Terran_Wraith => up::Apollo_Reactor,
        t::Terran_Science_Vessel => up::Titan_Reactor,
        t::Terran_Battlecruiser => up::Colossus_Reactor,
        t::Terran_Medic => up::Caduceus_Reactor,
        t::Zerg_Queen => up::Gamete_Meiosis,
        t::Zerg_Defiler => up::Metasynaptic_Node,
        t::Protoss_Corsair => up::Argus_Jewel,
        t::Protoss_Dark_Archon => up::Argus_Talisman,
        t::Protoss_High_Templar => up::Khaydarin_Amulet,
        t::Protoss_Arbiter => up::Khaydarin_Core,
        _ => up::None,
    };
    if upg != up::None && player_has_upgrade(g, g.get(unit::owner, u) as i32, upg) { 250 << 8 } else { 200 << 8 }
}

/// bwgame.h:15827-15841 (15 lines). C++: `bool unit_is_factory(const unit_t* u) const`
pub fn unit_is_factory<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    use crate::enums::unit_types as t;
    let ut = g.get(unit::unit_type, u);
    matches!(
        ut,
        t::Terran_Command_Center
            | t::Terran_Barracks
            | t::Terran_Factory
            | t::Terran_Starport
            | t::Zerg_Infested_Command_Center
            | t::Zerg_Hatchery
            | t::Zerg_Lair
            | t::Zerg_Hive
            | t::Protoss_Nexus
            | t::Protoss_Gateway
            | t::Protoss_Stargate
            | t::Protoss_Robotics_Facility
    )
}

/// bwgame.h:17246-17248 (3 lines). C++: `bool player_has_unit(int owner, UnitTypes unit_type_id) const`
pub fn player_has_unit<M: Mem>(g: &GameState<'_, M>, owner: i32, unit_type_id: UnitTypeId) -> bool {
    g.get_at(player::unit_counts, owner as u32, unit_type_id as u32) != 0
}

/// bwgame.h:17249-17251 (3 lines). C++: `bool player_has_completed_unit(int owner, UnitTypes unit_type_id) const`
pub fn player_has_completed_unit<M: Mem>(g: &GameState<'_, M>, owner: i32, unit_type_id: UnitTypeId) -> bool {
    g.get_at(player::completed_unit_counts, owner as u32, unit_type_id as u32) != 0
}

/// bwgame.h:17252-17254 (3 lines). C++: `bool player_tech_available(int owner, TechTypes tech_id) const`
pub fn player_tech_available<M: Mem>(g: &GameState<'_, M>, owner: i32, tech_id: TechTypeId) -> bool {
    if owner < 0 || owner >= 12 || tech_id as usize >= 44 {
        return false;
    }
    g.t.map.tech_available.get(owner as usize * 44 + tech_id as usize).unwrap_or(false)
}

/// bwgame.h:17255-17257 (3 lines). C++: `bool player_has_researched(int owner, TechTypes tech_id) const`
pub fn player_has_researched<M: Mem>(g: &GameState<'_, M>, owner: i32, tech_id: TechTypeId) -> bool {
    g.get_at(player::tech_researched, owner as u32, tech_id as u32)
}

/// bwgame.h:17258-17260 (3 lines). C++: `bool player_is_researching(int owner, TechTypes tech_id) const`
pub fn player_is_researching<M: Mem>(g: &GameState<'_, M>, owner: i32, tech_id: TechTypeId) -> bool {
    g.get_at(player::tech_researching, owner as u32, tech_id as u32)
}

/// bwgame.h:17261-17263 (3 lines). C++: `int player_max_upgrade_level(int owner, UpgradeTypes upgrade_id) const`
pub fn player_max_upgrade_level<M: Mem>(g: &GameState<'_, M>, owner: i32, upgrade_id: UpgradeTypeId) -> i32 {
    if owner < 0 || owner >= 12 || upgrade_id as usize >= 61 {
        return 0;
    }
    g.t.map.max_upgrade_levels.get(owner as usize * 61 + upgrade_id as usize).unwrap_or(0) as i32
}

/// bwgame.h:17264-17266 (3 lines). C++: `bool player_has_upgrade(int owner, UpgradeTypes upgrade_id) const`
pub fn player_has_upgrade<M: Mem>(g: &GameState<'_, M>, owner: i32, upgrade_id: UpgradeTypeId) -> bool {
    g.get_at(player::upgrade_levels, owner as u32, upgrade_id as u32) != 0
}

/// bwgame.h:17267-17269 (3 lines). C++: `bool player_is_upgrading(int owner, UpgradeTypes upgrade_id) const`
pub fn player_is_upgrading<M: Mem>(g: &GameState<'_, M>, owner: i32, upgrade_id: UpgradeTypeId) -> bool {
    g.get_at(player::upgrade_upgrading, owner as u32, upgrade_id as u32)
}

/// bwgame.h:17270-17272 (3 lines). C++: `int player_upgrade_level(int owner, UpgradeTypes upgrade_id) const`
pub fn player_upgrade_level<M: Mem>(g: &GameState<'_, M>, owner: i32, upgrade_id: UpgradeTypeId) -> i32 {
    g.get_at(player::upgrade_levels, owner as u32, upgrade_id as u32) as i32
}

/// bwgame.h:17273-17275 (3 lines). C++: `bool unit_is(unit_type_autocast ut, UnitTypes unit_type_id) const`
pub fn unit_is<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId, unit_type_id: UnitTypeId) -> bool {
    ut == unit_type_id
}

/// bwgame.h:17276-17278 (3 lines). C++: `unit_t* unit_addon(const unit_t* u) const`
pub fn unit_addon<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitId {
    if ut_building(g, g.get(unit::unit_type, u)) { g.get(unit::building_addon, u) } else { NIL }
}

/// bwgame.h:17279-17281 (3 lines). C++: `bool unit_has_addon(const unit_t* u, UnitTypes unit_type_id) const`
pub fn unit_has_addon<M: Mem>(g: &GameState<'_, M>, u: UnitId, unit_type_id: UnitTypeId) -> bool {
    if !ut_building(g, g.get(unit::unit_type, u)) {
        return false;
    }
    let a = g.get(unit::building_addon, u);
    a != NIL && unit_is(g, g.get(unit::unit_type, a), unit_type_id)
}

/// bwgame.h:17282-17287 (6 lines). C++: `bool unit_is_building_addon(const unit_t* u) const`
pub fn unit_is_building_addon<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    if g.get(unit::secondary_order_type, u) == crate::enums::orders::BuildAddon {
        let c = g.get(unit::current_build_unit, u);
        if u_grounded_building(g, u) && c != NIL && !u_completed(g, c) {
            return true;
        }
    }
    false
}

/// bwgame.h:17288-17293 (6 lines). C++: `bool unit_is_building_protoss_thing(const unit_t* u) const`
pub fn unit_is_building_protoss_thing<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    if g.get(unit::secondary_order_type, u) == crate::enums::orders::PlaceProtossBuilding {
        let t = g.get(unit::order_target_unit, u);
        if u_grounded_building(g, u) && t != NIL && !u_completed(g, t) {
            return true;
        }
    }
    false
}

/// bwgame.h:17294-17299 (6 lines). C++: `bool unit_is_constructing(const unit_t* u) const`
pub fn unit_is_constructing<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    if build_queue_front(g, u) != crate::enums::unit_types::None {
        return true;
    }
    if unit_is_building_addon(g, u) {
        return true;
    }
    if unit_is_building_protoss_thing(g, u) {
        return true;
    }
    false
}

/// bwgame.h:17300-17302 (3 lines). C++: `bool unit_is_researching(const unit_t* u) const`
pub fn unit_is_researching<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    g.get(unit::building_researching_type, u) != crate::enums::tech_types::None
}

/// bwgame.h:17303-17305 (3 lines). C++: `bool unit_is_upgrading(const unit_t* u) const`
pub fn unit_is_upgrading<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    g.get(unit::building_upgrading_type, u) != crate::enums::upgrade_types::None
}

/// bwgame.h:17306-17312 (7 lines). C++: `bool unit_can_move(const unit_t* u) const`
pub fn unit_can_move<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    if u_grounded_building(g, u) {
        return false;
    }
    let ut = g.get(unit::unit_type, u);
    let rca = unit_row(g, ut).right_click_action;
    if rca == 0 {
        return false;
    }
    if rca == 3 {
        return false;
    }
    if unit_is(g, ut, crate::enums::unit_types::Zerg_Lurker) && u_burrowed(g, u) {
        return false;
    }
    true
}

/// bwgame.h:17313-17317 (5 lines). C++: `bool unit_can_hold_position(const unit_t* u) const`
pub fn unit_can_hold_position<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    if unit_row(g, g.get(unit::unit_type, u)).right_click_action != 0 {
        return true;
    }
    if u_grounded_building(g, u) && unit_is_factory(g, u) {
        return true;
    }
    false
}

/// bwgame.h:17318-17322 (5 lines). C++: `bool unit_is_immovable_attacker(const unit_t* u) const`
pub fn unit_is_immovable_attacker<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> bool {
    let ut = g.get(unit::unit_type, u);
    if unit_is(g, ut, crate::enums::unit_types::Zerg_Lurker) && u_burrowed(g, u) {
        return true;
    }
    if unit_row(g, ut).right_click_action == 3 {
        return true;
    }
    false
}


/// dat row of a unit type id (`unit_type_t` in C++). `ut` must be < 228; `unit_types::None` is a null pointer in C++
/// and a bug here (debug builds assert; GPU builds read a neighboring row, never trap).
#[inline(always)]
pub fn unit_row<'a, M: Mem>(g: &'a GameState<'_, M>, ut: UnitTypeId) -> crate::tables::UnitRow {
    debug_assert!((ut as usize) < g.t.units.len());
    unsafe { g.t.units.get_unchecked(ut as usize) }
}

// ---------------------------------------------------------------- private helpers (not OpenBW functions)
/// `u->sprite->position`.
#[inline(always)]
fn sprite_pos<M: Mem>(g: &GameState<'_, M>, u: ThingyId) -> Xy {
    g.get_xy(sprite::position, g.get(thingy::sprite, u))
}
/// `unit_type->dimensions` (from = left/up, to = right/down).
#[inline(always)]
fn dims<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> Rect {
    let r = unit_row(g, ut);
    rect(r.dim_left, r.dim_up, r.dim_right, r.dim_down)
}
#[inline(always)]
fn weapon_row<'a, M: Mem>(g: &'a GameState<'_, M>, w: WeaponTypeId) -> crate::tables::WeaponRow {
    debug_assert!((w as usize) < g.t.weapons.len());
    unsafe { g.t.weapons.get_unchecked(w as usize) }
}
/// `map_bounds() + rect{{0,0},{0,-32}}` (bwgame.h:760, 764).
#[inline(always)]
fn valid_move_bounds<M: Mem>(g: &GameState<'_, M>) -> Rect {
    rect(0, 0, g.get0(game::map_width) as i32, (g.get0(game::map_height) as i32).wrapping_sub(32))
}
/// `u->build_queue.front()`, or `unit_types::None` when the queue is empty. LAYOUT CONVENTION (layout.rs has no
/// length word): `build_queue[0..5]` is a None-terminated array; an empty `static_vector` is all `None`.
#[inline(always)]
fn build_queue_front<M: Mem>(g: &GameState<'_, M>, u: UnitId) -> UnitTypeId {
    g.get_at(unit::build_queue, u, 0)
}

/// bwgame.h:849-871 `get_unit_strength` (not in the port map: it reads the per-map strength tables of `MapView`).
pub fn get_unit_strength<M: Mem>(g: &GameState<'_, M>, u: UnitId, ground: bool) -> i32 {
    use crate::enums::unit_types as t;
    let ut = g.get(unit::unit_type, u);
    if unit_is(g, ut, t::Zerg_Larva) {
        return 0;
    }
    if unit_is_egg(g, ut) {
        return 0;
    }
    let vis_hp_shields = visible_hp_plus_shields(g, u);
    let max_vis_hp_shields = max_visible_hp_plus_shields(g, u);
    if u_hallucination(g, u) {
        if vis_hp_shields < max_vis_hp_shields {
            return 0;
        }
    }
    let table = if ground { g.t.map.unit_ground_strength } else { g.t.map.unit_air_strength };
    let at = |i: u16| table.get(i as usize).unwrap_or(0);
    let mut r = at(ut);
    if unit_is(g, ut, t::Terran_Bunker) {
        r = at(t::Terran_Marine);
        r = r.wrapping_mul(unit_space_occupied(g, u) as i32);
    }
    if ut_has_energy(g, ut) && !u_hallucination(g, u) {
        r = r.wrapping_add((g.get(unit::energy, u) >> 8) / 2);
    }
    r.wrapping_mul(vis_hp_shields).wrapping_div(max_vis_hp_shields)
}
