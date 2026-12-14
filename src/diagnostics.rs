//! What goes in the log for a player's bug report: the machine it ran on
//! (at startup) and any crash (a panic, with where it happened and a
//! backtrace). The GPU and its driver are logged by the renderer when it
//! picks one (`render::state`).

/// Logs the engine build, OS, CPU, cores and memory.
pub fn log_system() {
    use sysinfo::System;
    let mut sys = System::new();
    sys.refresh_memory();
    sys.refresh_cpu_list(sysinfo::CpuRefreshKind::nothing());
    let cpu = sys.cpus().first().map_or_else(|| "unknown".to_string(), |c| c.brand().trim().to_string());
    let cores = std::thread::available_parallelism().map_or(0, |n| n.get());
    let pools_for = crate::threads::cores();
    let gib = |bytes: u64| format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64);
    tracing::info!(
        build = concat!(env!("CARGO_PKG_VERSION"), "+", env!("RTS_BUILD_ID")),
        os = %System::long_os_version().unwrap_or_else(|| std::env::consts::OS.to_string()),
        arch = std::env::consts::ARCH,
        cpu = %cpu,
        threads = cores,
        pools_for,
        ram = %gib(sys.total_memory()),
        ram_free = %gib(sys.available_memory()),
        "system"
    );
}

/// Panics go to the log (message, where, backtrace) as well as the
/// console: a player who double-clicked the program never sees the
/// console, and the log is what they send.
pub fn log_panics() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if CAUGHT.get() {
            return;
        }
        // One a caller is ready for ([`catch_expected`]): said, not a crash.
        if EXPECTED.with_borrow(|e| e.as_ref().is_some_and(|(_, expected)| expected())) {
            let why = EXPECTED.with_borrow(|e| e.as_ref().map_or("", |(why, _)| why));
            let thread = std::thread::current();
            tracing::warn!(target: "panic", thread = thread.name().unwrap_or("?"), "dropped ({why}): {}", info.to_string().lines().take(4).collect::<Vec<_>>().join(" / "));
            return;
        }
        let thread = std::thread::current();
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!(target: "panic", thread = thread.name().unwrap_or("?"), "crashed: {info}\n{backtrace}");
        previous(info);
    }));
}

thread_local! {
    /// Set while [`catch_panic`] runs: its panics are the caller's to
    /// report, not a crash.
    static CAUGHT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

thread_local! {
    /// Set while [`catch_expected`] runs: why a panic may come, and whether
    /// one that does is that one.
    static EXPECTED: std::cell::RefCell<Option<(&'static str, std::rc::Rc<dyn Fn() -> bool>)>> = const { std::cell::RefCell::new(None) };
}

/// Runs `f`; a panic in it while `expected()` holds is dropped (`None`,
/// and a warning in the log saying `why` in place of [`log_panics`]'
/// "crashed"), any other goes on as it would have. For work on a graphics
/// device, which wgpu panics in once the device is lost (a mapped buffer
/// that is no longer there): the caller gives the work up.
pub fn catch_expected<R>(why: &'static str, expected: impl Fn() -> bool + 'static, f: impl FnOnce() -> R) -> Option<R> {
    let expected: std::rc::Rc<dyn Fn() -> bool> = std::rc::Rc::new(expected);
    let was = EXPECTED.replace(Some((why, expected.clone())));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    EXPECTED.set(was);
    match result {
        Ok(r) => Some(r),
        Err(_) if expected() => None,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// Runs `f`, turning a panic in it into `Err(message)`, without the
/// "crashed" log line [`log_panics`] writes for a real crash. For calls
/// into a dependency that can panic on bad input (`full_moon` on some
/// malformed Lua), where the caller has a fallback and logs its own warning.
pub fn catch_panic<R>(f: impl FnOnce() -> R) -> Result<R, String> {
    let was = CAUGHT.replace(true);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    CAUGHT.set(was);
    result.map_err(|payload| {
        payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "panic".to_string())
    })
}

/// Counts slow frames or ticks and logs them for bug reports without
/// flooding the log: a summary at most every 10 s (how many, the worst and
/// when), and at once any that froze for a second or more.
pub struct Hitches {
    what: &'static str,
    since: std::time::Instant,
    count: u32,
    worst: (f64, u64),
}

impl Hitches {
    pub fn new(what: &'static str) -> Self {
        Hitches { what, since: std::time::Instant::now(), count: 0, worst: (0.0, 0) }
    }

    /// One took `ms` when it had `budget_ms`; `at` says when (a tick).
    pub fn note(&mut self, ms: f64, budget_ms: f64, at: u64) {
        if ms > budget_ms {
            self.count += 1;
            if ms > self.worst.0 {
                self.worst = (ms, at);
            }
            if ms >= 1000.0 {
                tracing::warn!(what = self.what, ms = format!("{ms:.0}"), budget_ms = format!("{budget_ms:.0}"), at, "hitch: froze");
            }
        }
        if self.since.elapsed().as_secs() >= 10 {
            if self.count > 0 {
                tracing::warn!(what = self.what, count = self.count, worst_ms = format!("{:.0}", self.worst.0), worst_at = self.worst.1, budget_ms = format!("{budget_ms:.0}"), "hitch: slow in the last 10 s");
            }
            *self = Hitches::new(self.what);
        }
    }
}

/// The Lua VMs' heaps (bytes) for the memory log line, published by their
/// threads: the sim's after each tick of a session (0 outside one: no line
/// is written), the interface's once a second.
pub static SIM_LUA_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static UI_LUA_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How often a session logs its memory ([`log_memory`]).
pub const MEMORY_LOG_PERIOD: std::time::Duration = std::time::Duration::from_secs(60);

/// Clears [`SIM_LUA_BYTES`] when the session's sim loop ends, however it
/// ends.
pub struct SessionHeap;

impl Drop for SessionHeap {
    fn drop(&mut self) {
        SIM_LUA_BYTES.store(0, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The GPU memory the renderer holds, as the backend reports it (bytes).
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuMemory {
    /// In live allocations.
    pub allocated: u64,
    /// In the memory blocks the allocations come from (`allocated` where
    /// the backend doesn't say).
    pub reserved: u64,
    /// Live allocations (0: not reported).
    pub allocations: u64,
}

/// One line of the memory the game holds, so that a hang or crash under
/// memory pressure shows in a player's log: the process's resident set and
/// its virtual size (on Windows the commit charge, what counts against the
/// page file), the machine's free and total RAM, the sim's and the
/// interface's Lua heaps, and the GPU's (`gpu`, when the backend reports
/// it). The render loop calls it every [`MEMORY_LOG_PERIOD`]; it writes
/// only while a session runs.
pub fn log_memory(gpu: Option<GpuMemory>) {
    use std::sync::atomic::Ordering::Relaxed;
    let sim_lua = SIM_LUA_BYTES.load(Relaxed);
    if sim_lua == 0 {
        return;
    }
    let mb = |bytes: u64| bytes / (1 << 20);
    let process = memory_stats::memory_stats();
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    let gpu = gpu.unwrap_or_default();
    tracing::info!(
        target: "memory",
        resident_mb = process.map_or(0, |m| mb(m.physical_mem as u64)),
        virtual_mb = process.map_or(0, |m| mb(m.virtual_mem as u64)),
        ram_free_mb = mb(sys.available_memory()),
        ram_total_mb = mb(sys.total_memory()),
        sim_lua_mb = mb(sim_lua),
        ui_lua_mb = mb(UI_LUA_BYTES.load(Relaxed)),
        gpu_allocated_mb = mb(gpu.allocated),
        gpu_reserved_mb = mb(gpu.reserved),
        gpu_allocations = gpu.allocations,
        "in use"
    );
}
