// Fog of war's vision circles for a frame (`render/vision.rs`): each
// source's circle between its last tick's and this tick's (position and
// radius lerped by the frame's fraction, as moho's, MohoEngine.dll
// 0x103e4350), written as the rings the binning pass and `in_vision` read.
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
