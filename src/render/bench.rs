//! `--bench-window`: each head's frames for the bench report
//! (`engine::bench_frames`), measured as the status bar measures them
//! (`status_bar::frame_bound`), with each head's configuration and the
//! graphics settings refreshed about once a second.
//!
//! Render thread only, and a no-op unless the bench is recording: one push
//! into a reserved vector a frame, nothing logged.

use std::time::{Duration, Instant};

use rts_core_engine::engine::bench_frames::{self, Adapter, Bound, Frame, HeadConfig};

use super::state::{RenderState, SecondHead};
use super::status_bar::frame_bound;

/// How often the configuration and the settings are read again.
const REFRESH: Duration = Duration::from_secs(1);

/// The main window's frame, at the end of `render_frame`: `interval_s`
/// since its last, `main_ms` on the main thread.
pub fn record_main(s: &mut RenderState, interval_s: f32, main_ms: f32) {
    if !bench_frames::enabled() {
        return;
    }
    let (render_ms, gpu_ms, gpu_wait_ms) = (s.present_out.cpu_ms, s.present_out.gpu_last_ms, s.present_out.gpu_wait_ms);
    bench_frames::push(0, frame(s.world.tick, interval_s, main_ms, render_ms, gpu_ms, gpu_wait_ms, s.visibility.hidden()));
    if s.bench_refreshed.is_none_or(|t| t.elapsed() >= REFRESH) {
        s.bench_refreshed = Some(Instant::now());
        refresh(s);
    }
}

/// The second head's frame, at the end of `second_frame` (drawing `tick`).
pub fn record_second(h: &SecondHead, tick: u64, interval_s: f32) {
    if bench_frames::enabled() {
        bench_frames::push(1, frame(tick, interval_s, h.main_ms, h.cpu_ms, h.gpu_ms, h.gpu_wait_ms, h.visibility.hidden()));
    }
}

fn frame(tick: u64, interval_s: f32, main_ms: f32, render_ms: f32, gpu_ms: f32, gpu_wait_ms: f32, hidden: bool) -> Frame {
    let interval_ms = interval_s * 1000.0;
    let bound = Bound::parse(frame_bound(interval_ms, main_ms.max(render_ms), gpu_ms, gpu_wait_ms));
    Frame { at: Instant::now(), tick, interval_ms, main_ms, render_ms, gpu_ms, bound, hidden }
}

/// Each head's configuration and the graphics settings, as they are now.
fn refresh(s: &RenderState) {
    let main = &s.window;
    bench_frames::configure(0, HeadConfig {
        width: s.surface_config.width,
        height: s.surface_config.height,
        scale: main.scale_factor() as f32,
        mode: window_mode(main).into(),
        refresh_hz: refresh_hz(main),
        monitor: main.current_monitor().and_then(|m| m.name()),
        present_mode: format!("{:?}", s.surface_config.present_mode),
        vsync: s.vsync,
    });
    if let Some(h) = &s.second {
        let w = h.window.as_deref();
        bench_frames::configure(1, HeadConfig {
            width: h.size.0,
            height: h.size.1,
            scale: h.scale_factor,
            mode: w.map_or("offscreen", window_mode).into(),
            refresh_hz: w.and_then(refresh_hz),
            monitor: w.and_then(|w| w.current_monitor()).and_then(|m| m.name()),
            present_mode: if w.is_some() { format!("{:?}", h.present_mode) } else { "none".into() },
            vsync: w.is_some() && s.vsync,
        });
    }
    let Some(info) = s.gpu.as_ref().map(|g| g.adapter.get_info()) else { return };
    let driver = [info.driver.trim(), info.driver_info.trim()].into_iter().filter(|d| !d.is_empty()).collect::<Vec<_>>().join(" ");
    let adapter = Adapter { name: info.name.trim().to_string(), backend: format!("{:?}", info.backend), kind: format!("{:?}", info.device_type), driver };
    bench_frames::set_graphics(adapter, graphics(s));
}

/// The settings that change what a frame costs: FAF's Video options as the
/// engine has them (`RenderSettings`; anti-aliasing is SMAA or off, there
/// is no MSAA), and the frame rate cap.
fn graphics(s: &RenderState) -> Vec<(String, String)> {
    let g = &s.settings;
    let on = |b: bool| if b { "on" } else { "off" }.to_string();
    let level = |l: u8| ["low", "medium", "high"].get(l as usize).copied().unwrap_or("high").to_string();
    let shadows = if !g.shadows || g.shadow_fidelity == 0 {
        "off".to_string()
    } else {
        let distance = if g.shadow_lod.is_finite() { format!(", to LOD {:.0}", g.shadow_lod) } else { String::new() };
        format!("{} ({} px{distance})", level(g.shadow_fidelity - 1), g.shadow_size)
    };
    let mut out = vec![
        ("anti-aliasing", if g.smaa { "SMAA".to_string() } else { "off".to_string() }),
        ("fidelity", level(g.fidelity)),
        ("shadows", shadows),
        ("textures", level(2u32.saturating_sub(g.mip_skip) as u8)),
        ("particle limit", g.max_particles.to_string()),
        ("bloom", on(g.bloom)),
        ("sky", on(g.sky)),
        ("look", g.look.map_or("auto", |l| l.name()).to_string()),
        ("frame cap", if s.min_frame.is_zero() { "none".to_string() } else { format!("{:.1} ms", s.min_frame.as_secs_f64() * 1000.0) }),
    ];
    if let Some(lod) = g.force_lod {
        out.push(("forced LOD", lod.to_string()));
    }
    out.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

/// How `window` shows: `windowed`, `borderless` (a borderless fullscreen
/// window, or one without decorations: the second head's on macOS) or
/// `fullscreen` (exclusive).
fn window_mode(window: &winit::window::Window) -> &'static str {
    match window.fullscreen() {
        Some(winit::window::Fullscreen::Exclusive(_)) => "fullscreen",
        Some(winit::window::Fullscreen::Borderless(_)) => "borderless",
        None if !window.is_decorated() => "borderless",
        None => "windowed",
    }
}

fn refresh_hz(window: &winit::window::Window) -> Option<f32> {
    window.current_monitor()?.refresh_rate_millihertz().map(|mhz| mhz as f32 / 1000.0)
}
