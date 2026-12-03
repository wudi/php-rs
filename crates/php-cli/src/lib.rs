//! The pieces of the `php-rs` front end that tests link against.

pub mod bundle;
pub mod cli;
pub mod direct;
pub mod fpm;
pub mod index;
pub mod mime_types;
pub mod native;
pub mod serve;
pub mod server;
pub mod tasks;
pub mod worker;

pub fn version_banner(sapi: &str) -> String {
    format!(
        "php-rs {} ({sapi})\nPHP compatibility target {}\nRust compiler {}\nBuild time {}\nGit commit {}\n",
        env!("CARGO_PKG_VERSION"),
        php_engine::builtins::constants::PHP_VERSION,
        env!("PHPRS_RUSTC_VERSION"),
        env!("PHPRS_BUILD_TIME"),
        env!("PHPRS_GIT_COMMIT"),
    )
}

// Selected once by the CLI, shared read-only by worker VMs.
static INI_FILES: std::sync::OnceLock<(Option<std::path::PathBuf>, Vec<std::path::PathBuf>)> =
    std::sync::OnceLock::new();

// Process-wide native binary symbol index (`.phprs-idx`), shared across all VMs/workers
// and atomically swappable on zero-downtime `SIGHUP` hot reload.
static SYMBOL_INDEX_PATH: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
static SYMBOL_INDEX: std::sync::RwLock<
    Option<std::sync::Arc<php_engine::symbol_index::SymbolIndex>>,
> = std::sync::RwLock::new(None);

// Monotonic hot-reload generation counter bumped on `SIGHUP` / `reload_runtime()`.
static RELOAD_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

// Process-wide package capability sandbox policy, shared across all VMs/workers.
static SANDBOX_POLICY: std::sync::OnceLock<std::sync::Arc<php_engine::sandbox::SandboxPolicy>> =
    std::sync::OnceLock::new();

// Process-wide cross-worker native shared memory store (`phprs_shared_*`).
static SHARED_STORE: std::sync::OnceLock<std::sync::Arc<php_engine::shared_store::SharedStore>> =
    std::sync::OnceLock::new();

// Process-wide Tokio async HTTP/1.1 Keep-Alive client pool (`phprs_http_*`).
static HTTP_POOL: std::sync::OnceLock<std::sync::Arc<php_engine::http_pool::HttpPool>> =
    std::sync::OnceLock::new();

// Process-wide asynchronous background PHP task queue (`phprs_task_*`).
static TASK_QUEUE: std::sync::OnceLock<std::sync::Arc<php_engine::task_queue::TaskQueue>> =
    std::sync::OnceLock::new();

// Process-wide persistent PDO pool telemetry & management builtins (`phprs_pdo_pool_*`).
static PDO_POOL_ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// Process-wide JIT override from CLI (`--no-jit`, `--jit-stats`).
static JIT_DISABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static JIT_STATS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// Process-wide Super Preload script path and diagnostic stats.
static PRELOAD_SCRIPT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
static PRELOAD_STATS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static PRELOAD_HYDRATE_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PRELOAD_HYDRATE_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

thread_local! {
    static THREAD_PRELOAD: std::cell::RefCell<
        Option<(u64, &'static str, std::rc::Rc<php_engine::preload::PreloadSnapshot>)>,
    > = const { std::cell::RefCell::new(None) };
}

pub fn configure_preload(explicit: Option<&str>, stats: bool) -> Result<(), String> {
    if stats
        || std::env::var("PHPRS_PRELOAD_STATS")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        PRELOAD_STATS.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    let path = match explicit {
        Some(p) if !p.is_empty() => p.to_string(),
        _ => match std::env::var("PHPRS_PRELOAD") {
            Ok(p) if !p.is_empty() => p,
            _ => return Ok(()),
        },
    };
    let canonical = std::fs::canonicalize(&path)
        .map_err(|e| format!("failed to open preload script '{path}': {e}"))?;
    if !canonical.is_file() {
        return Err(format!("preload script '{path}' is not a regular file"));
    }
    let _ = PRELOAD_SCRIPT.set(canonical);
    Ok(())
}

pub fn preload_stats_enabled() -> bool {
    PRELOAD_STATS.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn preload_hydrate_summary() -> (u64, u64) {
    (
        PRELOAD_HYDRATE_COUNT.load(std::sync::atomic::Ordering::Relaxed),
        PRELOAD_HYDRATE_US.load(std::sync::atomic::Ordering::Relaxed),
    )
}

/// Clear this thread's cached preload snapshot (primarily for test harnesses).
pub fn clear_thread_preload() {
    THREAD_PRELOAD.with(|cell| {
        cell.borrow_mut().take();
    });
}

/// Current process-wide hot-reload generation (starts at 0, bumped on `SIGHUP`).
pub fn reload_generation() -> u64 {
    RELOAD_GENERATION.load(std::sync::atomic::Ordering::Acquire)
}

/// Atomically reload runtime artifacts (`.phprs-idx` symbol index, engine AST /
/// bytecode caches, and worker-local Super Preload snapshots on next request)
/// without dropping in-flight connections or requests.
///
/// Fail-safe: if a configured `.phprs-idx` file cannot be opened or validated,
/// the previous symbol index stays live and an error is returned without
/// bumping the generation.
pub fn reload_runtime() -> Result<u64, String> {
    if let Some(path) = SYMBOL_INDEX_PATH.get() {
        let fresh = php_engine::symbol_index::SymbolIndex::open(path)
            .map_err(|e| format!("failed to reload symbol index '{}': {e}", path.display()))?;
        let mut guard = SYMBOL_INDEX.write().unwrap_or_else(|e| e.into_inner());
        *guard = Some(fresh);
    }
    php_engine::clear_code_caches();
    #[cfg(feature = "jit")]
    php_engine::jit::clear_process_jit_cache();
    let next = RELOAD_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    Ok(next)
}

/// Ensure this thread has a captured `PreloadSnapshot` for `sapi` matching the
/// current hot-reload generation.
///
/// MUST be called BEFORE constructing the request's `Vm` so the bootstrap `Vm`
/// runs on an empty thread-local class arena (`CLASSES`), then resets thread
/// state cleanly before the request's `Vm` starts.
pub(crate) fn prepare_preload(
    sapi: &'static str,
) -> Result<Option<std::rc::Rc<php_engine::preload::PreloadSnapshot>>, String> {
    let cur_gen = reload_generation();
    let Some(path) = PRELOAD_SCRIPT.get() else {
        return Ok(None);
    };
    let prev = THREAD_PRELOAD.with(|cell| {
        cell.borrow()
            .as_ref()
            .filter(|(_, cached_sapi, _)| *cached_sapi == sapi)
            .map(|(generation, _, snap)| (*generation, snap.clone()))
    });
    if let Some((generation, snap)) = &prev {
        if *generation == cur_gen {
            return Ok(Some(snap.clone()));
        }
    }

    let path_str = path.to_string_lossy().into_owned();
    let capture_res = {
        let mut boot = php_engine::Vm::with_extensions(sapi, native::registry())
            .expect("validated startup extension registry");
        load_ini(&mut boot);
        load_symbol_index(&mut boot);
        load_sandbox(&mut boot);
        load_shared_store(&mut boot);
        load_http_pool(&mut boot);
        load_task_queue(&mut boot);
        load_pdo_pool(&mut boot);
        apply_jit_config(&mut boot);
        php_engine::builtins::errfuncs::startup_ini_finish(&mut boot);
        boot.capture_output();
        php_engine::Vm::capture_stderr();
        boot.capture_preload_from_file(&path_str)
    };
    // Drop the bootstrap VM's arena/object state before the request VM starts.
    php_engine::reset_thread_state();
    php_engine::mem::reset_request();

    let snap = match capture_res {
        Ok(snap) => snap,
        Err(err) => {
            if let Some((_, old_snap)) = prev {
                eprintln!(
                    "[php-rs preload] reload gen={cur_gen} failed ({err}); keeping previous snapshot"
                );
                THREAD_PRELOAD.with(|cell| {
                    *cell.borrow_mut() = Some((cur_gen, sapi, old_snap.clone()));
                });
                return Ok(Some(old_snap));
            }
            return Err(err);
        }
    };
    if preload_stats_enabled() {
        let st = snap.stats();
        eprintln!(
            "[php-rs preload] captured (gen={cur_gen}) {} classes (+{} builtin, {} aliases), {} funcs, {} consts, {} files in {:.2}ms ({})",
            st.classes,
            st.builtin_classes,
            st.class_aliases,
            st.functions,
            st.constants,
            st.included_files,
            st.capture_us as f64 / 1000.0,
            st.script_path
        );
    }
    let rc = {
        let _metadata = php_engine::mem::pause();
        std::rc::Rc::new(snap)
    };
    THREAD_PRELOAD.with(|cell| {
        *cell.borrow_mut() = Some((cur_gen, sapi, rc.clone()));
    });
    Ok(Some(rc))
}

/// Apply the result of `prepare_preload` to a freshly built request `Vm`.
pub(crate) fn apply_preload(
    vm: &mut php_engine::Vm,
    prepared: Result<Option<std::rc::Rc<php_engine::preload::PreloadSnapshot>>, String>,
) {
    match prepared {
        Ok(Some(snap)) => match vm.hydrate_preload_snapshot(&snap) {
            Ok(us) => {
                let n =
                    PRELOAD_HYDRATE_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                PRELOAD_HYDRATE_US.fetch_add(us, std::sync::atomic::Ordering::Relaxed);
                if preload_stats_enabled() && n == 1 {
                    let st = snap.stats();
                    eprintln!(
                        "[php-rs preload] hydrated {} classes, {} funcs, {} consts in {}us",
                        st.classes, st.functions, st.constants, us
                    );
                }
            }
            Err(err) => {
                vm.stderr_write(format!("PHP Fatal error: {err}\n").as_bytes());
                vm.bailout = true;
                vm.exit_status = 255;
            }
        },
        Ok(None) => {}
        Err(err) => {
            vm.stderr_write(format!("PHP Fatal error: {err}\n").as_bytes());
            vm.bailout = true;
            vm.exit_status = 255;
        }
    }
}

pub fn configure_jit(no_jit: bool, jit_stats: bool) {
    if no_jit {
        JIT_DISABLED.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if jit_stats {
        JIT_STATS.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

pub(crate) fn apply_jit_config(vm: &mut php_engine::Vm) {
    #[cfg(feature = "jit")]
    {
        if JIT_DISABLED.load(std::sync::atomic::Ordering::Relaxed) {
            vm.jit_enabled = false;
        }
        if JIT_STATS.load(std::sync::atomic::Ordering::Relaxed) {
            vm.jit_print_stats = true;
        }
    }
    #[cfg(not(feature = "jit"))]
    {
        let _ = vm;
    }
}

pub fn configure_sandbox(explicit: Option<&str>) -> Result<(), String> {
    let path = match explicit {
        Some(p) if !p.is_empty() => p.to_string(),
        _ => match std::env::var("PHPRS_SANDBOX_POLICY") {
            Ok(p) if !p.is_empty() => p,
            _ => return Ok(()),
        },
    };
    let policy = php_engine::sandbox::SandboxPolicy::from_file(std::path::Path::new(&path))?;
    let _ = SANDBOX_POLICY.set(std::sync::Arc::new(policy));
    Ok(())
}

pub(crate) fn load_sandbox(vm: &mut php_engine::Vm) {
    if let Some(policy) = SANDBOX_POLICY.get() {
        vm.set_sandbox(policy.clone());
    }
}

pub fn configure_shared_store(enabled: bool, max_mb: Option<usize>) -> Result<(), String> {
    let env_enabled = std::env::var("PHPRS_SHARED_STORE")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let env_mb = match std::env::var("PHPRS_SHARED_STORE_MB") {
        Ok(raw) if !raw.is_empty() => {
            let mb: usize = raw
                .parse()
                .map_err(|_| format!("invalid PHPRS_SHARED_STORE_MB value: '{raw}'"))?;
            Some(mb)
        }
        _ => None,
    };
    let effective_mb = max_mb.or(env_mb);
    if !enabled && !env_enabled && effective_mb.is_none() {
        return Ok(());
    }
    let mb = effective_mb.unwrap_or(64);
    if mb == 0 {
        return Err("shared store memory limit (--shared-store-mb) must be >= 1 MiB".to_string());
    }
    let cfg = php_engine::shared_store::SharedStoreConfig {
        max_bytes: mb.saturating_mul(1024 * 1024),
        ..Default::default()
    };
    let _ = SHARED_STORE.set(std::sync::Arc::new(
        php_engine::shared_store::SharedStore::new(cfg),
    ));
    Ok(())
}

pub fn shared_store() -> Option<std::sync::Arc<php_engine::shared_store::SharedStore>> {
    SHARED_STORE.get().cloned()
}

pub(crate) fn load_shared_store(vm: &mut php_engine::Vm) {
    if let Some(store) = SHARED_STORE.get() {
        vm.set_shared_store(store.clone());
    }
}

pub fn configure_http_pool(enabled: bool) {
    let env_enabled = std::env::var("PHPRS_HTTP_POOL")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    if !enabled && !env_enabled {
        return;
    }
    let _ = HTTP_POOL.set(std::sync::Arc::new(
        php_engine::http_pool::HttpPool::with_default_config(),
    ));
}

pub fn http_pool() -> Option<std::sync::Arc<php_engine::http_pool::HttpPool>> {
    HTTP_POOL.get().cloned()
}

pub(crate) fn load_http_pool(vm: &mut php_engine::Vm) {
    if let Some(pool) = HTTP_POOL.get() {
        vm.set_http_pool(pool.clone());
    }
}

pub fn configure_task_queue(
    enabled: bool,
    workers: Option<usize>,
) -> Result<Option<(std::sync::Arc<php_engine::task_queue::TaskQueue>, usize)>, String> {
    let env_enabled = std::env::var("PHPRS_TASKS")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let env_workers = match std::env::var("PHPRS_TASK_WORKERS") {
        Ok(raw) if !raw.is_empty() => {
            let n: usize = raw
                .parse()
                .map_err(|_| format!("invalid PHPRS_TASK_WORKERS value: '{raw}'"))?;
            Some(n)
        }
        _ => None,
    };
    let effective_workers = workers.or(env_workers);
    if !enabled && !env_enabled && effective_workers.is_none() {
        return Ok(None);
    }
    let n = effective_workers.unwrap_or(2);
    if n == 0 {
        return Ok(None);
    }
    let cfg = php_engine::task_queue::TaskQueueConfig {
        workers: n,
        ..Default::default()
    };
    let queue = std::sync::Arc::new(php_engine::task_queue::TaskQueue::new(cfg));
    let _ = TASK_QUEUE.set(queue.clone());
    Ok(Some((TASK_QUEUE.get().cloned().unwrap_or(queue), n)))
}

pub fn task_queue() -> Option<std::sync::Arc<php_engine::task_queue::TaskQueue>> {
    TASK_QUEUE.get().cloned()
}

pub(crate) fn load_task_queue(vm: &mut php_engine::Vm) {
    if let Some(queue) = TASK_QUEUE.get() {
        vm.set_task_queue(queue.clone());
    }
}

pub fn configure_pdo_pool(enabled: bool, cfg: Option<php_engine::pdo_pool::PdoPoolConfig>) {
    let env_enabled = std::env::var("PHPRS_PDO_POOL")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    if enabled || env_enabled || cfg.is_some() {
        PDO_POOL_ENABLED.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(c) = cfg {
            php_engine::pdo_pool::configure(c);
        }
    }
}

pub fn pdo_pool_enabled() -> bool {
    PDO_POOL_ENABLED.load(std::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn load_pdo_pool(vm: &mut php_engine::Vm) {
    if pdo_pool_enabled() {
        vm.set_pdo_pool_enabled(true);
    }
}

pub fn configure_symbol_index(explicit: Option<&str>) -> Result<(), String> {
    let path = match explicit {
        Some(p) if !p.is_empty() => p.to_string(),
        _ => match std::env::var("PHPRS_SYMBOL_INDEX") {
            Ok(p) if !p.is_empty() => p,
            _ => return Ok(()),
        },
    };
    let pb = std::path::PathBuf::from(&path);
    let index = php_engine::symbol_index::SymbolIndex::open(&pb)
        .map_err(|e| format!("failed to load symbol index '{path}': {e}"))?;
    let _ = SYMBOL_INDEX_PATH.set(pb);
    let mut guard = SYMBOL_INDEX.write().unwrap_or_else(|e| e.into_inner());
    *guard = Some(index);
    Ok(())
}

pub(crate) fn load_symbol_index(vm: &mut php_engine::Vm) {
    let guard = SYMBOL_INDEX.read().unwrap_or_else(|e| e.into_inner());
    if let Some(index) = guard.as_ref() {
        vm.set_symbol_index(index.clone());
    }
}

pub fn configure_ini(seq: &[(char, Option<String>)]) {
    use std::path::PathBuf;
    // `-n` skips the default search and the scan directory, but an explicit
    // `-c` is still loaded (`php_ini.c`: ignore OR path override).
    let ignore = seq.iter().any(|(c, _)| *c == 'n');
    let mut loaded = None;
    let mut scanned = Vec::new();
    let requested = seq
        .iter()
        .rev()
        .find(|(c, _)| *c == 'c')
        .and_then(|(_, v)| v.clone())
        .or_else(|| (!ignore).then(|| std::env::var("PHPRC").ok()).flatten());
    if let Some(path) = requested {
        let mut path = PathBuf::from(path);
        // `expand_filepath` fails when the path does not fit in
        // `MAXPATHLEN - 1`, including `cwd + relative` (GH-24139). The
        // kernel would still open a `./`-heavy path, so reject it here.
        if !ini_path_exceeds_maxpathlen(&path) {
            if path.is_dir() {
                path.push("php.ini");
            }
            loaded = path.canonicalize().ok().filter(|p| p.is_file());
        }
    }
    if !ignore {
        if let Some(dirs) = std::env::var_os("PHP_INI_SCAN_DIR") {
            for dir in std::env::split_paths(&dirs).filter(|d| !d.as_os_str().is_empty()) {
                if let Ok(entries) = std::fs::read_dir(dir) {
                    let mut paths: Vec<_> = entries
                        .filter_map(Result::ok)
                        .map(|e| e.path())
                        .filter(|p| p.extension().is_some_and(|s| s == "ini") && p.is_file())
                        .collect();
                    paths.sort();
                    scanned.extend(paths);
                }
            }
        }
    }
    let _ = INI_FILES.set((loaded, scanned));
}

/// `virtual_cwd_realpath` returns failure when `path_length >= MAXPATHLEN - 1`,
/// and a relative path is measured as `cwd + '/' + path`.
fn ini_path_exceeds_maxpathlen(path: &std::path::Path) -> bool {
    const MAXPATHLEN: usize = 1024;
    let len = path.as_os_str().len();
    if path.is_absolute() {
        return len >= MAXPATHLEN - 1;
    }
    let cwd_len = std::env::current_dir()
        .map(|p| p.as_os_str().len())
        .unwrap_or(0);
    len + cwd_len + 1 >= MAXPATHLEN - 1
}

pub(crate) fn load_ini(vm: &mut php_engine::Vm) {
    use php_engine::{
        array::Key,
        zval::{ZStr, Zval},
    };
    let Some((loaded, scanned)) = INI_FILES.get() else {
        return;
    };
    for path in loaded.iter().chain(scanned) {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let name = path.to_string_lossy();
        if let Some(entries) = php_engine::builtins::ini::parse_sapi(vm, &bytes, Some(&name)) {
            for (key, value) in entries.iter() {
                if let (Key::Str(k), Zval::Str(v)) = (&*key, &*value) {
                    php_engine::builtins::errfuncs::startup_ini_parsed(
                        vm,
                        &k.to_string_lossy(),
                        &v.to_string_lossy(),
                    );
                }
            }
        }
    }
    vm.ini_loaded_file = loaded
        .as_ref()
        .map(|p| ZStr::from(p.to_string_lossy().as_ref()));
    if !scanned.is_empty() {
        let names: Vec<_> = scanned.iter().map(|p| p.to_string_lossy()).collect();
        vm.ini_scanned_files = Some(ZStr::from(format!("{}\n", names.join(",\n"))));
    }
}

/// The VM every execution path starts from.
pub fn build_vm(ini: &[(String, String)]) -> php_engine::Vm<'static> {
    let preload = prepare_preload("cli");
    let mut vm = php_engine::Vm::with_extensions("cli", native::registry())
        .expect("validated startup extension registry");
    load_ini(&mut vm);
    load_symbol_index(&mut vm);
    load_sandbox(&mut vm);
    load_shared_store(&mut vm);
    load_http_pool(&mut vm);
    load_task_queue(&mut vm);
    load_pdo_pool(&mut vm);
    apply_jit_config(&mut vm);
    // Zend applies ini values in registration order, not in `-d` order:
    // max_memory_limit is registered just before memory_limit and caps it,
    // and the mbstring handlers run before internal_encoding
    let rank = |k: &str| match k.trim() {
        "max_memory_limit" => 0,
        // core's handlers run before mbstring's, so error_reporting is
        // already in effect when they warn
        "error_reporting" => 1,
        "mbstring.detect_order" | "mbstring.http_input" | "mbstring.http_output" => 2,
        "mbstring.internal_encoding" => 4,
        _ => 3,
    };
    let mut ordered: Vec<&(String, String)> = ini.iter().collect();
    // ext/session's handlers run in registration order, which decides the
    // order of its deprecations
    ordered.sort_by_key(|(k, _)| {
        (
            rank(k),
            php_engine::builtins::session::ini_rank(k.trim()).unwrap_or(0),
        )
    });
    for (k, v) in ordered {
        php_engine::builtins::errfuncs::startup_ini(&mut vm, k, v);
    }
    php_engine::builtins::errfuncs::startup_ini_finish(&mut vm);
    apply_preload(&mut vm, preload);
    vm
}
