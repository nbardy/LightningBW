// Placeholder step kernel: every unit of every game integer-moves toward a target with
// flingy.dat top_speed / acceleration, stops at the target, then picks a new one.
// One thread = one unit. Fixed point: positions and speeds are 1/256 pixel. No floats.

const UNIT_STRIDE: u32 = @UNIT_STRIDE@u;      // words per units.dat row
const UNIT_FLINGY: u32 = @UNIT_FLINGY@u;      // word offset of `flingy` in a unit row
const FLINGY_STRIDE: u32 = @FLINGY_STRIDE@u;
const FL_ACCEL: u32 = @FL_ACCEL@u;
const FL_MOVEMENT: u32 = @FL_MOVEMENT@u;
const WORDS: u32 = 8u;                        // x y tx ty speed type rng pad
const MAP_PX: u32 = 4096u;

@group(0) @binding(0) var<storage, read> params: array<u32>;      // games, units, seed, n_mobile
@group(0) @binding(1) var<storage, read> units_dat: array<i32>;
@group(0) @binding(2) var<storage, read> flingy_dat: array<i32>;
@group(0) @binding(3) var<storage, read> mobile: array<u32>;
@group(0) @binding(4) var<storage, read_write> state: array<i32>;
@group(0) @binding(5) var<storage, read_write> checksum: array<u32>;
@group(0) @binding(6) var<storage, read> flingy_speed: array<i32>;   // iscript-aware top speed per flingy

fn xorshift(x0: u32) -> u32 {
    var x = x0;
    x ^= x << 13u;
    x ^= x >> 17u;
    x ^= x << 5u;
    return x;
}

fn hash(a: u32, b: u32) -> u32 {
    var h = a * 0x9E3779B1u ^ (b + 0x7F4A7C15u);
    h ^= h >> 15u; h *= 0x85EBCA6Bu; h ^= h >> 13u; h *= 0xC2B2AE35u; h ^= h >> 16u;
    return h | 1u;
}

fn isqrt(n: u32) -> u32 {
    var v = n;
    var res = 0u;
    var bit = 1u << 30u;
    while (bit > v) { bit >>= 2u; }
    while (bit != 0u) {
        if (v >= res + bit) { v -= res + bit; res = (res >> 1u) + bit; } else { res >>= 1u; }
        bit >>= 2u;
    }
    return res;
}

fn thread_index(gid: vec3<u32>, nwg: vec3<u32>) -> u32 {
    return gid.y * (nwg.x * 64u) + gid.x;
}

@compute @workgroup_size(64)
fn init(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>) {
    let i = thread_index(gid, nwg);
    if (i >= params[0] * params[1]) { return; }
    var r = hash(params[2], i);
    let b = i * WORDS;
    r = xorshift(r); state[b + 0u] = i32(r % MAP_PX) * 256;
    r = xorshift(r); state[b + 1u] = i32(r % MAP_PX) * 256;
    r = xorshift(r); state[b + 2u] = i32(r % MAP_PX) * 256;
    r = xorshift(r); state[b + 3u] = i32(r % MAP_PX) * 256;
    state[b + 4u] = 0;
    r = xorshift(r); state[b + 5u] = i32(mobile[r % params[3]]);
    state[b + 6u] = bitcast<i32>(r | 1u);
    state[b + 7u] = 0;
}

@compute @workgroup_size(64)
fn step(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>) {
    let i = thread_index(gid, nwg);
    if (i >= params[0] * params[1]) { return; }
    let b = i * WORDS;
    var x = state[b + 0u];
    var y = state[b + 1u];
    var tx = state[b + 2u];
    var ty = state[b + 3u];
    var speed = state[b + 4u];
    var rng = bitcast<u32>(state[b + 6u]);

    let fid = u32(units_dat[u32(state[b + 5u]) * UNIT_STRIDE + UNIT_FLINGY]);
    let fl = fid * FLINGY_STRIDE;
    let top = flingy_speed[fid];
    // movement_type 2 (iscript-driven walkers) have accel 1 in flingy.dat; they reach speed at once.
    let accel = select(max(flingy_dat[fl + FL_ACCEL], 1), top, flingy_dat[fl + FL_MOVEMENT] == 2);

    let dx = tx - x;
    let dy = ty - y;
    let ax = dx >> 8u;
    let ay = dy >> 8u;
    let dpx = i32(isqrt(u32(ax * ax + ay * ay)));   // whole pixels to target

    speed = min(speed + accel, top);
    // Brake so the unit can stop: v^2 / 2a is the stopping distance (fp8).
    if (dpx * 256 < (speed * speed) / (2 * accel)) { speed = max(speed - 2 * accel, accel); }

    if (dpx * 256 <= speed) {
        x = tx; y = ty; speed = 0;
        rng = xorshift(rng); tx = i32(rng % MAP_PX) * 256;
        rng = xorshift(rng); ty = i32(rng % MAP_PX) * 256;
    } else {
        // dx * speed / (dpx * 256), pre-shifted by 4 to stay inside i32.
        x += ((dx >> 4u) * speed) / (dpx * 16);
        y += ((dy >> 4u) * speed) / (dpx * 16);
    }
    state[b + 0u] = x; state[b + 1u] = y; state[b + 2u] = tx; state[b + 3u] = ty;
    state[b + 4u] = speed; state[b + 6u] = bitcast<i32>(rng);
}

// One thread per game: order-dependent fold of every unit's x, y, speed.
@compute @workgroup_size(64)
fn sum(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>) {
    let g = thread_index(gid, nwg);
    if (g >= params[0]) { return; }
    var h = 0x811C9DC5u;
    for (var u = 0u; u < params[1]; u++) {
        let b = (g * params[1] + u) * WORDS;
        h = (h ^ bitcast<u32>(state[b + 0u])) * 16777619u;
        h = (h ^ bitcast<u32>(state[b + 1u])) * 16777619u;
        h = (h ^ bitcast<u32>(state[b + 4u])) * 16777619u;
    }
    checksum[g] = h;
}
