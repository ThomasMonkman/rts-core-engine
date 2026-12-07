//! Flow fields: one shared route to a point for every unit heading there.
//!
//! Many units given one plain order (a big `IssueMove` / aggressive move
//! without a formation, a rally point) all want the same thing: the way to
//! one cell from wherever they stand. Instead of a search each, a field is
//! built once per (footprint class, goal cell), shared by every order to
//! that cell, on top of the class's sector graph (`hpa`):
//! - a Dijkstra over the graph from the goal gives every portal node its
//!   cost to the goal (whole map, a few ms on a 4096 map);
//! - a sector's per-cell costs are filled in only when a unit stands in it
//!   (with the chain of sectors downstream of it toward the goal), nearest
//!   the goal first, by an in-sector Dijkstra seeded with its nodes' costs,
//!   the goal, and the border cells next to sectors already filled in. So
//!   open ground costs are the true distance, not the distance by way of
//!   the sector's portals (a long open border has one only at each end,
//!   and units funnelled to the sector corners).
//! A unit walks downhill from its cell a few steps and steers for the
//! farthest of them it can see, so it needs no path of its own; or, when
//! it can see as far straight toward the goal and that gets nearly as far
//! downhill, straight toward the goal: on open ground a group sent to one
//! point closes in on it gradually rather than lining up with it first.
//!
//! Fields live while some unit uses them and are rebuilt when their
//! class's grid changes. Everything is integer and built in key order (fields
//! in parallel, each field's sectors serially, merged by key), so steering
//! is the same on every machine.

use std::collections::{BTreeMap, BTreeSet};

use crate::engine::sim::hpa;
use crate::engine::sim::math::{sqrt, Fx, FxVec3};
use crate::engine::sim::nav::{NavClass, NavGrid};

/// Cells walked downhill before steering for the farthest one in sight.
const LOOKAHEAD: usize = 8;

/// One goal's field for one class.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct Field {
    goal: (u32, u32),
    /// Nav grid version its sectors were built on.
    version: u32,
    /// Its class's grid version (`NavGrid::class_version`) its node costs
    /// were built on: a change to another class's cells can't change them.
    class_version: u32,
    /// Cost to the goal of each graph node (by `Hier::node_index`;
    /// `u32::MAX`: it can't reach the goal).
    nodes: Vec<u32>,
    /// Per sector (index) built so far: costs row-major in its rect.
    sectors: BTreeMap<u32, (hpa::Rect, Vec<u32>)>,
}

impl Field {
    fn cost(&self, h: &hpa::Hier, w: u32, x: u32, z: u32) -> Option<u32> {
        let s = h.sector_index(x, z);
        let c = match self.sectors.get(&s) {
            Some((r, costs)) => costs[((z - r.z0) * r.width() + x - r.x0) as usize],
            None => *self.nodes.get(h.node_index(z * w + x)?)?,
        };
        (c != u32::MAX).then_some(c)
    }

    /// A sector's rank: the lowest cost of its nodes (0 holding the goal;
    /// `u32::MAX` none reach it). Its downstream neighbours rank lower.
    fn rank(&self, h: &hpa::Hier, s: u32) -> u32 {
        let rect = h.sector_rect(s as usize);
        if rect.contains(self.goal.0, self.goal.1) {
            return 0;
        }
        let (_, nodes) = h.sector_nodes(rect.x0, rect.z0);
        nodes.filter_map(|cell| self.nodes.get(h.node_index(cell)?).copied()).min().unwrap_or(u32::MAX)
    }

    /// Fills in the per-cell costs of the `wanted` sectors (none built yet)
    /// and of the chain of sectors downstream of each (its lowest-ranked
    /// neighbour, then that one's, until one built or the goal's), nearest
    /// the goal first. A sector is seeded with its nodes' costs, the goal,
    /// and every border cell next to a sector already built (that cell's
    /// cost plus the step). Seeded with its portal nodes alone, a long open
    /// border has a node only at each end, so every unit in the sector
    /// walked downhill to a sector corner: a whole army crossing open
    /// ground went single file down the sector edges (on Emerald Crater
    /// three quarters of a lane's units were within a cell of a sector edge).
    /// Returns (sector, rect, costs) of those built, and the work.
    fn build_sectors(&self, nav: &NavGrid, class: NavClass, h: &hpa::Hier, wanted: &BTreeSet<u32>) -> (Vec<(u32, hpa::Rect, Vec<u32>)>, u64) {
        let w = nav.width;
        let (sw, sh) = (w.div_ceil(hpa::SECTOR), nav.height.div_ceil(hpa::SECTOR));
        let neighbours = |s: u32| {
            let (sx, sz) = (s % sw, s / sw);
            [(sx > 0).then(|| s - 1), (sx + 1 < sw).then(|| s + 1), (sz > 0).then(|| s - sw), (sz + 1 < sh).then(|| s + sw)]
        };
        // The wanted sectors and their chains, with ranks.
        let mut todo: BTreeMap<u32, u32> = BTreeMap::new();
        for &s in wanted {
            let mut cur = s;
            let mut rank = self.rank(h, cur);
            while todo.insert(cur, rank).is_none() && rank != 0 && rank != u32::MAX {
                let Some((r, n)) = neighbours(cur).into_iter().flatten().map(|n| (self.rank(h, n), n)).filter(|&(r, _)| r < rank).min() else { break };
                if self.sectors.contains_key(&n) {
                    break;
                }
                (cur, rank) = (n, r);
            }
        }
        let mut order: Vec<(u32, u32)> = todo.into_iter().map(|(s, r)| (r, s)).collect();
        order.sort_unstable();
        let open = nav.open_fn(class);
        let mut scratch = hpa::Scratch::default();
        let mut new: BTreeMap<u32, (hpa::Rect, Vec<u32>)> = BTreeMap::new();
        let mut work = 0u64;
        let mut seeds: Vec<((u32, u32), u32)> = Vec::new();
        for (_, s) in order {
            let rect = h.sector_rect(s as usize);
            let (_, nodes) = h.sector_nodes(rect.x0, rect.z0);
            seeds.clear();
            seeds.extend(nodes.filter_map(|cell| Some(((cell % w, cell / w), *self.nodes.get(h.node_index(cell)?)?)).filter(|&(_, c)| c != u32::MAX)));
            if rect.contains(self.goal.0, self.goal.1) {
                seeds.push((self.goal, 0));
            }
            // Border cells next to a built neighbour: its cost plus the step
            // (straight 10, diagonal 14 without cutting a corner).
            let built_cost = |x: u32, z: u32| -> Option<u32> {
                let n = h.sector_index(x, z);
                let (r, costs) = new.get(&n).or_else(|| self.sectors.get(&n))?;
                let c = costs[((z - r.z0) * r.width() + x - r.x0) as usize];
                (c != u32::MAX).then_some(c)
            };
            let mut border = |x: u32, z: u32, ox: i32, oz: i32| {
                if !open(x, z) {
                    return;
                }
                let mut best = u32::MAX;
                for (dx, dz) in [(ox, oz), (ox + oz, oz + ox), (ox - oz, oz - ox)] {
                    let (nx, nz) = (x.wrapping_add_signed(dx), z.wrapping_add_signed(dz));
                    let diagonal = dx != 0 && dz != 0;
                    if !open(nx, nz) || (diagonal && (!open(nx, z) || !open(x, nz))) {
                        continue;
                    }
                    if let Some(c) = built_cost(nx, nz) {
                        best = best.min(c + if diagonal { 14 } else { 10 });
                    }
                }
                if best != u32::MAX {
                    seeds.push(((x, z), best));
                }
            };
            for x in rect.x0..rect.x1 {
                if rect.z0 > 0 {
                    border(x, rect.z0, 0, -1);
                }
                border(x, rect.z1 - 1, 0, 1);
            }
            for z in rect.z0..rect.z1 {
                if rect.x0 > 0 {
                    border(rect.x0, z, -1, 0);
                }
                border(rect.x1 - 1, z, 1, 0);
            }
            let mut costs = Vec::new();
            let settled = h.sector_costs(&open, rect.x0, rect.z0, &seeds, &mut scratch, &mut costs);
            work += settled as u64 * 8;
            new.insert(s, (rect, costs));
        }
        (new.into_iter().map(|(s, (r, c))| (s, r, c)).collect(), work)
    }

    /// Where a unit of `class` at `from` should steer: the farthest of the
    /// next few cells downhill that it can see. `None` if neither its cell
    /// nor a neighbour is in the field (it can't reach the goal, or the
    /// sector isn't built): it then searches as usual.
    pub fn next_point(&self, nav: &NavGrid, class: NavClass, from: FxVec3) -> Option<FxVec3> {
        let h = nav.hier_of(class)?;
        let w = nav.width;
        let (mut x, mut z) = nav.cell_for(class, from);
        if (x, z) == self.goal {
            return None;
        }
        // A unit on a cell outside the field (one its class can't stand on)
        // steps to any neighbour in it.
        let mut here = self.cost(h, w, x, z).unwrap_or(u32::MAX);
        let start = here;
        let mut steps: [(u32, u32); LOOKAHEAD] = [(0, 0); LOOKAHEAD];
        let mut n = 0;
        while n < LOOKAHEAD && here > 0 {
            let mut best: Option<(u32, u32, u32)> = None;
            for (dx, dz) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)] {
                let (nx, nz) = (x.wrapping_add_signed(dx), z.wrapping_add_signed(dz));
                if !nav.passable(class, nx, nz) || (dx != 0 && dz != 0 && (!nav.passable(class, nx, z) || !nav.passable(class, x, nz))) {
                    continue;
                }
                let Some(c) = self.cost(h, w, nx, nz) else { continue };
                // Lowest cost, then lowest cell index: the same on every machine.
                if c < here && best.is_none_or(|b| (c, nz * w + nx) < (b.0, b.2 * w + b.1)) {
                    best = Some((c, nx, nz));
                }
            }
            let Some((c, nx, nz)) = best else { break };
            (x, z, here) = (nx, nz, c);
            steps[n] = (x, z);
            n += 1;
        }
        let centre = |c: (u32, u32)| {
            let (x, z) = nav.point_of(class, c);
            FxVec3 { x, y: from.y, z }
        };
        // Straight for the goal, as far as the walk went, when that's in
        // sight and gets nearly as far downhill: the walk itself goes
        // diagonally until it lines up with the goal, then straight (8
        // neighbours), so a broad group sent to one point narrowed to one
        // file within a few cells instead of closing in gradually.
        if n > 0 && start != u32::MAX {
            let end = centre(steps[n - 1]);
            let goal = centre(self.goal);
            let len = |a: FxVec3, b: FxVec3| {
                let (dx, dz) = (b.x - a.x, b.z - a.z);
                sqrt(dx.saturating_mul(dx).saturating_add(dz.saturating_mul(dz)))
            };
            let (reach, left) = (len(from, end), len(from, goal));
            let p = if left <= reach || left == Fx::ZERO {
                goal
            } else {
                let t = reach / left;
                FxVec3 { x: from.x + (goal.x - from.x).saturating_mul(t), y: from.y, z: from.z + (goal.z - from.z).saturating_mul(t) }
            };
            let (px, pz) = nav.cell_for(class, p);
            if let Some(c) = self.cost(h, w, px, pz)
                && (start.saturating_sub(c) as u64) * 8 >= (start - here) as u64 * 7
                && c < start
                && nav.path_clear(class, from, &[p])
            {
                return Some(p);
            }
        }
        let chosen = (1..n).rev().map(|k| centre(steps[k])).find(|&p| nav.path_clear(class, from, &[p]));
        chosen.or_else(|| (n > 0).then(|| centre(steps[0])))
            // Nowhere downhill: not in the field (can't reach the goal).
            .filter(|_| n > 0)
    }
}

/// The fields in use, by (class, goal cell index).
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Flows {
    fields: BTreeMap<(u8, u32), Field>,
}

impl Flows {
    pub fn get(&self, class: NavClass, goal: (u32, u32), w: u32) -> Option<&Field> {
        self.fields.get(&(class.0, goal.1 * w + goal.0))
    }

    /// Readies the fields for this tick's users: `wants` holds (class, goal
    /// cell, the cell the unit stands in) per unit following a field. Builds
    /// missing or stale fields, then the sectors those units stand in, and
    /// drops fields nobody wants. Call after `NavGrid::refresh`. Returns the
    /// fields built and the work (`nav::Search::work` units), for profiling.
    pub fn prepare(&mut self, nav: &NavGrid, wants: &[(NavClass, (u32, u32), (u32, u32))]) -> (u64, u64) {
        use rayon::prelude::*;
        let w = nav.width;
        let keys: BTreeSet<(u8, u32)> = wants.iter().map(|(c, g, _)| (c.0, g.1 * w + g.0)).collect();
        // A field whose class's cells changed is rebuilt. One whose class
        // didn't change keeps its node costs (a rebuild would give the same)
        // but drops its sectors on any grid change, so the sectors it holds
        // are exactly those a rebuilt field would (only this tick's).
        self.fields.retain(|k, f| keys.contains(k) && f.class_version == nav.class_version(NavClass(k.0)));
        for f in self.fields.values_mut() {
            if f.version != nav.version {
                f.version = nav.version;
                f.sectors.clear();
            }
        }
        let missing: Vec<(u8, u32)> = keys.iter().copied().filter(|k| !self.fields.contains_key(k)).collect();
        let built: Vec<((u8, u32), Field, u64)> = missing
            .par_iter()
            .filter_map(|&(c, g)| {
                let _s = crate::prof_span!("flow field (worker)");
                let class = NavClass(c);
                let h = nav.hier_of(class)?;
                let goal = (g % w, g / w);
                let mut work = 0;
                let nodes = h.costs_to(&nav.open_fn(class), &mut hpa::Scratch::default(), goal, &mut work);
                Some(((c, g), Field { goal, version: nav.version, class_version: nav.class_version(class), nodes, sectors: BTreeMap::new() }, work))
            })
            .collect();
        let mut stats = (0u64, 0u64);
        for (k, f, work) in built {
            stats = (stats.0 + 1, stats.1 + work);
            self.fields.insert(k, f);
        }
        // Sectors units stand in that their field hasn't filled in yet, by
        // field.
        let mut need: BTreeMap<(u8, u32), BTreeSet<u32>> = BTreeMap::new();
        for &(class, g, (x, z)) in wants {
            let key = (class.0, g.1 * w + g.0);
            let (Some(f), Some(h)) = (self.fields.get(&key), nav.hier_of(class)) else { continue };
            let s = h.sector_index(x, z);
            if !f.sectors.contains_key(&s) {
                need.entry(key).or_default().insert(s);
            }
        }
        let need: Vec<((u8, u32), BTreeSet<u32>)> = need.into_iter().collect();
        let this = &*self;
        // Fields in parallel; each field's sectors serially, nearest the
        // goal first (each is seeded from the ones built before it).
        let built: Vec<((u8, u32), Vec<(u32, hpa::Rect, Vec<u32>)>, u64)> = need
            .par_iter()
            .filter_map(|(key, wanted)| {
                let _s = crate::prof_span!("flow sectors (worker)");
                let class = NavClass(key.0);
                let h = nav.hier_of(class)?;
                let f = this.fields.get(key)?;
                let (new, work) = f.build_sectors(nav, class, h, wanted);
                Some((*key, new, work))
            })
            .collect();
        for (key, new, work) in built {
            stats.1 += work;
            if let Some(f) = self.fields.get_mut(&key) {
                for (s, rect, costs) in new {
                    f.sectors.insert(s, (rect, costs));
                }
            }
        }
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::assets::scmap::Heightmap;
    use crate::engine::sim::terrain::Terrain;

    fn grid(n: u32, wall: bool) -> NavGrid {
        let mut samples = vec![0u16; ((n + 1) * (n + 1)) as usize];
        if wall {
            // A ridge at x = 50 from z = 0 to 100, open above.
            for z in 0..=100 {
                samples[(z * (n + 1) + 50) as usize] = 60 * 128;
            }
        }
        let t = Terrain::from_heightmap(&Heightmap { width: n, height: n, scale: 1.0 / 128.0, samples });
        let mut g = NavGrid::build(&t, &[false; 256]);
        g.refresh();
        g
    }

    /// Follows the field from `from` until it stops; returns the end and the steps.
    fn follow(g: &NavGrid, f: &mut Flows, class: NavClass, goal: (u32, u32), from: FxVec3) -> (FxVec3, usize) {
        let mut p = from;
        for step in 0..400 {
            f.prepare(g, &[(class, goal, g.cell_of(p))]);
            match f.get(class, goal, g.width).unwrap().next_point(g, class, p) {
                Some(next) => {
                    assert!(g.path_clear(class, p, &[next]), "steers only where it can go: {p:?} -> {next:?}");
                    p = next;
                }
                None => return (p, step),
            }
        }
        (p, 400)
    }

    #[test]
    fn units_flow_downhill_to_the_goal_round_walls() {
        let g = grid(128, true);
        let land = g.class_named("Vehicle1x1").unwrap();
        let goal = (100, 20);
        let mut f = Flows::default();
        let (end, steps) = follow(&g, &mut f, land, goal, FxVec3::from_f64(20.5, 0.0, 20.5));
        assert_eq!(g.cell_of(end), goal, "reached the goal ({steps} steps)");
        assert!(steps > 10, "went round the ridge, not through it");
    }

    #[test]
    fn open_ground_costs_are_true_distances_across_sector_borders() {
        let g = grid(128, false);
        let land = g.class_named("Vehicle1x1").unwrap();
        let goal = (110, 40);
        let mut f = Flows::default();
        f.prepare(&g, &[(land, goal, (20, 50))]);
        let field = f.get(land, goal, g.width).unwrap();
        let h = g.hier_of(land).unwrap();
        // Octile distance: 10 per straight step, 14 per diagonal.
        let octile = |x: u32, z: u32| {
            let (dx, dz) = (x.abs_diff(goal.0), z.abs_diff(goal.1));
            10 * dx.max(dz) + 4 * dx.min(dz)
        };
        for (x, z) in [(20, 50), (16, 48), (31, 33), (5, 60)] {
            assert_eq!(field.cost(h, g.width, x, z), Some(octile(x, z)), "({x}, {z}), sectors {:?}", field.sectors.keys());
        }
    }

    #[test]
    fn units_head_straight_for_the_goal_on_open_ground() {
        let g = grid(128, false);
        let land = g.class_named("Vehicle1x1").unwrap();
        let goal = (110, 40);
        let mut f = Flows::default();
        for from in [FxVec3::from_f64(20.5, 0.0, 60.5), FxVec3::from_f64(20.5, 0.0, 30.5)] {
            f.prepare(&g, &[(land, goal, g.cell_of(from))]);
            let p = f.get(land, goal, g.width).unwrap().next_point(&g, land, from).unwrap();
            // The steer point lies on the line to the goal (not the
            // diagonal an 8-neighbour walk takes first).
            let (gx, gz) = (110.5 - from.x.to_num::<f64>(), 40.5 - from.z.to_num::<f64>());
            let (px, pz) = (p.x.to_num::<f64>() - from.x.to_num::<f64>(), p.z.to_num::<f64>() - from.z.to_num::<f64>());
            let off = (gx * pz - gz * px).abs() / (gx * gx + gz * gz).sqrt();
            assert!(off < 0.1 && px > 4.0, "{from:?} steers for {p:?}");
        }
    }

    #[test]
    fn a_field_is_shared_and_dropped_when_unused() {
        let g = grid(64, false);
        let land = g.class_named("Vehicle1x1").unwrap();
        let mut f = Flows::default();
        let (built, _) = f.prepare(&g, &[(land, (60, 60), (2, 2)), (land, (60, 60), (40, 2))]);
        assert_eq!(built, 1, "one field for both");
        // The two sectors they stand in, and downstream of them the goal's
        // (sectors 0 and 1 of the 2 x 2, then 3).
        let sectors: Vec<u32> = f.fields.values().next().unwrap().sectors.keys().copied().collect();
        assert_eq!(sectors, [0, 1, 3]);
        f.prepare(&g, &[]);
        assert!(f.fields.is_empty());
    }
}
