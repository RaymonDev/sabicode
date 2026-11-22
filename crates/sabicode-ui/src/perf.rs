//! Startup / memory measurements (Phase 7 benchmarks), like VS Code's `Developer: Startup Performance`
//! (`reference/vscode/src/vs/workbench/contrib/performance/`): time from process start to the first
//! rendered frame and the process working set. `SABICODE_BENCH=1` prints them and exits after 3 seconds
//! (used by `scripts/bench.ps1` and `cargo run -p xtask -- bench`).

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

static PROCESS_START: OnceLock<Instant> = OnceLock::new();
static FIRST_FRAME: OnceLock<Duration> = OnceLock::new();
static FIRST_RENDER: OnceLock<Duration> = OnceLock::new();

/// Measures the first `render` call (building the first frame's element tree).
pub struct FirstRender(Option<Instant>);

pub fn first_render() -> FirstRender {
    FirstRender(FIRST_RENDER.get().is_none().then(Instant::now))
}

impl Drop for FirstRender {
    fn drop(&mut self) {
        if let Some(start) = self.0 {
            let _ = FIRST_RENDER.set(start.elapsed());
        }
    }
}
static PHASES: Mutex<Vec<(&'static str, Duration)>> = Mutex::new(Vec::new());

/// Records that startup phase `name` ended now (VS Code's `perf.mark`), reported as `name=<ms since start>`.
pub fn phase(name: &'static str) {
    if FIRST_FRAME.get().is_some() {
        return; // startup only
    }
    if let (Some(start), Ok(mut p)) = (PROCESS_START.get(), PHASES.lock()) {
        p.push((name, start.elapsed()));
    }
}

/// Call first thing in `main`.
pub fn mark_process_start() {
    let _ = PROCESS_START.set(Instant::now());
    let _ = LOADER.set(time_since_process_creation());
}

static LOADER: OnceLock<Option<Duration>> = OnceLock::new();

/// Time the OS spent between creating the process and `main` (image loading, DLL imports, CRT init).
fn time_since_process_creation() -> Option<Duration> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: pseudo-handle of this process and valid out-pointers.
        let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) };
        if ok == 0 {
            return None;
        }
        // FILETIME: 100 ns ticks since 1601-01-01.
        let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        let created_unix = Duration::from_nanos(ticks.checked_sub(116_444_736_000_000_000)? * 100);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?;
        now.checked_sub(created_unix)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Called from `render`; records the first frame only.
pub fn mark_frame() {
    if FIRST_FRAME.get().is_none()
        && let Some(start) = PROCESS_START.get()
    {
        let _ = FIRST_FRAME.set(start.elapsed());
    }
}

pub fn first_frame() -> Option<Duration> {
    FIRST_FRAME.get().copied()
}

/// Runtime counters for `SABICODE_PERF_TRACE=1`: renders and background-pump ticks with their time,
/// printed to stderr every 5 s (idle CPU and frame cost investigations).
pub struct Trace {
    renders: u32,
    render_time: Duration,
    max_render: Duration,
    ticks: u32,
    tick_time: Duration,
    since: Option<Instant>,
}

static TRACE: Mutex<Trace> = Mutex::new(Trace {
    renders: 0,
    render_time: Duration::ZERO,
    max_render: Duration::ZERO,
    ticks: 0,
    tick_time: Duration::ZERO,
    since: None,
});
static TRACE_ON: OnceLock<bool> = OnceLock::new();

pub fn trace_on() -> bool {
    *TRACE_ON.get_or_init(|| std::env::var_os("SABICODE_PERF_TRACE").is_some())
}

/// Measures the scope it lives in as one render (`render`) or one pump tick (`tick`).
pub struct Span {
    start: Instant,
    render: bool,
}

pub fn span(render: bool) -> Option<Span> {
    trace_on().then(|| Span { start: Instant::now(), render })
}

impl Drop for Span {
    fn drop(&mut self) {
        let d = self.start.elapsed();
        let Ok(mut t) = TRACE.lock() else { return };
        if self.render {
            t.renders += 1;
            t.render_time += d;
            t.max_render = t.max_render.max(d);
        } else {
            t.ticks += 1;
            t.tick_time += d;
        }
        let since = *t.since.get_or_insert_with(Instant::now);
        if since.elapsed() >= Duration::from_secs(5) {
            eprintln!(
                "[perf] 5s: {} renders ({:.2} ms avg, {:.2} ms max), {} ticks ({:.3} ms avg)",
                t.renders,
                t.render_time.as_secs_f64() * 1000.0 / f64::from(t.renders.max(1)),
                t.max_render.as_secs_f64() * 1000.0,
                t.ticks,
                t.tick_time.as_secs_f64() * 1000.0 / f64::from(t.ticks.max(1)),
            );
            *t = Trace { renders: 0, render_time: Duration::ZERO, max_render: Duration::ZERO, ticks: 0, tick_time: Duration::ZERO, since: Some(Instant::now()) };
        }
    }
}

thread_local! {
    static LAST_RENDER: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// Called from `render`: the user (or a background result) just changed what is on screen.
pub fn note_render() {
    LAST_RENDER.with(|c| c.set(Some(Instant::now())));
}

/// Time since the last frame was rendered (`Duration::MAX` before the first one).
pub fn since_render() -> Duration {
    LAST_RENDER.with(|c| c.get().map_or(Duration::MAX, |t| t.elapsed()))
}

pub fn bench_mode() -> bool {
    std::env::var_os("SABICODE_BENCH").is_some()
}

/// Private working set / RSS of this process in bytes.
pub fn memory_bytes() -> Option<u64> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut c: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        // SAFETY: valid pseudo-handle and a correctly sized, zeroed counters struct.
        let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
        (ok != 0).then_some(c.WorkingSetSize as u64)
    }
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let kb: u64 = status.lines().find(|l| l.starts_with("VmRSS:"))?.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// One-line report: `first_frame_ms=… working_set_mb=…`.
pub fn report() -> String {
    let phases: String = PHASES
        .lock()
        .map(|p| p.iter().map(|(n, d)| format!("{n}={} ", d.as_millis())).collect())
        .unwrap_or_default();
    let loader = LOADER.get().copied().flatten().map(|d| format!("loader_ms={} ", d.as_millis())).unwrap_or_default();
    format!(
        "{loader}{phases}first_frame_ms={} first_render_ms={} working_set_mb={}",
        first_frame().map(|d| d.as_millis().to_string()).unwrap_or_else(|| "?".into()),
        FIRST_RENDER.get().map(|d| d.as_millis().to_string()).unwrap_or_else(|| "?".into()),
        memory_bytes().map(|b| format!("{:.1}", b as f64 / 1_048_576.0)).unwrap_or_else(|| "?".into())
    )
}
