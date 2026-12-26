//! The player's fog of war in snapshots: with the game's `FogOfWar` option
//! on, a view army's snapshots carry only what its side knows (enemies seen
//! now, radar blips, remembered structures) and a fog texture whose
//! incremental row updates add up to the sim's current grids; with `'none'`
//! (or no view army) everything is there; a view nobody set is the client's
//! own army's. Runs the default skirmish (two AI
//! armies) plus `dev/scenes/fight.lua`. Needs FAF's Lua and game data; fails
//! without them (`RTS_SKIP_DATA_TESTS=1` skips).

use rts_core_engine::engine::snapshot::{FogUpdate, Sighting, Snapshot, View};
use rts_core_engine::engine::{self, sim};
use rts_core_engine::test_data::GameData;

/// The fight with fog option `fog`, this client playing `human_army`
/// (`None`: an observer).
fn game(data: &GameData, fog: &str, human_army: Option<u32>) -> engine::Engine {
    let mut engine = data.engine();
    let session = engine::session::SessionConfig { script: Some("dev/scenes/fight.lua".into()), ticks: Some(0), fog_of_war: Some(fog.into()), human_army, ..Default::default() };
    engine.start(&session).expect("session");
    engine
}

/// The fog texture as the renderer would hold it after applying updates.
#[derive(Default)]
struct Texture {
    on: bool,
    cols: u32,
    rows: u32,
    levels: Vec<u8>,
    fulls: usize,
}

impl Texture {
    fn apply(&mut self, update: FogUpdate) {
        match update {
            FogUpdate::Off => self.on = false,
            FogUpdate::Grid { cols, rows, full, bands, .. } => {
                self.on = true;
                if full {
                    self.fulls += 1;
                    (self.cols, self.rows) = (cols, rows);
                    self.levels = vec![255; (cols * rows) as usize];
                }
                for (first, bytes) in bands {
                    let start = (first * cols) as usize;
                    self.levels[start..start + bytes.len()].copy_from_slice(&bytes);
                }
            }
        }
    }
}

/// Runs `ticks` ticks viewing as `army` (`None`: an observer), checking
/// every snapshot with `check` (against the sim as it is when the snapshot
/// was made), and returns the fog texture the updates built.
fn view(data: &GameData, fog: &str, army: Option<u32>, ticks: u32, check: impl FnMut(&engine::Engine, &Snapshot)) -> (engine::Engine, Texture) {
    seen_as(data, fog, None, View::of_focus_army(army), ticks, check)
}

/// [`view`] with the view as `view` says, this client playing `human_army`.
fn seen_as(data: &GameData, fog: &str, human_army: Option<u32>, view: View, ticks: u32, mut check: impl FnMut(&engine::Engine, &Snapshot)) -> (engine::Engine, Texture) {
    let mut engine = game(data, fog, human_army);
    let (sink, rx, request) = engine::snapshot::channel();
    request.lock().unwrap().view = view;
    engine.set_snapshot_sink(sink);
    let mut texture = Texture::default();
    for _ in 0..ticks {
        engine.tick().expect("tick");
        while let Ok(mut snap) = rx.try_recv() {
            drop(snap.ticket.take());
            // (The assets-only snapshot has no world.)
            if !snap.entities.is_empty() {
                check(&engine, &snap);
            }
            if let Some(f) = snap.fog.take() {
                texture.apply(f);
            }
        }
    }
    (engine, texture)
}

fn enemy_units(engine: &engine::Engine, army: u32) -> usize {
    let world = engine.sim_lua().app_data_ref::<sim::entity::EntityWorld>().unwrap();
    world.iter().filter(|e| !e.destroyed && e.unit.is_some() && e.army.is_some_and(|a| a != army) && e.fraction_complete > sim::math::Fx::ZERO).count()
}

/// 'explored': army 1's snapshots hold no enemy unit it doesn't detect,
/// blips only for radar / sonar contacts, and fewer enemies than exist.
#[test]
fn explored_hides_undetected_enemies() {
    let Some(data) = rts_core_engine::test_data::require_game("fog_of_war") else {
        return;
    };
    let mut hidden_some = false;
    let (_, texture) = view(&data, "explored", Some(1), 300, |engine, snap| {
        let lua = engine.sim_lua();
        let world = lua.app_data_ref::<sim::entity::EntityWorld>().unwrap();
        let grids = lua.app_data_ref::<sim::vision::IntelGrids>().unwrap();
        let armies = lua.app_data_ref::<sim::army::Armies>().unwrap();
        let mut shown = 0;
        for v in &snap.entities {
            let Some(e) = world.get(v.id) else { continue };
            let Some(owner) = e.army.filter(|_| e.unit.is_some()) else { continue };
            if owner == 1 || armies.alliance(1, owner) == sim::army::Alliance::Ally {
                assert_eq!(v.sighting, Sighting::Seen);
                continue;
            }
            shown += 1;
            let d = grids.detect(1, e);
            match v.sighting {
                Sighting::Seen => assert!(d.eyes(), "enemy {} shown but not seen", v.id),
                Sighting::Blip => assert!(d.any() && !d.eyes() && !grids.ever_seen(1, v.id), "blip {} without a contact, or seen before", v.id),
                Sighting::Identified => assert!(d.any() && !d.eyes() && grids.ever_seen(1, v.id), "identified {} not a contact seen before", v.id),
                Sighting::Remembered => assert!(!d.eyes(), "remembered {} is in sight", v.id),
            }
        }
        drop((world, grids, armies));
        hidden_some |= shown < enemy_units(engine, 1);
    });
    assert!(hidden_some, "army 1 can't see every enemy");
    assert!(texture.on && texture.fulls == 1, "one full texture, then row updates");
    assert!(texture.levels.iter().all(|&l| l >= sim::vision::fog_level::EXPLORED), "'explored': nothing is black");
}

/// 'none', and observers: every unit is there and there's no fog.
#[test]
fn none_and_observers_see_everything() {
    let Some(data) = rts_core_engine::test_data::require_game("fog_of_war") else {
        return;
    };
    for (fog, army) in [("none", Some(1)), ("explored", None)] {
        let (engine, texture) = view(&data, fog, army, 150, |engine, snap| {
            let n = snap.entities.iter().filter(|v| v.sighting != Sighting::Seen).count();
            assert_eq!(n, 0, "{fog}: no blips or memories");
            let world = engine.sim_lua().app_data_ref::<sim::entity::EntityWorld>().unwrap();
            let units = world.iter().filter(|e| !e.destroyed && e.unit.is_some() && e.attachment.is_none()).count();
            let shown = snap.entities.iter().filter(|v| world.get(v.id).is_some_and(|e| e.unit.is_some() && e.attachment.is_none())).count();
            assert_eq!(shown, units, "{fog} {army:?}: every unit shown");
        });
        drop(engine);
        assert!(!texture.on, "{fog} {army:?}: fog off");
    }
}

/// A view no interface handed over fails safe: the client's own army's
/// (here army 1's: the same snapshots as viewing as army 1, enemies it
/// can't see left out), not everything; a client with no army (an
/// observer) still sees everything.
#[test]
fn an_unset_view_is_the_clients_own_army() {
    let Some(data) = rts_core_engine::test_data::require_game("fog_of_war") else {
        return;
    };
    let shown = |human_army: Option<u32>, view: View| {
        let mut shown = Vec::new();
        let (_, texture) = seen_as(&data, "explored", human_army, view, 150, |_, snap| shown.push(snap.entities.iter().map(|v| (v.id, v.sighting)).collect::<Vec<_>>()));
        (shown, texture.on)
    };
    let (unset, fogged) = shown(Some(1), View::Unset);
    let (army, _) = shown(Some(1), View::Army(1));
    assert!(fogged, "fog of war on");
    assert!(unset == army, "the same snapshots as army 1's view");
    let (observer_client, fogged) = shown(None, View::Unset);
    let (observer, _) = shown(None, View::Observer);
    assert!(!fogged, "an observer client: no fog");
    assert!(observer_client == observer, "an observer client sees everything");
    assert!(observer.last().map(Vec::len) > unset.last().map(Vec::len), "army 1 sees less than an observer");
}

/// 'unexplored': the texture starts black away from army 1's side, and its
/// row-by-row updates always equal a fresh build from the sim's grids.
#[test]
fn unexplored_starts_black_and_updates_add_up() {
    let Some(data) = rts_core_engine::test_data::require_game("fog_of_war") else {
        return;
    };
    let (engine, texture) = view(&data, "unexplored", Some(1), 300, |_, _| {});
    let grids = engine.sim_lua().app_data_ref::<sim::vision::IntelGrids>().unwrap();
    let (cols, rows, _) = grids.dimensions();
    assert_eq!((texture.cols, texture.rows), (cols, rows));
    let mut fresh = vec![0u8; (cols * rows) as usize];
    for z in 0..rows {
        grids.fog_row(1, z, false, &mut fresh[(z * cols) as usize..((z + 1) * cols) as usize]);
    }
    assert!(texture.levels == fresh, "incremental rows == a full rebuild");
    let count = |l: u8| fresh.iter().filter(|&&x| x == l).count();
    use sim::vision::fog_level::*;
    assert!(count(UNEXPLORED) > fresh.len() / 2, "most of the map unexplored");
    assert!(count(VISIBLE) > 0, "its side sees something");
}
