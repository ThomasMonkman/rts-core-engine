// Models (`render/models.rs`): FAF's `mesh.fx` ports, shields, build-in
// techniques, effect techniques.
import package::globals::{Globals, g, overlay_tex, overlay_smp, shadow_map, shadow_cmp, horizon_tex, environment_cube, environment_aeon, environment_seraphim, brdf_lut, env_smp, insect_lut, water_ramp, sun_shadow, terrain_shadow, frame_rgb, fog_factor};
import package::vertex_motion::{STILL, motion_local, motion_world};
import package::mod_techniques::mod_shade;
import package::mesh_data::{mesh_instance, bone_matrix};

@group(1) @binding(0) var albedo_tex: texture_2d<f32>;
@group(1) @binding(1) var spec_tex: texture_2d<f32>;
@group(1) @binding(2) var smp: sampler;
@group(1) @binding(3) var normals_tex: texture_2d<f32>;
// The LOD's `LookupName` (else `SecondaryName`) texture: moho's
// `lookupTexture` (phase shields).
@group(1) @binding(4) var lookup_tex: texture_2d<f32>;

struct MeshOut {
    // (Invariant: a shield's colour pass must land on exactly the depth
    // its `ShieldFill` wrote, `LessEqual`, through another pipeline.)
    @builtin(position) @invariant clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) team: vec4<f32>,
    @location(3) params: vec4<f32>,
    @location(4) world: vec3<f32>,
    @location(5) tangent: vec3<f32>,
    @location(6) binormal: vec3<f32>,
    @location(7) uv1: vec2<f32>,
    @location(8) shading: vec4<f32>,
    // The army's band of the Seraphim falloff ramp plus one (the
    // instance's `bones.w + 1`: 0 = none, as a vertex shader that doesn't
    // set it leaves it).
    @location(9) @interpolate(flat) ramp: u32,
};

@vertex fn vs_mesh(
    @location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32>, @location(3) bone: u32,
    @location(11) tangent: vec3<f32>, @location(12) binormal: vec3<f32>, @location(13) uv1: vec2<f32>,
    @builtin(instance_index) instance: u32,
) -> MeshOut {
    let inst = mesh_instance(instance);
    let m0 = inst.m0;
    let m1 = inst.m1;
    let m2 = inst.m2;
    let m3 = inst.m3;
    let team = inst.team;
    let params = inst.params;
    let bones = inst.bones;
    let shading = inst.shading;
    let motion = bones.y;
    if (motion == STILL) {
        return mesh_vertex(pos, normal, uv, bone, m0, m1, m2, m3, team, params, bones, tangent, binormal, uv1, shading);
    }
    // Trees sway, pods swell (FA's undulating / bloating vertex shaders).
    let time = g.params.z * 10.0;
    var o = mesh_vertex(motion_local(pos, motion, m3.xyz, time), normal, uv, bone, m0, m1, m2, m3, team, params, bones, tangent, binormal, uv1, shading);
    o.world = motion_world(o.world, pos, motion, m3.xyz, time);
    o.clip = g.view_proj * vec4<f32>(o.world, 1.0);
    return o;
}

fn mesh_vertex(
    pos: vec3<f32>, normal: vec3<f32>, uv: vec2<f32>, bone: u32,
    m0: vec4<f32>, m1: vec4<f32>, m2: vec4<f32>, m3: vec4<f32>,
    team: vec4<f32>, params: vec4<f32>, bones: vec4<u32>,
    tangent: vec3<f32>, binormal: vec3<f32>, uv1: vec2<f32>, shading: vec4<f32>,
) -> MeshOut {
    var model = mat4x4<f32>(m0, m1, m2, m3);
    if (bones.x != 0xffffffffu) {
        model = model * bone_matrix(bones.x + bone);
    }
    var o: MeshOut;
    var local = pos;
    var fade = 0.0;
    if (shading.x == 55.0) {
        // `SonanceFadeVS`: the draw scale's whole part is how far the mote
        // is still faded out, in tenths; its fraction the mote's size.
        let scale = length(m0.xyz);
        let size = fract(scale);
        fade = clamp(1.0 - 0.1 * (scale - size), 0.0, 1.0);
        local = pos * (size / max(scale, 1e-6));
    }
    // The game's vertex shaders pass the normal, tangent and binormal all
    // turned by the world matrix, its scale left in, and `ComputeNormal`
    // normalises only their sum: one scale for all three. The normal is
    // normalised here, so the tangent and binormal are divided by the same
    // length (else a unit's draw scale, 0.05 for a T1 tank, a shield's
    // size for its bubble, weakens or swamps the normal map).
    let turned = (model * vec4<f32>(normal, 0.0)).xyz;
    let frame = 1.0 / max(length(turned), 1e-12);
    o.normal = turned * frame;
    o.tangent = (model * vec4<f32>(tangent, 0.0)).xyz * frame;
    o.binormal = (model * vec4<f32>(binormal, 0.0)).xyz * frame;
    o.world = (model * vec4<f32>(local, 1.0)).xyz;
    if (params.x > 0.5) {
        o.world = crumple(o.world, m3.xyz);
    }
    o.shading = shading;
    if (shading.x == 55.0) {
        o.shading.y = fade;
    }
    // Wrecks scroll their noise by a per-wreck amount (FA's `material.x`).
    if (params.x > 0.5) {
        o.shading.z = length(m3.xyz);
    }
    o.clip = g.view_proj * vec4<f32>(o.world, 1.0);
    // Tread scrolling (FA `mesh.fx` `ComputeScrolledTexcoord`): the two
    // bands at the top of V shift U by the instance's two scroll values
    // (`shading.y` / `shading.z`, zero for meshes without `Scrolling`).
    var shift = 0.0;
    if (params.x < 0.5) {
        if (uv.y > 0.95) {
            shift = shading.y;
        } else if (uv.y > 0.90) {
            shift = shading.z;
        }
    }
    o.uv = uv + vec2<f32>(shift, 0.0);
    o.uv1 = uv1 + vec2<f32>(shift, 0.0);
    o.team = team;
    o.params = params;
    o.ramp = bones.w + 1u;
    return o;
}

// `WreckageVS_HighFidelity`: wrecks crumple, each world vertex pushed by
// sines of its distance from the world origin, phased by the instance's
// translation. (FA's `float s = nvert * 0.15` keeps the x component.)
fn crumple(world: vec3<f32>, translation: vec3<f32>) -> vec3<f32> {
    let nvert = normalize(world);
    let s = nvert.x * 0.15;
    let r = length(world);
    let phi = fract(0.01 * length(translation));
    return world + vec3<f32>(sin(14.5 * r * nvert.z + phi), cos(10.8 * r * nvert.x + phi), sin(20.5 * r * nvert.y + phi)) * s;
}

// ---- FAF's mesh.fx lighting (gamma space, as D3D9 FA ran it) -----------
// Albedo textures sample as sRGB (linear); FAF's maths wants the raw
// texture values, and its result is converted back for the sRGB target.

const PI: f32 = 3.14159265359;

// A colour sampled from an sRGB texture, back as the texture holds it:
// sRGB's own encoding, so the value is the stored one. (A plain 2.2 power
// isn't its inverse: it gave a stored 0.1 back as 0.123 and 0.2 as 0.213,
// so dark albedos drew too light.)
fn to_gamma(c: vec3<f32>) -> vec3<f32> {
    let l = max(c, vec3<f32>(0.0));
    return select(1.055 * pow(l, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055), l * 12.92, l <= vec3<f32>(0.0031308));
}

// (FAF's results are gamma-space colour, as the frame holds it.)
fn to_target_rgb(c: vec3<f32>) -> vec3<f32> {
    return clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn sun_dir() -> vec3<f32> {
    return -g.light_dir.xyz;
}

// The environment cubes are read with the world direction unchanged, as
// `texCUBE` does in the game: wgpu's face selection is D3D's and our world
// axes are the game's (checked by drawing an Aeon shield's smooth-normal
// reflection in the real game, `probe_gfx_wsA`).
fn cube_dir(d: vec3<f32>) -> vec3<f32> {
    return d;
}

// Which of the map's environment cubes this mesh reflects (`techniques::Env`:
// 0 its default, 1 `<aeon>`, 2 `<seraphim>`), as its technique's
// `string environment` in mesh.fx says; set by `fs_mesh`.
var<private> env_kind: u32;

// FAF picks mips as if cube faces were 256 texels (`texCUBEgrad`).
fn environment(d: vec3<f32>, lod: f32) -> vec3<f32> {
    let level = max(lod + g.ambience.w, 0.0);
    switch env_kind {
        case 1u: { return textureSampleLevel(environment_aeon, env_smp, cube_dir(d), level).rgb; }
        case 2u: { return textureSampleLevel(environment_seraphim, env_smp, cube_dir(d), level).rgb; }
        default: { return textureSampleLevel(environment_cube, env_smp, cube_dir(d), level).rgb; }
    }
}

// `ComputeNormal`: x from green, y from alpha, onto (binormal, tangent, normal).
// z is `sqrt(1 - x^2 - y^2)` as the game's compiled shaders take it: `rsq`
// then `rcp`, and D3D9's `rsq` reads the absolute value, so past the unit
// circle z grows again rather than stopping at 0. (The UEF shield's
// secondary texture lies past it everywhere: measured in the real game,
// its colour pass came out 0.2 brighter than with z clamped to 0.)
fn compute_normal(i: MeshOut) -> vec3<f32> {
    let t = textureSample(normals_tex, smp, i.uv1);
    let x = 2.0 * t.g - 1.0;
    let y = 2.0 * t.a - 1.0;
    let z = sqrt(abs(1.0 - x * x - y * y));
    return normalize(x * i.binormal + y * i.tangent + z * i.normal);
}

fn shadow_at(i: MeshOut) -> f32 {
    return sun_shadow(i.world, normalize(i.normal)) * terrain_shadow(i.world.xz);
}

// Whether the base game's look is drawn (LOUD's too: its `mesh.fx` keeps
// the base game's shaders beside its own). Where the base game's and FAF's `mesh.fx` have the same
// pixel shader with a line changed, the line is chosen by this.
fn classic_look() -> bool {
    return u32(g.graphics.y + 0.5) != 1u;
}

// The view direction as the look's vertex shaders give the pixel shaders
// theirs (`viewDirection`, which they all use negated). FAF's: from the
// vertex to the camera. The base game's, and LOUD's: the vertex's place on
// screen (x and y across the view, z its depth) normalised and turned into
// the world (`normalize(position.xyz / position.w)` through `viewMatrix`),
// which points roughly from the camera to the vertex: the other way round.
// The same pixel shader then reflects the environment the other way and
// shows the sun's highlight only where FAF's would hide it, so the base
// game's metal reads matte from above where FAF's Medium has a sheen.
// (The depth turns in against the camera's forward: moho's view space
// looks down -z. Checked against the real game: with it the base game's
// Seraphim units are its dark steel with yellow trim; the other way they
// are black.)
fn view_direction(world: vec3<f32>) -> vec3<f32> {
    if (!classic_look()) {
        return normalize(g.camera.xyz - world);
    }
    let clip = g.view_proj * vec4<f32>(world, 1.0);
    let screen = normalize(clip.xyz / clip.w);
    let forward = normalize(g.forward.xyz);
    let right = normalize(cross(forward, vec3<f32>(0.0, 1.0, 0.0)));
    let up = cross(right, forward);
    return screen.x * right + screen.y * up - screen.z * forward;
}

// `ComputeLight`: sun + ambient, the absence of light filled with the
// shadow colour.
fn compute_light(ndl: f32, attenuation: f32) -> vec3<f32> {
    let light = g.sun_color.rgb * clamp(ndl, 0.0, 1.0) * attenuation + g.ambience.rgb;
    return g.sun_color.w * light + (vec3<f32>(1.0) - light) * g.shadow_fill.rgb;
}

fn map_range(v: f32, a0: f32, a1: f32, b0: f32, b1: f32) -> f32 {
    return (v - a0) / (a1 - a0) * (b1 - b0) + b0;
}

fn logistic(x: f32, x0: f32, k: f32, l: f32, m: f32) -> f32 {
    return l / (1.0 + pow(2.71828, -k * (m * x - x0)));
}

fn fresnel(c: f32, f0: vec3<f32>) -> vec3<f32> {
    return f0 + (vec3<f32>(1.0) - f0) * pow(1.0 - c, 5.0);
}

fn fresnel_rough(c: f32, f0: vec3<f32>, r: f32) -> vec3<f32> {
    return f0 + (max(vec3<f32>(1.0 - r), f0) - f0) * pow(clamp(1.0 - c, 0.0, 1.0), 5.0);
}

fn ndf(n: vec3<f32>, h: vec3<f32>, r: f32) -> f32 {
    let a2 = r * r;
    let nh = max(dot(n, h), 0.0);
    let d = nh * nh * (a2 - 1.0) + 1.0;
    return a2 / (PI * d * d);
}

fn geometry_schlick(nv: f32, r: f32) -> f32 {
    let k = (r + 1.0) * (r + 1.0) / 8.0;
    return nv / (nv * (1.0 - k) + k);
}

// FAF's `PBR()`: Cook-Torrance sun light plus the environment cube.
fn pbr(i: MeshOut, albedo: vec3<f32>, metallic: f32, roughness: f32, n: vec3<f32>, facing: f32, ao: f32) -> vec3<f32> {
    let v = view_direction(i.world);
    let r = reflect(-v, n);
    var env_reflection = environment(r, roughness * 10.0);
    var env_irradiance = environment(n, 5.0);
    var brdf = textureSampleLevel(brdf_lut, env_smp, vec2<f32>(dot(n, v), 1.0 - roughness), 0.0).rg;
    brdf.y = brdf.y * 0.5;
    let f0 = mix(vec3<f32>(facing), albedo, metallic);
    let l = sun_dir();
    let h = normalize(v + l);
    let ndl = max(dot(n, l), 0.0);
    let ndv = abs(dot(n, v)) + 0.001;
    let shadow = shadow_at(i);
    let sun = g.sun_color.rgb * g.sun_color.w * shadow;
    let f = fresnel(max(dot(h, v), 0.0), f0);
    let geom = geometry_schlick(ndv, roughness) * geometry_schlick(ndl, roughness);
    let reflected = PI * ndf(n, h, roughness) * geom * f / (4.0 * ndv * ndl + 0.0001);
    let kd = (vec3<f32>(1.0) - f) * (1.0 - metallic);
    var color = (kd * albedo + reflected) * sun * ndl;
    let ks = fresnel_rough(ndv, f0, roughness);
    let kd2 = (vec3<f32>(1.0) - ks) * (1.0 - metallic);
    let shadow_color = (vec3<f32>(1.0) - (g.sun_color.rgb * shadow * ndl + g.ambience.rgb)) * g.shadow_fill.rgb;
    let ambient = g.ambience.rgb * g.sun_color.w + shadow_color;
    var correction = clamp((ambient.r + ambient.g + ambient.b) / 3.0, 0.0, 1.0);
    correction = mix(correction, 1.0, shadow * ndl);
    env_irradiance = env_irradiance * correction + ambient * 0.5;
    env_reflection = env_reflection * correction + ambient * 0.15;
    color += (kd2 * env_irradiance * albedo + env_reflection * (ks * brdf.x + brdf.y)) * ao;
    return color;
}

// FAF's `ApplyWaterColor`: what's under the water's surface takes the
// water's colour with depth, as the terrain under it does (the base game
// and LOUD have none). `emission` is the light the surface gives off
// itself: on a map with advanced water it's absorbed on the way out only.
fn water_color(i: MeshOut, color: vec3<f32>, emission: vec3<f32>) -> vec3<f32> {
    if (g.graphics.y != 1.0 || g.water.x <= 0.0) {
        return color + emission;
    }
    let depth = i.world.y - g.water.x;
    let span = max(g.water.x - g.water.y, 1e-4);
    if (g.water.w > 0.5) {
        let scaled = clamp(-depth / span, 0.0, 1.0);
        let one_over_cos = 1.0 / max(view_direction(i.world).y, 0.0001);
        let into = exp(-scaled * 2.0);
        let out = exp(-scaled * one_over_cos);
        let absorption = 1.0 - into * out;
        let c = (color * into + emission) * out;
        let ramp = textureSampleLevel(water_ramp, env_smp, vec2<f32>(absorption, 0.5), 0.0);
        return mix(c, ramp.rgb, absorption);
    }
    let ramp = textureSampleLevel(water_ramp, env_smp, vec2<f32>(-depth / span, 0.5), 0.0);
    return mix(color + emission, ramp.rgb, ramp.a);
}

fn team_of(i: MeshOut) -> vec3<f32> {
    return max(i.team.rgb, vec3<f32>(0.0));
}

fn team_factor(i: MeshOut) -> f32 {
    return select(1.0, 0.0, i.team.r < 0.0);
}

// `PBR_UEF`.
fn pbr_uef(i: MeshOut) -> vec3<f32> {
    return pbr_uef_team(i, team_factor(i));
}

// `PBR_UEF` with its `teamColorFactor` (the build technique ramps it).
fn pbr_uef_team(i: MeshOut, team_color_factor: f32) -> vec3<f32> {
    let n = compute_normal(i);
    var albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    let s = textureSample(spec_tex, smp, i.uv);
    let ao = 0.5 + logistic(length(albedo) / sqrt(3.0), 0.1, 40.0, 0.5, 2.0);
    let teamcolor = min(pow(s.a * 1.1, 0.6), 1.0);
    let metallic = max(1.0 - teamcolor * 2.2, 0.0);
    albedo = mix(albedo, albedo * 1.9, metallic);
    albedo = mix(albedo, team_of(i) * 0.6, team_color_factor * teamcolor);
    let cockpit = clamp((s.r - 0.65) * 3.0, 0.0, 1.0);
    albedo += vec3<f32>(cockpit);
    var roughness = s.g * 0.6 + 0.35 + clamp(pow(s.a * 3.7, 0.6), 0.0, 1.0) * 0.3;
    roughness = clamp(1.0 - (roughness + cockpit - s.b * 3.0), 0.0, 1.0);
    let color = pbr(i, albedo, metallic, roughness, n, 0.04, ao);
    return water_color(i, color, s.b * 0.8 * albedo);
}

// `PBR_Aeon`.
fn pbr_aeon(i: MeshOut) -> vec3<f32> {
    return pbr_aeon_team(i, team_factor(i));
}

// `PBR_Aeon` with its `teamColorFactor` (the build technique ramps it).
fn pbr_aeon_team(i: MeshOut, team_color_factor: f32) -> vec3<f32> {
    let n = compute_normal(i);
    var albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    var s = textureSample(spec_tex, smp, i.uv);
    let full_team = clamp(s.a * 2.5, 0.0, 1.0);
    var metallic = 0.0;
    if (s.r < 0.4) {
        metallic = clamp(map_range(s.r, 0.2267, 0.3643, 0.0, 1.0), 0.0, 1.0);
    } else {
        metallic = min(max(map_range(s.r, 0.4129, 0.5384, 1.0, 0.0), 0.3), 1.0);
    }
    metallic = clamp(metallic - full_team, 0.0, 1.0);
    if (s.g < 0.45) {
        s.g = 0.022 * (exp(6.0 * s.g) - 1.0) + 0.023 + s.a * 0.2;
    } else {
        s.g = 0.762 * s.g - 0.014;
    }
    let border = clamp(map_range(s.a, 0.54, 0.6, 0.0, 1.0), 0.0, 1.0);
    let dark = clamp(clamp(map_range(s.r, 0.3, 0.44, 1.0, 0.0), 0.0, 1.0) - length(albedo), 0.0, 1.0);
    let roughness = clamp(mix(s.g, 0.03, border) + dark, 0.0, 1.0);
    albedo = albedo * (s.r + 0.3) * 1.25;
    albedo = pow(max(albedo, vec3<f32>(0.0)), vec3<f32>(1.0 - metallic * 0.95));
    albedo = mix(albedo, team_of(i) * s.a * 0.4, team_color_factor * full_team);
    var facing = mix(0.08, 0.0, dark);
    facing = mix(facing, 0.04, full_team);
    let color = pbr(i, albedo, metallic, roughness, n, facing, 1.0);
    return water_color(i, color, vec3<f32>(s.b) + s.a * team_of(i) * 0.5);
}

// `PBR_Cybran`.
fn pbr_cybran(i: MeshOut) -> vec3<f32> {
    return pbr_cybran_team(i, team_factor(i));
}

// `PBR_Cybran` with its `teamColorFactor` (the build technique ramps it).
fn pbr_cybran_team(i: MeshOut, team_color_factor: f32) -> vec3<f32> {
    let n = compute_normal(i);
    var albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    let s = textureSample(spec_tex, smp, i.uv);
    let metallic = clamp(s.r + clamp(s.g - 0.1, 0.0, 1.0) * 0.87 - s.a * 2.2, 0.0, 1.0);
    let roughness = mix(0.8 * (1.0 - s.g), mix(0.5, 0.25, s.g), metallic);
    albedo += vec3<f32>(s.r * 0.1);
    albedo = min(mix(albedo, albedo * 2.3, pow(metallic, 2.5)), vec3<f32>(0.9));
    albedo = mix(albedo, team_of(i), team_color_factor * s.a);
    let color = pbr(i, albedo, metallic, roughness, n, 0.04, 1.0);
    let emission = pow(max(s.b - 0.04, 0.0), 0.5);
    return water_color(i, color, emission * albedo);
}

// `PBR_Seraphim` (albedo alpha is the team colour mask).
fn pbr_seraphim(i: MeshOut) -> vec3<f32> {
    let n = compute_normal(i);
    let raw = textureSample(albedo_tex, smp, i.uv);
    var albedo = vec4<f32>(to_gamma(raw.rgb), raw.a);
    let s = textureSample(spec_tex, smp, i.uv);
    var ndv = clamp(dot(view_direction(i.world), n), 0.0, 1.0);
    ndv = 2.0 * pow(ndv, 6.0) - 2.0 * ndv + 1.5;
    let team = ndv * team_of(i);
    let whiteness = clamp(albedo.rgb - vec3<f32>(0.4), vec3<f32>(0.0), vec3<f32>(1.0));
    var rgb = (albedo.bbg + vec3<f32>(0.4, 0.43, 0.47)) * 0.8;
    let mask = albedo.a * team_factor(i);
    rgb = mix(rgb, team, mask);
    let roughness = clamp((1.0 - pow(s.g, 0.5) + 0.3) * 0.7, 0.0, 1.0);
    var color = pbr(i, rgb, 1.0, roughness, n, 0.04, 1.0);
    color = mix(color, team * 0.5, clamp(mask - 0.2, 0.0, 1.0));
    let emission = vec3<f32>(clamp(s.b - 0.1, 0.0, 1.0)) + team * mask + whiteness * 1.5;
    let glow_mask = clamp(clamp(s.b * 2.0, 0.0, 1.0) - mask, 0.0, 1.0);
    color = mix(color, vec3<f32>(s.b * 2.0), glow_mask);
    return water_color(i, color, emission * rgb);
}

// `PBR_AeonCZARPS` (without the secondary scrolling glow).
fn pbr_czar(i: MeshOut) -> vec3<f32> {
    let n = compute_normal(i);
    let raw = textureSample(albedo_tex, smp, i.uv);
    var albedo = to_gamma(raw.rgb);
    var s = textureSample(spec_tex, smp, i.uv);
    let metallic = clamp((s.r - 0.02) * 4.0 - s.a * 5.0, 0.0, 1.0);
    albedo = albedo * (1.0 + metallic);
    let x = albedo.r;
    albedo = (pow(x, 3.0) - 3.0 * pow(x, 2.0) + 3.0 * x) * albedo;
    albedo = mix(albedo, team_of(i) * 0.8, s.a * team_factor(i));
    if (s.g < 0.45) {
        s.g = 0.022 * (exp(6.0 * s.g) - 1.0) + 0.023 + s.a * 0.2;
    } else {
        s.g = 0.762 * s.g - 0.014;
    }
    let border = clamp(map_range(s.a, 0.54, 0.6, 0.0, 1.0), 0.0, 1.0);
    var dark = 0.0;
    if (s.r < 0.18) {
        dark = clamp(0.7 - pow(s.r, 0.6), 0.0, 1.0);
    }
    let roughness = max(mix(s.g, 0.03, border), dark);
    var facing = mix(0.08, 0.0, dark);
    facing = mix(facing, 0.04, clamp(s.a * 3.0, 0.0, 1.0));
    let color = pbr(i, albedo, metallic, roughness, n, facing, 1.0);
    return water_color(i, color, (s.b + pow(s.a, 2.0) * 0.13) * albedo);
}

// `VertexNormalPS_HighFidelity` (props: vertex colour white).
fn vertex_normal(i: MeshOut) -> vec3<f32> {
    let albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    return albedo * compute_light(dot(sun_dir(), normalize(i.normal)), shadow_at(i));
}

// `ClutterPS` (ground clutter, kelp): the albedo lit by the normal map,
// unshadowed.
fn clutter(i: MeshOut) -> vec3<f32> {
    let albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    return albedo * compute_light(dot(sun_dir(), compute_normal(i)), 1.0);
}

// `NormalMappedPS` (trees, props; no team colour: `albedo * white`).
fn normal_mapped(i: MeshOut) -> vec3<f32> {
    let n = compute_normal(i);
    let albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    let s = textureSample(spec_tex, smp, i.uv);
    let v = view_direction(i.world);
    let env = environment(reflect(-v, n), 0.0);
    let phong = clamp(dot(reflect(sun_dir(), n), -v), 0.0, 1.0);
    let additive = vec3<f32>(0.6, 0.8, 0.9) * pow(phong, 2.0) * s.g;
    let multiplicative = 2.0 * env * s.r;
    let light = compute_light(dot(sun_dir(), n), shadow_at(i));
    return albedo * (2.0 * s.b + light + multiplicative) + additive;
}

// ---- FAF's Medium Fidelity techniques (graphics_Fidelity 1): the
// pre-PBR unit shaders. (Props and trees draw as at High.)

// `NormalMappedPS(maskAlbedo, glow)`: `Unit` (UEF), `PhaseShield`.
fn normal_mapped_team(i: MeshOut) -> vec3<f32> {
    let n = compute_normal(i);
    let s = textureSample(spec_tex, smp, i.uv);
    let albedo = mix(to_gamma(textureSample(albedo_tex, smp, i.uv).rgb), team_of(i), s.a * team_factor(i));
    let v = view_direction(i.world);
    let env = environment(reflect(-v, n), 0.0);
    let phong = clamp(dot(reflect(sun_dir(), n), -v), 0.0, 1.0);
    let additive = vec3<f32>(0.6, 0.8, 0.9) * pow(phong, 2.0) * s.g;
    let light = compute_light(dot(sun_dir(), n), shadow_at(i));
    return albedo * (2.0 * s.b + light + 2.0 * env * s.r) + additive;
}

// `NormalMappedInsectPS` (Cybran): highlights from the insect lookup.
fn insect_medium(i: MeshOut) -> vec3<f32> {
    let n = compute_normal(i);
    let s = textureSample(spec_tex, smp, i.uv);
    let albedo = mix(to_gamma(textureSample(albedo_tex, smp, i.uv).rgb), team_of(i), s.a * team_factor(i));
    let v = view_direction(i.world);
    let env = environment(reflect(-v, n), 0.0);
    let ndl = dot(sun_dir(), n);
    let aniso = textureSampleLevel(insect_lut, env_smp, clamp(vec2<f32>(dot(reflect(sun_dir(), n), -v), ndl), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
    // (FAF cut the base game's reflection to a tenth.)
    let additive = (aniso.rgb * s.g + select(0.05, 0.5, classic_look()) * s.r * env) * (1.0 - s.a);
    var light = 2.0 * g.sun_color.rgb * clamp(ndl, 0.0, 1.0) * shadow_at(i) + g.ambience.rgb;
    light = g.sun_color.w * light + (vec3<f32>(1.0) - light) * g.shadow_fill.rgb;
    return albedo * (2.0 * s.b + light) + additive;
}

// `AeonPS` (Aeon, the CZAR).
fn aeon_medium(i: MeshOut) -> vec3<f32> {
    let n = compute_normal(i);
    let s = textureSample(spec_tex, smp, i.uv);
    let albedo = mix(to_gamma(textureSample(albedo_tex, smp, i.uv).rgb), team_of(i), s.a * team_factor(i));
    let v = view_direction(i.world);
    let env = environment(reflect(-v, n), 0.0);
    let phong = clamp(dot(reflect(sun_dir(), n), -v), 0.0, 1.0);
    let additive = vec3<f32>(0.8, 0.85, 1.1) * pow(phong, 3.0) * s.g;
    var light = g.sun_color.rgb * clamp(dot(sun_dir(), n), 0.0, 1.0) * shadow_at(i) + g.ambience.rgb;
    light = 0.6 * g.sun_color.w * light + (vec3<f32>(1.0) - light) * g.shadow_fill.rgb;
    return albedo * (2.0 * s.b + light + s.r * env) + additive;
}

// `UnitFalloffPS` (Seraphim): team colour by the view's falloff, the
// environment through the mesh's lookup ramp. (FAF leaves the sun out of
// it: its shadow term is 0.)
fn unit_falloff(i: MeshOut) -> vec3<f32> {
    let n = compute_normal(i);
    let raw = textureSample(albedo_tex, smp, i.uv);
    let diffuse = to_gamma(raw.rgb);
    let s = textureSample(spec_tex, smp, i.uv);
    let v = view_direction(i.world);
    var ndv = pow(1.0 - clamp(dot(v, n), 0.0, 1.0), 0.6);
    // The base game's ramp row is the engine's `colorLookup` for the army
    // (`UnitFalloffVS`): the band (16 rows of the ramp's 512) of the army's
    // colour in the lobby's list (`Armies::ramp_band`). The ramp's first
    // ten bands are colours (red, green, blue, ...) and the rest one
    // yellow, which an army whose colour isn't in the list shows (the last
    // row).
    let classic = classic_look();
    let row = select((f32(i.ramp - 1u) + 0.5) / 32.0, 1.0, i.ramp == 0u);
    // (Inside the edge texels: the sampler wraps, and at the edge would
    // blend the ramp's two ends, and its last row with its first.)
    let ramp = clamp(vec2<f32>(ndv, select(0.0, row, classic)), vec2<f32>(0.002), vec2<f32>(0.998));
    let falloff = textureSampleLevel(lookup_tex, smp, ramp, 0.0);
    let additive = vec3<f32>(0.5, 0.6, 0.7) * pow(clamp(dot(reflect(sun_dir(), n), -v), 0.0, 1.0), 9.0) * s.g;
    let env = environment(reflect(-v, n), 0.0) * s.r * falloff.a;
    let ambient = g.ambience.rgb;
    let light = ambient + (vec3<f32>(1.0) - ambient) * g.shadow_fill.rgb;
    if (classic) {
        // The base game's: the ramp's own colour where the albedo's alpha
        // marks it, not the army's (its Seraphim units show next to no
        // team colour).
        return diffuse * light + env + additive + falloff.rgb * raw.a;
    }
    ndv = 2.0 * pow(ndv, 6.0) - 2.0 * ndv + 1.5;
    return diffuse * light + env + additive + ndv * team_of(i) * raw.a * team_factor(i);
}

// ---- LOUD's High Fidelity unit shaders (its `mesh.fx`'s `_02` set): the
// base game's with the sun's highlight and the reflection scaled by the
// light, so shadowed metal doesn't shine, and an eighth of the albedo
// always showing.

// What the last `_02` shader adds to its glow (its highlight and
// reflection bloom a little): `mesh_glow` reads it after `mesh_colour`.
var<private> loud_glow: f32;

// `ComputeLight_02`: the light multiplier capped at 1, a tenth of the
// shadow fill (and of white) in the dark, the lot by 1.2.
fn compute_light_loud(ndl: f32, attenuation: f32) -> vec3<f32> {
    let light = g.sun_color.rgb * clamp(ndl, 0.0, 1.0) * attenuation + g.ambience.rgb;
    return (clamp(g.sun_color.w, 0.0, 1.0) * light + (vec3<f32>(0.1) - light * 0.1) * (g.shadow_fill.rgb + vec3<f32>(1.0))) * 1.2;
}

fn mean(c: vec3<f32>) -> f32 {
    return (c.r + c.g + c.b) / 3.0;
}

// `NormalMappedPS_02(maskAlbedo, glow)`: LOUD's UEF units. A tight
// highlight (power 12; the base game's is 2) and next to no emissive.
fn normal_mapped_team_loud(i: MeshOut) -> vec3<f32> {
    let n = compute_normal(i);
    let s = textureSample(spec_tex, smp, i.uv);
    let albedo = mix(to_gamma(textureSample(albedo_tex, smp, i.uv).rgb), team_of(i), s.a * team_factor(i));
    let v = view_direction(i.world);
    let env = environment(reflect(-v, n), 0.0);
    let light = compute_light_loud(dot(sun_dir(), n), shadow_at(i));
    let phong = clamp(dot(reflect(sun_dir(), n), -v), 0.0, 1.0);
    let additive = vec3<f32>(0.6, 0.8, 0.9) * pow(phong, 12.0) * s.g * light * 1.4;
    let multiplicative = env * s.r * light * 0.5;
    let emissive = 2.0 * s.b * 0.02;
    // (`alpha + phongAdditive * 0.13`: a float3 into a float, its red.)
    loud_glow = additive.r * 0.13;
    return albedo * 0.125 + vec3<f32>(emissive) + light * albedo + multiplicative + additive;
}

// `NormalMappedInsectPS_02`: LOUD's Cybran units. A Phong highlight where
// the base game reads the insect lookup; the reflection follows it.
fn insect_loud(i: MeshOut) -> vec3<f32> {
    let n = compute_normal(i);
    let s = textureSample(spec_tex, smp, i.uv);
    let albedo = mix(to_gamma(textureSample(albedo_tex, smp, i.uv).rgb), team_of(i), s.a * team_factor(i));
    let v = view_direction(i.world);
    let env = environment(reflect(-v, n), 0.0);
    let light = compute_light_loud(dot(sun_dir(), n), shadow_at(i)) * 1.2;
    let phong = clamp(dot(reflect(sun_dir(), n), -v), 0.0, 1.0);
    let additive = pow(phong, 3.0) * s.g * light * 0.5;
    let multiplicative = phong * env * s.r * light * 2.0;
    loud_glow = additive.r * 0.04;
    return albedo * 0.125 + vec3<f32>(2.0 * s.b) + light * albedo + additive + multiplicative;
}

// `AeonPS_02`: LOUD's Aeon units. The team colour is added on top, unlit,
// and the light leaves where it is (`(1 - specular.a)^8`).
fn aeon_loud(i: MeshOut) -> vec3<f32> {
    let n = compute_normal(i);
    let s = textureSample(spec_tex, smp, i.uv);
    let albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    let team = team_of(i) * team_factor(i);
    let v = view_direction(i.world);
    let env = environment(reflect(-v, n), 0.0);
    let light = compute_light_loud(dot(sun_dir(), n), shadow_at(i)) * 0.5 * pow(1.0 - s.a, 8.0);
    let phong = clamp(dot(reflect(sun_dir(), n), -v), 0.0, 1.0);
    let additive = vec3<f32>(0.8, 0.85, 1.1) * pow(phong, 5.0) * light * s.g * pow(1.0 - s.a * 0.5, 8.0) * 2.0;
    let multiplicative = s.r * light * env * (1.0 - s.a) * 1.2;
    loud_glow = pow(s.a * 1.5, 2.0) * 0.07 * (1.4 - mean(team)) + (mean(multiplicative) + mean(additive)) * 0.05;
    return albedo * 0.125 + vec3<f32>(2.0 * s.b) + light * albedo + additive + multiplicative + team * s.a;
}

// `UnitFalloffPS_02`: LOUD's Seraphim units. No lit albedo at all: the
// army's colour by the view's falloff where the albedo's alpha marks it
// (no ramp texture), a strong blue-tinted reflection, a highlight and the
// spec's blue as white.
fn unit_falloff_loud(i: MeshOut) -> vec3<f32> {
    let n = compute_normal(i);
    let raw = textureSample(albedo_tex, smp, i.uv);
    let diffuse = to_gamma(raw.rgb);
    let s = textureSample(spec_tex, smp, i.uv);
    let v = view_direction(i.world);
    let env = environment(reflect(-v, n), 0.0) * s.r;
    let ndv = pow(1.0 - clamp(dot(v, n), 0.0, 1.0), 0.6);
    var light = g.sun_color.rgb * clamp(dot(sun_dir(), n), 0.0, 1.0) * shadow_at(i) + g.ambience.rgb;
    light = light * (vec3<f32>(0.8) - light * 0.125) * (1.0 - raw.a) * 0.125;
    // (`float reflection = reflect(...)` keeps the vector's x, and `dot`
    // of that float with the view direction spreads it over all three:
    // read from the source, not checked in the game.)
    let reflection = reflect(sun_dir(), n).x;
    let amount = clamp(-reflection * (v.x + v.y + v.z), 0.0, 1.0);
    let additive = pow(amount, 30.0) * s.g * light * pow(diffuse * 5.0, vec3<f32>(2.0)) * 2.0;
    let dullness = pow(mean(diffuse) * 10.0, 0.3) * 2.0;
    let multiplicative = (light + vec3<f32>(0.03)) * s.r * (1.0 - dullness * 0.25) * env * (1.0 - raw.a * 0.5) * 15.0;
    // (Its blue twice, its green not at all: as written.)
    let reflected = vec3<f32>((multiplicative.r + multiplicative.b + multiplicative.b) / 3.0) * (vec3<f32>(0.5, 0.7, 0.9) + multiplicative);
    let team = team_of(i) * team_factor(i);
    let falloff = ndv * team * raw.a;
    loud_glow = pow(raw.a * 1.5, 2.0) * (1.0 - mean(team)) * 0.05 + (mean(multiplicative) + mean(additive)) * 0.07;
    return falloff * 2.0 + reflected + additive + vec3<f32>(s.b);
}

// ---- FAF's Low Fidelity techniques (graphics_Fidelity 0): vertex
// normals, no normal or environment maps.

// `ColorMaskPS_LowFidelity` (UEF, Cybran, Aeon units, metal).
fn color_mask_low(i: MeshOut) -> vec3<f32> {
    let s = textureSample(spec_tex, smp, i.uv);
    let albedo = mix(to_gamma(textureSample(albedo_tex, smp, i.uv).rgb), team_of(i), clamp(s.a, 0.0, 1.0) * team_factor(i));
    let light = compute_light(dot(sun_dir(), normalize(i.normal)), 1.0);
    return 2.0 * light * light * albedo;
}

// `VertexNormalPS_LowFidelity` (props, trees, glowing meshes).
fn vertex_normal_low(i: MeshOut) -> vec3<f32> {
    let light = compute_light(dot(sun_dir(), normalize(i.normal)), 1.0);
    return 2.0 * light * light * to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
}

// `LowFiUnitFalloffPS` (Seraphim).
fn unit_falloff_low(i: MeshOut) -> vec3<f32> {
    let albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    let s = textureSample(spec_tex, smp, i.uv);
    let diffuse = mix(team_of(i), s.g * s.r * (vec3<f32>(1.0) - albedo), s.g);
    let n = normalize(i.normal);
    let highlight = pow(clamp(dot(reflect(-view_direction(i.world), n), sun_dir()), 0.0, 1.0), 5.0);
    return diffuse * compute_light(dot(sun_dir(), n), 1.0) + vec3<f32>(highlight);
}

// `BlackenedLoFiPS` (burnt trees).
fn blackened_low(i: MeshOut) -> vec3<f32> {
    let c = dot(to_gamma(textureSample(albedo_tex, smp, i.uv).rgb), vec3<f32>(0.1));
    return vec3<f32>(c) * compute_light(dot(sun_dir(), normalize(i.normal)), 1.0);
}

// `WreckagePS_LowFidelity`.
fn wreckage_low(i: MeshOut) -> vec3<f32> {
    let albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    let s = textureSample(spec_tex, smp, i.uv * 10.0);
    return albedo * compute_light(dot(sun_dir(), normalize(i.normal)), 1.0) * (albedo + vec3<f32>(s.r + s.a)) * s.b * 5.5;
}

// `AeonBuildPuddleLoFiPS`.
fn aeon_build_puddle_low(i: MeshOut) -> vec3<f32> {
    let albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    return albedo + environment(reflect(-sun_dir(), normalize(i.normal)), 0.0) * 0.15;
}

// The tier of `mesh.fx` techniques drawn at the Fidelity option for the
// look (`techniques::tier`): the build-in shaders pick theirs by it.
fn mesh_tier() -> u32 {
    return u32(g.graphics.z + 0.5);
}

// The unit pass's pixel shaders, `techniques::Ps`'s values (a test keeps
// them the same). Which one a technique draws with is `mesh.fx`'s choice
// by look and Fidelity, made in `render/techniques.rs`.
const PS_NORMAL_MAPPED_TERRAIN: u32 = 0u;
const PS_PBR_UEF: u32 = 1u;
const PS_PBR_CYBRAN: u32 = 2u;
const PS_PBR_AEON: u32 = 3u;
const PS_PBR_SERAPHIM: u32 = 4u;
const PS_PBR_AEON_CZAR: u32 = 5u;
const PS_NORMAL_MAPPED_TEAM: u32 = 6u;
const PS_INSECT: u32 = 7u;
const PS_AEON: u32 = 8u;
const PS_UNIT_FALLOFF: u32 = 9u;
const PS_COLOR_MASK_LOW: u32 = 10u;
const PS_UNIT_FALLOFF_LOW: u32 = 11u;
const PS_VERTEX_NORMAL_LOW: u32 = 12u;
const PS_WRECKAGE_LOW: u32 = 13u;
const PS_BLACKENED_LOW: u32 = 14u;
const PS_AEON_BUILD_PUDDLE_LOW: u32 = 15u;
const PS_FLAT: u32 = 16u;
const PS_METAL: u32 = 17u;
const PS_VERTEX_NORMAL: u32 = 18u;
const PS_NORMAL_MAPPED: u32 = 19u;
const PS_NORMAL_MAPPED_GLOW: u32 = 20u;
const PS_WRECKAGE: u32 = 21u;
const PS_BLACKENED: u32 = 22u;
const PS_AEON_BUILD_PUDDLE_PBR: u32 = 23u;
const PS_AEON_BUILD_PUDDLE: u32 = 24u;
const PS_MAP_IMAGER: u32 = 25u;
const PS_CLUTTER: u32 = 26u;
const PS_NORMAL_MAPPED_TEAM_LOUD: u32 = 27u;
const PS_INSECT_LOUD: u32 = 28u;
const PS_AEON_LOUD: u32 = 29u;
const PS_UNIT_FALLOFF_LOUD: u32 = 30u;

// What technique `shading` draws with this frame (`Globals::mesh_ps`,
// `techniques::table`): its pixel shader in the low byte, its environment
// cube above it.
fn mesh_slot(shading: u32) -> u32 {
    return g.mesh_ps[shading / 4u][shading % 4u];
}

// The colour pixel shader `ps` gives.
fn mesh_colour(i: MeshOut, ps: u32) -> vec3<f32> {
    switch ps {
        case PS_PBR_UEF: { return pbr_uef(i); }
        case PS_PBR_CYBRAN: { return pbr_cybran(i); }
        case PS_PBR_AEON: { return pbr_aeon(i); }
        case PS_PBR_SERAPHIM: { return pbr_seraphim(i); }
        case PS_PBR_AEON_CZAR: { return pbr_czar(i); }
        case PS_NORMAL_MAPPED_TEAM: { return water_color(i, normal_mapped_team(i), vec3<f32>(0.0)); }
        case PS_INSECT: { return insect_medium(i); }
        case PS_AEON: { return aeon_medium(i); }
        case PS_UNIT_FALLOFF: { return unit_falloff(i); }
        case PS_COLOR_MASK_LOW: { return color_mask_low(i); }
        case PS_UNIT_FALLOFF_LOW: { return unit_falloff_low(i); }
        case PS_VERTEX_NORMAL_LOW: { return vertex_normal_low(i); }
        case PS_WRECKAGE_LOW: { return wreckage_low(i); }
        case PS_BLACKENED_LOW: { return blackened_low(i); }
        case PS_AEON_BUILD_PUDDLE_LOW: { return aeon_build_puddle_low(i); }
        case PS_FLAT: { return flat(i); }
        case PS_METAL: { return metal(i); }
        // (FAF's `VertexNormalPS_HighFidelity`, `NormalMappedPS`,
        // `WreckagePS` and `NormalMappedTerrainPS` end in `ApplyWaterColor`.)
        case PS_VERTEX_NORMAL: { return water_color(i, vertex_normal(i), vec3<f32>(0.0)); }
        case PS_NORMAL_MAPPED, PS_NORMAL_MAPPED_GLOW: { return water_color(i, normal_mapped(i), vec3<f32>(0.0)); }
        case PS_WRECKAGE: { return water_color(i, wreckage(i), vec3<f32>(0.0)); }
        case PS_BLACKENED: { return blackened(i); }
        case PS_AEON_BUILD_PUDDLE_PBR: { return aeon_build_puddle(i); }
        case PS_AEON_BUILD_PUDDLE: { return aeon_build_puddle_classic(i); }
        case PS_MAP_IMAGER: { return map_imager(i); }
        case PS_CLUTTER: { return clutter(i); }
        case PS_NORMAL_MAPPED_TEAM_LOUD: { return normal_mapped_team_loud(i); }
        case PS_INSECT_LOUD: { return insect_loud(i); }
        case PS_AEON_LOUD: { return aeon_loud(i); }
        case PS_UNIT_FALLOFF_LOUD: { return unit_falloff_loud(i); }
        default: { return water_color(i, normal_mapped_terrain(i), vec3<f32>(0.0)); }
    }
}

// `MapImagerPS0` (the border round the map): sun-shaded where the spec
// map's blue doesn't mask it, the albedo's alpha added as white.
fn map_imager(i: MeshOut) -> vec3<f32> {
    let n = compute_normal(i);
    let albedo = textureSample(albedo_tex, smp, i.uv);
    let mask = textureSample(spec_tex, smp, i.uv).b;
    let shade = mix(clamp(dot(sun_dir(), n), 0.0, 1.0), 1.0, mask);
    return shade * (to_gamma(albedo.rgb) + vec3<f32>(albedo.a)) + vec3<f32>(0.02);
}

// `BlackenedNormalMappedPS` (burnt trees): `NormalMappedPS` with the albedo
// crushed to a tenth of its sum and a tighter highlight.
fn blackened(i: MeshOut) -> vec3<f32> {
    let n = compute_normal(i);
    let raw = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    let albedo = vec3<f32>(dot(raw, vec3<f32>(0.1)));
    let s = textureSample(spec_tex, smp, i.uv);
    let v = view_direction(i.world);
    let env = environment(reflect(-v, n), 0.0);
    let phong = clamp(dot(reflect(sun_dir(), n), -v), 0.0, 1.0);
    let light = compute_light(dot(sun_dir(), n), shadow_at(i));
    return albedo * (2.0 * s.b + light + 2.0 * env * s.r) + vec3<f32>(pow(phong, 8.0) * s.g);
}

// `PBR_AeonBuildPuddlePS`: liquid metal, its texture drifting (FA moves it
// by `material.x`; here by time).
fn aeon_build_puddle(i: MeshOut) -> vec3<f32> {
    let t = fa_time();
    var j = i;
    j.uv = i.uv + vec2<f32>(-t * 0.002, t * 0.0042);
    j.uv1 = j.uv;
    let n = compute_normal(j);
    let albedo = to_gamma(textureSample(albedo_tex, smp, j.uv).rgb);
    let s = textureSample(spec_tex, smp, j.uv);
    return pbr(j, albedo, 1.0, s.g, n, 0.04, 1.0);
}

// `AeonBuildPuddlePS` (the base game's): the same drifting texture, lit
// with Phong and the environment cube.
fn aeon_build_puddle_classic(i: MeshOut) -> vec3<f32> {
    let t = fa_time();
    var j = i;
    j.uv = i.uv + vec2<f32>(-t * 0.002, t * 0.0042);
    j.uv1 = j.uv;
    let n = compute_normal(j);
    let albedo = to_gamma(textureSample(albedo_tex, smp, j.uv).rgb);
    let s = textureSample(spec_tex, smp, j.uv);
    let v = view_direction(i.world);
    let env = environment(reflect(-v, n), 0.0);
    let phong = clamp(dot(reflect(sun_dir(), n), -v), 0.0, 1.0);
    var light = g.sun_color.rgb * clamp(dot(sun_dir(), n), 0.0, 1.0) * shadow_at(i) + g.ambience.rgb;
    light = 0.6 * g.sun_color.w * light + (vec3<f32>(1.0) - light) * g.shadow_fill.rgb;
    // (`glowMultiplier` is 2.)
    return albedo * (2.0 * s.b + light + s.r * env) + vec3<f32>(pow(phong, 8.0) * s.g);
}

// `NormalMappedTerrainPS` (rocks).
fn normal_mapped_terrain(i: MeshOut) -> vec3<f32> {
    let n = compute_normal(i);
    let albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    // (FAF added the shadow: the base game's rocks take none.)
    let shadow = select(shadow_at(i), 1.0, classic_look());
    return compute_light(dot(sun_dir(), n), shadow) * albedo;
}

// `WreckagePS`: the albedo lit without shadows, crunched by the noise
// texture (the LOD's specular slot) scrolled per wreck.
fn wreckage(i: MeshOut) -> vec3<f32> {
    let n = compute_normal(i);
    let albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    let shift = fract(0.01 * i.shading.z);
    let s = textureSample(spec_tex, smp, (i.uv + vec2<f32>(shift, -shift)) * 5.15);
    var color = albedo * compute_light(dot(sun_dir(), n), 1.0);
    if (s.g < 0.22) {
        color = color * (albedo + vec3<f32>(s.r + s.a)) * s.b * 2.5;
    } else {
        color = color * s.b * 2.0;
    }
    return color;
}

// `glowMinimum`: what every lit mesh writes at least (the water shader
// reads below it as water in FA).
const GLOW_MINIMUM: f32 = 0.01;

// The scene pass's targets: the frame, and the glow the bloom blurs (FA's
// frame alpha).
struct SceneOut {
    @location(0) color: vec4<f32>,
    @location(1) glow: vec4<f32>,
};

fn scene_out(color: vec4<f32>, glow: f32) -> SceneOut {
    var o: SceneOut;
    o.color = color;
    // The water's reflection pass (`mesh.fx`'s `mirrored ? 0.5 : ...`): the
    // alpha is the water's mask of what it reflects.
    if (g.water.z > 0.5) {
        o.color.a = 0.5;
    }
    o.glow = vec4<f32>(glow, 0.0, 0.0, glow);
    return o;
}

// Fog of war over a mesh at world `xz`, as moho's vision pass darkens the
// whole frame outside vision (remembered structures, units on the edge).
fn fogged(o: SceneOut, xz: vec2<f32>) -> SceneOut {
    let f = fog_factor(xz);
    var out = o;
    out.color = vec4<f32>(o.color.rgb * f, o.color.a);
    out.glow = o.glow * f;
    return out;
}

// `FlatPS`: the albedo, unlit.
fn flat(i: MeshOut) -> vec3<f32> {
    return to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
}

// `NormalMappedMetalPS`: team-masked albedo, the anisotropic lookup's
// highlight plus half the environment by specular red.
fn metal(i: MeshOut) -> vec3<f32> {
    let n = compute_normal(i);
    var albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    let s = textureSample(spec_tex, smp, i.uv);
    let v = view_direction(i.world);
    let env = environment(reflect(-v, n), 0.0);
    let ndl = dot(sun_dir(), n);
    let aniso = textureSampleLevel(brdf_lut, env_smp, clamp(vec2<f32>(dot(reflect(sun_dir(), n), -v), ndl), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
    albedo = mix(albedo, team_of(i), team_factor(i) * s.a);
    let phong = aniso.rgb * s.g + 0.5 * s.r * env;
    let light = compute_light(ndl, shadow_at(i));
    return albedo * (2.0 * s.b + light) + phong;
}

// The alpha pixel shader `ps` writes: its glow. (The base game's unit
// shaders glow by the spec's blue; the Low ones write the minimum.)
fn mesh_glow(i: MeshOut, ps: u32) -> f32 {
    let s = textureSample(spec_tex, smp, i.uv);
    switch ps {
        // `PBR_UEF`: emission = specular.b * 0.8.
        case PS_PBR_UEF: { return s.b * 0.8 + GLOW_MINIMUM; }
        case PS_PBR_CYBRAN: { return min(pow(max(s.b - 0.04, 0.0), 0.5) + GLOW_MINIMUM, 0.3); }
        case PS_PBR_AEON: { return s.b + GLOW_MINIMUM + s.a * 0.13; }
        case PS_PBR_SERAPHIM: {
            let albedo = textureSample(albedo_tex, smp, i.uv);
            let team = team_of(i);
            let team_glow = albedo.a * team_factor(i) * (1.0 - (team.r + team.g + team.b) / 3.0) * 0.06;
            let whiteness = clamp(to_gamma(albedo.rgb).r - 0.4, 0.0, 1.0);
            return clamp(s.b - 0.1, 0.0, 1.0) * 0.4 + team_glow + whiteness * 0.1 + GLOW_MINIMUM;
        }
        // (`PBR_AeonCZARPS` without its scrolling secondary.)
        // (`MapImagerPS1` too.)
        case PS_PBR_AEON_CZAR, PS_NORMAL_MAPPED_TEAM, PS_INSECT, PS_AEON, PS_UNIT_FALLOFF, PS_NORMAL_MAPPED_GLOW, PS_AEON_BUILD_PUDDLE_PBR, PS_AEON_BUILD_PUDDLE, PS_METAL, PS_MAP_IMAGER: { return s.b + GLOW_MINIMUM; }
        // LOUD's: the spec's blue plus what their highlights add.
        case PS_NORMAL_MAPPED_TEAM_LOUD, PS_INSECT_LOUD, PS_AEON_LOUD, PS_UNIT_FALLOFF_LOUD: { return s.b + GLOW_MINIMUM + loud_glow; }
        default: { return GLOW_MINIMUM; }
    }
}

// Instances of a mod's technique carry `MOD_TECHNIQUES` + its id where
// the others carry their `Shading` (`mod_shaders::FIRST`).
const MOD_TECHNIQUES: u32 = 64u;

@fragment fn fs_mesh(i: MeshOut) -> SceneOut {
    let albedo = textureSample(albedo_tex, smp, i.uv);
    // The water's reflection pass shows what's above the surface only
    // (`if ( 1 == mirrored ) clip(vertex.depth)`).
    if (g.water.z > 0.5 && i.world.y < g.water.x) {
        discard;
    }
    let shading = u32(i.shading.x + 0.5);
    // A mod's own technique: its `shade` gives the colour (gamma space,
    // as the rest) and the glow.
    if (shading >= MOD_TECHNIQUES) {
        let c = mod_shade(i, shading - MOD_TECHNIQUES);
        return fogged(scene_out(vec4<f32>(to_target_rgb(c.rgb), i.team.a), clamp(c.a, 0.0, 1.0)), i.world.xz);
    }
    if (i.params.y > 0.5 && albedo.a < 0.5 && shading != 6u && shading != 46u) {
        discard;
    }
    // `VertexNormalPS` alpha-tests lower (`d3d_Greater, 0x23`): tree
    // groups' far LOD cards.
    if (shading == 6u && albedo.a <= 35.0 / 255.0) {
        discard;
    }
    // The clutter techniques alpha-test at `AlphaRef = 0x70`.
    if (shading == 46u && albedo.a <= 112.0 / 255.0) {
        discard;
    }
    // `FlatPS` alpha-tests (`d3d_Greater, 0x7F`).
    if (shading == 18u && albedo.a <= 0.5) {
        discard;
    }
    // `mesh.fx`'s shaders (not for technique-less effect meshes).
    if (shading != 0u && i.params.w < 0.5) {
        let slot = mesh_slot(shading);
        let ps = slot & 0xffu;
        env_kind = slot >> 8u;
        let c = mesh_colour(i, ps);
        return fogged(scene_out(vec4<f32>(to_target_rgb(c), i.team.a), mesh_glow(i, ps)), i.world.xz);
    }
    let spec = textureSample(spec_tex, smp, i.uv);
    let wreck = i.params.x;
    let team_mask = select(spec.a, 0.0, i.team.r < 0.0) * (1.0 - wreck);
    var c = mix(albedo.rgb, max(i.team.rgb, vec3<f32>(0.0)), team_mask);
    c = c * (1.0 - 0.7 * wreck);
    let n = normalize(i.normal);
    let l = -g.light_dir.xyz;
    // The sun: shadowed by other casters and by the terrain (horizon map).
    let lit = sun_shadow(i.world, n) * terrain_shadow(i.world.xz);
    let diffuse = max(dot(n, l), 0.0) * lit;
    // Peaks at 1.1: brighter saturates FA's pale albedos (UEF hulls, deposits).
    let light = mix(0.45 + 0.65 * diffuse, 1.25, max(i.params.z, i.params.w));
    if (i.params.w > 0.5) {
        return scene_out(vec4<f32>(frame_rgb(albedo.rgb * light), i.team.a * albedo.a * 0.3), 0.0);
    }
    let shine = spec.r * pow(diffuse, 8.0) * 0.3 * (1.0 - wreck);
    return fogged(scene_out(vec4<f32>(frame_rgb(c * light + vec3<f32>(shine)), i.team.a), GLOW_MINIMUM), i.world.xz);
}

// ---- Shield bubbles (mesh.fx `ShieldUEF` / `ShieldCybran` / `ShieldAeon` /
// `ShieldSeraphim`) ---------------------------------------------------------
// FAF scrolls four texture coordinate sets over time: (uv0 * s0, uv0 * s1,
// uv0 * s2, uv0 * s3), each shifted by time * its rate (`ShieldNormalVS`:
// `texcoord0.zw = texcoord0 * texScale1` keeps the float4's xy, the first
// UV; FAF's `Sphere01` has the constant (0, 1) as its second UV, which made
// the whole dome one scrolling texel). `team.a` is the shield's
// health fraction (`PARAM_FRACTIONHEALTH`, the `material.y` its colour
// shifts with).

// The Cybran shield's second pass: pushed out 0.01 along the normal.
@vertex fn vs_shield_offset(
    @location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32>, @location(3) bone: u32,
    @location(11) tangent: vec3<f32>, @location(12) binormal: vec3<f32>, @location(13) uv1: vec2<f32>,
    @builtin(instance_index) instance: u32,
) -> MeshOut {
    let inst = mesh_instance(instance);
    let m0 = inst.m0;
    let m1 = inst.m1;
    let m2 = inst.m2;
    let m3 = inst.m3;
    let team = inst.team;
    let params = inst.params;
    let bones = inst.bones;
    let shading = inst.shading;
    var o = mesh_vertex(pos + normal * 0.01, normal, uv, bone, m0, m1, m2, m3, team, params, bones, tangent, binormal, uv1, shading);
    o.shading.y = 1.0;
    return o;
}

struct ShieldUv {
    a: vec2<f32>, b: vec2<f32>, c: vec2<f32>, d: vec2<f32>,
};

// FAF samples the shield albedo raw (gamma); ours is uploaded sRGB.
fn shield_albedo(uv: vec2<f32>) -> vec4<f32> {
    let t = textureSample(albedo_tex, smp, uv);
    return vec4<f32>(to_gamma(t.rgb), t.a);
}

fn shield_uv(i: MeshOut, scale: vec4<f32>, shift0: vec4<f32>, shift1: vec4<f32>) -> ShieldUv {
    let t = fa_time();
    var u: ShieldUv;
    u.a = i.uv * scale.x + t * shift0.xy;
    u.b = i.uv * scale.y + t * shift0.zw;
    u.c = i.uv * scale.z + t * shift1.xy;
    u.d = i.uv * scale.w + t * shift1.zw;
    return u;
}

// `shieldWaterAbsorption`, without the water ramp: dimmer under water.
fn shield_water(i: MeshOut) -> f32 {
    return select(1.0, 0.6, i.world.y < g.params.x);
}

fn pulse(rate: f32) -> f32 {
    return swing(rate, 3.14);
}

// (LOUD's `PhasePS` stops its pulses short of the half turn, at 1.14.)
fn swing(rate: f32, turn: f32) -> f32 {
    return sin(fract(rate * fa_time()) * turn);
}

// (z as in `compute_normal`: the absolute value under the root.)
fn normal_from(t: vec4<f32>) -> vec3<f32> {
    let x = 2.0 * t.g - 1.0;
    let y = 2.0 * t.a - 1.0;
    return vec3<f32>(x, y, sqrt(abs(1.0 - x * x - y * y)));
}

// `ShieldPS` (UEF).
fn shield_uef(i: MeshOut) -> vec4<f32> {
    return shield_ps(i, shield_uv(i, vec4<f32>(1.0, 3.0, 32.0, 6.0), vec4<f32>(0.0, 0.0, 0.0003, 0.005), vec4<f32>(-0.001, -0.005, -0.0003, -0.0008)), 3.14, 0.95);
}

// LOUD's `TDF` (time dilation field): `ShieldPS` at
// `ShieldPositionNormalOffsetVS`'s rates. (Its 0.02 push out along the
// normal isn't drawn.)
fn shield_tdf(i: MeshOut) -> vec4<f32> {
    return shield_ps(i, shield_uv(i, vec4<f32>(3.0, 3.0, 3.0, 1.0), vec4<f32>(0.01, 0.0, -0.003, 0.0), vec4<f32>(0.0, -0.02, 0.0, -0.001)), 3.14, 0.95);
}

// LOUD's `Phasing`: `PhasePS`, `ShieldPS` with shorter pulses and less of
// the mask's blue.
fn shield_phasing(i: MeshOut) -> vec4<f32> {
    return shield_ps(i, shield_uv(i, vec4<f32>(1.0, 3.0, 16.0, 12.0), vec4<f32>(-0.001, 0.0, 0.0, 0.0), vec4<f32>(0.0)), 1.14, 0.72);
}

// `ShieldPS`, and `PhasePS` (its pulses' `turn` and the mask's gain).
fn shield_ps(i: MeshOut, u: ShieldUv, turn: f32, mask_gain: f32) -> vec4<f32> {
    let mask = shield_albedo(u.a);
    let albedo = shield_albedo(u.b);
    let n = normal_from(textureSample(normals_tex, smp, u.c));
    let spec = textureSample(spec_tex, smp, u.d).rgb;
    // `mul(albedo.rgr, normal)`: a dot product into each channel.
    var color = vec4<f32>(vec3<f32>(dot(albedo.rgr, n)) + vec3<f32>(0.0, 0.0, 0.25), 1.0);
    if (spec.g <= albedo.r) {
        if (spec.b >= albedo.g) {
            color.a = select(mix(0.05, 0.0, swing(0.01, turn)), 0.12, color.b >= n.z);
        } else {
            color.a = select(mix(0.01, 0.1, swing(0.01, turn)), 0.2, n.z >= albedo.r);
        }
    } else {
        if (spec.r >= albedo.r) {
            color.a = select(0.1, 0.025, spec.b >= albedo.r);
        } else {
            color.a = select(mix(0.37, 0.46, swing(0.01, turn)), 0.02, spec.g >= albedo.g);
        }
    }
    color = vec4<f32>(color.rgb + vec3<f32>(0.0, 0.0, 0.15), color.a);
    var hurt = mix(vec4<f32>(0.5, 0.0, 0.0, 0.05), color, 0.5);
    hurt = mix(color, hurt + color, swing(0.06, turn));
    color = mix(hurt, color, i.team.a);
    color += vec4<f32>(mask.b * mask_gain);
    color.a = color.a * mask.a * shield_water(i);
    return color;
}

// `ShieldCybranPS(0.17)`; the second pass scrolls its own rates.
fn shield_cybran(i: MeshOut) -> vec4<f32> {
    var u: ShieldUv;
    if (i.shading.y > 0.5) {
        u = shield_uv(i, vec4<f32>(1.0, 1.0, 4.0, 1.0), vec4<f32>(0.01, 0.0, -0.002, 0.0), vec4<f32>(0.0, 0.0012, 0.001, -0.003));
    } else {
        u = shield_uv(i, vec4<f32>(1.0, 1.0, 2.0, 1.0), vec4<f32>(-0.01, 0.0, -0.002, 0.0), vec4<f32>(0.0, 0.0012, 0.001, -0.0015));
    }
    let albedo = shield_albedo(u.a);
    let albedo2 = shield_albedo(u.b);
    let spec = textureSample(spec_tex, smp, u.c).rgb;
    let spec2 = textureSample(spec_tex, smp, u.d).rgb;
    let c2 = vec3<f32>(albedo2.b * spec2.g * 3.0);
    let c3 = vec3<f32>(spec2.g * albedo.a);
    let c4 = vec3<f32>((albedo2.g - spec2.b) * spec.b * albedo.a);
    var c = vec3<f32>(0.05, 0.0, 0.3) + c4 - c2 * c3;
    var hurt = mix(vec3<f32>(0.2, 0.0, 0.0), c, 0.5);
    hurt = mix(c, (hurt - c) + (c4 + hurt), pulse(0.06));
    c = mix(hurt, c, i.team.a);
    c += vec3<f32>((albedo.r + albedo2.r) * 0.1);
    c -= vec3<f32>(1.0 - albedo.a);
    let sum = c.r + c.g + c.b;
    if (sum < 0.1) {
        c = vec3<f32>(0.15, 0.15, 0.3);
    } else if (sum < 0.2) {
        c = vec3<f32>(spec.b);
    }
    c += (albedo.r + albedo2.r) * vec3<f32>(0.0, 0.0, 0.3);
    let alpha = (0.17 + (albedo.r + albedo2.r) * 0.2) * shield_water(i);
    return vec4<f32>(c, alpha);
}

fn shield_normal(i: MeshOut, uv: vec2<f32>) -> vec3<f32> {
    let t = normal_from(textureSample(normals_tex, smp, uv));
    return normalize(t.x * i.binormal + t.y * i.tangent + t.z * i.normal);
}

// `ShieldAeonPS`.
fn shield_aeon(i: MeshOut) -> vec4<f32> {
    let u = shield_uv(i, vec4<f32>(1.0, 12.0, 8.0, 3.0), vec4<f32>(0.0, 0.0, 0.0, 0.032), vec4<f32>(0.012, -0.032, 0.0, 0.0012));
    let albedo = shield_albedo(u.a);
    let spec = textureSample(spec_tex, smp, u.b).rgb;
    let spec2 = textureSample(spec_tex, smp, u.c).rgb;
    let n = shield_normal(i, u.d * 4.0);
    let v = view_direction(i.world);
    let phong = clamp(dot(reflect(-v, n), v), 0.0, 1.0) * 0.6;
    let env = environment(reflect(-v, n), 0.0);
    let c1 = vec3<f32>(phong) + env - albedo.ggg;
    let c2 = spec.rrr * mix(0.6, 1.3, pulse(0.015));
    let c3 = spec2.rrr * mix(2.0, 2.2, pulse(0.0045));
    var c = (c1 * c2) * c3;
    c = ((c * n) * 0.65 + c) * env * albedo.a;
    let hurt = mix(vec3<f32>(0.7, 0.3, 0.3), c, 0.9);
    let alpha = (0.707 * ((env.r + env.g + env.b) * 0.25) + albedo.b * 0.5) * shield_water(i);
    return vec4<f32>(mix(hurt, c, i.team.a), alpha);
}

// `ShieldSeraphimPS` (drawn additively).
fn shield_seraphim(i: MeshOut) -> vec4<f32> {
    let u = shield_uv(i, vec4<f32>(5.0, 1.0, 1.0, 11.0), vec4<f32>(-0.00153, -0.0159, 0.0, 0.0), vec4<f32>(0.003, -0.0045, -0.005, -0.045));
    let n = shield_normal(i, u.d);
    let address = textureSample(normals_tex, smp, u.c);
    let spec = textureSample(spec_tex, smp, u.a + address.rb * 0.1);
    let dp = abs(cos(n.y));
    let channel = 0.453 - clamp(1.0 - dp, 0.0, 0.453);
    let t = abs(normalize(i.normal).y);
    let v = view_direction(i.world);
    let dp2 = abs(dot(v, n));
    var m = 1.0;
    if (t >= 0.753) {
        m = 1.0 - 0.7 * (t - 0.753) / (1.0 - 0.753);
    }
    let alpha = m * (dp2 * 0.3 + channel) * 1.75 * shield_water(i);
    return vec4<f32>(vec3<f32>(0.425, 0.76274, 1.0) * dp * dp * spec.rgb, alpha);
}

// `ShieldFill`: depth only (the pipeline writes no colour).
@fragment fn fs_fill(i: MeshOut) -> SceneOut {
    return scene_out(vec4<f32>(0.0), 0.0);
}

@fragment fn fs_shield(i: MeshOut) -> SceneOut {
    var c = vec4<f32>(0.0);
    switch u32(i.shading.x + 0.5) {
        case 9u: { c = shield_uef(i); }
        case 10u: { c = shield_cybran(i); }
        case 11u: { c = shield_aeon(i); }
        case 49u: { c = shield_tdf(i); }
        case 50u: { c = shield_phasing(i); }
        // `PhasingSeraphim`: the cloak shader at the health fraction, in the
        // shields' pass (blended, glow written: a whole unit blooms white).
        case 54u: { c = loud_cloak_base(i, clamp(i.team.a, 0.0, 1.0)); }
        default: { c = shield_seraphim(i); }
    }
    let a = clamp(c.a, 0.0, 1.0);
    return scene_out(vec4<f32>(to_target_rgb(c.rgb), a), a);
}

// FAF's `UnitPlace` (mesh.fx): the build placement ghost. Its vertex
// shader (`PositionNormalOffsetVS(0.05)`) pushes each vertex 0.05 out
// along its normal; its pixel shader (`UnitPlacePS`) is the instance
// colour times `ComputeLight(N.L, 1)` (the map's sun, ambient, multiplier
// and shadow fill; no textures, no shadows) at alpha 0.2, blended into the
// frame and its alpha (`Write_RGBA`: the glow becomes 0.04 + 0.8 x glow).
@vertex fn vs_place(
    @location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32>, @location(3) bone: u32,
    @builtin(instance_index) instance: u32,
) -> MeshOut {
    let inst = mesh_instance(instance);
    let team = inst.team;
    let params = inst.params;
    let model = mat4x4<f32>(inst.m0, inst.m1, inst.m2, inst.m3);
    var o: MeshOut;
    o.normal = normalize((model * vec4<f32>(normal, 0.0)).xyz);
    o.world = (model * vec4<f32>(pos, 1.0)).xyz + o.normal * 0.05;
    o.clip = g.view_proj * vec4<f32>(o.world, 1.0);
    o.uv = uv;
    o.team = team;
    o.params = params;
    return o;
}

fn place_colour(i: MeshOut) -> vec4<f32> {
    return vec4<f32>(i.team.rgb * compute_light(dot(sun_dir(), normalize(i.normal)), 1.0), 0.2);
}

// FA's build-in techniques (`mesh.fx`: `UEFBuild`, `CybranBuild`,
// `AeonBuild`, `SeraphimBuild`, `UEFBuildCube`), drawn while a unit wears
// FAF's generated `<mesh>_build` blueprint. Instance `team.a` is the fraction
// complete (moho's `PARAM_FRACTIONCOMPLETE`, `material.y`), `params.x` the
// [`BuildShader`] number. The secondary texture is the LOD's `SecondaryName`
// (`/textures/effects/<Faction>BuildSpecular.dds`).
@group(3) @binding(0) var secondary_tex: texture_2d<f32>;
@group(3) @binding(1) var secondary_smp: sampler;

// Moho's `mesh.fx` `time`: the game tick plus the frame's fraction of the
// next, frozen while paused and running with the game speed (real FAF
// probe_gfx_time); render-only, from the snapshots the frame shows.
fn fa_time() -> f32 {
    return g.params.z * 10.0;
}

// Team colour fades in over the last 10% (`teamColorFactor`).
fn team_ramp(f: f32) -> f32 {
    return select(0.0, (f - 0.9) * 10.0, f >= 0.9);
}

// Overlays fade out over the last 5%.
fn fade_last(f: f32) -> f32 {
    return select(1.0, 1.0 - (f - 0.95) * 20.0, f >= 0.95);
}

@vertex fn vs_build(
    @location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32>, @location(3) bone: u32,
    @location(11) tangent: vec3<f32>, @location(12) binormal: vec3<f32>, @location(13) uv1: vec2<f32>,
    @builtin(instance_index) instance: u32,
) -> MeshOut {
    let inst = mesh_instance(instance);
    let m0 = inst.m0;
    let m1 = inst.m1;
    let m2 = inst.m2;
    let m3 = inst.m3;
    let team = inst.team;
    let params = inst.params;
    let bones = inst.bones;
    let shading = inst.shading;
    let style = u32(params.x + 0.5);
    let f = team.a;
    var p = pos;
    if (style == 3u) {
        // `AeonBuildVS`: rises one world unit out of the ground, from 75% size.
        let build_time = 1.0 - min(1.0, 1.25 * f);
        p.y = p.y - abs(build_time / m1.y);
        p = p * max(0.75, f);
    } else if (style == 5u) {
        // `SeraphimBuildVS`: grows from a quarter size.
        p = p * (0.25 + 0.75 * f);
    }
    var model = mat4x4<f32>(m0, m1, m2, m3);
    if (bones.x != 0xffffffffu) {
        model = model * bone_matrix(bones.x + bone);
    }
    var o: MeshOut;
    o.clip = g.view_proj * model * vec4<f32>(p, 1.0);
    let turned = (model * vec4<f32>(normal, 0.0)).xyz;
    let frame = 1.0 / max(length(turned), 1e-12);
    o.normal = turned * frame;
    o.world = (model * vec4<f32>(p, 1.0)).xyz;
    o.uv = uv;
    o.team = team;
    o.params = params;
    // (The Seraphim technique lights the unit as its own shader does, with
    // the normal map.)
    // (Divided by the normal's length, as in `mesh_vertex`.)
    o.tangent = (model * vec4<f32>(tangent, 0.0)).xyz * frame;
    o.binormal = (model * vec4<f32>(binormal, 0.0)).xyz * frame;
    o.uv1 = uv1;
    o.shading = shading;
    return o;
}

// `SeraphimBuild` (`mesh.fx`): the unit drawn with its faction's own
// lighting at the Fidelity (High `PBR_SeraphimBuildPS`: `PBR_Seraphim`;
// Medium `SeraphimBuildPS`; Low `CybranBuildLoFiPS`), its texture
// coordinates rippled by the secondary texture until 90% complete, blended
// at `max(fraction, 0.25)` (`AlphaBlend_SrcAlpha_InvSrcAlpha_Write_RGB`).
// No team colour ramp: the team colour shows from the start. Gamma-space
// colour, as `fs_mesh`'s techniques give.
fn seraphim_build(i: MeshOut) -> vec4<f32> {
    let f = clamp(i.team.a, 0.0, 1.0);
    let alpha = max(f, 0.25);
    let fidelity = mesh_tier();
    if (fidelity == 0u) {
        // `CybranBuildLoFiPS` (`SeraphimBuildLofiVS`: no ripple).
        let albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
        let s = textureSample(spec_tex, smp, i.uv);
        let c = mix(team_of(i) * team_factor(i) * f * 0.5, albedo, 1.0 - clamp(s.a, 0.0, 1.0));
        let light = compute_light(dot(sun_dir(), normalize(i.normal)), 1.0);
        let low_alpha = select(0.4, 0.4 + 0.6 * ((f - 0.7) * 3.33), f >= 0.7);
        return vec4<f32>(2.0 * light * light * c, low_alpha);
    }
    // `texcoord.y += material.x * 0.005` (the mesh's age; here render
    // time), the ripple `secondary(texcoord * 0.5) * 0.03`, lerped to none
    // by `(fraction - 0.9) * 10` (unclamped: ten times as strong at 0%).
    let scrolled = i.uv + vec2<f32>(0.0, fa_time() * 0.005);
    let ripple = textureSample(secondary_tex, secondary_smp, scrolled * 0.5).rb * 0.03;
    let offset = mix(ripple, vec2<f32>(0.0), (f - 0.9) * 10.0);
    var j = i;
    j.uv = i.uv + offset;
    j.uv1 = i.uv1 + offset;
    if (fidelity == 2u) {
        return vec4<f32>(pbr_seraphim(j), alpha);
    }
    // `SeraphimBuildPS`.
    let n = compute_normal(j);
    let v = view_direction(i.world);
    let ndv = clamp(dot(v, n), 0.0, 1.0);
    // The falloff ramp's row is `material.x`, the mesh's age in ticks, which
    // the clamped point sampler holds at the last row after the first tick.
    let falloff = textureSampleLevel(lookup_tex, smp, vec2<f32>(pow(1.0 - ndv, 0.6), 1.0), 0.0);
    let shadow = shadow_at(i);
    var light = g.sun_color.rgb * clamp(dot(sun_dir(), n), 0.0, 1.0) * shadow + g.ambience.rgb;
    let correction = g.sun_color.g + g.ambience.g;
    light = light / correction + (vec3<f32>(1.0) - light / correction) * g.shadow_fill.rgb * 0.5;
    let raw = textureSample(albedo_tex, smp, j.uv);
    let diffuse = vec4<f32>(to_gamma(raw.rgb), raw.a);
    let s = textureSample(spec_tex, smp, j.uv);
    let env = environment(reflect(-v, n), 0.0) * s.r * falloff.a * light;
    let phong = pow(clamp(dot(reflect(sun_dir(), n), -v), 0.0, 1.0), 9.0) * s.g * shadow * g.sun_color.rgb * 0.7;
    var c = (diffuse.rgb + vec3<f32>(0.25, 0.35, 0.45)) * light * (1.0 - diffuse.a) * 0.65;
    c += env + phong + ndv * team_of(i) * team_factor(i) * diffuse.a;
    return vec4<f32>(c, alpha);
}

// `CybranBuild` pass 0 (`mesh.fx`): the unit with its faction's own
// lighting at the Fidelity (High `PBR_CybranBuildPS`: `PBR_Cybran`, team
// colour ramped in over the last 10%; Medium `CybranBuildPS`: the insect
// lighting; Low `CybranBuildLoFiPS`), 40% visible until 70% complete
// (`AlphaBlend_SrcAlpha_InvSrcAlpha_Write_RGB`). Gamma-space colour, as
// `fs_mesh`'s techniques give.
fn cybran_build(i: MeshOut) -> vec4<f32> {
    let f = clamp(i.team.a, 0.0, 1.0);
    let alpha = select(0.4, 0.4 + 0.6 * ((f - 0.7) * 3.33), f >= 0.7);
    let ramp = team_ramp(f) * team_factor(i);
    let fidelity = mesh_tier();
    if (fidelity == 2u) {
        return vec4<f32>(pbr_cybran_team(i, ramp), alpha);
    }
    let albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    let s = textureSample(spec_tex, smp, i.uv);
    if (fidelity == 0u) {
        // `CybranBuildLoFiPS`: team colour at half the fraction.
        let c = mix(team_of(i) * team_factor(i) * f * 0.5, albedo, 1.0 - clamp(s.a, 0.0, 1.0));
        let light = compute_light(dot(sun_dir(), normalize(i.normal)), 1.0);
        return vec4<f32>(2.0 * light * light * c, alpha);
    }
    // `CybranBuildPS`.
    let n = compute_normal(i);
    let v = view_direction(i.world);
    let env = environment(reflect(-v, n), 0.0);
    let ndl = dot(sun_dir(), n);
    let aniso = textureSampleLevel(insect_lut, env_smp, clamp(vec2<f32>(dot(reflect(sun_dir(), n), -v), ndl), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
    let additive = (aniso.rgb * s.g + 0.5 * s.r * env) * (1.0 - s.a);
    var light = 2.0 * g.sun_color.rgb * clamp(ndl, 0.0, 1.0) * shadow_at(i) + g.ambience.rgb;
    light = g.sun_color.w * light + (vec3<f32>(1.0) - light) * g.shadow_fill.rgb;
    let c = mix(team_of(i) * ramp, albedo, 1.0 - s.a);
    return vec4<f32>(c * (2.0 * s.b + light) + additive, alpha);
}

// `CybranBuildOverlayPS` (pass 1, `EffectVertexNormalLoFiVS(14, 4, 0, 0,
// -0.008, 0.008)`): a red circuit (the secondary's alpha) masked by a slow
// second copy's red, blended as FA blends it: the colour is gamma-space
// (`AlphaBlend_SrcAlpha_InvSrcAlpha`), and the mask reads the texture's raw
// value (the secondary samples as sRGB here, so it's encoded back).
fn cybran_build_overlay(i: MeshOut) -> vec4<f32> {
    let f = clamp(i.team.a, 0.0, 1.0);
    let secondary = textureSample(secondary_tex, secondary_smp, i.uv * 14.0);
    let mask = to_gamma(textureSample(secondary_tex, secondary_smp, i.uv * 4.0 + fa_time() * vec2<f32>(-0.008, 0.008)).rgb).r;
    return vec4<f32>(secondary.a * 0.75, 0.0, 0.0, mask * secondary.a * fade_last(f));
}

// The secondary texture's values as the game reads them (it samples as
// sRGB here).
fn secondary_at(uv: vec2<f32>) -> vec4<f32> {
    let t = textureSample(secondary_tex, secondary_smp, uv);
    return vec4<f32>(to_gamma(t.rgb), t.a);
}

// `UEFBuild` pass 0: the unit lit by its faction's own shader at the
// Fidelity (High `PBR_UEFBuildPS`: `PBR_UEF`; Medium, and the base game's
// High, `UEFBuildHiFiPS`: `NormalMappedPS`'s lighting), team colour ramped in
// over the last 10%, giving way from a grey version of itself as it
// completes; at least half opaque, blended over what's behind it.
// Gamma-space colour.
//
// The grey is what the game's compiler makes of `mesh.fx`'s line
// `float3 current = lerp(color + secondary.rgb, float3(0,0,1), t)` with
// `float1 t`: a one-component vector, not a scalar, so the D3D9 compiler cuts
// every argument down to its first component and spreads the result over
// the three channels. Read as written it would turn the unit blue; in the
// real game it is grey, the grid texture's lines white in it, the whole
// pulsing darker and lighter as `t` (0.35 to 0.7) runs with game time.
// Measured in the real game by drawing the shader's terms as colours
// (`dev/probes/maps/probe_gfx_uefbuild` with a changed `mesh.fx`): `current`
// came out grey (r = g = b), `t` 0.35, `material.y` the fraction.
fn uef_build(i: MeshOut) -> vec4<f32> {
    let f = clamp(i.team.a, 0.0, 1.0);
    let ramp = team_ramp(f) * team_factor(i);
    let tier = mesh_tier();
    let alpha = max(f, 0.5);
    if (tier == 0u) {
        // `UEFBuildLoFiPS` ends `float4 color = ( <lit colour + blue>,
        // max(material.y, 0.5) )`: HLSL's comma operator, so the colour is
        // that last number in every channel (the real game's Low draws
        // these as flat grey to white solids).
        return vec4<f32>(vec3<f32>(alpha), alpha);
    }
    var color: vec3<f32>;
    if (tier == 2u) {
        color = pbr_uef_team(i, ramp);
    } else {
        let n = compute_normal(i);
        let s = textureSample(spec_tex, smp, i.uv);
        let albedo = mix(team_of(i) * ramp, to_gamma(textureSample(albedo_tex, smp, i.uv).rgb), 1.0 - s.a);
        let v = view_direction(i.world);
        let env = environment(reflect(-v, n), 0.0);
        let phong = clamp(dot(reflect(sun_dir(), n), -v), 0.0, 1.0);
        let light = compute_light(dot(sun_dir(), n), shadow_at(i));
        color = albedo * (2.0 * s.b + light + 2.0 * env * s.r) + vec3<f32>(pow(phong, 8.0) * s.g);
    }
    let t = fa_time();
    let secondary = secondary_at(i.uv * 50.0 + vec2<f32>(0.0, t * 0.62));
    let k = clamp(fract(0.02 * t), 0.35, 0.7);
    let current = vec3<f32>(mix(color.r + secondary.r, 0.0, k));
    return vec4<f32>(mix(current, color, f), alpha);
}

// `AeonBuild` pass 0, opaque: the unit lit by its faction's own shader at
// the Fidelity, team colour ramped in over the last 10% (High
// `PBR_AeonBuildPS`: `PBR_Aeon`; Medium `AeonBuildPS`, which FAF and LOUD
// light with `ComputeLight_02` and the base game with `AeonPS`'s light; Low
// `ColorMaskPS_LowFidelity`). The overlay pass carries the liquid.
fn aeon_build(i: MeshOut) -> vec4<f32> {
    let f = clamp(i.team.a, 0.0, 1.0);
    let ramp = team_ramp(f) * team_factor(i);
    let tier = mesh_tier();
    if (tier == 2u) {
        return vec4<f32>(pbr_aeon_team(i, ramp), 1.0);
    }
    if (tier == 0u) {
        return vec4<f32>(color_mask_low(i), 1.0);
    }
    let n = compute_normal(i);
    let s = textureSample(spec_tex, smp, i.uv);
    let raw = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    let v = view_direction(i.world);
    let env = environment(reflect(-v, n), 0.0);
    let ndl = dot(sun_dir(), n);
    let phong = clamp(dot(reflect(sun_dir(), n), -v), 0.0, 1.0);
    if (classic_look()) {
        let albedo = mix(team_of(i) * ramp, raw, 1.0 - s.a);
        var light = g.sun_color.rgb * clamp(ndl, 0.0, 1.0) * shadow_at(i) + g.ambience.rgb;
        light = 0.6 * g.sun_color.w * light + (vec3<f32>(1.0) - light) * g.shadow_fill.rgb;
        return vec4<f32>(albedo * (2.0 * s.b + light + s.r * env) + vec3<f32>(pow(phong, 8.0) * s.g), 1.0);
    }
    let light = compute_light_loud(ndl, shadow_at(i)) * 0.5 * pow(1.0 - s.a, 8.0);
    let additive = vec3<f32>(0.8, 0.85, 1.1) * pow(phong, 5.0) * light * s.g * pow(1.0 - s.a * 0.5, 8.0) * 2.0;
    let multiplicative = s.r * light * env * (1.0 - s.a) * 1.2;
    var color = raw * 0.125 + (vec3<f32>(2.0 * s.b) + light * raw) + additive + multiplicative;
    color += ramp * team_of(i) * s.a;
    return vec4<f32>(color, 1.0);
}

// `UEFBuildCubePS`. Gamma-space colour. The cube isn't a unit being built:
// its fraction complete is 1, so it shows its own texture alone, at the
// texture's alpha (the real game's cube is dark grey with a lilac lid and
// never pulses blue; with a fraction of 0 ours was a see-through blue box).
// The texture scrolls by the cube's age in ticks (`material.x`, which the
// vertex shader makes `time - material.x`; `shading.w`), the pulse by
// game time.
fn uef_build_cube(i: MeshOut) -> vec4<f32> {
    let f = 1.0;
    let t = fa_time();
    let age = i.shading.w;
    if (mesh_tier() == 0u) {
        // `UEFBuildCubeLoFiPS` (`EffectVertexNormalLoFiVS(0.025, 50,
        // 0.0012, 0.0062, ...)`: scaled, then scrolled): at a fraction of 1
        // the albedo alone.
        let albedo = albedo_at(i.uv * 0.025 + age * vec2<f32>(0.0012, 0.0062));
        return vec4<f32>(albedo.rgb, max(f, 0.5) * albedo.a);
    }
    let uv = i.uv + age * vec2<f32>(0.012, 0.062);
    let albedo = albedo_at(uv * 0.025);
    let secondary = secondary_at((uv + vec2<f32>(0.0, age * 0.062)) * 50.0);
    let current = mix(albedo.rgb + secondary.rgb, vec3<f32>(0.0, 0.0, 1.0), max(fract(0.05 * t), 0.35));
    return vec4<f32>(mix(current, albedo.rgb, f), max(f, 0.5) * albedo.a);
}

// Pass 1 (UEF, Aeon; Cybran's is `cybran_build_overlay`). Gamma-space
// colour.
fn build_overlay(i: MeshOut) -> vec4<f32> {
    let style = u32(i.params.x + 0.5);
    let f = clamp(i.team.a, 0.0, 1.0);
    let t = fa_time();
    if (style == 1u) {
        // `UEFBuildOverlayPS` (`EffectVertexNormalHiFiVS(16, 8, ...)`): two
        // scrolling copies of the pattern.
        let a = secondary_at(i.uv * 16.0 + t * vec2<f32>(0.0192, 0.0176));
        let b = secondary_at(i.uv * 8.0 + vec2<f32>(t * -0.0244));
        let alpha = max((a.a + b.a) * (1.0 - f), 0.25) * fade_last(f);
        return vec4<f32>(a.rgb + b.rgb, alpha);
    }
    // (`AeonBuild_LowFidelity` has no overlay pass.)
    if (mesh_tier() == 0u) { discard; }
    // `AeonBuildOverlayPS` / FAF's `PBR_AeonBuildOverlayPS`: a shifting
    // metallic liquid, its normal mixed from the unit's normal map, the
    // secondary and the liquid itself.
    let m1 = secondary_at((i.uv + t * vec2<f32>(-0.001, 0.00162)) * 2.0);
    let m2 = secondary_at((i.uv + vec2<f32>(0.0, t * -0.00162)) * 2.0);
    let liquid = mix(vec3<f32>(m1.r - m2.g + m1.g * m2.r), vec3<f32>(0.5), 0.75);
    var nt = textureSample(normals_tex, smp, i.uv1).gaa;
    nt = mix(nt, secondary_at(i.uv * 7.0).baa, 0.5);
    nt = mix(nt, liquid, 0.5);
    nt = 2.0 * nt - 1.0;
    nt.z = sqrt(abs(1.0 - nt.x * nt.x - nt.y * nt.y));
    let n = normalize(nt.x * i.binormal + nt.y * i.tangent + nt.z * i.normal);
    var color: vec3<f32>;
    if (mesh_tier() == 2u) {
        color = pbr(i, liquid, 1.0, 0.15, n, 0.04, 1.0);
    } else {
        let ndl = clamp(dot(sun_dir(), n), 0.0, 1.0);
        let r = normalize(2.0 * ndl * n - sun_dir());
        let spec = pow(clamp(dot(r, view_direction(i.world)), 0.0, 1.0), 8.0);
        color = liquid * ndl + vec3<f32>(spec);
    }
    return vec4<f32>(color, color.r * 2.0 * fade_last(f));
}
@fragment fn fs_place(i: MeshOut) -> SceneOut {
    let c = place_colour(i);
    // Gamma-space maths, as the frame holds it; each layer's lit colour
    // saturates (the game's frame is 8-bit).
    return scene_out(vec4<f32>(to_target_rgb(c.rgb), c.a), c.a);
}

@fragment fn fs_build(i: MeshOut) -> @location(0) vec4<f32> {
    let style = u32(i.params.x + 0.5);
    if (style == 2u) {
        // Blended over black, not over what's behind it. The technique is
        // in moho's depth stage (`STAGE_DEPTH`, `depthTechnique = "Depth"`)
        // and the real game draws nothing behind the structure's nearest
        // surface (its own far side, the ground, decals): that surface shows
        // at its alpha (40% until 70% built) over black, dark and solid.
        // Seen in `dev/probes/maps/probe_cybranbuild`: no ground
        // pattern shows through; blended over the ground, ours read as
        // glass. Written opaque, it comes out the same in any draw order:
        // what's behind and drawn first is replaced, what's drawn after
        // fails the depth test.
        let c = cybran_build(i);
        return vec4<f32>(to_target_rgb(c.rgb) * c.a, 1.0);
    }
    if (style == 5u) {
        let c = seraphim_build(i);
        return vec4<f32>(to_target_rgb(c.rgb), c.a);
    }
    var c: vec4<f32>;
    if (style == 1u) {
        c = uef_build(i);
    } else if (style == 3u || style == 4u) {
        c = aeon_build(i);
    } else {
        c = uef_build_cube(i);
    }
    return vec4<f32>(to_target_rgb(c.rgb), c.a);
}

// The overlay's alpha is its glow too: UEF's and Cybran's write it into the
// frame's alpha (`Write_RGBA`, blended as the colour), so their grid lines
// and circuits bloom; Aeon's (`Write_RGB`) draws with a pipeline that keeps
// the glow.
@fragment fn fs_build_overlay(i: MeshOut) -> SceneOut {
    var c: vec4<f32>;
    if (u32(i.params.x + 0.5) == 2u) {
        c = cybran_build_overlay(i);
    } else {
        c = build_overlay(i);
    }
    let a = clamp(c.a, 0.0, 1.0);
    return scene_out(vec4<f32>(to_target_rgb(c.rgb), a), a);
}

// ---- Effect techniques (moho's `mesh.fx` effect section), drawn after the
// water and timed by the mesh's age in ticks (`time - material.x`, in
// `shading.w`). Colour maths in gamma space like the rest.

// `material.y` (the techniques' parameter, unused by these): 1.
const MATERIAL_Y: f32 = 1.0;

fn fade_after(age: f32, start: f32, rate: f32) -> f32 {
    return clamp(1.0 - (age - start) * rate, 0.0, 1.0);
}

fn albedo_at(uv: vec2<f32>) -> vec4<f32> {
    let t = textureSample(albedo_tex, smp, uv);
    return vec4<f32>(to_gamma(t.rgb), t.a);
}

// `AlphaFadeTexShiftScalePS(texScale, timeCoeff, timeFade, fadeMultiplier)`.
fn alpha_fade_shift(i: MeshOut, age: f32, scale: f32, rate: f32, start: f32, mul: f32) -> vec4<f32> {
    var uv = scale * i.uv;
    uv.y += age * rate;
    var c = albedo_at(uv);
    c.a *= textureSample(normals_tex, smp, i.uv).g * fade_after(age, start, mul);
    return c;
}

// `ExplosionPS` (constants `expinitialfadeoutTime` 0.375,
// `expalphafadeoutTime` 10, `expfadeMul` 0.035, `expfadeMul2` 0.12).
fn explosion(i: MeshOut, age: f32) -> vec4<f32> {
    var t = i.uv;
    let fade = age - 10.0;
    t.y += age * 0.0036;
    var c = albedo_at(t);
    t.y += age * 0.018;
    let d = textureSample(spec_tex, smp, t);
    c = mix(c, d, d.a);
    c = vec4<f32>(c.rgb * clamp(1.0 - (age - 0.375) * 0.035, 0.0, 1.0), c.a);
    var e = textureSample(normals_tex, smp, t);
    e = vec4<f32>(e.rgb * clamp(fade * 0.035, 0.0, 1.0), e.a);
    var alpha = clamp(1.0 - fade * 0.12, 0.0, 1.0);
    if (fade >= 0.0) {
        if (e.a <= alpha) {
            alpha += e.a;
        } else {
            alpha = 0.0;
        }
    }
    return vec4<f32>(c.rgb + e.rgb, alpha);
}

// `NukeHeadPS(1, 0.018, 50, 0.015)`.
fn nuke_head(i: MeshOut, age: f32) -> vec4<f32> {
    let rate = 0.018;
    let c = albedo_at(i.uv);
    let c2 = textureSample(normals_tex, smp, 6.0 * i.uv + vec2<f32>(0.0, age * rate * 1.25));
    let c3 = textureSample(normals_tex, smp, 4.0 * i.uv + vec2<f32>(0.0, age * rate * 1.25));
    let c4 = textureSample(normals_tex, smp, 0.25 * i.uv + vec2<f32>(0.0, age * rate * 0.1));
    var o = vec3<f32>((c3.g + c2.b) * 0.5);
    o = vec3<f32>((o.r + c4.b) * 0.5);
    o += vec3<f32>(c4.r * 0.5);
    o = mix(o, c.rgb, 0.5);
    o += vec3<f32>(c2.b * 0.3);
    o *= c3.g;
    o += vec3<f32>(c2.b);
    var a = c.a * fade_after(age, 50.0, 0.015);
    if (age - 20.0 >= 0.0 && c2.a * c3.b * c2.g >= c.a) {
        a = 0.0;
    }
    return vec4<f32>(o, a * c2.g);
}

// `ShieldImpactVS(-0.003, -0.1, -0.085, -0.15, 0.25, 0, 0, 0, 2)` +
// `ShieldImpactPS(2, 0.2)`.
fn shield_impact(i: MeshOut, age: f32) -> vec4<f32> {
    var t0 = i.uv;
    t0.x += -0.003 * age;
    t0.y += -0.15 + mix(-0.1, -0.085, age / 2.0) * age;
    let t1 = i.uv * 0.25;
    let albedo = albedo_at(t0);
    let n = textureSample(spec_tex, smp, t1);
    let mask = textureSample(spec_tex, smp, i.uv).a;
    return vec4<f32>(vec3<f32>(0.0, 0.0, 0.5) + vec3<f32>(n.r), mask * albedo.g * (n.r + n.g) * fade_after(age, 2.0, 0.2));
}

// `ShieldImpactVS(0, 0, 0, 0, 1, -0.003, -0.06, -0.01, 1)` +
// `CybranShieldImpactPS(6, 0.15, 4.5)` (the third set's start offset,
// `frac(-0.01 * material.x)`, taken as 0).
fn cybran_shield_impact(i: MeshOut, age: f32) -> vec4<f32> {
    let c0 = textureSample(spec_tex, smp, i.uv);
    let c1 = textureSample(spec_tex, smp, i.uv + vec2<f32>(-0.003, -0.06) * age);
    let c2 = textureSample(spec_tex, smp, i.uv);
    return vec4<f32>(vec3<f32>(c1.r + c0.g), c1.b * c2.r * 4.5 * fade_after(age, 6.0, 0.15) * c0.a);
}

// `GlassAlphaPS`.
fn glass(i: MeshOut) -> vec4<f32> {
    let n = compute_normal(i);
    let raw = textureSample(albedo_tex, smp, i.uv);
    let s = textureSample(spec_tex, smp, i.uv);
    let v = view_direction(i.world);
    let env = environment(reflect(-v, n), 0.0);
    let ndl = dot(sun_dir(), n);
    let albedo = mix(to_gamma(raw.rgb), team_of(i), team_factor(i) * s.a);
    let phong = (vec4<f32>(s.g) + vec4<f32>(0.5 * s.r * env, 0.0)) * (1.0 - s.a);
    let lit = 2.0 * g.sun_color.rgb * clamp(ndl, 0.0, 1.0) * shadow_at(i) + g.ambience.rgb;
    let light = g.sun_color.w * lit + (vec3<f32>(1.0) - lit) * g.shadow_fill.rgb;
    return vec4<f32>(albedo * (2.0 * s.b + light) + phong.rgb, raw.a + s.b + phong.a);
}

// `TACloakPS`: `NormalMappedPS` at half alpha.
fn cloak(i: MeshOut) -> vec4<f32> {
    let n = compute_normal(i);
    var albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    let s = textureSample(spec_tex, smp, i.uv);
    albedo = mix(albedo, team_of(i), team_factor(i) * s.a);
    let v = view_direction(i.world);
    let env = environment(reflect(-v, n), 0.0);
    let phong = clamp(dot(reflect(sun_dir(), n), -v), 0.0, 1.0);
    let light = compute_light(dot(sun_dir(), n), shadow_at(i));
    return vec4<f32>(albedo * (2.0 * s.b + light + 2.0 * env * s.r) + vec3<f32>(0.6, 0.8, 0.9) * pow(phong, 2.0) * s.g, 0.5);
}

// LOUD's cloak and transparent techniques (`UEFCloakPS`, `CybranCloakPS`,
// `AeonCloakPS`, `SeraphimCloakPS`, `TransparentPS`, `TransparentGlowPS`:
// one body, the base game's `CybranBuildPS`): the insect lookup's
// highlights on every faction, the team colour and the alpha ramped by
// `material.y` (`y`). The technique blocks give that as `int parameter =
// 0.25` (0.35, 0.75, ...), which reads as 0, `PARAM_UNUSED`, and moho then
// passes 0: no team colour, alpha 0.4 (seen in real LOUD,
// `dev/probes/maps/probe_gfx_loudcloak`: with 1 they would be opaque and
// in team colour). `PhasingSeraphim` binds the same shader with the
// health fraction.
fn loud_cloak_base(i: MeshOut, y: f32) -> vec4<f32> {
    if (mesh_tier() == 0u) {
        // `*CloakLoFiPS`: `float4 color = ( rgb, alpha );` is the comma
        // operator, so the colour is its last term in all four channels.
        return vec4<f32>(max(y, 0.5));
    }
    let n = compute_normal(i);
    var albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    let s = textureSample(spec_tex, smp, i.uv);
    let v = view_direction(i.world);
    let env = environment(reflect(-v, n), 0.0);
    let ndl = dot(sun_dir(), n);
    let aniso = textureSampleLevel(insect_lut, env_smp, clamp(vec2<f32>(dot(reflect(sun_dir(), n), -v), ndl), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
    let additive = (aniso.rgb * s.g + 0.5 * s.r * env) * (1.0 - s.a);
    var light = 2.0 * g.sun_color.rgb * clamp(ndl, 0.0, 1.0) * shadow_at(i) + g.ambience.rgb;
    light = g.sun_color.w * light + (vec3<f32>(1.0) - light) * g.shadow_fill.rgb;
    let team = team_of(i) * select(0.0, (y - 0.9) * 10.0, y >= 0.9);
    albedo = mix(albedo, team, s.a * team_factor(i));
    let alpha = select(0.4, 0.4 + 0.6 * ((y - 0.7) * 3.33), y >= 0.7);
    return vec4<f32>(albedo * (2.0 * s.b + light) + additive, alpha);
}

// `over` blended on `under`, as two alpha-blended passes leave it: the
// colour and alpha one pass would need.
fn blend_over(under: vec4<f32>, over: vec4<f32>) -> vec4<f32> {
    let oa = clamp(over.a, 0.0, 1.0);
    let ua = clamp(under.a, 0.0, 1.0);
    let a = 1.0 - (1.0 - ua) * (1.0 - oa);
    return vec4<f32>((over.rgb * oa + under.rgb * ua * (1.0 - oa)) / max(a, 1e-4), a);
}

// The cloak techniques' High overlay passes (the build overlays' shaders).
// They read the mesh's secondary texture and falloff ramp, which a mesh
// drawn this way doesn't name: moho binds opaque black for a missing
// texture (real LOUD: the UEF overlay, `rgb = secondary`, `alpha =
// max(2 secondary.a (1 - y), 0.25)`, is a solid black silhouette), so the
// lookups are taken as (0, 0, 0, 1).
// `kind`: 51 UEF, 52 Aeon, 53 Seraphim; Cybran's comes to alpha 0.
fn loud_cloak(i: MeshOut, kind: u32) -> vec4<f32> {
    let y = 0.0;
    let base = loud_cloak_base(i, y);
    // (The Fidelity itself: the looks that have these techniques draw
    // High as tier 1.)
    if (u32(g.graphics.x + 0.5) < 2u || kind == 48u) {
        return base;
    }
    if (kind == 51u) {
        // `UEFCloakOverlayHiFiPS`.
        return blend_over(base, vec4<f32>(0.0, 0.0, 0.0, max(2.0 * (1.0 - y), 0.25)));
    }
    let v = view_direction(i.world);
    if (kind == 52u) {
        // `AeonCloakOverlayPS`: the masks are black, so the liquid is a
        // flat 0.375 grey, lit with a normal bent halfway to it.
        let liquid = 0.375;
        let t = textureSample(normals_tex, smp, i.uv1);
        var m = mix(mix(vec3<f32>(t.g, t.a, t.a), vec3<f32>(0.0, 1.0, 1.0), 0.5), vec3<f32>(liquid), 0.5);
        m = 2.0 * m - 1.0;
        m.z = sqrt(abs(1.0 - m.x * m.x - m.y * m.y));
        let n = normalize(m.x * i.binormal + m.y * i.tangent + m.z * i.normal);
        let ndl = clamp(dot(sun_dir(), n), 0.0, 1.0);
        let reflection = normalize(2.0 * ndl * n - sun_dir());
        let c = liquid * ndl + pow(clamp(dot(reflection, v), 0.0, 1.0), 128.0);
        return blend_over(base, vec4<f32>(vec3<f32>(c), c * 2.0));
    }
    // `SeraphimCloakOverlayPS`: no ripple (the secondary is black); the
    // falloff ramp adds nothing and its alpha (1) leaves the reflection
    // whole. Alpha `max(y, 0.25)`.
    let n = compute_normal(i);
    let raw = textureSample(albedo_tex, smp, i.uv);
    let s = textureSample(spec_tex, smp, i.uv);
    let env = environment(reflect(-v, n), 0.0) * s.r;
    let c = to_gamma(raw.rgb) * (g.ambience.rgb + (vec3<f32>(1.0) - g.ambience.rgb) * g.shadow_fill.rgb) + env;
    return blend_over(base, vec4<f32>(c, max(y, 0.25)));
}

// The phase shields' electricity (`PhaseShieldPS` and kin): three lookups
// at their own scales and drifts; colour = (shell + electricity) * pulse.
fn phase_shield(i: MeshOut, age: f32, s1: f32, d1: vec2<f32>, s2: f32, d2: vec2<f32>, s3: f32, d3: vec2<f32>, gain: f32, shell: vec4<f32>, cap: f32) -> vec4<f32> {
    let a = textureSample(lookup_tex, smp, i.uv * s1 + d1 * age);
    let b = textureSample(lookup_tex, smp, i.uv * s2 + d2 * age);
    let c = textureSample(lookup_tex, smp, i.uv * s3 + d3 * age);
    let electricity = a.r * b.b * gain;
    let pulse = vec4<f32>(c.ggg, min(c.g, cap) + electricity);
    return (shell + vec4<f32>(electricity)) * pulse;
}

@fragment fn fs_effect(i: MeshOut) -> SceneOut {
    let age = i.shading.w;
    var c = vec4<f32>(0.0);
    // The glow written, when it isn't the alpha (negative: the alpha).
    var glow = -1.0;
    switch u32(i.shading.x + 0.5) {
        // `EffectPS`.
        case 20u: {
            let t = vec2<f32>(i.uv.x, (i.uv.y + age * 0.0008) * 3.0);
            c = vec4<f32>(albedo_at(t).rgb, (1.0 - textureSample(albedo_tex, smp, i.uv).a) * fade_after(age, 180.0, 0.025));
        }
        // (alpha-tested `d3d_Greater, 0x40`)
        case 21u: {
            c = explosion(i, age);
            if (c.a <= 0.25) { discard; }
        }
        // `EffectFadePS(180, 0.025)`: `EffectVS` leaves the normal zero.
        case 22u: {
            let a = albedo_at(i.uv);
            c = vec4<f32>(a.rgb * compute_light(0.0, 1.0), a.a * MATERIAL_Y * fade_after(age, 180.0, 0.025));
        }
        case 23u, 25u: { c = alpha_fade_shift(i, age, 1.0, -0.008, 180.0, 0.025); }
        case 24u: {
            c = nuke_head(i, age);
            if (c.a <= 0.0588) { discard; }
        }
        case 26u: { c = alpha_fade_shift(i, age, 0.5, -0.006, 150.0, 0.025); }
        // `EffectVertexNormalLoFiVS(1, 1, -0.05, 0, -0.05, -0.025)` +
        // `TwoTexShiftScalePS(0.2, 0.2)`.
        case 27u: {
            let a = albedo_at(i.uv + vec2<f32>(-0.05, 0.0) * age);
            let n = textureSample(normals_tex, smp, i.uv + vec2<f32>(-0.05, -0.025) * age);
            c = vec4<f32>((a.rgb + n.rgb) * 0.2 * a.a, 0.2);
        }
        // `ThreeUVTexShiftScaleLoFiVS(1, 4, 1, 0, 0.025, 0.025, 0.025, 0, 0)` +
        // `TexSubAlphaMaskStaticLoFiPS(1, 0.4)`.
        case 28u: {
            let a = albedo_at(i.uv + vec2<f32>(0.0, 0.025) * age);
            let n = textureSample(normals_tex, smp, i.uv * 4.0 + vec2<f32>(0.025, 0.025) * age);
            c = vec4<f32>(a.rgb - n.rgb, 0.4 * textureSample(albedo_tex, smp, i.uv).a);
        }
        case 29u: { c = shield_impact(i, age); }
        case 30u: { c = cybran_shield_impact(i, age); }
        case 31u: { c = glass(i); }
        // `AlphaFadePS(2, 0.145)`, alpha-tested `d3d_Greater, 0x23`.
        case 32u: {
            let a = albedo_at(i.uv);
            c = vec4<f32>(a.rgb * compute_light(dot(sun_dir(), normalize(i.normal)), shadow_at(i)), a.a * MATERIAL_Y * fade_after(age, 2.0, 0.145));
            if (c.a <= 0.137) { discard; }
        }
        case 33u: { c = cloak(i); }
        // LOUD's cloak techniques: blended over what's behind them
        // (`AlphaBlend_SrcAlpha_InvSrcAlpha_Write_RGB`: no glow), as real
        // LOUD shows them.
        case 48u, 51u, 52u, 53u: {
            c = loud_cloak(i, u32(i.shading.x + 0.5));
            glow = 0.0;
        }
        case 34u: { c = phase_shield(i, age, 0.5, vec2<f32>(0.005, 0.02), 4.0, vec2<f32>(-0.008, 0.008), 0.01, vec2<f32>(-0.0018, 0.0), 1.0, vec4<f32>(0.5, 0.5, 1.0, 1.0), 0.65); }
        case 35u: { c = phase_shield(i, age, 2.0, vec2<f32>(0.005, 0.02), 8.0, vec2<f32>(-0.02, 0.02), 0.03, vec2<f32>(-0.001, 0.0), 0.75, vec4<f32>(0.4, 1.0, 0.6, 0.8), 0.65); }
        // (FA pins the third lookup's v at 4.)
        case 36u: {
            let a = textureSample(lookup_tex, smp, i.uv * 2.0 + vec2<f32>(0.1, 0.5) * age);
            let b = textureSample(lookup_tex, smp, i.uv * 8.0 + vec2<f32>(-0.5, 0.5) * age);
            let l = textureSample(lookup_tex, smp, vec2<f32>(i.uv.x * 0.001 - 0.001 * age, 4.0));
            let electricity = a.r * b.b * 2.0;
            c = (vec4<f32>(1.0, 0.1, 0.2, 0.9) + vec4<f32>(electricity)) * vec4<f32>(l.ggg, min(l.g, 0.8) + electricity);
        }
        case 37u: { c = phase_shield(i, age, 0.5, vec2<f32>(0.005, 0.02), 4.0, vec2<f32>(-0.008, 0.008), 0.01, vec2<f32>(-0.0018, 0.0), 1.0, vec4<f32>(0.5, 0.5, 1.0, 1.0), 0.65); }
        // `CommandFeedbackPS0(fade)`: the albedo, fading over the lifetime
        // (`params.z`) unless it's a rally point (alpha-tested `0x23`).
        case 42u, 43u, 44u: {
            let a = albedo_at(i.uv);
            let t = clamp(age / max(i.params.z, 1e-3), 0.0, 1.0);
            let alpha = select(clamp(a.a * (1.0 - t), 0.0, 1.0), a.a, u32(i.shading.x + 0.5) == 44u);
            if (alpha <= 0.137) { discard; }
            c = vec4<f32>(a.rgb, alpha);
        }
        // `CommandFeedback3` (ping markers): `CommandFeedbackPS0(false)`
        // with no alpha test.
        case 47u: { c = albedo_at(i.uv); }
        // FAF's `SonanceFadePS(3.0)`: unlit and additive, the albedo
        // brightened, weighted by its alpha and the vertex shader's fade.
        case 55u: {
            let a = albedo_at(i.uv);
            c = vec4<f32>(a.rgb * 3.0 * i.shading.y, a.a);
            glow = 0.0;
        }
        // `StunnedUnit`.
        default: { c = vec4<f32>(0.0, 0.0, 0.0, 0.66); }
    }
    let a = clamp(c.a, 0.0, 1.0);
    return scene_out(vec4<f32>(to_target_rgb(c.rgb), a), select(a, glow, glow >= 0.0));
}

// `PositionNormalOffsetVS(0.02)`: phase shield overlays, 0.02 world units
// out along the normal.
@vertex fn vs_overlay(
    @location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32>, @location(3) bone: u32,
    @location(11) tangent: vec3<f32>, @location(12) binormal: vec3<f32>, @location(13) uv1: vec2<f32>,
    @builtin(instance_index) instance: u32,
) -> MeshOut {
    let inst = mesh_instance(instance);
    let m0 = inst.m0;
    let m1 = inst.m1;
    let m2 = inst.m2;
    let m3 = inst.m3;
    let team = inst.team;
    let params = inst.params;
    let bones = inst.bones;
    let shading = inst.shading;
    let offset = 0.02 / max(length(m0.xyz), 1e-4);
    return mesh_vertex(pos + normal * offset, normal, uv, bone, m0, m1, m2, m3, team, params, bones, tangent, binormal, uv1, shading);
}

// `CommandFeedbackVS(scaleTo)`: order feedback and rally points grow with the
// camera's distance (FA's `lodBasis` depth: x1 at 10.5, x15 at 14510) and ease
// from scale 1 to `scaleTo` (0.7; 1.1 for `CommandFeedback2`) over their
// lifetime (`params.z`, seconds; `shading.w` = age).
@vertex fn vs_feedback(
    @location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32>, @location(3) bone: u32,
    @location(11) tangent: vec3<f32>, @location(12) binormal: vec3<f32>, @location(13) uv1: vec2<f32>,
    @builtin(instance_index) instance: u32,
) -> MeshOut {
    let inst = mesh_instance(instance);
    let m0 = inst.m0;
    let m1 = inst.m1;
    let m2 = inst.m2;
    let m3 = inst.m3;
    let team = inst.team;
    let params = inst.params;
    let bones = inst.bones;
    let shading = inst.shading;
    let depth = dot(m3.xyz - g.camera.xyz, g.forward.xyz) * g.forward.w;
    let distance_scale = max(mix(1.0, 15.0, (depth - 10.5) * 0.001), 0.0);
    let scale_to = select(0.7, 1.1, u32(shading.x + 0.5) == 43u);
    let t = clamp(shading.w / max(params.z, 1e-3), 0.0, 1.0);
    // `CommandFeedback3` is `VertexNormalVS`: the mesh as it is.
    let scaled = select(pos * distance_scale * mix(1.0, scale_to, t), pos, u32(shading.x + 0.5) == 47u);
    return mesh_vertex(scaled, normal, uv, bone, m0, m1, m2, m3, team, params, bones, tangent, binormal, uv1, shading);
}
