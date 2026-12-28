//! The main menu's updater: the natives `/lua/ui/menus/updater.lua` shows
//! its dialogs from. They wrap `crate::update`, whose work runs on its own
//! threads: every call here returns at once, and the dialogs poll
//! `__update_status` each frame.

use mlua::prelude::*;

use crate::lua_api::lua_fn;
use crate::update::{self, Notice, Phase};

/// How the updater is getting on (`__update_status`).
#[derive(crate::lua_api::LuaTable)]
#[allow(dead_code)]
#[lua(name = "EngineUpdateStatus", write_only)]
struct UpdateStatus {
    /// `"idle"`, `"checking"`, `"current"` (this is the newest version),
    /// `"available"`, `"working"`, `"installed"` (a restart runs it) or
    /// `"failed"`.
    state: String,
    /// The step it's at (working) or that failed (failed): `"check"`,
    /// `"download"`, `"verify"`, `"unpack"`, `"test"`, `"backup"`,
    /// `"install"`, `"undo"` (an install failed, then putting the old
    /// version back did) or `"rollback"`.
    step: Option<String>,
    /// Why it failed (failed).
    reason: Option<String>,
    /// Bytes so far (working, downloading).
    received: Option<f64>,
    /// The download's size in bytes (0 when there's none for this system).
    total: f64,
    /// This version.
    version: String,
    /// The newest release's version, once checked.
    latest: Option<String>,
    /// What changed in it, a line each.
    notes: Vec<String>,
    /// Its page on GitHub.
    page: Option<String>,
    /// The oldest version allowed into online games, when this one is older.
    minimum: Option<String>,
    /// Why, in the developers' words (may be empty).
    #[lua(rename = "minimumReason")]
    minimum_reason: Option<String>,
    /// Why this copy can't update itself.
    cannot: Option<String>,
    /// The player has been asked about the newest version this run.
    asked: bool,
    /// Where `update.log` is.
    log: Option<String>,
}

/// What is remembered on disk (`__update_saved`).
#[derive(crate::lua_api::LuaTable)]
#[allow(dead_code)]
#[lua(name = "EngineUpdateSaved", write_only)]
struct UpdateSaved {
    /// The version the player asked not to hear about.
    skipped: Option<String>,
    /// The version there's a restore point of, to go back to.
    previous: Option<String>,
}

/// What to tell the player once after a start (`__update_ready`).
#[derive(crate::lua_api::LuaTable)]
#[allow(dead_code)]
#[lua(name = "EngineUpdateNotice", write_only)]
struct UpdateNotice {
    /// `"updated"` (from `version`), `"rolledback"` (from `version`) or
    /// `"undone"` (the update to `version` was cut short).
    kind: String,
    version: String,
}

fn status() -> UpdateStatus {
    let now = update::state();
    let (mut step, mut reason, mut received) = (None, None, None);
    let state = match now.phase {
        Phase::Idle => "idle",
        Phase::Checking => "checking",
        Phase::Current => "current",
        Phase::Available => "available",
        Phase::Downloading { received: r, .. } => {
            (step, received) = (Some("download"), Some(r as f64));
            "working"
        }
        Phase::Working(s) => {
            step = Some(s.name());
            "working"
        }
        Phase::Installed => "installed",
        Phase::Failed { step: s, reason: r } => {
            (step, reason) = (Some(s.name()), Some(r));
            "failed"
        }
    };
    let blocked = update::online_blocked();
    let release = now.release;
    UpdateStatus {
        state: state.into(),
        step: step.map(Into::into),
        reason,
        received,
        total: release.as_ref().and_then(|r| r.download.as_ref()).map_or(0.0, |d| d.size as f64),
        version: update::VERSION.into(),
        latest: release.as_ref().map(|r| r.version.to_string()),
        notes: release.as_ref().map(|r| r.notes.clone()).unwrap_or_default(),
        page: release.map(|r| r.page),
        minimum: blocked.as_ref().map(|p| p.minimum_online.to_string()),
        minimum_reason: blocked.map(|p| p.reason),
        cannot: now.cannot.or_else(|| update::place().err()),
        asked: now.asked,
        log: update::log_path().map(|p| p.display().to_string()),
    }
}

pub fn register(lua: &Lua) -> LuaResult<()> {
    lua_fn!(lua, global,
        /// How the updater is getting on. Reads no files: the dialogs ask
        /// each frame.
        #[lua(internal)]
        __update_status = |_, ()| Ok(status()))?;
    lua_fn!(lua, global,
        /// What is remembered between starts.
        #[lua(internal)]
        __update_saved = |_, ()| Ok(UpdateSaved { skipped: update::skipped(), previous: update::previous() }))?;
    lua_fn!(lua, global,
        /// The main menu is up, so this version works
        /// (`update::confirm`). Returns what to tell the player about the last
        /// update, once; nil when there's nothing.
        #[lua(internal)]
        __update_ready = |_, ()| {
            update::confirm();
            let notice = update::state().notice;
            update::clear_notice();
            Ok(notice.map(|n| {
                let (kind, version) = match n {
                    Notice::Updated(v) => ("updated", v),
                    Notice::RolledBack(v) => ("rolledback", v),
                    Notice::Undone(v) => ("undone", v),
                };
                UpdateNotice { kind: kind.into(), version }
            }))
        })?;
    lua_fn!(lua, global,
        /// Whether to look for updates without being asked: a player's copy,
        /// not a build from source.
        #[lua(internal)]
        __update_automatic = |_, ()| Ok(update::checks_by_itself()))?;
    lua_fn!(lua, global,
        /// Looks for a newer version; within half an hour of the last look
        /// only when the player `asked`.
        #[lua(internal)]
        __update_check = |_, asked: bool| {
            update::check(asked);
            Ok(())
        })?;
    lua_fn!(lua, global,
        /// The player is being asked about the newest version: not by
        /// itself again this run.
        #[lua(internal)]
        __update_asked = |_, ()| {
            update::asked();
            Ok(())
        })?;
    lua_fn!(lua, global,
        /// Downloads and installs the newest version.
        #[lua(internal)]
        __update_install = |_, ()| {
            update::install();
            Ok(())
        })?;
    lua_fn!(lua, global,
        /// Gives up on the download.
        #[lua(internal)]
        __update_cancel = |_, ()| {
            update::cancel();
            Ok(())
        })?;
    lua_fn!(lua, global,
        /// Doesn't offer the newest version by itself again.
        #[lua(internal)]
        __update_skip = |_, ()| {
            update::skip();
            Ok(())
        })?;
    lua_fn!(lua, global,
        /// Puts the version before this one back: `installed` or `failed`
        /// once it returns.
        #[lua(internal)]
        __update_rollback = |_, ()| {
            update::roll_back();
            Ok(())
        })?;
    lua_fn!(lua, global,
        /// Starts the version now in place once `ExitApplication` has closed
        /// the window.
        #[lua(internal)]
        __update_restart = |_, ()| {
            update::restart();
            Ok(())
        })?;
    Ok(())
}
