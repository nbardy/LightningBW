// Lightning-Micro, one lane = one whole 12 v 12 game: line-for-line port of crates/bw-lightning/src/micro.rs.
// No barriers, no workgroup memory, no divides in the step.

const N: u32 = 24u;
const HALF: u32 = 12u;
const DT: i32 = 4;
const MAX_TICKS: u32 = 500u;
const TICK: u32 = 48u;
const NW: u32 = 49u;
const OUT_WORDS: u32 = 8u;

struct Tab {
  init_pos: array<i32, 24>, hp: array<i32, 2>, flying: array<i32, 2>, goal_x: array<i32, 2>, goal_y: array<i32, 2>,
  dmg: array<i32, 12>, cooldown: array<i32, 4>, range2: array<i32, 4>, hx: array<i32, 4>, hy: array<i32, 4>,
  bounce: array<i32, 4>, acq2: array<i32, 2>, step_x: array<i32, 10>, step_y: array<i32, 10>,
  slack: i32, rt: i32, stagger: i32,
}

struct Params { batch: u32, kticks: u32, seed_base: u32, nverify: u32, pad0: i32, pad1: i32, pad2: i32, pad3: i32 }

@group(0) @binding(0) var<storage, read> T: Tab;
@group(0) @binding(1) var<uniform> P: Params;
@group(0) @binding(2) var<storage, read_write> st: array<u32>;
@group(0) @binding(3) var<storage, read_write> outp: array<u32>;
@group(0) @binding(4) var<storage, read_write> dump: array<u32>;

var<private> S: array<u32, 49>;
var<private> snap: array<u32, 24>;
var<private> dmgv: array<i32, 24>;
// units alive at the start of the tick (hp only changes at its end): every scan walks set bits, ascending
var<private> am: u32;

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

fn pack_unit(hp: i32, cd: i32, tgt: i32) -> u32 { return u32(hp) | (u32(cd + 16) << 16u) | (u32(tgt + 1) << 24u); }

fn init(seed: u32) {
  for (var i = 0u; i < N; i++) {
    S[2u * i] = u32(T.init_pos[i]);
    let cd = bitcast<i32>(rng(seed, 0, i32(i), 3u)) & T.stagger;
    S[2u * i + 1u] = pack_unit(T.hp[i / HALF], cd, -1);
  }
  S[TICK] = 0u;
}

fn ux(w: u32) -> i32 { return i32(w & 0xffffu); }
fn uy(w: u32) -> i32 { return i32(w >> 16u); }
fn hp_of(i: u32) -> i32 { return i32(S[2u * i + 1u] & 0xffffu); }

fn gap2(k: u32, a: u32, b: u32) -> i32 {
  let gx = max((abs(ux(a) - ux(b)) >> 3u) - T.hx[k], 0);
  let gy = max((abs(uy(a) - uy(b)) >> 3u) - T.hy[k], 0);
  return gx * gx + gy * gy;
}
fn center2(a: u32, b: u32) -> i32 {
  let dx = (ux(a) - ux(b)) >> 3u;
  let dy = (uy(a) - uy(b)) >> 3u;
  return dx * dx + dy * dy;
}
fn dir5(ax: i32, ay: i32) -> u32 {
  if (ay * 256 < ax * 51) { return 0u; }
  if (ay * 256 < ax * 171) { return 1u; }
  if (ax * 256 < ay * 51) { return 4u; }
  if (ax * 256 < ay * 171) { return 3u; }
  return 2u;
}

// Ground units close enough to block any step of unit i this tick: a candidate position is at most one step (`reach`,
// fp3, per axis) from `old`, so a blocker must already be within the block box grown by it. Built once per walk.
fn neighbours(i: u32, old: u32, reach: i32) -> u32 {
  let ty = i / HALF;
  var near = 0u;
  for (var r = am & ~(1u << i); r != 0u; r &= r - 1u) {
    let m = countTrailingZeros(r);
    let o = m / HALF;
    if (T.flying[o] == 0) {
      let p = S[2u * m];
      let k = ty * 2u + o;
      if ((abs(ux(old) - ux(p)) - reach) >> 3u < T.hx[k] - T.slack && (abs(uy(old) - uy(p)) - reach) >> 3u < T.hy[k] - T.slack) { near |= 1u << m; }
    }
  }
  return near;
}

fn blocked(i: u32, near: u32, old: u32, nw: u32) -> bool {
  let ty = i / HALF;
  for (var r = near; r != 0u; r &= r - 1u) {
    let m = countTrailingZeros(r);
    let p = S[2u * m];
    let k = ty * 2u + m / HALF;
    let dx = abs(ux(nw) - ux(p));
    let dy = abs(uy(nw) - uy(p));
    if ((dx >> 3u) < T.hx[k] - T.slack && (dy >> 3u) < T.hy[k] - T.slack && dx + dy < abs(ux(old) - ux(p)) + abs(uy(old) - uy(p))) { return true; }
  }
  return false;
}

fn step_to(old: u32, sx: i32, sy: i32) -> u32 {
  return (bitcast<u32>(ux(old) + sx) & 0xffffu) | ((bitcast<u32>(uy(old) + sy) & 0xffffu) << 16u);
}

fn walk(i: u32, gx: i32, gy: i32) -> u32 {
  let old = S[2u * i];
  let ty = i / HALF;
  let dx = gx - ux(old);
  let dy = gy - uy(old);
  if (abs(dx) < 64 && abs(dy) < 64) { return old; }
  let k = ty * 5u + dir5(abs(dx), abs(dy));
  let sx = select(T.step_x[k], -T.step_x[k], dx < 0);
  let sy = select(T.step_y[k], -T.step_y[k], dy < 0);
  let full = step_to(old, sx, sy);
  if (T.flying[ty] != 0) { return full; }
  // 45-degree slides move at most 181/256 of |sx| + |sy| on either axis
  let near = neighbours(i, old, max(max(abs(sx), abs(sy)), ((abs(sx) + abs(sy)) * 181 + 255) >> 8u));
  if (near == 0u || !blocked(i, near, old, full)) { return full; }
  for (var a = 0u; a < 3u; a++) {
    var v = vec2<i32>(sx >> 1u, sy >> 1u);
    if (a == 1u) { v = vec2<i32>(((sx - sy) * 181) >> 8u, ((sx + sy) * 181) >> 8u); }
    if (a == 2u) { v = vec2<i32>(((sx + sy) * 181) >> 8u, ((sy - sx) * 181) >> 8u); }
    let n = step_to(old, v.x, v.y);
    if (!blocked(i, near, old, n)) { return n; }
  }
  return old;
}

fn next_victim(i: u32, a: u32, b: u32) -> i32 {
  let ty = i / HALF;
  let lo = select(0u, HALF, ty == 0u);
  for (var r = am & (0xfffu << lo); r != 0u; r &= r - 1u) {
    let m = countTrailingZeros(r);
    if (m != a && m != b && T.dmg[(ty * 2u + (1u - ty)) * 3u] != 0 && abs(ux(snap[m]) - ux(snap[a])) <= 768 && abs(uy(snap[m]) - uy(snap[a])) <= 768) { return i32(m); }
  }
  return -1;
}

fn alive(team: u32) -> i32 {
  var n = 0;
  for (var i = team * HALF; i < (team + 1u) * HALF; i++) { if (hp_of(i) != 0) { n += 1; } }
  return n;
}

fn done() -> bool { return alive(0u) == 0 || alive(1u) == 0 || S[TICK] >= MAX_TICKS; }

fn tick(seed: u32) {
  let tk = i32(S[TICK]);
  am = 0u;
  for (var i = 0u; i < N; i++) {
    snap[i] = S[2u * i];
    dmgv[i] = 0;
    if (hp_of(i) != 0) { am |= 1u << i; }
  }
  for (var n = 0u; n < N; n++) {
    var i = n;
    if ((tk & 1) != 0) { i = select(n - HALF, n + HALF, n < HALF); }
    let hp = hp_of(i);
    if (hp == 0) { continue; }
    let w = S[2u * i + 1u];
    let ty = i / HALF;
    let k = ty * 2u + (1u - ty);
    let lo = select(0u, HALF, ty == 0u);
    var cd = max(i32((w >> 16u) & 255u) - 16 - DT, 1 - DT);
    var tgt = i32(w >> 24u) - 1;
    if (tgt >= 0 && hp_of(u32(tgt)) == 0) { tgt = -1; }
    let me = snap[i];
    var inr = false;
    if (tgt >= 0) { inr = gap2(k, me, snap[tgt]) <= T.range2[k]; }
    if (T.dmg[k * 3u] != 0 && (tgt < 0 || (!inr && ((tk + i32(i)) & T.rt) == 0))) {
      var best = -1;
      var bd = 2147483647;
      for (var r = am & (0xfffu << lo); r != 0u; r &= r - 1u) {
        let m = countTrailingZeros(r);
        let d = center2(me, snap[m]);
        if (d < bd) {
          bd = d;
          best = i32(m);
        }
      }
      if (best >= 0) {
        let reach = gap2(k, me, snap[best]) <= T.range2[k];
        if (bd <= T.acq2[ty] || reach) {
          tgt = best;
          inr = reach;
        }
      }
    }
    if (inr) {
      if (cd <= 0) {
        let a = u32(tgt);
        dmgv[a] += T.dmg[k * 3u];
        cd += T.cooldown[k] + i32(rng(seed, tk, i32(i), 0u) & 3u) - 1;
        if (T.bounce[k] != 0) {
          let v1 = next_victim(i, a, a);
          if (v1 >= 0) {
            dmgv[v1] += T.dmg[k * 3u + 1u];
            let v2 = next_victim(i, u32(v1), a);
            if (v2 >= 0) { dmgv[v2] += T.dmg[k * 3u + 2u]; }
          }
        }
      }
    } else {
      var gx = T.goal_x[ty];
      var gy = T.goal_y[ty];
      if (tgt >= 0) {
        gx = ux(snap[tgt]);
        gy = uy(snap[tgt]);
      }
      let np = walk(i, gx, gy);
      S[2u * i] = np;
    }
    S[2u * i + 1u] = pack_unit(hp, cd, tgt);
  }
  for (var i = 0u; i < N; i++) {
    if (dmgv[i] != 0) {
      let w = S[2u * i + 1u];
      let hp = max(i32(w & 0xffffu) - dmgv[i], 0);
      S[2u * i + 1u] = (w & 0xffff0000u) | u32(hp);
    }
  }
  S[TICK] += 1u;
}

fn state_hash() -> u32 {
  var h = 0x811c9dc5u;
  for (var i = 0u; i < NW; i++) { h = (h ^ S[i]) * 0x01000193u; }
  return h;
}

fn record(g: u32) {
  outp[g * OUT_WORDS] = state_hash();
  outp[g * OUT_WORDS + 3u] = S[TICK];
  outp[g * OUT_WORDS + 4u] = u32(alive(0u)) | (u32(alive(1u)) << 16u);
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
    while (!done()) { tick(seed); }
    record(g);
    outp[g * OUT_WORDS + 1u] = S[TICK];
    outp[g * OUT_WORDS + 2u] = 1u;
    return;
  }
  var ep = st[NW * batch + g];
  var seed = P.seed_base + g + ep * batch;
  if (st[(NW + 1u) * batch + g] == 0u) {
    init(seed);
    st[(NW + 1u) * batch + g] = 1u;
  } else {
    for (var i = 0u; i < NW; i++) { S[i] = st[i * batch + g]; }
  }
  var sim = 0u;
  for (var k = 0u; k < P.kticks; k++) {
    tick(seed);
    sim++;
    if (done()) {
      if (ep == 0u) { record(g); }
      ep++;
      seed = P.seed_base + g + ep * batch;
      init(seed);
    }
  }
  for (var i = 0u; i < NW; i++) { st[i * batch + g] = S[i]; }
  st[NW * batch + g] = ep;
  outp[g * OUT_WORDS + 1u] += sim;
  outp[g * OUT_WORDS + 2u] = ep;
}
