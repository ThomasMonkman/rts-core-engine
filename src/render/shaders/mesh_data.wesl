// What a mesh's vertex shader reads per instance (group 2 of the models'
// and the shadow casters' pipelines; `render/frame_compute.rs` `MeshData`):
// the frame's compute passes made the lists (`mesh_compute.wesl`), a draw
// is a run of one of them, and the instance index names an entry: the
// entity's slot and the mesh asset drawn. The few instances the CPU
// authors (ghosts, the interface's meshes) are bound in the same form.
import package::table::{Instance, Asset, NONE, ASSET_WRECK, ASSET_CUTOUT, ASSET_EFFECT, ASSET_SCROLLS, ASSET_BUILD, ASSET_SHIELD, ASSET_TIMED, ASSET_MOTION_SHIFT, ASSET_STYLE_SHIFT};

// A bone's skinning matrix: three rows.
struct Bone {
    r0: vec4<f32>,
    r1: vec4<f32>,
    r2: vec4<f32>,
};

@group(2) @binding(0) var<storage, read> instances: array<Instance>;
// (instance, asset) per drawn instance.
@group(2) @binding(1) var<storage, read> visible: array<vec2<u32>>;
// The frame's bone matrices (`pose.wesl`).
@group(2) @binding(2) var<storage, read> palette: array<Bone>;
@group(2) @binding(3) var<storage, read> assets: array<Asset>;

// An instance as the vertex shaders take it.
struct MeshInstance {
    // The model matrix's columns.
    m0: vec4<f32>,
    m1: vec4<f32>,
    m2: vec4<f32>,
    m3: vec4<f32>,
    // rgb = team colour (negative: none, e.g. props), a = opacity; a build
    // technique's: the fraction complete; a shield's: its health.
    team: vec4<f32>,
    // x = wreck (0/1), y = alpha cutout (0/1), z = a lifetime in seconds
    // (the interface's timed meshes), w = effect overlay (0/1); a build
    // technique's: x = its `BuildShader`.
    params: vec4<f32>,
    // x = first palette entry (NONE: unskinned), y = `VertexMotion` (the
    // vertex shader's sway), z = 1 for a Seraphim build-in mesh (its shadow
    // grows with it), w = the army's band of the Seraphim falloff ramp
    // (NONE: none; the base game's `colorLookup`).
    bones: vec4<u32>,
    // x = the technique (`Shading`, or a mod's past them), yz = tread
    // scroll, w = the mesh's age in ticks.
    shading: vec4<f32>,
};

const SERAPHIM_BUILD: u32 = 5u;

fn mesh_instance(index: u32) -> MeshInstance {
    let entry = visible[index];
    let i = instances[entry.x];
    let asset = assets[entry.y];
    var o: MeshInstance;
    o.m0 = vec4<f32>(i.m0.x, i.m1.x, i.m2.x, 0.0);
    o.m1 = vec4<f32>(i.m0.y, i.m1.y, i.m2.y, 0.0);
    o.m2 = vec4<f32>(i.m0.z, i.m1.z, i.m2.z, 0.0);
    o.m3 = vec4<f32>(i.m0.w, i.m1.w, i.m2.w, 1.0);
    let style = (asset.flags >> ASSET_STYLE_SHIFT) & 0xfu;
    let grows = select(0u, 1u, style == SERAPHIM_BUILD);
    // The mesh's age, for the techniques that run on it.
    let age = select(0.0, i.misc.w, (asset.flags & ASSET_TIMED) != 0u);
    if ((asset.flags & ASSET_BUILD) != 0u) {
        // Build-in techniques read the fraction complete from `team.a`,
        // the technique from `params.x` and (the cube) the age.
        o.team = i.color;
        o.params = vec4<f32>(f32(style), 0.0, 0.0, 0.0);
        o.bones = vec4<u32>(i.bits.x, 0u, grows, 0u);
        o.shading = vec4<f32>(asset.shading, 0.0, 0.0, age);
    } else if ((asset.flags & ASSET_SHIELD) != 0u) {
        // Shields: `team.a` carries the health fraction.
        o.team = vec4<f32>(i.color.rgb, i.misc.z);
        o.params = vec4<f32>(0.0);
        o.bones = vec4<u32>(i.bits.x, 0u, 0u, 0u);
        o.shading = vec4<f32>(asset.shading, 0.0, 0.0, 0.0);
    } else {
        // (A unit under construction with no build technique: translucent.)
        o.team = vec4<f32>(i.color.rgb, select(1.0, 0.45, i.bits.z == 1u));
        o.params = vec4<f32>(f32((asset.flags & ASSET_WRECK) != 0u), f32((asset.flags & ASSET_CUTOUT) != 0u), bitcast<f32>(i.bits.w), f32((asset.flags & ASSET_EFFECT) != 0u));
        o.bones = vec4<u32>(i.bits.x, (asset.flags >> ASSET_MOTION_SHIFT) & 3u, 0u, i.bits.y);
        let scroll = select(vec2<f32>(0.0), i.misc.xy, (asset.flags & ASSET_SCROLLS) != 0u);
        o.shading = vec4<f32>(asset.technique, scroll, age);
    }
    return o;
}

// Palette entry `index` as a matrix.
fn bone_matrix(index: u32) -> mat4x4<f32> {
    let b = palette[index];
    return mat4x4<f32>(vec4<f32>(b.r0.x, b.r1.x, b.r2.x, 0.0), vec4<f32>(b.r0.y, b.r1.y, b.r2.y, 0.0), vec4<f32>(b.r0.z, b.r1.z, b.r2.z, 0.0), vec4<f32>(b.r0.w, b.r1.w, b.r2.w, 1.0));
}
