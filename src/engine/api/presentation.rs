use crate::lua_api::shapes;
use mlua::prelude::*;

use crate::engine::api::{moho, script_object};
use crate::engine::sim::presentation::{Decal, Presentation, Splat};
use crate::lua_api::{Obj, lua_fn, lua_method};

/// `_c_object` of a `moho.CDecalHandle`.
#[derive(Clone, Copy, Debug)]
pub struct DecalHandle(pub u32);
impl LuaUserData for DecalHandle {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        crate::engine::api::nil_metatable::add_nil_index(methods);
    }
}

pub fn register(lua: &Lua) -> LuaResult<()> {
    lua.set_app_data(Presentation::default());
    lua.set_app_data(SplatTextures::default());
    lua_fn!(lua, global,
        /// Paints a decal at `pos` (an `{x, y, z}` table). `duration` seconds
        /// (<= 0 is permanent: it lives until `Destroy`); `army` < 0, nil or
        /// left out means no army (as moho: probe_noarmy; LOUD's
        /// `CreateScorchMarkDecal` passes none). Returns the decal handle.
        CreateDecal = |lua, (pos, heading, tex1, tex2, kind, sx, sz, lod, duration, army, _fidelity): (shapes::Vector, f64, String, String, String, f64, f64, f64, f64, Option<i64>, Option<f64>)| {
                let decal = Decal {
                    position: [pos.raw_get(1)?, pos.raw_get(2)?, pos.raw_get(3)?],
                    heading,
                    textures: [tex1, tex2],
                    kind,
                    size: [sx, sz],
                    lod,
                    duration,
                    army: army.filter(|&a| a >= 0).map(|a| a as u32),
                    created: crate::engine::api::sim_time::current_tick(lua),
                };
                let permanent = decal.duration <= 0.0;
                let id = lua.app_data_mut::<Presentation>().expect("Presentation").add_decal(decal);
                let obj = script_object::create(lua, DecalHandle(id), moho::class_table(lua, "CDecalHandle")?)?;
                // Permanent decals (tarmacs) live until Lua destroys them, often
                // from a weak-valued TrashBag: keep the handle alive meanwhile
                // (timed ones end by themselves).
                if permanent {
                    decal_objects(lua)?.raw_set(id, obj.clone())?;
                }
                Ok(Obj::<moho::CDecalHandle>::new(obj))
        })?;
    lua_method!(lua, moho::CDecalHandle, Destroy = |lua, this: Obj<moho::CDecalHandle>| {
        let id = script_object::handle::<DecalHandle>(&this)?.0;
        lua.app_data_mut::<Presentation>().expect("Presentation").remove_decal(id);
        decal_objects(lua)?.raw_set(id, LuaNil)?;
        Ok(())
    })?;
    lua_fn!(lua, global,
        /// Paints a splat (a ground texture) at `pos` (an `{x, y, z}` table);
        /// `army` < 0 or nil means no army (as moho: probe_noarmy; LOUD's
        /// `CreateScorchMarkSplat` passes nil).
        CreateSplat = |lua, (pos, heading, texture, sx, sz, lod, duration, army, _fidelity): (shapes::Vector, f64, String, f64, f64, f64, f64, Option<i64>, Option<f64>)| {
                let splat = Splat {
                    position: [pos.raw_get(1)?, pos.raw_get(2)?, pos.raw_get(3)?],
                    heading,
                    texture: texture.into(),
                    size: [sx, sz],
                    lod,
                    duration,
                    army: army.filter(|&a| a >= 0).map(|a| a as u32),
                    created: crate::engine::api::sim_time::current_tick(lua),
                };
                lua.app_data_mut::<Presentation>().expect("Presentation").add_splat(splat);
                Ok(())
        })?;
    lua_fn!(lua, global,
        /// Tread marks: a splat under `bone` plus `offset` (the entity's frame),
        /// facing the entity's heading. Hot: FAF's tread threads call it for
        /// every moving tracked unit every tick or so.
        CreateSplatOnBone = |lua, (entity, offset, bone, texture, sx, sz, lod, duration, army): (Obj<moho::Entity>, Option<shapes::Vector>, shapes::Bone, LuaString, f64, f64, f64, f64, i64)| {
                let id = crate::engine::api::entity::entity_id(&entity)?;
                let Some((at, orientation)) = crate::engine::api::entity::bone_position_and_orientation(lua, id, &bone.into_inner())? else { return Ok(()) };
                let texture = splat_texture(lua, texture)?;
                let at = match offset {
                    Some(o) => {
                        let o = crate::engine::sim::math::FxVec3::from_f64(o.raw_get::<Option<f64>>(1)?.unwrap_or(0.0), o.raw_get::<Option<f64>>(2)?.unwrap_or(0.0), o.raw_get::<Option<f64>>(3)?.unwrap_or(0.0));
                        // (Turning a zero offset gives zero exactly.)
                        if o == crate::engine::sim::math::FxVec3::default() { at } else { at + orientation.rotate(o) }
                    }
                    None => at,
                };
                let (x, y, z) = at.to_f64();
                let splat = Splat {
                    position: [x, y, z],
                    heading: orientation.heading().to_num::<f64>(),
                    texture,
                    size: [sx, sz],
                    lod,
                    duration,
                    army: (army >= 0).then_some(army as u32),
                    created: crate::engine::api::sim_time::current_tick(lua),
                };
                lua.app_data_mut::<Presentation>().expect("Presentation").add_splat(splat);
                Ok(())
        })
}

/// Splat textures as Lua passed them, shared: a tread thread passes the
/// same string every call, so a call finds it by the Lua string's address
/// (the string held here, so the address stays its) and copies a pointer
/// rather than allocating. Render bookkeeping, never read by the sim; a
/// handful of entries (one per tread texture).
#[derive(Default)]
struct SplatTextures(Vec<(LuaString, std::sync::Arc<str>)>);

/// Most textures kept before starting over (a script making a new string
/// per call would otherwise grow it without end).
const MAX_SPLAT_TEXTURES: usize = 64;

fn splat_texture(lua: &Lua, s: LuaString) -> LuaResult<std::sync::Arc<str>> {
    let ptr = s.to_pointer();
    if let Some(mut cache) = lua.app_data_mut::<SplatTextures>() {
        if let Some((_, t)) = cache.0.iter().find(|(k, _)| k.to_pointer() == ptr) {
            return Ok(t.clone());
        }
        let text = s.to_str()?;
        let t: std::sync::Arc<str> = match cache.0.iter().find(|(_, t)| **t == *text) {
            Some((_, t)) => t.clone(),
            None => std::sync::Arc::from(&*text),
        };
        drop(text);
        if cache.0.len() >= MAX_SPLAT_TEXTURES {
            cache.0.clear();
        }
        cache.0.push((s, t.clone()));
        return Ok(t);
    }
    Ok(std::sync::Arc::from(&*s.to_str()?))
}

/// Strong references to permanent decals' handles, by id (moho keeps its
/// script objects alive; FAF's TrashBags only hold them weakly).
fn decal_objects(lua: &Lua) -> LuaResult<LuaTable> {
    if let Ok(t) = lua.named_registry_value::<LuaTable>("sim.decal_objects") {
        return Ok(t);
    }
    let t = lua.create_table()?;
    lua.set_named_registry_value("sim.decal_objects", t.clone())?;
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::api::blueprints::BlueprintKind;
    use crate::engine::api::entity::EntityHandle;
    use crate::engine::assets::scm::{Bone, Skeleton};
    use crate::engine::sim::entity::{EntityKind, EntityWorld};
    use crate::engine::sim::manipulator::{ManipulatorKind, Manipulators, Rotator, Slider};
    use crate::engine::sim::math::{Fx, FxQuat, FxVec3};
    use std::sync::Arc;

    fn rotator(bone: u32, axis: &str, degrees: i32) -> ManipulatorKind {
        ManipulatorKind::Rotator(Rotator { bone: Some(bone), axis: axis.into(), angle: Fx::from_num(degrees), goal: None, speed: Fx::ZERO, accel: Fx::ZERO, target_speed: Fx::ZERO, spin: Fx::ZERO })
    }

    /// Tread marks land exactly where the general pose path puts the bone
    /// (`pose::bone_world` looking at every manipulator, forced here by a
    /// do-nothing rotator on the root), facing the unit's heading: at bone
    /// 0 and at a tread bone under turret rotators that touch neither, with
    /// an offset, and on a unit whose root a slider moves. The texture is
    /// shared between calls, not copied.
    #[test]
    fn splats_on_bones_match_the_general_pose_path() {
        let vfs = Arc::new(std::sync::RwLock::new(crate::engine::vfs::Vfs::new(Vec::new(), Vec::new()).unwrap()));
        let lua = Lua::new();
        lua.set_app_data(vfs.clone());
        lua.set_app_data(Arc::new(crate::engine::lua::script_cache::ScriptCache::new(vfs)));
        crate::engine::api::register_safe(&lua).unwrap();
        let bone = |name: &str, parent: Option<u32>, at: (f64, f64, f64)| Bone { name: name.into(), parent, position: FxVec3::from_f64(at.0, at.1, at.2), rotation: FxQuat::IDENTITY };
        let skeleton = Arc::new(Skeleton::new(vec![bone("Root", None, (0.0, 0.25, 0.1)), bone("Turret", Some(0), (0.0, 0.5, 0.0)), bone("Barrel", Some(1), (0.0, 0.1, 0.4)), bone("Tread_L", Some(0), (-0.3, 0.0, -0.2))]));
        let (facing, _, _) = FxQuat::from_heading(Fx::from_num(0.6));
        let (mut world, mut manips) = (EntityWorld::default(), Manipulators::default());
        let spawn = |world: &mut EntityWorld, x: f64| {
            let id = world.spawn(EntityKind::Unit, BlueprintKind::Unit, String::new(), Some(1), FxVec3::from_f64(x, 2.0, 30.0), facing);
            let e = world.get_mut(id).unwrap();
            e.cold.skeleton = Some(skeleton.clone());
            e.cold.scale = Fx::from_num(0.75);
            id
        };
        let (tank, slid) = (spawn(&mut world, 10.0), spawn(&mut world, 20.0));
        for id in [tank, slid] {
            manips.add(id, rotator(1, "y", 40));
            manips.add(id, rotator(2, "x", -10));
        }
        let current = FxVec3::from_f64(0.0, 0.0, 1.5);
        manips.add(slid, ManipulatorKind::Slider(Slider { bone: Some(0), current, goal: current, ..Default::default() }));
        assert_eq!((manips.posed_bones(tank), manips.posed_bones(slid)), (0b110, 0b111), "the tank's turret rotators leave its root and treads alone");
        // The reference: the same, plus a zero turn on each root.
        let mut reference = Manipulators::default();
        for id in [tank, slid] {
            for m in manips.of(id) {
                reference.add(id, m.kind.clone());
            }
            reference.add(id, rotator(0, "y", 0));
        }
        let expect = |world: &EntityWorld, id: u32, bone: u32, offset: (f64, f64, f64)| {
            let e = world.get(id).unwrap();
            let (at, _) = crate::engine::sim::pose::bone_world(e, Some(bone), Some(&reference), None, None);
            let (x, y, z) = (at + e.orientation.rotate(FxVec3::from_f64(offset.0, offset.1, offset.2))).to_f64();
            Splat { position: [x, y, z], heading: e.orientation.heading().to_num::<f64>(), texture: "tank_treads_albedo".into(), size: [0.6, 0.8], lod: 120.0, duration: 1.0, army: Some(1), created: 0 }
        };
        let cases = [(tank, "0", 0, (0.0, 0.0, 0.0)), (tank, "'tread_l'", 3, (0.0, 0.0, 0.0)), (tank, "0", 0, (0.2, 0.0, -0.5)), (tank, "'Tread_L'", 3, (0.15, 0.0, 0.35)), (slid, "0", 0, (0.0, 0.0, -0.7)), (slid, "3", 3, (0.0, 0.0, 0.0))];
        let want: Vec<Splat> = cases.iter().map(|&(id, _, bone, offset)| expect(&world, id, bone, offset)).collect();
        // The slider moves the root's marks off its rest pose.
        let rest = crate::engine::sim::pose::bone_world(world.get(slid).unwrap(), Some(0), None, None, None).0 + facing.rotate(FxVec3::from_f64(0.0, 0.0, -0.7));
        assert_ne!(want[4].position, <[f64; 3]>::from(rest.to_f64()));
        lua.set_app_data(world);
        lua.set_app_data(manips);
        let unit = |id: u32| {
            let t = lua.create_table().unwrap();
            t.raw_set("_c_object", EntityHandle(id)).unwrap();
            t
        };
        for &(id, bone, _, offset) in &cases {
            let f: LuaFunction = lua.load(format!("local u = ... CreateSplatOnBone(u, {{ {}, {}, {} }}, {bone}, 'tank_treads_albedo', 0.6, 0.8, 120, 1, 1)", offset.0, offset.1, offset.2)).into_function().unwrap();
            f.call::<()>(unit(id)).unwrap();
        }
        let p = lua.app_data_ref::<Presentation>().unwrap();
        assert_eq!(p.fresh_splats, want);
        assert!(p.fresh_splats.windows(2).all(|w| Arc::ptr_eq(&w[0].texture, &w[1].texture)), "one shared texture");
    }
}
