//! Zend OPcache extension (`ext/opcache`).
//!
//! Provides the `opcache_*` API functions, INI validation/logging, blacklist
//! matching, shared-memory script metadata tracking, and disk file-cache
//! persistence backed by [`crate::compiled_cache`].

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::array::{Key, ZArray};
use crate::builtins::{CallArgs, arg};
use crate::compiled_cache::CompiledEntry;
use crate::vm::Vm;
use crate::vm::ops::truthy as bool_val;
use crate::zval::{ZStr, Zval};

/// Functions exported by the `Zend OPcache` module.
pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("Zend OPcache", "opcache_reset" => opcache_reset() -> bool),
    php_function!("Zend OPcache", "opcache_get_status" => opcache_get_status(
        php_param!(include_scripts: bool = php_default!(true))
    ) -> (array|false)),
    php_function!("Zend OPcache", "opcache_compile_file" => opcache_compile_file(
        php_param!(filename: string)
    ) -> bool),
    php_function!("Zend OPcache", "opcache_invalidate" => opcache_invalidate(
        php_param!(filename: string),
        php_param!(force: bool = php_default!(false))
    ) -> bool),
    php_function!("Zend OPcache", "opcache_jit_blacklist" => opcache_jit_blacklist(
        php_param!(closure: [crate::types::TypeDecl::with_class(ZStr::from("Closure"))])
    ) -> void),
    php_function!("Zend OPcache", "opcache_get_configuration" => opcache_get_configuration() -> (array|false)),
    php_function!("Zend OPcache", "opcache_is_script_cached" => opcache_is_script_cached(
        php_param!(filename: string)
    ) -> bool),
    php_function!("Zend OPcache", "opcache_is_script_cached_in_file_cache" => opcache_is_script_cached_in_file_cache(
        php_param!(filename: string)
    ) -> bool),
];

/// Magic prefix for `php-rs` OPcache file-cache `.bin` files.
const FILE_CACHE_MAGIC: &[u8; 8] = b"PHPRSOP1";

/// Per-VM OPcache runtime configuration resolved at startup.
#[derive(Clone, Debug)]
pub struct OpcacheVmState {
    pub started: bool,
    pub enabled: bool,
    pub memory_consumption: i64,
    pub interned_strings_buffer: i64,
    pub max_accelerated_files: i64,
    pub max_wasted_percentage: f64,
    pub log_verbosity_level: i64,
    pub file_cache_only: bool,
    pub jit_disabled_at_startup: bool,
    pub blacklist: Vec<Vec<u8>>,
    pub cached_this_request: Vec<Vec<u8>>,
    pub preload_pending_classes: Vec<crate::compile::ClassDeclRef>,
    pub preload_anon_classes: Vec<crate::compile::ClassDeclRef>,
    pub preload_linking: bool,
    pub preload_link_error: Option<(String, ZStr, u32)>,
    pub preloaded_functions: HashMap<Vec<u8>, (ZStr, u32)>,
    pub preloaded_classes: HashMap<Vec<u8>, (ZStr, u32)>,
}

impl Default for OpcacheVmState {
    fn default() -> Self {
        Self {
            started: false,
            enabled: false,
            memory_consumption: 128 * 1024 * 1024,
            interned_strings_buffer: 8,
            max_accelerated_files: 10000,
            max_wasted_percentage: 0.05,
            log_verbosity_level: 1,
            file_cache_only: false,
            jit_disabled_at_startup: true,
            blacklist: Vec::new(),
            cached_this_request: Vec::new(),
            preload_pending_classes: Vec::new(),
            preload_anon_classes: Vec::new(),
            preload_linking: false,
            preload_link_error: None,
            preloaded_functions: HashMap::new(),
            preloaded_classes: HashMap::new(),
        }
    }
}

#[derive(Clone)]
struct ScriptMeta {
    full_path: Vec<u8>,
    hits: u64,
    memory_consumption: u64,
    last_used_timestamp: i64,
    timestamp: i64,
    invalidated: bool,
    /// Cached compiled template (used when `validate_timestamps=0` so deleted
    /// files remain executable until `opcache_invalidate()` is called).
    entry: Option<Arc<CompiledEntry>>,
}

#[derive(Default)]
struct LocalOpcacheStore {
    scripts: HashMap<Vec<u8>, ScriptMeta>,
    /// Symlink / alias path -> canonical target path.
    aliases: HashMap<Vec<u8>, Vec<u8>>,
    manual_restarts: u64,
    restart_pending: bool,
    start_time: i64,
    last_restart_time: i64,
    hits: u64,
    misses: u64,
    blacklist_misses: u64,
}

fn local_store() -> &'static Mutex<LocalOpcacheStore> {
    static STORE: OnceLock<Mutex<LocalOpcacheStore>> = OnceLock::new();
    STORE.get_or_init(|| {
        Mutex::new(LocalOpcacheStore {
            start_time: now_unix(),
            ..Default::default()
        })
    })
}

// ---- Cross-fork shared memory metadata (Unix) ------------------------------------------------

#[cfg(unix)]
mod shm {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU32, Ordering};

    const MAX_SHARED_SCRIPTS: usize = 512;
    const MAX_PATH_LEN: usize = 384;

    #[repr(C)]
    struct SharedEntry {
        path_len: u16,
        invalidated: u8,
        _pad: u8,
        mtime: i64,
        hits: u64,
        mem: u64,
        last_used: i64,
        path: [u8; MAX_PATH_LEN],
    }

    #[repr(C)]
    pub(super) struct SharedTable {
        lock: AtomicU32,
        pub(super) manual_restarts: u64,
        pub(super) restart_pending: u32,
        pub(super) count: u32,
        pub(super) start_time: i64,
        pub(super) last_restart_time: i64,
        pub(super) hits: u64,
        pub(super) misses: u64,
        pub(super) blacklist_misses: u64,
        entries: [SharedEntry; MAX_SHARED_SCRIPTS],
    }

    struct SharedPtr(*mut SharedTable);
    unsafe impl Send for SharedPtr {}
    unsafe impl Sync for SharedPtr {}

    fn table() -> Option<*mut SharedTable> {
        static PTR: OnceLock<Option<SharedPtr>> = OnceLock::new();
        let opt = PTR.get_or_init(|| {
            let size = std::mem::size_of::<SharedTable>();
            let raw = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    size,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED | libc::MAP_ANONYMOUS,
                    -1,
                    0,
                )
            };
            if raw == libc::MAP_FAILED || raw.is_null() {
                return None;
            }
            let tbl = raw as *mut SharedTable;
            unsafe {
                (*tbl).start_time = super::now_unix();
            }
            Some(SharedPtr(tbl))
        });
        opt.as_ref().map(|p| p.0)
    }

    pub(super) fn with_lock<R>(f: impl FnOnce(&mut SharedTable) -> R) -> Option<R> {
        let ptr = table()?;
        let lock = unsafe { &(*ptr).lock };
        while lock
            .compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            std::hint::spin_loop();
        }
        let res = f(unsafe { &mut *ptr });
        lock.store(0, Ordering::Release);
        Some(res)
    }

    impl SharedTable {
        pub(super) fn record_script(&mut self, path: &[u8], mtime: i64, mem: u64, now: i64) {
            if path.len() > MAX_PATH_LEN {
                return;
            }
            let n = self.count as usize;
            for entry in &mut self.entries[..n] {
                if entry.path_len as usize == path.len() && &entry.path[..path.len()] == path {
                    entry.mtime = mtime;
                    entry.mem = mem;
                    entry.last_used = now;
                    entry.invalidated = 0;
                    entry.hits = entry.hits.saturating_add(1);
                    return;
                }
            }
            if n < MAX_SHARED_SCRIPTS {
                let entry = &mut self.entries[n];
                entry.path_len = path.len() as u16;
                entry.invalidated = 0;
                entry.mtime = mtime;
                entry.hits = 1;
                entry.mem = mem;
                entry.last_used = now;
                entry.path[..path.len()].copy_from_slice(path);
                self.count += 1;
            }
        }

        pub(super) fn invalidate_script(&mut self, path: &[u8]) -> bool {
            let n = self.count as usize;
            for entry in &mut self.entries[..n] {
                if entry.path_len as usize == path.len()
                    && &entry.path[..path.len()] == path
                    && entry.invalidated == 0
                {
                    entry.invalidated = 1;
                    return true;
                }
            }
            false
        }

        pub(super) fn clear_scripts(&mut self) {
            self.count = 0;
        }

        pub(super) fn has_script(&self, path: &[u8]) -> bool {
            let n = self.count as usize;
            for entry in &self.entries[..n] {
                if entry.invalidated == 0
                    && entry.path_len as usize == path.len()
                    && &entry.path[..path.len()] == path
                {
                    return true;
                }
            }
            false
        }

        pub(super) fn snapshot_scripts(&self) -> Vec<(Vec<u8>, u64, u64, i64, i64)> {
            let n = self.count as usize;
            let mut out = Vec::with_capacity(n);
            for entry in &self.entries[..n] {
                if entry.invalidated == 0 {
                    let p = entry.path[..entry.path_len as usize].to_vec();
                    out.push((p, entry.hits, entry.mem, entry.last_used, entry.mtime));
                }
            }
            out
        }
    }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn ini_str(vm: &Vm, key: &[u8]) -> String {
    vm.ini
        .get(key)
        .map(|v| v.to_string_lossy())
        .or_else(|| {
            crate::builtins::errfuncs::ini_default(key)
                .map(|s| String::from_utf8_lossy(s.as_bytes()).into_owned())
        })
        .unwrap_or_default()
}

fn ini_bool(vm: &Vm, key: &[u8]) -> bool {
    let v = ini_str(vm, key);
    let t = v.trim();
    !t.is_empty()
        && t != "0"
        && !t.eq_ignore_ascii_case("off")
        && !t.eq_ignore_ascii_case("false")
        && !t.eq_ignore_ascii_case("no")
        && !t.eq_ignore_ascii_case("none")
}

fn ini_i64(vm: &Vm, key: &[u8], default: i64) -> i64 {
    let s = ini_str(vm, key);
    let t = s.trim();
    if t.is_empty() {
        return default;
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return i64::from_str_radix(hex, 16).unwrap_or(default);
    }
    t.parse::<i64>().unwrap_or(default)
}

fn parse_size_bytes(s: &str) -> i64 {
    let t = s.trim();
    if t.is_empty() {
        return 0;
    }
    let last = t.as_bytes()[t.len() - 1];
    let (num, mult) = match last {
        b'k' | b'K' => (&t[..t.len() - 1], 1024i64),
        b'm' | b'M' => (&t[..t.len() - 1], 1024i64 * 1024),
        b'g' | b'G' => (&t[..t.len() - 1], 1024i64 * 1024 * 1024),
        _ => (t, 1i64),
    };
    num.trim().parse::<i64>().unwrap_or(0).saturating_mul(mult)
}

/// Emit an OPcache log message respecting `opcache.log_verbosity_level` and
/// `opcache.error_log`.
/// Levels: 1 = Fatal Error, 2 = Warning, 3 = Message, 4 = Debug.
pub(crate) fn accel_log(vm: &Vm, level: i64, msg: &str) {
    let verbosity = vm.ext.opcache.log_verbosity_level;
    if level > verbosity {
        return;
    }
    let tag = match level {
        1 => "Fatal Error",
        2 => "Warning",
        3 => "Message",
        _ => "Debug",
    };
    let pid = std::process::id();
    let line = format!("Mon Jan  1 00:00:00 1970 ({pid}): {tag} {msg}\n");
    let err_log = ini_str(vm, b"opcache.error_log");
    if !err_log.is_empty()
        && !err_log.eq_ignore_ascii_case("stderr")
        && let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&err_log)
    {
        let _ = f.write_all(line.as_bytes());
        return;
    }
    let _ = std::io::stderr().write_all(line.as_bytes());
}

#[derive(Clone, Copy)]
enum IniAccess {
    All,
    System,
}

#[derive(Clone, Copy)]
enum IniValueKind {
    Bool,
    Int(i64),
    Float(f64),
    SizeBytes,
    Str,
    ValidatedLogVerbosity,
    ValidatedMemoryConsumption,
    ValidatedInternedStrings,
    ValidatedMaxAcceleratedFiles,
    ValidatedMaxWastedPercentage,
}

struct OpcacheIniSpec {
    name: &'static str,
    access: IniAccess,
    kind: IniValueKind,
}

/// Single source of truth for all 55 `opcache.*` INI directives: drives both
/// runtime `ini_set` permission enforcement and `opcache_get_configuration()`.
const OPCACHE_INI_SPECS: &[OpcacheIniSpec] = &[
    OpcacheIniSpec {
        name: "opcache.enable",
        access: IniAccess::All,
        kind: IniValueKind::Bool,
    },
    OpcacheIniSpec {
        name: "opcache.enable_cli",
        access: IniAccess::System,
        kind: IniValueKind::Bool,
    },
    OpcacheIniSpec {
        name: "opcache.use_cwd",
        access: IniAccess::All,
        kind: IniValueKind::Bool,
    },
    OpcacheIniSpec {
        name: "opcache.validate_timestamps",
        access: IniAccess::All,
        kind: IniValueKind::Bool,
    },
    OpcacheIniSpec {
        name: "opcache.validate_permission",
        access: IniAccess::System,
        kind: IniValueKind::Bool,
    },
    OpcacheIniSpec {
        name: "opcache.validate_root",
        access: IniAccess::System,
        kind: IniValueKind::Bool,
    },
    OpcacheIniSpec {
        name: "opcache.dups_fix",
        access: IniAccess::All,
        kind: IniValueKind::Bool,
    },
    OpcacheIniSpec {
        name: "opcache.revalidate_path",
        access: IniAccess::All,
        kind: IniValueKind::Bool,
    },
    OpcacheIniSpec {
        name: "opcache.log_verbosity_level",
        access: IniAccess::System,
        kind: IniValueKind::ValidatedLogVerbosity,
    },
    OpcacheIniSpec {
        name: "opcache.memory_consumption",
        access: IniAccess::System,
        kind: IniValueKind::ValidatedMemoryConsumption,
    },
    OpcacheIniSpec {
        name: "opcache.interned_strings_buffer",
        access: IniAccess::System,
        kind: IniValueKind::ValidatedInternedStrings,
    },
    OpcacheIniSpec {
        name: "opcache.max_accelerated_files",
        access: IniAccess::System,
        kind: IniValueKind::ValidatedMaxAcceleratedFiles,
    },
    OpcacheIniSpec {
        name: "opcache.max_wasted_percentage",
        access: IniAccess::System,
        kind: IniValueKind::ValidatedMaxWastedPercentage,
    },
    OpcacheIniSpec {
        name: "opcache.force_restart_timeout",
        access: IniAccess::System,
        kind: IniValueKind::Int(180),
    },
    OpcacheIniSpec {
        name: "opcache.revalidate_freq",
        access: IniAccess::All,
        kind: IniValueKind::Int(2),
    },
    OpcacheIniSpec {
        name: "opcache.preferred_memory_model",
        access: IniAccess::System,
        kind: IniValueKind::Str,
    },
    OpcacheIniSpec {
        name: "opcache.blacklist_filename",
        access: IniAccess::System,
        kind: IniValueKind::Str,
    },
    OpcacheIniSpec {
        name: "opcache.max_file_size",
        access: IniAccess::System,
        kind: IniValueKind::Int(0),
    },
    OpcacheIniSpec {
        name: "opcache.error_log",
        access: IniAccess::System,
        kind: IniValueKind::Str,
    },
    OpcacheIniSpec {
        name: "opcache.protect_memory",
        access: IniAccess::System,
        kind: IniValueKind::Bool,
    },
    OpcacheIniSpec {
        name: "opcache.save_comments",
        access: IniAccess::System,
        kind: IniValueKind::Bool,
    },
    OpcacheIniSpec {
        name: "opcache.record_warnings",
        access: IniAccess::System,
        kind: IniValueKind::Bool,
    },
    OpcacheIniSpec {
        name: "opcache.enable_file_override",
        access: IniAccess::System,
        kind: IniValueKind::Bool,
    },
    OpcacheIniSpec {
        name: "opcache.optimization_level",
        access: IniAccess::System,
        kind: IniValueKind::Int(0x7FFEBFFF),
    },
    OpcacheIniSpec {
        name: "opcache.opt_debug_level",
        access: IniAccess::System,
        kind: IniValueKind::Int(0),
    },
    OpcacheIniSpec {
        name: "opcache.lockfile_path",
        access: IniAccess::System,
        kind: IniValueKind::Str,
    },
    OpcacheIniSpec {
        name: "opcache.file_update_protection",
        access: IniAccess::All,
        kind: IniValueKind::Int(2),
    },
    OpcacheIniSpec {
        name: "opcache.restrict_api",
        access: IniAccess::System,
        kind: IniValueKind::Str,
    },
    OpcacheIniSpec {
        name: "opcache.file_cache",
        access: IniAccess::System,
        kind: IniValueKind::Str,
    },
    OpcacheIniSpec {
        name: "opcache.file_cache_only",
        access: IniAccess::System,
        kind: IniValueKind::Bool,
    },
    OpcacheIniSpec {
        name: "opcache.file_cache_read_only",
        access: IniAccess::System,
        kind: IniValueKind::Bool,
    },
    OpcacheIniSpec {
        name: "opcache.file_cache_consistency_checks",
        access: IniAccess::System,
        kind: IniValueKind::Bool,
    },
    OpcacheIniSpec {
        name: "opcache.huge_code_pages",
        access: IniAccess::System,
        kind: IniValueKind::Bool,
    },
    OpcacheIniSpec {
        name: "opcache.preload",
        access: IniAccess::System,
        kind: IniValueKind::Str,
    },
    OpcacheIniSpec {
        name: "opcache.preload_user",
        access: IniAccess::System,
        kind: IniValueKind::Str,
    },
    OpcacheIniSpec {
        name: "opcache.jit",
        access: IniAccess::All,
        kind: IniValueKind::Str,
    },
    OpcacheIniSpec {
        name: "opcache.jit_buffer_size",
        access: IniAccess::System,
        kind: IniValueKind::SizeBytes,
    },
    OpcacheIniSpec {
        name: "opcache.jit_debug",
        access: IniAccess::All,
        kind: IniValueKind::Int(0),
    },
    OpcacheIniSpec {
        name: "opcache.jit_bisect_limit",
        access: IniAccess::All,
        kind: IniValueKind::Int(0),
    },
    OpcacheIniSpec {
        name: "opcache.jit_prof_threshold",
        access: IniAccess::All,
        kind: IniValueKind::Float(0.005),
    },
    OpcacheIniSpec {
        name: "opcache.jit_max_root_traces",
        access: IniAccess::All,
        kind: IniValueKind::Int(1024),
    },
    OpcacheIniSpec {
        name: "opcache.jit_max_side_traces",
        access: IniAccess::All,
        kind: IniValueKind::Int(128),
    },
    OpcacheIniSpec {
        name: "opcache.jit_max_exit_counters",
        access: IniAccess::All,
        kind: IniValueKind::Int(8192),
    },
    OpcacheIniSpec {
        name: "opcache.jit_hot_loop",
        access: IniAccess::All,
        kind: IniValueKind::Int(61),
    },
    OpcacheIniSpec {
        name: "opcache.jit_hot_func",
        access: IniAccess::All,
        kind: IniValueKind::Int(127),
    },
    OpcacheIniSpec {
        name: "opcache.jit_hot_return",
        access: IniAccess::All,
        kind: IniValueKind::Int(8),
    },
    OpcacheIniSpec {
        name: "opcache.jit_hot_side_exit",
        access: IniAccess::All,
        kind: IniValueKind::Int(8),
    },
    OpcacheIniSpec {
        name: "opcache.jit_blacklist_root_trace",
        access: IniAccess::All,
        kind: IniValueKind::Int(16),
    },
    OpcacheIniSpec {
        name: "opcache.jit_blacklist_side_trace",
        access: IniAccess::All,
        kind: IniValueKind::Int(8),
    },
    OpcacheIniSpec {
        name: "opcache.jit_max_loop_unrolls",
        access: IniAccess::All,
        kind: IniValueKind::Int(8),
    },
    OpcacheIniSpec {
        name: "opcache.jit_max_recursive_calls",
        access: IniAccess::All,
        kind: IniValueKind::Int(2),
    },
    OpcacheIniSpec {
        name: "opcache.jit_max_recursive_returns",
        access: IniAccess::All,
        kind: IniValueKind::Int(2),
    },
    OpcacheIniSpec {
        name: "opcache.jit_max_polymorphic_calls",
        access: IniAccess::All,
        kind: IniValueKind::Int(2),
    },
    OpcacheIniSpec {
        name: "opcache.jit_max_trace_length",
        access: IniAccess::All,
        kind: IniValueKind::Int(1024),
    },
];

/// Return the PHP INI access bitmask (`PHP_INI_SYSTEM = 4`, `PHP_INI_ALL = 7`)
/// for an `opcache.*` directive from `OPCACHE_INI_SPECS`.
pub(crate) fn ini_access(name: &[u8]) -> i64 {
    match OPCACHE_INI_SPECS
        .iter()
        .find(|spec| spec.name.as_bytes() == name)
        .map(|spec| spec.access)
    {
        Some(IniAccess::System) => 4,
        _ => 7,
    }
}

/// Runtime `ini_set` handler for `opcache.*` directives.
pub(crate) fn ini_handler(vm: &mut Vm, name: &[u8], val: &[u8], startup: bool) -> bool {
    if startup {
        return true;
    }
    match name {
        b"opcache.enable" => {
            let t = String::from_utf8_lossy(val);
            let t = t.trim();
            let on = !t.is_empty()
                && t != "0"
                && !t.eq_ignore_ascii_case("off")
                && !t.eq_ignore_ascii_case("false")
                && !t.eq_ignore_ascii_case("no")
                && !t.eq_ignore_ascii_case("none");
            let currently_on = ini_bool(vm, b"opcache.enable");
            if on && !currently_on {
                vm.warn("Zend OPcache can't be temporarily enabled (it may be only disabled until the end of request)");
                return false;
            }
            if !on {
                vm.ext.opcache.enabled = false;
            }
            return true;
        }
        b"opcache.jit" => {
            if vm.ext.opcache.jit_disabled_at_startup {
                vm.warn("Cannot change opcache.jit setting at run-time (JIT is disabled)");
                return false;
            }
            return true;
        }
        _ => {}
    }
    OPCACHE_INI_SPECS
        .iter()
        .find(|spec| spec.name.as_bytes() == name)
        .is_none_or(|spec| matches!(spec.access, IniAccess::All))
}

/// Initialize OPcache for a request/VM. Runs once per VM before preload and
/// before compiling the main script.
pub(crate) fn startup(vm: &mut Vm) {
    if vm.ext.opcache.started {
        return;
    }
    vm.ext.opcache.started = true;
    vm.ext.opcache.log_verbosity_level = ini_i64(vm, b"opcache.log_verbosity_level", 1);

    // Validate INI numeric ranges (always validated at startup, matching Zend).
    let mut mem_mb = ini_i64(vm, b"opcache.memory_consumption", 128);
    if mem_mb < 8 {
        accel_log(
            vm,
            2,
            "opcache.memory_consumption is set below the required 8MB.\n",
        );
        mem_mb = 128;
        vm.ini
            .insert(ZStr::from("opcache.memory_consumption"), ZStr::from("128"));
    }
    vm.ext.opcache.memory_consumption = mem_mb.saturating_mul(1024 * 1024);

    let mut max_files = ini_i64(vm, b"opcache.max_accelerated_files", 10000);
    if max_files < 200 {
        accel_log(
            vm,
            2,
            "opcache.max_accelerated_files is set below the required minimum (200).\n",
        );
        max_files = 10000;
        vm.ini.insert(
            ZStr::from("opcache.max_accelerated_files"),
            ZStr::from("10000"),
        );
    }
    vm.ext.opcache.max_accelerated_files = max_files;

    let mut max_wasted = ini_i64(vm, b"opcache.max_wasted_percentage", 5);
    if !(1..=50).contains(&max_wasted) {
        accel_log(
            vm,
            2,
            "opcache.max_wasted_percentage must be set between 1 and 50.\n",
        );
        max_wasted = 5;
        vm.ini
            .insert(ZStr::from("opcache.max_wasted_percentage"), ZStr::from("5"));
    }
    vm.ext.opcache.max_wasted_percentage = (max_wasted as f64) / 100.0;

    let mut interned_mb = ini_i64(vm, b"opcache.interned_strings_buffer", 8);
    if interned_mb < 0 {
        accel_log(
            vm,
            2,
            &format!(
                "opcache.interned_strings_buffer must be greater than or equal to 0, {interned_mb} given.\n"
            ),
        );
        interned_mb = 8;
        vm.ini.insert(
            ZStr::from("opcache.interned_strings_buffer"),
            ZStr::from("8"),
        );
    } else if interned_mb > 32767 {
        accel_log(
            vm,
            2,
            &format!(
                "opcache.interned_strings_buffer must be less than or equal to 32767, {interned_mb} given.\n"
            ),
        );
        interned_mb = 8;
        vm.ini.insert(
            ZStr::from("opcache.interned_strings_buffer"),
            ZStr::from("8"),
        );
    }
    vm.ext.opcache.interned_strings_buffer = interned_mb;

    let enable = ini_bool(vm, b"opcache.enable");
    let is_cli = vm.sapi_name.eq_ignore_ascii_case("cli")
        || vm.sapi_name.eq_ignore_ascii_case("phpdbg")
        || vm.sapi_name.eq_ignore_ascii_case("cli-server");
    let enable_cli = ini_bool(vm, b"opcache.enable_cli");
    let active = enable && (!is_cli || enable_cli);
    vm.ext.opcache.enabled = active;
    vm.ext.opcache.file_cache_only = ini_bool(vm, b"opcache.file_cache_only");
    let jit_val = ini_str(vm, b"opcache.jit");
    let jit_buf = parse_size_bytes(&ini_str(vm, b"opcache.jit_buffer_size"));
    vm.ext.opcache.jit_disabled_at_startup =
        jit_val.trim().eq_ignore_ascii_case("disable") || jit_buf <= 0;

    if !active {
        return;
    }

    // `opcache.file_cache_only=1` without `opcache.file_cache` is a fatal
    // startup error regardless of `log_verbosity_level` (log_verbosity_bug.phpt).
    let file_cache_dir = ini_str(vm, b"opcache.file_cache");
    if vm.ext.opcache.file_cache_only && file_cache_dir.trim().is_empty() {
        accel_log(
            vm,
            1,
            "opcache.file_cache_only cannot be enabled without opcache.file_cache",
        );
        vm.exit_status = 255;
        vm.bailout = true;
        vm.exiting = true;
        return;
    }

    // Interned strings buffer cannot exceed total shared memory consumption.
    let interned_bytes = interned_mb.saturating_mul(1024 * 1024);
    if !vm.ext.opcache.file_cache_only && interned_bytes >= vm.ext.opcache.memory_consumption {
        accel_log(
            vm,
            1,
            &format!(
                "Insufficient shared memory for interned strings buffer! (tried to allocate {interned_bytes} bytes)"
            ),
        );
        vm.exit_status = 255;
        vm.bailout = true;
        vm.exiting = true;
        return;
    }

    // Apply any pending restart scheduled by a previous request (`opcache_reset`).
    apply_pending_restart();

    // Load blacklist files.
    let bl = ini_str(vm, b"opcache.blacklist_filename");
    if !bl.trim().is_empty() {
        vm.ext.opcache.blacklist = load_blacklist(&bl);
    }
}

fn apply_pending_restart() {
    #[cfg(unix)]
    let did_restart = {
        let mut restarted = false;
        let _ = shm::with_lock(|t| {
            if t.restart_pending != 0 {
                t.restart_pending = 0;
                t.manual_restarts += 1;
                t.last_restart_time = now_unix();
                t.clear_scripts();
                restarted = true;
            }
        });
        restarted
    };
    #[cfg(not(unix))]
    let did_restart = false;
    let mut store = local_store().lock().unwrap();
    if store.restart_pending || did_restart {
        store.restart_pending = false;
        if !did_restart {
            store.manual_restarts += 1;
        }
        store.last_restart_time = now_unix();
        store.scripts.clear();
        store.aliases.clear();
        drop(store);
        crate::compiled_cache::clear();
    }
}

// ---- Blacklist loading & matching ------------------------------------------------------------

fn load_blacklist(pattern: &str) -> Vec<Vec<u8>> {
    let mut entries = Vec::new();
    let mut paths: Vec<PathBuf> = Vec::new();
    if pattern.contains('*') || pattern.contains('?') || pattern.contains('[') {
        if let Ok(iter) = glob::glob(pattern) {
            for p in iter.flatten() {
                paths.push(p);
            }
        }
        paths.sort();
    } else {
        paths.push(PathBuf::from(pattern));
    }
    for path in paths {
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        let base_dir = path.parent().unwrap_or_else(|| Path::new(""));
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with(';') {
                continue;
            }
            let unquoted = if line.len() >= 2 && line.starts_with('"') && line.ends_with('"') {
                &line[1..line.len() - 1]
            } else {
                line
            };
            if unquoted.is_empty() {
                continue;
            }
            let resolved = if unquoted.starts_with('/') {
                normalize_dot_segments(unquoted)
            } else {
                let joined = base_dir.join(unquoted);
                normalize_dot_segments(&joined.to_string_lossy())
            };
            entries.push(resolved.into_bytes());
        }
    }
    entries
}

fn normalize_dot_segments(path: &str) -> String {
    let abs = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            parts.pop();
        } else {
            parts.push(seg);
        }
    }
    if abs {
        format!("/{}", parts.join("/"))
    } else {
        parts.join("/")
    }
}

pub(crate) fn is_blacklisted(vm: &Vm, path: &[u8]) -> bool {
    if vm.ext.opcache.blacklist.is_empty() {
        return false;
    }
    let path_str = String::from_utf8_lossy(path);
    for pat in &vm.ext.opcache.blacklist {
        let pat_str = String::from_utf8_lossy(pat);
        if pat_str.contains('*') || pat_str.contains('?') {
            if let Ok(g) = glob::Pattern::new(&pat_str)
                && g.matches(&path_str)
            {
                return true;
            }
        } else if path.starts_with(pat.as_slice()) {
            return true;
        }
    }
    false
}

// ---- System ID & File Cache ------------------------------------------------------------------

pub(crate) fn system_id(vm: &Vm) -> String {
    use md5::{Digest, Md5};
    let mut hasher = Md5::new();
    hasher.update(crate::builtins::constants::PHP_VERSION.as_bytes());
    hasher.update(b"\0");
    for ext in vm.extension_registry().definitions() {
        hasher.update(ext.name.as_bytes());
        hasher.update(b",");
    }
    hasher.update(b"\0");
    hasher.update(ini_str(vm, b"disable_functions").as_bytes());
    hasher.update(b"\0");
    hasher.update(ini_str(vm, b"disable_classes").as_bytes());
    hasher.update(b"\0");
    hasher.update(if ini_bool(vm, b"opcache.save_comments") {
        b"1"
    } else {
        b"0"
    });
    hasher.update(b"\0");
    hasher.update(if ini_bool(vm, b"short_open_tag") {
        b"1"
    } else {
        b"0"
    });
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

pub(crate) fn file_cache_path(vm: &Vm, canonical_path: &[u8]) -> Option<PathBuf> {
    let dir = ini_str(vm, b"opcache.file_cache");
    let dir = dir.trim();
    if dir.is_empty() {
        return None;
    }
    let sys_id = system_id(vm);
    let rel = canonical_path.strip_prefix(b"/").unwrap_or(canonical_path);
    let mut out = PathBuf::from(dir);
    out.push(&sys_id);
    out.push(String::from_utf8_lossy(rel).as_ref());
    let mut os = out.into_os_string();
    os.push(".bin");
    Some(PathBuf::from(os))
}

pub(crate) fn read_file_cache(
    vm: &Vm,
    canonical_path: &[u8],
    source_mtime: Option<i64>,
) -> Option<Arc<CompiledEntry>> {
    if !vm.ext.opcache.enabled {
        return None;
    }
    let bin_path = file_cache_path(vm, canonical_path)?;
    let bytes = std::fs::read(&bin_path).ok()?;
    if bytes.len() < 16 || &bytes[..8] != FILE_CACHE_MAGIC {
        return None;
    }
    let cached_mtime = i64::from_le_bytes(bytes[8..16].try_into().ok()?);
    if ini_bool(vm, b"opcache.validate_timestamps")
        && let Some(mtime) = source_mtime
        && mtime != cached_mtime
    {
        return None;
    }
    CompiledEntry::decode_bytes(&bytes[16..])
}

pub(crate) fn write_file_cache(
    vm: &Vm,
    canonical_path: &[u8],
    source_mtime: i64,
    entry: &CompiledEntry,
) {
    if !vm.ext.opcache.enabled || ini_bool(vm, b"opcache.file_cache_read_only") {
        return;
    }
    let Some(bin_path) = file_cache_path(vm, canonical_path) else {
        return;
    };
    let Some(payload) = entry.encode_bytes() else {
        return;
    };
    if let Some(parent) = bin_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut data = Vec::with_capacity(16 + payload.len());
    data.extend_from_slice(FILE_CACHE_MAGIC);
    data.extend_from_slice(&source_mtime.to_le_bytes());
    data.extend_from_slice(&payload);
    let tmp_path = PathBuf::from(format!(
        "{}.tmp.{}",
        bin_path.to_string_lossy(),
        std::process::id()
    ));
    if std::fs::write(&tmp_path, &data).is_ok() {
        let _ = std::fs::rename(&tmp_path, &bin_path);
    }
}

fn delete_file_cache(vm: &Vm, canonical_path: &[u8]) {
    if let Some(bin_path) = file_cache_path(vm, canonical_path) {
        let _ = std::fs::remove_file(bin_path);
    }
}

// ---- Script cache recording & lookup ---------------------------------------------------------

/// Record that `canonical_path` was compiled & cached by OPcache.
/// If `requested_path` differs (e.g. a symlink), it is recorded as an alias
/// pointing to `canonical_path` (so `opcache_get_status()['scripts']` only
/// lists direct entries, matching GH-24319).
pub(crate) fn metrics_stats() -> (u64, u64, u64) {
    let _arena = crate::mem::pause();
    let store = local_store().lock().unwrap_or_else(|e| e.into_inner());
    let mut entries = 0u64;
    let mut bytes = 0u64;
    for meta in store.scripts.values() {
        if !meta.invalidated {
            entries += 1;
            bytes = bytes.saturating_add(meta.memory_consumption);
        }
    }
    (entries, bytes, store.hits)
}

pub(crate) fn record_cached_script(
    vm: &mut Vm,
    requested_path: &[u8],
    canonical_path: &[u8],
    mtime: i64,
    mem: u64,
    entry: Option<Arc<CompiledEntry>>,
) {
    if !vm.ext.opcache.enabled {
        return;
    }
    if is_blacklisted(vm, canonical_path) || is_blacklisted(vm, requested_path) {
        let mut store = local_store().lock().unwrap();
        store.blacklist_misses += 1;
        #[cfg(unix)]
        {
            let _ = shm::with_lock(|t| t.blacklist_misses += 1);
        }
        return;
    }
    // Persist to file cache if configured.
    if let Some(ref e) = entry {
        write_file_cache(vm, canonical_path, mtime, e);
    }
    if vm.ext.opcache.file_cache_only {
        return;
    }
    let now = now_unix();
    let is_new = {
        let mut store = local_store().lock().unwrap();
        let is_new = !store
            .scripts
            .get(canonical_path)
            .is_some_and(|s| !s.invalidated);
        if requested_path != canonical_path {
            store
                .aliases
                .insert(requested_path.to_vec(), canonical_path.to_vec());
            // If requested_path previously held a direct entry (e.g. was
            // replaced by a symlink), remove the old direct entry.
            store.scripts.remove(requested_path);
        } else {
            store.aliases.remove(canonical_path);
        }
        let meta = store
            .scripts
            .entry(canonical_path.to_vec())
            .or_insert_with(|| ScriptMeta {
                full_path: canonical_path.to_vec(),
                hits: 0,
                memory_consumption: mem.max(1024),
                last_used_timestamp: now,
                timestamp: mtime,
                invalidated: false,
                entry: entry.clone(),
            });
        meta.hits += 1;
        meta.last_used_timestamp = now;
        meta.timestamp = mtime;
        meta.invalidated = false;
        if mem > 0 {
            meta.memory_consumption = mem;
        }
        if entry.is_some() {
            meta.entry = entry;
        }
        if is_new {
            store.misses += 1;
        } else {
            store.hits += 1;
        }
        is_new
    };
    #[cfg(unix)]
    {
        let _ = shm::with_lock(|t| {
            if requested_path != canonical_path {
                t.invalidate_script(requested_path);
            }
            t.record_script(canonical_path, mtime, mem.max(1024), now);
            if is_new {
                t.misses += 1;
            } else {
                t.hits += 1;
            }
        });
    }
    if is_new {
        accel_log(
            vm,
            3,
            &format!(
                "Cached script '{}'",
                String::from_utf8_lossy(canonical_path)
            ),
        );
    }
}

/// Record that `requested_path` is a symlink/alias to `canonical_path` and
/// remove any stale direct entry at `requested_path`.
pub(crate) fn record_alias(vm: &Vm, requested_path: &[u8], canonical_path: &[u8]) {
    if !vm.ext.opcache.enabled || vm.ext.opcache.file_cache_only || requested_path == canonical_path
    {
        return;
    }
    let mut store = local_store().lock().unwrap();
    store
        .aliases
        .insert(requested_path.to_vec(), canonical_path.to_vec());
    store.scripts.remove(requested_path);
    #[cfg(unix)]
    {
        let _ = shm::with_lock(|t| {
            t.invalidate_script(requested_path);
        });
    }
}

/// Look up a cached entry when `opcache.validate_timestamps=0` (allows executing
/// a cached script even after its file on disk was deleted, until invalidated).
pub(crate) fn lookup_cached_entry_no_validate(
    vm: &Vm,
    path: &[u8],
) -> Option<(Vec<u8>, Arc<CompiledEntry>)> {
    if !vm.ext.opcache.enabled || ini_bool(vm, b"opcache.validate_timestamps") {
        return None;
    }
    let store = local_store().lock().unwrap();
    // Follow alias chain with cycle protection.
    let mut cur = path;
    for _ in 0..16 {
        if let Some(target) = store.aliases.get(cur) {
            cur = target.as_slice();
        } else {
            break;
        }
    }
    let meta = store.scripts.get(cur)?;
    if meta.invalidated {
        return None;
    }
    meta.entry
        .as_ref()
        .map(|e| (meta.full_path.clone(), Arc::clone(e)))
}

/// Resolve a user-supplied filename for `opcache_invalidate` /
/// `opcache_is_script_cached` / `opcache_is_script_cached_in_file_cache`.
fn resolve_script_path(vm: &Vm, raw: &[u8]) -> Vec<u8> {
    if let Ok(canon) = std::fs::canonicalize(String::from_utf8_lossy(raw).as_ref()) {
        return canon.into_os_string().into_encoded_bytes();
    }
    if let Some(expanded) = crate::builtins::fs::expand_filepath(vm, raw, None) {
        return expanded;
    }
    raw.to_vec()
}

fn file_mtime(path: &[u8]) -> Option<i64> {
    let md = std::fs::metadata(String::from_utf8_lossy(path).as_ref()).ok()?;
    let modified = md.modified().ok()?;
    modified
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs() as i64)
}

// ---- Builtin PHP functions -------------------------------------------------------------------

fn opcache_reset(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if !vm.ext.opcache.enabled || vm.ext.opcache.file_cache_only {
        return Zval::Bool(false);
    }
    accel_log(vm, 4, "Restart Scheduled! Reason: user");
    #[cfg(unix)]
    {
        let _ = shm::with_lock(|t| {
            t.restart_pending = 1;
        });
    }
    let mut store = local_store().lock().unwrap();
    store.restart_pending = true;
    Zval::Bool(true)
}

fn opcache_invalidate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !vm.ext.opcache.enabled {
        return Zval::Bool(false);
    }
    let Some(raw) = vm.to_zstr(&arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let force = args.len() >= 2 && bool_val(&arg(args, 1));
    let resolved = resolve_script_path(vm, raw.as_bytes());

    // Delete file cache entry if configured.
    delete_file_cache(vm, &resolved);
    if raw.as_bytes() != resolved.as_slice() {
        delete_file_cache(vm, raw.as_bytes());
    }

    if vm.ext.opcache.file_cache_only {
        return Zval::Bool(true);
    }

    let mut found = false;
    {
        let mut store = local_store().lock().unwrap();
        // Resolve alias if present.
        let mut target = resolved.clone();
        for _ in 0..16 {
            if let Some(next) = store.aliases.get(&target) {
                target = next.clone();
            } else {
                break;
            }
        }
        let disk_mtime = file_mtime(&target);
        if let Some(meta) = store.scripts.get_mut(&target)
            && !meta.invalidated
        {
            if force || disk_mtime != Some(meta.timestamp) {
                meta.invalidated = true;
                meta.entry = None;
                found = true;
            } else {
                return Zval::Bool(true);
            }
        } else if let Some(meta) = store.scripts.get_mut(raw.as_bytes())
            && !meta.invalidated
        {
            if force || file_mtime(raw.as_bytes()) != Some(meta.timestamp) {
                meta.invalidated = true;
                meta.entry = None;
                found = true;
            } else {
                return Zval::Bool(true);
            }
        }
        if found {
            // Also invalidate any alias pointing to `target` or `raw`.
            store
                .aliases
                .retain(|k, v| k != &target && k != raw.as_bytes() && v != &target);
        }
    }
    #[cfg(unix)]
    {
        let _ = shm::with_lock(|t| {
            if t.invalidate_script(&resolved) || t.invalidate_script(raw.as_bytes()) {
                found = true;
            }
        });
    }
    if found {
        // Evict only the invalidated script from compiled_cache so unrelated
        // hot scripts remain cached.
        crate::compiled_cache::invalidate_path(&resolved);
        if raw.as_bytes() != resolved.as_slice() {
            crate::compiled_cache::invalidate_path(raw.as_bytes());
        }
    }
    Zval::Bool(found)
}

fn opcache_is_script_cached(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !vm.ext.opcache.enabled || vm.ext.opcache.file_cache_only {
        return Zval::Bool(false);
    }
    let Some(raw) = vm.to_zstr(&arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let resolved = resolve_script_path(vm, raw.as_bytes());
    let local_hit = {
        let store = local_store().lock().unwrap();
        let mut cur = resolved.as_slice();
        for _ in 0..16 {
            if let Some(next) = store.aliases.get(cur) {
                cur = next.as_slice();
            } else {
                break;
            }
        }
        store.scripts.get(cur).is_some_and(|m| !m.invalidated)
            || store
                .scripts
                .get(raw.as_bytes())
                .is_some_and(|m| !m.invalidated)
    };
    if local_hit {
        return Zval::Bool(true);
    }
    #[cfg(unix)]
    {
        if shm::with_lock(|t| t.has_script(&resolved) || t.has_script(raw.as_bytes())) == Some(true)
        {
            return Zval::Bool(true);
        }
    }
    Zval::Bool(false)
}

fn opcache_is_script_cached_in_file_cache(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !vm.ext.opcache.enabled {
        return Zval::Bool(false);
    }
    let Some(raw) = vm.to_zstr(&arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let resolved = resolve_script_path(vm, raw.as_bytes());
    let exists = file_cache_path(vm, &resolved).is_some_and(|p| p.is_file());
    Zval::Bool(exists)
}

fn opcache_compile_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !vm.ext.opcache.enabled {
        vm.notice("Zend OPcache has not been properly started, can't compile file");
        return Zval::Bool(false);
    }
    let Some(raw) = vm.to_zstr(&arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let resolved = resolve_script_path(vm, raw.as_bytes());
    let Ok(src) = std::fs::read(String::from_utf8_lossy(&resolved).as_ref()) else {
        vm.warn(format!(
            "opcache_compile_file({}): Failed to open stream: No such file or directory",
            raw.to_string_lossy()
        ));
        return Zval::Bool(false);
    };
    let mtime = file_mtime(&resolved).unwrap_or(0);
    let short_tags = ini_bool(vm, b"short_open_tag");
    let prog = match php_parser::parse_with(&src, short_tags) {
        Ok(p) => p,
        Err(e) => {
            let msg = crate::builtins::parse_error::zend_message(&e, &src);
            vm.error_at(
                crate::vm::E::PARSE,
                &msg,
                ZStr::from_slice(&resolved),
                e.line,
            );
            return Zval::Bool(false);
        }
    };
    let compiled = {
        let env = crate::vm::Env { vm };
        crate::compiled_cache::compile_for_index(&env, &prog, &resolved, &src, short_tags)
    };
    match compiled {
        Ok((cf, _warnings, maybe_entry)) => {
            if vm.in_preload {
                for f in &cf.functions {
                    vm.declare_function(f.clone());
                }
                for c in &cf.classes {
                    vm.ext.opcache.preload_pending_classes.push(c.clone());
                }
                for c in &cf.main.classes {
                    if c.flags & crate::class::cflags::ANON != 0 {
                        vm.ext.opcache.preload_anon_classes.push(c.clone());
                    } else {
                        vm.ext.opcache.preload_pending_classes.push(c.clone());
                    }
                }
                collect_preload_anons(vm, &cf);
            }
            record_cached_script(
                vm,
                raw.as_bytes(),
                &resolved,
                mtime,
                (src.len() as u64).saturating_mul(8).max(4096),
                maybe_entry,
            );
            Zval::Bool(true)
        }
        Err(e) => {
            let fname = ZStr::from_slice(&resolved);
            vm.error_at(
                if e.parse {
                    crate::vm::E::PARSE
                } else {
                    crate::vm::E::COMPILE_ERROR
                },
                &e.msg,
                fname,
                e.line,
            );
            Zval::Bool(false)
        }
    }
}

fn opcache_jit_blacklist(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    // php-rs does not use a JIT compiler; blacklisting a closure from JIT is a no-op.
    Zval::Null
}

fn opcache_get_configuration(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut directives = ZArray::new();
    for spec in OPCACHE_INI_SPECS {
        let key = spec.name.as_bytes();
        let val = match spec.kind {
            IniValueKind::Bool => Zval::Bool(ini_bool(vm, key)),
            IniValueKind::Int(default) => Zval::Long(ini_i64(vm, key, default)),
            IniValueKind::Float(default) => {
                Zval::Double(ini_str(vm, key).trim().parse::<f64>().unwrap_or(default))
            }
            IniValueKind::SizeBytes => Zval::Long(parse_size_bytes(&ini_str(vm, key))),
            IniValueKind::Str => Zval::Str(ZStr::from(ini_str(vm, key))),
            IniValueKind::ValidatedLogVerbosity => Zval::Long(vm.ext.opcache.log_verbosity_level),
            IniValueKind::ValidatedMemoryConsumption => {
                Zval::Long(vm.ext.opcache.memory_consumption)
            }
            IniValueKind::ValidatedInternedStrings => {
                Zval::Long(vm.ext.opcache.interned_strings_buffer)
            }
            IniValueKind::ValidatedMaxAcceleratedFiles => {
                Zval::Long(vm.ext.opcache.max_accelerated_files)
            }
            IniValueKind::ValidatedMaxWastedPercentage => {
                Zval::Double(vm.ext.opcache.max_wasted_percentage)
            }
        };
        directives.set(Key::Str(ZStr::from(spec.name)), val);
    }

    let mut version = ZArray::new();
    version.set(
        Key::Str(ZStr::from("version")),
        Zval::Str(ZStr::from(crate::builtins::constants::PHP_VERSION)),
    );
    version.set(
        Key::Str(ZStr::from("opcache_product_name")),
        Zval::Str(ZStr::from("Zend OPcache")),
    );

    let mut blacklist = ZArray::new();
    for entry in &vm.ext.opcache.blacklist {
        blacklist.push(Zval::Str(ZStr::from_slice(entry)));
    }

    let mut out = ZArray::new();
    out.set(Key::Str(ZStr::from("directives")), Zval::arr(directives));
    out.set(Key::Str(ZStr::from("version")), Zval::arr(version));
    out.set(Key::Str(ZStr::from("blacklist")), Zval::arr(blacklist));
    Zval::arr(out)
}

fn opcache_get_status(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !vm.ext.opcache.enabled {
        return Zval::Bool(false);
    }
    let include_scripts = args.is_empty() || bool_val(&arg(args, 0));

    let (
        scripts_list,
        manual_restarts,
        restart_pending,
        start_time,
        last_restart_time,
        hits,
        misses,
        bl_misses,
    ) = {
        let store = local_store().lock().unwrap();
        let mut map: HashMap<Vec<u8>, (u64, u64, i64, i64)> = HashMap::new();
        for (path, m) in &store.scripts {
            if !m.invalidated {
                map.insert(
                    path.clone(),
                    (
                        m.hits,
                        m.memory_consumption,
                        m.last_used_timestamp,
                        m.timestamp,
                    ),
                );
            }
        }
        #[cfg(unix)]
        let (
            manual_restarts,
            restart_pending,
            start_time,
            last_restart_time,
            hits,
            misses,
            bl_misses,
        ) = {
            let mut manual_restarts = store.manual_restarts;
            let mut restart_pending = store.restart_pending;
            let mut start_time = store.start_time;
            let mut last_restart_time = store.last_restart_time;
            let mut hits = store.hits;
            let mut misses = store.misses;
            let mut bl_misses = store.blacklist_misses;
            let _ = shm::with_lock(|t| {
                for (p, h, mem, lu, mt) in t.snapshot_scripts() {
                    map.entry(p).or_insert((h, mem, lu, mt));
                }
                manual_restarts = manual_restarts.max(t.manual_restarts);
                restart_pending = restart_pending || t.restart_pending != 0;
                start_time = t.start_time;
                last_restart_time = last_restart_time.max(t.last_restart_time);
                hits = hits.max(t.hits);
                misses = misses.max(t.misses);
                bl_misses = bl_misses.max(t.blacklist_misses);
            });
            (
                manual_restarts,
                restart_pending,
                start_time,
                last_restart_time,
                hits,
                misses,
                bl_misses,
            )
        };
        #[cfg(not(unix))]
        let (
            manual_restarts,
            restart_pending,
            start_time,
            last_restart_time,
            hits,
            misses,
            bl_misses,
        ) = (
            store.manual_restarts,
            store.restart_pending,
            store.start_time,
            store.last_restart_time,
            store.hits,
            store.misses,
            store.blacklist_misses,
        );
        (
            map,
            manual_restarts,
            restart_pending,
            start_time,
            last_restart_time,
            hits,
            misses,
            bl_misses,
        )
    };

    let mut out = ZArray::new();
    out.set(
        Key::Str(ZStr::from("opcache_enabled")),
        Zval::Bool(!vm.ext.opcache.file_cache_only),
    );
    let file_cache_dir = ini_str(vm, b"opcache.file_cache");
    if !file_cache_dir.trim().is_empty() {
        out.set(
            Key::Str(ZStr::from("file_cache")),
            Zval::Str(ZStr::from(file_cache_dir)),
        );
    }
    out.set(
        Key::Str(ZStr::from("file_cache_only")),
        Zval::Bool(vm.ext.opcache.file_cache_only),
    );
    out.set(Key::Str(ZStr::from("cache_full")), Zval::Bool(false));
    out.set(
        Key::Str(ZStr::from("restart_pending")),
        Zval::Bool(restart_pending),
    );
    out.set(
        Key::Str(ZStr::from("restart_in_progress")),
        Zval::Bool(false),
    );

    let total_mem = vm.ext.opcache.memory_consumption;
    let used_mem: i64 = scripts_list
        .values()
        .map(|(_, mem, _, _)| *mem as i64)
        .sum::<i64>()
        .min(total_mem);
    let free_mem = (total_mem - used_mem).max(0);
    let mut mem_usage = ZArray::new();
    mem_usage.set(Key::Str(ZStr::from("used_memory")), Zval::Long(used_mem));
    mem_usage.set(Key::Str(ZStr::from("free_memory")), Zval::Long(free_mem));
    mem_usage.set(Key::Str(ZStr::from("wasted_memory")), Zval::Long(0));
    mem_usage.set(
        Key::Str(ZStr::from("current_wasted_percentage")),
        Zval::Double(0.0),
    );
    out.set(Key::Str(ZStr::from("memory_usage")), Zval::arr(mem_usage));

    let interned_size = vm
        .ext
        .opcache
        .interned_strings_buffer
        .saturating_mul(1024 * 1024);
    let interned_used = (interned_size / 64).min(interned_size);
    let interned_free = interned_size - interned_used;
    let mut interned = ZArray::new();
    interned.set(
        Key::Str(ZStr::from("buffer_size")),
        Zval::Long(interned_size),
    );
    interned.set(
        Key::Str(ZStr::from("used_memory")),
        Zval::Long(interned_used),
    );
    interned.set(
        Key::Str(ZStr::from("free_memory")),
        Zval::Long(interned_free),
    );
    interned.set(Key::Str(ZStr::from("number_of_strings")), Zval::Long(0));
    out.set(
        Key::Str(ZStr::from("interned_strings_usage")),
        Zval::arr(interned),
    );

    let num_scripts = scripts_list.len() as i64;
    let total_lookups = hits + misses;
    let hit_rate = if total_lookups > 0 {
        (hits as f64) * 100.0 / (total_lookups as f64)
    } else {
        0.0
    };
    let mut stats = ZArray::new();
    stats.set(
        Key::Str(ZStr::from("num_cached_scripts")),
        Zval::Long(num_scripts),
    );
    stats.set(
        Key::Str(ZStr::from("num_cached_keys")),
        Zval::Long(num_scripts),
    );
    stats.set(
        Key::Str(ZStr::from("max_cached_keys")),
        Zval::Long(vm.ext.opcache.max_accelerated_files),
    );
    stats.set(Key::Str(ZStr::from("hits")), Zval::Long(hits as i64));
    stats.set(Key::Str(ZStr::from("start_time")), Zval::Long(start_time));
    stats.set(
        Key::Str(ZStr::from("last_restart_time")),
        Zval::Long(last_restart_time),
    );
    stats.set(Key::Str(ZStr::from("oom_restarts")), Zval::Long(0));
    stats.set(Key::Str(ZStr::from("hash_restarts")), Zval::Long(0));
    stats.set(
        Key::Str(ZStr::from("manual_restarts")),
        Zval::Long(manual_restarts as i64),
    );
    stats.set(Key::Str(ZStr::from("misses")), Zval::Long(misses as i64));
    stats.set(
        Key::Str(ZStr::from("blacklist_misses")),
        Zval::Long(bl_misses as i64),
    );
    stats.set(
        Key::Str(ZStr::from("blacklist_miss_ratio")),
        Zval::Double(0.0),
    );
    stats.set(
        Key::Str(ZStr::from("opcache_hit_rate")),
        Zval::Double(hit_rate),
    );
    out.set(Key::Str(ZStr::from("opcache_statistics")), Zval::arr(stats));

    let mut jit = ZArray::new();
    jit.set(Key::Str(ZStr::from("enabled")), Zval::Bool(false));
    jit.set(Key::Str(ZStr::from("on")), Zval::Bool(false));
    jit.set(Key::Str(ZStr::from("kind")), Zval::Long(0));
    jit.set(Key::Str(ZStr::from("opt_level")), Zval::Long(0));
    jit.set(Key::Str(ZStr::from("opt_flags")), Zval::Long(0));
    jit.set(Key::Str(ZStr::from("buffer_size")), Zval::Long(0));
    jit.set(Key::Str(ZStr::from("buffer_free")), Zval::Long(0));
    out.set(Key::Str(ZStr::from("jit")), Zval::arr(jit));

    if include_scripts {
        let mut scripts = ZArray::new();
        for (path, (shits, mem, last_used, mtime)) in scripts_list {
            let mut info = ZArray::new();
            info.set(
                Key::Str(ZStr::from("full_path")),
                Zval::Str(ZStr::from_slice(&path)),
            );
            info.set(Key::Str(ZStr::from("hits")), Zval::Long(shits as i64));
            info.set(
                Key::Str(ZStr::from("memory_consumption")),
                Zval::Long(mem as i64),
            );
            info.set(
                Key::Str(ZStr::from("last_used")),
                Zval::Str(ZStr::from("Thu Jan  1 00:00:00 1970")),
            );
            info.set(
                Key::Str(ZStr::from("last_used_timestamp")),
                Zval::Long(last_used),
            );
            info.set(Key::Str(ZStr::from("timestamp")), Zval::Long(mtime));
            info.set(Key::Str(ZStr::from("revalidate")), Zval::Long(0));
            scripts.set(Key::Str(ZStr::from_slice(&path)), Zval::arr(info));
        }
        out.set(Key::Str(ZStr::from("scripts")), Zval::arr(scripts));
    }

    Zval::arr(out)
}

// ---- Preloading (`opcache.preload`) ----------------------------------------------------------

/// Collect anonymous class declarations nested inside functions/methods of a
/// compiled file so post-preload validation can warn about unlinkable ones.
pub(crate) fn collect_preload_anons(vm: &mut Vm, cf: &crate::compile::CompiledFile) {
    fn walk_oa(vm: &mut Vm, oa: &crate::opcode::OpArray) {
        for c in &oa.classes {
            if c.flags & crate::class::cflags::ANON != 0 {
                vm.ext.opcache.preload_anon_classes.push(c.clone());
            }
            for m in &c.methods {
                if let Some(moa) = m.op_array() {
                    walk_oa(vm, moa);
                }
            }
        }
        for cl in &oa.funcs {
            if let Some(coa) = cl.op_array() {
                walk_oa(vm, coa);
            }
        }
    }
    walk_oa(vm, &cf.main);
    for f in &cf.functions {
        if let Some(foa) = f.op_array() {
            walk_oa(vm, foa);
        }
    }
    for c in &cf.classes {
        for m in &c.methods {
            if let Some(moa) = m.op_array() {
                walk_oa(vm, moa);
            }
        }
    }
}

/// Execute `opcache.preload` during startup before the main script is compiled.
pub(crate) fn run_preload(vm: &mut Vm, preload_path: &[u8]) {
    if !vm.ext.opcache.enabled || preload_path.is_empty() {
        return;
    }

    // Warn when `opcache.preload_user` is configured under a non-root user.
    let preload_user = ini_str(vm, b"opcache.preload_user");
    if !preload_user.trim().is_empty() {
        #[cfg(unix)]
        let is_root = unsafe { libc::geteuid() == 0 };
        #[cfg(not(unix))]
        let is_root = false;
        if !is_root {
            accel_log(
                vm,
                2,
                "\"opcache.preload_user\" is ignored because the current user is not \"root\"",
            );
        }
    }

    let pre_constants: std::collections::HashSet<ZStr> = vm.constants.keys().cloned().collect();
    vm.in_preload = true;

    // Resolve and read the preload file.
    let resolved = resolve_script_path(vm, preload_path);
    let src = match std::fs::read(String::from_utf8_lossy(&resolved).as_ref()) {
        Ok(bytes) => bytes,
        Err(_) => {
            vm.in_preload = false;
            return;
        }
    };

    // Compile the preload script. Parse errors are fatal before the main script.
    let oa = match vm.compile_source_ex(&src, &resolved, false) {
        Ok(oa) => oa,
        Err(crate::vm::include::CompileFail::Parse(msg, line)) => {
            vm.in_preload = false;
            vm.error_at(crate::vm::E::PARSE, &msg, ZStr::from_slice(&resolved), line);
            vm.exit_status = 255;
            vm.bailout = true;
            vm.exiting = true;
            return;
        }
        Err(_) => {
            vm.in_preload = false;
            vm.exit_status = 255;
            vm.bailout = true;
            vm.exiting = true;
            return;
        }
    };

    // Execute the preload script in its own startup frame, preserving the
    // initial root frame for the main request.
    let saved_frames = std::mem::take(&mut vm.frames);
    let main = crate::func::FuncRef::new(crate::func::Func {
        name: ZStr::empty(),
        scope: None,
        flags: 0,
        params: Vec::new(),
        required: 0,
        ret_type: None,
        body: crate::func::FuncBody::User(oa.clone()),
        attrs: Vec::new(),
        doc: None,
        line_start: 0,
        line_end: 0,
        trait_scope: None,
        hook: None,
        statics: Default::default(),
    });
    let mut f = crate::vm::Frame::new(main, Some(oa));
    f.flags = crate::vm::fflags::MAIN | crate::vm::fflags::NESTED;
    vm.frames.push(f);
    vm.create_jit_globals();
    vm.execute(0);
    if vm.exception.is_some() && !vm.exiting {
        vm.uncaught_exception();
    }

    // Run shutdown functions registered during preload before the main script.
    if !vm.bailout {
        vm.run_shutdown_functions();
    }
    vm.shutdown_functions.clear();

    // Clear request-local handlers/state before post-preload class linking.
    vm.error_handlers.clear();
    vm.exception_handler = Zval::Undef;
    vm.autoloaders.clear();
    vm.included.clear();
    vm.included_order.clear();
    vm.frames = saved_frames;
    vm.exception = None;

    if vm.bailout || vm.exiting {
        vm.in_preload = false;
        return;
    }

    fn with_preload_linking<R>(vm: &mut Vm, f: impl FnOnce(&mut Vm) -> R) -> R {
        let prev = vm.ext.opcache.preload_linking;
        vm.ext.opcache.preload_linking = true;
        vm.ext.opcache.preload_link_error = None;
        let out = f(vm);
        vm.ext.opcache.preload_linking = prev;
        vm.exception = None;
        out
    }

    // Link classes queued via `opcache_compile_file()` in dependency order.
    let mut pending = std::mem::take(&mut vm.ext.opcache.preload_pending_classes);
    loop {
        let mut next_round = Vec::new();
        let mut progress = false;
        for decl in pending {
            let lc = decl.name.to_ascii_lowercase();
            if vm.classes.contains_key(&lc) {
                progress = true;
                continue;
            }
            let linked = with_preload_linking(vm, |vm| vm.declare_class_ref(&decl, true));
            if linked.is_some() {
                progress = true;
            } else {
                next_round.push(decl);
            }
        }
        pending = next_round;
        if !progress || pending.is_empty() {
            break;
        }
    }
    // Emit warnings for any classes that still could not be linked.
    for decl in pending {
        let lc = decl.name.to_ascii_lowercase();
        if vm.classes.contains_key(&lc) {
            continue;
        }
        let _ = with_preload_linking(vm, |vm| vm.declare_class_ref(&decl, true));
        let (reason, err_file, err_line) =
            vm.ext.opcache.preload_link_error.take().unwrap_or_else(|| {
                (
                    "Unresolved dependency".to_string(),
                    decl.filename.clone(),
                    decl.line_start,
                )
            });
        vm.error_at(
            crate::vm::E::WARNING,
            &format!(
                "Can't preload unlinked class {}: {reason}",
                decl.name.c_str()
            ),
            err_file,
            err_line,
        );
    }

    // Validate anonymous classes collected from preloaded files.
    let anons = std::mem::take(&mut vm.ext.opcache.preload_anon_classes);
    let mut seen_anons = std::collections::HashSet::new();
    for decl in anons {
        if !seen_anons.insert((decl.filename.clone(), decl.line_start)) {
            continue;
        }
        let mut reason = None;
        if let Some(p) = &decl.parent {
            let plc = p.to_ascii_lowercase();
            if !vm.classes.contains_key(&plc)
                && !crate::builtins::classes::is_builtin_class(vm, &plc)
            {
                reason = Some(format!("Unknown parent {}", p.c_str()));
            }
        }
        if reason.is_none() {
            for iface in &decl.interfaces {
                let ilc = iface.to_ascii_lowercase();
                if !vm.classes.contains_key(&ilc)
                    && !crate::builtins::classes::is_builtin_class(vm, &ilc)
                {
                    reason = Some(format!("Unknown interface {}", iface.c_str()));
                    break;
                }
            }
        }
        if reason.is_none() {
            for tr in &decl.traits {
                let tlc = tr.to_ascii_lowercase();
                if !vm.classes.contains_key(&tlc)
                    && !crate::builtins::classes::is_builtin_class(vm, &tlc)
                {
                    reason = Some(format!("Unknown trait {}", tr.c_str()));
                    break;
                }
            }
        }
        if let Some(reason) = reason {
            let display_name = match &decl.parent {
                Some(p) => format!("{}@anonymous", p.c_str()),
                None => "class@anonymous".to_string(),
            };
            vm.error_at(
                crate::vm::E::WARNING,
                &format!("Can't preload unlinked class {display_name}: {reason}"),
                decl.filename.clone(),
                decl.line_start,
            );
        }
    }

    // Reset function/method static variables, class defaults & static properties,
    // and remove preload-only global constants so the main request starts fresh.
    for func in vm.functions.values() {
        *func.statics.borrow_mut() = Default::default();
    }
    for ce in vm.classes.values() {
        if ce.is_internal() {
            continue;
        }
        for method in ce.methods.values() {
            *method.statics.borrow_mut() = Default::default();
        }
        ce.defaults.borrow_mut().clear();
        ce.defaults_ready.set(false);
        for s in &ce.statics {
            *s.borrow_mut() = Zval::Undef;
        }
        ce.statics_ready.set(false);
    }
    vm.constants.retain(|k, _| pre_constants.contains(k));

    // Record preloaded functions & classes so re-including a preloaded file
    // does not trigger "Cannot redeclare" fatal errors.
    let preloaded_fns: Vec<(Vec<u8>, (ZStr, u32))> = vm
        .functions
        .iter()
        .filter_map(|(k, f)| {
            f.op_array()
                .map(|oa| (k.as_bytes().to_vec(), (oa.filename.clone(), f.line_start)))
        })
        .collect();
    for (k, loc) in preloaded_fns {
        vm.ext.opcache.preloaded_functions.insert(k, loc);
    }
    let preloaded_cls: Vec<(Vec<u8>, (ZStr, u32))> = vm
        .classes
        .iter()
        .filter_map(|(k, ce)| {
            if ce.is_internal() {
                None
            } else {
                ce.filename
                    .as_ref()
                    .map(|f| (k.as_bytes().to_vec(), (f.clone(), ce.line_start)))
            }
        })
        .collect();
    for (k, loc) in preloaded_cls {
        vm.ext.opcache.preloaded_classes.insert(k, loc);
    }

    vm.in_preload = false;
}
