//! The SupCom interface pass: the user layer's draw list
//! (`rts_core_engine::ui`) drawn over the scene in one draw call, from one
//! texture atlas, as SupCom does ("the entire interface ... in a single draw
//! call", "a single texture which acts like a texture atlas", regenerated
//! on the fly when new sprites are needed: Adrian Courrèges' graphics
//! study).
//!
//! The atlas holds UI textures (decoded `.dds`), font glyphs (rasterised by
//! ab_glyph from FA's TrueType fonts) and one white texel for flat fills,
//! packed in shelves. When it fills up it's cleared and refilled with what
//! this frame needs. Images too big to share it (FAF's 1900x1080 faction
//! backgrounds, the lobby's 1024x768 frame: two of them leave the atlas no
//! room for the rest) get a texture of their own; the quads are drawn in
//! order, one draw call per run that uses the same texture. Movies draw
//! from their own YCbCr plane textures with a second pipeline (`fs_movie`).
//! Strategic icons (the world views' and the minimap's) aren't in the draw
//! list at all: they are drawn here, in order with the list's items, from
//! the entity table's visible lists (`frame_compute.rs`, `icons.wesl`), one
//! indirect instanced draw per view. This renderer keeps their textures in
//! the atlas ([`IconAtlas`]) and tells the table where.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use ab_glyph::Font;
use rts_core_engine::engine::vfs::Vfs;
use rts_core_engine::ui::controls::{ControlId, DrawItem};
use rts_core_engine::ui::movie::VideoFrame;
use rts_core_engine::ui::fonts::{self, Fonts};

const ATLAS: u32 = 2048;
/// Images wider or taller than this get their own texture, not the atlas.
const OWN_TEXTURE: u32 = 512;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    pos: [f32; 2],
    uv: [f32; 2],
    color: [f32; 4],
}

/// Where the world views' strategic icons go among a frame's items: under
/// `items[at..]` (the world's icons go under the interface), `views` views'
/// (the entity table's cull views, in order).
#[derive(Clone, Copy, Default)]
pub struct WorldIcons {
    pub at: usize,
    pub views: usize,
}

/// A strategic icon the CPU places (the formation preview's: an icon where
/// no entity stands): `texture` over window rectangle `rect` (its part
/// `uv`), drawn as the entity table's icons are (`ui.wesl`
/// `strategic_icon`: the grey fill becomes `color`), with the world views'
/// icons, under the interface.
#[derive(Clone, Debug, PartialEq)]
pub struct IconQuad {
    pub rect: [f32; 4],
    pub uv: [f32; 4],
    pub texture: Arc<str>,
    pub color: [f32; 3],
}

/// The strategic icons' textures in the atlas, for the entity table's icon
/// pass: an entry per icon name (its four states: rest, over, selected,
/// selected and over), each state's atlas rectangle found when the entry is
/// new and again whenever the atlas is regenerated or a file reloads.
#[derive(Default)]
pub struct IconAtlas {
    info: HashMap<String, super::overlays::IconInfo>,
    by_name: HashMap<String, u32>,
    paths: Vec<[Arc<str>; 4]>,
    /// Per entry and state: left | top << 16, width | height << 16 (texels;
    /// zero: no texture), as `table.wesl` `IconEntry`.
    rects: Vec<[u32; 8]>,
    /// What `rects` were found for: the atlas's regenerations, the entries
    /// and the reloads then.
    found: Option<(u32, usize, u32)>,
    /// Counts the changes to `rects`.
    epoch: u64,
}

/// A frame's draw list in parts, drawn one after another (the frame's own
/// items, then the interface's shared list, without copying it).
#[derive(Clone, Copy)]
struct Items<'a>(&'a [&'a [DrawItem]]);

impl<'a> Items<'a> {
    fn len(self) -> usize {
        self.0.iter().map(|l| l.len()).sum()
    }

    fn iter(self) -> impl Iterator<Item = &'a DrawItem> {
        self.0.iter().flat_map(|l| l.iter())
    }
}

/// Where an image sits in the atlas (texels) and, for glyphs, how to place it.
#[derive(Clone, Copy, Debug)]
struct Slot {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    /// Glyphs: offset of the bitmap's top-left from the pen (pixels).
    offset: [f32; 2],
    /// In a texture of its own (`UiRenderer::own`), not the atlas.
    own: Option<usize>,
}

/// An image with a texture of its own (bound with the screen and sampler).
struct OwnTexture {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    w: u32,
    h: u32,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum Key {
    White,
    Texture(String),
    /// Font file, pixel size x 4 (quantised), glyph id.
    Glyph(&'static str, u32, u16),
}

/// Shelf packer over the atlas.
#[derive(Default)]
struct Packer {
    x: u32,
    y: u32,
    shelf: u32,
}

impl Packer {
    fn alloc(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        if w > ATLAS || h > ATLAS {
            return None;
        }
        if self.x + w > ATLAS {
            self.y += self.shelf + 1;
            self.x = 0;
            self.shelf = 0;
        }
        if self.y + h > ATLAS {
            return None;
        }
        let at = (self.x, self.y);
        self.x += w + 1;
        self.shelf = self.shelf.max(h);
        Some(at)
    }
}

/// The interface pass's depth format: the strategic icons' draw order as
/// depth (`icons.wesl`), which wants 24 bits of it.
pub const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// The depth state of what draws in the interface's pass without looking
/// at its depth buffer (everything but the strategic icons).
pub fn no_depth() -> wgpu::DepthStencilState {
    wgpu::DepthStencilState { format: DEPTH, depth_write_enabled: Some(false), depth_compare: Some(wgpu::CompareFunction::Always), stencil: Default::default(), bias: Default::default() }
}

pub struct UiRenderer {
    /// Whether the pass draws through the target's plain view (see `new`).
    gamma_view: bool,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    bind_group: wgpu::BindGroup,
    screen: wgpu::Buffer,
    atlas: wgpu::Texture,
    vertices: wgpu::Buffer,
    vertex_capacity: usize,
    /// The format the pass draws in, and the strategic icons' pipeline
    /// (once the scene's entity table gave its layout: `set_table_layout`)
    /// and atlas entries.
    format: wgpu::TextureFormat,
    /// The minimap's fog, range rings and camera outline, drawn where
    /// `DrawItem::MinimapLayers` stands (the frame prepares it).
    pub minimap: super::minimap_gpu::MinimapGpu,
    /// (Their occluders' pipeline, then their own: `icons.wesl`.)
    table_icons: Option<[wgpu::RenderPipeline; 2]>,
    /// The lifebars' pipeline (`icons.wesl` `vs_bar`), made with them.
    table_bars: Option<wgpu::RenderPipeline>,
    /// The pass's depth buffer, as large as the target it was last drawn
    /// over: only the strategic icons test and write it ([`DEPTH`]).
    depth: std::sync::Mutex<Option<(wgpu::TextureView, [u32; 2])>>,
    /// The icons' occluders are drawn (off: a test's reference picture).
    pub occlude_icons: bool,
    /// This frame's CPU-placed strategic icons ([`IconQuad`]), drawn over
    /// the world views' own, and their pipeline (`fs_strategic`).
    pub icon_quads: Vec<IconQuad>,
    icon_pipeline: wgpu::RenderPipeline,
    icons: IconAtlas,
    /// Counts the texture files reloaded from disk.
    reloads: u32,
    packer: Packer,
    slots: HashMap<Key, Option<Slot>>,
    fonts: Option<Fonts>,
    vfs: Option<Arc<RwLock<Vfs>>>,
    /// Times the atlas was regenerated (it filled up).
    pub regenerations: u32,
    /// Images made in memory (`#name` textures, e.g. the minimap), RGBA.
    images: HashMap<String, (u32, u32, Vec<u8>)>,
    /// Physical pixels per logical pixel: text shadows sit one logical
    /// pixel down and right.
    pub scale: f32,
    /// Images with their own texture (`None`: replaced), and which is whose;
    /// kept when the atlas is regenerated.
    own: Vec<Option<OwnTexture>>,
    own_by_path: HashMap<String, usize>,
    /// This frame's draw calls in order: each one's texture, what it draws
    /// and its vertices (quads).
    batches: Vec<(Tex, Kind, std::ops::Range<u32>)>,
    /// Movies: YCbCr planes converted in the shader (`fs_movie`).
    movie_pipeline: wgpu::RenderPipeline,
    movie_layout: wgpu::BindGroupLayout,
    movies: HashMap<ControlId, MovieTexture>,
    /// How far into the files changed on disk the textures have been
    /// reloaded (`--enable-disk-watch`: `engine::disk_watch`).
    disk_watch_cursor: usize,
}

/// What a draw call samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tex {
    Atlas,
    /// An image's own texture (`UiRenderer::own`).
    Own(usize),
    /// A movie control's frame (`UiRenderer::movies`).
    Movie(ControlId),
}

/// What a draw call draws: quads (six vertices each), a cull view's
/// strategic icons from the entity table, or the minimap's layers under its
/// icons (fog, range rings) or over them (the camera's outline).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Quads,
    /// Quads drawn as strategic icons ([`IconQuad`]).
    IconQuads,
    TableIcons(u8),
    MinimapUnder,
    MinimapOver,
}

/// A movie's planes on the GPU (R8: luma, then the half-size chroma
/// planes), re-uploaded when its frame changes.
struct MovieTexture {
    planes: [wgpu::Texture; 3],
    bind_group: wgpu::BindGroup,
    /// Luma plane size.
    size: (u32, u32),
    serial: u64,
    /// Drawn this frame (textures of movies no longer drawn are freed).
    used: bool,
}

const SHADER: &str = include_str!(concat!(env!("OUT_DIR"), "/ui.wgsl"));

/// The view formats a target of `format` needs for the interface to blend
/// as the real game does ([`UiRenderer::new`]): its plain form, when it is
/// an sRGB one.
pub fn target_view_formats(format: wgpu::TextureFormat) -> Vec<wgpu::TextureFormat> {
    if format.is_srgb() { vec![format.remove_srgb_suffix()] } else { Vec::new() }
}

impl UiRenderer {
    /// The interface drawn onto targets of `format`. Moho (Direct3D 9, no
    /// sRGB writes) blends the interface's texels over the frame as the
    /// bytes they are, so a half-transparent black panel darkens what's
    /// under it by half of its sRGB value; blended in linear light it would
    /// darken far less (`probe_nomads_ui`: the build panel's fill leaves 45%
    /// of the ground's value in the real game). So textures are kept as
    /// their bytes and the pass draws through the target's plain (not sRGB)
    /// view, which the target must allow (`view_formats`: pass what it was
    /// made with). Without that view the result is converted to linear at
    /// the end instead (the blend then differs).
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat, view_formats: &[wgpu::TextureFormat]) -> Self {
        let plain = format.remove_srgb_suffix();
        let gamma_view = plain == format || view_formats.contains(&plain);
        if !gamma_view {
            tracing::warn!(?format, "interface: the target has no plain view; translucent panels will blend lighter than the real game's");
        }
        let format = if gamma_view { plain } else { format };
        let atlas = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("interface: glyph + image atlas"),
            size: wgpu::Extent3d { width: ATLAS, height: ATLAS, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let screen = device.create_buffer(&wgpu::BufferDescriptor { label: Some("interface: screen size"), size: 16, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { label: Some("interface: sampler"), mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
        let layout = crate::render::bind_group_layout(device, &wgpu::BindGroupLayoutDescriptor {
            label: Some("interface: layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry { binding: 0, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let view = super::view(&atlas, "interface: glyph + image atlas");
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("interface: glyph + image atlas"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: screen.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });
        // Movies: the screen, the sampler and three R8 planes.
        let plane = |binding: u32| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None };
        let movie_layout = crate::render::bind_group_layout(device, &wgpu::BindGroupLayoutDescriptor {
            label: Some("interface: movie layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry { binding: 0, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }, count: None },
                wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                plane(3),
                plane(4),
                plane(5),
            ],
        });
        let shader = crate::render::shader_module(device, "interface: shader", SHADER);
        let quads = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4],
        };
        let pipeline = Self::pipeline(device, &shader, &layout, "interface", ("vs", "fs"), format, quads.clone());
        let icon_pipeline = Self::pipeline(device, &shader, &layout, "interface: placed strategic icons", ("vs", "fs_strategic"), format, quads.clone());
        let movie_pipeline = Self::pipeline(device, &shader, &movie_layout, "interface: movies", ("vs", "fs_movie"), format, quads);
        let vertices = device.create_buffer(&wgpu::BufferDescriptor { label: Some("interface: vertices"), size: 6 * 1024 * std::mem::size_of::<Vertex>() as u64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        Self {
            pipeline,
            gamma_view,
            layout,
            sampler,
            bind_group,
            screen,
            atlas,
            vertices,
            vertex_capacity: 6 * 1024,
            format,
            minimap: super::minimap_gpu::MinimapGpu::new(device, format, !gamma_view),
            table_icons: None,
            table_bars: None,
            depth: Default::default(),
            occlude_icons: true,
            icon_quads: Vec::new(),
            icon_pipeline,
            icons: IconAtlas::default(),
            reloads: 0,
            packer: Packer::default(),
            slots: HashMap::new(),
            fonts: None,
            vfs: None,
            regenerations: 0,
            images: HashMap::new(),
            scale: 1.0,
            own: Vec::new(),
            own_by_path: HashMap::new(),
            batches: Vec::new(),
            movie_pipeline,
            movie_layout,
            movies: HashMap::new(),
            disk_watch_cursor: rts_core_engine::engine::disk_watch::change_count(),
        }
    }

    /// Textures changed on disk (`--enable-disk-watch`) are read again at
    /// their next use (an atlas image's old space is reclaimed when the
    /// atlas is next regenerated).
    fn reload_changed(&mut self) {
        let changed = rts_core_engine::engine::disk_watch::changes_since(&mut self.disk_watch_cursor);
        if changed.is_empty() {
            return;
        }
        let hit = |p: &str| changed.iter().any(|c| *c == rts_core_engine::engine::vfs::normalise(p));
        self.reloads += 1;
        self.slots.retain(|k, _| !matches!(k, Key::Texture(p) if !p.starts_with('#') && hit(p)));
        let own: Vec<String> = self.own_by_path.keys().filter(|p| !p.starts_with('#') && hit(p)).cloned().collect();
        for p in own {
            if let Some(i) = self.own_by_path.remove(&p) {
                self.own[i] = None;
            }
        }
    }

    /// The scene's entity table is laid out so (`FrameCompute::icon_layout`:
    /// group 1 of the strategic icons' pipeline, made here): from now on
    /// the table's icon passes can draw in this renderer's pass.
    pub fn set_table_layout(&mut self, device: &wgpu::Device, table: &wgpu::BindGroupLayout) {
        let label = "interface: strategic icons";
        let vertex = crate::render::shader_module(device, label, include_str!(concat!(env!("OUT_DIR"), "/icons.wgsl")));
        let fragment = crate::render::shader_module(device, "interface: shader", SHADER);
        let pl = crate::render::pipeline_layout(device, &wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: &[Some(&self.layout), Some(table)], immediate_size: 0 });
        // The occluders write depth and no colour; the icons test it.
        let pipeline = |label: &str, (vs, fs): (&str, &str), occluder: bool| {
            crate::render::render_pipeline(device, &wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pl),
                vertex: wgpu::VertexState { module: &vertex, entry_point: Some(vs), compilation_options: Default::default(), buffers: &[] },
                fragment: Some(wgpu::FragmentState {
                    module: &fragment,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: self.format,
                        blend: (!occluder).then_some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: if occluder { wgpu::ColorWrites::empty() } else { wgpu::ColorWrites::ALL },
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(occluder),
                    depth_compare: Some(if occluder { wgpu::CompareFunction::Less } else { wgpu::CompareFunction::LessEqual }),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        self.table_icons = Some([pipeline("interface: strategic icons' occluders", ("vs_icon_occluder", "fs_icon_occluder"), true), pipeline(label, ("vs_icon", "fs_icon"), false)]);
        // The lifebars, under the icons: plain rectangles, whatever the depth.
        self.table_bars = Some(crate::render::render_pipeline(device, &wgpu::RenderPipelineDescriptor {
            label: Some("interface: lifebars"),
            layout: Some(&pl),
            vertex: wgpu::VertexState { module: &vertex, entry_point: Some("vs_bar"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState { module: &fragment, entry_point: Some("fs_icon"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: self.format, blend: None, write_mask: wgpu::ColorWrites::ALL })] }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState { format: DEPTH, depth_write_enabled: Some(false), depth_compare: Some(wgpu::CompareFunction::Always), stencil: Default::default(), bias: Default::default() }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        }));
    }

    /// The atlas entry of strategic icon `name` (its four states), made if
    /// new; `u32::MAX` (`frame_compute::NO_ENTRY`) when it has no resting
    /// texture. Its textures go into the atlas with the next frame.
    pub fn icon_entry(&mut self, name: &str) -> u32 {
        let icons = &mut self.icons;
        if let Some(&e) = icons.by_name.get(name) {
            return e;
        }
        let info = super::overlays::icon_info_of(&mut icons.info, self.vfs.as_ref(), name).clone();
        let e = if info.sizes[0].0 == 0 {
            u32::MAX
        } else {
            icons.paths.push(info.paths);
            icons.paths.len() as u32 - 1
        };
        icons.by_name.insert(name.to_owned(), e);
        e
    }

    /// The atlas entry of the texture at `path` as it is (every state the
    /// same: a projectile's strategic icon), made if new; `u32::MAX` when
    /// there is no such texture.
    pub fn texture_entry(&mut self, path: &str) -> u32 {
        let key = format!("texture:{path}");
        if let Some(&e) = self.icons.by_name.get(&key) {
            return e;
        }
        let e = if super::overlays::dds_size(self.vfs.as_ref(), path).is_some_and(|(w, _)| w > 0) {
            let p: Arc<str> = Arc::from(path);
            self.icons.paths.push([p.clone(), p.clone(), p.clone(), p]);
            self.icons.paths.len() as u32 - 1
        } else {
            u32::MAX
        };
        self.icons.by_name.insert(key, e);
        e
    }

    /// The icon entries' rectangles in the atlas (`table.wesl` `IconEntry`),
    /// a count of their changes, and the atlas's size in texels.
    pub fn icon_rects(&self) -> (&[[u32; 8]], u64, u32) {
        (&self.icons.rects, self.icons.epoch, ATLAS)
    }

    /// Finds each icon entry's textures in the atlas (adding them) when
    /// there are new entries, the atlas was regenerated or a file reloaded.
    fn find_icons(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, full: &mut bool) {
        let now = (self.regenerations, self.icons.paths.len(), self.reloads);
        if self.icons.found == Some(now) {
            return;
        }
        let mut rects = Vec::with_capacity(self.icons.paths.len());
        for e in 0..self.icons.paths.len() {
            let mut states = [0u32; 8];
            for state in 0..4 {
                let path = self.icons.paths[e][state].to_string();
                // (An image too big for the atlas is no icon.)
                if let Some(s) = self.slot(device, queue, &Key::Texture(path), full).filter(|s| s.own.is_none()) {
                    (states[state * 2], states[state * 2 + 1]) = (s.x | s.y << 16, s.w | s.h << 16);
                }
            }
            rects.push(states);
        }
        if rects != self.icons.rects {
            self.icons.rects = rects;
            self.icons.epoch += 1;
        }
        self.icons.found = Some(now);
    }

    /// The interface's pipeline over `layout`, with shaders `vs` and `fs`
    /// reading `buffer`.
    fn pipeline(device: &wgpu::Device, shader: &wgpu::ShaderModule, layout: &wgpu::BindGroupLayout, label: &str, (vs, fs): (&str, &str), format: wgpu::TextureFormat, buffer: wgpu::VertexBufferLayout<'_>) -> wgpu::RenderPipeline {
        let pl = crate::render::pipeline_layout(device, &wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: &[Some(layout)], immediate_size: 0 });
        crate::render::render_pipeline(device, &wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some(vs),
                compilation_options: Default::default(),
                buffers: &[buffer],
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some(fs),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: Some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(no_depth()),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Movie `id`'s planes on the GPU, uploading `frame` if it's new.
    fn movie_texture(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, id: ControlId, frame: &VideoFrame) {
        let p = &frame.planes;
        let size = (p.plane_width, p.plane_height);
        if self.movies.get(&id).is_none_or(|m| m.size != size) {
            let (cw, ch) = p.chroma_size();
            let make = |label: &str, w: u32, h: u32| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                })
            };
            let planes = [make("interface: movie Y", size.0, size.1), make("interface: movie Cb", cw, ch), make("interface: movie Cr", cw, ch)];
            let views: Vec<wgpu::TextureView> = planes.iter().zip(["interface: movie Y", "interface: movie Cb", "interface: movie Cr"]).map(|(t, l)| super::view(t, l)).collect();
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("interface: movie"),
                layout: &self.movie_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: self.screen.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&views[0]) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&views[1]) },
                    wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&views[2]) },
                ],
            });
            self.movies.insert(id, MovieTexture { planes, bind_group, size, serial: 0, used: false });
        }
        let m = self.movies.get_mut(&id).expect("movie texture");
        m.used = true;
        if m.serial == frame.serial {
            return;
        }
        m.serial = frame.serial;
        for (texture, data) in m.planes.iter().zip([&p.y, &p.cb, &p.cr]) {
            let (w, h) = (texture.width(), texture.height());
            if data.len() < (w * h) as usize {
                continue;
            }
            queue.write_texture(texture.as_image_copy(), data, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w), rows_per_image: Some(h) }, texture.size());
        }
    }

    /// Provides image `#name` (RGBA8, `w` x `h`) for quads to use.
    pub fn set_image(&mut self, name: &str, w: u32, h: u32, rgba: Vec<u8>) {
        self.slots.remove(&Key::Texture(name.to_string()));
        if let Some(i) = self.own_by_path.remove(name) {
            self.own[i] = None;
        }
        self.images.insert(name.to_string(), (w, h, rgba));
    }

    /// `name`'s pixels replaced in place when it is already a texture of
    /// that size (the minimap's unit dots, every sim tick); else as
    /// `set_image` (the texture is made at its next use).
    pub fn update_image(&mut self, queue: &wgpu::Queue, name: &str, w: u32, h: u32, rgba: &[u8]) {
        let key = Key::Texture(name.to_string());
        if let Some(Some(s)) = self.slots.get(&key)
            && s.w == w && s.h == h {
            match s.own {
                Some(i) => {
                    if let Some(t) = &self.own[i] {
                        let size = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
                        queue.write_texture(t.texture.as_image_copy(), rgba, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) }, size);
                        return;
                    }
                }
                None => {
                    let (x, y) = (s.x, s.y);
                    self.upload_padded(queue, x, y, w, h, rgba);
                    return;
                }
            }
        }
        self.set_image(name, w, h, rgba.to_vec());
    }

    /// Draw calls of the last `draw` (one per batch).
    pub fn draw_count(&self) -> u32 {
        self.batches.len() as u32
    }

    /// The game's files are known (textures can load).
    pub fn has_vfs(&self) -> bool {
        self.vfs.is_some()
    }

    pub fn set_vfs(&mut self, vfs: Arc<RwLock<Vfs>>) {
        if self.vfs.is_none() {
            self.fonts = Some(Fonts::new(vfs.clone()));
            self.vfs = Some(vfs);
        }
    }

    fn upload(&self, queue: &wgpu::Queue, x: u32, y: u32, w: u32, h: u32, rgba: &[u8]) {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &self.atlas, mip_level: 0, origin: wgpu::Origin3d { x, y, z: 0 }, aspect: wgpu::TextureAspect::All },
            rgba,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
    }

    /// Writes an image into the atlas at (`x`, `y`) with its edge texels
    /// repeated into the texel of room around it, so the filter at the
    /// image's edge reads the edge again (as a texture of its own clamps),
    /// not the neighbour or the empty gap.
    fn upload_padded(&self, queue: &wgpu::Queue, x: u32, y: u32, w: u32, h: u32, rgba: &[u8]) {
        if w == 0 || h == 0 || rgba.len() < (w * h * 4) as usize {
            return;
        }
        let (pw, ph) = (w + 2, h + 2);
        let mut padded = vec![0u8; (pw * ph * 4) as usize];
        for py in 0..ph {
            let sy = py.saturating_sub(1).min(h - 1);
            let row = &rgba[(sy * w * 4) as usize..((sy + 1) * w * 4) as usize];
            let out = &mut padded[(py * pw * 4) as usize..((py + 1) * pw * 4) as usize];
            out[4..4 + row.len()].copy_from_slice(row);
            out[..4].copy_from_slice(&row[..4]);
            let end = out.len();
            out[end - 4..].copy_from_slice(&row[row.len() - 4..]);
        }
        self.upload(queue, x - 1, y - 1, pw, ph, &padded);
    }

    /// A texture of its own for a large image.
    fn own_texture(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, path: &str, w: u32, h: u32, rgba: &[u8]) -> usize {
        let size = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(path),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(texture.as_image_copy(), rgba, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) }, size);
        let view = super::view(&texture, path);
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(path),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.screen.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        self.own.push(Some(OwnTexture { texture, bind_group, w, h }));
        self.own_by_path.insert(path.to_string(), self.own.len() - 1);
        self.own.len() - 1
    }

    /// The atlas slot for `key` (or the image's own texture), adding it if
    /// new. `None`: it can't load or doesn't fit (`full` is set when the
    /// atlas ran out of room).
    fn slot(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, key: &Key, full: &mut bool) -> Option<Slot> {
        if let Some(s) = self.slots.get(key) {
            return *s;
        }
        if let Key::Texture(path) = key
            && let Some(&i) = self.own_by_path.get(path) {
            let t = self.own[i].as_ref()?;
            let s = Slot { x: 0, y: 0, w: t.w, h: t.h, offset: [0.0; 2], own: Some(i) };
            self.slots.insert(key.clone(), Some(s));
            return Some(s);
        }
        let (w, h, rgba, offset) = match key {
            Key::White => (1, 1, vec![255u8; 4], [0.0; 2]),
            // A map's preview image, read from the `.scmap` (lobby map previews).
            Key::Texture(path) if path.starts_with(rts_core_engine::ui::controls::SCMAP_PREVIEW) => {
                let map = &path[rts_core_engine::ui::controls::SCMAP_PREVIEW.len()..];
                let tex = self.vfs.as_ref().and_then(|v| {
                    let bytes = v.read().ok()?.read(map).ok()?;
                    let dds = rts_core_engine::engine::assets::scmap::read_preview(&bytes).ok()?.to_vec();
                    rts_core_engine::engine::assets::dds::read(&dds, false).ok()
                });
                match tex {
                    Some(t) if !t.levels.is_empty() => (t.width, t.height, t.levels[0].clone(), [0.0; 2]),
                    _ => {
                        tracing::warn!(map, "map preview failed to load");
                        self.slots.insert(key.clone(), None);
                        return None;
                    }
                }
            }
            Key::Texture(path) if path.starts_with('#') => match self.images.get(path) {
                Some((w, h, rgba)) => (*w, *h, rgba.clone(), [0.0; 2]),
                None => return None,
            },
            Key::Texture(path) => {
                let tex = self.vfs.as_ref().and_then(|v| v.read().ok()?.read(&path.to_lowercase()).ok()).and_then(|b| rts_core_engine::engine::assets::dds::read_image(&b).ok());
                match tex {
                    Some(t) if !t.levels.is_empty() => (t.width, t.height, t.levels[0].clone(), [0.0; 2]),
                    _ => {
                        tracing::warn!(path, "UI texture failed to load");
                        self.slots.insert(key.clone(), None);
                        return None;
                    }
                }
            }
            Key::Glyph(file, size4, id) => {
                let font = self.fonts.as_mut()?.font_file(file)?;
                let scale = ab_glyph::PxScale::from(*size4 as f32 / 4.0);
                let glyph = ab_glyph::GlyphId(*id).with_scale_and_position(scale, ab_glyph::point(0.0, 0.0));
                let Some(outline) = font.outline_glyph(glyph) else {
                    // Whitespace: nothing to draw.
                    self.slots.insert(key.clone(), None);
                    return None;
                };
                let b = outline.px_bounds();
                let (w, h) = (b.width().ceil() as u32, b.height().ceil() as u32);
                let mut rgba = vec![0u8; (w * h * 4) as usize];
                outline.draw(|x, y, c| {
                    let i = ((y * w + x) * 4) as usize;
                    if i + 3 < rgba.len() {
                        rgba[i..i + 3].copy_from_slice(&[255, 255, 255]);
                        rgba[i + 3] = (c.clamp(0.0, 1.0) * 255.0) as u8;
                    }
                });
                (w.max(1), h.max(1), rgba, [b.min.x, b.min.y])
            }
        };
        if let (Key::Texture(path), true) = (key, w > OWN_TEXTURE || h > OWN_TEXTURE) {
            let i = self.own_texture(device, queue, path, w, h, &rgba);
            let s = Slot { x: 0, y: 0, w, h, offset, own: Some(i) };
            self.slots.insert(key.clone(), Some(s));
            return Some(s);
        }
        // (A texel of room all round: see `upload_padded`.)
        let Some((x, y)) = self.packer.alloc(w + 2, h + 2) else {
            *full = true;
            return None;
        };
        let (x, y) = (x + 1, y + 1);
        self.upload_padded(queue, x, y, w, h, &rgba);
        let s = Slot { x, y, w, h, offset, own: None };
        self.slots.insert(key.clone(), Some(s));
        Some(s)
    }

    /// The advance of `text` in `family` at `size` (physical pixels), as a
    /// text item draws it; 0 before the game's files are known.
    pub fn measure(&mut self, family: &str, size: f32, text: &str) -> f32 {
        self.fonts.as_mut().map_or(0.0, |f| f.measure(family, size, text).advance)
    }

    /// Builds this frame's vertices from the draw list (`lists`, one after
    /// another), with the world views' strategic icons drawn under the
    /// list's items from `icons.at` (`screen` in pixels).
    pub fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, lists: &[&[DrawItem]], icons: WorldIcons, screen: [f32; 2]) {
        let items = Items(lists);
        self.reload_changed();
        queue.write_buffer(&self.screen, 0, bytemuck::cast_slice(&[screen[0], screen[1], if self.gamma_view { 0.0 } else { 1.0 }, 0.0]));
        let mut verts = Vec::with_capacity(items.len() * 6);
        for m in self.movies.values_mut() {
            m.used = false;
        }
        for attempt in 0..2 {
            verts.clear();
            let mut full = false;
            self.batches.clear();
            self.find_icons(device, queue, &mut full);
            self.build(device, queue, items, icons, &mut verts, &mut full);
            if !full || attempt == 1 {
                break;
            }
            // Regenerate: start over with only what this frame needs.
            self.slots.clear();
            self.packer = Packer::default();
            self.regenerations += 1;
        }
        // Movies no longer drawn give their planes back.
        self.movies.retain(|_, m| m.used);
        if verts.len() > self.vertex_capacity {
            self.vertex_capacity = verts.len().next_power_of_two();
            self.vertices = device.create_buffer(&wgpu::BufferDescriptor { label: Some("interface: vertices"), size: (self.vertex_capacity * std::mem::size_of::<Vertex>()) as u64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        }
        queue.write_buffer(&self.vertices, 0, bytemuck::cast_slice(&verts));
    }

    #[allow(clippy::too_many_arguments)]
    fn build(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, items: Items, icons: WorldIcons, out: &mut Vec<Vertex>, full: &mut bool) {
        let a = ATLAS as f32;
        // Vertices so far go to the current draw call; a quad from another
        // texture (or after icons) starts the next.
        let world_icons = |batches: &mut Vec<(Tex, Kind, std::ops::Range<u32>)>| batches.extend((0..icons.views).map(|v| (Tex::Atlas, Kind::TableIcons(v as u8), 0..0)));
        let batch = |batches: &mut Vec<(Tex, Kind, std::ops::Range<u32>)>, own: Tex, at: usize| {
            if batches.last().is_none_or(|&(b, k, _)| (b, k) != (own, Kind::Quads)) {
                batches.push((own, Kind::Quads, at as u32..at as u32));
            }
        };
        // `turned`: the texture a quarter anticlockwise in `r` (vertical text).
        let quad = |out: &mut Vec<Vertex>, r: [f32; 4], uv: [f32; 4], c: [f32; 4], turned: bool| {
            let v = |x: f32, y: f32, u: f32, w: f32| Vertex { pos: [x, y], uv: [u, w], color: c };
            // Each corner's texture coordinate: top left, top right, bottom
            // left, bottom right.
            let [tl, tr, bl, br] = if turned {
                [(uv[2], uv[1]), (uv[2], uv[3]), (uv[0], uv[1]), (uv[0], uv[3])]
            } else {
                [(uv[0], uv[1]), (uv[2], uv[1]), (uv[0], uv[3]), (uv[2], uv[3])]
            };
            out.extend_from_slice(&[v(r[0], r[1], tl.0, tl.1), v(r[2], r[1], tr.0, tr.1), v(r[0], r[3], bl.0, bl.1), v(r[0], r[3], bl.0, bl.1), v(r[2], r[1], tr.0, tr.1), v(r[2], r[3], br.0, br.1)]);
        };
        let mut memo: HashMap<&str, Option<Slot>> = HashMap::new();
        for (i, item) in items.iter().enumerate() {
            if i == icons.at {
                world_icons(&mut self.batches);
                self.placed_icons(device, queue, out, full);
            }
            match item {
                // Expanded by the frame (`frame::minimap_items`: its quads
                // here, the rest as `MinimapLayers`); world views are the
                // scene's.
                DrawItem::Minimap { .. } | DrawItem::World { .. } => {}
                // The minimap's fog and rings; its units (the table's
                // minimap view), then the camera's outline.
                DrawItem::MinimapLayers { over: false } => self.batches.push((Tex::Atlas, Kind::MinimapUnder, 0..0)),
                DrawItem::MinimapLayers { over: true } => {
                    self.batches.push((Tex::Atlas, Kind::TableIcons(super::frame_compute::MINIMAP_VIEW as u8), 0..0));
                    self.batches.push((Tex::Atlas, Kind::MinimapOver, 0..0));
                }
                DrawItem::Quad { rect, texture, uv, color, .. } => {
                    // This frame's lookups by path, memoised without copying
                    // the path (one per strategic icon was most of this).
                    let slot = match texture {
                        Some(path) => match memo.get(path.as_str()) {
                            Some(&s) => s,
                            None => {
                                let s = self.slot(device, queue, &Key::Texture(path.clone()), full);
                                memo.insert(path.as_str(), s);
                                s
                            }
                        },
                        None => self.slot(device, queue, &Key::White, full),
                    };
                    let Some(s) = slot else { continue };
                    // Texel for pixel, as moho draws: a bitmap at a whole
                    // position is as sharp as its texture (`probe_ui_blend`;
                    // squeezing the texture half a texel in at each edge
                    // softened every panel's rim at scale 1). The edge texels
                    // are repeated around it in the atlas, so the filter
                    // doesn't bleed a neighbour in.
                    let (x0, y0) = (s.x as f32, s.y as f32);
                    let (sw, sh) = (s.w as f32, s.h as f32);
                    let (tw, th) = if s.own.is_some() { (s.w as f32, s.h as f32) } else { (a, a) };
                    let tuv = [(x0 + uv[0] * sw) / tw, (y0 + uv[1] * sh) / th, (x0 + uv[2] * sw) / tw, (y0 + uv[3] * sh) / th];
                    batch(&mut self.batches, s.own.map_or(Tex::Atlas, Tex::Own), out.len());
                    quad(out, *rect, tuv, *color, false);
                }
                DrawItem::Text { rect, text, family, size, color, shadow, vertical } => {
                    // Laid out as moho measures: whole-pixel advances, no
                    // kerning, the baseline a whole-pixel ascent down. (A
                    // character the font lacks may come from another file.)
                    let Some(fonts) = self.fonts.as_mut() else { continue };
                    let Some(line) = fonts.line(family, *size) else { continue };
                    // At an interface scale other than 1 the controls were
                    // laid out with the unscaled size's whole-pixel metrics
                    // (the interface's Lua sees unscaled pixels), so the
                    // line is as long as those cells, scaled: it fits its
                    // control, and labels set side by side (the score
                    // panel's footer) stay joined. The glyphs are the scaled
                    // size's and are spaced by its own whole-pixel advances,
                    // stretched evenly to that length: each character
                    // keeping its own scaled cell, rounded on its own,
                    // bunched and gapped the letters ("Unti l").
                    let scale = self.scale;
                    let layout = (scale != 1.0 && scale > 0.0).then(|| fonts::ppem(*size / scale));
                    let ascent = match layout.and_then(|ppem| fonts.line(family, f32::from(ppem))) {
                        Some(l) => (l.ascent * scale).round(),
                        None => line.ascent,
                    };
                    let baseline = rect[1] + ascent;
                    let mut pen = rect[0];
                    let mut glyphs = Vec::new();
                    match layout {
                        None => {
                            for ch in text.chars().filter(|c| !c.is_control()) {
                                let Some(p) = fonts.placed(family, line.ppem, ch) else { continue };
                                glyphs.push((p, pen + p.shift));
                                pen += p.advance;
                            }
                        }
                        Some(ppem) => {
                            // Each glyph's own pen (its scaled advances so
                            // far), then the line's length in both measures.
                            let (mut natural, mut measured) = (0.0f32, 0.0f32);
                            for ch in text.chars().filter(|c| !c.is_control()) {
                                let Some(p) = fonts.placed(family, line.ppem, ch) else { continue };
                                glyphs.push((p, natural));
                                natural += p.advance;
                                measured += fonts.placed(family, ppem, ch).map_or(p.advance, |cell| cell.advance * scale);
                            }
                            let stretch = if natural > 0.0 { measured / natural } else { 1.0 };
                            for (p, x) in &mut glyphs {
                                *x = rect[0] + (*x * stretch).round() + p.shift;
                            }
                            pen = rect[0] + measured;
                        }
                    }
                    let pen_end = (pen - rect[0]).round();
                    for pass in [true, false] {
                        if pass && !shadow {
                            continue;
                        }
                        let shadow_offset = self.scale.round().max(1.0);
                        let (dx, c) = if pass { (shadow_offset, [0.0, 0.0, 0.0, color[3]]) } else { (0.0, *color) };
                        for &(p, x) in &glyphs {
                            let Some(s) = self.slot(device, queue, &Key::Glyph(p.file, p.size4, p.glyph.0), full) else { continue };
                            let (gx, gy) = ((x + s.offset[0]).round(), (baseline + s.offset[1]).round());
                            let (w, h) = (s.w as f32, s.h as f32);
                            // Vertical: the line turned about its box, so a
                            // point `along` the line at `down` from its top
                            // lands at (left + down, top + length - along).
                            let r = if *vertical {
                                let (along, down) = (gx - rect[0], gy - rect[1]);
                                [rect[0] + down, rect[1] + pen_end - along - w, rect[0] + down + h, rect[1] + pen_end - along]
                            } else {
                                [gx, gy, gx + w, gy + h]
                            };
                            let r = [r[0] + dx, r[1] + dx, r[2] + dx, r[3] + dx];
                            let uv = [s.x as f32 / a, s.y as f32 / a, (s.x + s.w) as f32 / a, (s.y + s.h) as f32 / a];
                            batch(&mut self.batches, Tex::Atlas, out.len());
                            quad(out, r, uv, c, *vertical);
                        }
                    }
                }
                DrawItem::Movie { rect, movie, frame, color } => {
                    let f = &frame.0;
                    if f.planes.plane_width == 0 || f.planes.plane_height == 0 {
                        continue;
                    }
                    self.movie_texture(device, queue, *movie, f);
                    // The picture, without the planes' macroblock padding.
                    let uv = [0.0, 0.0, f.planes.width as f32 / f.planes.plane_width as f32, f.planes.height as f32 / f.planes.plane_height as f32];
                    batch(&mut self.batches, Tex::Movie(*movie), out.len());
                    quad(out, *rect, uv, *color, false);
                }
            }
        }
        if icons.at >= items.len() {
            world_icons(&mut self.batches);
            self.placed_icons(device, queue, out, full);
        }
        // Each run of quads goes on to the start of the next (or the end of
        // the vertices).
        let mut end = out.len() as u32;
        for (_, _, range) in self.batches.iter_mut().rev().filter(|b| matches!(b.1, Kind::Quads | Kind::IconQuads)) {
            range.end = end;
            end = range.start;
        }
    }

    /// This frame's [`IconQuad`]s' vertices and draw calls.
    fn placed_icons(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, out: &mut Vec<Vertex>, full: &mut bool) {
        let quads = std::mem::take(&mut self.icon_quads);
        let a = ATLAS as f32;
        // (A formation's icons are a few textures many times over.)
        let mut last: Option<(&Arc<str>, Option<Slot>)> = None;
        for q in &quads {
            let slot = match last {
                Some((path, s)) if Arc::ptr_eq(path, &q.texture) || *path == q.texture => s,
                _ => self.slot(device, queue, &Key::Texture(q.texture.to_string()), full),
            };
            last = Some((&q.texture, slot));
            let Some(s) = slot else { continue };
            let (x0, y0, sw, sh) = (s.x as f32, s.y as f32, s.w as f32, s.h as f32);
            let (tw, th) = if s.own.is_some() { (sw, sh) } else { (a, a) };
            let uv = [(x0 + q.uv[0] * sw) / tw, (y0 + q.uv[1] * sh) / th, (x0 + q.uv[2] * sw) / tw, (y0 + q.uv[3] * sh) / th];
            let tex = s.own.map_or(Tex::Atlas, Tex::Own);
            let at = out.len() as u32;
            if self.batches.last().is_none_or(|&(b, k, _)| (b, k) != (tex, Kind::IconQuads)) {
                self.batches.push((tex, Kind::IconQuads, at..at));
            }
            let (r, c) = (q.rect, [q.color[0], q.color[1], q.color[2], 1.0]);
            let v = |x: f32, y: f32, u: f32, w: f32| Vertex { pos: [x, y], uv: [u, w], color: c };
            out.extend_from_slice(&[v(r[0], r[1], uv[0], uv[1]), v(r[2], r[1], uv[2], uv[1]), v(r[0], r[3], uv[0], uv[3]), v(r[0], r[3], uv[0], uv[3]), v(r[2], r[1], uv[2], uv[1]), v(r[2], r[3], uv[2], uv[3])]);
        }
        self.icon_quads = quads;
    }

    /// Draws the interface over `target` (through its plain view, see
    /// `new`): a draw call per run of quads from one texture (the atlas, or
    /// an image's own), and where they stand among them the cull views'
    /// strategic icons from the entity table (`icons`; none: no scene).
    pub fn draw(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, target: &wgpu::Texture, icons: Option<&super::frame_compute::IconPass<'_>>) {
        if self.batches.is_empty() {
            return;
        }
        let format = if self.gamma_view { target.format().remove_srgb_suffix() } else { target.format() };
        let view = &target.create_view(&wgpu::TextureViewDescriptor { label: Some("interface: target"), format: Some(format), ..Default::default() });
        // The depth buffer, remade when the target's size changes.
        let size = [target.width(), target.height()];
        let mut depth = self.depth.lock().unwrap_or_else(|e| e.into_inner());
        if depth.as_ref().is_none_or(|d| d.1 != size) {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("interface: depth (strategic icons)"),
                size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            *depth = Some((texture.create_view(&Default::default()), size));
        }
        let depth_view = &depth.as_ref().expect("made above").0;
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("interface"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view, resolve_target: None, depth_slice: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment { view: depth_view, depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }), stencil_ops: None }),
            timestamp_writes: super::gpu_prof::pass_writes("interface"),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        // (Quads, movies, the table's icons.)
        let mut pipeline = None;
        for (tex, kind, range) in &self.batches {
            match kind {
                Kind::Quads | Kind::IconQuads => {}
                Kind::TableIcons(view) => {
                    let (Some(icons), Some([occluders, table_icons])) = (icons, &self.table_icons) else { continue };
                    pass.set_bind_group(0, &self.bind_group, &[]);
                    // (A world view's lifebars under its icons.)
                    if let Some(bars) = self.table_bars.as_ref().filter(|_| (*view as usize) < super::frame_compute::MINIMAP_VIEW) {
                        icons.draw_bars(&mut pass, *view as usize, bars);
                    }
                    icons.draw(&mut pass, *view as usize, self.occlude_icons.then_some(occluders), table_icons);
                }
                Kind::MinimapUnder => self.minimap.draw_under(&mut pass),
                Kind::MinimapOver => self.minimap.draw_over(&mut pass),
            }
            if !matches!(kind, Kind::Quads | Kind::IconQuads) {
                pipeline = None;
                continue;
            }
            let (bind_group, movie) = match tex {
                Tex::Own(i) => match &self.own[*i] {
                    Some(t) => (&t.bind_group, false),
                    None => continue,
                },
                Tex::Atlas => (&self.bind_group, false),
                Tex::Movie(id) => match self.movies.get(id) {
                    Some(m) => (&m.bind_group, true),
                    None => continue,
                },
            };
            // (0: quads, 1: movies, 2: placed strategic icons.)
            let which = if movie { 1 } else if *kind == Kind::IconQuads { 2 } else { 0 };
            if pipeline != Some(which) {
                pass.set_pipeline([&self.pipeline, &self.movie_pipeline, &self.icon_pipeline][which]);
                if pipeline.is_none() {
                    pass.set_vertex_buffer(0, self.vertices.slice(..));
                }
                pipeline = Some(which);
            }
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(range.clone(), 0..1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shelves_pack_left_to_right_then_down_and_report_full() {
        let mut p = Packer::default();
        assert_eq!(p.alloc(1000, 10), Some((0, 0)));
        assert_eq!(p.alloc(1000, 20), Some((1001, 0)));
        assert_eq!(p.alloc(100, 5), Some((0, 21)), "next shelf below the tallest");
        assert_eq!(p.alloc(ATLAS + 1, 1), None);
        let mut q = Packer::default();
        assert!(q.alloc(ATLAS, ATLAS).is_some());
        assert_eq!(q.alloc(1, 1), None, "full");
    }
}
