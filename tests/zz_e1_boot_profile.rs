//! Temporary: measure the per-boot fixed cost.

use rts_core_engine::engine;

#[test]
fn boot_profile() {
    let _ = tracing_subscriber::fmt().with_writer(std::io::stderr).with_max_level(tracing::Level::INFO).try_init();
    let Some(data) = rts_core_engine::test_data::require_game("boot profile") else {
        return;
    };
    let n: usize = std::env::var("E1_BOOTS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
    for i in 0..n {
        eprintln!("E1PROF ===== boot {i} =====");
        let t = std::time::Instant::now();
        let mut e = data.engine();
        let new_t = t.elapsed();
        let session = engine::session::SessionConfig {
            script: None,
            ticks: Some(0),
            create_initial_units: false,
            ai: false,
            ..Default::default()
        };
        e.start(&session).expect("session");
        eprintln!("E1PROF ===== boot {i}: new={new_t:?} start={:?} total={:?}", t.elapsed(), t.elapsed());
    }
}
