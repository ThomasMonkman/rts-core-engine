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
        let cols = (width >> CELL_SHIFT).max(1) + 1;
        let rows = (height >> CELL_SHIFT).max(1) + 1;
        let n = (cols * rows) as usize;
        Self { cols, rows, cells: vec![Vec::new(); n], reaches: vec![Vec::new(); n], max_reach: vec![Fx::ZERO; n] }
    }

    fn axis(v: Fx, n: u32) -> u32 {
        // floor(v / 2^CELL_SHIFT), clamped to the grid.
        let c = v.floor().to_num::<i64>() >> CELL_SHIFT;
        c.clamp(0, n as i64 - 1) as u32
    }

    /// Cell index of world position `p`.
    pub fn cell_of(&self, p: FxVec3) -> u32 {
        Self::axis(p.z, self.rows) * self.cols + Self::axis(p.x, self.cols)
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
        let (x0, x1) = (Self::axis(min_x, self.cols), Self::axis(max_x, self.cols));
        let (z0, z1) = (Self::axis(min_z, self.rows), Self::axis(max_z, self.rows));
        for z in z0..=z1 {
            out.extend((x0..=x1).map(|x| z * self.cols + x));
        }
    }

    /// The ids in one cell (unordered).
    pub fn cell(&self, i: u32) -> &[EntityId] {
        &self.cells[i as usize]
    }

    /// The cells overlapping the XZ box [min, max], as an inclusive range
    /// of columns and rows (clamped to the grid like [`SpatialGrid::cell_of`]).
    pub fn rect_of(&self, min_x: Fx, min_z: Fx, max_x: Fx, max_z: Fx) -> CellRect {
        CellRect {
            x0: Self::axis(min_x, self.cols),
            z0: Self::axis(min_z, self.rows),
            x1: Self::axis(max_x, self.cols),
            z1: Self::axis(max_z, self.rows),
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
        let (x0, x1) = (Self::axis(min_x - pad, self.cols), Self::axis(max_x + pad, self.cols));
        let (z0, z1) = (Self::axis(min_z - pad, self.rows), Self::axis(max_z + pad, self.rows));
        // How far cell column / row `c` (of `n`) lies outside [lo, hi]; the
        // border cells extend without end (positions off the map clamp
        // into them).
        let gap = |c: u32, n: u32, lo: Fx, hi: Fx| {
            let start = Fx::from_num((c as i64) << CELL_SHIFT);
            let end = Fx::from_num(((c as i64) + 1) << CELL_SHIFT);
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
        let (x0, x1) = (Self::axis(min_x, self.cols), Self::axis(max_x, self.cols));
        let (z0, z1) = (Self::axis(min_z, self.rows), Self::axis(max_z, self.rows));
        for z in z0..=z1 {
            for x in x0..=x1 {
                for &id in &self.cells[(z * self.cols + x) as usize] {
                    f(id);
                }
            }
        }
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
