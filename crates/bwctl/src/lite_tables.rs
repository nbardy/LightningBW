//! BW-lite static tables: one packed `TypeRow` per unit type, with attack timing derived by walking the iscript
//! (design section 3) and walk speed derived from the Walking animation. `validate` checks the timings against the
//! exact engine: every weapon attacks a dummy on `bw-sim`, and the logged fire-to-damage delay must equal
//! `t_dmg + flight` within one frame.
use anyhow::{bail, Result};
use bw_data::{dat::UnitRow, GameData};
use bw_lite::{TypeRow, Tables, Weap, MAXT, WK_APPEAR, WK_BOUNCE, WK_FLY, WK_MELEE, WK_NONE};

const ANIM_GND_ATTK_RPT: usize = 5;
const ANIM_AIR_ATTK_RPT: usize = 6;
const ANIM_WALKING: usize = 11;

// raw iscript opcodes (bw-data iscript.rs)
const OP_WAIT: i32 = 5;
const OP_WAITRAND: i32 = 6;
const OP_GOTO: i32 = 7;
const OP_END: i32 = 22;
const OP_DOMISSILEDAMAGE: i32 = 27;
const OP_ATTACKMELEE: i32 = 28;
const OP_ATTACKWITH: i32 = 37;
const OP_ATTACK: i32 = 38;
const OP_CASTSPELL: i32 = 39;
const OP_USEWEAPON: i32 = 40;
const OP_MOVE: i32 = 41;
const OP_GOTOREPEATATTK: i32 = 42;
const OP_ATTKSHIFTPROJ: i32 = 49;
const OP_SIGORDER: i32 = 36;
const OP_CALL: i32 = 53;
const OP_RETURN: i32 = 54;
const OP_SETFLSPEED: i32 = 55;

/// Timing numbers of one attack animation (frames from the animation start).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AttackTiming {
    /// first damage point: (min, max) over `waitrand` outcomes
    pub t_dmg: (i32, i32),
    /// `gotorepeatattk`
    pub t_lock: i32,
    /// damage points before `gotorepeatattk`
    pub n_hits: i32,
}

fn script_of(d: &GameData, unit: usize) -> usize {
    let f = &d.flingy[d.units[unit].flingy as usize];
    let image = d.sprites[f.sprite as usize].image as usize;
    d.images[image].iscript_id as usize
}

fn is_damage_op(op: i32) -> bool {
    matches!(op, OP_DOMISSILEDAMAGE | OP_ATTACKMELEE | OP_ATTACKWITH | OP_ATTACK | OP_CASTSPELL | OP_USEWEAPON | OP_ATTKSHIFTPROJ)
}

/// Walk `anim` of iscript `script` linearly (branches fall through, `call`/`return` followed, back-edges end it).
pub fn walk_attack(d: &GameData, script: usize, anim: usize) -> Option<AttackTiming> {
    let is = &d.iscript;
    let [start, n] = *is.scripts.get(script)?;
    if anim as u32 >= n {
        return None;
    }
    let mut pc = *is.anim_pc.get(start as usize + anim)? as usize;
    if pc == 0 {
        return None;
    }
    let (mut tmin, mut tmax) = (0i32, 0i32);
    let mut first: Option<(i32, i32)> = None;
    let mut hits = 0;
    let mut stack: Vec<usize> = Vec::new();
    let mut seen: Vec<usize> = Vec::new();
    for _ in 0..2000 {
        if pc == 0 || pc >= is.program.len() {
            return None;
        }
        let op = is.program[pc];
        if is_damage_op(op) {
            if first.is_none() {
                first = Some((tmin, tmax));
            }
            hits += 1;
        }
        match op {
            OP_WAIT => {
                let w = is.program[pc + 1];
                tmin += w;
                tmax += w;
            }
            OP_WAITRAND => {
                tmin += is.program[pc + 1];
                tmax += is.program[pc + 2];
            }
            OP_GOTOREPEATATTK => {
                return Some(AttackTiming { t_dmg: first?, t_lock: tmin, n_hits: hits });
            }
            OP_END => return first.map(|f| AttackTiming { t_dmg: f, t_lock: tmin, n_hits: hits }),
            OP_GOTO => {
                let t = is.program[pc + 1] as usize;
                if seen.contains(&t) {
                    return first.map(|f| AttackTiming { t_dmg: f, t_lock: tmin, n_hits: hits });
                }
                seen.push(t);
                pc = t;
                continue;
            }
            OP_CALL => {
                stack.push(pc + is.ins_len(pc));
                pc = is.program[pc + 1] as usize;
                continue;
            }
            OP_RETURN => {
                pc = stack.pop()?;
                continue;
            }
            _ => {}
        }
        pc += is.ins_len(pc);
    }
    None
}

/// Frames from the start of `anim` to its `sigorder` (the bullet's Init script signals the engine that the bullet may
/// start moving: `bullet_state_init` waits for it). Linear walk, branches fall through.
pub fn walk_signal(d: &GameData, script: usize, anim: usize) -> Option<i32> {
    let is = &d.iscript;
    let [start, n] = *is.scripts.get(script)?;
    if anim as u32 >= n {
        return None;
    }
    let mut pc = *is.anim_pc.get(start as usize + anim)? as usize;
    let mut t = 0;
    let mut stack: Vec<usize> = Vec::new();
    for _ in 0..500 {
        if pc == 0 || pc >= is.program.len() {
            return None;
        }
        match is.program[pc] {
            OP_SIGORDER => return Some(t),
            OP_WAIT => t += is.program[pc + 1],
            OP_WAITRAND => t += is.program[pc + 1],
            OP_END => return None,
            OP_GOTO => {
                pc = is.program[pc + 1] as usize;
                continue;
            }
            OP_CALL => {
                stack.push(pc + is.ins_len(pc));
                pc = is.program[pc + 1] as usize;
                continue;
            }
            OP_RETURN => {
                pc = stack.pop()?;
                continue;
            }
            _ => {}
        }
        pc += is.ins_len(pc);
    }
    None
}

/// Average walking speed (fp8 px/frame) over one cycle of the Walking animation of an iscript-driven mover.
pub fn walk_speed(d: &GameData, script: usize) -> Option<i32> {
    let is = &d.iscript;
    let [start, n] = *is.scripts.get(script)?;
    if ANIM_WALKING as u32 >= n {
        return None;
    }
    let mut pc = *is.anim_pc.get(start as usize + ANIM_WALKING)? as usize;
    let (mut t, mut dist, mut v) = (0i64, 0i64, 0i64);
    // (pc, t, dist) at each goto target we leave, to measure the cycle when we come back
    let mut marks: Vec<(usize, i64, i64)> = Vec::new();
    for _ in 0..4000 {
        if pc == 0 || pc >= is.program.len() {
            return None;
        }
        let op = is.program[pc];
        match op {
            OP_SETFLSPEED => v = is.program[pc + 1] as i64,
            OP_MOVE => v = is.program[pc + 1] as i64 * 256,
            OP_WAIT => {
                let w = is.program[pc + 1] as i64;
                t += w;
                dist += v * w;
            }
            OP_WAITRAND => {
                let w = (is.program[pc + 1] + is.program[pc + 2]) as i64 / 2;
                t += w;
                dist += v * w;
            }
            OP_GOTO => {
                let tgt = is.program[pc + 1] as usize;
                if let Some(&(_, t0, d0)) = marks.iter().find(|m| m.0 == tgt) {
                    return if t > t0 { Some(((dist - d0) / (t - t0)) as i32) } else { None };
                }
                marks.push((tgt, t, dist));
                pc = tgt;
                continue;
            }
            OP_END => return None,
            _ => {}
        }
        pc += is.ins_len(pc);
    }
    None
}

fn weap(d: &GameData, units: &[UnitRow], unit: usize, air: bool) -> Weap {
    let u = &units[unit];
    let wid = if air { u.air_weapon } else { u.ground_weapon } as usize;
    if wid >= d.weapons.len() || wid == 130 {
        return Weap::default();
    }
    let w = &d.weapons[wid];
    // bullet_type: 0 fly, 1 follow, 2 appear at target unit, 3 persist, 4 appear at target pos, 5 appear at source,
    // 6 self destruct, 7 bounce, 8 attack target pos, 9 extend to max range
    let kind = match w.bullet_type {
        0 | 1 | 8 | 9 => WK_FLY,
        2 | 4 => WK_APPEAR,
        5 | 6 => WK_MELEE,
        7 => WK_BOUNCE,
        _ => WK_APPEAR,
    };
    let speed = if (w.flingy as usize) < d.flingy.len() { d.flingy[w.flingy as usize].top_speed } else { 0 };
    // bullet start-up: frames its Init script spends before `sigorder`
    let t_init = if kind == WK_FLY || kind == WK_BOUNCE || kind == WK_APPEAR {
        let f = &d.flingy[w.flingy as usize];
        let img = d.sprites[f.sprite as usize].image as usize;
        walk_signal(d, d.images[img].iscript_id as usize, 0).unwrap_or(0)
    } else {
        0
    };
    let tim = walk_attack(d, script_of(d, unit), if air { ANIM_AIR_ATTK_RPT } else { ANIM_GND_ATTK_RPT }).unwrap_or_default();
    Weap {
        kind: if kind == WK_FLY && speed == 0 { WK_APPEAR } else { kind },
        dmg: w.damage_amount * 256,
        dtype: w.damage_type,
        cooldown: w.cooldown,
        min_range: w.min_range,
        max_range: w.max_range,
        t_dmg: tim.t_dmg.0,
        t_dmg_span: tim.t_dmg.1 - tim.t_dmg.0,
        t_lock: tim.t_lock,
        speed: if kind == WK_FLY || kind == WK_BOUNCE { speed } else { 0 },
        acc: if kind == WK_FLY || kind == WK_BOUNCE { d.flingy[w.flingy as usize].acceleration } else { 0 },
        fwd: w.forward_offset,
        t_init,
        hits: u.max_ground_hits.max(1),
        angle: w.attack_angle,
    }
}

pub fn row(d: &GameData, units: &[UnitRow], unit: usize) -> TypeRow {
    let u = &units[unit];
    let f = &d.flingy[u.flingy as usize];
    let top = if f.movement_type == 2 { walk_speed(d, script_of(d, unit)).unwrap_or(f.top_speed) } else { f.top_speed };
    TypeRow {
        id: unit as i32,
        hp: u.hitpoints,
        shield: u.shield_points * 256,
        has_shield: u.has_shield,
        armor: u.armor,
        size: u.unit_size,
        flying: (u.flags & 4 != 0) as i32,
        top,
        acc: f.acceleration,
        turn: f.turn_rate,
        mtype: f.movement_type,
        acq: u.target_acquisition_range,
        dl: u.dim_left,
        du: u.dim_up,
        dr: u.dim_right,
        dd: u.dim_down,
        w: [weap(d, units, unit, false), weap(d, units, unit, true)],
    }
}

/// Tables for `types` (units.dat ids); a unit's compact `ty` is its index in `types`.
/// `units` = the per-map unit rows the exact engine uses (`Assets::units`: they carry fixed-up acquisition ranges).
pub fn build(d: &GameData, units: &[UnitRow], types: &[usize]) -> Result<Tables> {
    if types.len() > MAXT {
        bail!("at most {MAXT} types");
    }
    let mut t = Tables::default();
    for (i, &u) in types.iter().enumerate() {
        t.rows[i] = row(d, units, u);
    }
    Ok(t)
}

pub fn describe(t: &Tables, n: usize) -> String {
    let mut s = String::new();
    for r in t.rows.iter().take(n) {
        s += &format!(
            "type {:>3}: hp {} armor {} size {} fly {} top {} acc {} turn {} mt {} acq {} box {}/{}/{}/{}\n",
            r.id, r.hp / 256, r.armor, r.size, r.flying, r.top, r.acc, r.turn, r.mtype, r.acq, r.dl, r.du, r.dr, r.dd
        );
        for (i, w) in r.w.iter().enumerate() {
            if w.kind != WK_NONE {
                s += &format!(
                    "    {} weapon: kind {} dmg {} dtype {} cd {} range {}..{} t_dmg {}+rand{} t_lock {} speed {} t_init {} hits {} angle {}\n",
                    if i == 0 { "gnd" } else { "air" }, w.kind, w.dmg / 256, w.dtype, w.cooldown, w.min_range, w.max_range,
                    w.t_dmg, w.t_dmg_span, w.t_lock, w.speed, w.t_init, w.hits, w.angle
                );
            }
        }
    }
    s
}
