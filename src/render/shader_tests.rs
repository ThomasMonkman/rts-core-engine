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
