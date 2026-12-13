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
//! 1. lets go of all it holds of the device (`RenderState::gpu`) and ends
//!    each head's present thread, putting a stand-in that draws nothing in
//!    its place (the main thread still gets its frames asked for, ten
//!    times a second). Each thread polls the lost device and drops its
//!    surface as it ends: a window takes one swapchain, and the old one
//!    lives as long as anything of the device holds one of its textures
//!    (DX12 refuses the next with "Access is denied");
//! 2. once the threads have ended, makes a device the way the first was
//!    made, from the lost one's own instance while that still gives an
//!    adapter (`hardware::graphics_again`: the same backend, flags and
//!    indirect call validation), and the window's surface; then, on a
//!    thread of its own (DX12 compiles every shader again: seconds), the
//!    surface's configuration, an empty scene and the present thread;
//! 3. tells the new heads what the old ones had been told (present mode,
//!    frame cap, visibility, the interface's files and images), asks the
//!    sim to send again what it sends a scene once
//!    (`DebugRequest::resync`: the publish step reads it, the sim's state
//!    is not touched), and hands the scene no snapshot until that one
//!    (`World::scene_started_over`).
//!
//! The scene then loads its meshes and textures from the file system as it
//! did the first time, and draws from the latest snapshot on. In a game the
//! new heads leave their windows alone until a frame has the world in it
//! (`Presenter::hold_window`), so the last picture stays up meanwhile
//! where the system keeps it. What isn't in a snapshot is not brought
//! back: particles already in the air (their emitters are, and go on
//! emitting) and tread marks laid before the loss.
//!
//! A device that can't be made (or whose surface can't be configured) is
//! tried again after a pause, a few times ([`ATTEMPTS`]; from the third on
//! with nothing kept of the lost one, the adapter chosen as at start-up),
//! and so is one that keeps being lost as soon as it is made
//! ([`QUICK_LOSSES`]); then nothing more is drawn and the game runs on, as
//! it did before any of this.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use super::present::{Command, PresentThread};
use super::state::{Gpu, RenderState};

/// How many times a device is asked for after a loss.
const ATTEMPTS: u32 = 5;
/// Tries from this one on keep nothing of the lost device (its instance).
const AFRESH_FROM: u32 = 3;
/// The pause before the second try; twice as long before each one after.
const RETRY_FIRST: Duration = Duration::from_secs(1);
/// The longest the heads' threads are waited for to end (one may be held
/// by a driver call that never returns on the lost device).
const THREADS_WAIT: Duration = Duration::from_secs(5);
/// The longest the new scene is waited for (its thread held by a driver).
const BUILD_WAIT: Duration = Duration::from_secs(120);
/// A device lost this soon after it was made again is a quick loss; this
/// many in a row and no more are made (a driver that resets every time).
const QUICK_LOSS: Duration = Duration::from_secs(60);
const QUICK_LOSSES: u32 = 5;

/// What the thread that makes the scene hands back.
type Built = Result<(Gpu, PresentThread), String>;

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
    /// Try `attempt` has a device: its scene is being made on a thread of
    /// its own.
    Building { lost: Instant, started: Instant, attempt: u32, quick: u32, built: Receiver<Built>, new: Box<New> },
    /// Made again; no frame of the new scene has been drawn yet.
    Resuming { lost: Instant, rebuilt: Instant, quick: u32 },
    /// Drawing again since `rebuilt`, after `quick` quick losses in a row.
    Recovered { rebuilt: Instant, quick: u32 },
    /// No device could be made: nothing more is drawn.
    GaveUp,
}

/// What the main thread keeps of a device being made ([`Recovery::Building`]).
pub struct New {
    config: wgpu::SurfaceConfiguration,
    present_modes: Vec<wgpu::PresentMode>,
    kept: rts_core_engine::hardware::Kept,
    /// The main thread's own time on it so far.
    main: Duration,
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
        Recovery::Building { lost, started, attempt: n, quick, built, new } => match built.try_recv() {
            Ok(Ok((gpu, presenter))) => resume(s, lost, started, n, quick, gpu, presenter, *new),
            Ok(Err(e)) => failed(s, lost, n, quick, &e),
            Err(TryRecvError::Disconnected) => failed(s, lost, n, quick, "the thread making the scene ended without one"),
            Err(TryRecvError::Empty) if started.elapsed() >= BUILD_WAIT => failed(s, lost, n, quick, "the scene wasn't made in time (its thread is left behind)"),
            Err(TryRecvError::Empty) => s.recovery = Recovery::Building { lost, started, attempt: n, quick, built, new },
        },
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

/// The device is lost: the main thread lets go of all it has of it, and
/// each head's thread ends (its surface goes with it), a stand-in in its
/// place.
fn end_heads(s: &mut RenderState, quick: u32) {
    if quick >= QUICK_LOSSES {
        return give_up(s, &format!("lost {quick} times, each as soon as it was made again"));
    }
    tracing::error!(target: "graphics", quick_losses = quick, "the graphics device is lost: it is made again (the game runs on)");
    let gpu = s.gpu.take();
    // A device given up but not lost (`render::retire_device`) is destroyed
    // as the dev trigger's is, before its heads end: its queue then lets go
    // of what it holds as they poll it.
    if let Some(gpu) = &gpu {
        super::guarded(|| gpu.device.destroy());
    }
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
    // The main thread's part of the device goes now (the scene's snapshots
    // with it: nothing takes them in), so that once the threads have ended
    // nothing of it is left to hold the windows' swapchains.
    super::guarded(move || drop(gpu));
    s.present_out = Default::default();
    s.recovery = Recovery::Ending { lost: Instant::now(), threads, quick };
}

/// Try `n` at a new device: the adapter, the device and the window's
/// surface here (the surface is the window's, made on its thread), the
/// rest on a thread of its own ([`Recovery::Building`]).
fn attempt(s: &mut RenderState, lost: Instant, n: u32, quick: u32) {
    let started = Instant::now();
    tracing::info!(target: "graphics", attempt = n, of = ATTEMPTS, since_lost_ms = lost.elapsed().as_millis() as u64, "graphics rebuild: start");
    if let Some(e) = dev_failure(n) {
        return failed(s, lost, n, quick, &e);
    }
    if n >= AFRESH_FROM && s.kept.take().is_some() {
        tracing::warn!(target: "graphics", attempt = n, "graphics rebuild: nothing of the lost device is kept from here on (the adapter is chosen as at start-up)");
    }
    // (A device lost again while it is being put to use panics in wgpu.)
    let stack = rts_core_engine::diagnostics::catch_expected("the graphics device was lost as it was made again", super::device_lost, || pollster::block_on(super::state::Stack::new(&s.window, s.gpu_passes, s.kept.as_ref())));
    let stack = match stack.unwrap_or_else(|| Err("lost again as it was made".into())) {
        Ok(stack) => stack,
        Err(e) => return failed(s, lost, n, quick, &e),
    };
    let config = stack.config(s.surface_config.width, s.surface_config.height, s.vsync, s.wayland, Some(s.surface_config.present_mode));
    let new = Box::new(New { config: config.clone(), present_modes: stack.caps.present_modes.clone(), kept: stack.kept(), main: started.elapsed() });
    let (tx, built) = std::sync::mpsc::channel();
    let (screenshot_run, gpu_passes, hold, proxy) = (s.screenshot.is_some(), s.gpu_passes, holds(s), s.proxy.clone());
    let number = super::device_number();
    let spawned = std::thread::Builder::new().name("graphics rebuild".into()).spawn(move || {
        rts_core_engine::engine::tracy::name_current();
        let nudge = proxy.clone();
        let made = rts_core_engine::diagnostics::catch_expected("the graphics device was lost as it was made again", move || super::lost_since(number), move || stack.start(&config, screenshot_run, gpu_passes, hold, proxy));
        let _ = tx.send(made.unwrap_or_else(|| Err("lost again as it was made".into())));
        // (The main thread's next step now, not at the stand-in's pace.)
        let _ = nudge.send_event(super::app::UserEvent::PresentReady(0));
    });
    match spawned {
        Ok(_) => s.recovery = Recovery::Building { lost, started, attempt: n, quick, built, new },
        Err(e) => failed(s, lost, n, quick, &format!("no thread to make the scene on: {e}")),
    }
}

/// The new heads hold their windows until the world is drawn: in a game
/// (the main menu has no world to wait for).
fn holds(s: &RenderState) -> bool {
    s.world.tick > 0
}

/// Try `n` failed (`e`): the next after a pause, or none.
fn failed(s: &mut RenderState, lost: Instant, n: u32, quick: u32, e: &str) {
    if n >= ATTEMPTS {
        return give_up(s, e);
    }
    let pause = RETRY_FIRST * (1 << (n - 1));
    tracing::warn!(target: "graphics", attempt = n, of = ATTEMPTS, retry_in_s = pause.as_secs(), "graphics rebuild: failed: {e}");
    s.recovery = Recovery::Waiting { lost, at: Instant::now() + pause, attempt: n, quick };
}

/// No device: the stand-ins stay, the game runs on unseen. A
/// `--screenshot` run has no picture to wait for.
fn give_up(s: &mut RenderState, why: &str) {
    tracing::error!(target: "graphics", "the graphics device couldn't be made again ({why}): nothing more is drawn (the game runs on; start it again to see it)");
    s.recovery = Recovery::GaveUp;
    if let Some((path, _)) = &s.screenshot {
        tracing::error!(path = %path.display(), "screenshot not saved: the graphics device is lost");
        super::exit_now(1);
    }
}

/// The new device's scene and present thread are made: they take the lost
/// ones' place, the heads are told what the old ones had been, and the sim
/// is asked for the world again.
#[allow(clippy::too_many_arguments)]
fn resume(s: &mut RenderState, lost: Instant, started: Instant, n: u32, quick: u32, gpu: Gpu, presenter: PresentThread, new: New) {
    let here = Instant::now();
    let info = gpu.adapter.get_info();
    // (The stand-in goes here.)
    (s.gpu, s.kept, s.presenter, s.surface_config, s.present_modes) = (Some(gpu), Some(new.kept), presenter, new.config, new.present_modes);
    s.presenter.command(Command::MinFrame(s.min_frame));
    s.presenter.command(Command::PresentMode { mode: s.surface_config.present_mode, vsync: s.vsync });
    let interface = s.ui.is_some() || s.ui_booting.is_some();
    if let Some(vfs) = s.world.models_vfs().filter(|_| interface) {
        s.presenter.command(Command::UiVfs(vfs));
    }
    // The second head on the new device, in the window it has.
    if let Some((window, (w, h))) = s.second.as_ref().map(|h| (h.window.clone(), h.size)) {
        match s.start_second_presenter(window.as_ref(), w, h, holds(s)) {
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
    let main = new.main + here.elapsed();
    tracing::info!(target: "graphics", attempt = n, ms = started.elapsed().as_millis() as u64, main_thread_ms = main.as_millis() as u64, since_lost_ms = lost.elapsed().as_millis() as u64, gpu = %info.name, backend = ?info.backend, "graphics rebuild: done (the scene loads again)");
    s.recovery = Recovery::Resuming { lost, rebuilt: Instant::now(), quick };
}

/// `RTS_DEV_LOSE_DEVICE=<tick>[,<tick>...]`: the device is lost as the
/// world reaches each of those ticks (`dev_lose_device` in the console
/// loses it now): for testing this file without a driver reset.
fn dev_trigger(s: &mut RenderState) {
    static TICKS: std::sync::OnceLock<Vec<u64>> = std::sync::OnceLock::new();
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let ticks = TICKS.get_or_init(|| std::env::var("RTS_DEV_LOSE_DEVICE").map(|v| v.split(',').filter_map(|t| t.trim().parse().ok()).collect()).unwrap_or_default());
    let next = NEXT.load(Ordering::Relaxed);
    let Some(&tick) = ticks.get(next) else { return };
    if s.world.tick >= tick && matches!(s.recovery, Recovery::Fine | Recovery::Recovered { .. }) {
        NEXT.store(next + 1, Ordering::Relaxed);
        if let Some(gpu) = &s.gpu {
            super::lose_device(&gpu.device);
        }
    }
}

/// `RTS_DEV_REBUILD_FAILS=<n>`: the first `n` tries at a new device (over
/// the whole run) fail before anything is asked of the driver, for testing
/// the pauses between tries.
fn dev_failure(attempt: u32) -> Option<String> {
    static FAILS: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    static FAILED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let fails = *FAILS.get_or_init(|| std::env::var("RTS_DEV_REBUILD_FAILS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0));
    (FAILED.fetch_add(1, Ordering::Relaxed) < fails).then(|| format!("dev: try {attempt} made to fail"))
}
