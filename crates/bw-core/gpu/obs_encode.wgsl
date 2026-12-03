// bw-core v1. Word-addressed storage preserves the Pod ABI on backends without shader-f16.
struct View {
    slab_base: u32,
    pov: u32,
    page: u32,
    engine_id: u32,
}

@group(0) @binding(0) var<storage, read> world: array<u32>;
@group(0) @binding(1) var<storage, read> static_map: array<u32>;
@group(0) @binding(2) var<storage, read> views: array<View>;
@group(0) @binding(3) var<storage, read_write> obs: array<u32>;

const TOKENS: u32 = 256u;
const OBS_WORDS: u32 = 11876u;
const SPATIAL: u32 = 3072u;
const SCALARS: u32 = 11264u;
const VERBS: u32 = 11296u;
const TARGETS: u32 = 11552u;
const SIDECAR: u32 = 11616u;
const META: u32 = 11872u;

const TYPE_DAT: u32 = 2048u;
const DIR_DAT: u32 = TYPE_DAT + 228u * 3u;
const RESOURCE_DAT: u32 = DIR_DAT + 256u * 2u;

const OBSERVABLE: u32 = 1u << 31u;
const DETECTED: u32 = 1u << 30u;
const WORKER: u32 = 1u << 24u;
const PRODUCER: u32 = 1u << 25u;
const TRANSPORT: u32 = 1u << 26u;
const ATTACKER: u32 = 1u << 27u;
const RESOURCE: u32 = 1u << 28u;
const SIEGED: u32 = 1u << 29u;
const BUILDING: u32 = 1u << 30u;

const COMPLETED: u32 = 1u;
const FLYING: u32 = 4u;
const BURROWED: u32 = 16u;
const LOADED: u32 = 64u;
const CLOAK: u32 = 256u | 512u;
const DISABLED: u32 = 1024u;
const CAN_MOVE: u32 = 131072u;
const INVINCIBLE: u32 = 67108864u;

struct World {
    base: u32,
    count: u32,
    lanes: u32,
    rows: u32,
    planes: u32,
    extensions: u32,
    width: u32,
    height: u32,
    side: u32,
    frame: u32,
    pov: u32,
}

var<workgroup> visible: array<atomic<u32>, 64>;
var<workgroup> prefix: array<u32, 64>;
var<workgroup> total: u32;
var<workgroup> candidates: array<atomic<u32>, 64>;
var<workgroup> density: array<atomic<u32>, 3072>;

fn row(w: World, index: u32, field: u32) -> u32 {
    return world[w.rows + field * w.lanes + index];
}

fn flag(value: u32, mask: u32) -> bool {
    return (value & mask) != 0u;
}

fn plane(w: World, layer: u32, x: u32, y: u32) -> bool {
    return flag(world[w.planes + layer * 512u + y * 4u + (x >> 5u)], 1u << (x & 31u));
}

fn inside(w: World, tile: vec2<i32>) -> bool {
    return all(tile >= vec2<i32>(0)) && tile.x < i32(w.width) && tile.y < i32(w.height);
}

fn cell(w: World, tile: vec2<i32>) -> u32 {
    let xy = vec2<u32>(tile) * 64u / w.side;
    return xy.y * 64u + xy.x;
}

fn add_density(cell_index: u32, channel: u32, amount: u32) {
    let index = channel * 1024u + cell_index / 4u;
    let shift = (cell_index & 3u) * 8u;
    var old = atomicLoad(&density[index]);
    loop {
        let value = min(255u, ((old >> shift) & 255u) + amount);
        let next = (old & ~(255u << shift)) | (value << shift);
        let result = atomicCompareExchangeWeak(&density[index], old, next);
        if result.exchanged { break; }
        old = result.old_value;
    }
}

fn seen(index: u32) -> bool {
    return flag(atomicLoad(&visible[index >> 5u]), 1u << (index & 31u));
}

fn find_handle(w: World, handle: u32) -> u32 {
    var lo = 0u;
    var hi = w.count;
    while lo < hi {
        let mid = (lo + hi) / 2u;
        if row(w, mid, 8u) < handle { lo = mid + 1u; }
        else { hi = mid; }
    }
    if lo < w.count && row(w, lo, 8u) == handle { return lo; }
    return w.count;
}

fn fraction(raw: i32, max_value: i32) -> f32 {
    let den = u32(max(max_value, 1));
    let shift = 32u - min(32u, countLeadingZeros(den) + 23u);
    let value = min(u32(max(raw, 0)), den) >> shift;
    let d = den >> shift;
    return f32((value * 256u + d / 2u) / d) * (1.0 / 256.0);
}

fn pos(value: i32) -> f32 {
    return f32(value) * (1.0 / 1048576.0);
}

fn emit_token(w: World, index: u32, token: u32, local_handle: u32, out: u32) {
    let type_owner = row(w, index, 9u);
    let ty = type_owner & 65535u;
    let owner = (type_owner >> 16u) & 255u;
    let own = owner == w.pov;
    let status = row(w, index, 7u);
    let completed = flag(status, COMPLETED);
    let air = flag(status, FLYING);
    let on_map = !flag(status, LOADED);
    let worker = flag(type_owner, WORKER);
    let producer = flag(type_owner, PRODUCER);
    let transport = flag(type_owner, TRANSPORT);
    let order = row(w, index, 10u);
    let dir = DIR_DAT + (order >> 24u) * 2u;
    let dat = TYPE_DAT + ty * 3u;
    var target_pos = vec2<f32>(-1.0);
    var cargo = -1.0;
    var progress = -1.0;
    var ground_ready = -1.0;
    var air_ready = -1.0;
    var energy = -1.0;
    var order_value = -1.0;
    if own {
        order_value = f32(min(order & 65535u, 32768u));
        ground_ready = f32(min(max(w.frame, row(w, index, 14u)) - w.frame, 32768u));
        air_ready = f32(min(max(w.frame, row(w, index, 15u)) - w.frame, 32768u));
        energy = f32(bitcast<i32>(row(w, index, 6u))) * (1.0 / 256.0);
        let handle = row(w, index, 11u);
        if handle == 0u {
            let goal = row(w, index, 12u);
            target_pos = vec2<f32>(pos(bitcast<i32>(goal << 16u) >> 8u), pos((bitcast<i32>(goal) >> 16u) << 8u));
        } else {
            let found = find_handle(w, handle);
            if found < w.count && seen(found) {
                target_pos = vec2<f32>(pos(bitcast<i32>(row(w, found, 0u))), pos(bitcast<i32>(row(w, found, 1u))));
            }
        }
        let ext_idx = row(w, index, 23u);
        var left = 0;
        var prod_type = ty;
        cargo = 0.0;
        if ext_idx != 0u {
            let ext = w.extensions + ext_idx + 2u;
            cargo = f32(world[ext]);
            left = bitcast<i32>(world[ext + 1u]);
            prod_type = world[ext + 2u];
        }
        let time = max(0, bitcast<i32>(static_map[TYPE_DAT + prod_type * 3u + 2u]));
        progress = fraction(time - clamp(left, 0, time), time);
    }

    let dst = out + token * 12u;
    obs[dst] = pack2x16float(vec2<f32>(1.0, f32(ty)));
    obs[dst + 1u] = pack2x16float(vec2<f32>(select(select(1.0, 2.0, owner == 2u), 0.0, own), pos(bitcast<i32>(row(w, index, 0u)))));
    obs[dst + 2u] = pack2x16float(vec2<f32>(pos(bitcast<i32>(row(w, index, 1u))), fraction(bitcast<i32>(row(w, index, 4u)), bitcast<i32>(static_map[dat]))));
    obs[dst + 3u] = pack2x16float(vec2<f32>(fraction(bitcast<i32>(row(w, index, 5u)), bitcast<i32>(static_map[dat + 1u])), energy));
    obs[dst + 4u] = pack2x16float(vec2<f32>(f32(bitcast<i32>(static_map[dir])), f32(bitcast<i32>(static_map[dir + 1u]))) * (1.0 / 256.0));
    obs[dst + 5u] = pack2x16float(vec2<f32>(ground_ready, air_ready));
    obs[dst + 6u] = pack2x16float(vec2<f32>(order_value, target_pos.x));
    obs[dst + 7u] = pack2x16float(vec2<f32>(target_pos.y, cargo));
    obs[dst + 8u] = pack2x16float(vec2<f32>(progress, f32(completed)));
    obs[dst + 9u] = pack2x16float(vec2<f32>(f32(air), f32(flag(status, BURROWED))));
    obs[dst + 10u] = pack2x16float(vec2<f32>(f32(flag(status, CLOAK)), f32(flag(row(w, index, 20u + w.pov), DETECTED))));
    obs[dst + 11u] = pack2x16float(vec2<f32>(f32(flag(type_owner, SIEGED)), select(2.0, f32(transport), on_map)));

    var verbs = 0u;
    if own && on_map && completed && !flag(status, DISABLED) {
        let movable = flag(status, CAN_MOVE) && !flag(status, BURROWED);
        let attacks = flag(type_owner, ATTACKER);
        verbs = 192u | select(0u, 2u, movable) | select(0u, 4u, movable && attacks) | select(0u, 8u, attacks)
            | select(0u, 48u, worker) | select(0u, 256u, producer) | select(0u, 1536u, transport)
            | select(0u, 2048u, flag(type_owner, BUILDING) && producer);
    }
    obs[out + VERBS + token] = verbs;
    obs[out + SIDECAR + token] = local_handle;

    let group = token >> 5u;
    let bit = 1u << (token & 31u);
    if own { atomicOr(&candidates[group], bit); }
    if owner < 2u && !own { atomicOr(&candidates[8u + group], bit); }
    if owner == 2u { atomicOr(&candidates[16u + group], bit); }
    if on_map {
        atomicOr(&candidates[select(24u, 32u, air) + group], bit);
        if flag(type_owner, RESOURCE) { atomicOr(&candidates[40u + group], bit); }
        if transport { atomicOr(&candidates[48u + group], bit); }
        if !own && !flag(status, INVINCIBLE) { atomicOr(&candidates[56u + group], bit); }
    }
}

fn emit_minimap(w: World, out: u32, word: u32) {
    var channels: array<u32, 3>;
    for (var c = 0u; c < 3u; c++) { channels[c] = 0u; }
    let cy = word >> 4u;
    let y_begin = (cy * w.side + 63u) >> 6u;
    let y_end = min(w.height, ((cy + 1u) * w.side + 63u) >> 6u);
    for (var k = 0u; k < 4u; k++) {
        let cx = (word & 15u) * 4u + k;
        let x_begin = (cx * w.side + 63u) >> 6u;
        let x_end = min(w.width, ((cx + 1u) * w.side + 63u) >> 6u);
        var vis = false;
        var explored = false;
        var creep = false;
        for (var y = y_begin; y < y_end; y++) {
            for (var x = x_begin; x < x_end; x++) {
                let tile_vis = plane(w, w.pov, x, y);
                vis = vis || tile_vis;
                explored = explored || plane(w, 2u + w.pov, x, y);
                creep = creep || (tile_vis && plane(w, 8u, x, y));
            }
        }
        let shift = k * 8u;
        channels[0] |= select(0u, 255u, vis) << shift;
        channels[1] |= select(0u, 255u, explored) << shift;
        channels[2] |= select(0u, 255u, creep) << shift;
    }
    obs[out + SPATIAL + word] = channels[0];
    obs[out + SPATIAL + 1024u + word] = channels[1];
    obs[out + SPATIAL + 2048u + word] = static_map[word];
    obs[out + SPATIAL + 3072u + word] = static_map[1024u + word];
    obs[out + SPATIAL + 4096u + word] = channels[2];
    obs[out + SPATIAL + 5120u + word] = atomicLoad(&density[word]);
    obs[out + SPATIAL + 6144u + word] = atomicLoad(&density[word + 1024u]);
    obs[out + SPATIAL + 7168u + word] = atomicLoad(&density[word + 2048u]);
}

fn emit_header(w: World, v: View, out: u32, lane: u32) {
    let p = w.base + 32u + 48u * w.pov;
    let pages = max(1u, (total + 255u) / TOKENS);
    var scalar = 0.0;
    switch lane {
        case 0u: { scalar = f32(v.engine_id); }
        case 1u: { scalar = f32(world[w.base + 8u]); }
        case 2u: { scalar = f32(v.page); }
        case 3u: { scalar = f32(pages); }
        case 4u: { scalar = f32(total); }
        case 5u, 6u, 7u, 8u, 9u, 10u, 11u, 12u: { scalar = f32(bitcast<i32>(world[p + lane - 5u])); }
        case 13u: { scalar = f32(world[p + 33u]); }
        case 14u: { scalar = f32(w.frame); }
        case 15u: { scalar = f32(w.width); }
        case 16u: { scalar = f32(w.height); }
        case 17u: { scalar = f32(w.pov); }
        default: {}
    }
    obs[out + SCALARS + lane] = bitcast<u32>(scalar);
    if lane == 0u {
        obs[out + META] = world[w.base + 2u];
        obs[out + META + 1u] = w.frame;
        obs[out + META + 2u] = (world[w.base + 22u] & 0x3fffffffu)
            | select(0u, 1u << 30u, flag(world[w.base + 9u], 1u))
            | select(0u, 1u << 31u, v.page + 1u < pages);
        obs[out + META + 3u] = world[p + 35u];
    }
}

@compute @workgroup_size(128)
fn encode(@builtin(workgroup_id) id: vec3<u32>, @builtin(num_workgroups) grid: vec3<u32>,
          @builtin(local_invocation_index) lane: u32) {
    let index = (id.z * grid.y + id.y) * grid.x + id.x;
    if index >= arrayLength(&views) { return; }
    let v = views[index];
    let base = v.slab_base;
    let output = index * OBS_WORDS;
    let width = world[base + 11u];
    let height = world[base + 12u];
    let w = World(base, world[base + 4u], world[base + 13u], base + world[base + 14u],
        base + world[base + 16u], base + world[base + 19u], width, height, max(64u, max(width, height)),
        world[base], v.pov);
    let word_count = (w.count + 31u) >> 5u;
    if lane < word_count { atomicStore(&visible[lane], 0u); }
    if lane < 64u { atomicStore(&candidates[lane], 0u); }
    for (var i = lane; i < 3072u; i += 128u) { atomicStore(&density[i], 0u); }
    workgroupBarrier();

    for (var i = lane; i < w.count; i += 128u) {
        if flag(row(w, i, 20u + w.pov), OBSERVABLE) {
            atomicOr(&visible[i >> 5u], 1u << (i & 31u));
            let owner = (row(w, i, 9u) >> 16u) & 255u;
            if owner < 2u && !flag(row(w, i, 7u), LOADED) {
                let tile = bitcast<vec2<i32>>(vec2<u32>(row(w, i, 0u), row(w, i, 1u))) >> vec2<u32>(13u);
                if inside(w, tile) { add_density(cell(w, tile), select(1u, 0u, owner == w.pov), 1u); }
            }
        }
    }

    let resources = base + world[base + 15u];
    for (var i = lane; i < world[base + 5u]; i += 128u) {
        let p = static_map[RESOURCE_DAT + i];
        let tile = vec2<i32>(bitcast<i32>(p << 16u) >> 21u, bitcast<i32>(p) >> 21u);
        if inside(w, tile) && plane(w, w.pov, u32(tile.x), u32(tile.y)) {
            let amount = min(255u, (u32(max(0, bitcast<i32>(world[resources + 4u * i]))) + 15u) >> 4u);
            if amount != 0u { add_density(cell(w, tile), 2u, amount); }
        }
    }
    workgroupBarrier();

    if lane == 0u {
        var n = 0u;
        for (var i = 0u; i < word_count; i++) {
            prefix[i] = n;
            n += countOneBits(atomicLoad(&visible[i]));
        }
        total = n;
    }
    for (var i = lane; i < 1024u; i += 128u) { emit_minimap(w, output, i); }
    workgroupBarrier();

    let first = v.page * TOKENS;
    let valid = min(TOKENS, max(total, first) - first);
    for (var i = lane; i < w.count; i += 128u) {
        let vi = atomicLoad(&visible[i >> 5u]);
        let bit = 1u << (i & 31u);
        if flag(vi, bit) {
            let rank = prefix[i >> 5u] + countOneBits(vi & (bit - 1u));
            if rank >= first && rank - first < valid {
                emit_token(w, i, rank - first, rank + 1u, output);
            }
        }
    }
    for (var t = valid + lane; t < TOKENS; t += 128u) {
        for (var j = 0u; j < 12u; j++) { obs[output + t * 12u + j] = 0u; }
        obs[output + VERBS + t] = 0u;
        obs[output + SIDECAR + t] = 0u;
    }
    if lane < 32u { emit_header(w, v, output, lane); }
    workgroupBarrier();
    if lane < 64u { obs[output + TARGETS + lane] = atomicLoad(&candidates[lane]); }
}
