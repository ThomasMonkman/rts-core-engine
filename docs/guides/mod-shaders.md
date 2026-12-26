# Mod shaders

A mod can draw its meshes with a shader of its own. This is the engine's own extension: the real
game takes a whole replacement `mesh.fx` (HLSL, DirectX 9 effects), which this engine doesn't run
(its `mesh.fx` shaders are ported by hand, see [rendering.md](../architecture/rendering.md)). A mod
written for this engine ships WESL instead, the language the engine's own shaders are in
([WESL](https://wesl-lang.dev) is WGSL plus imports).

Code: `src/render/mod_shaders.rs`. Example mod: `dev/vault/mods/shader_example`.

## What a mod provides

1. **A technique file**: `shaders/mesh/<Name>.wesl` in the mod's folder
   (`/mods/<mod>/shaders/mesh/<Name>.wesl`; a featured mod mounted at the root can use
   `/shaders/mesh/<Name>.wesl`). The file's name is the technique's name. Letters, digits and `_`
   only; case doesn't matter.
2. **A mesh that names it**: a mesh blueprint LOD with `ShaderName = '<Name>'`. A mod usually sets
   it on its own units' blueprints, or on existing ones from a `Blueprints.lua` hook
   (`ModBlueprints`), as the example does.

The file defines one function:

```wgsl
import package::models::{MeshOut, albedo_tex, smp, to_gamma, compute_normal, compute_light, shadow_at, sun_dir, GLOW_MINIMUM};

fn shade(i: MeshOut) -> vec4<f32> {
    let albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
    let light = compute_light(dot(sun_dir(), compute_normal(i)), shadow_at(i));
    return vec4<f32>(albedo * light, GLOW_MINIMUM);
}
```

- `rgb`: the pixel's colour as it goes to the screen (gamma space, like the games' own shaders;
  no tone mapping follows).
- `a`: its glow, 0 to 1: what the bloom picks up. `GLOW_MINIMUM` for none.

It can have its own constants and helper functions. They can't clash with another mod's: each
file is its own module.

## What it can use

Anything in the engine's model shader (`src/render/shaders/models.wesl`) and globals
(`src/render/shaders/globals.wesl`) can be imported. The ones meant for it:

| From `package::models` | |
|---|---|
| `MeshOut` | The pixel's inputs: `uv` (albedo and spec-team coordinates), `uv1` (normal map coordinates), `world` (position), `normal` / `tangent` / `binormal` (world space), `team` (rgb: the army's colour, negative red for none; a: fraction complete or health) |
| `albedo_tex`, `spec_tex`, `normals_tex`, `lookup_tex`, `smp` | The LOD's `AlbedoName`, `SpecularName`, `NormalsName` and `LookupName` (else `SecondaryName`) textures and their sampler. The albedo samples as linear colour: `to_gamma` gives the texture's own values, which the games' maths expects |
| `compute_normal(i)` | The normal-mapped surface normal (world space) |
| `sun_dir()`, `shadow_at(i)`, `compute_light(n_dot_l, shadow)` | The sun's direction, its shadow on this pixel (0 to 1), and the games' light: sun, ambient and shadow fill |
| `view_direction(world)`, `environment(direction, lod)` | The view direction as the mounted game's shaders have it, and the map's environment cube |
| `team_of(i)`, `team_factor(i)` | The army's colour, and 0 for a mesh with none |
| `pbr(i, albedo, metallic, roughness, normal, facing, ao)` | FAF's physically based lighting |
| `GLOW_MINIMUM` | The glow every lit mesh writes at least |

| From `package::globals` | |
|---|---|
| `g` | The frame's uniforms: `g.camera.xyz`, `g.params.z` (game time in seconds), `g.sun_color` (rgb, w: the light multiplier), `g.ambience.rgb`, `g.shadow_fill.rgb` |

A test compiles the example mod against the engine's shaders, so a rename of any of these is
caught there. They are not a frozen interface yet: a mod's shader may need a touch-up after an
engine update.

## Limits (for now)

- **New technique names only.** The games' own names (`Unit`, `Insect`, `Aeon`, `Seraphim`, ...)
  draw by the engine's ports and can't be replaced by a file.
- **The opaque unit pass only.** A mod technique is drawn like `Unit`: depth written, back faces
  culled, no blending, one pass. Transparent, additive and multi-pass techniques aren't available.
- **Pixel shading only.** The vertex shader is the engine's.
- **No bindings of its own.** A file that declares a texture or uniform is rejected; it reads the
  mesh's four textures and the engine's uniforms.
- **Render only.** Shaders never touch the sim, so they can't desync a game, and players without
  the mod's shader still play the same game.

## When a shader is wrong

Each file is compiled and validated when the session's files are mounted. One that fails is left
out and logged, with the compiler's message:

```
ERROR mod shader left out (its meshes draw as Unit): ... path="/mods/x/shaders/mesh/y.wesl"
```

Its meshes then draw as `Unit`, which is also what the real game does for a technique it doesn't
have. The other mods' techniques are unaffected. A technique in use logs `mod shader in use`.
Shaders are read once per session: restart the session after an edit.

## Try the example

```sh
cargo run -- --no-ai --vault dev/vault --mod 7b1d2c4e-shader-example \
    --script dev/scenes/visual/mod_shader.lua --camera 400,600,12
```

UEF tech 1 tanks of four armies, drawn by `ExampleHologram.wesl`: the army's colour with bands of
light rising through them. Without `--mod` they are ordinary tanks.
