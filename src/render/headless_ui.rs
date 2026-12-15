//! `--headless-with-ui`: FAF's interface without a window.
//!
//! The sim runs headless on its own thread with a snapshot sink in lockstep
//! with this loop (`snapshot::SnapshotSink::lockstep`). Each snapshot goes
//! into a render-side [`World`] as a window's would (no GPU: its scene
//! deltas are dropped), then the interface gets what a window's frame gives
//! it: the Sync tables, the units, one beat and one frame of
//! [`FRAME_SECONDS`]. It hands the sim its view each tick, as a window does
//! (its focus army's side under fog of war: [`UserVm::view`]), so the next
//! snapshots show it only what that army knows. Its orders and
//! `SimCallback`s become player commands
//! through [`PlayerControl`], on the window's order channel. Only then is
//! the snapshot acknowledged, with the count of commands sent so far. The
//! sim runs the next tick meanwhile and waits only before the one after
//! (`snapshot::await_consumer`), taking exactly the commands acknowledged:
//! they land a tick later than with no overlap, but on the same tick in
//! every run of the game.
//!
//! Left out (nothing to look at): cameras moving, picks, the draw list,
//! sounds. A frame-paced window may run several frames a tick or several
//! ticks a frame, so its commands can land on other ticks than here.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};

use rts_core_engine::engine::snapshot::{SharedDebugRequest, Snapshot};
use rts_core_engine::ui::UserVm;

use super::player::PlayerControl;
use super::world::World;

/// The interface's clock per sim tick: one frame of a game second's tenth.
pub const FRAME_SECONDS: f32 = 0.1;

/// The screen the interface lays out on (logical pixels).
const SCREEN: (u32, u32) = (1920, 1080);

pub struct Options {
    /// `--prefs` (else none: the player's own preferences would make runs
    /// differ between machines). Never written back.
    pub prefs: Option<std::path::PathBuf>,
    /// `--ui-lua`: run in the interface once it has been up 6 s.
    pub ui_lua: Option<String>,
    /// `--player`.
    pub player: Option<u32>,
    /// `--player-bot`: started when `ui_lua` would run.
    pub player_bot: Option<rts_core_engine::ui::player_bot::PlayerBot>,
}

struct Driver {
    world: World,
    /// What the sim's snapshots should show: the interface's view.
    request: SharedDebugRequest,
    player: PlayerControl,
    vm: Option<UserVm>,
    booting: Option<UserVm>,
    failed: bool,
    prefs: Option<std::path::PathBuf>,
    ui_lua: Option<String>,
    player_bot: Option<rts_core_engine::ui::player_bot::PlayerBot>,
    ghosts: super::frame::GhostChecks,
    ui_tick: u64,
    selection: Vec<u32>,
    alliances: Option<Arc<Vec<(u32, u32, rts_core_engine::engine::sim::army::Alliance)>>>,
    army_display: Option<Arc<Vec<rts_core_engine::engine::snapshot::ArmyDisplay>>>,
    custom_names: Option<Arc<Vec<(u32, String)>>>,
    game_over_told: bool,
}

/// Runs the interface on the snapshots from `rx` until the sim ends (the
/// channel closes), acknowledging each on `handled` once its commands are
/// on `orders` (with the count of commands sent so far). Its view goes on
/// `request` (the channel's, from `snapshot::channel`).
pub fn run(rx: Receiver<Snapshot>, request: SharedDebugRequest, handled: Sender<rts_core_engine::engine::snapshot::Handled>, orders: crate::engine::sim::input::OrderSender, options: Options) {
    let sent = orders.clone();
    // The interface's units are the snapshot's as they are (a window's are
    // blended between two).
    let mut world = World::new(SCREEN.0, SCREEN.1);
    world.fixed_blend = Some(1.0);
    let mut d = Driver {
        world,
        request,
        player: PlayerControl::new(options.player, Vec::new(), Some(orders)),
        vm: None,
        booting: None,
        failed: false,
        prefs: options.prefs,
        ui_lua: options.ui_lua,
        player_bot: options.player_bot,
        ghosts: Default::default(),
        ui_tick: u64::MAX,
        selection: Vec::new(),
        alliances: None,
        army_display: None,
        custom_names: None,
        game_over_told: false,
    };
    // `World::receive` takes what's waiting on a channel: one snapshot at a
    // time, handed on through this one.
    let (one_tx, one) = std::sync::mpsc::channel();
    while let Ok(snap) = rx.recv() {
        let started = std::time::Instant::now();
        let _ = one_tx.send(snap);
        drop(d.world.receive(&one, SCREEN.0 as f32 / SCREEN.1 as f32));
        if !d.failed {
            d.update();
        }
        if handled.send(rts_core_engine::engine::snapshot::Handled { commands: sent.sent(), took: started.elapsed() }).is_err() {
            break;
        }
    }
}

/// The sim sent a new `theirs` since the interface was given `mine`.
fn changed<T>(mine: &Option<Arc<T>>, theirs: &Option<Arc<T>>) -> bool {
    theirs.as_ref().is_some_and(|t| !mine.as_ref().is_some_and(|m| Arc::ptr_eq(m, t)))
}

impl Driver {
    /// The interface as `frame::update_ui` starts it: the VM and
    /// `userInit.lua` once the file system and the session's mods are
    /// known, the game interface once the armies' units are in.
    fn boot(&mut self) {
        let Some(vfs) = self.world.models_vfs() else { return };
        if self.booting.is_none() {
            let Some(mods) = rts_core_engine::engine::mods::session() else { return };
            let vm = match self.world.script_cache.clone() {
                Some(cache) => UserVm::with_cache(vfs, cache),
                None => UserVm::new(vfs),
            };
            let vm = vm.inspect(|vm| {
                if let Some(p) = &self.prefs
                    && let Err(e) = vm.load_prefs(p)
                {
                    tracing::warn!("preferences {}: {e}", p.display());
                }
            });
            match vm.and_then(|vm| vm.activate_session_mods(&mods).map(|_| vm)).and_then(|vm| vm.init().map(|_| vm)) {
                Ok(vm) => self.booting = Some(vm),
                Err(e) => {
                    tracing::error!("user layer failed to start: {e}");
                    self.failed = true;
                    return;
                }
            }
        }
        let w = &self.world;
        let (Some(armies), Some(scenario)) = (w.armies.clone(), w.scenario.clone()) else { return };
        if w.tick < 10 && !w.latest_entities().iter().any(|e| e.army != 0) {
            return;
        }
        let Some(vm) = self.booting.take() else { return };
        let campaign_mode = w.campaign_mode;
        self.player.adopt_army(w.local_army, false);
        let observer = self.player.player.is_none();
        let started = vm
            .set_armies(&armies)
            .and_then(|_| vm.set_army_display(w.army_display.as_deref().map_or(&[], |c| c.as_slice())))
            .and_then(|_| vm.set_alliances(w.alliances.as_deref().map_or(&[], |a| a.as_slice())))
            .and_then(|_| vm.set_scenario(&scenario))
            .and_then(|_| vm.set_session_flags(false, observer))
            .and_then(|_| vm.set_focus_army(self.player.player.map_or(-1, |a| a as i64)))
            .and_then(|_| vm.set_screen(SCREEN.0 as f32, SCREEN.1 as f32))
            .and_then(|_| vm.start_hud_with(campaign_mode));
        match started {
            Ok(()) => {
                tracing::info!(tick = w.tick, "user layer started (headless)");
                self.alliances = w.alliances.clone();
                self.army_display = w.army_display.clone();
                self.vm = Some(vm);
            }
            Err(e) => {
                tracing::error!("user layer failed to start: {e}");
                self.failed = true;
            }
        }
    }

    /// One tick of the interface (the parts of `frame::update_ui` that
    /// don't need a window), then its commands to the sim.
    fn update(&mut self) {
        if self.vm.is_none() {
            self.boot();
        }
        let Some(vm) = &self.vm else { return };
        let w = &self.world;
        let states: Vec<rts_core_engine::ui::CameraState> = w
            .cameras
            .iter()
            .map(|(name, c)| rts_core_engine::ui::CameraState { name: name.to_owned(), focus: c.target.into(), zoom: c.zoom, min: c.min_zoom, max: c.max_zoom, pitch: c.pitch(), heading: c.heading, moving: false })
            .collect();
        let _ = vm.set_camera_states(&states);
        let _ = vm.take_camera_requests();
        if let Some(f) = self.world.focus_army_changed.take() {
            self.player.player = u32::try_from(f).ok().filter(|&a| a > 0);
            if let Err(e) = vm.set_focus_army(f.into()) {
                tracing::warn!("UI focus army: {e}");
            }
        }
        let w = &self.world;
        if changed(&self.alliances, &w.alliances) {
            if let Some(a) = &w.alliances
                && let Err(e) = vm.set_alliances(a)
            {
                tracing::warn!("UI alliances: {e}");
            }
            self.alliances = w.alliances.clone();
        }
        if changed(&self.army_display, &w.army_display) {
            if let Some(c) = &w.army_display
                && let Err(e) = vm.set_army_display(c)
            {
                tracing::warn!("UI army display: {e}");
            }
            self.army_display = w.army_display.clone();
        }
        if changed(&self.custom_names, &w.custom_names) {
            if let Some(n) = &w.custom_names
                && let Err(e) = vm.set_custom_names(n)
            {
                tracing::warn!("UI custom names: {e}");
            }
            self.custom_names = w.custom_names.clone();
        }
        for v in std::mem::take(&mut self.world.pending_sync) {
            if let Err(e) = vm.sync(&v) {
                tracing::warn!("UI sync: {e}");
            }
        }
        let w = &self.world;
        if w.game_over && !self.game_over_told {
            self.game_over_told = true;
            if let Err(e) = vm.set_game_over() {
                tracing::warn!("UI game over: {e}");
            }
        }
        if let Ok(Some(ids)) = vm.take_selection_request() {
            self.player.selection = ids;
        }
        if self.player.selection != self.selection {
            let _ = vm.update_units(&w.interface_units(&self.player.selection));
            if let Err(e) = vm.set_selection(&self.player.selection) {
                tracing::warn!("UI selection: {e}");
            }
            self.selection = self.player.selection.clone();
        }
        if w.tick != self.ui_tick {
            vm.set_world(w.ui_world());
            if let Some(d) = &w.deposits {
                vm.set_deposits(d.clone());
            }
            let _ = vm.refresh_held_units(&self.selection);
            if let Some(query) = self.ghosts.beat(w, vm)
                && let Ok(mut r) = self.request.lock()
            {
                r.placement = query;
            }

            if vm.update_units(&w.interface_units(&self.selection)).unwrap_or(false)
                && let Err(e) = vm.refresh_selection()
            {
                tracing::warn!("UI selection refresh: {e}");
            }
            self.ui_tick = w.tick;
            if let Err(e) = vm.beat(w.sim_tick, &w.economy) {
                tracing::warn!("UI beat: {e}");
            }
        }
        if let Err(e) = vm.frame(FRAME_SECONDS) {
            tracing::warn!("UI frame: {e}");
        }
        // The world as its army's player sees it (fog of war), as a
        // window's (`frame::update_build_ghost`); until the interface is up
        // the view is unset, which the sim takes as the client's own army.
        if let Ok(mut r) = self.request.lock() {
            r.view = vm.view();
        }
        if vm.time() > 6.0
            && let Some(code) = self.ui_lua.take()
            && let Err(e) = rts_core_engine::ui::run_source(vm.lua(), &code, "=--ui-lua")
        {
            tracing::warn!(target: "lua", "--ui-lua failed: {e}");
        }
        if vm.time() > 6.0
            && let Some(bot) = self.player_bot.take()
            && let Err(e) = bot.start(vm.lua())
        {
            tracing::warn!(target: "lua", "--player-bot failed: {e}");
        }
        // What a window does with them (`frame::update_ui`).
        let orders = match vm.take_orders() {
            Ok(o) => o,
            Err(e) => {
                tracing::warn!("UI orders: {e}");
                return;
            }
        };
        for o in orders {
            if let Some(spawn) = o.spawn {
                tracing::info!(sim_tick = w.sim_tick, blueprint = %spawn.blueprint, army = spawn.army, "interface CreateUnit");
                self.player.spawn_ui(spawn);
                continue;
            }
            if let Some(callback) = o.callback {
                tracing::info!(sim_tick = w.sim_tick, func = %callback.func, "interface SimCallback");
                self.player.sim_callback_ui(o.units.unwrap_or_default(), callback);
                continue;
            }
            if let Some(t) = o.toggle {
                self.player.toggle_ui(w, o.units.as_deref(), t);
                continue;
            }
            if let Some(script) = o.script {
                self.player.script_ui(w, o.units.as_deref(), script, crate::engine::sim::command::CommandTarget::None, !o.clear);
                continue;
            }
            if o.command == "UNITCOMMAND_Dock" {
                self.player.issue_dock(w, o.units.as_deref(), !o.clear);
                continue;
            }
            if o.command == rts_core_engine::ui::BUILD_CLICK {
                if let (Some(bp), Some(at)) = (o.blueprint.as_deref(), o.position)
                    && let Some(spot) = super::frame::build_click_spot(w, vm, bp, glam::Vec3::from_array(at))
                {
                    self.player.issue_builds_for(w, o.units.as_deref().unwrap_or(&[]), &[(bp.to_lowercase(), spot)], !o.clear);
                }
                continue;
            }
            match rts_core_engine::ui::command_kind(&o.command) {
                Some(kind) => {
                    use rts_core_engine::engine::sim::command::CommandKind as K;
                    let queue = if matches!(kind, K::BuildFactory | K::Upgrade) { !o.clear } else { false };
                    self.player.issue_ui(w, o.units.as_deref(), kind, o.blueprint.as_deref(), o.count, queue, o.position);
                }
                None => tracing::debug!(command = o.command, "interface order not supported yet"),
            }
        }
        // The interface hears every order given (moho's OnCommandIssued), as
        // a window's does (`frame.rs`).
        for o in std::mem::take(&mut self.player.issued) {
            if let Err(e) = vm.command_issued(o.kind, o.target, o.queue, o.blueprint.as_deref(), &o.units, o.script.as_ref()) {
                tracing::warn!("UI OnCommandIssued: {e}");
                if !o.queue {
                    let _ = vm.end_command_mode(true);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rts_core_engine::engine;
    use rts_core_engine::engine::snapshot::{Sighting, View};

    /// One headless game of `ticks` with the interface for `player` (also
    /// the session's human army; `None`: an observer), which runs `ui_lua`
    /// once up. `look` sees every snapshot before the interface does. The
    /// sim's checksum at the end, the commands it applied (its recording),
    /// and the view the interface last handed over.
    fn game(data: &rts_core_engine::test_data::GameData, ticks: u64, name: &str, player: Option<u32>, ui_lua: Option<String>, mut look: impl FnMut(&Snapshot)) -> (u64, Vec<engine::sim::input::Scheduled>, View) {
        let record = std::env::temp_dir().join(format!("rts-headless-ui-{}-{name}.rec", std::process::id()));
        let (mut sink, rx, request) = engine::snapshot::channel();
        let handled = sink.lockstep();
        let (orders, link) = engine::sim::input::channel();
        let path = record.clone();
        let data = data.clone();
        let sim = std::thread::spawn(move || {
            let mut engine = data.engine();
            engine.set_snapshot_sink(sink);
            engine.set_input_link(link);
            engine.record_commands(&path).expect("recording");
            engine.start(&engine::session::SessionConfig { ticks: Some(ticks), create_initial_units: true, ai: true, ai_armies: 2, human_army: player, ..Default::default() }).expect("session");
            engine.checksum()
        });
        // Each snapshot looked at on its way to the interface.
        let (seen_tx, seen) = std::sync::mpsc::channel();
        let ui_request = request.clone();
        let ui = std::thread::spawn(move || run(seen, ui_request, handled, orders, Options { prefs: None, ui_lua, player, player_bot: None }));
        for snap in rx {
            look(&snap);
            if seen_tx.send(snap).is_err() {
                break;
            }
        }
        drop(seen_tx);
        ui.join().expect("interface thread");
        let checksum = sim.join().expect("sim thread");
        let text = std::fs::read_to_string(&record).expect("recording");
        let _ = std::fs::remove_file(&record);
        let applied = text.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')).map(|l| engine::sim::input::decode(l).expect("replay line")).collect();
        let view = request.lock().unwrap().view;
        (checksum, applied, view)
    }

    #[test]
    fn interface_callbacks_reach_the_sim_on_the_same_tick_every_run() {
        let Some(data) = rts_core_engine::test_data::require_game("headless interface") else {
            return;
        };
        let callbacks = |applied: &[engine::sim::input::Scheduled]| applied.iter().filter_map(|s| Some((s.tick, s.command.callback.as_ref()?.func.clone()))).collect::<Vec<_>>();
        let ping = || Some("SimCallback({Func = 'SpawnPing', Args = {Owner = 1, Type = 'alert', Location = {100, 0, 100}}})".to_string());
        let (first, applied, _) = game(&data, 150, "a", None, ping(), |_| {});
        let sent = callbacks(&applied);
        // `--ui-lua` runs 6 interface seconds in (one frame a tick): the
        // ping goes out with tick 60's reply, which the sim waits for only
        // after tick 61 (it ran 61 meanwhile), so it runs at 62.
        assert!(sent.contains(&(62, "SpawnPing".to_string())), "the interface's ping reached the sim: {sent:?}");
        let (second, again, _) = game(&data, 150, "b", None, ping(), |_| {});
        assert_eq!(callbacks(&again), sent, "the same commands on the same ticks");
        assert_eq!(second, first, "the same game");
    }

    /// What a game's snapshots showed of army 2 (an enemy of army 1, its
    /// base across the map): its entities shown as seen, those shown any
    /// other way (blips, remembered structures), and whether a fog texture
    /// came.
    #[derive(Debug, Default)]
    struct Shown {
        enemy_seen: usize,
        enemy_unseen: usize,
        fog: bool,
    }

    fn shown(data: &rts_core_engine::test_data::GameData, player: Option<u32>, name: &str) -> (Shown, View) {
        let mut shown = Shown::default();
        let (_, _, view) = game(data, 80, name, player, None, |snap| {
            for v in snap.entities.iter().filter(|v| v.army == 2) {
                if v.sighting == Sighting::Seen {
                    shown.enemy_seen += 1;
                } else {
                    shown.enemy_unseen += 1;
                }
            }
            shown.fog |= matches!(snap.fog, Some(engine::snapshot::FogUpdate::Grid { .. }));
        });
        (shown, view)
    }

    /// The interface plays army 1: it hands the sim army 1's view, and its
    /// snapshots never show army 2's units, which army 1 can't see yet
    /// (only blips or remembered structures could come).
    #[test]
    fn a_players_interface_sees_through_its_armys_fog() {
        let Some(data) = rts_core_engine::test_data::require_game("headless interface") else {
            return;
        };
        let (shown, view) = shown(&data, Some(1), "army");
        assert_eq!(view, View::Army(1), "the interface handed over its army's view");
        assert!(shown.fog, "fog of war on: {shown:?}");
        assert_eq!(shown.enemy_seen, 0, "no enemy unit army 1 can't see: {shown:?}");
    }

    /// An observer's interface hands over an observer's view and sees every
    /// army as it is.
    #[test]
    fn an_observers_interface_sees_everything() {
        let Some(data) = rts_core_engine::test_data::require_game("headless interface") else {
            return;
        };
        let (shown, view) = shown(&data, None, "observer");
        assert_eq!(view, View::Observer, "the interface handed over an observer's view");
        assert!(!shown.fog, "no fog: {shown:?}");
        assert!(shown.enemy_seen > 0 && shown.enemy_unseen == 0, "army 2 shown as it is: {shown:?}");
    }

    /// `--player-bot` playing army 1 against an AI for 3000 ticks (5
    /// minutes): it has built extractors, power and a factory and made
    /// units (the sim's count), and all of it came as player commands (the
    /// recording: army 1's builds at points, its factory orders and a
    /// scout's move); with the build ghost looked at first, most builds
    /// ordered stand.
    #[test]
    fn the_player_bot_builds_a_base_and_an_army_through_player_commands() {
        let Some(data) = rts_core_engine::test_data::require_game("player bot") else {
            return;
        };
        use engine::sim::command::CommandKind as K;
        let record = std::env::temp_dir().join(format!("rts-player-bot-{}.rec", std::process::id()));
        let (mut sink, rx, request) = engine::snapshot::channel();
        let handled = sink.lockstep();
        let (orders, link) = engine::sim::input::channel();
        let path = record.clone();
        let data = data.clone();
        let sim = std::thread::spawn(move || {
            let mut engine = data.engine();
            engine.set_snapshot_sink(sink);
            engine.set_input_link(link);
            engine.record_commands(&path).expect("recording");
            let session = engine::session::SessionConfig { ticks: Some(3000), create_initial_units: true, ai: true, ai_armies: 2, human_army: Some(1), ..Default::default() };
            engine.start(&session).expect("session");
            let count = "local b = ArmyBrains[1] local function n(c) return table.getn(b:GetListOfUnits(c, false)) end \
                return n(categories.MASSEXTRACTION), n(categories.ENERGYPRODUCTION * categories.STRUCTURE), n(categories.FACTORY * categories.STRUCTURE), n(categories.MOBILE - categories.COMMAND)";
            engine.sim_lua().load(count).eval::<(usize, usize, usize, usize)>().expect("army 1's units")
        });
        let bot = rts_core_engine::ui::player_bot::PlayerBot::load(None, 1).expect("built-in bot");
        run(rx, request, handled, orders, Options { prefs: None, ui_lua: None, player: Some(1), player_bot: Some(bot) });
        let (extractors, power, factories, mobile) = sim.join().expect("sim thread");
        let text = std::fs::read_to_string(&record).expect("recording");
        let _ = std::fs::remove_file(&record);
        let applied: Vec<engine::sim::input::Scheduled> = text.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')).map(|l| engine::sim::input::decode(l).expect("replay line")).collect();
        assert!(extractors >= 3 && power >= 1 && factories >= 1 && mobile >= 4, "army 1 built a base and units: {extractors} extractors, {power} power, {factories} factories, {mobile} mobile units");
        let mine = |kind: K| applied.iter().filter(|s| s.command.army == 1 && s.command.kind == kind).collect::<Vec<_>>();
        let builds = mine(K::BuildMobile);
        assert!(builds.iter().any(|s| s.command.blueprint.as_deref().is_some_and(|b| b.ends_with("b1103"))), "extractors ordered as builds");
        assert!(builds.iter().any(|s| s.command.blueprint.as_deref().is_some_and(|b| b.ends_with("b0101"))), "a factory ordered as a build");
        assert!(builds.iter().all(|s| matches!(s.command.target, engine::sim::command::CommandTarget::Ground(_))), "builds at a point");
        assert!(!mine(K::BuildFactory).is_empty(), "factory orders");
        // It looks at the build ghost before clicking: most builds stand.
        let structures = extractors + power + factories;
        assert!(structures * 10 >= builds.len() * 6, "{structures} structures stand of {} builds ordered", builds.len());
        // A scout went to look at the enemy.
        assert!(!mine(K::Move).is_empty(), "a scout sent out");
    }
}
