//! The frame's compute over the entity table (`table.rs`): once per frame
//! the GPU blends every entity between its two ticks, decides per cull view
//! what the view shows, and writes ordered lists of slots and the indirect
//! draw arguments that go with them (`shaders/frame_compute.wesl`: blend,
//! classify, count, place). The consumers draw from those lists: the
//! strategic icons of each world view and of the minimap today
//! (`shaders/icons.wesl`, drawn in the interface's pass by `ui.rs`).
//!
//! The CPU's part of a frame here is a few small uniforms: the blend
//! fraction, the cull views (cameras), the hovered slot. Nothing per frame
//! depends on how many entities there are. Per tick (at the commit) it
//! swaps which of the ring's buffers are "before" and "now"; when they
//! change it rewrites the selection's bits and the small tables beside the
//! entity table (blueprint icons, icon atlas entries, mesh families' last
//! LOD cutoffs, army colours).
//!
//! What is per head: everything the passes write (`instances`, the bit
//! arrays, counts, visible lists, draw arguments) and the two uniforms.
//! What every head can share: the ring and the tables beside it.
//!
//! Extension points: a consumer with its own order list (meshes: sorted by
//! family) adds its lists to passes B to D and its bucket's indirect
//! arguments to `draw_args`; `Instance`'s last two words are the mesh
//! passes' (team colour, scroll, age); the posing pass runs after `place`
//! in the same compute pass.

use bytemuck::{Pod, Zeroable};

use super::table::{Ring, Tick};

const SHADER: &str = include_str!(concat!(env!("OUT_DIR"), "/frame_compute.wgsl"));

/// Cull views a frame has (`table.wesl` `VIEWS`): the world views
/// (`scene::MAX_VIEWS`), then the minimap.
pub const VIEWS: usize = super::scene::MAX_VIEWS + 1;
pub const MINIMAP_VIEW: usize = VIEWS - 1;
/// `table.wesl` `ICON_LISTS`.
const ICON_LISTS: usize = 5;
const VIEW_STRIDE: u64 = 256;
/// Bytes of an `Instance`.
const INSTANCE_BYTES: u64 = 80;

/// `table.wesl` `VIEW_*`.
pub const VIEW_WORLD: u32 = 0;
pub const VIEW_MINIMAP: u32 = 1;
pub const VIEW_OFF: u32 = 2;

/// `table.wesl` `CullView`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct CullView {
    pub view_proj: [[f32; 4]; 4],
    pub rect: [f32; 4],
    pub clip: [f32; 4],
    pub lod: [f32; 4],
    pub params: [f32; 4],
    pub kind: [u32; 4],
    pad: [u32; 28],
}

const _: () = assert!(std::mem::size_of::<CullView>() as u64 == VIEW_STRIDE);

impl CullView {
    pub fn off() -> Self {
        Self { kind: [VIEW_OFF, 0, 0, 0], ..Self::zeroed() }
    }

    /// A world view: `rect` in window pixels, icons clipped to it and
    /// listed up to `margin` pixels outside it.
    pub fn world(view_proj: glam::Mat4, rect: [f32; 4], lod: &super::camera::LodPlane, zoom: f32, margin: f32) -> Self {
        let n = lod.forward * lod.scale;
        Self { view_proj: view_proj.to_cols_array_2d(), rect, clip: rect, lod: [n.x, n.y, n.z, -n.dot(lod.eye)], params: [zoom, margin, 0.0, 0.0], kind: [VIEW_WORLD, 0, 0, 0], pad: [0; 28] }
    }

    /// The minimap: straight down through `view_proj` into the control's
    /// `rect`.
    pub fn minimap(view_proj: glam::Mat4, rect: [f32; 4], zoom: f32, margin: f32) -> Self {
        Self { view_proj: view_proj.to_cols_array_2d(), rect, clip: rect, lod: [0.0; 4], params: [zoom, margin, 0.0, 0.0], kind: [VIEW_MINIMAP, 0, 0, 0], pad: [0; 28] }
    }
}

/// `table.wesl` `Frame`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct FrameUniform {
    blend: [f32; 4],
    counts: [u32; 4],
    lists: [u32; 4],
}

/// `table.wesl` `Blueprint`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct BlueprintRow {
    pub full: u32,
    pub contact: u32,
    pub fade_zoom: f32,
    pub layer: u32,
}

/// No icon entry (`table.wesl` `NONE`).
pub const NO_ENTRY: u32 = u32::MAX;

/// What a frame decides on the CPU for the passes.
pub struct FrameParams<'a> {
    /// The blend fraction between the two ticks.
    pub alpha: f32,
    pub views: [CullView; VIEWS],
    /// The selection (sorted ids) and the unit whose icon is under the
    /// cursor.
    pub selection: &'a [u32],
    pub hovered: Option<u32>,
    pub icon_scale: f32,
    pub ui_scale: f32,
    pub always_icons: bool,
}

fn storage(device: &wgpu::Device, label: &str, bytes: u64, extra: wgpu::BufferUsages) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: bytes.max(16).next_multiple_of(16), usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC | extra, mapped_at_creation: false })
}

/// `buffer` at least `bytes` long (grown to a power of two, its contents
/// lost). True when it was remade.
fn fit(device: &wgpu::Device, buffer: &mut wgpu::Buffer, label: &str, bytes: u64, extra: wgpu::BufferUsages) -> bool {
    if buffer.size() >= bytes {
        return false;
    }
    *buffer = storage(device, label, bytes.next_power_of_two(), extra);
    true
}

/// The bind groups, per position of the ring ("now" at `seq % 3`).
struct Binds {
    shared: wgpu::BindGroup,
    table: [wgpu::BindGroup; 3],
    out: wgpu::BindGroup,
    icons: [wgpu::BindGroup; 3],
}

/// What the interface's pass needs to draw a view's strategic icons
/// ([`FrameCompute::icon_pass`]).
pub struct IconPass<'a> {
    pub bind: &'a wgpu::BindGroup,
    pub args: &'a wgpu::Buffer,
}

impl IconPass<'_> {
    /// Cull view `view`'s icons: one indirect instanced draw (the pipeline
    /// and the interface's group 0 are set).
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, view: usize) {
        pass.set_bind_group(1, self.bind, &[(view as u64 * VIEW_STRIDE) as u32]);
        pass.draw_indirect(self.args, view as u64 * 16);
    }
}

pub struct FrameCompute {
    shared_layout: wgpu::BindGroupLayout,
    table_layout: wgpu::BindGroupLayout,
    out_layout: wgpu::BindGroupLayout,
    icon_layout: wgpu::BindGroupLayout,
    pipelines: [wgpu::ComputePipeline; 4],
    frame: wgpu::Buffer,
    views: wgpu::Buffer,
    ring: Option<Ring>,
    blueprints: wgpu::Buffer,
    families: wgpu::Buffer,
    selection: wgpu::Buffer,
    entries: wgpu::Buffer,
    armies: wgpu::Buffer,
    instances: wgpu::Buffer,
    bits: wgpu::Buffer,
    counts: wgpu::Buffer,
    visible: wgpu::Buffer,
    args: wgpu::Buffer,
    binds: Option<Binds>,
    /// The committed tick: its number, slots, icon order entries, and its
    /// entities' (id, slot) in id order.
    seq: u64,
    slots: u32,
    icons: u32,
    ids: Vec<(u32, u32)>,
    /// The selection's bits as uploaded, and what they were made from.
    selected: Vec<u32>,
    selected_ids: Vec<u32>,
    selected_seq: u64,
    /// Blueprints seen on an entity that can show an icon (ascending), and
    /// whether the blueprint table is behind them.
    seen: Vec<u32>,
    blueprints_stale: bool,
    /// What the blueprint table was last written from (the sim's icon
    /// names', layers' and fade zooms' tables), and the count of the
    /// interface atlas's icon rectangles the entries were
    /// (`UiRenderer::icon_rects`).
    blueprints_from: [usize; 3],
    entries_epoch: u64,
    land_contact: u32,
    atlas: f32,
}

impl FrameCompute {
    pub fn new(device: &wgpu::Device) -> Self {
        let compute = wgpu::ShaderStages::COMPUTE;
        let vertex = wgpu::ShaderStages::VERTEX;
        let entry = |binding, visibility, ty, dynamic: bool| wgpu::BindGroupLayoutEntry { binding, visibility, ty: wgpu::BindingType::Buffer { ty, has_dynamic_offset: dynamic, min_binding_size: None }, count: None };
        let uniform = wgpu::BufferBindingType::Uniform;
        let read = wgpu::BufferBindingType::Storage { read_only: true };
        let write = wgpu::BufferBindingType::Storage { read_only: false };
        let shared_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("frame compute: frame + views"), entries: &[entry(0, compute, uniform, false), entry(1, compute, uniform, false)] });
        let table_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frame compute: entity table"),
            entries: &[0, 1, 2, 3, 4, 5].map(|b| entry(b, compute, read, false)),
        });
        let out_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frame compute: outputs"),
            entries: &[0, 1, 2, 3, 4].map(|b| entry(b, compute, write, false)),
        });
        let mut icon_entries = vec![entry(0, vertex, uniform, false), entry(1, vertex, uniform, true)];
        icon_entries.extend((2..=9).map(|b| entry(b, vertex, read, false)));
        let icon_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("strategic icons: entity table"), entries: &icon_entries });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("frame compute"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("frame compute"), bind_group_layouts: &[Some(&shared_layout), Some(&table_layout), Some(&out_layout)], immediate_size: 0 });
        let pipelines = ["cs_blend", "cs_classify", "cs_count", "cs_place"].map(|entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: Some(entry), layout: Some(&layout), module: &shader, entry_point: Some(entry), compilation_options: Default::default(), cache: None })
        });
        let uniform_buffer = |label, size| device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let none = wgpu::BufferUsages::empty();
        Self {
            shared_layout,
            table_layout,
            out_layout,
            icon_layout,
            pipelines,
            frame: uniform_buffer("frame compute: frame", std::mem::size_of::<FrameUniform>() as u64),
            views: uniform_buffer("frame compute: cull views", VIEW_STRIDE * VIEWS as u64),
            ring: None,
            blueprints: storage(device, "entity table: blueprint icons", 16, none),
            families: storage(device, "entity table: mesh families", 16, none),
            selection: storage(device, "entity table: selection bits", 16, none),
            entries: storage(device, "entity table: icon atlas entries", 32, none),
            armies: storage(device, "entity table: army colours", 16 * 17, none),
            instances: storage(device, "frame compute: instances", INSTANCE_BYTES, none),
            bits: storage(device, "frame compute: list bits", 16, none),
            counts: storage(device, "frame compute: list counts", 16, none),
            visible: storage(device, "frame compute: visible slots", 16, none),
            args: storage(device, "frame compute: draw arguments", 16 * VIEWS as u64, wgpu::BufferUsages::INDIRECT),
            binds: None,
            seq: 0,
            slots: 0,
            icons: 0,
            ids: Vec::new(),
            selected: Vec::new(),
            selected_ids: Vec::new(),
            selected_seq: 0,
            seen: Vec::new(),
            blueprints_stale: false,
            blueprints_from: [0; 3],
            entries_epoch: u64::MAX,
            land_contact: NO_ENTRY,
            atlas: 1.0,
        }
    }

    /// Group 1 of the strategic icons' pipeline (`ui.rs` makes it).
    pub fn icon_layout(&self) -> &wgpu::BindGroupLayout {
        &self.icon_layout
    }

    /// Words of a list's bit array for the committed tick.
    fn words(&self) -> u32 {
        self.icons.div_ceil(32)
    }

    /// A tick's job is done: frames draw it from now on. Returns the id
    /// list of the tick before, for the table to reuse.
    pub fn commit(&mut self, device: &wgpu::Device, tick: &mut Tick) -> Vec<(u32, u32)> {
        if let Some(ring) = tick.ring.take() {
            self.ring = Some(ring);
            self.binds = None;
        }
        (self.seq, self.slots, self.icons) = (tick.seq, tick.slots, tick.icons);
        let before = std::mem::replace(&mut self.ids, std::mem::take(&mut tick.ids));
        if !tick.new_blueprints.is_empty() {
            self.seen.append(&mut tick.new_blueprints);
            self.seen.sort_unstable();
            self.seen.dedup();
            self.blueprints_stale = true;
        }
        let none = wgpu::BufferUsages::empty();
        let lists = (VIEWS * ICON_LISTS) as u64 * self.words() as u64 * 4;
        let mut remade = fit(device, &mut self.instances, "frame compute: instances", self.slots as u64 * INSTANCE_BYTES, none);
        remade |= fit(device, &mut self.selection, "entity table: selection bits", self.slots.div_ceil(32) as u64 * 4, none);
        remade |= fit(device, &mut self.bits, "frame compute: list bits", lists, none);
        remade |= fit(device, &mut self.counts, "frame compute: list counts", lists, none);
        remade |= fit(device, &mut self.visible, "frame compute: visible slots", VIEWS as u64 * self.icons as u64 * 4, none);
        if remade {
            self.binds = None;
            // (The selection's bits are uploaded again.)
            self.selected.clear();
            self.selected_seq = 0;
        }
        before
    }

    /// The slot of entity `id` in the committed tick.
    pub fn slot_of(&self, id: u32) -> Option<u32> {
        self.ids.binary_search_by_key(&id, |&(id, _)| id).ok().map(|i| self.ids[i].1)
    }


    fn write_table(device: &wgpu::Device, queue: &wgpu::Queue, buffer: &mut wgpu::Buffer, label: &str, bytes: &[u8]) -> bool {
        let remade = fit(device, buffer, label, bytes.len() as u64, wgpu::BufferUsages::empty());
        if !bytes.is_empty() {
            queue.write_buffer(buffer, 0, bytes);
        }
        remade
    }

    /// The blueprint icon table, written when an entity of a blueprint not
    /// seen before can show an icon, or the sim's tables are new: each seen
    /// blueprint's own icon and contact shape as entries of the interface's
    /// atlas (`UiRenderer::icon_entry`: only icons in use take atlas room),
    /// every blueprint's layer and fade zoom. Before the interface's
    /// vertices are built (the new entries' textures go into the atlas with
    /// them).
    pub fn sync_icons(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, input: &super::world::FrameInput, ui: &mut super::ui::UiRenderer) {
        let ptr = |a: Option<usize>| a.unwrap_or(0);
        let from = [ptr(input.blueprint_icons.as_ref().map(|a| std::sync::Arc::as_ptr(a) as usize)), ptr(input.blueprint_icon_layer.as_ref().map(|a| std::sync::Arc::as_ptr(a) as usize)), ptr(input.blueprint_icon_zoom.as_ref().map(|a| std::sync::Arc::as_ptr(a) as usize))];
        if !self.blueprints_stale && from == self.blueprints_from {
            return;
        }
        // (Before the interface has the game's files no icon can be found.)
        let Some(names) = input.blueprint_icons.as_deref().filter(|_| ui.has_vfs()) else { return };
        let (layers, zooms) = (input.blueprint_icon_layer.as_deref(), input.blueprint_icon_zoom.as_deref());
        let layer_of = |bp: usize| layers.and_then(|l| l.get(bp).copied()).unwrap_or(0);
        let mut rows: Vec<BlueprintRow> = (0..names.len()).map(|bp| BlueprintRow { full: NO_ENTRY, contact: NO_ENTRY, fade_zoom: zooms.and_then(|z| z.get(bp).copied()).unwrap_or(-1.0), layer: layer_of(bp) as u32 }).collect();
        for &bp in &self.seen {
            let bp = bp as usize;
            let Some(name) = names.get(bp).filter(|n| !n.is_empty()) else { continue };
            rows[bp].full = ui.icon_entry(name);
            rows[bp].contact = ui.icon_entry(super::overlays::unidentified_icon(name, layer_of(bp) == super::overlays::AIR_LAYER));
        }
        self.land_contact = ui.icon_entry(super::overlays::LAND_CONTACT);
        if Self::write_table(device, queue, &mut self.blueprints, "entity table: blueprint icons", bytemuck::cast_slice(&rows)) {
            self.binds = None;
        }
        (self.blueprints_stale, self.blueprints_from) = (false, from);
        self.ensure_binds(device);
    }

    /// The icon entries' rectangles in the interface's atlas, written when
    /// they changed (new entries, the atlas regenerated). After the
    /// interface's vertices are built.
    pub fn sync_entries(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ui: &super::ui::UiRenderer) {
        let (entries, epoch, atlas) = ui.icon_rects();
        if epoch == self.entries_epoch {
            return;
        }
        if Self::write_table(device, queue, &mut self.entries, "entity table: icon atlas entries", bytemuck::cast_slice(entries)) {
            self.binds = None;
        }
        (self.entries_epoch, self.atlas) = (epoch, atlas as f32);
        // (The frame's uniform has the atlas's size: the next `prepare`
        // writes it; it never changes after the first.)
        self.ensure_binds(device);
    }

    /// Each mesh family's last LOD cutoff (by mesh index; huge: never past
    /// it).
    pub fn set_families(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, cutoffs: &[f32]) {
        if Self::write_table(device, queue, &mut self.families, "entity table: mesh families", bytemuck::cast_slice(cutoffs)) {
            self.binds = None;
        }
    }

    /// Each army's colour, by army (0: none).
    pub fn set_armies(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, colors: &[[f32; 4]]) {
        if Self::write_table(device, queue, &mut self.armies, "entity table: army colours", bytemuck::cast_slice(colors)) {
            self.binds = None;
        }
    }

    fn make_binds(&self, device: &wgpu::Device, ring: &Ring) -> Binds {
        fn whole(binding: u32, b: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry { binding, resource: b.as_entire_binding() }
        }
        let shared = device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("frame compute: frame + views"), layout: &self.shared_layout, entries: &[whole(0, &self.frame), whole(1, &self.views)] });
        let table = std::array::from_fn(|now| {
            let before = (now + 2) % 3;
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("frame compute: entity table"),
                layout: &self.table_layout,
                entries: &[whole(0, &ring.rows[before]), whole(1, &ring.rows[now]), whole(2, &ring.icon_order[now]), whole(3, &self.blueprints), whole(4, &self.families), whole(5, &self.selection)],
            })
        });
        let out = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frame compute: outputs"),
            layout: &self.out_layout,
            entries: &[whole(0, &self.instances), whole(1, &self.bits), whole(2, &self.counts), whole(3, &self.visible), whole(4, &self.args)],
        });
        let icons = std::array::from_fn(|now| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("strategic icons: entity table"),
                layout: &self.icon_layout,
                entries: &[
                    whole(0, &self.frame),
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &self.views, offset: 0, size: wgpu::BufferSize::new(VIEW_STRIDE) }) },
                    whole(2, &ring.rows[now]),
                    whole(3, &self.instances),
                    whole(4, &self.visible),
                    whole(5, &self.blueprints),
                    whole(6, &self.families),
                    whole(7, &self.selection),
                    whole(8, &self.entries),
                    whole(9, &self.armies),
                ],
            })
        });
        Binds { shared, table, out, icons }
    }

    /// The frame's uniforms, the selection's bits when the selection or the
    /// tick changed, and the bind groups when a buffer was remade.
    pub fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, p: &FrameParams) {
        if self.ring.is_none() {
            return;
        }
        if self.selected_seq != self.seq || self.selected_ids != p.selection {
            self.selected_seq = self.seq;
            self.selected_ids.clear();
            self.selected_ids.extend_from_slice(p.selection);
            let mut bits = vec![0u32; self.slots.div_ceil(32) as usize];
            for &id in p.selection {
                if let Some(slot) = self.slot_of(id) {
                    bits[slot as usize / 32] |= 1 << (slot % 32);
                }
            }
            if bits != self.selected && !bits.is_empty() {
                queue.write_buffer(&self.selection, 0, bytemuck::cast_slice(&bits));
                self.selected = bits;
            }
        }
        let hovered = p.hovered.and_then(|id| self.slot_of(id)).unwrap_or(u32::MAX);
        let frame = FrameUniform { blend: [p.alpha, p.icon_scale, p.ui_scale, self.atlas], counts: [self.slots, self.icons, hovered, p.always_icons as u32], lists: [self.words(), self.icons, self.land_contact, 0] };
        queue.write_buffer(&self.frame, 0, bytemuck::bytes_of(&frame));
        let mut views = p.views;
        for (i, v) in views.iter_mut().enumerate() {
            v.kind[1] = i as u32;
        }
        queue.write_buffer(&self.views, 0, bytemuck::cast_slice(&views));
        self.ensure_binds(device);
    }

    /// The bind groups again after a table's buffer was remade (a table
    /// written after `prepare`).
    pub fn ensure_binds(&mut self, device: &wgpu::Device) {
        if let (None, Some(ring)) = (&self.binds, self.ring.clone()) {
            self.binds = Some(self.make_binds(device, &ring));
        }
    }

    /// The compute passes, before anything draws from the table.
    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        let Some(binds) = self.binds.as_ref().filter(|_| self.seq > 0) else { return };
        let label = "frame compute: blend, classify, count, place";
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some(label), timestamp_writes: super::gpu_prof::compute_pass_writes(label) });
        pass.set_bind_group(0, &binds.shared, &[]);
        pass.set_bind_group(1, &binds.table[(self.seq % 3) as usize], &[]);
        pass.set_bind_group(2, &binds.out, &[]);
        let groups = [self.slots.div_ceil(64), self.words().div_ceil(64), VIEWS as u32, self.icons.div_ceil(64)];
        for (pipeline, n) in self.pipelines.iter().zip(groups) {
            if n > 0 {
                pass.set_pipeline(pipeline);
                pass.dispatch_workgroups(n, 1, 1);
            }
        }
    }

    /// The strategic icons' draw, once a tick is committed and prepared.
    pub fn icon_pass(&self) -> Option<IconPass<'_>> {
        let binds = self.binds.as_ref().filter(|_| self.seq > 0)?;
        Some(IconPass { bind: &binds.icons[(self.seq % 3) as usize], args: &self.args })
    }

    /// Runs the passes and reads back what they made (tests): each cull
    /// view's visible icons as entity ids in draw order (`u32::MAX`: a
    /// jammer's fake), and every entity's blended instance (id, the world
    /// matrix's three rows) in id order.
    #[cfg(test)]
    #[allow(clippy::type_complexity)]
    pub fn read_back(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> ([Vec<u32>; VIEWS], Vec<(u32, [[f32; 4]; 3])>) {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame compute: test readback") });
        self.encode(&mut encoder);
        let sizes = [self.args.size(), (VIEWS as u64 * self.icons as u64 * 4).max(4), (self.slots as u64 * INSTANCE_BYTES).max(4)];
        let copies: Vec<wgpu::Buffer> = [&self.args, &self.visible, &self.instances]
            .iter()
            .zip(sizes)
            .map(|(from, size)| {
                let to = device.create_buffer(&wgpu::BufferDescriptor { label: Some("frame compute: test readback"), size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
                encoder.copy_buffer_to_buffer(from, 0, &to, 0, size);
                to
            })
            .collect();
        queue.submit([encoder.finish()]);
        for c in &copies {
            c.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        }
        device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
        let words = |b: &wgpu::Buffer| -> Vec<u32> { bytemuck::pod_collect_to_vec(&b.slice(..).get_mapped_range()) };
        let (args, visible, instances) = (words(&copies[0]), words(&copies[1]), words(&copies[2]));
        let mut id_of = vec![u32::MAX; self.slots as usize];
        for &(id, slot) in &self.ids {
            id_of[slot as usize] = id;
        }
        let views = std::array::from_fn(|v| {
            let (from, n) = (v * self.icons as usize, args[v * 4 + 1] as usize);
            visible[from..from + n].iter().map(|&slot| id_of[slot as usize]).collect()
        });
        let rows = self.ids.iter().map(|&(id, slot)| (id, std::array::from_fn(|r| std::array::from_fn(|c| f32::from_bits(instances[slot as usize * 20 + r * 4 + c]))))).collect();
        (views, rows)
    }
}
