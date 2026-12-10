//! The per-tick entity table: every entity of a snapshot as one 80-byte
//! [`Row`] in a GPU storage buffer, at a slot it keeps for its life, with
//! the few per-tick lists the frame's compute passes read
//! (`frame_compute.rs`). Everything the frame draws from entities on the GPU
//! starts here: the strategic icons and the minimap today, meshes, bones,
//! lifebars and particles' anchors as they move over.
//!
//! **Once per tick, off every frame's path.** A snapshot is handed to a
//! [`TickJob`] on the render pool. It gives new entities slots, packs each
//! entity into a row, compares it with the CPU mirror, uploads the rows
//! that changed and the per-tick lists, and builds the CPU cell grid picks
//! use. The scene *commits* the tick when the job is done
//! (`Scene::commit_ticks`): until then frames keep drawing the pair before.
//!
//! **Three buffers in a ring.** Frames draw the pair (T-1, T) while the job
//! for T+1 writes, so T+1 goes into the buffer that held T-2 (`seq % 3`).
//! Previous values are never stored in a row: they are the same slot of the
//! previous tick's buffer. The delta rule is one number per slot in the
//! mirror, the job that last changed the row (`changed`): writing job `S`
//! into a buffer last written by job `B`, every row changed after `B` goes
//! up. A row that moved once is so written three jobs running, a row that
//! never moves is never written again, and a tick skipped (a burst: the
//! newest pending snapshot wins) costs nothing extra.
//!
//! **What the job may write.** Only the ring's buffers at its own index (no
//! frame reads them before the commit). Anything a frame in flight reads
//! (uniforms, the tables beside this one) is written by the render thread
//! at the commit.
//!
//! Extension points for what moves to the GPU next: [`Row`]'s reserved
//! fields (the pose ops' block, see the field docs), a further per-tick
//! list is another ring of three written by [`Table::run`] (`icon_order` is
//! the model; the mesh order, sorted by family, goes beside it), and the
//! [`CellGrid`] gains the per-cell family sets for the mesh draw list.
//!
//! Presentation only: nothing here is read by the sim.

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};

use crate::engine::snapshot::{EntityView, Sighting, Snapshot, ViewKind, VisionSource};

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
    /// The sim tick the entity took this mesh (timed effect techniques).
    pub mesh_tick: u32,
    /// `[0..2]`: this tick's tread scroll (two `f32`s as bits). `[2]`:
    /// reserved for the entity's first pose op (its block of the op ring;
    /// 0 until posing moves to the GPU; the op count goes in the block's
    /// header or the spare flag bits: with a `u16` here the row would be 82
    /// bytes). `[3]`: the collision box's half width (low 16 bits) and half
    /// depth (high), as `f16`s: the lifebar's fallback size. A projectile
    /// launched this tick ([`flags::LAUNCHED`]) holds its launch point in
    /// `[0..3]` instead (projectiles neither scroll nor pose).
    pub extra: [u32; 4],
}

pub const ROW_BYTES: u64 = std::mem::size_of::<Row>() as u64;
const _: () = assert!(ROW_BYTES == 80);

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
    /// it whatever its box).
    pub const NAMED: u32 = 1 << 20;
    /// A jammer's fake radar contact (no entity: a slot of its own).
    pub const FAKE: u32 = 1 << 21;
    /// `Row::extra[0..3]` is where it was launched from this tick.
    pub const LAUNCHED: u32 = 1 << 22;
    // Bits 23..32 are free.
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

/// `v` as an IEEE half float's bits (round to nearest; the lifebar sizes
/// are small positive numbers).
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
/// What puts it in the icon order. `named`: its blueprint names an icon.
pub fn in_icon_order(e: &EntityView, named: bool) -> bool {
    named && (e.sighting == Sighting::Blip || (e.sighting == Sighting::Identified && e.kind != ViewKind::Structure) || (matches!(e.kind, ViewKind::Unit | ViewKind::Structure) && e.army != 0))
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
    Row {
        position: e.position,
        flags: f,
        rotation: e.rotation,
        scale: e.scale,
        mesh: e.mesh,
        blueprint: e.blueprint,
        health_build: unorm16(e.health) | unorm16(e.build) << 16,
        work_shield: unorm16(e.work) | if e.shield < 0.0 { 0xffff } else { unorm16(e.shield).min(0xfffe) } << 16,
        mesh_tick: 0,
        extra: [e.scroll[2].to_bits(), e.scroll[3].to_bits(), 0, f16_bits(e.half[0]) | f16_bits(e.half[2]) << 16],
    }
}

/// Cells along each side of the [`CellGrid`].
pub const GRID_CELLS: usize = 32;

/// The map in [`GRID_CELLS`] x [`GRID_CELLS`] cells, each listing the
/// entities (indices into its snapshot's `entities`) that stood in it at
/// the tick or the tick before, so a blended position lies in a listed
/// cell or between two. CPU only: it answers "what is near this ray"
/// without a walk over every entity (picks; later the mesh draw list).
/// Units, structures and props are listed (what a pick can hit).
#[derive(Debug, Default)]
pub struct CellGrid {
    /// A cell's size in world units (x, z).
    pub cell: [f32; 2],
    /// The lowest and highest its entities stand (at either tick).
    pub heights: [f32; 2],
    /// `starts[c]..starts[c + 1]` of `items` is cell `c`'s (row-major).
    starts: Vec<u32>,
    items: Vec<u32>,
}

impl CellGrid {
    fn cell_of(&self, x: f32, z: f32) -> usize {
        let at = |v: f32, size: f32| ((v / size.max(1e-3)) as isize).clamp(0, GRID_CELLS as isize - 1) as usize;
        at(z, self.cell[1]) * GRID_CELLS + at(x, self.cell[0])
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

/// What a finished job hands the commit ([`Table::commit`]).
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
    /// The snapshot's entities with the props (id order): what the CPU's
    /// mesh prepare walks (`Stage::run`).
    pub entities: Arc<Vec<EntityView>>,
    /// Units, structures, projectiles and props in it (the status bar's).
    pub counts: [usize; 4],
}

/// A tick's job: the table goes with it to the pool and comes back.
pub struct TickJob {
    pub table: Box<Table>,
    pub snapshot: Arc<Snapshot>,
    /// The scene's props as of the snapshot (`snapshot::apply_props`):
    /// let go before the job returns, so the scene changes them in place.
    pub props: Arc<rts_core_engine::engine::snapshot::Props>,
    /// Each blueprint's strategic icon name (empty: none).
    pub icon_names: Option<Arc<Vec<String>>>,
    pub map: Option<(f32, f32)>,
    /// Fog of war is on (the vision circles are drawn).
    pub fog: bool,
}

impl TickJob {
    pub fn run(mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> (Box<Table>, Tick) {
        let _s = rts_core_engine::prof_span!("tick job");
        let mut tick = self.table.run(device, queue, self.snapshot, self.icon_names.as_deref().map_or(&[], |n| n.as_slice()), self.map, self.fog);
        let _p = rts_core_engine::prof_span!("tick job: with props");
        let mut all = std::mem::take(&mut self.table.spare_entities);
        all.clear();
        all.extend(rts_core_engine::engine::snapshot::with_props(&tick.snapshot.entities, &self.props).copied());
        // (The props the snapshot doesn't carry: posed ones are counted.)
        tick.counts[3] += all.len() - tick.snapshot.entities.len();
        tick.entities = Arc::new(all);
        drop(self.props);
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

fn storage(device: &wgpu::Device, label: &str, bytes: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: bytes.max(ROW_BYTES), usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false })
}

fn ring(device: &wgpu::Device, label: &str, bytes: u64) -> [wgpu::Buffer; 3] {
    std::array::from_fn(|i| storage(device, &format!("{label} (ring {i})"), bytes))
}

/// The table's GPU side as the frames read it: handles to the ring
/// (cheap clones; the job keeps writing its own index).
#[derive(Clone)]
pub struct Ring {
    pub rows: [wgpu::Buffer; 3],
    /// Slots (`u32`) of the entities that can show an icon, in id order
    /// (the draw order within a layer), the jammers' fakes after them.
    pub icon_order: [wgpu::Buffer; 3],
    /// [`VisionPair`]s.
    pub vision: [wgpu::Buffer; 3],
}

/// The entity table: the CPU mirror, the slots, the ring.
pub struct Table {
    ring: Ring,
    /// Rows, icon-order entries and vision pairs the buffers hold.
    capacity: [usize; 3],
    /// The job that last wrote each of the ring's row buffers (0: never).
    written: [u64; 3],
    seq: u64,
    /// The rows as last uploaded, by slot, and the job that last changed
    /// each.
    mirror: Vec<Row>,
    changed: Vec<u64>,
    /// Free slots; those freed by a job join after it (a slot is reused
    /// from the tick after the death at the earliest).
    free: Vec<u32>,
    freed: Vec<u32>,
    /// (id, slot) of the last tick's entities, in id order.
    ids: Vec<(u32, u32)>,
    /// The jammers' fakes' slots.
    fakes: Vec<u32>,
    /// Blueprints seen on an icon-order entity.
    seen: Vec<bool>,
    last_vision: Vec<VisionSource>,
    // Reused per tick.
    packed: Vec<Row>,
    next_ids: Vec<(u32, u32)>,
    fresh: Vec<bool>,
    order: Vec<u32>,
    pairs: Vec<VisionPair>,
    cells: Vec<(u16, u32)>,
    spare_ids: Vec<(u32, u32)>,
    /// A list [`Tick::entities`] gave back ([`Self::recycle_entities`]).
    spare_entities: Vec<EntityView>,
    group: super::ranges::Group,
    /// The ring has gone out with a tick (the first carries it).
    announced: bool,
}

impl Table {
    pub fn new(device: &wgpu::Device) -> Self {
        let capacity = [1024, 1024, 64];
        Self {
            ring: Self::make_ring(device, capacity),
            capacity,
            written: [0; 3],
            seq: 0,
            mirror: Vec::new(),
            changed: Vec::new(),
            free: Vec::new(),
            freed: Vec::new(),
            ids: Vec::new(),
            fakes: Vec::new(),
            seen: Vec::new(),
            last_vision: Vec::new(),
            packed: Vec::new(),
            next_ids: Vec::new(),
            fresh: Vec::new(),
            order: Vec::new(),
            pairs: Vec::new(),
            cells: Vec::new(),
            spare_ids: Vec::new(),
            spare_entities: Vec::new(),
            group: Default::default(),
            announced: false,
        }
    }

    fn make_ring(device: &wgpu::Device, [rows, icons, vision]: [usize; 3]) -> Ring {
        Ring { rows: Self::row_ring(device, rows), icon_order: Self::icon_ring(device, icons), vision: Self::vision_ring(device, vision) }
    }

    fn row_ring(device: &wgpu::Device, rows: usize) -> [wgpu::Buffer; 3] {
        ring(device, "entity table: rows", rows as u64 * ROW_BYTES)
    }

    fn icon_ring(device: &wgpu::Device, entries: usize) -> [wgpu::Buffer; 3] {
        ring(device, "entity table: icon order", entries as u64 * 4)
    }

    fn vision_ring(device: &wgpu::Device, pairs: usize) -> [wgpu::Buffer; 3] {
        ring(device, "entity table: vision circle pairs", (pairs * std::mem::size_of::<VisionPair>()) as u64)
    }

    /// A tick's [`Tick::entities`], no longer read, back for reuse.
    pub fn recycle_entities(&mut self, entities: Arc<Vec<EntityView>>) {
        if let Ok(v) = Arc::try_unwrap(entities) {
            self.spare_entities = v;
        }
    }

    /// A list for the next tick's ids, once the frames have let go of it
    /// ([`Tick::ids`] of the tick before the committed one).
    pub fn recycle(&mut self, ids: Vec<(u32, u32)>) {
        self.spare_ids = ids;
    }

    fn alloc(&mut self) -> u32 {
        self.free.pop().unwrap_or_else(|| {
            self.mirror.push(Row::zeroed());
            self.changed.push(0);
            self.mirror.len() as u32 - 1
        })
    }

    fn release(&mut self, slot: u32) {
        if self.mirror[slot as usize].flags != 0 {
            self.mirror[slot as usize] = Row::zeroed();
            self.changed[slot as usize] = self.seq;
        }
        self.freed.push(slot);
    }

    fn store(&mut self, slot: u32, row: Row) {
        let at = &mut self.mirror[slot as usize];
        if bytemuck::bytes_of(at) != bytemuck::bytes_of(&row) {
            *at = row;
            self.changed[slot as usize] = self.seq;
        }
    }

    /// One tick: slots, rows, lists, uploads into the ring at `seq % 3`,
    /// the cell grid. Returns the tick without its snapshot.
    fn run(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, snapshot: Arc<Snapshot>, names: &[String], map: Option<(f32, f32)>, fog: bool) -> Tick {
        self.seq += 1;
        let seq = self.seq;
        let snap = &*snapshot;
        let entities = &snap.entities;
        let named = |bp: u32| names.get(bp as usize).is_some_and(|n| !n.is_empty());
        // 1. Slots: a walk over last tick's ids and this tick's, both in id
        // order. Gone entities' rows die; new ones take a free slot.
        let last = std::mem::take(&mut self.ids);
        let mut next = std::mem::take(&mut self.next_ids);
        let mut fresh = std::mem::take(&mut self.fresh);
        next.clear();
        fresh.clear();
        {
            let _s = rts_core_engine::prof_span!("tick job: slots");
            let mut j = 0;
            for e in entities {
                while j < last.len() && last[j].0 < e.id {
                    self.release(last[j].1);
                    j += 1;
                }
                if j < last.len() && last[j].0 == e.id {
                    next.push(last[j]);
                    fresh.push(false);
                    j += 1;
                } else {
                    let slot = self.alloc();
                    next.push((e.id, slot));
                    fresh.push(true);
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
        // holds it: nothing of this tick is stored yet but the rows of the
        // entities that just died, which a later job writes again).
        let mut grown = false;
        if self.mirror.len() > self.capacity[0] {
            self.capacity[0] = self.mirror.len().next_power_of_two();
            self.ring.rows = Self::row_ring(device, self.capacity[0]);
            self.written = [0; 3];
            let before = ((seq + 2) % 3) as usize;
            queue.write_buffer(&self.ring.rows[before], 0, bytemuck::cast_slice(&self.mirror));
            self.written[before] = seq - 1;
            grown = true;
            tracing::debug!(rows = self.capacity[0], "entity table grown");
        }
        // 2. Rows: packed in parallel, then compared with the mirror and
        // stored in entity order (with what needs the row before: new,
        // launched, the mesh's tick), listing the icon order and the cells
        // as it goes.
        let mut packed = std::mem::take(&mut self.packed);
        {
            let _s = rts_core_engine::prof_span!("tick job: pack rows");
            packed.clear();
            if entities.len() >= PARALLEL_MIN {
                use rayon::prelude::*;
                packed.par_extend(entities.par_iter().with_min_len(1024).map(|e| pack(e, named(e.blueprint))));
            } else {
                packed.extend(entities.iter().map(|e| pack(e, named(e.blueprint))));
            }
        }
        let mut order = std::mem::take(&mut self.order);
        let mut cells = std::mem::take(&mut self.cells);
        let mut grid = CellGrid { cell: map.map_or([f32::MAX; 2], |(w, h)| [w / GRID_CELLS as f32, h / GRID_CELLS as f32]), heights: [f32::MAX, f32::MIN], starts: Vec::new(), items: Vec::new() };
        let mut new_blueprints = Vec::new();
        let mut counts = [0usize; 4];
        {
            let _s = rts_core_engine::prof_span!("tick job: store rows");
            order.clear();
            cells.clear();
            for (i, ((e, row), (&(_, slot), &is_new))) in entities.iter().zip(&mut packed).zip(next.iter().zip(&fresh)).enumerate() {
                let old = self.mirror[slot as usize];
                if is_new {
                    row.flags |= flags::NEW;
                    row.mesh_tick = snap.sim_tick as u32;
                    if e.kind == ViewKind::Projectile
                        && let Ok(l) = snap.launches.binary_search_by_key(&e.id, |l| l.0) {
                        let from = snap.launches[l].1;
                        row.flags |= flags::LAUNCHED;
                        row.extra = [from[0].to_bits(), from[1].to_bits(), from[2].to_bits(), row.extra[3]];
                    }
                } else {
                    row.mesh_tick = if old.mesh == row.mesh { old.mesh_tick } else { snap.sim_tick as u32 };
                }
                self.store(slot, *row);
                match e.kind {
                    ViewKind::Unit => counts[0] += 1,
                    ViewKind::Structure => counts[1] += 1,
                    ViewKind::Projectile => counts[2] += 1,
                    ViewKind::Prop => counts[3] += 1,
                    ViewKind::Dying | ViewKind::Other => {}
                }
                if row.flags & flags::NAMED != 0 && in_icon_order(e, true) {
                    order.push(slot);
                    let bp = e.blueprint as usize;
                    if bp >= self.seen.len() {
                        self.seen.resize(bp + 1, false);
                    }
                    if !self.seen[bp] {
                        self.seen[bp] = true;
                        new_blueprints.push(e.blueprint);
                    }
                }
                if matches!(e.kind, ViewKind::Unit | ViewKind::Structure | ViewKind::Prop) {
                    let c = grid.cell_of(e.position[0], e.position[2]);
                    cells.push((c as u16, i as u32));
                    let low = if is_new { e.position[1] } else { e.position[1].min(old.position[1]) };
                    let high = if is_new { e.position[1] } else { e.position[1].max(old.position[1]) };
                    grid.heights = [grid.heights[0].min(low), grid.heights[1].max(high)];
                    if !is_new {
                        let before = grid.cell_of(old.position[0], old.position[2]);
                        if before != c {
                            cells.push((before as u16, i as u32));
                        }
                    }
                }
            }
            // The jammers' fakes, rewritten each tick (unchanged ones
            // upload nothing), never blended.
            for (k, f) in snap.fake_blips.iter().enumerate() {
                let slot = self.fakes[k];
                let named = named(f.blueprint);
                let row = Row { position: f.position, flags: flags::ALIVE | flags::NEW | flags::FAKE | if named { flags::NAMED } else { 0 }, blueprint: f.blueprint, mesh: u32::MAX, ..Row::zeroed() };
                self.store(slot, row);
                order.push(slot);
                if named && !self.seen.get(f.blueprint as usize).copied().unwrap_or(false) {
                    if f.blueprint as usize >= self.seen.len() {
                        self.seen.resize(f.blueprint as usize + 1, false);
                    }
                    self.seen[f.blueprint as usize] = true;
                    new_blueprints.push(f.blueprint);
                }
            }
        }
        // 3. The cell grid: a counting sort of (cell, entity).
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
        }
        // 4. The vision circles, paired with last tick's.
        let mut pairs = std::mem::take(&mut self.pairs);
        let mut vision = VisionTick::default();
        if fog {
            pair_vision(&snap.vision, &self.last_vision, &mut pairs);
            vision = super::vision::tick_grid(&pairs, &mut self.group);
        } else {
            pairs.clear();
        }
        self.last_vision.clear();
        self.last_vision.extend_from_slice(&snap.vision);
        // 5. Uploads: the changed rows, and the lists whole (only their own
        // tick reads them, so a list that outgrew its buffers just gets new
        // ones).
        let _s = rts_core_engine::prof_span!("tick job: upload");
        let b = (seq % 3) as usize;
        if order.len() > self.capacity[1] {
            self.capacity[1] = order.len().next_power_of_two();
            self.ring.icon_order = Self::icon_ring(device, self.capacity[1]);
            grown = true;
        }
        if pairs.len() > self.capacity[2] {
            self.capacity[2] = pairs.len().next_power_of_two();
            self.ring.vision = Self::vision_ring(device, self.capacity[2]);
            grown = true;
        }
        self.upload_rows(queue, b);
        if !order.is_empty() {
            queue.write_buffer(&self.ring.icon_order[b], 0, bytemuck::cast_slice(&order));
        }
        if !pairs.is_empty() {
            queue.write_buffer(&self.ring.vision[b], 0, bytemuck::cast_slice(&pairs));
        }
        let mut ids = std::mem::take(&mut self.spare_ids);
        ids.clear();
        ids.extend_from_slice(&next);
        let tick = Tick { seq, slots: self.mirror.len() as u32, icons: order.len() as u32, vision, grid: Arc::new(grid), ids, new_blueprints, ring: (grown || !std::mem::replace(&mut self.announced, true)).then(|| self.ring.clone()), snapshot: snapshot.clone(), entities: Arc::default(), counts };
        self.free.append(&mut self.freed);
        (self.ids, self.next_ids, self.fresh, self.packed, self.order, self.pairs, self.cells) = (next, last, fresh, packed, order, pairs, cells);
        tick
    }

    /// Writes into ring buffer `b` every row changed since it was last
    /// written, as a few runs.
    fn upload_rows(&mut self, queue: &wgpu::Queue, b: usize) {
        let since = self.written[b];
        self.written[b] = self.seq;
        let n = self.mirror.len();
        let buffer = &self.ring.rows[b];
        let write = |from: usize, to: usize| queue.write_buffer(buffer, from as u64 * ROW_BYTES, bytemuck::cast_slice(&self.mirror[from..to]));
        if since == 0 {
            if n > 0 {
                write(0, n);
            }
            return;
        }
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut rows = 0;
        for (slot, &c) in self.changed.iter().enumerate() {
            if c <= since {
                continue;
            }
            rows += 1;
            match runs.last_mut() {
                Some(r) if slot - r.1 < RUN_GAP => r.1 = slot + 1,
                _ => runs.push((slot, slot + 1)),
            }
        }
        if runs.len() > MAX_RUNS || rows > n / 2 {
            write(0, n);
        } else {
            for (from, to) in runs {
                write(from, to);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_floats_round_trip_the_sizes_lifebars_use() {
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
        let mut g = CellGrid { cell: [32.0, 32.0], heights: [0.0; 2], starts: vec![0; GRID_CELLS * GRID_CELLS + 1], items: vec![7, 9] };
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
