//! A lost graphics device is made again.
//!
//! A driver reset (Windows' timeout detection after a GPU hang, a driver
//! update, an external GPU unplugged) loses the device: every object made
//! on it is dead, and nothing more can be drawn with it. The game itself
//! is untouched: the sim, the network and the interface's Lua never use
//! the device, and they run on through all of this.
//!
//! Everything made on a device belongs to the heads' present threads
//! ([`super::present::Presenter`]) and the scene they share, all of it made
//! from a [`super::state::Stack`]. So recovery makes nothing again piece by
//! piece: the main thread, a step a frame ([`step`]),
//! 1. ends each head's present thread, putting a stand-in that draws
//!    nothing in its place (the window keeps its last frame, and the main
//!    thread still gets its frames asked for, ten times a second);
//! 2. once the threads have let go of their surfaces, makes a new stack the
//!    way the first was made (the adapter chosen again by
//!    `hardware::graphics`, a device, the window's surface, an empty scene,
//!    the present threads), and tells the new heads what the old ones had
//!    been told (present mode, frame cap, visibility, the interface's
//!    files and images);
//! 3. asks the sim to send again what it sends a scene once
//!    (`DebugRequest::resync`: the publish step reads it, the sim's state
//!    is not touched), and hands the scene no snapshot until that one
//!    (`World::scene_started_over`).
//!
//! The scene then loads its meshes and textures from the file system as it
//! did the first time, and draws from the latest snapshot on. What isn't
//! in a snapshot is not brought back: particles already in the air (their
//! emitters are, and go on emitting) and tread marks laid before the loss.
//!
//! A device that can't be made is tried again after a pause, a few times
//! ([`ATTEMPTS`]), and so is one that keeps being lost as soon as it is
//! made ([`QUICK_LOSSES`]); then nothing more is drawn and the game runs
//! on, as it did before any of this.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::present::{Command, PresentThread};
use super::state::RenderState;

/// How many times a device is asked for after a loss.
const ATTEMPTS: u32 = 5;
/// The pause before the second try; twice as long before each one after.
const RETRY_FIRST: Duration = Duration::from_secs(1);
/// The longest the heads' threads are waited for to end (one may be held
/// by a driver call that never returns on the lost device).
const THREADS_WAIT: Duration = Duration::from_secs(5);
/// A device lost this soon after it was made again is a quick loss; this
/// many in a row and no more are made (a driver that resets every time).
const QUICK_LOSS: Duration = Duration::from_secs(60);
const QUICK_LOSSES: u32 = 5;

/// Where a loss stands.
#[derive(Default)]
pub enum Recovery {
    /// The device is fine.
    #[default]
    Fine,
    /// Lost: the heads' threads are ending.
    /// (`quick`: the quick losses in a row before this one.)
    Ending { lost: Instant, threads: Vec<Arc<AtomicBool>>, quick: u32 },
    /// Try `attempt` failed: the next at `at`.
    Waiting { lost: Instant, at: Instant, attempt: u32, quick: u32 },
    /// Made again; no frame of the new scene has been drawn yet.
    Resuming { lost: Instant, rebuilt: Instant, quick: u32 },
    /// Drawing again since `rebuilt`, after `quick` quick losses in a row.
    Recovered { rebuilt: Instant, quick: u32 },
    /// No device could be made: nothing more is drawn.
    GaveUp,
}

impl Recovery {
    /// There is a device and a scene to hand snapshots and captures to.
    pub fn drawing(&self) -> bool {
        matches!(self, Self::Fine | Self::Resuming { .. } | Self::Recovered { .. })
    }
}

/// One step of what a lost device needs, each main frame.
pub fn step(s: &mut RenderState) {
    dev_trigger(s);
    match std::mem::take(&mut s.recovery) {
        Recovery::Fine if super::device_lost() => end_heads(s, 0),
        Recovery::Fine => {}
        // (Lost again.)
        Recovery::Resuming { quick, .. } if super::device_lost() => end_heads(s, quick + 1),
        Recovery::Recovered { rebuilt, quick } if super::device_lost() => end_heads(s, if rebuilt.elapsed() < QUICK_LOSS { quick + 1 } else { 0 }),
        Recovery::Ending { lost, threads, quick } => {
            let ended = threads.iter().all(|t| t.load(Ordering::Acquire));
            if ended || lost.elapsed() >= THREADS_WAIT {
                if !ended {
                    tracing::warn!(target: "graphics", waited_s = lost.elapsed().as_secs(), "graphics rebuild: a present thread hasn't ended (held by the lost device): going on without it");
                }
                attempt(s, lost, 1, quick);
            } else {
                s.recovery = Recovery::Ending { lost, threads, quick };
            }
        }
        Recovery::Waiting { lost, at, attempt: n, quick } if Instant::now() >= at => attempt(s, lost, n + 1, quick),
        // (No world to wait for: the main menu.)
        Recovery::Resuming { rebuilt, quick, .. } if s.world.tick == 0 => s.recovery = Recovery::Recovered { rebuilt, quick },
        other => s.recovery = other,
    }
}

/// A frame with the world in it was drawn: the first after a rebuild is
/// said, with how long the picture stood still.
pub fn drew(s: &mut RenderState) {
    if let Recovery::Resuming { lost, rebuilt, quick } = s.recovery {
        tracing::info!(target: "graphics", since_lost_ms = lost.elapsed().as_millis() as u64, since_rebuilt_ms = rebuilt.elapsed().as_millis() as u64, tick = s.world.tick, "graphics rebuild: drawing again");
        s.recovery = Recovery::Recovered { rebuilt, quick };
    }
}

/// The device is lost: each head's thread ends (its surface goes with it;
/// the window keeps the last frame), a stand-in in its place.
fn end_heads(s: &mut RenderState, quick: u32) {
    if quick >= QUICK_LOSSES {
        return give_up(s, &format!("lost {quick} times, each as soon as it was made again"));
    }
    tracing::error!(target: "graphics", quick_losses = quick, "the graphics device is lost: it is made again (the game runs on; the window keeps its last frame meanwhile)");
    let proxy = s.proxy.clone();
    let stand_in = move |head: usize| {
        let proxy = proxy.clone();
        PresentThread::stand_in(if head == 0 { "present (no device)" } else { "present (head 2, no device)" }, move || {
            let _ = proxy.send_event(super::app::UserEvent::PresentReady(head));
        })
    };
    let mut threads = vec![std::mem::replace(&mut s.presenter, stand_in(0)).end()];
    if let Some(h) = s.second.as_mut() {
        threads.push(std::mem::replace(&mut h.presenter, stand_in(1)).end());
    }
    // (Nothing takes these in.)
    s.gpu.scene.snapshots.lock().clear();
    s.present_out = Default::default();
    s.recovery = Recovery::Ending { lost: Instant::now(), threads, quick };
}

/// Try `n` at a new stack.
fn attempt(s: &mut RenderState, lost: Instant, n: u32, quick: u32) {
    let started = Instant::now();
    tracing::info!(target: "graphics", attempt = n, of = ATTEMPTS, since_lost_ms = lost.elapsed().as_millis() as u64, "graphics rebuild: start");
    // (A device lost again while it is being put to use panics in wgpu.)
    let made = rts_core_engine::diagnostics::catch_expected("the graphics device was lost as it was made again", super::device_lost, || rebuild(s)).unwrap_or_else(|| Err("lost again as it was made".into()));
    match made {
        Ok(()) => {
            let info = s.gpu.adapter.get_info();
            tracing::info!(target: "graphics", attempt = n, ms = started.elapsed().as_millis() as u64, since_lost_ms = lost.elapsed().as_millis() as u64, gpu = %info.name, backend = ?info.backend, "graphics rebuild: done (the scene loads again)");
            s.recovery = Recovery::Resuming { lost, rebuilt: Instant::now(), quick };
        }
        Err(e) if n >= ATTEMPTS => give_up(s, &e),
        Err(e) => {
            let pause = RETRY_FIRST * (1 << (n - 1));
            tracing::warn!(target: "graphics", attempt = n, of = ATTEMPTS, retry_in_s = pause.as_secs(), "graphics rebuild: failed: {e}");
            s.recovery = Recovery::Waiting { lost, at: Instant::now() + pause, attempt: n, quick };
        }
    }
}

/// No device: the stand-ins stay, the game runs on unseen. A
/// `--screenshot` run has no picture to wait for.
fn give_up(s: &mut RenderState, why: &str) {
    tracing::error!(target: "graphics", "the graphics device couldn't be made again ({why}): nothing more is drawn (the game runs on; start it again to see it)");
    s.recovery = Recovery::GaveUp;
    if let Some((path, _)) = &s.screenshot {
        tracing::error!(path = %path.display(), "screenshot not saved: the graphics device is lost");
        std::process::exit(1);
    }
}

/// A new stack in the lost one's place, the heads on it told what the old
/// ones had been, and the sim asked for the world again. `Err`: nothing
/// was changed (what was made is let go).
fn rebuild(s: &mut RenderState) -> Result<(), String> {
    let stack = pollster::block_on(super::state::Stack::new(&s.window, s.gpu_passes))?;
    let config = stack.config(s.surface_config.width, s.surface_config.height, s.vsync, s.wayland, Some(s.surface_config.present_mode));
    let present_modes = stack.caps.present_modes.clone();
    let (device, gpu, presenter) = stack.start(&config, s.screenshot.is_some(), s.gpu_passes, s.proxy.clone());
    // (The lost scene and the stand-in go here.)
    (s.device, s.gpu, s.presenter, s.surface_config, s.present_modes) = (device, gpu, presenter, config, present_modes);
    s.presenter.command(Command::MinFrame(s.min_frame));
    s.presenter.command(Command::PresentMode { mode: s.surface_config.present_mode, vsync: s.vsync });
    let interface = s.ui.is_some() || s.ui_booting.is_some();
    if let Some(vfs) = s.world.models_vfs().filter(|_| interface) {
        s.presenter.command(Command::UiVfs(vfs));
    }
    // The second head on the new device, in the window it has.
    if let Some((window, (w, h))) = s.second.as_ref().map(|h| (h.window.clone(), h.size)) {
        match s.start_second_presenter(window.as_ref(), w, h) {
            Ok((presenter, mode)) => {
                if let Some(h) = s.second.as_mut() {
                    (h.presenter, h.present_mode) = (presenter, mode);
                    // (Its font texture is the old renderer's: afresh.)
                    h.egui_ctx = egui::Context::default();
                }
            }
            Err(e) => {
                tracing::error!(target: "graphics", "graphics rebuild: the second head stays closed: {e}");
                s.close_second_head();
            }
        }
    }
    s.pace_main();
    s.apply_visibility();
    // What the old presenter had been sent once: the interface's images
    // and egui's font texture go again, and the sim's side of the scene.
    s.ui_images.clear();
    s.minimap.resend();
    s.egui_resend = true;
    if let Ok(mut r) = s.request.lock() {
        r.resync = true;
    }
    s.world.scene_started_over();
    Ok(())
}

/// `RTS_DEV_LOSE_DEVICE=<tick>[,<tick>...]`: the device is lost as the
/// world reaches each of those ticks (`dev_lose_device` in the console
/// loses it now): for testing this file without a driver reset.
fn dev_trigger(s: &mut RenderState) {
    static TICKS: std::sync::OnceLock<Vec<u64>> = std::sync::OnceLock::new();
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let ticks = TICKS.get_or_init(|| std::env::var("RTS_DEV_LOSE_DEVICE").map(|v| v.split(',').filter_map(|t| t.trim().parse().ok()).collect()).unwrap_or_default());
    let next = NEXT.load(Ordering::Relaxed);
    if ticks.get(next).is_some_and(|&t| s.world.tick >= t) && matches!(s.recovery, Recovery::Fine | Recovery::Recovered { .. }) {
        NEXT.store(next + 1, Ordering::Relaxed);
        super::lose_device(&s.device);
    }
}
