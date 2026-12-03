//! Sprites, images, thingies: creation, heading, lo offsets, damage overlays.
//!
//! Wave-2 group: W2-C iscript, sprites/images, damage, spells/status. Every `pub fn` below mirrors one OpenBW function of the same name;
//! the doc comment gives its source lines. Replace `todo_port!()` with the port; keep the name and the call order.
//!
//! Conventions of this port (group C):
//! * `image_t::grp` is not stored: GRP width/height/frames come from `Tables::geom` by image type (`grp_*` helpers below).
//! * `image_t::iscript_state.current_script == nullptr` is `image::script_id == NIL`.
//! * containers: `top()+pop()` = `list_pop_front` of the free list, `push()` = `list_insert_second` (bw_insert_list).
//!   An empty free list is a cap hit (`CapExceeded`), not a BW-legal null, except for bullets (BW's own cap is 100).

#![allow(unused_variables, unused_mut, unused_imports, clippy::too_many_arguments, clippy::needless_return)]
use crate::enums::{self, image_t, iscript_anims, sprite_t};
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::types::*;
use crate::{common as cm, iscript as isc, rng, unit_lifecycle as ul};

// ------------------------------------------------------------------ shared helpers (used by the other group-C modules)

/// `fp8::integer(x)`: `(raw_unsigned)x << 8`.
#[inline(always)]
pub(crate) const fn fp_int(x: i32) -> Fp8 {
    ((x as u32) << 8) as i32
}
/// `fp8 * fp8` (util.h:670): 64-bit product, `>> 8` (rounds toward -inf), truncated to the 32-bit raw.
#[inline(always)]
pub(crate) const fn fp_mul(a: Fp8, b: Fp8) -> Fp8 {
    (((a as i64) * (b as i64)) >> 8) as i32
}
/// `fp8::integer_part()`: arithmetic `>> 8`.
#[inline(always)]
pub(crate) const fn fp_ip(a: Fp8) -> i32 {
    a >> 8
}
/// `fp8::abs()` (`-raw` wraps like C++ signed negate on the same width).
#[inline(always)]
pub(crate) const fn fp_abs(a: Fp8) -> Fp8 {
    if a >= 0 {
        a
    } else {
        a.wrapping_neg()
    }
}
/// `fp8::extend(direction_t)`: the signed 8-bit raw of a direction as an fp8 raw.
#[inline(always)]
pub(crate) const fn dir_ext(d: Dir) -> Fp8 {
    d as i8 as i32
}

macro_rules! row_fn {
    ($name:ident, $field:ident, $ty:ty, $idty:ty) => {
        #[inline(always)]
        pub(crate) fn $name<'a, M: Mem>(g: &'a GameState<'_, M>, id: $idty) -> $ty {
            debug_assert!((id as usize) < g.t.$field.len());
            unsafe { g.t.$field.get_unchecked(id as usize) }
        }
    };
}
row_fn!(image_row, images, crate::tables::ImageRow, ImageTypeId);
row_fn!(sprite_row, sprites, crate::tables::SpriteRow, SpriteTypeId);
row_fn!(weapon_row, weapons, crate::tables::WeaponRow, WeaponTypeId);
row_fn!(flingy_row, flingy, crate::tables::FlingyRow, FlingyTypeId);
row_fn!(tech_row, techs, crate::tables::TechRow, TechTypeId);
row_fn!(order_row, orders, crate::tables::OrderRow, OrderTypeId);

/// Sprite slot of a thingy/unit/bullet (`u->sprite`; NIL = null).
#[inline(always)]
pub(crate) fn usprite<M: Mem>(g: &GameState<'_, M>, u: u16) -> SpriteId {
    g.get(thingy::sprite, u)
}
#[inline(always)]
pub(crate) fn spos<M: Mem>(g: &GameState<'_, M>, s: SpriteId) -> Xy {
    g.get_xy(sprite::position, s)
}
/// `u->sprite->position`
#[inline(always)]
pub(crate) fn upos<M: Mem>(g: &GameState<'_, M>, u: u16) -> Xy {
    spos(g, usprite(g, u))
}
#[inline(always)]
pub(crate) const fn xadd(a: Xy, b: Xy) -> Xy {
    Xy { x: a.x.wrapping_add(b.x), y: a.y.wrapping_add(b.y) }
}
#[inline(always)]
pub(crate) const fn xsub(a: Xy, b: Xy) -> Xy {
    Xy { x: a.x.wrapping_sub(b.x), y: a.y.wrapping_sub(b.y) }
}
/// C++ `error(...)`: flag the lane (`ErrorFlag::Invariant`, arg = bwgame.h line) and let the caller bail out.
#[cold]
pub(crate) fn bw_error<M: Mem>(g: &mut GameState<'_, M>, line: u32) {
    g.fail(ErrorFlag::Invariant, line);
}
/// `u->order_target.unit`
#[inline(always)]
pub(crate) fn order_target_unit<M: Mem>(g: &GameState<'_, M>, u: u16) -> UnitId {
    g.get(unit::order_target_unit, u)
}
/// `order_target_t {}`
pub(crate) const NO_TARGET: OrderTarget = OrderTarget { pos: Xy { x: 0, y: 0 }, unit: NIL, unit_type: enums::unit_types::None };
/// `order_target_t{pos, unit}`
pub(crate) const fn target_at(pos: Xy, unit: UnitId) -> OrderTarget {
    OrderTarget { pos, unit, unit_type: enums::unit_types::None }
}

pub const IMAGE_ORDER_TOP: i32 = 0;
pub const IMAGE_ORDER_BOTTOM: i32 = 1;
pub const IMAGE_ORDER_ABOVE: i32 = 2;
pub const IMAGE_ORDER_BELOW: i32 = 3;

/// `global_st.image_grp[id]`: (width, height, first frame, frame count).
#[inline(always)]
pub(crate) fn grp_of<M: Mem>(g: &GameState<'_, M>, it: ImageTypeId) -> [u32; 4] {
    g.t.geom.grp.get(it as usize).unwrap_or([0; 4])
}
/// `grp->frames.size()` of image `image`.
#[inline(always)]
pub(crate) fn image_grp_frames<M: Mem>(g: &GameState<'_, M>, image: ImageId) -> u32 {
    grp_of(g, g.get(image::image_type, image))[3]
}
/// (first lo row, offset count) of `image_lo_offsets[it][lo][frame]`; None = the C++ `.at()`/size checks throw.
fn lo_row<M: Mem>(g: &GameState<'_, M>, it: ImageTypeId, lo: u32, frame: u32) -> Option<(u32, u32)> {
    if lo >= 6 {
        return None;
    }
    let e = g.t.geom.lo.get(it as usize * 6 + lo as usize)?;
    if frame >= e[1] {
        return None;
    }
    let r = g.t.geom.lo_rows.get((e[0] + frame) as usize)?;
    Some((r[0], r[1]))
}
/// Number of offsets of `image_lo_offsets[it][lo][frame]` (`.at(lo)->at(frame).size()`); the C++ `.at` throws when absent.
pub(crate) fn lo_count<M: Mem>(g: &mut GameState<'_, M>, it: ImageTypeId, lo: u32, frame: u32, line: u32) -> u32 {
    match lo_row(g, it, lo, frame) {
        Some((_, n)) => n,
        None => {
            bw_error(g, line);
            0
        }
    }
}
/// Raw lo offset `image_lo_offsets[it][lo][frame][i]`; (0,0) if absent (callers check `lo_count` first).
pub(crate) fn lo_at<M: Mem>(g: &GameState<'_, M>, it: ImageTypeId, lo: u32, frame: u32, i: u32) -> Xy {
    match lo_row(g, it, lo, frame) {
        Some((first, n)) if i < n => match g.t.geom.lo_xy.get((first + i) as usize) {
            Some(v) => Xy { x: v[0], y: v[1] },
            None => Xy { x: 0, y: 0 },
        },
        _ => Xy { x: 0, y: 0 },
    }
}
/// `get_image_lo_offset` with the C++ `error(...)` mapped to `ErrorFlag::Invariant` (this is the one the group-C code calls).
pub(crate) fn lo_offset<M: Mem>(g: &mut GameState<'_, M>, image: ImageId, lo_index: u32, offset_index: u32, use_frame_index_offset: bool) -> Xy {
    let frame = if use_frame_index_offset { g.get(image::frame_index_offset, image) } else { g.get(image::frame_index, image) };
    let it = g.get(image::image_type, image);
    // bwgame.h:13349-13356: invalid lo index / missing frame / missing offset are error()s
    let ok = match lo_row(g, it, lo_index, frame) {
        Some((_, n)) => offset_index < n,
        None => false,
    };
    if !ok {
        bw_error(g, 13350);
        return Xy { x: 0, y: 0 };
    }
    let mut r = lo_at(g, it, lo_index, frame, offset_index);
    if g.get(image::flags, image) & image_t::flag_horizontally_flipped != 0 {
        r.x = r.x.wrapping_neg();
    }
    r
}

// ------------------------------------------------------------------ bwgame.h

/// bwgame.h:869-924 (56 lines). C++: `void update_unit_damage_overlay(unit_t* u)`
pub fn update_unit_damage_overlay<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    use enums::image_types::*;
    let sp = usprite(g, u);
    let main = g.get(sprite::main_image, sp);
    if image_row(g, g.get(image::image_type, main)).damage_filename_index == 0 {
        return;
    }
    let states = ul::damage_overlay_states(g, u);
    let ut = g.get(unit::unit_type, u);
    let max_hp: Fp8 = cm::unit_row(g, ut).hitpoints;
    let two_thirds_max_hp = max_hp.wrapping_sub(max_hp / 3);
    let mut hp_per_state = two_thirds_max_hp / (states + 1);
    if hp_per_state == 0 {
        hp_per_state = 1;
    }
    let hp = g.get(thingy::hp, u);
    let mut damage_state = hp.wrapping_sub(two_thirds_max_hp % hp_per_state).wrapping_sub(max_hp / 3).wrapping_sub(1) / hp_per_state;
    if damage_state < 0 {
        damage_state = 0;
    }
    // bwgame.h:878: `for (; state < damage_state; ++state)`
    while g.get(unit::damage_overlay_state, u) < damage_state {
        let large_flames = find_image(g, sp, IMAGEID_Flames1_Type1_Large, IMAGEID_Flames8_Type3_Large);
        if large_flames != NIL {
            let index = (g.get(image::image_type, large_flames) - IMAGEID_Flames1_Type1_Large) as u32;
            destroy_image(g, large_flames);
            let main = g.get(sprite::main_image, sp);
            let offset = lo_offset(g, main, 1, index, false);
            create_image(g, IMAGEID_Flames1_Type1_Small + index as u16, sp, offset, IMAGE_ORDER_TOP, NIL);
        } else {
            destroy_image_from_to(g, sp, IMAGEID_Flames1_Type1_Small, IMAGEID_Flames8_Type3_Small);
        }
        let s = g.get(unit::damage_overlay_state, u);
        g.set(unit::damage_overlay_state, u, s + 1);
    }
    while g.get(unit::damage_overlay_state, u) > damage_state {
        let small_flames = find_image(g, sp, IMAGEID_Flames1_Type1_Small, IMAGEID_Flames8_Type3_Small);
        if small_flames != NIL {
            let index = (g.get(image::image_type, small_flames) - IMAGEID_Flames1_Type1_Small) as u32;
            destroy_image(g, small_flames);
            let main = g.get(sprite::main_image, sp);
            let offset = lo_offset(g, main, 1, index, false);
            create_image(g, IMAGEID_Flames1_Type1_Large + index as u16, sp, offset, IMAGE_ORDER_TOP, NIL);
        } else {
            // `states / 2 == 0` would be a C++ modulo by zero; unreachable for units with a damage overlay (states >= 2)
            let half = states / 2;
            let divisor = if half == 0 { 1 } else { half };
            let index = (rng::lcg_rand(g, 8) % divisor + 1) as u32;
            let mut n: u32 = 0;
            let main = g.get(sprite::main_image, sp);
            let main_it = g.get(image::image_type, main);
            let main_fi = g.get(image::frame_index, main);
            let size = lo_count(g, main_it, 1, main_fi, 16437);
            let mut i: u32 = 0;
            // loop bound: the C++ loop spins forever on inconsistent data; a lane must not
            let mut guard = 0u32;
            while i != size {
                guard += 1;
                if guard > 4096 {
                    bw_error(g, 904);
                    return;
                }
                let mut offset = lo_at(g, main_it, 1, main_fi, i);
                if !(offset.x == 127 && offset.y == 127) {
                    n += 1;
                    let image_id = IMAGEID_Flames1_Type1_Large + i as u16;
                    let im = find_image(g, sp, image_id, image_id);
                    if im == NIL && n >= index {
                        let new_image_id = IMAGEID_Flames1_Type1_Small + i as u16;
                        if cm::i_flag(g, main, image_t::flag_horizontally_flipped) {
                            offset.x = offset.x.wrapping_neg();
                        }
                        create_image(g, new_image_id, sp, offset, IMAGE_ORDER_TOP, NIL);
                        break;
                    }
                }
                i += 1;
                if i == size {
                    i = 0;
                    if n == 0 {
                        // bwgame.h:915 error("missing damage overlay offset")
                        bw_error(g, 915);
                        return;
                    }
                }
            }
        }
        let s = g.get(unit::damage_overlay_state, u);
        g.set(unit::damage_overlay_state, u, s - 1);
    }
}

/// bwgame.h:974-979 (6 lines). C++: `image_t* find_image(sprite_t* sprite, ImageTypes first_id, ImageTypes last_id) const`
pub fn find_image<M: Mem>(g: &GameState<'_, M>, sprite: SpriteId, first_id: ImageTypeId, last_id: ImageTypeId) -> ImageId {
    let mut i = g.list_front(list(crate::layout::sprite::images, sprite as u32));
    while i != NIL {
        let t = g.get(image::image_type, i);
        if t >= first_id && t <= last_id {
            return i;
        }
        i = g.link_next(image::link, i);
    }
    NIL
}

/// bwgame.h:981-985 (5 lines). C++: `image_t* find_image(unit_t* u, ImageTypes first_id, ImageTypes last_id) const`
pub fn find_image_2<M: Mem>(g: &GameState<'_, M>, u: UnitId, first_id: ImageTypeId, last_id: ImageTypeId) -> ImageId {
    let mut r = find_image(g, usprite(g, u), first_id, last_id);
    let sub = g.get(unit::subunit, u);
    if r == NIL && sub != NIL {
        r = find_image(g, usprite(g, sub), first_id, last_id);
    }
    r
}

/// bwgame.h:987-990 (4 lines). C++: `void destroy_image_from_to(sprite_t* sprite, ImageTypes first_id, ImageTypes last_id)`
pub fn destroy_image_from_to<M: Mem>(g: &mut GameState<'_, M>, sprite: SpriteId, first_id: ImageTypeId, last_id: ImageTypeId) {
    let im = find_image(g, sprite, first_id, last_id);
    if im != NIL {
        destroy_image(g, im);
    }
}

/// bwgame.h:992-995 (4 lines). C++: `void destroy_image_from_to(unit_t* u, ImageTypes first_id, ImageTypes last_id)`
pub fn destroy_image_from_to_2<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, first_id: ImageTypeId, last_id: ImageTypeId) {
    destroy_image_from_to(g, usprite(g, u), first_id, last_id);
    let sub = g.get(unit::subunit, u);
    if sub != NIL {
        destroy_image_from_to(g, usprite(g, sub), first_id, last_id);
    }
}

/// bwgame.h:3435-3452 (18 lines). C++: `void create_dust_sprite(sprite_t* sprite, SpriteTypes sprite_id, size_t lo_index, size_t offset_from, size_t offset_to, bool flipped)`
pub fn create_dust_sprite<M: Mem>(g: &mut GameState<'_, M>, sprite: SpriteId, sprite_id: SpriteTypeId, lo_index: u32, offset_from: u32, offset_to: u32, flipped: bool) {
    let mut sprite_id = sprite_id;
    let mut i = offset_from;
    while i != offset_to.wrapping_add(1) {
        let main = g.get(crate::layout::sprite::main_image, sprite);
        let offset = lo_offset(g, main, lo_index, i, false);
        if offset.x != 127 && offset.y != 127 {
            let t = create_thingy(g, sprite_id, xadd(spos(g, sprite), offset), 0);
            if t != NIL {
                let ts = usprite(g, t);
                let el = g.get(crate::layout::sprite::elevation_level, sprite);
                g.set(crate::layout::sprite::elevation_level, ts, el + 1);
                if !cm::us_hidden(g, t) {
                    let v = crate::vision_fog_creep::tile_visibility(g, spos(g, ts));
                    set_sprite_visibility(g, ts, v as i32);
                }
                if flipped {
                    // `for (auto* image : ptr(t->sprite->images))`: next is read after the body
                    let mut im = g.list_front(list(crate::layout::sprite::images, ts as u32));
                    while im != NIL {
                        let fio = g.get(image::frame_index_offset, im);
                        set_image_frame_index_offset(g, im, fio, true);
                        im = g.link_next(image::link, im);
                    }
                }
            }
        }
        sprite_id = sprite_id.wrapping_add(1);
        i = i.wrapping_add(1);
    }
}

/// bwgame.h:12465-12471 (7 lines). C++: `void update_unit_sprite(unit_t* u)`
pub fn update_unit_sprite<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let ut = g.get(unit::unit_type, u);
    let row = cm::unit_row(g, ut);
    let size = Xy { x: row.placement_w, y: row.placement_h };
    if crate::vision_fog_creep::update_thingy_visibility(g, u, size) {
        let sub = g.get(unit::subunit, u);
        if sub != NIL && !cm::us_hidden(g, sub) {
            let vf = g.get(crate::layout::sprite::visibility_flags, usprite(g, u));
            set_sprite_visibility(g, usprite(g, sub), vf as i32);
        }
    }
}

/// bwgame.h:12998-13002 (5 lines). C++: `bool sprite_is_doodad(const sprite_type_t* sprite_type)`
pub fn sprite_is_doodad<M: Mem>(g: &mut GameState<'_, M>, sprite_type: SpriteTypeId) -> bool {
    use enums::sprite_types::*;
    if sprite_type <= SPRITEID_1_6_Badlands11 {
        return true;
    }
    if sprite_type >= SPRITEID_7_13_Twilight && sprite_type <= SPRITEID_11_3_Desert {
        return true;
    }
    false
}

/// bwgame.h:13211-13216 (6 lines). C++: `size_t get_sprite_tile_line_index(int y)`
pub fn get_sprite_tile_line_index<M: Mem>(g: &mut GameState<'_, M>, y: i32) -> u32 {
    if y < 0 {
        return 0;
    }
    let r = (y as u32) / 32;
    let h = g.get0(game::map_tile_height);
    if r >= h {
        return h.wrapping_sub(1);
    }
    r
}

/// bwgame.h:13217-13220 (4 lines). C++: `void add_sprite_to_tile_line(sprite_t* sprite)`
pub fn add_sprite_to_tile_line<M: Mem>(g: &mut GameState<'_, M>, sprite: SpriteId) {
    let y = spos(g, sprite).y;
    let index = get_sprite_tile_line_index(g, y);
    g.list_insert_second(list(tile_line::sprites, index), crate::layout::sprite::link, sprite);
}

/// bwgame.h:13221-13224 (4 lines). C++: `void remove_sprite_from_tile_line(sprite_t* sprite)`
pub fn remove_sprite_from_tile_line<M: Mem>(g: &mut GameState<'_, M>, sprite: SpriteId) {
    let y = spos(g, sprite).y;
    let index = get_sprite_tile_line_index(g, y);
    g.list_remove(list(tile_line::sprites, index), crate::layout::sprite::link, sprite);
}

/// bwgame.h:13226-13235 (10 lines). C++: `void move_sprite(sprite_t* sprite, xy new_position)`
pub fn move_sprite<M: Mem>(g: &mut GameState<'_, M>, sprite: SpriteId, new_position: Xy) {
    let old = spos(g, sprite);
    if old == new_position {
        return;
    }
    let old_index = get_sprite_tile_line_index(g, old.y);
    let new_index = get_sprite_tile_line_index(g, new_position.y);
    g.set_xy(crate::layout::sprite::position, sprite, new_position);
    if old_index != new_index {
        g.list_remove(list(tile_line::sprites, old_index), crate::layout::sprite::link, sprite);
        g.list_insert_second(list(tile_line::sprites, new_index), crate::layout::sprite::link, sprite);
    }
}

/// bwgame.h:13237-13240 (4 lines). C++: `void set_sprite_visibility(sprite_t* sprite, int visibility_flags)`
pub fn set_sprite_visibility<M: Mem>(g: &mut GameState<'_, M>, sprite: SpriteId, visibility_flags: i32) {
    if g.get(crate::layout::sprite::visibility_flags, sprite) == visibility_flags as u32 {
        return;
    }
    g.set(crate::layout::sprite::visibility_flags, sprite, visibility_flags as u32);
}

/// bwgame.h:13242-13246 (5 lines). C++: `void set_image_offset(image_t* image, xy offset)`
pub fn set_image_offset<M: Mem>(g: &mut GameState<'_, M>, image: ImageId, offset: Xy) {
    if g.get_xy(crate::layout::image::offset, image) == offset {
        return;
    }
    g.set_xy(crate::layout::image::offset, image, offset);
    cm::i_set_flag(g, image, image_t::flag_redraw);
}

/// bwgame.h:13248-13255 (8 lines). C++: `void set_image_modifier(image_t* image, int modifier)`
pub fn set_image_modifier<M: Mem>(g: &mut GameState<'_, M>, image: ImageId, modifier: i32) {
    g.set(crate::layout::image::modifier, image, modifier);
    if modifier == 17 {
        g.set(image::modifier_data1, image, 48);
        g.set(image::modifier_data2, image, 2);
    }
    cm::i_set_flag(g, image, image_t::flag_redraw);
}

/// bwgame.h:13257-13261 (5 lines). C++: `void show_image(image_t* image)`
pub fn show_image<M: Mem>(g: &mut GameState<'_, M>, image: ImageId) {
    if !cm::i_flag(g, image, image_t::flag_hidden) {
        return;
    }
    cm::i_unset_flag(g, image, image_t::flag_hidden);
    cm::i_set_flag(g, image, image_t::flag_redraw);
}

/// bwgame.h:13263-13266 (4 lines). C++: `void hide_image(image_t* image)`
pub fn hide_image<M: Mem>(g: &mut GameState<'_, M>, image: ImageId) {
    if cm::i_flag(g, image, image_t::flag_hidden) {
        return;
    }
    cm::i_set_flag(g, image, image_t::flag_hidden);
}

/// bwgame.h:13268-13270 (3 lines). C++: `void update_image_special_offset(image_t* image)`
pub fn update_image_special_offset<M: Mem>(g: &mut GameState<'_, M>, image: ImageId) {
    let main = g.get(crate::layout::sprite::main_image, g.get(image::sprite, image));
    let off = lo_offset(g, main, 2, 0, false);
    set_image_offset(g, image, off);
}

/// bwgame.h:13272-13278 (7 lines). C++: `void update_image_frame_index(image_t* image)`
pub fn update_image_frame_index<M: Mem>(g: &mut GameState<'_, M>, image: ImageId) {
    let frame_index = g.get(image::frame_index_base, image).wrapping_add(g.get(image::frame_index_offset, image));
    if g.get(image::frame_index, image) != frame_index {
        g.set(image::frame_index, image, frame_index);
        cm::i_set_flag(g, image, image_t::flag_redraw);
    }
}

/// bwgame.h:13280-13285 (6 lines). C++: `void set_image_frame_index_offset(image_t* image, size_t frame_index_offset, bool flipped)`
pub fn set_image_frame_index_offset<M: Mem>(g: &mut GameState<'_, M>, image: ImageId, frame_index_offset: u32, flipped: bool) {
    g.set(image::frame_index_offset, image, frame_index_offset);
    cm::i_set_flag_2(g, image, image_t::flag_horizontally_flipped, flipped);
    let m = g.get(crate::layout::image::modifier, image);
    set_image_modifier(g, image, m);
    update_image_frame_index(g, image);
}

/// bwgame.h:13287-13300 (14 lines). C++: `void set_image_heading(image_t* image, direction_t heading)`
pub fn set_image_heading<M: Mem>(g: &mut GameState<'_, M>, image: ImageId, heading: Dir) {
    let flags = g.get(image::flags, image);
    if flags & image_t::flag_uses_special_offset != 0 {
        update_image_special_offset(g, image);
    }
    if flags & image_t::flag_has_directional_frames != 0 {
        let mut frame_index_offset = (cm::direction_index(g, heading).wrapping_add(4)) / 8;
        let mut flipped = false;
        if frame_index_offset > 16 {
            frame_index_offset = 32 - frame_index_offset;
            flipped = true;
        }
        if g.get(image::frame_index_offset, image) != frame_index_offset || cm::i_flag(g, image, image_t::flag_horizontally_flipped) != flipped {
            set_image_frame_index_offset(g, image, frame_index_offset, flipped);
        }
    }
}

/// bwgame.h:13302-13314 (13 lines). C++: `void set_image_heading_by_index(image_t* image, size_t frame_index_offset)`
pub fn set_image_heading_by_index<M: Mem>(g: &mut GameState<'_, M>, image: ImageId, frame_index_offset: u32) {
    if g.get(image::flags, image) & image_t::flag_has_directional_frames != 0 {
        let mut frame_index_offset = frame_index_offset;
        let mut flipped = false;
        if frame_index_offset > 16 {
            frame_index_offset = 32u32.wrapping_sub(frame_index_offset);
            flipped = true;
        }
        if g.get(image::frame_index_offset, image) != frame_index_offset || cm::i_flag(g, image, image_t::flag_horizontally_flipped) != flipped {
            set_image_frame_index_offset(g, image, frame_index_offset, flipped);
            if g.get(image::flags, image) & image_t::flag_uses_special_offset != 0 {
                update_image_special_offset(g, image);
            }
        }
    }
}

/// bwgame.h:13316-13320 (5 lines). C++: `void set_sprite_images_heading_by_index(sprite_t* sprite, size_t frame_index_offset)`
pub fn set_sprite_images_heading_by_index<M: Mem>(g: &mut GameState<'_, M>, sprite: SpriteId, frame_index_offset: u32) {
    // `for (image_t* i : ptr(sprite->images))`: next is read after the body
    let mut i = g.list_front(list(crate::layout::sprite::images, sprite as u32));
    while i != NIL {
        set_image_heading_by_index(g, i, frame_index_offset);
        i = g.link_next(image::link, i);
    }
}

/// bwgame.h:13322-13328 (7 lines). C++: `void set_sprite_images_heading_by_image_index(sprite_t* sprite, const image_t* image)`
pub fn set_sprite_images_heading_by_image_index<M: Mem>(g: &mut GameState<'_, M>, sprite: SpriteId, image: ImageId) {
    let mut index = g.get(image::frame_index_offset, image);
    if cm::i_flag(g, image, image_t::flag_horizontally_flipped) {
        index = 32u32.wrapping_sub(index);
    }
    let mut i = g.list_front(list(crate::layout::sprite::images, sprite as u32));
    while i != NIL {
        set_image_heading_by_index(g, i, index);
        i = g.link_next(image::link, i);
    }
}

/// bwgame.h:13330-13332 (3 lines). C++: `xy get_image_center_map_position(const image_t* image) const`
pub fn get_image_center_map_position<M: Mem>(g: &GameState<'_, M>, image: ImageId) -> Xy {
    xadd(spos(g, g.get(image::sprite, image)), g.get_xy(crate::layout::image::offset, image))
}

/// bwgame.h:13334-13345 (12 lines). C++: `xy get_image_map_position(const image_t* image) const`
pub fn get_image_map_position<M: Mem>(g: &GameState<'_, M>, image: ImageId) -> Xy {
    let mut map_pos = get_image_center_map_position(g, image);
    let grp = grp_of(g, g.get(image::image_type, image));
    // `frames.at(frame_index)` throws when out of range; an unknown frame has no geometry (zeros)
    let fi = g.get(image::frame_index, image);
    let frame = if fi < grp[3] { g.t.geom.grp_frames.get((grp[2] + fi) as usize).unwrap_or([0; 4]) } else { [0; 4] };
    let w2 = (grp[0] / 2) as i32;
    let h2 = (grp[1] / 2) as i32;
    if g.get(image::flags, image) & image_t::flag_horizontally_flipped != 0 {
        map_pos.x = map_pos.x.wrapping_add(w2.wrapping_sub(frame[0].wrapping_add(frame[2])));
    } else {
        map_pos.x = map_pos.x.wrapping_add(frame[0].wrapping_sub(w2));
    }
    if g.get(image::flags, image) & image_t::flag_y_frozen != 0 {
        map_pos.y = g.get(image::frozen_y_value, image);
    } else {
        map_pos.y = map_pos.y.wrapping_add(frame[1].wrapping_sub(h2));
    }
    map_pos
}

/// bwgame.h:13347-13357 (11 lines). C++: `xy get_image_lo_offset(const image_t* image, size_t lo_index, size_t offset_index, bool use_frame_index_offset = false) const`
/// NOTE: this `&GameState` form cannot raise the C++ `error()` (a missing lo entry); it returns (0,0) then. Group-C code calls
/// `lo_offset` (same lookup, flags `ErrorFlag::Invariant`). Unreachable for data where every referenced lo entry exists.
pub fn get_image_lo_offset<M: Mem>(g: &GameState<'_, M>, image: ImageId, lo_index: u32, offset_index: u32, use_frame_index_offset: bool) -> Xy {
    let frame = if use_frame_index_offset { g.get(image::frame_index_offset, image) } else { g.get(image::frame_index, image) };
    let it = g.get(image::image_type, image);
    let mut r = lo_at(g, it, lo_index, frame, offset_index);
    if g.get(image::flags, image) & image_t::flag_horizontally_flipped != 0 {
        r.x = r.x.wrapping_neg();
    }
    r
}

/// bwgame.h:13477-13481 (5 lines). C++: `int unit_sprite_size(unit_type_autocast ut) const`
pub fn unit_sprite_size<M: Mem>(g: &GameState<'_, M>, ut: UnitTypeId) -> i32 {
    if cm::ut_flag(g, ut, enums::unit_type_t::flag_sprite_size_medium) {
        return 1;
    }
    if cm::ut_flag(g, ut, enums::unit_type_t::flag_sprite_size_large) {
        return 2;
    }
    0
}

/// bwgame.h:13483-13486 (4 lines). C++: `image_t* create_sized_image(unit_t* u, ImageTypes small_image, bool on_subunit = true, int image_order = image_order_top)`
pub fn create_sized_image<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, small_image: ImageTypeId, on_subunit: bool, image_order: i32) -> ImageId {
    let ut = g.get(unit::unit_type, u);
    let image = (small_image as i32 + unit_sprite_size(g, ut)) as ImageTypeId;
    let sub = g.get(unit::subunit, u);
    let target = if on_subunit && sub != NIL { sub } else { u };
    create_image(g, image, usprite(g, target), Xy { x: 0, y: 0 }, image_order, NIL)
}

/// bwgame.h:14536-14544 (9 lines). C++: `thingy_t* new_thingy()`
pub fn new_thingy<M: Mem>(g: &mut GameState<'_, M>) -> ThingyId {
    let l = list(game::free_thingies, 0);
    if !g.list_empty(l) {
        return g.list_pop_front(l, thingy::link);
    }
    // `st.thingies.size() >= 500` -> nullptr; our cap is THINGY_CAP (a smaller cap is a CapExceeded, not a BW-legal null)
    let n = g.get0(game::thingies_allocated);
    if n >= THINGY_CAP {
        g.fail(ErrorFlag::CapExceeded, CapKind::Thingy as u32);
        return NIL;
    }
    g.set0(game::thingies_allocated, n + 1);
    thingy_slot(n) as u16
}

/// bwgame.h:14546-14551 (6 lines). C++: `bool initialize_thingy(thingy_t* t, const sprite_type_t* sprite_type, xy pos, int owner)`
pub fn initialize_thingy<M: Mem>(g: &mut GameState<'_, M>, t: ThingyId, sprite_type: SpriteTypeId, pos: Xy, owner: i32) -> bool {
    g.set(thingy::hp, t, 1); // 1_fp8 is raw 1
    let s = create_sprite(g, sprite_type, pos, owner);
    g.set(thingy::sprite, t, s);
    s != NIL
}

/// bwgame.h:14553-14563 (11 lines). C++: `thingy_t* create_thingy(const sprite_type_t* sprite_type, xy pos, int owner)`
pub fn create_thingy<M: Mem>(g: &mut GameState<'_, M>, sprite_type: SpriteTypeId, pos: Xy, owner: i32) -> ThingyId {
    let t = new_thingy(g);
    if t == NIL {
        return NIL;
    }
    if !initialize_thingy(g, t, sprite_type, pos, owner) {
        g.list_push_front(list(game::free_thingies, 0), thingy::link, t);
        return NIL;
    }
    let n = g.get0(game::active_thingies_size);
    g.set0(game::active_thingies_size, n + 1);
    g.list_insert_second(list(game::active_thingies, 0), thingy::link, t);
    t
}

/// bwgame.h:14565-14571 (7 lines). C++: `thingy_t* create_thingy_at_image(const image_t* parent_image, const sprite_type_t* sprite_type, xy offset, int elevation_level)`
pub fn create_thingy_at_image<M: Mem>(g: &mut GameState<'_, M>, parent_image: ImageId, sprite_type: SpriteTypeId, offset: Xy, elevation_level: i32) -> ThingyId {
    let pos = xadd(xadd(spos(g, g.get(image::sprite, parent_image)), g.get_xy(crate::layout::image::offset, parent_image)), offset);
    let t = create_thingy(g, sprite_type, pos, 0);
    if t == NIL {
        return NIL;
    }
    let ts = usprite(g, t);
    g.set(crate::layout::sprite::elevation_level, ts, elevation_level);
    if !cm::us_hidden(g, t) {
        let v = crate::vision_fog_creep::tile_visibility(g, spos(g, ts));
        set_sprite_visibility(g, ts, v as i32);
    }
    t
}

/// bwgame.h:15228-15256 (29 lines). C++: `void initialize_image(image_t* image, const image_type_t* image_type, sprite_t* sprite, xy offset)`
pub fn initialize_image<M: Mem>(g: &mut GameState<'_, M>, image: ImageId, image_type: ImageTypeId, sprite: SpriteId, offset: Xy) {
    g.set(image::image_type, image, image_type);
    // image->grp: not stored (geometry is looked up by image type)
    let row = image_row(g, image_type);
    let mut flags = 0u32;
    if row.has_directional_frames != 0 {
        flags |= image_t::flag_has_directional_frames;
    }
    if row.is_clickable != 0 {
        flags |= image_t::flag_clickable;
    }
    let modifier = row.modifier;
    g.set(image::flags, image, flags);
    g.set(image::frame_index_base, image, 0);
    g.set(image::frame_index_offset, image, 0);
    g.set(image::frame_index, image, 0);
    g.set(image::sprite, image, sprite);
    g.set_xy(crate::layout::image::offset, image, offset);
    g.set(image::modifier_data1, image, 0);
    g.set(image::modifier_data2, image, 0);
    g.set(image::script_id, image, NIL); // current_script = nullptr
    g.set(image::program_counter, image, 0);
    g.set(image::return_address, image, 0);
    g.set(image::animation, image, 0);
    g.set(image::wait, image, 0);
    if modifier == 14 {
        let owner = g.get(crate::layout::sprite::owner, sprite) as i32;
        g.set(image::modifier_data1, image, owner);
        g.set(image::modifier_data2, image, 0);
    } else if modifier == 9 {
        // some color shift stuff based on the tileset (C++ leaves it unimplemented too)
    }
}

/// bwgame.h:15258-15262 (5 lines). C++: `void destroy_image(image_t* image)`
pub fn destroy_image<M: Mem>(g: &mut GameState<'_, M>, image: ImageId) {
    // image->grp = nullptr: not stored
    let sp = g.get(image::sprite, image);
    g.list_remove(list(crate::layout::sprite::images, sp as u32), image::link, image);
    g.list_insert_second(list(game::free_images, 0), image::link, image);
}

/// bwgame.h:15270-15295 (26 lines). C++: `image_t* create_image(const image_type_t* image_type, sprite_t* sprite, xy offset, int order, image_t* relimg = nullptr)`
pub fn create_image<M: Mem>(g: &mut GameState<'_, M>, image_type: ImageTypeId, sprite: SpriteId, offset: Xy, order: i32, relimg: ImageId) -> ImageId {
    if image_type >= enums::image_types::None {
        bw_error(g, 15271); // error("attempt to create image of null type")
        return NIL;
    }
    let fl = list(game::free_images, 0);
    if g.list_empty(fl) {
        g.fail(ErrorFlag::CapExceeded, CapKind::Image as u32);
        return NIL;
    }
    let image = g.list_pop_front(fl, image::link); // top() + pop()
    let il = list(crate::layout::sprite::images, sprite as u32);
    if g.list_empty(il) {
        g.set(crate::layout::sprite::main_image, sprite, image);
        g.list_push_front(il, image::link, image);
    } else if order == IMAGE_ORDER_TOP {
        g.list_push_front(il, image::link, image);
    } else if order == IMAGE_ORDER_BOTTOM {
        g.list_push_back(il, image::link, image);
    } else {
        let mut relimg = relimg;
        if relimg == NIL {
            relimg = g.get(crate::layout::sprite::main_image, sprite);
        }
        if order == IMAGE_ORDER_ABOVE {
            g.list_insert_before(il, image::link, relimg, image);
        } else {
            let after = g.link_next(image::link, relimg);
            g.list_insert_before(il, image::link, after, image);
        }
    }
    initialize_image(g, image, image_type, sprite, offset);
    let row = image_row(g, image_type);
    let (modifier, has_anims, script) = (row.modifier, row.has_iscript_animations != 0, row.iscript_id);
    set_image_modifier(g, image, modifier);
    cm::i_set_flag_2(g, image, image_t::flag_has_iscript_animations, has_anims);
    isc::iscript_set_script(g, image, script);
    if !isc::iscript_run_anim(g, image, iscript_anims::Init) {
        bw_error(g, 15292); // error("create_image: image destroyed")
    }
    image
}

/// bwgame.h:15297-15304 (8 lines). C++: `void destroy_sprite(sprite_t* sprite)`
pub fn destroy_sprite<M: Mem>(g: &mut GameState<'_, M>, sprite: SpriteId) {
    // `&*i++`: next is read before the body
    let mut i = g.list_front(list(crate::layout::sprite::images, sprite as u32));
    while i != NIL {
        let next = g.link_next(image::link, i);
        destroy_image(g, i);
        i = next;
    }
    remove_sprite_from_tile_line(g, sprite);
    g.list_insert_second(list(game::free_sprites, 0), crate::layout::sprite::link, sprite);
}

/// bwgame.h:15306-15340 (35 lines). C++: `sprite_t* create_sprite(const sprite_type_t* sprite_type, xy pos, int owner)`
pub fn create_sprite<M: Mem>(g: &mut GameState<'_, M>, sprite_type: SpriteTypeId, pos: Xy, owner: i32) -> SpriteId {
    if sprite_type >= enums::sprite_types::None {
        bw_error(g, 15307); // error("attempt to create sprite of null type")
        return NIL;
    }
    let fl = list(game::free_sprites, 0);
    if g.list_empty(fl) {
        g.fail(ErrorFlag::CapExceeded, CapKind::Sprite as u32);
        return NIL;
    }
    let sprite = g.list_pop_front(fl, crate::layout::sprite::link);

    // initialize_sprite lambda
    let ok = 'init: {
        if (pos.x as u32) >= g.get0(game::map_width) || (pos.y as u32) >= g.get0(game::map_height) {
            break 'init false;
        }
        g.set(crate::layout::sprite::owner, sprite, owner as u8);
        g.set(crate::layout::sprite::sprite_type, sprite, sprite_type);
        g.set(crate::layout::sprite::flags, sprite, 0);
        g.set_xy(crate::layout::sprite::position, sprite, pos);
        g.set(crate::layout::sprite::visibility_flags, sprite, !0u32);
        g.set(crate::layout::sprite::elevation_level, sprite, 4);
        g.set(crate::layout::sprite::selection_timer, sprite, 0);
        g.set_at(crate::layout::sprite::images, sprite, 0, NIL); // images.clear()
        g.set_at(crate::layout::sprite::images, sprite, 1, NIL);
        let srow = sprite_row(g, sprite_type);
        let (visible, img) = (srow.visible != 0, srow.image as ImageTypeId);
        if !visible {
            let f = g.get(crate::layout::sprite::flags, sprite);
            g.set(crate::layout::sprite::flags, sprite, f | sprite_t::flag_hidden);
            set_sprite_visibility(g, sprite, 0);
        }
        if create_image(g, img, sprite, Xy { x: 0, y: 0 }, IMAGE_ORDER_ABOVE, NIL) == NIL {
            break 'init false;
        }
        let main = g.get(crate::layout::sprite::main_image, sprite);
        let grp = grp_of(g, g.get(image::image_type, main));
        g.set(crate::layout::sprite::width, sprite, grp[0].min(0xff));
        g.set(crate::layout::sprite::height, sprite, grp[1].min(0xff));
        true
    };
    if !ok {
        g.list_insert_second(fl, crate::layout::sprite::link, sprite);
        return NIL;
    }
    add_sprite_to_tile_line(g, sprite);
    sprite
}

/// bwgame.h:16365-16376 (12 lines). C++: `void replace_sprite_images(sprite_t* sprite, const image_type_t* new_image_type, direction_t heading)`
pub fn replace_sprite_images<M: Mem>(g: &mut GameState<'_, M>, sprite: SpriteId, new_image_type: ImageTypeId, heading: Dir) {
    let mut i = g.list_front(list(crate::layout::sprite::images, sprite as u32));
    while i != NIL {
        let next = g.link_next(image::link, i);
        destroy_image(g, i);
        i = next;
    }
    create_image(g, new_image_type, sprite, Xy { x: 0, y: 0 }, IMAGE_ORDER_ABOVE, NIL);
    let mut i = g.list_front(list(crate::layout::sprite::images, sprite as u32));
    while i != NIL {
        set_image_heading(g, i, heading);
        i = g.link_next(image::link, i);
    }
}

/// bwgame.h:16443-16463 (21 lines). C++: `void set_construction_graphic(unit_t* u, bool animated)`
pub fn set_construction_graphic<M: Mem>(g: &mut GameState<'_, M>, u: UnitId, animated: bool) {
    let requires_detector_or_cloaked = cm::u_requires_detector(g, u) || cm::u_cloaked(g, u);
    let mut modifier_data1 = 0;
    let mut modifier_data2 = 0;
    let sp = usprite(g, u);
    if requires_detector_or_cloaked {
        let main = g.get(crate::layout::sprite::main_image, sp);
        modifier_data1 = g.get(image::modifier_data1, main);
        modifier_data2 = g.get(image::modifier_data2, main);
    }
    // make_thingy_setter(iscript_unit, u): restored at scope end
    let prev_unit = g.sc.iscript_unit;
    g.sc.iscript_unit = u;
    let ut = g.get(unit::unit_type, u);
    let mut construction_image = cm::unit_row(g, ut).construction_animation as ImageTypeId;
    // `!construction_image` is the None id; `(int)construction_image->id == 0` is a second null-like case of OpenBW
    if !animated || construction_image >= enums::image_types::None || construction_image == 0 {
        let st = g.get(crate::layout::sprite::sprite_type, sp);
        construction_image = sprite_row(g, st).image as ImageTypeId;
    }
    let heading = g.get(flingy::heading, u);
    replace_sprite_images(g, sp, construction_image, heading);

    if requires_detector_or_cloaked {
        let (rd, cl, bu) = (cm::u_requires_detector(g, u), cm::u_cloaked(g, u), cm::u_burrowed(g, u));
        crate::spells_tech::set_sprite_cloak_modifier(g, sp, rd, cl, bu, modifier_data1, modifier_data2);
    }

    ul::apply_unit_effects(g, u);
    let s = ul::damage_overlay_states(g, u);
    g.set(unit::damage_overlay_state, u, s);
    g.sc.iscript_unit = prev_unit;
}
