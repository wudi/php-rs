# In-Process Asynchronous Background PHP Task Queue (`phprs_task_*`)

`php-rs` ships a built-in, zero-broker, pure-Rust **asynchronous background PHP task worker pool** (`crates/php-engine/src/task_queue.rs` + `crates/php-cli/src/tasks.rs`) that lets HTTP handlers in `php-rs serve` (and CLI scripts with `--tasks` / `--task-workers N`) offload slow work to dedicated background PHP OS worker threads in **< 1 µs**.

- **Zero External Broker**: No Redis, RabbitMQ, Supervisor, or separate PHP-FPM queue daemon required.
- **Full Runtime Composition**: Every background task executes in a fresh, isolated `Vm` hydrated from the same live **Super Preload** snapshot, **`.phprs-idx`** binary symbol index, **`SharedStore`**, **`HttpPool`**, **Cranelift `PROCESS_JIT`** code cache, and **Capability Sandbox** policy.
- **Two Dispatch Targets**:
  - **Callable target** (e.g. `'App\\Jobs\\Mailer::send'`, `'compute_report'`): invokes a preloaded or `.phprs-idx`-indexed PHP function/static method directly with `$payload` as its first argument.
  - **Script file target** (e.g. `__DIR__ . '/jobs/report.php'`): runs a PHP script file where `phprs_task_payload()` reads the payload and `return $val;` becomes the task result.
- **Zero-Serialization Cross-Thread Transfer**: Payloads and return values cross threads via `SharedVal` (zero `serialize()` / JSON overhead, zero `Rc` sharing, strict `mem::pause()` isolation).
- **Zero `php -n` Drift**: `phprs_task_*` functions are lazily resolved in `Vm::find_function` *only* when a `TaskQueue` is attached (`php-rs serve` by default, or CLI `--tasks` / `--task-workers N`). Standard `php-rs script.php` stays 100% byte-identical to `php 8.5.14-dev -n`.

---

## 1. Architecture

```mermaid
flowchart LR
    HTTP["HTTP Worker Thread<br/>(php-rs serve)"] -->|"phprs_task_dispatch()<br/>0.77 µs enqueue"| Q["TaskQueue<br/>Ready VecDeque + Delayed Min-Heap<br/>+ Bounded Result Registry"]
    Q -->|"Condvar pop_next()"| TW1["Task Worker 0<br/>Fresh isolated Vm + Preload + PROCESS_JIT"]
    Q -->|"Condvar pop_next()"| TW2["Task Worker 1..N<br/>SharedStore + HttpPool + Sandbox"]
    TW1 -->|"SharedVal result / retry"| Q
    TW2 -->|"SharedVal result / retry"| Q
    HTTP2["HTTP Worker / CLI<br/>phprs_task_status() / phprs_task_await()"] -->|"O(1) lookup / Condvar wait"| Q
```

### Lifecycle & Reliability Guarantees
- **Delayed Scheduling (`delay_ms`)**: Uses a `BinaryHeap<Reverse<(Instant, u64)>>` min-heap with exact `Condvar::wait_timeout` wakeups (zero busy polling).
- **Built-In Recurring Interval & 5-Field Cron Scheduler (`phprs_task_schedule`)**: Shares the exact same `Condvar` + min-heap wakeup loop (zero extra scheduler thread, zero external `crontab` daemon!):
  - Supports millisecond intervals (`int >= 10`), `@every 500ms|5s|2m|1h`, `@minutely`/`@hourly`/`@daily`/`@weekly`, and full 5-field UTC cron expressions (`min hour dom mon dow`, supporting `*`, `*/N`, `A-B`, `A-B/N`, comma lists, and Sunday `0`/`7`).
  - **Preload-Safe Idempotent Upsert**: Registering a named schedule inside `--preload` across multiple HTTP/task workers deduplicates cleanly to **one** active schedule without firing duplicate ticks; editing the schedule and sending `SIGHUP` updates it seamlessly.
  - **Non-Overlapping Guard (`overlap => false` by default)**: If the prior run of a schedule is still `pending` or `running`, the tick is skipped and recorded in `phprs_task_schedule_skipped_overlap_total` instead of piling up backlog.
- **Automatic Retries (`max_retries`, `retry_delay_ms`)**: Uncaught PHP exceptions or script failures automatically re-enqueue the job up to `max_retries` times (0–10) after `retry_delay_ms`.
- **Cooperative Cancellation (`phprs_task_cancel`)**: Pending and delayed tasks can be cancelled in O(1) before a worker starts executing them.
- **Zero-Downtime Hot Reload (`SIGHUP`)**: Task workers share `reload_generation()` with HTTP workers, automatically refreshing their thread-local Super Preload snapshots and `.phprs-idx` symbol index on the next job after `SIGHUP`.
- **Graceful Shutdown Drain (`SIGTERM`)**: On shutdown, `php-rs serve` drains in-flight HTTP workers first, then closes the task queue and drains ready/in-flight background tasks cleanly before process exit.
- **Capability Sandbox Enforcement**: Dispatching a `.php` script target checks `sandbox::check_fs(..., false)` before queueing, and background task VMs inherit the active `SandboxPolicy`.

---

## 2. PHP API Reference

| Function | Signature | Description |
|---|---|---|
| `phprs_task_dispatch` | `(string $target, mixed $payload = null, array $options = []): int` | Enqueues a callable or `.php` script task and returns its monotonic `$task_id`. Rejects objects/resources/cycles with `ValueError`. |
| `phprs_task_status` | `(int $task_id): ?array` | Non-blocking snapshot: `id`, `target`, `state` (`pending`/`running`/`completed`/`failed`/`cancelled`), `attempts`, `max_retries`, `duration_ms`, `error`. |
| `phprs_task_await` | `(int $task_id, int $timeout_ms = 5000): array` | Blocks on a `Condvar` until completion or timeout (honors `max_execution_time`). Returns `id`, `state` (or `'timeout'`), `result`, `output`, `error`, `attempts`, `duration_ms`. |
| `phprs_task_cancel` | `(int $task_id): bool` | Cancels a pending/delayed task before execution begins. |
| `phprs_task_payload` | `(): mixed` | Inside a running task, returns the hydrated task payload (`null` outside a task). |
| `phprs_task_id` | `(): ?int` | Inside a running task, returns the integer task ID (`null` outside a task). |
| `phprs_task_stats` | `(): array` | Live counts: `workers`, `pending`, `delayed`, `running`, `dispatched`, `completed`, `failed`, `retried`, `cancelled`, `retained`, `schedules`, `schedule_triggers`, `schedule_skipped_overlap`. |
| `phprs_task_schedule` | `(string $name, string $target, int\|string $spec, mixed $payload = null, array $options = []): bool` | Registers or updates a named recurring interval/cron schedule (`true` if newly created, `false` if updated or already identical). Supports `immediate`, `overlap` (default `false`), `max_runs`, plus all dispatch options. |
| `phprs_task_unschedule` | `(string $name): bool` | Removes a named recurring schedule so no further ticks fire. |
| `phprs_task_schedules` | `(): array` | Lists active schedules (`name`, `target`, `spec`, `runs`, `skipped_overlap`, `last_task_id`, `next_in_ms`, `overlap`, `max_runs`). |

### `$options` Keys for `phprs_task_dispatch()`
- `delay_ms` (`int >= 0`, default `0`): defer execution by `delay_ms` milliseconds.
- `timeout_ms` (`int >= 0`, default `30000`): sets `max_execution_time` on the background task VM (`0` = unlimited).
- `max_retries` (`int 0..=10`, default `0`): automatic retries on failure.
- `retry_delay_ms` (`int >= 0`, default `100`): backoff delay before each retry attempt.
- `ttl` (`int >= 0`, default `300`): seconds to retain completed/failed results for `status`/`await` queries.

---

## 3. CLI Flags & Prometheus Metrics

```bash
# php-rs serve (enabled by default with 2 background task workers)
target/release/php-rs serve --listen 127.0.0.1:8080 --docroot public \
    --preload preload.php --workers 4 --task-workers 4 \
    --health /__health --metrics /metrics

# Disable background task queue in serve
target/release/php-rs serve --no-tasks ...

# Enable in CLI scripts (off by default to preserve 100% php -n parity)
target/release/php-rs --tasks script.php
target/release/php-rs --task-workers 4 --shared-store --preload preload.php script.php
```

When `--metrics` is enabled on `php-rs serve`, the Zero-VM Prometheus endpoint exports:
- `phprs_task_workers` (gauge)
- `phprs_task_pending` / `phprs_task_delayed` / `phprs_task_running` (gauges)
- `phprs_task_dispatched_total` / `phprs_task_completed_total` / `phprs_task_failed_total` / `phprs_task_retried_total` / `phprs_task_cancelled_total` (counters)
- `phprs_task_schedules` (gauge) / `phprs_task_schedule_triggers_total` (counter) / `phprs_task_schedule_skipped_overlap_total` (counter)

And `--health` JSON includes `"task_queue":{"workers":...,"pending":...,"delayed":...,"running":...,"completed":...,"failed":...,"schedules":...}`.

---

## 4. Measured Benchmarks (Apple Silicon macOS, Release Build)

### A. Micro-Benchmark & 4-Worker Preloaded Throughput (2,000 Isolated PHP Tasks)

| Metric | Measured (`--task-workers 4 --preload`) |
|---|---:|
| `phprs_task_dispatch()` enqueue latency | **0.77 µs / task** |
| End-to-end 2,000 isolated PHP tasks (hydrate + run + return + teardown) | **501.44 ms (3,988.5 tasks/s)** |

### B. HTTP Offload Latency & Throughput (`php-rs serve --workers 4 --task-workers 4 --preload`, 100 concurrent HTTP requests, 10 ms job)

| Endpoint | Wall Time (100 reqs) | Throughput | Latency `p50` / `p99` | Speedup |
|---|---:|---:|---:|---:|
| `/sync.php` (inline blocking job) | 395.0 ms | 253.1 req/s | 16.54 ms / 17.90 ms | 1.00× |
| **`/async.php` (`phprs_task_dispatch`)** | **40.2 ms** | **2,488.4 req/s** | **1.51 ms / 2.52 ms** | **9.83× throughput / 10.95× p50** |

*(All 101/101 background jobs drained cleanly with `phprs_task_failed_total = 0`.)*
