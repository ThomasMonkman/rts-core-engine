//! AI threat map (moho's "IMAP"): per-army threat summed over square map
//! cells, queried by AI brains (`GetHighestThreatPosition`,
//! `GetThreatAtPosition`, ...).
//!
//! Cell size follows the map like moho's (FAF's `IMAPConfiguration` mirrors
//! it): 32 world units up to 10 km maps, 64 at 20 km, 128 at 40 km, 256
//! beyond. Each unit carries a threat value per [`ThreatType`], computed once
//! at spawn from its blueprint (`Defense.*ThreatLevel`) and categories.
//!
//! The map changes only on moho's 30-tick update grid ([`UPDATE_TICKS`],
//! `api::threat::tick`); queries in between read the last update. Each brain
//! sees other armies' threat only as far as it knows their units (`knows` in
//! [`ThreatMap::update`]): allies exactly, enemies detected now, structures
//! it has seen, and what it remembers of units it has lost sight of
//! (moho's recon blips outlive sight): a mobile unit's threat where it was
//! last detected, whole for [`MEMORY_HOLD_TICKS`] then fading over 50
//! updates, also once it is dead; a structure's for good, also once
//! destroyed out of sight. Its own army's threat is exact.
//!
//! Each jammer fake a brain believes in (on its radar, not known fake:
//! `sim::vision::Fake`) adds its jammer's whole threat at the fake's spot
//! (probe_intel_jam). Once it goes (a jammer reset) it is remembered there,
//! whole while the jammer lives, the last two sets that went only, then as
//! a lost unit (probe_re_jam).
//!
//! Script-assigned threat (`AssignThreatAtPosition`) counts from the next
//! update and loses `decay` x its amount per update while positive;
//! negative amounts never fade and subtract from the cell's unit threat.
//!
//! From dev/probes `probe_ai_threat` / `probe_ai_find` (FAF's game), not the
//! binary: the update grid, memory timings and assigned decay. Inferred:
//! which categories feed each type and that `restriction` doesn't change the
//! intel rule (it's ignored).

use crate::engine::sim::entity::{Entity, EntityId, EntityKind, EntityWorld};
use crate::engine::sim::math::{Fx, FxVec3};

/// Moho `BrainThreatType`, in its declared order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum ThreatType {
    Overall,
    OverallNotAssigned,
    StructuresNotMex,
    Structures,
    Naval,
    Air,
    Land,
    Experimental,
    Commander,
    Artillery,
    AntiAir,
    AntiSurface,
    AntiSub,
    Economy,
    Unknown,
}

pub const THREAT_TYPES: usize = 15;

impl ThreatType {
    pub const ALL: [ThreatType; THREAT_TYPES] = [
        ThreatType::Overall,
        ThreatType::OverallNotAssigned,
        ThreatType::StructuresNotMex,
        ThreatType::Structures,
        ThreatType::Naval,
        ThreatType::Air,
        ThreatType::Land,
        ThreatType::Experimental,
        ThreatType::Commander,
        ThreatType::Artillery,
        ThreatType::AntiAir,
        ThreatType::AntiSurface,
        ThreatType::AntiSub,
        ThreatType::Economy,
        ThreatType::Unknown,
    ];

    /// The type a script names, ignoring case: moho's is the reflected enum
    /// `EThreatType` (`THREATTYPE_*`, FA's exe 0xa80e00), read the way gpg
    /// reads any enum, `_stricmp` (gpgcore.dll `REnumType::GetEnumValue`
    /// 0x100153f0). LOUD's bomber AI asks for 'LAND'.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|t| t.name().eq_ignore_ascii_case(s))
    }

    pub fn name(self) -> &'static str {
        match self {
            ThreatType::Overall => "Overall",
            ThreatType::OverallNotAssigned => "OverallNotAssigned",
            ThreatType::StructuresNotMex => "StructuresNotMex",
            ThreatType::Structures => "Structures",
            ThreatType::Naval => "Naval",
            ThreatType::Air => "Air",
            ThreatType::Land => "Land",
            ThreatType::Experimental => "Experimental",
            ThreatType::Commander => "Commander",
            ThreatType::Artillery => "Artillery",
            ThreatType::AntiAir => "AntiAir",
            ThreatType::AntiSurface => "AntiSurface",
            ThreatType::AntiSub => "AntiSub",
            ThreatType::Economy => "Economy",
            ThreatType::Unknown => "Unknown",
        }
    }
}

/// A unit's threat per type.
pub type ThreatLevels = [Fx; THREAT_TYPES];

/// What a unit is, for the category-based threat types.
#[derive(Clone, Copy, Debug, Default)]
pub struct ThreatKinds {
    pub structure: bool,
    pub mass_extraction: bool,
    pub naval: bool,
    pub air: bool,
    pub land: bool,
    pub experimental: bool,
    pub commander: bool,
    pub artillery: bool,
}

/// A unit's threat from its blueprint `Defense` levels and categories:
/// the anti-* and economy types take their own level; overall and every
/// category type the unit belongs to take the sum of all levels.
pub fn unit_threat(air: Fx, surface: Fx, sub: Fx, economy: Fx, k: ThreatKinds) -> ThreatLevels {
    let total = air + surface + sub + economy;
    let mut t = [Fx::ZERO; THREAT_TYPES];
    let mut set = |ty: ThreatType, v: Fx| t[ty as usize] = v;
    set(ThreatType::Overall, total);
    set(ThreatType::OverallNotAssigned, total);
    set(ThreatType::AntiAir, air);
    set(ThreatType::AntiSurface, surface);
    set(ThreatType::AntiSub, sub);
    set(ThreatType::Economy, economy);
    let mut member = |ty: ThreatType, yes: bool| {
        if yes {
            t[ty as usize] = total;
        }
    };
    member(ThreatType::Structures, k.structure);
    member(ThreatType::StructuresNotMex, k.structure && !k.mass_extraction);
    member(ThreatType::Naval, k.naval);
    member(ThreatType::Air, k.air);
    member(ThreatType::Land, k.land);
    member(ThreatType::Experimental, k.experimental);
    member(ThreatType::Commander, k.commander);
    member(ThreatType::Artillery, k.artillery);
    t
}

/// Threat a brain placed by script (`AssignThreatAtPosition`), one entry
/// per (cell, type): a second assignment there adds to `value` and keeps the
/// first one's `step` (dev/probes probe_ai_threat: 70 + 30 at 0.1 went on
/// losing 10 per update).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Assigned {
    cell: u32,
    ty: ThreatType,
    value: Fx,
    /// Lost per map update while the value is positive: the first
    /// assignment's amount x its decay fraction.
    step: Fx,
}

/// What a brain knows of one unit of another army at a map update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Knowledge {
    /// An allied unit: its threat counts exactly, never remembered.
    Exact,
    /// Detected now (any intel).
    Detected,
    /// A structure seen before, not detected now.
    SeenStructure,
    /// Neither: only what the brain remembers of it counts.
    Unknown,
}

/// A brain's memory of an enemy unit (moho keeps the unit's recon blip after
/// sight is lost): its threat where it was last known.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Memory {
    army: u32,
    cell: u32,
    threat: ThreatLevels,
    /// The last map update that detected it (none: a structure seen only
    /// between updates).
    seen: Option<u64>,
    /// Structures are remembered undecayed.
    structure: bool,
    /// For a jammer fake that went: its jammer (the threat is the
    /// jammer's; it's held whole while the jammer lives).
    #[serde(default)]
    jammer: Option<crate::engine::sim::entity::EntityId>,
}

/// Ticks between threat map updates: moho's map changes only on a 30-tick
/// grid (dev/probes probe_ai_threat: a unit placed at +45 counts from +60,
/// an assignment at +305 from +330).
pub const UPDATE_TICKS: u64 = 30;
/// A mobile unit's remembered threat stays whole for this long after the
/// last update that detected it, then loses a fiftieth of itself per update
/// (probe_ai_threat / probe_ai_find: sight lost at +85 and at +75, last
/// detected at the +60 update both times, first loss at +360; the ACU's 45
/// then reads 44.1, 43.2 ... 36.9 at +600, the Fatboy's 993.36 973.49,
/// 953.62). Structures seen keep their threat until seen gone.
pub const MEMORY_HOLD_TICKS: u64 = 300;
pub const MEMORY_DECAY_STEPS: u64 = 50;

/// One remembered unit in a brain's [`Memories`].
#[derive(Clone, Copy, Debug)]
struct Entry {
    id: u32,
    m: Memory,
    /// This update only: counted live (a unit known now) / a fake believed
    /// now, or forgotten (dropped at the end of the update).
    counted: bool,
    believed: bool,
    dead: bool,
}

impl Entry {
    fn new(id: u32, m: Memory) -> Self {
        Self { id, m, counted: false, believed: false, dead: false }
    }
}

/// A brain's memory, in unit id order: a sorted list walked alongside the
/// (id-ordered) units, so an update touches each entry once in place and
/// inserts only the units it hadn't remembered. Saved as the id -> memory
/// map it stands for (the format a `BTreeMap` had).
#[derive(Clone, Debug, Default)]
struct Memories(Vec<Entry>);

impl Memories {
    fn find(&self, id: u32) -> Result<usize, usize> {
        self.0.binary_search_by_key(&id, |e| e.id)
    }
}

impl serde::Serialize for Memories {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let live = || self.0.iter().filter(|e| !e.dead);
        let mut map = s.serialize_map(Some(live().count()))?;
        for e in live() {
            map.serialize_entry(&e.id, &e.m)?;
        }
        map.end()
    }
}

impl<'de> serde::Deserialize<'de> for Memories {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let map = <std::collections::BTreeMap<u32, Memory>>::deserialize(d)?;
        Ok(Self(map.into_iter().map(|(id, m)| Entry::new(id, m)).collect()))
    }
}

/// How a map update learns what each brain knows of a unit of another army:
/// [`Intel::unit`] once per unit (whatever every brain's answer needs:
/// which armies detect it, ...), then [`Intel::knows`] per brain from that.
/// Any `Fn(brain, unit) -> Knowledge` is one (with nothing shared).
pub trait Intel: Sync {
    type Unit: Copy + Send + Sync;
    fn unit(&self, e: &Entity) -> Self::Unit;
    /// What `brain` knows of `e`, a unit of army `owner`.
    fn knows(&self, brain: u32, owner: u32, e: &Entity, unit: Self::Unit) -> Knowledge;
}

impl<F: Fn(u32, &Entity) -> Knowledge + Sync + ?Sized> Intel for F {
    type Unit = ();
    fn unit(&self, _: &Entity) {}
    fn knows(&self, brain: u32, _: u32, e: &Entity, _: ()) -> Knowledge {
        self(brain, e)
    }
}

/// A live unit at a map update, with what every brain shares about it.
/// (Its own copy of what each brain reads, so the brains' walks don't
/// chase every entity.)
struct Row<'a, U> {
    e: &'a Entity,
    id: u32,
    army: u32,
    cell: u32,
    threat: ThreatLevels,
    /// Counts as a structure for memory (structure threat).
    structure: bool,
    intel: U,
}

/// A jammer fake as [`ThreatMap::update_with_fakes`] takes it: (brain,
/// fake, jammer, at, believed).
pub type FakeIntel = (u32, EntityId, EntityId, FxVec3, bool);

const NO_THREAT: ThreatLevels = [Fx::ZERO; THREAT_TYPES];

/// Units from which the per-unit pass runs in parallel.
const PARALLEL_MIN: usize = 1024;

/// [`add`] into `grids[army]`, noting the cell in `touched` (flat
/// `army * n + cell`) when it was clear: every non-zero cell is listed, so
/// the next update clears only those.
fn add_noted(grids: &mut Vec<Vec<ThreatLevels>>, touched: &mut Vec<usize>, n: usize, army: u32, index: usize, threat: &ThreatLevels) {
    let grid = grid_of(grids, army, n);
    if grid[index] == NO_THREAT {
        touched.push(army as usize * n + index);
    }
    add(grid, index, threat);
}

/// Clears what the last update wrote to `grids`: the listed cells, or
/// (nothing listed: a new or loaded map) every cell.
fn clear_noted(grids: &mut [Vec<ThreatLevels>], touched: &mut Option<Vec<usize>>, n: usize) {
    match touched {
        Some(list) => {
            for &f in list.iter() {
                grids[f / n][f % n] = NO_THREAT;
            }
            list.clear();
        }
        None => {
            for grid in grids.iter_mut() {
                grid.fill(NO_THREAT);
            }
            *touched = Some(Vec::new());
        }
    }
}

impl Memory {
    /// Fiftieths of its threat still remembered at update `now`; none once
    /// it has all decayed.
    fn left(&self, now: u64) -> Option<Fx> {
        let steps = match self.seen {
            Some(seen) if !self.structure && now >= seen + MEMORY_HOLD_TICKS => (now - seen - MEMORY_HOLD_TICKS) / UPDATE_TICKS + 1,
            _ => 0,
        };
        (steps < MEMORY_DECAY_STEPS).then(|| Fx::from_num(MEMORY_DECAY_STEPS - steps))
    }
}

/// `grids[army]`, made (zeroed, `n` cells) if missing.
fn grid_of(grids: &mut Vec<Vec<ThreatLevels>>, army: u32, n: usize) -> &mut Vec<ThreatLevels> {
    let army = army as usize;
    if grids.len() <= army {
        grids.resize_with(army + 1, Vec::new);
    }
    let grid = &mut grids[army];
    if grid.len() != n {
        grid.resize(n, [Fx::ZERO; THREAT_TYPES]);
    }
    grid
}

fn add(grid: &mut [ThreatLevels], index: usize, threat: &ThreatLevels) {
    for (acc, v) in grid[index].iter_mut().zip(threat.iter()) {
        *acc = acc.saturating_add(*v);
    }
}

/// Cell edge (world units) for a map of the given size.
pub fn cell_size(width: u32, height: u32) -> u32 {
    match width.max(height) {
        0..=512 => 32,
        513..=1024 => 64,
        1025..=2048 => 128,
        _ => 256,
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct ThreatMap {
    cell: u32,
    cols: u32,
    rows: u32,
    /// `cells[army][cell]`, army = moho army index (1-based; 0 unused).
    cells: Vec<Vec<ThreatLevels>>,
    /// `known[brain][army][cell]`: what `brain` knows of `cells[army]` (its
    /// allies exactly, enemies detected or remembered), as of the last
    /// update.
    known: Vec<Vec<Vec<ThreatLevels>>>,
    /// Built at least once (queries before the first update build it).
    built: bool,
    /// Per brain: what it remembers of other armies' units, by unit id.
    memory: Vec<Memories>,
    /// Script-assigned threat per brain (army index), as of the last update.
    assigned: Vec<Vec<Assigned>>,
    /// Assignments made since the last update: they count from the next.
    pending: Vec<(u32, Assigned)>,
    /// The cells the last update wrote to `cells` and to each brain's
    /// `known` (flat `army * cells + cell`), cleared at the next instead of
    /// every grid; none (new or loaded): clear them all.
    #[serde(skip)]
    cells_touched: Option<Vec<usize>>,
    #[serde(skip)]
    known_touched: Vec<Option<Vec<usize>>>,
}

impl ThreatMap {
    pub fn new(width: u32, height: u32) -> Self {
        let cell = cell_size(width, height);
        let cols = width.div_ceil(cell).max(1);
        let rows = height.div_ceil(cell).max(1);
        Self { cell, cols, rows, ..Default::default() }
    }

    pub fn cell_size(&self) -> u32 {
        self.cell
    }

    /// Whether an update has run yet.
    pub fn is_built(&self) -> bool {
        self.built
    }

    fn axis(&self, v: Fx, n: u32) -> u32 {
        let c = v.floor().to_num::<i64>() / self.cell as i64;
        c.clamp(0, n as i64 - 1) as u32
    }

    /// (col, row) of world position `p`.
    pub fn cell_of(&self, p: FxVec3) -> (u32, u32) {
        (self.axis(p.x, self.cols), self.axis(p.z, self.rows))
    }

    fn index_of(&self, p: FxVec3) -> u32 {
        let (c, r) = self.cell_of(p);
        r * self.cols + c
    }

    /// World centre of a cell (y = 0).
    pub fn center(&self, col: u32, row: u32) -> FxVec3 {
        let half = Fx::from_num(self.cell) / 2;
        FxVec3 {
            x: Fx::from_num(col * self.cell) + half,
            y: Fx::ZERO,
            z: Fx::from_num(row * self.cell) + half,
        }
    }

    /// The map update at tick `now`: rebuilds the per-army sums, then for each
    /// of `brains` what it knows of other armies (`knows`), updating and
    /// ageing its memory; then ages assigned threat and adds the assignments
    /// made since the last update. Units are visited in id order and
    /// memories in id order, so the (exact, fixed-point) sums are the same
    /// on every machine.
    pub fn update<K: Intel + ?Sized>(&mut self, world: &EntityWorld, now: u64, brains: &[u32], knows: &K) {
        self.update_with_fakes(world, now, brains, knows, &[]);
    }

    /// [`ThreatMap::update`] plus jammer fakes: each `(brain, fake, jammer,
    /// at, believed)` the brain believes in adds the jammer's whole threat
    /// at `at` to what `brain` knows of the jammer's army (probe_intel_jam:
    /// every fake on the brain's radar and not known fake counts the
    /// jammer's full threat at its own spot), and is remembered there once
    /// it goes; one it knows is fake (`believed` false) is forgotten. In
    /// the order given.
    ///
    /// The live units are read once ([`Row`], with [`Intel::unit`]: what
    /// every brain's answer shares), then each brain walks them and its
    /// memory together. Brains run in parallel, each in unit id order, so
    /// the sums are the same for any thread count. Only the cells the last
    /// update wrote are cleared.
    pub fn update_with_fakes<K: Intel + ?Sized>(&mut self, world: &EntityWorld, now: u64, brains: &[u32], knows: &K, fakes: &[FakeIntel]) {
        use rayon::prelude::*;
        let n = (self.cols * self.rows) as usize;
        self.built = true;
        fn row<'a, K: Intel + ?Sized>(map: &ThreatMap, knows: &K, e: &'a Entity) -> Option<Row<'a, K::Unit>> {
            if e.kind != EntityKind::Unit || e.destroyed {
                return None;
            }
            let (Some(army), Some(data)) = (e.army, e.unit.as_deref()) else { return None };
            let structure = data.threat[ThreatType::Structures as usize] > Fx::ZERO;
            Some(Row { e, id: e.id, army, cell: map.index_of(e.position()), threat: data.threat, structure, intel: knows.unit(e) })
        }
        let this = &*self;
        let rows: Vec<Row<'_, K::Unit>> = {
            let _s = crate::prof_span!("threat units");
            if world.unit_indices().len() >= PARALLEL_MIN {
                world.par_units().with_min_len(256).filter_map(|e| row(this, knows, e)).collect()
            } else {
                world.units().filter_map(|e| row(this, knows, e)).collect()
            }
        };
        clear_noted(&mut self.cells, &mut self.cells_touched, n);
        let touched = self.cells_touched.get_or_insert_with(Vec::new);
        for r in &rows {
            add_noted(&mut self.cells, touched, n, r.army, r.cell as usize, &r.threat);
        }
        for &brain in brains {
            let b = brain as usize;
            if self.known.len() <= b {
                self.known.resize_with(b + 1, Vec::new);
                self.memory.resize_with(b + 1, Default::default);
            }
        }
        if self.known_touched.len() < self.known.len() {
            self.known_touched.resize_with(self.known.len(), || None);
        }
        let fake_cells: Vec<u32> = fakes.iter().map(|f| self.index_of(f.3)).collect();
        let _s = crate::prof_span!("threat brains");
        let mut work: Vec<_> = self
            .known
            .iter_mut()
            .zip(self.memory.iter_mut())
            .zip(self.known_touched.iter_mut())
            .enumerate()
            .filter(|(b, _)| brains.contains(&(*b as u32)))
            .map(|(b, ((k, m), t))| (b as u32, k, m, t))
            .collect();
        // Longest first (its memory as the guess): each worker takes the
        // next brain as it frees up, so the slowest isn't left to the end.
        // Brains share nothing, so the order changes no result.
        work.sort_by_key(|w| std::cmp::Reverse(w.2.0.len()));
        let work: Vec<_> = work.into_iter().map(std::sync::Mutex::new).collect();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let workers = rayon::current_num_threads().min(work.len());
        (0..workers).into_par_iter().with_max_len(1).for_each(|_| {
            loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(w) = work.get(i) else { break };
                let mut w = w.lock().expect("one worker per brain");
                let (brain, known, memory, touched) = &mut *w;
                update_brain(n, world, now, *brain, &rows, known, memory, touched, knows, fakes, &fake_cells);
            }
        });
        drop(work);
        drop(_s);
        self.age_assigned();
    }

    /// Ages assigned threat by one update (a positive value loses its step
    /// and goes when it reaches 0; a negative one stays as it is), then adds
    /// the assignments made since the last update, which take their first
    /// step at once (100 at 0.1 placed at +305 reads 90 from +330).
    fn age_assigned(&mut self) {
        for (brain, a) in std::mem::take(&mut self.pending) {
            let brain = brain as usize;
            if self.assigned.len() <= brain {
                self.assigned.resize_with(brain + 1, Vec::new);
            }
            let list = &mut self.assigned[brain];
            match list.iter_mut().find(|x| x.cell == a.cell && x.ty == a.ty) {
                Some(x) => x.value = x.value.saturating_add(a.value),
                None => list.push(a),
            }
        }
        for list in self.assigned.iter_mut() {
            list.retain_mut(|a| {
                if a.value <= Fx::ZERO {
                    return a.value != Fx::ZERO;
                }
                a.value = a.value.saturating_sub(a.step);
                a.value > Fx::ZERO
            });
        }
    }

    /// `AssignThreatAtPosition`: `value` more threat `brain` believes is at
    /// `p`, losing `decay` x `value` per update while positive; it counts
    /// from the next update.
    pub fn assign(&mut self, brain: u32, p: FxVec3, value: Fx, decay: Fx, ty: ThreatType) {
        let cell = self.index_of(p);
        self.pending.push((brain, Assigned { cell, ty, value, step: value.saturating_mul(decay.max(Fx::ZERO)) }));
    }

    /// `brain`'s knowledge tables, once built.
    fn known_for(&self, brain: u32) -> Option<&[Vec<ThreatLevels>]> {
        let b = brain as usize;
        (self.built && b < self.known.len()).then(|| self.known[b].as_slice())
    }

    /// Threat of type `ty` in cell `index` from armies passing `counts`,
    /// plus what `brain` assigned there (assigned threat feeds its own type
    /// and `Overall`, never `OverallNotAssigned`).
    fn cell_threat(&self, index: u32, ty: ThreatType, brain: u32, counts: &dyn Fn(u32) -> bool) -> Fx {
        self.cell_threat_with(self.known_for(brain), index, ty, brain, counts)
    }

    fn cell_threat_with(&self, known: Option<&[Vec<ThreatLevels>]>, index: u32, ty: ThreatType, brain: u32, counts: &dyn Fn(u32) -> bool) -> Fx {
        let mut sum = Fx::ZERO;
        let (i, t) = (index as usize, ty as usize);
        match known {
            // Other armies through what this brain knows (intel on).
            Some(k) => {
                for army in 0..self.cells.len().max(k.len()) {
                    if !counts(army as u32) {
                        continue;
                    }
                    let grid = if army as u32 == brain { self.cells.get(army) } else { k.get(army) };
                    if let Some(g) = grid.filter(|g| !g.is_empty()) {
                        sum = sum.saturating_add(g[i][t]);
                    }
                }
            }
            None => {
                for (army, grid) in self.cells.iter().enumerate() {
                    if !grid.is_empty() && counts(army as u32) {
                        sum = sum.saturating_add(grid[i][t]);
                    }
                }
            }
        }
        if let Some(list) = self.assigned.get(brain as usize) {
            for a in list.iter().filter(|a| a.cell == index) {
                if a.ty == ty || (ty == ThreatType::Overall && a.ty != ThreatType::OverallNotAssigned) {
                    sum = sum.saturating_add(a.value);
                }
            }
        }
        sum
    }

    /// Every cell's threat (row-major) for debug views: (cols, rows, cell
    /// size, values).
    pub fn grid_values(&self, ty: ThreatType, brain: u32, counts: &dyn Fn(u32) -> bool) -> (u32, u32, u32, Vec<f32>) {
        let values = (0..self.cols * self.rows).map(|i| self.cell_threat(i, ty, brain, counts).to_num::<f32>()).collect();
        (self.cols, self.rows, self.cell, values)
    }

    /// Cells within `rings` of (col, row), row-major.
    fn ring(&self, col: u32, row: u32, rings: u32) -> impl Iterator<Item = (u32, u32)> + '_ {
        let (c0, c1) = (col.saturating_sub(rings), (col + rings).min(self.cols - 1));
        let (r0, r1) = (row.saturating_sub(rings), (row + rings).min(self.rows - 1));
        (r0..=r1).flat_map(move |r| (c0..=c1).map(move |c| (c, r)))
    }

    fn ring_threat(&self, col: u32, row: u32, rings: u32, ty: ThreatType, brain: u32, counts: &dyn Fn(u32) -> bool) -> Fx {
        let known = self.known_for(brain);
        self.ring(col, row, rings)
            .map(|(c, r)| self.cell_threat_with(known, r * self.cols + c, ty, brain, counts))
            .fold(Fx::ZERO, |a, b| a.saturating_add(b))
    }

    /// Threat around `p`: the cell plus `rings` cells around it.
    pub fn threat_at(&self, p: FxVec3, rings: u32, ty: ThreatType, brain: u32, counts: &dyn Fn(u32) -> bool) -> Fx {
        let (c, r) = self.cell_of(p);
        self.ring_threat(c, r, rings, ty, brain, counts)
    }

    /// The cell whose ring holds the most threat: its centre (y = 0) and the
    /// value. Ties (the empty map included) go to the cell whose centre is
    /// nearest `origin` (the brain's start position; then row-major order):
    /// dev/probes probe_ai_threat, army 1 starting at (672.5, 346.5): nothing
    /// known gives (672, 0, 352), the Fatboy's cell (5, 13) with ring 1 the
    /// ring cell nearest the start, (416, 0, 800).
    pub fn highest(&self, rings: u32, ty: ThreatType, brain: u32, counts: &dyn Fn(u32) -> bool, origin: crate::engine::sim::math::FxVec2) -> (FxVec3, Fx) {
        let dist2 = |c: u32, r: u32| {
            let m = self.center(c, r);
            let (dx, dz) = (m.x - origin.x, m.z - origin.z);
            dx.saturating_mul(dx).saturating_add(dz.saturating_mul(dz))
        };
        let mut best = (0, 0, Fx::MIN, Fx::MAX);
        for r in 0..self.rows {
            for c in 0..self.cols {
                let t = self.ring_threat(c, r, rings, ty, brain, counts);
                if t > best.2 || (t == best.2 && dist2(c, r) < best.3) {
                    best = (c, r, t, dist2(c, r));
                }
            }
        }
        (self.center(best.0, best.1), best.2)
    }

    /// Cells around `p` (within `rings`) holding threat: (centre x, z, value),
    /// highest threat first, ties row-major (the real game sorts by threat:
    /// dev/probes probe_ai_threat; FAF code takes `[1]` as the worst cell).
    pub fn around(&self, p: FxVec3, rings: u32, ty: ThreatType, brain: u32, counts: &dyn Fn(u32) -> bool) -> Vec<(Fx, Fx, Fx)> {
        let (c, r) = self.cell_of(p);
        let mut cells: Vec<_> = self
            .ring(c, r, rings)
            .filter_map(|(c, r)| {
                let t = self.cell_threat(r * self.cols + c, ty, brain, counts);
                (t > Fx::ZERO).then(|| {
                    let m = self.center(c, r);
                    (m.x, m.z, t)
                })
            })
            .collect();
        cells.sort_by_key(|a| std::cmp::Reverse(a.2));
        cells
    }

    /// Threat summed over the distinct cells the segment `a -> b` crosses
    /// (sampled every half cell, so no cell is skipped).
    pub fn between(&self, a: FxVec3, b: FxVec3, ty: ThreatType, brain: u32, counts: &dyn Fn(u32) -> bool) -> Fx {
        let d = b - a;
        let len = d.length();
        let step = Fx::from_num(self.cell) / 2;
        let samples = (len / step).ceil().to_num::<u32>().max(1);
        let mut seen: Vec<u32> = Vec::new();
        let mut sum = Fx::ZERO;
        for i in 0..=samples {
            let p = a + d * (Fx::from_num(i) / Fx::from_num(samples));
            let (c, r) = self.cell_of(p);
            let index = r * self.cols + c;
            if !seen.contains(&index) {
                seen.push(index);
                sum = sum.saturating_add(self.cell_threat(index, ty, brain, counts));
            }
        }
        sum
    }
}

/// One brain's part of [`ThreatMap::update_with_fakes`]: what `brain` knows
/// of other armies now, and its memory updated and aged. The units (`rows`)
/// and the memory are both in id order, so one walk finds each unit's
/// entry: a known unit's is updated in place, a new one's inserted after
/// the walk, an allied unit's dropped; the rest are untouched.
#[allow(clippy::too_many_arguments)]
fn update_brain<K: Intel + ?Sized>(n: usize, world: &EntityWorld, now: u64, brain: u32, rows: &[Row<'_, K::Unit>], known_b: &mut Vec<Vec<ThreatLevels>>, memory: &mut Memories, touched: &mut Option<Vec<usize>>, knows: &K, fakes: &[FakeIntel], fake_cells: &[u32]) {
    let _s = crate::prof_span!("threat brain");
    clear_noted(known_b, touched, n);
    let touched = touched.get_or_insert_with(Vec::new);
    let mut inserts: Vec<Entry> = Vec::new();
    let entries = &mut memory.0;
    let mut j = 0;
    for r in rows {
        if r.army == brain {
            continue;
        }
        let k = knows.knows(brain, r.army, r.e, r.intel);
        if k == Knowledge::Unknown {
            continue;
        }
        let id = r.id;
        while j < entries.len() && entries[j].id < id {
            j += 1;
        }
        let slot = (j < entries.len() && entries[j].id == id).then_some(j);
        let seen = match k {
            Knowledge::Exact => {
                if let Some(j) = slot {
                    entries[j].dead = true;
                }
                None
            }
            Knowledge::Detected => Some((Some(now), r.structure)),
            Knowledge::SeenStructure => Some((slot.and_then(|j| entries[j].m.seen), true)),
            Knowledge::Unknown => unreachable!(),
        };
        if let Some((seen, structure)) = seen {
            match slot {
                Some(j) => {
                    let e = &mut entries[j];
                    let m = &mut e.m;
                    (m.army, m.cell, m.seen, m.structure, m.jammer) = (r.army, r.cell, seen, structure, None);
                    if m.threat != r.threat {
                        m.threat = r.threat;
                    }
                    e.counted = true;
                }
                None => {
                    let mut e = Entry::new(id, Memory { army: r.army, cell: r.cell, threat: r.threat, seen, structure, jammer: None });
                    e.counted = true;
                    inserts.push(e);
                }
            }
        }
        add_noted(known_b, touched, n, r.army, r.cell as usize, &r.threat);
    }
    // The new entries (in id order, none already there) merged in from the
    // back: only the entries after the first new one move.
    if !inserts.is_empty() {
        let (old, add) = (entries.len(), inserts.len());
        entries.extend_from_slice(&inserts);
        let (mut i, mut k, mut w) = (old, add, old + add);
        while k > 0 {
            w -= 1;
            if i > 0 && entries[i - 1].id > inserts[k - 1].id {
                entries[w] = entries[i - 1];
                i -= 1;
            } else {
                entries[w] = inserts[k - 1];
                k -= 1;
            }
        }
    }
    // The fakes it believes in now count at their spots and are
    // remembered there.
    for (f, &(_, fake, jammer, _, real)) in fakes.iter().enumerate().filter(|(_, f)| f.0 == brain) {
        // Known to be a fake: forgotten.
        if !real {
            if let Ok(i) = memory.find(fake) {
                memory.0[i].dead = true;
            }
            continue;
        }
        let Some((army, data)) = world.get(jammer).and_then(|e| Some((e.army?, e.unit.as_deref()?))) else { continue };
        let index = fake_cells[f];
        let m = Memory { army, cell: index, threat: data.threat, seen: Some(now), structure: false, jammer: Some(jammer) };
        let i = match memory.find(fake) {
            Ok(i) => {
                memory.0[i] = Entry::new(fake, m);
                i
            }
            Err(i) => {
                memory.0.insert(i, Entry::new(fake, m));
                i
            }
        };
        memory.0[i].believed = true;
        add_noted(known_b, touched, n, army, index as usize, &data.threat);
    }
    // Of a living jammer's fakes that went, only the last two sets
    // are remembered (probe_re_jam: after the 4th reset the total stays
    // at three sets, 96, and the cell at the frigate reads 36: the
    // first set's two fakes there gone, the 4th's three added).
    let mut gone: Vec<(EntityId, std::cmp::Reverse<u32>)> =
        memory.0.iter().filter(|e| !e.dead && !e.believed).filter_map(|e| e.m.jammer.map(|j| (j, std::cmp::Reverse(e.id)))).collect();
    if !gone.is_empty() {
        gone.sort_unstable();
        let mut i = 0;
        while i < gone.len() {
            let j = gone[i].0;
            let end = i + gone[i..].iter().take_while(|g| g.0 == j).count();
            // While it lives: the set it had when it died stays too
            // (probe_re_jam: still 96 after the frigate died).
            let keep = world.get(j).filter(|e| !e.destroyed && !e.cold.killed).and_then(|e| e.unit.as_deref()?.jammer).map(|spec| 2 * spec.blips as usize);
            if let Some(keep) = keep {
                for g in &gone[(i + keep).min(end)..end] {
                    if let Ok(k) = memory.find(g.1.0) {
                        memory.0[k].dead = true;
                    }
                }
            }
            i = end;
        }
    }
    // Units out of intel, gone ones and fakes that went: remembered
    // where they were last known, whole for a while, then fading.
    // Dead and destroyed units too, whether they died in sight or
    // not (probe_ai_threat: a tank and a point defence destroyed
    // unseen at +165 still count; probe_re_jam2: radar-only K and
    // seen V destroyed at 100 stay 2.40 to 380, then 2.35 at 390,
    // 2.11 at 540). A fake that went is held whole while its
    // jammer lives (probe_re_jam: each jammer reset adds its 5
    // fakes' 30 on top, 36 -> 66 -> 96, still 96 at 440, 280 ticks
    // after the second set went and 80 after the frigate died).
    memory.0.retain_mut(|e| {
        if e.dead {
            return false;
        }
        if e.counted || e.believed {
            (e.counted, e.believed) = (false, false);
            return true;
        }
        let m = &mut e.m;
        if let Some(j) = m.jammer
            && world.get(j).is_some_and(|e| !e.destroyed && !e.cold.killed) {
            m.seen = Some(now);
        }
        let Some(left) = m.left(now) else { return false };
        let grid = grid_of(known_b, m.army, n);
        let index = m.cell as usize;
        if grid[index] == NO_THREAT {
            touched.push(m.army as usize * n + index);
        }
        let whole = left == Fx::from_num(MEMORY_DECAY_STEPS);
        for (acc, &v) in grid[index].iter_mut().zip(m.threat.iter()) {
            // v x left / 50, skipping the division where it can't change
            // anything: a zero adds nothing, and whole (left 50) gives v
            // back unless v x 50 saturates.
            if v == Fx::ZERO {
                continue;
            }
            let part = if whole && v.checked_mul(left).is_some() { v } else { v.saturating_mul(left) / Fx::from_num(MEMORY_DECAY_STEPS) };
            *acc = acc.saturating_add(part);
        }
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::api::blueprints::BlueprintKind;
    use crate::engine::sim::entity::{Entity, EntityId};
    use crate::engine::sim::math::FxQuat;

    fn unit(w: &mut EntityWorld, army: u32, x: f64, z: f64, surface: i32, kinds: ThreatKinds) -> EntityId {
        let id = w.spawn(EntityKind::Unit, BlueprintKind::Unit, String::new(), Some(army), FxVec3::from_f64(x, 0.0, z), FxQuat::IDENTITY);
        let t = unit_threat(Fx::ZERO, Fx::from_num(surface), Fx::ZERO, Fx::ZERO, kinds);
        w.get_mut(id).unwrap().unit.as_mut().unwrap().threat = t;
        id
    }

    fn exact(_: u32, _: &Entity) -> Knowledge {
        Knowledge::Exact
    }

    #[test]
    fn sizes_follow_the_map() {
        assert_eq!(cell_size(256, 256), 32);
        assert_eq!(cell_size(1024, 512), 64);
        assert_eq!(cell_size(4096, 4096), 256);
    }

    #[test]
    fn highest_and_rings_and_army_filter() {
        let mut w = EntityWorld::default();
        let land = ThreatKinds { land: true, ..Default::default() };
        let structure = ThreatKinds { structure: true, ..Default::default() };
        unit(&mut w, 2, 40.0, 40.0, 10, land); // cell (1,1)
        unit(&mut w, 2, 50.0, 45.0, 5, structure); // cell (1,1)
        unit(&mut w, 3, 200.0, 200.0, 12, land); // cell (6,6)
        unit(&mut w, 1, 210.0, 210.0, 99, land); // own army: never counted
        let mut map = ThreatMap::new(256, 256);
        map.update(&w, 0, &[], &exact);
        let enemies = |a: u32| a != 1;
        let (pos, t) = map.highest(0, ThreatType::Overall, 1, &enemies, Default::default());
        assert_eq!((pos, t), (FxVec3::from_f64(48.0, 0.0, 48.0), Fx::from_num(15)));
        let (pos, t) = map.highest(0, ThreatType::Land, 1, &enemies, Default::default());
        assert_eq!((pos, t), (FxVec3::from_f64(208.0, 0.0, 208.0), Fx::from_num(12)));
        assert_eq!(map.threat_at(FxVec3::from_f64(70.0, 0.0, 70.0), 0, ThreatType::Overall, 1, &enemies), Fx::ZERO);
        assert_eq!(map.threat_at(FxVec3::from_f64(70.0, 0.0, 70.0), 1, ThreatType::Overall, 1, &enemies), Fx::from_num(15));
        let only3 = |a: u32| a == 3;
        assert_eq!(map.highest(0, ThreatType::Overall, 1, &only3, Default::default()).1, Fx::from_num(12));
        assert_eq!(map.around(FxVec3::from_f64(40.0, 0.0, 40.0), 1, ThreatType::Structures, 1, &enemies), vec![(Fx::from_num(48), Fx::from_num(48), Fx::from_num(5))]);
        let all = map.around(FxVec3::from_f64(128.0, 0.0, 128.0), 8, ThreatType::Overall, 1, &enemies);
        assert_eq!(all, vec![(Fx::from_num(48), Fx::from_num(48), Fx::from_num(15)), (Fx::from_num(208), Fx::from_num(208), Fx::from_num(12))]);
        let land = map.around(FxVec3::from_f64(128.0, 0.0, 128.0), 8, ThreatType::Land, 1, &enemies);
        assert_eq!(land, vec![(Fx::from_num(208), Fx::from_num(208), Fx::from_num(12)), (Fx::from_num(48), Fx::from_num(48), Fx::from_num(10))], "highest first");
        let line = map.between(FxVec3::from_f64(10.0, 0.0, 10.0), FxVec3::from_f64(250.0, 0.0, 250.0), ThreatType::Overall, 1, &enemies);
        assert_eq!(line, Fx::from_num(27));
    }

    #[test]
    fn brains_only_count_enemies_they_know() {
        let mut w = EntityWorld::default();
        let land = ThreatKinds { land: true, ..Default::default() };
        unit(&mut w, 2, 40.0, 40.0, 10, land);
        unit(&mut w, 2, 200.0, 200.0, 12, land);
        let mut map = ThreatMap::new(256, 256);
        // Brain 1 detects only units west of x = 100; brain 2 owns them all.
        let knows = |_: u32, e: &Entity| if e.position().x < Fx::from_num(100) { Knowledge::Detected } else { Knowledge::Unknown };
        map.update(&w, 0, &[1, 2], &knows);
        let enemies = |a: u32| a == 2;
        assert_eq!(map.highest(0, ThreatType::Overall, 1, &enemies, Default::default()).1, Fx::from_num(10), "the unknown 12 doesn't count");
        assert_eq!(map.threat_at(FxVec3::from_f64(200.0, 0.0, 200.0), 0, ThreatType::Overall, 1, &enemies), Fx::ZERO);
        let own = |a: u32| a == 2;
        assert_eq!(map.highest(0, ThreatType::Overall, 2, &own, Default::default()).1, Fx::from_num(12), "own threat is exact");
    }

    /// dev/probes probe_ai_threat / probe_ai_find: a mobile unit out of sight
    /// keeps its threat where it was last detected for 300 ticks after that
    /// update, then loses 2% of it per 30-tick update; a structure seen stays
    /// whole, also when destroyed out of sight; a unit that dies in sight is
    /// remembered the same way (probe_re_jam2).
    #[test]
    fn lost_units_are_remembered_then_fade() {
        let mut w = EntityWorld::default();
        let land = ThreatKinds { land: true, ..Default::default() };
        let structure = ThreatKinds { structure: true, ..Default::default() };
        let acu = unit(&mut w, 2, 40.0, 40.0, 45, land);
        let pd = unit(&mut w, 2, 200.0, 40.0, 16, structure);
        let tank = unit(&mut w, 2, 40.0, 200.0, 2, land);
        let seen = std::sync::atomic::AtomicBool::new(true);
        let knows = |_: u32, _: &Entity| if seen.load(std::sync::atomic::Ordering::Relaxed) { Knowledge::Detected } else { Knowledge::Unknown };
        let enemies = |a: u32| a == 2;
        let at = |m: &ThreatMap, x: f64, z: f64| m.threat_at(FxVec3::from_f64(x, 0.0, z), 0, ThreatType::Overall, 1, &enemies).to_num::<f64>();
        let mut map = ThreatMap::new(256, 256);
        map.update(&w, 60, &[1], &knows);
        assert_eq!(at(&map, 40.0, 40.0), 45.0);
        // Sight lost; the ACU walks off unseen, the point defence dies unseen
        // (after the update that last saw it: one destroyed before the next
        // update counts as dying in sight).
        seen.store(false, std::sync::atomic::Ordering::Relaxed);
        w.set_position(acu, FxVec3::from_f64(200.0, 0.0, 200.0));
        for now in (90..=330).step_by(30) {
            if now == 120 {
                w.get_mut(pd).unwrap().destroyed = true;
            }
            map.update(&w, now, &[1], &knows);
            assert_eq!(at(&map, 40.0, 40.0), 45.0, "held at {now}");
        }
        assert_eq!(at(&map, 200.0, 200.0), 0.0, "where it went is unknown");
        map.update(&w, 360, &[1], &knows);
        assert!((at(&map, 40.0, 40.0) - 44.1).abs() < 1e-6);
        assert_eq!(at(&map, 200.0, 40.0), 16.0, "a structure doesn't fade");
        map.update(&w, 390, &[1], &knows);
        assert!((at(&map, 40.0, 40.0) - 43.2).abs() < 1e-6);
        for now in (420..=330 + 50 * 30).step_by(30) {
            map.update(&w, now, &[1], &knows);
        }
        assert_eq!(at(&map, 40.0, 40.0), 0.0, "gone after 50 updates");
        assert_eq!(at(&map, 200.0, 40.0), 16.0);

        // Dies in sight: whole for 300 ticks after the last update that
        // saw it, then fading.
        seen.store(true, std::sync::atomic::Ordering::Relaxed);
        map.update(&w, 2010, &[1], &knows);
        assert_eq!(at(&map, 40.0, 200.0), 2.0);
        w.get_mut(tank).unwrap().destroyed = true;
        for now in (2040..=2280).step_by(30) {
            map.update(&w, now, &[1], &knows);
            assert_eq!(at(&map, 40.0, 200.0), 2.0, "+{now}");
        }
        map.update(&w, 2310, &[1], &knows);
        assert!((at(&map, 40.0, 200.0) - 2.0 * 49.0 / 50.0).abs() < 1e-6, "a fiftieth lost");
    }

    /// Jammer fakes it believed in are remembered once they go, whole while
    /// the jammer lives, the last two sets that went only; known fakes are
    /// forgotten (probe_re_jam).
    #[test]
    fn gone_fakes_are_remembered_while_the_jammer_lives() {
        use crate::engine::sim::vision::{FAKE_ID_BASE, JammerSpec};
        let mut w = EntityWorld::default();
        let land = ThreatKinds { land: true, ..Default::default() };
        let jammer = unit(&mut w, 2, 16.0, 16.0, 6, land);
        w.get_mut(jammer).unwrap().unit.as_mut().unwrap().jammer = Some(JammerSpec { blips: 1, min: Fx::ZERO, max: Fx::ZERO });
        let mut map = ThreatMap::new(256, 256);
        let unknown = |_: u32, _: &Entity| Knowledge::Unknown;
        let enemies = |a: u32| a == 2;
        let at = |m: &ThreatMap, x: f64| m.threat_at(FxVec3::from_f64(x, 0.0, 16.0), 0, ThreatType::Overall, 1, &enemies).to_num::<f64>();
        let fake = |i: u32, x: f64| (1, FAKE_ID_BASE + i, jammer, FxVec3::from_f64(x, 0.0, 16.0), true);
        // One set at a time, each at its own cell.
        for (i, now) in [30u64, 60, 90, 120].into_iter().enumerate() {
            let x = 48.0 + 32.0 * i as f64;
            map.update_with_fakes(&w, now, &[1], &unknown, &[fake(i as u32, x)]);
        }
        assert_eq!(at(&map, 48.0), 0.0, "the first set: pushed out by the 4th");
        assert_eq!((at(&map, 80.0), at(&map, 112.0), at(&map, 144.0)), (6.0, 6.0, 6.0), "two gone sets and the live one");
        for now in (150..=900).step_by(30) {
            map.update_with_fakes(&w, now, &[1], &unknown, &[fake(3, 144.0)]);
        }
        assert_eq!(at(&map, 80.0), 6.0, "held whole while the jammer lives");
        // Known to be fake: forgotten.
        map.update_with_fakes(&w, 930, &[1], &unknown, &[(1, FAKE_ID_BASE + 3, jammer, FxVec3::from_f64(144.0, 0.0, 16.0), false)]);
        assert_eq!(at(&map, 144.0), 0.0);
        // The jammer dies: then the usual hold and fade.
        w.get_mut(jammer).unwrap().destroyed = true;
        for now in (960..=1200).step_by(30) {
            map.update_with_fakes(&w, now, &[1], &unknown, &[]);
        }
        assert_eq!(at(&map, 80.0), 6.0, "whole for 300 ticks after the last update it lived");
        map.update_with_fakes(&w, 1230, &[1], &unknown, &[]);
        assert!((at(&map, 80.0) - 6.0 * 49.0 / 50.0).abs() < 1e-6, "then fading");
    }

    /// dev/probes probe_ai_threat: `decay` is the fraction of the amount lost
    /// per update; an assignment counts (after its first step) from the next
    /// update; a second one in the cell adds and keeps the first's step;
    /// negative amounts stay and subtract from unit threat.
    #[test]
    fn assigned_threat_steps_per_update() {
        let mut w = EntityWorld::default();
        unit(&mut w, 2, 100.0, 200.0, 45, ThreatKinds::default());
        let mut map = ThreatMap::new(256, 256);
        map.update(&w, 0, &[], &exact);
        let p = FxVec3::from_f64(100.0, 0.0, 100.0);
        let q = FxVec3::from_f64(200.0, 0.0, 100.0);
        let r = FxVec3::from_f64(100.0, 0.0, 200.0);
        let none = |_: u32| false;
        let enemies = |a: u32| a == 2;
        // To the probe's two decimals (0.1 isn't exact in fixed point).
        let get = |m: &ThreatMap, p: FxVec3, ty: ThreatType| (m.threat_at(p, 0, ty, 1, &enemies).to_num::<f64>() * 100.0).round() / 100.0;
        map.assign(1, p, Fx::from_num(100), Fx::from_num(0.1), ThreatType::Land);
        map.assign(1, q, Fx::from_num(-50), Fx::from_num(0.1), ThreatType::Overall);
        map.assign(1, r, Fx::from_num(-20), Fx::from_num(0.1), ThreatType::AntiSurface);
        assert_eq!(get(&map, p, ThreatType::Land), 0.0, "not before the next update");
        map.update(&w, 30, &[], &exact);
        assert_eq!(get(&map, p, ThreatType::Land), 90.0);
        assert_eq!(get(&map, p, ThreatType::Overall), 90.0);
        assert_eq!(get(&map, p, ThreatType::OverallNotAssigned), 0.0);
        assert_eq!(map.threat_at(p, 0, ThreatType::Land, 2, &none), Fx::ZERO, "only the assigning brain sees it");
        assert_eq!(get(&map, q, ThreatType::Overall), -50.0);
        assert_eq!(get(&map, r, ThreatType::Overall), 25.0, "45 - 20");
        map.update(&w, 60, &[], &exact);
        assert_eq!(get(&map, p, ThreatType::Land), 80.0);
        map.assign(1, p, Fx::from_num(30), Fx::from_num(0.1), ThreatType::Land);
        map.update(&w, 90, &[], &exact);
        assert_eq!(get(&map, p, ThreatType::Land), 100.0, "80 + 30, less the first step of 10");
        for now in (120..=390).step_by(30) {
            map.update(&w, now, &[], &exact);
        }
        assert_eq!(get(&map, p, ThreatType::Land), 0.0);
        assert_eq!(get(&map, q, ThreatType::Overall), -50.0, "negative amounts never fade");
        map.assign(1, p, Fx::from_num(100), Fx::ONE, ThreatType::Land);
        map.update(&w, 420, &[], &exact);
        assert_eq!(get(&map, p, ThreatType::Land), 0.0, "decay 1: gone at the first update");
    }

    #[test]
    fn highest_ties_go_to_the_cell_nearest_the_start() {
        let mut w = EntityWorld::default();
        let land = ThreatKinds { land: true, ..Default::default() };
        let mut map = ThreatMap::new(1024, 1024);
        map.update(&w, 0, &[], &exact);
        let enemies = |a: u32| a == 2;
        let start = crate::engine::sim::math::FxVec2 { x: Fx::from_num(672.5), z: Fx::from_num(346.5) };
        assert_eq!(map.highest(0, ThreatType::Overall, 1, &enemies, start), (FxVec3::from_f64(672.0, 0.0, 352.0), Fx::ZERO));
        unit(&mut w, 2, 352.0, 880.0, 10, land); // cell (5, 13)
        map.update(&w, 30, &[], &exact);
        assert_eq!(map.highest(1, ThreatType::Overall, 1, &enemies, start), (FxVec3::from_f64(416.0, 0.0, 800.0), Fx::from_num(10)));
    }

    /// The update as it was before it walked units and memory together:
    /// every brain re-reading every unit, its memory a map, its grids
    /// cleared whole. The real one must match it bit for bit.
    mod reference {
        use super::super::*;
        use std::collections::BTreeMap;

        #[derive(Default)]
        pub struct Reference {
            pub cells: Vec<Vec<ThreatLevels>>,
            pub known: Vec<Vec<Vec<ThreatLevels>>>,
            pub memory: Vec<BTreeMap<u32, Memory>>,
        }

        impl Reference {
            pub fn update(&mut self, map: &ThreatMap, world: &EntityWorld, now: u64, brains: &[u32], knows: &dyn Fn(u32, &Entity) -> Knowledge, fakes: &[FakeIntel]) {
                let n = (map.cols * map.rows) as usize;
                for grid in self.cells.iter_mut() {
                    grid.iter_mut().for_each(|c| *c = [Fx::ZERO; THREAT_TYPES]);
                }
                let live = |e: &&Entity| e.kind == EntityKind::Unit && !e.destroyed && e.army.is_some() && e.unit.is_some();
                for e in world.units().filter(live) {
                    let (Some(army), Some(data)) = (e.army, e.unit.as_deref()) else { continue };
                    add(grid_of(&mut self.cells, army, n), map.index_of(e.position()) as usize, &data.threat);
                }
                for &brain in brains {
                    let b = brain as usize;
                    if self.known.len() <= b {
                        self.known.resize_with(b + 1, Vec::new);
                        self.memory.resize_with(b + 1, Default::default);
                    }
                }
                for b in 0..self.known.len() {
                    if brains.contains(&(b as u32)) {
                        brain(map, world, now, b as u32, &mut self.known[b], &mut self.memory[b], knows, fakes);
                    }
                }
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn brain(map: &ThreatMap, world: &EntityWorld, now: u64, brain: u32, known_b: &mut Vec<Vec<ThreatLevels>>, memory: &mut BTreeMap<u32, Memory>, knows: &dyn Fn(u32, &Entity) -> Knowledge, fakes: &[FakeIntel]) {
            let n = (map.cols * map.rows) as usize;
            let live = |e: &&Entity| e.kind == EntityKind::Unit && !e.destroyed && e.army.is_some() && e.unit.is_some();
            for grid in known_b.iter_mut() {
                grid.iter_mut().for_each(|c| *c = [Fx::ZERO; THREAT_TYPES]);
            }
            let mut counted: Vec<u32> = Vec::new();
            for e in world.units().filter(live) {
                let (Some(army), Some(data)) = (e.army, e.unit.as_deref()) else { continue };
                if army == brain {
                    continue;
                }
                let index = map.index_of(e.position());
                let structure = data.threat[ThreatType::Structures as usize] > Fx::ZERO;
                match knows(brain, e) {
                    Knowledge::Exact => {
                        memory.remove(&e.id);
                    }
                    Knowledge::Detected => {
                        memory.insert(e.id, Memory { army, cell: index, threat: data.threat, seen: Some(now), structure, jammer: None });
                    }
                    Knowledge::SeenStructure => {
                        let seen = memory.get(&e.id).and_then(|m| m.seen);
                        memory.insert(e.id, Memory { army, cell: index, threat: data.threat, seen, structure: true, jammer: None });
                    }
                    Knowledge::Unknown => continue,
                }
                counted.push(e.id);
                add(grid_of(known_b, army, n), index as usize, &data.threat);
            }
            let mut believed: Vec<u32> = Vec::new();
            for &(_, fake, jammer, at, real) in fakes.iter().filter(|f| f.0 == brain) {
                if !real {
                    memory.remove(&fake);
                    continue;
                }
                let Some((army, data)) = world.get(jammer).and_then(|e| Some((e.army?, e.unit.as_deref()?))) else { continue };
                let index = map.index_of(at);
                memory.insert(fake, Memory { army, cell: index, threat: data.threat, seen: Some(now), structure: false, jammer: Some(jammer) });
                believed.push(fake);
                add(grid_of(known_b, army, n), index as usize, &data.threat);
            }
            believed.sort_unstable();
            let mut gone: Vec<(EntityId, std::cmp::Reverse<u32>)> =
                memory.iter().filter_map(|(&id, m)| m.jammer.filter(|_| believed.binary_search(&id).is_err()).map(|j| (j, std::cmp::Reverse(id)))).collect();
            if !gone.is_empty() {
                gone.sort_unstable();
                let mut i = 0;
                while i < gone.len() {
                    let j = gone[i].0;
                    let end = i + gone[i..].iter().take_while(|g| g.0 == j).count();
                    let keep = world.get(j).filter(|e| !e.destroyed && !e.cold.killed).and_then(|e| e.unit.as_deref()?.jammer).map(|spec| 2 * spec.blips as usize);
                    if let Some(keep) = keep {
                        for g in &gone[(i + keep).min(end)..end] {
                            memory.remove(&g.1.0);
                        }
                    }
                    i = end;
                }
            }
            memory.retain(|&id, m| {
                if counted.binary_search(&id).is_ok() || believed.binary_search(&id).is_ok() {
                    return true;
                }
                if let Some(j) = m.jammer
                    && world.get(j).is_some_and(|e| !e.destroyed && !e.cold.killed) {
                    m.seen = Some(now);
                }
                let Some(left) = m.left(now) else { return false };
                let grid = grid_of(known_b, m.army, n);
                for (acc, v) in grid[m.cell as usize].iter_mut().zip(m.threat.iter()) {
                    *acc = acc.saturating_add(v.saturating_mul(left) / Fx::from_num(MEMORY_DECAY_STEPS));
                }
                true
            });
        }
    }

    /// Random games (units spawning, moving, dying, changing hands and
    /// threat; intel and alliances changing; jammer fakes coming and going;
    /// brains skipped; saves and loads) update exactly as the reference:
    /// the same sums, grids and memories, and the same saved bytes.
    #[test]
    fn update_matches_the_reference() {
        use crate::engine::sim::rng::SimRng;
        use crate::engine::sim::vision::{FAKE_ID_BASE, JammerSpec};
        for seed in 1..=12u64 {
            let mut rng = SimRng::new(seed);
            let mut r = |n: u64| rng.next_u64() % n;
            let mut w = EntityWorld::default();
            let mut map = ThreatMap::new(512, 384);
            let mut reference = reference::Reference::default();
            let mut ids: Vec<EntityId> = Vec::new();
            let mut jammers: Vec<EntityId> = Vec::new();
            for step in 0..140u64 {
                // The world changes.
                for _ in 0..r(12) {
                    let kinds = ThreatKinds { structure: r(3) == 0, mass_extraction: r(4) == 0, land: r(2) == 0, air: r(5) == 0, ..Default::default() };
                    let id = unit(&mut w, 1 + r(5) as u32, r(560) as f64 - 20.0, r(420) as f64 - 20.0, r(60) as i32, kinds);
                    let t = &mut w.get_mut(id).unwrap().unit.as_mut().unwrap().threat;
                    t[ThreatType::AntiAir as usize] = Fx::from_bits(r(1 << 40) as i64);
                    if r(40) == 0 {
                        // Big enough to saturate a sum: order matters.
                        t[ThreatType::Overall as usize] = Fx::MAX / 3;
                    }
                    if r(6) == 0 {
                        w.get_mut(id).unwrap().unit.as_mut().unwrap().jammer = Some(JammerSpec { blips: 1 + r(2) as u32, min: Fx::ZERO, max: Fx::ZERO });
                        jammers.push(id);
                    }
                    ids.push(id);
                }
                for &id in &ids {
                    match r(20) {
                        0..=5 => w.set_position(id, FxVec3::from_f64(r(512) as f64, 0.0, r(384) as f64)),
                        6 => {
                            w.destroy(id);
                        }
                        7 if r(4) == 0 => w.get_mut(id).unwrap().cold.killed = true,
                        8 if r(6) == 0 => w.get_mut(id).unwrap().army = Some(1 + r(5) as u32),
                        9 if r(4) == 0 => w.get_mut(id).unwrap().unit.as_mut().unwrap().threat[ThreatType::Land as usize] = Fx::from_num(r(99)),
                        _ => {}
                    }
                }
                // What each brain knows changes every update; some units
                // are known by most brains for a while.
                let salt = r(u64::MAX);
                let stable = step / 10;
                let knows = move |brain: u32, e: &Entity| {
                    let h = |x: u64| (x ^ (brain as u64) << 40 ^ (e.id as u64) << 8).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58;
                    let v = if e.id % 3 == 0 { h(stable) } else { h(salt) };
                    match v {
                        0..=5 => Knowledge::Exact,
                        6..=35 => Knowledge::Detected,
                        36..=45 => Knowledge::SeenStructure,
                        _ => Knowledge::Unknown,
                    }
                };
                let mut fakes: Vec<FakeIntel> = Vec::new();
                for _ in 0..r(8) {
                    if jammers.is_empty() {
                        break;
                    }
                    let j = jammers[r(jammers.len() as u64) as usize];
                    fakes.push((1 + r(6) as u32, FAKE_ID_BASE + r(24) as u32, j, FxVec3::from_f64(r(512) as f64, 0.0, r(384) as f64), r(5) != 0));
                }
                let brains: Vec<u32> = (1..=6u32).filter(|_| r(8) != 0).collect();
                let now = 30 * step;
                // Now and then a save and load: nothing carried but the state.
                if r(15) == 0 {
                    let bytes = postcard::to_allocvec(&map).unwrap();
                    map = postcard::from_bytes(&bytes).unwrap();
                }
                map.update_with_fakes(&w, now, &brains, &knows, &fakes);
                reference.update(&map, &w, now, &brains, &knows, &fakes);
                assert!(map.cells == reference.cells, "seed {seed} step {step}: cells");
                assert!(map.known == reference.known, "seed {seed} step {step}: known");
                let memory: Vec<std::collections::BTreeMap<u32, Memory>> = map.memory.iter().map(|m| m.0.iter().map(|e| (e.id, e.m)).collect()).collect();
                assert_eq!(memory, reference.memory, "seed {seed} step {step}: memory");
                assert_eq!(postcard::to_allocvec(&map.memory).unwrap(), postcard::to_allocvec(&reference.memory).unwrap(), "seed {seed} step {step}: saved memory");
            }
        }
    }
}
