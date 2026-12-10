// The strategic range overlays (`render/ranges.rs`), moho's `RangeMask` /
// `RangeFill` / `RangeBurn` (`frame.fx`) without its per-ring volumes: one
// full-screen pass per group finds the ground under each pixel (from the
// terrain's depth) and draws the edge where the point is inside a ring's
// radius but not inside any ring's radius less its line (so overlapping
// rings show one outline), or on a minimum range's line. The rings it tests
// are the ones its grid cell lists (`ranges_grid`, binned by `ranges_bin`).
// The ground inside isn't tinted: FA's `RangeFill` leaves it as it is in the
// game.
import package::ranges_walk::{on_ring_line, grp};

struct Frame {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    // xyz = eye.
    eye: vec4<f32>,
    // x = water height (-1e9 without water), yz = the view's size in pixels.
    params: vec4<f32>,
    // xy = the view's top left in the frame, pixels.
    origin: vec4<f32>,
};
@group(0) @binding(0) var<uniform> f: Frame;
@group(0) @binding(1) var terrain_depth: texture_depth_2d;
// (Bindings 2 to 5 and group 1: the rings, their grids and the group being
// drawn, `ranges_walk.wesl`.)

// The ground under pixel `px` (on the water's surface where the ground is
// under water); w = its depth, 0 where nothing was drawn.
fn ground(px: vec2<i32>) -> vec4<f32> {
    let d = textureLoad(terrain_depth, px, 0);
    if (d >= 1.0) {
        return vec4<f32>(0.0);
    }
    let at = vec2<f32>(px) + 0.5 - f.origin.xy;
    let ndc = vec2<f32>(at.x / f.params.y * 2.0 - 1.0, 1.0 - at.y / f.params.z * 2.0);
    let h = f.inv_view_proj * vec4<f32>(ndc, d, 1.0);
    var p = h.xyz / h.w;
    var depth = d;
    if (p.y < f.params.x) {
        let e = f.eye.xyz;
        p = e + (p - e) * ((f.params.x - e.y) / (p.y - e.y));
        let clip = f.view_proj * vec4<f32>(p, 1.0);
        depth = clip.z / clip.w;
    }
    // (The stored depth itself on dry ground: re-projecting the point
    // rounds, and the depth test would drop pixels in rows.)
    return vec4<f32>(p, max(depth, 1e-7));
}

struct Screen {
    @builtin(position) clip: vec4<f32>,
};

// One triangle covering the screen.
@vertex fn vs_screen(@builtin(vertex_index) i: u32) -> Screen {
    let xy = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: Screen;
    o.clip = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
    return o;
}

struct Burn {
    @location(0) color: vec4<f32>,
    @location(1) glow: vec4<f32>,
    // At the ground's depth, so units standing in the way hide it.
    @builtin(frag_depth) depth: f32,
};

// `RangeBurn`: the line, opaque in the group's colour, with its glow.
@fragment fn fs_composite(i: Screen) -> Burn {
    let px = vec2<i32>(i.clip.xy);
    let p = ground(px);
    if (p.w == 0.0) {
        discard;
    }
    if (!on_ring_line(p.xz)) {
        discard;
    }
    var o: Burn;
    o.depth = p.w;
    o.color = vec4<f32>(grp.color.rgb, 1.0);
    o.glow = vec4<f32>(grp.color.a, 0.0, 0.0, 1.0);
    return o;
}
