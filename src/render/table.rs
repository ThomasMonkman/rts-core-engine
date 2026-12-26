//! The per-tick entity table: every entity of a snapshot as one 80-byte
//! [`Row`] in a GPU storage buffer, at a slot it keeps for its life, with
//! the per-tick lists the frame's compute passes read
//! (`frame_compute.rs`). Everything the frame draws from entities on the GPU
//! starts here: the strategic icons, the minimap, the meshes and their
//! shadows, the bones.
//!
//! **Once per tick, off every frame's path.** A snapshot is handed to a
//! [`TickJob`] on the render pool. It gives new entities slots, packs each
//! entity into a row, compares it with the CPU mirror, uploads the rows
//! that changed and the per-tick lists, and builds the CPU cell grid picks
//! and the mesh draw lists use. The scene *commits* the tick when the job is
//! done (`Scene::commit_ticks`): until then frames keep drawing the pair
//! before.
//!
//! **Three buffers in a ring.** Frames draw the pair (T-1, T) while the job
//! for T+1 writes, so T+1 goes into the buffer that held T-2 (`seq % 3`).
//! Previous values are never stored in a row: they are the same slot of the
//! previous tick's buffer. The delta rule is one number per slot in the
//! mirror, the job that last changed the row: writing job `S` into a buffer
//! last written by job `B`, every row changed after `B` goes up
//! ([`DeltaRing`]). A row that moved once is so written three jobs running,
//! a row that never moves is never written again, and a tick skipped (a
//! burst: the newest pending snapshot wins) costs nothing extra.
//!
//! **Props** are rows like any other, written when they change
//! (`Snapshot::props`, `prop_changes`): a map's thousands of trees and
//! rocks cost a tick nothing.
//!
//! **Pose ops** (`Snapshot::poses`) go up as [`OpRecord`]s, each holding
//! last tick's value beside this tick's, in a second delta ring: each posed
//! entity owns a block of it (a header, then its records), so one entity
//! gaining an op moves nobody else's, an idle turret uploads nothing and a
//! spinning radar 32 bytes a tick. The header names the entity's place
//! among its family's posed entities: its run of the frame's bone palette.
//!
//! **The mesh order**: slots sorted by mesh family, then entity id (a
//! family's props after its entities), uploaded whole. Each family is one
//! run, which is what lets the frame's passes compact meshes per asset in
//! entity order (`mesh_compute.wesl`).
//!
//! **What the job may write.** Only the ring's buffers at its own index (no
//! frame reads them before the commit). Anything a frame in flight reads
//! (uniforms, the tables beside this one) is written by the render thread
//! at the commit.
//!
//! Presentation only: nothing here is read by the sim.

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};

use crate::engine::snapshot::{EntityView, PoseOp, Props, Sighting, Snapshot, ViewKind, VisionSource};
use rts_core_engine::render_pose::OpRecord;

/// One entity on the GPU (`table.wesl` `Row`): five `vec4`s.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct Row {
    /// This tick's position; last tick's is the previous buffer's.
    pub position: [f32; 3],
    /// [`flags`] bits.
    pub flags: u32,
    /// Quaternion `[x, y, z, w]`, at full precision (blended transforms then
    /// match the CPU's).
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    /// The mesh family: its mesh blueprint (`EntityView::mesh`, all its
    /// levels of detail); `u32::MAX`: none.
    pub mesh: u32,
    /// Blueprint index (`EntityView::blueprint`).
    pub blueprint: u32,
    /// Health (low 16 bits) and build fraction (high), unorm16.
    pub health_build: u32,
    /// Work progress (low) and shield strength (high), unorm16; a shield of
    /// `0xffff`: none.
    pub work_shield: u32,
    /// The sim tick the entity took this mesh (timed effect techniques),
    /// under the [`badges`] bits.
    pub mesh_tick: u32,
    /// `[0..2]`: this tick's tread scroll (two `f32`s as bits). `[2]`: the
    /// entity's block of the pose ops ([`NO_BLOCK`]: it has none): its
    /// header, then its records. `[3]`: the collision box's half width (low
    /// 16 bits) and half depth (high), as `f16`s: how far the mesh cull
    /// lets it reach (`mesh_compute.wesl`). A projectile launched this tick ([`flags::LAUNCHED`]) holds
    /// its launch point in `[0..3]` instead (a projectile doesn't scroll;
    /// one with pose ops keeps them and starts where it is).
    pub extra: [u32; 4],
}

pub const ROW_BYTES: u64 = std::mem::size_of::<Row>() as u64;
const _: () = assert!(ROW_BYTES == 80);

/// [`Row::extra`]`[2]` of an entity without pose ops (`table.wesl` `NONE`).
pub const NO_BLOCK: u32 = u32::MAX;

/// [`Row::flags`] (`table.wesl` keeps the same constants).
pub mod flags {
    pub const ALIVE: u32 = 1;
    /// Not in the tick before: nothing to blend from (its previous row is
    /// another entity's or dead).
    pub const NEW: u32 = 1 << 1;
    /// `ViewKind` (3 bits) and `Sighting` (2 bits).
    pub const KIND_SHIFT: u32 = 2;
    pub const SIGHTING_SHIFT: u32 = 5;
    /// A unit or structure of an army, with a collision box, whose
    /// blueprint names a strategic icon: a world view shows the icon when
    /// zoomed out.
    pub const ICONIC: u32 = 1 << 7;
    /// Can carry a lifebar (`scene::shows_bar`).
    pub const BAR: u32 = 1 << 8;
    pub const ATTACHED: u32 = 1 << 9;
    pub const IN_BUILDER: u32 = 1 << 10;
    /// A unit or structure short of finished.
    pub const BUILDING: u32 = 1 << 11;
    /// Army (1-based, 0: none), 8 bits.
    pub const ARMY_SHIFT: u32 = 12;
    /// Its blueprint names a strategic icon (contacts and the minimap show
    /// it whatever its box); a projectile: it has an icon.
    pub const NAMED: u32 = 1 << 20;
    /// A jammer's fake radar contact (no entity: a slot of its own).
    pub const FAKE: u32 = 1 << 21;
    /// `Row::extra[0..3]` is where it was launched from this tick.
    pub const LAUNCHED: u32 = 1 << 22;
    /// Its fuel ratio (the lifebars' second bar), 9 bits: 0..=[`FUEL_FULL`]
    /// in [`FUEL_FULL`]ths, [`FUEL_NONE`]: it uses no fuel.
    pub const FUEL_SHIFT: u32 = 23;
    pub const FUEL_FULL: u32 = 510;
    pub const FUEL_NONE: u32 = 511;
}

/// The top bits of [`Row::mesh_tick`]: the badges moho draws on a unit
/// (`table.wesl` `badges_shown`).
pub mod badges {
    /// Paused or switched off, and stunned (`snapshot::order_flags`).
    pub const PAUSED: u32 = 1 << 30;
    pub const STUNNED: u32 = 1 << 31;
    /// The mesh's tick under them (over three years of game).
    pub const TICK: u32 = PAUSED - 1;
}

/// The badges of `e`: a finished unit's, not one's inside its builder.
fn badge_bits(e: &EntityView) -> u32 {
    use crate::engine::snapshot::order_flags as of;
    if !matches!(e.kind, ViewKind::Unit | ViewKind::Structure) || e.build < 1.0 || e.in_builder {
        return 0;
    }
    (if e.order_flags & of::PAUSED != 0 { badges::PAUSED } else { 0 }) | if e.order_flags & of::STUNNED != 0 { badges::STUNNED } else { 0 }
}

/// `fuel` ([`EntityView::fuel`]) as [`flags::FUEL_SHIFT`]'s 9 bits: a
/// ratio above 0 stays above 0 (moho draws the bar for any fuel left).
fn fuel_bits(fuel: f32) -> u32 {
    if fuel < 0.0 {
        return flags::FUEL_NONE;
    }
    let n = (fuel.min(1.0) * flags::FUEL_FULL as f32).round() as u32;
    if n == 0 && fuel > 0.0 { 1 } else { n }
}

fn kind_bits(k: ViewKind) -> u32 {
    match k {
        ViewKind::Unit => 0,
        ViewKind::Structure => 1,
        ViewKind::Prop => 2,
        ViewKind::Projectile => 3,
        ViewKind::Dying => 4,
        ViewKind::Other => 5,
    }
}

fn sighting_bits(s: Sighting) -> u32 {
    match s {
        Sighting::Seen => 0,
        Sighting::Blip => 1,
        Sighting::Remembered => 2,
        Sighting::Identified => 3,
    }
}

/// `v` as an IEEE half float's bits (round to nearest; the collision
/// box's half sizes are small positive numbers).
fn f16_bits(v: f32) -> u32 {
    let b = v.to_bits();
    let (sign, exp, man) = ((b >> 16) & 0x8000, ((b >> 23) & 0xff) as i32 - 127, b & 0x7f_ffff);
    if exp > 15 {
        return sign | 0x7c00;
    }
    if exp >= -14 {
        let half = (((exp + 15) as u32) << 10) | (man >> 13);
        // Round to nearest, ties to even (a carry rolls into the exponent).
        let rest = man & 0x1fff;
        return sign | (half + (rest > 0x1000 || (rest == 0x1000 && half & 1 == 1)) as u32);
    }
    if exp >= -24 {
        let m = (man | 0x80_0000) >> (-exp - 14 + 13);
        return sign | m;
    }
    sign
}

fn unorm16(v: f32) -> u32 {
    (v.clamp(0.0, 1.0) * 65535.0).round() as u32
}

/// Can `e` show a strategic icon somewhere (a world view or the minimap)?
/// What puts it in the icon order. `named`: its blueprint names an icon (a
/// projectile: it has one).
pub fn in_icon_order(e: &EntityView, named: bool) -> bool {
    named && (e.kind == ViewKind::Projectile || e.sighting == Sighting::Blip || (e.sighting == Sighting::Identified && e.kind != ViewKind::Structure) || (matches!(e.kind, ViewKind::Unit | ViewKind::Structure) && e.army != 0))
}

/// `e`'s row, but for what depends on the tick before ([`flags::NEW`], the
/// launch point, `mesh_tick`: [`Table::run`] adds those).
fn pack(e: &EntityView, named: bool) -> Row {
    let unit = matches!(e.kind, ViewKind::Unit | ViewKind::Structure);
    let mut f = flags::ALIVE | kind_bits(e.kind) << flags::KIND_SHIFT | sighting_bits(e.sighting) << flags::SIGHTING_SHIFT | (e.army & 0xff) << flags::ARMY_SHIFT;
    let set = |f: &mut u32, on: bool, bit: u32| {
        if on {
            *f |= bit;
        }
    };
    set(&mut f, named, flags::NAMED);
    set(&mut f, named && unit && e.army != 0 && e.half != [0.0; 3], flags::ICONIC);
    set(&mut f, super::scene::shows_bar(e), flags::BAR);
    set(&mut f, e.attached, flags::ATTACHED);
    set(&mut f, e.in_builder, flags::IN_BUILDER);
    set(&mut f, unit && e.build < 1.0, flags::BUILDING);
    f |= fuel_bits(e.fuel) << flags::FUEL_SHIFT;
    Row {
        position: e.position,
        flags: f,
        rotation: e.rotation,
        scale: e.scale,
        mesh: e.mesh,
        blueprint: e.blueprint,
        health_build: unorm16(e.health) | unorm16(e.build) << 16,
        work_shield: unorm16(e.work) | if e.shield < 0.0 { 0xffff } else { unorm16(e.shield).min(0xfffe) } << 16,
        mesh_tick: badge_bits(e),
        extra: [e.scroll[2].to_bits(), e.scroll[3].to_bits(), NO_BLOCK, f16_bits(e.half[0]) | f16_bits(e.half[2]) << 16],
    }
}

/// Cells along each side of the [`CellGrid`].
pub const GRID_CELLS: usize = 32;

/// What stands in a cell of the [`CellGrid`] with a mesh: the lowest and
/// highest (at either tick), the largest scale and the longest collision
/// half extent. `y[0] > y[1]`: nothing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellBounds {
    pub y: [f32; 2],
    pub scale: f32,
    pub half: f32,
}

impl CellBounds {
    const EMPTY: Self = Self { y: [f32::MAX, f32::MIN], scale: 0.0, half: 0.0 };

    fn add(&mut self, y: f32, scale: [f32; 3], half: [f32; 3]) {
        self.y = [self.y[0].min(y), self.y[1].max(y)];
        self.scale = self.scale.max(scale[0].abs()).max(scale[1].abs()).max(scale[2].abs());
        self.half = self.half.max((half[0] * half[0] + half[1] * half[1] + half[2] * half[2]).sqrt());
    }

    fn merge(&mut self, o: &Self) {
        self.y = [self.y[0].min(o.y[0]), self.y[1].max(o.y[1])];
        self.scale = self.scale.max(o.scale);
        self.half = self.half.max(o.half);
    }
}

/// The map in [`GRID_CELLS`] x [`GRID_CELLS`] cells. CPU only: it answers
/// "what is near here" without a walk over every entity.
/// - For picks: each cell lists the units, structures and posed props
///   (indices into its snapshot's `entities`) that stood in it at the tick
///   or the tick before, so a blended position lies in a listed cell or
///   between two.
/// - For the mesh draw lists (`Scene::mesh_draws`): each cell's set of mesh
///   families (every entity with a mesh, and the props), and their bounds.
///   An entity that changed cell is in every cell of the rectangle between
///   the two, so wherever the frame blends it, its family is in the cell.
#[derive(Debug, Default)]
pub struct CellGrid {
    /// A cell's size in world units (x, z).
    pub cell: [f32; 2],
    /// The lowest and highest its listed entities stand (at either tick).
    pub heights: [f32; 2],
    /// `starts[c]..starts[c + 1]` of `items` is cell `c`'s (row-major).
    starts: Vec<u32>,
    items: Vec<u32>,
    /// Per cell, `words` words: a bit per mesh family in it.
    words: usize,
    families: Vec<u64>,
    bounds: Vec<CellBounds>,
}

impl CellGrid {
    fn cell_of(&self, x: f32, z: f32) -> usize {
        cell_of(self.cell, x, z)
    }

    /// Calls `visit` with the entity indices of every cell touching the
    /// world rectangle (`lo`, `hi`: x, z); an entity that changed cell
    /// this tick may come twice.
    pub fn visit(&self, lo: [f32; 2], hi: [f32; 2], mut visit: impl FnMut(u32)) {
        if self.starts.is_empty() {
            return;
        }
        let (a, b) = (self.cell_of(lo[0], lo[1]), self.cell_of(hi[0], hi[1]));
        let (x0, z0, x1, z1) = (a % GRID_CELLS, a / GRID_CELLS, b % GRID_CELLS, b / GRID_CELLS);
        for z in z0.min(z1)..=z0.max(z1) {
            for x in x0.min(x1)..=x0.max(x1) {
                let c = z * GRID_CELLS + x;
                for &i in &self.items[self.starts[c] as usize..self.starts[c + 1] as usize] {
                    visit(i);
                }
            }
        }
    }


    /// The cells with a mesh in them: (the cell's corner (x, z), its
    /// bounds, its index).
    pub fn mesh_cells(&self) -> impl Iterator<Item = ([f32; 2], CellBounds, usize)> + '_ {
        self.bounds.iter().enumerate().filter(|(_, b)| b.y[0] <= b.y[1]).map(|(c, b)| ([(c % GRID_CELLS) as f32 * self.cell[0], (c / GRID_CELLS) as f32 * self.cell[1]], *b, c))
    }

    /// The mesh families in cell `c`, ascending.
    pub fn families(&self, c: usize) -> impl Iterator<Item = u32> + '_ {
        self.families[c * self.words..(c + 1) * self.words].iter().enumerate().flat_map(|(w, &bits)| {
            let mut bits = bits;
            std::iter::from_fn(move || {
                (bits != 0).then(|| {
                    let b = bits.trailing_zeros();
                    bits &= bits - 1;
                    w as u32 * 64 + b
                })
            })
        })
    }
}

fn cell_of(cell: [f32; 2], x: f32, z: f32) -> usize {
    let at = |v: f32, size: f32| ((v / size.max(1e-3)) as isize).clamp(0, GRID_CELLS as isize - 1) as usize;
    at(z, cell[1]) * GRID_CELLS + at(x, cell[0])
}

/// The props' part of the [`CellGrid`]'s mesh families and bounds, made
/// again only when a prop changes.
#[derive(Default)]
struct PropCells {
    cell: [f32; 2],
    words: usize,
    families: Vec<u64>,
    bounds: Vec<CellBounds>,
}

/// A tick's vision circles for the binning pass (`vision.rs`): how many,
/// and the grid over them.
#[derive(Clone, Copy, Debug)]
pub struct VisionTick {
    pub count: u32,
    pub(super) grid: super::ranges::Grid,
    /// Cells of the grid, and the most list entries its circles can need.
    pub cells: u32,
    pub bound: u32,
}

impl Default for VisionTick {
    fn default() -> Self {
        Self { count: 0, grid: super::ranges::Grid { origin_cell: [0.0; 4], dims: [0; 4], rings: [0; 4] }, cells: 0, bound: 0 }
    }
}

/// A vision source's circle last tick and this (`vision_blend.wesl`
/// `Pair`): `[x, z, radius, 0]` twice.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct VisionPair {
    pub from: [f32; 4],
    pub to: [f32; 4],
}

/// `latest`'s sources paired with their circle in `previous` (the same id;
/// a new source starts where it is), as moho lerps its circles' position
/// and radius by the frame's interpolant (MohoEngine.dll 0x103e4350). Both
/// lists are in id order: one walk.
pub fn pair_vision(latest: &[VisionSource], previous: &[VisionSource], out: &mut Vec<VisionPair>) {
    out.clear();
    out.reserve(latest.len());
    let mut before = previous.iter().peekable();
    for s in latest {
        while before.next_if(|p| p.id < s.id).is_some() {}
        let to = [s.position[0], s.position[1], s.radius, 0.0];
        let from = match before.peek() {
            Some(p) if p.id == s.id => [p.position[0], p.position[1], p.radius, 0.0],
            _ => to,
        };
        out.push(VisionPair { from, to });
    }
}

/// A mesh family in a tick's mesh order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FamilyTick {
    /// The family: its mesh blueprint's index (`EntityView::mesh`).
    pub family: u32,
    /// Its run of the mesh order.
    pub start: u32,
    pub count: u32,
    /// Places its posed entities have had at most (each a run of the bone
    /// palette as long as the family's skeleton).
    pub posed: u32,
    /// Some entity of it is not a prop (its model loads ahead of props').
    pub units: bool,
}

/// What a finished job hands the commit (`Scene::commit_ticks`).
pub struct Tick {
    pub snapshot: Arc<Snapshot>,
    /// The job's number: its buffers are the ring's at `seq % 3`.
    pub seq: u64,
    /// Slots in use (rows `0..slots` are meaningful).
    pub slots: u32,
    /// Entries of the icon order.
    pub icons: u32,
    pub vision: VisionTick,
    pub grid: Arc<CellGrid>,
    /// (id, slot) of its entities, in id order.
    pub ids: Vec<(u32, u32)>,
    /// Blueprints first seen on an entity that can show an icon.
    pub new_blueprints: Vec<u32>,
    /// The ring, with the first tick and whenever its buffers were remade
    /// larger (consumers bind them again).
    pub ring: Option<Ring>,
    /// The families in the mesh order, ascending, and per entry of the
    /// order its entity (an index into the snapshot's `entities`;
    /// `u32::MAX`: a prop).
    pub families: Vec<FamilyTick>,
    pub order_entities: Vec<u32>,
    /// (Family, clip) pairs a pose op named for the first time: the
    /// renderer loads the clip and binds it to the family's skeleton.
    pub new_clips: Vec<(u32, u32)>,
    /// Units, structures, projectiles and props in it (the status bar's).
    pub counts: [usize; 4],
    /// Some unit has a badge ([`badges`]).
    pub badged: bool,
}

/// The props changed since the last job (`snapshot::apply_props` on the
/// scene's copy): every one (a session's first snapshot), or these ids.
#[derive(Default)]
pub struct PropChanges {
    pub all: bool,
    pub ids: Vec<u32>,
}

impl PropChanges {
    /// What `snap` changes, added.
    pub fn add(&mut self, snap: &Snapshot) {
        self.all |= snap.props.is_some();
        self.ids.extend(snap.prop_changes.iter().map(|c| c.0));
    }
}

/// What a tick's job reads.
pub struct TickInput {
    pub snapshot: Arc<Snapshot>,
    /// The scene's props as of the snapshot (`snapshot::apply_props`), and
    /// which changed since the last job. Let go when the job returns, so
    /// the scene changes them in place.
    pub props: Arc<Props>,
    pub prop_changes: PropChanges,
    /// Each blueprint's strategic icon name (empty: none), and each
    /// projectile icon index's icon.
    pub icon_names: Option<Arc<Vec<String>>>,
    pub projectile_icons: Arc<Vec<Option<crate::engine::sim::projectile::ProjectileIcon>>>,
    pub map: Option<(f32, f32)>,
    /// Fog of war is on (the vision circles are drawn).
    pub fog: bool,
}

/// A tick's job: the table goes with it to the pool and comes back.
pub struct TickJob {
    pub table: Box<Table>,
    pub input: TickInput,
}

impl TickJob {
    pub fn run(mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> (Box<Table>, Tick) {
        let _s = rts_core_engine::prof_span!("tick job");
        let tick = self.table.run(device, queue, &self.input);
        (self.table, tick)
    }
}

/// Entities from which packing rows splits across the pool's threads
/// (rayon's wake-up is ~100 us).
const PARALLEL_MIN: usize = 4096;
/// Changed rows closer than this are written as one run; past
/// [`MAX_RUNS`] runs (or half the table) the whole buffer is.
const RUN_GAP: usize = 64;
const MAX_RUNS: usize = 64;
/// Entities whose pose ops one task pairs with last tick's.
const PAIR_CHUNK: usize = 1024;
/// An entity's record count's flag: its block already holds these records.
const SAME: u32 = 1 << 31;

fn storage(device: &wgpu::Device, label: &str, bytes: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: bytes.max(ROW_BYTES), usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false })
}

fn ring(device: &wgpu::Device, label: &str, bytes: u64) -> [wgpu::Buffer; 3] {
    std::array::from_fn(|i| storage(device, &format!("{label} (ring {i})"), bytes))
}

/// Records in three buffers used in turn (job `seq` writes `seq % 3`), with
/// their CPU mirror and, per record, the job that last changed it: a
/// buffer is brought up to date with what changed since it was last
/// written.
struct DeltaRing<T: Pod> {
    buffers: [wgpu::Buffer; 3],
    label: &'static str,
    capacity: usize,
    /// The job that last wrote each buffer (0: never).
    written: [u64; 3],
    mirror: Vec<T>,
    changed: Vec<u64>,
    /// A scattered upload's records ([`Scatter`]), and how many uploads
    /// went that way.
    patch: Option<wgpu::Buffer>,
    scattered: u64,
}

/// Changed records written where they are by a compute pass
/// (`scatter.wesl`): for changes spread thinly over a large buffer, where a
/// write per run is thousands of staging buffers and the whole buffer is
/// megabytes (the pose ops of 50k units: 13 MB, 6% of it changing a tick,
/// a record or two in every entity's block).
struct Scatter {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
}

impl Scatter {
    fn new(device: &wgpu::Device) -> Self {
        let entry = |binding, read_only| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only }, has_dynamic_offset: false, min_binding_size: None }, count: None };
        let layout = crate::render::bind_group_layout(device, &wgpu::BindGroupLayoutDescriptor { label: Some("entity table: scatter"), entries: &[entry(0, true), entry(1, false)] });
        let shader = crate::render::shader_module(device, "entity table: scatter", include_str!(concat!(env!("OUT_DIR"), "/scatter.wgsl")));
        let pipeline_layout = crate::render::pipeline_layout(device, &wgpu::PipelineLayoutDescriptor { label: Some("entity table: scatter"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
        let pipeline = crate::render::compute_pipeline(device, &wgpu::ComputePipelineDescriptor { label: Some("cs_scatter"), layout: Some(&pipeline_layout), module: &shader, entry_point: Some("cs_scatter"), compilation_options: Default::default(), cache: None });
        Self { pipeline, layout }
    }
}

impl<T: Pod> DeltaRing<T> {
    fn new(device: &wgpu::Device, label: &'static str, capacity: usize) -> Self {
        Self { buffers: ring(device, label, (capacity * std::mem::size_of::<T>()) as u64), label, capacity, written: [0; 3], mirror: Vec::new(), changed: Vec::new(), patch: None, scattered: 0 }
    }

    /// `n` more records (zeroed): the first's index.
    fn extend(&mut self, n: usize) -> usize {
        let at = self.mirror.len();
        self.mirror.resize(at + n, T::zeroed());
        self.changed.resize(at + n, 0);
        at
    }

    fn store(&mut self, i: usize, v: T, seq: u64) {
        let at = &mut self.mirror[i];
        if bytemuck::bytes_of(at) != bytemuck::bytes_of(&v) {
            *at = v;
            self.changed[i] = seq;
        }
    }

    /// `v` stored from record `at` on.
    fn store_run(&mut self, at: usize, v: &[T], seq: u64) {
        let mirror = &mut self.mirror[at..at + v.len()];
        for (k, (m, v)) in mirror.iter_mut().zip(v).enumerate() {
            if bytemuck::bytes_of(m) != bytemuck::bytes_of(v) {
                *m = *v;
                self.changed[at + k] = seq;
            }
        }
    }

    /// Three larger buffers when the mirror outgrew them (true: consumers
    /// bind them again). `keep_before`: the mirror as it is goes whole into
    /// the buffer of the job before `seq` (frames blend from it).
    fn grow(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, seq: u64, keep_before: bool) -> bool {
        if self.mirror.len() <= self.capacity {
            return false;
        }
        self.capacity = self.mirror.len().next_power_of_two();
        self.buffers = ring(device, self.label, (self.capacity * std::mem::size_of::<T>()) as u64);
        self.written = [0; 3];
        if keep_before {
            let before = ((seq + 2) % 3) as usize;
            queue.write_buffer(&self.buffers[before], 0, bytemuck::cast_slice(&self.mirror));
            self.written[before] = seq - 1;
        }
        tracing::debug!(records = self.capacity, "{} grown", self.label);
        true
    }

    /// Writes into job `seq`'s buffer every record changed since it was
    /// last written, whichever way is the fewest bytes: as a few runs;
    /// packed together, each after its index, and put in place by a compute
    /// pass ([`Scatter`]: changes spread thinly); or the whole buffer.
    fn upload(&mut self, up: &mut Upload, seq: u64, scatter: &Scatter) {
        let b = (seq % 3) as usize;
        let since = std::mem::replace(&mut self.written[b], seq);
        let n = self.mirror.len();
        let size = std::mem::size_of::<T>();
        let buffer = &self.buffers[b];
        if n == 0 {
            return;
        }
        if since == 0 {
            up.write(buffer, 0, bytemuck::cast_slice(&self.mirror));
            return;
        }
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let (mut records, mut in_runs) = (0, 0);
        for (i, &c) in self.changed.iter().enumerate() {
            if c <= since {
                continue;
            }
            records += 1;
            match runs.last_mut() {
                Some(r) if i - r.1 < RUN_GAP => {
                    in_runs += i + 1 - r.1;
                    r.1 = i + 1;
                }
                _ => {
                    in_runs += 1;
                    runs.push((i, i + 1));
                }
            }
        }
        // (Bytes each way.)
        let (by_runs, scattered, whole) = (in_runs * size, 4 + records * (size + 4), n * size);
        if runs.len() <= MAX_RUNS && by_runs <= scattered {
            for (from, to) in runs {
                up.write(buffer, (from * size) as u64, bytemuck::cast_slice(&self.mirror[from..to]));
            }
            return;
        }
        if scattered >= whole {
            up.write(buffer, 0, bytemuck::cast_slice(&self.mirror));
            return;
        }
        if self.patch.as_ref().is_none_or(|p| p.size() < scattered as u64) {
            self.patch = Some(up.device.create_buffer(&wgpu::BufferDescriptor { label: Some("entity table: scattered records"), size: (scattered as u64).next_power_of_two(), usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false }));
        }
        let patch = self.patch.as_ref().expect("made above");
        self.scattered += 1;
        {
            let mut view = up.view(patch, scattered as u64);
            let words = (size / 4) as u32;
            view.slice(..4).copy_from_slice(&words.to_ne_bytes());
            let mut at = 4;
            for (i, &c) in self.changed.iter().enumerate() {
                if c > since {
                    view.slice(at..at + 4).copy_from_slice(&(i as u32).to_ne_bytes());
                    view.slice(at + 4..at + 4 + size).copy_from_slice(bytemuck::bytes_of(&self.mirror[i]));
                    at += 4 + size;
                }
            }
        }
        let bind = up.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("entity table: scatter"),
            layout: &scatter.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: patch, offset: 0, size: std::num::NonZeroU64::new(scattered as u64) }) },
                wgpu::BindGroupEntry { binding: 1, resource: buffer.as_entire_binding() },
            ],
        });
        let mut pass = up.encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some(self.label), timestamp_writes: None });
        pass.set_pipeline(&scatter.pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.dispatch_workgroups((records as u32).div_ceil(64), 1, 1);
    }
}

/// A job's uploads: written into staging buffers that stay mapped from job
/// to job (`wgpu::util::StagingBelt`; a fresh staging buffer per write, as
/// `Queue::write_buffer` makes, is new pages to fault in: megabytes a
/// tick), and copied into place by the job's own encoder, which it submits
/// (no frame reads the ring's buffers at its index before the commit).
struct Upload<'a> {
    device: &'a wgpu::Device,
    belt: &'a mut wgpu::util::StagingBelt,
    encoder: wgpu::CommandEncoder,
}

impl Upload<'_> {
    /// `bytes` staged for `target` from `offset`: the mapped bytes to fill.
    fn view(&mut self, target: &wgpu::Buffer, bytes: u64) -> wgpu::BufferViewMut {
        self.belt.write_buffer(&mut self.encoder, target, 0, std::num::NonZeroU64::new(bytes).expect("something to write"))
    }

    fn write(&mut self, target: &wgpu::Buffer, offset: u64, bytes: &[u8]) {
        if let Some(size) = std::num::NonZeroU64::new(bytes.len() as u64) {
            self.belt.write_buffer(&mut self.encoder, target, offset, size).copy_from_slice(bytes);
        }
    }
}

/// The staging buffers' unit ([`Upload`]): a larger write gets a buffer of
/// its own.
const UPLOAD_CHUNK: u64 = 4 << 20;

/// The table's GPU side as the frames read it: handles to the ring
/// (cheap clones; the job keeps writing its own index).
#[derive(Clone)]
pub struct Ring {
    pub rows: [wgpu::Buffer; 3],
    /// [`OpRecord`]s: each posed entity's block (`Row::extra[2]`).
    pub ops: [wgpu::Buffer; 3],
    /// Slots (`u32`) of the entities that can show an icon, in id order
    /// (the draw order within a layer), the jammers' fakes after them.
    pub icon_order: [wgpu::Buffer; 3],
    /// Slots (`u32`) of everything with a mesh, by (family, entity id), a
    /// family's props after its entities.
    pub mesh_order: [wgpu::Buffer; 3],
    /// [`VisionPair`]s.
    pub vision: [wgpu::Buffer; 3],
}

/// No family ([`Table::posed`]).
const NO_FAMILY: u32 = u32::MAX;

/// The entity table: the CPU mirror, the slots, the ring.
pub struct Table {
    rows: DeltaRing<Row>,
    ops: DeltaRing<OpRecord>,
    scatter: Scatter,
    belt: wgpu::util::StagingBelt,
    icon_order: [wgpu::Buffer; 3],
    mesh_order: [wgpu::Buffer; 3],
    vision: [wgpu::Buffer; 3],
    /// Entries the list buffers hold: icon order, mesh order, vision pairs.
    capacity: [usize; 3],
    seq: u64,
    /// Free slots; those freed by a job join after it (a slot is reused
    /// from the tick after the death at the earliest).
    free: Vec<u32>,
    freed: Vec<u32>,
    /// (id, slot) of the last tick's entities, in id order, and its
    /// snapshot (its pose ops pair with the next tick's).
    ids: Vec<(u32, u32)>,
    last: Option<Arc<Snapshot>>,
    /// The jammers' fakes' slots.
    fakes: Vec<u32>,
    /// Blueprints seen on an icon-order entity.
    seen: Vec<bool>,
    last_vision: Vec<VisionSource>,
    /// Per slot: its block of the ops (first record, records it holds; 0:
    /// none), and its place among its family's posed entities (family,
    /// place; [`NO_FAMILY`]: none).
    blocks: Vec<[u32; 2]>,
    posed: Vec<[u32; 2]>,
    /// Free op blocks by size (a power of two: by its log2).
    free_blocks: Vec<Vec<u32>>,
    /// Per family: places given so far, and those free again.
    places: std::collections::BTreeMap<u32, (u32, Vec<u32>)>,
    /// Per family: the clips its entities' ops have named.
    clips_seen: Vec<Vec<u32>>,
    /// The props' slots: id -> (slot, family), and (family, id) -> slot
    /// (their part of the mesh order).
    prop_slots: std::collections::BTreeMap<u32, (u32, u32)>,
    prop_order: std::collections::BTreeMap<(u32, u32), u32>,
    /// `prop_order` as a list (family, slot), and the props' cells: both
    /// made again when a prop changed (`props_dirty`).
    prop_run: Vec<(u32, u32)>,
    prop_cells: PropCells,
    props_dirty: bool,
    /// Props drawn as entities this tick (posed: the snapshot carries
    /// them), whose own rows are blank meanwhile. Ids, ascending.
    hidden_props: Vec<u32>,
    // Reused per tick.
    packed: Vec<Row>,
    next_ids: Vec<(u32, u32)>,
    fresh: Vec<bool>,
    before: Vec<u32>,
    order: Vec<u32>,
    mesh: Vec<u32>,
    family_counts: Vec<u32>,
    pairs: Vec<VisionPair>,
    cells: Vec<(u16, u32)>,
    spare_ids: Vec<(u32, u32)>,
    group: super::ranges::Group,
    /// The ring has gone out with a tick (the first carries it).
    announced: bool,
}

impl Table {
    pub fn new(device: &wgpu::Device) -> Self {
        let capacity = [1024, 1024, 64];
        Self {
            rows: DeltaRing::new(device, "entity table: rows", 1024),
            ops: DeltaRing::new(device, "entity table: pose ops", 1024),
            scatter: Scatter::new(device),
            belt: wgpu::util::StagingBelt::new(device.clone(), UPLOAD_CHUNK),
            icon_order: Self::list_ring(device, "entity table: icon order", capacity[0]),
            mesh_order: Self::list_ring(device, "entity table: mesh order", capacity[1]),
            vision: Self::vision_ring(device, capacity[2]),
            capacity,
            seq: 0,
            free: Vec::new(),
            freed: Vec::new(),
            ids: Vec::new(),
            last: None,
            fakes: Vec::new(),
            seen: Vec::new(),
            last_vision: Vec::new(),
            blocks: Vec::new(),
            posed: Vec::new(),
            free_blocks: Vec::new(),
            places: Default::default(),
            clips_seen: Vec::new(),
            prop_slots: Default::default(),
            prop_order: Default::default(),
            prop_run: Vec::new(),
            prop_cells: Default::default(),
            props_dirty: false,
            hidden_props: Vec::new(),
            packed: Vec::new(),
            next_ids: Vec::new(),
            fresh: Vec::new(),
            before: Vec::new(),
            order: Vec::new(),
            mesh: Vec::new(),
            family_counts: Vec::new(),
            pairs: Vec::new(),
            cells: Vec::new(),
            spare_ids: Vec::new(),
            group: Default::default(),
            announced: false,
        }
    }

    fn list_ring(device: &wgpu::Device, label: &str, entries: usize) -> [wgpu::Buffer; 3] {
        ring(device, label, entries as u64 * 4)
    }

    fn vision_ring(device: &wgpu::Device, pairs: usize) -> [wgpu::Buffer; 3] {
        ring(device, "entity table: vision circle pairs", (pairs * std::mem::size_of::<VisionPair>()) as u64)
    }

    /// Uploads of the pose ops that went through the scatter pass (tests).
    #[allow(dead_code)]
    pub fn scattered_uploads(&self) -> u64 {
        self.ops.scattered
    }

    /// A list for the next tick's ids, once the frames have let go of it
    /// ([`Tick::ids`] of the tick before the committed one).
    pub fn recycle(&mut self, ids: Vec<(u32, u32)>) {
        self.spare_ids = ids;
    }

    fn alloc(&mut self) -> u32 {
        self.free.pop().unwrap_or_else(|| {
            self.blocks.push([0; 2]);
            self.posed.push([NO_FAMILY, 0]);
            self.rows.extend(1) as u32
        })
    }

    fn release(&mut self, slot: u32) {
        self.rows.store(slot as usize, Row::zeroed(), self.seq);
        self.drop_block(slot);
        self.freed.push(slot);
    }

    /// `slot`'s block of the ops, for `records` records after its header,
    /// and its place among `family`'s posed entities: kept while they fit,
    /// so an entity's ops stay where they are. The block's first record.
    fn block_for(&mut self, slot: u32, family: u32, records: usize) -> usize {
        let need = records as u32 + 1;
        if self.blocks[slot as usize][1] < need {
            self.free_block(slot);
            let size = need.next_power_of_two().max(2);
            let class = size.trailing_zeros() as usize;
            if self.free_blocks.len() <= class {
                self.free_blocks.resize_with(class + 1, Vec::new);
            }
            let start = self.free_blocks[class].pop().unwrap_or_else(|| self.ops.extend(size as usize) as u32);
            self.blocks[slot as usize] = [start, size];
        }
        if self.posed[slot as usize][0] != family {
            self.free_place(slot);
            let (given, free) = self.places.entry(family).or_default();
            let place = free.pop().unwrap_or_else(|| {
                *given += 1;
                *given - 1
            });
            self.posed[slot as usize] = [family, place];
        }
        self.blocks[slot as usize][0] as usize
    }

    fn free_block(&mut self, slot: u32) {
        let [start, size] = std::mem::take(&mut self.blocks[slot as usize]);
        if size > 0 {
            self.free_blocks[size.trailing_zeros() as usize].push(start);
        }
    }

    fn free_place(&mut self, slot: u32) {
        let [family, place] = std::mem::replace(&mut self.posed[slot as usize], [NO_FAMILY, 0]);
        if let Some((_, free)) = self.places.get_mut(&family) {
            free.push(place);
        }
    }

    fn drop_block(&mut self, slot: u32) {
        self.free_block(slot);
        self.free_place(slot);
    }

    /// A prop new or changed: its row, at its own slot.
    fn set_prop(&mut self, v: &EntityView, sim_tick: u32) {
        let (slot, family) = match self.prop_slots.get(&v.id) {
            Some(&(slot, family)) => (slot, Some(family)),
            None => (self.alloc(), None),
        };
        if family != Some(v.mesh) {
            if let Some(f) = family {
                self.prop_order.remove(&(f, v.id));
            }
            if v.mesh != u32::MAX {
                self.prop_order.insert((v.mesh, v.id), slot);
            }
            self.prop_slots.insert(v.id, (slot, v.mesh));
        }
        let mut row = pack(v, false);
        let old = self.rows.mirror[slot as usize];
        row.mesh_tick = if old.flags != 0 && old.mesh == row.mesh { old.mesh_tick } else { sim_tick & badges::TICK };
        self.rows.store(slot as usize, row, self.seq);
        self.props_dirty = true;
    }

    fn remove_prop(&mut self, id: u32) {
        if let Some((slot, family)) = self.prop_slots.remove(&id) {
            self.prop_order.remove(&(family, id));
            self.release(slot);
            self.props_dirty = true;
        }
    }

    /// The props' rows brought up to date with what changed, and those the
    /// snapshot carries as entities this tick (posed; `prop_entities`: the
    /// snapshot's entities of the prop kind, ascending) blanked meanwhile.
    fn sync_props(&mut self, input: &TickInput, prop_entities: &[u32]) {
        let _s = rts_core_engine::prof_span!("tick job: props");
        let snap = &*input.snapshot;
        let tick = snap.sim_tick as u32;
        if input.prop_changes.all {
            for (_, (slot, _)) in std::mem::take(&mut self.prop_slots) {
                self.release(slot);
            }
            self.prop_order.clear();
            self.hidden_props.clear();
            self.props_dirty = true;
            for v in input.props.values() {
                self.set_prop(v, tick);
            }
        } else {
            for &id in &input.prop_changes.ids {
                match input.props.get(&id) {
                    Some(v) => self.set_prop(v, tick),
                    None => self.remove_prop(id),
                }
            }
        }
        let hidden: Vec<u32> = prop_entities.iter().copied().filter(|id| self.prop_slots.contains_key(id)).collect();
        for id in std::mem::take(&mut self.hidden_props) {
            if hidden.binary_search(&id).is_err()
                && let Some(v) = input.props.get(&id)
            {
                self.set_prop(v, tick);
            }
        }
        for id in &hidden {
            let slot = self.prop_slots[id].0;
            self.rows.store(slot as usize, Row::zeroed(), self.seq);
        }
        self.hidden_props = hidden;
    }

    /// One tick: slots, rows, pose ops, lists, uploads into the ring at
    /// `seq % 3`, the cell grid.
    fn run(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, input: &TickInput) -> Tick {
        self.seq += 1;
        let seq = self.seq;
        let snapshot = &input.snapshot;
        let snap = &**snapshot;
        let entities = &snap.entities;
        let names = input.icon_names.as_deref().map_or(&[][..], |n| n.as_slice());
        let projectile_icons = &*input.projectile_icons;
        let named = |e: &EntityView| match e.kind {
            ViewKind::Projectile => projectile_icons.get(e.blueprint as usize).is_some_and(|i| i.is_some()),
            _ => names.get(e.blueprint as usize).is_some_and(|n| !n.is_empty()),
        };
        // 1. Slots: a walk over last tick's ids and this tick's, both in id
        // order. Gone entities' rows die; new ones take a free slot.
        let last = std::mem::take(&mut self.ids);
        let mut next = std::mem::take(&mut self.next_ids);
        let mut fresh = std::mem::take(&mut self.fresh);
        let mut before = std::mem::take(&mut self.before);
        next.clear();
        fresh.clear();
        before.clear();
        let mut prop_entities = Vec::new();
        {
            let _s = rts_core_engine::prof_span!("tick job: slots");
            let mut j = 0;
            for e in entities {
                if e.kind == ViewKind::Prop {
                    prop_entities.push(e.id);
                }
                while j < last.len() && last[j].0 < e.id {
                    self.release(last[j].1);
                    j += 1;
                }
                if j < last.len() && last[j].0 == e.id {
                    next.push(last[j]);
                    fresh.push(false);
                    before.push(j as u32);
                    j += 1;
                } else {
                    let slot = self.alloc();
                    next.push((e.id, slot));
                    fresh.push(true);
                    before.push(u32::MAX);
                }
            }
            for &(_, slot) in &last[j..] {
                self.release(slot);
            }
            // The jammers' fakes: slots of their own.
            while self.fakes.len() < snap.fake_blips.len() {
                let slot = self.alloc();
                self.fakes.push(slot);
            }
            while self.fakes.len() > snap.fake_blips.len() {
                let slot = self.fakes.pop().expect("checked");
                self.release(slot);
            }
        }
        // A table that outgrew its buffers gets three larger ones, with the
        // tick before written whole into its place first (the mirror still
        // holds it: nothing of this tick's entities is stored yet but the
        // rows of those that just died, which a later job writes again).
        let mut grown = self.rows.grow(device, queue, seq, true);
        self.sync_props(input, &prop_entities);
        grown |= self.rows.grow(device, queue, seq, true);
        // 2. Rows: packed in parallel, then compared with the mirror and
        // stored in entity order (with what needs the row before: new,
        // launched, the mesh's tick; and its pose ops' block), listing the
        // icon order and the cells as it goes.
        let mut packed = std::mem::take(&mut self.packed);
        {
            let _s = rts_core_engine::prof_span!("tick job: pack rows");
            packed.clear();
            if entities.len() >= PARALLEL_MIN {
                use rayon::prelude::*;
                packed.par_extend(entities.par_iter().with_min_len(1024).map(|e| pack(e, named(e))));
            } else {
                packed.extend(entities.iter().map(|e| pack(e, named(e))));
            }
        }
        let cell = input.map.map_or([f32::MAX; 2], |(w, h)| [w / GRID_CELLS as f32, h / GRID_CELLS as f32]);
        // (The families' bits: a word past the largest family here.)
        let families = entities.iter().map(|e| e.mesh.wrapping_add(1)).max().unwrap_or(0).max(self.prop_order.keys().next_back().map_or(0, |k| k.0 + 1)) as usize;
        let words = families.div_ceil(64).max(1);
        let mut grid = CellGrid { cell, heights: [f32::MAX, f32::MIN], starts: Vec::new(), items: Vec::new(), words, families: vec![0; GRID_CELLS * GRID_CELLS * words], bounds: vec![CellBounds::EMPTY; GRID_CELLS * GRID_CELLS] };
        let mut order = std::mem::take(&mut self.order);
        let mut cells = std::mem::take(&mut self.cells);
        let mut new_blueprints = Vec::new();
        let mut new_clips = Vec::new();
        let mut counts = [0usize; 4];
        let mut badged = false;
        // Per family: its entries in the mesh order, and whether any is not
        // a prop.
        let mut family_counts = std::mem::take(&mut self.family_counts);
        family_counts.clear();
        family_counts.resize(families + 1, 0);
        let mut units = vec![false; families];
        let previous = self.last.take();
        // The pose ops' records, each beside last tick's: per chunk of
        // entities its records one after another, each entity's count (0:
        // not posed; with [`SAME`] when its block already holds exactly
        // them) and the (family, clip)s its ops name.
        let paired: Vec<(Vec<OpRecord>, Vec<u32>, Vec<(u32, u32)>)> = {
            let _s = rts_core_engine::prof_span!("tick job: pair ops");
            let before = &before;
            let previous = previous.as_deref();
            let (blocks, mirror, next) = (&self.blocks, &self.ops.mirror, &next);
            let pair = |(chunk, entities): (usize, &[EntityView])| {
                let (mut records, mut lens, mut clips) = (Vec::new(), Vec::with_capacity(entities.len()), Vec::new());
                for (j, e) in entities.iter().enumerate() {
                    let ops = snap.poses.get(e.pose_start as usize..(e.pose_start + e.pose_len) as usize).unwrap_or(&[]);
                    if e.mesh == u32::MAX || ops.is_empty() {
                        lens.push(0);
                        continue;
                    }
                    let was = previous.zip(previous.and_then(|p| p.entities.get(before[chunk * PAIR_CHUNK + j] as usize)));
                    let ops_before = was.and_then(|(p, b)| p.poses.get(b.pose_start as usize..(b.pose_start + b.pose_len) as usize)).unwrap_or(&[]);
                    let at = records.len();
                    rts_core_engine::render_pose::records(ops, ops_before, &mut records);
                    let n = records.len() - at;
                    let [start, size] = blocks[next[chunk * PAIR_CHUNK + j].1 as usize];
                    let same = size as usize > n && mirror[start as usize + 1..start as usize + 1 + n] == records[at..];
                    lens.push(n as u32 | if same { SAME } else { 0 });
                    for op in ops {
                        if let PoseOp::Clip { clip, .. } = op.op
                            && clips.last() != Some(&(e.mesh, clip))
                        {
                            clips.push((e.mesh, clip));
                        }
                    }
                }
                (records, lens, clips)
            };
            if entities.len() >= PARALLEL_MIN {
                use rayon::prelude::*;
                entities.par_chunks(PAIR_CHUNK).enumerate().map(pair).collect()
            } else {
                entities.chunks(PAIR_CHUNK).enumerate().map(pair).collect()
            }
        };
        {
            let _s = rts_core_engine::prof_span!("tick job: store rows");
            order.clear();
            cells.clear();
            for (_, _, clips) in &paired {
                for &(family, clip) in clips {
                    if self.clips_seen.len() <= family as usize {
                        self.clips_seen.resize_with(family as usize + 1, Vec::new);
                    }
                    if !self.clips_seen[family as usize].contains(&clip) {
                        self.clips_seen[family as usize].push(clip);
                        new_clips.push((family, clip));
                    }
                }
            }
            // (Where the entity's records start in its chunk's.)
            let mut at = 0;
            for (i, ((e, row), (&(_, slot), &is_new))) in entities.iter().zip(&mut packed).zip(next.iter().zip(&fresh)).enumerate() {
                let old = self.rows.mirror[slot as usize];
                // Its pose ops' records into its block.
                let (records, lens, _) = &paired[i / PAIR_CHUNK];
                if i % PAIR_CHUNK == 0 {
                    at = 0;
                }
                let (n, same) = ((lens[i % PAIR_CHUNK] & !SAME) as usize, lens[i % PAIR_CHUNK] & SAME != 0);
                if n > 0 {
                    let start = self.block_for(slot, e.mesh, n);
                    let header = OpRecord { a: [n as u32, self.posed[slot as usize][1], 0, 0], b: [0; 4] };
                    self.ops.store(start, header, seq);
                    if !same {
                        self.ops.store_run(start + 1, &records[at..at + n], seq);
                    }
                    at += n;
                    row.extra[2] = start as u32;
                } else {
                    self.drop_block(slot);
                }
                if is_new {
                    row.flags |= flags::NEW;
                    row.mesh_tick |= snap.sim_tick as u32 & badges::TICK;
                    if e.kind == ViewKind::Projectile
                        && row.extra[2] == NO_BLOCK
                        && let Ok(l) = snap.launches.binary_search_by_key(&e.id, |l| l.0) {
                        let from = snap.launches[l].1;
                        row.flags |= flags::LAUNCHED;
                        row.extra = [from[0].to_bits(), from[1].to_bits(), from[2].to_bits(), row.extra[3]];
                    }
                } else {
                    row.mesh_tick |= (if old.mesh == row.mesh { old.mesh_tick } else { snap.sim_tick as u32 }) & badges::TICK;
                }
                badged |= row.mesh_tick & !badges::TICK != 0;
                self.rows.store(slot as usize, *row, seq);
                match e.kind {
                    ViewKind::Unit => counts[0] += 1,
                    ViewKind::Structure => counts[1] += 1,
                    ViewKind::Projectile => counts[2] += 1,
                    ViewKind::Prop => counts[3] += 1,
                    ViewKind::Dying | ViewKind::Other => {}
                }
                // (Or carry a lifebar: the same passes list those.)
                if (row.flags & flags::NAMED != 0 && in_icon_order(e, true)) || row.flags & flags::BAR != 0 || row.mesh_tick & !badges::TICK != 0 {
                    order.push(slot);
                    let bp = e.blueprint as usize;
                    if e.kind != ViewKind::Projectile {
                        if bp >= self.seen.len() {
                            self.seen.resize(bp + 1, false);
                        }
                        if !self.seen[bp] {
                            self.seen[bp] = true;
                            new_blueprints.push(e.blueprint);
                        }
                    }
                }
                let c = grid.cell_of(e.position[0], e.position[2]);
                let c_before = if is_new { c } else { grid.cell_of(old.position[0], old.position[2]) };
                if matches!(e.kind, ViewKind::Unit | ViewKind::Structure | ViewKind::Prop) {
                    cells.push((c as u16, i as u32));
                    let low = if is_new { e.position[1] } else { e.position[1].min(old.position[1]) };
                    let high = if is_new { e.position[1] } else { e.position[1].max(old.position[1]) };
                    grid.heights = [grid.heights[0].min(low), grid.heights[1].max(high)];
                    if c_before != c {
                        cells.push((c_before as u16, i as u32));
                    }
                }
                // Its mesh family in every cell the frame can blend it
                // through: the rectangle between last tick's and this.
                if e.mesh != u32::MAX {
                    family_counts[e.mesh as usize] += 1;
                    units[e.mesh as usize] |= e.kind != ViewKind::Prop;
                    let (word, bit) = ((e.mesh / 64) as usize, 1u64 << (e.mesh % 64));
                    let (x0, x1) = ((c % GRID_CELLS).min(c_before % GRID_CELLS), (c % GRID_CELLS).max(c_before % GRID_CELLS));
                    let (z0, z1) = ((c / GRID_CELLS).min(c_before / GRID_CELLS), (c / GRID_CELLS).max(c_before / GRID_CELLS));
                    for z in z0..=z1 {
                        for x in x0..=x1 {
                            let k = z * GRID_CELLS + x;
                            grid.families[k * words + word] |= bit;
                            grid.bounds[k].add(e.position[1], e.scale, e.half);
                            if !is_new {
                                grid.bounds[k].add(old.position[1], e.scale, e.half);
                            }
                        }
                    }
                }
            }
            // The jammers' fakes, rewritten each tick (unchanged ones
            // upload nothing), never blended.
            for (k, f) in snap.fake_blips.iter().enumerate() {
                let slot = self.fakes[k];
                let named = names.get(f.blueprint as usize).is_some_and(|n| !n.is_empty());
                let row = Row { position: f.position, flags: flags::ALIVE | flags::NEW | flags::FAKE | if named { flags::NAMED } else { 0 }, blueprint: f.blueprint, mesh: u32::MAX, ..Row::zeroed() };
                self.rows.store(slot as usize, row, seq);
                order.push(slot);
                if named && !self.seen.get(f.blueprint as usize).copied().unwrap_or(false) {
                    if f.blueprint as usize >= self.seen.len() {
                        self.seen.resize(f.blueprint as usize + 1, false);
                    }
                    self.seen[f.blueprint as usize] = true;
                    new_blueprints.push(f.blueprint);
                }
            }
            counts[3] += input.props.len() - self.hidden_props.len();
        }
        // 3. The mesh order: a counting sort of the entities by family (in
        // id order within one), each family's props after them.
        let mut mesh = std::mem::take(&mut self.mesh);
        let mut order_entities = Vec::new();
        let mut family_ticks = Vec::new();
        {
            let _s = rts_core_engine::prof_span!("tick job: mesh order");
            if self.props_dirty {
                self.prop_run.clear();
                self.prop_run.extend(self.prop_order.iter().map(|(&(family, _), &slot)| (family, slot)));
            }
            let count = &mut family_counts;
            for &(family, _) in &self.prop_run {
                count[family as usize] += 1;
            }
            // (Counts become each family's cursor.)
            let mut at = 0;
            for (family, n) in count.iter_mut().enumerate().take(families) {
                if *n > 0 {
                    family_ticks.push(FamilyTick { family: family as u32, start: at, count: *n, posed: self.places.get(&(family as u32)).map_or(0, |p| p.0), units: units[family] });
                }
                at += std::mem::replace(n, at);
            }
            mesh.clear();
            mesh.resize(at as usize, 0);
            order_entities.resize(at as usize, u32::MAX);
            // (The rows have each entity's family: a fifth of the views'
            // bytes to walk.)
            for (i, (row, &(_, slot))) in packed.iter().zip(&next).enumerate().filter(|(_, (row, _))| row.mesh != u32::MAX) {
                let k = &mut count[row.mesh as usize];
                mesh[*k as usize] = slot;
                order_entities[*k as usize] = i as u32;
                *k += 1;
            }
            for &(family, slot) in &self.prop_run {
                let k = &mut count[family as usize];
                mesh[*k as usize] = slot;
                *k += 1;
            }
        }
        // 4. The cell grid: a counting sort of (cell, entity) for picks;
        // the props' families and bounds beside the entities'.
        {
            let _s = rts_core_engine::prof_span!("tick job: cell grid");
            let mut starts = vec![0u32; GRID_CELLS * GRID_CELLS + 1];
            for &(c, _) in &cells {
                starts[c as usize + 1] += 1;
            }
            for c in 0..GRID_CELLS * GRID_CELLS {
                starts[c + 1] += starts[c];
            }
            let mut at = starts.clone();
            let mut items = vec![0u32; cells.len()];
            for &(c, i) in &cells {
                items[at[c as usize] as usize] = i;
                at[c as usize] += 1;
            }
            (grid.starts, grid.items) = (starts, items);
            if cells.is_empty() {
                grid.heights = [0.0; 2];
            }
            let props = &mut self.prop_cells;
            if self.props_dirty || props.cell != cell || props.words != words {
                (props.cell, props.words) = (cell, words);
                props.families.clear();
                props.families.resize(GRID_CELLS * GRID_CELLS * words, 0);
                props.bounds.clear();
                props.bounds.resize(GRID_CELLS * GRID_CELLS, CellBounds::EMPTY);
                for p in input.props.values().filter(|p| p.mesh != u32::MAX) {
                    let c = cell_of(cell, p.position[0], p.position[2]);
                    props.families[c * words + (p.mesh / 64) as usize] |= 1 << (p.mesh % 64);
                    props.bounds[c].add(p.position[1], p.scale, p.half);
                }
            }
            for (a, b) in grid.families.iter_mut().zip(&props.families) {
                *a |= b;
            }
            for (a, b) in grid.bounds.iter_mut().zip(&props.bounds) {
                a.merge(b);
            }
            self.props_dirty = false;
        }
        // 5. The vision circles, paired with last tick's.
        let mut pairs = std::mem::take(&mut self.pairs);
        let mut vision = VisionTick::default();
        if input.fog {
            pair_vision(&snap.vision, &self.last_vision, &mut pairs);
            vision = super::vision::tick_grid(&pairs, &mut self.group);
        } else {
            pairs.clear();
        }
        self.last_vision.clear();
        self.last_vision.extend_from_slice(&snap.vision);
        // 6. Uploads: the changed rows and op records, and the lists whole
        // (only their own tick reads them, so a list that outgrew its
        // buffers just gets new ones).
        let _s = rts_core_engine::prof_span!("tick job: upload");
        let b = (seq % 3) as usize;
        if order.len() > self.capacity[0] {
            self.capacity[0] = order.len().next_power_of_two();
            self.icon_order = Self::list_ring(device, "entity table: icon order", self.capacity[0]);
            grown = true;
        }
        if mesh.len() > self.capacity[1] {
            self.capacity[1] = mesh.len().next_power_of_two();
            self.mesh_order = Self::list_ring(device, "entity table: mesh order", self.capacity[1]);
            grown = true;
        }
        if pairs.len() > self.capacity[2] {
            self.capacity[2] = pairs.len().next_power_of_two();
            self.vision = Self::vision_ring(device, self.capacity[2]);
            grown = true;
        }
        grown |= self.ops.grow(device, queue, seq, false);
        let mut up = Upload { device, belt: &mut self.belt, encoder: device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tick job: uploads") }) };
        self.rows.upload(&mut up, seq, &self.scatter);
        self.ops.upload(&mut up, seq, &self.scatter);
        up.write(&self.icon_order[b], 0, bytemuck::cast_slice(&order));
        up.write(&self.mesh_order[b], 0, bytemuck::cast_slice(&mesh));
        up.write(&self.vision[b], 0, bytemuck::cast_slice(&pairs));
        let encoder = up.encoder;
        self.belt.finish();
        queue.submit([encoder.finish()]);
        self.belt.recall();
        let mut ids = std::mem::take(&mut self.spare_ids);
        ids.clear();
        ids.extend_from_slice(&next);
        let ring = (grown || !std::mem::replace(&mut self.announced, true)).then(|| Ring { rows: self.rows.buffers.clone(), ops: self.ops.buffers.clone(), icon_order: self.icon_order.clone(), mesh_order: self.mesh_order.clone(), vision: self.vision.clone() });
        let tick = Tick { seq, slots: self.rows.mirror.len() as u32, icons: order.len() as u32, vision, grid: Arc::new(grid), ids, new_blueprints, ring, snapshot: snapshot.clone(), families: family_ticks, order_entities, new_clips, counts, badged };
        self.free.append(&mut self.freed);
        self.last = Some(snapshot.clone());
        (self.ids, self.next_ids, self.fresh, self.before, self.packed, self.order, self.mesh, self.pairs, self.cells, self.family_counts) = (next, last, fresh, before, packed, order, mesh, pairs, cells, family_counts);
        tick
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lifebars' fuel ratio: none apart from empty, any fuel left
    /// above 0 (moho draws the bar for it), full at the top.
    #[test]
    fn fuel_bits_keep_none_empty_and_any_fuel_left_apart() {
        assert_eq!(fuel_bits(-1.0), flags::FUEL_NONE, "uses no fuel");
        assert_eq!(fuel_bits(0.0), 0, "out of fuel");
        assert_eq!(fuel_bits(0.0017), 1, "a landed aircraft's first refuel tick");
        assert_eq!(fuel_bits(0.5), flags::FUEL_FULL / 2);
        assert_eq!(fuel_bits(1.0), flags::FUEL_FULL);
        assert_eq!(fuel_bits(1.5), flags::FUEL_FULL);
        let unit = EntityView { id: 1, kind: ViewKind::Unit, army: 1, position: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], center: [0.0; 3], half: [1.0; 3], health: 1.0, max_health: 100.0, build_rate: 0.0, build: 1.0, work: 0.0, shield: -1.0, fuel: -1.0, blueprint: 0, mesh: 0, scale: [1.0; 3], pose_start: 0, pose_len: 0, sighting: Sighting::Seen, in_builder: false, attached: false, scroll: [0.0; 4], order_flags: 0 };
        assert_eq!(pack(&EntityView { fuel: 0.5, ..unit }, false).flags >> flags::FUEL_SHIFT, flags::FUEL_FULL / 2, "the top 9 bits");
        assert_eq!(pack(&unit, false).flags >> flags::FUEL_SHIFT, flags::FUEL_NONE);
    }

    #[test]
    fn half_floats_round_trip_the_box_sizes() {
        assert_eq!(f16_bits(0.0), 0);
        assert_eq!(f16_bits(1.0), 0x3c00);
        assert_eq!(f16_bits(0.5), 0x3800);
        assert_eq!(f16_bits(2.5), 0x4100);
        assert_eq!(f16_bits(-2.0), 0xc000);
        assert_eq!(f16_bits(1e9), 0x7c00, "too big: infinity");
        assert_eq!(f16_bits(65504.0), 0x7bff, "the largest half");
    }

    #[test]
    fn vision_circles_pair_by_id() {
        let s = |id, x: f32, r: f32| VisionSource { id, position: [x, 0.0], radius: r };
        let previous = [s(1, 0.0, 20.0), s(2, 100.0, 20.0), s(4, 50.0, 10.0)];
        let latest = [s(1, 10.0, 30.0), s(3, 200.0, 5.0), s(4, 60.0, 10.0)];
        let mut out = Vec::new();
        pair_vision(&latest, &previous, &mut out);
        let pair = |a: [f32; 3], b: [f32; 3]| VisionPair { from: [a[0], a[1], a[2], 0.0], to: [b[0], b[1], b[2], 0.0] };
        assert_eq!(out, vec![pair([0.0, 0.0, 20.0], [10.0, 0.0, 30.0]), pair([200.0, 0.0, 5.0], [200.0, 0.0, 5.0]), pair([50.0, 0.0, 10.0], [60.0, 0.0, 10.0])], "a new source starts where it is; a gone one is dropped");
    }

    #[test]
    fn the_cell_grid_lists_what_stands_in_a_rectangle() {
        let mut g = CellGrid { cell: [32.0, 32.0], heights: [0.0; 2], starts: vec![0; GRID_CELLS * GRID_CELLS + 1], items: vec![7, 9], ..Default::default() };
        // Entity 7 in cell (1, 0), entity 9 in cell (3, 2).
        let (a, b) = (1, 2 * GRID_CELLS + 3);
        for c in 0..GRID_CELLS * GRID_CELLS {
            g.starts[c + 1] = g.starts[c] + (c == a || c == b) as u32;
        }
        let hits = |lo: [f32; 2], hi: [f32; 2]| {
            let mut out = Vec::new();
            g.visit(lo, hi, |i| out.push(i));
            out
        };
        assert_eq!(hits([40.0, 10.0], [41.0, 11.0]), [7]);
        assert_eq!(hits([0.0, 0.0], [1000.0, 1000.0]), [7, 9]);
        assert_eq!(hits([100.0, 70.0], [-50.0, 60.0]), [9], "corners in any order, clamped to the map");
        assert!(hits([200.0, 200.0], [300.0, 300.0]).is_empty());
    }
}
