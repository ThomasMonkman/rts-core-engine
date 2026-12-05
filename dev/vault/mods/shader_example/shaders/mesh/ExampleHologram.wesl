// The technique "ExampleHologram": the file's name is the ShaderName that draws with it.
// A mesh shader is one function, `shade`, which gives a pixel its colour (rgb, as it goes to
// the screen) and its glow (a: what the bloom picks up). It imports what it needs from the
// engine's own model shaders: see docs/guides/mod-shaders.md for the list.
import package::models::{MeshOut, albedo_tex, smp, to_gamma, compute_normal, team_of, GLOW_MINIMUM};
import package::globals::g;

// Bands per world unit of height, and how fast they rise (radians per game tick).
const BANDS: f32 = 40.0;
const RISE: f32 = 0.6;

fn shade(i: MeshOut) -> vec4<f32> {
    let albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    let grey = dot(albedo, vec3<f32>(0.3, 0.6, 0.1));
    // Brighter where the surface turns away from the camera.
    let normal = compute_normal(i);
    let to_camera = normalize(g.camera.xyz - i.world);
    let rim = pow(1.0 - clamp(dot(normal, to_camera), 0.0, 1.0), 2.0);
    // Bands of light rising through the unit with game time (`g.params.z`: seconds).
    let band = 0.5 + 0.5 * sin(i.world.y * BANDS - g.params.z * 10.0 * RISE);
    let colour = team_of(i) * (0.25 + grey + rim) * (0.6 + 0.4 * band);
    return vec4<f32>(colour, GLOW_MINIMUM + 0.5 * rim + 0.2 * band);
}
