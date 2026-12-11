// Strategic icons drawn from the entity table (`render/frame_compute.rs`
// `IconPass`; in the interface's pass, `render/ui.rs`): an instance per
// entry of a cull view's visible list (the frame's compute passes made it:
// the view's icon layers bottom first, id order within a layer, the icon
// under the cursor last; the projectiles' squares first, under them all).
// The vertex shader projects the entity's blended
// position, looks up its blueprint's icon and state, and makes the quad on
// whole pixels, clipped to the view. Drawn by `ui.wesl` `fs_icon`.
//
// A view's icons are drawn twice, so that a battle's thousands of icons
// piled on each other cost the pixels of the ones on top, not every layer
// of the pile (100k icons zoomed out were 160M blended pixels a frame, 2 ms
// of GPU, whatever the window's size). The icons have a depth by their
// place in the draw order (a later icon is nearer):
//   1. `vs_icon_occluder` / `fs_icon_occluder`: the list last to first, its
//      opaque texels' depth only; a texel under an icon already drawn fails
//      the depth test before it is shaded.
//   2. `vs_icon` / `fs_icon`: the list in order, blended as ever, less the
//      fragments behind a later icon's opaque texel, which never reach the
//      picture (an opaque texel replaces what is under it).
// The picture is the same, pixel for pixel.
import package::table::{Row, Instance, Frame, CullView, Blueprint, Family, IconEntry, NONE, ARMY_SHIFT, KIND_PROJECTILE, icon_shown, instance_position, view_pixel, row_kind};

// The interface's group 0 (`ui.wesl`): the target's size.
struct Screen { size: vec2<f32>, linear_target: f32, pad: f32 };
@group(0) @binding(0) var<uniform> screen: Screen;

@group(1) @binding(0) var<uniform> frame: Frame;
// The view being drawn (a dynamic offset into the frame's views).
@group(1) @binding(1) var<uniform> view: CullView;
@group(1) @binding(2) var<storage, read> rows: array<Row>;
@group(1) @binding(3) var<storage, read> instances: array<Instance>;
@group(1) @binding(4) var<storage, read> visible: array<u32>;
@group(1) @binding(5) var<storage, read> blueprints: array<Blueprint>;
@group(1) @binding(6) var<storage, read> families: array<Family>;
@group(1) @binding(7) var<storage, read> selection: array<u32>;
@group(1) @binding(8) var<storage, read> entries: array<IconEntry>;
// Each army's colour (index = army; 0: none; w: `frame_compute.wesl`).
@group(1) @binding(9) var<storage, read> armies: array<vec4<f32>>;
// Per cull view: vertex count, instance count, 0, 0 (`cs_count`).
@group(1) @binding(10) var<storage, read> draw_args: array<u32>;

// `mode`: `ui.wesl` `fs_icon`'s (0: a strategic icon, 1: a texture as it
// is, 2: plain colour).
struct VOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32>, @location(1) color: vec4<f32>, @location(2) @interpolate(flat) mode: u32 };

// Rust's `f32::round` (half away from zero; WGSL's rounds half to even).
fn rnd(x: f32) -> f32 {
    return sign(x) * floor(abs(x) + 0.5);
}

// An icon state's half size on screen (`overlays::icon_half_size`): moho
// halves the texture's size in whole texels, FAF's `ui_StrategicIconScale`
// multiplies it, the display's scale makes it physical pixels.
fn half_size(state: vec2<u32>) -> vec2<f32> {
    return vec2<f32>(f32((state.y & 0xffffu) / 2u), f32((state.y >> 16u) / 2u)) * frame.blend.y * frame.blend.z;
}

// Radar and sonar contacts' colour: FAF's `UnidentifiedColor` ("FF808080",
// `/lua/GameColors.lua`; moho reads it through `GetUnidentifiedColor`,
// MohoEngine.dll 0x100f2980). On screen their fill reads (128, 128, 128)
// running; (94, 94, 94) under FAF's pause overlay.
const UNIDENTIFIED: vec3<f32> = vec3<f32>(0.5019608, 0.5019608, 0.5019608);
// A projectile's icon without a texture: moho's `UI_forceWeaponsToYellow`
// (on by default) draws them `FromSolidColor(0xFFFFFF00)` (0x10427732).
const PROJECTILE_YELLOW: vec4<f32> = vec4<f32>(1.0, 1.0, 0.0, 1.0);

// The depth of the icon at `index` of the view's list: nearer the later it
// is drawn, a later view's all nearer than an earlier one's (the minimap's
// over the world's under it). Two steps of 2^-24 apart (exact down from 1),
// the colour pass (`nearer` 1) a step nearer than the icon's own occluder,
// so a fragment is behind a later icon's opaque texels only. Past four
// million icons the rest share a depth (they hide nothing of each other).
fn order_depth(index: u32, nearer: u32) -> f32 {
    let rank = min(view.kind.y * frame.lists.y + index, 0x7ffffcu);
    return 1.0 - f32(2u * rank + 2u + nearer) * 5.9604645e-8;
}

@vertex fn vs_icon(@builtin(vertex_index) k: u32, @builtin(instance_index) instance: u32) -> VOut {
    return icon_vertex(k, instance, 1u);
}

// The occluders' pass: the list last to first.
@vertex fn vs_icon_occluder(@builtin(vertex_index) k: u32, @builtin(instance_index) instance: u32) -> VOut {
    let count = draw_args[view.kind.y * 4u + 1u];
    return icon_vertex(k, count - 1u - min(instance, count - 1u), 0u);
}

fn icon_vertex(k: u32, index: u32, nearer: u32) -> VOut {
    var o: VOut;
    // (A collapsed quad: nothing drawn.)
    o.pos = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    o.uv = vec2<f32>(0.0);
    o.color = vec4<f32>(0.0);
    o.mode = 0u;
    let depth = order_depth(index, nearer);
    let slot = visible[view.kind.y * frame.lists.y + index];
    let row = rows[slot];
    let bp = blueprints[row.blueprint + select(0u, frame.lists.w, row_kind(row) == KIND_PROJECTILE)];
    var cutoff = 3.0e38;
    if (row.mesh < frame.tables.x) {
        cutoff = families[row.mesh].past.x;
    }
    let selected = (selection[slot >> 5u] & (1u << (slot & 31u))) != 0u;
    let show = icon_shown(frame, view, row, bp, cutoff, selected, slot == frame.counts.z);
    if (!show.shown) {
        return o;
    }
    let right = k == 1u || k == 4u || k == 5u;
    let bottom = k == 2u || k == 3u || k == 5u;
    if (show.projectile) {
        // A square `StrategicIconSize` interface pixels across, or the
        // icon's texture at its own size, centred on the projectile's
        // whole pixel.
        let at = view_pixel(view, instance_position(instances[slot]));
        if (at.z == 0.0) {
            return o;
        }
        var size = vec2<f32>(bp.fade_zoom);
        var texel = vec4<f32>(0.0);
        if (show.entry != NONE) {
            let state = entries[show.entry].states[0];
            texel = vec4<f32>(f32(state.x & 0xffffu), f32(state.x >> 16u), f32(state.y & 0xffffu), f32(state.y >> 16u));
            size = texel.zw;
        }
        size *= frame.blend.z;
        let centre = vec2<f32>(rnd(at.x), rnd(at.y));
        let lt = centre - size / 2.0;
        let rb = centre + size / 2.0;
        let a = max(lt, view.clip.xy);
        let b = min(rb, view.clip.zw);
        if (size.x <= 0.0 || b.x <= a.x || b.y <= a.y) {
            return o;
        }
        let p = vec2<f32>(select(a.x, b.x, right), select(a.y, b.y, bottom));
        let uv = (p - lt) / max(rb - lt, vec2<f32>(1e-6));
        o.pos = vec4<f32>(p.x / screen.size.x * 2.0 - 1.0, 1.0 - p.y / screen.size.y * 2.0, depth, 1.0);
        o.uv = (texel.xy + uv * texel.zw) / frame.blend.w;
        o.color = select(PROJECTILE_YELLOW, vec4<f32>(1.0), show.entry != NONE);
        o.mode = select(2u, 1u, show.entry != NONE);
        return o;
    }
    let entry = entries[show.entry];
    let state = entry.states[show.state];
    if ((state.y & 0xffffu) == 0u) {
        return o;
    }
    let at = view_pixel(view, instance_position(instances[slot]));
    if (at.z == 0.0) {
        return o;
    }
    // The resting icon's rectangle (what the cursor picks), then the
    // state's texture at its own size on that rectangle's centre, its
    // corners on whole pixels (`overlays::pixel_rect`): point sampled, each
    // texel covers the same pixels wherever the unit is.
    let rest = half_size(entry.states[0]);
    let centre = ((at.xy - rest) + (at.xy + rest)) / 2.0;
    let half = half_size(state);
    let lt = vec2<f32>(rnd(centre.x - half.x), rnd(centre.y - half.y));
    let rb = lt + vec2<f32>(rnd(2.0 * half.x), rnd(2.0 * half.y));
    // Clipped to the view (`overlays::clip_quad`).
    let a = max(lt, view.clip.xy);
    let b = min(rb, view.clip.zw);
    if (b.x <= a.x || b.y <= a.y) {
        return o;
    }
    let p = vec2<f32>(select(a.x, b.x, right), select(a.y, b.y, bottom));
    let uv = (p - lt) / max(rb - lt, vec2<f32>(1e-6));
    let texel = vec2<f32>(f32(state.x & 0xffffu), f32(state.x >> 16u)) + uv * vec2<f32>(f32(state.y & 0xffffu), f32(state.y >> 16u));
    o.pos = vec4<f32>(p.x / screen.size.x * 2.0 - 1.0, 1.0 - p.y / screen.size.y * 2.0, depth, 1.0);
    o.uv = texel / frame.blend.w;
    let rgb = select(armies[(row.flags >> ARMY_SHIFT) & 0xffu].rgb, UNIDENTIFIED, show.grey);
    o.color = vec4<f32>(rgb, show.alpha);
    return o;
}
