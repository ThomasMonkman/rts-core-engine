//! The held right button's formation preview (moho's `UnitFormationPreview`):
//! where each selected unit will stand and which way the formation faces,
//! drawn as world lines while the button is held.
//!
//! The slots are the sim's own: the interface's Lua state runs FAF's
//! `formations.lua` through the sim's step (`UserVm::formation_layout` ->
//! `api::formation::lay_out`), and the result is placed with
//! `api::formation::place`, the function the sim places the order with, at
//! the order's whole-degree facing. So what is drawn is what the order
//! will lay out (for units that haven't moved since; the sim assigns
//! slots from where they are when it runs the order). The script runs
//! once per selection and formation; turning the formation only places
//! it again (no Lua, no path search). Presentation only.

use std::sync::Arc;

use glam::Vec3;
use rts_core_engine::engine::api::debug_draw::{DebugCircle, DebugDraw, DebugLine};
use rts_core_engine::engine::api::formation::{place, RawGroup};
use rts_core_engine::engine::sim::math::FxVec3;

use super::player::FormationPreviewRequest;

/// Slot ring colour (ARGB), its facing tick, the formation's facing arrow.
const SLOT_COLOR: u32 = 0xc0_40_e0_60;
const FACING_COLOR: u32 = 0xe0_ff_ff_ff;

#[derive(Default)]
pub struct FormationPreview {
    /// The layout and what it was made for (units, formation).
    layout: Option<(Vec<u32>, &'static str, Option<Vec<RawGroup>>)>,
    /// The request last drawn.
    drawn: Option<FormationPreviewRequest>,
    /// Each unit's slot (world x, z), unit order, as last placed.
    pub slots: Vec<(u32, [f32; 2])>,
    /// The lines drawn into the world views (`None`: no preview).
    pub draw: Option<Arc<DebugDraw>>,
}

impl FormationPreview {
    /// The preview for `request` (`None`: none shows): laid out through
    /// `layout` (the interface's `formation_layout`) when the units or the
    /// formation changed, placed again when the anchor or facing did;
    /// `height` gives the ground under a point.
    pub fn update(&mut self, request: Option<FormationPreviewRequest>, layout: impl FnOnce(&str, &[(u32, [f32; 3], f32)]) -> Option<Vec<RawGroup>>, height: impl Fn(f32, f32) -> f32) {
        let Some(request) = request else {
            self.drawn = None;
            self.slots.clear();
            self.draw = None;
            return;
        };
        if self.drawn.as_ref() == Some(&request) {
            return;
        }
        let ids: Vec<u32> = request.units.iter().map(|u| u.0).collect();
        if !self.layout.as_ref().is_some_and(|(u, f, _)| *u == ids && *f == request.formation) {
            self.layout = Some((ids, request.formation, layout(request.formation, &request.units)));
        }
        let groups = self.layout.as_ref().and_then(|l| l.2.as_deref()).unwrap_or_default();
        self.slots = slots(groups, request.anchor, request.facing);
        self.draw = Some(Arc::new(lines(&self.slots, groups, request.anchor, request.facing, height)));
        self.drawn = Some(request);
    }
}

/// The order's target as the sim gets it (`PlayerControl::order_at`).
fn target(anchor: Vec3) -> FxVec3 {
    FxVec3::from_f64(anchor.x as f64, anchor.y as f64, anchor.z as f64)
}

/// Each unit's slot (world x, z) for `groups` round `anchor` facing
/// `facing` degrees, as the sim places the order; unit order.
pub fn slots(groups: &[RawGroup], anchor: Vec3, facing: i32) -> Vec<(u32, [f32; 2])> {
    let at = target(anchor);
    let mut out: Vec<(u32, [f32; 2])> = place(groups, at, Some(f64::from(facing)))
        .into_iter()
        .flat_map(|g| g.slots)
        .map(|s| (s.unit, [(at.x + s.dx).to_num::<f32>(), (at.z + s.dz).to_num::<f32>()]))
        .collect();
    out.sort_unstable_by_key(|s| s.0);
    out
}

/// The preview's lines: a ring per slot (half the group's spacing) with a
/// tick the way the formation faces, and an arrow from the anchor.
fn lines(slots: &[(u32, [f32; 2])], groups: &[RawGroup], anchor: Vec3, facing: i32, height: impl Fn(f32, f32) -> f32) -> DebugDraw {
    let (s, c) = (facing as f32).to_radians().sin_cos();
    let radius = groups.iter().map(|g| g.scale.to_num::<f32>()).fold(f32::INFINITY, f32::min);
    let radius = if radius.is_finite() { radius * 0.3 } else { 1.0 };
    let mut d = DebugDraw::default();
    for &(_, [x, z]) in slots {
        let y = height(x, z) + 0.1;
        d.circles.push(DebugCircle { center: [x, y, z], radius, color: SLOT_COLOR, width: 0.0, min_px: 2.0 });
        d.lines.push(DebugLine { a: [x, y, z], b: [x + s * radius * 1.5, y, z + c * radius * 1.5], color: SLOT_COLOR, width: 0.0, min_px: 2.0 });
    }
    let length = radius * 6.0;
    let y = height(anchor.x, anchor.z) + 0.1;
    let tip = [anchor.x + s * length, y, anchor.z + c * length];
    d.lines.push(DebugLine { a: [anchor.x, y, anchor.z], b: tip, color: FACING_COLOR, width: 0.0, min_px: 2.0 });
    // The arrow head.
    for side in [-1.0f32, 1.0] {
        let (hs, hc) = ((facing as f32).to_radians() + std::f32::consts::PI + side * 0.5).sin_cos();
        d.lines.push(DebugLine { a: tip, b: [tip[0] + hs * radius * 2.0, y, tip[2] + hc * radius * 2.0], color: FACING_COLOR, width: 0.0, min_px: 2.0 });
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use rts_core_engine::engine::sim::formation::{Member, RawSlot};
    use rts_core_engine::engine::sim::math::Fx;

    fn group() -> RawGroup {
        let member = |id: u32, x: f64| Member { id, position: FxVec3::from_f64(x, 0.0, 0.0), category: None, max_speed: Fx::ONE, facing: Fx::ZERO };
        let slot = |x: f64| RawSlot { x: Fx::from_num(x), z: Fx::ZERO, filter: None, rotate: true };
        RawGroup { members: vec![member(1, -10.0), member(2, 10.0)], slots: vec![slot(-1.0), slot(1.0)], scale: Fx::from_num(3), surface: true }
    }

    fn request(facing: i32) -> FormationPreviewRequest {
        FormationPreviewRequest { units: vec![(1, [-10.0, 0.0, 0.0], 0.0), (2, [10.0, 0.0, 0.0], 0.0)], formation: "AttackFormation", anchor: Vec3::new(100.0, 0.0, 50.0), facing }
    }

    /// The script runs once per selection and formation: turning the
    /// formation only places it again.
    #[test]
    fn turning_the_formation_lays_it_out_once() {
        let mut p = FormationPreview::default();
        let mut calls = 0;
        for facing in [0, 0, 180, 90] {
            p.update(
                Some(request(facing)),
                |_, _| {
                    calls += 1;
                    Some(vec![group()])
                },
                |_, _| 0.0,
            );
        }
        assert_eq!(calls, 1);
        // Facing east (+x), the row runs north-south: x across is -z.
        let at = |id: u32| p.slots.iter().find(|s| s.0 == id).unwrap().1;
        assert!((at(1)[0] - 100.0).abs() < 1e-3 && (at(2)[0] - 100.0).abs() < 1e-3, "{:?}", p.slots);
        assert!(p.draw.as_ref().is_some_and(|d| d.circles.len() == 2));
        p.update(None, |_, _| unreachable!(), |_, _| 0.0);
        assert!(p.draw.is_none() && p.slots.is_empty());
    }
}
