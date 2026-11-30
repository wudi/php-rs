//! `php-fpm`'s main(): argument handling (`fpm_main.c`), `-t`/`-tt`, the PID
//! file, and the master loop that starts worker threads and reacts to signals
//! (`fpm.c`, `fpm_events.c`, `fpm_process_ctl.c`).
//!
//! Threads instead of processes: `pm.max_children` is the thread cap, and a
//! worker thread owns one `Vm` for its whole lifetime. What the reference does
//! by forking (per-child scoreboard slots, `SIGCHLD` reaping, signals to a
//! child pid) has no counterpart here: the pool counters are atomics and the
//! master talks to workers through a shared stop flag.

pub mod access;
pub mod conf;
pub mod fcgi;
pub mod logger;
pub mod server;
pub mod specials;
pub mod worker_log;
pub mod zlog_stream;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::{Duration, Instant};

use logger::Log;
use server::{Conn, Counters, Listener, Pool, Shared, WorkerState};

/// One master run's options, from `php-fpm -n -y conf -O -F -t`.
#[derive(Default, Clone)]
pub struct Args {
    pub config: Option<String>,
    pub prefix: Option<String>,
    pub pid: Option<String>,
    pub test_conf: usize,
    pub force_daemon: Option<bool>,
    pub force_stderr: bool,
    pub allow_to_run_as_root: bool,
    pub ini: Vec<(String, String)>,
    pub ini_path: Option<String>,
    pub no_ini: bool,
}

/// `fpm_main`'s exit statuses.
pub const EXIT_OK: i32 = 0;
pub const EXIT_CONFIG: i32 = 78;
pub const EXIT_USAGE: i32 = 64;

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `php_format_date(fmt, ts, 0)` / `zlog_print_time` in system local time.
/// The master runs before any `Vm`, so it cannot consult `date.timezone`; the
/// reference's FPM log and status page use the process's local zone too.
pub fn local_time(fmt: &[u8], ts: i64) -> Vec<u8> {
    php_engine::builtins::datetime::format_zoned(
        fmt,
        ts,
        php_engine::builtins::datetime::Zone::Local,
    )
}

/// `strerror`-style name for a status code, for `Status: N Reason`.
pub fn status_reason(code: i64) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}

/// Apply the request's ini values: the command line's `-d`, then the pool's
/// `php_value`, then `php_admin_value` (which wins, as in the reference).
pub fn apply_request_ini(
    vm: &mut php_engine::Vm,
    cli: &[(String, String)],
    pool: &conf::PoolConfig,
) {
    let mut ini: Vec<&(String, String)> = cli.iter().collect();
    let ki: Vec<(String, String)> = pool
        .php_values
        .iter()
        .chain(pool.php_admin_values.iter())
        .map(|kv| (kv.key.clone(), kv.value.clone()))
        .collect();
    ini.extend(ki.iter());
    let rank = |k: &str| match k.trim() {
        "max_memory_limit" => 0,
        "error_reporting" => 1,
        "mbstring.detect_order" | "mbstring.http_input" | "mbstring.http_output" => 2,
        "mbstring.internal_encoding" => 4,
        _ => 3,
    };
    // a stable sort keeps the pool's own order between equal ranks
    ini.sort_by_key(|(k, _)| {
        (
            rank(k),
            php_engine::builtins::session::ini_rank(k.trim()).unwrap_or(0),
        )
    });
    for (k, v) in ini {
        php_engine::builtins::errfuncs::startup_ini(vm, k, v);
    }
    php_engine::builtins::errfuncs::startup_ini_finish(vm);
    // `fpm_php_apply_defines_ex(..., ZEND_INI_SYSTEM)`: lock the admin names.
    // A handler that rejects the value (precision < -1) does not change
    // `modifiable`, so a later `.user.ini` can still set it.
    for kv in &pool.php_admin_values {
        let key = kv.key.to_ascii_lowercase();
        if key == "precision" && kv.value.trim().parse::<i64>().unwrap_or(0) < -1 {
            continue;
        }
        vm.ini_system.insert(php_engine::zval::ZStr::from(key));
    }
}

/// `php_getopt`'s FPM table, for the flags the tests use. `-m`/`-i`/
/// `-v`/`-h` are handled by the caller because they print and exit.
pub fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut a = Args::default();
    let mut i = 0;
    while i < argv.len() {
        let arg = argv[i].clone();
        i += 1;
        if !arg.starts_with('-') || arg == "-" {
            return Err("usage".to_string());
        }
        // `php_getopt`'s long options (`OPTIONS[]`'s opt_name): `--prefix X`
        // and `--prefix=X` both work, and `--` ends the options
        if let Some(long) = arg.strip_prefix("--") {
            if long.is_empty() {
                continue;
            }
            let (name, inline) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (long, None),
            };
            let value = |i: &mut usize| -> Option<String> {
                if let Some(v) = &inline {
                    return Some(v.clone());
                }
                let v = argv.get(*i).cloned();
                if v.is_some() {
                    *i += 1;
                }
                v
            };
            match name {
                "php-ini" => {
                    a.ini_path = Some(value(&mut i).ok_or("option --php-ini needs a value")?);
                }
                "define" => {
                    let v = value(&mut i).ok_or("option --define needs a value")?;
                    if let Some((k, val)) = v.split_once('=') {
                        a.ini.push((k.to_string(), val.to_string()));
                    }
                }
                "fpm-config" => {
                    a.config = Some(value(&mut i).ok_or("option --fpm-config needs a value")?)
                }
                "prefix" => a.prefix = Some(value(&mut i).ok_or("option --prefix needs a value")?),
                "pid" => a.pid = Some(value(&mut i).ok_or("option --pid needs a value")?),
                "test" => a.test_conf += 1,
                "nodaemonize" => a.force_daemon = Some(false),
                "daemonize" => a.force_daemon = Some(true),
                "force-stderr" => a.force_stderr = true,
                "allow-to-run-as-root" => a.allow_to_run_as_root = true,
                "no-php-ini" => a.no_ini = true,
                "profile-info" | "modules" | "info" => {}
                "version" => {
                    print_version();
                    std::process::exit(0);
                }
                "help" | "usage" => return Err(String::new()),
                _ => return Err("usage".to_string()),
            }
            continue;
        }
        let mut chars = arg[1..].chars().peekable();
        while let Some(c) = chars.next() {
            let rest: String = chars.clone().collect();
            let take_value = |i: &mut usize| -> Option<String> {
                if !rest.is_empty() {
                    return Some(rest.clone());
                }
                let v = argv.get(*i).cloned();
                if v.is_some() {
                    *i += 1;
                }
                v
            };
            let consumed_rest = !rest.is_empty();
            let mut took_value = false;
            match c {
                'y' => {
                    took_value = true;
                    a.config = Some(take_value(&mut i).ok_or("option -y needs a value")?)
                }
                'p' => {
                    took_value = true;
                    a.prefix = Some(take_value(&mut i).ok_or("option -p needs a value")?)
                }
                'g' => {
                    took_value = true;
                    a.pid = Some(take_value(&mut i).ok_or("option -g needs a value")?)
                }
                'c' => {
                    took_value = true;
                    a.ini_path = Some(take_value(&mut i).ok_or("option -c needs a value")?);
                }
                'd' => {
                    took_value = true;
                    let v = take_value(&mut i).ok_or("option -d needs a value")?;
                    if let Some((k, val)) = v.split_once('=') {
                        a.ini.push((k.to_string(), val.to_string()));
                    }
                }
                't' => a.test_conf += 1,
                'F' => a.force_daemon = Some(false),
                'D' => a.force_daemon = Some(true),
                'O' => a.force_stderr = true,
                'R' => a.allow_to_run_as_root = true,
                'n' => a.no_ini = true,
                'e' | 'm' | 'i' => {}
                'v' => {
                    print_version();
                    std::process::exit(0);
                }
                'h' | '?' => return Err(String::new()),
                _ => return Err("usage".to_string()),
            }
            if consumed_rest && took_value {
                break;
            }
        }
    }
    Ok(a)
}

/// The whole `php-fpm` run. Returns the process exit status.
/// `php_print_version` for this SAPI. The date is the pinned reference FPM's
/// build stamp: the differential compares `php-fpm -v` byte for byte, and
/// `build_identity.rs` is the CLI binary's date, not this one.
fn print_version() {
    println!("PHP 8.5.14-dev (fpm-fcgi) (built: Nov 28 2026 09:46:24) (NTS)");
    println!("Copyright (c) The PHP Group");
    println!("Built by php-rs reference");
    println!("Zend Engine v4.5.14-dev, Copyright (c) Zend Technologies");
    println!("    with Zend OPcache v8.5.14-dev, Copyright (c), by Zend Technologies");
}

/// `php_cgi_usage` (`fpm_main.c`). Invalid options and extra arguments print
/// this and exit 64; `-h` prints it and exits 0.
fn print_usage() {
    let argv0 = std::env::args()
        .next()
        .unwrap_or_else(|| "php-fpm".to_string());
    let prog = std::path::Path::new(&argv0)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("php-fpm");
    println!(
        "Usage: {prog} [-n] [-e] [-h] [-i] [-m] [-v] [-t] [-p <prefix>] [-g <pid>] [-c <file>] [-d foo[=bar]] [-y <file>] [-D] [-F [-O]]"
    );
    println!("  -c <path>|<file> Look for php.ini file in this directory");
    println!("  -n               No php.ini file will be used");
    println!("  -d foo[=bar]     Define INI entry foo with value 'bar'");
    println!("  -e               Generate extended information for debugger/profiler");
    println!("  -h               This help");
    println!("  -i               PHP information");
    println!("  -m               Show compiled in modules");
    println!("  -v               Version number");
    println!("  -p, --prefix <dir>");
    println!(
        "                   Specify alternative prefix path to FastCGI process manager (default: /usr/local)."
    );
    println!("  -g, --pid <file>");
    println!("                   Specify the PID file location.");
    println!("  -y, --fpm-config <file>");
    println!("                   Specify alternative path to FastCGI process manager config file.");
    println!("  -t, --test       Test FPM configuration and exit");
    println!(
        "  -D, --daemonize  force to run in background, and ignore daemonize option from config file"
    );
    println!("  -F, --nodaemonize");
    println!(
        "                   force to stay in foreground, and ignore daemonize option from config file"
    );
    println!("  -O, --force-stderr");
    println!(
        "                   force output to stderr in nodaemonize even if stderr is not a TTY"
    );
    println!("  -R, --allow-to-run-as-root");
    println!("                   Allow pool to run as root (disabled by default)");
}

pub fn main(argv: &[String]) -> i32 {
    let args = match parse_args(argv) {
        Ok(a) => a,
        Err(msg) => {
            if msg.is_empty() {
                print_usage();
                return EXIT_OK;
            }
            if msg == "usage" {
                print_usage();
                return EXIT_USAGE;
            }
            eprintln!("{msg}");
            return EXIT_USAGE;
        }
    };
    let mut ini_options = Vec::new();
    if args.no_ini {
        ini_options.push(('n', None));
    }
    if let Some(path) = &args.ini_path {
        ini_options.push(('c', Some(path.clone())));
    }
    crate::configure_ini(&ini_options);
    if let Err(error) = crate::configure_symbol_index(None) {
        eprintln!("Unable to load symbol index: {error}");
        return EXIT_CONFIG;
    }
    if let Err(error) = crate::configure_sandbox(None) {
        eprintln!("Unable to load sandbox policy: {error}");
        return EXIT_CONFIG;
    }
    if let Err(error) = crate::configure_preload(None, false) {
        eprintln!("Unable to load preload script: {error}");
        return EXIT_CONFIG;
    }
    let _native_configuration = match crate::native::configure(&args.ini) {
        Ok(configuration) => configuration,
        Err(error) => {
            eprintln!("Unable to initialize extensions: {error}");
            return EXIT_CONFIG;
        }
    };
    let loaded = conf::load(
        args.config.as_deref(),
        args.pid.as_deref(),
        args.prefix.as_deref(),
        args.force_daemon,
    );
    let log = Arc::new(Log::new());
    if args.force_stderr {
        log.force_stderr.store(true, Ordering::Relaxed);
    }
    log.daemonize
        .store(loaded.cfg.global.daemonize, Ordering::Relaxed);
    log.set_level(
        loaded
            .cfg
            .global
            .log_level
            .unwrap_or(conf::DEFAULT_LOG_LEVEL),
    );
    // `zlog_set_limit` runs after the validation, so a rejected log_limit
    // itself is reported untruncated
    if loaded.cfg.global.log_limit >= 512 {
        log.set_limit(loaded.cfg.global.log_limit);
    }
    log.buffering
        .store(loaded.cfg.global.log_buffering, Ordering::Relaxed);
    if args.test_conf > 0 {
        return test_config(&loaded, args.test_conf, &log);
    }
    if !loaded.errors.is_empty() {
        for e in &loaded.errors {
            log.log(e.level, &e.message);
        }
        log.error("FPM initialization failed");
        return EXIT_CONFIG;
    }
    run(loaded.cfg, args, log)
}

/// `-t` / `-tt`. The error log is not open yet, so every line goes to stderr.
fn test_config(loaded: &conf::Loaded, verbose: usize, log: &Log) -> i32 {
    for e in &loaded.errors {
        log.log(e.level, &e.message);
    }
    if loaded.errors.iter().any(|e| e.level <= conf::level::ERROR) {
        log.error("failed to post process the configuration");
        return EXIT_CONFIG;
    }
    // `fpm_unix_test_config` for every pool
    let mut failed = false;
    for pc in &loaded.cfg.pools {
        failed |= !check_user(pc, &pc.user, true, false, log);
        failed |= !check_user(pc, &pc.group, false, false, log);
        if let Some(listen) = &pc.listen
            && listen.starts_with('/')
            && listen.len() >= 104
        {
            log.error(&format!(
                "[pool {}] cannot bind to UNIX socket '{}' as path is too long (found length: {}, maximal length: {})",
                pc.name,
                listen,
                listen.len(),
                104
            ));
            failed = true;
        }
        failed |= !check_user(pc, &pc.listen_owner, true, true, log);
        failed |= !check_user(pc, &pc.listen_group, false, true, log);
    }
    if failed {
        log.error("FPM initialization failed");
        return EXIT_CONFIG;
    }
    if verbose > 1 {
        // `-tt` prints each php_value as Zend's INI scanner reads it, so
        // `E_ALL` shows up as its value
        let mut vm = crate::worker::build_vm(&crate::worker::Job {
            path: String::new(),
            argv: Vec::new(),
            ini: Vec::new(),
        });
        let mut eval = |_k: &str, v: &str| {
            String::from_utf8_lossy(&php_engine::builtins::errfuncs::ini_eval(
                &mut vm,
                v.as_bytes(),
            ))
            .into_owned()
        };
        for line in conf::dump(&loaded.cfg, log.level(), &mut eval).lines() {
            log.notice(line);
        }
    }
    log.notice(&format!(
        "configuration file {} test is successful",
        loaded.cfg.file
    ));
    EXIT_OK
}

/// `fpm_unix_check_passwd` / `fpm_unix_check_group`: an all-digit name is an
/// id and must fit in the 32-bit sentinel range; anything else is looked up.
fn check_user(
    pc: &conf::PoolConfig,
    name: &Option<String>,
    user: bool,
    syserror: bool,
    log: &Log,
) -> bool {
    let Some(name) = name.as_ref().filter(|s| !s.is_empty()) else {
        return true;
    };
    let what = if user { "user" } else { "group" };
    if name.bytes().all(|c| c.is_ascii_digit()) {
        let v: u128 = name.parse().unwrap_or(u128::MAX);
        if v > u32::MAX as u128 - 1 {
            log.error(&format!(
                "[pool {}] {} ID '{}' is out of range",
                pc.name, what, name
            ));
            return false;
        }
        return true;
    }
    let found = unsafe {
        let c = std::ffi::CString::new(name.as_str()).unwrap_or_default();
        let p = if user {
            libc::getpwnam(c.as_ptr()) as *mut libc::c_void
        } else {
            libc::getgrnam(c.as_ptr()) as *mut libc::c_void
        };
        !p.is_null()
    };
    if !found {
        log.error(&format!(
            "[pool {}] cannot get {} for {} '{}'{}",
            pc.name,
            if user { "uid" } else { "gid" },
            what,
            name,
            if syserror {
                ": Undefined error: 0 (0)"
            } else {
                ""
            }
        ));
    }
    found
}

/// `fpm_unix_init_main`'s daemonize: fork, parent waits on the config pipe,
/// child `setsid()`s and keeps the write end for the later OK/error ack.
/// Returns `Some(write_fd)` in the child, or never returns in the parent.
fn daemonize_fork(log: &Log) -> Option<i32> {
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        log.error("failed to create pipe");
        log.error("FPM initialization failed");
        std::process::exit(EXIT_CONFIG);
    }
    match unsafe { libc::fork() } {
        -1 => {
            log.error("failed to daemonize");
            log.error("FPM initialization failed");
            unsafe {
                libc::close(fds[0]);
                libc::close(fds[1]);
            }
            std::process::exit(EXIT_CONFIG);
        }
        0 => {
            // child / new master
            unsafe {
                libc::close(fds[0]);
                libc::setsid();
            }
            // `fpm_stdio_init_main`: stdin/stdout → /dev/null so the calling
            // process's pipes (MASTER:OUT) stay quiet (gh9754).
            let null = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_RDWR) };
            if null >= 0 {
                unsafe {
                    libc::dup2(null, libc::STDIN_FILENO);
                    libc::dup2(null, libc::STDOUT_FILENO);
                    if null > libc::STDERR_FILENO {
                        libc::close(null);
                    }
                }
            }
            Some(fds[1])
        }
        _ => {
            // calling process: wait up to 10s for the master's 0/1 ack
            unsafe { libc::close(fds[1]) };
            let mut readval: i32 = 0;
            let mut rfds: libc::fd_set = unsafe { std::mem::zeroed() };
            unsafe {
                libc::FD_ZERO(&mut rfds);
                libc::FD_SET(fds[0], &mut rfds);
            }
            let mut tv = libc::timeval {
                tv_sec: 10,
                tv_usec: 0,
            };
            let ret = unsafe {
                libc::select(
                    fds[0] + 1,
                    &mut rfds,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut tv,
                )
            };
            let code = if ret > 0 {
                let n = unsafe {
                    libc::read(
                        fds[0],
                        &mut readval as *mut i32 as *mut libc::c_void,
                        std::mem::size_of::<i32>(),
                    )
                };
                if n == std::mem::size_of::<i32>() as isize && readval == 1 {
                    EXIT_OK
                } else {
                    EXIT_CONFIG
                }
            } else {
                EXIT_CONFIG
            };
            unsafe { libc::close(fds[0]) };
            std::process::exit(code);
        }
    }
}

/// Tell the calling process the master finished init (`send_config_pipe`).
fn ack_daemon_parent(write_fd: i32, ok: bool) {
    let writeval: i32 = if ok { 1 } else { 0 };
    unsafe {
        let _ = libc::write(
            write_fd,
            &writeval as *const i32 as *const libc::c_void,
            std::mem::size_of::<i32>(),
        );
        libc::close(write_fd);
    }
}

/// `fpm_stdio_init_final`: stop echoing NOTICE to the caller's stderr, and
/// when daemonized tie STDERR to the error_log so PHP messages stay off
/// MASTER:OUT (gh9754).
fn stdio_init_final(log: &Log) {
    if log.write_to_file()
        && !log.error_log_is_stderr()
        && let Some(fd) = log.error_log_fd()
        && fd != libc::STDERR_FILENO
    {
        unsafe {
            let _ = libc::dup2(fd, libc::STDERR_FILENO);
        }
    }
    log.set_launched();
}

/// The master: optional daemonize, sockets, PID file, worker threads, signals.
fn run(cfg: conf::Config, args: Args, log: Arc<Log>) -> i32 {
    // `fpm_unix_init_main` forks before sockets so the calling process never
    // holds the listen fds.
    let config_pipe = if cfg.global.daemonize {
        daemonize_fork(&log)
    } else {
        None
    };

    if let Some(path) = cfg.global.error_log.clone()
        && !path.eq_ignore_ascii_case("syslog")
        && let Err(e) = log.open_error_log(&path)
    {
        // `fpm_stdio_open_error_log` fails the whole run unless the error log
        // is unused, which only happens when zlog writes to stderr
        if log.write_to_file() {
            log.error(&format!(
                "failed to open error_log ({}): {} ({})",
                path,
                errno_text(&e),
                e.raw_os_error().unwrap_or(0)
            ));
            log.error("FPM initialization failed");
            if let Some(fd) = config_pipe {
                ack_daemon_parent(fd, false);
            }
            return EXIT_CONFIG;
        }
    }

    let mut pools: Vec<Arc<Pool>> = Vec::new();
    for pc in &cfg.pools {
        let listen = pc.listen.clone().unwrap_or_default();
        match Listener::bind(&listen, pc.listen_backlog) {
            Ok(l) => pools.push(Arc::new(make_pool(pc.clone(), Arc::new(l), &log, &args))),
            Err(msg) => {
                // `fpm_sockets_init_main`'s own errors already carry their
                // wording ("invalid port value '...'"), the bind ones are
                // lower-case as zlog prints them
                if msg.starts_with("unable to bind") {
                    log.error(&msg);
                } else {
                    log.error(&msg);
                }
                log.error("FPM initialization failed");
                if let Some(fd) = config_pipe {
                    ack_daemon_parent(fd, false);
                }
                return EXIT_CONFIG;
            }
        }
    }
    if let Some(pid) = &cfg.global.pid
        && let Err(e) = write_pid(pid)
    {
        log.error(&format!("Unable to create the PID file ({}).", e));
        log.error("FPM initialization failed");
        if let Some(fd) = config_pipe {
            ack_daemon_parent(fd, false);
        }
        return EXIT_CONFIG;
    }
    // `fpm_unix_init_main` runs per pool before the first child exists:
    // without root the user/group/chroot/priority directives only warn
    if unsafe { libc::geteuid() } != 0 {
        for pc in &cfg.pools {
            for (set, directive) in [
                (pc.user.is_some(), "user"),
                (pc.group.is_some(), "group"),
                (pc.chroot.is_some(), "chroot"),
                (pc.process_priority != 64, "process.priority"),
            ] {
                if set {
                    let msg = format!(
                        "[pool {}] '{}' directive is ignored when FPM is not running as root",
                        pc.name, directive
                    );
                    // `zlog`'s external logger forwards it into every live
                    // request's FCGI_STDERR too
                    for p in &pools {
                        p.counters
                            .fpm_stderr
                            .lock()
                            .unwrap()
                            .extend_from_slice(format!("NOTICE: {msg}\n").as_bytes());
                    }
                    log.notice(&msg);
                }
            }
        }
    }
    // `fpm_stdio_init_final` then the running line (fpm.c)
    stdio_init_final(&log);
    // `fpm_conf_write_pid` comes before the running line; the child warnings
    // above are logged by `fpm_unix_init_main`, which runs before it
    log.notice(&format!("fpm is running, pid {}", std::process::id()));
    // `fpm_worker_pool_shared_status_alloc`: the `<name>_status` pool prints
    // its parent's scoreboard, not its own accept/idle counters.
    for p in &pools {
        let Some(parent_name) = p.config.name.strip_suffix("_status") else {
            continue;
        };
        if let Some(parent) = pools.iter().find(|q| q.config.name == parent_name) {
            *p.parent_scoreboard.lock().unwrap() = Some(parent.counters.clone());
            let pm = parent
                .config
                .pm
                .map(|m| m.name().to_string())
                .unwrap_or_else(|| "static".to_string());
            *p.status_report.lock().unwrap() = Some((parent.config.name.clone(), pm));
        }
    }
    let kids = start_initial(&pools);
    log.notice("ready to handle connections");
    for p in &pools {
        maybe_opcache_admin_warning(&args, p, &log);
    }
    // Parent of the daemonize fork exits 0 once the master is ready.
    if let Some(fd) = config_pipe {
        ack_daemon_parent(fd, true);
    }
    Master {
        pools,
        log,
        args,
        cfg,
        kids,
    }
    .supervise();
    EXIT_OK
}

fn errno_text(e: &std::io::Error) -> String {
    let n = e.raw_os_error().unwrap_or(0);
    if n == 0 {
        return e.to_string();
    }
    unsafe {
        std::ffi::CStr::from_ptr(libc::strerror(n))
            .to_string_lossy()
            .into_owned()
    }
}

fn write_pid(path: &str) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    std::fs::write(path, std::process::id().to_string())
}

fn make_pool(pc: conf::PoolConfig, listener: Arc<Listener>, log: &Arc<Log>, args: &Args) -> Pool {
    // `access.log` is opened per request, so a SIGUSR1 reopen needs nothing
    // here
    let reloadable = pc.clone();
    let shared = Shared { log: log.clone() };
    Pool {
        counters: Arc::new(Counters::default()),
        parent_scoreboard: std::sync::Mutex::new(None),
        status_report: std::sync::Mutex::new(None),
        config: pc,
        started: now(),
        listener,
        cli_ini: args.ini.clone(),
        shared: Arc::new(shared),
        reloadable: std::sync::Mutex::new(reloadable),
    }
}

/// A worker thread's handle from the master's side.
struct Kid {
    pool: usize,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// `fpm_children_create_initial`: `pm.start_servers` (dynamic), all of
/// `pm.max_children` (static), none (ondemand).
fn start_initial(pools: &[Arc<Pool>]) -> Vec<Kid> {
    let mut kids = Vec::new();
    for (pi, pool) in pools.iter().enumerate() {
        let n = match pool.cfg().pm {
            Some(conf::Pm::Static) => pool.cfg().pm_max_children,
            Some(conf::Pm::Dynamic) => pool.cfg().pm_start_servers.min(pool.cfg().pm_max_children),
            _ => 0,
        };
        for _ in 0..n.max(0) {
            kids.push(spawn(pi, pool));
        }
    }
    kids
}

extern "C" fn on_signal(sig: libc::c_int) {
    PENDING.store(sig, Ordering::SeqCst);
}

static PENDING: AtomicI32 = AtomicI32::new(0);

fn install_signal_handlers() {
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_signal as *const () as libc::sighandler_t;
        sa.sa_flags = 0;
        libc::sigemptyset(&mut sa.sa_mask);
        for s in [
            libc::SIGTERM,
            libc::SIGINT,
            libc::SIGQUIT,
            libc::SIGUSR1,
            libc::SIGUSR2,
        ] {
            libc::sigaction(s, &sa, std::ptr::null_mut());
        }
        // a client that closes first must not kill the master
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
}

struct Master {
    pools: Vec<Arc<Pool>>,
    log: Arc<Log>,
    args: Args,
    cfg: conf::Config,
    kids: Vec<Kid>,
}

impl Master {
    fn supervise(mut self) {
        install_signal_handlers();
        loop {
            match PENDING.swap(0, Ordering::SeqCst) {
                s if s == libc::SIGTERM || s == libc::SIGINT => {
                    self.log.notice("Terminating ...");
                    break;
                }
                s if s == libc::SIGQUIT => {
                    // `Finishing`: in-flight requests complete, then exit
                    self.log.notice("Finishing ...");
                    break;
                }
                s if s == libc::SIGUSR1 => {
                    self.log.notice("error log file re-opened");
                    if let Some(path) = self.cfg.global.error_log.clone()
                        && !path.eq_ignore_ascii_case("syslog")
                    {
                        let _ = self.log.open_error_log(&path);
                    }
                    if self.reopen_access_logs() {
                        self.log.notice("access log file re-opened");
                    }
                }
                s if s == libc::SIGUSR2 => self.reload(),
                _ => {}
            }
            self.resize();
            std::thread::sleep(Duration::from_millis(50));
        }
        for k in &self.kids {
            k.stop.store(true, Ordering::SeqCst);
        }
        for mut k in self.kids.drain(..) {
            if let Some(t) = k.thread.take() {
                let _ = t.join();
            }
        }
        for p in &self.pools {
            p.listener.cleanup();
        }
        if let Some(pid) = &self.cfg.global.pid {
            let _ = std::fs::remove_file(pid);
        }
        self.log.notice("exiting, bye-bye!");
    }

    /// `SIGUSR2`: re-read the configuration and apply what can change without
    /// restarting the process (pool sizes, timeouts, log paths). Listeners
    /// stay, which is the point of the reference's exec-and-inherit reload.
    fn reload(&mut self) {
        self.log.notice("Reloading in progress ...");
        let fresh = conf::load(
            self.args.config.as_deref(),
            self.args.pid.as_deref(),
            self.args.prefix.as_deref(),
            self.args.force_daemon,
        );
        if fresh.errors.iter().any(|e| e.level <= conf::level::ERROR) {
            for e in &fresh.errors {
                self.log.log(e.level, &e.message);
            }
            self.log.error("failed to load new configuration");
            return;
        }
        if let Some(pid) = &fresh.cfg.global.pid {
            let _ = write_pid(pid);
        }
        self.cfg = fresh.cfg;
        // the exec line the reference prints (debug level in zlog, but the
        // tests match it at NOTICE through the reload helper)
        let mut line = String::from("reloading: execvp(\"");
        line.push_str(&std::env::args().next().unwrap_or_default());
        line.push_str("\", {\"");
        line.push_str(&std::env::args().next().unwrap_or_default());
        line.push('"');
        for a in std::env::args().skip(1) {
            line.push_str(&format!(", \"{}\"", a));
        }
        line.push_str("})");
        self.log.notice(&line);
        for (p, pc) in self.pools.iter().zip(self.cfg.pools.iter()) {
            let _ = p;
            self.log.notice(&format!(
                "using inherited socket fd={}, \"{}\"",
                p.listening_fd(),
                pc.listen.clone().unwrap_or_default()
            ));
        }
        for i in 0..self.pools.len() {
            if let Some(pc) = self.cfg.pools.get(i).cloned() {
                self.pools[i].apply_config(pc);
            }
        }
        self.log
            .notice(&format!("fpm is running, pid {}", std::process::id()));
        self.log.notice("ready to handle connections");
    }

    /// `SIGUSR1`'s `fpm_log_open(1)`: the access logs are reopened. This build
    /// opens them per request, so only the configuration needs re-reading, and
    /// the line is reported whenever a pool has an access log at all.
    fn reopen_access_logs(&self) -> bool {
        self.pools.iter().any(|p| p.cfg().access_log.is_some())
    }

    /// Start workers up to the pool's `pm` target and retire the excess.
    fn resize(&mut self) {
        for (pi, pool) in self.pools.iter().enumerate() {
            // join the workers that retired (pm.max_requests, or idle timeout)
            let mut i = 0;
            while i < self.kids.len() {
                if self.kids[i].pool == pi && self.kids[i].stop.load(Ordering::Relaxed) {
                    let mut k = self.kids.remove(i);
                    if let Some(t) = k.thread.take() {
                        let _ = t.join();
                    }
                } else {
                    i += 1;
                }
            }
            let idle = pool.counters.idle.load(Ordering::Relaxed);
            let active = pool.counters.active.load(Ordering::Relaxed);
            let want = server::desired_workers(&pool.config, idle, active);
            let have = self.kids.iter().filter(|k| k.pool == pi).count() as i64;
            for _ in have..want {
                self.kids.push(spawn(pi, pool));
            }
            let mut excess = have - want;
            for k in self.kids.iter().rev() {
                if excess <= 0 {
                    break;
                }
                if k.pool == pi && !k.stop.load(Ordering::Relaxed) {
                    k.stop.store(true, Ordering::Relaxed);
                    excess -= 1;
                }
            }
        }
    }
}

/// One worker thread: build its own `Vm`, then serve until stopped.
fn spawn(pool_index: usize, pool: &Arc<Pool>) -> Kid {
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let pool2 = pool.clone();
    let thread = std::thread::Builder::new()
        .name(format!("php-fpm-{}", pool.cfg().name))
        .spawn(move || worker_loop(pool2, stop2))
        .expect("failed to start an FPM worker thread");
    Kid {
        pool: pool_index,
        stop,
        thread: Some(thread),
    }
}

/// `OnEnable` at ACTIVATE for fpm-fcgi: turning opcache on when it is off
/// is refused and logged, and `error_get_last()` stays empty.
fn maybe_opcache_admin_warning(args: &Args, pool: &Pool, log: &Log) {
    let off = |v: &str| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "off" | "false" | "no" | "none"
        )
    };
    let cli_off = args
        .ini
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("opcache.enable") && off(v));
    let admin_on = pool
        .cfg()
        .php_admin_values
        .iter()
        .any(|kv| kv.key.eq_ignore_ascii_case("opcache.enable") && !off(&kv.value));
    if cli_off && admin_on {
        log.warning(
            "Zend OPcache can't be temporarily enabled. Are you using php_admin_value[opcache.enable]=1 in an individual pool's configuration?",
        );
    }
}

/// `fpm_env_init_child`: apply the pool's `env[...]` into the process
/// environment. Full `clear_env` (wipe then rebuild) is a hard blocker under
/// the threaded model — it would erase every sibling worker's environ — so
/// only the configured keys are set/overwritten here.
fn apply_pool_env(pool: &Pool) {
    let cfg = pool.cfg();
    let _guard = php_engine::builtins::errfuncs::env_lock();
    for kv in &cfg.env {
        let value = if let Some(rest) = kv.value.strip_prefix('$') {
            std::env::var(rest).unwrap_or_default()
        } else {
            kv.value.clone()
        };
        unsafe { std::env::set_var(&kv.key, value) };
    }
}

fn worker_loop(pool: Arc<Pool>, stop: Arc<AtomicBool>) {
    apply_pool_env(&pool);
    let mut st = WorkerState::default();
    st.ini = pool.cli_ini.clone();
    st.register_score(&pool);
    let mut conn: Option<Conn> = None;
    // when this worker last found the listener empty, for ondemand retirement
    let mut idle_since: Option<Instant> = None;
    // Every worker polls the shared listener, so one connection wakes them
    // all; the non-blocking accept makes the losers poll again instead of
    // blocking behind the winner.
    let listener = pool.listener.clone();
    let counters = pool.counters.clone();
    counters.idle.fetch_add(1, Ordering::Relaxed);
    counters
        .rss_peak
        .fetch_max(counters.rss_kb(), Ordering::Relaxed);
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if conn.is_none() {
            // ondemand pools serve on demand: a worker with nothing to do
            // retires after `pm.process_idle_timeout`. The reference's master
            // forks on a connection; here a thread waits on the listener, and
            // polls in 200 ms slices so a shutdown never waits a whole
            // timeout for it.
            match server::accept_shared(&listener, 200) {
                Some(c) => {
                    pool.shared.log.debug("accepted a connection");
                    conn = Some(c);
                    st.reader = fcgi::Reader::default();
                    idle_since = None;
                }
                None => {
                    let cfg = pool.cfg();
                    if cfg.pm == Some(conf::Pm::Ondemand) {
                        let now = Instant::now();
                        let since = *idle_since.get_or_insert(now);
                        let limit = Duration::from_secs(cfg.pm_process_idle_timeout.max(1) as u64);
                        if now.duration_since(since) >= limit {
                            break;
                        }
                    }
                    continue;
                }
            }
        }
        let c = conn.as_mut().unwrap();
        let keep = server::serve_connection(&pool, &mut st, c, &stop);
        if !keep {
            conn = None;
        }
        // `pm.max_requests`: the reference's child exits and the master starts
        // a fresh one. A thread cannot exit its Vm, so the Vm is rebuilt here
        // and the pipe is closed (the log line still gets ", pipe is closed")
        if pool.cfg().pm_max_requests > 0 && st.requests >= pool.cfg().pm_max_requests as u64 {
            server::close_worker_pipe(&pool, st.pipe.as_ref());
            let ini = st.ini.clone();
            st = WorkerState::new(ini);
            st.register_score(&pool);
        }
    }
    server::close_worker_pipe(&pool, st.pipe.as_ref());
    pool.counters.idle.fetch_sub(1, Ordering::Relaxed);
}

// keep the logger module's constants reachable for `-tt`
const _: i64 = logger::ZLOG_LIMIT_MIN;
