//! On-demand OS process resource metrics (CPU time, RSS, open FDs, threads).
//!
//! Sampled lazily during [`super::snapshot()`] so there is zero background
//! thread or hot-path overhead. WASI builds return zeroed OS metrics cleanly.

#![deny(unsafe_code)]

use std::sync::LazyLock;
use std::time::Instant;

use super::ProcessMetrics;

static PROCESS_START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Ensure the process start timestamp is initialized (called on first VM or snapshot).
pub(crate) fn touch_start_time() {
    let _ = *PROCESS_START;
}

pub(crate) fn sample_process() -> ProcessMetrics {
    let uptime_seconds = PROCESS_START.elapsed().as_secs_f64();

    #[cfg(target_os = "wasi")]
    {
        ProcessMetrics {
            uptime_seconds,
            cpu_user_seconds_total: 0.0,
            cpu_system_seconds_total: 0.0,
            resident_memory_bytes: 0,
            max_rss_bytes: 0,
            open_fds: 0,
            threads: 1,
        }
    }

    #[cfg(not(target_os = "wasi"))]
    {
        let (cpu_user_seconds_total, cpu_system_seconds_total, max_rss_bytes) = sample_rusage();
        let (resident_memory_bytes, threads) = sample_rss_and_threads(max_rss_bytes);
        let open_fds = sample_open_fds();
        ProcessMetrics {
            uptime_seconds,
            cpu_user_seconds_total,
            cpu_system_seconds_total,
            resident_memory_bytes,
            max_rss_bytes,
            open_fds,
            threads,
        }
    }
}

#[cfg(not(target_os = "wasi"))]
#[allow(unsafe_code)]
fn sample_rusage() -> (f64, f64, u64) {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
    if rc != 0 {
        return (0.0, 0.0, 0);
    }
    let u = unsafe { usage.assume_init() };
    let user = (u.ru_utime.tv_sec as f64) + (u.ru_utime.tv_usec as f64) / 1_000_000.0;
    let sys = (u.ru_stime.tv_sec as f64) + (u.ru_stime.tv_usec as f64) / 1_000_000.0;
    let raw_rss = u.ru_maxrss.max(0) as u64;
    // macOS reports ru_maxrss in bytes; Linux/BSD report KiB.
    #[cfg(target_os = "macos")]
    let max_rss_bytes = raw_rss;
    #[cfg(not(target_os = "macos"))]
    let max_rss_bytes = raw_rss.saturating_mul(1024);
    (user.max(0.0), sys.max(0.0), max_rss_bytes)
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn sample_rss_and_threads(fallback_rss: u64) -> (u64, u64) {
    // Query current resident size and thread count via proc_pidinfo(PROC_PIDTASKINFO).
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    let pid = unsafe { libc::getpid() };
    let ret = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast::<libc::c_void>(),
            size,
        )
    };
    if ret == size {
        let info = unsafe { info.assume_init() };
        let rss = info.pti_resident_size;
        let threads = info.pti_threadnum.max(0) as u64;
        (rss, threads)
    } else {
        (fallback_rss, 0)
    }
}

#[cfg(target_os = "linux")]
fn sample_rss_and_threads(fallback_rss: u64) -> (u64, u64) {
    let rss = std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok())
        .map(|pages| pages.saturating_mul(crate::mem::real_page() as u64))
        .unwrap_or(fallback_rss);

    let threads = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|line| line.strip_prefix("Threads:"))
                .and_then(|v| v.trim().parse::<u64>().ok())
        })
        .unwrap_or(0);

    (rss, threads)
}

#[cfg(all(
    not(target_os = "wasi"),
    not(target_os = "macos"),
    not(target_os = "linux")
))]
fn sample_rss_and_threads(fallback_rss: u64) -> (u64, u64) {
    (fallback_rss, 0)
}

#[cfg(not(target_os = "wasi"))]
fn sample_open_fds() -> u64 {
    #[cfg(target_os = "macos")]
    const FD_DIR: &str = "/dev/fd";
    #[cfg(not(target_os = "macos"))]
    const FD_DIR: &str = "/proc/self/fd";

    let Ok(entries) = std::fs::read_dir(FD_DIR) else {
        return 0;
    };
    // Subtract 1 for the directory handle opened by read_dir itself.
    let count = entries.count() as u64;
    count.saturating_sub(1)
}
