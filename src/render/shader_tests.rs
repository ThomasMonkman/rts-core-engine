//! Checks the compiled shaders without a GPU, so CI (no graphics driver)
//! catches what the WESL compiler lets through: `build.rs` only links the
//! modules, and wgpu validates the WGSL when a pipeline is made, on a
//! machine that has a device.

use wgpu::naga;

/// Every WGSL module `build.rs` wrote parses and passes naga's validation,
/// as wgpu's `create_shader_module` checks it.
#[test]
fn compiled_shaders_are_valid() {
    let dir = std::path::Path::new(env!("OUT_DIR"));
    let mut checked = Vec::new();
    for entry in std::fs::read_dir(dir).expect("OUT_DIR") {
        let path = entry.expect("OUT_DIR entry").path();
        if path.extension().is_none_or(|e| e != "wgsl") {
            continue;
        }
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let source = std::fs::read_to_string(&path).expect("shader source");
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{name}.wesl: {}", e.emit_to_string(&source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name}.wesl: {}", e.emit_to_string(&source)));
        checked.push(name);
    }
    // The modules the renderer can't draw a game without.
    for root in ["models", "terrain", "particles", "scene", "ui"] {
        assert!(checked.iter().any(|c| c == root), "no compiled {root}.wgsl in {}", dir.display());
    }
}

/// No function takes by value a struct with a member in a `vec3`'s last
/// four bytes (`table.wesl` `Row`: `flags` after `position`, `mesh` after
/// `scale`). Qualcomm's Vulkan drivers (Adreno X1 on Windows, Adreno 6xx on
/// Android) read the members after the `vec3` four bytes late in the
/// callee when the struct was loaded whole from a buffer (gfx-rs/wgpu
/// #10621), which no other driver shows: helpers take the fields.
#[test]
fn no_function_takes_a_struct_with_a_packed_vec3() {
    let dir = std::path::Path::new(env!("OUT_DIR"));
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).expect("OUT_DIR") {
        let path = entry.expect("OUT_DIR entry").path();
        if path.extension().is_none_or(|e| e != "wgsl") {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("shader source");
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{}: {}", path.display(), e.emit_to_string(&source)));
        let packed = |ty: naga::Handle<naga::Type>| {
            let naga::TypeInner::Struct { members, .. } = &module.types[ty].inner else { return false };
            members.windows(2).any(|m| matches!(module.types[m[0].ty].inner, naga::TypeInner::Vector { size: naga::VectorSize::Tri, .. }) && m[1].offset == m[0].offset + 12)
        };
        for (_, function) in module.functions.iter() {
            for argument in &function.arguments {
                if packed(argument.ty) {
                    let name = |n: &Option<String>| n.clone().unwrap_or_else(|| "?".into());
                    found.push(format!("{}: fn {}({}: {})", path.display(), name(&function.name), name(&argument.name), name(&module.types[argument.ty].name)));
                }
            }
        }
    }
    assert!(found.is_empty(), "pass the fields instead:\n{}", found.join("\n"));
}

/// Every compiled shader translates to HLSL, as wgpu's DX12 backend does
/// when it makes a pipeline (Windows, `--gpu-backend dx12`), for both of
/// its compilers' shader models (FXC: 5.1; DXC: 6.0 up). What the HLSL
/// compiler then makes of it only a Windows machine can say.
#[test]
fn compiled_shaders_translate_to_hlsl() {
    use ::naga::back::hlsl;
    let dir = std::path::Path::new(env!("OUT_DIR"));
    let mut failed = Vec::new();
    for entry in std::fs::read_dir(dir).expect("OUT_DIR") {
        let path = entry.expect("OUT_DIR entry").path();
        if path.extension().is_none_or(|e| e != "wgsl") {
            continue;
        }
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let source = std::fs::read_to_string(&path).expect("shader source");
        let module = ::naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(&source)));
        let info = ::naga::valid::Validator::new(::naga::valid::ValidationFlags::all(), ::naga::valid::Capabilities::all()).validate(&module).unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(&source)));
        // (Overrides at their defaults, as a pipeline made without constants has them.)
        let (module, info) = ::naga::back::pipeline_constants::process_overrides(&module, &info, None, &Default::default()).unwrap_or_else(|e| panic!("{name}: {e}"));
        for shader_model in [hlsl::ShaderModel::V5_1, hlsl::ShaderModel::V6_0] {
            let options = hlsl::Options { shader_model, fake_missing_bindings: true, special_constants_binding: Some(hlsl::BindTarget { space: 0, register: 0, binding_array_size: None, dynamic_storage_buffer_offsets_index: None, restrict_indexing: true }), ..Default::default() };
            let pipeline = hlsl::PipelineOptions::default();
            let mut out = String::new();
            match hlsl::Writer::new(&mut out, &options, &pipeline).write(&module, &info, None) {
                Ok(reflection) => {
                    for (entry, written) in module.entry_points.iter().zip(&reflection.entry_point_names) {
                        if let Err(e) = written {
                            failed.push(format!("{name} {} ({shader_model:?}): {e}", entry.name));
                        }
                    }
                }
                Err(e) => failed.push(format!("{name} ({shader_model:?}): {e}")),
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// A name DXC reads its source back under (`render::shader_label`).
fn dxc_safe(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// Shader module labels become names DXC takes as a source's file name,
/// still readable in captures.
#[test]
fn shader_labels_are_names_dxc_reads() {
    let label = super::shader_label;
    assert_eq!(label("scene: shader"), "scene.shader");
    assert_eq!(label("frame compute: meshes"), "frame_compute.meshes");
    assert_eq!(label("lab: models shader"), "lab.models_shader");
    assert_eq!(label("a:\tb (c)/d"), "a._b__c__d");
    assert_eq!(label("SMAA.shader"), "SMAA.shader");
    for raw in ["scene: shader", "a:b", "x: y: z", "é ü", "C:\\x", "with space", "tab\there", "interface: strategic icons"] {
        assert!(dxc_safe(&label(raw)), "{raw:?} -> {:?}", label(raw));
    }
}

/// Every shader module in the crate is made by `render::shader_module`,
/// so its label is one DXC reads (`shader_label`).
#[test]
fn every_shader_module_is_made_by_shader_module() {
    fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("source folder") {
            let path = entry.expect("source entry").path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for dir in ["src", "crates", "benches", "tests"] {
        if root.join(dir).is_dir() {
            sources(&root.join(dir), &mut files);
        }
    }
    let helper = root.join("src").join("render").join("mod.rs");
    let mut direct = Vec::new();
    let mut through_helper = 0;
    for path in &files {
        let text = std::fs::read_to_string(path).expect("source");
        for (n, line) in text.lines().enumerate() {
            if line.contains(concat!(".create_", "shader_module(")) && !(*path == helper && line.contains("Some(&label)")) {
                direct.push(format!("{}:{}", path.display(), n + 1));
            }
            through_helper += line.matches("render::shader_module(").count();
        }
    }
    assert!(direct.is_empty(), "make shader modules with render::shader_module (DXC needs plain names):\n{}", direct.join("\n"));
    assert!(through_helper >= 15, "only {through_helper} calls of render::shader_module found");
}

/// Every bind group layout, pipeline layout and pipeline in the crate is
/// made by `render::bind_group_layout` / `pipeline_layout` /
/// `render_pipeline` / `compute_pipeline`, so a DX12 device can take the
/// pipelines' shaders precompiled (`render::dx12_shaders` writes each
/// stage's HLSL from the layouts those noted).
#[test]
fn every_pipeline_is_made_through_render() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let own = [root.join("src").join("render").join("mod.rs"), root.join("src").join("render").join("dx12_shaders.rs")];
    let mut direct = Vec::new();
    for entry in walkdir::WalkDir::new(root.join("src")).into_iter().chain(walkdir::WalkDir::new(root.join("benches"))).flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "rs") || own.iter().any(|o| o == path) {
            continue;
        }
        let text = std::fs::read_to_string(path).expect("source");
        for (n, line) in text.lines().enumerate() {
            for made in ["bind_group_layout", "pipeline_layout", "render_pipeline", "compute_pipeline"] {
                if line.contains(&format!(".create_{made}(")) {
                    direct.push(format!("{}:{}: use render::{made}", path.display(), n + 1));
                }
            }
        }
    }
    assert!(direct.is_empty(), "{}", direct.join("\n"));
}
