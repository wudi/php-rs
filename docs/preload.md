# Super Preload (`PreloadSnapshot`) — Pre-Linked Runtime Snapshots

`php-rs` ships a worker-native **Super Preload** subsystem (`--preload <file.php>` / `PHPRS_PRELOAD`) that executes a preload script **once per worker thread**, captures a pre-linked snapshot of the resulting PHP runtime graph, and hydrates every subsequent request's `Vm` in microseconds — with **zero re-parsing, zero re-compiling, zero class linking, and 100% per-request mutable state isolation**.

Unlike traditional PHP-FPM OPcache preloading (which requires shared memory sizing, `opcache.preload_user`, and process-level restarts), `php-rs` Super Preload works uniformly across:
- **Worker pools**: `php-rs --preload preload.php --workers 4 --run ...`
- **Built-in HTTP server**: `php-rs --preload preload.php -S 127.0.0.1:8080`
- **PHP-FPM**: `PHPRS_PRELOAD=/app/preload.php php-fpm ...`
- **Single-shot CLI**: `php-rs --preload preload.php app.php`
- **Composed with Native Binary Symbol Index (`.phprs-idx`) + Cranelift JIT**: `php-rs --index app.phprs-idx --preload preload.php ...`

---

## Architecture & Lifecycle

```mermaid
flowchart LR
    subgraph WorkerInit["Once per Worker Thread (Bootstrap VM)"]
        A["preload.php"] --> B["Parse + Compile + Link\n(with .phprs-idx & INI)"]
        B --> C["Capture PreloadSnapshot\n(under mem::pause)"]
        C --> D["Drop Bootstrap VM +\nreset_thread_state()"]
    end

    subgraph RequestLoop["Per-Request Loop (Req #1 .. #N)"]
        E["RequestGuard::begin()"] --> F["Fresh Vm::with_extensions()"]
        F --> G["hydrate_preload_snapshot()\n(~150 us for 120 classes)"]
        G --> H["Execute Request Script\n(Zero parse/link for preloaded classes;\nCranelift JIT cache stays warm)"]
        H --> I["Shutdown + Drop Vm"]
    end

    D -->|"Cached in thread_local!\nTHREAD_PRELOAD"| G
```

### Why Hydration Requires Zero Bytecode Rewriting (`ClassId` Alignment)

In `php-engine`, linked classes live in a thread-local arena (`CLASSES: Vec<Rc<ClassEntry>>`) indexed by numeric `ClassId`. Every `Func::scope`, `Func::trait_scope`, `PropInfo::ce`, `PropInfo::origin`, and `ClassConst::ce` references classes by `ClassId`.

Because `Vm::with_extensions(sapi, registry)` registers builtin classes deterministically on every request:
1. At snapshot capture time, `PreloadSnapshot` records `base_class_id` and every entry in `CLASSES[base_class_id..]` in exact `ClassId` order — distinguishing lazily-linked builtin classes (`PreloadClassItem::Builtin`) from user classes/interfaces/traits/enums (`PreloadClassItem::User`).
2. At capture time, a topological dependency order (`topo_order`) is precomputed once so parents, interfaces, and traits always hydrate before subclasses — even when autoloading caused a subclass to reserve a lower `ClassId` than its parent.
3. On each request's hydration:
   - **Pass 1** replays `CLASSES[base_class_id..]` in exact `ClassId` order: builtin entries link via `vm.find_class()`, and user entries claim their exact `ClassId` via `reserve_class_id()`.
   - **Pass 2** materializes user `ClassEntry` objects in `topo_order` (with O(1) zero-copy `Rc::clone` for purely immutable stateless classes/interfaces/traits, and flat zero-rehash `IndexMap::clone` for stateful classes).
   - **Pass 3** populates `vm.classes`, `vm.class_order` (preserving canonical names and `class_alias()` entries in declaration order), `vm.functions`, `vm.constants`, `vm.included`, and `.phprs-idx` loaded-file state (`index_file_state`).

Result: **every `ClassId` matches 100% identically across requests with zero rewriting of `OpArray`, `Func`, `PropInfo`, or `ClassConst`.**

---

## Per-Request Isolation Guarantees

Sharing pre-linked metadata across requests must never leak mutable PHP state from Request #1 into Request #2. `PreloadSnapshot` enforces seven strict isolation invariants:

| Runtime State | Preload Sharing Strategy | Isolation Guarantee |
|---|---|---|
| **Static properties (`ClassEntry::statics`)** | Record parent-child `Rc::ptr_eq` sharing topology (`static_sources`) at capture | Fresh `Rc<RefCell<Zval::Undef>>` cells every request (`statics_ready = false`); inherited static cell sharing still works *within* each request |
| **Function / method `static $x` (`Func::statics`)** | Detect `oa.statics.is_empty()` at capture | Functions with no `static` vars share `Rc<Func>` directly; functions/methods/hooks with `static` vars are remapped per request (`HashMap<*const Func, Rc<Func>>`) with fresh `RefCell<Vec<Zval>>` while preserving inherited method static sharing |
| **Instance property defaults (`ClassEntry::defaults`, `PropInfo::default`)** | Keep `defaults` if already materialized & pure-immutable; save `CExpr::Lit` defaults otherwise | Any `CExpr::Lit` consumed by `init_class_defaults`'s `.take()` is automatically restored before the next request |
| **Class constants (`ClassConst`)** | Pure-immutable evaluated constants (`AllShared`) share `Rc<ClassConst>`; unevaluated / object / enum constants (`Template`) build fresh cells | Lazy constant expressions and object-valued constants evaluate cleanly per request |
| **Backed/Unit enums (`enum_cases`)** | Always reset `enum_cases` and `backed_ok = false` | Enum case objects are freshly created inside each request's object store |
| **Call-site cache (`OpArray::fn_cache`)** | `OpArray::fn_cache_dirty: Cell<bool>` set on `INIT_FCALL` cache fill | Cleared in O(1) before every request when dirty so preloaded functions calling request-local functions never hit stale `Rc<Func>` |
| **PHP Heap Accounting (`memory_get_usage()` / `memory_limit`)** | Capture, storage, and `Drop for PreloadSnapshot` are symmetrically wrapped in `crate::mem::pause()` | Preload snapshot memory never skews per-request heap counters or `memory_limit` |

Additionally, `PreloadSnapshot` shares `Rc<OpArray>` across requests, so **Cranelift Tier-1/2/3 JIT compiled code (`WORKER_JIT`) remains warm** across every hydrated request on the worker thread.

---

## Usage

### 1. Write a Preload Script

Preload your hot framework core (router, DI container, base models/services, helpers, constants). With `.phprs-idx` enabled, calling `class_exists()` triggers the native binary index automatically:

```php
<?php
// preload.php
require_once __DIR__ . '/src/helpers.php';

foreach ([
    App\Kernel::class,
    App\Http\Router::class,
    App\Container::class,
    App\BaseService::class,
] as $class) {
    class_exists($class);
}
```

### 2. Run with CLI, Worker Pool, HTTP Server, or FPM

```bash
# Single CLI execution
php-rs --preload preload.php app.php

# Multi-worker pool (recommended: combine --index + --preload)
php-rs --index app.phprs-idx --preload preload.php --workers 4 --run req1.php req2.php ...

# Built-in development HTTP server
php-rs --index app.phprs-idx --preload preload.php -S 127.0.0.1:8080 -t public/

# PHP-FPM via environment variables
PHPRS_SYMBOL_INDEX=/app/app.phprs-idx \
PHPRS_PRELOAD=/app/preload.php \
php-fpm -F -y /etc/php-fpm.conf
```

### 3. Inspect Capture & Hydration Metrics

Pass `--preload-stats` (or set `PHPRS_PRELOAD_STATS=1`):

```bash
php-rs --index app.phprs-idx --preload preload.php --preload-stats --workers 4 --run req.php ...
```

Example stderr output:
```text
[php-rs preload] captured 123 classes (+3 builtin, 0 aliases), 0 funcs, 0 consts, 124 files in 2.84ms (preload.php)
[php-rs preload] hydrated 123 classes, 0 funcs, 0 consts in 218us
[php-rs preload] summary: 200 hydrations, avg 149.5us/req, total 29.91ms
```

---

## Measured Benchmarks

**Workload**: 3,000-class PSR-4 framework corpus (interface + trait + abstract `BaseService` with static counter + 3,000 concrete subclasses), touching **120 classes per request** across **200 requests on 4 worker threads** (Apple Silicon, release build, byte-identical output verified against reference `php 8.5.14-dev -n`):

| Mode | Wall Time (200 reqs) | Latency / req | Throughput | Avg Hydrate | Speedup vs Composer |
|---|---:|---:|---:|---:|---:|
| 1. Composer `-o -a` classmap (4 workers) | 943.3 ms | 4.72 ms | 212.0 req/s | — | 1.00× |
| 2. `.phprs-idx` v2 AOT `--precompile` (4 workers) | 179.2 ms | 0.90 ms | 1,116.2 req/s | — | **5.26×** |
| 3. **Super Preload (hot 120) + `.phprs-idx` v2 (4 workers)** | **144.6 ms** | **0.72 ms** | **1,382.7 req/s** | **149.5 µs** | **6.52×** |
| 4. Super Preload (all 3,000) + `.phprs-idx` v2 (4 workers) | 435.4 ms | 2.18 ms | 459.3 req/s | 3,263.3 µs | 2.17× |

### Best Practice: Hot-Set Preload + `.phprs-idx` Long Tail

Notice the clear sweet spot shown by rows 3 and 4:
- **Preload the hot working set** (~100–300 framework/core classes touched on every request) → **~150 µs hydration**, zero parse/compile/link per request, **6.5× faster than Composer `-o -a`**.
- **Leave the cold long tail** (admin controllers, rarely-used DTOs, CLI commands) in `.phprs-idx` v2 (`--precompile`) → loaded lazily in O(1) only by requests that actually need them, avoiding unnecessary per-request hydration of unused stateful classes.

---

## Implementation Reference

- Core snapshot capture & hydration: [`crates/php-engine/src/preload.rs`](../crates/php-engine/src/preload.rs)
- Class arena helpers (`class_count`, `classes_since`, `reserve_classes_capacity`): [`crates/php-engine/src/class.rs`](../crates/php-engine/src/class.rs)
- Dirty call-cache tracking (`OpArray::fn_cache_dirty`): [`crates/php-engine/src/opcode.rs`](../crates/php-engine/src/opcode.rs), [`crates/php-engine/src/vm/calls.rs`](../crates/php-engine/src/vm/calls.rs)
- CLI / worker / HTTP server / FPM wiring: [`crates/php-cli/src/lib.rs`](../crates/php-cli/src/lib.rs), [`crates/php-cli/src/worker.rs`](../crates/php-cli/src/worker.rs), [`crates/php-cli/src/server.rs`](../crates/php-cli/src/server.rs), [`crates/php-cli/src/fpm/mod.rs`](../crates/php-cli/src/fpm/mod.rs)
- Integration & multi-worker isolation tests: [`crates/php-cli/tests/preload.rs`](../crates/php-cli/tests/preload.rs)
