//! The per-frame uniforms every scene shader shares (bind group 0), in one
//! place for Rust and WGSL so the declarations can't drift: camera, light,
//! overlay, and the sun shadows (cascade matrices + the terrain horizon map).

use bytemuck::{Pod, Zeroable};

/// Cascades the sun shadow map has (texture array layers).
pub const CASCADES: usize = 3;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Globals {
    pub view_proj: [[f32; 4]; 4],
    /// From the sun (models' lighting).
    pub light_dir: [f32; 4],
    /// x = water height (or -1e9 without water), y = wall-clock time (s;
    /// interface pulses: command lines, resource icons), z = game time the
    /// frame shows (s: the sim tick plus the frame's fraction of the next,
    /// frozen while paused). Moho feeds its shaders' `Time` (water, mesh,
    /// terrain, sky, particles) from the game clock, so those read z x 10.
    pub params: [f32; 4],
    /// x = overlay on (0/1), y = mode (0 nav, 1 threat), zw = world extent.
    pub overlay: [f32; 4],
    /// Eye position.
    pub camera: [f32; 4],
    /// Camera forward (unit); w: its LOD scale (`cam_SetLOD`), which the
    /// shaders' LOD cutoffs multiply view depth by.
    pub forward: [f32; 4],
    /// Sun view-projection per cascade.
    pub light_vp: [[[f32; 4]; 4]; CASCADES],
    /// View depth where cascades 0 and 1 end, cascades in use (0 = no
    /// shadows), 1 / shadow map size.
    pub shadow: [f32; 4],
    /// Terrain horizon map: 1 / map width, 1 / map height, on (0/1).
    pub horizon: [f32; 4],
    /// The map's sun colour (FA's `sunDiffuse`); w = `lightMultiplier`.
    pub sun_color: [f32; 4],
    /// The map's ambient light (`sunAmbient`); w = log2(environment cube
    /// face size / 256): FAF picks cube mips as if faces were 256 texels.
    pub ambience: [f32; 4],
    /// The map's shadow fill colour (`shadowFill`).
    pub shadow_fill: [f32; 4],
    /// Fog of war: x = on (0/1), yz = the fog grid's world extent.
    pub fog: [f32; 4],
    /// The terrain mesh this frame: x = its sample step (level of detail),
    /// yz = the map's width and height in cells (0 before it loads).
    pub terrain: [f32; 4],
    /// Sun shadows: x = view depth where they end (the last cascade's end:
    /// `ren_ShadowLOD` over the LOD scale, or where the view meets the
    /// ground); nothing past it is shadowed.
    pub shadow_reach: [f32; 4],
    /// x = `graphics_Fidelity` (0 low, 1 medium, 2 high), y = the look
    /// (`Look`: 0 classic, 1 FAF, 2 LOUD), z = the tier of mesh techniques
    /// they give (`techniques::tier`).
    pub graphics: [f32; 4],
    /// Fog of war's vision circles' grid (`render/vision.rs`): origin
    /// (world xz), cell size, circles (0: none).
    pub vision: [f32; 4],
    /// Its cells across and down.
    pub vision_dims: [u32; 4],
    /// The map's water for the mesh shaders: surface (0: none), abyss; w:
    /// FAF's advanced water.
    pub water: [f32; 4],
    /// Per mesh technique (`Shading`), for this frame's look and Fidelity
    /// (`techniques::table`): the unit pass's pixel shader (`techniques::Ps`)
    /// in the low byte, its environment cube (`techniques::Env`) above it.
    pub mesh_ps: [[u32; 4]; super::techniques::SLOTS / 4],
}

/// The scene frame's format: gamma-space colour, as D3D9 FA's framebuffer
/// held it, so blending (additive effects above all) matches FA; the bloom's
/// final add converts it for the sRGB surface.
pub const FRAME_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// The scene pass's second colour target: each pixel's glow, which the
/// bloom (`bloom.rs`) blurs and adds back. FA keeps it in the frame's alpha;
/// a separate target leaves our alpha free for blending. A float, so each
/// value arrives whole: the bloom's copy cuts it to the frame alpha's 8 bits
/// the way the real game's does (`bloom.wesl` `frame_alpha`), which a
/// `R8Unorm` target's own rounding doesn't match (`glowMinimum`, 0.01, is
/// 2.55 / 255: 2 in the game, 3 here).
pub const GLOW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;

/// What a scene pipeline does to the glow target (FA's `Write_RGB` versus
/// `Write_RGBA` alpha states).
#[derive(Clone, Copy)]
pub enum GlowWrite {
    /// Leaves it (`Write_RGB`): terrain, particles, blended meshes.
    Keep,
    /// Writes `@location(1)`'s red.
    Replace,
    /// Blends `@location(1)` in with this state (shields).
    Blend(wgpu::BlendState),
}

/// The scene pass's colour targets for a pipeline: the frame (`format`,
/// `blend`) and the glow.
pub fn scene_targets(format: wgpu::TextureFormat, blend: Option<wgpu::BlendState>, glow: GlowWrite) -> [Option<wgpu::ColorTargetState>; 2] {
    let (glow_blend, write_mask) = match glow {
        GlowWrite::Keep => (None, wgpu::ColorWrites::empty()),
        GlowWrite::Replace => (None, wgpu::ColorWrites::RED),
        GlowWrite::Blend(b) => (Some(b), wgpu::ColorWrites::RED),
    };
    [Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL }), Some(wgpu::ColorTargetState { format: GLOW_FORMAT, blend: glow_blend, write_mask })]
}


/// The pipeline constant for `terrain.wesl`'s `frag_rhw` on `device`:
/// `FRAG_W_IS_CLIP_W` is 1 where a fragment's position holds the clip w
/// itself, 0 where it holds 1 / w as WGSL says. D3D's `SV_Position.w` is w
/// and naga's HLSL passes it on unchanged, so DX12 is the 1. An override,
/// not a uniform: naga folds it away, so Vulkan's and Metal's shaders don't
/// carry the check. (The water's refraction offset is scaled by it:
/// without this, DX12's was w squared times too long and read the frame's
/// far edges.) wgpu's noop device counts as DX12: it records the
/// precompiled DX12 set (`dx12_shaders::record_every_stage`), whose stages
/// must be the ones a DX12 device asks for.
pub fn frag_w(device: &wgpu::Device) -> (&'static str, f64) {
    let clip_w = matches!(device.adapter_info().backend, wgpu::Backend::Dx12 | wgpu::Backend::Noop);
    ("FRAG_W_IS_CLIP_W", f64::from(u8::from(clip_w)))
}

/// Bind group 0's layout, as `globals.wesl` declares it: the uniforms and
/// the textures and buffers every scene shader may read.
pub fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let vision_entry = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    };
    crate::render::bind_group_layout(device, &wgpu::BindGroupLayoutDescriptor {
        label: Some("scene: globals layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                count: None,
            },
            wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            // Sun shadows: cascades, comparison sampler, terrain horizon.
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2Array, multisampled: false },
                count: None,
            },
            wgpu::BindGroupLayoutEntry { binding: 4, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison), count: None },
            wgpu::BindGroupLayoutEntry {
                binding: 5,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                count: None,
            },
            // The `<aeon>` and `<seraphim>` environment cubes.
            wgpu::BindGroupLayoutEntry {
                binding: 15,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::Cube, multisampled: false },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 16,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::Cube, multisampled: false },
                count: None,
            },
            // Environment cube, BRDF lookup, their sampler.
            wgpu::BindGroupLayoutEntry {
                binding: 6,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::Cube, multisampled: false },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 7,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                count: None,
            },
            wgpu::BindGroupLayoutEntry { binding: 8, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            wgpu::BindGroupLayoutEntry {
                binding: 9,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                count: None,
            },
            // The terrain's heights (decal and tread grids).
            wgpu::BindGroupLayoutEntry {
                binding: 10,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            },
            // FA's insect lookup (Cybran units at Medium Fidelity).
            wgpu::BindGroupLayoutEntry {
                binding: 11,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                count: None,
            },
            // The map's water ramp (FAF's water tint on meshes).
            wgpu::BindGroupLayoutEntry {
                binding: 17,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                count: None,
            },
            // Fog of war's vision circles: circles, grid cells, lists.
            vision_entry(12),
            vision_entry(13),
            vision_entry(14),
        ],
    })
}
