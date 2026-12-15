# `php-rs serve` — Native Multi-Worker HTTP/1.1 + Keep-Alive Application Server

`php-rs serve` is a built-in, zero-dependency Rust HTTP/1.1 + Keep-Alive application server that combines all of `php-rs`'s runtime acceleration layers in a single binary — **no Nginx, no FastCGI/PHP-FPM socket hop, and no external supervisor required**:

- **Multi-Worker Concurrency**: Non-blocking `poll(2)` I/O multiplexer decoupled from `W` dedicated PHP worker threads. Hundreds of idle Keep-Alive connections consume **zero** PHP workers.
- **HTTP/1.1 Keep-Alive & Pipelining**: Exact `Content-Length` and chunked `Transfer-Encoding` framing, `TCP_NODELAY`, per-second cached `Date:` headers, configurable `--keep-alive-timeout` / `--keep-alive-max`, and clean HTTP/1.0 fallback.
- Workers combine the symbol index (`--index`), preload (`--preload`), the shared store (`phprs_shared_*`), and the capability sandbox (`--policy`).
- Each worker captures its preload snapshot before accepting traffic. Sending `SIGHUP` reloads the symbol index, clears the syntax and bytecode caches, and refreshes preload on each worker’s next request.
- The I/O thread serves static assets, JSON health checks (`--health`) and Prometheus metrics (`--metrics`).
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
        W1["Worker 1\nTHREAD_PRELOAD\nFresh Vm + RequestGuard"]
        W2["Worker 2\nTHREAD_PRELOAD\nFresh Vm + RequestGuard"]
        WW["Worker W\nTHREAD_PRELOAD\nFresh Vm + RequestGuard"]
    end

    C1 & C2 & CN <--> P
    P --> F
    P -->|"Parsed HttpRequest"| Q
    Q --> W1 & W2 & WW
    W1 & W2 & WW -->|"Framed HTTP/1.1 Response"| R
    R -->|"wake()"| P
```

### Why a Two-Tier I/O Poller + Worker Pool Design?

1. Each PHP worker owns its VM, class arena, object store, GC, and `THREAD_PRELOAD` snapshot. Requests and responses cross threads as `HttpRequest` and `WorkResult` values. Workers share immutable syntax trees and bytecode templates.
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

Pass top-level options such as `-d key=value`, `-n` and `-c` before `serve`.

```bash
php-rs -d memory_limit=256M -d date.timezone=UTC serve -w 4 -t public/
```

### Zero-Downtime Hot Reload (`SIGHUP`)

After deploying updated PHP files (and optionally rebuilding `app.phprs-idx`), send `SIGHUP` to the running `php-rs serve` PID:

```bash
kill -HUP <pid>
```

1. If `--index` is configured, `php-rs` opens and validates the new `.phprs-idx` first. If invalid, the previous index stays live and `phprs_reload_errors_total` increments.
2. The server invalidates the process-wide AST and bytecode caches and increments `reload_generation`.
3. In-flight requests keep their bytecode and open connections. Each worker captures a new preload snapshot on its next request.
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
- Preload and shared store metrics include `phprs_preload_hydrations_total`, `phprs_preload_hydrate_duration_seconds_total` and `phprs_shared_store_{entries,bytes,max_bytes,hits_total,misses_total,sets_total,evictions_total}`.
- Engine & OS runtime metrics (`phprs_runtime_*`): VM lifecycle, errors/exceptions/timeouts, heap peaks & OOMs, GC cycles & pause histogram, AST/bytecode caches, fibers, and OS CPU/RSS/FDs/threads. See [`docs/metrics.md`](metrics.md).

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
- Engine runtime metrics (`phprs_runtime_*`, `phprs_runtime_metrics()`): [`docs/metrics.md`](metrics.md)
