//! Caps how many GPU tests hold a device at once, by GPU memory.
//!
//! libtest runs one test per core, and every render test builds its own
//! wgpu device and loads its own map, models and render targets: on a
//! 16-core machine with a 4 GB GPU, sixteen of them at once run the GPU out
//! of memory. So each test's GPU setup takes a share of a process-wide budget
//! ([`acquire`]) and holds it until it's done; CPU tests never touch it.
//!
//! The budget is the adapter's memory: Metal's `recommendedMaxWorkingSetSize`,
//! Vulkan's largest device-local heap (half of it on a software adapter such
//! as lavapipe, whose "GPU memory" is system RAM), else [`FALLBACK_MB`].
//! `RTS_TEST_GPU_BUDGET_MB` or `RTS_TEST_GPU_SLOTS` (slots of [`HARNESS_MB`])
//! override it. Measured figures: `docs/guides/testing.md`.

use std::sync::{Condvar, Mutex, OnceLock};

/// What one render-test harness is charged (MB). Measured on Metal, each test
/// alone, at the tests' lowest Texture Detail: most harnesses peak at
/// 200-300 MB (median ~235), the heaviest (shield / build tests) at 390-422,
/// and those kept at full detail (goldens) under 350. 512 covers the
/// heaviest with room left for the driver's own allocations and the desktop.
pub const HARNESS_MB: u64 = 512;

/// What `stock_game_assets_all_load` is charged (MB): it peaks at 1.08 GB
/// (a 400-tick AI game, then every level of detail of every mesh), so 1300.
pub const HEAVY_HARNESS_MB: u64 = 1300;

/// The budget when the adapter's memory can't be read (MB): five harnesses,
/// safe on a 4 GB GPU.
pub const FALLBACK_MB: u64 = 2400;

/// A counting semaphore over MB, granted in arrival order (so a heavy test
/// isn't starved by a stream of light ones). A request over the whole budget
/// is cut to the budget: it waits for everything else to finish and then
/// runs alone, never deadlocks.
pub struct Budget {
    total: u64,
    state: Mutex<State>,
    ready: Condvar,
}

#[derive(Default)]
struct State {
    used: u64,
    /// The next ticket handed out, and the ticket being served.
    next: u64,
    head: u64,
}

/// A held share of a [`Budget`]; given back on drop.
pub struct Permit<'a> {
    budget: &'a Budget,
    mb: u64,
}

impl Budget {
    pub fn new(total_mb: u64) -> Self {
        Self { total: total_mb.max(1), state: Mutex::new(State::default()), ready: Condvar::new() }
    }

    /// Waits until `mb` (at most the whole budget) is free and every earlier
    /// request has been granted, then takes it.
    pub fn acquire(&self, mb: u64) -> Permit<'_> {
        let mb = mb.clamp(1, self.total);
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let ticket = s.next;
        s.next += 1;
        while s.head != ticket || s.used + mb > self.total {
            s = self.ready.wait(s).unwrap_or_else(|e| e.into_inner());
        }
        s.used += mb;
        s.head += 1;
        drop(s);
        // The next in line may fit too.
        self.ready.notify_all();
        Permit { budget: self, mb }
    }

    #[cfg(test)]
    fn used(&self) -> u64 {
        self.state.lock().unwrap().used
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        // A panicking test poisons nothing that matters: the count is still right.
        let mut s = self.budget.state.lock().unwrap_or_else(|e| e.into_inner());
        s.used -= self.mb;
        drop(s);
        self.budget.ready.notify_all();
    }
}

/// Takes `mb` of the process's GPU test budget (worked out and logged on the
/// first call), held until the permit drops. Take it before creating the
/// device and keep it until everything on the device is gone.
pub fn acquire(mb: u64) -> Permit<'static> {
    static BUDGET: OnceLock<Budget> = OnceLock::new();
    BUDGET
        .get_or_init(|| {
            let (mb, source) = budget_mb();
            // Straight to stderr: libtest captures `eprintln!` from a passing test.
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "GPU test budget: {mb} MB from {source}, {} harness(es) of {HARNESS_MB} MB at once", (mb / HARNESS_MB).max(1));
            Budget::new(mb)
        })
        .acquire(mb)
}

/// The budget (MB) and where it came from.
fn budget_mb() -> (u64, String) {
    let env = |name: &str| std::env::var(name).ok().and_then(|v| v.trim().parse::<u64>().ok()).filter(|&v| v > 0);
    if let Some(mb) = env("RTS_TEST_GPU_BUDGET_MB") {
        return (mb, "RTS_TEST_GPU_BUDGET_MB".into());
    }
    if let Some(slots) = env("RTS_TEST_GPU_SLOTS") {
        return (slots * HARNESS_MB, "RTS_TEST_GPU_SLOTS".into());
    }
    match adapter_memory() {
        Some((bytes, source)) => ((bytes >> 20).max(HARNESS_MB), source),
        None => (FALLBACK_MB, "the default (adapter memory unknown)".into()),
    }
}

/// The adapter's usable memory (bytes) and how it was read.
#[cfg(target_os = "macos")]
fn adapter_memory() -> Option<(u64, String)> {
    use objc2_metal::MTLDevice;
    // The adapter the tests pick (high performance) is the system default on
    // every Mac but the old dual-GPU MacBook Pros, where it's the discrete one
    // either way.
    let device = objc2_metal::MTLCreateSystemDefaultDevice()?;
    let bytes = device.recommendedMaxWorkingSetSize();
    (bytes > 0).then(|| (bytes, "Metal recommendedMaxWorkingSetSize".to_owned()))
}

/// The largest device-local heap of the adapter the tests pick (wgpu here is
/// Vulkan only, so no DX12 path); half of it on a CPU adapter, whose heap is
/// the system RAM the rest of the test run needs too.
#[cfg(not(target_os = "macos"))]
fn adapter_memory() -> Option<(u64, String)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, compatible_surface: None, force_fallback_adapter: false })).ok()?;
    let info = adapter.get_info();
    // SAFETY: only queries the physical device's memory properties; nothing
    // from the hal adapter is kept past this call.
    let heap = unsafe {
        let hal = adapter.as_hal::<wgpu::hal::api::Vulkan>()?;
        let props = hal.shared_instance().raw_instance().get_physical_device_memory_properties(hal.raw_physical_device());
        props.memory_heaps_as_slice().iter().filter(|h| h.flags.contains(ash::vk::MemoryHeapFlags::DEVICE_LOCAL)).map(|h| h.size).max()?
    };
    if info.device_type == wgpu::DeviceType::Cpu {
        Some((heap / 2, format!("half the Vulkan heap of software adapter {}", info.name)))
    } else {
        Some((heap, format!("the Vulkan device-local heap of {}", info.name)))
    }
}

#[cfg(test)]
mod tests {
    use super::Budget;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    /// Runs `weights` on threads against a budget of `total`, each holding
    /// its permit briefly; returns the most MB held at once.
    fn peak(total: u64, weights: &[u64]) -> u64 {
        let budget = Arc::new(Budget::new(total));
        let held = Arc::new(AtomicU64::new(0));
        let peak = Arc::new(AtomicU64::new(0));
        let threads: Vec<_> = weights
            .iter()
            .map(|&w| {
                let (budget, held, peak) = (budget.clone(), held.clone(), peak.clone());
                std::thread::spawn(move || {
                    let p = budget.acquire(w);
                    let now = held.fetch_add(p.mb, Ordering::SeqCst) + p.mb;
                    peak.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(5));
                    held.fetch_sub(p.mb, Ordering::SeqCst);
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(budget.used(), 0, "every permit given back");
        peak.load(Ordering::SeqCst)
    }

    #[test]
    fn weights_never_exceed_the_budget() {
        assert!(peak(1200, &[600; 12]) <= 1200);
        assert!(peak(2400, &[600, 2400, 600, 600, 1200, 600, 600]) <= 2400);
    }

    #[test]
    fn an_oversize_weight_runs_alone() {
        let budget = Budget::new(1200);
        let p = budget.acquire(10_000);
        assert_eq!(p.mb, 1200, "cut to the whole budget");
        drop(p);
        // Among others it still finishes, holding the budget by itself.
        assert_eq!(peak(1200, &[600, 10_000, 600, 600]), 1200);
    }

    #[test]
    fn light_requests_share_and_permits_come_back() {
        let budget = Budget::new(1800);
        let a = budget.acquire(600);
        let b = budget.acquire(600);
        let c = budget.acquire(600);
        assert_eq!(budget.used(), 1800);
        drop((a, b, c));
        assert_eq!(budget.used(), 0);
        let _whole = budget.acquire(1800);
    }
}
