//! iscript interpreter (bwgame.h:14638).
//!
//! Wave-2 group: W2-C iscript, sprites/images, damage, spells/status. Every `pub fn` below mirrors one OpenBW function of the same name;
//! the doc comment gives its source lines. Replace `todo_port!()` with the port; keep the name and the call order.
//!
//! `iscript_execute` is one flat `loop { match opcode }` over `Tables::iscript.program` (bw-data decodes the same flat stream
//! as OpenBW's `program_data`; opcode numbers are raw bytecode values, operands inline, jump targets absolute).
//!
//! State aliasing (bwgame.h:14638): every non-`noop` caller passes `image->iscript_state` by reference, so a nested
//! `iscript_run_anim`/`iscript_run_to_idle` on the same image rewrites the very state the outer run holds. Here the image's
//! own fields ARE that state whenever `!noop` (the `state` argument is reloaded from them and written back at every exit);
//! `noop` runs (update_unit_speed) use the caller's copy, and cannot re-enter (every side effect is guarded by `!noop`).
//!
//! CALL-GRAPH CYCLE (needs a GPU-time answer, not solved here): iscript_execute -> {bullet_hit, melee_deal_damage,
//! iscript_run_to_idle/activate_next_order, fire_weapon} -> ... -> kill_unit -> sprite_run_anim -> iscript_execute.
//! OpenBW recurses there and the order of RNG draws / list edits depends on running the nested script immediately, so the port
//! keeps the direct calls. rust-gpu needs this cycle cut by an explicit continuation stack over (image, pc) frames.

#![allow(unused_variables, unused_mut, unused_imports, clippy::too_many_arguments, clippy::needless_return)]
use crate::enums::{self, image_t, iscript_anims, iscript_opcodes::*, sprite_t, unit_t as ut_};
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::sprites_images::*;
use crate::types::*;
use crate::{common as cm, flingy_movement as fm, orders_combat as oc, rng, spells_tech as st, unit_lifecycle as ul, vision_fog_creep as vf, weapons_bullets_damage as wbd};

/// The image's `iscript_state_t` by value.
pub fn image_iscript_state<M: Mem>(g: &GameState<'_, M>, image: ImageId) -> IscriptState {
    IscriptState {
        script_id: g.get(image::script_id, image),
        program_counter: g.get(image::program_counter, image),
        return_address: g.get(image::return_address, image),
        animation: g.get(image::animation, image),
        wait: g.get(image::wait, image),
    }
}

/// bwgame.h:13427-13433 (7 lines). C++: `void iscript_set_script(image_t* image, int script_id)`
pub fn iscript_set_script<M: Mem>(g: &mut GameState<'_, M>, image: ImageId, script_id: i32) {
    let exists = script_id >= 0 && g.t.iscript.scripts.get(script_id as usize).map_or(false, |s| s[1] != 0);
    if !exists {
        bw_error(g, 13430); // error("script %d does not exist")
        return;
    }
    g.set(image::script_id, image, script_id as u16);
}

/// `p[i]` of the flat program; out-of-range reads are 0 (= the null pc opcode, caught by the pc==0 check next iteration is
/// not needed: blocks always end in end/goto/return, so this is never reached with valid data).
#[inline(always)]
fn prog<M: Mem>(g: &GameState<'_, M>, i: u32) -> i32 {
    g.t.iscript.program.get(i as usize).unwrap_or(0)
}

/// `play_frame` lambda (14645)
fn play_frame<M: Mem>(g: &mut GameState<'_, M>, image: ImageId, frame_index: u32) {
    if g.get(image::frame_index_base, image) == frame_index {
        return;
    }
    g.set(image::frame_index_base, image, frame_index);
    update_image_frame_index(g, image);
}

/// `add_image` lambda (14651): `image` is the running script image.
fn add_image<M: Mem>(g: &mut GameState<'_, M>, script_image: ImageId, image_id: ImageTypeId, offset: Xy, order: i32) -> ImageId {
    let sp = g.get(image::sprite, script_image);
    let new = create_image(g, image_id, sp, offset, order, script_image);
    if new == NIL {
        return NIL;
    }
    if g.get(image::flags, new) & image_t::flag_has_directional_frames != 0 {
        let fio = g.get(image::frame_index_offset, script_image);
        let index = if g.get(image::flags, script_image) & image_t::flag_horizontally_flipped != 0 { 32u32.wrapping_sub(fio) } else { fio };
        set_image_heading_by_index(g, new, index);
    }
    update_image_frame_index(g, new);
    let iu = g.sc.iscript_unit;
    if iu != NIL && (cm::u_burrowed(g, iu) || cm::u_in_bunker(g, iu)) {
        if image_row(g, image_id).always_visible == 0 {
            hide_image(g, new);
        } else if g.get(image::modifier, new) == 0 {
            let m = g.get(image::modifier, script_image);
            if m >= 2 && m <= 7 {
                set_image_modifier(g, new, m);
                let d1 = g.get(image::modifier_data1, script_image);
                let d2 = g.get(image::modifier_data2, script_image);
                g.set(image::modifier_data1, new, d1);
                g.set(image::modifier_data2, new, d2);
            }
        }
    }
    new
}

/// `use_weapon` lambda (14683)
fn use_weapon<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, weapon_id: WeaponTypeId) {
    let w = weapon_row(g, weapon_id);
    if w.flingy as u32 >= enums::flingy_types::None as u32 {
        return;
    }
    let bullet_count = w.bullet_count;
    let pos = g.get_xy(unit::order_target_pos, u);
    let owner = g.get(unit::owner, u) as i32;
    let heading = g.get(flingy::heading, u);
    wbd::create_bullet(g, weapon_id, u, pos, owner, heading);
    if bullet_count == 2 {
        wbd::create_bullet(g, weapon_id, u, pos, owner, heading);
    }
}

/// `attack_with_weapon` lambda (14691): fires `iscript_unit`.
fn attack_with_weapon<M: Mem>(g: &mut GameState<'_, M>, weapon: WeaponTypeId) {
    let iu = g.sc.iscript_unit;
    wbd::fire_weapon(g, iu, weapon, -1);
    if weapon_row(g, weapon).bullet_count == 2 {
        wbd::fire_weapon(g, iu, weapon, -1);
    }
}

/// weapon of `attack_with(n)` (14696): n == 1 ground else air; a null weapon is `error("attack_with %d: null weapon")`.
fn attack_weapon<M: Mem>(g: &mut GameState<'_, M>, weapon_n: i32) -> WeaponTypeId {
    let iu = g.sc.iscript_unit;
    let w = if weapon_n == 1 { cm::unit_ground_weapon(g, iu) } else { cm::unit_air_weapon(g, iu) };
    if w >= enums::weapon_types::None {
        bw_error(g, 14699);
    }
    w
}

/// `attack_with` lambda (14696)
fn attack_with<M: Mem>(g: &mut GameState<'_, M>, weapon_n: i32) {
    let iu = g.sc.iscript_unit;
    if order_target_unit(g, iu) == NIL {
        return;
    }
    let w = attack_weapon(g, weapon_n);
    if g.failed() {
        return;
    }
    attack_with_weapon(g, w);
}

/// `attack_with_forward_offset` lambda (14704)
fn attack_with_forward_offset<M: Mem>(g: &mut GameState<'_, M>, weapon_n: i32, forward_offset: i32) {
    let iu = g.sc.iscript_unit;
    if order_target_unit(g, iu) == NIL {
        return;
    }
    let w = attack_weapon(g, weapon_n);
    if g.failed() {
        return;
    }
    wbd::fire_weapon(g, iu, w, forward_offset);
    if weapon_row(g, w).bullet_count == 2 {
        wbd::fire_weapon(g, iu, w, forward_offset);
    }
}

/// `unit_t::heading +/- 8_dir * a`: direction_t arithmetic wraps at 8 bits.
#[inline(always)]
fn dir_step(a: i32) -> u8 {
    (8i32.wrapping_mul(a)) as u8
}

/// `followmaingraphic` (bwgame.h, iscript opcode): copy the main image's frame and flip if they differ.
#[inline(always)]
fn follow_main_graphic<M: Mem>(g: &mut GameState<'_, M>, image: ImageId) {
    let main = g.get(sprite::main_image, g.get(image::sprite, image));
    if main != NIL {
        let frame_index = g.get(image::frame_index, main);
        let flipped = cm::i_flag(g, main, image_t::flag_horizontally_flipped);
        if g.get(image::frame_index, image) != frame_index || cm::i_flag(g, image, image_t::flag_horizontally_flipped) != flipped {
            let base = g.get(image::frame_index_base, main);
            g.set(image::frame_index_base, image, base);
            let fio = g.get(image::frame_index_offset, main);
            set_image_frame_index_offset(g, image, fio, flipped);
        }
    }
}

/// `skip`: is `pc` the resume point of the follower loop `L: wait 1; followmaingraphic; goto L` (shadows, overlays:
/// ~44% of images)? Resumed there with `wait == 0`, `iscript_execute` runs exactly `followmaingraphic`, `goto L`,
/// `wait 1` and suspends with `wait = 0`, `pc = L + 2 = pc`: the only effect is `followmaingraphic` itself.
#[cfg(feature = "skip")]
#[inline(always)]
fn is_follower_loop<M: Mem>(g: &GameState<'_, M>, pc: u32) -> bool {
    if prog(g, pc) != opc_followmaingraphic || prog(g, pc.wrapping_add(1)) != opc_goto {
        return false;
    }
    let l = prog(g, pc.wrapping_add(2)) as u32;
    prog(g, l) == opc_wait && prog(g, l.wrapping_add(1)) == 1 && l.wrapping_add(2) == pc
}

/// bwgame.h:14638-15134 (497 lines). C++: `bool iscript_execute(image_t* image, iscript_state_t& state, bool noop = false, fp8* distance_moved = nullptr, bool allow_main_image_destruction = false)`
pub fn iscript_execute<M: Mem>(g: &mut GameState<'_, M>, image: ImageId, state: &mut IscriptState, noop: bool, distance_moved: &mut Fp8, allow_main_image_destruction: bool) -> bool {
    // rust-gpu cannot lower `Option<&mut T>`; callers that do not want the distance (C++ nullptr) pass a dummy `&mut 0`.
    // see the module doc: with !noop the image's fields are the (aliased) state
    if !noop {
        *state = image_iscript_state(g, image);
    }
    if state.wait != 0 {
        state.wait = state.wait.wrapping_sub(1);
        if !noop {
            g.set(image::wait, image, state.wait);
        }
        return true;
    }

    // wait / waitrand / ignorerest leave the run: persist (wait, pc) into the aliased image state
    macro_rules! suspend {
        ($wait:expr, $pc:expr) => {{
            state.wait = $wait;
            state.program_counter = $pc;
            if !noop {
                g.set(image::wait, image, state.wait);
                g.set(image::program_counter, image, state.program_counter);
            }
            return true;
        }};
    }
    // `p++` operand read
    macro_rules! next {
        ($p:ident) => {{
            let v = prog(g, $p);
            $p += 1;
            v
        }};
    }
    // playsndrand lambda (14714): the lcg draw happens even though the sound itself has no state effect
    macro_rules! playsndrand {
        ($p:ident) => {{
            let n = next!($p);
            if !noop {
                let r = rng::lcg_rand(g, 4); // keeps RNG order: sound arg (bwgame.h:14715)
                let _index = r % if n == 0 { 1 } else { n };
            }
            $p = $p.wrapping_add(n as u32);
        }};
    }

    let mut p: u32 = state.program_counter;
    loop {
        if p == 0 {
            bw_error(g, 14733); // error("iscript: program counter is null")
            return true;
        }
        let opc = next!(p);
        let iu = g.sc.iscript_unit;
        let ifl = g.sc.iscript_flingy;
        let ibu = g.sc.iscript_bullet;
        match opc {
            opc_playfram => {
                let a = next!(p);
                if noop {
                    continue;
                }
                play_frame(g, image, a as u32);
            }
            opc_playframtile => {
                let a = next!(p);
                if noop {
                    continue;
                }
                let tileset = g.t.map.tileset_index;
                // `(size_t)a + tileset_index < frames.size()`
                if (a as u32 as u64) + (tileset as u64) < image_grp_frames(g, image) as u64 {
                    play_frame(g, image, (a as u32).wrapping_add(tileset));
                }
            }
            opc_sethorpos => {
                let a = next!(p);
                if noop {
                    continue;
                }
                if g.get_at(image::offset, image, 0) != a {
                    g.set_at(image::offset, image, 0, a);
                    cm::i_set_flag(g, image, image_t::flag_redraw);
                }
            }
            opc_setvertpos => {
                let a = next!(p);
                if noop {
                    continue;
                }
                if iu == NIL || (!cm::u_requires_detector(g, iu) && !cm::u_cloaked(g, iu)) {
                    if g.get_at(image::offset, image, 1) != a {
                        g.set_at(image::offset, image, 1, a);
                        cm::i_set_flag(g, image, image_t::flag_redraw);
                    }
                }
            }
            opc_setpos => {
                let a = next!(p);
                let b = next!(p);
                if noop {
                    continue;
                }
                set_image_offset(g, image, Xy { x: a, y: b });
            }
            opc_wait => {
                let a = next!(p);
                suspend!(a.wrapping_sub(1), p);
            }
            opc_waitrand => {
                let a = next!(p);
                let b = next!(p);
                if noop {
                    continue;
                }
                let span = b.wrapping_sub(a).wrapping_add(1);
                let r = rng::lcg_rand(g, 3) & 0xff;
                let w = a.wrapping_add(r % if span == 0 { 1 } else { span }).wrapping_sub(1);
                suspend!(w, p);
            }
            opc_goto => {
                p = prog(g, p) as u32;
            }
            opc_imgol | opc_imgul => {
                let a = next!(p);
                let b = next!(p);
                let c = next!(p);
                if noop {
                    continue;
                }
                let off = xadd(g.get_xy(image::offset, image), Xy { x: b, y: c });
                add_image(g, image, a as ImageTypeId, off, if opc == opc_imgol { IMAGE_ORDER_ABOVE } else { IMAGE_ORDER_BELOW });
            }
            opc_imgolorig | opc_switchul => {
                let a = next!(p);
                if noop {
                    continue;
                }
                let new_image = add_image(g, image, a as ImageTypeId, Xy { x: 0, y: 0 }, if opc == opc_imgolorig { IMAGE_ORDER_ABOVE } else { IMAGE_ORDER_BELOW });
                if new_image != NIL {
                    if !cm::i_flag(g, new_image, image_t::flag_uses_special_offset) {
                        cm::i_set_flag(g, new_image, image_t::flag_uses_special_offset);
                        update_image_special_offset(g, new_image);
                    }
                }
            }
            opc_imgoluselo => {
                let a = next!(p);
                let b = next!(p);
                let c = next!(p);
                if noop {
                    continue;
                }
                let off = lo_offset(g, image, b as u32, c as u32, false);
                add_image(g, image, a as ImageTypeId, off, IMAGE_ORDER_ABOVE);
            }
            opc_sprol => {
                let a = next!(p);
                let b = next!(p);
                let c = next!(p);
                if noop {
                    continue;
                }
                let el = g.get(sprite::elevation_level, g.get(image::sprite, image));
                let mut trail = false;
                if ibu != NIL {
                    let bou = g.get(bullet::bullet_owner_unit, ibu);
                    if bou != NIL {
                        let but = g.get(unit::unit_type, bou);
                        trail = cm::unit_is_goliath(g, but) && cm::player_has_upgrade(g, g.get(unit::owner, bou) as i32, enums::upgrade_types::Charon_Boosters);
                    }
                }
                let sid = if trail { enums::sprite_types::SPRITEID_Halo_Rockets_Trail } else { a as SpriteTypeId };
                create_thingy_at_image(g, image, sid, Xy { x: b, y: c }, el + 1);
            }
            opc_lowsprul => {
                let a = next!(p);
                let b = next!(p);
                let c = next!(p);
                if noop {
                    continue;
                }
                create_thingy_at_image(g, image, a as SpriteTypeId, Xy { x: b, y: c }, 1);
            }
            opc_spruluselo | opc_sprul => {
                let a = next!(p);
                let b = next!(p);
                let c = next!(p);
                if noop {
                    continue;
                }
                // `if (auto* sprite = get_sprite_type(a))`: ids are never null here (get_sprite_type errors past 517)
                if iu != NIL && (cm::u_requires_detector(g, iu) || cm::u_cloaked(g, iu)) {
                    let img_t = sprite_row(g, a as SpriteTypeId).image as ImageTypeId;
                    if image_row(g, img_t).always_visible == 0 {
                        continue;
                    }
                }
                let el = g.get(sprite::elevation_level, g.get(image::sprite, image));
                let t = create_thingy_at_image(g, image, a as SpriteTypeId, Xy { x: b, y: c }, if opc == opc_spruluselo { el } else { el - 1 });
                if t != NIL {
                    set_sprite_images_heading_by_image_index(g, usprite(g, t), image);
                }
            }
            opc_sproluselo => {
                let a = next!(p);
                let b = next!(p);
                if noop {
                    continue;
                }
                let off = lo_offset(g, image, b as u32, 0, false);
                let el = g.get(sprite::elevation_level, g.get(image::sprite, image));
                let t = create_thingy_at_image(g, image, a as SpriteTypeId, off, el + 1);
                if t != NIL {
                    set_sprite_images_heading_by_image_index(g, usprite(g, t), image);
                }
            }
            opc_end => {
                if noop {
                    continue;
                }
                let sp = g.get(image::sprite, image);
                if image == g.get(sprite::main_image, sp) && !allow_main_image_destruction {
                    bw_error(g, 14851); // error("iscript_execute: main image not allowed to be destroyed here")
                    return true;
                }
                state.program_counter = 0;
                g.set(image::program_counter, image, 0);
                destroy_image(g, image);
                return false;
            }
            opc_setflipstate => {
                let a = next!(p);
                if noop {
                    continue;
                }
                if cm::i_flag(g, image, image_t::flag_horizontally_flipped) != (a != 0) {
                    cm::i_set_flag_2(g, image, image_t::flag_horizontally_flipped, a != 0);
                    let m = g.get(image::modifier, image);
                    set_image_modifier(g, image, m);
                    if g.get(image::flags, image) & image_t::flag_uses_special_offset != 0 {
                        update_image_special_offset(g, image);
                    }
                }
            }
            opc_playsnd => {
                let _a = next!(p);
                // play_sound: no state effect
            }
            opc_playsndrand => {
                playsndrand!(p);
            }
            opc_playsndbtwn => {
                let a = next!(p);
                let b = next!(p);
                if noop {
                    continue;
                }
                // `a + lcg_rand(5) % (b - a + 1)` only feeds play_sound; the draw stays
                let _ = rng::lcg_rand(g, 5); // keeps RNG order: sound arg (bwgame.h:14876)
            }
            opc_domissiledmg | opc_dogrddamage => {
                if noop {
                    continue;
                }
                if ibu != NIL {
                    wbd::bullet_hit(g, ibu);
                }
            }
            opc_attackmelee => {
                if !noop && iu != NIL {
                    wbd::melee_deal_damage(g, iu);
                }
                playsndrand!(p);
            }
            opc_followmaingraphic => {
                if noop {
                    continue;
                }
                follow_main_graphic(g, image);
            }
            opc_randcondjmp => {
                let a = next!(p);
                let b = next!(p);
                // no `noop` guard in OpenBW: the draw happens in noop runs too
                if (rng::lcg_rand(g, 7) & 0xff) <= a {
                    p = b as u32;
                }
            }
            opc_turnccwise => {
                let a = next!(p);
                if noop {
                    continue;
                }
                if iu != NIL {
                    let h = g.get(flingy::heading, iu);
                    ul::set_unit_heading(g, iu, h.wrapping_sub(dir_step(a)));
                }
            }
            opc_turncwise => {
                let a = next!(p);
                if noop {
                    continue;
                }
                if iu != NIL {
                    let h = g.get(flingy::heading, iu);
                    ul::set_unit_heading(g, iu, h.wrapping_add(dir_step(a)));
                }
            }
            opc_turn1cwise => {
                if noop {
                    continue;
                }
                if iu != NIL && order_target_unit(g, iu) == NIL {
                    let h = g.get(flingy::heading, iu);
                    ul::set_unit_heading(g, iu, h.wrapping_add(8));
                }
            }
            opc_turnrand => {
                let a = next!(p);
                if noop {
                    continue;
                }
                if rng::lcg_rand(g, 6) % 4 == 1 {
                    if iu != NIL {
                        let h = g.get(flingy::heading, iu);
                        ul::set_unit_heading(g, iu, h.wrapping_sub(dir_step(a)));
                    }
                } else if iu != NIL {
                    let h = g.get(flingy::heading, iu);
                    ul::set_unit_heading(g, iu, h.wrapping_add(dir_step(a)));
                }
            }
            opc_sigorder => {
                let a = next!(p);
                if noop {
                    continue;
                }
                if ifl != NIL {
                    let s = g.get(flingy::order_signal, ifl);
                    g.set(flingy::order_signal, ifl, s | a as u32);
                }
            }
            opc_attackwith => {
                let a = next!(p);
                if noop {
                    continue;
                }
                if iu != NIL {
                    attack_with(g, a);
                }
            }
            opc_attack => {
                if noop {
                    continue;
                }
                if iu != NIL {
                    let t = order_target_unit(g, iu);
                    if t != NIL {
                        if !cm::u_flying(g, t) {
                            attack_with(g, 1);
                        } else {
                            attack_with(g, 2);
                        }
                    }
                }
            }
            opc_castspell => {
                if noop {
                    continue;
                }
                if iu != NIL {
                    let ot = g.get(unit::order_type, iu);
                    let w = order_row(g, ot).weapon;
                    if w != enums::weapon_types::None as i32 {
                        if st::spell_order_valid(g, iu) {
                            attack_with_weapon(g, w as WeaponTypeId);
                        }
                    }
                }
            }
            opc_useweapon => {
                let a = next!(p);
                if noop {
                    continue;
                }
                if iu != NIL {
                    use_weapon(g, iu, a as WeaponTypeId);
                }
            }
            opc_move => {
                let a = next!(p);
                if iu != NIL {
                    *distance_moved = fm::get_modified_unit_speed(g, iu, fp_int(a));
                }
                if noop {
                    continue;
                }
                if iu != NIL {
                    let s = fm::get_modified_unit_speed(g, iu, fp_int(a));
                    fm::set_next_speed(g, iu, s);
                }
            }
            opc_gotorepeatattk => {
                if noop {
                    continue;
                }
                if iu != NIL {
                    cm::u_unset_movement_flag(g, iu, 8);
                }
            }
            opc_engframe => {
                let a = next!(p);
                if noop {
                    continue;
                }
                g.set(image::frame_index_base, image, a as u32);
                let main = g.get(sprite::main_image, g.get(image::sprite, image));
                let fio = g.get(image::frame_index_offset, main);
                let fl = cm::i_flag(g, main, image_t::flag_horizontally_flipped);
                set_image_frame_index_offset(g, image, fio, fl);
            }
            opc_engset => {
                let a = next!(p);
                if noop {
                    continue;
                }
                let main = g.get(sprite::main_image, g.get(image::sprite, image));
                let frames = image_grp_frames(g, main) & 0x7fff;
                let base = g.get(image::frame_index_base, main).wrapping_add(frames.wrapping_mul(a as u32));
                g.set(image::frame_index_base, image, base);
                let fio = g.get(image::frame_index_offset, main);
                let fl = cm::i_flag(g, main, image_t::flag_horizontally_flipped);
                set_image_frame_index_offset(g, image, fio, fl);
            }
            opc_nobrkcodestart => {
                if noop {
                    continue;
                }
                if iu != NIL {
                    cm::u_set_status_flag(g, iu, ut_::status_flag_iscript_nobrk);
                    let sp = usprite(g, iu);
                    let f = g.get(sprite::flags, sp);
                    g.set(sprite::flags, sp, f | sprite_t::flag_iscript_nobrk);
                }
            }
            opc_nobrkcodeend => {
                if noop {
                    continue;
                }
                if iu != NIL {
                    cm::u_unset_status_flag(g, iu, ut_::status_flag_iscript_nobrk);
                    let sp = usprite(g, iu);
                    let f = g.get(sprite::flags, sp);
                    g.set(sprite::flags, sp, f & !sprite_t::flag_iscript_nobrk);
                    if !g.list_empty(list(unit::order_queue, iu as u32)) && g.get(unit::user_action_flags, iu) & 1 != 0 {
                        iscript_run_to_idle(g, iu);
                        oc::activate_next_order(g, iu);
                    }
                }
            }
            opc_ignorerest => {
                if noop {
                    continue;
                }
                if iu != NIL && order_target_unit(g, iu) == NIL {
                    iscript_run_to_idle(g, iu);
                    continue;
                }
                suspend!(10, p - 1);
            }
            opc_attkshiftproj => {
                let a = next!(p);
                if noop {
                    continue;
                }
                if iu != NIL {
                    attack_with_forward_offset(g, 1, a);
                }
            }
            opc_tmprmgraphicstart => {
                if noop {
                    continue;
                }
                hide_image(g, image);
            }
            opc_tmprmgraphicend => {
                if noop {
                    continue;
                }
                show_image(g, image);
            }
            opc_setfldirect => {
                let a = next!(p);
                if noop {
                    continue;
                }
                if iu != NIL {
                    ul::set_unit_heading(g, iu, dir_step(a));
                }
            }
            opc_setflspeed => {
                let a = next!(p);
                if noop {
                    continue;
                }
                if iu != NIL {
                    g.set(flingy::flingy_top_speed, iu, a);
                }
            }
            opc_call => {
                let a = next!(p);
                state.return_address = p;
                if !noop {
                    g.set(image::return_address, image, p);
                }
                p = a as u32;
            }
            opc_return => {
                // the aliased state: a nested run since the `call` may have reset it
                p = if noop { state.return_address } else { g.get(image::return_address, image) };
            }
            opc_creategasoverlays => {
                let a = next!(p);
                if noop {
                    continue;
                }
                if iu != NIL && cm::ut_resource(g, g.get(unit::unit_type, iu)) {
                    use enums::image_types::*;
                    let base = if g.get(building_union::resource_resource_count, iu) != 0 { IMAGEID_Vespene_Geyser_Smoke1 } else { IMAGEID_Vespene_Geyser_Smoke1_Overlay };
                    let image_id = (base as i32 + a) as ImageTypeId;
                    let sp = g.get(image::sprite, image);
                    let off = xadd(g.get_xy(image::offset, image), lo_offset(g, image, 2, a as u32, false));
                    create_image(g, image_id, sp, off, IMAGE_ORDER_ABOVE, image);
                }
            }
            opc_pwrupcondjmp => {
                let a = next!(p);
                let sp = g.get(image::sprite, image);
                if sp != NIL && g.get(sprite::main_image, sp) != image {
                    p = a as u32;
                }
            }
            opc_trgtrangecondjmp => {
                let a = next!(p);
                let b = next!(p);
                if noop {
                    continue;
                }
                if iu != NIL && order_target_unit(g, iu) != NIL {
                    let t = order_target_unit(g, iu);
                    let pos = wbd::get_bullet_appear_at_target_pos(g, iu, t);
                    let d = XyFp8 { x: cm::to_xy_fp8(g, pos).x.wrapping_sub(g.get_at(flingy::exact_position, iu, 0)), y: cm::to_xy_fp8(g, pos).y.wrapping_sub(g.get_at(flingy::exact_position, iu, 1)) };
                    if fp_ip(cm::xy_length_2(g, d)) <= a {
                        p = b as u32;
                    }
                }
            }
            opc_trgtarccondjmp => {
                let a = next!(p);
                let b = next!(p);
                let c = next!(p);
                if noop {
                    continue;
                }
                if iu != NIL && order_target_unit(g, iu) != NIL {
                    let t = order_target_unit(g, iu);
                    let dir = cm::xy_direction_2(g, xsub(upos(g, t), upos(g, iu)));
                    let diff = (a as u8).wrapping_sub(dir);
                    if fp_abs(dir_ext(diff)) < b {
                        p = c as u32;
                    }
                }
            }
            opc_curdirectcondjmp => {
                let a = next!(p);
                let b = next!(p);
                let c = next!(p);
                if noop {
                    continue;
                }
                if iu != NIL {
                    let diff = g.get(flingy::heading, iu).wrapping_sub(a as u8);
                    if fp_abs(dir_ext(diff)) < b {
                        p = c as u32;
                    }
                }
            }
            opc_imgulnextid => {
                let a = next!(p);
                let b = next!(p);
                if noop {
                    continue;
                }
                let it = g.get(image::image_type, image) + 1;
                let off = xadd(g.get_xy(image::offset, image), Xy { x: a, y: b });
                add_image(g, image, it, off, IMAGE_ORDER_BELOW);
            }
            opc_liftoffcondjmp => {
                let a = next!(p);
                if noop {
                    continue;
                }
                if iu != NIL && cm::u_flying(g, iu) {
                    p = a as u32;
                }
            }
            opc_warpoverlay => {
                let a = next!(p);
                if noop {
                    continue;
                }
                g.set(image::modifier_data1, image, a & 0xff);
                g.set(image::modifier_data2, image, (a >> 8) & 0xff);
            }
            opc_orderdone => {
                let a = next!(p);
                if noop {
                    continue;
                }
                if ifl != NIL {
                    let s = g.get(flingy::order_signal, ifl);
                    g.set(flingy::order_signal, ifl, s & !(a as u32));
                }
            }
            opc_grdsprol => {
                let a = next!(p);
                let b = next!(p);
                let c = next!(p);
                if noop {
                    continue;
                }
                let sp = g.get(image::sprite, image);
                let pos = xadd(xadd(spos(g, sp), g.get_xy(image::offset, image)), Xy { x: b, y: c });
                if crate::collision_repulse::unit_type_can_fit_at(g, enums::unit_types::Terran_Marine, pos) {
                    let el = g.get(sprite::elevation_level, sp);
                    create_thingy_at_image(g, image, a as SpriteTypeId, Xy { x: b, y: c }, el + 1);
                }
            }
            _ => {
                // default: error("iscript: unhandled opcode %d") (also imguluselo, highsprol, uflunstable, setspawnframe, __0c/2d/3e/43)
                g.fail(ErrorFlag::Opcode, opc as u32);
                return true;
            }
        }
        if g.failed() {
            // an error() inside a callee throws in C++; the lane stops here
            return true;
        }
    }
}

/// bwgame.h:15136-15157 (22 lines). C++: `bool iscript_run_anim(image_t* image, int new_anim)`
pub fn iscript_run_anim<M: Mem>(g: &mut GameState<'_, M>, image: ImageId, new_anim: i32) -> bool {
    use iscript_anims::*;
    let mut new_anim = new_anim;
    let old_anim = g.get(image::animation, image);
    if new_anim == Death && old_anim == Death {
        return true;
    }
    if !cm::i_flag(g, image, image_t::flag_has_iscript_animations) && new_anim != Init && new_anim != Death {
        return true;
    }
    if (new_anim == Walking || new_anim == IsWorking) && new_anim == old_anim {
        return true;
    }
    if new_anim == GndAttkRpt && old_anim != GndAttkRpt {
        if old_anim != GndAttkInit {
            new_anim = GndAttkInit;
        }
    }
    if new_anim == AirAttkRpt && old_anim != AirAttkRpt {
        if old_anim != AirAttkInit {
            new_anim = AirAttkInit;
        }
    }
    let script = g.get(image::script_id, image);
    if script == NIL {
        bw_error(g, 15149); // error("attempt to start animation without a script")
        return true;
    }
    let n = g.t.iscript.scripts.get(script as usize).map_or(0, |s| s[1]);
    if (new_anim as u32) >= n {
        bw_error(g, 15151); // error("script %d does not have animation %d")
        return true;
    }
    g.set(image::animation, image, new_anim);
    let pc = g.t.iscript.entry(script as u32, new_anim as u32);
    g.set(image::program_counter, image, pc);
    g.set(image::return_address, image, 0);
    g.set(image::wait, image, 0);
    let mut state = image_iscript_state(g, image);
    M::rec_iscript_execute(g, image, &mut state, false, &mut 0, false)
}

/// bwgame.h:15159-15172 (14 lines). C++: `void image_update_cloak(image_t* image)`
pub fn image_update_cloak<M: Mem>(g: &mut GameState<'_, M>, image: ImageId) {
    let d2 = g.get(image::modifier_data2, image);
    if d2 != 0 {
        g.set(image::modifier_data2, image, d2 - 1);
    } else {
        let d1 = g.get(image::modifier_data1, image) + 1;
        g.set(image::modifier_data1, image, d1);
        g.set(image::modifier_data2, image, 3);
        if d1 >= 8 {
            let m = g.get(image::modifier, image);
            set_image_modifier(g, image, m + 1);
            let iu = g.sc.iscript_unit;
            if iu != NIL {
                cm::u_set_status_flag(g, iu, ut_::status_flag_cloaked);
                cm::u_set_status_flag(g, iu, ut_::status_flag_requires_detector);
            }
        }
    }
}

/// bwgame.h:15174-15187 (14 lines). C++: `void image_update_decloak(image_t* image)`
pub fn image_update_decloak<M: Mem>(g: &mut GameState<'_, M>, image: ImageId) {
    let d2 = g.get(image::modifier_data2, image);
    if d2 != 0 {
        g.set(image::modifier_data2, image, d2 - 1);
    } else {
        g.set(image::modifier_data2, image, 3);
        let d1 = g.get(image::modifier_data1, image);
        if d1 != 0 {
            g.set(image::modifier_data1, image, d1 - 1);
        } else {
            set_image_modifier(g, image, 0);
            let iu = g.sc.iscript_unit;
            if iu != NIL {
                cm::u_unset_status_flag(g, iu, ut_::status_flag_cloaked);
                cm::u_unset_status_flag(g, iu, ut_::status_flag_requires_detector);
            }
        }
    }
}

/// bwgame.h:15189-15199 (11 lines). C++: `void image_update_warpin(image_t* image)`
pub fn image_update_warpin<M: Mem>(g: &mut GameState<'_, M>, image: ImageId) {
    let d2 = g.get(image::modifier_data2, image);
    if d2 != 0 {
        g.set(image::modifier_data2, image, d2 - 1);
    } else {
        g.set(image::modifier_data2, image, 2);
        let d1 = g.get(image::modifier_data1, image);
        if d1 < 63 {
            g.set(image::modifier_data1, image, d1 + 1);
        } else {
            iscript_run_anim(g, image, iscript_anims::Death);
            let ifl = g.sc.iscript_flingy;
            if ifl != NIL {
                let s = g.get(flingy::order_signal, ifl);
                g.set(flingy::order_signal, ifl, s | 1);
            }
        }
    }
}

/// bwgame.h:15201-15219 (19 lines). C++: `bool iscript_execute_sprite(sprite_t* sprite)`
pub fn iscript_execute_sprite<M: Mem>(g: &mut GameState<'_, M>, sprite: SpriteId) -> bool {
    let il = list(crate::layout::sprite::images, sprite as u32);
    // `image_t* image = &*i++`: next is read before the body
    let mut i = g.list_front(il);
    while i != NIL {
        let next = g.link_next(image::link, i);
        let image = i;
        let m = g.get(image::modifier, image);
        // skip: a waiting image without a cloak/warp modifier only runs iscript_execute's first branch (wait -= 1,
        // return true; nothing else is read or written), so do exactly that without the call and state loads.
        #[cfg(feature = "skip")]
        if !(m == 2 || m == 5 || m == 4 || m == 7 || m == 17) {
            let w = g.get(image::wait, image);
            if w != 0 {
                g.set(image::wait, image, w.wrapping_sub(1));
                i = next;
                continue;
            }
        }
        if m == 2 || m == 5 {
            image_update_cloak(g, image);
        } else if m == 4 || m == 7 {
            image_update_decloak(g, image);
        } else if m == 17 {
            image_update_warpin(g, image);
        }
        // skip: follower loop at its fixed point (see `is_follower_loop`): same effect without the interpreter.
        #[cfg(feature = "skip")]
        if g.get(image::wait, image) == 0 && is_follower_loop(g, g.get(image::program_counter, image)) {
            follow_main_graphic(g, image);
            i = next;
            continue;
        }
        let is_main_image = image == g.get(crate::layout::sprite::main_image, sprite);
        let mut state = image_iscript_state(g, image);
        let destroyed = !M::rec_iscript_execute(g, image, &mut state, false, &mut 0, true);
        if is_main_image && destroyed && !g.list_empty(il) {
            let f = g.list_front(il);
            g.set(crate::layout::sprite::main_image, sprite, f);
        }
        i = next;
    }
    if !g.list_empty(il) {
        return true;
    }
    remove_sprite_from_tile_line(g, sprite);
    g.list_insert_second(list(game::free_sprites, 0), crate::layout::sprite::link, sprite);
    false
}

/// bwgame.h:15221-15226 (6 lines). C++: `void sprite_run_anim(sprite_t* sprite, int anim)`
pub fn sprite_run_anim<M: Mem>(g: &mut GameState<'_, M>, sprite: SpriteId, anim: i32) {
    let mut i = g.list_front(list(crate::layout::sprite::images, sprite as u32));
    while i != NIL {
        let next = g.link_next(image::link, i);
        iscript_run_anim(g, i, anim);
        i = next;
    }
}

/// bwgame.h:16859-16891 (33 lines). C++: `void iscript_run_to_idle(unit_t* u)`
pub fn iscript_run_to_idle<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    use iscript_anims::*;
    cm::u_unset_status_flag(g, u, ut_::status_flag_iscript_nobrk);
    let sp = usprite(g, u);
    let f = g.get(crate::layout::sprite::flags, sp);
    g.set(crate::layout::sprite::flags, sp, f & !sprite_t::flag_iscript_nobrk);
    // make_thingy_setter(iscript_unit, u) / (iscript_flingy, u): restored at scope end
    let prev_unit = g.sc.iscript_unit;
    let prev_flingy = g.sc.iscript_flingy;
    g.sc.iscript_unit = u;
    g.sc.iscript_flingy = u;
    let mut anim = -1;
    let sid = g.get(crate::layout::sprite::sprite_type, sp);
    let main = g.get(crate::layout::sprite::main_image, sp);
    match g.get(image::animation, main) {
        AirAttkInit | AirAttkRpt => anim = AirAttkToIdle,
        AlmostBuilt => {
            use enums::sprite_types::*;
            if sid == SPRITEID_SCV || sid == SPRITEID_Drone || sid == SPRITEID_Probe {
                anim = GndAttkToIdle;
            }
        }
        GndAttkInit | GndAttkRpt => anim = GndAttkToIdle,
        SpecialState1 => {
            if sid == enums::sprite_types::SPRITEID_Medic {
                anim = WalkingToIdle;
            }
        }
        CastSpell => anim = WalkingToIdle,
        _ => {}
    }
    if anim != -1 {
        sprite_run_anim(g, sp, anim);
    }
    cm::u_unset_movement_flag(g, u, 8);
    g.sc.iscript_flingy = prev_flingy;
    g.sc.iscript_unit = prev_unit;
}
