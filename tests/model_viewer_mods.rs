//! The model viewer opened from the main menu (`LaunchModelViewer`, its
//! Extras entry) runs the profile's selected sim mods (the `active_mods`
//! preference), as a lobby game with them would; UI-only and missing ones
//! are left out, and a changed selection counts at the next opening. Needs
//! the FAF checkout and game data; fails without them
//! (`RTS_SKIP_DATA_TESTS=1` skips).

use std::sync::{Arc, Mutex};

use rts_core_engine::debug_ui::DebugUiState;
use rts_core_engine::engine;
use rts_core_engine::ui::UserVm;

const INIT_LUA_PATH: &str = "../fa/setup/bin/init_local_development.lua";
const FA_PATH: &str = "../Supreme Commander Forged Alliance";

/// A vault with one sim mod and one UI-only mod.
fn vault() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rts-model-viewer-mods-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, body) in [
        ("mods/viewer_sim/mod_info.lua", "name = 'Viewer Sim'\nuid = 'viewer-sim-1'\nversion = 1\nui_only = false\n"),
        ("mods/viewer_ui/mod_info.lua", "name = 'Viewer UI'\nuid = 'viewer-ui-1'\nversion = 1\nui_only = true\n"),
    ] {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }
    dir
}

/// The main menu's Extras > Model Viewer: `LaunchModelViewer()` in the
/// front end, then what the renderer takes from it.
fn open_viewer(vm: &UserVm) -> Vec<String> {
    rts_core_engine::ui::session::state(vm.lua()).ui_state = rts_core_engine::ui::session::UiState::Frontend;
    assert!(vm.lua().load("return LaunchModelViewer()").eval::<bool>().unwrap(), "the front end opens it");
    vm.take_viewer_request().unwrap().expect("a viewer request")
}

/// The sim mods the session ran: what the engine published and the
/// sim's `__active_mods`.
fn session_mods(engine: &engine::Engine) -> (Vec<String>, Vec<String>) {
    let published = engine::mods::session().expect("published").sim.iter().map(|m| m.uid.clone()).collect();
    let active = engine.sim_lua().load("local t = {} for _, m in __active_mods or {} do table.insert(t, m.uid) end return t").eval().unwrap();
    (published, active)
}

#[test]
fn menu_model_viewer_runs_the_selected_sim_mods() {
    if !rts_core_engine::test_data::require_game("model viewer mods") {
        return;
    }
    let vault = vault();
    let mut engine = engine::Engine::new_with_vault(INIT_LUA_PATH, FA_PATH, Arc::new(Mutex::new(DebugUiState::new())), Some(&vault)).expect("engine");
    let vm = UserVm::with_cache(engine.vfs.clone(), engine.script_cache.clone()).expect("user vm");
    // The test's own preferences (in memory, no file): both mods and one
    // no longer installed are selected.
    vm.lua().load("SetPreference('active_mods', { ['viewer-sim-1'] = true, ['viewer-ui-1'] = true, ['gone-1'] = true })").exec().unwrap();
    let base = engine::session::SessionConfig { ticks: Some(0), ..Default::default() };

    let mods = open_viewer(&vm);
    assert_eq!(mods, ["viewer-sim-1"], "the sim mod only: UI-only and missing ones are left out");
    let session = base.model_viewer_session(&mods);
    assert!(session.model_viewer && !session.ai && session.launch.is_none());
    engine::mods::clear_session();
    engine.start(&session).expect("session");
    assert_eq!(session_mods(&engine), (vec!["viewer-sim-1".to_owned()], vec!["viewer-sim-1".to_owned()]));

    // The selection changed in the same run: the next opening follows it.
    vm.lua().load("SetPreference('active_mods', {})").exec().unwrap();
    let mods = open_viewer(&vm);
    assert!(mods.is_empty(), "nothing selected: {mods:?}");
    engine::mods::clear_session();
    engine.start(&base.model_viewer_session(&mods)).expect("session");
    assert_eq!(session_mods(&engine), (Vec::<String>::new(), Vec::<String>::new()));

    // `--mod`s (the session's own) run besides the selection, once each.
    let with_flag = engine::session::SessionConfig { mods: vec!["viewer-sim-1".into()], ..base };
    assert_eq!(with_flag.model_viewer_session(&["viewer-sim-1".into()]).mods, ["viewer-sim-1"]);
    let _ = std::fs::remove_dir_all(&vault);
}
