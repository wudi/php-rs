# Engine Runtime Metrics

`php-rs` includes a process-wide, low-overhead runtime metrics subsystem in
`php-engine`, modelled on Go's `runtime/metrics` (self-describing metric
catalog + point-in-time snapshots) and JVM runtime MXBeans.

![php-rs Runtime & FPM Observability Grafana Dashboard](assets/grafana-runtime-metrics.png)

> A ready-to-run Prometheus + Grafana setup and the dashboard JSON used to
> capture the screenshot above are available in
> [`examples/observability/`](../examples/observability/).

## Design Goals

- **Zero hot-path allocation**: Counters and histograms use lock-free atomics;
  request heap peaks roll up at VM/request boundaries instead of per allocation.
- **Lazy OS sampling**: Process CPU time, RSS, open FDs, and thread count are
  queried on demand during `snapshot()`, with zero background threads.
- **100% PHP 8.5 compatibility**: PHP userland functions (`phprs_runtime_metrics*`)
  are lazily materialized in `Vm::find_function` so `get_defined_functions()`
  remains byte-identical to reference PHP under `-n`.
- **WASI-safe**: All engine metrics work on WASI; OS process metrics gracefully
  report zeros where POSIX/procfs APIs are unavailable.

## Surfaces

### 1. Rust API (`php_engine::metrics`)

```rust
use php_engine::metrics;

// Inspect the self-describing metric catalog
for desc in metrics::descriptions() {
    println!("{} ({}) - {}", desc.name, desc.prometheus_name, desc.help);
}

// Take a point-in-time typed snapshot
let snap = metrics::snapshot();
println!("GC runs: {}", snap.gc.runs_total);
println!("Compiled cache hits: {}", snap.compiled_cache.hits_total);

// Built-in renderers
let prom = snap.to_prometheus();
let om = snap.to_openmetrics();
let json = snap.to_json();
let summary = snap.to_text_summary();
```

### 2. HTTP Server (`php-rs serve`)

- `--metrics /metrics`: Automatically appends all `phprs_runtime_*` metrics to
  the Prometheus text exposition alongside HTTP, pool, task queue, and preload
  metrics.
- `--health /__health`: Includes a `"runtime"` JSON object containing VM,
  memory, GC, code caches, fibers, and OS process stats.

### 3. PHP-FPM (`pm.metrics_path`)

Configure an independent pool endpoint in `php-fpm.conf` without affecting
`pm.status_path`:

```ini
[www]
pm.metrics_path = /metrics
```

Supported response formats on `pm.metrics_path`:

- Default (`GET /metrics`): Prometheus text exposition
  (`text/plain; version=0.0.4; charset=utf-8`).
- `GET /metrics?openmetrics`: OpenMetrics 1.0.0 text
  (`application/openmetrics-text; version=1.0.0; charset=utf-8`, terminated with
  `# EOF`).
- `GET /metrics?json`: Structured runtime metrics JSON (`application/json`).

### 4. PHP Userland API

- `phprs_runtime_metrics(?string $prefix = null): array`
  Returns an associative array keyed by canonical metric name (e.g.
  `"/gc/runs/total:gc-cycles"`). Pass a prefix such as `"/gc/"` or `"/memory/"`
  to filter results. Histogram values return `["count" => int, "sum" => float, "buckets" => array]`.
- `phprs_runtime_metrics_describe(?string $prefix = null): array`
  Returns metadata descriptors (`name`, `prometheus_name`, `help`, `kind`,
  `unit`, `cumulative`) for every matching metric.
- `phprs_runtime_metrics_prometheus(): string`
  Returns the current Prometheus text exposition string directly.

### 5. CLI Exit Summary

Print engine runtime metrics to `stderr` on script exit (without affecting
`stdout`):

```sh
php-rs --runtime-metrics script.php
php-rs --runtime-metrics=json -r 'echo "ok\n";'
php-rs --runtime-metrics=prometheus script.php
PHPRS_RUNTIME_METRICS=text php-rs script.php
```

## Metric Catalog

| Domain | Canonical Prefix | Prometheus Prefix | Key Metrics |
|---|---|---|---|
| VM | `/vm/` | `phprs_runtime_vm_*`, `phprs_runtime_errors_*`, `phprs_runtime_exceptions_*`, `phprs_runtime_timeouts_total` | Active/created/completed VMs, errors by severity, thrown/uncaught exceptions, timeouts |
| Memory | `/memory/` | `phprs_runtime_memory_*` | Current thread heap/real bytes, last/max/cumulative request peak bytes, OOM events |
| GC | `/gc/` | `phprs_runtime_gc_*` | Total/automatic/manual runs, cycles collected, roots scanned, pause duration histogram |
| Source Cache | `/cache/source/` | `phprs_runtime_source_cache_*` | Entries, retained/max bytes, hits, misses, evictions, oversize bypasses, parse errors, clears, parse seconds |
| Compiled Cache | `/cache/compiled/` | `phprs_runtime_compiled_cache_*` | Entries, retained/max bytes, hits, misses, evictions, bypasses, invalidations, clears, compile seconds |
| Fibers | `/fibers/` | `phprs_runtime_fibers_*` | Active, started, completed, suspended, resumed |
| Process / OS | `/process/` | `phprs_runtime_process_*` | Uptime, user/system CPU seconds, resident memory (RSS), max RSS, open FDs, OS threads |
