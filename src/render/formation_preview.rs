//! The held right button's formation preview (moho's `UnitFormationPreview`):
//! each selected unit shown where it will stand, as the base game draws it
//! while the button is held (nothing before the hold's 0.5 s, nothing else:
//! no lines, no arrow, no text).
//!
//! What moho draws (MohoEngine.dll, static), once the session's formation
//! countdown is out, for every selected unit that is alive and in the
//! formation:
//! - its mesh at its slot (0x1041e2b0), with the mesh technique
//!   `UnitFormationPreview` (FAF's `mesh.fx`: `VertexNormalVS` +
//!   `UnitPlacePS`, the build placement ghost's: the instance colour lit by
//!   the sun, alpha 0.2, after the water and the effects), instance colour
//!   ARGB `0xD8D8D800` (yellow 216, 216, 0; 0x1041e6f9), at the blueprint's
//!   `Display.UniformScale`, turned by the formation's orientation (every
//!   ghost faces the way the formation does);
//! - where that mesh is past its last LOD cutoff, its strategic icon instead
//!   (0x10420b54, in the strategic icons' pass, technique
//!   `TStrategicFormationIcon`: the icons' own `StrategicIconPS`): the
//!   blueprint's `_over` texture (0x10421df3, the hovered state's) in the
//!   army's colour, at the texture's size, no underlay, never flashing. (The
//!   engine halves the vertex alpha, 0x10422297; the pixel shader takes its
//!   alpha from the texture, so nothing shows of that.)
//!
//! Both stand at the slot's x, z on the surface (the terrain, or the water
//! over it) raised by the blueprint's `SizeY` + `Physics.Elevation`
//! (0x1041e437, 0x10420e0a): ghosts float their own height above the
//! ground, aircraft's at their flying height.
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

use glam::{Mat4, Quat, Vec3};
use rts_core_engine::engine::api::formation::{place, RawGroup};
use rts_core_engine::engine::sim::math::FxVec3;

use super::camera::LodPlane;
use super::player::FormationPreviewRequest;
use super::ui::IconQuad;

/// The ghosts' instance colour: moho's `0xD8D8D800` (ARGB; `UnitPlacePS`
/// replaces the alpha with 0.2).
pub const GHOST_COLOR: [f32; 3] = [216.0 / 255.0, 216.0 / 255.0, 0.0];

/// A unit's ghost at its slot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FormationGhost {
    /// Blueprint index (`Snapshot::blueprints`).
    pub blueprint: u32,
    pub position: Vec3,
    /// Whole degrees the formation faces (0 = south / +z, 90 = east).
    pub facing: i32,
}

impl FormationGhost {
    /// Its mesh's transform at the blueprint's uniform `scale`: the model's
    /// forward (+z) turned to the formation's facing.
    pub fn model(&self, scale: f32) -> Mat4 {
        Mat4::from_scale_rotation_translation(Vec3::splat(scale), Quat::from_rotation_y((self.facing as f32).to_radians()), self.position)
    }
}

/// Where a unit shows at slot (`x`, `z`): on the `surface` there, raised by
/// its blueprint's `SizeY` and `Physics.Elevation`.
pub fn slot_position(x: f32, z: f32, surface: f32, size_y: f32, elevation: f32) -> Vec3 {
    Vec3::new(x, surface + size_y + elevation, z)
}

/// A view shows the unit at `at` as its strategic icon, not its ghost: its
/// mesh there is past its last LOD `cutoff` (moho skips the icon while
/// `cutoff > metric`, 0x10420e83).
pub fn iconic(lod: &LodPlane, at: Vec3, cutoff: f32) -> bool {
    lod.metric(at) >= cutoff
}

/// A slot's icon centred on window pixel `centre`: the `_over` texture
/// (`size` texels) at its own size, corners on whole pixels, cut to the
/// view's rectangle `clip`; `None` when nothing of it is in the view.
pub fn slot_icon(centre: [f32; 2], size: (u32, u32), icon_scale: f32, ui_scale: f32, clip: [f32; 4], texture: &std::sync::Arc<str>, color: [f32; 3]) -> Option<IconQuad> {
    let (hw, hh) = super::overlays::icon_half_size(size, icon_scale, ui_scale);
    let rect = super::overlays::pixel_rect(centre[0], centre[1], hw, hh);
    let (rect, uv) = super::overlays::clip_quad(rect, clip).filter(|_| rect[2] > rect[0] && rect[3] > rect[1])?;
    Some(IconQuad { rect, uv, texture: texture.clone(), color })
}

#[derive(Default)]
pub struct FormationPreview {
    /// The layout and what it was made for (units, formation).
    layout: Option<(Vec<u32>, &'static str, Option<Vec<RawGroup>>)>,
    /// The request last placed.
    drawn: Option<FormationPreviewRequest>,
    /// Each unit's slot (world x, z), unit order, as last placed.
    pub slots: Vec<(u32, [f32; 2])>,
}

impl FormationPreview {
    /// The preview for `request` (`None`: none shows): laid out through
    /// `layout` (the interface's `formation_layout`) when the units or the
    /// formation changed, placed again when the anchor or facing did.
    pub fn update(&mut self, request: Option<FormationPreviewRequest>, layout: impl FnOnce(&str, &[(u32, [f32; 3], f32)]) -> Option<Vec<RawGroup>>) {
        let Some(request) = request else {
            self.drawn = None;
            self.slots.clear();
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
        self.drawn = Some(request);
    }

    /// The facing the slots were placed at (while a preview shows).
    pub fn facing(&self) -> Option<i32> {
        self.drawn.as_ref().map(|r| r.facing)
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
            p.update(Some(request(facing)), |_, _| {
                calls += 1;
                Some(vec![group()])
            });
        }
        assert_eq!(calls, 1);
        // Facing east (+x), the row runs north-south: x across is -z.
        let at = |id: u32| p.slots.iter().find(|s| s.0 == id).unwrap().1;
        assert!((at(1)[0] - 100.0).abs() < 1e-3 && (at(2)[0] - 100.0).abs() < 1e-3, "{:?}", p.slots);
        assert_eq!(p.facing(), Some(90));
        p.update(None, |_, _| unreachable!());
        assert!(p.facing().is_none() && p.slots.is_empty());
    }

    /// A ghost stands on the surface raised by the unit's height and flying
    /// height, at its blueprint's scale, its nose the way the formation
    /// faces.
    #[test]
    fn a_ghost_floats_its_height_up_and_faces_the_formation() {
        let position = slot_position(10.0, 20.0, 5.0, 0.75, 18.0);
        assert_eq!(position, Vec3::new(10.0, 23.75, 20.0));
        for (facing, nose) in [(0, Vec3::Z), (90, Vec3::X), (180, Vec3::NEG_Z), (270, Vec3::NEG_X)] {
            let m = FormationGhost { blueprint: 0, position, facing }.model(0.5);
            assert!((m.transform_vector3(Vec3::Z) - nose * 0.5).length() < 1e-5, "facing {facing}");
            assert!((m.transform_point3(Vec3::ZERO) - position).length() < 1e-5);
        }
        assert_eq!(GHOST_COLOR.map(|c| (c * 255.0).round() as u8), [0xd8, 0xd8, 0x00]);
    }

    /// Past its mesh's last LOD cutoff a slot shows the icon, within it the
    /// ghost; the icon is the texture's size on whole pixels, cut to the
    /// view.
    #[test]
    fn a_slot_past_its_mesh_cutoff_shows_the_icon() {
        let lod = LodPlane::new(Vec3::new(0.0, 100.0, 0.0), Vec3::ZERO, 2.0);
        assert!(!iconic(&lod, Vec3::new(0.0, 0.0, 0.0), 215.0), "metric 200: the ghost");
        assert!(iconic(&lod, Vec3::new(0.0, -10.0, 0.0), 215.0), "metric 220: the icon");
        assert!(!iconic(&lod, Vec3::new(0.0, -10.0, 0.0), f32::MAX), "no cutoff: never");
        let texture: std::sync::Arc<str> = "/textures/ui/common/game/strategicicons/icon_land1_directfire_over.dds".into();
        let view = [0.0, 0.0, 800.0, 600.0];
        let q = slot_icon([100.4, 50.6], (22, 22), 1.0, 1.0, view, &texture, [1.0, 0.0, 0.0]).unwrap();
        assert_eq!((q.rect, q.uv), ([89.0, 40.0, 111.0, 62.0], [0.0, 0.0, 1.0, 1.0]));
        // At the view's edge only the part inside draws.
        let q = slot_icon([0.0, 50.0], (22, 22), 1.0, 1.0, view, &texture, [1.0, 0.0, 0.0]).unwrap();
        assert_eq!((q.rect, q.uv), ([0.0, 39.0, 11.0, 61.0], [0.5, 0.0, 1.0, 1.0]));
        assert!(slot_icon([-50.0, 50.0], (22, 22), 1.0, 1.0, view, &texture, [1.0, 0.0, 0.0]).is_none());
        assert!(slot_icon([100.0, 50.0], (0, 0), 1.0, 1.0, view, &texture, [1.0, 0.0, 0.0]).is_none(), "no texture");
    }
}
