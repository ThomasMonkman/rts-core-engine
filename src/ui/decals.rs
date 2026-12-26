//! Interface ground decals (`UserDecal`: FAF's range rings under the
//! cursor): a texture, a centre and a size, drawn on the terrain. The
//! renderer takes them when they change (`UserVm::user_decals`).
//! Render-thread only.
//!
//! A decal lives until `Destroy`, and its script object with it ([`OBJECTS`]
//! holds it): FAF keeps its cursor rings only in weak-valued `TrashBag`s
//! (`OnCursorDecals`) and makes them once per order mode, so an object the
//! collector could take would either leave its ring drawn with nothing to
//! move or destroy it, or take the ring away while the order is still on.

use std::collections::BTreeMap;

use mlua::prelude::*;

use crate::engine::api::moho;
use crate::lua_api::shapes::{Loose, Vector, Vector2};
use crate::lua_api::{Obj, lua_fn, lua_method};

/// The field of a decal's script object holding its id.
const ID: &str = "_decal";

/// The registry's table of the script objects of the decals there are, by id.
const OBJECTS: &str = "engine user decal objects";

/// A decal: drawn once it has a texture.
#[derive(Clone, Debug, PartialEq)]
pub struct Decal {
    pub texture: Option<String>,
    /// Its centre.
    pub position: [f32; 3],
    pub scale: [f32; 3],
}

/// The interface's decals (app data of the user VM).
struct Decals {
    by_id: BTreeMap<u32, Decal>,
    next_id: u32,
    /// Changed since the renderer last took them.
    changed: bool,
}

impl Default for Decals {
    fn default() -> Self {
        Self { by_id: BTreeMap::new(), next_id: 0, changed: true }
    }
}

fn state(lua: &Lua) -> mlua::AppDataRefMut<'_, Decals> {
    if lua.app_data_ref::<Decals>().is_none() {
        lua.set_app_data(Decals::default());
    }
    lua.app_data_mut::<Decals>().expect("just set")
}

/// A decal object's id (0, no decal, for one never created).
fn id_of(this: &LuaTable) -> LuaResult<u32> {
    Ok(this.raw_get::<Option<u32>>(ID)?.unwrap_or(0))
}

/// The textured decals in the order they were made, when any decal changed
/// since the last call (`None`: unchanged).
pub fn take_changed(lua: &Lua) -> Option<Vec<Decal>> {
    let mut s = state(lua);
    if !std::mem::take(&mut s.changed) {
        return None;
    }
    Some(s.by_id.values().filter(|d| d.texture.is_some()).cloned().collect())
}

/// Changes a decal object's decal, if it still has one.
fn edit(lua: &Lua, this: &LuaTable, f: impl FnOnce(&mut Decal)) -> LuaResult<()> {
    let id = id_of(this)?;
    let mut s = state(lua);
    if let Some(d) = s.by_id.get_mut(&id) {
        f(d);
        s.changed = true;
    }
    Ok(())
}

/// `v[index] or v[name]`.
fn component(v: &LuaTable, index: i64, name: &str) -> LuaResult<LuaValue> {
    Ok(match v.get::<LuaValue>(index)? {
        LuaValue::Nil | LuaValue::Boolean(false) => v.get(name)?,
        value => value,
    })
}

fn number(v: LuaValue) -> f32 {
    match v {
        LuaValue::Integer(i) => i as f32,
        LuaValue::Number(n) => n as f32,
        _ => 0.0,
    }
}

/// A vector's three numbers (`{x, y, z}` or by name; 0 for one that isn't
/// a number). `None` for nil.
fn vector(v: LuaValue, what: &str) -> LuaResult<Option<[f32; 3]>> {
    match v {
        LuaValue::Nil | LuaValue::Boolean(false) => Ok(None),
        LuaValue::Table(v) => Ok(Some([number(component(&v, 1, "x")?), number(component(&v, 2, "y")?), number(component(&v, 3, "z")?)])),
        other => Err(LuaError::runtime(format!("{what}: expected a vector, got {}", other.type_name()))),
    }
}

pub fn register(lua: &Lua) -> LuaResult<()> {
    lua.set_app_data(Decals::default());
    lua.set_named_registry_value(OBJECTS, lua.create_table()?)?;
    lua_fn!(lua, global,
        /// Gives a new `UserDecal` its decal: at the origin, of size 1, not
        /// drawn until it has a texture.
        _c_CreateDecal = |lua, (decal, _spec): (Obj<moho::UserDecal>, Loose<Option<LuaTable>>)| {
            let id = {
                let mut s = state(lua);
                s.next_id += 1;
                let id = s.next_id;
                s.by_id.insert(id, Decal { texture: None, position: [0.0; 3], scale: [1.0; 3] });
                s.changed = true;
                id
            };
            decal.raw_set(ID, id)?;
            lua.named_registry_value::<LuaTable>(OBJECTS)?.raw_set(id, &*decal)
        })?;
    lua_method!(lua, moho::UserDecal,
        /// The texture drawn (nil: none, the decal isn't drawn).
        SetTexture = |lua, (this, texture): (Obj<moho::UserDecal>, Loose<Option<String>>)| {
            let texture = match texture.into_inner() {
                LuaValue::String(s) => Some(s.to_string_lossy()),
                _ => None,
            };
            edit(lua, &this, |d| d.texture = texture)
        })?;
    lua_method!(lua, moho::UserDecal,
        /// Its centre in the world.
        SetPosition = |lua, (this, position): (Obj<moho::UserDecal>, Loose<Option<Vector>>)| {
            let Some(p) = vector(position.into_inner(), "SetPosition")? else { return Ok(()) };
            edit(lua, &this, |d| d.position = p)
        })?;
    lua_method!(lua, moho::UserDecal,
        /// Its centre as a point on the screen: where that is on the ground
        /// (`UnProject`); left where it is when that is nowhere.
        SetPositionByScreen = |lua, (this, position): (Obj<moho::UserDecal>, Loose<Option<Vector2>>)| {
            let screen = match position.into_inner() {
                LuaValue::Nil | LuaValue::Boolean(false) => return Ok(()),
                LuaValue::Table(v) => lua.create_sequence_from([component(&v, 1, "x")?, component(&v, 2, "y")?])?,
                other => return Err(LuaError::runtime(format!("SetPositionByScreen: expected a vector, got {}", other.type_name()))),
            };
            let world: LuaValue = lua.globals().get::<LuaFunction>("UnProject")?.call((LuaNil, screen))?;
            let Some(p) = vector(world, "SetPositionByScreen")? else { return Ok(()) };
            edit(lua, &this, |d| d.position = p)
        })?;
    lua_method!(lua, moho::UserDecal,
        /// Its size in the world (x and z; y is unused).
        SetScale = |lua, (this, scale): (Obj<moho::UserDecal>, Loose<Option<Vector>>)| {
            let Some(s) = vector(scale.into_inner(), "SetScale")? else { return Ok(()) };
            edit(lua, &this, |d| d.scale = s)
        })?;
    lua_method!(lua, moho::UserDecal,
        /// Removes it, and lets the collector have its script object.
        Destroy = |lua, this: Obj<moho::UserDecal>| {
            let id = id_of(&this)?;
            let removed = {
                let mut s = state(lua);
                let removed = s.by_id.remove(&id).is_some();
                s.changed |= removed;
                removed
            };
            if removed {
                lua.named_registry_value::<LuaTable>(OBJECTS)?.raw_set(id, LuaNil)?;
            }
            Ok(())
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A VM with `UserDecal` as FAF builds it: a script object whose
    /// methods are `moho.userDecal_methods`, given its decal by
    /// `_c_CreateDecal`.
    fn vm() -> Lua {
        let lua = Lua::new();
        crate::engine::api::moho::register_classes(&lua, crate::ui::USER_CLASSES).unwrap();
        register(&lua).unwrap();
        lua.load(
            "function UserDecal() \
                 local d = setmetatable({}, {__index = moho.userDecal_methods}) \
                 _c_CreateDecal(d, nil) \
                 return d \
             end",
        )
        .exec()
        .unwrap();
        lua
    }

    fn drawn(lua: &Lua) -> usize {
        take_changed(lua);
        state(lua).by_id.len()
    }

    /// FAF's cursor rings are held only by weak `TrashBag`s, made once when
    /// the order mode starts: a collection must neither take a ring still
    /// shown nor leave one the bag can't move and destroy (issue #188).
    #[test]
    fn a_weakly_held_decal_lives_until_destroyed() {
        let lua = vm();
        lua.load(
            "bag = setmetatable({}, {__mode = 'v'}) \
             local d = UserDecal() d:SetTexture('/textures/ring.dds') d:SetPosition({1, 2, 3}) \
             table.insert(bag, d)",
        )
        .exec()
        .unwrap();
        assert_eq!(take_changed(&lua).map(|d| d.len()), Some(1));
        lua.load("collectgarbage() collectgarbage()").exec().unwrap();
        assert_eq!(take_changed(&lua), None, "the ring stays");
        lua.load("bag[1]:SetPosition({4, 5, 6})").exec().unwrap();
        assert_eq!(take_changed(&lua).unwrap()[0].position, [4.0, 5.0, 6.0]);
        // Destroyed, it goes, and its object is the collector's again.
        lua.load("bag[1]:Destroy()").exec().unwrap();
        assert_eq!(take_changed(&lua).map(|d| d.len()), Some(0));
        lua.load("collectgarbage() collectgarbage()").exec().unwrap();
        assert!(lua.load("return bag[1] == nil").eval::<bool>().unwrap(), "the object is collected");
    }

    /// Destroying a decal and then collecting its object removes it once
    /// and touches nothing else.
    #[test]
    fn a_destroyed_then_collected_decal_is_harmless() {
        let lua = vm();
        lua.load("local d = UserDecal() d:SetTexture('a') d:Destroy() d:Destroy() d:SetPosition({1, 1, 1}) other = UserDecal()").exec().unwrap();
        assert_eq!(drawn(&lua), 1);
        lua.load("collectgarbage()").exec().unwrap();
        assert_eq!(drawn(&lua), 1, "the other decal is kept");
        lua.load("other:Destroy() other = nil collectgarbage()").exec().unwrap();
        assert_eq!(drawn(&lua), 0);
        drop(lua);
    }
}
