//! Uniform spatial grid over the map's XZ plane, for unit queries
//! (`GetUnitsAroundPoint`, `GetUnitsInRect`, ...).
//!
//! Fixed-point throughout: a position's cell is the integer part of its
//! coordinate divided by a power-of-two cell size, so membership is exact
//! and identical on every machine. Order inside a cell is arbitrary (removal
//! swap-removes); queries sort their result by id, so callers always see id
//! order. Positions off the map clamp into the border cells.
//!
//! A point entity is listed in the one cell under it. Something bigger than
//! a cell (a shield bubble) can instead be listed in every cell its extent
//! covers ([`SpatialGrid::insert_rect`]), so a query finds it from any cell
//! it reaches into without widening by the largest extent in the world.
//!
//! Each cell also keeps the collision reach of what's listed in it, and its
//! largest ([`SpatialGrid::for_each_reaching`]): a query padded by the
//! largest reach in the world (one huge structure) can then pass over a
//! cell whose own units can't reach the box, without reading them.

use crate::engine::sim::entity::EntityId;
use crate::engine::sim::math::{Fx, FxVec3};

/// Cell edge = 2^CELL_SHIFT world units (32).
const CELL_SHIFT: u32 = 5;

/// An inclusive range of grid columns (`x0..=x1`) and rows (`z0..=z1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CellRect {
    pub x0: u32,
    pub z0: u32,
    pub x1: u32,
    pub z1: u32,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct SpatialGrid {
    /// Cell edge = 2^shift world units ([`CELL_SHIFT`] unless made with
    /// [`SpatialGrid::with_shift`]).
    shift: u32,
    cols: u32,
    rows: u32,
    cells: Vec<Vec<EntityId>>,
    /// Per cell, the reach of each id in `cells` (same order; see
    /// [`SpatialGrid::insert_reaching`]).
    reaches: Vec<Vec<Fx>>,
    /// Per cell, the largest of its `reaches` (0 when empty).
    max_reach: Vec<Fx>,
}

impl Default for SpatialGrid {
    /// One cell covering everything until the map size is known.
    fn default() -> Self {
        Self::new(0, 0)
    }
}

impl SpatialGrid {
    /// A grid covering a `width` x `height` map (world units).
    pub fn new(width: u32, height: u32) -> Self {
        Self::with_shift(width, height, CELL_SHIFT)
    }

    /// A grid covering a `width` x `height` map whose cell edge is
    /// 2^`shift` world units.
    pub fn with_shift(width: u32, height: u32, shift: u32) -> Self {
        let cols = (width >> shift).max(1) + 1;
        let rows = (height >> shift).max(1) + 1;
        let n = (cols * rows) as usize;
        Self { shift, cols, rows, cells: vec![Vec::new(); n], reaches: vec![Vec::new(); n], max_reach: vec![Fx::ZERO; n] }
    }

    /// floor(v / cell edge), clamped to `0..n`.
    fn axis_of(shift: u32, v: Fx, n: u32) -> u32 {
        let c = v.floor().to_num::<i64>() >> shift;
        c.clamp(0, n as i64 - 1) as u32
    }

    fn col(&self, x: Fx) -> u32 {
        Self::axis_of(self.shift, x, self.cols)
    }

    fn row(&self, z: Fx) -> u32 {
        Self::axis_of(self.shift, z, self.rows)
    }

    /// Cell index of world position `p`.
    pub fn cell_of(&self, p: FxVec3) -> u32 {
        self.row(p.z) * self.cols + self.col(p.x)
    }

    pub fn insert(&mut self, id: EntityId, cell: u32) {
        self.insert_reaching(id, cell, Fx::ZERO);
    }

    /// Lists `id` in `cell` with its collision reach (how far beyond its
    /// origin, on any axis, its shape extends: `collision::reach`).
    pub fn insert_reaching(&mut self, id: EntityId, cell: u32, reach: Fx) {
        let i = cell as usize;
        self.cells[i].push(id);
        self.reaches[i].push(reach);
        self.max_reach[i] = self.max_reach[i].max(reach);
    }

    pub fn remove(&mut self, id: EntityId, cell: u32) {
        let i = cell as usize;
        if let Some(at) = self.cells[i].iter().position(|&e| e == id) {
            self.cells[i].swap_remove(at);
            let r = self.reaches[i].swap_remove(at);
            if r >= self.max_reach[i] {
                self.refresh_max(i);
            }
        }
    }

    /// Changes the reach `id` is listed with in `cell`.
    pub fn set_reach(&mut self, id: EntityId, cell: u32, reach: Fx) {
        let i = cell as usize;
        if let Some(at) = self.cells[i].iter().position(|&e| e == id) {
            self.reaches[i][at] = reach;
            self.refresh_max(i);
        }
    }

    fn refresh_max(&mut self, i: usize) {
        self.max_reach[i] = self.reaches[i].iter().copied().max().unwrap_or(Fx::ZERO);
    }

    /// Indices of the cells overlapping the XZ box [min, max], appended.
    pub fn cells_in(&self, min_x: Fx, min_z: Fx, max_x: Fx, max_z: Fx, out: &mut Vec<u32>) {
        let (x0, x1) = (self.col(min_x), self.col(max_x));
        let (z0, z1) = (self.row(min_z), self.row(max_z));
        for z in z0..=z1 {
            out.extend((x0..=x1).map(|x| z * self.cols + x));
        }
    }

    /// The world span the grid's cells cover (its last column and row also
    /// hold everything beyond).
    pub fn extent(&self) -> (u32, u32) {
        (self.cols << self.shift, self.rows << self.shift)
    }

    /// The ids in one cell (unordered).
    pub fn cell(&self, i: u32) -> &[EntityId] {
        &self.cells[i as usize]
    }

    /// The cells overlapping the XZ box [min, max], as an inclusive range
    /// of columns and rows (clamped to the grid like [`SpatialGrid::cell_of`]).
    pub fn rect_of(&self, min_x: Fx, min_z: Fx, max_x: Fx, max_z: Fx) -> CellRect {
        CellRect {
            x0: self.col(min_x),
            z0: self.row(min_z),
            x1: self.col(max_x),
            z1: self.row(max_z),
        }
    }

    /// Whether the XZ box [min, max] overlaps every cell.
    pub fn covers_all(&self, min_x: Fx, min_z: Fx, max_x: Fx, max_z: Fx) -> bool {
        self.rect_of(min_x, min_z, max_x, max_z) == CellRect { x0: 0, z0: 0, x1: self.cols - 1, z1: self.rows - 1 }
    }

    /// Lists `id` in every cell of `r` (for something bigger than a cell).
    pub fn insert_rect(&mut self, id: EntityId, r: CellRect) {
        for z in r.z0..=r.z1 {
            for x in r.x0..=r.x1 {
                self.insert(id, z * self.cols + x);
            }
        }
    }

    /// Takes `id` out of every cell of `r` ([`SpatialGrid::insert_rect`]).
    pub fn remove_rect(&mut self, id: EntityId, r: CellRect) {
        for z in r.z0..=r.z1 {
            for x in r.x0..=r.x1 {
                self.remove(id, z * self.cols + x);
            }
        }
    }

    /// Ids in every cell overlapping the XZ box [min, max] (unsorted,
    /// unfiltered: callers apply the exact test, then sort).
    pub fn candidates(&self, min_x: Fx, min_z: Fx, max_x: Fx, max_z: Fx, out: &mut Vec<EntityId>) {
        self.for_each_candidate(min_x, min_z, max_x, max_z, |id| out.push(id));
    }

    /// The ids listed in cells within `pad` of the XZ box [min, max] whose
    /// listed reach could reach the box: [`SpatialGrid::candidates`] over
    /// the box padded by `pad` (the largest reach of anything listed), less
    /// every cell whose span is further from the box, on X or Z, than the
    /// largest reach listed in it. Anything left out lies further from the
    /// box on some axis than its own reach. Unsorted, unfiltered, in no
    /// particular order.
    pub fn for_each_reaching(&self, min_x: Fx, min_z: Fx, max_x: Fx, max_z: Fx, pad: Fx, mut f: impl FnMut(EntityId)) {
        let (x0, x1) = (self.col(min_x - pad), self.col(max_x + pad));
        let (z0, z1) = (self.row(min_z - pad), self.row(max_z + pad));
        let shift = self.shift;
        // How far cell column / row `c` (of `n`) lies outside [lo, hi]; the
        // border cells extend without end (positions off the map clamp
        // into them).
        let gap = |c: u32, n: u32, lo: Fx, hi: Fx| {
            let start = Fx::from_num((c as i64) << shift);
            let end = Fx::from_num(((c as i64) + 1) << shift);
            let before = if c + 1 < n { lo - end } else { Fx::ZERO };
            let after = if c > 0 { start - hi } else { Fx::ZERO };
            before.max(after).max(Fx::ZERO)
        };
        for z in z0..=z1 {
            let gz = gap(z, self.rows, min_z, max_z);
            for x in x0..=x1 {
                let i = (z * self.cols + x) as usize;
                let r = self.max_reach[i];
                if gz > r || gap(x, self.cols, min_x, max_x) > r {
                    continue;
                }
                for &id in &self.cells[i] {
                    f(id);
                }
            }
        }
    }

    /// [`SpatialGrid::candidates`] one at a time, without a buffer (in no
    /// particular order: callers' results mustn't depend on it).
    pub fn for_each_candidate(&self, min_x: Fx, min_z: Fx, max_x: Fx, max_z: Fx, mut f: impl FnMut(EntityId)) {
        let (x0, x1) = (self.col(min_x), self.col(max_x));
        let (z0, z1) = (self.row(min_z), self.row(max_z));
        for z in z0..=z1 {
            for x in x0..=x1 {
                for &id in &self.cells[(z * self.cols + x) as usize] {
                    f(id);
                }
            }
        }
    }
}

/// One unit in a [`ReachIndex`]: where it was and how far its collision
/// shape reaches (`collision::reach`) when the index was built.
#[derive(Clone, Copy, Debug, Default)]
struct Reaching {
    x: Fx,
    y: Fx,
    z: Fx,
    reach: Fx,
    id: EntityId,
    /// Its army, [`ReachIndex::NO_ARMY`] for none (a unit's army never
    /// changes once set).
    army: u32,
}

/// One level of a [`ReachIndex`]: its units counting-sorted by XZ cell,
/// with each cell's largest reach.
#[derive(Debug, Default)]
struct Level {
    shift: u32,
    cols: u32,
    rows: u32,
    /// Per cell, its first entry in `items` (one more at the end).
    starts: Vec<u32>,
    items: Vec<Reaching>,
    /// Per cell, the largest reach of its entries.
    cell_reach: Vec<Fx>,
    /// The largest reach of all its entries (how far a query looks).
    pad: Fx,
}

impl Level {
    /// The most cells along an axis (larger maps get larger cells).
    const MAX_DIM: u32 = 512;

    fn axis(&self, v: Fx, n: u32) -> u32 {
        (v.floor().to_num::<i64>() >> self.shift).clamp(0, n as i64 - 1) as u32
    }

    fn cell(&self, e: &Reaching) -> usize {
        (self.axis(e.z, self.rows) * self.cols + self.axis(e.x, self.cols)) as usize
    }

    /// Lists `units` by cell over a `width` x `height` world, cells of at
    /// least 2^`min_shift` world units.
    fn build(&mut self, width: u32, height: u32, min_shift: u32, units: impl Iterator<Item = Reaching> + Clone) {
        let mut shift = min_shift;
        while (width >> shift) >= Self::MAX_DIM || (height >> shift) >= Self::MAX_DIM {
            shift += 1;
        }
        self.shift = shift;
        self.cols = (width >> shift).max(1) + 1;
        self.rows = (height >> shift).max(1) + 1;
        let n = (self.cols * self.rows) as usize;
        self.starts.clear();
        self.starts.resize(n + 1, 0);
        self.cell_reach.clear();
        self.cell_reach.resize(n, Fx::ZERO);
        self.pad = Fx::ZERO;
        // Counting sort by cell: count, prefix sums, fill.
        for e in units.clone() {
            let c = self.cell(&e);
            self.starts[c + 1] += 1;
            self.cell_reach[c] = self.cell_reach[c].max(e.reach);
            self.pad = self.pad.max(e.reach);
        }
        for i in 1..self.starts.len() {
            self.starts[i] += self.starts[i - 1];
        }
        self.items.clear();
        self.items.resize(self.starts[n] as usize, Reaching::default());
        let mut next = self.starts[..n].to_vec();
        for e in units {
            let c = self.cell(&e);
            self.items[next[c] as usize] = e;
            next[c] += 1;
        }
    }

    /// Each entry whose XZ position was within its own reach of the XZ box
    /// [min, max] on both axes. Reads only the cells within the level's
    /// largest reach of the box, less those further from it, on X or Z,
    /// than their own largest reach (as [`SpatialGrid::for_each_reaching`]).
    fn visit(&self, min_x: Fx, min_z: Fx, max_x: Fx, max_z: Fx, f: &mut impl FnMut(&Reaching)) {
        if self.items.is_empty() {
            return;
        }
        let pad = self.pad;
        let (z0, z1) = (self.axis(min_z.saturating_sub(pad), self.rows), self.axis(max_z.saturating_add(pad), self.rows));
        let (x0, x1) = (self.axis(min_x.saturating_sub(pad), self.cols), self.axis(max_x.saturating_add(pad), self.cols));
        let shift = self.shift;
        // How far cell column / row `c` (of `n`) lies outside [lo, hi]; the
        // border cells extend without end (positions beyond clamp in).
        let gap = |c: u32, n: u32, lo: Fx, hi: Fx| {
            let start = Fx::from_num((c as i64) << shift);
            let end = Fx::from_num(((c as i64) + 1) << shift);
            let before = if c + 1 < n { lo.saturating_sub(end) } else { Fx::ZERO };
            let after = if c > 0 { start.saturating_sub(hi) } else { Fx::ZERO };
            before.max(after).max(Fx::ZERO)
        };
        for z in z0..=z1 {
            let gz = gap(z, self.rows, min_z, max_z);
            if gz > pad {
                continue;
            }
            let row = (z * self.cols) as usize;
            for x in x0..=x1 {
                let c = row + x as usize;
                let r = self.cell_reach[c];
                if gz > r || gap(x, self.cols, min_x, max_x) > r {
                    continue;
                }
                for e in &self.items[self.starts[c] as usize..self.starts[c + 1] as usize] {
                    if e.x >= min_x.saturating_sub(e.reach) && e.x <= max_x.saturating_add(e.reach) && e.z >= min_z.saturating_sub(e.reach) && e.z <= max_z.saturating_add(e.reach) {
                        f(e);
                    }
                }
            }
        }
    }
}

/// The live units by XZ cell, with each one's position, reach and army kept
/// inline, rebuilt at fixed points of the tick
/// (`EntityWorld::index_unit_reaches`). In a crowd the unit grid's 32-unit
/// cells hold about a thousand units each, and an area-damage or beam query
/// read them all to keep a handful: this one reads a few small cells'
/// compact entries and rejects on them without touching the entities.
/// Units of reach up to [`ReachIndex::FINE_REACH`] (nearly all) are listed
/// in 4-unit cells, the bigger ones (structures) in 32-unit cells, so
/// neither pads its queries by the other's reach; and each cell keeps its
/// largest reach, so a query passes over the cells none of whose units can
/// reach it.
///
/// A unit that moves, changes its collision shape or is spawned after the
/// build is "changed" ([`ReachIndex::changed`]): its entry is passed over
/// and it is tested from the list of changed ones instead, so queries stay
/// exact. Past [`ReachIndex::MAX_CHANGED`] changes (the motion stage moves
/// everything) the index is off until the next build, and callers fall
/// back to the unit grid: same answers, slower. Destroyed units stay
/// listed: callers test `destroyed` (the unit grid drops them).
///
/// Bookkeeping only (never saved): what a query finds doesn't depend on
/// whether the index is on, only how fast.
#[derive(Debug, Default)]
pub struct ReachIndex {
    on: bool,
    /// Units of reach up to [`ReachIndex::FINE_REACH`].
    fine: Level,
    /// The rest.
    coarse: Level,
    /// Units changed since the build, ascending, no repeats.
    changed: Vec<EntityId>,
}

impl ReachIndex {
    /// The fine level's smallest cell edge, as a shift (4 world units).
    const FINE_SHIFT: u32 = 2;
    /// The coarse level's (32 world units).
    const COARSE_SHIFT: u32 = 5;
    /// Units whose collision reach is more than this go in the coarse level.
    pub const FINE_REACH: Fx = Fx::from_bits(8 << 32);
    /// Changes after which the index is off until rebuilt.
    pub const MAX_CHANGED: usize = 64;
    /// A unit without an army.
    pub const NO_ARMY: u32 = u32::MAX;
    /// The longest segment (|dx| + |dy| + |dz|) and the largest unit reach
    /// the line test is used for. `collision::segment_hit`'s sphere test
    /// squares lengths in fixed point (I32F32 saturates past ~2.1e9), and
    /// on a longer segment or a bigger unit the squares can saturate, so
    /// it may report a hit off the line (kept as it is: such units get
    /// only the box test, as from the unit grid). Within both, a unit in
    /// the padded box is at most 128 + (sqrt 3 + 1) * 32 < 216 from the
    /// segment's start, so its products stay under 128 * 216 squared,
    /// ~7.6e8.
    pub const LINE_TEST_MAX: Fx = Fx::from_bits(128 << 32);
    const LINE_TEST_MAX_REACH: Fx = Fx::from_bits(32 << 32);
    /// Added to each unit's reach in the line test, for `segment_hit`'s
    /// rounding (1/64 world unit).
    const LINE_TEST_SLACK: Fx = Fx::from_bits(1 << 26);

    /// Whether queries may use the index.
    pub fn is_on(&self) -> bool {
        self.on
    }

    /// Turns the index off until the next build.
    pub fn off(&mut self) {
        self.on = false;
        self.changed.clear();
    }

    /// Notes that unit `id` moved, changed shape or appeared since the
    /// build (no-op while the index is off).
    pub fn changed(&mut self, id: EntityId) {
        if !self.on {
            return;
        }
        if let Err(at) = self.changed.binary_search(&id) {
            if self.changed.len() >= Self::MAX_CHANGED {
                self.off();
                return;
            }
            self.changed.insert(at, id);
        }
    }

    /// The units changed since the build (ascending).
    pub fn changed_ids(&self) -> &[EntityId] {
        &self.changed
    }

    /// Rebuilds from `units` ((id, position, reach, army or
    /// [`ReachIndex::NO_ARMY`]) of every live unit) over a `width` x
    /// `height` world (positions beyond clamp into the border cells), and
    /// turns the index on.
    pub fn build(&mut self, width: u32, height: u32, units: &[(EntityId, FxVec3, Fx, u32)]) {
        let entries = units.iter().map(|&(id, p, reach, army)| Reaching { x: p.x, y: p.y, z: p.z, reach, id, army });
        self.fine.build(width, height, Self::FINE_SHIFT, entries.clone().filter(|e| e.reach <= Self::FINE_REACH));
        self.coarse.build(width, height, Self::COARSE_SHIFT, entries.filter(|e| e.reach > Self::FINE_REACH));
        self.changed.clear();
        self.on = true;
    }

    /// Every unit listed when the index was built, unchanged since, whose
    /// XZ position then was within its own reach of the XZ box [min, max]
    /// on both axes (each once, in no particular order). Changed units
    /// aren't included: callers test [`ReachIndex::changed_ids`] themselves.
    pub fn for_each_reaching(&self, min_x: Fx, min_z: Fx, max_x: Fx, max_z: Fx, mut f: impl FnMut(EntityId)) {
        self.visit(min_x, min_z, max_x, max_z, |e| {
            if self.changed.binary_search(&e.id).is_err() {
                f(e.id);
            }
        });
    }

    /// [`ReachIndex::for_each_reaching`] for the box around the segment
    /// `from`..`to`, less the units it can't touch: those further from its
    /// Y span than their reach, and, for a segment up to
    /// [`ReachIndex::LINE_TEST_MAX`] long and units of reach up to 32, those
    /// whose XZ square (position +- reach, and a little more for rounding)
    /// the segment's XZ line passes clear of. That is the exact
    /// segment-against-square test (separating axes X, Z and the segment's
    /// normal, in whole integers): every unit left out is further from the
    /// segment, on some axis at every point of it, than its reach. Units of
    /// an army `skip_army` answers true for are left out too.
    pub fn for_each_on_segment(&self, from: FxVec3, to: FxVec3, skip_army: impl Fn(u32) -> bool, mut f: impl FnMut(EntityId)) {
        let (lo_y, hi_y) = (from.y.min(to.y), from.y.max(to.y));
        let (dx, dz) = (to.x.to_bits() as i128 - from.x.to_bits() as i128, to.z.to_bits() as i128 - from.z.to_bits() as i128);
        let span = dx.abs() + dz.abs();
        let dy = to.y.to_bits() as i128 - from.y.to_bits() as i128;
        let line_test = span + dy.abs() <= Self::LINE_TEST_MAX.to_bits() as i128;
        self.visit(from.x.min(to.x), from.z.min(to.z), from.x.max(to.x), from.z.max(to.z), |e| {
            if e.y < lo_y.saturating_sub(e.reach) || e.y > hi_y.saturating_add(e.reach) {
                return;
            }
            if line_test && e.reach <= Self::LINE_TEST_MAX_REACH {
                // Twice the signed area of (from, to, unit): how far the
                // unit is off the line, times the segment's length. The
                // square's corners lie within reach * (|dx| + |dz|) of it.
                let (ox, oz) = (e.x.to_bits() as i128 - from.x.to_bits() as i128, e.z.to_bits() as i128 - from.z.to_bits() as i128);
                let off = dx.checked_mul(oz).zip(dz.checked_mul(ox)).and_then(|(a, b)| a.checked_sub(b));
                let width = (e.reach.to_bits() as i128 + Self::LINE_TEST_SLACK.to_bits() as i128).checked_mul(span);
                if let (Some(off), Some(width)) = (off, width)
                    && off.abs() > width
                {
                    return;
                }
            }
            if (e.army == Self::NO_ARMY || !skip_army(e.army)) && self.changed.binary_search(&e.id).is_err() {
                f(e.id);
            }
        });
    }

    /// Each entry of both levels whose XZ position was within its own
    /// reach of the XZ box [min, max] on both axes.
    fn visit(&self, min_x: Fx, min_z: Fx, max_x: Fx, max_z: Fx, mut f: impl FnMut(&Reaching)) {
        self.fine.visit(min_x, min_z, max_x, max_z, &mut f);
        self.coarse.visit(min_x, min_z, max_x, max_z, &mut f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::sim::rng::SimRng;

    /// [`SpatialGrid::for_each_reaching`] leaves out only ids further from
    /// the box, on X or Z, than their own reach, on random layouts (on and
    /// off the map, moved, removed, reach changed), and lists each once.
    #[test]
    fn reaching_query_keeps_everything_that_can_reach() {
        let mut rng = SimRng::new(11);
        let fx = |rng: &mut SimRng, lo: i64, span: u64| Fx::from_bits(((lo << 32) as i128 + (rng.next_u64() % (span << 32)) as i128) as i64);
        for layout in 0..100 {
            let mut g = SpatialGrid::new(256, 512);
            let n = 1 + (rng.next_u64() % 300) as usize;
            // id -> (x, z, reach, cell)
            let mut at: Vec<(Fx, Fx, Fx, u32)> = Vec::new();
            for id in 0..n {
                let (x, z) = (fx(&mut rng, -40, 340), fx(&mut rng, -40, 600));
                let r = if rng.next_u64() % 20 == 0 { fx(&mut rng, 0, 70) } else { fx(&mut rng, 0, 3) };
                let cell = g.cell_of(FxVec3 { x, y: Fx::ZERO, z });
                g.insert_reaching(id as EntityId, cell, r);
                at.push((x, z, r, cell));
            }
            // Some move, some change reach, some leave.
            for id in 0..n {
                match rng.next_u64() % 6 {
                    0 => {
                        let (x, z) = (fx(&mut rng, -40, 340), fx(&mut rng, -40, 600));
                        let cell = g.cell_of(FxVec3 { x, y: Fx::ZERO, z });
                        g.remove(id as EntityId, at[id].3);
                        g.insert_reaching(id as EntityId, cell, at[id].2);
                        at[id] = (x, z, at[id].2, cell);
                    }
                    1 => {
                        let r = fx(&mut rng, 0, 40);
                        g.set_reach(id as EntityId, at[id].3, r);
                        at[id].2 = r;
                    }
                    2 if layout % 2 == 0 => {
                        g.remove(id as EntityId, at[id].3);
                        at[id].3 = u32::MAX;
                    }
                    _ => {}
                }
            }
            let pad = at.iter().map(|a| a.2).max().unwrap_or(Fx::ZERO);
            for _ in 0..50 {
                let (x0, z0) = (fx(&mut rng, -60, 380), fx(&mut rng, -60, 640));
                let (x1, z1) = (x0 + fx(&mut rng, 0, 30), z0 + fx(&mut rng, 0, 30));
                let mut got = Vec::new();
                g.for_each_reaching(x0, z0, x1, z1, pad, |id| got.push(id));
                let len = got.len();
                got.sort_unstable();
                got.dedup();
                assert_eq!(got.len(), len, "an id listed twice");
                for (id, &(x, z, r, cell)) in at.iter().enumerate() {
                    if cell == u32::MAX {
                        assert!(got.binary_search(&(id as EntityId)).is_err());
                        continue;
                    }
                    let reaches = x >= x0 - r && x <= x1 + r && z >= z0 - r && z <= z1 + r;
                    if reaches {
                        assert!(got.binary_search(&(id as EntityId)).is_ok(), "layout {layout}: {id} at ({x}, {z}) reach {r} left out of ({x0}, {z0})..({x1}, {z1})");
                    }
                }
            }
        }
    }
}
