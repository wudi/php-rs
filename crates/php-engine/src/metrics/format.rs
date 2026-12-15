//! Zero-dependency formatters for [`super::MetricsSnapshot`]:
//! - Prometheus text exposition (`text/plain; version=0.0.4`)
//! - OpenMetrics 1.0.0 text exposition
//! - Structured JSON
//! - Human-readable CLI stderr summary

#![forbid(unsafe_code)]

use std::fmt::Write as _;

use super::{
    CacheMetrics, HistogramSnapshot, MetricKind, MetricSample, MetricValue, MetricsSnapshot,
};

pub(crate) fn format_prometheus(snap: &MetricsSnapshot) -> String {
    format_exposition(snap, false)
}

pub(crate) fn format_openmetrics(snap: &MetricsSnapshot) -> String {
    format_exposition(snap, true)
}

fn format_exposition(snap: &MetricsSnapshot, openmetrics: bool) -> String {
    let mut out = String::with_capacity(4096);
    for sample in snap.samples() {
        let d = sample.desc;
        let ty = match d.kind {
            MetricKind::Counter => "counter",
            MetricKind::Gauge => "gauge",
            MetricKind::Histogram => "histogram",
        };
        let prom_name = d.prometheus_name;
        // OpenMetrics counter family names omit the `_total` suffix in HELP/TYPE
        // when the sample line carries `_total`.
        let family_name = if openmetrics && d.kind == MetricKind::Counter {
            prom_name.strip_suffix("_total").unwrap_or(prom_name)
        } else {
            prom_name
        };
        let _ = writeln!(out, "# HELP {family_name} {}", d.help);
        let _ = writeln!(out, "# TYPE {family_name} {ty}");
        match sample.value {
            MetricValue::Uint64(v) => {
                let _ = writeln!(out, "{prom_name} {v}");
            }
            MetricValue::Float64(v) => {
                let _ = writeln!(out, "{prom_name} {v:.6}");
            }
            MetricValue::Histogram(h) => {
                write_histogram(&mut out, family_name, &h);
            }
        }
    }
    out
}

fn write_histogram(out: &mut String, name: &str, h: &HistogramSnapshot) {
    let mut cum = 0u64;
    for (label, count) in h.bucket_labels.iter().zip(h.bucket_counts.iter()) {
        cum = cum.saturating_add(*count);
        let _ = writeln!(out, "{name}_bucket{{le=\"{label}\"}} {cum}");
    }
    let _ = writeln!(out, "{name}_bucket{{le=\"+Inf\"}} {}", h.count);
    let _ = writeln!(out, "{name}_sum {:.6}", h.sum_seconds);
    let _ = writeln!(out, "{name}_count {}", h.count);
}

pub(crate) fn format_json(snap: &MetricsSnapshot) -> String {
    let mut out = String::with_capacity(2048);
    let _ = write!(
        out,
        "{{\"vm\":{{\"active\":{},\"created\":{},\"completed\":{},\"errors\":{{\"fatal\":{},\"warning\":{},\"notice\":{},\"deprecated\":{},\"other\":{}}},\"exceptions_thrown\":{},\"exceptions_uncaught\":{},\"timeouts\":{}}},",
        snap.vm.active_vms,
        snap.vm.vms_created_total,
        snap.vm.vms_completed_total,
        snap.vm.errors_fatal_total,
        snap.vm.errors_warning_total,
        snap.vm.errors_notice_total,
        snap.vm.errors_deprecated_total,
        snap.vm.errors_other_total,
        snap.vm.exceptions_thrown_total,
        snap.vm.exceptions_uncaught_total,
        snap.vm.timeouts_total,
    );
    let _ = write!(
        out,
        "\"memory\":{{\"current_usage_bytes\":{},\"current_real_bytes\":{},\"last_request_peak_bytes\":{},\"max_request_peak_bytes\":{},\"cumulative_request_peak_bytes\":{},\"oom_total\":{}}},",
        snap.memory.current_thread_usage_bytes,
        snap.memory.current_thread_real_bytes,
        snap.memory.last_request_peak_bytes,
        snap.memory.max_request_peak_bytes,
        snap.memory.cumulative_request_peak_bytes,
        snap.memory.oom_total,
    );
    let _ = write!(
        out,
        "\"gc\":{{\"runs\":{},\"automatic_runs\":{},\"manual_runs\":{},\"cycles_collected\":{},\"roots_scanned\":{},\"pause_seconds_sum\":{:.6},\"pause_seconds_count\":{}}},",
        snap.gc.runs_total,
        snap.gc.automatic_runs_total,
        snap.gc.manual_runs_total,
        snap.gc.cycles_collected_total,
        snap.gc.roots_scanned_total,
        snap.gc.pause_seconds.sum_seconds,
        snap.gc.pause_seconds.count,
    );
    write_cache_json(&mut out, "source_cache", &snap.source_cache, true);
    write_cache_json(&mut out, "compiled_cache", &snap.compiled_cache, true);
    let _ = write!(
        out,
        "\"fibers\":{{\"active\":{},\"started\":{},\"completed\":{},\"suspended\":{},\"resumed\":{}}},",
        snap.fibers.active,
        snap.fibers.started_total,
        snap.fibers.completed_total,
        snap.fibers.suspended_total,
        snap.fibers.resumed_total,
    );
    let _ = write!(
        out,
        "\"process\":{{\"uptime_seconds\":{:.6},\"cpu_user_seconds\":{:.6},\"cpu_system_seconds\":{:.6},\"resident_memory_bytes\":{},\"max_rss_bytes\":{},\"open_fds\":{},\"threads\":{}}}}}",
        snap.process.uptime_seconds,
        snap.process.cpu_user_seconds_total,
        snap.process.cpu_system_seconds_total,
        snap.process.resident_memory_bytes,
        snap.process.max_rss_bytes,
        snap.process.open_fds,
        snap.process.threads,
    );
    out
}

fn write_cache_json(out: &mut String, name: &str, c: &CacheMetrics, trailing_comma: bool) {
    let _ = write!(
        out,
        "\"{name}\":{{\"entries\":{},\"bytes\":{},\"max_bytes\":{},\"max_entries\":{},\"hits\":{},\"misses\":{},\"evictions\":{},\"bypasses\":{},\"clears\":{},\"invalidations\":{},\"errors\":{},\"duration_seconds\":{:.6}}}",
        c.entries,
        c.bytes,
        c.max_bytes,
        c.max_entries,
        c.hits_total,
        c.misses_total,
        c.evictions_total,
        c.bypasses_total,
        c.clears_total,
        c.invalidations_total,
        c.errors_total,
        c.duration_seconds_total,
    );
    if trailing_comma {
        out.push(',');
    }
}

pub(crate) fn format_text_summary(snap: &MetricsSnapshot) -> String {
    let mut out = String::with_capacity(512);
    let _ = writeln!(
        out,
        "[php-rs runtime metrics] uptime={:.3}s vms(active={} created={} completed={}) errors(fatal={} warn={} notice={} dep={}) exc(thrown={} uncaught={}) timeouts={}",
        snap.process.uptime_seconds,
        snap.vm.active_vms,
        snap.vm.vms_created_total,
        snap.vm.vms_completed_total,
        snap.vm.errors_fatal_total,
        snap.vm.errors_warning_total,
        snap.vm.errors_notice_total,
        snap.vm.errors_deprecated_total,
        snap.vm.exceptions_thrown_total,
        snap.vm.exceptions_uncaught_total,
        snap.vm.timeouts_total,
    );
    let _ = writeln!(
        out,
        "  memory: max_req_peak={}B last_req_peak={}B oom={} rss={}B max_rss={}B",
        snap.memory.max_request_peak_bytes,
        snap.memory.last_request_peak_bytes,
        snap.memory.oom_total,
        snap.process.resident_memory_bytes,
        snap.process.max_rss_bytes,
    );
    let _ = writeln!(
        out,
        "  gc: runs={} (auto={} manual={}) collected={} roots={} pause_total={:.3}ms",
        snap.gc.runs_total,
        snap.gc.automatic_runs_total,
        snap.gc.manual_runs_total,
        snap.gc.cycles_collected_total,
        snap.gc.roots_scanned_total,
        snap.gc.pause_seconds.sum_seconds * 1000.0,
    );
    let _ = writeln!(
        out,
        "  caches: source(entries={} bytes={} hits={} misses={} evict={}) compiled(entries={} bytes={} hits={} misses={} evict={} bypass={})",
        snap.source_cache.entries,
        snap.source_cache.bytes,
        snap.source_cache.hits_total,
        snap.source_cache.misses_total,
        snap.source_cache.evictions_total,
        snap.compiled_cache.entries,
        snap.compiled_cache.bytes,
        snap.compiled_cache.hits_total,
        snap.compiled_cache.misses_total,
        snap.compiled_cache.evictions_total,
        snap.compiled_cache.bypasses_total,
    );
    let _ = writeln!(
        out,
        "  fibers: active={} started={} completed={} suspended={} resumed={} | process: cpu_user={:.3}s cpu_sys={:.3}s fds={} threads={}",
        snap.fibers.active,
        snap.fibers.started_total,
        snap.fibers.completed_total,
        snap.fibers.suspended_total,
        snap.fibers.resumed_total,
        snap.process.cpu_user_seconds_total,
        snap.process.cpu_system_seconds_total,
        snap.process.open_fds,
        snap.process.threads,
    );
    out
}

/// Helper used by `samples()` consumers that want a flat representation.
#[allow(dead_code)]
pub(crate) fn sample_name(s: &MetricSample) -> &'static str {
    s.desc.name
}
