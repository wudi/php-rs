# Cross-Worker Native Shared Memory Store (`phprs_shared_*`)

`php-rs` keeps every PHP `Vm` strictly `!Send` with an isolated per-request `Rc` heap and thread-local `memory_limit` accounting — preserving PHP's share-nothing safety guarantee. When running multi-worker servers (`php-rs serve`, `php-fpm`, or `--workers N`), applications still need fast, lock-safe, in-process shared state for compiled route tables, feature flags, TTL caches, cache-stampede locks, and atomic rate-limit/metrics counters without paying IPC, Redis network roundtrips, or disk/serialization overhead.

`SharedStore` provides a **16-shard, `Send + Sync`, zero-serialization native Rust memory store** (`Arc<SharedStore>`) shared across all worker threads in a process, exposed via 10 `phprs_shared_*` functions.

## Architecture

```mermaid
flowchart LR
    subgraph Process["php-rs Process (serve / workers / FPM)"]
        subgraph W1["Worker Thread 1 (!Send Vm)"]
            H1["Per-Request Zval Heap"]
        end
        subgraph W2["Worker Thread 2 (!Send Vm)"]
            H2["Per-Request Zval Heap"]
        end
        subgraph W3["Worker Thread N (!Send Vm)"]
            H3["Per-Request Zval Heap"]
        end
        subgraph Store["Arc<SharedStore> (Send + Sync, mem::pause())"]
            S0["Shard 0 (RwLock<HashMap>)"]
            S1["Shard 1 (RwLock<HashMap>)"]
            SN["... Shard 15 (xxh3_64(key) & 15)"]
            M["Atomic Telemetry & Bounds\n(entries, bytes, hits, misses, sets, evictions)"]
        end
    end

    H1 <-->|"from_zval / to_zval\n(no Rc crosses threads)"| S0
    H2 <-->|"O(1) RwLock read\n+ Arc::clone"| S1
    H3 <-->|"atomic inc / add / cas"| SN
```

### Key Design Properties

1. **Zero-Serialization `SharedVal` Representation**:
   - Values are stored natively as immutable `Send + Sync` Rust enums (`Null`, `Bool`, `Int`, `Float`, `Str(Arc<[u8]>)`, packed `List(Arc<[SharedVal]>)`, and associative `Map(Arc<[(SharedKey, SharedVal)]>)`).
   - Sequential `0..N` PHP arrays are canonicalized to `List` and hydrate back via `ZArray::from_list` with zero key hashing.
   - Reads acquire only a shard `RwLock::read()` and perform an O(1) `Arc::clone`, releasing the lock immediately before hydrating request-scoped `Zval`s.
2. **Strict Request Isolation & Memory Accounting**:
   - No `Rc` pointer ever crosses thread boundaries: mutating an array returned by `phprs_shared_get()` never mutates the shared entry or another worker's heap.
   - Objects, resources, and circular array references are rejected with `\ValueError`.
   - All store-owned allocations/deallocations run symmetrically inside `crate::mem::pause()`, so cross-worker cache entries never skew an individual request's `memory_get_usage()` or trigger false `memory_limit` fatals.
   - Configured `max_entries` (default `65,536`) and `max_bytes` (default `64 MiB`) are enforced atomically across shards, lazily sweeping expired TTL entries before rejecting writes.
3. **100% `php -n` Differential Parity**:
   - The `phprs_shared_*` functions are resolved lazily in `Vm::find_function` *only* when `vm.shared_store.is_some()`.
   - Default CLI execution (`php-rs -n ...`) leaves `shared_store = None`, keeping `get_loaded_extensions()`, `get_defined_functions()`, and `function_exists()` 100% byte-identical to reference PHP 8.5.

## Enabling the Shared Store

| Mode | Default | CLI Flags / Environment Variables |
|---|---|---|
| `php-rs serve` | **Enabled** (64 MiB) | `--shared-store-mb <MB>` / `--no-shared-store` |
| `php-rs --workers N` / CLI / `-S` / `php-fpm` | Disabled (`php -n` parity) | `--shared-store`, `--shared-store-mb <MB>`, `PHPRS_SHARED_STORE=1`, `PHPRS_SHARED_STORE_MB=<MB>` |

`php-rs serve` also exposes live store counters in its zero-VM `--health` JSON endpoint:

```json
{"status":"ok","workers":4,"requests":20,"active_connections":1,"keep_alive_reuses":16,"uptime_ms":12,"shared_store":{"entries":2,"bytes":480,"hits":20,"misses":0}}
```

## PHP API Reference

All functions support full parameter metadata, named arguments, and Reflection:

| Function | Description |
|---|---|
| `phprs_shared_set(string $key, mixed $value, int $ttl_ms = 0): bool` | Unconditionally store or overwrite `$key`. `$ttl_ms = 0` means no expiration. Returns `false` if capacity bounds are reached. |
| `phprs_shared_add(string $key, mixed $value, int $ttl_ms = 0): bool` | Atomically insert `$key` **only if absent or expired**. Ideal for cache-stampede locks and one-time preload initialization. |
| `phprs_shared_get(string $key, mixed $default = null): mixed` | Fetch a fresh request-owned copy of `$key`, or `$default` if absent/expired. |
| `phprs_shared_has(string $key): bool` | Return `true` if a live (non-expired) entry exists for `$key`. |
| `phprs_shared_delete(string $key): bool` | Remove `$key`. Returns `true` if a live entry was deleted. |
| `phprs_shared_inc(string $key, int $delta = 1, int $ttl_ms = 0): int\|false` | Atomically increment/decrement an integer counter (initializes to `$delta` if absent/expired). Returns `false` if existing value is non-int or overflows `i64`. |
| `phprs_shared_cas(string $key, mixed $expected, mixed $new_value, int $ttl_ms = 0): bool` | Atomic compare-and-swap using strict PHP `===` semantics. |
| `phprs_shared_keys(string $prefix = ''): array` | Return all live keys starting with `$prefix`. |
| `phprs_shared_clear(): int` | Remove all entries across all 16 shards and return the count removed. |
| `phprs_shared_stats(): array` | Return `['entries', 'bytes', 'max_entries', 'max_bytes', 'hits', 'misses', 'sets', 'evictions', 'shards']`. |

## Usage Example: Preload + `php-rs serve`

Seed routes or compiled config once in `--preload`, then read and update atomically across all workers:

```php
// preload.php (runs once per worker at startup; phprs_shared_add is idempotent)
<?php
$routes = require __DIR__ . '/compiled_routes.php';
foreach ($routes as $path => $meta) {
    phprs_shared_add('route:' . $path, $meta);
}
```

```php
// public/index.php (runs on any worker thread per HTTP request)
<?php
$path = parse_url($_SERVER['REQUEST_URI'], PHP_URL_PATH);
$route = phprs_shared_get('route:' . $path);

// Atomic per-IP rate limiting with 60s window
$ipKey = 'rl:' . ($_SERVER['REMOTE_ADDR'] ?? 'unknown');
$hits = phprs_shared_inc($ipKey, 1, 60_000);
if ($hits > 1000) {
    http_response_code(429);
    exit('Too Many Requests');
}

// Stampede-safe lazy cache population
$item = phprs_shared_get('cache:homepage');
if ($item === null && phprs_shared_add('lock:homepage', 1, 5_000)) {
    $item = compute_expensive_homepage();
    phprs_shared_set('cache:homepage', $item, 30_000);
    phprs_shared_delete('lock:homepage');
}
```

Run with:

```bash
php-rs serve --listen 127.0.0.1:8080 --docroot public --preload preload.php --workers 4 --health /__health
```

## Measured Benchmarks

Measured on Apple Silicon (`target/release/php-rs`, 4 workers, 8 Keep-Alive HTTP clients × 250 reqs = 2,000 reqs) serving a 200-route + 50-flag config fixture (`39,894` bytes JSON / `50,596` bytes PHP `serialize`):

### HTTP Multi-Worker Throughput (`php-rs serve`, 4 workers)

| Strategy | Throughput | p50 Latency | p95 Latency | Speedup vs `unserialize` | Speedup vs `json_decode` |
|---|---:|---:|---:|---:|---:|
| **`phprs_shared_get(route)` + atomic `inc`** | **4,147.8 req/s** | **1.92 ms** | **2.01 ms** | **1.50×** | **1.29×** |
| **`phprs_shared_get(full 40 KB)` + atomic `inc`** | **3,498.2 req/s** | **2.27 ms** | **2.43 ms** | **1.26×** | **1.09×** |
| `json_decode(file_get_contents)` (read-only) | 3,209.0 req/s | 2.48 ms | 2.63 ms | 1.16× | 1.00× |
| `unserialize(file_get_contents)` (read-only) | 2,767.4 req/s | 2.88 ms | 3.04 ms | 1.00× | 0.86× |

### 4-Worker Parallel Microbenchmark (80,000 ops across 4 OS threads)

| Operation | Latency / op | Per-Worker Throughput | Aggregate (4 Workers) |
|---|---:|---:|---:|
| `phprs_shared_inc('k:cnt', 1)` | **578.5 ns** | **1.73M ops/s** | **~6.9M ops/s** |
| `phprs_shared_get('k:str')` (128 B string) | **762.2 ns** | **1.31M ops/s** | **~5.2M ops/s** |
| `phprs_shared_get('k:arr')` (nested array) | **1,104.0 ns** | **0.91M ops/s** | **~3.6M ops/s** |

## Implementation References

- Core store & PHP builtins: [`crates/php-engine/src/shared_store.rs`](../crates/php-engine/src/shared_store.rs)
- Lazy zero-overhead VM dispatch: [`crates/php-engine/src/vm/mod.rs`](../crates/php-engine/src/vm/mod.rs)
- CLI / Worker / `serve` integration: [`crates/php-cli/src/lib.rs`](../crates/php-cli/src/lib.rs), [`crates/php-cli/src/serve.rs`](../crates/php-cli/src/serve.rs)
- Concurrency & HTTP tests: [`crates/php-cli/tests/shared_store.rs`](../crates/php-cli/tests/shared_store.rs)
