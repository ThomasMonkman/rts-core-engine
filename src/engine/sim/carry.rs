//! Whether a transport can carry a unit: one rule for the sim (the per-unit
//! order check, boarding) and the interface (the right-click load order).
//!
//! moho's `CAiTransportImpl::TransportCanCarryUnit` (MohoEngine.dll
//! 0x101d3140): the unit must be mobile (`IsMobile`); an air-staging
//! transport (`TransportIsAirStagingPlatform`, impl +0x18) takes only air
//! units (`Unit::IsAirUnit`, +0x67b), any other only units that aren't; a
//! `COMMAND` unit needs a `CANTRANSPORTCOMMANDER` transport; and the unit's
//! `Transport.TransportClass` must fit.
//!
//! The class check (0x101d3258..0x101d336e): a class up to the transport's
//! `ClassGenericUpTo` (default 0) fits any free generic attach point (the
//! bones of class <= `ClassGenericUpTo`, `SetUpAttachPoints` 0x101d11d0);
//! otherwise only classes 1..4 can fit at all (`lea eax,[ebx-1]; cmp eax,3;
//! ja` false at 0x101d32a0, then a four-way table), so class 5 (pods) and 10
//! (experimentals, transports) are never carried. Moho then counts free
//! small (or generic) points against `Class2AttachSize` /
//! `Class3AttachSize` / `Class4AttachSize`: ours asks [`Layout::assign`]
//! for a point instead (the geometry moho's slot assignment uses), so a
//! transport with no room left is refused the same way.
//! Carriers and air staging take any class 1..4 into storage. Which point
//! a unit takes, and what it blocks, is [`Layout::assign`].

use crate::engine::sim::math::{Fx, FxVec3};

/// The passenger's side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Passenger {
    pub mobile: bool,
    pub air: bool,
    pub commander: bool,
    /// `Transport.TransportClass` as the blueprint has it (1 small, 2
    /// medium, 3 large, 4 super; FAF gives 5 to pods and 10 to units that
    /// are never carried).
    pub class: u8,
}

/// The transport's side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Carrier {
    /// Has a transport interface at all (moho's `Unit` +0x54c, made in the
    /// `Unit` constructor, 0x10285a49..0x10285aad, when its command caps
    /// hold `RULEUCC_Transport` or it's a `PODSTAGINGPLATFORM`).
    pub transport: bool,
    /// `AIRSTAGINGPLATFORM`.
    pub staging: bool,
    /// `CANTRANSPORTCOMMANDER`.
    pub carries_commander: bool,
    /// Bit `class - 1` for each class (1..4) it has an attach point for.
    pub slot_classes: u8,
    /// `Transport.ClassGenericUpTo`: classes up to this share the attach
    /// points of those classes (0: none do).
    pub generic_up_to: u8,
    /// Takes units into storage (`Transport.StorageSlots`), any class.
    pub storage: bool,
}

pub fn can_carry(unit: &Passenger, transport: &Carrier) -> bool {
    let class = unit.class;
    let generic = class <= transport.generic_up_to && transport.slot_classes & generic_mask(transport.generic_up_to) != 0;
    transport.transport
        && unit.mobile
        && transport.staging == unit.air
        && (!unit.commander || transport.carries_commander)
        && (generic
            || ((1..=4).contains(&class) && (transport.staging || transport.storage || transport.slot_classes & (1 << (class - 1)) != 0)))
}

/// A transport attach point: its bone, its class (1..4, from the bone's
/// name) and its rest position in the transport's mesh space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttachPoint {
    pub bone: u32,
    pub class: u8,
    pub at: FxVec3,
}

/// A transport's attach layout: its points in bone order, `ClassGenericUpTo`
/// and `Class2AttachSize` / `Class3AttachSize` / `Class4AttachSize`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub points: Vec<AttachPoint>,
    pub generic_up_to: u8,
    pub attach_size: [u32; 3],
}

impl Layout {
    /// moho's `TransportFindAttachList` (0x101d3420): the points a unit of
    /// `class` can attach to, and how many of the small (or, with
    /// `ClassGenericUpTo`, generic) points each of them takes. A class up
    /// to `ClassGenericUpTo` takes a generic point by itself; class 1 a
    /// small point; classes 2..4 a medium / large / super point and its
    /// `ClassNAttachSize` nearest small points (just the point when that
    /// is 0).
    fn lists(&self, class: u8) -> (Vec<&AttachPoint>, u32) {
        let up_to = self.generic_up_to;
        if class <= up_to {
            return (self.points.iter().filter(|p| p.class <= up_to).collect(), 1);
        }
        let own: Vec<&AttachPoint> = self.points.iter().filter(|p| p.class == class).collect();
        let size = match class {
            2..=4 => self.attach_size[class as usize - 2],
            _ => 1,
        };
        (own, size.max(1))
    }

    /// The small (generic) points: what larger units take a share of.
    fn smalls(&self) -> Vec<&AttachPoint> {
        let up_to = self.generic_up_to;
        if up_to > 0 { self.points.iter().filter(|p| p.class <= up_to).collect() } else { self.points.iter().filter(|p| p.class == 1).collect() }
    }

    /// The bones a unit of `class` on `point` holds (moho's
    /// `GetClosestAttachPointsTo` 0x101d15f0: one point, the point itself;
    /// more, the nearest that many small points by rest position, ties in
    /// bone order). `None`: too few small points.
    fn holds(&self, point: &AttachPoint, count: u32) -> Option<Vec<u32>> {
        if count <= 1 {
            return Some(vec![point.bone]);
        }
        let mut smalls: Vec<(Fx, u32)> = self
            .smalls()
            .into_iter()
            .map(|s| {
                let d = s.at - point.at;
                (d.x.saturating_mul(d.x).saturating_add(d.y.saturating_mul(d.y)).saturating_add(d.z.saturating_mul(d.z)), s.bone)
            })
            .collect();
        if (smalls.len() as u32) < count {
            return None;
        }
        // (Stable: equal distances keep bone order.)
        smalls.sort_by_key(|&(d, _)| d);
        Some(smalls.into_iter().take(count as usize).map(|(_, b)| b).collect())
    }

    /// The bones a unit of `class` attached at `bone` holds (what it
    /// reserved when it took the point).
    pub fn held_by(&self, class: u8, bone: u32) -> Vec<u32> {
        let (list, count) = self.lists(class);
        match list.into_iter().find(|p| p.bone == bone) {
            Some(p) => self.holds(p, count).unwrap_or_else(|| vec![bone]),
            None => vec![bone],
        }
    }

    /// moho's `TransportAssignSlot` (0x101d3730) with no slot asked for: the
    /// first point of the unit's list, in bone order, whose bones are all
    /// free (`IsBoneReserved` 0x101d17b0), and the bones it takes. `None`:
    /// no room. A medium unit on a T1 UEF transport takes a medium point and
    /// its two nearest small points, a large one four: the real game's
    /// `uea0107` took one T3 and two T1 units, or two T2 and one T1, or six
    /// T1 (dev/probes probe_transportslots).
    pub fn assign(&self, class: u8, reserved: &[u32]) -> Option<(u32, Vec<u32>)> {
        let (list, count) = self.lists(class);
        list.into_iter().find_map(|p| {
            let bones = self.holds(p, count)?;
            (!bones.iter().any(|b| reserved.contains(b))).then_some((p.bone, bones))
        })
    }
}

/// Slot-class bits of the generic attach points: classes 1..=`up_to`.
pub fn generic_mask(up_to: u8) -> u8 {
    (1u8 << up_to.min(4)) - 1
}

#[cfg(test)]
mod tests {
    use super::*;

    const TANK: Passenger = Passenger { mobile: true, air: false, commander: false, class: 1 };
    const TRANSPORT: Carrier = Carrier { transport: true, staging: false, carries_commander: false, slot_classes: 0b001, generic_up_to: 0, storage: false };

    #[test]
    fn moho_carry_rule() {
        assert!(can_carry(&TANK, &TRANSPORT));
        assert!(!can_carry(&TANK, &Carrier { transport: false, ..TRANSPORT }), "no transport interface");
        assert!(!can_carry(&Passenger { mobile: false, ..TANK }, &TRANSPORT), "a structure");
        assert!(!can_carry(&Passenger { air: true, ..TANK }, &TRANSPORT), "an aircraft onto a transport");
        assert!(can_carry(&Passenger { air: true, ..TANK }, &Carrier { staging: true, slot_classes: 0, ..TRANSPORT }), "an aircraft onto air staging");
        assert!(!can_carry(&TANK, &Carrier { staging: true, ..TRANSPORT }), "a tank onto air staging");
        assert!(!can_carry(&Passenger { commander: true, ..TANK }, &TRANSPORT), "a commander");
        assert!(can_carry(&Passenger { commander: true, ..TANK }, &Carrier { carries_commander: true, ..TRANSPORT }));
        assert!(!can_carry(&Passenger { class: 3, ..TANK }, &TRANSPORT), "no large slot");
        assert!(can_carry(&Passenger { class: 3, ..TANK }, &Carrier { storage: true, ..TRANSPORT }), "storage takes any class 1..4");
    }

    /// 0x101d32a0: only classes 1..4 fit, whatever the transport has; class
    /// 4 needs a class-4 (`Attachpoint_Spr`) point; `ClassGenericUpTo` lets
    /// classes up to it use the shared points.
    #[test]
    fn moho_class_range_and_generic() {
        let big = Carrier { slot_classes: 0b111, ..TRANSPORT };
        assert!(can_carry(&Passenger { class: 3, ..TANK }, &big));
        assert!(!can_carry(&Passenger { class: 4, ..TANK }, &big), "a Galactic Colossus onto a T2 transport");
        assert!(!can_carry(&Passenger { class: 10, ..TANK }, &big), "a Fatboy onto a T2 transport");
        assert!(!can_carry(&Passenger { class: 10, ..TANK }, &Carrier { storage: true, ..TRANSPORT }), "class 10 into storage");
        assert!(!can_carry(&Passenger { class: 5, air: true, ..TANK }, &Carrier { staging: true, ..TRANSPORT }), "a pod onto air staging");
        assert!(!can_carry(&Passenger { class: 0, ..TANK }, &big));
        assert!(can_carry(&Passenger { class: 4, ..TANK }, &Carrier { slot_classes: 0b1000, ..TRANSPORT }), "a super slot");
        // A Stinger: small points, ClassGenericUpTo 2.
        assert!(!can_carry(&Passenger { class: 2, ..TANK }, &TRANSPORT));
        assert!(can_carry(&Passenger { class: 2, ..TANK }, &Carrier { generic_up_to: 2, ..TRANSPORT }));
        assert!(!can_carry(&Passenger { class: 3, ..TANK }, &Carrier { generic_up_to: 2, ..TRANSPORT }));
        assert!(!can_carry(&Passenger { class: 2, ..TANK }, &Carrier { generic_up_to: 2, slot_classes: 0, ..TRANSPORT }), "no points at all");
    }

    /// The attach points of a UEF T1 transport (`uea0107`, bone index,
    /// class, rest x / z as the real game reads them: dev/probes
    /// probe_transportslots) and a T2 (`uea0104`).
    fn layout(points: &[(u32, u8, f64, f64)], sizes: [u32; 3]) -> Layout {
        Layout { points: points.iter().map(|&(bone, class, x, z)| AttachPoint { bone, class, at: FxVec3::from_f64(x, 0.46, z) }).collect(), generic_up_to: 0, attach_size: sizes }
    }
    const T1: [(u32, u8, f64, f64); 9] = [
        (19, 1, 0.26, -0.01), (20, 1, -0.26, -0.01), (21, 1, -0.26, 0.57), (22, 1, 0.26, 0.57),
        (23, 2, 0.26, 0.28), (24, 3, 0.0, 0.28), (25, 2, -0.26, 0.28), (26, 1, 0.26, -0.60), (27, 1, -0.26, -0.60),
    ];
    const T2: [(u32, u8, f64, f64); 23] = [
        (43, 3, 0.0, -0.79), (44, 2, 0.26, -0.79), (45, 2, -0.25, -0.78), (46, 3, 0.01, 0.37), (47, 3, 0.0, 1.55),
        (48, 2, -0.25, 0.37), (49, 2, 0.26, 0.37), (50, 2, -0.25, 1.55), (51, 2, 0.26, 1.55),
        (52, 1, -0.24, -1.65), (53, 1, -0.24, -1.06), (54, 1, -0.24, -0.49), (55, 1, -0.24, 0.09),
        (56, 1, 0.24, -1.65), (57, 1, 0.24, -1.06), (58, 1, 0.24, -0.49), (59, 1, 0.24, 0.09),
        (60, 1, -0.24, 0.68), (61, 1, -0.24, 1.26), (62, 1, -0.24, 1.83), (63, 1, 0.24, 0.68), (64, 1, 0.24, 1.26), (65, 1, 0.24, 1.83),
    ];

    /// Loads `classes` in turn: the bone each got (`None`: no room).
    fn load(l: &Layout, classes: &[u8]) -> Vec<Option<u32>> {
        let mut reserved = Vec::new();
        classes
            .iter()
            .map(|&c| {
                let (bone, held) = l.assign(c, &reserved)?;
                reserved.extend(held);
                Some(bone)
            })
            .collect()
    }

    /// What the real game's transports took (dev/probes
    /// probe_transportslots; largest units first): a T1 one T3 and two T1
    /// on the rear pair, two T2 and one T1, or six T1; a T2 three T3 and
    /// the two rearmost T1 and no T2, or a T3, two T2 and four T1 on the
    /// points the real one used.
    #[test]
    fn moho_attach_points_and_blocking() {
        let t1 = layout(&T1, [2, 4, 1]);
        assert_eq!(load(&t1, &[3, 2, 1, 1, 1]), vec![Some(24), None, Some(26), Some(27), None]);
        assert_eq!(load(&t1, &[2, 2, 2, 1, 1]), vec![Some(23), Some(25), None, Some(26), Some(27)]);
        assert_eq!(load(&t1, &[1; 7]).iter().filter(|b| b.is_some()).count(), 6);
        assert_eq!(t1.held_by(2, 23), vec![19, 22], "a medium point takes its two nearest small points");
        let t2 = layout(&T2, [2, 4, 1]);
        assert_eq!(load(&t2, &[3, 3, 3, 3, 2, 1, 1, 1]), vec![Some(43), Some(46), Some(47), None, None, Some(52), Some(56), None]);
        assert_eq!(load(&t2, &[3, 2, 2, 1, 1, 1, 1]), vec![Some(43), Some(48), Some(49), Some(52), Some(56), Some(61), Some(62)]);
    }
}
