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
const SPATIAL: u32 = 3072u;
const DENSE_SPATIAL_WORDS: u32 = 8192u;
const COMPACT_SPATIAL_WORDS: u32 = 3456u;
const TAIL_WORDS: u32 = 612u;
const VERBS: u32 = 32u;
const TARGETS: u32 = 288u;
const SIDECAR: u32 = 352u;
const META: u32 = 608u;

const DENSITY_WORDS: u32 = 512u;
const NO_DENSITY: u32 = 0xffffffffu;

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
    cell_scale: f32,
    frame: u32,
    pov: u32,
}

var<workgroup> visible: array<atomic<u32>, 64>;
var<workgroup> prefix: array<u32, 64>;
var<workgroup> total: u32;
// Density strips use the whole allocation. Token target masks reuse the first 64 words.
var<workgroup> scratch: array<atomic<u32>, DENSITY_WORDS>;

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
    // For sides up to 128, a nonintegral quotient is at least 1/128 from an integer.
    // A smaller bias makes truncation exact even when a reciprocal rounds down.
    let xy = vec2<u32>(vec2<f32>(tile) * w.cell_scale + vec2<f32>(1.0 / 256.0));
    return xy.y * 64u + xy.x;
}

fn unit_density(w: World, index: u32, observer: u32) -> u32 {
    if flag(observer, OBSERVABLE) {
        let owner = (row(w, index, 9u) >> 16u) & 255u;
        if owner < 2u && !flag(row(w, index, 7u), LOADED) {
            let tile = bitcast<vec2<i32>>(vec2<u32>(row(w, index, 0u), row(w, index, 1u))) >> vec2<u32>(13u);
            if inside(w, tile) {
                let channel = u32(owner != w.pov);
                return ((channel * 4096u + cell(w, tile)) << 8u) | 1u;
            }
        }
    }
    return NO_DENSITY;
}

fn resource_density(w: World, resources: u32, index: u32) -> u32 {
    let p = static_map[RESOURCE_DAT + index];
    let tile = vec2<i32>(bitcast<i32>(p << 16u) >> 21u, bitcast<i32>(p) >> 21u);
    if inside(w, tile) && plane(w, w.pov, u32(tile.x), u32(tile.y)) {
        let amount = min(255u, (u32(max(0, bitcast<i32>(world[resources + 4u * index]))) + 15u) >> 4u);
        if amount != 0u { return ((8192u + cell(w, tile)) << 8u) | amount; }
    }
    return NO_DENSITY;
}

fn add_density(contribution: u32, first_word: u32, unit_add: bool) {
    let index = (contribution >> 10u) - first_word;
    if index >= DENSITY_WORDS { return; }
    let shift = ((contribution >> 8u) & 3u) * 8u;
    let amount = contribution & 255u;
    if unit_add {
        // At most 255 unit contributions across both planes, so no byte can carry.
        atomicAdd(&scratch[index], amount << shift);
        return;
    }
    var old = atomicLoad(&scratch[index]);
    loop {
        let current = (old >> shift) & 255u;
        if current == 255u { break; }
        let value = min(255u, current + amount);
        let next = (old & ~(255u << shift)) | (value << shift);
        let result = atomicCompareExchangeWeak(&scratch[index], old, next);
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
    // d is at most 511, so 1/1024 corrects reciprocal rounding at integral boundaries
    // without reaching the next integer for any nonintegral quotient.
    let quotient = f32(value * 256u + (d >> 1u)) * (1.0 / f32(d)) + (1.0 / 1024.0);
    return f32(u32(quotient)) * (1.0 / 256.0);
}

fn pos(value: i32) -> f32 {
    return f32(value) * (1.0 / 1048576.0);
}

fn emit_token(w: World, index: u32, token: u32, local_handle: u32, out: u32, tail: u32) {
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
    obs[tail + VERBS + token] = verbs;
    obs[tail + SIDECAR + token] = local_handle;

    let group = token >> 5u;
    let bit = 1u << (token & 31u);
    if own { atomicOr(&scratch[group], bit); }
    if owner < 2u && !own { atomicOr(&scratch[8u + group], bit); }
    if owner == 2u { atomicOr(&scratch[16u + group], bit); }
    if on_map {
        atomicOr(&scratch[select(24u, 32u, air) + group], bit);
        if flag(type_owner, RESOURCE) { atomicOr(&scratch[40u + group], bit); }
        if transport { atomicOr(&scratch[48u + group], bit); }
        if !own && !flag(status, INVINCIBLE) { atomicOr(&scratch[56u + group], bit); }
    }
}

// Read a word of each native plane once per row. Mask creep before reducing rows or columns.
fn minimap_tiles(w: World, x_base: u32, y_begin: u32, y_end: u32) -> vec3<u32> {
    if x_base >= w.width { return vec3<u32>(0u); }
    var bits = vec3<u32>(0u);
    for (var y = y_begin; y < y_end; y++) {
        let src = w.planes + y * 4u + (x_base >> 5u);
        let vis = world[src + w.pov * 512u];
        bits |= vec3<u32>(vis, world[src + (2u + w.pov) * 512u], vis & world[src + 8u * 512u]);
    }
    let width = min(32u, w.width - x_base);
    return bits & vec3<u32>(0xffffffffu >> (32u - width));
}

fn pair_bits(tiles: vec3<u32>) -> vec3<u32> {
    var bits = (tiles | (tiles >> vec3<u32>(1u))) & vec3<u32>(0x55555555u);
    bits = (bits | (bits >> vec3<u32>(1u))) & vec3<u32>(0x33333333u);
    bits = (bits | (bits >> vec3<u32>(2u))) & vec3<u32>(0x0f0f0f0fu);
    bits = (bits | (bits >> vec3<u32>(4u))) & vec3<u32>(0x00ff00ffu);
    return (bits | (bits >> vec3<u32>(8u))) & vec3<u32>(0x0000ffffu);
}

fn minimap_bits(w: World, first_cell: u32, cells: u32) -> vec3<u32> {
    let cx = first_cell & 63u;
    let cy = first_cell >> 6u;
    let y_begin = (cy * w.side + 63u) >> 6u;
    let y_end = min(w.height, ((cy + 1u) * w.side + 63u) >> 6u);
    if y_begin >= y_end { return vec3<u32>(0u); }
    if w.side == 64u {
        let bits = minimap_tiles(w, cx & ~31u, y_begin, y_end) >> vec3<u32>(cx & 31u);
        if cells == 32u { return bits; }
        return bits & vec3<u32>(15u);
    }
    if w.side == 128u {
        let x = cx * 2u;
        let left = minimap_tiles(w, x & ~31u, y_begin, y_end);
        if cells == 32u {
            let right = minimap_tiles(w, x + 32u, y_begin, y_end);
            return pair_bits(left) | (pair_bits(right) << vec3<u32>(16u));
        }
        let tiles = (left >> vec3<u32>(x & 31u)) & vec3<u32>(255u);
        let pairs = (tiles | (tiles >> vec3<u32>(1u))) & vec3<u32>(0x55u);
        let nibbles = (pairs | (pairs >> vec3<u32>(1u))) & vec3<u32>(0x33u);
        return (nibbles | (nibbles >> vec3<u32>(2u))) & vec3<u32>(15u);
    }

    // Ragged scales can place a two-tile cell across a native word boundary.
    var bits = vec3<u32>(0u);
    var x_begin = (cx * w.side + 63u) >> 6u;
    var x_base = 0xffffffffu;
    var tiles = vec3<u32>(0u);
    for (var k = 0u; k < cells; k++) {
        let x_end = min(w.width, ((cx + k + 1u) * w.side + 63u) >> 6u);
        if x_begin >= x_end { break; }
        let native_word = x_begin & ~31u;
        if native_word != x_base {
            x_base = native_word;
            tiles = minimap_tiles(w, x_base, y_begin, y_end);
        }
        let first = tiles >> vec3<u32>(x_begin & 31u);
        var occupied = first & vec3<u32>((1u << (x_end - x_begin)) - 1u);
        if (x_begin & 31u) == 31u && x_end - x_begin == 2u {
            x_base += 32u;
            tiles = minimap_tiles(w, x_base, y_begin, y_end);
            occupied |= tiles & vec3<u32>(1u);
        }
        bits |= vec3<u32>(occupied != vec3<u32>(0u)) << vec3<u32>(k);
        x_begin = x_end;
    }
    return bits;
}

fn expand_bits(bits: u32) -> u32 {
    let bytes = (bits | (bits << 7u) | (bits << 14u) | (bits << 21u)) & 0x01010101u;
    return bytes * 255u;
}

fn emit_minimap(w: World, spatial: u32, lane: u32, compact: bool) {
    if compact {
        let bits = minimap_bits(w, lane * 32u, 32u);
        obs[spatial + lane] = bits.x;
        obs[spatial + 128u + lane] = bits.y;
        obs[spatial + 256u + lane] = bits.z;
    } else {
        for (var word = lane; word < 1024u; word += 128u) {
            let bits = minimap_bits(w, word * 4u, 4u);
            obs[spatial + word] = expand_bits(bits.x);
            obs[spatial + 1024u + word] = expand_bits(bits.y);
            obs[spatial + 2048u + word] = static_map[word];
            obs[spatial + 3072u + word] = static_map[1024u + word];
            obs[spatial + 4096u + word] = expand_bits(bits.z);
        }
    }
}

fn emit_header(w: World, v: View, tail: u32, lane: u32) {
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
    obs[tail + lane] = bitcast<u32>(scalar);
    if lane == 0u {
        obs[tail + META] = world[w.base + 2u];
        obs[tail + META + 1u] = w.frame;
        obs[tail + META + 2u] = (world[w.base + 22u] & 0x3fffffffu)
            | select(0u, 1u << 30u, flag(world[w.base + 9u], 1u))
            | select(0u, 1u << 31u, v.page + 1u < pages);
        obs[tail + META + 3u] = world[p + 35u];
    }
}

fn encode_page(id: vec3<u32>, grid: vec3<u32>, lane: u32, compact: bool) {
    let index = (id.z * grid.y + id.y) * grid.x + id.x;
    if index >= arrayLength(&views) { return; }
    let v = views[index];
    let base = v.slab_base;
    let spatial_words = select(DENSE_SPATIAL_WORDS, COMPACT_SPATIAL_WORDS, compact);
    let output = index * (SPATIAL + spatial_words + TAIL_WORDS);
    let spatial = output + SPATIAL;
    let tail = spatial + spatial_words;
    let width = world[base + 11u];
    let height = world[base + 12u];
    let side = max(64u, max(width, height));
    let w = World(base, world[base + 4u], world[base + 13u], base + world[base + 14u],
        base + world[base + 16u], base + world[base + 19u], width, height, side, 64.0 / f32(side),
        world[base], v.pov);
    let word_count = (w.count + 31u) >> 5u;
    if lane < word_count { atomicStore(&visible[lane], 0u); }
    workgroupBarrier();

    var unit = NO_DENSITY;
    for (var i = lane; i < w.count; i += 128u) {
        let observer = row(w, i, 20u + w.pov);
        if flag(observer, OBSERVABLE) { atomicOr(&visible[i >> 5u], 1u << (i & 31u)); }
        if i == lane { unit = unit_density(w, i, observer); }
    }
    let resources = base + world[base + 15u];
    let resource_count = world[base + 5u];
    var resource_updates = vec2<u32>(NO_DENSITY);
    if lane < resource_count { resource_updates.x = resource_density(w, resources, lane); }
    if lane + 128u < resource_count { resource_updates.y = resource_density(w, resources, lane + 128u); }

    emit_minimap(w, spatial, lane, compact);
    let density_out = tail - 3072u;
    for (var first_word = 0u; first_word < 3072u; first_word += DENSITY_WORDS) {
        // The same lane drains and clears each word. The barriers bracket cross-lane updates.
        for (var i = lane; i < DENSITY_WORDS; i += 128u) { atomicStore(&scratch[i], 0u); }
        workgroupBarrier();

        if first_word == 0u && lane == 0u {
            var n = 0u;
            for (var i = 0u; i < word_count; i++) {
                prefix[i] = n;
                n += countOneBits(atomicLoad(&visible[i]));
            }
            total = n;
        }
        if first_word < 2048u {
            let unit_add = w.count <= 255u;
            add_density(unit, first_word, unit_add);
            for (var i = lane + 128u; i < w.count; i += 128u) {
                add_density(unit_density(w, i, row(w, i, 20u + w.pov)), first_word, unit_add);
            }
        } else {
            add_density(resource_updates.x, first_word, false);
            add_density(resource_updates.y, first_word, false);
            for (var i = lane + 256u; i < resource_count; i += 128u) {
                add_density(resource_density(w, resources, i), first_word, false);
            }
        }
        workgroupBarrier();

        for (var i = lane; i < DENSITY_WORDS; i += 128u) {
            obs[density_out + first_word + i] = atomicLoad(&scratch[i]);
        }
    }
    if lane < 64u { atomicStore(&scratch[lane], 0u); }
    workgroupBarrier();

    let first = v.page * TOKENS;
    let valid = min(TOKENS, max(total, first) - first);
    for (var i = lane; i < w.count; i += 128u) {
        let vi = atomicLoad(&visible[i >> 5u]);
        let bit = 1u << (i & 31u);
        if flag(vi, bit) {
            let rank = prefix[i >> 5u] + countOneBits(vi & (bit - 1u));
            if rank >= first && rank - first < valid {
                emit_token(w, i, rank - first, rank + 1u, output, tail);
            }
        }
    }
    for (var i = valid * 12u + lane; i < SPATIAL; i += 128u) { obs[output + i] = 0u; }
    for (var t = valid + lane; t < TOKENS; t += 128u) {
        obs[tail + VERBS + t] = 0u;
        obs[tail + SIDECAR + t] = 0u;
    }
    if lane < 32u { emit_header(w, v, tail, lane); }
    workgroupBarrier();
    if lane < 64u { obs[tail + TARGETS + lane] = atomicLoad(&scratch[lane]); }
}

@compute @workgroup_size(128)
fn encode(@builtin(workgroup_id) id: vec3<u32>, @builtin(num_workgroups) grid: vec3<u32>,
          @builtin(local_invocation_index) lane: u32) {
    encode_page(id, grid, lane, false);
}

@compute @workgroup_size(128)
fn encode_compact(@builtin(workgroup_id) id: vec3<u32>, @builtin(num_workgroups) grid: vec3<u32>,
                  @builtin(local_invocation_index) lane: u32) {
    encode_page(id, grid, lane, true);
}
