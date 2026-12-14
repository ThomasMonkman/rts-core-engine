// Bind group 0 as every scene shader declares it, plus the shadow helpers
// (`render/globals.rs` holds the matching Rust `Globals`). Imported by the
// scene shaders.
import package::vision::{in_vision_at};

struct Globals {
    view_proj: mat4x4<f32>,
    light_dir: vec4<f32>,
    params: vec4<f32>,
    overlay: vec4<f32>,
    camera: vec4<f32>,
    // w: the camera's LOD scale (moho's LOD plane = forward x scale).
    forward: vec4<f32>,
    light_vp: array<mat4x4<f32>, 3>,
    shadow: vec4<f32>,
    horizon: vec4<f32>,
    sun_color: vec4<f32>,
    ambience: vec4<f32>,
    shadow_fill: vec4<f32>,
    fog: vec4<f32>,
    terrain: vec4<f32>,
    // x: view depth where sun shadows end.
    shadow_reach: vec4<f32>,
    // x: the Fidelity (0 low, 1 medium, 2 high). y: the look (0 classic,
    // 1 FAF, 2 LOUD; `render/look.rs`). z: the tier of mesh techniques
    // they give (`techniques::tier`). w: 1 where a fragment's position
    // holds the clip w itself (DX12; `frag_rhw`).
    graphics: vec4<f32>,
    // Fog of war's vision circles' grid: origin (world xz), cell size,
    // circles (0: none); cells across and down.
    vision: vec4<f32>,
    vision_dims: vec4<u32>,
    // The map's water for the mesh shaders (mesh.fx's `surfaceElevation`,
    // `abyssElevation`): surface (0: no water), abyss; w: the map uses
    // FAF's advanced water (`MapUsesAdvancedWater`).
    water: vec4<f32>,
    // Per mesh technique (`Shading`), four to a vector (`techniques::table`):
    // the unit pass's pixel shader in the low byte, its environment cube
    // above it.
    mesh_ps: array<vec4<u32>, 16>,
};
@group(0) @binding(0) var<uniform> g: Globals;
// The terrain's heights, every sample ((width + 1) x (height + 1)).
@group(0) @binding(10) var<storage, read> heights: array<f32>;
// mesh.fx's `insectTexture` (Cybran units at Medium Fidelity).
@group(0) @binding(11) var insect_lut: texture_2d<f32>;
// mesh.fx's `waterRamp` (the map's water ramp; FAF tints what's under water).
@group(0) @binding(17) var water_ramp: texture_2d<f32>;

// The terrain mesh's vertex at sample (x, z): the same floats as its vertex
// buffer (`terrain::mesh_vertex`), so a grid built from it rasterises to the
// terrain's own depth.
fn terrain_vertex(x: u32, z: u32) -> vec3<f32> {
    let w = u32(g.terrain.y);
    return vec3<f32>(f32(x), heights[z * (w + 1u) + x], f32(z));
}

// A cell of the terrain mesh at this frame's step, as its index buffer
// triangulates it (`terrain::lod_indices`): corner `k` (0..6) of cell
// (ci, cj) in units of the step, as sample coordinates.
fn terrain_cell_corner(ci: u32, cj: u32, k: u32) -> vec2<u32> {
    var o = vec2<u32>(0u, 0u);
    switch k {
        case 1u, 4u: { o = vec2<u32>(0u, 1u); }
        case 2u, 3u: { o = vec2<u32>(1u, 0u); }
        case 5u: { o = vec2<u32>(1u, 1u); }
        default: {}
    }
    let step = u32(g.terrain.x);
    return (vec2<u32>(ci, cj) + o) * step;
}

// 1 / clip w at a fragment, from its position's `w`. WGSL's position holds
// that reciprocal, and Vulkan's and Metal's do; D3D's `SV_Position.w` is the
// clip w itself and naga's HLSL hands it over as it is, so on DX12
// (`graphics.w`, `globals::frag_w`) it is inverted here.
fn frag_rhw(w: f32) -> f32 {
    return select(w, 1.0 / w, g.graphics.w != 0.0);
}

// The frame holds gamma-space colour (see `FRAME_FORMAT`): shaders that
// light in linear space convert with this.
fn frame_rgb(linear: vec3<f32>) -> vec3<f32> {
    return pow(max(linear, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
}
@group(0) @binding(1) var overlay_tex: texture_2d<f32>;
@group(0) @binding(2) var overlay_smp: sampler;

// The grid overlay at world `xz`: nearest cell (nav / threat cells stay
// crisp).
fn overlay_value(xz: vec2<f32>) -> f32 {
    return textureSampleLevel(overlay_tex, overlay_smp, xz / g.overlay.zw, 0.0).r;
}
@group(0) @binding(3) var shadow_map: texture_depth_2d_array;
@group(0) @binding(4) var shadow_cmp: sampler_comparison;
@group(0) @binding(5) var horizon_tex: texture_2d<f32>;
// Units' environment cube (reflections / ambient), FAF's BRDF lookup, and a
// wrapping linear sampler for them.
@group(0) @binding(6) var environment_cube: texture_cube<f32>;
@group(0) @binding(7) var brdf_lut: texture_2d<f32>;
// The map's `<aeon>` and `<seraphim>` environment cubes (its default one
// where it lists none): the techniques mesh.fx marks `string environment`.
@group(0) @binding(15) var environment_aeon: texture_cube<f32>;
@group(0) @binding(16) var environment_seraphim: texture_cube<f32>;
@group(0) @binding(8) var env_smp: sampler;
// The view army's fog of war (`render/scene.rs`): a level per intel cell
// (`vision::fog_level` x 85: 0 unexplored, 85 explored, 170 radar, 255
// visible).
@group(0) @binding(9) var fog_tex: texture_2d<f32>;

// Is world `xz` inside one of the side's vision circles (`vision.wesl`:
// the circles and their grid are bindings 12 to 14 of this group)?
fn in_vision(xz: vec2<f32>) -> bool {
    return in_vision_at(xz, g.vision, g.vision_dims);
}

// What fog of war leaves of the colour at world `xz` (gamma space, as the
// frame): 1 inside a vision circle; outside them moho's vision pass blends
// black at alpha 0.33 over the frame (`frame.fx` `VisionPS(0.33)`,
// MohoEngine.dll 0x103e5580), so 0.67, radar or not, with a hard edge per
// pixel; unexplored ground ('unexplored' games) black, bilinear between the
// intel grid's cell centres.
fn fog_factor(xz: vec2<f32>) -> f32 {
    if (g.fog.x < 0.5 || in_vision(xz)) { return 1.0; }
    let size = vec2<i32>(textureDimensions(fog_tex));
    let t = xz / g.fog.yz * vec2<f32>(size) - 0.5;
    let base = floor(t);
    let f = t - base;
    let top = size - 1;
    let a = clamp(vec2<i32>(base), vec2<i32>(0), top);
    let b = clamp(vec2<i32>(base) + 1, vec2<i32>(0), top);
    let v00 = fog_brightness(textureLoad(fog_tex, vec2<i32>(a.x, a.y), 0).r);
    let v10 = fog_brightness(textureLoad(fog_tex, vec2<i32>(b.x, a.y), 0).r);
    let v01 = fog_brightness(textureLoad(fog_tex, vec2<i32>(a.x, b.y), 0).r);
    let v11 = fog_brightness(textureLoad(fog_tex, vec2<i32>(b.x, b.y), 0).r);
    return mix(mix(v00, v10, f.x), mix(v01, v11, f.x), f.y);
}

// A fog level's brightness outside the vision circles: 0 unexplored, else
// 0.67 (explored, radar: no tint in moho's world view; a cell the grid has
// eyes on but no circle reaches, as moho's frame shows it).
fn fog_brightness(v: f32) -> f32 {
    if (v > 0.2) { return 0.67; }
    return 0.0;
}

// Sun shadow from the cascaded shadow map on a model at `world` (1 lit, 0
// shadowed): a normal offset and a depth bias against acne (a model casts
// into the map it reads).
fn sun_shadow(world: vec3<f32>, normal: vec3<f32>) -> f32 {
    return shadow_lookup(world, normal, 0.04, 0.0008);
}

// The same on the ground, unbiased: the terrain casts nothing into the map,
// so it can't shadow itself, and the biases only hid what stands low on it
// (a wreck's shadow, a unit's lowest parts).
fn sun_shadow_ground(world: vec3<f32>) -> f32 {
    return shadow_lookup(world, vec3<f32>(0.0), 0.0, 0.0);
}

// The cascade by view depth, `world` moved `offset` per cascade along
// `normal`, the depth less `bias`, 3x3 PCF.
fn shadow_lookup(world: vec3<f32>, normal: vec3<f32>, offset: f32, bias: f32) -> f32 {
    let count = i32(g.shadow.z);
    if (count == 0) { return 1.0; }
    let depth = dot(world - g.camera.xyz, g.forward.xyz);
    var c = 0;
    if (depth > g.shadow.x) { c = 1; }
    if (depth > g.shadow.y) { c = 2; }
    if (depth > g.shadow_reach.x) { return 1.0; }
    if (c >= count) { return 1.0; }
    let p = world + normal * (offset * f32(c + 1));
    let l = g.light_vp[c] * vec4<f32>(p, 1.0);
    let uv = vec2<f32>(l.x * 0.5 + 0.5, 0.5 - l.y * 0.5);
    if (uv.x <= 0.0 || uv.x >= 1.0 || uv.y <= 0.0 || uv.y >= 1.0 || l.z >= 1.0) { return 1.0; }
    let d = l.z - bias;
    let t = g.shadow.w;
    var sum = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            sum += textureSampleCompareLevel(shadow_map, shadow_cmp, uv + vec2<f32>(f32(x), f32(y)) * t, c, d);
        }
    }
    return sum / 9.0;
}

// The terrain's own shadow on the ground at `xz` (heightfield horizon map,
// computed at map load: the sun never moves). Bilinear between texel
// centres: a texel is a world unit or two, and read nearest (the overlay
// sampler) a small shadow showed as hard-edged blocks close up.
fn terrain_shadow(xz: vec2<f32>) -> f32 {
    if (g.horizon.z < 0.5) { return 1.0; }
    let size = vec2<i32>(textureDimensions(horizon_tex));
    let t = xz * g.horizon.xy * vec2<f32>(size) - 0.5;
    let base = floor(t);
    let f = t - base;
    let top = size - 1;
    let a = clamp(vec2<i32>(base), vec2<i32>(0), top);
    let b = clamp(vec2<i32>(base) + 1, vec2<i32>(0), top);
    let v00 = textureLoad(horizon_tex, vec2<i32>(a.x, a.y), 0).r;
    let v10 = textureLoad(horizon_tex, vec2<i32>(b.x, a.y), 0).r;
    let v01 = textureLoad(horizon_tex, vec2<i32>(a.x, b.y), 0).r;
    let v11 = textureLoad(horizon_tex, vec2<i32>(b.x, b.y), 0).r;
    return mix(mix(v00, v10, f.x), mix(v01, v11, f.x), f.y);
}
