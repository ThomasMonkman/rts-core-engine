//! The minimap's layers that come from the GPU's own data, drawn in the
//! interface's pass where `DrawItem::MinimapLayers` stands among the
//! minimap's quads (`ui.rs`; `shaders/minimap.wesl`):
//!
//! - **fog of war**: the frame's vision circles, by the test the world views
//!   make (`vision.wesl` `in_vision_at` over the whole-map grid): black at
//!   alpha 0.33 outside them, a hard edge per pixel. The circles glide
//!   between ticks as the world's do;
//! - **range rings** (`ren_MinimapRanges`): the rings a main view draws
//!   (`scene::range_groups`), binned and outlined by the world views' rule
//!   (`ranges_walk.wesl`) through the minimap's camera, a line at least a
//!   pixel wide;
//! - **the main camera's outline**: four thin quads.
//!
//! Its units' icons are the entity table's minimap view
//! (`frame_compute.rs`). The terrain is still the interface's image, and
//! the few deposit and projectile icons its quads (`frame::minimap_items`).
//! The CPU's part per frame: one small uniform, and the rings' upload while
//! any show.

use bytemuck::{Pod, Zeroable};

use super::minimap::MinimapView;
use super::ranges::{self, Binner, Group, GroupUniform, Ring, CELL_WORDS, GROUP_STRIDE, MAX_GROUPS, MAX_LIST};

const SHADER: &str = include_str!(concat!(env!("OUT_DIR"), "/minimap.wgsl"));

/// Cells of the rings' grids at most (the minimap is a few hundred pixels
/// across).
const MAX_CELLS: usize = 1 << 16;

/// `minimap.wesl` `Minimap`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniform {
    map: [f32; 4],
    camera: [f32; 4],
    params: [f32; 4],
    screen: [f32; 4],
    vision: [f32; 4],
    vision_dims: [u32; 4],
    outline: [[f32; 4]; 2],
}

pub struct MinimapGpu {
    layout: wgpu::BindGroupLayout,
    fog_pipeline: wgpu::RenderPipeline,
    rings_pipeline: wgpu::RenderPipeline,
    outline_pipeline: wgpu::RenderPipeline,
    /// Results are converted to linear (the target has no plain view).
    linear: bool,
    uniform: wgpu::Buffer,
    groups: wgpu::Buffer,
    group_bind: wgpu::BindGroup,
    binner: Binner,
    params: wgpu::Buffer,
    grids: wgpu::Buffer,
    rings: wgpu::Buffer,
    cells: wgpu::Buffer,
    lists: wgpu::Buffer,
    bin_bind: wgpu::BindGroup,
    /// Group 0, and the vision buffers it was made with.
    bind: Option<wgpu::BindGroup>,
    vision: Option<[wgpu::Buffer; 3]>,
    /// This frame: a minimap shows, its fog, the ring groups (their rings
    /// and cell words to clear), its outline.
    shown: bool,
    fog: bool,
    ring_groups: usize,
    ring_count: u32,
    cell_words: u32,
    outline: bool,
    /// Reused: the frame's rings.
    scratch: Vec<Ring>,
}

impl MinimapGpu {
    /// For the interface's pass on targets of `format` (its plain form);
    /// `linear`: `ui.wesl`'s `linear_target`.
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat, linear: bool) -> Self {
        let buffer = |binding, visibility, ty, dynamic| wgpu::BindGroupLayoutEntry { binding, visibility, ty: wgpu::BindingType::Buffer { ty, has_dynamic_offset: dynamic, min_binding_size: None }, count: None };
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let read = wgpu::BufferBindingType::Storage { read_only: true };
        let mut entries = vec![buffer(0, wgpu::ShaderStages::VERTEX_FRAGMENT, wgpu::BufferBindingType::Uniform, false)];
        entries.extend([2, 3, 4, 5, 12, 13, 14].map(|b| buffer(b, fragment, read, false)));
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("minimap: layout"), entries: &entries });
        let group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("minimap: ring group layout"), entries: &[buffer(0, fragment, wgpu::BufferBindingType::Uniform, true)] });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("minimap: shader"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let pipeline = |label: &str, vs: &str, fs: &str, groups: &[Option<&wgpu::BindGroupLayout>]| {
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: groups, immediate_size: 0 });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pl),
                vertex: wgpu::VertexState { module: &shader, entry_point: Some(vs), compilation_options: Default::default(), buffers: &[] },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend: Some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                // (The interface's pass has a depth buffer for its icons.)
                depth_stencil: Some(super::ui::no_depth()),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let fog_pipeline = pipeline("minimap: fog of war", "vs_map", "fs_fog", &[Some(&layout)]);
        let rings_pipeline = pipeline("minimap: range rings", "vs_map", "fs_rings", &[Some(&layout), Some(&group_layout)]);
        let outline_pipeline = pipeline("minimap: camera outline", "vs_outline", "fs_outline", &[Some(&layout)]);
        let uniform = |label, size| device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let groups = uniform("minimap: ring groups", GROUP_STRIDE * MAX_GROUPS as u64);
        let group_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("minimap: ring groups"),
            layout: &group_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &groups, offset: 0, size: wgpu::BufferSize::new(std::mem::size_of::<GroupUniform>() as u64) }) }],
        });
        let binner = Binner::new(device, "minimap: ring binning");
        let params = uniform("minimap: ring binning params", 16);
        let grids = ranges::storage(device, "minimap: ring grids", (MAX_GROUPS * std::mem::size_of::<ranges::Grid>()) as u64);
        let (rings, cells, lists) = (ranges::storage(device, "minimap: rings", 4096), ranges::storage(device, "minimap: ring grid cells", 4096), ranges::storage(device, "minimap: ring cell lists", 4096));
        let bin_bind = binner.bind(device, "minimap: ring binning", &params, &rings, &grids, &cells, &lists);
        Self {
            layout,
            fog_pipeline,
            rings_pipeline,
            outline_pipeline,
            linear,
            uniform: uniform("minimap: view", std::mem::size_of::<Uniform>() as u64),
            groups,
            group_bind,
            binner,
            params,
            grids,
            rings,
            cells,
            lists,
            bin_bind,
            bind: None,
            vision: None,
            shown: false,
            fog: false,
            ring_groups: 0,
            ring_count: 0,
            cell_words: 0,
            outline: false,
            scratch: Vec::new(),
        }
    }

    /// This frame's minimap (`view`; none: nothing is drawn): its uniform,
    /// its ring `groups` (empty: none show) binned for its camera, and
    /// group 0 over the scene's vision buffers.
    pub fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, view: Option<&MinimapView>, groups: &[Group], vision: &super::vision::VisionCircles, screen: [f32; 2]) {
        self.shown = view.is_some();
        let Some(view) = view else { return };
        let size = [view.rect[2] - view.rect[0], view.rect[3] - view.rect[1]];
        let scale = view.camera.scale(size);
        let (grid, dims) = vision.globals();
        let o = view.outline.unwrap_or([[0.0; 2]; 4]);
        let uniform = Uniform {
            map: view.map,
            camera: [(view.rect[0] + view.rect[2]) * 0.5, (view.rect[1] + view.rect[3]) * 0.5, scale, view.camera.focus[0]],
            params: [view.camera.focus[1], view.line, if self.linear { 1.0 } else { 0.0 }, 0.0],
            screen: [screen[0], screen[1], 0.0, 0.0],
            vision: grid,
            vision_dims: dims,
            outline: [[o[0][0], o[0][1], o[1][0], o[1][1]], [o[2][0], o[2][1], o[3][0], o[3][1]]],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        (self.fog, self.outline) = (view.fog, view.outline.is_some());
        // The rings, each line at least a pixel wide.
        let groups: Vec<&Group> = groups.iter().filter(|g| !g.rings.is_empty()).take(MAX_GROUPS).collect();
        self.ring_groups = groups.len();
        let mut remade = false;
        if !groups.is_empty() {
            let pixel = 1.0 / scale.max(1e-6);
            self.scratch.clear();
            self.scratch.extend(groups.iter().flat_map(|g| g.rings.iter()).map(|r| Ring { center_band: r.center_band, radii: [r.radii[0], r.radii[1].max(pixel), r.radii[2], r.radii[3].max(pixel)] }));
            let (grids, cells, bound) = ranges::grids(&groups, MAX_CELLS);
            let words = 1 + cells * CELL_WORDS;
            remade |= ranges::fit(device, &mut self.rings, "minimap: rings", std::mem::size_of_val(self.scratch.as_slice()) as u64);
            remade |= ranges::fit(device, &mut self.cells, "minimap: ring grid cells", (words * 4) as u64);
            remade |= ranges::fit(device, &mut self.lists, "minimap: ring cell lists", (bound.min(MAX_LIST) * 4) as u64);
            if remade {
                self.bin_bind = self.binner.bind(device, "minimap: ring binning", &self.params, &self.rings, &self.grids, &self.cells, &self.lists);
            }
            queue.write_buffer(&self.rings, 0, bytemuck::cast_slice(&self.scratch));
            queue.write_buffer(&self.grids, 0, bytemuck::cast_slice(&grids));
            queue.write_buffer(&self.params, 0, bytemuck::cast_slice(&[self.scratch.len() as u32, groups.len() as u32, cells as u32, (self.lists.size() / 4).min(MAX_LIST as u64) as u32]));
            for (i, g) in groups.iter().enumerate() {
                queue.write_buffer(&self.groups, i as u64 * GROUP_STRIDE, bytemuck::bytes_of(&GroupUniform { color: g.color, index: [i as u32, 0, 0, 0] }));
            }
            (self.ring_count, self.cell_words) = (self.scratch.len() as u32, words as u32);
        }
        let now = [vision.rings.clone(), vision.cells.clone(), vision.lists.clone()];
        if remade || self.bind.is_none() || self.vision.as_ref() != Some(&now) {
            fn entry(binding: u32, b: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
                wgpu::BindGroupEntry { binding, resource: b.as_entire_binding() }
            }
            self.bind = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("minimap: view, rings, vision circles"),
                layout: &self.layout,
                entries: &[entry(0, &self.uniform), entry(2, &self.rings), entry(3, &self.grids), entry(4, &self.cells), entry(5, &self.lists), entry(12, &now[0]), entry(13, &now[1]), entry(14, &now[2])],
            }));
            self.vision = Some(now);
        }
    }

    /// Bins the frame's rings (before the interface's pass).
    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        if self.shown && self.ring_groups > 0 {
            self.binner.run(encoder, "minimap: bin rings", &self.bin_bind, &self.cells, self.ring_count, self.cell_words);
        }
    }

    /// Over the terrain, under the icons: the fog, then the rings (later
    /// groups over earlier ones).
    pub fn draw_under(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some(bind) = self.bind.as_ref().filter(|_| self.shown) else { return };
        if self.fog {
            pass.set_pipeline(&self.fog_pipeline);
            pass.set_bind_group(0, bind, &[]);
            pass.draw(0..6, 0..1);
        }
        if self.ring_groups > 0 {
            pass.set_pipeline(&self.rings_pipeline);
            pass.set_bind_group(0, bind, &[]);
            for i in 0..self.ring_groups {
                pass.set_bind_group(1, &self.group_bind, &[(i as u64 * GROUP_STRIDE) as u32]);
                pass.draw(0..6, 0..1);
            }
        }
    }

    /// Over the icons: the main camera's outline.
    pub fn draw_over(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some(bind) = self.bind.as_ref().filter(|_| self.shown && self.outline) else { return };
        pass.set_pipeline(&self.outline_pipeline);
        pass.set_bind_group(0, bind, &[]);
        pass.draw(0..24, 0..1);
    }
}
