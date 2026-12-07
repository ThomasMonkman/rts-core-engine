// The shader lab's numbers (`render/shader_lab.rs`, tests only): each
// pixel across the target is one case, a lighting function of `models.wesl`
// called with a known input and written out as floats. The test compares
// them with numbers worked by hand from the games' `mesh.fx`.
import package::models::{
    MeshOut, compute_light, compute_light_loud, map_range, logistic, fresnel, fresnel_rough, ndf, geometry_schlick,
    normal_mapped_team, insect_medium, aeon_medium, unit_falloff, mesh_glow,
    PS_NORMAL_MAPPED_TEAM, PS_INSECT, PS_AEON, PS_UNIT_FALLOFF, PS_PBR_UEF, PS_PBR_CYBRAN, PS_PBR_AEON,
};

// The surface the whole shaders are run on: at the origin facing up, with
// the instance's team colour. No texture frame: an 8-bit normal map can't
// hold a flat normal exactly (128 is a little over half), and without the
// frame its tilt is gone. The lab binds one-texel textures, so the texture
// coordinates don't matter.
fn surface(i: MeshOut) -> MeshOut {
    var m = i;
    m.world = vec3<f32>(0.0, 0.0, 0.0);
    m.normal = vec3<f32>(0.0, 1.0, 0.0);
    m.tangent = vec3<f32>(0.0);
    m.binormal = vec3<f32>(0.0);
    m.uv = vec2<f32>(0.5, 0.5);
    m.uv1 = vec2<f32>(0.5, 0.5);
    return m;
}

@fragment fn fs_lab(i: MeshOut) -> @location(0) vec4<f32> {
    let m = surface(i);
    switch u32(i.clip.x) {
        case 0u: { return vec4<f32>(compute_light(0.5, 1.0), 0.0); }
        case 1u: { return vec4<f32>(compute_light(-0.3, 1.0), 0.0); }
        case 2u: { return vec4<f32>(compute_light(1.0, 0.25), 0.0); }
        case 3u: { return vec4<f32>(compute_light_loud(0.5, 1.0), 0.0); }
        case 4u: { return vec4<f32>(map_range(0.25, 0.0, 0.5, 2.0, 6.0), logistic(0.5, 0.2, 3.0, 2.0, 1.5), geometry_schlick(0.6, 0.5), ndf(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.6, 0.8, 0.0), 0.5)); }
        case 5u: { return vec4<f32>(fresnel(0.5, vec3<f32>(0.04, 0.5, 1.0)), 0.0); }
        case 6u: { return vec4<f32>(fresnel_rough(0.5, vec3<f32>(0.04, 0.5, 0.9), 0.25), 0.0); }
        case 7u: { return vec4<f32>(normal_mapped_team(m), mesh_glow(m, PS_NORMAL_MAPPED_TEAM)); }
        case 8u: { return vec4<f32>(insect_medium(m), mesh_glow(m, PS_INSECT)); }
        case 9u: { return vec4<f32>(aeon_medium(m), mesh_glow(m, PS_AEON)); }
        case 10u: { return vec4<f32>(unit_falloff(m), mesh_glow(m, PS_UNIT_FALLOFF)); }
        case 11u: { return vec4<f32>(mesh_glow(m, PS_PBR_UEF), mesh_glow(m, PS_PBR_CYBRAN), mesh_glow(m, PS_PBR_AEON), 0.0); }
        default: { return vec4<f32>(0.0); }
    }
}
