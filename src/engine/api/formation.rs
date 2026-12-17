//! Formation orders: asks FAF's `/lua/formations.lua` for the layout and
//! turns it into per-unit slots (`sim::formation`).
//!
//! Like the engine, surface units and air units are laid out by separate
//! calls (FAF's `CalculateSizes` comment), each scaled by its own largest
//! footprint + 2 and capped at its own slowest unit. The function gets the
//! units as a 0-based array (`GetCachedResults` compares from index 0).
//! Runs once per order, not per tick. Any failure (unknown formation, script
//! error) leaves the order without slots: units then go to the target as for
//! a plain order.
//!
//! The work is split so the interface's formation preview (the held right
//! button, `render::formation_preview`) lays out exactly what the order
//! will: [`lay_out`] runs the script on any Lua state (the sim's with its
//! units, the user layer's with its `UserUnit`s, as moho's preview runs it
//! in the user state) and [`place`] turns that into slots round a target
//! at a heading. Both are the sim's own steps.

use mlua::prelude::*;

use crate::engine::api::entity::{object, world};
use crate::engine::sim::command::FormationSlot;
use crate::engine::sim::entity::EntityId;
use crate::engine::sim::formation::{assign, heading_towards, Member, RawSlot, Travel};
use crate::engine::sim::math::{from_lua, Fx, FxVec3};
use crate::engine::sim::movement::MotionKind;

/// Names meaning "no formation".
fn is_none(name: &str) -> bool {
    matches!(name.to_ascii_lowercase().as_str(), "" | "none" | "noformation")
}

/// A unit to lay out: its member data, its footprint (FAF's
/// `Footprint.SizeMax`, [`footprint_size`]) and its object in the Lua state
/// the script runs in.
pub struct LayoutUnit {
    pub member: Member,
    pub footprint: Fx,
    pub object: LuaValue,
}

/// One group's layout as the script gave it, before it's placed.
#[derive(Clone, Debug)]
pub struct RawGroup {
    /// In id order.
    pub members: Vec<Member>,
    pub slots: Vec<RawSlot>,
    /// Formation units to world units: the group's largest footprint + 2.
    pub scale: Fx,
    /// Surface group (else air).
    pub surface: bool,
}

/// One group placed round a target ([`place`]).
#[derive(Clone, Debug)]
pub struct PlacedGroup {
    pub slots: Vec<FormationSlot>,
    pub heading: Fx,
    pub surface: bool,
    pub scale: Fx,
}

/// The formation function `name` of `/lua/formations.lua` in `lua` (`None`
/// for no formation, an unknown one, or a module that fails to load).
pub fn layout_function(lua: &Lua, name: Option<&str>) -> LuaResult<Option<LuaFunction>> {
    let Some(name) = name.filter(|n| !is_none(n)) else { return Ok(None) };
    let import: LuaFunction = lua.globals().get("import")?;
    let module: LuaTable = match import.call("/lua/formations.lua") {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!(error = %e, "formations.lua failed to load; ordering without formation");
            return Ok(None);
        }
    };
    // A raw read: FAF's module environments raise on a name that isn't
    // there (`/lua/system/config.lua`), and maps name formations FAF has
    // dropped ('TravellingFormation', 'SixWideFormation').
    let layout = module.raw_get::<Option<LuaFunction>>(name)?;
    if layout.is_none() {
        tracing::warn!(name, "unknown formation; ordering without formation");
    }
    Ok(layout)
}

/// FAF's `Footprint.SizeMax` of blueprint `id` (blueprints-units.lua):
/// what its `CalculateSizes` compensates for. FAF computes it before the
/// engine fills in default footprints, so blueprints without a `Footprint`
/// (most tanks, the Fatboy) count as 1 there; using the filled-in size
/// scaled such groups by up to 10/3.
pub fn footprint_size(lua: &Lua, id: &str) -> LuaResult<Option<Fx>> {
    Ok(lua
        .globals()
        .raw_get::<Option<LuaTable>>("__blueprints")?
        .and_then(|b| b.raw_get::<Option<LuaTable>>(id).ok().flatten())
        .and_then(|bp| bp.raw_get::<Option<LuaTable>>("Footprint").ok().flatten())
        .and_then(|fp| fp.raw_get::<Option<f64>>("SizeMax").ok().flatten())
        .map(from_lua))
}

/// Runs formation `layout` (named `name`, for the log) for the surface and
/// the air units, each in id order; groups of fewer than two are left out.
/// `None` when the script fails (the order then has no formation).
pub fn lay_out(lua: &Lua, layout: &LuaFunction, name: &str, surface: Vec<LayoutUnit>, air: Vec<LayoutUnit>) -> LuaResult<Option<Vec<RawGroup>>> {
    let mut out = Vec::new();
    for (surface_group, mut group) in [(true, surface), (false, air)] {
        if group.len() < 2 {
            continue;
        }
        group.sort_by_key(|g| g.member.id);
        let largest = group.iter().map(|g| g.footprint).max().unwrap_or(Fx::ONE);
        let list = lua.create_table_with_capacity(0, group.len())?;
        for (i, g) in group.iter().enumerate() {
            list.raw_set(i as i64, g.object.clone())?;
        }
        let result: LuaTable = match layout.call(list) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(name, error = %e, "formation script failed; ordering without formation");
                return Ok(None);
            }
        };
        let mut slots = Vec::with_capacity(group.len());
        for entry in result.sequence_values::<LuaValue>() {
            let LuaValue::Table(t) = entry? else { continue };
            let filter = match t.raw_get::<LuaValue>(3)? {
                LuaValue::UserData(u) => u.borrow::<crate::engine::api::categories::EntityCategory>().ok().map(|c| c.0.clone()),
                _ => None,
            };
            slots.push(RawSlot {
                x: from_lua(t.raw_get::<Option<f64>>(1)?.unwrap_or(0.0)),
                z: from_lua(t.raw_get::<Option<f64>>(2)?.unwrap_or(0.0)),
                filter,
                rotate: t.raw_get::<Option<bool>>(5)?.unwrap_or(true),
            });
        }
        tracing::debug!(name, units = group.len(), slots = slots.len(), "formation laid out");
        out.push(RawGroup { members: group.into_iter().map(|g| g.member).collect(), slots, scale: largest + Fx::from_num(2), surface: surface_group });
    }
    Ok(Some(out))
}

/// The heading of a formation facing `degrees` (0 = south / +z, 90 = east
/// / +x), else the way `members` travel to `target`.
pub fn heading(degrees: Option<f64>, members: &[Member], target: FxVec3) -> Fx {
    match degrees {
        Some(d) => from_lua(d.to_radians()),
        None => heading_towards(members, target),
    }
}

/// `groups` placed round `target` facing `degrees` (see [`heading`]): each
/// slot given its unit (`sim::formation::assign`).
pub fn place(groups: &[RawGroup], target: FxVec3, degrees: Option<f64>) -> Vec<PlacedGroup> {
    groups
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let heading = heading(degrees, &g.members, target);
            PlacedGroup { slots: assign(heading, g.scale, &g.slots, &g.members, i as u8), heading, surface: g.surface, scale: g.scale }
        })
        .collect()
}

/// Slots for `units` in formation `name` around `target`, and each formed
/// group's travelling formation (index = `FormationSlot::group`). `degrees`
/// is the final facing (0 = south, 90 = east); `None` faces the direction
/// of travel.
pub fn plan(lua: &Lua, units: &[EntityId], name: Option<&str>, target: FxVec3, degrees: Option<f64>) -> LuaResult<(Vec<FormationSlot>, Vec<Travel>)> {
    let Some(layout) = layout_function(lua, name)? else { return Ok(Default::default()) };
    // Surface and air groups.
    let (mut surface, mut air) = (Vec::new(), Vec::new());
    {
        let mut ids = units.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let mut found = Vec::with_capacity(ids.len());
        {
            let w = world(lua);
            for id in ids {
                let Some(e) = w.get(id).filter(|e| !e.destroyed) else { continue };
                let Some(u) = e.unit.as_deref() else { continue };
                let m = Member { id, position: e.position(), category: e.category_index, max_speed: u.motion_params.max_speed.saturating_mul(u.motion_params.kind.speed_mult(u.motion.speed)), facing: e.orientation.heading() };
                found.push((m, e.cold.blueprint_id.clone(), u.radius * 2, u.motion_params.kind));
            }
        }
        for (m, bp, fallback, kind) in found {
            let footprint = footprint_size(lua, bp.as_str())?.unwrap_or(fallback);
            let Some(obj) = object(lua, m.id)? else { continue };
            let unit = LayoutUnit { member: m, footprint, object: LuaValue::Table(obj) };
            match kind {
                MotionKind::None => {}
                MotionKind::Air => air.push(unit),
                _ => surface.push(unit),
            }
        }
    }
    let Some(groups) = lay_out(lua, &layout, name.unwrap_or_default(), surface, air)? else { return Ok(Default::default()) };
    let mut out = Vec::with_capacity(units.len());
    let mut travel = Vec::new();
    for g in place(&groups, target, degrees) {
        let cap = g.slots.first().map_or(Fx::ZERO, |s| s.speed_cap);
        let mut t = Travel::new(target, g.heading, cap, g.surface);
        t.issued = crate::engine::api::sim_time::current_tick(lua);
        // The layout's real spacing: the closest pair of consecutive slots
        // (FAF lists a row's slots side by side), at least the scale.
        t.spacing = g
            .slots
            .windows(2)
            .map(|w| crate::engine::sim::math::sqrt((w[1].lx - w[0].lx).saturating_mul(w[1].lx - w[0].lx).saturating_add((w[1].lz - w[0].lz).saturating_mul(w[1].lz - w[0].lz))))
            .filter(|d| *d > Fx::ONE / 2)
            .min()
            .unwrap_or(g.scale)
            .max(g.scale);
        travel.push(t);
        out.extend(g.slots);
    }
    Ok((out, travel))
}
