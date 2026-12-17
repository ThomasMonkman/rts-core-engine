// Sun shadow casters (`render/shadows.rs`).
import package::vertex_motion::{STILL, UNDULATING, BLOATING, motion_world};
import package::mesh_data::{mesh_instance, bone_matrix};

// x of `params`: moho's shader `time` (game ticks the frame shows).
struct Light { vp: mat4x4<f32>, params: vec4<f32> };
@group(0) @binding(0) var<uniform> light: Light;
@group(1) @binding(0) var albedo_tex: texture_2d<f32>;
@group(1) @binding(2) var smp: sampler;

struct Out {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex fn vs_shadow(
    @location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32>, @location(3) bone: u32,
    @builtin(instance_index) instance: u32,
) -> Out {
    let inst = mesh_instance(instance);
    let m3 = inst.m3;
    let team = inst.team;
    let bones = inst.bones;
    var model = mat4x4<f32>(inst.m0, inst.m1, inst.m2, inst.m3);
    if (bones.x != 0xffffffffu) {
        model = model * bone_matrix(bones.x + bone);
    }
    // A Seraphim unit being built grows from a quarter size, and so does its
    // shadow (moho's `SeraphimBuildDepthVS`, the `SeraphimBuild` techniques'
    // depth technique; the UEF and Cybran ones cast at full size, the Aeon
    // ones not at all: `api::mesh::casts_shadow`).
    // `bones.z` marks it, `team.a` is the fraction complete.
    let p = pos * select(1.0, 0.25 + 0.75 * team.a, bones.z == 1u);
    var world = (model * vec4<f32>(p, 1.0)).xyz;
    if (bones.y != STILL) {
        // Swaying casters sway in their shadows (moho's `UndulatingDepthClip`
        // depth technique, which the bloating pods use too: their shadow
        // sways rather than swells).
        let motion = select(bones.y, UNDULATING, bones.y == BLOATING);
        world = motion_world(world, pos, motion, m3.xyz, light.params.x);
    }
    var o: Out;
    o.clip = light.vp * vec4<f32>(world, 1.0);
    o.uv = uv;
    return o;
}

// Foliage: cut out like the colour pass, from the full-size texture: the
// shadow map's texels are larger than the screen's, so the mip it would
// pick averages a tree's leaves below the cutoff and its shadow vanishes
// (most at a low Shadow Resolution).
@fragment fn fs_cutout(i: Out) {
    if (textureSampleLevel(albedo_tex, smp, i.uv, 0.0).a < 0.5) {
        discard;
    }
}
