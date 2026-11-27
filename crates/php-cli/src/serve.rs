//! `php-rs serve`: native multi-worker HTTP/1.1 + Keep-Alive application server.
//!
//! Architecture:
//! - One non-blocking `poll(2)` I/O multiplexer manages hundreds of concurrent
//!   TCP connections (HTTP/1.1 Keep-Alive, pipelining, partial reads/writes,
//!   idle timeout eviction, static files, and optional zero-VM health checks).
//! - `W` dedicated PHP worker threads pull parsed requests from a bounded
//!   `Condvar` work queue, each owning its own thread-local `PreloadSnapshot`,
//!   Cranelift `PROCESS_JIT` code cache, and per-request `Vm` / `RequestGuard`.
//! - Workers eagerly warm up `--preload` before the server begins accepting
//!   traffic, and wake the I/O poller in ~1–2 µs via a non-blocking self-pipe.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use php_engine::{ServerRequest, Vm};

use crate::server::{
    KNOWN_METHODS, MAX_HEADER_SIZE, build_vm, ext_of, handle_auth_data, http_date, mime_type,
    normalize_vpath, parse_addr, status_string, translate_vpath,
};

const DEFAULT_KEEP_ALIVE_TIMEOUT_SECS: u64 = 15;
const DEFAULT_KEEP_ALIVE_MAX: u32 = 1000;
const DEFAULT_MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_SHUTDOWN_TIMEOUT_SECS: u64 = 10;
const READ_CHUNK_SIZE: usize = 16 * 1024;

static SIGNAL_STOP: AtomicBool = AtomicBool::new(false);
static SIGNAL_RELOAD: AtomicBool = AtomicBool::new(false);
static SIGNAL_WAKE_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn handle_signal(_: libc::c_int) {
    SIGNAL_STOP.store(true, Ordering::SeqCst);
    let fd = SIGNAL_WAKE_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte: u8 = b's';
        unsafe {
            let _ = libc::write(fd, &byte as *const u8 as *const libc::c_void, 1);
        }
    }
}

extern "C" fn handle_sighup(_: libc::c_int) {
    SIGNAL_RELOAD.store(true, Ordering::SeqCst);
    let fd = SIGNAL_WAKE_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte: u8 = b'r';
        unsafe {
            let _ = libc::write(fd, &byte as *const u8 as *const libc::c_void, 1);
        }
    }
}

/// Configuration for [`AppServer`].
#[derive(Clone, Debug)]
pub struct ServeConfig {
    pub listen: String,
    pub docroot: PathBuf,
    pub router: Option<String>,
    pub workers: usize,
    pub keep_alive_timeout: Duration,
    pub keep_alive_max: u32,
    pub max_body: usize,
    pub max_requests: Option<u64>,
    pub shutdown_timeout: Duration,
    pub health_path: Option<String>,
    pub metrics_path: Option<String>,
    pub shared_store: bool,
    pub shared_store_mb: usize,
    pub http_pool: bool,
    pub task_workers: usize,
    pub pdo_pool: bool,
    pub pdo_pool_max_per_worker: usize,
    pub pdo_pool_idle_secs: u64,
    pub pdo_pool_max_lifetime_secs: u64,
    pub quiet: bool,
    pub ini: Vec<(String, String)>,
}

impl Default for ServeConfig {
    fn default() -> Self {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 16))
            .unwrap_or(4);
        Self {
            listen: "127.0.0.1:8080".to_string(),
            docroot: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            router: None,
            workers,
            keep_alive_timeout: Duration::from_secs(DEFAULT_KEEP_ALIVE_TIMEOUT_SECS),
            keep_alive_max: DEFAULT_KEEP_ALIVE_MAX,
            max_body: DEFAULT_MAX_BODY_BYTES,
            max_requests: None,
            shutdown_timeout: Duration::from_secs(DEFAULT_SHUTDOWN_TIMEOUT_SECS),
            health_path: None,
            metrics_path: None,
            shared_store: true,
            shared_store_mb: 64,
            http_pool: true,
            task_workers: 2,
            pdo_pool: true,
            pdo_pool_max_per_worker: php_engine::pdo_pool::SERVE_DEFAULT_MAX_PER_WORKER,
            pdo_pool_idle_secs: php_engine::pdo_pool::SERVE_DEFAULT_IDLE_TIMEOUT_MS / 1000,
            pdo_pool_max_lifetime_secs: 0,
            quiet: false,
            ini: Vec::new(),
        }
    }
}

/// Dispatch `php-rs serve [options] [router.php]` if the first arg is `"serve"`.
pub fn dispatch<I>(args: I, ini: Vec<(String, String)>) -> Option<ExitCode>
where
    I: IntoIterator<Item = OsString>,
{
    let args: Vec<String> = args
        .into_iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if args.first().map(String::as_str) != Some("serve") {
        return None;
    }
    Some(run_cli(&args[1..], ini))
}

fn print_usage() {
    println!(
        "Usage:\n  \
         php-rs serve [options] [router.php]\n\n\
         Native multi-worker HTTP/1.1 + Keep-Alive PHP application server.\n\n\
         Options:\n  \
           -l, --listen <addr:port>       Bind address (default: 127.0.0.1:8080)\n  \
           -t, --docroot <dir>            Document root directory (default: cwd)\n  \
           -w, --workers <N>              PHP worker threads (default: CPU count, clamped 2..16)\n  \
               --router <file.php>        Front-controller / router script\n  \
               --index <file.phprs-idx>   Native binary symbol index (.phprs-idx)\n  \
               --preload <file.php>       Super Preload script (warmed once per worker)\n  \
               --preload-stats            Print Super Preload capture & hydration stats\n  \
               --policy <file.json>       Package capability sandbox policy JSON\n  \
               --keep-alive-timeout <s>   Idle Keep-Alive timeout in seconds (default: 15)\n  \
               --keep-alive-max <N>       Max requests per Keep-Alive connection (default: 1000)\n  \
               --max-body <bytes>         Max HTTP request body bytes (default: 16777216)\n  \
               --max-requests <N>         Gracefully exit after serving N requests\n  \
               --shutdown-timeout <s>     Graceful drain timeout on SIGINT/SIGTERM (default: 10)\n  \
               --health <path>            Zero-VM JSON health/metrics endpoint (e.g. /__health)\n  \
               --metrics <path>           Zero-VM Prometheus text metrics endpoint (e.g. /metrics)\n  \
               --shared-store-mb <MB>     Cross-worker shared memory store limit in MiB (default: 64)\n  \
               --no-shared-store          Disable cross-worker shared memory store (phprs_shared_*)\n  \
               --no-http-pool             Disable async Tokio HTTP client pool (phprs_http_*)\n  \
               --task-workers <N>         Background PHP task worker threads (default: 2, 0 disables)\n  \
               --no-tasks                 Disable background PHP task queue (phprs_task_*)\n  \
               --pdo-pool-max-per-worker <N>  Max persistent PDO handles per worker (default: 32, 0=unlimited)\n  \
               --pdo-pool-idle-secs <s>   Idle timeout for persistent PDO handles in seconds (default: 300, 0=off)\n  \
               --pdo-pool-max-lifetime-secs <s>  Max lifetime for persistent PDO handles in seconds (default: 0=unlimited)\n  \
               --no-pdo-pool              Disable persistent PDO pool governance & phprs_pdo_pool_* builtins\n  \
           -q, --quiet                    Disable per-request access logs\n  \
           -h, --help                     Show this help message"
    );
}

fn run_cli(args: &[String], ini: Vec<(String, String)>) -> ExitCode {
    let mut cfg = ServeConfig {
        ini,
        ..ServeConfig::default()
    };
    let mut index_opt: Option<String> = None;
    let mut preload_opt: Option<String> = None;
    let mut preload_stats = false;
    let mut policy_opt: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let next_val = |idx: &mut usize, flag: &str| -> Result<String, String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| format!("option {flag} requires a value"))
        };
        let res: Result<(), String> = (|| match a {
            "-h" | "--help" | "help" => {
                print_usage();
                std::process::exit(0);
            }
            "-l" | "--listen" => {
                cfg.listen = next_val(&mut i, a)?;
                Ok(())
            }
            "-t" | "--docroot" => {
                cfg.docroot = PathBuf::from(next_val(&mut i, a)?);
                Ok(())
            }
            "-w" | "--workers" => {
                let raw = next_val(&mut i, a)?;
                let n: usize = raw
                    .parse()
                    .map_err(|_| format!("invalid --workers value: '{raw}'"))?;
                if n == 0 {
                    return Err("--workers must be >= 1".to_string());
                }
                cfg.workers = n;
                Ok(())
            }
            "--router" => {
                cfg.router = Some(next_val(&mut i, a)?);
                Ok(())
            }
            "--index" => {
                index_opt = Some(next_val(&mut i, a)?);
                Ok(())
            }
            "--preload" => {
                preload_opt = Some(next_val(&mut i, a)?);
                Ok(())
            }
            "--preload-stats" => {
                preload_stats = true;
                Ok(())
            }
            "--policy" => {
                policy_opt = Some(next_val(&mut i, a)?);
                Ok(())
            }
            "--keep-alive-timeout" => {
                let raw = next_val(&mut i, a)?;
                let s: u64 = raw
                    .parse()
                    .map_err(|_| format!("invalid --keep-alive-timeout value: '{raw}'"))?;
                cfg.keep_alive_timeout = Duration::from_secs(s);
                Ok(())
            }
            "--keep-alive-max" => {
                let raw = next_val(&mut i, a)?;
                let n: u32 = raw
                    .parse()
                    .map_err(|_| format!("invalid --keep-alive-max value: '{raw}'"))?;
                cfg.keep_alive_max = n.max(1);
                Ok(())
            }
            "--max-body" => {
                let raw = next_val(&mut i, a)?;
                let n: usize = raw
                    .parse()
                    .map_err(|_| format!("invalid --max-body value: '{raw}'"))?;
                cfg.max_body = n;
                Ok(())
            }
            "--max-requests" => {
                let raw = next_val(&mut i, a)?;
                let n: u64 = raw
                    .parse()
                    .map_err(|_| format!("invalid --max-requests value: '{raw}'"))?;
                cfg.max_requests = Some(n);
                Ok(())
            }
            "--shutdown-timeout" => {
                let raw = next_val(&mut i, a)?;
                let s: u64 = raw
                    .parse()
                    .map_err(|_| format!("invalid --shutdown-timeout value: '{raw}'"))?;
                cfg.shutdown_timeout = Duration::from_secs(s);
                Ok(())
            }
            "--health" => {
                cfg.health_path = Some(next_val(&mut i, a)?);
                Ok(())
            }
            "--metrics" => {
                cfg.metrics_path = Some(next_val(&mut i, a)?);
                Ok(())
            }
            "--shared-store-mb" => {
                let raw = next_val(&mut i, a)?;
                let mb: usize = raw
                    .parse()
                    .map_err(|_| format!("invalid --shared-store-mb value: '{raw}'"))?;
                if mb == 0 {
                    return Err("--shared-store-mb must be >= 1".to_string());
                }
                cfg.shared_store = true;
                cfg.shared_store_mb = mb;
                Ok(())
            }
            "--no-shared-store" => {
                cfg.shared_store = false;
                Ok(())
            }
            "--no-http-pool" => {
                cfg.http_pool = false;
                Ok(())
            }
            "--task-workers" => {
                let raw = next_val(&mut i, a)?;
                let n: usize = raw
                    .parse()
                    .map_err(|_| format!("invalid --task-workers value: '{raw}'"))?;
                cfg.task_workers = n;
                Ok(())
            }
            "--no-tasks" => {
                cfg.task_workers = 0;
                Ok(())
            }
            "--pdo-pool-max-per-worker" => {
                let raw = next_val(&mut i, a)?;
                let n: usize = raw
                    .parse()
                    .map_err(|_| format!("invalid --pdo-pool-max-per-worker value: '{raw}'"))?;
                cfg.pdo_pool = true;
                cfg.pdo_pool_max_per_worker = n;
                Ok(())
            }
            "--pdo-pool-idle-secs" => {
                let raw = next_val(&mut i, a)?;
                let s: u64 = raw
                    .parse()
                    .map_err(|_| format!("invalid --pdo-pool-idle-secs value: '{raw}'"))?;
                cfg.pdo_pool = true;
                cfg.pdo_pool_idle_secs = s;
                Ok(())
            }
            "--pdo-pool-max-lifetime-secs" => {
                let raw = next_val(&mut i, a)?;
                let s: u64 = raw
                    .parse()
                    .map_err(|_| format!("invalid --pdo-pool-max-lifetime-secs value: '{raw}'"))?;
                cfg.pdo_pool = true;
                cfg.pdo_pool_max_lifetime_secs = s;
                Ok(())
            }
            "--no-pdo-pool" => {
                cfg.pdo_pool = false;
                Ok(())
            }
            "-q" | "--quiet" => {
                cfg.quiet = true;
                Ok(())
            }
            other if other.starts_with('-') => Err(format!("unknown option: {other}")),
            positional => {
                if cfg.router.is_none() {
                    cfg.router = Some(positional.to_string());
                    Ok(())
                } else {
                    Err(format!("unexpected positional argument: {positional}"))
                }
            }
        })();
        if let Err(err) = res {
            eprintln!("php-rs serve: {err}");
            return ExitCode::from(2);
        }
        i += 1;
    }

    if let Err(err) = crate::configure_symbol_index(index_opt.as_deref()) {
        eprintln!("PHP Fatal error: {err}");
        return ExitCode::from(1);
    }
    if let Err(err) = crate::configure_sandbox(policy_opt.as_deref()) {
        eprintln!("PHP Fatal error: {err}");
        return ExitCode::from(1);
    }
    if let Err(err) = crate::configure_preload(preload_opt.as_deref(), preload_stats) {
        eprintln!("PHP Fatal error: {err}");
        return ExitCode::from(1);
    }
    if cfg.shared_store {
        if let Err(err) = crate::configure_shared_store(true, Some(cfg.shared_store_mb)) {
            eprintln!("PHP Fatal error: {err}");
            return ExitCode::from(1);
        }
    }
    if cfg.http_pool {
        crate::configure_http_pool(true);
    }
    if cfg.pdo_pool {
        crate::configure_pdo_pool(
            true,
            Some(php_engine::pdo_pool::PdoPoolConfig {
                max_per_worker: cfg.pdo_pool_max_per_worker,
                idle_timeout_ms: cfg.pdo_pool_idle_secs.saturating_mul(1000),
                max_lifetime_ms: cfg.pdo_pool_max_lifetime_secs.saturating_mul(1000),
            }),
        );
    }
    if cfg.task_workers > 0 {
        if let Err(err) = crate::configure_task_queue(true, Some(cfg.task_workers)) {
            eprintln!("PHP Fatal error: {err}");
            return ExitCode::from(1);
        }
    }

    if !cfg.docroot.is_dir() {
        eprintln!(
            "php-rs serve: document root '{}' does not exist or is not a directory",
            cfg.docroot.display()
        );
        return ExitCode::from(1);
    }
    if let Some(router) = &cfg.router {
        if !Path::new(router).is_file() {
            eprintln!("php-rs serve: router script '{router}' does not exist");
            return ExitCode::from(1);
        }
    }

    let server = match AppServer::bind(cfg) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("php-rs serve: {err}");
            return ExitCode::from(1);
        }
    };
    eprintln!("{}", server.startup_banner());
    if let Err(err) = server.run_with_signals() {
        eprintln!("php-rs serve: {err}");
        return ExitCode::from(1);
    }
    if crate::preload_stats_enabled() {
        let (count, total_us) = crate::preload_hydrate_summary();
        if count > 0 {
            eprintln!(
                "[php-rs preload] summary: {count} hydrations, avg {:.1}us/req, total {:.2}ms",
                total_us as f64 / count as f64,
                total_us as f64 / 1000.0
            );
        }
    }
    ExitCode::SUCCESS
}

/// Non-blocking self-pipe for sub-microsecond poller wakeup from worker threads
/// and async-signal-safe `SIGINT`/`SIGTERM` handlers.
struct WakePipe {
    read_fd: i32,
    write_fd: i32,
}

impl WakePipe {
    fn new() -> Result<Self, String> {
        let mut fds = [0i32; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(format!(
                "failed to create wakeup pipe: {}",
                std::io::Error::last_os_error()
            ));
        }
        for fd in fds {
            unsafe {
                let flags = libc::fcntl(fd, libc::F_GETFL);
                libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                let fd_flags = libc::fcntl(fd, libc::F_GETFD);
                libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC);
            }
        }
        Ok(Self {
            read_fd: fds[0],
            write_fd: fds[1],
        })
    }

    #[inline]
    fn wake(&self) {
        let b: u8 = b'w';
        unsafe {
            let _ = libc::write(self.write_fd, &b as *const u8 as *const libc::c_void, 1);
        }
    }

    #[inline]
    fn drain(&self) {
        let mut buf = [0u8; 64];
        loop {
            let n = unsafe { libc::read(self.read_fd, buf.as_mut_ptr() as *mut libc::c_void, 64) };
            if n <= 0 {
                break;
            }
        }
    }
}

impl Drop for WakePipe {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.read_fd);
            libc::close(self.write_fd);
        }
    }
}

/// Per-second cached HTTP `Date:` header string.
fn cached_http_date() -> String {
    static CACHE: Mutex<(i64, String)> = Mutex::new((0, String::new()));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    if let Ok(mut guard) = CACHE.lock() {
        if guard.0 == now && !guard.1.is_empty() {
            return guard.1.clone();
        }
        let formatted = http_date();
        guard.0 = now;
        guard.1 = formatted.clone();
        return formatted;
    }
    http_date()
}

/// Parsed HTTP/1.x request with Keep-Alive framing metadata.
struct HttpRequest {
    method: String,
    uri: Vec<u8>,
    vpath: Option<Vec<u8>>,
    query_string: Vec<u8>,
    headers: Vec<(Vec<u8>, Vec<u8>)>,
    headers_original_case: Vec<(Vec<u8>, Vec<u8>)>,
    body: Vec<u8>,
    protocol: u32,
    client_keep_alive: bool,
}

impl HttpRequest {
    fn header(&self, lcname: &[u8]) -> Option<&[u8]> {
        self.headers
            .iter()
            .find(|(k, _)| k.as_slice() == lcname)
            .map(|(_, v)| v.as_slice())
    }
}

enum FrameParse {
    NeedMore,
    Error(i64, &'static str),
    Done(HttpRequest, usize),
}

fn find_head_end(buf: &[u8]) -> Option<(usize, usize)> {
    let mut start = 0;
    for (i, &c) in buf.iter().enumerate() {
        if c != b'\n' {
            continue;
        }
        let line = &buf[start..i];
        if line.is_empty() || line == b"\r" {
            return Some((start, i + 1));
        }
        start = i + 1;
    }
    None
}

fn connection_has_token(value: &[u8], token: &[u8]) -> bool {
    value
        .split(|&b| b == b',')
        .any(|part| part.trim_ascii().eq_ignore_ascii_case(token))
}

/// Parse chunked transfer-encoding, returning `Some((decoded_body, bytes_consumed))`
/// once the terminating `0\r\n...\r\n` trailer block has arrived.
fn parse_chunked_framed(body: &[u8], max_body: usize) -> Result<Option<(Vec<u8>, usize)>, i64> {
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        let Some(eol_rel) = body[i..].windows(2).position(|w| w == b"\r\n") else {
            return Ok(None);
        };
        let size_line = &body[i..i + eol_rel];
        let size_hex = match size_line.iter().position(|&c| c == b';') {
            Some(p) => &size_line[..p],
            None => size_line,
        };
        let Ok(size_str) = std::str::from_utf8(size_hex) else {
            return Err(400);
        };
        let Ok(size) = usize::from_str_radix(size_str.trim(), 16) else {
            return Err(400);
        };
        i += eol_rel + 2;
        if size == 0 {
            // Optional trailer headers terminated by an empty line (`\r\n`).
            if body[i..].starts_with(b"\r\n") {
                return Ok(Some((out, i + 2)));
            }
            if let Some(end_rel) = body[i..].windows(4).position(|w| w == b"\r\n\r\n") {
                return Ok(Some((out, i + end_rel + 4)));
            }
            return Ok(None);
        }
        if out.len().saturating_add(size) > max_body {
            return Err(413);
        }
        if i + size + 2 > body.len() {
            return Ok(None);
        }
        if &body[i + size..i + size + 2] != b"\r\n" {
            return Err(400);
        }
        out.extend_from_slice(&body[i..i + size]);
        i += size + 2;
    }
}

fn parse_request_framed(buf: &[u8], max_body: usize) -> FrameParse {
    let Some((head_end, body_start)) = find_head_end(buf) else {
        if buf.len() > MAX_HEADER_SIZE {
            return FrameParse::Error(431, "Request Header Fields Too Large");
        }
        return FrameParse::NeedMore;
    };
    if body_start > MAX_HEADER_SIZE {
        return FrameParse::Error(431, "Request Header Fields Too Large");
    }

    let head = &buf[..head_end];
    let mut lines = head
        .split(|&c| c == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l));
    let Some(req_line) = lines.next() else {
        return FrameParse::NeedMore;
    };
    let parts: Vec<&[u8]> = req_line.split(|&c| c == b' ').collect();
    if parts.len() != 3 || parts[0].is_empty() || parts[1].is_empty() {
        return FrameParse::Error(400, "Bad Request");
    }
    let method = String::from_utf8_lossy(parts[0]).into_owned();
    let target = parts[1];
    let protocol = match parts[2] {
        b"HTTP/1.1" => 101,
        b"HTTP/1.0" => 100,
        b"HTTP/0.9" => 9,
        _ => return FrameParse::Error(400, "Bad Request"),
    };

    let path_at = if target.starts_with(b"/") || target.starts_with(b"*") {
        Some(0)
    } else {
        target.iter().position(|&c| c == b'/')
    };
    let (raw_path, query) = match path_at {
        Some(at) => match target[at..].iter().position(|&c| c == b'?') {
            Some(i) => (Some(&target[at..at + i]), &target[at + i + 1..]),
            None => (Some(&target[at..]), &b""[..]),
        },
        None => (None, &b""[..]),
    };

    let mut headers: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    let mut original: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some(colon) = line.iter().position(|&c| c == b':') else {
            return FrameParse::Error(400, "Bad Request");
        };
        let name = &line[..colon];
        let value = line[colon + 1..].trim_ascii();
        let lc = name.to_ascii_lowercase();
        let with_comma = lc != b"set-cookie";
        match headers.iter_mut().find(|(k, _)| *k == lc) {
            Some((_, v)) if with_comma => {
                v.extend_from_slice(b", ");
                v.extend_from_slice(value);
            }
            Some((_, v)) => *v = value.to_vec(),
            None => headers.push((lc, value.to_vec())),
        }
        match original.iter_mut().find(|(k, _)| *k == name) {
            Some((_, v)) if with_comma => {
                v.extend_from_slice(b", ");
                v.extend_from_slice(value);
            }
            Some((_, v)) => *v = value.to_vec(),
            None => original.push((name.to_vec(), value.to_vec())),
        }
    }

    let chunked = headers
        .iter()
        .find(|(k, _)| k == b"transfer-encoding")
        .is_some_and(|(_, v)| connection_has_token(v, b"chunked"));

    let (body, consumed) = if chunked {
        match parse_chunked_framed(&buf[body_start..], max_body) {
            Ok(Some((decoded, chunk_len))) => (decoded, body_start + chunk_len),
            Ok(None) => return FrameParse::NeedMore,
            Err(code) => return FrameParse::Error(code, status_string(code)),
        }
    } else {
        let content_length = match headers.iter().find(|(k, _)| k == b"content-length") {
            Some((_, v)) => match std::str::from_utf8(v)
                .ok()
                .and_then(|s| s.trim().parse().ok())
            {
                Some(n) => n,
                None => return FrameParse::Error(400, "Bad Request"),
            },
            None => 0usize,
        };
        if content_length > max_body {
            return FrameParse::Error(413, "Request Entity Too Large");
        }
        if buf.len() < body_start + content_length {
            return FrameParse::NeedMore;
        }
        (
            buf[body_start..body_start + content_length].to_vec(),
            body_start + content_length,
        )
    };

    let conn_hdr = headers
        .iter()
        .find(|(k, _)| k == b"connection")
        .map(|(_, v)| v.as_slice());
    let client_keep_alive = match protocol {
        101 => !conn_hdr.is_some_and(|v| connection_has_token(v, b"close")),
        100 => conn_hdr.is_some_and(|v| connection_has_token(v, b"keep-alive")),
        _ => false,
    };

    FrameParse::Done(
        HttpRequest {
            method,
            uri: target.to_vec(),
            vpath: raw_path.map(normalize_vpath),
            query_string: query.to_vec(),
            headers,
            headers_original_case: original,
            body,
            protocol,
            client_keep_alive,
        },
        consumed,
    )
}

/// Prometheus request duration histogram upper bounds in microseconds (0.5ms..1s).
const LATENCY_BOUNDS_US: [u64; 10] = [
    500, 1_000, 2_500, 5_000, 10_000, 25_000, 50_000, 100_000, 500_000, 1_000_000,
];
const LATENCY_BOUND_LABELS: [&str; 10] = [
    "0.0005", "0.001", "0.0025", "0.005", "0.01", "0.025", "0.05", "0.1", "0.5", "1",
];

struct LatencyHistogram {
    buckets: [AtomicU64; 11],
    count: AtomicU64,
    sum_us: AtomicU64,
}

impl LatencyHistogram {
    fn new() -> Self {
        Self {
            buckets: std::array::from_fn(|_| AtomicU64::new(0)),
            count: AtomicU64::new(0),
            sum_us: AtomicU64::new(0),
        }
    }

    #[inline]
    fn observe(&self, elapsed_us: u64) {
        let mut idx = LATENCY_BOUNDS_US.len();
        for (i, &bound) in LATENCY_BOUNDS_US.iter().enumerate() {
            if elapsed_us <= bound {
                idx = i;
                break;
            }
        }
        self.buckets[idx].fetch_add(1, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
        self.sum_us.fetch_add(elapsed_us, Ordering::Relaxed);
    }
}

struct SharedState {
    host: String,
    port: u16,
    docroot: Vec<u8>,
    router: Option<String>,
    ini: Vec<(String, String)>,
    keep_alive_timeout_secs: u64,
    health_path: Option<Vec<u8>>,
    metrics_path: Option<Vec<u8>>,
    shared_store: Option<Arc<php_engine::shared_store::SharedStore>>,
    http_pool: Option<Arc<php_engine::http_pool::HttpPool>>,
    task_queue: Option<Arc<php_engine::task_queue::TaskQueue>>,
    pdo_pool: bool,
    quiet: bool,
    started_at: Instant,
    workers: usize,
    requests_served: AtomicU64,
    status_2xx: AtomicU64,
    status_3xx: AtomicU64,
    status_4xx: AtomicU64,
    status_5xx: AtomicU64,
    keep_alive_reuses: AtomicU64,
    active_connections: AtomicU64,
    reloads_total: AtomicU64,
    reload_errors_total: AtomicU64,
    latency: LatencyHistogram,
}

impl SharedState {
    #[inline]
    fn record_status(&self, status: i64) {
        match status {
            200..=299 => {
                self.status_2xx.fetch_add(1, Ordering::Relaxed);
            }
            300..=399 => {
                self.status_3xx.fetch_add(1, Ordering::Relaxed);
            }
            400..=499 => {
                self.status_4xx.fetch_add(1, Ordering::Relaxed);
            }
            500..=599 => {
                self.status_5xx.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

struct WorkItem {
    conn_id: u64,
    req: HttpRequest,
    peer_addr: String,
    keep_alive: bool,
    remaining_keep_alive: u32,
}

struct WorkResult {
    conn_id: u64,
    response: Vec<u8>,
    keep_alive: bool,
    status: i64,
    method: String,
    uri: String,
    peer_addr: String,
    elapsed_us: u64,
}

struct WorkQueue {
    items: Mutex<(VecDeque<WorkItem>, bool)>,
    cv: Condvar,
}

impl WorkQueue {
    fn new() -> Self {
        Self {
            items: Mutex::new((VecDeque::new(), false)),
            cv: Condvar::new(),
        }
    }

    fn push(&self, item: WorkItem) {
        let mut guard = self.items.lock().unwrap();
        guard.0.push_back(item);
        self.cv.notify_one();
    }

    fn pop(&self) -> Option<WorkItem> {
        let mut guard = self.items.lock().unwrap();
        loop {
            if let Some(item) = guard.0.pop_front() {
                return Some(item);
            }
            if guard.1 {
                return None;
            }
            guard = self.cv.wait(guard).unwrap();
        }
    }

    fn close(&self) {
        let mut guard = self.items.lock().unwrap();
        guard.1 = true;
        self.cv.notify_all();
    }
}

struct Conn {
    id: u64,
    stream: TcpStream,
    peer_addr: String,
    read_buf: Vec<u8>,
    write_buf: Vec<u8>,
    write_off: usize,
    in_flight: bool,
    close_after_write: bool,
    requests_served: u32,
    last_active: Instant,
}

/// Multi-worker HTTP/1.1 + Keep-Alive application server.
pub struct AppServer {
    listener: TcpListener,
    local_addr: SocketAddr,
    cfg: ServeConfig,
    shared: Arc<SharedState>,
    stop: Arc<AtomicBool>,
    reload: Arc<AtomicBool>,
    wake: Arc<WakePipe>,
}

impl AppServer {
    /// Bind TCP listener and validate configuration.
    pub fn bind(cfg: ServeConfig) -> Result<Self, String> {
        let Some((host, port)) = parse_addr(&cfg.listen) else {
            return Err(format!("invalid listen address: '{}'", cfg.listen));
        };
        let listener = TcpListener::bind((host.as_str(), port))
            .map_err(|e| format!("failed to bind {host}:{port}: {e}"))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| format!("failed to query local_addr: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("failed to set nonblocking listener: {e}"))?;
        let docroot = std::fs::canonicalize(&cfg.docroot)
            .map(|p| p.to_string_lossy().into_owned().into_bytes())
            .unwrap_or_else(|_| cfg.docroot.to_string_lossy().into_owned().into_bytes());
        let router = cfg.router.as_ref().map(|r| {
            std::fs::canonicalize(r)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| r.clone())
        });
        let shared_store = if cfg.shared_store {
            Some(crate::shared_store().unwrap_or_else(|| {
                Arc::new(php_engine::shared_store::SharedStore::new(
                    php_engine::shared_store::SharedStoreConfig {
                        max_bytes: cfg.shared_store_mb.saturating_mul(1024 * 1024),
                        ..Default::default()
                    },
                ))
            }))
        } else {
            None
        };
        let http_pool = if cfg.http_pool {
            Some(crate::http_pool().unwrap_or_else(|| {
                Arc::new(php_engine::http_pool::HttpPool::with_default_config())
            }))
        } else {
            None
        };
        let task_queue = if cfg.task_workers > 0 {
            Some(crate::task_queue().unwrap_or_else(|| {
                Arc::new(php_engine::task_queue::TaskQueue::new(
                    php_engine::task_queue::TaskQueueConfig {
                        workers: cfg.task_workers,
                        ..Default::default()
                    },
                ))
            }))
        } else {
            None
        };
        if cfg.pdo_pool {
            crate::configure_pdo_pool(
                true,
                Some(php_engine::pdo_pool::PdoPoolConfig {
                    max_per_worker: cfg.pdo_pool_max_per_worker,
                    idle_timeout_ms: cfg.pdo_pool_idle_secs.saturating_mul(1000),
                    max_lifetime_ms: cfg.pdo_pool_max_lifetime_secs.saturating_mul(1000),
                }),
            );
        }
        let shared = Arc::new(SharedState {
            host,
            port: local_addr.port(),
            docroot,
            router,
            ini: cfg.ini.clone(),
            keep_alive_timeout_secs: cfg.keep_alive_timeout.as_secs(),
            health_path: cfg.health_path.as_ref().map(|s| s.as_bytes().to_vec()),
            metrics_path: cfg.metrics_path.as_ref().map(|s| s.as_bytes().to_vec()),
            shared_store,
            http_pool,
            task_queue,
            pdo_pool: cfg.pdo_pool,
            quiet: cfg.quiet,
            started_at: Instant::now(),
            workers: cfg.workers,
            requests_served: AtomicU64::new(0),
            status_2xx: AtomicU64::new(0),
            status_3xx: AtomicU64::new(0),
            status_4xx: AtomicU64::new(0),
            status_5xx: AtomicU64::new(0),
            keep_alive_reuses: AtomicU64::new(0),
            active_connections: AtomicU64::new(0),
            reloads_total: AtomicU64::new(0),
            reload_errors_total: AtomicU64::new(0),
            latency: LatencyHistogram::new(),
        });
        let wake = Arc::new(WakePipe::new()?);
        Ok(Self {
            listener,
            local_addr,
            cfg,
            shared,
            stop: Arc::new(AtomicBool::new(false)),
            reload: Arc::new(AtomicBool::new(false)),
            wake,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn stop_handle(&self) -> (Arc<AtomicBool>, impl Fn() + Send + Sync + 'static) {
        let stop = self.stop.clone();
        let wake = self.wake.clone();
        (stop.clone(), move || {
            stop.store(true, Ordering::SeqCst);
            wake.wake();
        })
    }

    pub fn reload_handle(&self) -> impl Fn() + Send + Sync + 'static {
        let reload = self.reload.clone();
        let wake = self.wake.clone();
        move || {
            reload.store(true, Ordering::SeqCst);
            wake.wake();
        }
    }

    pub fn startup_banner(&self) -> String {
        let ipv6 = self.shared.host.contains(':');
        format!(
            "php-rs {} HTTP/1.1 Server listening on http://{}{}{}:{} (workers={}, keep-alive={}s/{}, docroot={})",
            php_engine::builtins::constants::PHP_VERSION,
            if ipv6 { "[" } else { "" },
            self.shared.host,
            if ipv6 { "]" } else { "" },
            self.shared.port,
            self.cfg.workers,
            self.cfg.keep_alive_timeout.as_secs(),
            self.cfg.keep_alive_max,
            String::from_utf8_lossy(&self.shared.docroot)
        )
    }

    /// Install `SIGINT`/`SIGTERM` (graceful drain) and `SIGHUP` (zero-downtime
    /// hot reload) handlers and run until signalled or `--max-requests`.
    pub fn run_with_signals(self) -> Result<(), String> {
        SIGNAL_STOP.store(false, Ordering::SeqCst);
        SIGNAL_RELOAD.store(false, Ordering::SeqCst);
        SIGNAL_WAKE_FD.store(self.wake.write_fd, Ordering::Relaxed);
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = handle_signal as *const () as libc::sighandler_t;
            sa.sa_flags = 0;
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
            libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());

            let mut hup: libc::sigaction = std::mem::zeroed();
            hup.sa_sigaction = handle_sighup as *const () as libc::sighandler_t;
            hup.sa_flags = 0;
            libc::sigemptyset(&mut hup.sa_mask);
            libc::sigaction(libc::SIGHUP, &hup, std::ptr::null_mut());

            libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        }
        let res = self.run(true);
        SIGNAL_WAKE_FD.store(-1, Ordering::Relaxed);
        res
    }

    /// Run the server event loop (without touching process-global signal handlers).
    pub fn run(self, honor_signals: bool) -> Result<(), String> {
        let queue = Arc::new(WorkQueue::new());
        let results: Arc<Mutex<VecDeque<WorkResult>>> = Arc::new(Mutex::new(VecDeque::new()));
        let warmup_errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let warmup_barrier = Arc::new(std::sync::Barrier::new(self.cfg.workers + 1));

        let mut threads = Vec::with_capacity(self.cfg.workers);
        for id in 0..self.cfg.workers {
            let q = queue.clone();
            let res_q = results.clone();
            let wake = self.wake.clone();
            let shared = self.shared.clone();
            let errs = warmup_errors.clone();
            let barrier = warmup_barrier.clone();
            threads.push(
                std::thread::Builder::new()
                    .name(format!("php-http-worker-{id}"))
                    .spawn(move || worker_main(shared, q, res_q, wake, errs, barrier))
                    .map_err(|e| format!("failed to spawn worker thread {id}: {e}"))?,
            );
        }

        // Wait for all workers to finish eager Super Preload capture before
        // accepting the first HTTP request.
        warmup_barrier.wait();
        if let Some(err) = warmup_errors.lock().unwrap().first().cloned() {
            queue.close();
            for t in threads {
                let _ = t.join();
            }
            return Err(err);
        }

        // Start dedicated background PHP task workers (when enabled).
        let mut task_pool = if let Some(tq) = self.shared.task_queue.clone() {
            let docroot_path =
                PathBuf::from(String::from_utf8_lossy(&self.shared.docroot).into_owned());
            match crate::tasks::TaskWorkerPool::start(
                tq,
                self.cfg.task_workers,
                self.shared.ini.clone(),
                Some(docroot_path),
                self.shared.shared_store.clone(),
                self.shared.http_pool.clone(),
            ) {
                Ok(pool) => Some(pool),
                Err(err) => {
                    queue.close();
                    for t in threads {
                        let _ = t.join();
                    }
                    return Err(err);
                }
            }
        } else {
            None
        };

        let listen_fd = self.listener.as_raw_fd();
        let wake_fd = self.wake.read_fd;
        let mut conns: Vec<Conn> = Vec::new();
        let mut next_conn_id: u64 = 1;
        let mut dispatched_total: u64 = 0;
        let mut draining = false;
        let mut drain_started: Option<Instant> = None;

        loop {
            let reload_requested = self.reload.swap(false, Ordering::SeqCst)
                || (honor_signals && SIGNAL_RELOAD.swap(false, Ordering::SeqCst));
            if reload_requested && !draining {
                match crate::reload_runtime() {
                    Ok(generation) => {
                        self.shared.reloads_total.fetch_add(1, Ordering::Relaxed);
                        eprintln!(
                            "[php-rs serve] zero-downtime hot reload complete (generation={generation})"
                        );
                    }
                    Err(err) => {
                        self.shared
                            .reload_errors_total
                            .fetch_add(1, Ordering::Relaxed);
                        eprintln!(
                            "[php-rs serve] hot reload failed (keeping generation={}): {err}",
                            crate::reload_generation()
                        );
                    }
                }
            }

            if !draining
                && (self.stop.load(Ordering::Relaxed)
                    || (honor_signals && SIGNAL_STOP.load(Ordering::Relaxed)))
            {
                draining = true;
                drain_started = Some(Instant::now());
            }
            if let Some(limit) = self.cfg.max_requests {
                if dispatched_total >= limit && !draining {
                    draining = true;
                    drain_started = Some(Instant::now());
                }
            }
            if draining {
                let all_done = conns
                    .iter()
                    .all(|c| !c.in_flight && c.write_off >= c.write_buf.len());
                let timed_out =
                    drain_started.is_some_and(|t| t.elapsed() >= self.cfg.shutdown_timeout);
                if all_done || timed_out {
                    break;
                }
            }

            let mut fds: Vec<libc::pollfd> = Vec::with_capacity(conns.len() + 2);
            fds.push(libc::pollfd {
                fd: wake_fd,
                events: libc::POLLIN,
                revents: 0,
            });
            if !draining {
                fds.push(libc::pollfd {
                    fd: listen_fd,
                    events: libc::POLLIN,
                    revents: 0,
                });
            }
            let conn_fd_offset = fds.len();
            for c in &conns {
                let events = if c.write_off < c.write_buf.len() {
                    libc::POLLOUT
                } else if !c.in_flight && !draining {
                    libc::POLLIN
                } else {
                    0
                };
                fds.push(libc::pollfd {
                    fd: c.stream.as_raw_fd(),
                    events,
                    revents: 0,
                });
            }

            let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 250) };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
            }

            if fds[0].revents != 0 {
                self.wake.drain();
            }

            // 1. Drain completed worker responses into their connection write buffers.
            loop {
                let res = results.lock().unwrap().pop_front();
                let Some(r) = res else { break };
                self.shared.requests_served.fetch_add(1, Ordering::Relaxed);
                self.shared.record_status(r.status);
                self.shared.latency.observe(r.elapsed_us);
                if !self.shared.quiet {
                    let _ = writeln!(
                        std::io::stderr(),
                        "[{}] {} {} {} -> {} ({:.2}ms)",
                        crate::server::log_time(),
                        r.peer_addr,
                        r.method,
                        r.uri,
                        r.status,
                        r.elapsed_us as f64 / 1000.0
                    );
                }
                if let Some(c) = conns.iter_mut().find(|c| c.id == r.conn_id) {
                    c.in_flight = false;
                    c.write_buf = r.response;
                    c.write_off = 0;
                    c.close_after_write = !r.keep_alive || draining;
                    c.last_active = Instant::now();
                }
            }

            // 2. Accept newly arrived connections (when not draining).
            if !draining && fds[1].revents != 0 {
                while let Ok((stream, peer)) = self.listener.accept() {
                    let _ = stream.set_nonblocking(true);
                    let _ = stream.set_nodelay(true);
                    let peer_addr = format!("{}:{}", peer.ip(), peer.port());
                    conns.push(Conn {
                        id: next_conn_id,
                        stream,
                        peer_addr,
                        read_buf: Vec::with_capacity(4096),
                        write_buf: Vec::new(),
                        write_off: 0,
                        in_flight: false,
                        close_after_write: false,
                        requests_served: 0,
                        last_active: Instant::now(),
                    });
                    next_conn_id += 1;
                }
            }

            // 3. Process readable / writable connections.
            let now = Instant::now();
            let mut idx = 0;
            while idx < conns.len() {
                let revents = fds
                    .get(conn_fd_offset + idx)
                    .map(|p| p.revents)
                    .unwrap_or(0);
                let mut drop_conn = false;

                if revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
                    drop_conn = true;
                }

                // Flush any pending response bytes first (including newly enqueued worker responses).
                if !drop_conn && conns[idx].write_off < conns[idx].write_buf.len() {
                    let c = &mut conns[idx];
                    loop {
                        match c.stream.write(&c.write_buf[c.write_off..]) {
                            Ok(0) => {
                                drop_conn = true;
                                break;
                            }
                            Ok(w) => {
                                c.write_off += w;
                                c.last_active = now;
                                if c.write_off >= c.write_buf.len() {
                                    c.write_buf.clear();
                                    c.write_off = 0;
                                    if c.close_after_write {
                                        drop_conn = true;
                                    }
                                    break;
                                }
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                            Err(_) => {
                                drop_conn = true;
                                break;
                            }
                        }
                    }
                }

                // Read incoming bytes if idle and readable.
                if !drop_conn
                    && !conns[idx].in_flight
                    && conns[idx].write_off >= conns[idx].write_buf.len()
                    && (revents & (libc::POLLIN | libc::POLLHUP) != 0)
                {
                    let c = &mut conns[idx];
                    let mut tmp = [0u8; READ_CHUNK_SIZE];
                    loop {
                        match c.stream.read(&mut tmp) {
                            Ok(0) => {
                                if c.read_buf.is_empty() {
                                    drop_conn = true;
                                }
                                break;
                            }
                            Ok(r) => {
                                c.read_buf.extend_from_slice(&tmp[..r]);
                                c.last_active = now;
                                if r < tmp.len() {
                                    break;
                                }
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                            Err(_) => {
                                drop_conn = true;
                                break;
                            }
                        }
                    }
                }

                // Attempt to parse and dispatch next complete HTTP request from `read_buf`.
                if !drop_conn
                    && !draining
                    && !conns[idx].in_flight
                    && conns[idx].write_off >= conns[idx].write_buf.len()
                    && !conns[idx].read_buf.is_empty()
                {
                    let max_body = self.cfg.max_body;
                    match parse_request_framed(&conns[idx].read_buf, max_body) {
                        FrameParse::NeedMore => {}
                        FrameParse::Error(code, reason) => {
                            let resp = simple_error_response(101, code, reason, false);
                            let c = &mut conns[idx];
                            c.read_buf.clear();
                            c.write_buf = resp;
                            c.write_off = 0;
                            c.close_after_write = true;
                            // Best-effort immediate flush
                            if let Ok(w) = c.stream.write(&c.write_buf) {
                                c.write_off = w;
                                if c.write_off >= c.write_buf.len() {
                                    drop_conn = true;
                                }
                            }
                        }
                        FrameParse::Done(req, consumed) => {
                            let active_conns = conns.len() as u64;
                            let c = &mut conns[idx];
                            c.read_buf.drain(..consumed);
                            c.requests_served += 1;
                            if c.requests_served > 1 {
                                self.shared
                                    .keep_alive_reuses
                                    .fetch_add(1, Ordering::Relaxed);
                            }
                            let remaining =
                                self.cfg.keep_alive_max.saturating_sub(c.requests_served);
                            let will_limit_stop = self
                                .cfg
                                .max_requests
                                .is_some_and(|lim| dispatched_total + 1 >= lim);
                            let keep_alive =
                                req.client_keep_alive && remaining > 0 && !will_limit_stop;
                            dispatched_total += 1;

                            // Zero-VM fast paths: health check or static file (without router).
                            if let Some(fast) = try_fast_path(
                                &self.shared,
                                &req,
                                keep_alive,
                                remaining,
                                active_conns,
                            ) {
                                self.shared.requests_served.fetch_add(1, Ordering::Relaxed);
                                c.write_buf = fast;
                                c.write_off = 0;
                                c.close_after_write = !keep_alive || draining;
                                c.last_active = now;
                                // Best-effort immediate write to avoid an extra poll roundtrip!
                                while c.write_off < c.write_buf.len() {
                                    match c.stream.write(&c.write_buf[c.write_off..]) {
                                        Ok(0) => {
                                            drop_conn = true;
                                            break;
                                        }
                                        Ok(w) => c.write_off += w,
                                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                            break;
                                        }
                                        Err(_) => {
                                            drop_conn = true;
                                            break;
                                        }
                                    }
                                }
                                if !drop_conn && c.write_off >= c.write_buf.len() {
                                    c.write_buf.clear();
                                    c.write_off = 0;
                                    if c.close_after_write {
                                        drop_conn = true;
                                    }
                                }
                            } else {
                                c.in_flight = true;
                                queue.push(WorkItem {
                                    conn_id: c.id,
                                    req,
                                    peer_addr: c.peer_addr.clone(),
                                    keep_alive,
                                    remaining_keep_alive: remaining,
                                });
                            }
                        }
                    }
                }

                // Evict idle Keep-Alive connections past timeout.
                if !drop_conn
                    && !conns[idx].in_flight
                    && conns[idx].write_off >= conns[idx].write_buf.len()
                    && now.duration_since(conns[idx].last_active) >= self.cfg.keep_alive_timeout
                {
                    drop_conn = true;
                }

                if drop_conn {
                    conns.swap_remove(idx);
                } else {
                    idx += 1;
                }
            }
            self.shared
                .active_connections
                .store(conns.len() as u64, Ordering::Relaxed);
        }

        // Clean shutdown: drain HTTP workers first, then drain background task workers.
        queue.close();
        for t in threads {
            let _ = t.join();
        }
        if let Some(mut pool) = task_pool.take() {
            pool.shutdown();
        }
        Ok(())
    }
}

/// Zero-VM fast paths executed directly on the I/O poller thread:
/// 1. Built-in JSON health endpoint (`--health /__health`).
/// 2. Unknown HTTP method -> `501 Not Implemented`.
/// 3. Static files when no PHP router script is configured.
fn try_fast_path(
    shared: &SharedState,
    req: &HttpRequest,
    keep_alive: bool,
    remaining: u32,
    active_conns: u64,
) -> Option<Vec<u8>> {
    if !KNOWN_METHODS.contains(&req.method.as_str()) {
        return Some(simple_error_response(
            req.protocol,
            501,
            "Not Implemented",
            false,
        ));
    }
    if let Some(health) = &shared.health_path {
        if matches!(req.method.as_str(), "GET" | "HEAD")
            && req.vpath.as_deref() == Some(health.as_slice())
        {
            let shared_json = match &shared.shared_store {
                Some(store) => {
                    let st = store.stats();
                    format!(
                        ",\"shared_store\":{{\"entries\":{},\"bytes\":{},\"hits\":{},\"misses\":{}}}",
                        st.entries, st.bytes, st.hits, st.misses
                    )
                }
                None => String::new(),
            };
            let task_json = match &shared.task_queue {
                Some(tq) => {
                    let st = tq.stats();
                    format!(
                        ",\"task_queue\":{{\"workers\":{},\"pending\":{},\"delayed\":{},\"running\":{},\"completed\":{},\"failed\":{},\"schedules\":{}}}",
                        st.workers,
                        st.pending,
                        st.delayed,
                        st.running,
                        st.completed,
                        st.failed,
                        st.schedules
                    )
                }
                None => String::new(),
            };
            let pdo_json = if shared.pdo_pool {
                let st = php_engine::pdo_pool::stats();
                format!(
                    ",\"pdo_pool\":{{\"open_connections\":{},\"hits\":{},\"misses\":{},\"liveness_failures\":{},\"idle_evictions\":{},\"lru_evictions\":{},\"txn_rollbacks\":{}}}",
                    st.open_connections,
                    st.hits,
                    st.misses,
                    st.liveness_failures,
                    st.idle_evictions,
                    st.lru_evictions,
                    st.txn_rollbacks
                )
            } else {
                String::new()
            };
            let body = format!(
                "{{\"status\":\"ok\",\"workers\":{},\"requests\":{},\"active_connections\":{},\"keep_alive_reuses\":{},\"reload_generation\":{},\"reloads\":{},\"uptime_ms\":{}{}{}{}}}",
                shared.workers,
                shared.requests_served.load(Ordering::Relaxed),
                active_conns,
                shared.keep_alive_reuses.load(Ordering::Relaxed),
                crate::reload_generation(),
                shared.reloads_total.load(Ordering::Relaxed),
                shared.started_at.elapsed().as_millis(),
                shared_json,
                task_json,
                pdo_json
            );
            return Some(format_raw_response(
                req.protocol,
                200,
                "application/json",
                body.as_bytes(),
                req.method == "HEAD",
                keep_alive,
                shared.keep_alive_timeout_secs,
                remaining,
            ));
        }
    }
    if let Some(metrics) = &shared.metrics_path {
        if matches!(req.method.as_str(), "GET" | "HEAD")
            && req.vpath.as_deref() == Some(metrics.as_slice())
        {
            let body = format_prometheus_metrics(shared, active_conns);
            return Some(format_raw_response(
                req.protocol,
                200,
                "text/plain; version=0.0.4; charset=utf-8",
                body.as_bytes(),
                req.method == "HEAD",
                keep_alive,
                shared.keep_alive_timeout_secs,
                remaining,
            ));
        }
    }
    if shared.router.is_none() {
        let (vpath, translated, _) = translate_vpath(&shared.docroot, req.vpath.as_deref());
        let is_static = match &vpath {
            Some(v) => {
                let (ext_at, ext_len) = ext_of(v);
                ext_len != 3 || !v[ext_at..].eq_ignore_ascii_case(b"php") || translated.is_none()
            }
            None => true,
        };
        if is_static {
            return Some(serve_static_file(
                req,
                translated.as_deref(),
                keep_alive,
                shared.keep_alive_timeout_secs,
                remaining,
            ));
        }
    }
    None
}

fn format_prometheus_metrics(shared: &SharedState, active_conns: u64) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(2048);
    let uptime_s = shared.started_at.elapsed().as_secs_f64();
    let reqs = shared.requests_served.load(Ordering::Relaxed);
    let ka = shared.keep_alive_reuses.load(Ordering::Relaxed);
    let reloads = shared.reloads_total.load(Ordering::Relaxed);
    let reload_errs = shared.reload_errors_total.load(Ordering::Relaxed);
    let generation = crate::reload_generation();
    let (hydrate_cnt, hydrate_us) = crate::preload_hydrate_summary();

    let _ = writeln!(
        out,
        "# HELP phprs_up Whether the php-rs serve instance is up.\n\
         # TYPE phprs_up gauge\n\
         phprs_up 1\n\
         # HELP phprs_uptime_seconds Server uptime in seconds.\n\
         # TYPE phprs_uptime_seconds gauge\n\
         phprs_uptime_seconds {uptime_s:.6}\n\
         # HELP phprs_workers Number of active PHP worker threads.\n\
         # TYPE phprs_workers gauge\n\
         phprs_workers {}\n\
         # HELP phprs_requests_total Total HTTP requests served.\n\
         # TYPE phprs_requests_total counter\n\
         phprs_requests_total {reqs}\n\
         # HELP phprs_responses_by_status_total Completed PHP worker responses grouped by HTTP status class.\n\
         # TYPE phprs_responses_by_status_total counter\n\
         phprs_responses_by_status_total{{code=\"2xx\"}} {}\n\
         phprs_responses_by_status_total{{code=\"3xx\"}} {}\n\
         phprs_responses_by_status_total{{code=\"4xx\"}} {}\n\
         phprs_responses_by_status_total{{code=\"5xx\"}} {}\n\
         # HELP phprs_active_connections Current open TCP connections.\n\
         # TYPE phprs_active_connections gauge\n\
         phprs_active_connections {active_conns}\n\
         # HELP phprs_keep_alive_reuses_total HTTP/1.1 Keep-Alive connection reuses.\n\
         # TYPE phprs_keep_alive_reuses_total counter\n\
         phprs_keep_alive_reuses_total {ka}\n\
         # HELP phprs_reloads_total Successful zero-downtime SIGHUP reloads.\n\
         # TYPE phprs_reloads_total counter\n\
         phprs_reloads_total {reloads}\n\
         # HELP phprs_reload_errors_total Failed reload attempts (previous generation retained).\n\
         # TYPE phprs_reload_errors_total counter\n\
         phprs_reload_errors_total {reload_errs}\n\
         # HELP phprs_reload_generation Current active runtime reload generation.\n\
         # TYPE phprs_reload_generation gauge\n\
         phprs_reload_generation {generation}",
        shared.workers,
        shared.status_2xx.load(Ordering::Relaxed),
        shared.status_3xx.load(Ordering::Relaxed),
        shared.status_4xx.load(Ordering::Relaxed),
        shared.status_5xx.load(Ordering::Relaxed),
    );

    // Request duration histogram
    let _ = writeln!(
        out,
        "# HELP phprs_request_duration_seconds PHP worker request execution duration in seconds.\n\
         # TYPE phprs_request_duration_seconds histogram"
    );
    let mut cum = 0u64;
    for (i, label) in LATENCY_BOUND_LABELS.iter().enumerate() {
        cum += shared.latency.buckets[i].load(Ordering::Relaxed);
        let _ = writeln!(
            out,
            "phprs_request_duration_seconds_bucket{{le=\"{label}\"}} {cum}"
        );
    }
    let total_count = shared.latency.count.load(Ordering::Relaxed);
    let total_sum_s = shared.latency.sum_us.load(Ordering::Relaxed) as f64 / 1_000_000.0;
    let _ = writeln!(
        out,
        "phprs_request_duration_seconds_bucket{{le=\"+Inf\"}} {total_count}\n\
         phprs_request_duration_seconds_sum {total_sum_s:.6}\n\
         phprs_request_duration_seconds_count {total_count}"
    );

    // Super Preload telemetry
    let _ = writeln!(
        out,
        "# HELP phprs_preload_hydrations_total Total Super Preload snapshot hydrations.\n\
         # TYPE phprs_preload_hydrations_total counter\n\
         phprs_preload_hydrations_total {hydrate_cnt}\n\
         # HELP phprs_preload_hydrate_duration_seconds_total Cumulative Super Preload hydration time in seconds.\n\
         # TYPE phprs_preload_hydrate_duration_seconds_total counter\n\
         phprs_preload_hydrate_duration_seconds_total {:.6}",
        hydrate_us as f64 / 1_000_000.0
    );

    // Cranelift JIT aggregate telemetry
    #[cfg(feature = "jit")]
    {
        let jit = php_engine::jit::global_stats();
        let _ = writeln!(
            out,
            "# HELP phprs_jit_compilations_total Total Cranelift JIT function and loop compilations.\n\
             # TYPE phprs_jit_compilations_total counter\n\
             phprs_jit_compilations_total {}\n\
             # HELP phprs_jit_cache_hits_total Process-wide shared JIT code cache hits.\n\
             # TYPE phprs_jit_cache_hits_total counter\n\
             phprs_jit_cache_hits_total {}\n\
             # HELP phprs_jit_shared_cache_entries Current entries in the process-wide shared JIT code cache.\n\
             # TYPE phprs_jit_shared_cache_entries gauge\n\
             phprs_jit_shared_cache_entries {}\n\
             # HELP phprs_jit_executions_total Total native JIT function and OSR loop executions.\n\
             # TYPE phprs_jit_executions_total counter\n\
             phprs_jit_executions_total {}\n\
             # HELP phprs_jit_deopts_total Total JIT deoptimizations back to interpreter.\n\
             # TYPE phprs_jit_deopts_total counter\n\
             phprs_jit_deopts_total {}",
            jit.compilations, jit.cache_hits, jit.shared_cache_entries, jit.executions, jit.deopts
        );
    }

    // SharedStore metrics (when enabled)
    if let Some(store) = &shared.shared_store {
        let st = store.stats();
        let _ = writeln!(
            out,
            "# HELP phprs_shared_store_entries Current live entries in the cross-worker shared store.\n\
             # TYPE phprs_shared_store_entries gauge\n\
             phprs_shared_store_entries {}\n\
             # HELP phprs_shared_store_bytes Current tracked bytes in the cross-worker shared store.\n\
             # TYPE phprs_shared_store_bytes gauge\n\
             phprs_shared_store_bytes {}\n\
             # HELP phprs_shared_store_max_bytes Configured byte capacity of the cross-worker shared store.\n\
             # TYPE phprs_shared_store_max_bytes gauge\n\
             phprs_shared_store_max_bytes {}\n\
             # HELP phprs_shared_store_hits_total Shared store read hits.\n\
             # TYPE phprs_shared_store_hits_total counter\n\
             phprs_shared_store_hits_total {}\n\
             # HELP phprs_shared_store_misses_total Shared store read misses.\n\
             # TYPE phprs_shared_store_misses_total counter\n\
             phprs_shared_store_misses_total {}\n\
             # HELP phprs_shared_store_sets_total Shared store write/inc/cas mutations.\n\
             # TYPE phprs_shared_store_sets_total counter\n\
             phprs_shared_store_sets_total {}\n\
             # HELP phprs_shared_store_evictions_total Shared store expired entry evictions.\n\
             # TYPE phprs_shared_store_evictions_total counter\n\
             phprs_shared_store_evictions_total {}",
            st.entries, st.bytes, st.max_bytes, st.hits, st.misses, st.sets, st.evictions
        );
    }

    // Async Tokio HTTP client pool metrics (when enabled)
    if let Some(pool) = &shared.http_pool {
        let st = pool.stats();
        let _ = writeln!(
            out,
            "# HELP phprs_http_pool_requests_total Total outbound HTTP requests via phprs_http_*.\n\
             # TYPE phprs_http_pool_requests_total counter\n\
             phprs_http_pool_requests_total {}\n\
             # HELP phprs_http_pool_reused_total Outbound HTTP requests reusing a pooled Keep-Alive connection.\n\
             # TYPE phprs_http_pool_reused_total counter\n\
             phprs_http_pool_reused_total {}\n\
             # HELP phprs_http_pool_new_connections_total New outbound TCP/TLS connections dialed.\n\
             # TYPE phprs_http_pool_new_connections_total counter\n\
             phprs_http_pool_new_connections_total {}\n\
             # HELP phprs_http_pool_errors_total Outbound HTTP transport errors and timeouts.\n\
             # TYPE phprs_http_pool_errors_total counter\n\
             phprs_http_pool_errors_total {}\n\
             # HELP phprs_http_pool_idle_connections Current idle Keep-Alive connections in the pool.\n\
             # TYPE phprs_http_pool_idle_connections gauge\n\
             phprs_http_pool_idle_connections {}",
            st.requests, st.reused, st.new_conns, st.errors, st.idle_conns
        );
    }

    // Background PHP task queue metrics (when enabled)
    if let Some(tq) = &shared.task_queue {
        let st = tq.stats();
        let _ = writeln!(
            out,
            "# HELP phprs_task_workers Configured background PHP task worker threads.\n\
             # TYPE phprs_task_workers gauge\n\
             phprs_task_workers {}\n\
             # HELP phprs_task_pending Currently queued ready background tasks.\n\
             # TYPE phprs_task_pending gauge\n\
             phprs_task_pending {}\n\
             # HELP phprs_task_delayed Currently scheduled delayed/retrying background tasks.\n\
             # TYPE phprs_task_delayed gauge\n\
             phprs_task_delayed {}\n\
             # HELP phprs_task_running Currently executing background tasks.\n\
             # TYPE phprs_task_running gauge\n\
             phprs_task_running {}\n\
             # HELP phprs_task_dispatched_total Total background tasks dispatched.\n\
             # TYPE phprs_task_dispatched_total counter\n\
             phprs_task_dispatched_total {}\n\
             # HELP phprs_task_completed_total Total background tasks completed successfully.\n\
             # TYPE phprs_task_completed_total counter\n\
             phprs_task_completed_total {}\n\
             # HELP phprs_task_failed_total Total background tasks permanently failed.\n\
             # TYPE phprs_task_failed_total counter\n\
             phprs_task_failed_total {}\n\
             # HELP phprs_task_retried_total Total background task retry attempts scheduled.\n\
             # TYPE phprs_task_retried_total counter\n\
             phprs_task_retried_total {}\n\
             # HELP phprs_task_cancelled_total Total pending/delayed background tasks cancelled.\n\
             # TYPE phprs_task_cancelled_total counter\n\
             phprs_task_cancelled_total {}\n\
             # HELP phprs_task_schedules Current active recurring task schedules.\n\
             # TYPE phprs_task_schedules gauge\n\
             phprs_task_schedules {}\n\
             # HELP phprs_task_schedule_triggers_total Total recurring schedule task triggers.\n\
             # TYPE phprs_task_schedule_triggers_total counter\n\
             phprs_task_schedule_triggers_total {}\n\
             # HELP phprs_task_schedule_skipped_overlap_total Recurring schedule ticks skipped due to overlap=false.\n\
             # TYPE phprs_task_schedule_skipped_overlap_total counter\n\
             phprs_task_schedule_skipped_overlap_total {}",
            st.workers,
            st.pending,
            st.delayed,
            st.running,
            st.dispatched,
            st.completed,
            st.failed,
            st.retried,
            st.cancelled,
            st.schedules,
            st.schedule_triggers,
            st.schedule_skipped_overlap
        );
    }

    // Persistent PDO connection pool metrics (when enabled)
    if shared.pdo_pool {
        let st = php_engine::pdo_pool::stats();
        let _ = writeln!(
            out,
            "# HELP phprs_pdo_pool_open_connections Current cached persistent PDO connections across all worker threads.\n\
             # TYPE phprs_pdo_pool_open_connections gauge\n\
             phprs_pdo_pool_open_connections {}\n\
             # HELP phprs_pdo_pool_hits_total Persistent PDO connection cache hits.\n\
             # TYPE phprs_pdo_pool_hits_total counter\n\
             phprs_pdo_pool_hits_total {}\n\
             # HELP phprs_pdo_pool_misses_total Fresh persistent PDO connections opened.\n\
             # TYPE phprs_pdo_pool_misses_total counter\n\
             phprs_pdo_pool_misses_total {}\n\
             # HELP phprs_pdo_pool_liveness_failures_total Persistent PDO handles replaced after failing liveness check.\n\
             # TYPE phprs_pdo_pool_liveness_failures_total counter\n\
             phprs_pdo_pool_liveness_failures_total {}\n\
             # HELP phprs_pdo_pool_idle_evictions_total Persistent PDO handles closed due to idle timeout or max lifetime.\n\
             # TYPE phprs_pdo_pool_idle_evictions_total counter\n\
             phprs_pdo_pool_idle_evictions_total {}\n\
             # HELP phprs_pdo_pool_lru_evictions_total Persistent PDO handles evicted to enforce per-worker cap.\n\
             # TYPE phprs_pdo_pool_lru_evictions_total counter\n\
             phprs_pdo_pool_lru_evictions_total {}\n\
             # HELP phprs_pdo_pool_txn_rollbacks_total Uncommitted persistent PDO transactions rolled back on request teardown.\n\
             # TYPE phprs_pdo_pool_txn_rollbacks_total counter\n\
             phprs_pdo_pool_txn_rollbacks_total {}\n\
             # HELP phprs_pdo_pool_clears_total Persistent PDO handles closed via phprs_pdo_pool_clear.\n\
             # TYPE phprs_pdo_pool_clears_total counter\n\
             phprs_pdo_pool_clears_total {}",
            st.open_connections,
            st.hits,
            st.misses,
            st.liveness_failures,
            st.idle_evictions,
            st.lru_evictions,
            st.txn_rollbacks,
            st.clears
        );
    }

    out
}

fn worker_main(
    shared: Arc<SharedState>,
    queue: Arc<WorkQueue>,
    results: Arc<Mutex<VecDeque<WorkResult>>>,
    wake: Arc<WakePipe>,
    warmup_errors: Arc<Mutex<Vec<String>>>,
    warmup_barrier: Arc<std::sync::Barrier>,
) {
    // Eagerly capture this worker's thread-local Super Preload snapshot BEFORE
    // signalling ready on the barrier.
    {
        let _guard = php_engine::RequestGuard::begin();
        if let Err(err) = crate::prepare_preload("cli-server") {
            warmup_errors.lock().unwrap().push(err);
        }
    }
    warmup_barrier.wait();

    while let Some(item) = queue.pop() {
        let started = Instant::now();
        let uri_str = String::from_utf8_lossy(&item.req.uri).into_owned();
        let method = item.req.method.clone();
        let (response, keep_alive, status) = execute_php_request(&shared, &item);
        let elapsed_us = started.elapsed().as_micros() as u64;
        results.lock().unwrap().push_back(WorkResult {
            conn_id: item.conn_id,
            response,
            keep_alive,
            status,
            method,
            uri: uri_str,
            peer_addr: item.peer_addr,
            elapsed_us,
        });
        wake.wake();
    }
}

fn execute_php_request(shared: &SharedState, item: &WorkItem) -> (Vec<u8>, bool, i64) {
    let _request = php_engine::RequestGuard::begin();
    php_engine::mem::reset_request();

    let req = &item.req;
    let (vpath, translated, path_info) = translate_vpath(&shared.docroot, req.vpath.as_deref());
    let is_static = match &vpath {
        Some(v) => {
            let (ext_at, ext_len) = ext_of(v);
            ext_len != 3 || !v[ext_at..].eq_ignore_ascii_case(b"php") || translated.is_none()
        }
        None => true,
    };

    let mut vm = build_request_vm(
        shared,
        req,
        &item.peer_addr,
        vpath.as_deref(),
        translated.as_deref(),
        path_info.as_deref(),
    );
    vm.sapi_header_keep = true;

    if let Some(router) = &shared.router {
        vm.argv = vec![];
        let decline = vm.run_router_main(router);
        if !decline {
            vm.shutdown();
            return format_vm_response(
                &mut vm,
                req.method == "HEAD",
                req.protocol,
                item.keep_alive,
                shared.keep_alive_timeout_secs,
                item.remaining_keep_alive,
            );
        }
        if is_static {
            vm.shutdown();
            let resp = serve_static_file(
                req,
                translated.as_deref(),
                item.keep_alive,
                shared.keep_alive_timeout_secs,
                item.remaining_keep_alive,
            );
            let status = if translated.is_some() { 200 } else { 404 };
            return (resp, item.keep_alive, status);
        }
    }

    if !is_static {
        let Some(path) = translated.as_deref() else {
            return (
                simple_error_response(req.protocol, 404, "Not Found", item.keep_alive),
                item.keep_alive,
                404,
            );
        };
        if path.contains(&0) {
            return (
                simple_error_response(req.protocol, 400, "Bad Request", false),
                false,
                400,
            );
        }
        let path_str = String::from_utf8_lossy(path).into_owned();
        vm.run_main_in_request(&path_str);
        if vm.response_code == 304 {
            vm.send_default_content_type = false;
        }
        vm.shutdown();
        return format_vm_response(
            &mut vm,
            req.method == "HEAD",
            req.protocol,
            item.keep_alive,
            shared.keep_alive_timeout_secs,
            item.remaining_keep_alive,
        );
    }

    let resp = serve_static_file(
        req,
        translated.as_deref(),
        item.keep_alive,
        shared.keep_alive_timeout_secs,
        item.remaining_keep_alive,
    );
    let status = if translated.is_some() { 200 } else { 404 };
    (resp, item.keep_alive, status)
}

fn build_request_vm(
    shared: &SharedState,
    req: &HttpRequest,
    peer_addr: &str,
    vpath: Option<&[u8]>,
    translated: Option<&[u8]>,
    path_info: Option<&[u8]>,
) -> Vm<'static> {
    let mut vm = build_vm(shared.ini.clone(), "cli-server");
    if let Some(store) = &shared.shared_store {
        vm.set_shared_store(store.clone());
    }
    if let Some(pool) = &shared.http_pool {
        vm.set_http_pool(pool.clone());
    }
    if let Some(tq) = &shared.task_queue {
        vm.set_task_queue(tq.clone());
    }
    if shared.pdo_pool {
        vm.set_pdo_pool_enabled(true);
    }
    if vm.ini_on(b"expose_php") {
        vm.headers.push(
            format!(
                "X-Powered-By: PHP/{}",
                php_engine::builtins::constants::PHP_VERSION
            )
            .into_bytes(),
        );
    }
    vm.proto_num = req.protocol as i32 * 10;
    vm.request_method = req.method.as_bytes().to_vec();
    vm.response_code = 200;
    vm.argv = vec![];

    let mut server: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(16);
    let mut push = |k: &[u8], v: &[u8]| server.push((k.to_vec(), v.to_vec()));
    push(b"DOCUMENT_ROOT", &shared.docroot);
    let (remote_addr, remote_port) = match peer_addr.rfind(':') {
        Some(i) => (&peer_addr[..i], &peer_addr[i + 1..]),
        None => (peer_addr, ""),
    };
    let remote_addr = remote_addr.trim_start_matches('[').trim_end_matches(']');
    push(b"REMOTE_ADDR", remote_addr.as_bytes());
    push(b"REMOTE_PORT", remote_port.as_bytes());
    push(
        b"SERVER_SOFTWARE",
        format!(
            "php-rs/{} (Multi-Worker HTTP/1.1)",
            php_engine::builtins::constants::PHP_VERSION
        )
        .as_bytes(),
    );
    push(
        b"SERVER_PROTOCOL",
        format!("HTTP/{}.{}", req.protocol / 100, req.protocol % 100).as_bytes(),
    );
    push(b"SERVER_NAME", shared.host.as_bytes());
    push(b"SERVER_PORT", shared.port.to_string().as_bytes());
    push(b"REQUEST_URI", &req.uri);
    push(b"REQUEST_METHOD", req.method.as_bytes());
    if let Some(vp) = vpath {
        push(b"SCRIPT_NAME", vp);
    }
    match (translated, &shared.router) {
        (Some(t), _) => push(b"SCRIPT_FILENAME", t),
        (None, Some(r)) => push(b"SCRIPT_FILENAME", r.as_bytes()),
        (None, None) => {}
    }
    if let Some(info) = path_info {
        push(b"PATH_INFO", info);
    }
    if let Some(vp) = vpath {
        let mut self_path = vp.to_vec();
        if let Some(info) = path_info {
            self_path.extend_from_slice(info);
        }
        push(b"PHP_SELF", &self_path);
    }

    let auth = req.header(b"authorization").unwrap_or_default();
    let (auth_user, auth_password) = handle_auth_data(auth);
    let auth_digest = if auth.len() > 7 && auth[..7].eq_ignore_ascii_case(b"Digest ") {
        Some(auth[7..].to_vec())
    } else {
        None
    };

    vm.server_request = Some(ServerRequest {
        server,
        headers: req.headers.clone(),
        headers_original_case: req.headers_original_case.clone(),
        query_string: req.query_string.clone(),
        body: req.body.clone(),
        auth_user,
        auth_password,
        auth_digest,
    });
    vm
}

fn header_starts_with(h: &[u8], prefix: &[u8]) -> bool {
    h.len() >= prefix.len() && h[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn format_vm_response(
    vm: &mut Vm,
    head: bool,
    protocol: u32,
    mut keep_alive: bool,
    ka_timeout: u64,
    ka_remaining: u32,
) -> (Vec<u8>, bool, i64) {
    let body = vm.take_output();
    let code = if vm.response_code == 0 {
        200
    } else {
        vm.response_code
    };
    let mut out = Vec::with_capacity(body.len() + 256);

    match &vm.status_line {
        Some(line) => {
            out.extend_from_slice(line);
            out.extend_from_slice(b"\r\n");
        }
        None => {
            out.extend_from_slice(
                format!(
                    "HTTP/1.{} {} {}\r\n",
                    protocol % 100,
                    code,
                    status_string(code)
                )
                .as_bytes(),
            );
        }
    }

    vm.send_default_content_type();

    let mut has_date = false;
    let mut has_content_length = false;
    let mut has_transfer_encoding = false;
    let mut has_connection = false;
    for h in &vm.headers {
        if header_starts_with(h, b"Date:") {
            has_date = true;
        } else if header_starts_with(h, b"Content-Length:") {
            has_content_length = true;
        } else if header_starts_with(h, b"Transfer-Encoding:") {
            has_transfer_encoding = true;
        } else if header_starts_with(h, b"Connection:") {
            has_connection = true;
            if connection_has_token(&h[11..], b"close") {
                keep_alive = false;
            }
        }
    }

    if !has_date {
        out.extend_from_slice(format!("Date: {}\r\n", cached_http_date()).as_bytes());
    }
    if !has_connection {
        if keep_alive {
            out.extend_from_slice(
                format!("Connection: keep-alive\r\nKeep-Alive: timeout={ka_timeout}, max={ka_remaining}\r\n")
                    .as_bytes(),
            );
        } else {
            out.extend_from_slice(b"Connection: close\r\n");
        }
    }

    let no_body_status = (100..200).contains(&code) || code == 204 || code == 304;
    if !has_content_length && !has_transfer_encoding && !no_body_status {
        out.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    }

    for h in &vm.headers {
        if h.is_empty() {
            continue;
        }
        out.extend_from_slice(h);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    if !head && !no_body_status {
        out.extend_from_slice(&body);
    }
    (out, keep_alive, code)
}

#[allow(clippy::too_many_arguments)]
fn format_raw_response(
    protocol: u32,
    status: i64,
    content_type: &str,
    body: &[u8],
    head: bool,
    keep_alive: bool,
    ka_timeout: u64,
    ka_remaining: u32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 200);
    out.extend_from_slice(
        format!(
            "HTTP/1.{} {} {}\r\nDate: {}\r\n",
            protocol % 100,
            status,
            status_string(status),
            cached_http_date()
        )
        .as_bytes(),
    );
    if keep_alive {
        out.extend_from_slice(
            format!(
                "Connection: keep-alive\r\nKeep-Alive: timeout={ka_timeout}, max={ka_remaining}\r\n"
            )
            .as_bytes(),
        );
    } else {
        out.extend_from_slice(b"Connection: close\r\n");
    }
    out.extend_from_slice(
        format!(
            "Content-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .as_bytes(),
    );
    if !head {
        out.extend_from_slice(body);
    }
    out
}

fn simple_error_response(protocol: u32, status: i64, reason: &str, keep_alive: bool) -> Vec<u8> {
    let body = format!("{status} {reason}\n");
    format_raw_response(
        protocol,
        status,
        "text/plain; charset=UTF-8",
        body.as_bytes(),
        false,
        keep_alive,
        DEFAULT_KEEP_ALIVE_TIMEOUT_SECS,
        1,
    )
}

fn serve_static_file(
    req: &HttpRequest,
    translated: Option<&[u8]>,
    keep_alive: bool,
    ka_timeout: u64,
    ka_remaining: u32,
) -> Vec<u8> {
    if matches!(req.method.as_str(), "DELETE" | "PUT" | "PATCH") {
        return simple_error_response(req.protocol, 405, "Method Not Allowed", keep_alive);
    }
    let Some(path) = translated else {
        return simple_error_response(req.protocol, 404, "Not Found", keep_alive);
    };
    if path.contains(&0) {
        return simple_error_response(req.protocol, 400, "Bad Request", false);
    }
    use std::os::unix::ffi::OsStrExt;
    let Ok(data) = std::fs::read(std::ffi::OsStr::from_bytes(path)) else {
        return simple_error_response(req.protocol, 404, "Not Found", keep_alive);
    };
    let (ext_at, ext_len) = ext_of(path);
    let ct = match mime_type(&path[ext_at..ext_at + ext_len]) {
        Some(m) if m.starts_with("text/") => format!("{m}; charset=UTF-8"),
        Some(m) => m.to_string(),
        None => "application/octet-stream".to_string(),
    };
    format_raw_response(
        req.protocol,
        200,
        &ct,
        &data,
        req.method == "HEAD",
        keep_alive,
        ka_timeout,
        ka_remaining,
    )
}
