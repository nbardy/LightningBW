//! The per-frame driver, in OpenBW's exact call order (bwgame.h:13191 `next_frame`, 13088 `process_frame`,
//! 12879 `update_units`, 12980 `update_bullets`, 13015 `update_thingies`, 8448 `update_unit`).
//! Implemented in wave 1; every callee is a stub with the same name in its subsystem module.
//!
//! List-walking rule (bit-exactness): C++ `for (T* u : ptr(list))` reads `u->link.next` AFTER the body, while
//! `for (auto i = ...;;) { T* u = &*i++; ...}` reads it BEFORE. Both are reproduced below; `list_remove` leaves the
//! removed node's link stale, as `intrusive_list` does.
use crate::common::*;
use crate::enums;
use crate::game::*;
use crate::layout::*;
use crate::mem::*;
use crate::types::*;
use crate::{collision_repulse as _c, flingy_movement as fm, iscript as isc, orders_combat as oc, orders_build_production as obp,
    spells_tech as st, sprites_images as si, unit_lifecycle as ul, vision_fog_creep as vf, weapons_bullets_damage as wbd};

/// `profile` feature: bracket one per-entity call (crate::prof); without the feature it is just the call.
macro_rules! prof {
    ($g:ident, $site:ident, $u:expr, $call:expr) => {{
        #[cfg(feature = "profile")]
        let __t = crate::prof::begin($g, crate::prof::Site::$site, $u as u32);
        let __r = $call;
        #[cfg(feature = "profile")]
        crate::prof::end($g, crate::prof::Site::$site, $u as u32, __t);
        __r
    }};
}

/// bwgame.h:13191-13195
pub fn next_frame<M: Mem>(g: &mut GameState<'_, M>) {
    let f = g.get0(game::current_frame);
    g.set0(game::current_frame, f.wrapping_add(1));
    #[cfg(feature = "profile")]
    crate::prof::frame_begin();
    process_frame(g);
    process_triggers(g);
    #[cfg(feature = "profile")]
    crate::prof::frame_end();
}

/// bwgame.h:13088-13102
pub fn process_frame<M: Mem>(g: &mut GameState<'_, M>) {
    vf::recede_creep(g);

    let mut c = g.get0(game::update_tiles_countdown);
    if c == 0 {
        c = 100;
    }
    c -= 1;
    g.set0(game::update_tiles_countdown, c);
    g.sc.update_tiles = c == 0;

    if g.sc.update_tiles {
        // every 100 frames: fog reset (`v.visible = 0xff` for all tiles)
        let n = g.get0(game::map_tile_width) * g.get0(game::map_tile_height);
        g.fill(map::tile_visible, 0u32, n, 0xffu8);
    }

    update_units(g);
    update_bullets(g);
    update_thingies(g);
}

/// bwgame.h:13106-13190. Only Melee.trg is modelled: per occupied player two triggers, each firing once.
/// T0 (Command, group 13, unit 231 "Buildings", AtMost 0 -> Defeat); T1 (Opponents, group 13, AtMost 0 -> Victory).
/// (`bench/build/openbw_bench --mode dump-trg` prints the loaded triggers.) No Wait/Preserve actions exist in them,
/// so `trigger_waiting` / `trigger_wait_timers` are not needed.
// parity fix: was a no-op; OpenBW's melee defeat (remove_player -> units become neutral) drives the end of TvZ games.
pub fn process_triggers<M: Mem>(g: &mut GameState<'_, M>) {
    #[cfg(feature = "profile")]
    let _pg = crate::prof::Sub::new(crate::prof::Subs::Triggers);
    let t = g.get0(game::trigger_timer);
    if t != 0 {
        g.set0(game::trigger_timer, t - 1);
        return;
    }
    g.set0(game::trigger_timer, 30);
    let mut ets = [0i32; 12]; // execute_trigger_struct::victory_state
    let mut any = false;
    let active = crate::game_init::active_players(g);
    for i in 0..12i32 {
        if active & (1 << i) == 0 {
            continue;
        }
        let mut bits = g.get(player::melee_triggers, i as u32);
        let c = g.get(player::controller, i as u32);
        let playing = c == crate::enums::player_t::controller_occupied || c == crate::enums::player_t::controller_computer_game;
        if bits & 1 != 0 && g.get(player::building_counts, i as u32) <= 0 {
            // action 2 (defeat); the trigger is then done (rt.flags |= 8)
            if playing {
                ets[i as usize] = 2;
            }
            bits &= !1;
            any = true;
        }
        if bits & 2 != 0 {
            // trigger_opponent_count(i, 13): players n (active, n != i, not mutually allied) summed over trigger_players(i, 13) = {i}
            let mut n_opp = 0;
            for n in 0..12i32 {
                if n != i
                    && crate::game_init::player_slot_active(g, n)
                    && (g.get_at(player::alliances, i as u32, n as u32) != 2 || g.get_at(player::alliances, n as u32, i as u32) != 2)
                {
                    n_opp += 1;
                }
            }
            if n_opp <= 0 {
                if playing {
                    ets[i as usize] = 3; // action 1 (victory)
                }
                bits &= !2;
                any = true;
            }
        }
        g.set(player::melee_triggers, i as u32, bits);
    }
    if !any {
        return;
    }
    let mut winners = 0;
    for p in 0..12i32 {
        if active & (1 << p) != 0 && g.get(player::victory_state, p as u32) >= 3 {
            winners += 1;
        }
    }
    if winners != 0 {
        for p in 0..12i32 {
            if active & (1 << p) != 0 && ets[p as usize] == 0 {
                ets[p as usize] = 2;
            }
        }
        let mut initially_active_count = 0;
        for p in 0..12u32 {
            if g.get(player::initially_active, p) {
                initially_active_count += 1;
            }
        }
        if winners == initially_active_count {
            for p in 0..12u32 {
                if g.get(player::initially_active, p) {
                    ets[p as usize] = 5;
                }
            }
        }
    }
    for i in 0..8i32 {
        let s = ets[i as usize];
        if s != g.get(player::victory_state, i as u32) {
            // (C++ quirk kept: an already-defeated player's state is overwritten with this call's 0)
            g.set(player::victory_state, i as u32, s);
            if s == 2 {
                crate::game_init::remove_player(g, i);
            }
        }
        if s != 0 && s != 4 {
            g.set(player::melee_triggers, i as u32, 0u8);
        }
    }
}

/// bwgame.h:12879-12978
pub fn update_units<M: Mem>(g: &mut GameState<'_, M>) {
    #[cfg(feature = "skip")]
    crate::skip::sync(g);
    let vis = list(game::visible_units, 0);
    let link = thingy::link;

    let c = g.get0(game::order_timer_counter) - 1;
    g.set0(game::order_timer_counter, c);
    if c == 0 {
        g.set0(game::order_timer_counter, 150);
        let mut v = 0;
        let mut u = g.list_front(vis);
        while u != NIL {
            g.set(unit::order_process_timer, u, v);
            v += 1;
            if v == 8 {
                v = 0;
            }
            u = g.link_next(link, u);
        }
    }
    let c = g.get0(game::secondary_order_timer_counter) - 1;
    g.set0(game::secondary_order_timer_counter, c);
    if c == 0 {
        g.set0(game::secondary_order_timer_counter, 300);
        let mut v = 0;
        let mut u = g.list_front(vis);
        while u != NIL {
            g.set(unit::secondary_order_timer, u, v);
            v += 1;
            if v == 30 {
                v = 0;
            }
            u = g.link_next(link, u);
        }
    }

    st::update_disruption_web(g);

    // dead_units: `&*i++` (next read before the body)
    let mut u = g.list_front(list(game::dead_units, 0));
    while u != NIL {
        let next = g.link_next(link, u);
        g.sc.iscript_flingy = u;
        g.sc.iscript_unit = u;
        prof!(g, Dead, u, ul::update_dead_unit(g, u));
        u = next;
    }

    // visible_units: range-for (next read after the body)
    let mut u = g.list_front(vis);
    while u != NIL {
        g.sc.iscript_flingy = u;
        g.sc.iscript_unit = u;
        // skip: `UM_Lump` (~150 neutral resources per frame) is `return false`, so off fog frames and without a subunit
        // update_unit_movement writes nothing (execute_movement returns update_tiles == false, no subunit step).
        #[cfg(feature = "skip")]
        if !g.sc.update_tiles && g.get(unit::movement_state, u) == enums::movement_states::UM_Lump && g.get(unit::subunit, u) == NIL {
            u = g.link_next(link, u);
            continue;
        }
        prof!(g, Move, u, fm::update_unit_movement(g, u));
        u = g.link_next(link, u);
    }

    if g.sc.update_tiles {
        let mut u = g.list_front(list(game::map_revealer_units, 0));
        while u != NIL {
            vf::refresh_unit_vision(g, u);
            u = g.link_next(link, u);
        }
    }

    let mut u = g.list_front(vis);
    while u != NIL {
        #[cfg(not(feature = "skip"))]
        prof!(g, Sprite, u, si::update_unit_sprite(g, u));
        #[cfg(feature = "skip")]
        prof!(g, Sprite, u, crate::skip::update_unit_sprite(g, u));
        if u_cloaked(g, u) || u_requires_detector(g, u) {
            g.set(unit::cloak_counter, u, 0);
            let t = g.get(unit::secondary_order_timer, u);
            if t != 0 {
                g.set(unit::secondary_order_timer, u, t - 1);
            } else {
                vf::update_unit_detected_flags(g, u);
                g.set(unit::secondary_order_timer, u, 30);
            }
        }
        u = g.link_next(link, u);
    }

    let mut u = g.list_front(vis);
    while u != NIL {
        let next = g.link_next(link, u);
        g.sc.iscript_flingy = u;
        g.sc.iscript_unit = u;
        update_unit(g, u);
        u = next;
    }

    let mut u = g.list_front(list(game::hidden_units, 0));
    while u != NIL {
        let next = g.link_next(link, u);
        if u_cloaked(g, u) || u_requires_detector(g, u) {
            g.set(unit::cloak_counter, u, 0);
        }
        g.sc.iscript_flingy = u;
        g.sc.iscript_unit = u;
        prof!(g, Hidden, u, oc::update_hidden_unit(g, u));
        u = next;
    }

    let cl = list(game::cloaked_units, 0);
    let mut u = g.list_front(cl);
    while u != NIL {
        let next = g.link_next(unit::cloaked_unit_link, u);
        if g.get(unit::cloak_counter, u) == 0 {
            g.list_remove(cl, unit::cloaked_unit_link, u);
            g.set_at(unit::cloaked_unit_link, u, 0, NIL);
            g.set_at(unit::cloaked_unit_link, u, 1, NIL);
            u_unset_status_flag(g, u, enums::unit_t::status_flag_passively_cloaked);
            st::decloak_unit(g, u);
        } else {
            if !u_burrowed(g, u)
                && g.get(unit::secondary_order_type, u) == enums::orders::Cloak
                && g.get(unit::cloak_counter, u) == 1
                && u_passively_cloaked(g, u)
            {
                u_unset_status_flag(g, u, enums::unit_t::status_flag_passively_cloaked);
            }
            if !u_requires_detector(g, u) {
                st::cloak_unit(g, u);
            }
        }
        u = next;
    }

    if g.get0(game::update_psionic_matrix) {
        st::update_psionic_matrix(g);
    }

    let idx = (g.get0(game::recent_lurker_hit_current_index) + 1) % LURKER_RING;
    g.set0(game::recent_lurker_hit_current_index, idx);
    g.set_at(game::recent_lurker_hit_len, 0u32, idx, 0u8);

    let mut u = g.list_front(list(game::map_revealer_units, 0));
    while u != NIL {
        let next = g.link_next(link, u);
        g.sc.iscript_flingy = u;
        g.sc.iscript_unit = u;
        update_unit(g, u);
        u = next;
    }

    g.sc.iscript_flingy = NIL;
    g.sc.iscript_unit = NIL;
}

/// Subunit chain depth. OpenBW recurses `update_unit(u->subunit)` only while `!ut_turret(u)`; a turret's
/// subunit is its base, so the chain is at most base -> turret. 4 leaves slack; deeper raises `Invariant`.
const SUBUNIT_DEPTH: usize = 4;

/// bwgame.h:8448-8467. The C++ recursion is unrolled into a bounded chain: bodies run outer-to-inner, then each
/// unit's sprite iscript runs inner-to-outer with `iscript_unit` set to that unit (what `make_thingy_setter` does).
pub fn update_unit<M: Mem>(g: &mut GameState<'_, M>, u: UnitId) {
    let mut chain = [NIL; SUBUNIT_DEPTH];
    let mut n = 0usize;
    let mut cur = u;
    let outer_ctx = g.sc.iscript_unit;
    loop {
        chain[n] = cur;
        n += 1;
        // skip: a dormant unit's three updates are its countdowns only (skip::tick_dormant)
        #[cfg(feature = "skip")]
        if crate::skip::tick_dormant(g, cur) {
            break; // dormant units have no subunit
        }
        prof!(g, Values, cur, st::update_unit_values(g, cur));
        prof!(g, Main, cur, oc::execute_main_order(g, cur));
        prof!(g, Second, cur, obp::execute_secondary_order(g, cur));
        #[cfg(feature = "skip")]
        crate::skip::classify(g, cur);
        let sub = g.get(unit::subunit, cur);
        let ut = g.get(unit::unit_type, cur);
        if sub == NIL || ut_turret(g, ut) {
            break;
        }
        if n == SUBUNIT_DEPTH {
            g.fail(ErrorFlag::Invariant, 8448);
            break;
        }
        g.sc.iscript_unit = sub; // ius: set for the subunit's whole update
        cur = sub;
    }
    while n > 0 {
        n -= 1;
        let c = chain[n];
        g.sc.iscript_unit = c;
        let sp = g.get(thingy::sprite, c);
        if sp != NIL && !prof!(g, Iscript, c, isc::iscript_execute_sprite(g, sp)) {
            g.set(thingy::sprite, c, NIL);
        }
        if g.get(thingy::sprite, c) == NIL && !unit_dead(g, c) {
            g.fail(ErrorFlag::Invariant, 8448); // C++ error("update_unit: unit has null sprite")
        }
    }
    g.sc.iscript_unit = outer_ctx;
}

/// bwgame.h:12980-12996. `b` ids are flingy slots (`UNIT_CAP..`).
pub fn update_bullets<M: Mem>(g: &mut GameState<'_, M>) {
    let mut b = g.list_front(list(game::active_bullets, 0));
    while b != NIL {
        let next = g.link_next(thingy::link, b);
        #[cfg(feature = "profile")]
        let __t = crate::prof::begin(g, crate::prof::Site::Bullet, b as u32);
        g.sc.iscript_bullet = b;
        g.sc.iscript_flingy = b;
        let sp = g.get(thingy::sprite, b);
        if sp != NIL {
            if !us_hidden(g, b) {
                let pos = g.get_xy(sprite::position, sp);
                let vis = vf::tile_visibility(g, pos) as i32;
                si::set_sprite_visibility(g, sp, vis);
            }
            if !isc::iscript_execute_sprite(g, sp) {
                g.set(thingy::sprite, b, NIL);
            }
        }
        if g.get(thingy::sprite, b) == NIL && g.get(bullet::bullet_state, b) != enums::bullet_t::state_dying {
            g.fail(ErrorFlag::Invariant, 12992); // "non-dying bullet has null sprite"
        }
        wbd::bullet_execute(g, b);
        #[cfg(feature = "profile")]
        crate::prof::end(g, crate::prof::Site::Bullet, b as u32, __t);
        b = next;
    }
    g.sc.iscript_bullet = NIL;
    g.sc.iscript_flingy = NIL;
}

/// bwgame.h:13004-13013
pub fn update_thingy<M: Mem>(g: &mut GameState<'_, M>, t: ThingyId) {
    let sp = g.get(thingy::sprite, t);
    let spt = g.get(sprite::sprite_type, sp);
    if si::sprite_is_doodad(g, spt) {
        si::set_sprite_visibility(g, sp, !0);
    } else if !us_hidden(g, t) {
        let pos = g.get_xy(sprite::position, sp);
        let vis = vf::tile_visibility(g, pos) as i32;
        si::set_sprite_visibility(g, sp, vis);
    }
    if !isc::iscript_execute_sprite(g, sp) {
        g.set(thingy::sprite, t, NIL);
        let n = g.get0(game::active_thingies_size);
        g.set0(game::active_thingies_size, n.wrapping_sub(1));
        g.list_remove(list(game::active_thingies, 0), thingy::link, t);
        g.list_insert_second(list(game::free_thingies, 0), thingy::link, t);
    }
}

/// bwgame.h:13015-13020
pub fn update_thingies<M: Mem>(g: &mut GameState<'_, M>) {
    let mut t = g.list_front(list(game::active_thingies, 0));
    while t != NIL {
        let next = g.link_next(thingy::link, t);
        prof!(g, Thingy, t, update_thingy(g, t));
        t = next;
    }
}
