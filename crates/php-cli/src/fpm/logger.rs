//! The FPM logger (`sapi/fpm/fpm/zlog.c`): line format, level filter, the
//! master/worker sink split, and the worker-output decorator that
//! `catch_workers_output` needs.
//!
//! One [`Log`] per process (the master), shared by the worker threads. The
//! reference writes every line with a single `write(2)`, so lines from
//! different workers never interleave; a mutex gives the same guarantee.
//!
//! `log_buffering = yes` (the default) makes each log call a separate
//! `stream` that is finished at its last part — the wrapper only matters for
//! the multi-record worker output below, which is why the plain log methods
//! always finish their line.

use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, Ordering};

use super::conf::{level, level_name};

// the modules that log by level name (`worker_log`) share this alias
pub use super::conf::level as levels;

pub const ZLOG_LIMIT_MIN: i64 = 512;

/// `[dd-Mon-YYYY HH:MM:SS]` in local time (`zlog_print_time`), with the
/// microseconds appended at debug level.
pub fn timestamp(debug: bool) -> String {
    let now = std::time::SystemTime::now();
    let secs = now
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let micros = now
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_micros())
        .unwrap_or(0);
    let mut s =
        String::from_utf8_lossy(&crate::fpm::local_time(b"[d-M-Y H:i:s", secs)).into_owned();
    if debug {
        s.push_str(&format!(".{:06}", micros));
    }
    s.push_str("] ");
    s
}

/// Where the master's log lines go: an fd (the error_log, or stderr), and
/// whether they are ALSO written to stderr (`!zlog_fd_is_stderr && !launched
/// && level >= NOTICE`).
pub struct Sink {
    file: Option<std::fs::File>,
    is_stderr: bool,
    /// `fpm_globals.is_child`: workers omit the timestamp (`zlog_buf_prefix`)
    is_child: bool,
}

pub struct Log {
    sink: Mutex<Sink>,
    level: AtomicI32,
    limit: AtomicI64,
    launched: AtomicBool,
    /// the config's `log_buffering`, kept for `-tt`
    pub buffering: AtomicBool,
    pub path: Mutex<Option<String>>,
    /// `fpm_globals.force_stderr` (`-O`): keep writing to stderr even when
    /// the error_log is a file
    pub force_stderr: AtomicBool,
    /// `daemonize`, which also forces the error_log file
    pub daemonize: AtomicBool,
    /// worker pid -> whether the last decorator line still needs its
    /// `, pipe is closed` final suffix
    pub closed: AtomicU32,
}

impl Default for Log {
    fn default() -> Self {
        Self::new()
    }
}

impl Log {
    pub fn new() -> Log {
        Log {
            sink: Mutex::new(Sink {
                file: None,
                is_stderr: true,
                is_child: false,
            }),
            level: AtomicI32::new(level::NOTICE),
            limit: AtomicI64::new(1024),
            launched: AtomicBool::new(false),
            buffering: AtomicBool::new(true),
            path: Mutex::new(None),
            force_stderr: AtomicBool::new(false),
            daemonize: AtomicBool::new(false),
            closed: AtomicU32::new(0),
        }
    }

    pub fn set_level(&self, l: i32) {
        self.level.store(l, Ordering::Relaxed);
    }

    pub fn level(&self) -> i32 {
        self.level.load(Ordering::Relaxed)
    }

    pub fn set_limit(&self, l: i64) {
        self.limit.store(l, Ordering::Relaxed);
    }

    pub fn limit(&self) -> i64 {
        self.limit.load(Ordering::Relaxed)
    }

    pub fn set_launched(&self) {
        self.launched.store(true, Ordering::Relaxed);
    }

    /// Raw fd of the open error_log file, if any (`fpm_globals.error_log_fd`).
    pub fn error_log_fd(&self) -> Option<i32> {
        use std::os::fd::AsRawFd;
        self.sink
            .lock()
            .ok()
            .and_then(|s| s.file.as_ref().map(|f| f.as_raw_fd()))
    }

    /// Whether the open error_log is already stderr (`/dev/stderr`).
    pub fn error_log_is_stderr(&self) -> bool {
        self.sink.lock().map(|s| s.is_stderr).unwrap_or(false)
    }

    /// `fpm_stdio_open_error_log`: open (or reopen) the error log. A reopen
    /// keeps the same `File`, which just truncates nothing: `O_APPEND|O_CREAT`.
    pub fn open_error_log(&self, path: &str) -> std::io::Result<()> {
        let f = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(path)?;
        let is_stderr = path == "/dev/stderr" || path == "/proc/self/fd/2";
        let mut s = self.sink.lock().unwrap();
        s.file = Some(f);
        s.is_stderr = is_stderr;
        *self.path.lock().unwrap() = Some(path.to_string());
        Ok(())
    }

    /// `fpm_stdio_init_child` + the child's own `zlog_set_fd(-1)`: workers log
    /// to stderr with no timestamp, and never to the master's log file.
    pub fn become_child(&self, stderr: std::fs::File) {
        let mut s = self.sink.lock().unwrap();
        s.file = Some(stderr);
        s.is_stderr = true;
        s.is_child = true;
    }

    /// The stream a log line goes to, after `fpm_use_error_log`:
    /// `daemonize || (!isatty(stderr) && !force_stderr)`. The tests always
    /// pass `-F -O`, so the error_log file is never used (`tester.inc` reads
    /// the process's stdout pipe).
    pub fn write_to_file(&self) -> bool {
        let daemonize = self.daemonize.load(Ordering::Relaxed);
        if daemonize {
            return true;
        }
        if self.force_stderr.load(Ordering::Relaxed) {
            return false;
        }
        unsafe { libc::isatty(libc::STDERR_FILENO) == 0 }
    }

    /// Write one already-formatted line (with its `\n`).
    fn emit(&self, level: i32, line: &str) {
        if level < self.level() {
            return;
        }
        let to_file = self.write_to_file() && self.file_is_open();
        if to_file {
            let is_stderr = if let Ok(mut s) = self.sink.lock() {
                if let Some(f) = &mut s.file {
                    let _ = f.write_all(line.as_bytes());
                }
                s.is_stderr
            } else {
                false
            };
            // `vzlog` echoes to stderr until `fpm_stdio_init_final`, but not
            // when the error_log *is* stderr (gh-11086: daemonize + /dev/stderr).
            if !is_stderr && !self.launched.load(Ordering::Relaxed) && level >= level::NOTICE {
                let _ = std::io::stderr().write_all(line.as_bytes());
            }
            return;
        }
        let _ = std::io::stderr().write_all(line.as_bytes());
    }

    /// A block of already-decorated worker-output lines: they carry their own
    /// timestamp/level, so the bytes are written to the log as-is.
    pub fn raw_lines(&self, data: &[u8]) {
        let to_file = self.write_to_file() && self.file_is_open();
        if to_file {
            if let Ok(mut s) = self.sink.lock()
                && let Some(f) = &mut s.file
            {
                let _ = f.write_all(data);
            }
            return;
        }
        let _ = std::io::stderr().write_all(data);
    }

    /// A line the worker wrote to its own stderr, passed through verbatim:
    /// `zlog_stream_set_decorating(0)` clears `prefix_buffer`, so the master
    /// writes the child's bytes with no time, level or pool prefix.
    pub fn raw(&self, line: &str) {
        let to_file = self.write_to_file() && self.file_is_open();
        let mut out = String::with_capacity(line.len() + 1);
        out.push_str(line);
        out.push('\n');
        if to_file {
            if let Ok(mut s) = self.sink.lock()
                && let Some(f) = &mut s.file
            {
                let _ = f.write_all(out.as_bytes());
            }
            return;
        }
        let _ = std::io::stderr().write_all(out.as_bytes());
    }

    fn file_is_open(&self) -> bool {
        self.sink.lock().map(|s| s.file.is_some()).unwrap_or(false)
    }

    /// `zlog(level, fmt)`: `[time] LEVEL: message\n`, truncated to `log_limit`
    /// with `...` like `vzlog`.
    pub fn log(&self, level: i32, msg: &str) {
        if level < self.level() {
            return;
        }
        let is_child = self.sink.lock().unwrap().is_child;
        let debug = self.level() == level::DEBUG;
        // `zlog_buf_prefix` prints the upper-case `level_names[]` entry
        let name = level_name(level).to_ascii_uppercase();
        let prefix = if is_child {
            format!("{name}: ")
        } else {
            format!("{}{name}: ", timestamp(debug))
        };
        let mut line = String::with_capacity(prefix.len() + msg.len() + 2);
        line.push_str(&prefix);
        line.push_str(msg);
        let limit = self.limit();
        if line.len() + 1 >= limit as usize {
            // `zlog_truncate_buf(buf, zlog_limit, 1)`: keep `limit - 1` bytes
            // and end with "..."
            let keep = (limit as usize).saturating_sub(4);
            let mut t = line.as_bytes()[..keep.min(line.len())].to_vec();
            t.extend_from_slice(b"...");
            line = String::from_utf8_lossy(&t).into_owned();
        }
        let limit = if line.len() >= limit as usize {
            line.truncate((limit as usize).saturating_sub(4));
            format!("{line}...")
        } else {
            line
        };
        self.emit(level, &format!("{limit}\n"));
    }

    pub fn debug(&self, msg: &str) {
        self.log(level::DEBUG, msg);
    }
    pub fn notice(&self, msg: &str) {
        self.log(level::NOTICE, msg);
    }
    pub fn warning(&self, msg: &str) {
        self.log(level::WARNING, msg);
    }
    pub fn error(&self, msg: &str) {
        self.log(level::ERROR, msg);
    }
    pub fn alert(&self, msg: &str) {
        self.log(level::ALERT, msg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_shape() {
        let t = timestamp(false);
        assert!(t.starts_with('[') && t.ends_with("] "), "{t:?}");
        assert_eq!(t.len(), 23, "{t:?}");
    }
}
