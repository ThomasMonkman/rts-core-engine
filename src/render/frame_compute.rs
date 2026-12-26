//! The frame's compute over the entity table (`table.rs`): once per frame
//! the GPU blends every entity between its two ticks, decides per cull view
//! what the view shows, writes ordered lists of what to draw with the
//! indirect draw arguments that go with them, and poses the bones of the
//! meshes listed (`shaders/frame_compute.wesl`: blend, and the strategic
//! icons' classify, count, place; `shaders/mesh_compute.wesl`: the meshes'
//! and shadow casters'; `shaders/pose.wesl`). The consumers draw from those
//! lists: each world view's and the minimap's strategic icons
//! (`shaders/icons.wesl`, in the interface's pass: `ui.rs`), each world
//! view's meshes and its sun shadow cascades' casters
//! (`shaders/mesh_data.wesl`: `models.rs`, `shadows.rs`).
//!
//! The CPU's part of a frame here is a few small uniforms: the blend
//! fraction, the cull views (cameras, shadow cascades), the hovered slot;
//! and the few mesh instances it authors itself (ghosts, the interface's
//! meshes). Nothing per frame depends on how many entities there are. Per
//! tick (at the commit) it swaps which of the ring's buffers are "before"
//! and "now" and writes where each mesh family sits in the tick's order;
//! when they change it rewrites the selection's bits and the small tables
//! beside the entity table (blueprint icons, icon atlas entries, mesh
//! families and assets, army colours).
//!
//! Each head has a `FrameCompute` of its own (`scene::Head`,
//! [`FrameCompute::for_head`]): everything the passes write (`instances`,
//! the bit arrays, counts, visible lists, draw arguments, the bone
//! palette), the two uniforms, and its copies of the small tables (the
//! icon tables name entries of the head's own interface atlas). The heads
//! share the pipelines, and the ring, which the scene hands each at the
//! commit or when it next draws ([`Committed`]).

use bytemuck::{Pod, Zeroable};

use super::table::Ring;

const SHADER: &str = include_str!(concat!(env!("OUT_DIR"), "/frame_compute.wgsl"));
const MESH_SHADER: &str = include_str!(concat!(env!("OUT_DIR"), "/mesh_compute.wgsl"));
const POSE_SHADER: &str = include_str!(concat!(env!("OUT_DIR"), "/pose.wgsl"));

/// Cull views a frame has (`table.wesl` `VIEWS`): the world views
/// (`scene::MAX_VIEWS`), then the minimap.
pub const VIEWS: usize = super::scene::MAX_VIEWS + 1;
pub const MINIMAP_VIEW: usize = VIEWS - 1;
/// `table.wesl` `ICON_LISTS`: a view's six icon lists and its lifebars'.
const ICON_LISTS: usize = 7;
/// The words of a list a count invocation walks (`COUNT_BLOCK` in the
/// shaders).
const COUNT_BLOCK: u32 = 16;
/// A world view's mesh lists (`table.wesl` `MESH_LISTS`): what it draws
/// ([`MAIN_LIST`]), then what casts into each sun shadow cascade.
pub const MESH_LISTS: usize = 1 + super::globals::CASCADES;
pub const MAIN_LIST: usize = 0;
/// Levels of detail a mesh family has at most (`table.wesl` `LEVELS`).
pub const LEVELS: usize = 4;
const VIEW_STRIDE: u64 = 512;
/// Bytes of an `Instance`.
const INSTANCE_BYTES: u64 = std::mem::size_of::<Instance>() as u64;
/// Bytes of a bone's skinning matrix in the palette (three rows).
const BONE_BYTES: u64 = 48;
/// Bytes of a bucket's indexed indirect arguments.
const ARGS_BYTES: u64 = 20;

/// `table.wesl` `VIEW_*`.
pub const VIEW_WORLD: u32 = 0;
pub const VIEW_MINIMAP: u32 = 1;
pub const VIEW_OFF: u32 = 2;

/// `table.wesl` `NONE`.
pub const NONE: u32 = u32::MAX;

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
    planes: [[f32; 4]; 6],
    cascade_x: [[f32; 4]; super::globals::CASCADES],
    cascade_y: [[f32; 4]; super::globals::CASCADES],
    cascade_area: [[f32; 4]; super::globals::CASCADES],
    shadow: [u32; 4],
    pad: [u32; 28],
}

const _: () = assert!(std::mem::size_of::<CullView>() as u64 == VIEW_STRIDE);

impl CullView {
    pub fn off() -> Self {
        Self { kind: [VIEW_OFF, 0, 0, 0], ..Self::zeroed() }
    }

    /// A world view: `rect` in window pixels, icons clipped to it and
    /// listed up to `margin` pixels outside it; `lod_scale`: the camera's
    /// LOD scale (`SC_CameraScaleLOD`), which `lod` includes and the
    /// lifebars' size leaves out; `cascades`: its sun shadow cascades
    /// (none: no shadows drawn).
    pub fn world(view_proj: glam::Mat4, rect: [f32; 4], lod: &super::camera::LodPlane, lod_scale: f32, zoom: f32, margin: f32, cascades: Option<&super::shadows::Cascades>) -> Self {
        let n = lod.forward * lod.scale;
        let mut v = Self { view_proj: view_proj.to_cols_array_2d(), rect, clip: rect, lod: [n.x, n.y, n.z, -n.dot(lod.eye)], params: [zoom, margin, lod_scale, 0.0], kind: [VIEW_WORLD, 0, 0, 0], planes: super::scene::frustum_planes(view_proj).map(|p| p.to_array()), ..Self::zeroed() };
        if let Some(c) = cascades {
            v.shadow[0] = c.count as u32;
            for i in 0..c.count {
                v.cascade_x[i] = c.view[i].row(0).to_array();
                v.cascade_y[i] = c.view[i].row(1).to_array();
                v.cascade_area[i] = [c.area[i][0], c.area[i][1], c.area[i][2], 0.0];
            }
        }
        v
    }

    /// The minimap: straight down through `view_proj` into the control's
    /// `rect`.
    pub fn minimap(view_proj: glam::Mat4, rect: [f32; 4], zoom: f32, margin: f32) -> Self {
        Self { view_proj: view_proj.to_cols_array_2d(), rect, clip: rect, params: [zoom, margin, 0.0, 0.0], kind: [VIEW_MINIMAP, 0, 0, 0], ..Self::zeroed() }
    }
}

/// `table.wesl` `Frame`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct FrameUniform {
    blend: [f32; 4],
    counts: [u32; 4],
    lists: [u32; 4],
    meshes: [u32; 4],
    time: [f32; 4],
    tables: [u32; 4],
    bars: [u32; 4],
    allies: [u32; 8],
}

/// Whose lifebars a frame shows (`table.wesl` `bar_shown`; moho's
/// `ui_RenderUnitBars`, `UI_ForceLifbarsOnEnemy`, the profile's
/// `show_attached_unit_lifebars`).
#[derive(Clone, Copy, Debug, Default)]
pub struct BarParams {
    pub on: bool,
    pub show_attached: bool,
    pub force_enemy: bool,
    /// No army is the player's: every army's bars show.
    pub observer: bool,
    /// The unit under the cursor.
    pub hovered: Option<u32>,
    /// A bit per army: the player's own and its allies'.
    pub allies: [u32; 8],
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

/// `table.wesl` `Instance`: a mesh instance as the vertex shaders read it.
/// The blend pass writes one per slot; the CPU authors the few that are no
/// entity's (ghosts, the interface's meshes: [`FrameCompute::set_authored`]).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Instance {
    /// The world matrix's three rows.
    pub rows: [[f32; 4]; 3],
    /// rgb = team colour (negative: none), a = the fraction built.
    pub color: [f32; 4],
    /// xy = tread scroll, z = health, w = the mesh's age.
    pub misc: [f32; 4],
    /// x = its first bone matrix ([`NONE`]: rest pose), y = the Seraphim
    /// ramp band ([`NONE`]), z = 1 under construction, w = a lifetime in
    /// seconds as float bits.
    pub bits: [u32; 4],
}

impl Instance {
    /// An instance the CPU authors: `model`, a colour (`None`: no team
    /// colour), and for the interface's timed meshes their age and
    /// lifetime. In its rest pose, on the falloff ramp's first band (as
    /// these always drew).
    pub fn authored(model: glam::Mat4, color: Option<[f32; 3]>, age: f32, lifetime: f32) -> Self {
        let [r, g, b] = color.unwrap_or([-1.0; 3]);
        Self { rows: [model.row(0).to_array(), model.row(1).to_array(), model.row(2).to_array()], color: [r, g, b, 1.0], misc: [0.0, 0.0, 1.0, age], bits: [NONE, 0, 0, lifetime.to_bits()] }
    }
}

/// `table.wesl` `Family`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct FamilyRow {
    pub cutoffs: [f32; 4],
    pub assets: [u32; 4],
    /// Levels, the skeleton's place in the pose data ([`NONE`]), bones.
    pub meta: [u32; 4],
    /// `[0]`: the last cutoff (huge: never past it).
    pub past: [f32; 4],
}

/// `table.wesl` `Asset`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct AssetRow {
    pub index_count: u32,
    pub first_index: u32,
    pub base_vertex: i32,
    pub flags: u32,
    pub technique: f32,
    pub shading: f32,
    pub radius: f32,
    pub family: u32,
}

/// [`AssetRow::flags`] (`table.wesl` `ASSET_*`).
pub mod asset {
    pub const READY: u32 = 1;
    pub const WRECK: u32 = 2;
    pub const CUTOUT: u32 = 4;
    pub const EFFECT: u32 = 8;
    pub const SCROLLS: u32 = 16;
    pub const BUILD: u32 = 32;
    pub const SHIELD: u32 = 64;
    pub const NO_SHADOW: u32 = 128;
    pub const TIMED: u32 = 1 << 18;
    pub const MOTION_SHIFT: u32 = 8;
    pub const STYLE_SHIFT: u32 = 12;
    pub const LEVEL_SHIFT: u32 = 16;
}

/// What a frame decides on the CPU for the passes.
pub struct FrameParams<'a> {
    /// The blend fraction between the two ticks.
    pub alpha: f32,
    pub views: [CullView; VIEWS],
    /// The world views with mesh lists: the first so many cull views.
    pub world_views: usize,
    /// The selection (sorted ids) and the unit whose icon is under the
    /// cursor.
    pub selection: &'a [u32],
    pub hovered: Option<u32>,
    pub icon_scale: f32,
    pub ui_scale: f32,
    pub always_icons: bool,
    /// Every mesh drawn at its first level wherever it is (tests).
    pub no_cull: bool,
    /// The game tick the frame shows, with its fraction (meshes' ages).
    pub time: f32,
    pub bars: BarParams,
}

/// Group 2 of the models' and the shadow casters' pipelines
/// (`mesh_data.wesl`): instances, the list naming them, the bone palette,
/// the assets.
pub fn mesh_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let entry = |binding| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::VERTEX, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None }, count: None };
    crate::render::bind_group_layout(device, &wgpu::BindGroupLayoutDescriptor { label: Some("models: instances, lists, bone palette, assets"), entries: &[0, 1, 2, 3].map(entry) })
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
    mesh_table: [wgpu::BindGroup; 3],
    mesh_out: wgpu::BindGroup,
    pose_table: [wgpu::BindGroup; 3],
    pose_out: wgpu::BindGroup,
    icons: [wgpu::BindGroup; 3],
    /// Group 2 of the mesh pipelines: the table's instances through the
    /// frame's lists, and the CPU's own.
    meshes: wgpu::BindGroup,
    authored: wgpu::BindGroup,
}

/// What the interface's pass needs to draw a view's strategic icons
/// ([`FrameCompute::icon_pass`]).
pub struct IconPass<'a> {
    pub bind: &'a wgpu::BindGroup,
    pub args: &'a wgpu::Buffer,
}

impl IconPass<'_> {
    /// World view `view`'s lifebars (`icons.wesl` `vs_bar`), under its
    /// icons: an indirect instanced draw of the entries after its icons in
    /// its visible list.
    pub fn draw_bars(&self, pass: &mut wgpu::RenderPass<'_>, view: usize, bars: &wgpu::RenderPipeline) {
        pass.set_bind_group(1, self.bind, &[(view as u64 * VIEW_STRIDE) as u32]);
        pass.set_pipeline(bars);
        pass.draw_indirect(self.args, (VIEWS + view) as u64 * 16);
    }

    /// Cull view `view`'s icons (the interface's group 0 is set): their
    /// opaque texels' depth, last icon first, then the icons themselves
    /// (`icons.wesl`), an indirect instanced draw each.
    /// (`occluders` none: every icon whole, the same picture the slow way.)
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, view: usize, occluders: Option<&wgpu::RenderPipeline>, icons: &wgpu::RenderPipeline) {
        pass.set_bind_group(1, self.bind, &[(view as u64 * VIEW_STRIDE) as u32]);
        if let Some(occluders) = occluders {
            pass.set_pipeline(occluders);
            pass.draw_indirect(self.args, view as u64 * 16);
        }
        pass.set_pipeline(icons);
        pass.draw_indirect(self.args, view as u64 * 16);
    }
}

/// What a mesh pass draws from ([`FrameCompute::mesh_data`]): group 2 for
/// the frame's lists (a bucket's draw is `draw_indexed_indirect` from
/// `args` at [`MeshData::bucket`]) and for the instances the CPU authored
/// (drawn directly, by their index).
#[derive(Clone, Copy)]
pub struct MeshData<'a> {
    pub lists: &'a wgpu::BindGroup,
    pub authored: &'a wgpu::BindGroup,
    pub args: &'a wgpu::Buffer,
    assets: u64,
}

impl MeshData<'_> {
    /// Where mesh asset `asset`'s bucket of world view `view`'s list `list`
    /// ([`MAIN_LIST`], or 1 + a cascade) has its indirect arguments.
    pub fn bucket(&self, view: usize, list: usize, asset: u32) -> u64 {
        ((view * MESH_LISTS + list) as u64 * self.assets + u64::from(asset)) * ARGS_BYTES
    }
}

pub struct FrameCompute {
    shared_layout: wgpu::BindGroupLayout,
    table_layout: wgpu::BindGroupLayout,
    out_layout: wgpu::BindGroupLayout,
    mesh_table_layout: wgpu::BindGroupLayout,
    mesh_out_layout: wgpu::BindGroupLayout,
    pose_table_layout: wgpu::BindGroupLayout,
    pose_out_layout: wgpu::BindGroupLayout,
    icon_layout: wgpu::BindGroupLayout,
    mesh_layout: wgpu::BindGroupLayout,
    pipelines: [wgpu::ComputePipeline; 5],
    mesh_pipelines: [wgpu::ComputePipeline; 5],
    pose_pipeline: wgpu::ComputePipeline,
    frame: wgpu::Buffer,
    views: wgpu::Buffer,
    ring: Option<Ring>,
    ring_generation: u64,
    blueprints: wgpu::Buffer,
    families: wgpu::Buffer,
    family_ticks: wgpu::Buffer,
    assets: wgpu::Buffer,
    selection: wgpu::Buffer,
    entries: wgpu::Buffer,
    armies: wgpu::Buffer,
    /// Each blueprint's lifebar (size, height, offset), and the list it
    /// was written from.
    bar_sizes: wgpu::Buffer,
    bar_sizes_from: usize,
    /// The skeletons, clips and bindings (`models::PoseStore`'s buffers).
    pose_data: wgpu::Buffer,
    pose_index: wgpu::Buffer,
    instances: wgpu::Buffer,
    bits: wgpu::Buffer,
    counts: wgpu::Buffer,
    visible: wgpu::Buffer,
    args: wgpu::Buffer,
    mesh_bits: wgpu::Buffer,
    mesh_counts: wgpu::Buffer,
    mesh_visible: wgpu::Buffer,
    mesh_args: wgpu::Buffer,
    palette: wgpu::Buffer,
    /// The instances the CPU authors this frame, and their (index, asset).
    authored: wgpu::Buffer,
    authored_visible: wgpu::Buffer,
    binds: Option<Binds>,
    /// The committed tick: its number, slots, icon order entries, mesh
    /// order entries, and its entities' (id, slot) in id order.
    seq: u64,
    slots: u32,
    icons: u32,
    meshes: u32,
    ids: std::sync::Arc<Vec<(u32, u32)>>,
    /// Mesh assets and families in their tables, bone matrices the palette
    /// must hold, and the world views the mesh buffers are sized for.
    asset_count: u32,
    family_count: u32,
    bones: u64,
    world_views: u32,
    /// The selection's bits as uploaded, and what they were made from.
    selected: Vec<u32>,
    selected_ids: Vec<u32>,
    selected_seq: u64,
    /// Blueprints seen on an entity that can show an icon (ascending), and
    /// whether the blueprint table is behind them.
    seen: Vec<u32>,
    blueprints_stale: bool,
    /// What the blueprint table was last written from (the sim's icon
    /// names', layers' and fade zooms' tables, the projectiles' icons),
    /// where the projectiles' icons start in it, and the count of the
    /// interface atlas's icon rectangles the entries were
    /// (`UiRenderer::icon_rects`).
    blueprints_from: [usize; 4],
    projectile_base: u32,
    entries_epoch: u64,
    land_contact: u32,
    /// The pause and the stun badge's icon entries, and whether some unit
    /// has one this tick.
    badges: [u32; 2],
    badged: bool,
    atlas: f32,
}

/// A tick as the scene committed it, for a head's passes
/// ([`FrameCompute::commit`]).
pub struct Committed<'a> {
    /// The ring, and how many times its buffers were made.
    pub ring: &'a Ring,
    pub ring_generation: u64,
    pub seq: u64,
    pub slots: u32,
    pub icons: u32,
    /// Some unit has a badge (`table::badges`).
    pub badged: bool,
    /// Entries of the mesh order.
    pub meshes: u32,
    /// (id, slot) of its entities, in id order.
    pub ids: &'a std::sync::Arc<Vec<(u32, u32)>>,
    /// Every blueprint seen so far on an entity that can show an icon,
    /// ascending.
    pub seen: &'a [u32],
}

/// The passes' layouts and pipelines: the same for every head (made once,
/// handed on by [`FrameCompute::for_head`]).
#[derive(Clone)]
struct Programs {
    shared_layout: wgpu::BindGroupLayout,
    table_layout: wgpu::BindGroupLayout,
    out_layout: wgpu::BindGroupLayout,
    mesh_table_layout: wgpu::BindGroupLayout,
    mesh_out_layout: wgpu::BindGroupLayout,
    pose_table_layout: wgpu::BindGroupLayout,
    pose_out_layout: wgpu::BindGroupLayout,
    icon_layout: wgpu::BindGroupLayout,
    mesh_layout: wgpu::BindGroupLayout,
    pipelines: [wgpu::ComputePipeline; 5],
    mesh_pipelines: [wgpu::ComputePipeline; 5],
    pose_pipeline: wgpu::ComputePipeline,
}

impl Programs {
    fn new(device: &wgpu::Device) -> Self {
        let compute = wgpu::ShaderStages::COMPUTE;
        let vertex = wgpu::ShaderStages::VERTEX;
        let entry = |binding, visibility, ty, dynamic: bool| wgpu::BindGroupLayoutEntry { binding, visibility, ty: wgpu::BindingType::Buffer { ty, has_dynamic_offset: dynamic, min_binding_size: None }, count: None };
        let uniform = wgpu::BufferBindingType::Uniform;
        let read = wgpu::BufferBindingType::Storage { read_only: true };
        let write = wgpu::BufferBindingType::Storage { read_only: false };
        let reads = |label: &str, n: u32| crate::render::bind_group_layout(device, &wgpu::BindGroupLayoutDescriptor { label: Some(label), entries: &(0..n).map(|b| entry(b, compute, read, false)).collect::<Vec<_>>() });
        let writes = |label: &str, n: u32| crate::render::bind_group_layout(device, &wgpu::BindGroupLayoutDescriptor { label: Some(label), entries: &(0..n).map(|b| entry(b, compute, write, false)).collect::<Vec<_>>() });
        let shared_layout = crate::render::bind_group_layout(device, &wgpu::BindGroupLayoutDescriptor { label: Some("frame compute: frame + views"), entries: &[entry(0, compute, uniform, false), entry(1, compute, uniform, false)] });
        let table_layout = reads("frame compute: entity table", 9);
        let out_layout = writes("frame compute: outputs", 5);
        let mesh_table_layout = reads("frame compute: mesh order + tables", 6);
        let mesh_out_layout = writes("frame compute: mesh lists", 4);
        let pose_table_layout = reads("frame compute: pose ops + skeletons", 8);
        let pose_out_layout = writes("frame compute: bone palette", 1);
        let mut icon_entries = vec![entry(0, vertex, uniform, false), entry(1, vertex, uniform, true)];
        icon_entries.extend((2..=11).map(|b| entry(b, vertex, read, false)));
        let icon_layout = crate::render::bind_group_layout(device, &wgpu::BindGroupLayoutDescriptor { label: Some("strategic icons: entity table"), entries: &icon_entries });
        let mesh_layout = mesh_layout(device);
        let pipelines = |label: &str, source: &str, table: &wgpu::BindGroupLayout, out: &wgpu::BindGroupLayout, entries: &[&'static str]| -> Vec<wgpu::ComputePipeline> {
            let shader = crate::render::shader_module(device, label, source);
            let layout = crate::render::pipeline_layout(device, &wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: &[Some(&shared_layout), Some(table), Some(out)], immediate_size: 0 });
            entries.iter().map(|entry| crate::render::compute_pipeline(device, &wgpu::ComputePipelineDescriptor { label: Some(entry), layout: Some(&layout), module: &shader, entry_point: Some(entry), compilation_options: Default::default(), cache: None })).collect()
        };
        let five = |v: Vec<wgpu::ComputePipeline>| -> [wgpu::ComputePipeline; 5] { v.try_into().expect("five entry points") };
        let entity_pipelines = five(pipelines("frame compute", SHADER, &table_layout, &out_layout, &["cs_blend", "cs_classify", "cs_count_blocks", "cs_count", "cs_place"]));
        let mesh_pipelines = five(pipelines("frame compute: meshes", MESH_SHADER, &mesh_table_layout, &mesh_out_layout, &["cs_mesh_classify", "cs_mesh_count_blocks", "cs_mesh_count", "cs_mesh_place", "cs_mesh_args"]));
        let pose_pipeline = pipelines("frame compute: bones", POSE_SHADER, &pose_table_layout, &pose_out_layout, &["cs_pose"]).remove(0);
        Self { shared_layout, table_layout, out_layout, mesh_table_layout, mesh_out_layout, pose_table_layout, pose_out_layout, icon_layout, mesh_layout, pipelines: entity_pipelines, mesh_pipelines, pose_pipeline }
    }
}

impl FrameCompute {
    pub fn new(device: &wgpu::Device) -> Self {
        Self::with(device, Programs::new(device))
    }

    /// Another head's passes: the same pipelines, buffers of its own.
    pub fn for_head(&self, device: &wgpu::Device) -> Self {
        let programs = Programs {
            shared_layout: self.shared_layout.clone(),
            table_layout: self.table_layout.clone(),
            out_layout: self.out_layout.clone(),
            mesh_table_layout: self.mesh_table_layout.clone(),
            mesh_out_layout: self.mesh_out_layout.clone(),
            pose_table_layout: self.pose_table_layout.clone(),
            pose_out_layout: self.pose_out_layout.clone(),
            icon_layout: self.icon_layout.clone(),
            mesh_layout: self.mesh_layout.clone(),
            pipelines: self.pipelines.clone(),
            mesh_pipelines: self.mesh_pipelines.clone(),
            pose_pipeline: self.pose_pipeline.clone(),
        };
        Self::with(device, programs)
    }

    fn with(device: &wgpu::Device, programs: Programs) -> Self {
        let Programs { shared_layout, table_layout, out_layout, mesh_table_layout, mesh_out_layout, pose_table_layout, pose_out_layout, icon_layout, mesh_layout, pipelines: entity_pipelines, mesh_pipelines, pose_pipeline } = programs;
        let uniform_buffer = |label, size| device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let none = wgpu::BufferUsages::empty();
        Self {
            shared_layout,
            table_layout,
            out_layout,
            mesh_table_layout,
            mesh_out_layout,
            pose_table_layout,
            pose_out_layout,
            icon_layout,
            mesh_layout,
            pipelines: entity_pipelines,
            mesh_pipelines,
            pose_pipeline,
            frame: uniform_buffer("frame compute: frame", std::mem::size_of::<FrameUniform>() as u64),
            views: uniform_buffer("frame compute: cull views", VIEW_STRIDE * VIEWS as u64),
            ring: None,
            ring_generation: 0,
            blueprints: storage(device, "entity table: blueprint icons", 16, none),
            families: storage(device, "entity table: mesh families", 64, none),
            family_ticks: storage(device, "entity table: mesh families this tick", 16, none),
            assets: storage(device, "entity table: mesh assets", 32, none),
            selection: storage(device, "entity table: selection bits", 16, none),
            entries: storage(device, "entity table: icon atlas entries", 32, none),
            armies: storage(device, "entity table: army colours", 16 * 17, none),
            bar_sizes: storage(device, "entity table: blueprint lifebars", 16, none),
            bar_sizes_from: 0,
            pose_data: storage(device, "models: skeletons + clips", 16, none),
            pose_index: storage(device, "models: clip index", 16, none),
            instances: storage(device, "frame compute: instances", INSTANCE_BYTES, none),
            bits: storage(device, "frame compute: list bits", 16, none),
            counts: storage(device, "frame compute: list counts", 16, none),
            visible: storage(device, "frame compute: visible slots", 16, none),
            // (Per view: its icons', then, after every view's, its lifebars'.)
            args: storage(device, "frame compute: draw arguments", 16 * 2 * VIEWS as u64, wgpu::BufferUsages::INDIRECT),
            mesh_bits: storage(device, "frame compute: mesh list bits", 16, none),
            mesh_counts: storage(device, "frame compute: mesh list counts", 16, none),
            mesh_visible: storage(device, "frame compute: visible meshes", 16, none),
            mesh_args: storage(device, "frame compute: mesh draw arguments", ARGS_BYTES, wgpu::BufferUsages::INDIRECT),
            palette: storage(device, "frame compute: bone palette", BONE_BYTES, none),
            authored: storage(device, "models: authored instances", INSTANCE_BYTES, none),
            authored_visible: storage(device, "models: authored instances' assets", 16, none),
            binds: None,
            seq: 0,
            slots: 0,
            icons: 0,
            meshes: 0,
            ids: Default::default(),
            asset_count: 0,
            family_count: 0,
            bones: 0,
            world_views: 0,
            selected: Vec::new(),
            selected_ids: Vec::new(),
            selected_seq: 0,
            seen: Vec::new(),
            blueprints_stale: false,
            blueprints_from: [0; 4],
            projectile_base: 0,
            entries_epoch: u64::MAX,
            land_contact: NO_ENTRY,
            badges: [NO_ENTRY; 2],
            badged: false,
            atlas: 1.0,
        }
    }

    /// Group 1 of the strategic icons' pipeline (`ui.rs` makes it).
    pub fn icon_layout(&self) -> &wgpu::BindGroupLayout {
        &self.icon_layout
    }

    /// Group 2 of the models' and the shadow casters' pipelines
    /// (`mesh_data.wesl`).
    pub fn mesh_layout(&self) -> &wgpu::BindGroupLayout {
        &self.mesh_layout
    }

    /// Entries of a view's visible list: an entry of the order can be
    /// there twice, for its icon and for its lifebar.
    fn visible_per_view(&self) -> u32 {
        self.icons * 2
    }

    /// Words of an icon list's bit array for the committed tick.
    fn words(&self) -> u32 {
        self.icons.div_ceil(32)
    }

    /// Words of a mesh list's bit array: one more than the order needs, so
    /// a rank can be asked at the order's end (`mesh_compute.wesl` `rank`).
    fn mesh_words(&self) -> u32 {
        self.meshes / 32 + 1
    }

    /// A tick's job is done: frames draw it from now on. Returns the id
    /// list of the tick before, for the table to reuse.
    pub fn commit(&mut self, device: &wgpu::Device, tick: &Committed) -> Option<std::sync::Arc<Vec<(u32, u32)>>> {
        if self.seq == tick.seq && self.ring_generation == tick.ring_generation {
            return None;
        }
        if self.ring_generation != tick.ring_generation {
            self.ring = Some(tick.ring.clone());
            self.ring_generation = tick.ring_generation;
            self.binds = None;
        }
        (self.seq, self.slots, self.icons, self.meshes) = (tick.seq, tick.slots, tick.icons, tick.meshes);
        self.badged = tick.badged;
        let before = std::mem::replace(&mut self.ids, tick.ids.clone());
        if self.seen.len() != tick.seen.len() {
            self.seen.clear();
            self.seen.extend_from_slice(tick.seen);
            self.blueprints_stale = true;
        }
        let none = wgpu::BufferUsages::empty();
        let lists = (VIEWS * ICON_LISTS) as u64 * self.words() as u64 * 4;
        let mut remade = fit(device, &mut self.instances, "frame compute: instances", self.slots as u64 * INSTANCE_BYTES, none);
        remade |= fit(device, &mut self.selection, "entity table: selection bits", self.slots.div_ceil(32) as u64 * 4, none);
        remade |= fit(device, &mut self.bits, "frame compute: list bits", lists, none);
        remade |= fit(device, &mut self.counts, "frame compute: list counts", lists, none);
        let visible = VIEWS as u64 * self.visible_per_view() as u64 * 4;
        remade |= fit(device, &mut self.visible, "frame compute: visible slots", visible, none);
        if remade {
            self.binds = None;
            // (The selection's bits are uploaded again.)
            self.selected.clear();
            self.selected_seq = 0;
        }
        self.fit_meshes(device);
        Some(before)
    }

    /// The mesh passes' buffers, as large as the committed tick's order,
    /// the assets and the world views need.
    fn fit_meshes(&mut self, device: &wgpu::Device) {
        let none = wgpu::BufferUsages::empty();
        let views = self.world_views.max(1) as u64;
        let words = self.mesh_words() as u64;
        let levels = views * (MESH_LISTS * LEVELS) as u64;
        let mut remade = fit(device, &mut self.mesh_bits, "frame compute: mesh list bits", (levels + 1) * words * 4, none);
        remade |= fit(device, &mut self.mesh_counts, "frame compute: mesh list counts", levels * words * 4, none);
        remade |= fit(device, &mut self.mesh_visible, "frame compute: visible meshes", views * MESH_LISTS as u64 * self.meshes as u64 * 8, none);
        remade |= fit(device, &mut self.mesh_args, "frame compute: mesh draw arguments", views * MESH_LISTS as u64 * self.asset_count as u64 * ARGS_BYTES, wgpu::BufferUsages::INDIRECT);
        remade |= fit(device, &mut self.palette, "frame compute: bone palette", self.bones * BONE_BYTES, none);
        if remade {
            self.binds = None;
        }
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

    /// Another interface renderer's atlas from now on: its entries are not
    /// the ones the tables were written with.
    #[cfg(test)]
    pub fn forget_icons(&mut self) {
        self.blueprints_stale = true;
        self.entries_epoch = u64::MAX;
    }

    /// The blueprint icon table, written when an entity of a blueprint not
    /// seen before can show an icon, or the sim's tables are new: each seen
    /// blueprint's own icon and contact shape as entries of the interface's
    /// atlas (`UiRenderer::icon_entry`: only icons in use take atlas room),
    /// every blueprint's layer and fade zoom; after them the projectiles'
    /// icons by index (their size; the texture's entry for those that name
    /// one). Before the interface's vertices are built (the new entries'
    /// textures go into the atlas with them).
    pub fn sync_icons(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, input: &super::world::FrameInput, ui: &mut super::ui::UiRenderer) {
        let ptr = |a: Option<usize>| a.unwrap_or(0);
        let projectiles = &input.overlays.projectile_icons;
        let from = [
            ptr(input.blueprint_icons.as_ref().map(|a| std::sync::Arc::as_ptr(a) as usize)),
            ptr(input.blueprint_icon_layer.as_ref().map(|a| std::sync::Arc::as_ptr(a) as usize)),
            ptr(input.blueprint_icon_zoom.as_ref().map(|a| std::sync::Arc::as_ptr(a) as usize)),
            std::sync::Arc::as_ptr(projectiles) as usize ^ projectiles.len(),
        ];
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
            let own = input.blueprint_contacts.as_ref().and_then(|n| n.get(bp)).unwrap_or(name);
            rows[bp].contact = ui.icon_entry(super::overlays::unidentified_icon(own, layer_of(bp) == super::overlays::AIR_LAYER));
        }
        self.projectile_base = rows.len() as u32;
        rows.extend(projectiles.iter().map(|icon| match icon {
            // (A textured icon draws at its texture's size: any size here.)
            Some(icon) => match &icon.texture {
                Some(path) => BlueprintRow { full: ui.texture_entry(path), contact: NO_ENTRY, fade_zoom: 1.0, layer: 0 },
                None => BlueprintRow { full: NO_ENTRY, contact: NO_ENTRY, fade_zoom: icon.size.max(0.0), layer: 0 },
            },
            None => BlueprintRow { full: NO_ENTRY, contact: NO_ENTRY, fade_zoom: 0.0, layer: 0 },
        }));
        // (A textured icon whose texture isn't there shows nothing.)
        for (row, icon) in rows[self.projectile_base as usize..].iter_mut().zip(projectiles.iter()) {
            if icon.as_ref().is_some_and(|i| i.texture.is_some()) && row.full == NO_ENTRY {
                row.fade_zoom = 0.0;
            }
        }
        self.land_contact = ui.icon_entry(super::overlays::LAND_CONTACT);
        self.badges = super::overlays::BADGES.map(|path| ui.texture_entry(path));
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

    /// Each blueprint's lifebar (`Snapshot::blueprint_lifebars`: size,
    /// height, offset; a negative size: none), written when the list is
    /// another.
    pub fn set_bars(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, sizes: Option<&std::sync::Arc<Vec<[f32; 3]>>>) {
        let Some(sizes) = sizes else { return };
        let from = std::sync::Arc::as_ptr(sizes) as usize;
        if from == self.bar_sizes_from {
            return;
        }
        self.bar_sizes_from = from;
        let rows: Vec<[f32; 4]> = sizes.iter().map(|s| [s[0], s[1], s[2], 0.0]).collect();
        if Self::write_table(device, queue, &mut self.bar_sizes, "entity table: blueprint lifebars", bytemuck::cast_slice(&rows)) {
            self.binds = None;
        }
    }

    /// The mesh families (by mesh index) and assets (the sim's by index,
    /// then the interface's): written when the models' store changed.
    pub fn set_meshes(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, families: &[FamilyRow], assets: &[AssetRow]) {
        let mut remade = Self::write_table(device, queue, &mut self.families, "entity table: mesh families", bytemuck::cast_slice(families));
        remade |= Self::write_table(device, queue, &mut self.assets, "entity table: mesh assets", bytemuck::cast_slice(assets));
        if remade {
            self.binds = None;
        }
        (self.family_count, self.asset_count) = (families.len() as u32, assets.len() as u32);
        self.fit_meshes(device);
    }

    /// Per family (by mesh index) this tick: where it starts in the mesh
    /// order, its entities, its first bone matrix in the palette ([`NONE`]:
    /// no skeleton yet); `bones`: the palette's length. Written at the
    /// commit, and when a family's skeleton loads.
    pub fn set_family_ticks(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ticks: &[[u32; 4]], bones: u64) {
        if Self::write_table(device, queue, &mut self.family_ticks, "entity table: mesh families this tick", bytemuck::cast_slice(ticks)) {
            self.binds = None;
        }
        self.bones = bones;
        self.fit_meshes(device);
    }

    /// The models' pose data (skeletons, clips, bindings) and its index,
    /// when their buffers were remade.
    pub fn set_pose_buffers(&mut self, data: &wgpu::Buffer, index: &wgpu::Buffer) {
        (self.pose_data, self.pose_index) = (data.clone(), index.clone());
        self.binds = None;
    }

    /// Each army's colour, by army (0: none), with its band of the
    /// Seraphim falloff ramp in the fourth component (negative: none).
    pub fn set_armies(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, colors: &[[f32; 4]]) {
        if Self::write_table(device, queue, &mut self.armies, "entity table: army colours", bytemuck::cast_slice(colors)) {
            self.binds = None;
        }
    }

    /// The instances the CPU authors this frame (ghosts, the interface's
    /// meshes), each with its mesh asset: a draw of them is direct, the
    /// instance range their indices here.
    pub fn set_authored(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, instances: &[Instance], assets: &[u32]) {
        let pairs: Vec<[u32; 2]> = assets.iter().enumerate().map(|(i, &a)| [i as u32, a]).collect();
        let mut remade = Self::write_table(device, queue, &mut self.authored, "models: authored instances", bytemuck::cast_slice(instances));
        remade |= Self::write_table(device, queue, &mut self.authored_visible, "models: authored instances' assets", bytemuck::cast_slice(&pairs));
        if remade {
            self.binds = None;
        }
    }

    fn make_binds(&self, device: &wgpu::Device, ring: &Ring) -> Binds {
        fn whole(binding: u32, b: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry { binding, resource: b.as_entire_binding() }
        }
        let group = |label: &str, layout: &wgpu::BindGroupLayout, buffers: &[&wgpu::Buffer]| {
            let entries: Vec<wgpu::BindGroupEntry> = buffers.iter().enumerate().map(|(i, b)| whole(i as u32, b)).collect();
            device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some(label), layout, entries: &entries })
        };
        let shared = group("frame compute: frame + views", &self.shared_layout, &[&self.frame, &self.views]);
        let table = std::array::from_fn(|now| {
            let before = (now + 2) % 3;
            group("frame compute: entity table", &self.table_layout, &[&ring.rows[before], &ring.rows[now], &ring.icon_order[now], &self.blueprints, &self.families, &self.selection, &ring.ops[now], &self.armies, &self.family_ticks])
        });
        let out = group("frame compute: outputs", &self.out_layout, &[&self.instances, &self.bits, &self.counts, &self.visible, &self.args]);
        let mesh_table = std::array::from_fn(|now| group("frame compute: mesh order + tables", &self.mesh_table_layout, &[&ring.rows[now], &ring.mesh_order[now], &self.families, &self.family_ticks, &self.assets, &self.instances]));
        let mesh_out = group("frame compute: mesh lists", &self.mesh_out_layout, &[&self.mesh_bits, &self.mesh_counts, &self.mesh_visible, &self.mesh_args]);
        let pose_table = std::array::from_fn(|now| group("frame compute: pose ops + skeletons", &self.pose_table_layout, &[&ring.rows[now], &ring.mesh_order[now], &ring.ops[now], &self.families, &self.family_ticks, &self.pose_data, &self.pose_index, &self.mesh_bits]));
        let pose_out = group("frame compute: bone palette", &self.pose_out_layout, &[&self.palette]);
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
                    whole(10, &self.args),
                    whole(11, &self.bar_sizes),
                ],
            })
        });
        let meshes = group("models: the frame's lists", &self.mesh_layout, &[&self.instances, &self.mesh_visible, &self.palette, &self.assets]);
        let authored = group("models: authored instances", &self.mesh_layout, &[&self.authored, &self.authored_visible, &self.palette, &self.assets]);
        Binds { shared, table, out, mesh_table, mesh_out, pose_table, pose_out, icons, meshes, authored }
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
        if p.world_views as u32 > self.world_views {
            self.world_views = p.world_views as u32;
            self.fit_meshes(device);
        }
        let hovered = p.hovered.and_then(|id| self.slot_of(id)).unwrap_or(u32::MAX);
        let frame = FrameUniform {
            blend: [p.alpha, p.icon_scale, p.ui_scale, self.atlas],
            counts: [self.slots, self.icons, hovered, p.always_icons as u32 | (p.no_cull as u32) << 1 | (super::gfx_debug("rest-pose") as u32) << 2],
            lists: [self.words(), self.visible_per_view(), self.land_contact, self.projectile_base],
            meshes: [self.meshes, self.mesh_words(), p.world_views as u32, self.asset_count],
            time: [p.time, 0.0, 0.0, 0.0],
            tables: [self.family_count, self.badges[0], self.badges[1], self.badged as u32],
            bars: [p.bars.on as u32 | (p.bars.show_attached as u32) << 1 | (p.bars.force_enemy as u32) << 2 | (p.bars.observer as u32) << 3, p.bars.hovered.and_then(|id| self.slot_of(id)).unwrap_or(u32::MAX), 0, 0],
            allies: p.bars.allies,
        };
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
        let now = (self.seq % 3) as usize;
        let label = "frame compute: blend, lists, bones";
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some(label), timestamp_writes: super::gpu_prof::compute_pass_writes(label) });
        pass.set_bind_group(0, &binds.shared, &[]);
        pass.set_bind_group(1, &binds.table[now], &[]);
        pass.set_bind_group(2, &binds.out, &[]);
        let groups = [self.slots.div_ceil(64), self.words().div_ceil(64), (self.words().div_ceil(COUNT_BLOCK) * (VIEWS * ICON_LISTS) as u32).div_ceil(64), VIEWS as u32, self.icons.div_ceil(64)];
        for (pipeline, n) in self.pipelines.iter().zip(groups) {
            if n > 0 {
                pass.set_pipeline(pipeline);
                pass.dispatch_workgroups(n, 1, 1);
            }
        }
        if self.world_views == 0 {
            return;
        }
        // The meshes' lists, then the bones of what they show. (With no
        // entry in the order too: the arguments are then written all zero,
        // never left from a frame with another asset table.)
        pass.set_bind_group(1, &binds.mesh_table[now], &[]);
        pass.set_bind_group(2, &binds.mesh_out, &[]);
        let lists = self.world_views * (MESH_LISTS * LEVELS) as u32;
        let groups = [self.mesh_words().div_ceil(64), (self.mesh_words().div_ceil(COUNT_BLOCK) * lists).div_ceil(64), lists, self.meshes.div_ceil(64), self.asset_count.div_ceil(64)];
        for (pipeline, n) in self.mesh_pipelines.iter().zip(groups) {
            if n > 0 {
                pass.set_pipeline(pipeline);
                pass.dispatch_workgroups(n, 1, 1);
            }
        }
        if self.bones > 0 && self.meshes > 0 {
            pass.set_bind_group(1, &binds.pose_table[now], &[]);
            pass.set_bind_group(2, &binds.pose_out, &[]);
            pass.set_pipeline(&self.pose_pipeline);
            pass.dispatch_workgroups(self.meshes.div_ceil(64), 1, 1);
        }
    }

    /// The strategic icons' draw, once a tick is committed and prepared.
    pub fn icon_pass(&self) -> Option<IconPass<'_>> {
        let binds = self.binds.as_ref().filter(|_| self.seq > 0)?;
        Some(IconPass { bind: &binds.icons[(self.seq % 3) as usize], args: &self.args })
    }

    /// What the mesh passes draw from, once a tick is committed and
    /// prepared.
    pub fn mesh_data(&self) -> Option<MeshData<'_>> {
        let binds = self.binds.as_ref().filter(|_| self.seq > 0)?;
        Some(MeshData { lists: &binds.meshes, authored: &binds.authored, args: &self.mesh_args, assets: u64::from(self.asset_count) })
    }

    /// Group 2 of a mesh pipeline for one authored instance of one asset,
    /// with no bones (the shader lab's draws).
    #[cfg(test)]
    pub fn single(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, instance: Instance, asset: AssetRow) -> wgpu::BindGroup {
        use wgpu::util::DeviceExt;
        let buffer = |bytes: &[u8]| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("models: one instance"), contents: bytes, usage: wgpu::BufferUsages::STORAGE });
        let buffers = [buffer(bytemuck::bytes_of(&instance)), buffer(bytemuck::cast_slice(&[0u32, 0, 0, 0])), buffer(&[0; BONE_BYTES as usize]), buffer(bytemuck::bytes_of(&asset))];
        let entries: Vec<wgpu::BindGroupEntry> = buffers.iter().enumerate().map(|(i, b)| wgpu::BindGroupEntry { binding: i as u32, resource: b.as_entire_binding() }).collect();
        device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("models: one instance"), layout, entries: &entries })
    }

    #[cfg(test)]
    fn read(&self, device: &wgpu::Device, queue: &wgpu::Queue, buffers: &[(&wgpu::Buffer, u64)]) -> Vec<Vec<u32>> {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame compute: test readback") });
        self.encode(&mut encoder);
        let copies: Vec<wgpu::Buffer> = buffers
            .iter()
            .map(|&(from, size)| {
                let size = size.max(4).min(from.size());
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
        copies.iter().map(|b| bytemuck::pod_collect_to_vec(&b.slice(..).get_mapped_range())).collect()
    }

    /// Runs the passes and reads back what they made (tests): each cull
    /// view's visible icons as entity ids in draw order (`u32::MAX`: a
    /// jammer's fake), and every entity's blended instance (id, the world
    /// matrix's three rows) in id order.
    #[cfg(test)]
    #[allow(clippy::type_complexity)]
    pub fn read_back(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> ([Vec<u32>; VIEWS], Vec<(u32, [[f32; 4]; 3])>) {
        let read = self.read(device, queue, &[(&self.args, self.args.size()), (&self.visible, VIEWS as u64 * self.visible_per_view() as u64 * 4), (&self.instances, self.slots as u64 * INSTANCE_BYTES)]);
        let (args, visible, instances) = (&read[0], &read[1], &read[2]);
        let mut id_of = vec![u32::MAX; self.slots as usize];
        for &(id, slot) in self.ids.iter() {
            id_of[slot as usize] = id;
        }
        let views = std::array::from_fn(|v| {
            let (from, n) = (v * self.visible_per_view() as usize, args[v * 4 + 1] as usize);
            visible[from..from + n].iter().map(|&slot| id_of[slot as usize]).collect()
        });
        let words = (INSTANCE_BYTES / 4) as usize;
        let rows = self.ids.iter().map(|&(id, slot)| (id, std::array::from_fn(|r| std::array::from_fn(|c| f32::from_bits(instances[slot as usize * words + r * 4 + c]))))).collect();
        (views, rows)
    }

    /// Runs the passes and reads back each cull view's lifebars (tests):
    /// the entities' ids, in draw order.
    #[cfg(test)]
    pub fn read_bars(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> [Vec<u32>; VIEWS] {
        let read = self.read(device, queue, &[(&self.args, self.args.size()), (&self.visible, VIEWS as u64 * self.visible_per_view() as u64 * 4)]);
        let (args, visible) = (&read[0], &read[1]);
        let mut id_of = vec![u32::MAX; self.slots as usize];
        for &(id, slot) in self.ids.iter() {
            id_of[slot as usize] = id;
        }
        std::array::from_fn(|v| {
            let at = (VIEWS + v) * 4;
            let (from, n) = (v * self.visible_per_view() as usize + args[at + 3] as usize, args[at + 1] as usize);
            visible[from..from + n].iter().map(|&slot| id_of[slot as usize]).collect()
        })
    }

    /// Runs the passes and reads back the mesh lists (tests): per world
    /// view and list, what each bucket draws, in draw order within a
    /// bucket: (slot, asset), buckets by asset.
    #[cfg(test)]
    pub fn read_meshes(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Vec<[Vec<(u32, u32)>; MESH_LISTS]> {
        if self.meshes == 0 || self.world_views == 0 || self.binds.is_none() {
            return Vec::new();
        }
        let read = self.read(device, queue, &[(&self.mesh_args, self.mesh_args.size()), (&self.mesh_visible, self.mesh_visible.size())]);
        let (args, visible) = (&read[0], &read[1]);
        (0..self.world_views as usize)
            .map(|v| {
                std::array::from_fn(|l| {
                    let mut out = Vec::new();
                    for a in 0..self.asset_count as usize {
                        let at = ((v * MESH_LISTS + l) * self.asset_count as usize + a) * 5;
                        let (n, first) = (args[at + 1] as usize, args[at + 4] as usize);
                        out.extend((first..first + n).map(|i| (visible[i * 2], visible[i * 2 + 1])));
                    }
                    out
                })
            })
            .collect()
    }

    /// Runs `cs_mesh_args` alone over tables and counts the test gives
    /// (`meshes`: the frame's `meshes`: entries, words, world views,
    /// assets), and reads back the indirect arguments: per view's list and
    /// asset, five words.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn run_mesh_args(&self, device: &wgpu::Device, queue: &wgpu::Queue, meshes: [u32; 4], families: &[FamilyRow], ticks: &[[u32; 4]], assets: &[AssetRow], bits: &[u32], counts: &[u32]) -> Vec<u32> {
        use wgpu::util::DeviceExt;
        let frame = FrameUniform { meshes, tables: [families.len() as u32, 0, 0, 0], ..Zeroable::zeroed() };
        queue.write_buffer(&self.frame, 0, bytemuck::bytes_of(&frame));
        let init = |label: &str, bytes: &[u8]| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: bytes, usage: wgpu::BufferUsages::STORAGE });
        let blank = |label: &str, bytes: u64| storage(device, label, bytes, wgpu::BufferUsages::empty());
        let args_bytes = u64::from(meshes[2]) * MESH_LISTS as u64 * u64::from(meshes[3]) * ARGS_BYTES;
        let (rows, order, instances) = (blank("test: rows", 80), blank("test: order", 4), blank("test: instances", INSTANCE_BYTES));
        let (families, ticks, assets) = (init("test: families", bytemuck::cast_slice(families)), init("test: ticks", bytemuck::cast_slice(ticks)), init("test: assets", bytemuck::cast_slice(assets)));
        let (bits, counts) = (init("test: bits", bytemuck::cast_slice(bits)), init("test: counts", bytemuck::cast_slice(counts)));
        let (visible, args) = (blank("test: visible", u64::from(meshes[2]) * MESH_LISTS as u64 * u64::from(meshes[0]) * 8), blank("test: args", args_bytes));
        let group = |layout: &wgpu::BindGroupLayout, buffers: &[&wgpu::Buffer]| {
            let entries: Vec<wgpu::BindGroupEntry> = buffers.iter().enumerate().map(|(i, b)| wgpu::BindGroupEntry { binding: i as u32, resource: b.as_entire_binding() }).collect();
            device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("test: mesh args"), layout, entries: &entries })
        };
        let shared = group(&self.shared_layout, &[&self.frame, &self.views]);
        let table = group(&self.mesh_table_layout, &[&rows, &order, &families, &ticks, &assets, &instances]);
        let out = group(&self.mesh_out_layout, &[&bits, &counts, &visible, &args]);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("test: mesh args") });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("test: mesh args"), timestamp_writes: None });
            pass.set_bind_group(0, &shared, &[]);
            pass.set_bind_group(1, &table, &[]);
            pass.set_bind_group(2, &out, &[]);
            pass.set_pipeline(&self.mesh_pipelines[4]);
            pass.dispatch_workgroups(meshes[3].div_ceil(64), 1, 1);
        }
        let read = device.create_buffer(&wgpu::BufferDescriptor { label: Some("test: mesh args readback"), size: args_bytes, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        encoder.copy_buffer_to_buffer(&args, 0, &read, 0, args_bytes);
        queue.submit([encoder.finish()]);
        read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
        bytemuck::pod_collect_to_vec(&read.slice(..).get_mapped_range())
    }

    /// Runs the passes and reads back each slot's instance (its bits and
    /// the rest as floats) and the bone palette (tests).
    #[cfg(test)]
    pub fn read_bones(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> (Vec<Instance>, Vec<[[f32; 4]; 3]>) {
        let read = self.read(device, queue, &[(&self.instances, self.slots as u64 * INSTANCE_BYTES), (&self.palette, self.bones * BONE_BYTES)]);
        (bytemuck::pod_collect_to_vec(&read[0]), bytemuck::pod_collect_to_vec(&read[1]))
    }
}
