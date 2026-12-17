//! Ferry routes and the units waiting at their beacons.
//!
//! A transport's ferry order is a route: its first `Ferry` command (whose
//! beacon `transport::ferry_tasks` makes) and the `Ferry` commands queued
//! straight after it. moho's ferry task (`CUnitFerryTask`, update
//! MohoEngine.dll 0x101fa160) runs it for as long as the order stands:
//! - to the beacon (state 4, 0x101f9fa0), then at the beacon (state 0,
//!   0x101f9730): it picks up the units waiting there (0x101f90d0: its
//!   army's units in `WaitForFerry`, not assigned, not waiting for or riding
//!   a transport, that it can carry and has room for, waiting at this
//!   beacon) and, once it holds cargo and has nothing left to pick up, sets
//!   off;
//! - out along the route (state 1, 0x101f9ab0), to the last point, where it
//!   unloads (state 2, 0x101f9c10), back along it (state 3, 0x101f9e00),
//!   and to the beacon again.
//! moho takes each leg as a subtask; ours queues it as an order ahead of the
//! ferry order (`Commands::issue_front`) and steps on when it's done.
//!
//! A transport assisting a ferry beacon (a Guard order on it, the interface's
//! right click) joins its route. moho's guard task (`CUnitGuardTask`, set
//! target 0x101fc490) flags a `TRANSPORTATION` guarder of a `TRANSPORTATION`
//! or `FERRYBEACON` unit (+0x79); its update (0x101fe9b0, at 0x101fede8) then,
//! for a `FERRYBEACON` target, runs a ferry task of its own as a subtask
//! (0x101fa510, the second `CUnitFerryTask` ctor 0x101f8d30: `Ferrying`, the
//! beacon as its beacon (+0x58), assisting (+0x38), and `OnFerryPointSet`).
//! Its route (0x101f9890, assisting with the beacon as its target) is the
//! command queue of the first of its army's `TRANSPORTATION` units that is
//! `Ferrying` and whose current command's focus unit is that beacon; the
//! task ends when the beacon goes (0x101fa160). No second beacon is made.
//!
//! A transport assisting a factory ferries what it builds along its rally
//! route. The guard task's set-target flags a `TRANSPORTATION` guarder of a
//! `FACTORY` with a builder that isn't mobile (+0x78, 0x101fc5bf..0x101fc609;
//! checked before +0x79); the update runs the same ferry subtask for it. Its
//! ctor (0x101f8d30) takes such a factory as +0x50, with no beacon and not
//! assisting, and the factory's position as the pick-up point (+0x3c). Then:
//! - its route (0x101f9890, +0x50 set) is the factory's command queue (its
//!   rally orders, builder vtable +0x20 `BuilderGetFactoryCommandQueue`),
//!   read every time, so a changed rally takes at once. The out leg
//!   (0x101f9ab0) starts at the first rally order (+0x34 = 0, 0x101f982c)
//!   and steps on only while the next order is a Move (a beacon's: a
//!   Ferry), unloading at the last of those (0x101f9c10);
//! - the factory, finishing a unit (0x101e6157..0x101e63b3), walks up its
//!   assist chain (+0x4d0) and, if a guarder of the top factory is a
//!   `TRANSPORTATION` unit in `Ferrying`, issues the unit a load order onto
//!   that factory (0x101e6381), then gives it the rally orders less the
//!   leading Moves (0x101e5d30), which it rides;
//! - a load order onto a `FACTORY` (not `AIRSTAGINGPLATFORM` or
//!   `TELEPORTATION`) waits there like one onto a beacon (dispatch
//!   0x101f4aa2..0x101f4c20, wait task ctor 0x101fa720, the factory its
//!   focus); the pick-up (0x101f90d0) takes the `LAND` units waiting with
//!   the factory as their focus;
//! - at the factory with nothing to pick up, it waits while more is coming
//!   (0x101f9520): the factory building (`BuildFactory`) a blueprint it can
//!   carry and has room for, or one of its `LAND` units, made there, it can
//!   carry, with a load order next. Else, holding cargo, it sets off.
//! The guard ends with the factory, and the units waiting there with it.
//! Ours: `Route::assist` is the factory ([`factory_route`], [`more_coming`]);
//! [`ferries_from`] decides the load (any route assisting the top factory;
//! only `LAND` units, and only when the factory has rally orders).
//!
//! A unit ordered to load onto a ferry beacon (the right click, a factory's
//! rally to one, `CPlatoon:UseFerryBeacon`) waits there (moho's
//! `CUnitWaitForFerryTask`, update 0x101fa920: `WaitForFerry`, walks to the
//! beacon; once a transport is assigned it boards it (the load task); the
//! order ends when it gets off again, or if boarding fails, or the beacon
//! goes). Ours: the boarding is an order ahead of the beacon order. A failed
//! boarding puts the unit back in the queue instead (moho assigns a slot as
//! it boards, so it rarely fails; ours picks units a pass ahead, counting the
//! room of those still walking to it, and one that still finds no room would
//! otherwise stand at the beacon with no order).
//!
//! Per tick, in unit id order, from `transport::tick`.

use std::collections::BTreeMap;

use mlua::prelude::*;

use crate::engine::api::entity;
use crate::engine::api::transport;
use crate::engine::sim::command::{CommandId, CommandKind, CommandTarget, Commands};
use crate::engine::sim::entity::EntityId;
use crate::engine::sim::math::{Fx, FxVec3};

/// Where a ferrying transport is in its loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Phase {
    /// Heading for the beacon (moho state 4).
    ToBeacon,
    /// At the beacon, picking up (state 0).
    AtBeacon,
    /// Along the route, then unloading at its end (states 1, 2).
    Out,
    /// Back along it (state 3).
    Back,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Route {
    /// The route's first ferry command (the beacon's).
    pub command: CommandId,
    pub phase: Phase,
    /// The route point being flown to (moho's task +0x34).
    pub index: u32,
    /// The leg queued ahead of the ferry order, while it runs.
    pub pending: Option<CommandId>,
    /// Assisting this beacon (`command` is then the transport's Guard on
    /// it): the route is the beacon's ferry route ([`owner`]).
    #[serde(default)]
    pub assist: Option<EntityId>,
}

/// Ferrying transports.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct FerryRoutes(pub(crate) BTreeMap<EntityId, Route>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Wait {
    pub beacon: EntityId,
    /// The unit's load order onto the beacon.
    pub command: CommandId,
    /// The transport picking it up (moho's `GetAssignedTransport`).
    pub transport: Option<EntityId>,
    /// Its order boarding that transport.
    pub boarding: Option<CommandId>,
    /// Aboard (from then, getting off ends the wait).
    pub riding: bool,
}

/// Units waiting at ferry beacons.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct FerryWaits(pub(crate) BTreeMap<EntityId, Wait>);

pub(crate) fn register(lua: &Lua) {
    lua.set_app_data(FerryRoutes::default());
    lua.set_app_data(FerryWaits::default());
}

fn is(lua: &Lua, id: EntityId, name: &str) -> bool {
    let Ok(d) = crate::engine::api::categories::domain(lua) else { return false };
    let index = entity::world(lua).get(id).and_then(|e| e.category_index);
    d.named.get(name).zip(index).is_some_and(|(s, i)| s.contains(i))
}

/// Whether `id` is a live ferry beacon (`FERRYBEACON`).
pub(crate) fn is_beacon(lua: &Lua, id: EntityId) -> bool {
    entity::world(lua).get(id).is_some_and(|e| !e.destroyed && !e.cold.killed) && is(lua, id, "FERRYBEACON")
}

/// Whether `id` is a live factory a transport can ferry from: a static
/// `FACTORY` (the guard task's +0x78 rule, 0x101fc5bf..0x101fc609: a
/// builder, not mobile), and not an `AIRSTAGINGPLATFORM` or `TELEPORTATION`
/// (the load order's rule for waiting at it, 0x101f4aa2..0x101f4b48).
pub(crate) fn is_ferry_factory(lua: &Lua, id: EntityId) -> bool {
    entity::world(lua).get(id).is_some_and(|e| !e.destroyed && !e.cold.killed)
        && is(lua, id, "FACTORY")
        && !is(lua, id, "MOBILE")
        && !is(lua, id, "AIRSTAGINGPLATFORM")
        && !is(lua, id, "TELEPORTATION")
}

/// A beacon or a ferry factory: where units wait for a ferry.
fn is_ferry_point(lua: &Lua, id: EntityId) -> bool {
    is_beacon(lua, id) || is_ferry_factory(lua, id)
}

/// Whether `factory`'s finished `unit` is ferried: a transport assists
/// (guards) `factory` and is running its ferry route (moho: a
/// `TRANSPORTATION` guarder in `Ferrying`, 0x101e61ff..0x101e629b), and the
/// factory has rally orders to fly. Ours only sends `LAND` units (the only
/// ones the pick-up takes, 0x101f9140).
pub(crate) fn ferries_from(lua: &Lua, factory: EntityId, unit: EntityId) -> bool {
    let assisted = lua.app_data_ref::<FerryRoutes>().is_some_and(|r| {
        r.0.iter().any(|(&t, route)| route.assist == Some(factory) && entity::world(lua).get(t).is_some_and(|e| !e.destroyed && !e.cold.killed))
    });
    assisted && is_ferry_factory(lua, factory) && is(lua, unit, "LAND") && commands(lua).factory_queue(factory).next().is_some()
}

fn position(lua: &Lua, id: EntityId) -> Option<FxVec3> {
    entity::world(lua).get(id).filter(|e| !e.destroyed).map(|e| e.position())
}

fn commands(lua: &Lua) -> mlua::AppDataRefMut<'_, Commands> {
    lua.app_data_mut::<Commands>().expect("Commands not in app_data")
}

/// The units waiting at beacons: new ones join, finished ones leave.
pub(crate) fn waits(lua: &Lua) {
    if lua.app_data_ref::<Commands>().is_none() {
        return;
    }
    // Loads onto a beacon that aren't waiting yet. (One category and world
    // look-up for the pass: every loading unit is scanned each tick.)
    let new: Vec<(EntityId, EntityId, CommandId)> = {
        let Ok(domain) = crate::engine::api::categories::domain(lua) else { return };
        let Some(beacons) = domain.named.get("FERRYBEACON") else { return };
        let factories = domain.named.get("FACTORY");
        let c = commands(lua);
        let w = lua.app_data_ref::<FerryWaits>();
        let world = entity::world(lua);
        c.units_doing(&[CommandKind::TransportLoadUnits])
            .into_iter()
            .filter(|u| w.as_ref().is_none_or(|w| !w.0.contains_key(u)))
            .filter_map(|u| match c.current(u)?.target {
                CommandTarget::Entity(b) => Some((u, b, c.current(u)?.id)),
                _ => None,
            })
            .filter(|&(_, b, _)| {
                world.get(b).is_some_and(|e| {
                    !e.destroyed && !e.cold.killed && e.category_index.is_some_and(|i| beacons.contains(i) || factories.is_some_and(|f| f.contains(i)))
                })
            })
            .collect()
    };
    // (Factories: only the static ones a transport ferries from.)
    let new: Vec<(EntityId, EntityId, CommandId)> = new.into_iter().filter(|&(_, b, _)| is_ferry_point(lua, b)).collect();
    for (unit, beacon, command) in new {
        if let Some(mut w) = lua.app_data_mut::<FerryWaits>() {
            w.0.insert(unit, Wait { beacon, command, transport: None, boarding: None, riding: false });
        }
        transport::set_state(lua, unit, "WaitForFerry", true);
    }
    let all: Vec<(EntityId, Wait)> = lua.app_data_ref::<FerryWaits>().map(|w| w.0.iter().map(|(&u, &w)| (u, w)).collect()).unwrap_or_default();
    for (unit, mut wait) in all {
        let alive = entity::world(lua).get(unit).is_some_and(|e| !e.destroyed && !e.cold.killed);
        let queued = commands(lua).queue(unit).any(|c| c.id == wait.command);
        if !alive || !queued {
            end_wait(lua, unit, wait.command, false);
            continue;
        }
        if !is_ferry_point(lua, wait.beacon) {
            end_wait(lua, unit, wait.command, true);
            continue;
        }
        let Some(_) = wait.transport else { continue };
        let attached = entity::world(lua).get(unit).is_some_and(|e| e.attachment.is_some());
        if attached {
            if !wait.riding {
                wait.riding = true;
                if let Some(mut w) = lua.app_data_mut::<FerryWaits>() {
                    w.0.insert(unit, wait);
                }
            }
            continue;
        }
        if wait.riding {
            // Delivered.
            end_wait(lua, unit, wait.command, true);
            continue;
        }
        let boarding = wait.boarding.is_some_and(|b| commands(lua).queue(unit).any(|c| c.id == b));
        if !boarding {
            // Its boarding failed (no room after all, or the transport
            // gone): it waits at the beacon for the next transport rather
            // than giving up its ferry order.
            wait.transport = None;
            wait.boarding = None;
            if let Some(mut w) = lua.app_data_mut::<FerryWaits>() {
                w.0.insert(unit, wait);
            }
        }
    }
}

/// The wait ends (moho's wait task returns -1): its beacon gone, boarding
/// failed, or off the transport again; with `remove_order`, the beacon
/// order goes too.
fn end_wait(lua: &Lua, unit: EntityId, command: CommandId, remove_order: bool) {
    if remove_order {
        commands(lua).remove_from_queue(unit, command);
    }
    if let Some(mut w) = lua.app_data_mut::<FerryWaits>() {
        w.0.remove(&unit);
    }
    transport::set_state(lua, unit, "WaitForFerry", false);
}

/// The transport's route: the points of its ferry commands from `command`
/// on (moho's 0x101f9890 list, the consecutive ferry orders).
fn route(lua: &Lua, unit: EntityId, command: CommandId) -> Vec<FxVec3> {
    let targets: Vec<CommandTarget> = {
        let c = commands(lua);
        c.queue(unit).skip_while(|cmd| cmd.id != command).take_while(|cmd| cmd.kind == CommandKind::Ferry).map(|cmd| cmd.target).collect()
    };
    targets
        .into_iter()
        .filter_map(|t| match t {
            CommandTarget::Ground(p) => Some(p),
            CommandTarget::Entity(e) => position(lua, e),
            CommandTarget::None => None,
        })
        .collect()
}

/// Steps each ferrying transport's loop.
pub(crate) fn routes(lua: &Lua) -> LuaResult<()> {
    if lua.app_data_ref::<Commands>().is_none() {
        return Ok(());
    }
    // Ferrying: a current ferry order, or one behind the leg queued for it.
    let ferrying: Vec<(EntityId, CommandId)> = {
        let c = commands(lua);
        let routes = lua.app_data_ref::<FerryRoutes>();
        let mut out: BTreeMap<EntityId, CommandId> = BTreeMap::new();
        for u in c.units_doing(&[CommandKind::Ferry]) {
            if let Some(cmd) = c.current(u) {
                out.insert(u, cmd.id);
            }
        }
        // Transports guarding a ferry beacon or a factory (the guard task's
        // ferry subtask).
        for u in c.units_doing(&[CommandKind::Guard]) {
            if let Some(cmd) = c.current(u)
                && let CommandTarget::Entity(b) = cmd.target
                && is_ferry_point(lua, b)
                && is(lua, u, "TRANSPORTATION") {
                out.insert(u, cmd.id);
            }
        }
        if let Some(r) = routes.as_ref() {
            for (&u, route) in &r.0 {
                let current = c.current(u).map(|cmd| cmd.id);
                if current.is_some() && current == route.pending && c.queue(u).any(|cmd| cmd.id == route.command) {
                    out.insert(u, route.command);
                }
            }
        }
        out.into_iter().collect()
    };
    if let Some(mut r) = lua.app_data_mut::<FerryRoutes>() {
        r.0.retain(|u, route| ferrying.iter().any(|&(f, c)| f == *u && c == route.command));
    }
    for (unit, command) in ferrying {
        let existing = lua.app_data_ref::<FerryRoutes>().and_then(|r| r.0.get(&unit).copied());
        let mut route_state = match existing {
            Some(r) => r,
            // moho's task starts out (state 1) with cargo aboard, else for
            // the beacon (state 4).
            None => {
                let loaded = !transport::passengers(lua, unit).is_empty();
                let assist = commands(lua).get(command).filter(|c| c.kind == CommandKind::Guard).and_then(|c| match c.target {
                    CommandTarget::Entity(b) => Some(b),
                    _ => None,
                });
                if assist.is_some() {
                    // The assisting ferry task's ctor (0x101f8d30) broadcasts it too.
                    transport::ferry_point_set(lua, unit)?;
                }
                let index = first_leg(lua, assist);
                Route { command, phase: if loaded { Phase::Out } else { Phase::ToBeacon }, index, pending: None, assist }
            }
        };
        if let Some(p) = route_state.pending {
            if commands(lua).queue(unit).any(|c| c.id == p) {
                save(lua, unit, route_state);
                continue;
            }
            route_state.pending = None;
        }
        step(lua, unit, &mut route_state)?;
        save(lua, unit, route_state);
    }
    Ok(())
}

fn save(lua: &Lua, unit: EntityId, route: Route) {
    if let Some(mut r) = lua.app_data_mut::<FerryRoutes>() {
        r.0.insert(unit, route);
    }
}

fn leg(lua: &Lua, unit: EntityId, kind: CommandKind, at: FxVec3) -> CommandId {
    commands(lua).issue_front(unit, kind, CommandTarget::Ground(at), None, 0)
}

/// The transport whose ferry route an assister of `beacon` flies, and its
/// ferry command (moho's 0x101f9890, assisting): the first of `unit`'s
/// army's `TRANSPORTATION` units, in id order, ferrying with that beacon as
/// its ferry command's focus (its current order, or the one behind the leg
/// ours queues ahead of it).
fn owner(lua: &Lua, unit: EntityId, beacon: EntityId) -> Option<(EntityId, CommandId)> {
    let army = entity::world(lua).get(unit).and_then(|e| e.army);
    let mut candidates: Vec<(EntityId, CommandId)> = {
        let c = commands(lua);
        let mut v: Vec<(EntityId, CommandId)> = c.units_doing(&[CommandKind::Ferry]).into_iter().filter_map(|u| Some((u, c.current(u)?.id))).collect();
        if let Some(r) = lua.app_data_ref::<FerryRoutes>() {
            v.extend(r.0.iter().filter(|(_, r)| r.assist.is_none()).map(|(&u, r)| (u, r.command)));
        }
        v.retain(|&(u, cmd)| u != unit && c.get(cmd).is_some_and(|cmd| cmd.kind == CommandKind::Ferry && cmd.focus == Some(beacon)));
        v
    };
    candidates.sort_unstable();
    candidates.into_iter().find(|&(u, _)| {
        entity::world(lua).get(u).is_some_and(|e| !e.destroyed && !e.cold.killed && e.army == army) && is(lua, u, "TRANSPORTATION")
    })
}

/// The route point the out leg starts at: a beacon's route starts at the
/// beacon (point 0), so 1; a factory's rally route at its first rally
/// order, 0 (at-beacon state 0x101f9730: +0x34 = 0 with a factory, 1 without).
fn first_leg(lua: &Lua, assist: Option<EntityId>) -> u32 {
    if assist.is_some_and(|f| is_ferry_factory(lua, f)) { 0 } else { 1 }
}

/// A factory's ferry route (0x101f9890 with a factory, +0x50: its factory
/// command queue, `BuilderGetFactoryCommandQueue`), as far as the out leg
/// flies it: the first rally order, then the Move orders straight after it
/// (0x101f9ab0 steps on only while the next one is a Move, then unloads).
fn factory_route(lua: &Lua, factory: EntityId) -> Vec<FxVec3> {
    let targets: Vec<CommandTarget> = {
        let c = commands(lua);
        let mut q = c.factory_queue(factory);
        let first = q.next();
        first.into_iter().chain(q.take_while(|cmd| cmd.kind == CommandKind::Move)).map(|cmd| cmd.target).collect()
    };
    targets
        .into_iter()
        .filter_map(|t| match t {
            CommandTarget::Ground(p) => Some(p),
            CommandTarget::Entity(e) => position(lua, e),
            CommandTarget::None => None,
        })
        .collect()
}

/// The room left on `transport`: its free storage, or its attach points
/// less those reserved, and less those of the units already taken on
/// (assigned, still on their way to it).
struct Room {
    storage: u32,
    left: i64,
    layout: crate::engine::sim::carry::Layout,
    taken: Vec<u32>,
}

impl Room {
    fn new(lua: &Lua, transport_id: EntityId) -> Self {
        let storage = transport::storage_slots(lua, transport_id);
        let left = storage.saturating_sub(transport::stored_units(lua, transport_id).len() as u32) as i64;
        let layout = transport::layout(lua, transport_id);
        let taken = transport::reserved(lua, transport_id, &layout);
        let mut room = Room { storage, left, layout, taken };
        let mut coming: Vec<EntityId> = lua
            .app_data_ref::<FerryWaits>()
            .map(|w| w.0.iter().filter(|(_, w)| w.transport == Some(transport_id) && !w.riding).map(|(&u, _)| u).collect())
            .unwrap_or_default();
        by_size(lua, &mut coming);
        let beaming = |lua: &Lua, u: EntityId| lua.app_data_ref::<transport::Beaming>().is_some_and(|b| b.contains(u));
        for unit in coming {
            let aboard = entity::world(lua).get(unit).is_some_and(|e| e.attachment.is_some());
            if aboard || beaming(lua, unit) {
                continue;
            }
            room.take(transport::class_of(lua, unit));
        }
        room
    }

    /// Takes room for a unit of transport class `class`; false if none.
    fn take(&mut self, class: u8) -> bool {
        if self.storage > 0 {
            self.left -= 1;
            return self.left >= 0;
        }
        match self.layout.assign(class, &self.taken) {
            Some((_, held)) => {
                self.taken.extend(held);
                true
            }
            None => false,
        }
    }

    fn fits(&self, class: u8) -> bool {
        if self.storage > 0 { self.left > 0 } else { self.layout.assign(class, &self.taken).is_some() }
    }
}

/// Largest first, as they board (`transport::load_aboard`), so the room
/// counted is the room they find.
fn by_size(lua: &Lua, units: &mut [EntityId]) {
    units.sort_by_key(|&u| (std::cmp::Reverse(transport::class_of(lua, u)), u));
}

/// A blueprint as the carry rule sees a unit of it: its motion type,
/// `COMMAND`, and `Transport.TransportClass` (1 when unset).
fn passenger_of_blueprint(lua: &Lua, bp_id: &str) -> Option<crate::engine::sim::carry::Passenger> {
    let bp = entity::blueprint_table(lua, crate::engine::api::blueprints::BlueprintKind::Unit, bp_id).ok()?;
    let motion: Option<String> = bp.get::<Option<LuaTable>>("Physics").ok().flatten().and_then(|p| p.get("MotionType").ok());
    let class = bp
        .get::<Option<LuaTable>>("Transport")
        .ok()
        .flatten()
        .and_then(|t| t.get::<Option<f64>>("TransportClass").ok().flatten())
        .map_or(1, |n| n.clamp(0.0, 255.0) as u8);
    let commander = bp
        .get::<Option<LuaTable>>("Categories")
        .ok()
        .flatten()
        .is_some_and(|c| c.sequence_values::<String>().any(|v| v.is_ok_and(|v| v == "COMMAND")));
    let motion = motion.unwrap_or_default();
    Some(crate::engine::sim::carry::Passenger { mobile: !motion.is_empty() && motion != "RULEUMT_None", air: motion == "RULEUMT_Air", commander, class })
}

/// Whether a transport at `factory` with nothing to pick up waits for more
/// (0x101f9520): the factory is building a unit it can carry and has room
/// for (its current order a BuildFactory, `+0x98 == 7`, of that blueprint),
/// or one of its army's `LAND` units it can carry and has room for, made by
/// the factory, is on its way with a load order onto it next (moho reads
/// the unit's creator, +0x4a8; ours, the load order's target).
fn more_coming(lua: &Lua, transport_id: EntityId, factory: EntityId) -> bool {
    let room = Room::new(lua, transport_id);
    let fits = |lua: &Lua, u: EntityId| {
        let (passenger, carrier) = transport::carry_sides(lua, u, transport_id);
        crate::engine::sim::carry::can_carry(&passenger, &carrier) && room.fits(passenger.class)
    };
    // The unit it's building, once started (ours can have no build order
    // current while a counted order's last unit is built).
    let job = lua.app_data_ref::<crate::engine::api::construction::Builds>().and_then(|b| b.target(factory));
    if let Some(u) = job
        && entity::world(lua).get(u).is_some_and(|e| !e.destroyed && e.fraction_complete < Fx::ONE)
        && is(lua, u, "LAND")
        && fits(lua, u) {
        return true;
    }
    let (_, carrier) = transport::carry_sides(lua, transport_id, transport_id);
    let building = {
        let c = commands(lua);
        c.current(factory).filter(|cmd| cmd.kind == CommandKind::BuildFactory).and_then(|cmd| cmd.blueprint.clone())
    };
    if let Some(bp) = building
        && let Some(p) = passenger_of_blueprint(lua, &bp)
        && crate::engine::sim::carry::can_carry(&p, &carrier)
        && room.fits(p.class) {
        return true;
    }
    let army = entity::world(lua).get(transport_id).and_then(|e| e.army);
    let rolling: Vec<EntityId> = {
        let c = commands(lua);
        c.units_doing(&[CommandKind::Move])
            .into_iter()
            .filter(|&u| c.queue(u).nth(1).is_some_and(|cmd| cmd.kind == CommandKind::TransportLoadUnits && cmd.target == CommandTarget::Entity(factory)))
            .collect()
    };
    rolling.into_iter().any(|u| {
        // (Not aboard: one riding is on its load order, not rolling off.
        // It may still hang off the factory the tick it's finished.)
        let ok = entity::world(lua).get(u).is_some_and(|e| !e.destroyed && e.army == army);
        ok && is(lua, u, "LAND") && fits(lua, u)
    })
}

fn step(lua: &Lua, unit: EntityId, r: &mut Route) -> LuaResult<()> {
    let (points, beacon) = match r.assist {
        // Assisting a factory: its rally route, picking up at the factory.
        Some(f) if is_ferry_factory(lua, f) => (factory_route(lua, f), Some(f)),
        Some(b) => match owner(lua, unit, b) {
            Some((u, cmd)) => (route(lua, u, cmd), Some(b).filter(|&b| is_beacon(lua, b))),
            None => return Ok(()),
        },
        None => (route(lua, unit, r.command), commands(lua).get(r.command).and_then(|c| c.focus).filter(|&b| is_beacon(lua, b))),
    };
    let factory = r.assist.filter(|&f| Some(f) == beacon && is_ferry_factory(lua, f));
    let Some(&start) = points.first() else { return Ok(()) };
    match r.phase {
        // To the beacon (moho moves unless already in reach: 0x101f9fa0).
        Phase::ToBeacon => {
            let at = beacon.and_then(|b| position(lua, b)).unwrap_or(start);
            let near = position(lua, unit).is_some_and(|p| {
                let (dx, dz) = (p.x - at.x, p.z - at.z);
                dx * dx + dz * dz <= Fx::from_num(4)
            });
            if !near {
                r.pending = Some(leg(lua, unit, CommandKind::Move, at));
            }
            r.phase = Phase::AtBeacon;
        }
        Phase::AtBeacon => {
            if let Some(b) = beacon {
                pick_up(lua, unit, b);
            }
            let boarding = lua.app_data_ref::<FerryWaits>().is_some_and(|w| w.0.values().any(|w| w.transport == Some(unit) && !w.riding));
            if !boarding && factory.is_some_and(|f| more_coming(lua, unit, f)) {
                return Ok(());
            }
            if !boarding && !transport::passengers(lua, unit).is_empty() {
                r.phase = Phase::Out;
                r.index = first_leg(lua, r.assist);
            }
        }
        // Out along the route to its last point, unloading there (0x101f9ab0,
        // 0x101f9c10).
        Phase::Out => {
            let n = points.len() as u32;
            if r.index + 1 < n {
                r.pending = Some(leg(lua, unit, CommandKind::Move, points[r.index as usize]));
                r.index += 1;
            } else {
                r.index = r.index.min(n - 1);
                r.pending = Some(leg(lua, unit, CommandKind::TransportUnloadUnits, points[r.index as usize]));
                r.phase = Phase::Back;
            }
        }
        // Back along it, then to the beacon (0x101f9e00).
        Phase::Back => {
            if r.index > 0 {
                r.index -= 1;
                r.pending = Some(leg(lua, unit, CommandKind::Move, points[r.index as usize]));
            } else {
                r.phase = Phase::ToBeacon;
            }
        }
    }
    Ok(())
}

/// The units waiting at `beacon` that `transport` takes, in id order (moho
/// collects its army's in its unit list's order): not assigned yet, not
/// aboard, that it can carry (the shared rule, `sim::carry`) and has room
/// for (a free attach point, `transport::layout`, or storage, less those
/// already taken this pass). Each boards it (an order ahead of its beacon order).
fn pick_up(lua: &Lua, transport_id: EntityId, beacon: EntityId) {
    let army = entity::world(lua).get(transport_id).and_then(|e| e.army);
    let mut waiting: Vec<EntityId> = lua
        .app_data_ref::<FerryWaits>()
        .map(|w| w.0.iter().filter(|(_, w)| w.beacon == beacon && w.transport.is_none()).map(|(&u, _)| u).collect())
        .unwrap_or_default();
    if waiting.is_empty() {
        return;
    }
    by_size(lua, &mut waiting);
    // Units it took on earlier passes still on their way to it hold their
    // room too (else it took more than it holds, and the extra ones' boarding
    // failed).
    let mut room = Room::new(lua, transport_id);
    for unit in waiting {
        let ok = {
            let w = entity::world(lua);
            w.get(unit).is_some_and(|e| e.army == army && e.attachment.is_none() && !e.destroyed)
        };
        if !ok {
            continue;
        }
        let (passenger, carrier) = transport::carry_sides(lua, unit, transport_id);
        if !crate::engine::sim::carry::can_carry(&passenger, &carrier) {
            continue;
        }
        if !room.fits(transport::class_of(lua, unit)) {
            continue;
        }
        room.take(transport::class_of(lua, unit));
        let boarding = commands(lua).issue_front(unit, CommandKind::TransportLoadUnits, CommandTarget::Entity(transport_id), None, 0);
        if let Some(mut w) = lua.app_data_mut::<FerryWaits>()
            && let Some(wait) = w.0.get_mut(&unit) {
            wait.transport = Some(transport_id);
            wait.boarding = Some(boarding);
        }
    }
}

/// How many units wait at beacons, and how many of them ride a transport
/// (tests, diagnostics).
pub fn waiting(lua: &Lua) -> (usize, usize) {
    lua.app_data_ref::<FerryWaits>().map_or((0, 0), |w| (w.0.len(), w.0.values().filter(|w| w.riding).count()))
}

/// The waiting units and their beacon orders, in unit order (the
/// transport pass leaves those orders to [`waits`]).
pub(crate) fn beacon_orders(lua: &Lua) -> Vec<(EntityId, CommandId)> {
    lua.app_data_ref::<FerryWaits>().map(|w| w.0.iter().map(|(&u, w)| (u, w.command)).collect()).unwrap_or_default()
}
