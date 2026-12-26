// Mods' own mesh techniques (`render/mod_shaders.rs`): `fs_mesh` calls
// `mod_shade` for a mesh whose `ShaderName` a mounted
// `shaders/mesh/<name>.wesl` implements. This is the module as built in,
// with no mods: when the mounted files bring techniques, the renderer
// writes one in its place that switches between their `shade` functions,
// and compiles `models.wesl` again with it.
import package::models::MeshOut;

fn mod_shade(i: MeshOut, id: u32) -> vec4<f32> {
    return vec4<f32>(1.0, 0.0, 1.0, 0.0);
}
