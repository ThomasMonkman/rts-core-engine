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
//! Fields live while some unit uses them and follow their class's grid:
//! only what a change can reach is redone (`Flows::prepare`), to exactly
//! what a field built afresh would hold. Everything is integer and built in
//! key order (fields' node costs in parallel; sectors in parallel too, each
//! once the sectors it is seeded from are done; merged by key), so steering
//! is the same on every machine.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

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
    /// Its class's grid version (`NavGrid::class_version`) when last
    /// brought up to date.
    class_version: u32,
    /// The class's graph version (`Hier::ver`) its node costs are for, and
    /// that graph's node numbering (to carry them over to a later one).
    graph: u64,
    #[serde(skip)]
    layout: Option<Arc<hpa::Layout>>,
    /// Cost to the goal of each graph node (by `Hier::node_index`;
    /// `u32::MAX`: it can't reach the goal).
    nodes: Vec<u32>,
    /// Per sector (index) built so far.
    sectors: BTreeMap<u32, Built>,
}

/// A sector's per-cell costs, and what they were built from.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct Built {
    rect: hpa::Rect,
    /// Row-major in `rect` (`u32::MAX`: can't reach the goal).
    costs: Vec<u32>,
    /// The in-sector Dijkstra's seeds (`Field::seeds`).
    seeds: Vec<((u32, u32), u32)>,
    /// The graph version (`Hier::ver`) its open cells were read at.
    cells: u64,
}

thread_local! {
    /// Each thread's search buffers for sector builds and node costs.
    static SCRATCH: std::cell::RefCell<hpa::Scratch> = std::cell::RefCell::new(hpa::Scratch::default());
}

/// Fewer sector builds than this run serially (rayon wake-up, ~100 µs,
/// against a few tens of µs a sector).
const PARALLEL_MIN_SECTORS: usize = 4;

/// The 8 sectors round sector `s` of a `sw` x `sh` grid of them.
fn around(s: u32, sw: u32, sh: u32) -> impl Iterator<Item = u32> {
    let (sx, sz) = ((s % sw) as i64, (s / sw) as i64);
    [(-1i64, -1i64), (0, -1), (1, -1), (-1, 0), (1, 0), (-1, 1), (0, 1), (1, 1)]
        .into_iter()
        .map(move |(dx, dz)| (sx + dx, sz + dz))
        .filter(move |&(x, z)| x >= 0 && z >= 0 && x < sw as i64 && z < sh as i64)
        .map(move |(x, z)| (z * sw as i64 + x) as u32)
}

impl Field {
    fn cost(&self, h: &hpa::Hier, w: u32, x: u32, z: u32) -> Option<u32> {
        let s = h.sector_index(x, z);
        let c = match self.sectors.get(&s) {
            Some(b) => b.costs[((z - b.rect.z0) * b.rect.width() + x - b.rect.x0) as usize],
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

    /// The sectors to fill in for the `wanted` ones (none built yet): each
    /// and the chain of sectors downstream of it (its lowest-ranked
    /// neighbour, then that one's, until one built or the goal's), in build
    /// order: nearest the goal first (by rank, then index).
    fn plan(&self, nav: &NavGrid, h: &hpa::Hier, wanted: &BTreeSet<u32>) -> Vec<u32> {
        let (sw, sh) = (nav.width.div_ceil(hpa::SECTOR), nav.height.div_ceil(hpa::SECTOR));
        let neighbours = |s: u32| {
            let (sx, sz) = (s % sw, s / sw);
            [(sx > 0).then(|| s - 1), (sx + 1 < sw).then(|| s + 1), (sz > 0).then(|| s - sw), (sz + 1 < sh).then(|| s + sw)]
        };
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
        order.into_iter().map(|(_, s)| s).collect()
    }

    /// The seeds of sector `s`'s in-sector Dijkstra, into `out`: its nodes'
    /// costs, the goal, and every border cell next to a sector built before
    /// it (`built`: that sector's costs), at that cell's cost plus the step.
    /// Seeded with its portal nodes alone, a long open border has a node
    /// only at each end, so every unit in the sector walked downhill to a
    /// sector corner: a whole army crossing open ground went single file
    /// down the sector edges (on Emerald Crater three quarters of a lane's
    /// units were within a cell of a sector edge). The sector's costs
    /// depend on nothing else but its own open cells.
    fn seeds<'a>(&self, nav: &NavGrid, class: NavClass, h: &hpa::Hier, s: u32, built: impl Fn(u32) -> Option<&'a [u32]>, out: &mut Vec<((u32, u32), u32)>) {
        let w = nav.width;
        let open = nav.open_fn(class);
        let rect = h.sector_rect(s as usize);
        let (_, nodes) = h.sector_nodes(rect.x0, rect.z0);
        out.clear();
        out.extend(nodes.filter_map(|cell| Some(((cell % w, cell / w), *self.nodes.get(h.node_index(cell)?)?)).filter(|&(_, c)| c != u32::MAX)));
        if rect.contains(self.goal.0, self.goal.1) {
            out.push((self.goal, 0));
        }
        // Border cells next to a built neighbour: its cost plus the step
        // (straight 10, diagonal 14 without cutting a corner).
        let built_cost = |x: u32, z: u32| -> Option<u32> {
            let n = h.sector_index(x, z);
            let costs = built(n)?;
            let r = h.sector_rect(n as usize);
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
                out.push(((x, z), best));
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
    }

    /// Brings the node costs up to `h`'s graph: repaired from the sectors
    /// that changed when it can, else a whole search. Returns the work.
    fn update_nodes(&mut self, nav: &NavGrid, class: NavClass, h: &hpa::Hier) -> u64 {
        let _s = crate::prof_span!("flow field (worker)");
        let open = nav.open_fn(class);
        let mut work = 0;
        // (Node costs are built in place, or in the thread's buffer and
        // swapped in: no allocation once the buffers have grown.)
        SCRATCH.with_borrow_mut(|scratch| {
            let repaired = self.layout.as_deref().is_some_and(|l| h.repair_costs_to(&open, scratch, self.goal, l, &mut self.nodes, self.graph, &mut work));
            if !repaired {
                h.costs_to(&open, scratch, self.goal, &mut self.nodes, &mut work);
            }
        });
        self.graph = h.ver();
        self.layout = Some(h.layout());
        self.class_version = nav.class_version(class);
        work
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

/// One field's sectors to build this tick.
struct Plan<'a> {
    field: &'a Field,
    class: NavClass,
    h: &'a hpa::Hier,
    /// Sectors it held before a grid change, whose costs a sector whose
    /// inputs are the same takes over.
    old: Option<&'a BTreeMap<u32, Built>>,
    /// Sector -> its job (the plan's jobs are consecutive, in build order).
    jobs: BTreeMap<u32, usize>,
}

/// One sector to build: it waits for the sectors round it built before it.
struct Job {
    plan: usize,
    sector: u32,
    /// Jobs waiting on this one.
    next: Vec<usize>,
    /// Longest chain of jobs from this one (it and those waiting on it):
    /// the longest start first.
    depth: u32,
}

/// A built sector: its costs (`None`: the old ones still hold), seeds and work.
struct Out {
    costs: Option<Vec<u32>>,
    seeds: Vec<((u32, u32), u32)>,
    work: u64,
}

/// The sector builds of one tick, across every field.
struct Builds<'a> {
    nav: &'a NavGrid,
    plans: Vec<Plan<'a>>,
    jobs: Vec<Job>,
    /// Jobs each is still waiting for.
    left: Vec<std::sync::atomic::AtomicU32>,
    done: Vec<std::sync::OnceLock<Out>>,
}

impl Builds<'_> {
    /// Job `j`'s costs (once done).
    fn costs(&self, j: usize) -> Option<&[u32]> {
        let out = self.done[j].get()?;
        match &out.costs {
            Some(c) => Some(c),
            None => {
                let p = &self.plans[self.jobs[j].plan];
                p.old.and_then(|o| o.get(&self.jobs[j].sector)).map(|b| &b.costs[..])
            }
        }
    }

    /// Builds sector job `j`, whose earlier neighbours are done: seeded from
    /// them and the sectors the field already holds, or the old costs when
    /// their inputs (seeds, open cells) are the same.
    fn run(&self, j: usize) -> Out {
        let _s = crate::prof_span!("flow sectors (worker)");
        let job = &self.jobs[j];
        let p = &self.plans[job.plan];
        let s = job.sector;
        let built = |n: u32| match p.jobs.get(&n) {
            Some(&k) => (k < j).then(|| self.costs(k)).flatten(),
            None => p.field.sectors.get(&n).map(|b| &b.costs[..]),
        };
        let mut seeds = Vec::new();
        p.field.seeds(self.nav, p.class, p.h, s, built, &mut seeds);
        if let Some(b) = p.old.and_then(|o| o.get(&s))
            && b.seeds == seeds
            && p.h.cells_ver(s) <= b.cells
        {
            return Out { costs: None, seeds, work: 0 };
        }
        let rect = p.h.sector_rect(s as usize);
        let open = self.nav.open_fn(p.class);
        let mut costs = Vec::new();
        let settled = SCRATCH.with_borrow_mut(|scratch| p.h.sector_costs(&open, rect.x0, rect.z0, &seeds, scratch, &mut costs));
        Out { costs: Some(costs), seeds, work: settled as u64 * 8 }
    }

    /// Runs job `j`, then those it was the last wait of (one on this thread,
    /// the rest spawned).
    fn exec<'s>(&'s self, mut j: usize, scope: &rayon::ScopeFifo<'s>) {
        use std::sync::atomic::Ordering;
        loop {
            let out = self.run(j);
            let _ = self.done[j].set(out);
            let mut ready: Vec<usize> = self.jobs[j].next.iter().copied().filter(|&k| self.left[k].fetch_sub(1, Ordering::AcqRel) == 1).collect();
            ready.sort_unstable_by_key(|&k| std::cmp::Reverse(self.jobs[k].depth));
            let Some((&first, rest)) = ready.split_first() else { return };
            for &k in rest {
                scope.spawn_fifo(move |sc| self.exec(k, sc));
            }
            j = first;
        }
    }
}

impl Flows {
    pub fn get(&self, class: NavClass, goal: (u32, u32), w: u32) -> Option<&Field> {
        self.fields.get(&(class.0, goal.1 * w + goal.0))
    }

    /// Readies the fields for this tick's users: `wants` holds (class, goal
    /// cell, the cell the unit stands in) per unit following a field. Builds
    /// missing fields, brings stale ones up to date, then builds the sectors
    /// those units stand in, and drops fields nobody wants. Call after
    /// `NavGrid::refresh`. Returns the fields built or updated and the work
    /// (`nav::Search::work` units), for profiling.
    ///
    /// Everything is as a field built afresh would be, only less of it is
    /// redone:
    /// - node costs follow the class's graph (`Hier::ver`): a change to
    ///   cells elsewhere, or one that leaves the graph as it was, keeps them;
    ///   when it did change they're repaired from the sectors that changed
    ///   (`Hier::repair_costs_to`).
    /// - on any grid change a field's sectors are rebuilt as afresh (only
    ///   this tick's, in the same order), but a sector whose seeds and open
    ///   cells are what they were keeps its costs: they are all its
    ///   Dijkstra reads.
    pub fn prepare(&mut self, nav: &NavGrid, wants: &[(NavClass, (u32, u32), (u32, u32))]) -> (u64, u64) {
        use rayon::prelude::*;
        let w = nav.width;
        let keys: BTreeSet<(u8, u32)> = wants.iter().map(|(c, g, _)| (c.0, g.1 * w + g.0)).collect();
        // (A class whose graph isn't up to date keeps its fields only while
        // its cells are unchanged.)
        self.fields.retain(|k, f| keys.contains(k) && (nav.hier_of(NavClass(k.0)).is_some() || f.class_version == nav.class_version(NavClass(k.0))));
        for &(c, g) in &keys {
            if !self.fields.contains_key(&(c, g)) && nav.hier_of(NavClass(c)).is_some() {
                let field = Field { goal: (g % w, g / w), version: nav.version, class_version: 0, graph: 0, layout: None, nodes: Vec::new(), sectors: BTreeMap::new() };
                self.fields.insert((c, g), field);
            }
        }
        // Node costs, in parallel (whole searches first).
        let mut stale: Vec<(&(u8, u32), &mut Field)> =
            self.fields.iter_mut().filter(|(k, f)| f.layout.is_none() || nav.hier_of(NavClass(k.0)).is_some_and(|h| h.ver() != f.graph)).collect();
        stale.sort_by_key(|(k, f)| (f.layout.is_some(), **k));
        let update = |(k, f): &mut (&(u8, u32), &mut Field)| {
            let class = NavClass(k.0);
            nav.hier_of(class).map_or(0, |h| f.update_nodes(nav, class, h))
        };
        let work: u64 = if stale.len() > 1 { stale.par_iter_mut().with_max_len(1).map(update).sum() } else { stale.iter_mut().map(update).sum() };
        let mut stats = (stale.len() as u64, work);
        // A grid change: sectors as afresh (the old ones kept aside).
        let mut old: BTreeMap<(u8, u32), BTreeMap<u32, Built>> = BTreeMap::new();
        for (k, f) in self.fields.iter_mut() {
            if f.version != nav.version {
                f.version = nav.version;
                if !f.sectors.is_empty() {
                    old.insert(*k, std::mem::take(&mut f.sectors));
                }
            }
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
        // Each field's sectors in build order, each waiting only for the
        // sectors round it built before it (the only ones its seeds read):
        // so every sector, whichever thread builds it, is what building
        // them one by one gives, and fields' chains interleave.
        let (sw, sh) = (w.div_ceil(hpa::SECTOR), nav.height.div_ceil(hpa::SECTOR));
        let mut plans: Vec<Plan> = Vec::with_capacity(need.len());
        let mut jobs: Vec<Job> = Vec::new();
        let mut waits: Vec<u32> = Vec::new();
        let mut keys_of: Vec<(u8, u32)> = Vec::with_capacity(need.len());
        for (key, wanted) in &need {
            let class = NavClass(key.0);
            let (Some(field), Some(h)) = (self.fields.get(key), nav.hier_of(class)) else { continue };
            let mut plan = Plan { field, class, h, old: old.get(key), jobs: BTreeMap::new() };
            for s in field.plan(nav, h, wanted) {
                let j = jobs.len();
                let mut n = 0;
                for a in around(s, sw, sh) {
                    if let Some(&k) = plan.jobs.get(&a) {
                        jobs[k].next.push(j);
                        n += 1;
                    }
                }
                plan.jobs.insert(s, j);
                jobs.push(Job { plan: plans.len(), sector: s, next: Vec::new(), depth: 1 });
                waits.push(n);
            }
            plans.push(plan);
            keys_of.push(*key);
        }
        for j in (0..jobs.len()).rev() {
            jobs[j].depth = 1 + jobs[j].next.iter().map(|&k| jobs[k].depth).max().unwrap_or(0);
        }
        let builds = Builds {
            nav,
            plans,
            left: waits.iter().map(|&n| std::sync::atomic::AtomicU32::new(n)).collect(),
            done: (0..jobs.len()).map(|_| std::sync::OnceLock::new()).collect(),
            jobs,
        };
        if builds.jobs.len() < PARALLEL_MIN_SECTORS {
            // (In order: a job's waits come before it.)
            for j in 0..builds.jobs.len() {
                let out = builds.run(j);
                let _ = builds.done[j].set(out);
            }
        } else {
            let mut roots: Vec<usize> = (0..builds.jobs.len()).filter(|&j| waits[j] == 0).collect();
            roots.sort_by_key(|&j| (std::cmp::Reverse(builds.jobs[j].depth), j));
            let b = &builds;
            rayon::scope_fifo(|sc| {
                for &j in &roots {
                    sc.spawn_fifo(move |sc| b.exec(j, sc));
                }
            });
        }
        let Builds { jobs, done, .. } = builds;
        let mut done = done.into_iter();
        for (p, key) in keys_of.iter().enumerate() {
            let mut olds = old.remove(key);
            let f = self.fields.get_mut(key).expect("planned");
            let h = nav.hier_of(NavClass(key.0)).expect("planned");
            for job in jobs.iter().filter(|j| j.plan == p) {
                let out = done.next().and_then(|d| d.into_inner()).expect("every job ran");
                stats.1 += out.work;
                let costs = match out.costs {
                    Some(c) => c,
                    None => olds.as_mut().and_then(|o| o.remove(&job.sector)).expect("kept").costs,
                };
                f.sectors.insert(job.sector, Built { rect: h.sector_rect(job.sector as usize), costs, seeds: out.seeds, cells: h.ver() });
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

    /// Two fields' contents are equal (node costs, sectors and their costs).
    fn same(a: &Flows, b: &Flows) -> Result<(), String> {
        let keys = |f: &Flows| f.fields.keys().copied().collect::<Vec<_>>();
        if keys(a) != keys(b) {
            return Err(format!("fields {:?} vs {:?}", keys(a), keys(b)));
        }
        for (k, fa) in &a.fields {
            let fb = &b.fields[k];
            if fa.nodes != fb.nodes {
                return Err(format!("field {k:?}: node costs differ"));
            }
            let (sa, sb): (Vec<u32>, Vec<u32>) = (fa.sectors.keys().copied().collect(), fb.sectors.keys().copied().collect());
            if sa != sb {
                return Err(format!("field {k:?}: sectors {sa:?} vs {sb:?}"));
            }
            for (s, x) in &fa.sectors {
                if x.costs != fb.sectors[s].costs {
                    return Err(format!("field {k:?}: sector {s} costs differ"));
                }
            }
        }
        Ok(())
    }

    /// A field kept up to date through grid changes (structures placed and
    /// destroyed, units moving, ticks without changes in between) holds
    /// exactly what one built afresh after each change does, while most of
    /// its node costs and sectors are carried over rather than redone.
    #[test]
    fn fields_kept_up_to_date_match_fields_built_afresh() {
        let mut g = grid(192, true);
        let land = g.class_named("Vehicle1x1").unwrap();
        let mut rng = crate::engine::sim::rng::SimRng::new(9);
        let mut r = |n: u32| (rng.next_u64() % n as u64) as u32;
        let goals = [(150u32, 20u32), (10, 170), (180, 180), (96, 100)];
        let mut units: Vec<((u32, u32), (u32, u32))> = (0..40).map(|k| (goals[k % goals.len()], (r(192), r(192)))).collect();
        let mut placed: Vec<(u32, u32, u32, u32)> = Vec::new();
        let mut inc = Flows::default();
        let (mut kept, mut total) = (0usize, 0usize);
        for round in 0..80 {
            // Units walk a little; one sometimes switches goal.
            for u in units.iter_mut() {
                u.1 = ((u.1.0 + r(5)).saturating_sub(2).min(191), (u.1.1 + r(5)).saturating_sub(2).min(191));
                if r(20) == 0 {
                    u.0 = goals[r(goals.len() as u32) as usize];
                }
            }
            let wants: Vec<_> = units.iter().filter(|u| g.passable(land, u.1.0, u.1.1)).map(|&(gl, at)| (land, gl, at)).collect();
            if round % 4 == 3 {
                // A tick without a grid change: sectors accumulate.
                inc.prepare(&g, &wants);
                continue;
            }
            // A structure placed (mostly) or destroyed.
            if !placed.is_empty() && r(3) == 0 {
                let (x0, z0, x1, z1) = placed.swap_remove(r(placed.len() as u32) as usize);
                g.block_rect(Fx::from_num(x0), Fx::from_num(z0), Fx::from_num(x1), Fx::from_num(z1), false);
            } else {
                let (x0, z0) = (r(186), r(186));
                let (x1, z1) = (x0 + 1 + r(5), z0 + 1 + r(5));
                g.block_rect(Fx::from_num(x0), Fx::from_num(z0), Fx::from_num(x1), Fx::from_num(z1), true);
                placed.push((x0, z0, x1, z1));
            }
            g.refresh();
            let before: BTreeMap<(u8, u32), BTreeMap<u32, Vec<u32>>> =
                inc.fields.iter().map(|(k, f)| (*k, f.sectors.iter().map(|(s, b)| (*s, b.costs.clone())).collect())).collect();
            inc.prepare(&g, &wants);
            let mut fresh = Flows::default();
            fresh.prepare(&g, &wants);
            if let Err(e) = same(&inc, &fresh) {
                panic!("round {round}: {e}");
            }
            for (k, f) in &inc.fields {
                for (s, b) in &f.sectors {
                    total += 1;
                    kept += before.get(k).and_then(|m| m.get(s)).is_some_and(|c| *c == b.costs) as usize;
                }
            }
        }
        assert!(kept * 2 > total, "most sectors carried over ({kept} of {total})");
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
