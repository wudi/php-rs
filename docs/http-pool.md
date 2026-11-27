# Structured-Concurrency Async HTTP Client Pool (`phprs_http_*`)

`php-rs` embeds a multi-threaded Tokio runtime inside `php-engine` (`crates/php-engine/src/net.rs`). Phase 15 exposes that runtime directly to PHP applications via a **process-wide, cross-worker HTTP/1.1 + HTTPS Keep-Alive connection pool** and **structured-concurrency fan-out API** (`phprs_http_multi`, `phprs_http_request`, `phprs_http_pool_stats`, `phprs_http_pool_clear`) — replacing verbose `curl_multi` boilerplate and per-request TCP handshakes with a single declarative call.

## Architecture

```mermaid
flowchart LR
    subgraph Workers["PHP Worker Threads (!Send Vm)"]
        W1["Worker 1\nphprs_http_multi($reqs)"]
        W2["Worker 2\nphprs_http_multi($reqs)"]
    end

    subgraph Gate["PHP Thread (Before Tokio Dispatch)"]
        SB["sandbox::check_net(vm, host)\nPer-Package Host Allowlist"]
    end

    subgraph Tokio["Shared Multi-Threaded Tokio Runtime (mem::pause())"]
        SEM["Semaphore(max_concurrency)"]
        T1["Task 1 (timeout)"]
        T2["Task 2 (timeout)"]
        TN["Task N (timeout)"]
        POOL["Arc<HttpPool>\nLIFO Idle Keep-Alive Buckets\n(host, port, tls) + Stale Retry"]
    end

    W1 & W2 --> SB --> SEM
    SEM --> T1 & T2 & TN
    T1 & T2 & TN <-->|"Reuse / Dial TCP+TLS"| POOL
```

### Design Guarantees

1. **Structured Concurrency with Fault Isolation**:
   - `phprs_http_multi()` spawns all requests on Tokio bounded by `max_concurrency` (default `64`, max `512`) and awaits every task before returning — zero orphaned background tasks.
   - Each request has an independent `timeout_ms` (default `10,000 ms`). A slow or failing upstream returns `['ok' => false, 'status' => 0, 'error' => '...']` without aborting sibling requests.
   - Exact PHP array keys (associative or indexed) are preserved in the returned map.
2. **Cross-Worker Keep-Alive Pooling + Stale-Socket Retry**:
   - Idle HTTP/1.1 (and HTTPS when built with `native-openssl`) sockets are pooled LIFO per `(host, port, tls)` across all workers in `php-rs serve`, `--workers N`, and `php-fpm` (default: up to `32` idle sockets/host, `256` total, `30s` idle TTL).
   - If an upstream closes an idle Keep-Alive socket before the next write/first byte read, `HttpPool` transparently retries once on a fresh TCP/TLS connection.
   - Full HTTP/1.1 framing: `Content-Length`, `Transfer-Encoding: chunked`, `HEAD`/`1xx`/`204`/`304`, close-delimited EOF, IPv6 `[::1]:port`, and custom headers/methods/bodies.
3. **Sandbox, Memory Accounting & 100% `php -n` Parity**:
   - Every outbound host is validated through `sandbox::check_net()` on the active PHP call stack *before* spawning Tokio tasks (preserving confused-deputy protection under `--policy`).
   - Tokio/pool allocations run inside `crate::mem::pause()`, while returned PHP arrays allocate normally on the calling request's heap.
   - `phprs_http_*` is resolved lazily in `Vm::find_function` *only* when `vm.http_pool.is_some()` — default `php -n` CLI runs stay 100% byte-identical to reference PHP 8.5.

## Enabling the Async HTTP Pool

| Mode | Default | CLI Flags / Environment Variables |
|---|---|---|
| `php-rs serve` | **Enabled** | `--no-http-pool` to disable; Prometheus `--metrics` exports `phprs_http_pool_*` |
| `php-rs` CLI / `--workers` / `-S` / `php-fpm` | Disabled (`php -n` parity) | `--http-pool` or `PHPRS_HTTP_POOL=1` |

## PHP API Reference

| Function | Description |
|---|---|
| `phprs_http_request(string $url, array $options = []): array` | Execute a single pooled HTTP/HTTPS request. |
| `phprs_http_multi(array $requests, array $options = []): array` | Execute N requests concurrently (each entry is a URL string or `['url' => ..., 'method' => ..., 'headers' => ..., 'body' => ..., 'timeout_ms' => ..., 'keep_alive' => ..., 'verify_peer' => ...]`). Batch `$options` supports `'max_concurrency'` and default `'timeout_ms'`. |
| `phprs_http_pool_stats(): array` | Return `['requests', 'reused', 'new_conns', 'errors', 'timeouts', 'idle_conns', 'hosts']`. |
| `phprs_http_pool_clear(): int` | Close all idle pooled connections and return the count closed. |

### Response Shape

```php
[
    'ok'          => true,                               // bool
    'status'      => 200,                                // int (0 on transport/timeout error)
    'headers'     => ['content-type' => 'application/json'], // lowercase header names
    'body'        => '{"ok":true}',                      // string
    'error'       => null,                               // ?string
    'reused_conn' => true,                               // bool (pooled Keep-Alive hit)
    'duration_ms' => 1.24,                               // float
]
```

## Example: API Gateway Fan-Out in `php-rs serve`

```php
<?php
// public/dashboard.php — fans out to 3 internal services concurrently on Tokio
$res = phprs_http_multi([
    'profile' => 'http://127.0.0.1:9001/users/42',
    'orders'  => [
        'url'        => 'http://127.0.0.1:9002/orders/search',
        'method'     => 'POST',
        'headers'    => ['Content-Type' => 'application/json'],
        'body'       => json_encode(['user_id' => 42, 'limit' => 5]),
        'timeout_ms' => 1500,
    ],
    'flags'   => 'http://127.0.0.1:9003/flags?user=42',
], ['max_concurrency' => 16, 'timeout_ms' => 3000]);

header('Content-Type: application/json');
echo json_encode([
    'profile' => $res['profile']['ok'] ? json_decode($res['profile']['body'], true) : null,
    'orders'  => $res['orders']['ok']  ? json_decode($res['orders']['body'], true)  : [],
    'flags'   => $res['flags']['ok']   ? json_decode($res['flags']['body'], true)   : [],
]);
```

## Measured Benchmarks (Apple Silicon macOS, Release Build)

Localhost asyncio HTTP/1.1 Keep-Alive mock upstream serving:
- **16-Way Microservice Fan-Out**: 16 endpoints × 20 ms simulated upstream latency × 5 waves = **80 calls** (theoretical floor: `100.0 ms`).
- **200 Fast Pooled Requests**: 20 concurrent calls × 10 waves = **200 calls** (`0 ms` upstream sleep).

| Client | 16-Way Fan-Out (80 calls) | 200 Fast Calls | Speedup (Fan-Out) | Speedup (Fast-200) |
|---|---:|---:|---:|---:|
| **`php-rs phprs_http_multi` (Tokio Keep-Alive pool)** | **108.49 ms** | **4.19 ms** *(47.7K req/s)* | **15.83×** vs seq / **1.04×** vs `curl_multi` | **6.55×** vs `curl_multi` / **9.53×** vs ref seq |
| `php 8.5.14-dev -n` `curl_multi` | 112.62 ms | 27.43 ms | 15.22× vs seq | 1.45× vs ref seq |
| `php 8.5.14-dev -n` sequential `file_get_contents` | 1,714.13 ms | 39.89 ms | 1.00× | 1.00× |
| `php-rs` sequential `file_get_contents` | 1,716.98 ms | 41.23 ms | 1.00× | 0.97× |

Pool stats on `php-rs` across all 280 requests: `requests=280, reused=260 (92.9% reuse), new_conns=20, errors=0, timeouts=0`.

## Implementation References

- Tokio Keep-Alive pool & PHP builtins: [`crates/php-engine/src/http_pool.rs`](../crates/php-engine/src/http_pool.rs)
- Lazy VM dispatch: [`crates/php-engine/src/vm/mod.rs`](../crates/php-engine/src/vm/mod.rs)
- CLI / `php-rs serve` & Prometheus metrics integration: [`crates/php-cli/src/lib.rs`](../crates/php-cli/src/lib.rs), [`crates/php-cli/src/serve.rs`](../crates/php-cli/src/serve.rs)
- Concurrency, reuse, chunked, timeout, sandbox & gateway tests: [`crates/php-cli/tests/http_pool.rs`](../crates/php-cli/tests/http_pool.rs)
