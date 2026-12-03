// Lightning-Macro, one lane = one whole game: line-for-line port of crates/bw-lightning/src/mac.rs (parity is checked
// on every state word). No barriers, no workgroup memory, no divides: the state is the private array S.

const DT: i32 = 24;
const MAX_FRAMES: i32 = 14400;
const MAX_TICKS: u32 = 600u;
const NC: u32 = 8u;
const SCV: u32 = 0u;
const MARINE: u32 = 1u;
const FIREBAT: u32 = 2u;
const MEDIC: u32 = 3u;
const NB: u32 = 10u;
const CC: u32 = 0u;
const DEPOT: u32 = 1u;
const REFINERY: u32 = 2u;
const RAX: u32 = 3u;
const FACTORY: u32 = 5u;
const STARPORT: u32 = 6u;
const NG: u32 = 3u;
const PLAN: u32 = 8u;
const NSQ: u32 = 4u;
const NCONS: u32 = 4u;
const NPROD: u32 = 12u;
const INC_N: i32 = 96;
const MIN: u32 = 0u;
const GAS: u32 = 1u;
const SUPU: u32 = 2u;
const SUPC: u32 = 3u;
const WORK: u32 = 4u;
const LAST: u32 = 5u;
const FLAGS: u32 = 6u;
const UPG: u32 = 7u;
const RES: u32 = 8u;
const BDMG: u32 = 9u;
const WDMG: u32 = 10u;
const HAVE: u32 = 11u;
const CONS: u32 = 13u;
const PROD: u32 = 21u;
const SQ: u32 = 33u;
const SQW: u32 = 7u;
const PW: u32 = 61u;
const FRAME: u32 = 122u;
const RESULT: u32 = 123u;
const NW: u32 = 124u;
const OUT_WORDS: u32 = 8u;

struct Tab {
  u_min: array<i32, 8>, u_gas: array<i32, 8>, u_sup: array<i32, 8>, u_time: array<i32, 8>, u_req: array<i32, 8>,
  u_hp: array<i32, 8>, u_rhp: array<i32, 8>, u_air: array<i32, 8>, u_hits: array<i32, 8>, u_fast: array<i32, 8>,
  u_wg: array<i32, 8>, u_ag: array<i32, 8>,
  b_min: array<i32, 10>, b_gas: array<i32, 10>, b_time: array<i32, 10>, b_sup: array<i32, 10>, b_hp: array<i32, 10>,
  b_req: array<i32, 10>, b_kill: array<i32, 10>,
  g_min: array<i32, 3>, g_minf: array<i32, 3>, g_gas: array<i32, 3>, g_gasf: array<i32, 3>, g_time: array<i32, 3>,
  g_timef: array<i32, 3>, g_bld: array<i32, 3>,
  plan_b: array<i32, 32>, plan_n: array<i32, 32>, mixu: array<i32, 48>,
  attack_at: array<i32, 4>, workers_per_base: array<i32, 4>, upg_max: array<i32, 12>,
  dps: array<i32, 64>, dps_w: array<i32, 64>, dps_a: array<i32, 64>, vs_bld: array<i32, 8>,
  recip: array<i32, 512>, inc: array<i32, 384>,
  gas_inc: i32, mine_start: i32, heal: i32,
  lag: array<i32, 162>, acc: array<i32, 162>, lost: array<i32, 18>,
  base_main: array<i32, 2>, nat: array<i32, 2>, next: array<i32, 256>, ticks: array<i32, 512>,
}

struct Params { batch: u32, kticks: u32, seed_base: u32, nverify: u32, strat0: i32, strat1: i32, peace: i32, pad: i32 }

@group(0) @binding(0) var<storage, read> T: Tab;
@group(0) @binding(1) var<uniform> P: Params;
@group(0) @binding(2) var<storage, read_write> st: array<u32>;
@group(0) @binding(3) var<storage, read_write> outp: array<u32>;
@group(0) @binding(4) var<storage, read_write> dump: array<u32>;

var<private> S: array<u32, 124>;

fn fmix(v: u32) -> u32 {
  var x = v;
  x ^= x >> 16u;
  x = x * 0x7feb352du;
  x ^= x >> 15u;
  x = x * 0x846ca68bu;
  x ^= x >> 16u;
  return x;
}
fn rng(seed: u32, f: i32, serial: i32, site: u32) -> u32 {
  let a = fmix(seed ^ (bitcast<u32>(f) * 0x9E3779B1u));
  return fmix(a ^ (bitcast<u32>(serial) * 0x85EBCA6Bu) ^ (site * 0xC2B2AE35u));
}

fn gi(i: u32) -> i32 { return bitcast<i32>(S[i]); }
fn si(i: u32, v: i32) { S[i] = bitcast<u32>(v); }
fn add(i: u32, v: i32) { S[i] = S[i] + bitcast<u32>(v); }

fn have(o: u32, b: u32) -> i32 {
  let hi = b >= 5u;
  let k = select(b, b - 5u, hi);
  return i32((S[o + HAVE + select(0u, 1u, hi)] >> (6u * k)) & 63u);
}
fn set_have(o: u32, b: u32, v: i32) {
  let hi = b >= 5u;
  let k = select(b, b - 5u, hi);
  let i = o + HAVE + select(0u, 1u, hi);
  S[i] = (S[i] & ~(63u << (6u * k))) | (u32(min(max(v, 0), 63)) << (6u * k));
}
fn have_mask(o: u32) -> i32 {
  var m = 0;
  for (var b = 0u; b < NB; b++) { if (have(o, b) > 0) { m |= 1 << b; } }
  return m;
}
fn count(q: u32, c: u32) -> i32 { return i32((S[q + 1u + (c >> 2u)] >> (8u * (c & 3u))) & 255u); }
fn set_count(q: u32, c: u32, v: i32) {
  let i = q + 1u + (c >> 2u);
  let sh = 8u * (c & 3u);
  S[i] = (S[i] & ~(255u << sh)) | (u32(min(v, 255)) << sh);
}
fn acc(q: u32, c: u32) -> i32 { return i32((S[q + 3u + (c >> 1u)] >> (16u * (c & 1u))) & 0xffffu); }
fn set_acc(q: u32, c: u32, v: i32) {
  let i = q + 3u + (c >> 1u);
  let sh = 16u * (c & 1u);
  S[i] = (S[i] & ~(0xffffu << sh)) | (u32(min(v, 0xffff)) << sh);
}
fn sq_empty(q: u32) -> bool { return S[q + 1u] == 0u && S[q + 2u] == 0u; }
fn reg(q: u32) -> i32 { return i32(S[q] & 15u); }
fn dest(q: u32) -> i32 { return i32((S[q] >> 4u) & 15u); }
fn eta(q: u32) -> i32 { return i32((S[q] >> 8u) & 0xfffu); }
fn set_loc(q: u32, r: i32, d: i32, e: i32) { S[q] = u32(r) | (u32(d) << 4u) | (u32(e) << 8u); }
fn sq(p: u32, i: u32) -> u32 { return p * PW + SQ + i * SQW; }
// Loops over a squad visit only the classes present (ascending, as the CPU reference does): most squads hold one or
// two of the eight, and every skipped class saves dynamically indexed private-memory reads.
fn nz4(w: u32) -> u32 {
  return select(0u, 1u, (w & 0xffu) != 0u) | select(0u, 2u, (w & 0xff00u) != 0u) | select(0u, 4u, (w & 0xff0000u) != 0u) | select(0u, 8u, (w & 0xff000000u) != 0u);
}
fn classes(q: u32) -> u32 { return nz4(S[q + 1u]) | (nz4(S[q + 2u]) << 4u); }
fn byte_sum(w: u32) -> u32 {
  let x = (w & 0x00ff00ffu) + ((w >> 8u) & 0x00ff00ffu);
  return (x + (x >> 16u)) & 0xffffu;
}
// completed combat units (classes 1..7) of player p
fn army_size(p: u32) -> i32 {
  var n = 0u;
  for (var i = 0u; i < NSQ; i++) {
    let q = sq(p, i);
    n += byte_sum(S[q + 1u] & 0xffffff00u) + byte_sum(S[q + 2u]);
  }
  return i32(n);
}
fn has_any(o: u32) -> bool { return (S[o + HAVE] | S[o + HAVE + 1u]) != 0u; }
fn cons_count(o: u32, b: u32, f: i32) -> i32 {
  var n = 0;
  for (var k = 0u; k < NCONS; k++) {
    let w = S[o + CONS + 2u * k];
    if ((w & 15u) == b + 1u && ((w >> 4u) & 1u) == 0u && i32(w >> 8u) <= f) { n += 1; }
  }
  return n;
}

fn init(seed: u32) {
  for (var i = 0u; i < NW; i++) { S[i] = 0u; }
  for (var p = 0u; p < 2u; p++) {
    let o = p * PW;
    var strat = select(P.strat1, P.strat0, p == 0u);
    if (strat < 0) { strat = i32(rng(seed, 0, i32(p), 50u) & 3u); }
    si(o + MIN, 50 << 8u);
    si(o + SUPU, 4 * T.u_sup[SCV]);
    si(o + SUPC, T.b_sup[CC]);
    si(o + WORK, 4);
    si(o + LAST, -100000);
    si(o + FLAGS, strat << 1u);
    set_have(o, CC, 1);
    for (var i = 0u; i < NSQ; i++) { set_loc(sq(p, i), T.base_main[p], T.base_main[p], 0); }
  }
}

fn prod_building(slot: u32) -> vec2<u32> {
  if (slot < 3u) { return vec2<u32>(CC, slot); }
  if (slot < 7u) { return vec2<u32>(RAX, slot - 3u); }
  if (slot < 10u) { return vec2<u32>(FACTORY, slot - 7u); }
  return vec2<u32>(STARPORT, slot - 10u);
}

fn pack_prod(cur: i32, nxt: i32, wt: i32, left: i32) -> u32 {
  return u32(cur) | (u32(nxt) << 4u) | (u32(wt) << 8u) | (bitcast<u32>(left) << 16u);
}

fn try_start(o: u32, w: u32) {
  let v = S[w];
  let cur = i32(v & 15u);
  if (cur == 0 || ((v >> 8u) & 1u) == 0u) { return; }
  let c = u32(cur - 1);
  let nxt = i32((v >> 4u) & 15u);
  if (min(gi(o + SUPC), 400) - gi(o + SUPU) >= T.u_sup[c]) {
    add(o + SUPU, T.u_sup[c]);
    S[w] = pack_prod(cur, nxt, 0, T.u_time[c] + (bitcast<i32>(v) >> 16u));
  } else {
    S[w] = pack_prod(cur, nxt, 1, 0);
  }
}

fn enqueue(o: u32, w: u32, c: u32) {
  add(o + MIN, -(T.u_min[c] << 8u));
  add(o + GAS, -(T.u_gas[c] << 8u));
  let v = S[w];
  if ((v & 15u) == 0u) {
    S[w] = pack_prod(i32(c) + 1, 0, 1, 0);
    try_start(o, w);
  } else {
    S[w] = v | ((c + 1u) << 4u);
  }
}

fn economy(seed: u32, p: u32, f: i32) {
  let o = p * PW;
  let f1 = f + DT;
  var builders = 0;
  for (var k = 0u; k < NCONS; k++) {
    let i = o + CONS + 2u * k;
    let w = S[i];
    if ((w & 15u) != 0u) {
      let b = (w & 15u) - 1u;
      let lost = (w >> 4u) & 1u;
      let tp = i32(w >> 8u);
      let td = gi(i + 1u);
      if (lost == 0u && tp > f && tp <= f1) {
        add(o + MIN, -(T.b_min[b] << 8u));
        add(o + GAS, -(T.b_gas[b] << 8u));
      }
      if (td <= f1) {
        if (lost == 0u) {
          set_have(o, b, have(o, b) + 1);
          add(o + SUPC, T.b_sup[b]);
        }
        S[i] = 0u;
        S[i + 1u] = 0u;
      } else {
        builders += 1;
      }
    }
  }
  for (var j = 0u; j < NPROD; j++) {
    let w = o + PROD + j;
    let v = S[w];
    let cur = i32(v & 15u);
    if (cur != 0) {
      let bi = prod_building(j);
      if (i32(bi.y) >= have(o, bi.x)) {
        if (((v >> 8u) & 1u) == 0u) { add(o + SUPU, -T.u_sup[u32(cur - 1)]); }
        S[w] = 0u;
      } else if (((v >> 8u) & 1u) == 0u) {
        let left = (bitcast<i32>(v) >> 16u) - DT;
        let nxt = i32((v >> 4u) & 15u);
        if (left <= 0) {
          let c = u32(cur - 1);
          if (c == SCV) {
            add(o + WORK, 1);
          } else {
            let q = sq(p, 0u);
            set_count(q, c, count(q, c) + 1);
          }
          S[w] = select(0u, pack_prod(nxt, 0, 1, left), nxt != 0);
          try_start(o, w);
        } else {
          S[w] = pack_prod(cur, nxt, 0, left);
        }
      } else {
        try_start(o, w);
      }
    }
  }
  let res = S[o + RES];
  if (res != 0u) {
    let left = i32(res >> 16u) - DT;
    if (left <= 0) {
      let g = (res & 15u) - 1u;
      S[o + UPG] += 1u << (4u * g);
      S[o + RES] = 0u;
    } else {
      S[o + RES] = (res & 15u) | (u32(left) << 16u);
    }
  }
  // ---- policy
  let strat = (S[o + FLAGS] >> 1u) & 3u;
  let m0 = gi(o + MIN) >> 8u;
  let gas0 = gi(o + GAS) >> 8u;
  let free0 = min(gi(o + SUPC), 400) - gi(o + SUPU);
  let ncc = have(o, CC);
  var wtot = gi(o + WORK);
  for (var j = 0u; j < 3u; j++) {
    let v = S[o + PROD + j];
    if ((v & 15u) == 1u) { wtot += 1; }
    if (((v >> 4u) & 15u) == 1u) { wtot += 1; }
  }
  for (var j = 0u; j < 3u; j++) {
    let w = o + PROD + j;
    if (i32(j) < ncc && (S[w] & 15u) == 0u && wtot < T.workers_per_base[strat] * ncc && (gi(o + MIN) >> 8u) >= T.u_min[SCV]) {
      enqueue(o, w, SCV);
      wtot += 1;
    }
  }
  var slot = NCONS;
  for (var k = 0u; k < NCONS; k++) { if (S[o + CONS + 2u * k] == 0u && slot == NCONS) { slot = k; } }
  var want = -1;
  if (f - gi(o + LAST) > 200 && slot < NCONS) {
    if (free0 <= 8 && gi(o + SUPC) < 400 && cons_count(o, DEPOT, f) == 0 && m0 >= T.b_min[DEPOT]) {
      want = i32(DEPOT);
    } else if (have(o, DEPOT) > 0) {
      let mask = have_mask(o);
      for (var i = 0u; i < PLAN; i++) {
        let b = u32(T.plan_b[strat * PLAN + i]);
        let n = have(o, b) + cons_count(o, b, select(2147483647, f, b == RAX));
        if (n < T.plan_n[strat * PLAN + i] && (T.b_req[b] & mask) == T.b_req[b]) {
          if (m0 >= T.b_min[b] && gas0 >= T.b_gas[b]) { want = i32(b); }
          break;
        }
      }
    }
  }
  if (want >= 0) {
    let b = u32(want);
    let kk = select(1u, 0u, b == DEPOT);
    let wk = gi(o + WORK);
    var fb = 2u;
    if (f < 2400) { fb = 0u; } else if (f < 5400) { fb = 1u; }
    var wb = 2u;
    if (wk <= 12) { wb = 0u; } else if (wk < 18) { wb = 1u; }
    let ce = fb * 3u + wb;
    let r = rng(seed, f, i32(p), 100u + kk);
    let lg = T.lag[kk * 81u + ce * 9u + (((r & 0xffffu) * 9u) >> 16u)];
    let ac = T.acc[kk * 81u + ce * 9u + (((r >> 16u) * 9u) >> 16u)];
    let lost = i32((((r >> 8u) & 0xffffu) * 1000u) >> 16u) < T.lost[kk * 9u + ce];
    si(o + LAST, f + ac);
    let at = f + max(lg + ac, DT + 1);
    let i = o + CONS + 2u * slot;
    S[i] = (b + 1u) | (select(0u, 1u, lost) << 4u) | (u32(at) << 8u);
    si(i + 1u, select(at + T.b_time[b], at, lost));
    builders += 1;
  }
  let mask = have_mask(o);
  for (var j = 3u; j < NPROD; j++) {
    let w = o + PROD + j;
    let bi = prod_building(j);
    let v = S[w];
    if (i32(bi.y) < have(o, bi.x) && ((v >> 4u) & 15u) == 0u) {
      var pk = 2u;
      if (bi.x == RAX) { pk = 0u; } else if (bi.x == FACTORY) { pk = 1u; }
      let sh = 4u + 2u * pk;
      let ctr = (S[o + FLAGS] >> sh) & 3u;
      let base = strat * 12u + pk * 4u;
      var c = u32(T.mixu[base + ctr]);
      if ((T.u_req[c] & mask) != T.u_req[c]) { c = u32(T.mixu[base]); }
      if ((T.u_req[c] & mask) == T.u_req[c] && (gi(o + MIN) >> 8u) >= T.u_min[c] && (gi(o + GAS) >> 8u) >= T.u_gas[c]) {
        enqueue(o, w, c);
        S[o + FLAGS] = (S[o + FLAGS] & ~(3u << sh)) | (((ctr + 1u) & 3u) << sh);
      }
    }
  }
  if (S[o + RES] == 0u) {
    for (var g = 0u; g < NG; g++) {
      let lv = i32((S[o + UPG] >> (4u * g)) & 15u);
      let cm = T.g_min[g] + T.g_minf[g] * lv;
      let cg = T.g_gas[g] + T.g_gasf[g] * lv;
      if (lv < T.upg_max[strat * NG + g] && have(o, u32(T.g_bld[g])) > 0 && (gi(o + MIN) >> 8u) >= cm && (gi(o + GAS) >> 8u) >= cg) {
        add(o + MIN, -(cm << 8u));
        add(o + GAS, -(cg << 8u));
        S[o + RES] = (g + 1u) | (u32(T.g_time[g] + T.g_timef[g] * lv) << 16u);
        break;
      }
    }
  }
  // ---- income
  let wk = gi(o + WORK);
  let gw = select(0, 3, have(o, REFINERY) > 0 && wk >= 10);
  if (f >= T.mine_start) {
    let mining = min(max(wk - builders - gw, 0), INC_N - 1);
    add(o + MIN, T.inc[min(have(o, CC), 3) * INC_N + mining]);
    add(o + GAS, gw * T.gas_inc);
  }
  // ---- attack
  let home = sq(p, 0u);
  if ((S[o + FLAGS] & 1u) == 0u) {
    var army = army_size(p);
    for (var j = 3u; j < NPROD; j++) {
      let v = S[o + PROD + j];
      if ((v & 15u) != 0u && ((v >> 8u) & 1u) == 0u) { army += 1; }
    }
    if (army >= T.attack_at[strat] && P.peace == 0) { S[o + FLAGS] |= 1u; }
  }
  if ((S[o + FLAGS] & 1u) != 0u && !sq_empty(home)) {
    var tg = 0u;
    for (var i = 1u; i < NSQ; i++) {
      let q = sq(p, i);
      if (tg == 0u && (sq_empty(q) || (reg(q) == T.base_main[p] && eta(q) == 0))) { tg = i; }
    }
    if (tg != 0u) {
      let q = sq(p, tg);
      merge(q, home);
      set_loc(q, T.base_main[p], T.base_main[1u - p], 0);
    }
  }
}

fn merge(dst: u32, src: u32) {
  let was_empty = sq_empty(dst);
  if (was_empty) {
    for (var i = 1u; i < SQW; i++) { S[dst + i] = S[src + i]; }
  } else {
    for (var c = 0u; c < NC; c++) {
      set_count(dst, c, count(dst, c) + count(src, c));
      set_acc(dst, c, acc(src, c) + acc(dst, c));
    }
  }
  for (var i = 1u; i < SQW; i++) { S[src + i] = 0u; }
}

fn opponent(p: u32, i: u32) -> i32 {
  let a = sq(p, i);
  for (var j = 0u; j < NSQ; j++) {
    let b = sq(1u - p, j);
    if (!sq_empty(b)) {
      if (reg(a) == reg(b)) { return i32(j); }
      if (eta(a) > 0 && eta(b) > 0 && T.next[reg(a) * 16 + dest(a)] == reg(b) && T.next[reg(b) * 16 + dest(b)] == reg(a)) { return i32(j); }
    }
  }
  return -1;
}

fn upg_level(p: u32, g: i32) -> i32 {
  if (g >= i32(NG)) { return 0; }
  return i32((S[p * PW + UPG] >> (4u * u32(g))) & 15u);
}

fn has_buildings_in(q: u32, r: i32) -> bool {
  return (r == T.base_main[q] && has_any(q * PW)) || (r == T.nat[q] && have(q * PW, CC) >= 2);
}

fn combat(seed: u32, f: i32) {
  for (var p = 0u; p < 2u; p++) {
    let q = 1u - p;
    for (var i = 0u; i < NSQ; i++) {
      let a = sq(p, i);
      if (sq_empty(a)) { continue; }
      let jit = 240 + i32(rng(seed, f, i32(p * 4u + i), 7u) & 31u);
      let j = opponent(p, i);
      if (j >= 0) {
        let b = sq(q, u32(j));
        var tg = 0;
        var ta = 0;
        let bm = classes(b);
        for (var m = bm; m != 0u; m &= m - 1u) {
          let d = countTrailingZeros(m);
          if (T.u_air[d] != 0) { ta += count(b, d); } else { tg += count(b, d); }
        }
        for (var cm = classes(a); cm != 0u; cm &= cm - 1u) {
          let c = countTrailingZeros(cm);
          let n = count(a, c);
          let hits = T.u_hits[c];
          let total = select(0, tg, (hits & 1) != 0) + select(0, ta, (hits & 2) != 0);
          if (n != 0 && total != 0) {
            let r = T.recip[min(total, 511)];
            let wl = upg_level(p, T.u_wg[c]);
            for (var m = bm; m != 0u; m &= m - 1u) {
              let d = countTrailingZeros(m);
              let nd = count(b, d);
              let k = c * NC + d;
              if (T.dps[k] != 0) {
                let per = max(T.dps[k] + wl * T.dps_w[k] - upg_level(q, T.u_ag[d]) * T.dps_a[k], 1);
                let share = nd * r;
                let dm = (((n * per * (share >> 4u)) >> 12u) * jit) >> 8u;
                set_acc(b, d, acc(b, d) + dm);
              }
            }
          }
        }
      } else if (eta(a) == 0 && has_buildings_in(q, reg(a))) {
        var power = 0;
        for (var cm = classes(a); cm != 0u; cm &= cm - 1u) {
          let c = countTrailingZeros(cm);
          power += count(a, c) * T.vs_bld[c];
        }
        power = (power * jit) >> 8u;
        let e = q * PW;
        if (reg(a) == T.base_main[q] && gi(e + WORK) > 0) {
          add(e + WDMG, power >> 1u);
          add(e + BDMG, power >> 1u);
        } else {
          add(e + BDMG, power);
        }
      }
    }
  }
  for (var p = 0u; p < 2u; p++) {
    let o = p * PW;
    for (var i = 0u; i < NSQ; i++) {
      let a = sq(p, i);
      if ((S[a + 3u] | S[a + 4u] | S[a + 5u] | S[a + 6u]) == 0u) { continue; }
      for (var c = 0u; c < NC; c++) {
        let v = acc(a, c);
        if (v != 0) {
          let n = count(a, c);
          let hp = T.u_hp[c];
          let dead = min(quot(v, hp, T.u_rhp[c]), n);
          set_count(a, c, n - dead);
          set_acc(a, c, select(v - dead * hp, 0, n == dead));
          add(o + SUPU, -(dead * T.u_sup[c]));
        }
      }
      var heal = count(a, MEDIC) * T.heal;
      for (var c = MARINE; c <= FIREBAT; c++) {
        let v = acc(a, c);
        let k = min(v, heal);
        set_acc(a, c, v - k);
        heal -= k;
      }
    }
    let wd = min(gi(o + WDMG), 0xffff);
    if (wd != 0) {
      let n = gi(o + WORK);
      let hp = T.u_hp[SCV];
      let dead = min(quot(wd, hp, T.u_rhp[SCV]), n);
      add(o + WORK, -dead);
      add(o + SUPU, -(dead * T.u_sup[SCV]));
      si(o + WDMG, select(wd - dead * hp, 0, n == dead));
    }
    let bd = min(gi(o + BDMG), 1 << 20u);
    if (bd != 0) {
      for (var k = 0u; k < NB; k++) {
        let b = u32(T.b_kill[k]);
        let h = have(o, b);
        if (h > 0) {
          let hp = T.b_hp[b] << 4u;
          if (bd >= hp) {
            set_have(o, b, h - 1);
            add(o + SUPC, -T.b_sup[b]);
            si(o + BDMG, bd - hp);
          } else {
            si(o + BDMG, bd);
          }
          break;
        }
      }
    }
  }
}

fn quot(v: i32, d: i32, r: i32) -> i32 {
  var q = (v * r) >> 16u;
  if ((q + 1) * d <= v) { q += 1; }
  if ((q + 1) * d <= v) { q += 1; }
  return q;
}

fn movement() {
  for (var p = 0u; p < 2u; p++) {
    let q = 1u - p;
    for (var i = 1u; i < NSQ; i++) {
      let a = sq(p, i);
      if (!sq_empty(a) && opponent(p, i) < 0) {
        let r = reg(a);
        let d = dest(a);
        if (r == d) {
          if (!has_buildings_in(q, r)) {
            var nd = T.base_main[q];
            if (r == T.base_main[q] && have(q * PW, CC) >= 2) { nd = T.nat[q]; }
            set_loc(a, r, nd, 0);
          }
        } else {
          let k = r * 16 + d;
          var e = eta(a);
          if (e == 0) {
            var fast = 1;
            for (var cm = classes(a); cm != 0u; cm &= cm - 1u) { if (T.u_fast[countTrailingZeros(cm)] == 0) { fast = 0; } }
            e = T.ticks[fast * 256 + k];
          }
          e -= 1;
          var nr = r;
          if (e == 0) { nr = T.next[k]; }
          set_loc(a, nr, d, e);
        }
      }
    }
    for (var i = 1u; i < NSQ; i++) {
      let a = sq(p, i);
      for (var j = i + 1u; j < NSQ; j++) {
        let b = sq(p, j);
        if (!sq_empty(a) && !sq_empty(b) && reg(a) == reg(b) && dest(a) == dest(b)) {
          let e = max(eta(a), eta(b));
          merge(a, b);
          set_loc(a, reg(a), dest(a), e);
        }
      }
    }
  }
}

fn tick(seed: u32) {
  let f = gi(FRAME);
  economy(seed, 0u, f);
  economy(seed, 1u, f);
  combat(seed, f);
  movement();
  si(FRAME, f + DT);
  let dead0 = !has_any(0u);
  let dead1 = !has_any(PW);
  var r = 0u;
  if (dead0 && !dead1) { r = 2u; } else if (dead1 && !dead0) { r = 1u; } else if (dead0 || f + DT >= MAX_FRAMES) { r = 3u; }
  S[RESULT] = r;
}

fn state_hash() -> u32 {
  var h = 0x811c9dc5u;
  for (var i = 0u; i < NW; i++) { h = (h ^ S[i]) * 0x01000193u; }
  return h;
}

// episode 0 of game g: digest, length, result; the first nverify games also dump every state word
fn record(g: u32, n: u32) {
  outp[g * OUT_WORDS] = state_hash();
  outp[g * OUT_WORDS + 3u] = n;
  outp[g * OUT_WORDS + 4u] = S[RESULT];
  if (g < P.nverify) { for (var i = 0u; i < NW; i++) { dump[g * NW + i] = S[i]; } }
}

@compute @workgroup_size(64)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
  let g = (wid.x + wid.y * nwg.x) * 64u + lid.x;
  let batch = P.batch;
  if (g >= batch) { return; }
  if (P.kticks == 0u) {
    let seed = P.seed_base + g;
    init(seed);
    var n = 0u;
    while (n < MAX_TICKS && S[RESULT] == 0u) { tick(seed); n++; }
    record(g, n);
    outp[g * OUT_WORDS + 1u] = n;
    outp[g * OUT_WORDS + 2u] = 1u;
    return;
  }
  // K-step mode: state lives in `st` (field major) between dispatches; finished games reset in place
  var ep = st[NW * batch + g];
  var seed = P.seed_base + g + ep * batch;
  if (st[(NW + 1u) * batch + g] == 0u) {
    init(seed);
    st[(NW + 1u) * batch + g] = 1u;
  } else {
    for (var i = 0u; i < NW; i++) { S[i] = st[i * batch + g]; }
  }
  for (var k = 0u; k < P.kticks; k++) {
    tick(seed);
    if (S[RESULT] != 0u) {
      if (ep == 0u) { record(g, u32(gi(FRAME) / DT)); }
      ep++;
      seed = P.seed_base + g + ep * batch;
      init(seed);
    }
  }
  for (var i = 0u; i < NW; i++) { st[i * batch + g] = S[i]; }
  st[NW * batch + g] = ep;
  outp[g * OUT_WORDS + 1u] += P.kticks;
  outp[g * OUT_WORDS + 2u] = ep;
}
