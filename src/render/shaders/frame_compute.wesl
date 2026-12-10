// The frame's compute passes over the entity table (`render/frame_compute.rs`),
// once per frame before anything draws from it:
//
//   A  cs_blend     one invocation per slot: the entity between its two
//                   ticks, as an `Instance`.
//   B  cs_classify  one invocation per 32 entries of an order list: for each
//                   cull view, which of the view's lists each entry is in, as
//                   one bit per entry and list. An invocation owns its words:
//                   no atomics, no races.
//   C  cs_count     one invocation per view: walks its lists' words in draw
//                   order, writing the running count before each word, and
//                   the view's instance count into its indirect arguments.
//   D  cs_place     one invocation per entry: its rank in its list is the
//                   word's running count plus the bits under its own; it
//                   writes its slot there in the view's visible list.
//
// The compaction is stable: a view's visible list is its lists one after
// another, each in the order list's order (entity id), whatever the GPU's
// scheduling. Today the only order list is the strategic icons'; the mesh
// order (sorted by family) adds its lists to B to D the same way, with the
// LOD in the slot's top bits and indirect arguments per bucket.
import package::table::{Row, Instance, Frame, CullView, Blueprint, VIEWS, ICON_LISTS, ALIVE, NEW, LAUNCHED, NONE, icon_shown, instance_position, view_pixel};

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> views: array<CullView, VIEWS>;

// The table: the previous tick's rows and this tick's, the icon order, and
// the tables beside it.
@group(1) @binding(0) var<storage, read> rows_before: array<Row>;
@group(1) @binding(1) var<storage, read> rows: array<Row>;
@group(1) @binding(2) var<storage, read> icon_order: array<u32>;
@group(1) @binding(3) var<storage, read> blueprints: array<Blueprint>;
// Per mesh family: its last LOD cutoff.
@group(1) @binding(4) var<storage, read> families: array<f32>;
// A bit per slot.
@group(1) @binding(5) var<storage, read> selection: array<u32>;

// What the passes write (per head).
@group(2) @binding(0) var<storage, read_write> instances: array<Instance>;
// Per view and list, `frame.lists.x` words: a bit per order entry.
@group(2) @binding(1) var<storage, read_write> bits: array<u32>;
// The same shape: entries before each word in the view's draw order.
@group(2) @binding(2) var<storage, read_write> counts: array<u32>;
// Per view, `frame.lists.y` slots.
@group(2) @binding(3) var<storage, read_write> visible: array<u32>;
// Per view: vertex count, instance count, first vertex, first instance.
@group(2) @binding(4) var<storage, read_write> draw_args: array<u32>;

// glam's `Quat::slerp`, as `Stage::run` blended rotations.
fn slerp(a: vec4<f32>, b_in: vec4<f32>, t: f32) -> vec4<f32> {
    var b = b_in;
    var d = dot(a, b);
    if (d < 0.0) {
        b = -b;
        d = -d;
    }
    if (d > 1.0 - 1.1920929e-7) {
        return normalize(a + (b - a) * t);
    }
    let theta = acos(d);
    return (a * sin(theta * (1.0 - t)) + b * sin(theta * t)) / sin(theta);
}

@compute @workgroup_size(64) fn cs_blend(@builtin(global_invocation_id) id: vec3<u32>) {
    let slot = id.x;
    if (slot >= frame.counts.x) {
        return;
    }
    let row = rows[slot];
    var o: Instance;
    if ((row.flags & ALIVE) == 0u) {
        instances[slot] = o;
        return;
    }
    let t = frame.blend.x;
    var p = row.position;
    var q = row.rotation;
    if ((row.flags & NEW) == 0u) {
        let before = rows_before[slot];
        if ((before.flags & ALIVE) != 0u) {
            p = before.position + (row.position - before.position) * t;
            q = slerp(before.rotation, row.rotation, t);
        }
    } else if ((row.flags & LAUNCHED) != 0u) {
        // Launched this tick: it already flew a tick, so from its muzzle.
        let muzzle = bitcast<vec3<f32>>(row.extra.xyz);
        p = muzzle + (row.position - muzzle) * t;
    }
    q = normalize(q);
    let x2 = q.x + q.x;
    let y2 = q.y + q.y;
    let z2 = q.z + q.z;
    let s = row.scale;
    o.m0 = vec4<f32>((1.0 - (q.y * y2 + q.z * z2)) * s.x, (q.x * y2 - q.w * z2) * s.y, (q.x * z2 + q.w * y2) * s.z, p.x);
    o.m1 = vec4<f32>((q.x * y2 + q.w * z2) * s.x, (1.0 - (q.x * x2 + q.z * z2)) * s.y, (q.y * z2 - q.w * x2) * s.z, p.y);
    o.m2 = vec4<f32>((q.x * z2 - q.w * y2) * s.x, (q.y * z2 + q.w * x2) * s.y, (1.0 - (q.x * x2 + q.y * y2)) * s.z, p.z);
    instances[slot] = o;
}

fn list_word(view: u32, list: u32, word: u32) -> u32 {
    return (view * ICON_LISTS + list) * frame.lists.x + word;
}

fn is_selected(slot: u32) -> bool {
    return (selection[slot >> 5u] & (1u << (slot & 31u))) != 0u;
}

@compute @workgroup_size(64) fn cs_classify(@builtin(global_invocation_id) id: vec3<u32>) {
    let word = id.x;
    if (word >= frame.lists.x) {
        return;
    }
    var out: array<u32, 25>;
    for (var j = 0u; j < 32u; j++) {
        let entry = word * 32u + j;
        if (entry >= frame.counts.y) {
            break;
        }
        let slot = icon_order[entry];
        let row = rows[slot];
        if ((row.flags & ALIVE) == 0u) {
            continue;
        }
        let bp = blueprints[row.blueprint];
        var cutoff = 3.0e38;
        if (row.mesh != NONE) {
            cutoff = families[row.mesh];
        }
        let selected = is_selected(slot);
        let at = instance_position(instances[slot]);
        for (var v = 0u; v < VIEWS; v++) {
            let view = views[v];
            let show = icon_shown(frame, view, row, bp, cutoff, selected, slot == frame.counts.z);
            if (show.entry == NONE) {
                continue;
            }
            // Off the view by more than an icon: not listed.
            let px = view_pixel(view, at);
            let m = view.params.y;
            if (px.z == 0.0 || px.x < view.clip.x - m || px.y < view.clip.y - m || px.x > view.clip.z + m || px.y > view.clip.w + m) {
                continue;
            }
            out[v * ICON_LISTS + show.list] |= 1u << j;
        }
    }
    for (var k = 0u; k < VIEWS * ICON_LISTS; k++) {
        bits[k * frame.lists.x + word] = out[k];
    }
}

@compute @workgroup_size(1) fn cs_count(@builtin(global_invocation_id) id: vec3<u32>) {
    let view = id.x;
    if (view >= VIEWS) {
        return;
    }
    var run = 0u;
    for (var list = 0u; list < ICON_LISTS; list++) {
        for (var w = 0u; w < frame.lists.x; w++) {
            let at = list_word(view, list, w);
            counts[at] = run;
            run += countOneBits(bits[at]);
        }
    }
    draw_args[view * 4u] = 6u;
    draw_args[view * 4u + 1u] = run;
    draw_args[view * 4u + 2u] = 0u;
    draw_args[view * 4u + 3u] = 0u;
}

@compute @workgroup_size(64) fn cs_place(@builtin(global_invocation_id) id: vec3<u32>) {
    let entry = id.x;
    if (entry >= frame.counts.y) {
        return;
    }
    let slot = icon_order[entry];
    let bit = 1u << (entry & 31u);
    for (var view = 0u; view < VIEWS; view++) {
        for (var list = 0u; list < ICON_LISTS; list++) {
            let at = list_word(view, list, entry >> 5u);
            let word = bits[at];
            if ((word & bit) != 0u) {
                visible[view * frame.lists.y + counts[at] + countOneBits(word & (bit - 1u))] = slot;
                break;
            }
        }
    }
}
