//! Moho script objects: engine objects are exposed to Lua as plain tables (so
//! FAF can `setmetatable` them to its own classes) carrying the native handle
//! in a `_c_object` userdata field.

use mlua::prelude::*;

pub const C_OBJECT: &str = "_c_object";

/// Calls `obj:<name>(args...)` the way moho's `RunScript` does: a missing
/// method is a no-op, and an error is logged ("Error running <name> script in
/// <what>") instead of propagated, so a failing callback never aborts the
/// engine operation that fired it (e.g. `CreateProp` still returns the prop).
pub fn run_script(lua: &Lua, obj: &LuaTable, name: &str, what: &str, args: impl IntoLuaMulti) -> LuaResult<()> {
    let Some(f) = crate::engine::lua::heap_snapshot::get::<Option<LuaFunction>>(lua, obj, name)? else { return Ok(()) };
    // Tracy level 2: the Lua the sim runs serially, by callback method.
    #[cfg(feature = "tracy")]
    let _zone = crate::engine::tracy::callback_zone(name);
    // (As a tuple, each argument goes straight onto the Lua stack.)
    if let Err(e) = f.call::<()>((obj, args)) {
        tracing::warn!(target: "lua", "Error running {name} script in {what}: {}", crate::lua_api::errors::Explained(lua, &e));
    }
    Ok(())
}

/// Creates a script-object table for `handle` with `metatable`.
pub fn create<T: LuaUserData + mlua::MaybeSend + 'static>(
    lua: &Lua,
    handle: T,
    metatable: LuaTable,
) -> LuaResult<LuaTable> {
    let t = lua.create_table_with_capacity(0, 4)?;
    t.raw_set(C_OBJECT, lua.create_userdata(handle)?)?;
    t.set_metatable(Some(metatable));
    Ok(t)
}

/// Reads the native handle of a script object (`self` in a native method).
pub fn handle<T: LuaUserData + Clone + 'static>(obj: &LuaTable) -> LuaResult<T> {
    // Hot (every native method's `self`): borrow the userdata where the
    // read leaves it, without making a registry reference to it first.
    // Anything else takes the general path below, for its error.
    match obj.raw_get::<Option<LuaUserDataRef<T>>>(C_OBJECT) {
        Ok(Some(h)) => return Ok(h.clone()),
        Ok(None) => return Err(LuaError::runtime("expected an engine object (no _c_object)")),
        Err(_) => {}
    }
    match obj.raw_get::<LuaValue>(C_OBJECT)? {
        LuaValue::UserData(ud) => Ok(ud.borrow::<T>()?.clone()),
        _ => Err(LuaError::runtime("expected an engine object (no _c_object)")),
    }
}

/// Registry tables already fetched, by key (each VM its own). Keys are
/// found by address, not text: a handful of constants, asked for on every
/// callback. One the compiler placed twice just has two entries.
#[derive(Default)]
struct RegistryTables(Vec<(&'static str, LuaTable)>);

impl RegistryTables {
    fn get(&self, key: &'static str) -> Option<&LuaTable> {
        self.0.iter().find(|(k, _)| std::ptr::eq(*k, key)).map(|(_, t)| t)
    }
}

/// Forgets the cached registry tables (a keyframe load may have replaced
/// them).
pub fn clear_registry_cache(lua: &Lua) {
    lua.remove_app_data::<RegistryTables>();
}

/// The registry table under `key`, created on first use, then served from a
/// cache: for tables set once and never replaced (entity, weapon, brain,
/// platoon, effect objects). They're looked up on every callback into
/// Lua, and a named registry lookup hashes the key each time.
pub fn registry_table(lua: &Lua, key: &'static str) -> LuaResult<LuaTable> {
    if let Some(t) = lua.app_data_ref::<RegistryTables>().and_then(|c| c.get(key).cloned()) {
        return Ok(t);
    }
    let t = match lua.named_registry_value::<Option<LuaTable>>(key)? {
        Some(t) => t,
        None => {
            let t = lua.create_table()?;
            lua.set_named_registry_value(key, t.clone())?;
            t
        }
    };
    if lua.app_data_ref::<RegistryTables>().is_none() {
        lua.set_app_data(RegistryTables::default());
    }
    if let Some(mut c) = lua.app_data_mut::<RegistryTables>() {
        c.0.push((key, t.clone()));
    }
    Ok(t)
}
