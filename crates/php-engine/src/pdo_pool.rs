//! Process-wide persistent PDO connection pool governance, idle/LRU eviction,
//! and Prometheus/PHP telemetry (`phprs_pdo_pool_*`).
//!
//! Each PHP worker thread owns its thread-local `PERSISTENT` PDO handle cache
//! (preserving Zend's zero-lock single-threaded driver ownership for SQLite,
//! MySQL, PostgreSQL, and DBLib), while this module coordinates:
//! - Process-wide atomic metrics (`open_connections`, `hits`, `misses`,
//!   `liveness_failures`, `idle_evictions`, `lru_evictions`, `txn_rollbacks`,
//!   `clears`) readable with zero locking from `/metrics` and `/__health`.
//! - Configurable per-worker capacity (`max_per_worker`, LRU eviction), idle
//!   timeout (`idle_timeout_ms`), and max connection age (`max_lifetime_ms`).
//! - Epoch-based cross-worker invalidation (`clear_generation`) so
//!   `phprs_pdo_pool_clear(true)` cleanly flushes every worker thread's cache.
//! - Lazy PHP builtins (`phprs_pdo_pool_*`) materialized in `Vm::find_function`
//!   *only* when `vm.pdo_pool_enabled` is true, preserving 100% `php -n` parity.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::array::{Key, ZArray};
use crate::constexpr::CExpr;
use crate::func::{BuiltinFn, Func, FuncBody, ParamInfo, acc};
use crate::types::{TypeDecl, mask};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// Default per-worker persistent connection cap for `php-rs serve`.
pub const SERVE_DEFAULT_MAX_PER_WORKER: usize = 32;
/// Default idle timeout for `php-rs serve` (5 minutes).
pub const SERVE_DEFAULT_IDLE_TIMEOUT_MS: u64 = 300_000;

/// Runtime bounds for the persistent PDO connection pool.
///
/// A value of `0` disables the corresponding limit (the default for plain
/// `php -n` CLI invocations, ensuring zero behavioral divergence from Zend).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PdoPoolConfig {
    pub max_per_worker: usize,
    pub idle_timeout_ms: u64,
    pub max_lifetime_ms: u64,
}

impl PdoPoolConfig {
    pub fn serve_default() -> Self {
        Self {
            max_per_worker: SERVE_DEFAULT_MAX_PER_WORKER,
            idle_timeout_ms: SERVE_DEFAULT_IDLE_TIMEOUT_MS,
            max_lifetime_ms: 0,
        }
    }
}

/// Process-wide snapshot of persistent PDO connection pool telemetry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PdoPoolStats {
    pub open_connections: usize,
    pub worker_connections: usize,
    pub hits: u64,
    pub misses: u64,
    pub liveness_failures: u64,
    pub idle_evictions: u64,
    pub lru_evictions: u64,
    pub txn_rollbacks: u64,
    pub clears: u64,
    pub clear_generation: u64,
    pub max_per_worker: usize,
    pub idle_timeout_ms: u64,
    pub max_lifetime_ms: u64,
}

static CFG_MAX_PER_WORKER: AtomicUsize = AtomicUsize::new(0);
static CFG_IDLE_TIMEOUT_MS: AtomicU64 = AtomicU64::new(0);
static CFG_MAX_LIFETIME_MS: AtomicU64 = AtomicU64::new(0);

static STAT_OPEN_CONNS: AtomicUsize = AtomicUsize::new(0);
static STAT_HITS: AtomicU64 = AtomicU64::new(0);
static STAT_MISSES: AtomicU64 = AtomicU64::new(0);
static STAT_LIVENESS_FAILURES: AtomicU64 = AtomicU64::new(0);
static STAT_IDLE_EVICTIONS: AtomicU64 = AtomicU64::new(0);
static STAT_LRU_EVICTIONS: AtomicU64 = AtomicU64::new(0);
static STAT_TXN_ROLLBACKS: AtomicU64 = AtomicU64::new(0);
static STAT_CLEARS: AtomicU64 = AtomicU64::new(0);
static CLEAR_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Apply process-wide persistent PDO pool limits.
pub fn configure(cfg: PdoPoolConfig) {
    CFG_MAX_PER_WORKER.store(cfg.max_per_worker, Ordering::Release);
    CFG_IDLE_TIMEOUT_MS.store(cfg.idle_timeout_ms, Ordering::Release);
    CFG_MAX_LIFETIME_MS.store(cfg.max_lifetime_ms, Ordering::Release);
}

/// Read the active process-wide persistent PDO pool limits.
#[inline]
pub fn config() -> PdoPoolConfig {
    PdoPoolConfig {
        max_per_worker: CFG_MAX_PER_WORKER.load(Ordering::Acquire),
        idle_timeout_ms: CFG_IDLE_TIMEOUT_MS.load(Ordering::Acquire),
        max_lifetime_ms: CFG_MAX_LIFETIME_MS.load(Ordering::Acquire),
    }
}

/// Capture process-wide persistent PDO pool metrics (plus current thread count).
pub fn stats() -> PdoPoolStats {
    let cfg = config();
    PdoPoolStats {
        open_connections: STAT_OPEN_CONNS.load(Ordering::Relaxed),
        worker_connections: crate::builtins::pdo::worker_persistent_count(),
        hits: STAT_HITS.load(Ordering::Relaxed),
        misses: STAT_MISSES.load(Ordering::Relaxed),
        liveness_failures: STAT_LIVENESS_FAILURES.load(Ordering::Relaxed),
        idle_evictions: STAT_IDLE_EVICTIONS.load(Ordering::Relaxed),
        lru_evictions: STAT_LRU_EVICTIONS.load(Ordering::Relaxed),
        txn_rollbacks: STAT_TXN_ROLLBACKS.load(Ordering::Relaxed),
        clears: STAT_CLEARS.load(Ordering::Relaxed),
        clear_generation: CLEAR_GENERATION.load(Ordering::Acquire),
        max_per_worker: cfg.max_per_worker,
        idle_timeout_ms: cfg.idle_timeout_ms,
        max_lifetime_ms: cfg.max_lifetime_ms,
    }
}

/// Bump the process-wide clear epoch so all worker threads flush their cached
/// persistent PDO handles on their next lookup or request teardown.
pub fn bump_clear_generation() -> u64 {
    CLEAR_GENERATION.fetch_add(1, Ordering::SeqCst) + 1
}

#[inline]
pub(crate) fn clear_generation() -> u64 {
    CLEAR_GENERATION.load(Ordering::Acquire)
}

#[inline]
pub(crate) fn record_open() {
    STAT_OPEN_CONNS.fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub(crate) fn record_close(n: usize) {
    if n == 0 {
        return;
    }
    let _ = STAT_OPEN_CONNS.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
        Some(cur.saturating_sub(n))
    });
}

#[inline]
pub(crate) fn record_hit() {
    STAT_HITS.fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub(crate) fn record_miss() {
    STAT_MISSES.fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub(crate) fn record_liveness_failure() {
    STAT_LIVENESS_FAILURES.fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub(crate) fn record_idle_eviction(n: usize) {
    if n > 0 {
        STAT_IDLE_EVICTIONS.fetch_add(n as u64, Ordering::Relaxed);
    }
}

#[inline]
pub(crate) fn record_lru_eviction(n: usize) {
    if n > 0 {
        STAT_LRU_EVICTIONS.fetch_add(n as u64, Ordering::Relaxed);
    }
}

#[inline]
pub(crate) fn record_txn_rollback() {
    STAT_TXN_ROLLBACKS.fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub(crate) fn record_clear(n: usize) {
    if n > 0 {
        STAT_CLEARS.fetch_add(n as u64, Ordering::Relaxed);
    }
}

// ---- Lazy PHP builtin surface (`phprs_pdo_pool_*`) ----------------------------

pub fn is_pdo_pool_fn(lcname: &[u8]) -> bool {
    matches!(
        lcname,
        b"phprs_pdo_pool_stats"
            | b"phprs_pdo_pool_list"
            | b"phprs_pdo_pool_evict_idle"
            | b"phprs_pdo_pool_clear"
            | b"phprs_pdo_pool_configure"
    )
}

fn param(name: &str, type_mask: u32, default: Option<CExpr>) -> ParamInfo {
    let mut p = ParamInfo::new(name);
    if type_mask != 0 {
        p.ty = Some(TypeDecl::simple(type_mask));
    }
    p.default = default;
    p
}

fn build_func(name: &str, handler: BuiltinFn, params: Vec<ParamInfo>, ret_mask: u32) -> Rc<Func> {
    let required = params.iter().take_while(|p| p.default.is_none()).count() as u32;
    Rc::new(Func {
        name: ZStr::from(name),
        flags: acc::PUBLIC,
        scope: None,
        params,
        required,
        ret_type: Some(TypeDecl::simple(ret_mask)),
        body: FuncBody::Builtin(handler),
        attrs: Vec::new(),
        doc: None,
        line_start: 0,
        line_end: 0,
        trait_scope: None,
        hook: None,
        statics: Rc::new(RefCell::new(Vec::new())),
    })
}

pub fn make_pdo_pool_func(lcname: &[u8]) -> Option<Rc<Func>> {
    match lcname {
        b"phprs_pdo_pool_stats" => Some(build_func(
            "phprs_pdo_pool_stats",
            fn_pdo_pool_stats,
            vec![],
            mask::ARRAY,
        )),
        b"phprs_pdo_pool_list" => Some(build_func(
            "phprs_pdo_pool_list",
            fn_pdo_pool_list,
            vec![],
            mask::ARRAY,
        )),
        b"phprs_pdo_pool_evict_idle" => Some(build_func(
            "phprs_pdo_pool_evict_idle",
            fn_pdo_pool_evict_idle,
            vec![param(
                "max_idle_ms",
                mask::LONG | mask::NULL,
                Some(CExpr::Lit(Zval::Null)),
            )],
            mask::LONG,
        )),
        b"phprs_pdo_pool_clear" => Some(build_func(
            "phprs_pdo_pool_clear",
            fn_pdo_pool_clear,
            vec![param(
                "all_workers",
                mask::BOOL,
                Some(CExpr::Lit(Zval::Bool(true))),
            )],
            mask::LONG,
        )),
        b"phprs_pdo_pool_configure" => Some(build_func(
            "phprs_pdo_pool_configure",
            fn_pdo_pool_configure,
            vec![param("options", mask::ARRAY, None)],
            mask::ARRAY,
        )),
        _ => None,
    }
}

fn fn_pdo_pool_stats(_vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let st = stats();
    let mut a = ZArray::new();
    let mut set = |k: &str, v: i64| {
        a.set(Key::Str(ZStr::from(k)), Zval::Long(v));
    };
    set("open_connections", st.open_connections as i64);
    set("worker_connections", st.worker_connections as i64);
    set("hits", st.hits as i64);
    set("misses", st.misses as i64);
    set("liveness_failures", st.liveness_failures as i64);
    set("idle_evictions", st.idle_evictions as i64);
    set("lru_evictions", st.lru_evictions as i64);
    set("txn_rollbacks", st.txn_rollbacks as i64);
    set("clears", st.clears as i64);
    set("clear_generation", st.clear_generation as i64);
    set("max_per_worker", st.max_per_worker as i64);
    set("idle_timeout_ms", st.idle_timeout_ms as i64);
    set("max_lifetime_ms", st.max_lifetime_ms as i64);
    Zval::Arr(Rc::new(a))
}

fn fn_pdo_pool_list(_vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let items = crate::builtins::pdo::list_worker_persistent();
    let mut out = ZArray::new();
    for item in items {
        let mut row = ZArray::new();
        row.set(
            Key::Str(ZStr::from("driver")),
            Zval::Str(ZStr::from(item.driver)),
        );
        row.set(Key::Str(ZStr::from("dsn")), Zval::Str(ZStr::new(item.dsn)));
        row.set(
            Key::Str(ZStr::from("age_ms")),
            Zval::Long(item.age_ms as i64),
        );
        row.set(
            Key::Str(ZStr::from("idle_ms")),
            Zval::Long(item.idle_ms as i64),
        );
        row.set(Key::Str(ZStr::from("uses")), Zval::Long(item.uses as i64));
        row.set(Key::Str(ZStr::from("in_use")), Zval::Bool(item.in_use));
        out.push(Zval::Arr(Rc::new(row)));
    }
    Zval::Arr(Rc::new(out))
}

fn fn_pdo_pool_evict_idle(_vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let threshold_ms = match args.first().map(Zval::deref) {
        Some(Zval::Long(n)) => n.max(0) as u64,
        Some(Zval::Null) | None => config().idle_timeout_ms,
        Some(other) => crate::vm::ops::to_long(&other).max(0) as u64,
    };
    let evicted = crate::builtins::pdo::evict_worker_idle(threshold_ms);
    Zval::Long(evicted as i64)
}

fn fn_pdo_pool_clear(_vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let all_workers = args
        .first()
        .map(|v| crate::vm::ops::truthy(&v.deref()))
        .unwrap_or(true);
    let closed = if all_workers {
        let next_gen = bump_clear_generation();
        crate::builtins::pdo::clear_worker_persistent(Some(next_gen))
    } else {
        crate::builtins::pdo::clear_worker_persistent(None)
    };
    Zval::Long(closed as i64)
}

fn fn_pdo_pool_configure(_vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let mut cfg = config();
    if let Some(Zval::Arr(opts)) = args.first().map(Zval::deref) {
        for (k, v) in opts.iter() {
            let Key::Str(ks) = k else { continue };
            let raw = crate::vm::ops::to_long(&v.deref()).max(0) as u64;
            match ks.as_bytes() {
                b"max_per_worker" => cfg.max_per_worker = raw as usize,
                b"idle_timeout_ms" => cfg.idle_timeout_ms = raw,
                b"max_lifetime_ms" => cfg.max_lifetime_ms = raw,
                _ => {}
            }
        }
        configure(cfg);
    }
    let eff = config();
    let mut out = ZArray::new();
    out.set(
        Key::Str(ZStr::from("max_per_worker")),
        Zval::Long(eff.max_per_worker as i64),
    );
    out.set(
        Key::Str(ZStr::from("idle_timeout_ms")),
        Zval::Long(eff.idle_timeout_ms as i64),
    );
    out.set(
        Key::Str(ZStr::from("max_lifetime_ms")),
        Zval::Long(eff.max_lifetime_ms as i64),
    );
    Zval::Arr(Rc::new(out))
}
