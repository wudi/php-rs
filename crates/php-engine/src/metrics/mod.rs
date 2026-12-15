//! Process-wide runtime metrics for `php-engine`.
//!
//! Modelled on Go's `runtime/metrics` (self-describing metric catalog +
//! point-in-time snapshots) and JVM runtime MXBeans:
//! - Zero-allocation atomic counters and lock-free histograms on the hot path.
//! - Request-local heap peaks roll up at request/VM boundaries rather than on
//!   every allocation.
//! - OS process metrics (RSS, CPU, FDs, threads) are sampled lazily on demand
//!   during [`snapshot()`].
//! - Built-in Prometheus, OpenMetrics, JSON, and CLI text renderers.

#![deny(unsafe_code)]

mod format;
mod os;
pub mod php_api;

use std::sync::atomic::{AtomicU64, Ordering};

/// Value kind of a runtime metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricKind {
    Counter,
    Gauge,
    Histogram,
}

/// Physical unit of a runtime metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricUnit {
    Count,
    Bytes,
    Seconds,
    Ratio,
}

/// Self-describing metadata for a runtime metric (Go `runtime/metrics.Description` style).
#[derive(Debug, Clone, Copy)]
pub struct MetricDesc {
    /// Canonical hierarchical name, e.g. `"/gc/pauses:seconds"`.
    pub name: &'static str,
    /// Prometheus/OpenMetrics metric name, e.g. `"phprs_runtime_gc_pause_seconds"`.
    pub prometheus_name: &'static str,
    /// Human-readable description.
    pub help: &'static str,
    pub kind: MetricKind,
    pub unit: MetricUnit,
    pub cumulative: bool,
}

/// Point-in-time snapshot of a fixed-bucket histogram.
#[derive(Debug, Clone)]
pub struct HistogramSnapshot {
    pub bucket_labels: &'static [&'static str],
    pub bucket_counts: Vec<u64>,
    pub count: u64,
    pub sum_seconds: f64,
}

/// Concrete value of a sampled metric.
#[derive(Debug, Clone)]
pub enum MetricValue {
    Uint64(u64),
    Float64(f64),
    Histogram(HistogramSnapshot),
}

/// A single metric reading paired with its static descriptor.
#[derive(Debug, Clone)]
pub struct MetricSample {
    pub desc: &'static MetricDesc,
    pub value: MetricValue,
}

#[derive(Debug, Clone, Default)]
pub struct VmMetrics {
    pub active_vms: u64,
    pub vms_created_total: u64,
    pub vms_completed_total: u64,
    pub errors_fatal_total: u64,
    pub errors_warning_total: u64,
    pub errors_notice_total: u64,
    pub errors_deprecated_total: u64,
    pub errors_other_total: u64,
    pub exceptions_thrown_total: u64,
    pub exceptions_uncaught_total: u64,
    pub timeouts_total: u64,
}

#[derive(Debug, Clone, Default)]
pub struct MemoryMetrics {
    pub current_thread_usage_bytes: u64,
    pub current_thread_real_bytes: u64,
    pub last_request_peak_bytes: u64,
    pub max_request_peak_bytes: u64,
    pub cumulative_request_peak_bytes: u64,
    pub oom_total: u64,
}

#[derive(Debug, Clone)]
pub struct GcMetrics {
    pub runs_total: u64,
    pub automatic_runs_total: u64,
    pub manual_runs_total: u64,
    pub cycles_collected_total: u64,
    pub roots_scanned_total: u64,
    pub pause_seconds: HistogramSnapshot,
}

#[derive(Debug, Clone, Default)]
pub struct CacheMetrics {
    pub entries: u64,
    pub bytes: u64,
    pub max_bytes: u64,
    pub max_entries: u64,
    pub hits_total: u64,
    pub misses_total: u64,
    pub evictions_total: u64,
    pub bypasses_total: u64,
    pub clears_total: u64,
    pub invalidations_total: u64,
    pub errors_total: u64,
    pub duration_seconds_total: f64,
}

#[derive(Debug, Clone, Default)]
pub struct FiberMetrics {
    pub active: u64,
    pub started_total: u64,
    pub completed_total: u64,
    pub suspended_total: u64,
    pub resumed_total: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ProcessMetrics {
    pub uptime_seconds: f64,
    pub cpu_user_seconds_total: f64,
    pub cpu_system_seconds_total: f64,
    pub resident_memory_bytes: u64,
    pub max_rss_bytes: u64,
    pub open_fds: u64,
    pub threads: u64,
}

/// Full typed snapshot of all engine and OS runtime metrics.
#[derive(Debug, Clone)]
pub struct MetricsSnapshot {
    pub vm: VmMetrics,
    pub memory: MemoryMetrics,
    pub gc: GcMetrics,
    pub source_cache: CacheMetrics,
    pub compiled_cache: CacheMetrics,
    pub fibers: FiberMetrics,
    pub process: ProcessMetrics,
}

// ---- GC pause histogram buckets (nanoseconds) -------------------------------

const GC_PAUSE_BOUNDS_NS: [u64; 15] = [
    10_000,        // 10us
    50_000,        // 50us
    100_000,       // 100us
    250_000,       // 250us
    500_000,       // 500us
    1_000_000,     // 1ms
    2_500_000,     // 2.5ms
    5_000_000,     // 5ms
    10_000_000,    // 10ms
    25_000_000,    // 25ms
    50_000_000,    // 50ms
    100_000_000,   // 100ms
    250_000_000,   // 250ms
    500_000_000,   // 500ms
    1_000_000_000, // 1s
];

const GC_PAUSE_LABELS: [&str; 15] = [
    "0.00001", "0.00005", "0.0001", "0.00025", "0.0005", "0.001", "0.0025", "0.005", "0.01",
    "0.025", "0.05", "0.1", "0.25", "0.5", "1",
];

struct AtomicHistogram<const N: usize> {
    buckets: [AtomicU64; N],
    count: AtomicU64,
    sum_ns: AtomicU64,
}

impl<const N: usize> AtomicHistogram<N> {
    const fn new() -> Self {
        Self {
            buckets: [const { AtomicU64::new(0) }; N],
            count: AtomicU64::new(0),
            sum_ns: AtomicU64::new(0),
        }
    }

    fn observe(&self, bounds_ns: &[u64; N], ns: u64) {
        self.count.fetch_add(1, Ordering::Relaxed);
        self.sum_ns.fetch_add(ns, Ordering::Relaxed);
        for (i, &bound) in bounds_ns.iter().enumerate() {
            if ns <= bound {
                self.buckets[i].fetch_add(1, Ordering::Relaxed);
                return;
            }
        }
    }

    fn snapshot(&self, labels: &'static [&'static str]) -> HistogramSnapshot {
        let bucket_counts = self
            .buckets
            .iter()
            .map(|b| b.load(Ordering::Relaxed))
            .collect();
        HistogramSnapshot {
            bucket_labels: labels,
            bucket_counts,
            count: self.count.load(Ordering::Relaxed),
            sum_seconds: self.sum_ns.load(Ordering::Relaxed) as f64 / 1_000_000_000.0,
        }
    }
}

// ---- Global atomic storage --------------------------------------------------

struct GlobalMetrics {
    // VM lifecycle & diagnostics
    active_vms: AtomicU64,
    vms_created: AtomicU64,
    vms_completed: AtomicU64,
    errors_fatal: AtomicU64,
    errors_warning: AtomicU64,
    errors_notice: AtomicU64,
    errors_deprecated: AtomicU64,
    errors_other: AtomicU64,
    exceptions_thrown: AtomicU64,
    exceptions_uncaught: AtomicU64,
    timeouts: AtomicU64,

    // Memory rollups
    last_request_peak_bytes: AtomicU64,
    max_request_peak_bytes: AtomicU64,
    cumulative_request_peak_bytes: AtomicU64,
    oom_total: AtomicU64,

    // GC
    gc_runs: AtomicU64,
    gc_automatic_runs: AtomicU64,
    gc_manual_runs: AtomicU64,
    gc_cycles_collected: AtomicU64,
    gc_roots_scanned: AtomicU64,
    gc_pause_hist: AtomicHistogram<15>,

    // Fibers
    fibers_active: AtomicU64,
    fibers_started: AtomicU64,
    fibers_completed: AtomicU64,
    fibers_suspended: AtomicU64,
    fibers_resumed: AtomicU64,
}

impl GlobalMetrics {
    const fn new() -> Self {
        Self {
            active_vms: AtomicU64::new(0),
            vms_created: AtomicU64::new(0),
            vms_completed: AtomicU64::new(0),
            errors_fatal: AtomicU64::new(0),
            errors_warning: AtomicU64::new(0),
            errors_notice: AtomicU64::new(0),
            errors_deprecated: AtomicU64::new(0),
            errors_other: AtomicU64::new(0),
            exceptions_thrown: AtomicU64::new(0),
            exceptions_uncaught: AtomicU64::new(0),
            timeouts: AtomicU64::new(0),
            last_request_peak_bytes: AtomicU64::new(0),
            max_request_peak_bytes: AtomicU64::new(0),
            cumulative_request_peak_bytes: AtomicU64::new(0),
            oom_total: AtomicU64::new(0),
            gc_runs: AtomicU64::new(0),
            gc_automatic_runs: AtomicU64::new(0),
            gc_manual_runs: AtomicU64::new(0),
            gc_cycles_collected: AtomicU64::new(0),
            gc_roots_scanned: AtomicU64::new(0),
            gc_pause_hist: AtomicHistogram::new(),
            fibers_active: AtomicU64::new(0),
            fibers_started: AtomicU64::new(0),
            fibers_completed: AtomicU64::new(0),
            fibers_suspended: AtomicU64::new(0),
            fibers_resumed: AtomicU64::new(0),
        }
    }
}

static GLOBAL: GlobalMetrics = GlobalMetrics::new();

// ---- Static self-describing catalog -----------------------------------------

macro_rules! desc {
    ($name:expr, $prom:expr, $help:expr, $kind:ident, $unit:ident, $cum:expr) => {
        MetricDesc {
            name: $name,
            prometheus_name: $prom,
            help: $help,
            kind: MetricKind::$kind,
            unit: MetricUnit::$unit,
            cumulative: $cum,
        }
    };
}

pub const ALL_DESCRIPTIONS: &[MetricDesc] = &[
    // VM
    desc!(
        "/vm/active:vms",
        "phprs_runtime_vm_active",
        "Currently active PHP VM instances.",
        Gauge,
        Count,
        false
    ),
    desc!(
        "/vm/created:vms",
        "phprs_runtime_vm_created_total",
        "Total PHP VM instances created.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/vm/completed:vms",
        "phprs_runtime_vm_completed_total",
        "Total PHP VM instances completed and dropped.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/vm/errors/fatal:errors",
        "phprs_runtime_errors_fatal_total",
        "Total fatal and user fatal PHP errors.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/vm/errors/warning:errors",
        "phprs_runtime_errors_warning_total",
        "Total PHP warnings.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/vm/errors/notice:errors",
        "phprs_runtime_errors_notice_total",
        "Total PHP notices.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/vm/errors/deprecated:errors",
        "phprs_runtime_errors_deprecated_total",
        "Total PHP deprecation diagnostics.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/vm/errors/other:errors",
        "phprs_runtime_errors_other_total",
        "Total other PHP diagnostics.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/vm/exceptions/thrown:exceptions",
        "phprs_runtime_exceptions_thrown_total",
        "Total PHP exceptions and errors thrown.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/vm/exceptions/uncaught:exceptions",
        "phprs_runtime_exceptions_uncaught_total",
        "Total uncaught PHP exceptions.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/vm/timeouts:timeouts",
        "phprs_runtime_timeouts_total",
        "Total max_execution_time timeout terminations.",
        Counter,
        Count,
        true
    ),
    // Memory
    desc!(
        "/memory/heap/live:bytes",
        "phprs_runtime_memory_heap_live_bytes",
        "Current thread PHP heap usage in bytes.",
        Gauge,
        Bytes,
        false
    ),
    desc!(
        "/memory/heap/real:bytes",
        "phprs_runtime_memory_heap_real_bytes",
        "Current thread PHP real heap allocation in bytes.",
        Gauge,
        Bytes,
        false
    ),
    desc!(
        "/memory/heap/last-request-peak:bytes",
        "phprs_runtime_memory_last_request_peak_bytes",
        "Peak PHP heap usage of the most recently completed request.",
        Gauge,
        Bytes,
        false
    ),
    desc!(
        "/memory/heap/max-request-peak:bytes",
        "phprs_runtime_memory_max_request_peak_bytes",
        "High-water mark of per-request peak PHP heap usage.",
        Gauge,
        Bytes,
        false
    ),
    desc!(
        "/memory/heap/cumulative-request-peak:bytes",
        "phprs_runtime_memory_cumulative_request_peak_bytes_total",
        "Cumulative sum of per-request peak PHP heap usage.",
        Counter,
        Bytes,
        true
    ),
    desc!(
        "/memory/oom:events",
        "phprs_runtime_memory_oom_total",
        "Total PHP memory_limit exhaustion events.",
        Counter,
        Count,
        true
    ),
    // GC
    desc!(
        "/gc/runs/total:gc-cycles",
        "phprs_runtime_gc_runs_total",
        "Total cycle collector runs.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/gc/runs/automatic:gc-cycles",
        "phprs_runtime_gc_automatic_runs_total",
        "Total automatic cycle collector runs triggered by root buffer threshold.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/gc/runs/manual:gc-cycles",
        "phprs_runtime_gc_manual_runs_total",
        "Total manual gc_collect_cycles() runs.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/gc/collected:objects",
        "phprs_runtime_gc_cycles_collected_total",
        "Total cyclic values reclaimed by the cycle collector.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/gc/roots/scanned:roots",
        "phprs_runtime_gc_roots_scanned_total",
        "Total possible GC roots scanned across collections.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/gc/pauses:seconds",
        "phprs_runtime_gc_pause_seconds",
        "Distribution of cycle collector pause durations in seconds.",
        Histogram,
        Seconds,
        true
    ),
    // Source (AST) cache
    desc!(
        "/cache/source/entries:entries",
        "phprs_runtime_source_cache_entries",
        "Current entries in the process-wide AST source cache.",
        Gauge,
        Count,
        false
    ),
    desc!(
        "/cache/source/bytes:bytes",
        "phprs_runtime_source_cache_bytes",
        "Current retained bytes in the AST source cache.",
        Gauge,
        Bytes,
        false
    ),
    desc!(
        "/cache/source/max-bytes:bytes",
        "phprs_runtime_source_cache_max_bytes",
        "Configured byte budget of the AST source cache.",
        Gauge,
        Bytes,
        false
    ),
    desc!(
        "/cache/source/hits:lookups",
        "phprs_runtime_source_cache_hits_total",
        "Total AST source cache hits.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/cache/source/misses:lookups",
        "phprs_runtime_source_cache_misses_total",
        "Total AST source cache misses (cold parses).",
        Counter,
        Count,
        true
    ),
    desc!(
        "/cache/source/evictions:entries",
        "phprs_runtime_source_cache_evictions_total",
        "Total LRU evictions from the AST source cache.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/cache/source/bypasses:lookups",
        "phprs_runtime_source_cache_bypasses_total",
        "Total oversize scripts that bypassed AST source caching.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/cache/source/errors:errors",
        "phprs_runtime_source_cache_parse_errors_total",
        "Total parse errors encountered during AST source cache lookups.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/cache/source/clears:events",
        "phprs_runtime_source_cache_clears_total",
        "Total AST source cache full clears.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/cache/source/parse-duration:seconds",
        "phprs_runtime_source_cache_parse_seconds_total",
        "Cumulative time spent parsing on AST source cache misses.",
        Counter,
        Seconds,
        true
    ),
    // Compiled bytecode cache
    desc!(
        "/cache/compiled/entries:entries",
        "phprs_runtime_compiled_cache_entries",
        "Current entries in the process-wide compiled bytecode cache.",
        Gauge,
        Count,
        false
    ),
    desc!(
        "/cache/compiled/bytes:bytes",
        "phprs_runtime_compiled_cache_bytes",
        "Current retained bytes in the compiled bytecode cache.",
        Gauge,
        Bytes,
        false
    ),
    desc!(
        "/cache/compiled/max-bytes:bytes",
        "phprs_runtime_compiled_cache_max_bytes",
        "Configured byte budget of the compiled bytecode cache.",
        Gauge,
        Bytes,
        false
    ),
    desc!(
        "/cache/compiled/hits:lookups",
        "phprs_runtime_compiled_cache_hits_total",
        "Total compiled bytecode cache hits (L1 worker + L2 global).",
        Counter,
        Count,
        true
    ),
    desc!(
        "/cache/compiled/misses:lookups",
        "phprs_runtime_compiled_cache_misses_total",
        "Total compiled bytecode cache misses (cold compiles).",
        Counter,
        Count,
        true
    ),
    desc!(
        "/cache/compiled/evictions:entries",
        "phprs_runtime_compiled_cache_evictions_total",
        "Total LRU evictions from the compiled bytecode cache.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/cache/compiled/bypasses:lookups",
        "phprs_runtime_compiled_cache_bypasses_total",
        "Total compilations that bypassed the bytecode cache (warnings, eval, etc.).",
        Counter,
        Count,
        true
    ),
    desc!(
        "/cache/compiled/invalidations:entries",
        "phprs_runtime_compiled_cache_invalidations_total",
        "Total single-script compiled cache invalidations.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/cache/compiled/clears:events",
        "phprs_runtime_compiled_cache_clears_total",
        "Total compiled bytecode cache full clears.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/cache/compiled/compile-duration:seconds",
        "phprs_runtime_compiled_cache_compile_seconds_total",
        "Cumulative time spent compiling on bytecode cache misses.",
        Counter,
        Seconds,
        true
    ),
    // Fibers
    desc!(
        "/fibers/active:fibers",
        "phprs_runtime_fibers_active",
        "Currently active PHP fibers.",
        Gauge,
        Count,
        false
    ),
    desc!(
        "/fibers/started:fibers",
        "phprs_runtime_fibers_started_total",
        "Total PHP fibers started.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/fibers/completed:fibers",
        "phprs_runtime_fibers_completed_total",
        "Total PHP fibers completed or abandoned.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/fibers/suspended:suspensions",
        "phprs_runtime_fibers_suspended_total",
        "Total PHP fiber suspensions.",
        Counter,
        Count,
        true
    ),
    desc!(
        "/fibers/resumed:resumptions",
        "phprs_runtime_fibers_resumed_total",
        "Total PHP fiber resumptions.",
        Counter,
        Count,
        true
    ),
    // Process / OS
    desc!(
        "/process/uptime:seconds",
        "phprs_runtime_process_uptime_seconds",
        "Seconds elapsed since engine initialization in this process.",
        Gauge,
        Seconds,
        false
    ),
    desc!(
        "/process/cpu/user:seconds",
        "phprs_runtime_process_cpu_user_seconds_total",
        "Total user CPU time consumed by this process in seconds.",
        Counter,
        Seconds,
        true
    ),
    desc!(
        "/process/cpu/system:seconds",
        "phprs_runtime_process_cpu_system_seconds_total",
        "Total system CPU time consumed by this process in seconds.",
        Counter,
        Seconds,
        true
    ),
    desc!(
        "/process/memory/resident:bytes",
        "phprs_runtime_process_resident_memory_bytes",
        "Current resident set size (RSS) of the process in bytes.",
        Gauge,
        Bytes,
        false
    ),
    desc!(
        "/process/memory/max-rss:bytes",
        "phprs_runtime_process_max_rss_bytes",
        "Peak resident set size (max RSS) of the process in bytes.",
        Gauge,
        Bytes,
        false
    ),
    desc!(
        "/process/open-fds:fds",
        "phprs_runtime_process_open_fds",
        "Current number of open file descriptors in this process.",
        Gauge,
        Count,
        false
    ),
    desc!(
        "/process/threads:threads",
        "phprs_runtime_process_threads",
        "Current number of OS threads in this process.",
        Gauge,
        Count,
        false
    ),
];

/// Return the static self-describing catalog of all runtime metrics.
pub fn descriptions() -> &'static [MetricDesc] {
    ALL_DESCRIPTIONS
}

/// Capture a point-in-time snapshot of all engine and OS runtime metrics.
pub fn snapshot() -> MetricsSnapshot {
    let vm = VmMetrics {
        active_vms: GLOBAL.active_vms.load(Ordering::Relaxed),
        vms_created_total: GLOBAL.vms_created.load(Ordering::Relaxed),
        vms_completed_total: GLOBAL.vms_completed.load(Ordering::Relaxed),
        errors_fatal_total: GLOBAL.errors_fatal.load(Ordering::Relaxed),
        errors_warning_total: GLOBAL.errors_warning.load(Ordering::Relaxed),
        errors_notice_total: GLOBAL.errors_notice.load(Ordering::Relaxed),
        errors_deprecated_total: GLOBAL.errors_deprecated.load(Ordering::Relaxed),
        errors_other_total: GLOBAL.errors_other.load(Ordering::Relaxed),
        exceptions_thrown_total: GLOBAL.exceptions_thrown.load(Ordering::Relaxed),
        exceptions_uncaught_total: GLOBAL.exceptions_uncaught.load(Ordering::Relaxed),
        timeouts_total: GLOBAL.timeouts.load(Ordering::Relaxed),
    };
    let memory = MemoryMetrics {
        current_thread_usage_bytes: crate::mem::usage_now() as u64,
        current_thread_real_bytes: crate::mem::real_usage_now() as u64,
        last_request_peak_bytes: GLOBAL.last_request_peak_bytes.load(Ordering::Relaxed),
        max_request_peak_bytes: GLOBAL.max_request_peak_bytes.load(Ordering::Relaxed),
        cumulative_request_peak_bytes: GLOBAL.cumulative_request_peak_bytes.load(Ordering::Relaxed),
        oom_total: GLOBAL.oom_total.load(Ordering::Relaxed),
    };
    let gc = GcMetrics {
        runs_total: GLOBAL.gc_runs.load(Ordering::Relaxed),
        automatic_runs_total: GLOBAL.gc_automatic_runs.load(Ordering::Relaxed),
        manual_runs_total: GLOBAL.gc_manual_runs.load(Ordering::Relaxed),
        cycles_collected_total: GLOBAL.gc_cycles_collected.load(Ordering::Relaxed),
        roots_scanned_total: GLOBAL.gc_roots_scanned.load(Ordering::Relaxed),
        pause_seconds: GLOBAL.gc_pause_hist.snapshot(&GC_PAUSE_LABELS),
    };
    let source_cache = crate::source_cache::stats();
    let compiled_cache = crate::compiled_cache::stats();
    let fibers = FiberMetrics {
        active: GLOBAL.fibers_active.load(Ordering::Relaxed),
        started_total: GLOBAL.fibers_started.load(Ordering::Relaxed),
        completed_total: GLOBAL.fibers_completed.load(Ordering::Relaxed),
        suspended_total: GLOBAL.fibers_suspended.load(Ordering::Relaxed),
        resumed_total: GLOBAL.fibers_resumed.load(Ordering::Relaxed),
    };
    let process = os::sample_process();
    MetricsSnapshot {
        vm,
        memory,
        gc,
        source_cache,
        compiled_cache,
        fibers,
        process,
    }
}

impl MetricsSnapshot {
    /// Return all metrics in descriptor order matching [`ALL_DESCRIPTIONS`].
    pub fn samples(&self) -> Vec<MetricSample> {
        let vals = [
            // VM (11)
            MetricValue::Uint64(self.vm.active_vms),
            MetricValue::Uint64(self.vm.vms_created_total),
            MetricValue::Uint64(self.vm.vms_completed_total),
            MetricValue::Uint64(self.vm.errors_fatal_total),
            MetricValue::Uint64(self.vm.errors_warning_total),
            MetricValue::Uint64(self.vm.errors_notice_total),
            MetricValue::Uint64(self.vm.errors_deprecated_total),
            MetricValue::Uint64(self.vm.errors_other_total),
            MetricValue::Uint64(self.vm.exceptions_thrown_total),
            MetricValue::Uint64(self.vm.exceptions_uncaught_total),
            MetricValue::Uint64(self.vm.timeouts_total),
            // Memory (6)
            MetricValue::Uint64(self.memory.current_thread_usage_bytes),
            MetricValue::Uint64(self.memory.current_thread_real_bytes),
            MetricValue::Uint64(self.memory.last_request_peak_bytes),
            MetricValue::Uint64(self.memory.max_request_peak_bytes),
            MetricValue::Uint64(self.memory.cumulative_request_peak_bytes),
            MetricValue::Uint64(self.memory.oom_total),
            // GC (6)
            MetricValue::Uint64(self.gc.runs_total),
            MetricValue::Uint64(self.gc.automatic_runs_total),
            MetricValue::Uint64(self.gc.manual_runs_total),
            MetricValue::Uint64(self.gc.cycles_collected_total),
            MetricValue::Uint64(self.gc.roots_scanned_total),
            MetricValue::Histogram(self.gc.pause_seconds.clone()),
            // Source cache (10)
            MetricValue::Uint64(self.source_cache.entries),
            MetricValue::Uint64(self.source_cache.bytes),
            MetricValue::Uint64(self.source_cache.max_bytes),
            MetricValue::Uint64(self.source_cache.hits_total),
            MetricValue::Uint64(self.source_cache.misses_total),
            MetricValue::Uint64(self.source_cache.evictions_total),
            MetricValue::Uint64(self.source_cache.bypasses_total),
            MetricValue::Uint64(self.source_cache.errors_total),
            MetricValue::Uint64(self.source_cache.clears_total),
            MetricValue::Float64(self.source_cache.duration_seconds_total),
            // Compiled cache (10)
            MetricValue::Uint64(self.compiled_cache.entries),
            MetricValue::Uint64(self.compiled_cache.bytes),
            MetricValue::Uint64(self.compiled_cache.max_bytes),
            MetricValue::Uint64(self.compiled_cache.hits_total),
            MetricValue::Uint64(self.compiled_cache.misses_total),
            MetricValue::Uint64(self.compiled_cache.evictions_total),
            MetricValue::Uint64(self.compiled_cache.bypasses_total),
            MetricValue::Uint64(self.compiled_cache.invalidations_total),
            MetricValue::Uint64(self.compiled_cache.clears_total),
            MetricValue::Float64(self.compiled_cache.duration_seconds_total),
            // Fibers (5)
            MetricValue::Uint64(self.fibers.active),
            MetricValue::Uint64(self.fibers.started_total),
            MetricValue::Uint64(self.fibers.completed_total),
            MetricValue::Uint64(self.fibers.suspended_total),
            MetricValue::Uint64(self.fibers.resumed_total),
            // Process (7)
            MetricValue::Float64(self.process.uptime_seconds),
            MetricValue::Float64(self.process.cpu_user_seconds_total),
            MetricValue::Float64(self.process.cpu_system_seconds_total),
            MetricValue::Uint64(self.process.resident_memory_bytes),
            MetricValue::Uint64(self.process.max_rss_bytes),
            MetricValue::Uint64(self.process.open_fds),
            MetricValue::Uint64(self.process.threads),
        ];
        debug_assert_eq!(ALL_DESCRIPTIONS.len(), vals.len());
        ALL_DESCRIPTIONS
            .iter()
            .zip(vals)
            .map(|(desc, value)| MetricSample { desc, value })
            .collect()
    }

    /// Format all runtime metrics in Prometheus text exposition format (v0.0.4).
    pub fn to_prometheus(&self) -> String {
        format::format_prometheus(self)
    }

    /// Format all runtime metrics in OpenMetrics 1.0.0 text format (without `# EOF`).
    pub fn to_openmetrics(&self) -> String {
        format::format_openmetrics(self)
    }

    /// Format all runtime metrics as a structured JSON object.
    pub fn to_json(&self) -> String {
        format::format_json(self)
    }

    /// Format a compact human-readable multi-line summary (for CLI stderr).
    pub fn to_text_summary(&self) -> String {
        format::format_text_summary(self)
    }
}

// ---- Engine-internal recording hooks ----------------------------------------

pub(crate) fn record_vm_start() {
    os::touch_start_time();
    GLOBAL.active_vms.fetch_add(1, Ordering::Relaxed);
    GLOBAL.vms_created.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn record_vm_finish(peak_heap_bytes: usize) {
    // Guard against underflow in case of synthetic teardown paths.
    let _ = GLOBAL
        .active_vms
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
            Some(v.saturating_sub(1))
        });
    GLOBAL.vms_completed.fetch_add(1, Ordering::Relaxed);
    if peak_heap_bytes > 0 {
        record_request_memory_peak(peak_heap_bytes);
    }
}

pub(crate) fn record_request_memory_peak(peak_bytes: usize) {
    let peak = peak_bytes as u64;
    GLOBAL
        .last_request_peak_bytes
        .store(peak, Ordering::Relaxed);
    GLOBAL
        .max_request_peak_bytes
        .fetch_max(peak, Ordering::Relaxed);
    GLOBAL
        .cumulative_request_peak_bytes
        .fetch_add(peak, Ordering::Relaxed);
}

pub(crate) fn record_oom() {
    GLOBAL.oom_total.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn record_gc_run(
    automatic: bool,
    cycles_collected: u64,
    roots_scanned: u64,
    elapsed_ns: u64,
) {
    GLOBAL.gc_runs.fetch_add(1, Ordering::Relaxed);
    if automatic {
        GLOBAL.gc_automatic_runs.fetch_add(1, Ordering::Relaxed);
    } else {
        GLOBAL.gc_manual_runs.fetch_add(1, Ordering::Relaxed);
    }
    if cycles_collected > 0 {
        GLOBAL
            .gc_cycles_collected
            .fetch_add(cycles_collected, Ordering::Relaxed);
    }
    if roots_scanned > 0 {
        GLOBAL
            .gc_roots_scanned
            .fetch_add(roots_scanned, Ordering::Relaxed);
    }
    GLOBAL
        .gc_pause_hist
        .observe(&GC_PAUSE_BOUNDS_NS, elapsed_ns);
}

/// PHP error severity bitmasks matching `E_*` constants.
const E_ERROR: i64 = 1;
const E_WARNING: i64 = 2;
const E_PARSE: i64 = 4;
const E_NOTICE: i64 = 8;
const E_CORE_ERROR: i64 = 16;
const E_CORE_WARNING: i64 = 32;
const E_COMPILE_ERROR: i64 = 64;
const E_COMPILE_WARNING: i64 = 128;
const E_USER_ERROR: i64 = 256;
const E_USER_WARNING: i64 = 512;
const E_USER_NOTICE: i64 = 1024;
const E_RECOVERABLE_ERROR: i64 = 4096;
const E_DEPRECATED: i64 = 8192;
const E_USER_DEPRECATED: i64 = 16384;

pub(crate) fn record_error(level: i64) {
    match level {
        E_ERROR | E_PARSE | E_CORE_ERROR | E_COMPILE_ERROR | E_USER_ERROR | E_RECOVERABLE_ERROR => {
            GLOBAL.errors_fatal.fetch_add(1, Ordering::Relaxed);
        }
        E_WARNING | E_CORE_WARNING | E_COMPILE_WARNING | E_USER_WARNING => {
            GLOBAL.errors_warning.fetch_add(1, Ordering::Relaxed);
        }
        E_NOTICE | E_USER_NOTICE => {
            GLOBAL.errors_notice.fetch_add(1, Ordering::Relaxed);
        }
        E_DEPRECATED | E_USER_DEPRECATED => {
            GLOBAL.errors_deprecated.fetch_add(1, Ordering::Relaxed);
        }
        _ => {
            GLOBAL.errors_other.fetch_add(1, Ordering::Relaxed);
        }
    }
}

pub(crate) fn record_exception_thrown() {
    GLOBAL.exceptions_thrown.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn record_exception_uncaught() {
    GLOBAL.exceptions_uncaught.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn record_timeout() {
    GLOBAL.timeouts.fetch_add(1, Ordering::Relaxed);
}

#[cfg(not(target_os = "wasi"))]
pub(crate) fn record_fiber_start() {
    GLOBAL.fibers_active.fetch_add(1, Ordering::Relaxed);
    GLOBAL.fibers_started.fetch_add(1, Ordering::Relaxed);
}

#[cfg(not(target_os = "wasi"))]
pub(crate) fn record_fiber_finish() {
    let _ = GLOBAL
        .fibers_active
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
            Some(v.saturating_sub(1))
        });
    GLOBAL.fibers_completed.fetch_add(1, Ordering::Relaxed);
}

#[cfg(not(target_os = "wasi"))]
pub(crate) fn record_fiber_suspend() {
    GLOBAL.fibers_suspended.fetch_add(1, Ordering::Relaxed);
}

#[cfg(not(target_os = "wasi"))]
pub(crate) fn record_fiber_resume() {
    GLOBAL.fibers_resumed.fetch_add(1, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn descriptions_are_unique_and_match_samples() {
        let descs = descriptions();
        assert!(!descs.is_empty());

        let mut names = HashSet::new();
        let mut prom_names = HashSet::new();
        for d in descs {
            assert!(
                d.name.starts_with('/'),
                "canonical metric name must start with '/': {}",
                d.name
            );
            assert!(
                d.name.contains(':'),
                "canonical metric name must contain ':unit': {}",
                d.name
            );
            assert!(
                d.prometheus_name.starts_with("phprs_runtime_"),
                "prometheus name must start with phprs_runtime_: {}",
                d.prometheus_name
            );
            assert!(
                names.insert(d.name),
                "duplicate canonical metric name: {}",
                d.name
            );
            assert!(
                prom_names.insert(d.prometheus_name),
                "duplicate prometheus name: {}",
                d.prometheus_name
            );
        }

        let snap = snapshot();
        let samples = snap.samples();
        assert_eq!(samples.len(), descs.len());
        for (sample, desc) in samples.iter().zip(descs.iter()) {
            assert_eq!(sample.desc.name, desc.name);
        }
    }

    #[test]
    fn formatters_produce_valid_prometheus_openmetrics_json_and_text() {
        let snap = snapshot();

        let prom = snap.to_prometheus();
        assert!(prom.contains("# HELP phprs_runtime_vm_active "));
        assert!(prom.contains("# TYPE phprs_runtime_gc_pause_seconds histogram"));
        assert!(prom.contains("phprs_runtime_gc_pause_seconds_bucket{le=\"+Inf\"}"));
        assert!(prom.contains("phprs_runtime_process_uptime_seconds "));

        let om = snap.to_openmetrics();
        assert!(om.contains("# TYPE phprs_runtime_vm_created counter"));
        assert!(om.contains("phprs_runtime_vm_created_total "));

        let json_str = snap.to_json();
        let parsed: serde_json::Value =
            serde_json::from_str(&json_str).expect("metrics JSON must be valid");
        assert!(parsed.get("vm").is_some());
        assert!(parsed.get("memory").is_some());
        assert!(parsed.get("gc").is_some());
        assert!(parsed.get("source_cache").is_some());
        assert!(parsed.get("compiled_cache").is_some());
        assert!(parsed.get("fibers").is_some());
        assert!(parsed.get("process").is_some());

        let text = snap.to_text_summary();
        assert!(text.contains("[php-rs runtime metrics]"));
        assert!(text.contains("memory:"));
        assert!(text.contains("gc:"));
        assert!(text.contains("caches:"));
        assert!(text.contains("fibers:"));
    }

    #[test]
    fn vm_gc_errors_exceptions_fibers_and_php_api_record_metrics() {
        let before = snapshot();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        let code = br#"<?php
            // Trigger a warning
            @trigger_error("warn", E_USER_WARNING);
            // Throw and catch an exception
            try { throw new RuntimeException("boom"); } catch (Throwable $e) {}
            // Create a cycle and collect it manually
            $a = new stdClass();
            $b = new stdClass();
            $a->b = $b;
            $b->a = $a;
            unset($a, $b);
            $collected = gc_collect_cycles();
            // Exercise a fiber suspend/resume/complete
            $f = new Fiber(function() {
                Fiber::suspend("ping");
                return "done";
            });
            $v1 = $f->start();
            $v2 = $f->resume();
            // Verify PHP userland metrics API
            $all = phprs_runtime_metrics();
            $gcOnly = phprs_runtime_metrics('/gc/');
            $desc = phprs_runtime_metrics_describe('/vm/');
            $prom = phprs_runtime_metrics_prometheus();
            // Ensure lazy builtins do not pollute get_defined_functions()
            $internal = get_defined_functions()['internal'];
            $polluted = in_array('phprs_runtime_metrics', $internal, true);
            echo json_encode([
                'collected' => $collected,
                'v1' => $v1,
                'v2' => $v2,
                'has_gc_runs' => isset($all['/gc/runs/manual:gc-cycles']),
                'gc_only_prefix' => count($gcOnly) > 0 && count($gcOnly) < count($all),
                'has_vm_desc' => isset($desc['/vm/active:vms']['prometheus_name']),
                'has_prom' => str_contains($prom, 'phprs_runtime_gc_pause_seconds_count'),
                'polluted' => $polluted,
            ]);
        "#;
        let status = vm.run_stdin_source(code);
        assert_eq!(status, 0, "script should succeed");
        let out = String::from_utf8(vm.take_output()).expect("utf8 output");
        drop(vm);

        let val: serde_json::Value = serde_json::from_str(&out).expect("valid json");
        assert_eq!(val["v1"], "ping");
        assert_eq!(val["v2"], serde_json::Value::Null);
        assert_eq!(val["has_gc_runs"], true);
        assert_eq!(val["gc_only_prefix"], true);
        assert_eq!(val["has_vm_desc"], true);
        assert_eq!(val["has_prom"], true);
        assert_eq!(val["polluted"], false);

        let after = snapshot();
        assert!(after.vm.vms_created_total > before.vm.vms_created_total);
        assert!(after.vm.vms_completed_total > before.vm.vms_completed_total);
        assert!(after.vm.errors_warning_total > before.vm.errors_warning_total);
        assert!(after.vm.exceptions_thrown_total > before.vm.exceptions_thrown_total);
        assert!(after.gc.manual_runs_total > before.gc.manual_runs_total);
        assert!(after.gc.runs_total > before.gc.runs_total);
        assert!(after.gc.pause_seconds.count > before.gc.pause_seconds.count);
        assert!(after.fibers.started_total > before.fibers.started_total);
        assert!(after.fibers.completed_total > before.fibers.completed_total);
        assert!(after.fibers.suspended_total > before.fibers.suspended_total);
        assert!(after.fibers.resumed_total > before.fibers.resumed_total);
    }
}
