# `php-rs serve` — Native Multi-Worker HTTP/1.1 + Keep-Alive Application Server

`php-rs serve` is a built-in, zero-dependency Rust HTTP/1.1 + Keep-Alive application server that combines all of `php-rs`'s runtime acceleration layers in a single binary — **no Nginx, no FastCGI/PHP-FPM socket hop, and no external supervisor required**:

- **Multi-Worker Concurrency**: Non-blocking `poll(2)` I/O multiplexer decoupled from `W` dedicated PHP worker threads. Hundreds of idle Keep-Alive connections consume **zero** PHP workers.
- **HTTP/1.1 Keep-Alive & Pipelining**: Exact `Content-Length` and chunked `Transfer-Encoding` framing, `TCP_NODELAY`, per-second cached `Date:` headers, configurable `--keep-alive-timeout` / `--keep-alive-max`, and clean HTTP/1.0 fallback.
- **Full-Stack Native Acceleration**: Seamlessly composes **Native Binary Symbol Index (`--index`)** + **Super Preload (`--preload`)** + **Cranelift Tier-1/2/3 JIT** + **Capability Sandbox (`--policy`)**.
- **Eager Worker Warm-Up**: Every worker thread captures its thread-local `PreloadSnapshot` behind a startup barrier *before* the server accepts its first TCP connection — eliminating cold-start latency on request #1.
- **Zero-VM Fast Paths**: Built-in `--health <path>` JSON metrics endpoint (~21,800 req/s) and static asset serving directly on the I/O thread (when no PHP router script is configured).
- **Graceful Shutdown**: Async-signal-safe `SIGINT`/`SIGTERM` wakeup pipe drains in-flight requests and flushes pending socket buffers before exiting cleanly.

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
  --quiet
```

### CLI Options

| Flag | Default | Description |
|---|---|---|
| `-l, --listen <addr:port>` | `127.0.0.1:8080` | Bind address (supports IPv6 `[::1]:8080` and ephemeral `127.0.0.1:0`) |
| `-t, --docroot <dir>` | Current directory | Document root directory |
| `-w, --workers <N>` | CPU count (`2..=16`) | Number of PHP worker threads |
| `--router <file.php>` / `<router.php>` | None | Optional front-controller script (`return false;` falls back to static asset) |
| `--index <file.phprs-idx>` | `PHPRS_SYMBOL_INDEX` | Native binary symbol index (`.phprs-idx` v2 AOT) |
| `--preload <file.php>` | `PHPRS_PRELOAD` | Super Preload script (eagerly warmed on every worker before accepting traffic) |
| `--preload-stats` | `PHPRS_PRELOAD_STATS` | Print Super Preload capture & hydration summary to stderr |
| `--policy <file.json>` | `PHPRS_SANDBOX_POLICY` | Package-level capability sandbox policy |
| `--keep-alive-timeout <secs>` | `15` | Idle Keep-Alive connection eviction timeout |
| `--keep-alive-max <N>` | `1000` | Maximum requests served per Keep-Alive TCP connection |
| `--max-body <bytes>` | `16777216` (16 MiB) | Maximum HTTP request body size (returns `413` if exceeded) |
| `--max-requests <N>` | Unlimited | Gracefully drain and exit after serving `N` requests |
| `--health <path>` | Disabled | Zero-VM JSON metrics endpoint (e.g. `/__health`) |
| `-q, --quiet` | Off | Suppress per-request access logs for peak throughput |

Top-level `php-rs` flags (`-d key=value`, `-n`, `-c`, `--no-jit`, `--jit-stats`) also apply when passed before `serve`:

```bash
php-rs -d memory_limit=256M -d date.timezone=UTC serve -w 4 -t public/
```

### Health / Metrics Endpoint

When `--health /__health` is enabled, `GET /__health` responds directly from the I/O thread without constructing a PHP `Vm`:

```json
{"status":"ok","workers":4,"requests":800,"active_connections":8,"keep_alive_reuses":792,"uptime_ms":355}
```

---

## Measured Benchmarks

**Workload**: 500-class PSR-4 OOP application touching **60 classes + JIT scalar loop per request**, serving **800 requests across 8 concurrent clients** (Apple Silicon, release build; JSON output `{"ok":true,"sum":51310,"hits":60}` verified byte-identical to `php 8.5.14-dev -n`):

| Server Configuration | Throughput | p50 Latency | p95 Latency | p99 Latency | Total Wall (800 reqs) |
|---|---:|---:|---:|---:|---:|
| `php 8.5.14-dev -n -S` (1 worker, Composer classmap) | 993.7 req/s | 7.98 ms | 8.41 ms | 8.66 ms | 805.1 ms |
| `php-rs -S` (1 worker, Composer classmap) | 291.1 req/s | 27.13 ms | 41.21 ms | 42.42 ms | 2,748.2 ms |
| `php-rs serve` (4 workers, Keep-Alive, Composer classmap) | 841.2 req/s | 9.56 ms | 11.00 ms | 11.48 ms | 951.0 ms |
| **`php-rs serve` (4w, Keep-Alive + `.phprs-idx` + Super Preload + JIT)** | **2,250.9 req/s** | **3.51 ms** | **3.89 ms** | **4.23 ms** | **355.4 ms** |
| `php-rs serve` (4w, Keep-Alive, bare `/ping.php`) | 2,504.5 req/s | 3.17 ms | 3.42 ms | 3.61 ms | 319.4 ms |
| `php-rs serve` (4w, Keep-Alive, zero-VM `/__health`) | **21,852.5 req/s** | **0.31 ms** | **0.74 ms** | **1.00 ms** | **36.6 ms** |

### Key Takeaways

- **7.73× faster than `php-rs -S`** and **2.27× faster than reference `php 8.5.14-dev -n -S`** on the exact same 60-class/request OOP + compute workload.
- Compare row 4 (`3.51 ms` p50 for 60 OOP classes + compute) vs row 5 (`3.17 ms` p50 for bare `echo 'pong'`): **hydrating and executing all 60 preloaded classes + JIT computation adds only `0.34 ms` per request**.
- The zero-VM I/O multiplexer sustains **21,852 req/s (`0.31 ms` p50)** on macOS loopback with zero external async runtime dependencies.

---

## Implementation Reference

- Multi-worker HTTP/1.1 + Keep-Alive server: [`crates/php-cli/src/serve.rs`](../crates/php-cli/src/serve.rs)
- Shared HTTP / SAPI helpers: [`crates/php-cli/src/server.rs`](../crates/php-cli/src/server.rs)
- CLI subcommand wiring: [`crates/php-cli/src/main.rs`](../crates/php-cli/src/main.rs), [`crates/php-cli/src/lib.rs`](../crates/php-cli/src/lib.rs)
- Concurrency, Keep-Alive, chunked body, router, health & preload isolation tests: [`crates/php-cli/tests/serve.rs`](../crates/php-cli/tests/serve.rs)
