//! `--bench-window`: the frames each head drew while a `--bench` case ran in
//! a window, for the case's report (`bench::Recorder`).
//!
//! The render thread pushes one [`Frame`] per head per frame ([`push`], into
//! vectors reserved up front: no allocation or logging in a frame), and
//! about once a second each head's configuration and the graphics settings
//! ([`configure`], [`set_graphics`]). The sim thread's recorder takes them
//! when the run ends ([`take`]) and summarises them ([`summarise`]).
//!
//! A frame's numbers are the status bar's (`render::status_bar`): the time
//! since the head's last frame (what FPS counts), the main thread's, the
//! render thread's and the GPU's time on it (the slowest of the three is
//! the time the frame took to make), and what limited it: `cpu` or `gpu`
//! when its work filled the frame, else `wait` (the status bar's `vsync`:
//! vsync, the frame cap, or waiting on something else). Each frame carries
//! the sim tick it drew, so the graph puts frames on the ticks' axis: the
//! summary counts the frames that drew a measured tick (past the warmup).
//!
//! A hidden window (behind others, minimised, on another desktop) draws at
//! 10 Hz (`render::present::HIDDEN_FRAME`): its frames are kept in the
//! series but left out of the summary, which says how many there were.
//!
//! Render-side wall time only: nothing here reaches sim state, and a run
//! without `--bench-window` never enables it (`push` is then one atomic
//! load).

use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use serde::Serialize;

/// The heads a run can have: the main window and FAF's second head.
pub const HEADS: usize = 2;

/// Frames reserved per head: about 18 minutes at 60 FPS before a push
/// grows a vector.
const RESERVE: usize = 1 << 16;

static LOG: OnceLock<Mutex<Log>> = OnceLock::new();

/// What limited a frame (`render::status_bar::frame_bound`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bound {
    Cpu,
    Gpu,
    /// Neither's work filled the frame (the status bar's `vsync`).
    Wait,
}

impl Bound {
    /// From the status bar's `cpu`, `gpu` or `vsync`.
    pub fn parse(s: &str) -> Self {
        match s {
            "cpu" => Self::Cpu,
            "gpu" => Self::Gpu,
            _ => Self::Wait,
        }
    }

    /// The report's one letter a frame (`bound`: "ggcw...").
    fn letter(self) -> char {
        match self {
            Self::Cpu => 'c',
            Self::Gpu => 'g',
            Self::Wait => 'w',
        }
    }
}

/// One frame of one head.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub at: Instant,
    /// The sim tick of the snapshot it drew.
    pub tick: u64,
    /// Since the head's last frame (ms).
    pub interval_ms: f32,
    /// The main thread's, the render thread's and the GPU's time on it
    /// (ms; the GPU's 0 when it isn't timed).
    pub main_ms: f32,
    pub render_ms: f32,
    pub gpu_ms: f32,
    pub bound: Bound,
    /// Its window was hidden (not counted in the summary).
    pub hidden: bool,
}

impl Frame {
    /// The time it took to make (the status bar's frame time): the slowest
    /// of the three, which work on successive frames in parallel.
    pub fn made_ms(&self) -> f32 {
        self.main_ms.max(self.render_ms).max(self.gpu_ms)
    }
}

/// How a head shows.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct HeadConfig {
    /// Its size in physical pixels, and physical pixels per logical one.
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    /// `windowed`, `borderless`, `fullscreen` (exclusive) or `offscreen`.
    pub mode: String,
    /// Its monitor's refresh rate, and the monitor (as the OS names it).
    pub refresh_hz: Option<f32>,
    pub monitor: Option<String>,
    /// wgpu's present mode (`Fifo`, `Mailbox`, `Immediate`; `none` offscreen)
    /// and whether it stands for vsync on.
    pub present_mode: String,
    pub vsync: bool,
}

impl HeadConfig {
    /// "2048x1536 @2x windowed 120 Hz, Immediate (vsync off)"
    fn text(&self) -> String {
        let hz = self.refresh_hz.map_or_else(String::new, |hz| format!(" {hz:.0} Hz"));
        let present = if self.mode == "offscreen" { String::new() } else { format!(", {} (vsync {})", self.present_mode, if self.vsync { "on" } else { "off" }) };
        format!("{}x{} @{}x {}{hz}{present}", self.width, self.height, trim(self.scale), self.mode)
    }
}

/// The graphics adapter the windows draw with.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Adapter {
    pub name: String,
    /// wgpu's backend (`Metal`, `Vulkan`, `Dx12`) and device type.
    pub backend: String,
    pub kind: String,
    pub driver: String,
}

/// What the render thread has recorded.
#[derive(Default)]
pub struct Log {
    heads: [HeadLog; HEADS],
    adapter: Option<Adapter>,
    graphics: Vec<(String, String)>,
}

#[derive(Default)]
struct HeadLog {
    config: Option<HeadConfig>,
    frames: Vec<Frame>,
}

/// Starts recording (`--bench-window`, before the window opens).
pub fn enable() {
    LOG.get_or_init(|| Mutex::new(Log { heads: std::array::from_fn(|_| HeadLog { config: None, frames: Vec::with_capacity(RESERVE) }), ..Log::default() }));
}

/// Whether frames are being recorded.
pub fn enabled() -> bool {
    LOG.get().is_some()
}

fn with(f: impl FnOnce(&mut Log)) {
    if let Some(mut log) = LOG.get().and_then(|l| l.lock().ok()) {
        f(&mut log);
    }
}

/// Head `head`'s frame (0 the main window).
pub fn push(head: usize, frame: Frame) {
    with(|log| {
        if let Some(h) = log.heads.get_mut(head) {
            h.frames.push(frame);
        }
    });
}

/// Head `head`'s configuration now.
pub fn configure(head: usize, config: HeadConfig) {
    with(|log| {
        if let Some(h) = log.heads.get_mut(head) {
            h.config = Some(config);
        }
    });
}

/// The adapter and the graphics settings in effect (name, value).
pub fn set_graphics(adapter: Adapter, graphics: Vec<(String, String)>) {
    with(|log| {
        log.adapter = Some(adapter);
        log.graphics = graphics;
    });
}

/// Everything recorded so far (the run ended); later frames start afresh.
pub fn take() -> Option<Log> {
    let mut log = LOG.get()?.lock().ok()?;
    Some(std::mem::take(&mut *log))
}

/// A windowed run's part of the report.
#[derive(Serialize)]
pub struct WindowReport {
    /// The game speed (`--speed`; `max` unless given).
    pub speed: String,
    pub adapter: Option<Adapter>,
    /// The graphics settings in effect at the end (name, value).
    pub graphics: Vec<(String, String)>,
    pub heads: Vec<HeadReport>,
}

/// One head's frames: the summary over the shown frames that drew a
/// measured tick, and every frame from tick 1 on (warmup first) as series.
#[derive(Serialize)]
pub struct HeadReport {
    /// 1: the main window, 2: the second head.
    pub head: usize,
    pub config: Option<HeadConfig>,
    pub frames: u64,
    /// Measured frames left out because the window was hidden.
    pub hidden_frames: u64,
    /// Frames over the time between them (frames a second).
    pub fps_mean: f64,
    /// The time between frames (ms).
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub worst_ms: f64,
    pub worst_tick: u64,
    /// The time to make a frame (ms): the status bar's frame time.
    pub made_p50_ms: f64,
    pub made_p95_ms: f64,
    /// The share of frames each limited (0-1).
    pub cpu_bound: f64,
    pub gpu_bound: f64,
    pub wait_bound: f64,
    /// Per frame, from tick 1 on: the tick it drew, when (ms since the first
    /// tick began), the time since the last frame, the main thread's,
    /// render thread's and GPU's ms, and what limited it (a letter a frame:
    /// `c`, `g` or `w`; `h` when its window was hidden).
    pub frame_tick: Vec<u64>,
    pub frame_at_ms: Vec<f32>,
    pub frame_ms: Vec<f32>,
    pub main_ms: Vec<f32>,
    pub render_ms: Vec<f32>,
    pub gpu_ms: Vec<f32>,
    pub bound: String,
}

impl HeadReport {
    /// "head 1    2048x1536 @2x windowed 120 Hz, Immediate (vsync off): 118.2 fps
    /// mean, p50 8.3 p95 11.2 p99 14.0 worst 41.0 ms (tick 233), made in p50
    /// 7.1 p95 10.2 ms (gpu-bound 63%, cpu 30%, vsync 7%)"
    fn text(&self) -> String {
        let config = self.config.as_ref().map_or_else(|| "?".to_string(), HeadConfig::text);
        let hidden = if self.hidden_frames > 0 {
            format!("; {} frames left out, the window was hidden (keep it in front)", self.hidden_frames)
        } else {
            String::new()
        };
        if self.frames == 0 {
            return format!("  head {}    {config}: no shown frames drew a measured tick{hidden}", self.head);
        }
        let mut bounds = [("cpu", self.cpu_bound), ("gpu", self.gpu_bound), ("wait", self.wait_bound)];
        bounds.sort_by(|a, b| b.1.total_cmp(&a.1));
        let bounds: Vec<String> = bounds.iter().filter(|b| b.1 > 0.0).enumerate().map(|(i, (k, v))| format!("{k}{} {:.0}%", if i == 0 { "-bound" } else { "" }, v * 100.0)).collect();
        format!(
            "  head {}    {config}: {:.1} fps mean, p50 {:.1} p95 {:.1} p99 {:.1} worst {:.1} ms (tick {}), made in p50 {:.1} p95 {:.1} ms ({}){hidden}",
            self.head, self.fps_mean, self.p50_ms, self.p95_ms, self.p99_ms, self.worst_ms, self.worst_tick, self.made_p50_ms, self.made_p95_ms, bounds.join(", "),
        )
    }
}

impl WindowReport {
    /// The summary's lines for the window: the speed and settings, then a
    /// line a head.
    pub fn text(&self) -> String {
        let mut out = format!("\n  window    speed {}", self.speed);
        if let Some(a) = &self.adapter {
            out += &format!(", {} ({}, {})", a.name, a.backend, a.kind);
        }
        if !self.graphics.is_empty() {
            out += &format!("\n  graphics  {}", self.graphics.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", "));
        }
        for h in &self.heads {
            out += "\n";
            out += &h.text();
        }
        out
    }
}

/// `log`'s summary: the frames that drew tick 1 or later, measured past
/// `warmup`; times from `first_tick`.
pub fn summarise(log: Log, speed: String, first_tick: Instant, warmup: u64) -> WindowReport {
    let heads = log
        .heads
        .into_iter()
        .enumerate()
        .filter(|(_, h)| h.config.is_some() || !h.frames.is_empty())
        .map(|(i, h)| head_report(i + 1, h, first_tick, warmup))
        .collect();
    WindowReport { speed, adapter: log.adapter, graphics: log.graphics, heads }
}

fn head_report(head: usize, h: HeadLog, first_tick: Instant, warmup: u64) -> HeadReport {
    let frames: Vec<Frame> = h.frames.into_iter().filter(|f| f.tick >= 1).collect();
    let hidden_frames = frames.iter().filter(|f| f.tick > warmup && f.hidden).count() as u64;
    let measured: Vec<&Frame> = frames.iter().filter(|f| f.tick > warmup && !f.hidden).collect();
    let mut intervals: Vec<f32> = measured.iter().map(|f| f.interval_ms).collect();
    intervals.sort_by(f32::total_cmp);
    let mut made: Vec<f32> = measured.iter().map(|f| f.made_ms()).collect();
    made.sort_by(f32::total_cmp);
    let total_ms: f64 = intervals.iter().map(|v| f64::from(*v)).sum();
    let worst = measured.iter().max_by(|a, b| a.interval_ms.total_cmp(&b.interval_ms));
    let share = |b: Bound| if measured.is_empty() { 0.0 } else { measured.iter().filter(|f| f.bound == b).count() as f64 / measured.len() as f64 };
    let us = |v: f32| (v * 1000.0).round() / 1000.0;
    HeadReport {
        head,
        config: h.config,
        frames: measured.len() as u64,
        hidden_frames,
        fps_mean: if total_ms > 0.0 { measured.len() as f64 * 1000.0 / total_ms } else { 0.0 },
        p50_ms: percentile(&intervals, 0.50),
        p95_ms: percentile(&intervals, 0.95),
        p99_ms: percentile(&intervals, 0.99),
        worst_ms: worst.map_or(0.0, |f| f64::from(f.interval_ms)),
        worst_tick: worst.map_or(0, |f| f.tick),
        made_p50_ms: percentile(&made, 0.50),
        made_p95_ms: percentile(&made, 0.95),
        cpu_bound: share(Bound::Cpu),
        gpu_bound: share(Bound::Gpu),
        wait_bound: share(Bound::Wait),
        frame_tick: frames.iter().map(|f| f.tick).collect(),
        frame_at_ms: frames.iter().map(|f| us(f.at.saturating_duration_since(first_tick).as_secs_f32() * 1000.0)).collect(),
        frame_ms: frames.iter().map(|f| us(f.interval_ms)).collect(),
        main_ms: frames.iter().map(|f| us(f.main_ms)).collect(),
        render_ms: frames.iter().map(|f| us(f.render_ms)).collect(),
        gpu_ms: frames.iter().map(|f| us(f.gpu_ms)).collect(),
        bound: frames.iter().map(|f| if f.hidden { 'h' } else { f.bound.letter() }).collect(),
    }
}

/// The `p` percentile of `sorted` (nearest rank), 0 when empty.
fn percentile(sorted: &[f32], p: f64) -> f64 {
    sorted.get(((sorted.len() as f64 * p).ceil() as usize).saturating_sub(1)).map_or(0.0, |v| f64::from(*v))
}

/// `2.0` as "2", `1.5` as "1.5".
fn trim(v: f32) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(at: Instant, tick: u64, interval_ms: f32, gpu_ms: f32, bound: Bound) -> Frame {
        Frame { at, tick, interval_ms, main_ms: 2.0, render_ms: 3.0, gpu_ms, bound, hidden: false }
    }

    /// Frames before the first tick are left out; the summary counts only
    /// those past the warmup, the series every one from tick 1.
    #[test]
    fn the_summary_counts_measured_frames() {
        let t0 = Instant::now();
        let mut log = Log::default();
        log.heads[0].config = Some(HeadConfig { width: 2048, height: 1536, scale: 2.0, mode: "windowed".into(), refresh_hz: Some(120.0), monitor: None, present_mode: "Immediate".into(), vsync: false });
        log.heads[0].frames = vec![
            frame(t0, 0, 500.0, 0.0, Bound::Cpu),
            frame(t0, 3, 40.0, 0.0, Bound::Cpu),
            frame(t0, 11, 10.0, 9.0, Bound::Gpu),
            frame(t0, 12, 10.0, 9.0, Bound::Gpu),
            frame(t0, 12, 10.0, 9.0, Bound::Gpu),
            frame(t0, 13, 30.0, 1.0, Bound::Cpu),
            Frame { hidden: true, ..frame(t0, 14, 100.0, 1.0, Bound::Wait) },
        ];
        let r = summarise(log, "max".into(), t0, 10);
        assert_eq!(r.heads.len(), 1, "a head without frames or a configuration isn't reported");
        let h = &r.heads[0];
        assert_eq!((h.frames, h.hidden_frames), (4, 1));
        assert!((h.fps_mean - 4000.0 / 60.0).abs() < 1e-9);
        assert_eq!((h.p50_ms, h.worst_ms, h.worst_tick), (10.0, 30.0, 13));
        assert_eq!((h.made_p50_ms, h.made_p95_ms), (9.0, 9.0));
        assert_eq!((h.gpu_bound, h.cpu_bound, h.wait_bound), (0.75, 0.25, 0.0));
        assert_eq!(h.frame_tick, [3, 11, 12, 12, 13, 14]);
        assert_eq!(h.bound, "cgggch");
        let text = r.text();
        assert!(text.contains("head 1    2048x1536 @2x windowed 120 Hz, Immediate (vsync off): 66.7 fps mean"), "{text}");
        assert!(text.contains("(gpu-bound 75%, cpu 25%); 1 frames left out, the window was hidden"), "{text}");
    }

    #[test]
    fn an_offscreen_head_has_no_present_mode() {
        let c = HeadConfig { width: 1024, height: 768, scale: 1.5, mode: "offscreen".into(), present_mode: "none".into(), ..HeadConfig::default() };
        assert_eq!(c.text(), "1024x768 @1.5x offscreen");
    }
}
