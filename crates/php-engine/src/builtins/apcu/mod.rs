//! PECL APCu 5.2-compatible user cache for php-rs.
//!
//! The cache is process-wide and shared by every worker thread. Allocations
//! run under `crate::mem::pause()` so they stay outside request heap limits.

#![forbid(unsafe_code)]

mod iterator;
mod serializer;
mod store;
mod value;

#[cfg(all(
    not(target_os = "wasi"),
    any(feature = "ext-zstd", feature = "ext-lz4", feature = "ext-brotli")
))]
pub(crate) use serializer::{Codec, register as register_codec};

use std::cell::{Cell, OnceCell};
use std::sync::{Arc, Mutex, OnceLock};

use crate::array::{Key, ZArray};
use crate::builtins::BuiltinClass;
use crate::extension::{
    ClassDefinition, ConstantDefinition, ExtensionDefinition, FunctionDefinition, IniAccess,
    IniDefinition, IniStage, ProcessContext, ProcessData,
};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::ext_kit::{self, assign_ref_arg, info_rows, ini_bool, ini_int, ini_str};
use super::{arg, has_arg};
use iterator::{
    construct as iterator_construct, current as iterator_current, delete_iterator, get_total_count,
    get_total_hits, get_total_size, key as iterator_key, next as iterator_next,
    rewind as iterator_rewind, valid as iterator_valid,
};
use store::{ApcuCache, CacheConfig, CacheEntry, owner_id, unix_now};
use value::{FreezeError, freeze, thaw};

pub(super) const APC_LIST_ACTIVE: i64 = 1;
pub(super) const APC_LIST_DELETED: i64 = 2;
pub(super) const APC_ITER_ALL: i64 = 0xffff_ffff;

const VERSION: &str = "5.2.0";

const INI: &[IniDefinition] = &[
    ini_sys("apc.enabled", "1"),
    ini_sys("apc.shm_size", "32M"),
    ini_sys("apc.entries_hint", "0"),
    ini_sys("apc.gc_ttl", "3600"),
    ini_sys("apc.ttl", "0"),
    ini_sys("apc.expunge_threshold", "0.5"),
    ini_sys("apc.mmap_file_mask", ""),
    ini_sys("apc.mmap_hugepage_size", "0"),
    ini_sys("apc.enable_cli", "0"),
    ini_sys("apc.slam_defense", "0"),
    ini_sys("apc.preload_path", ""),
    ini_sys("apc.coredump_unmap", "0"),
    IniDefinition {
        name: "apc.use_request_time",
        default: Some(b"0"),
        access: IniAccess::ALL,
        on_modify: Some(modify_use_request_time),
    },
    ini_sys("apc.serializer", "php"),
];

const fn ini_sys(name: &'static str, default: &'static str) -> IniDefinition {
    ext_kit::ini(name, default, IniAccess::SYSTEM)
}

const CONSTANTS: &[ConstantDefinition] = ext_int_constants![
    APC_LIST_ACTIVE = APC_LIST_ACTIVE,
    APC_LIST_DELETED = APC_LIST_DELETED,
    APC_ITER_TYPE = iterator::APC_ITER_TYPE,
    APC_ITER_KEY = iterator::APC_ITER_KEY,
    APC_ITER_VALUE = iterator::APC_ITER_VALUE,
    APC_ITER_NUM_HITS = iterator::APC_ITER_NUM_HITS,
    APC_ITER_MTIME = iterator::APC_ITER_MTIME,
    APC_ITER_CTIME = iterator::APC_ITER_CTIME,
    APC_ITER_DTIME = iterator::APC_ITER_DTIME,
    APC_ITER_ATIME = iterator::APC_ITER_ATIME,
    APC_ITER_REFCOUNT = iterator::APC_ITER_REFCOUNT,
    APC_ITER_MEM_SIZE = iterator::APC_ITER_MEM_SIZE,
    APC_ITER_TTL = iterator::APC_ITER_TTL,
    APC_ITER_NONE = iterator::APC_ITER_NONE,
    APC_ITER_ALL = APC_ITER_ALL,
];

const FUNCTIONS: &[FunctionDefinition] = ext_functions! {
    apcu_clear_cache "(): bool",
    apcu_cache_info "(bool $limited = false): array|false",
    apcu_key_info "(string $key): ?array",
    apcu_sma_info "(bool $limited = false): array|false",
    apcu_enabled "(): bool",
    apcu_store "($key, $var = null, int $ttl = 0): array|bool",
    apcu_add "($key, $var = null, int $ttl = 0): array|bool",
    apcu_inc "(string $key, int $step = 1, &$success = null, int $ttl = 0): int|false",
    apcu_dec "(string $key, int $step = 1, &$success = null, int $ttl = 0): int|false",
    apcu_cas "(string $key, int $old, int $new): bool",
    apcu_fetch "($key, &$success = null): mixed",
    apcu_exists "($key): array|bool",
    apcu_delete "($key): array|bool",
    apcu_entry "(string $key, callable $callback, int $ttl = 0): mixed",
};

static ITERATOR_CLASS: BuiltinClass = BuiltinClass {
    no_clone: true,
    ..BuiltinClass::new(
        "apcuiterator",
        &[
            ("__construct", iterator_construct),
            ("rewind", iterator_rewind),
            ("next", iterator_next),
            ("valid", iterator_valid),
            ("key", iterator_key),
            ("current", iterator_current),
            ("gettotalhits", get_total_hits),
            ("gettotalsize", get_total_size),
            ("gettotalcount", get_total_count),
        ],
    )
};

const CLASSES: &[ClassDefinition] = &[ClassDefinition {
    name: "APCUIterator",
    declaration: r#"
/** @not-serializable */
class APCUIterator implements Iterator {
    public function __construct($search = null, int $format = 4294967295, int $chunk_size = 0, int $list = 1) {}
    public function rewind(): void {}
    public function next(): void {}
    public function valid(): bool {}
    public function key(): string|int {}
    public function current(): mixed {}
    public function getTotalHits(): int {}
    public function getTotalSize(): int {}
    public function getTotalCount(): int {}
}
"#,
    handlers: &ITERATOR_CLASS,
    clone: None,
}];

struct ApcuProcess {
    cache: Mutex<Option<Arc<ApcuCache>>>,
}

impl ApcuProcess {
    fn new() -> Self {
        Self {
            cache: Mutex::new(None),
        }
    }

    /// Keep the first cache published by any worker.
    fn publish(&self, cache: Arc<ApcuCache>) -> Arc<ApcuCache> {
        let mut slot = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(slot.get_or_insert(cache))
    }

    fn get(&self) -> Option<Arc<ApcuCache>> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

struct ApcuRequest {
    enabled: bool,
    /// Resolved once per request so hot paths skip the process lookup.
    cache: OnceCell<Arc<ApcuCache>>,
    codec: Option<serializer::Codec>,
    use_request_time: Cell<bool>,
    request_time: Cell<i64>,
}

fn request(vm: &mut Vm) -> Option<std::rc::Rc<ApcuRequest>> {
    vm.extension_state(b"apcu")
        .ok()?
        .data::<ApcuRequest>()
        .ok()
        .flatten()
}

fn active_codec(vm: &mut Vm) -> Option<serializer::Codec> {
    match request(vm) {
        Some(data) => data.codec,
        None => serializer::active(vm),
    }
}

fn modify_use_request_time(
    vm: &mut Vm,
    _name: &'static str,
    value: Option<&[u8]>,
    stage: IniStage,
) -> bool {
    // Request startup reads the initial value itself.
    if stage != IniStage::Startup
        && let Some(data) = request(vm)
    {
        data.use_request_time
            .set(value.is_some_and(ext_kit::parse_ini_bool));
    }
    true
}

thread_local! {
    static ENTRY_LEVEL: Cell<u32> = const { Cell::new(0) };
}

static ENTRY_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn entry_lock() -> &'static Mutex<()> {
    ENTRY_LOCK.get_or_init(|| Mutex::new(()))
}

fn init_process(_ctx: &ProcessContext<'_>) -> Result<ProcessData, String> {
    Ok(ProcessData::new(ApcuProcess::new))
}

fn on_request_start(vm: &mut Vm) {
    let data = ApcuRequest {
        enabled: runtime_enabled(vm),
        cache: OnceCell::new(),
        codec: serializer::active(vm),
        use_request_time: Cell::new(ini_bool(vm, "apc.use_request_time")),
        request_time: Cell::new(0),
    };
    if let Ok(req) = vm.extension_state(b"apcu") {
        let _ = req.initialize(data);
    }
    let _ = current_cache(vm);
}

fn runtime_enabled(vm: &Vm) -> bool {
    if !ini_bool(vm, "apc.enabled") {
        return false;
    }
    if vm.sapi_name == "cli" && !ini_bool(vm, "apc.enable_cli") {
        return false;
    }
    true
}

pub(super) fn is_enabled(vm: &mut Vm) -> bool {
    request(vm).map_or_else(|| runtime_enabled(vm), |data| data.enabled)
}

fn process(vm: &Vm) -> Option<crate::extension::ProcessState<ApcuProcess>> {
    vm.extension_registry()
        .process_state::<ApcuProcess>(b"apcu")
        .ok()
        .flatten()
}

fn shm_size(vm: &Vm) -> usize {
    let mut size = ini_int(vm, "apc.shm_size");
    if size <= 0 {
        size = 32 * 1024 * 1024;
    } else if size < 1_048_576 {
        size *= 1_048_576;
    }
    size as usize
}

fn cache_config(vm: &Vm) -> CacheConfig {
    let shm = shm_size(vm);
    let hint = ini_int(vm, "apc.entries_hint");
    let nslots = if hint > 0 {
        hint as usize
    } else {
        (shm / 2048).max(512)
    };
    let threshold = ini_str(vm, "apc.expunge_threshold")
        .and_then(|s| std::str::from_utf8(s.as_bytes()).ok()?.parse().ok())
        .unwrap_or(0.5);
    CacheConfig {
        max_bytes: shm,
        nslots,
        gc_ttl: ini_int(vm, "apc.gc_ttl"),
        ttl: ini_int(vm, "apc.ttl"),
        expunge_threshold: threshold,
        slam_defense: ini_bool(vm, "apc.slam_defense"),
    }
}

fn ensure_cache(vm: &mut Vm) -> Option<Arc<ApcuCache>> {
    let process = process(vm)?;
    if let Some(cache) = process.with(|p| p.get()) {
        return Some(cache);
    }
    let config = cache_config(vm);
    let structure = config.structure_bytes();
    if structure > config.max_bytes {
        vm.error_at(
            crate::vm::errors::E::CORE_ERROR,
            &format!(
                "Unable to allocate {structure} bytes of shared memory for cache structures. Either apc.shm_size is too small or apc.entries_hint too large"
            ),
            crate::zval::ZStr::from("Unknown"),
            0,
        );
        vm.exit_status = 254;
        return None;
    }
    // Fill the cache before publishing it so other workers never observe a
    // partially preloaded store. Preloading can run PHP code, so it stays
    // outside the lock.
    let cache = Arc::new(ApcuCache::new(config));
    preload(vm, &cache);
    Some(process.with(|p| p.publish(cache)))
}

pub(super) fn current_cache(vm: &mut Vm) -> Option<Arc<ApcuCache>> {
    let Some(data) = request(vm) else {
        return if runtime_enabled(vm) {
            ensure_cache(vm)
        } else {
            None
        };
    };
    if let Some(cache) = data.cache.get() {
        return Some(Arc::clone(cache));
    }
    if !data.enabled {
        return None;
    }
    let cache = ensure_cache(vm)?;
    let _ = data.cache.set(Arc::clone(&cache));
    Some(cache)
}

pub(super) fn cache_now(vm: &mut Vm) -> i64 {
    if let Some(data) = request(vm)
        && data.use_request_time.get()
    {
        let current = data.request_time.get();
        if current != 0 {
            return current;
        }
        let now = request_unix_time(vm).unwrap_or_else(unix_now);
        data.request_time.set(now);
        return now;
    }
    unix_now()
}

fn request_unix_time(vm: &Vm) -> Option<i64> {
    let frame = vm.frames.first()?;
    let sym = frame.sym()?;
    let server = sym.get_str(b"_SERVER")?;
    match &*server {
        Zval::Arr(array) => match &*array.get_str(b"REQUEST_TIME")? {
            Zval::Long(n) => Some(*n),
            _ => None,
        },
        Zval::Ref(r) => match r.get() {
            Zval::Arr(array) => match &*array.get_str(b"REQUEST_TIME")? {
                Zval::Long(n) => Some(*n),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

fn preload(vm: &mut Vm, cache: &ApcuCache) {
    let Some(path) = ini_str(vm, "apc.preload_path") else {
        return;
    };
    let path = path.to_string_lossy();
    if path.is_empty() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(path.as_str()) else {
        return;
    };
    let now = cache_now(vm);
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        let Some(stem) = name.strip_suffix(".data") else {
            continue;
        };
        if stem.is_empty() {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else {
            continue;
        };
        // Like upstream, accept trailing bytes and skip invalid files silently.
        let Some(value) = crate::builtins::serialize::unserialize_embedded(vm, &bytes) else {
            continue;
        };
        if vm.exception.is_some() {
            continue;
        }
        if let Ok(stored) = freeze(vm, &value) {
            cache.store(stem.as_bytes(), stored, 0, true, now);
        }
    }
}

fn info(
    vm: &Vm,
    _def: &crate::builtins::extensions::ExtensionDefinition,
) -> crate::extension::InfoRows {
    let enabled = runtime_enabled(vm);
    info_rows(&[
        ("APCu Support", if enabled { "Enabled" } else { "Disabled" }),
        ("Version", VERSION),
        ("APCu Debugging", "Disabled"),
        ("MMAP Support", "Disabled"),
        (
            "Serialization Support",
            &if enabled {
                serializer::names()
            } else {
                "Disabled".to_owned()
            },
        ),
    ])
}

pub(super) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("apcu")
    .with_info(info)
    .with_version(|| VERSION)
    .with_constants(CONSTANTS)
    .with_ini(INI)
    .with_functions(FUNCTIONS)
    .with_classes(CLASSES)
    .with_process_init(init_process)
    .with_request_hooks(Some(on_request_start), None);

fn apcu_enabled(vm: &mut Vm, _args: &mut crate::args::Arguments) -> Zval {
    Zval::Bool(is_enabled(vm))
}

fn apcu_clear_cache(vm: &mut Vm, _args: &mut crate::args::Arguments) -> Zval {
    if let Some(cache) = current_cache(vm) {
        cache.clear();
    }
    Zval::Bool(true)
}

fn apcu_cache_info(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let limited = has_arg(args, 0) && ext_kit::bool_arg(vm, args, 0, false);
    let Some(cache) = current_cache(vm) else {
        ext_kit::warn(
            vm,
            "No APC info available.  Perhaps APC is not enabled? Check apc.enabled in your ini file",
        );
        return Zval::Bool(false);
    };
    let stats = cache.stats();
    let mut info = ZArray::new();
    ext_kit::put(&mut info, "num_slots", stats.nslots as i64);
    ext_kit::put(&mut info, "ttl", stats.ttl);
    ext_kit::put(&mut info, "num_hits", stats.hits as f64);
    ext_kit::put(&mut info, "num_misses", stats.misses as f64);
    ext_kit::put(&mut info, "num_inserts", stats.inserts as f64);
    ext_kit::put(&mut info, "num_entries", stats.entries as i64);
    ext_kit::put(&mut info, "cleanups", stats.cleanups);
    ext_kit::put(&mut info, "defragmentations", 0i64);
    ext_kit::put(&mut info, "expunges", stats.expunges);
    ext_kit::put(&mut info, "start_time", stats.start_time);
    ext_kit::put(&mut info, "mem_size", stats.mem_size as f64);
    ext_kit::put(&mut info, "memory_type", "mmap");
    if !limited {
        let now = cache_now(vm);
        ext_kit::put(
            &mut info,
            "cache_list",
            link_list(&cache.snapshot_active(now)),
        );
        ext_kit::put(
            &mut info,
            "deleted_list",
            link_list(&cache.snapshot_deleted(now)),
        );
        ext_kit::put(&mut info, "slot_distribution", Zval::arr(ZArray::new()));
    }
    Zval::arr(info)
}

fn link_list(entries: &[CacheEntry]) -> Zval {
    let mut list = ZArray::new();
    for entry in entries {
        let mut link = ZArray::new();
        ext_kit::put(&mut link, "info", ZStr::from_slice(&entry.key));
        ext_kit::put(&mut link, "ttl", entry.ttl);
        ext_kit::put(&mut link, "num_hits", entry.nhits as f64);
        ext_kit::put(&mut link, "mtime", entry.mtime);
        ext_kit::put(&mut link, "creation_time", entry.ctime);
        ext_kit::put(&mut link, "deletion_time", entry.dtime);
        ext_kit::put(&mut link, "access_time", entry.atime);
        ext_kit::put(&mut link, "ref_count", entry.ref_count);
        ext_kit::put(&mut link, "mem_size", entry.mem_size);
        list.push(Zval::arr(link));
    }
    Zval::arr(list)
}

fn apcu_key_info(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let key = ext_kit::str_arg(args, 0);
    let Some(cache) = current_cache(vm) else {
        return Zval::Null;
    };
    let Some(entry) = cache.key_info(key.as_bytes(), cache_now(vm)) else {
        return Zval::Null;
    };
    let mut info = ZArray::new();
    ext_kit::put(&mut info, "hits", entry.nhits);
    ext_kit::put(&mut info, "access_time", entry.atime);
    ext_kit::put(&mut info, "mtime", entry.mtime);
    ext_kit::put(&mut info, "creation_time", entry.ctime);
    ext_kit::put(&mut info, "deletion_time", entry.dtime);
    ext_kit::put(&mut info, "ttl", entry.ttl);
    ext_kit::put(&mut info, "refs", entry.ref_count);
    Zval::arr(info)
}

fn apcu_sma_info(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let limited = has_arg(args, 0) && ext_kit::bool_arg(vm, args, 0, false);
    let Some(cache) = current_cache(vm) else {
        ext_kit::warn(
            vm,
            "No APC SMA info available.  Perhaps APC is disabled via apc.enabled?",
        );
        return Zval::Bool(false);
    };
    let stats = cache.stats();
    let avail = stats.max_bytes.saturating_sub(stats.mem_size);
    let mut info = ZArray::new();
    ext_kit::put(&mut info, "num_seg", 1i64);
    ext_kit::put(&mut info, "seg_size", stats.max_bytes as f64);
    ext_kit::put(&mut info, "avail_mem", avail as f64);
    if !limited {
        let mut block = ZArray::new();
        ext_kit::put(&mut block, "size", avail as i64);
        ext_kit::put(&mut block, "offset", stats.mem_size as i64);
        let mut list = ZArray::new();
        list.push(Zval::arr(block));
        let mut blocks = ZArray::new();
        blocks.push(Zval::arr(list));
        ext_kit::put(&mut info, "block_lists", Zval::arr(blocks));
    }
    Zval::arr(info)
}

fn store_frozen(
    vm: &mut Vm,
    cache: &ApcuCache,
    key: &[u8],
    value: &Zval,
    ttl: i64,
    exclusive: bool,
) -> bool {
    let now = cache_now(vm);
    if cache.slam_reject(key, now, owner_id()) {
        return false;
    }
    match freeze(vm, value) {
        Ok(stored) => cache.store(key, stored, ttl, exclusive, now),
        Err(FreezeError::Resource) => {
            ext_kit::warn(vm, "Cannot store resources in apcu cache");
            false
        }
        Err(FreezeError::Failed) => false,
    }
}

fn key_bytes(key: &Key) -> Vec<u8> {
    match key {
        Key::Int(i) => i.to_string().into_bytes(),
        Key::Str(s) => s.as_bytes().to_vec(),
    }
}

fn store_helper(vm: &mut Vm, args: &mut crate::args::Arguments, exclusive: bool) -> Zval {
    let key = arg(args, 0).deref();
    let ttl = if has_arg(args, 2) {
        ext_kit::int_arg(args, 2, 0)
    } else {
        0
    };
    match key {
        Zval::Arr(array) => {
            let mut failed = ZArray::new();
            let cache = current_cache(vm);
            for (entry_key, value) in array.iter() {
                let name = key_bytes(&entry_key);
                let value = value.deref();
                let ok = cache
                    .as_ref()
                    .is_some_and(|cache| store_frozen(vm, cache, &name, &value, ttl, exclusive));
                if !ok {
                    failed.set((*entry_key).clone(), Zval::Long(-1));
                }
            }
            Zval::arr(failed)
        }
        Zval::Str(name) => {
            let passed = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
            if passed < 2 {
                return Zval::Bool(false);
            }
            let value = arg(args, 1);
            let Some(cache) = current_cache(vm) else {
                return Zval::Bool(false);
            };
            Zval::Bool(store_frozen(
                vm,
                &cache,
                name.as_bytes(),
                &value,
                ttl,
                exclusive,
            ))
        }
        _ => {
            let fname = if exclusive { "apc_add" } else { "apc_store" };
            ext_kit::warn(
                vm,
                format!(
                    "{fname} expects key parameter to be a string or an array of key/value pairs."
                ),
            );
            Zval::Bool(false)
        }
    }
}

fn apcu_store(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    store_helper(vm, args, false)
}

fn apcu_add(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    store_helper(vm, args, true)
}

fn update_counter(vm: &mut Vm, args: &mut crate::args::Arguments, step_sign: i64) -> Zval {
    let key = ext_kit::str_arg(args, 0);
    let step = if has_arg(args, 1) {
        ext_kit::int_arg(args, 1, 1)
    } else {
        1
    }
    .wrapping_mul(step_sign);
    let ttl = if has_arg(args, 3) {
        ext_kit::int_arg(args, 3, 0)
    } else {
        0
    };
    let result =
        current_cache(vm).and_then(|cache| cache.inc(key.as_bytes(), step, ttl, cache_now(vm)));
    if has_arg(args, 2) {
        assign_ref_arg(vm, args, 2, Zval::Bool(result.is_some()));
    }
    result.map_or(Zval::Bool(false), Zval::Long)
}

fn apcu_inc(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    update_counter(vm, args, 1)
}

fn apcu_dec(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    update_counter(vm, args, -1)
}

fn apcu_cas(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let key = ext_kit::str_arg(args, 0);
    let old = ext_kit::int_arg(args, 1, 0);
    let new = ext_kit::int_arg(args, 2, 0);
    let ok =
        current_cache(vm).is_some_and(|cache| cache.cas(key.as_bytes(), old, new, cache_now(vm)));
    Zval::Bool(ok)
}

fn fetch_one(vm: &mut Vm, cache: &ApcuCache, key: &[u8]) -> Option<Zval> {
    let stored = cache.fetch(key, cache_now(vm))?;
    Some(thaw(vm, &stored))
}

fn apcu_fetch(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let mut key = arg(args, 0).deref();
    if !matches!(key, Zval::Str(_) | Zval::Arr(_)) {
        let Some(s) = vm.to_zstr(&key) else {
            return Zval::Null;
        };
        key = Zval::Str(s);
    }
    let cache = current_cache(vm);
    let (result, success) = match key {
        Zval::Str(name) => match cache
            .as_ref()
            .and_then(|cache| fetch_one(vm, cache, name.as_bytes()))
        {
            Some(value) => (value, true),
            None => (Zval::Bool(false), false),
        },
        Zval::Arr(array) => {
            let mut out = ZArray::new();
            for (_, item) in array.iter() {
                let item = item.deref();
                if let Zval::Str(name) = item {
                    if let Some(cache) = cache.as_ref()
                        && let Some(value) = fetch_one(vm, cache, name.as_bytes())
                    {
                        out.set(Key::Str(name), value);
                    }
                } else {
                    ext_kit::warn(vm, "apc_fetch() expects a string or array of strings.");
                }
            }
            (Zval::arr(out), true)
        }
        _ => {
            ext_kit::warn(vm, "apc_fetch() expects a string or array of strings.");
            (Zval::Bool(false), false)
        }
    };
    if has_arg(args, 1) {
        assign_ref_arg(vm, args, 1, Zval::Bool(success));
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    result
}

fn apcu_exists(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let mut key = arg(args, 0).deref();
    if !matches!(key, Zval::Str(_) | Zval::Arr(_)) {
        let Some(s) = vm.to_zstr(&key) else {
            return Zval::Null;
        };
        key = Zval::Str(s);
    }
    let cache = current_cache(vm);
    let now = cache_now(vm);
    match key {
        Zval::Str(name) => Zval::Bool(
            cache
                .as_ref()
                .is_some_and(|cache| cache.exists(name.as_bytes(), now)),
        ),
        Zval::Arr(array) => {
            let mut out = ZArray::new();
            for (_, item) in array.iter() {
                let item = item.deref();
                if let Zval::Str(name) = item {
                    if cache
                        .as_ref()
                        .is_some_and(|cache| cache.exists(name.as_bytes(), now))
                    {
                        out.set(Key::Str(name), Zval::Bool(true));
                    }
                } else {
                    ext_kit::warn(vm, "apc_exists() expects a string or array of strings.");
                }
            }
            Zval::arr(out)
        }
        _ => {
            ext_kit::warn(vm, "apc_exists() expects a string or array of strings.");
            Zval::Bool(false)
        }
    }
}

fn apcu_delete(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let key = arg(args, 0).deref();
    let cache = current_cache(vm);
    let now = cache_now(vm);
    match key {
        Zval::Str(name) => Zval::Bool(
            cache
                .as_ref()
                .is_some_and(|cache| cache.delete(name.as_bytes(), now)),
        ),
        Zval::Arr(array) => {
            let mut failed = ZArray::new();
            for (_, item) in array.iter() {
                let item = item.deref();
                if let Zval::Str(name) = &item {
                    let ok = cache
                        .as_ref()
                        .is_some_and(|cache| cache.delete(name.as_bytes(), now));
                    if !ok {
                        failed.push(item);
                    }
                } else {
                    ext_kit::warn(
                        vm,
                        "apc_delete() expects a string, array of strings, or APCIterator instance",
                    );
                    failed.push(item);
                }
            }
            Zval::arr(failed)
        }
        Zval::Obj(object) => Zval::Bool(delete_iterator(vm, &object)),
        _ => {
            ext_kit::warn(
                vm,
                "apc_delete() expects a string, array of strings, or APCIterator instance",
            );
            Zval::Bool(false)
        }
    }
}

fn apcu_entry(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let key = ext_kit::str_arg(args, 0);
    let callback = arg(args, 1);
    let ttl = if has_arg(args, 2) {
        ext_kit::int_arg(args, 2, 0)
    } else {
        0
    };
    let Some(cache) = current_cache(vm) else {
        return Zval::Null;
    };

    let nested = ENTRY_LEVEL.with(|level| level.get() > 0);
    let _guard = if nested {
        None
    } else {
        Some(entry_lock().lock().unwrap_or_else(|e| e.into_inner()))
    };
    ENTRY_LEVEL.with(|level| level.set(level.get() + 1));

    let result = if let Some(value) = fetch_one(vm, &cache, key.as_bytes()) {
        value
    } else {
        match vm.call_value(&callback, vec![Zval::Str(key.clone())]) {
            Some(value) if vm.exception.is_none() => {
                let _ = store_frozen(vm, &cache, key.as_bytes(), &value, ttl, true);
                value
            }
            _ => Zval::Null,
        }
    };

    ENTRY_LEVEL.with(|level| level.set(level.get().saturating_sub(1)));
    result
}
