//! Startup / memory measurements (Phase 7 benchmarks), like VS Code's `Developer: Startup Performance`
//! (`reference/vscode/src/vs/workbench/contrib/performance/`): time from process start to the first
//! rendered frame and the process working set. `SABICODE_BENCH=1` prints them and exits after 3 seconds
//! (used by `scripts/bench.ps1` and `cargo run -p xtask -- bench`).

use std::sync::OnceLock;
use std::time::{Duration, Instant};

static PROCESS_START: OnceLock<Instant> = OnceLock::new();
static FIRST_FRAME: OnceLock<Duration> = OnceLock::new();

/// Call first thing in `main`.
pub fn mark_process_start() {
    let _ = PROCESS_START.set(Instant::now());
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
    format!(
        "first_frame_ms={} working_set_mb={}",
        first_frame().map(|d| d.as_millis().to_string()).unwrap_or_else(|| "?".into()),
        memory_bytes().map(|b| format!("{:.1}", b as f64 / 1_048_576.0)).unwrap_or_else(|| "?".into())
    )
}
