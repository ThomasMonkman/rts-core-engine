// The frame's compute passes for meshes (`render/frame_compute.rs`), after
// the blend (`frame_compute.wesl`): the same classify, count and place as
// the strategic icons', over the mesh order (slots sorted by mesh family,
// then entity id: each family is one run).
//
// Each world view has `MESH_LISTS` lists (what the view draws, then what
// casts into each sun shadow cascade), each split by level of detail: a
// list and level is one bit per order entry. A bucket is one mesh asset
// (one level of one family) in one list; it sits in the list's part of the
// visible buffer at its family's place in the order, the levels one after
// another, so every bucket's instances are in entity order whatever the
// GPU's scheduling, and no bucket needs more room than its family has
// entities.
//
//   cs_mesh_classify  one invocation per 32 entries: the bits.
//   cs_mesh_count_blocks, cs_mesh_count
//                     the count of a list and level's entries before each
//                     word: within blocks of words in parallel, then one
//                     invocation per list and level over the blocks.
//   cs_mesh_place     one invocation per entry: its slot and asset into its
//                     bucket of each list it is in.
//   cs_mesh_args      one invocation per asset: its bucket's indexed
//                     indirect arguments in every list.
import package::table::{Row, Instance, Frame, CullView, Family, Asset, VIEWS, MESH_LISTS, LEVELS, CASCADES, CULL_MARGIN, ALIVE, NONE, VIEW_WORLD, OPTION_NO_CULL, ASSET_READY, ASSET_NO_SHADOW, ASSET_LEVEL_SHIFT, mesh_level, in_frustum, instance_position};

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> views: array<CullView, VIEWS>;

@group(1) @binding(0) var<storage, read> rows: array<Row>;
// Slots, sorted by (family, entity id).
@group(1) @binding(1) var<storage, read> mesh_order: array<u32>;
@group(1) @binding(2) var<storage, read> families: array<Family>;
// Per family this tick: x = where it starts in the order, y = its entities.
@group(1) @binding(3) var<storage, read> family_ticks: array<vec4<u32>>;
@group(1) @binding(4) var<storage, read> assets: array<Asset>;
@group(1) @binding(5) var<storage, read> instances: array<Instance>;

// Per view, list and level, `frame.meshes.y` words: a bit per order entry;
// then one more list, the entries in any of them (what is posed).
@group(2) @binding(0) var<storage, read_write> mesh_bits: array<u32>;
// The same shape: entries before each word in its list and level.
@group(2) @binding(1) var<storage, read_write> mesh_counts: array<u32>;
// Per view and list, `frame.meshes.x` entries: (slot, asset).
@group(2) @binding(2) var<storage, read_write> mesh_visible: array<vec2<u32>>;
// Per view, list and asset: index count, instance count, first index, base
// vertex, first instance.
@group(2) @binding(3) var<storage, read_write> mesh_args: array<u32>;

const LISTS_PER_VIEW: u32 = MESH_LISTS * LEVELS;

fn half_from_bits(h: u32) -> f32 {
    // (An f16's value: the sizes are small positive numbers.)
    let e = (h >> 10u) & 0x1fu;
    let m = f32(h & 0x3ffu);
    if (e == 0u) {
        return m * 5.9604645e-8;
    }
    return (1.0 + m / 1024.0) * exp2(f32(e) - 15.0);
}

@compute @workgroup_size(64) fn cs_mesh_classify(@builtin(global_invocation_id) id: vec3<u32>) {
    let word = id.x;
    let words = frame.meshes.y;
    if (word >= words) {
        return;
    }
    let world_views = frame.meshes.z;
    let no_cull = (frame.counts.w & OPTION_NO_CULL) != 0u;
    var out: array<u32, 64>;
    var any = 0u;
    for (var j = 0u; j < 32u; j++) {
        let entry = word * 32u + j;
        if (entry >= frame.meshes.x) {
            break;
        }
        let slot = mesh_order[entry];
        let row = rows[slot];
        if ((row.flags & ALIVE) == 0u || row.mesh >= frame.tables.x) {
            continue;
        }
        let fam = families[row.mesh];
        let at = instance_position(instances[slot]);
        let scale = max(abs(row.scale.x), max(abs(row.scale.y), abs(row.scale.z)));
        let box = length(vec2<f32>(half_from_bits(row.extra.w & 0xffffu), half_from_bits(row.extra.w >> 16u)));
        for (var v = 0u; v < world_views; v++) {
            let view = views[v];
            if (view.kind.x != VIEW_WORLD) {
                continue;
            }
            var level = mesh_level(frame, view, row.flags, row.position, fam);
            if (level == NONE) {
                continue;
            }
            // A level still loading: the first stands in; that one too:
            // nothing (moho shows no stand-in).
            var asset = assets[fam.assets[level]];
            if ((asset.flags & ASSET_READY) == 0u) {
                level = 0u;
                asset = assets[fam.assets[0]];
                if ((asset.flags & ASSET_READY) == 0u) {
                    continue;
                }
            }
            let bit = 1u << j;
            if (no_cull || in_frustum(view, at, max(asset.radius * scale, box) + CULL_MARGIN)) {
                out[v * LISTS_PER_VIEW + level] |= bit;
                any |= bit;
            }
            // Casters per cascade: those in its column along the sun
            // (`Cascades::casts_into`), in view or not. Reach: the model's
            // scale times its mesh's radius.
            if ((asset.flags & ASSET_NO_SHADOW) != 0u) {
                continue;
            }
            let reach = abs(row.scale.x) * asset.radius + 2.0;
            for (var c = 0u; c < view.shadow.x; c++) {
                let lx = dot(view.cascade_x[c].xyz, at) + view.cascade_x[c].w;
                let ly = dot(view.cascade_y[c].xyz, at) + view.cascade_y[c].w;
                let area = view.cascade_area[c];
                if (abs(lx - area.x) <= area.z + reach && abs(ly - area.y) <= area.z + reach) {
                    out[v * LISTS_PER_VIEW + (1u + c) * LEVELS + level] |= bit;
                    any |= bit;
                }
            }
        }
    }
    for (var k = 0u; k < world_views * LISTS_PER_VIEW; k++) {
        mesh_bits[k * words + word] = out[k];
    }
    mesh_bits[world_views * LISTS_PER_VIEW * words + word] = any;
}

// The words of one list and level a block's invocation counts.
const COUNT_BLOCK: u32 = 16u;

fn count_blocks() -> u32 {
    return (frame.meshes.y + COUNT_BLOCK - 1u) / COUNT_BLOCK;
}

// One invocation per list, level and block of `COUNT_BLOCK` words: the
// count within the block before each of its words.
@compute @workgroup_size(64) fn cs_mesh_count_blocks(@builtin(global_invocation_id) id: vec3<u32>) {
    let blocks = count_blocks();
    let list = id.x / blocks;
    if (list >= frame.meshes.z * LISTS_PER_VIEW) {
        return;
    }
    let words = frame.meshes.y;
    let first = (id.x % blocks) * COUNT_BLOCK;
    let end = min(first + COUNT_BLOCK, words);
    var run = 0u;
    for (var w = first; w < end; w++) {
        let at = list * words + w;
        mesh_counts[at] = run;
        run += countOneBits(mesh_bits[at]);
    }
}

// One invocation per list and level: walks its blocks (not its words: a
// GPU thread is slow), leaving the count before each block in its first
// word (0 until now).
@compute @workgroup_size(1) fn cs_mesh_count(@builtin(global_invocation_id) id: vec3<u32>) {
    let list = id.x;
    if (list >= frame.meshes.z * LISTS_PER_VIEW) {
        return;
    }
    let words = frame.meshes.y;
    let blocks = count_blocks();
    var run = 0u;
    for (var b = 0u; b < blocks; b++) {
        let first = list * words + b * COUNT_BLOCK;
        let last = list * words + min((b + 1u) * COUNT_BLOCK, words) - 1u;
        let total = mesh_counts[last] + countOneBits(mesh_bits[last]);
        mesh_counts[first] = run;
        run += total;
    }
}

// Entries of list and level `list` before order entry `entry` (which may be
// the order's length: the lists have a spare word): the count before its
// word within the word's block, the block's own, and the bits under it.
fn rank(list: u32, entry: u32) -> u32 {
    let word = entry >> 5u;
    let at = list * frame.meshes.y + word;
    let within = word % COUNT_BLOCK;
    var before = mesh_counts[at];
    if (within != 0u) {
        before += mesh_counts[at - within];
    }
    return before + countOneBits(mesh_bits[at] & ((1u << (entry & 31u)) - 1u));
}

// Where level `level`'s bucket of the family at `range` (start, count in
// the order) starts in view and list `list`'s part of the visible buffer:
// the family's place, after its nearer levels' entries.
fn bucket(list: u32, level: u32, range: vec2<u32>) -> u32 {
    var at = list * frame.meshes.x + range.x;
    for (var l = 0u; l < level; l++) {
        at += rank(list * LEVELS + l, range.x + range.y) - rank(list * LEVELS + l, range.x);
    }
    return at;
}

// Whether a family's run of the order (start, count) lies inside the order.
// A run from another tick than the order's, or a garbled one, would place
// and draw outside the family's part of the lists: the family draws nothing.
fn run_in_order(range: vec2<u32>) -> bool {
    return range.x <= frame.meshes.x && range.y <= frame.meshes.x - range.x;
}

// A bucket's indexed indirect arguments' (first instance, instance count),
// held inside the family's run of list `list`'s part of the visible buffer
// (`run`: the run, in range: `run_in_order`), whatever the counts say. The
// counts come from other dispatches' writes: should they ever be stale or
// half written, the subtraction would wrap to ~4e9 instances, a draw no GPU
// finishes. Here a bad count draws too little, never a hang.
fn bucket_args(list: u32, run: vec2<u32>, first: u32, start: u32, end: u32) -> vec2<u32> {
    let lo = list * frame.meshes.x + run.x;
    let hi = lo + run.y;
    let at = clamp(first, lo, hi);
    let n = select(0u, end - start, end >= start);
    return vec2<u32>(at, min(n, hi - at));
}

@compute @workgroup_size(64) fn cs_mesh_place(@builtin(global_invocation_id) id: vec3<u32>) {
    let entry = id.x;
    if (entry >= frame.meshes.x) {
        return;
    }
    let words = frame.meshes.y;
    let bit = 1u << (entry & 31u);
    let lists = frame.meshes.z * MESH_LISTS;
    if ((mesh_bits[lists * LEVELS * words + (entry >> 5u)] & bit) == 0u) {
        return;
    }
    let slot = mesh_order[entry];
    let mesh = rows[slot].mesh;
    let fam = families[mesh];
    let range = family_ticks[mesh].xy;
    if (!run_in_order(range)) {
        return;
    }
    for (var list = 0u; list < lists; list++) {
        for (var level = 0u; level < fam.info.x; level++) {
            let k = list * LEVELS + level;
            if ((mesh_bits[k * words + (entry >> 5u)] & bit) != 0u) {
                // (Only inside the family's run: `bucket_args`.)
                let lo = list * frame.meshes.x + range.x;
                let at = bucket(list, level, range) + rank(k, entry) - rank(k, range.x);
                if (at >= lo && at - lo < range.y) {
                    mesh_visible[at] = vec2<u32>(slot, fam.assets[level]);
                }
                break;
            }
        }
    }
}

@compute @workgroup_size(64) fn cs_mesh_args(@builtin(global_invocation_id) id: vec3<u32>) {
    let index = id.x;
    let count = frame.meshes.w;
    if (index >= count) {
        return;
    }
    let asset = assets[index];
    let level = (asset.flags >> ASSET_LEVEL_SHIFT) & 3u;
    var range = vec2<u32>(0u);
    // (Only a ready level of a family in the order draws.)
    var drawn = (asset.flags & ASSET_READY) != 0u && asset.family < frame.tables.x;
    if (drawn) {
        range = family_ticks[asset.family].xy;
        let fam = families[asset.family];
        drawn = range.y > 0u && run_in_order(range) && level < fam.info.x && fam.assets[level] == index;
    }
    let lists = frame.meshes.z * MESH_LISTS;
    for (var list = 0u; list < lists; list++) {
        let at = (list * count + index) * 5u;
        var instances_drawn = 0u;
        var first = 0u;
        if (drawn) {
            let k = list * LEVELS + level;
            let args = bucket_args(list, range, bucket(list, level, range), rank(k, range.x), rank(k, range.x + range.y));
            first = args.x;
            instances_drawn = args.y;
        }
        mesh_args[at] = asset.index_count;
        mesh_args[at + 1u] = instances_drawn;
        mesh_args[at + 2u] = asset.first_index;
        mesh_args[at + 3u] = asset.base_vertex;
        mesh_args[at + 4u] = first;
    }
}
