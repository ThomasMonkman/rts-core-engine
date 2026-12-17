//! The shader lab: the models' real pipelines and shader on a GPU device,
//! with no engine and no game data, so CI can run it on a software GPU
//! (Mesa's lavapipe) and gate every pull request on the unit shaders.
//!
//! Two tests:
//!
//! - [`unit_shaders_match_their_sheet`] draws a sphere with made-up textures
//!   under a fixed sun through every pixel shader of the unit pass
//!   (`techniques::Ps`), each by a look, Fidelity and technique whose
//!   `mesh.fx` block names it, and compares the contact sheet with
//!   `tests/golden/shader_lab/unit_shaders.png`. A lighting change in any of
//!   them shows as a tile that differs.
//! - [`lighting_matches_hand_worked_numbers`] runs `lab.wesl`: lighting
//!   functions called with known inputs, their results read back as floats
//!   and compared with numbers worked by hand from the games' `mesh.fx`. A
//!   port error is a wrong number, not a picture someone must judge.
//!
//! Without a GPU adapter both skip, unless `RTS_REQUIRE_GPU=1` (CI sets it:
//! a missing driver there must fail, not pass by skipping).

use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;

use super::super::globals::{self, Globals, CASCADES, FRAME_FORMAT, GLOW_FORMAT};
use super::super::golden;
use super::super::look::Look;
use super::super::techniques::{self, Ps};
use super::{texture_group, MeshVertex, Models, SHADER, VERTEX_LAYOUTS};
use crate::render::frame_compute::{self, AssetRow, FrameCompute, Instance};
use crate::engine::api::mesh::Shading;

const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// The adapter's name, once [`device`] has found one.
static ADAPTER: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// A device on whatever adapter the machine has; `None` (the test skips)
/// without one (or, in CI, on Windows' software rasteriser), unless
/// `RTS_REQUIRE_GPU` is set.
fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let found = pollster::block_on(async {
        let (_, adapter) = rts_core_engine::hardware::windowless_adapter().await.ok()?;
        let info = adapter.get_info();
        eprintln!("shader lab: {} ({:?})", info.name, info.backend);
        // Windows' software rasteriser (WARP), all a GPU-less Windows CI
        // runner has: the sheet ran on past ten minutes there. Skipped in CI
        // (`CI`, which GitHub sets) as no adapter is; Linux CI draws the lab
        // on lavapipe. A local run on WARP still draws it.
        if info.name.contains("Microsoft Basic Render Driver") && std::env::var_os("CI").is_some() {
            return None;
        }
        let _ = ADAPTER.set(info.name.clone());
        adapter.request_device(&wgpu::DeviceDescriptor { label: Some("shader lab"), ..Default::default() }).await.ok()
    });
    if found.is_none() {
        assert!(std::env::var_os("RTS_REQUIRE_GPU").is_none(), "shader lab: no GPU adapter, and RTS_REQUIRE_GPU is set");
        eprintln!("skipping the shader lab: no GPU adapter");
    }
    found
}

fn byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// A `size` x `size` texture whose texel at (u, v) (its centre, 0..1) is
/// `texel(u, v)`, with every level down to one texel, each the box average
/// of the one above. The wreckage shaders tile the spec texture ten times
/// over the sphere: with one level that aliases, and each GPU picks
/// different texels.
fn texture(device: &wgpu::Device, queue: &wgpu::Queue, label: &str, size: u32, format: wgpu::TextureFormat, texel: impl Fn(f32, f32) -> [f32; 4]) -> wgpu::TextureView {
    let mut level: Vec<[f32; 4]> = (0..size * size).map(|i| texel(((i % size) as f32 + 0.5) / size as f32, ((i / size) as f32 + 0.5) / size as f32)).collect();
    let mut data: Vec<u8> = level.iter().flat_map(|t| t.map(byte)).collect();
    let (mut side, mut levels) = (size, 1);
    while side > 1 {
        let half = side / 2;
        level = (0..half * half)
            .map(|i| {
                let (x, y) = (i % half * 2, i / half * 2);
                let at = |dx: u32, dy: u32| level[((y + dy) * side + x + dx) as usize];
                let (a, b, c, d) = (at(0, 0), at(1, 0), at(0, 1), at(1, 1));
                [0, 1, 2, 3].map(|k| (a[k] + b[k] + c[k] + d[k]) * 0.25)
            })
            .collect();
        data.extend(level.iter().flat_map(|t| t.map(byte)));
        side = half;
        levels += 1;
    }
    let tex = device.create_texture_with_data(
        queue,
        &wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &data,
    );
    tex.create_view(&wgpu::TextureViewDescriptor { label: Some(label), ..Default::default() })
}

/// An environment cube of `size`-texel faces with every level down to one
/// texel: face `f` at level `l` is `texel(f, l)` throughout, so a shader's
/// choice of level (its roughness) shows as a change of colour.
fn cube(device: &wgpu::Device, queue: &wgpu::Queue, label: &str, size: u32, texel: impl Fn(u32, u32) -> [f32; 3]) -> wgpu::TextureView {
    let levels = size.ilog2() + 1;
    let mut data = Vec::new();
    for face in 0..6 {
        for level in 0..levels {
            let side = size >> level;
            let [r, g, b] = texel(face, level).map(byte);
            for _ in 0..side * side {
                data.extend([r, g, b, 255]);
            }
        }
    }
    let tex = device.create_texture_with_data(
        queue,
        &wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 6 },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &data,
    );
    tex.create_view(&wgpu::TextureViewDescriptor { label: Some(label), dimension: Some(wgpu::TextureViewDimension::Cube), ..Default::default() })
}

/// What the scene binds beside the uniforms (group 0), made up.
struct Surroundings {
    /// The default, `<aeon>` and `<seraphim>` environment cubes.
    cubes: [wgpu::TextureView; 3],
    /// FAF's BRDF lookup, and the base game's insect lookup.
    brdf: wgpu::TextureView,
    insect: wgpu::TextureView,
}

/// The lab's stage: the models' pipelines over the scene's group 0 layout,
/// with stand-ins for everything a unit shader doesn't read.
struct Lab {
    device: wgpu::Device,
    queue: wgpu::Queue,
    layout: wgpu::BindGroupLayout,
    models: Models,
    globals: wgpu::Buffer,
    /// Group 2 of the models' pipelines (their instances).
    mesh_layout: wgpu::BindGroupLayout,
}

impl Lab {
    fn new() -> Option<Self> {
        let (device, queue) = device()?;
        let layout = globals::layout(&device);
        let mesh_layout = frame_compute::mesh_layout(&device);
        let models = Models::new(&device, &queue, &layout, &mesh_layout, FRAME_FORMAT, DEPTH_FORMAT);
        let globals = device.create_buffer(&wgpu::BufferDescriptor { label: Some("lab: globals"), size: std::mem::size_of::<Globals>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        Some(Self { device, queue, layout, models, globals, mesh_layout })
    }

    /// Group 2 for one instance at the origin in team colour `team`, drawn
    /// with `technique` (a `Shading`'s number).
    fn instance(&self, team: [f32; 3], technique: f32) -> wgpu::BindGroup {
        let instance = Instance::authored(Mat4::IDENTITY, Some(team), 0.0, 0.0);
        let asset = AssetRow { flags: frame_compute::asset::READY, technique, shading: technique, ..Default::default() };
        FrameCompute::single(&self.device, &self.mesh_layout, instance, asset)
    }

    /// Group 0: the lab's uniforms with `around`, and nothing else switched
    /// on (no shadows, no fog of war, no overlay).
    fn globals_group(&self, around: &Surroundings) -> wgpu::BindGroup {
        let d = &self.device;
        let plain = super::solid(d, &self.queue, "lab: plain", [255; 4], wgpu::TextureFormat::R8Unorm);
        let sampler = d.create_sampler(&wgpu::SamplerDescriptor { label: Some("lab: sampler"), ..Default::default() });
        let shadow_map = d.create_texture(&wgpu::TextureDescriptor {
            label: Some("lab: shadow map (unused)"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: CASCADES as u32 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let shadows = shadow_map.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
        let compare = d.create_sampler(&wgpu::SamplerDescriptor { label: Some("lab: shadow sampler"), compare: Some(wgpu::CompareFunction::LessEqual), ..Default::default() });
        // As the scene's environment sampler.
        let env_sampler = d.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("lab: environment sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let storage = |label| d.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: 256, usage: wgpu::BufferUsages::STORAGE, mapped_at_creation: false });
        let (heights, rings, cells, lists) = (storage("lab: heights"), storage("lab: vision circles"), storage("lab: vision cells"), storage("lab: vision lists"));
        let view = wgpu::BindingResource::TextureView;
        d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lab: globals"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.globals.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: view(&plain) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
                wgpu::BindGroupEntry { binding: 3, resource: view(&shadows) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&compare) },
                wgpu::BindGroupEntry { binding: 5, resource: view(&plain) },
                wgpu::BindGroupEntry { binding: 6, resource: view(&around.cubes[0]) },
                wgpu::BindGroupEntry { binding: 7, resource: view(&around.brdf) },
                wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::Sampler(&env_sampler) },
                wgpu::BindGroupEntry { binding: 9, resource: view(&plain) },
                wgpu::BindGroupEntry { binding: 10, resource: heights.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 11, resource: view(&around.insect) },
                wgpu::BindGroupEntry { binding: 12, resource: rings.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 13, resource: cells.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 14, resource: lists.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 15, resource: view(&around.cubes[1]) },
                wgpu::BindGroupEntry { binding: 16, resource: view(&around.cubes[2]) },
                wgpu::BindGroupEntry { binding: 17, resource: view(&plain) },
            ],
        })
    }

    fn target(&self, label: &str, w: u32, h: u32, format: wgpu::TextureFormat) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }

    /// A target's texels, row by row, `texel` bytes each.
    fn read(&self, target: &wgpu::Texture, texel: u32) -> Vec<u8> {
        let (w, h) = (target.width(), target.height());
        let row = (w * texel).div_ceil(256) * 256;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("lab: readback"), size: (row * h) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let data = slice.get_mapped_range();
        (0..h).flat_map(|y| data[(y * row) as usize..(y * row + w * texel) as usize].to_vec()).collect()
    }

    fn buffers(&self, vertices: &[MeshVertex], indices: &[u16]) -> (wgpu::Buffer, wgpu::Buffer) {
        (
            self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("lab: vertices"), contents: bytemuck::cast_slice(vertices), usage: wgpu::BufferUsages::VERTEX }),
            self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("lab: indices"), contents: bytemuck::cast_slice(indices), usage: wgpu::BufferUsages::INDEX }),
        )
    }
}

/// A unit sphere: `across` segments round, `down` from pole to pole, its
/// texture wrapped once round and its tangent frame along the texture's
/// axes. Triangles wind counter-clockwise seen from outside, as the meshes'.
fn sphere(across: u32, down: u32) -> (Vec<MeshVertex>, Vec<u16>) {
    let mut vertices = Vec::new();
    for j in 0..=down {
        for i in 0..=across {
            let (u, v) = (i as f32 / across as f32, j as f32 / down as f32);
            let (phi, theta) = (u * std::f32::consts::TAU, v * std::f32::consts::PI);
            let position = [theta.sin() * phi.cos(), theta.cos(), theta.sin() * phi.sin()];
            vertices.push(MeshVertex { position, normal: position, uv: [u, v], bone: 0, tangent: [-phi.sin(), 0.0, phi.cos()], binormal: [theta.cos() * phi.cos(), -theta.sin(), theta.cos() * phi.sin()], uv1: [u, v] });
        }
    }
    let mut indices = Vec::new();
    for j in 0..down {
        for i in 0..across {
            let a = (j * (across + 1) + i) as u16;
            let (b, c, d) = (a + 1, a + across as u16 + 1, a + across as u16 + 2);
            indices.extend([a, b, c, b, d, c]);
        }
    }
    (vertices, indices)
}

/// The sheet's sun, sky and camera: a warm sun from the upper left, cool
/// shadow fill, the camera a little above and to the right.
fn sheet_globals(look: Look, fidelity: u8) -> Globals {
    let eye = Vec3::new(1.5, 1.2, 2.4);
    let forward = (-eye).normalize();
    let view_proj = glam::camera::rh::proj::directx::perspective(0.62, 1.0, 0.5, 10.0) * glam::camera::rh::view::look_at_mat4(eye, Vec3::ZERO, Vec3::Y);
    let sun = Vec3::new(-0.55, 0.75, 0.35).normalize();
    Globals {
        view_proj: view_proj.to_cols_array_2d(),
        light_dir: (-sun).extend(0.0).to_array(),
        params: [-1e9, 1.0, 1.0, 0.0],
        camera: eye.extend(1.0).to_array(),
        forward: forward.extend(1.0).to_array(),
        sun_color: [0.95, 0.88, 0.76, 1.0],
        // (w: the cubes' faces are 16 texels, where FAF counts on 256.)
        ambience: [0.08, 0.09, 0.12, (16.0f32 / 256.0).log2()],
        shadow_fill: [0.2, 0.24, 0.34, 0.0],
        graphics: [fidelity as f32, look as u8 as f32, techniques::tier(look, fidelity) as f32, 0.0],
        mesh_ps: techniques::table(look, fidelity),
        ..bytemuck::Zeroable::zeroed()
    }
}

/// The sheet's made-up textures: smooth waves, each channel its own, so a
/// shader that reads the wrong channel or scales one differently changes
/// the picture. (Smooth, because GPUs filter a hard edge differently.)
fn sheet_textures(lab: &Lab) -> ([wgpu::TextureView; 4], Surroundings) {
    use std::f32::consts::TAU;
    let (d, q) = (&lab.device, &lab.queue);
    let wave = |x: f32| 0.5 + 0.5 * (x * TAU).sin();
    // Albedo: colour bands; its alpha (team colour, cutouts) in stripes.
    let albedo = texture(d, q, "lab: albedo", 64, wgpu::TextureFormat::Rgba8UnormSrgb, |u, v| [0.12 + 0.45 * wave(2.0 * u), 0.12 + 0.45 * wave(3.0 * v + 0.25), 0.12 + 0.45 * wave(u + v), wave(4.0 * u)]);
    // Spec-team: reflection (r) round the sphere, highlight (g) down it,
    // glow (b) in spots, the team mask (a) in bands.
    let spec = texture(d, q, "lab: spec-team", 64, wgpu::TextureFormat::Rgba8Unorm, |u, v| [0.5 * wave(u), 0.7 * wave(2.0 * v), 0.6 * ((3.0 * u * TAU).sin() * (3.0 * v * TAU).sin()).max(0.0).powi(2), wave(2.0 * v + 0.3) * wave(3.0 * u)]);
    // Normals: x in green, y in alpha, a gentle ripple both ways.
    let normals = texture(d, q, "lab: normals", 64, wgpu::TextureFormat::Rgba8Unorm, |u, v| [0.5, 0.5 + 0.2 * (6.0 * u * TAU).sin(), 1.0, 0.5 + 0.2 * (6.0 * v * TAU).sin()]);
    // The lookup (the Seraphim falloff ramp): colour across, rows down.
    let lookup = texture(d, q, "lab: lookup", 16, wgpu::TextureFormat::Rgba8Unorm, |u, v| [u, 0.3 + 0.5 * v, 1.0 - u, 0.4 + 0.6 * u]);
    const FACES: [[f32; 3]; 6] = [[0.6, 0.3, 0.25], [0.2, 0.4, 0.55], [0.5, 0.6, 0.7], [0.25, 0.2, 0.12], [0.3, 0.55, 0.3], [0.45, 0.3, 0.55]];
    let sky = |tint: [f32; 3]| move |face: u32, level: u32| [0, 1, 2].map(|c| FACES[face as usize][c] * tint[c] * (1.0 - 0.15 * level as f32));
    let around = Surroundings {
        cubes: [cube(d, q, "lab: environment", 16, sky([1.0, 1.0, 1.0])), cube(d, q, "lab: environment <aeon>", 16, sky([0.6, 1.0, 0.7])), cube(d, q, "lab: environment <seraphim>", 16, sky([1.0, 0.85, 0.4]))],
        brdf: texture(d, q, "lab: BRDF lookup", 16, wgpu::TextureFormat::Rgba8Unorm, |u, v| [0.2 + 0.6 * u, 0.2 * (1.0 - v), 0.4 * (u + v), 1.0]),
        insect: texture(d, q, "lab: insect lookup", 16, wgpu::TextureFormat::Rgba8Unorm, |u, v| [0.6 * u * u, 0.5 * u * v, 0.4 * v, 1.0]),
    };
    ([albedo, spec, normals, lookup], around)
}

/// The first look, Fidelity and technique whose `mesh.fx` block draws with
/// `ps` (FAF's High first: what most games show).
fn drawn_by(ps: Ps) -> Option<(Look, u8, Shading)> {
    for look in [Look::Faf, Look::Classic, Look::Loud] {
        for fidelity in [2, 1, 0] {
            if let Some(technique) = techniques::TECHNIQUES.into_iter().find(|t| techniques::pixel_shader(look, fidelity, *t) == ps) {
                return Some((look, fidelity, technique));
            }
        }
    }
    None
}

/// The glow target's half-floats (`GLOW_FORMAT`) as 0-255 levels, rounded
/// as an 8-bit target would store them.
fn glow_levels(bytes: &[u8]) -> Vec<u8> {
    bytes
        .chunks_exact(2)
        .map(|b| {
            let h = u16::from_le_bytes([b[0], b[1]]);
            let (exp, frac) = ((h >> 10) & 0x1f, (h & 0x3ff) as f32);
            let v = match exp {
                0 => frac * 2f32.powi(-24),
                31 => f32::INFINITY,
                e => (1.0 + frac / 1024.0) * 2f32.powi(e as i32 - 15),
            };
            let v = if h & 0x8000 != 0 { -v } else { v };
            (v.clamp(0.0, 1.0) * 255.0).round() as u8
        })
        .collect()
}

/// A tile's side, and tiles across the sheet. Each shader has two tiles
/// side by side: its colour, and its glow (what the bloom picks up).
const TILE: u32 = 64;
const ACROSS: u32 = 8;

/// How far a shader's pair of tiles may be from the golden's. Each shader
/// is judged on its own: over the whole sheet, one shader drawing 4%
/// darker is a rounding error.
///
/// `SHIFT`: the tiles' average colour, per channel (`golden::shift`). GPUs
/// round both ways, so between the Mac's and lavapipe this stays near
/// zero, while a changed constant moves a tile one way.
/// `NOISE`: the mean channel difference, for a change that moves pixels
/// both ways (a pattern shifted, a mask inverted). GPUs differ here on
/// silhouette pixels and on the wreckage shaders' tenfold-tiled noise.
const SHIFT: f64 = 0.35;
const NOISE: f64 = 1.5;

/// [`SHIFT`] for llvmpipe with 128-bit vectors (arm64's NEON; x86's AVX2 is
/// 256-bit): it rounds every shader the same way, 0.4 to 0.7 brighter than
/// the golden on GitHub's arm64 Linux runner, where x86's lavapipe, the Mac
/// and real GPUs stay under 0.35. A changed shader constant still moves a
/// tile several units (one 4% darker: about 10).
const SHIFT_LLVMPIPE_128: f64 = 1.0;

/// The average-colour limit for the adapter the lab drew on.
fn shift_limit() -> f64 {
    match ADAPTER.get() {
        Some(name) if name.contains("llvmpipe") && name.contains("128 bits") => SHIFT_LLVMPIPE_128,
        _ => SHIFT,
    }
}

/// Every pixel shader of the unit pass on the lab's sphere, against the
/// golden sheet. Tiles run in `Ps::ALL`'s order, eight shaders to a row.
/// Re-record: `UPDATE_GOLDEN=1 cargo test --bin rts-core-engine unit_shaders_match`.
#[test]
fn unit_shaders_match_their_sheet() {
    let Some(lab) = Lab::new() else { return };
    let (textures, around) = sheet_textures(&lab);
    let group0 = lab.globals_group(&around);
    let group1 = texture_group(&lab.device, &lab.models.layout, &lab.models.sampler, &textures, "lab");
    let (mesh, mesh_indices) = sphere(48, 24);
    let (vertices, indices) = lab.buffers(&mesh, &mesh_indices);
    let frame = lab.target("lab: frame", TILE, TILE, FRAME_FORMAT);
    let glow = lab.target("lab: glow", TILE, TILE, GLOW_FORMAT);
    let depth = lab.target("lab: depth", TILE, TILE, DEPTH_FORMAT);
    let (frame_view, glow_view, depth_view) = (frame.create_view(&Default::default()), glow.create_view(&Default::default()), depth.create_view(&Default::default()));

    let rows = (Ps::ALL.len() as u32).div_ceil(ACROSS);
    let (w, h) = (ACROSS * 2 * TILE, rows * TILE);
    let mut sheet = vec![0u8; (w * h * 4) as usize];
    for (index, (ps, name)) in Ps::ALL.iter().enumerate() {
        let (look, fidelity, technique) = drawn_by(*ps).unwrap_or_else(|| panic!("{name}: no technique draws with it at any look or Fidelity"));
        lab.queue.write_buffer(&lab.globals, 0, bytemuck::bytes_of(&sheet_globals(look, fidelity)));
        let instance = lab.instance([0.1, 0.3, 0.8], technique as u8 as f32);
        let mut enc = lab.device.create_command_encoder(&Default::default());
        {
            let attachment = |view, clear| Some(wgpu::RenderPassColorAttachment { view, resolve_target: None, depth_slice: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(clear), store: wgpu::StoreOp::Store } });
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("lab: unit pass"),
                color_attachments: &[attachment(&frame_view, wgpu::Color { r: 0.2, g: 0.2, b: 0.2, a: 1.0 }), attachment(&glow_view, wgpu::Color::BLACK)],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment { view: &depth_view, depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }), stencil_ops: None }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&lab.models.pipeline);
            pass.set_bind_group(0, &group0, &[]);
            pass.set_bind_group(1, &group1, &[]);
            pass.set_bind_group(2, &instance, &[]);
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint16);
            pass.draw_indexed(0..mesh_indices.len() as u32, 0, 0..1);
        }
        lab.queue.submit([enc.finish()]);
        let (colour, glowing) = (lab.read(&frame, 4), glow_levels(&lab.read(&glow, 2)));
        let (left, top) = (index as u32 % ACROSS * 2 * TILE, index as u32 / ACROSS * TILE);
        for y in 0..TILE {
            for x in 0..TILE {
                let from = ((y * TILE + x) * 4) as usize;
                let to = (((top + y) * w + left + x) * 4) as usize;
                sheet[to..to + 4].copy_from_slice(&[colour[from], colour[from + 1], colour[from + 2], 255]);
                let level = glowing[(y * TILE + x) as usize];
                sheet[to + (TILE * 4) as usize..to + (TILE * 4) as usize + 4].copy_from_slice(&[level, level, level, 255]);
            }
        }
    }

    let dir = std::path::Path::new("tests/golden/shader_lab");
    let path = dir.join("unit_shaders.png");
    if golden::recording() || !path.exists() {
        golden::check(dir, "unit_shaders", &sheet, w, h, golden::Tolerance::SCENE).expect("the sheet is written");
        return;
    }
    let (want, gw, gh) = golden::decode(&std::fs::read(&path).expect("read golden"));
    assert_eq!((gw, gh), (w, h), "the sheet's size changed (a shader added?): re-record with UPDATE_GOLDEN=1");
    // Each shader's two tiles against the golden's.
    let tiles = |image: &[u8], index: u32| -> Vec<u8> {
        let (left, top) = (index % ACROSS * 2 * TILE, index / ACROSS * TILE);
        (top..top + TILE).flat_map(|y| image[((y * w + left) * 4) as usize..((y * w + left + 2 * TILE) * 4) as usize].to_vec()).collect()
    };
    let (mut differing, mut worst) = (Vec::new(), (0.0f64, 0.0f64));
    for (index, (_, name)) in Ps::ALL.iter().enumerate() {
        let (ours, theirs) = (tiles(&sheet, index as u32), tiles(&want, index as u32));
        let (shift, noise) = (golden::shift(&ours, &theirs), golden::difference(&ours, &theirs, 0).mean);
        worst = (worst.0.max(shift), worst.1.max(noise));
        if shift >= shift_limit() || noise >= NOISE {
            differing.push(format!("{name}: average colour off by {shift:.2} (limit {}), mean difference {noise:.2} (limit {NOISE})", shift_limit()));
        }
    }
    eprintln!("shader lab: the sheet's worst shader is off by {:.3} in average colour and {:.3} in mean difference", worst.0, worst.1);
    if !differing.is_empty() {
        let (actual, diff) = golden::save_failure(dir, "unit_shaders", &sheet, &want, w, h);
        panic!("unit shaders differ from their golden sheet; see {} and {}, re-record with UPDATE_GOLDEN=1 if intended:\n{}", actual.display(), diff.display(), differing.join("\n"));
    }
}

// ---- Hand-worked numbers -------------------------------------------------

/// The numbers' light, as `mesh.fx` names it.
const SUN_DIFFUSE: [f64; 3] = [0.9, 0.8, 0.7];
const LIGHT_MULTIPLIER: f64 = 1.5;
const SUN_AMBIENT: [f64; 3] = [0.1, 0.15, 0.2];
const SHADOW_FILL: [f64; 3] = [0.3, 0.4, 0.5];
/// The whole shaders' surface (`lab.wesl`'s `surface`): at the origin,
/// facing up. The sun stands at (0.6, 0.8, 0) and the camera at (0, 3, 4),
/// so with the normal map flat:
///   N.L = 0.8, N.V = 0.6, reflect(L, N) = (0.6, -0.8, 0),
///   dot(reflect(L, N), -V) = 0.8 * 0.6 = 0.48.
const N_DOT_L: f64 = 0.8;
const N_DOT_V: f64 = 0.6;
const HIGHLIGHT: f64 = 0.48;
/// Its one-texel textures, as bytes, and the instance's team colour.
const ALBEDO: [u8; 4] = [204, 128, 51, 153];
const SPECULAR: [u8; 4] = [102, 153, 51, 64];
const ENVIRONMENT: [u8; 3] = [128, 64, 191];
const INSECT: [u8; 3] = [64, 128, 191];
const FALLOFF: [u8; 4] = [230, 179, 26, 128];
const TEAM: [f64; 3] = [0.1, 0.3, 0.9];
/// `logisticFn`'s base as mesh.fx writes it (not quite e).
#[allow(clippy::approx_constant)]
const LOGISTIC_BASE: f64 = 2.71828;
/// mesh.fx's `glowMultiplier` and `glowMinimum`.
const GLOW_MULTIPLIER: f64 = 2.0;
const GLOW_MINIMUM: f64 = 0.01;

fn unit(bytes: u8) -> f64 {
    bytes as f64 / 255.0
}

/// `lightMultiplier * light + (1 - light) * shadowFill`, per channel, with
/// the multiplier scaled by `gain` (`AeonPS` takes 0.6 of it).
fn filled(light: [f64; 3], gain: f64) -> [f64; 3] {
    [0, 1, 2].map(|c| gain * LIGHT_MULTIPLIER * light[c] + (1.0 - light[c]) * SHADOW_FILL[c])
}

/// `lerp(vertex.color.rgb, albedo.rgb, 1 - specular.a)`.
fn team_masked() -> [f64; 3] {
    let mask = unit(SPECULAR[3]);
    [0, 1, 2].map(|c| TEAM[c] + (unit(ALBEDO[c]) - TEAM[c]) * (1.0 - mask))
}

/// The lab's functions against numbers worked by hand from FAF's `mesh.fx`
/// (the HLSL, not our port of it): its light helpers, the physically based
/// set's terms, and the four Medium unit shaders whole, on a surface where
/// every dot product is a round number.
#[test]
fn lighting_matches_hand_worked_numbers() {
    let Some(lab) = Lab::new() else { return };
    let (d, q) = (&lab.device, &lab.queue);
    let solid = |label, rgba: [u8; 4], format| super::solid(d, q, label, rgba, format);
    let [er, eg, eb] = ENVIRONMENT;
    let around = Surroundings {
        cubes: [0, 1, 2].map(|_| cube(d, q, "lab: environment", 1, |_, _| [unit(er) as f32, unit(eg) as f32, unit(eb) as f32])),
        brdf: solid("lab: BRDF lookup", [0; 4], wgpu::TextureFormat::Rgba8Unorm),
        insect: solid("lab: insect lookup", [INSECT[0], INSECT[1], INSECT[2], 255], wgpu::TextureFormat::Rgba8Unorm),
    };
    let textures = [
        solid("lab: albedo", ALBEDO, wgpu::TextureFormat::Rgba8UnormSrgb),
        solid("lab: spec-team", SPECULAR, wgpu::TextureFormat::Rgba8Unorm),
        // A flat normal map: x (green) and y (alpha) at 0.5.
        solid("lab: normals", [128, 128, 255, 128], wgpu::TextureFormat::Rgba8Unorm),
        solid("lab: lookup", FALLOFF, wgpu::TextureFormat::Rgba8Unorm),
    ];
    let group0 = lab.globals_group(&around);
    let group1 = texture_group(d, &lab.models.layout, &lab.models.sampler, &textures, "lab numbers");

    // FAF's look at High: its `mesh.fx` is what the numbers are worked from.
    let sun = Vec3::new(0.6, 0.8, 0.0);
    let eye = Vec3::new(0.0, 3.0, 4.0);
    let numbers = Globals {
        // The quad's vertices are already where they go on screen.
        view_proj: Mat4::IDENTITY.to_cols_array_2d(),
        light_dir: (-sun).extend(0.0).to_array(),
        params: [-1e9, 0.0, 0.0, 0.0],
        camera: eye.extend(1.0).to_array(),
        forward: (-eye).normalize().extend(1.0).to_array(),
        sun_color: [SUN_DIFFUSE[0] as f32, SUN_DIFFUSE[1] as f32, SUN_DIFFUSE[2] as f32, LIGHT_MULTIPLIER as f32],
        ambience: [SUN_AMBIENT[0] as f32, SUN_AMBIENT[1] as f32, SUN_AMBIENT[2] as f32, 0.0],
        shadow_fill: [SHADOW_FILL[0] as f32, SHADOW_FILL[1] as f32, SHADOW_FILL[2] as f32, 0.0],
        graphics: [2.0, Look::Faf as u8 as f32, techniques::tier(Look::Faf, 2) as f32, 0.0],
        mesh_ps: techniques::table(Look::Faf, 2),
        ..bytemuck::Zeroable::zeroed()
    };
    q.write_buffer(&lab.globals, 0, bytemuck::bytes_of(&numbers));
    let instance = lab.instance([TEAM[0] as f32, TEAM[1] as f32, TEAM[2] as f32], 0.0);

    // The models' own vertex shader into `lab.wesl`'s fragment shader, a
    // float target one pixel per case.
    const CASES: u32 = 12;
    let vertex = crate::render::shader_module(d, "lab: models shader", SHADER);
    let fragment = crate::render::shader_module(d, "lab: numbers shader", include_str!(concat!(env!("OUT_DIR"), "/lab.wgsl")));
    let pipeline_layout = crate::render::pipeline_layout(d, &wgpu::PipelineLayoutDescriptor { label: Some("lab: numbers layout"), bind_group_layouts: &[Some(&lab.layout), Some(&lab.models.layout), Some(&lab.mesh_layout)], immediate_size: 0 });
    let pipeline = crate::render::render_pipeline(d, &wgpu::RenderPipelineDescriptor {
        label: Some("lab: numbers"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState { module: &vertex, entry_point: Some("vs_mesh"), buffers: &VERTEX_LAYOUTS, compilation_options: Default::default() },
        fragment: Some(wgpu::FragmentState { module: &fragment, entry_point: Some("fs_lab"), targets: &[Some(wgpu::TextureFormat::Rgba32Float.into())], compilation_options: Default::default() }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    let corner = |x: f32, y: f32| MeshVertex { position: [x, y, 0.5], normal: [0.0, 1.0, 0.0], uv: [0.5, 0.5], bone: 0, tangent: [1.0, 0.0, 0.0], binormal: [0.0, 0.0, 1.0], uv1: [0.5, 0.5] };
    let (vertices, indices) = lab.buffers(&[corner(-1.0, -1.0), corner(1.0, -1.0), corner(-1.0, 1.0), corner(1.0, 1.0)], &[0, 1, 2, 2, 1, 3]);
    let target = lab.target("lab: numbers", CASES, 1, wgpu::TextureFormat::Rgba32Float);
    let view = target.create_view(&Default::default());
    let mut enc = d.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("lab: numbers"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &view, resolve_target: None, depth_slice: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store } })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group0, &[]);
        pass.set_bind_group(1, &group1, &[]);
        pass.set_bind_group(2, &instance, &[]);
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint16);
        pass.draw_indexed(0..6, 0, 0..1);
    }
    q.submit([enc.finish()]);
    let got: Vec<[f32; 4]> = bytemuck::pod_collect_to_vec::<u8, f32>(&lab.read(&target, 16)).chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]).collect();

    let mut wrong = Vec::new();
    let mut expect = |case: usize, what: &str, want: &[f64], within: f64| {
        for (channel, want) in want.iter().enumerate() {
            let found = got[case][channel] as f64;
            if (found - want).abs() > within {
                wrong.push(format!("{what} [{channel}]: {found:.5}, worked by hand {want:.5}"));
            }
        }
    };
    // Functions of numbers alone: float rounding only.
    const EXACT: f64 = 2e-4;
    // Whole shaders: their textures are 8-bit, filtered and (the albedo)
    // brought back from sRGB on the way.
    const SHADER_WITHIN: f64 = 2e-3;

    // ComputeLight(N.L, attenuation):
    //   light = sunDiffuse * saturate(N.L) * attenuation + sunAmbient
    //   lightMultiplier * light + (1 - light) * shadowFill
    // (0.5, 1): light = 0.45 + 0.1, 0.4 + 0.15, 0.35 + 0.2 = 0.55 each;
    //   1.5 * 0.55 + 0.45 * (0.3, 0.4, 0.5) = 0.825 + (0.135, 0.18, 0.225).
    expect(0, "ComputeLight(0.5, 1)", &[0.96, 1.005, 1.05], EXACT);
    // (-0.3, 1): the sun is behind, light = sunAmbient;
    //   1.5 * (0.1, 0.15, 0.2) + (0.9, 0.85, 0.8) * (0.3, 0.4, 0.5).
    expect(1, "ComputeLight(-0.3, 1)", &[0.42, 0.565, 0.7], EXACT);
    // (1, 0.25): light = (0.225, 0.2, 0.175) + ambient = (0.325, 0.35, 0.375);
    //   (0.4875, 0.525, 0.5625) + (0.675 * 0.3, 0.65 * 0.4, 0.625 * 0.5).
    expect(2, "ComputeLight(1, 0.25)", &[0.69, 0.785, 0.875], EXACT);
    // LOUD's ComputeLight_02(0.5, 1):
    //   (saturate(lightMultiplier) * light + (0.1 - light * 0.1) * (shadowFill + 1)) * 1.2
    //   = (0.55 + 0.045 * (1.3, 1.4, 1.5)) * 1.2.
    expect(3, "ComputeLight_02(0.5, 1)", &[0.7302, 0.7356, 0.741], EXACT);
    // mapRange(0.25, 0, 0.5, 2, 6): halfway, so 4.
    // logisticFn(x 0.5, x0 0.2, k 3, L 2, m 1.5) = 2 / (1 + 2.71828^(-3 * (0.75 - 0.2))).
    // GeometrySchlick(0.6, 0.5): k = 1.5^2 / 8 = 0.28125; 0.6 / (0.6 * 0.71875 + 0.28125) = 0.6 / 0.7125.
    // NormalDistribution(n, h, 0.5) with n.h = 0.8: 0.25 / (pi * (0.64 * -0.75 + 1)^2) = 0.25 / (pi * 0.2704).
    expect(4, "mapRange, logisticFn, GeometrySchlick, NormalDistribution", &[4.0, 2.0 / (1.0 + LOGISTIC_BASE.powf(-1.65)), 0.6 / 0.7125, 0.25 / (std::f64::consts::PI * 0.2704)], EXACT);
    // FresnelSchlick(0.5, F0) = F0 + (1 - F0) * 0.5^5, 0.5^5 = 0.03125.
    expect(5, "FresnelSchlick(0.5, (0.04, 0.5, 1))", &[0.04 + 0.96 * 0.03125, 0.5 + 0.5 * 0.03125, 1.0], EXACT);
    // FresnelSchlickRoughness(0.5, F0, 0.25) = F0 + (max(0.75, F0) - F0) * 0.03125.
    expect(6, "FresnelSchlickRoughness(0.5, (0.04, 0.5, 0.9), 0.25)", &[0.04 + 0.71 * 0.03125, 0.5 + 0.25 * 0.03125, 0.9], EXACT);

    let (albedo, alpha) = ([0, 1, 2].map(|c| unit(ALBEDO[c])), unit(ALBEDO[3]));
    let [spec_r, spec_g, spec_b, spec_a] = SPECULAR.map(unit);
    let environment = ENVIRONMENT.map(unit);
    let masked = team_masked();
    let emissive = GLOW_MULTIPLIER * spec_b;
    let glow = spec_b + GLOW_MINIMUM;

    // NormalMappedPS(maskAlbedo, glow): the UEF units' Medium shader.
    //   phongAdditive = NormalMappedPhongCoeff (0.6, 0.8, 0.9) * highlight^2 * specular.g
    //   phongMultiplicative = 2 * environment * specular.r
    //   color = albedo * (emissive + ComputeLight(N.L, 1) + phongMultiplicative) + phongAdditive
    let light = filled([0, 1, 2].map(|c| SUN_DIFFUSE[c] * N_DOT_L + SUN_AMBIENT[c]), 1.0);
    let coeff = [0.6, 0.8, 0.9];
    let uef = [0, 1, 2].map(|c| masked[c] * (emissive + light[c] + 2.0 * environment[c] * spec_r) + coeff[c] * HIGHLIGHT.powi(2) * spec_g);
    expect(7, "NormalMappedPS", &[uef[0], uef[1], uef[2], glow], SHADER_WITHIN);

    // NormalMappedInsectPS (Cybran): the insect lookup's highlight, the sun
    // counted twice.
    //   phongAdditive = (insect * specular.g + 0.05 * specular.r * environment) * (1 - specular.a)
    //   light = 2 * sunDiffuse * saturate(N.L) + sunAmbient, then filled as ComputeLight's
    //   color = albedo * (emissive + light) + phongAdditive
    let light = filled([0, 1, 2].map(|c| 2.0 * SUN_DIFFUSE[c] * N_DOT_L + SUN_AMBIENT[c]), 1.0);
    let insect = [0, 1, 2].map(|c| masked[c] * (emissive + light[c]) + (unit(INSECT[c]) * spec_g + 0.05 * spec_r * environment[c]) * (1.0 - spec_a));
    expect(8, "NormalMappedInsectPS", &[insect[0], insect[1], insect[2], glow], SHADER_WITHIN);

    // AeonPS: 0.6 of the light multiplier, the highlight cubed.
    //   phongAdditive = AeonPhongCoeff (0.8, 0.85, 1.1) * highlight^3 * specular.g
    //   phongMultiplicative = specular.r * environment
    //   light = 0.6 * lightMultiplier * light + (1 - light) * shadowFill
    let light = filled([0, 1, 2].map(|c| SUN_DIFFUSE[c] * N_DOT_L + SUN_AMBIENT[c]), 0.6);
    let coeff = [0.8, 0.85, 1.1];
    let aeon = [0, 1, 2].map(|c| masked[c] * (emissive + light[c] + spec_r * environment[c]) + coeff[c] * HIGHLIGHT.powi(3) * spec_g);
    expect(9, "AeonPS", &[aeon[0], aeon[1], aeon[2], glow], SHADER_WITHIN);

    // UnitFalloffPS (Seraphim), FAF's: no sun (its shadow term is 0).
    //   NdotV = (1 - saturate(N.V))^0.6, the falloff ramp read there (one texel here)
    //   phongAdditive = (0.5, 0.6, 0.7) * highlight^9 * specular.g
    //   environment *= specular.r * fallOff.a
    //   light = sunAmbient + (1 - sunAmbient) * shadowFill
    //   teamColor = (2 * NdotV^6 - 2 * NdotV + 1.5) * vertex.color
    //   color = diffuse * light + environment + phongAdditive + teamColor * diffuse.a
    let n_dot_v = (1.0 - N_DOT_V).powf(0.6);
    let rim = 2.0 * n_dot_v.powi(6) - 2.0 * n_dot_v + 1.5;
    let coeff = [0.5, 0.6, 0.7];
    let seraphim = [0, 1, 2].map(|c| {
        let light = SUN_AMBIENT[c] + (1.0 - SUN_AMBIENT[c]) * SHADOW_FILL[c];
        albedo[c] * light + environment[c] * spec_r * unit(FALLOFF[3]) + coeff[c] * HIGHLIGHT.powi(9) * spec_g + rim * TEAM[c] * alpha
    });
    expect(10, "UnitFalloffPS", &[seraphim[0], seraphim[1], seraphim[2], glow], SHADER_WITHIN);

    // What FAF's physically based shaders write as glow:
    //   PBR_UEF: specular.b * 0.8 + glowMinimum
    //   PBR_Cybran: min(sqrt(max(specular.b - 0.04, 0)) + glowMinimum, 0.3)
    //   PBR_Aeon: specular.b + glowMinimum + specular.a * 0.13
    expect(11, "PBR glow (UEF, Cybran, Aeon)", &[spec_b * 0.8 + GLOW_MINIMUM, ((spec_b - 0.04).max(0.0).sqrt() + GLOW_MINIMUM).min(0.3), spec_b + GLOW_MINIMUM + spec_a * 0.13], EXACT);

    assert!(wrong.is_empty(), "the shaders' numbers differ from the hand-worked ones:\n{}", wrong.join("\n"));
}

#[test]
fn every_unit_shader_is_drawn_by_some_technique() {
    for (ps, name) in Ps::ALL {
        assert!(drawn_by(*ps).is_some(), "{name}: no technique draws with it at any look or Fidelity");
    }
}
