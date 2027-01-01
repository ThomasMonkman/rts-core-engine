//! FAF's co-op campaigns (docs/guides/coop-campaigns.md): the list of
//! missions the engine ships, what the campaign screen makes of it and of what
//! is installed, and the screen itself over FAF's main menu. All but the list's
//! own checks need FAF's Lua and game data.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use mlua::prelude::*;
use rts_core_engine::engine::lua::script_cache::ScriptCache;
use rts_core_engine::engine::vfs::MountPoint;
use rts_core_engine::ui::UserVm;
use rts_core_engine::ui::controls::{DrawItem, Modifiers, MouseEvent};

const LIST: &str = include_str!("../src/lua_overrides/lua/ui/campaign/coopmissions.lua");

/// A listed mission: its campaign, folder, name and version.
type Listed = (String, String, String, u32);

/// The engine's own list, read as the screen reads it, as data: its campaigns
/// (name, tag, whether it takes the missions the list doesn't name) and
/// missions.
fn listed() -> (Vec<(String, String, bool)>, Vec<Listed>) {
    let lua = Lua::new();
    let env = lua.create_table().unwrap();
    lua.load(LIST).set_environment(env.clone()).exec().expect("coopmissions.lua is only data");
    let (mut campaigns, mut missions) = (Vec::new(), Vec::new());
    for campaign in env.get::<LuaTable>("Campaigns").expect("Campaigns").sequence_values::<LuaTable>() {
        let campaign = campaign.unwrap();
        let name: String = campaign.get("name").expect("a campaign's name");
        let others: Option<bool> = campaign.get("others").expect("a campaign's others");
        campaigns.push((name.clone(), campaign.get("tag").expect("a campaign's tag"), others.unwrap_or(false)));
        for mission in campaign.get::<LuaTable>("missions").expect("a campaign's missions").sequence_values::<LuaTable>() {
            let mission = mission.unwrap();
            let text = |key: &str| mission.get::<String>(key).unwrap_or_else(|e| panic!("{name}: a mission's {key}: {e}"));
            missions.push((name.clone(), text("folder"), text("name"), mission.get("version").expect("a mission's version")));
        }
    }
    (campaigns, missions)
}

/// The mistakes an edit to the list can make, without game data (CI).
#[test]
fn the_list_is_sound() {
    let (campaigns, missions) = listed();
    for (name, tag, _) in &campaigns {
        assert!(["UEF", "CYBRAN", "AEON", "SERAPHIM", "OFFICIAL", "CUSTOM"].contains(&tag.as_str()), "{name}: no tag {tag}");
    }
    assert_eq!(campaigns.iter().filter(|(_, _, others)| *others).count(), 1, "one campaign takes the missions the list doesn't name");
    let mut folders: Vec<String> = Vec::new();
    for (campaign, folder, name, version) in &missions {
        assert!(folder.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'), "{campaign}, {name}: {folder} isn't a mission's folder (without its version)");
        assert!(!name.is_empty() && *version > 0, "{campaign}: {folder} needs a name and a version");
        let folder = folder.to_ascii_lowercase();
        assert!(!folders.contains(&folder), "{folder} is listed twice");
        folders.push(folder);
    }
}

/// FAF's map vault has every mission of the list. Prints the newest version of
/// each, to bring the list up to date with (network):
/// `cargo test --test coop_campaigns -- --ignored --nocapture`.
#[test]
#[ignore]
fn the_vault_has_every_listed_mission() {
    let mut missing = Vec::new();
    for (campaign, folder, name, version) in listed().1 {
        match rts_core_engine::net::coop_missions::newest_in_vault(&folder, version).expect("FAF's map vault") {
            Some(newest) if newest > version => println!("{campaign}, {name}: {folder} is at version {newest}, listed as {version}"),
            Some(_) => {}
            None => missing.push(format!("{folder}.v{version:04}")),
        }
    }
    assert!(missing.is_empty(), "not in FAF's map vault: {}", missing.join(", "));
}

/// An interface on FAF's files with a few of `files` (path and text) added, as
/// `mods/coop` and the vault's maps are, and FAF's co-op mod's mark: what its
/// hook of uiutil.lua sets.
struct Coop {
    vm: UserVm,
    dir: PathBuf,
}

impl Drop for Coop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn coop(test: &str, files: &[(&str, String)]) -> Option<Coop> {
    let data = rts_core_engine::test_data::require_game("co-op campaign tests")?;
    let dir = std::env::temp_dir().join(format!("coop_campaigns_{test}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (path, text) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let mut vfs = data.engine().vfs.read().unwrap().clone();
    vfs.mount_folder(MountPoint { source: dir.clone(), mountpoint: "/".into() }).expect("mount");
    // Copies share the scripts they have translated, by path.
    files.iter().for_each(|(path, _)| vfs.invalidate(path));
    let vfs = Arc::new(RwLock::new(vfs));
    let cache = Arc::new(ScriptCache::new(vfs.clone()));
    let vm = UserVm::with_cache(vfs, cache).expect("user vm");
    vm.init().expect("userInit.lua");
    vm.lua().load("import('/lua/ui/uiutil.lua').requiredType = 'campaign_coop'").exec().unwrap();
    Some(Coop { vm, dir })
}

/// A map's scenario file of `kind`, called `name`, with two players' armies.
fn scenario(folder: &str, base: &str, kind: &str, name: &str) -> (String, String) {
    let text = format!(
        "version = 3
ScenarioInfo = {{
    name = '{name}', description = 'About {name}.\\nHold the line.', type = '{kind}', size = {{ 256, 256 }},
    map = '/maps/{folder}/{base}.scmap', save = '/maps/{folder}/{base}_save.lua', script = '/maps/{folder}/{base}_script.lua',
    Configurations = {{ standard = {{ teams = {{ {{ name = 'FFA', armies = {{ 'Player1', 'QAI', 'Player2' }} }} }} }} }},
}}"
    );
    (format!("maps/{folder}/{base}_scenario.lua"), text)
}

/// What `GetCampaigns` says, as "campaign: number name file version" lines, of
/// the missions with a scenario file or outside the list.
fn installed(vm: &UserVm) -> Vec<String> {
    vm.lua()
        .load(
            r#"
            local lines = {}
            for _, campaign in import('/lua/ui/campaign/coopcampaigns.lua').GetCampaigns() do
                for _, mission in campaign.missions do
                    if mission.file or not mission.version then
                        table.insert(lines, string.format('%s: %s %s, %s, v%s', campaign.name, tostring(mission.number or '-'), mission.name, mission.file, tostring(mission.installed or 'own')))
                    end
                end
            end
            return lines
            "#,
        )
        .eval()
        .unwrap()
}

/// The list and what's on disk come together: the newest version of a mission
/// counts, a copy without a version (a mission maker's) before any; a co-op
/// map the list doesn't name joins the standalone missions; other maps don't.
#[test]
fn installed_missions_are_found() {
    let own = |f: &str, b: &str, n: &str| scenario(f, b, "campaign_coop", n);
    let files = [
        own("scca_coop_e01.v0009", "SCCA_Coop_E01", "Black Earth"),
        own("SCCA_Coop_E01.v0024", "SCCA_Coop_E01", "Black Earth"),
        own("X1CA_Coop_002.v0031", "X1CA_Coop_002", "Dawn"),
        own("X1CA_Coop_002", "X1CA_Coop_002", "Dawn"),
        own("faf_coop_new_mission.v0003", "FAF_Coop_New_Mission", "New Mission"),
        scenario("some_map.v0001", "some_map", "skirmish", "Some Map"),
        ("maps/broken.v0001/broken_scenario.lua".to_owned(), "ScenarioInfo = {".to_owned()),
    ];
    let files: Vec<(&str, String)> = files.iter().map(|(p, t)| (p.as_str(), t.clone())).collect();
    let Some(coop) = coop("installed", &files) else { return };
    let vm = &coop.vm;
    let found: Vec<String> = installed(vm).iter().map(|l| l.to_lowercase()).collect();
    assert_eq!(
        found,
        [
            "vanilla uef campaign: 1 black earth, /maps/scca_coop_e01.v0024/scca_coop_e01_scenario.lua, v24",
            "forged alliance campaign: 2 dawn, /maps/x1ca_coop_002/x1ca_coop_002_scenario.lua, vown",
            "standalone missions: - new mission, /maps/faf_coop_new_mission.v0003/faf_coop_new_mission_scenario.lua, v3",
        ]
    );
    // The whole list is there, installed or not.
    let count: usize = vm.lua().load("local n = 0 for _, c in import('/lua/ui/campaign/coopcampaigns.lua').GetCampaigns() do n = n + table.getn(c.missions) end return n").eval().unwrap();
    assert_eq!(count, listed().1.len() + 1);

    // What a lobby opens on: the map asked for, if it is there.
    let lobby = |wanted: &str| -> Option<String> { vm.lua().load(format!("return import('/lua/ui/campaign/coopcampaigns.lua').LobbyScenario({wanted})")).eval::<Option<String>>().unwrap().map(|s| s.to_lowercase()) };
    assert_eq!(lobby("'/maps/X1CA_Coop_002.v0031/x1ca_coop_002_scenario.lua'").as_deref(), Some("/maps/x1ca_coop_002.v0031/x1ca_coop_002_scenario.lua"));
    for missing in ["nil", "'/maps/x1ca_coop_001/x1ca_coop_001_scenario.lua'"] {
        assert_eq!(lobby(missing).as_deref(), Some("/maps/scca_coop_e01.v0024/scca_coop_e01_scenario.lua"), "{missing}");
    }
}

/// The co-op mod's own list is used instead of the engine's; one with a
/// mistake in it isn't, and the engine's stands in.
#[test]
fn the_co_op_mods_list_comes_first() {
    let names = |list: &str, test: &str| -> Option<Vec<String>> {
        let coop = coop(test, &[("mods/coop/campaigns.lua", list.to_owned())])?;
        let names = coop.vm.lua().load("local names = {} for _, c in import('/lua/ui/campaign/coopcampaigns.lua').GetCampaigns() do table.insert(names, c.name) end return names").eval().unwrap();
        Some(names)
    };
    // (A campaign with no missions yet isn't shown.)
    let own = "Campaigns = { { name = 'Soon', missions = {} }, { name = 'Ours', tag = 'CUSTOM', missions = { { folder = 'FAF_Coop_X', name = 'X', version = 1 } } } }";
    let Some(own) = names(own, "own_list") else { return };
    assert_eq!(own, ["Ours"]);
    for (test, broken) in [
        ("syntax", "Campaigns = {"),
        ("empty", "Missions = {}"),
        ("no_version", "Campaigns = { { name = 'Ours', missions = { { folder = 'FAF_Coop_X', name = 'X' } } } }"),
    ] {
        assert_eq!(names(broken, test).unwrap()[0], "Vanilla UEF Campaign", "{test}");
    }
}

/// The screen over FAF's main menu, with the downloads played by the test: a
/// mission is chosen, fetched, tried again after a failure, and played or
/// hosted once it is there.
#[test]
fn the_campaign_screen() {
    let (path, text) = scenario("faf_coop_operation_blockade.v0005", "FAF_Coop_Operation_Blockade", "campaign_coop", "Blockade");
    let Some(coop) = coop("screen", &[]) else { return };
    let vm = &coop.vm;
    vm.set_screen(1024.0, 768.0).unwrap();
    vm.lua()
        .load(
            "rawset(_G, 'Calls', {})
            rawset(_G, 'Downloads', {})
            rawset(_G, '__coop_mission_status', function(mission) return Downloads[mission] end)
            rawset(_G, '__coop_mission_download', function(mission, version)
                table.insert(Calls, 'download ' .. mission .. ' ' .. version)
                Downloads[mission] = { state = 'downloading', received = 0 }
                return Downloads[mission]
            end)
            local lobby = import('/lua/ui/lobby/lobby.lua')
            lobby.CreateLobby = function(protocol, port, name, uid, nat, over, exit)
                table.insert(Calls, 'lobby ' .. protocol)
                rawset(_G, 'LeaveLobby', exit)
            end
            lobby.HostGame = function(name, file, alone) table.insert(Calls, string.lower(string.format('host %s %s %s', name, file, tostring(alone)))) end
            import('/lua/user/prefs.lua').SetToCurrentProfile('MenuTutorialPrompt', true)",
        )
        .exec()
        .unwrap();
    let calls = || -> Vec<String> { vm.lua().load("local c = Calls rawset(_G, 'Calls', {}) return c").eval().unwrap() };
    let download = |fields: &str| vm.lua().load(format!("Downloads['FAF_Coop_Operation_Blockade'] = {{ {fields} }}")).exec().unwrap();
    let run = |seconds: f32| {
        for _ in 0..(seconds * 60.0) as u32 {
            vm.frame(1.0 / 60.0).unwrap();
        }
    };
    let texts = || -> Vec<String> { vm.draw_list().unwrap().into_iter().filter_map(|i| if let DrawItem::Text { text, .. } = i { Some(text) } else { None }).collect() };
    let shows = |part: &str| texts().iter().any(|t| t.contains(part));
    let click = |label: &str| {
        let items = vm.draw_list().unwrap();
        let (x, y) = items
            .iter()
            .rev()
            .find_map(|i| match i {
                DrawItem::Text { rect, text, .. } if text == label => Some(((rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no '{label}' drawn: {:?}", texts()));
        vm.mouse(MouseEvent::Move, x, y, Modifiers::default()).unwrap();
        vm.mouse(MouseEvent::Press(1), x, y, Modifiers { left: true, ..Default::default() }).unwrap();
        vm.mouse(MouseEvent::Release(1), x, y, Modifiers::default()).unwrap();
        run(0.5);
    };
    vm.start_front_end().expect("main menu");
    run(7.0);
    click("Campaign");
    run(2.0);
    for campaign in ["Vanilla UEF Campaign", "Vanilla Cybran Campaign", "Vanilla Aeon Campaign", "Forged Alliance Campaign", "Coalition Campaign", "Seraphim Campaign", "Standalone missions"] {
        assert!(shows(campaign), "{campaign}: {:?}", texts());
    }
    assert!(shows("1.  Black Earth") && shows("Not on this computer yet"), "the first campaign's missions: {:?}", texts());

    // Coalition's first mission isn't here: its button downloads it.
    click("Coalition Campaign");
    assert!(shows("5.  Red Revenge") && !shows("1.  Black Earth"), "{:?}", texts());
    click("Download");
    assert_eq!(calls(), ["download FAF_Coop_Operation_Blockade 5"]);
    download("state = 'downloading', received = 12, total = 48");
    run(0.5);
    assert!(shows("Downloading 25%") && shows("25%"), "{:?}", texts());
    download("state = 'failed', reason = \"couldn't reach FAF's map vault\"");
    run(0.5);
    assert!(shows("couldn't reach FAF's map vault"), "{:?}", texts());
    click("Try Again");
    assert_eq!(calls(), ["download FAF_Coop_Operation_Blockade 5"]);

    // It arrives, as `net::map_download` mounts one.
    let file = coop.dir.join("vault").join(path.trim_start_matches("maps/"));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, text).unwrap();
    let vfs = vm.lua().app_data_ref::<Arc<RwLock<rts_core_engine::engine::vfs::Vfs>>>().unwrap().clone();
    vfs.write().unwrap().mount_folder(MountPoint { source: file.parent().unwrap().into(), mountpoint: "/maps/faf_coop_operation_blockade.v0005".into() }).unwrap();
    download("state = 'done'");
    run(0.5);
    assert!(shows("Version 5, 1-2 players") && shows("About Blockade.") && shows("Hold the line."), "{:?}", texts());

    // Played alone, in FAF's lobby; leaving it comes back to the mission.
    click("Play");
    let hosted = "host blockade /maps/faf_coop_operation_blockade.v0005/faf_coop_operation_blockade_scenario.lua true";
    assert_eq!(calls(), ["lobby None", hosted]);
    assert!(!shows("Coalition Campaign"));
    vm.lua().load("LeaveLobby()").exec().unwrap();
    run(0.5);
    assert!(shows("Version 5, 1-2 players"), "{:?}", texts());

    // Hosted: FAF's screen asks for a name and hosts it.
    click("Host Game");
    click("OK");
    assert_eq!(calls(), ["lobby UDP", &hosted.replace("true", "false")]);
    vm.lua().load("LeaveLobby()").exec().unwrap();
    run(0.5);

    // Back to the main menu.
    vm.key("Esc", false, false, false).unwrap();
    run(7.0);
    assert!(shows("Skirmish") && !shows("Coalition Campaign"), "{:?}", texts());
}

/// A co-op lobby with no mission to open on says where to get them, instead of
/// opening on one that isn't there.
#[test]
fn skirmish_without_missions_says_where_they_are() {
    let Some(coop) = coop("no_missions", &[]) else { return };
    let vm = &coop.vm;
    vm.set_screen(1024.0, 768.0).unwrap();
    vm.start_front_end().expect("main menu");
    let run = |seconds: f32| {
        for _ in 0..(seconds * 60.0) as u32 {
            vm.frame(1.0 / 60.0).unwrap();
        }
    };
    run(7.0);
    vm.lua().load("import('/lua/user/prefs.lua').SetToCurrentProfile('MenuTutorialPrompt', true) import('/lua/ui/menus/main.lua').ButtonSkirmish()").exec().unwrap();
    run(3.0);
    let texts: Vec<String> = vm.draw_list().unwrap().into_iter().filter_map(|i| if let DrawItem::Text { text, .. } = i { Some(text) } else { None }).collect();
    assert!(texts.iter().any(|t| t.contains("no co-op missions")), "{texts:?}");
    assert!(!texts.iter().any(|t| t == "Launch Game"), "{texts:?}");
}
