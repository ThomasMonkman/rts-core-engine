//! Mods' own mesh techniques. A mounted `shaders/mesh/<name>.wesl` (at the
//! root of the files, or in a mod's folder: `/mods/<mod>/shaders/mesh/`)
//! implements the technique `<name>`: a mesh blueprint LOD whose
//! `ShaderName` is that name (any case) draws with the file's
//! `fn shade(i: MeshOut) -> vec4<f32>` (its colour and its glow) where the
//! games' techniques draw with a pixel shader of `models.wesl`.
//!
//! The file is WESL like the renderer's own shaders and imports what it
//! needs from them (`package::models`, `package::globals`): the textures,
//! the lighting and shadow functions, the environment cubes. When the
//! mounted files bring techniques, `models.wesl` is compiled again with
//! them linked in ([`load`]) and the models' pipelines are rebuilt from
//! that (`Models::set_mod_shaders`). A file that doesn't compile, doesn't
//! validate or declares bindings of its own is left out with an error in
//! the log; its meshes draw as `Unit`, moho's fallback for a technique it
//! doesn't have.
//!
//! Render only: the sim never sees a shader. The names of the games' own
//! techniques (`Unit`, `Insect`, ...) can't be taken: those draw by
//! `techniques.rs`.

use crate::engine::vfs::Vfs;
use wgpu::naga;

/// What an instance of the first mod technique carries where the games'
/// techniques carry their `Shading` (`models.wesl`'s `MOD_TECHNIQUES`): the
/// technique table's size.
pub const FIRST: u32 = super::techniques::SLOTS as u32;

/// The built-in modules a mod's shader links against: `models.wesl` and
/// what it imports.
const BUILT_IN: &[(&str, &str)] = &[
    ("package::models", include_str!("shaders/models.wesl")),
    ("package::globals", include_str!("shaders/globals.wesl")),
    ("package::vertex_motion", include_str!("shaders/vertex_motion.wesl")),
    ("package::mesh_data", include_str!("shaders/mesh_data.wesl")),
    ("package::table", include_str!("shaders/table.wesl")),
    ("package::ranges_grid", include_str!("shaders/ranges_grid.wesl")),
    ("package::vision", include_str!("shaders/vision.wesl")),
];

/// One mounted technique file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Technique {
    /// Its technique: the file's stem, lowercased.
    pub name: String,
    /// Where it is mounted.
    pub path: String,
    pub source: String,
}

/// The mod techniques in use: the ones that compiled, and the models'
/// shader with them linked in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModShaders {
    /// Technique names (lowercase); a technique's id is its index.
    pub names: Vec<String>,
    /// `models.wesl` compiled with them (`None`: no techniques, the
    /// built-in shader).
    pub wgsl: Option<String>,
}

impl ModShaders {
    /// The id of technique `name` (lowercase).
    pub fn id(&self, name: &str) -> Option<u32> {
        self.names.iter().position(|n| n == name).map(|i| i as u32)
    }
}

/// The technique a mounted path implements: `/shaders/mesh/<name>.wesl`,
/// or the same inside a mod's folder.
fn technique_of(path: &str) -> Option<String> {
    let lower = path.to_lowercase();
    let parts: Vec<&str> = lower.trim_start_matches('/').split('/').collect();
    let file = match parts.as_slice() {
        ["shaders", "mesh", file] | ["mods", _, "shaders", "mesh", file] => file,
        _ => return None,
    };
    let name = file.strip_suffix(".wesl")?;
    (!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')).then(|| name.to_owned())
}

/// The technique files mounted in `vfs`, in path order. Of two files for
/// one technique the first is used.
pub fn find(vfs: &Vfs) -> Vec<Technique> {
    let mut paths: Vec<(&str, String)> = vfs.paths().filter_map(|p| technique_of(p).map(|name| (p, name))).collect();
    paths.sort();
    let mut found: Vec<Technique> = Vec::new();
    for (path, name) in paths {
        if let Some(first) = found.iter().find(|t| t.name == name) {
            tracing::warn!(technique = name, used = first.path, ignored = path, "two mounted shaders for one mesh technique");
            continue;
        }
        match vfs.read(path).map(String::from_utf8) {
            Ok(Ok(source)) => found.push(Technique { name, path: path.to_owned(), source }),
            Ok(Err(_)) => tracing::error!(path, "mod shader: not UTF-8"),
            Err(e) => tracing::error!(path, "mod shader: {e}"),
        }
    }
    found
}

/// `models.wesl` as WGSL with `techniques` linked in: each one's `shade`
/// behind `mod_shade`, by its index.
pub fn compile(techniques: &[&Technique]) -> Result<String, String> {
    let module = |path: &str| path.parse::<wesl::syntax::ModulePath>().expect("a module path");
    let mut resolver = wesl::resolver::VirtualResolver::new();
    for (path, source) in BUILT_IN {
        resolver.add_module(module(path), (*source).into());
    }
    let mut hook = String::from("import package::models::MeshOut;\n");
    let mut cases = String::new();
    for (id, technique) in techniques.iter().enumerate() {
        resolver.add_module(module(&format!("package::mods::m{id}")), technique.source.as_str().into());
        hook.push_str(&format!("import package::mods::m{id};\n"));
        cases.push_str(&format!("        case {id}u: {{ return m{id}::shade(i); }}\n"));
    }
    hook.push_str(&format!("fn mod_shade(i: MeshOut, id: u32) -> vec4<f32> {{\n    switch id {{\n{cases}        default: {{ return vec4<f32>(1.0, 0.0, 1.0, 0.0); }}\n    }}\n}}\n"));
    resolver.add_module(module("package::mod_techniques"), hook.into());
    let compiled = wesl::Compiler::default().with_resolver(resolver).compile_module(&module("package::models")).map_err(|e| named(e.to_string(), techniques))?;
    let wgsl = compiled.to_string();
    validate(&wgsl).map_err(|e| named(e, techniques))?;
    Ok(wgsl)
}

/// A compiler message with the generated module names (`package::mods::m0`,
/// `package_mods_m0_`) read back as the files they stand for.
fn named(mut message: String, techniques: &[&Technique]) -> String {
    for (id, technique) in techniques.iter().enumerate().rev() {
        message = message.replace(&format!("package::mods::m{id}"), &technique.path).replace(&format!("package_mods_m{id}_"), &format!("{}: ", technique.name));
    }
    message
}

/// The resource bindings a WGSL module declares: (group, binding).
fn bindings(module: &naga::Module) -> std::collections::BTreeSet<(u32, u32)> {
    module.global_variables.iter().filter_map(|(_, v)| v.binding.as_ref().map(|b| (b.group, b.binding))).collect()
}

fn parse(wgsl: &str) -> Result<naga::Module, String> {
    naga::front::wgsl::parse_str(wgsl).map_err(|e| e.emit_to_string(wgsl))
}

/// What wgpu would check when the pipelines are made, done here so a
/// mod's mistake is an error in the log and not a lost device: the module
/// parses and validates, and binds nothing the built-in one doesn't (the
/// pipelines' layouts are the built-in shader's).
fn validate(wgsl: &str) -> Result<(), String> {
    let module = parse(wgsl)?;
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).map_err(|e| e.emit_to_string(wgsl))?;
    let built_in = bindings(&parse(super::models::SHADER).expect("the built-in models shader"));
    match bindings(&module).difference(&built_in).next() {
        Some((group, binding)) => Err(format!("it declares a binding of its own (@group({group}) @binding({binding})): a mod's shader reads the textures and uniforms the models' shader has")),
        None => Ok(()),
    }
}

/// The mounted technique files, compiled: each on its own first, so one
/// mod's broken file costs only its own technique.
pub fn load(vfs: &Vfs) -> ModShaders {
    build(find(vfs))
}

/// [`load`] for technique files already read.
pub fn build(found: Vec<Technique>) -> ModShaders {
    if found.is_empty() {
        return ModShaders::default();
    }
    let mut good: Vec<&Technique> = Vec::new();
    let mut last = None;
    for technique in &found {
        match compile(&[technique]) {
            Ok(wgsl) => {
                good.push(technique);
                last = Some(wgsl);
            }
            Err(e) => tracing::error!(path = technique.path, technique = technique.name, "mod shader left out (its meshes draw as Unit): {e}"),
        }
    }
    let wgsl = match good.len() {
        0 => return ModShaders::default(),
        1 => last,
        _ => match compile(&good) {
            Ok(wgsl) => Some(wgsl),
            Err(e) => {
                tracing::error!("mod shaders left out: they compile one by one but not together: {e}");
                return ModShaders::default();
            }
        },
    };
    for technique in &good {
        tracing::info!(technique = technique.name, path = technique.path, "mod shader in use");
    }
    ModShaders { names: good.iter().map(|t| t.name.clone()).collect(), wgsl }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn technique(name: &str, source: &str) -> Technique {
        Technique { name: name.into(), path: format!("/mods/test/shaders/mesh/{name}.wesl"), source: source.into() }
    }

    const TINTED: &str = "
        import package::models::{MeshOut, albedo_tex, smp, to_gamma, compute_normal, compute_light, shadow_at, sun_dir, GLOW_MINIMUM};
        const TINT: vec3<f32> = vec3<f32>(1.0, 0.6, 0.2);
        fn shade(i: MeshOut) -> vec4<f32> {
            let albedo = to_gamma(textureSample(albedo_tex, smp, i.uv).rgb);
            let light = compute_light(dot(sun_dir(), compute_normal(i)), shadow_at(i));
            return vec4<f32>(albedo * TINT * light, GLOW_MINIMUM);
        }";

    #[test]
    fn paths_name_their_technique() {
        assert_eq!(technique_of("/shaders/mesh/hologram.wesl").as_deref(), Some("hologram"));
        assert_eq!(technique_of("/mods/My Mod/Shaders/Mesh/NomadsUnit.wesl").as_deref(), Some("nomadsunit"));
        assert_eq!(technique_of("/mods/a/b/shaders/mesh/x.wesl"), None);
        assert_eq!(technique_of("/shaders/mesh/x.wgsl"), None);
        assert_eq!(technique_of("/shaders/mesh/bad name.wesl"), None);
        assert_eq!(technique_of("/shaders/terrain/x.wesl"), None);
    }

    /// No techniques: the module compiled at run time is the one `build.rs`
    /// made, so the two compilers agree and `BUILT_IN` lists every import.
    #[test]
    fn nothing_linked_is_the_built_in_shader() {
        let wgsl = compile(&[]).expect("models.wesl compiles at run time");
        assert_eq!(bindings(&parse(&wgsl).unwrap()), bindings(&parse(super::super::models::SHADER).unwrap()));
        assert!(wgsl.contains("fn fs_mesh"));
    }

    #[test]
    fn techniques_link_in_by_id() {
        let a = technique("tinted", TINTED);
        let b = technique("flatred", "import package::models::MeshOut;\nfn shade(i: MeshOut) -> vec4<f32> { return vec4<f32>(1.0, 0.0, 0.0, 0.0); }");
        let shaders = build(vec![a, b]);
        assert_eq!(shaders.names, ["tinted", "flatred"]);
        assert_eq!(shaders.id("flatred"), Some(1));
        assert_eq!(shaders.id("unit"), None);
        let wgsl = shaders.wgsl.expect("a linked shader");
        assert!(wgsl.contains("TINT") && wgsl.contains("case 1u"), "both techniques are in the module");
    }

    /// A broken file is left out; the others still draw.
    #[test]
    fn a_broken_technique_costs_only_itself() {
        let cases = [
            ("syntax", "fn shade(i: MeshOut) -> vec4<f32> { return oops; }"),
            ("no_shade", "const X: f32 = 1.0;"),
            ("wrong_type", "import package::models::MeshOut;\nfn shade(i: MeshOut) -> vec3<f32> { return vec3<f32>(0.0); }"),
            (
                "own_binding",
                "import package::models::{MeshOut, smp};\n@group(1) @binding(9) var mine: texture_2d<f32>;\nfn shade(i: MeshOut) -> vec4<f32> { return textureSample(mine, smp, i.uv); }",
            ),
        ];
        for (name, source) in cases {
            let broken = technique(name, source);
            assert!(compile(&[&broken]).is_err(), "{name} should not compile");
            let shaders = build(vec![broken, technique("tinted", TINTED)]);
            assert_eq!(shaders.names, ["tinted"], "{name}");
            assert!(shaders.wgsl.is_some());
        }
        assert_eq!(build(vec![technique("syntax", "nonsense")]), ModShaders::default());
    }

    /// The example mod's technique (`docs/guides/mod-shaders.md`) compiles
    /// against the shaders as they are: a rename of something it imports
    /// shows up here.
    #[test]
    fn the_example_mod_compiles() {
        let source = include_str!("../../dev/vault/mods/shader_example/shaders/mesh/ExampleHologram.wesl");
        let shaders = build(vec![technique("examplehologram", source)]);
        assert_eq!(shaders.names, ["examplehologram"]);
    }
}
