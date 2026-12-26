//! The Lua garbage collection comes after the tick's snapshot has gone to
//! the renderer, so its pause doesn't hold the picture up, and still within
//! its tick (`sim::gc`). Needs FAF's Lua and game data; fails without them
//! (`RTS_SKIP_DATA_TESTS=1` skips).

use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use rts_core_engine::engine::{self, sim, snapshot::Snapshot};

/// Garbage that notes, when it is collected, which snapshot has arrived.
struct Canary {
    rx: Arc<Mutex<Receiver<Snapshot>>>,
    seen: Arc<Mutex<Option<u64>>>,
}

impl mlua::UserData for Canary {}

impl Drop for Canary {
    fn drop(&mut self) {
        let last = self.rx.lock().unwrap().try_iter().last().map(|s| s.sim_tick);
        *self.seen.lock().unwrap() = last;
    }
}

#[test]
fn the_snapshot_goes_before_the_collection() {
    let Some(data) = rts_core_engine::test_data::require_game("gc_after_snapshot") else {
        return;
    };
    let mut engine = data.engine();
    engine.start(&engine::session::SessionConfig { ticks: Some(0), ..Default::default() }).expect("session");
    let (sink, rx, _request) = engine::snapshot::channel();
    engine.set_snapshot_sink(sink);
    let (rx, seen) = (Arc::new(Mutex::new(rx)), Arc::new(Mutex::new(None)));
    drop(engine.sim_lua().create_userdata(Canary { rx: rx.clone(), seen: seen.clone() }).expect("userdata"));
    for _ in 0..2 * sim::gc::EVERY {
        engine.tick().expect("tick");
        let now = sim_tick(&engine);
        if sim::gc::due(now) {
            assert_eq!(*seen.lock().unwrap(), Some(now), "the collecting tick's own snapshot was there first");
            return;
        }
        rx.lock().unwrap().try_iter().for_each(drop);
        assert_eq!(*seen.lock().unwrap(), None, "nothing is collected on other ticks");
    }
    panic!("no collection in {} ticks", 2 * sim::gc::EVERY);
}

fn sim_tick(engine: &engine::Engine) -> u64 {
    engine.sim_lua().app_data_ref::<sim::scheduler::Scheduler>().expect("scheduler").tick()
}
