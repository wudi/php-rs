# `php-rs serve` — Native Multi-Worker HTTP/1.1 + Keep-Alive Application Server

`php-rs serve` is a built-in, zero-dependency Rust HTTP/1.1 + Keep-Alive application server that combines all of `php-rs`'s runtime acceleration layers in a single binary — **no Nginx, no FastCGI/PHP-FPM socket hop, and no external supervisor required**:

- **Multi-Worker Concurrency**: Non-blocking `poll(2)` I/O multiplexer decoupled from `W` dedicated PHP worker threads. Hundreds of idle Keep-Alive connections consume **zero** PHP workers.
- **HTTP/1.1 Keep-Alive & Pipelining**: Exact `Content-Length` and chunked `Transfer-Encoding` framing, `TCP_NODELAY`, per-second cached `Date:` headers, configurable `--keep-alive-timeout` / `--keep-alive-max`, and clean HTTP/1.0 fallback.
- **Full-Stack Native Acceleration**: Seamlessly composes **Native Binary Symbol Index (`--index`)** + **Super Preload (`--preload`)** + **Cranelift Tier-1–4 JIT** + **Cross-Worker Shared Store (`phprs_shared_*`)** + **Capability Sandbox (`--policy`)**.
- **Eager Worker Warm-Up & Zero-Downtime `SIGHUP` Hot Reload**: Every worker thread captures its thread-local `PreloadSnapshot` behind a startup barrier before accepting traffic. Sending `SIGHUP` atomically reloads `.phprs-idx`, invalidates engine AST/bytecode/JIT caches, and rolls each worker to the new `PreloadSnapshot` on its next request with **zero dropped connections** and **fail-safe rollback** if a newly edited preload script fails to compile.
- **Zero-VM Fast Paths & Observability**: Built-in `--health <path>` JSON metrics (~21,600 req/s), Prometheus text exposition `--metrics <path>` (**~38,200 req/s** with lock-free request latency histogram, status counters, preload/JIT/shared-store telemetry), and static asset serving directly on the I/O thread.
- **Graceful Shutdown Drain**: Async-signal-safe `SIGINT`/`SIGTERM` wakeup pipe stops accepting new traffic and drains in-flight PHP requests + pending socket writes up to `--shutdown-timeout` before exiting cleanly.

---

## Architecture

```mermaid
flowchart LR
    subgraph Clients["Concurrent HTTP/1.1 Keep-Alive Clients"]
        C1["Client 1 (KA)"]
        C2["Client 2 (KA)"]
        CN["Client N (KA)"]
    end

    subgraph IO["Non-Blocking I/O Multiplexer Thread (poll + TCP_NODELAY)"]
        P["poll(listen_fd, wake_pipe, client_fds[])"]
        F["Zero-VM Fast Path:\n--health JSON & Static Files"]
        Q["Condvar WorkQueue"]
        R["Response Queue + Self-Pipe Wakeup (~1-2 us)"]
    end

    subgraph Pool["PHP Worker Pool (W OS Threads)"]
        W1["Worker 1\nTHREAD_PRELOAD + WORKER_JIT\nFresh Vm + RequestGuard"]
        W2["Worker 2\nTHREAD_PRELOAD + WORKER_JIT\nFresh Vm + RequestGuard"]
        WW["Worker W\nTHREAD_PRELOAD + WORKER_JIT\nFresh Vm + RequestGuard"]
    end

    C1 & C2 & CN <--> P
    P --> F
    P -->|"Parsed HttpRequest"| Q
    Q --> W1 & W2 & WW
    W1 & W2 & WW -->|"Framed HTTP/1.1 Response"| R
    R -->|"wake()"| P
```

### Why a Two-Tier I/O Poller + Worker Pool Design?

1. **`Vm` stays `!Send` by design**: Each PHP worker thread owns its thread-local class arena, object store, GC, `THREAD_PRELOAD` snapshot, and Cranelift `WORKER_JIT` native code cache. No `Vm` or `Zval` ever crosses thread boundaries — only plain bytes (`HttpRequest` / `WorkResult`).
2. **Zero Keep-Alive head-of-line blocking**: If 200 browser/API clients hold persistent Keep-Alive connections open while idle, they stay parked on the single `poll(2)` loop while all `W` PHP worker threads stay 100% available for active requests.
3. **Sub-microsecond worker-to-poller handoff**: Rather than sleeping in a polling interval, workers push framed HTTP responses and write 1 byte to a non-blocking `pipe(2)` (`WakePipe`), waking `poll(2)` in ~1–2 µs.
4. **Full request isolation**: Every PHP request executes inside `RequestGuard::begin()` + `mem::reset_request()` with fresh per-request `statics`, object handles, GC roots, and `memory_limit` accounting.

---

## Usage

### Quick Start

```bash
# Serve current directory on 127.0.0.1:8080 (auto-sized worker pool)
php-rs serve

# Production-style front-controller with full native stack:
# .phprs-idx AOT index + Super Preload + Sandbox Policy + Health endpoint
php-rs serve \
  --listen 0.0.0.0:8080 \
  --docroot public/ \
  --router public/index.php \
  --workers 4 \
  --index app.phprs-idx \
  --preload preload.php \
  --policy sandbox.json \
  --health /__health \
  --metrics /metrics \
  --shutdown-timeout 10 \
  --quiet
```

### CLI Options

| Flag | Default | Description |
|---|---|---|
| `-l, --listen <addr:port>` | `127.0.0.1:8080` | Bind address (supports IPv6 `[::1]:8080` and ephemeral `127.0.0.1:0`) |
| `-t, --docroot <dir>` | Current directory | Document root directory |
| `-w, --workers <N>` | CPU count (`2..=16`) | Number of PHP worker threads |
| `--router <file.php>` / `<router.php>` | None | Optional front-controller script (`return false;` falls back to static asset) |
| `--index <file.phprs-idx>` | `PHPRS_SYMBOL_INDEX` | Native binary symbol index (`.phprs-idx` v2 AOT; atomically reloaded on `SIGHUP`) |
| `--preload <file.php>` | `PHPRS_PRELOAD` | Super Preload script (eagerly warmed on every worker; refreshed on `SIGHUP` with fail-safe rollback) |
| `--preload-stats` | `PHPRS_PRELOAD_STATS` | Print Super Preload capture & hydration summary to stderr |
| `--policy <file.json>` | `PHPRS_SANDBOX_POLICY` | Package-level capability sandbox policy |
| `--shared-store-mb <MB>` | `64` | Cross-worker shared memory store (`phprs_shared_*`) memory budget in MiB |
| `--no-shared-store` | Enabled | Disable cross-worker shared memory store |
| `--keep-alive-timeout <secs>` | `15` | Idle Keep-Alive connection eviction timeout |
| `--keep-alive-max <N>` | `1000` | Maximum requests served per Keep-Alive TCP connection |
| `--max-body <bytes>` | `16777216` (16 MiB) | Maximum HTTP request body size (returns `413` if exceeded) |
| `--max-requests <N>` | Unlimited | Gracefully drain and exit after serving `N` requests |
| `--shutdown-timeout <secs>` | `10` | Maximum graceful drain time on `SIGINT`/`SIGTERM` before exit |
| `--health <path>` | Disabled | Zero-VM JSON health/metrics endpoint (e.g. `/__health`) |
| `--metrics <path>` | Disabled | Zero-VM Prometheus text exposition endpoint (e.g. `/metrics`) |
| `-q, --quiet` | Off | Suppress per-request access logs for peak throughput |

Top-level `php-rs` flags (`-d key=value`, `-n`, `-c`, `--no-jit`, `--jit-stats`) also apply when passed before `serve`:

```bash
php-rs -d memory_limit=256M -d date.timezone=UTC serve -w 4 -t public/
```

### Zero-Downtime Hot Reload (`SIGHUP`)

After deploying updated PHP files (and optionally rebuilding `app.phprs-idx`), send `SIGHUP` to the running `php-rs serve` PID:

```bash
kill -HUP <pid>
```

1. If `--index` is configured, `php-rs` opens and validates the new `.phprs-idx` first. If invalid, the previous index stays live and `phprs_reload_errors_total` increments.
2. Process-wide AST and compiled bytecode caches are invalidated, and `reload_generation` increments atomically.
3. Open HTTP/1.1 Keep-Alive sockets and in-flight requests continue uninterrupted. On each worker's next request, stale thread-local Cranelift JIT entries are cleared and `--preload` is re-captured.
4. **Fail-safe rollback**: if an updated `--preload` script contains a syntax or runtime error, the worker logs the failure and keeps serving from its last valid `PreloadSnapshot` until the next `SIGHUP`.
5. `SharedStore` (`phprs_shared_*`) entries persist across reloads.

### Health & Prometheus Metrics Endpoints

When `--health /__health` is enabled, `GET /__health` responds directly from the I/O thread without constructing a PHP `Vm`:

```json
{"status":"ok","workers":4,"requests":800,"active_connections":8,"keep_alive_reuses":792,"reload_generation":1,"reloads":1,"uptime_ms":355,"shared_store":{"entries":2,"bytes":480,"hits":800,"misses":0}}
```

When `--metrics /metrics` is enabled, `GET /metrics` returns standard Prometheus exposition (`text/plain; version=0.0.4; charset=utf-8`) directly on the I/O thread, including:

- Server & connection metrics: `phprs_up`, `phprs_uptime_seconds`, `phprs_workers`, `phprs_requests_total`, `phprs_responses_by_status_total{code="2xx|3xx|4xx|5xx"}`, `phprs_active_connections`, `phprs_keep_alive_reuses_total`
- Reload telemetry: `phprs_reloads_total`, `phprs_reload_errors_total`, `phprs_reload_generation`
- Lock-free latency histogram: `phprs_request_duration_seconds_{bucket,sum,count}` (`0.5ms` .. `1s` + `+Inf`)
- Runtime acceleration metrics: `phprs_preload_hydrations_total`, `phprs_preload_hydrate_duration_seconds_total`, `phprs_jit_{compilations,cache_hits,executions,deopts}_total`, `phprs_shared_store_{entries,bytes,max_bytes,hits_total,misses_total,sets_total,evictions_total}`

---

## Measured Benchmarks

**Workload**: 500-class PSR-4 OOP application touching **60 classes + JIT scalar loop per request**, serving **800 requests across 8 concurrent clients** (Apple Silicon, release build; JSON output `{"ok":true,"sum":51310,"hits":60}` verified byte-identical to `php 8.5.14-dev -n`):

| Server Configuration | Throughput | p50 Latency | p95 Latency | p99 Latency | Total Wall (800 reqs) |
|---|---:|---:|---:|---:|---:|
| `php 8.5.14-dev -n -S` (1 worker, Composer classmap) | 1,029.2 req/s | 7.69 ms | 8.05 ms | 8.19 ms | 777.3 ms |
| `php-rs -S` (1 worker, Composer classmap) | 370.3 req/s | 21.20 ms | 27.43 ms | 28.51 ms | 2,160.5 ms |
| `php-rs serve` (4 workers, Keep-Alive, Composer classmap) | 936.0 req/s | 8.62 ms | 9.62 ms | 10.17 ms | 854.7 ms |
| **`php-rs serve` (4w, Keep-Alive + `.phprs-idx` + Super Preload + JIT)** | **3,423.1 req/s** | **2.30 ms** | **2.51 ms** | **2.73 ms** | **233.7 ms** |
| `php-rs serve` (4w, Keep-Alive, bare `/ping.php`) | 4,042.7 req/s | 1.93 ms | 2.12 ms | 2.34 ms | 197.9 ms |
| `php-rs serve` (4w, Keep-Alive, zero-VM `/__health`) | **21,682.8 req/s** | **0.31 ms** | **0.75 ms** | **0.98 ms** | **36.9 ms** |
| `php-rs serve` (4w, Keep-Alive, zero-VM Prometheus `/metrics`, 4,000 reqs) | **38,221.5 req/s** | **0.17 ms** | **0.37 ms** | — | **104.7 ms** |

**Zero-Downtime `SIGHUP` Reload Under Live Load** (4 concurrent Keep-Alive clients continuously requesting `/index.php` while deploying new `preload` code via `SIGHUP`):
- **976** `v1` responses → `SIGHUP` → **1,365** `v2` responses
- **0 errors / 0 dropped TCP connections**
- First `v2` response served in **2.15 ms** after `SIGHUP`

### Key Takeaways

- **9.24× faster than `php-rs -S`** and **3.33× faster than reference `php 8.5.14-dev -n -S`** on the exact same 60-class/request OOP + compute workload.
- Compare row 4 (`2.30 ms` p50 for 60 OOP classes + compute) vs row 5 (`1.93 ms` p50 for bare `echo 'pong'`): **hydrating and executing all 60 preloaded classes + JIT computation adds only `0.37 ms` per request**.
- **Fast Request Startup (`CachedStartupTemplate`)** shares ~1,500 builtin functions (`Rc<HashMap>`, copy-on-write on `disable_functions`) and ~2,500 immutable builtin constants (`Rc<BuiltinConstants>`) per thread via O(1) `Rc::clone`, skips dead CLI `std::env::vars_os()` + global `ENV_LOCK` work on HTTP/FPM requests, and removes redundant 64 KiB `BufWriter` double-buffering — boosting `php-rs serve` full-stack throughput by **+52%** (`2,250 → 3,423 req/s`) and bare `/ping.php` by **+61%** (`2,504 → 4,042 req/s`).
- The zero-VM I/O multiplexer sustains **21,682 req/s (`0.31 ms` p50)** on macOS loopback with zero external async runtime dependencies.

---

## Implementation Reference

- Multi-worker HTTP/1.1 + Keep-Alive server: [`crates/php-cli/src/serve.rs`](../crates/php-cli/src/serve.rs)
- Shared HTTP / SAPI helpers: [`crates/php-cli/src/server.rs`](../crates/php-cli/src/server.rs)
- CLI subcommand wiring: [`crates/php-cli/src/main.rs`](../crates/php-cli/src/main.rs), [`crates/php-cli/src/lib.rs`](../crates/php-cli/src/lib.rs)
- Concurrency, Keep-Alive, chunked body, router, health & preload isolation tests: [`crates/php-cli/tests/serve.rs`](../crates/php-cli/tests/serve.rs)
- `SIGHUP` hot reload, fail-safe rollback, Prometheus `/metrics`, and `SIGTERM` drain tests: [`crates/php-cli/tests/serve_reload_metrics.rs`](../crates/php-cli/tests/serve_reload_metrics.rs)
- Cross-worker shared memory store (`phprs_shared_*`): [`docs/shared-store.md`](shared-store.md)
- Structured-concurrency async HTTP client pool (`phprs_http_*`): [`docs/http-pool.md`](http-pool.md)
- In-process asynchronous background PHP task queue (`phprs_task_*`): [`docs/task-queue.md`](task-queue.md)
