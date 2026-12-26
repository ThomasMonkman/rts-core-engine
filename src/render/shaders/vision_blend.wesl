// Fog of war's vision circles for a frame (`render/vision.rs`): each
// source's circle between its last tick's and this tick's (position and
// radius lerped by the frame's fraction, as moho's, MohoEngine.dll
// 0x103e4350), written as the rings `in_vision` reads; and, once a tick,
// the ring each circle sweeps between the two ticks, which the binning pass
// reads (`cs_sweep`).
import package::ranges_grid::{Ring};

// `table::VisionPair`: xyz = x, z, radius, last tick and this.
struct Pair {
    before: vec4<f32>,
    now: vec4<f32>,
};
struct Params {
    blend: f32,
    count: u32,
    pad: vec2<u32>,
};
@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> pairs: array<Pair>;
@group(0) @binding(2) var<storage, read_write> rings: array<Ring>;

@compute @workgroup_size(64) fn cs_blend(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= params.count) {
        return;
    }
    let p = pairs[id.x];
    let c = p.before.xyz + (p.now.xyz - p.before.xyz) * params.blend;
    // (The volumes' height band, `vision::BAND`.)
    rings[id.x] = Ring(vec4<f32>(c.x, c.y, -256.0, 256.0), vec4<f32>(c.z, 0.0, 0.0, 0.0));
}

// What a circle covers over the whole tick, as one ring about the middle of
// its move, for the tick's one binning: `radii.x` reaches every place the
// circle is at any fraction (the larger radius and half the move), and the
// ring's core (`radii.x - radii.y`, what `cs_cover` marks clear) is inside
// the circle at every fraction (the smaller radius less half the move: a
// point inside the circle at both ends is inside it throughout, the
// distance to a centre that moves in a line being convex in the fraction
// and the radius linear). A hundredth of a unit kept on each side for the
// rounding.
@compute @workgroup_size(64) fn cs_sweep(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= params.count) {
        return;
    }
    let p = pairs[id.x];
    let half = 0.5 * length(p.now.xy - p.before.xy);
    let reach = max(p.before.z, p.now.z) + half + 0.01;
    let core = max(min(p.before.z, p.now.z) - half - 0.01, 0.0);
    let c = 0.5 * (p.before.xy + p.now.xy);
    rings[id.x] = Ring(vec4<f32>(c.x, c.y, -256.0, 256.0), vec4<f32>(reach, reach - core, 0.0, 0.0));
}
