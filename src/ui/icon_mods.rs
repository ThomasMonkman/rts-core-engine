//! Icon mods: UI mods whose `mod_icons.lua` gives units other strategic
//! icons, with the textures in a `custom-strategic-icons` folder (mounted at
//! `/textures/ui/common/game/strategicicons/<mod>`).
//!
//! FAF's lobby writes the selected ones to `Game.prefs`
//! (`PreGameData.IconReplacements`, `lobby.lua`), and its `Blueprints.lua`
//! reads them back from `/preferences/Game.prefs` as blueprints load,
//! changing each unit's `StrategicIconName`. Here only the interface's own
//! blueprint load is given that file: the icons are one player's choice, so
//! the sim's blueprints stay the same on every machine. The renderer takes
//! the names from the interface ([`chosen`]).

use std::collections::BTreeMap;
use std::sync::Arc;

use mlua::prelude::*;

use crate::engine::mods::{self, ModInfo, SessionMods};
use crate::engine::vfs::Vfs;

/// App data: this session's icon mods, in the order they apply.
struct IconMods(Vec<Arc<ModInfo>>);

/// The mod's folder, lower case: what its icons' names start with (FAF's
/// `Identifier`).
fn identifier(m: &ModInfo) -> String {
    m.location.split('/').filter(|p| !p.is_empty()).nth(1).unwrap_or_default().to_lowercase()
}

/// The session's icon mods: of the player's selected UI mods, its UI-only
/// `--mod`s and its sim mods, those with a `mod_icons.lua`.
pub(super) fn choose(lua: &Lua, vfs: &Vfs, session: &SessionMods) -> LuaResult<()> {
    let mut uids: Vec<String> = super::selected_mods(lua)?.into_iter().chain(session.ui.iter().cloned()).filter(|uid| session.all.get(uid).is_some_and(|m| m.ui_only)).collect();
    uids.extend(session.sim.iter().map(|m| m.uid.clone()));
    let mut found = mods::resolve(&session.all, &uids);
    found.retain(|m| vfs.contains(&format!("{}/mod_icons.lua", m.location)));
    lua.set_app_data(IconMods(found));
    Ok(())
}

/// Runs `load` (the interface's blueprint load) with the session's icon mods
/// in the `/preferences/Game.prefs` that FAF's `Blueprints.lua` looks for.
/// Just `load` without any.
pub(super) fn with_pre_game_data(lua: &Lua, load: impl FnOnce() -> LuaResult<()>) -> LuaResult<()> {
    let list = lua.create_table()?;
    if let Some(found) = lua.app_data_ref::<IconMods>() {
        for m in &found.0 {
            let author = match m.info.to_lua(lua)? {
                LuaValue::Table(info) => info.raw_get::<Option<String>>("author").ok().flatten(),
                _ => None,
            };
            let t = lua.create_table()?;
            t.raw_set("Name", m.name.as_str())?;
            t.raw_set("Author", author.unwrap_or_default())?;
            t.raw_set("Location", m.location.as_str())?;
            t.raw_set("Identifier", identifier(m))?;
            t.raw_set("UID", m.uid.as_str())?;
            list.raw_push(t)?;
        }
    }
    if list.raw_len() == 0 {
        return load();
    }
    let restore: LuaFunction = lua
        .load(
            r#"
            local icons = ...
            local find, run = DiskFindFiles, doscript
            local file = '/preferences/Game.prefs'
            rawset(_G, 'DiskFindFiles', function(directory, pattern)
                if directory == '/preferences' and pattern == 'Game.prefs' then return { file } end
                return find(directory, pattern)
            end)
            rawset(_G, 'doscript', function(path, env)
                if path == file and env then
                    env.PreGameData = { IconReplacements = icons }
                    return
                end
                return run(path, env)
            end)
            return function()
                rawset(_G, 'DiskFindFiles', find)
                rawset(_G, 'doscript', run)
            end
            "#,
        )
        .set_name("=[engine icon mods]")
        .call(list)?;
    let loaded = load();
    restore.call::<()>(())?;
    loaded
}

/// The units whose icon is one of the session's icon mods', by blueprint id.
pub(super) fn chosen(lua: &Lua) -> LuaResult<BTreeMap<String, String>> {
    let mut icons = BTreeMap::new();
    let Some(found) = lua.app_data_ref::<IconMods>().filter(|f| !f.0.is_empty()) else { return Ok(icons) };
    let folders: Vec<String> = found.0.iter().map(|m| identifier(m)).collect();
    let Some(bps) = lua.globals().raw_get::<Option<LuaTable>>("__blueprints")? else { return Ok(icons) };
    for pair in bps.pairs::<LuaValue, LuaValue>() {
        let (LuaValue::String(id), LuaValue::Table(bp)) = pair? else { continue };
        let Some(name) = bp.raw_get::<Option<String>>("StrategicIconName").ok().flatten() else { continue };
        if name.split_once('/').is_some_and(|(folder, _)| folders.iter().any(|f| f == folder)) {
            icons.insert(id.to_str()?.to_owned(), name);
        }
    }
    Ok(icons)
}
