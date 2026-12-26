// The frame's compute passes over the entity table (`render/frame_compute.rs`),
// once per frame before anything draws from it:
//
//   A  cs_blend     one invocation per slot: the entity between its two
//                   ticks, as an `Instance`.
//   B  cs_classify  one invocation per 32 entries of an order list: for each
//                   cull view, which of the view's lists each entry is in, as
//                   one bit per entry and list. An invocation owns its words:
//                   no atomics, no races.
//   C  cs_count_blocks, cs_count
//                   the count of a view's entries before each word, in its
//                   lists' draw order: within blocks of words in parallel,
//                   then one invocation per view over the blocks, which
//                   also writes the view's instance count into its indirect
//                   arguments.
//   D  cs_place     one invocation per entry: its rank in its list is the
//                   word's running count plus the bits under its own; it
//                   writes its slot there in the view's visible list.
//
// The compaction is stable: a view's visible list is its lists one after
// another, each in the order list's order (entity id), whatever the GPU's
// scheduling. Here B to D are the strategic icons'; the meshes' are the same
// passes over the mesh order (`mesh_compute.wesl`), and the bones of what
// they list are posed after them (`pose.wesl`).
import package::table::{Row, Instance, Frame, CullView, Blueprint, Family, OpRecord, VIEWS, ICON_LISTS, PROJECTILE_LIST, BAR_LIST, BAR_REACH, ALIVE, NEW, LAUNCHED, BUILDING, KIND_PROJECTILE, ARMY_SHIFT, NONE, OPTION_REST_POSE, MESH_TICK, icon_shown, badges_shown, bar_shown, in_frustum, instance_position, view_pixel, row_kind};

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> views: array<CullView, VIEWS>;

// The table: the previous tick's rows and this tick's, the icon order, and
// the tables beside it.
@group(1) @binding(0) var<storage, read> rows_before: array<Row>;
@group(1) @binding(1) var<storage, read> rows: array<Row>;
@group(1) @binding(2) var<storage, read> icon_order: array<u32>;
@group(1) @binding(3) var<storage, read> blueprints: array<Blueprint>;
@group(1) @binding(4) var<storage, read> families: array<Family>;
// A bit per slot.
@group(1) @binding(5) var<storage, read> selection: array<u32>;
// This tick's pose ops (an entity's block starts with its header).
@group(1) @binding(6) var<storage, read> ops: array<OpRecord>;
// Each army's colour (index = army; 0: none), w = its band of the
// Seraphim falloff ramp (negative: none).
@group(1) @binding(7) var<storage, read> armies: array<vec4<f32>>;
// Per family this tick: where it starts in the mesh order, its entities,
// its first bone matrix in the palette.
@group(1) @binding(8) var<storage, read> family_ticks: array<vec4<u32>>;

// What the passes write (per head).
@group(2) @binding(0) var<storage, read_write> instances: array<Instance>;
// Per view and list, `frame.lists.x` words: a bit per order entry.
@group(2) @binding(1) var<storage, read_write> bits: array<u32>;
// The same shape: entries before each word in the view's draw order.
@group(2) @binding(2) var<storage, read_write> counts: array<u32>;
// Per view, `frame.lists.y` slots.
@group(2) @binding(3) var<storage, read_write> visible: array<u32>;
// Per view: vertex count, instance count, first vertex, first instance:
// its strategic icons', then (after every view's) its lifebars'.
@group(2) @binding(4) var<storage, read_write> draw_args: array<u32>;

// glam's `Quat::slerp`, as the CPU blends rotations (`EntityView::blended`).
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
    let launched = (row.flags & LAUNCHED) != 0u;
    // Tread scroll, blended between the two ticks (kept to one turn: U
    // wraps); a projectile has none (its words hold the launch point).
    var scroll = vec2<f32>(0.0);
    if (!launched) {
        scroll = bitcast<vec2<f32>>(row.extra.xy);
    }
    if ((row.flags & NEW) == 0u) {
        let before = rows_before[slot];
        if ((before.flags & ALIVE) != 0u) {
            p = before.position + (row.position - before.position) * t;
            q = slerp(before.rotation, row.rotation, t);
            if (!launched && (before.flags & LAUNCHED) == 0u) {
                let was = bitcast<vec2<f32>>(before.extra.xy);
                scroll = was + (scroll - was) * t;
            }
        }
    } else if (launched) {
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
    // What the mesh passes read per instance. No army (props, effects):
    // no team colour (rgb < 0 = off).
    let army = (row.flags >> ARMY_SHIFT) & 0xffu;
    var team = vec3<f32>(-1.0);
    var ramp = NONE;
    if (army != 0u) {
        let a = armies[army];
        team = a.rgb;
        if (a.w >= 0.0) {
            ramp = u32(a.w);
        }
    }
    // The build-in techniques read the fraction complete (projectiles, the
    // UEF cube: none, 0); shields the health.
    let build = f32(row.health_build >> 16u) / 65535.0;
    o.color = vec4<f32>(team, select(build, 0.0, row_kind(row.flags) == KIND_PROJECTILE));
    let health = f32(row.health_build & 0xffffu) / 65535.0;
    // The mesh's age in ticks (moho's `time - material.x`), from the tick
    // the entity took it, drawn or not.
    let age = max(frame.time.x - f32(row.mesh_tick & MESH_TICK), 0.0);
    o.misc = vec4<f32>(fract(scroll), health, age);
    // Its run of the bone palette: its family's, by its place among the
    // family's posed entities.
    var palette = NONE;
    if (!launched && row.extra.z != NONE && row.mesh < frame.tables.x && (frame.counts.w & OPTION_REST_POSE) == 0u) {
        let fam = families[row.mesh];
        let base = family_ticks[row.mesh].z;
        if (fam.info.z > 0u && base != NONE) {
            palette = base + ops[row.extra.z].a.y * fam.info.z;
        }
    }
    o.bits = vec4<u32>(palette, ramp, select(0u, 1u, (row.flags & BUILDING) != 0u), 0u);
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
    var out: array<u32, 35>;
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
        // (A projectile's blueprint is its icon's index.)
        let bp = blueprints[row.blueprint + select(0u, frame.lists.w, row_kind(row.flags) == KIND_PROJECTILE)];
        var cutoff = 3.0e38;
        if (row.mesh < frame.tables.x) {
            cutoff = families[row.mesh].past.x;
        }
        let selected = is_selected(slot);
        let at = instance_position(instances[slot]);
        for (var v = 0u; v < VIEWS; v++) {
            let view = views[v];
            // Its lifebar, where the view can show it.
            if (bar_shown(frame, view, row.flags, row.mesh, slot, at, cutoff) && in_frustum(view, at, BAR_REACH)) {
                out[v * ICON_LISTS + BAR_LIST] |= 1u << j;
            }
            let show = icon_shown(frame, view, row.flags, row.position, row.mesh, bp, cutoff, selected, slot == frame.counts.z);
            // (Its badges show without its icon too: `icons.wesl`.)
            if (!show.shown && badges_shown(frame, view, row.flags, row.mesh_tick) == 0u) {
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

// The words of one list of one view a block's invocation counts (C1).
const COUNT_BLOCK: u32 = 16u;

fn count_blocks() -> u32 {
    return (frame.lists.x + COUNT_BLOCK - 1u) / COUNT_BLOCK;
}

// C1, one invocation per view, list and block of `COUNT_BLOCK` words: the
// count within the block before each of its words.
@compute @workgroup_size(64) fn cs_count_blocks(@builtin(global_invocation_id) id: vec3<u32>) {
    let blocks = count_blocks();
    let list = id.x / blocks;
    if (list >= VIEWS * ICON_LISTS) {
        return;
    }
    let first = (id.x % blocks) * COUNT_BLOCK;
    let end = min(first + COUNT_BLOCK, frame.lists.x);
    var run = 0u;
    for (var w = first; w < end; w++) {
        let at = list * frame.lists.x + w;
        counts[at] = run;
        run += countOneBits(bits[at]);
    }
}

// C2, one invocation per view: walks its lists' blocks in draw order (a
// GPU thread is slow, so not their words: that walk took 3 ms a frame over
// 100k entries), leaving the count before each block in its first word (0
// until now), and the view's instance counts in its indirect arguments:
// its icons', and its lifebars', which follow the icons in its visible
// list (their draw's first instance).
@compute @workgroup_size(1) fn cs_count(@builtin(global_invocation_id) id: vec3<u32>) {
    let view = id.x;
    if (view >= VIEWS) {
        return;
    }
    // The lists in draw order (`ICON_LIST_ORDER`): the projectiles' under
    // the layers, bottom layer first, the icon under the cursor last.
    var order = array<u32, 7>(PROJECTILE_LIST, 0u, 1u, 2u, 3u, 4u, BAR_LIST);
    let blocks = count_blocks();
    var run = 0u;
    var icons = 0u;
    for (var k = 0u; k < ICON_LISTS; k++) {
        let list = order[k];
        if (list == BAR_LIST) {
            icons = run;
        }
        for (var b = 0u; b < blocks; b++) {
            let first = list_word(view, list, b * COUNT_BLOCK);
            let last = list_word(view, list, min((b + 1u) * COUNT_BLOCK, frame.lists.x) - 1u);
            let total = counts[last] + countOneBits(bits[last]);
            counts[first] = run;
            run += total;
        }
    }
    // (Never past the view's part of the visible list, whatever the counts
    // say: `mesh_compute.wesl` `bucket_args`.)
    let cap = frame.lists.y;
    icons = min(icons, cap);
    run = clamp(run, icons, cap);
    // (With badges about, two more quads an icon: `icons.wesl`.)
    draw_args[view * 4u] = select(6u, 18u, frame.tables.w != 0u);
    draw_args[view * 4u + 1u] = icons;
    draw_args[view * 4u + 2u] = 0u;
    draw_args[view * 4u + 3u] = 0u;
    // (36 vertices a unit: three bars, each a backing and a fill.)
    let bars = (VIEWS + view) * 4u;
    draw_args[bars] = 36u;
    draw_args[bars + 1u] = run - icons;
    draw_args[bars + 2u] = 0u;
    draw_args[bars + 3u] = icons;
}

// Entries before word `word` of a list in its view's draw order (`at`: the
// word's index): its count within its block and the block's own.
fn count_before(at: u32, word: u32) -> u32 {
    let within = word % COUNT_BLOCK;
    if (within == 0u) {
        return counts[at];
    }
    return counts[at] + counts[at - within];
}

// Slot `slot` at `rank` in view `view`'s visible list, only inside the
// view's part of it.
fn put_visible(view: u32, rank: u32, slot: u32) {
    if (rank < frame.lists.y) {
        visible[view * frame.lists.y + rank] = slot;
    }
}

@compute @workgroup_size(64) fn cs_place(@builtin(global_invocation_id) id: vec3<u32>) {
    let entry = id.x;
    if (entry >= frame.counts.y) {
        return;
    }
    let slot = icon_order[entry];
    let bit = 1u << (entry & 31u);
    for (var view = 0u; view < VIEWS; view++) {
        // (One of the icons' lists at most.)
        for (var list = 0u; list < BAR_LIST; list++) {
            let at = list_word(view, list, entry >> 5u);
            let word = bits[at];
            if ((word & bit) != 0u) {
                put_visible(view, count_before(at, entry >> 5u) + countOneBits(word & (bit - 1u)), slot);
                break;
            }
        }
        let at = list_word(view, BAR_LIST, entry >> 5u);
        let word = bits[at];
        if ((word & bit) != 0u) {
            put_visible(view, count_before(at, entry >> 5u) + countOneBits(word & (bit - 1u)), slot);
        }
    }
}
