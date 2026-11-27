# Persistent PDO Connection Pool Governance & Telemetry (`phprs_pdo_pool_*`)

`php-rs` enhances PHP's standard `PDO::ATTR_PERSISTENT` connection cache with **production pool governance, LRU/idle/max-lifetime eviction, epoch-based cross-worker invalidation, zero-lock Prometheus `/metrics` & `/__health` telemetry, and lazy PHP management builtins (`phprs_pdo_pool_*`)**.

## 1. Architecture

- **Zero-Lock Per-Worker Ownership**: Each PHP worker thread in `php-rs serve` (and each background task worker in `TaskWorkerPool`) owns its thread-local `ThreadPdoPool` (`crates/php-engine/src/builtins/pdo.rs`), preserving Zend's single-threaded driver ownership for SQLite, MySQL, PostgreSQL, and DBLib with zero cross-thread lock contention.
- **Process-Wide Atomic Telemetry & Policy** ([`crates/php-engine/src/pdo_pool.rs`](../crates/php-engine/src/pdo_pool.rs)):
  - Process-wide atomics track `open_connections`, `hits`, `misses`, `liveness_failures`, `idle_evictions`, `lru_evictions`, `txn_rollbacks`, `clears`, and `clear_generation`.
  - When a worker thread exits cleanly (e.g., on `SIGTERM`), `ThreadPdoPool::drop` closes all cached native handles and decrements `open_connections` so gauges never drift.
- **Automatic Request Isolation**:
  - At `DbObj::drop` and request teardown (`close_request_connections()`), any uncommitted transaction on a persistent connection is automatically rolled back (incrementing `txn_rollbacks`), and request-owned callbacks/statement classes are released.
- **Credential Safety**: `PooledDb` stores the sanitized DSN separately from the lookup key so `phprs_pdo_pool_list()` never exposes passwords.
- **100% `php -n` Parity**: `phprs_pdo_pool_*` builtins are lazily resolved in `Vm::find_function` *only* when `vm.pdo_pool_enabled` is true (default ON in `php-rs serve`, opt-in via `--pdo-pool` or `PHPRS_PDO_POOL=1` in CLI). Plain CLI invocations leave all eviction limits at `0` (unlimited) and never expose non-standard functions.

## 2. CLI Flags & Defaults

### `php-rs serve` (enabled by default)
| Flag | Default | Description |
|---|---|---|
| `--pdo-pool-max-per-worker <N>` | `32` | Max cached persistent PDO handles per worker thread (`0` = unlimited; evicts LRU idle handles). |
| `--pdo-pool-idle-secs <S>` | `300` | Idle timeout in seconds before a cached persistent handle is closed (`0` = disabled). |
| `--pdo-pool-max-lifetime-secs <S>` | `0` | Hard max age in seconds for a persistent handle regardless of activity (`0` = unlimited). |
| `--no-pdo-pool` | off | Disable `phprs_pdo_pool_*` builtins, `/metrics` PDO gauges, and eviction caps. |

### `php-rs` CLI
| Flag / Env | Description |
|---|---|
| `--pdo-pool` / `PHPRS_PDO_POOL=1` | Enable `phprs_pdo_pool_*` builtins for single-script CLI runs and worker pools. |

## 3. PHP API (`phprs_pdo_pool_*`)

```php
// 1. Process-wide + current-worker telemetry snapshot
$stats = phprs_pdo_pool_stats();
// [
//   'open_connections' => 4,
//   'worker_connections' => 1,
//   'hits' => 400,
//   'misses' => 4,
//   'liveness_failures' => 0,
//   'idle_evictions' => 0,
//   'lru_evictions' => 0,
//   'txn_rollbacks' => 0,
//   'clears' => 0,
//   'clear_generation' => 0,
//   'max_per_worker' => 32,
//   'idle_timeout_ms' => 300000,
//   'max_lifetime_ms' => 0,
// ]

// 2. Inspect cached handles on the current worker (passwords redacted)
$list = phprs_pdo_pool_list();
// [['driver' => 'sqlite', 'dsn' => 'sqlite:/app/data.db', 'age_ms' => 1200, 'idle_ms' => 4, 'uses' => 98, 'in_use' => true]]

// 3. Evict idle handles on this worker older than $max_idle_ms (null = configured idle_timeout_ms)
$closed = phprs_pdo_pool_evict_idle(60_000);

// 4. Flush cached handles (all_workers=true bumps clear_generation so every worker flushes safely)
$closed = phprs_pdo_pool_clear(true);

// 5. Dynamically tune runtime limits
$cfg = phprs_pdo_pool_configure([
    'max_per_worker' => 16,
    'idle_timeout_ms' => 120_000,
    'max_lifetime_ms' => 3_600_000,
]);
```

## 4. Observability (`/__health` & Prometheus `/metrics`)

- **`/__health`**: embeds `"pdo_pool":{"open_connections":...,"hits":...,"misses":...,"liveness_failures":...,"idle_evictions":...,"lru_evictions":...,"txn_rollbacks":...}`.
- **`/metrics`**: exports 8 zero-VM Prometheus metrics:
  - `phprs_pdo_pool_open_connections` (gauge)
  - `phprs_pdo_pool_hits_total` (counter)
  - `phprs_pdo_pool_misses_total` (counter)
  - `phprs_pdo_pool_liveness_failures_total` (counter)
  - `phprs_pdo_pool_idle_evictions_total` (counter)
  - `phprs_pdo_pool_lru_evictions_total` (counter)
  - `phprs_pdo_pool_txn_rollbacks_total` (counter)
  - `phprs_pdo_pool_clears_total` (counter)

## 5. Measured Benchmark (`php-rs serve --workers 4`, SQLite WAL, 400 concurrent requests)

Workload: 8 concurrent HTTP clients issuing 400 prepared `SELECT` requests against a 1,000-row SQLite WAL database:

| Mode | Throughput | Latency `p50` / `p99` | Open Connections | Pool Hits / Misses |
|---|---:|---:|---:|---:|
| Non-persistent `new PDO($dsn)` | 1,634.4 req/s | 4.48 ms / 9.12 ms | 0 (reopened every req) | 0 / 0 |
| **Persistent `PDO::ATTR_PERSISTENT => true`** | **2,063.3 req/s (1.26×)** | **3.83 ms / 4.86 ms (1.88× tighter p99)** | **4** *(1/worker)* | **400 / 4 (99.0% hit)** |

*(For networked TCP databases such as MySQL or PostgreSQL, reusing persistent connections also eliminates per-request TCP+TLS+auth round trips.)*
