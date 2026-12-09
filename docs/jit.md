# JIT execution of hot PHP code

The `jit` feature analyzes frequently executed PHP functions and loop regions
and builds CPU-independent plans. The checked backend executes those plans in
safe Rust. The experimental native backend generates machine code for supported
scalar loops and leaf functions. Code outside the supported plans
continues in the PHP interpreter.

## Entry and resume

Functions with a backward edge can compile on the first call. Loop-free
functions compile after 16 calls. A loop can also compile after 32 taken backward
edges in an interpreter frame. The analyzer extracts the region, infers slot
types, and determines the slots that are initialized at each exit.

The execution code keeps scalars unboxed. Array, object and string words identify
entries in request-local owner tables through checked indices. An entry guard checks the
current types and bindings before running the plan. A guard failure during a
loop writes back initialized values and resumes the original opcode. A guard
failure during a function restores any required values in a PHP frame and
resumes at the failing opcode. Side-effect-free recursive calls keep their
private frames in a bounded vector and can restart from the original PHP call.

Compiled loops poll at taken backward edges. Recursive frames poll on entry.
At an interrupt or timeout the interpreter processes the signal or emits the
diagnostic. Helpers can inline up to two levels. A guard failure replays from the
outer call's setup. A speculative property write in a method inline is held locally until
the remaining guards succeed.

## Ownership and caching

Array entries move into execution-local owners. The checked write verifies the
element and the key before separating a shared array. Packed foreach uses the
same snapshot as the interpreter and retains its cursor through deoptimization.
Object entries bind to the request's class IDs and validate the property flags.

Read-only string operations can use a byte count and first byte. Other operations
resolve a string owner and use copy-on-write. Mutable inline string buffers are
separate from caller buffers, and a returned value is copied before those
buffers can be reused. Request-owned string literals are resolved through tables
that are indexed by their originating opcode array.

Workers share immutable plans through `PROCESS_JIT`. The cache uses opcode
fingerprints and normalized class layout information. A request binds its own
class IDs and inline literal sources on each use. Reload swaps the cache
generation. In-flight execution retains its plan through `Arc`. A fork child
uses request-local compilation to avoid inherited process-cache locks.

| Source | Responsibility |
|---|---|
| [`jit/analyze.rs`](../crates/php-engine/src/jit/analyze.rs) | Type inference, region analysis, definite initialization, and call-site resolution |
| [`jit/safe_scalar.rs`](../crates/php-engine/src/jit/safe_scalar.rs) | Checked instructions, loop and call execution, and guard locations |
| [`jit/safe_string.rs`](../crates/php-engine/src/jit/safe_string.rs) | String queries, summary leaves, and preparation of concatenation operands |
| [`jit/native.rs`](../crates/php-engine/src/jit/native.rs) | Shared native lowering for scalar regions |
| [`jit_native.rs`](../crates/php-engine/src/jit_native.rs) | Executable memory ownership and the native call boundary |
| [`jit/runtime.rs`](../crates/php-engine/src/jit/runtime.rs) | Interpreter entry, request-local owner scopes, and PHP state restoration |
| [`jit/mod.rs`](../crates/php-engine/src/jit/mod.rs) | Compiled artifact cache, feature configuration, and statistics |

## CLI and verification

The `jit` feature is enabled by default in `php-engine` and `php-cli`. It is
opt-in for `php-runtime`.

```bash
target/release/php-rs script.php
target/release/php-rs --no-jit script.php
target/release/php-rs --jit-stats script.php
```

`PHPRS_JIT=0` disables JIT execution and `PHPRS_JIT_STATS=1` prints counters
to stderr. The serve metrics retain the `phprs_jit_*` names.

The [CLI differential cases](../tests/cases/jit) exercise both execution modes
against the pinned PHP reference. The
[shared-cache tests](../crates/php-cli/tests/jit_shared_cache.rs) cover multiple
workers, preloaded helpers, and cache invalidation after a reload. The
[migration record](safe-rust-kernel.md) contains release gates and measured
performance.

## Shared native backend migration

The native path lowers integer, boolean, and floating-point loop blocks and
functions on ARM64 macOS, ARM64 Linux, and x86-64 Linux. Functions can use
conditional branches, multiple returns, and back edges. The native path uses
the existing analysis, slot guards, and exit masks. A guard or interrupt
returns the bytecode position at which the interpreter resumes. An evicted
compiled entry keeps its code alive until the last in-flight invocation
releases the entry.

Native calls guard and encode scalar arguments together. They use the same
return and interpreter resume routines as checked functions. The runtime checks
timeouts and interrupts at call boundaries and polls within native loops.
Native double operations preserve signed zero and use the original opcode to
handle division by zero and produce PHP's observable NaN bits.
Native scalar code also lowers integer shifts, remainder, and three-way
comparison, and the numeric intrinsics for absolute value, integer division,
integer minimum and maximum, square root, floor, ceiling, and floating-point
classification.

Enable this path with `PHPRS_NATIVE_JIT=1`. The `native_loop_entries` and
`native_func_entries` counters in `--jit-stats` count machine-code entries.
During migration, unsupported graphs use the checked path where it applies.
Closed-form integer batches keep their existing execution strategy.

Eligible functions with back edges can compile to machine code on the first
call. Eligible loop-free functions start as checked code. After 256 successful
checked calls, a shared entry joins its cache generation's pending group. A worker
compiles the group when it reaches eight functions or one of its members
completes another 32 successful checked calls. The entries share the code
pages and those pages remain live until the last entry is released.
`native_funcs_compiled` counts functions published immediately or after
promotion. `native_func_batches` counts groups published together. After
publication, existing calls can finish
with the checked plan, which is released as workers switch to the native entry.
Reload starts with a fresh cache generation. A fork child can execute inherited
code. Its newly bound loop-free entries promote individually at 256 calls.

1. Extend the shared lowering to more hot scalar functions and the scalar
   operations accelerated by the ARM64 dispatcher. Keep one interpreter
   resume contract for all three targets.
2. Use the existing ownership helpers for hot array, string and object
   operations. Measure how much of each representative workload runs in
   native code and prioritize the operations that still account for its time.
3. Compare outputs, diagnostics and exit status with the pinned PHP reference,
   including interrupts, overflow, fibers, reload and multiple workers. Record
   cold compilation time, warm request latency and peak RSS using the same
   worker count and resource limits. Check the 2× target on representative
   end-to-end workloads within the current resource budget.
4. Switch defaults and remove the checked executor and platform-specific
   native tiers after the shared backend covers their measured workloads.
   The interpreter handles operations outside the native backend's coverage.

## Historical Cranelift benchmarks

These Apple Silicon macOS measurements are from releases with the former
machine-code backend. They record historical behavior and throughput.

### Cold Execution (First Invocation — Includes Cranelift Compile Time)

| Kernel | Ref PHP 8.5 `-n` | `php-rs --no-jit` (Interp) | **`php-rs` Cranelift JIT** | **JIT vs Ref PHP** | **JIT vs Interp** |
|---|---:|---:|---:|---:|---:|
| `empty_loop_5m` (top-level OSR) | 9.27 ms | 91.74 ms | **2.74 ms** | **3.38× faster** | **33.5×** |
| `sum_loop_5m` (top-level OSR `+=`) | 11.32 ms | 122.14 ms | **3.62 ms** | **3.13× faster** | **33.7×** |
| `typed_sum_5m` (function JIT) | 11.69 ms | 121.88 ms | **5.05 ms** | **2.31× faster** | **24.1×** |
| `typed_fib_30` (native self-rec) | 30.74 ms | 507.22 ms | **6.77 ms** | **4.54× faster** | **74.9×** |
| `untyped_fib_30` (untyped self-rec) | 28.40 ms | 468.06 ms | **6.77 ms** | **4.19× faster** | **69.1×** |
| `float_mandel` (200×200×50 float) | 14.35 ms | 149.88 ms | **2.59 ms** | **5.54× faster** | **57.9×** |
| `count_primes_50k` (int `%` nested) | 5.52 ms | 73.20 ms | **1.78 ms** | **3.10× faster** | **41.1×** |

### Warm Steady-State Execution (Already JIT-Compiled, Worker / FPM Style)

| Kernel | Ref PHP 8.5 `-n` | `php-rs --no-jit` (Interp) | **`php-rs` Cranelift JIT** | **JIT vs Ref PHP** | **JIT vs Interp** |
|---|---:|---:|---:|---:|---:|
| `typed_sum_5m` | 11.50 ms | 121.87 ms | **3.68 ms** | **3.12× faster** | **33.1×** |
| `typed_fib_30` | 30.77 ms | 504.49 ms | **6.40 ms** | **4.81× faster** | **78.8×** |
| `untyped_fib_30` | 28.37 ms | 464.92 ms | **6.39 ms** | **4.44× faster** | **72.8×** |
| `float_mandel` | 14.58 ms | 150.40 ms | **1.71 ms** | **8.53× faster** | **88.0×** |
| `count_primes_50k` | 5.51 ms | 72.30 ms | **1.23 ms** | **4.48× faster** | **58.8×** |

### Tier-2 Kernels (Packed Arrays, Typed Object Properties, Method Inlining)

| Kernel | Ref PHP 8.5 `-n` | `php-rs --no-jit` (Interp) | **`php-rs` Cranelift JIT2** | **JIT2 vs Ref PHP** | **JIT2 vs Interp** |
|---|---:|---:|---:|---:|---:|
| `arr_sum_1m` (packed `int[]` + `count()`) | 3.89 ms | 41.25 ms | **2.08 ms** | **1.87× faster** | **19.8×** |
| `dot_500k` (packed `float[]` dot product) | 3.25 ms | 32.94 ms | **1.90 ms** | **1.71× faster** | **17.3×** |
| `sieve_200k` (`array_fill` + read/write OSR) | 3.12 ms | 35.73 ms | **4.87 ms** | 1.56× slower (incl. alloc+compile) | **7.3×** |
| `obj_prop_500k` (`$c->v += 1`) | 3.83 ms | 59.03 ms | **1.53 ms** | **2.50× faster** | **38.6×** |
| `obj_method_500k` (`$c->inc(1)` inlined) | 8.03 ms | 120.53 ms | **1.56 ms** | **5.15× faster** | **77.3×** |
| `obj_get_inc_500k` (`inc` + `get` inlined) | 13.36 ms | 221.12 ms | **2.40 ms** | **5.57× faster** | **92.1×** |

### Worker Pool Throughput (`--workers 4`, 40× `fib(25) + mandel(120)`)

| Mode | Wall Time | Throughput | Speedup |
|---|---:|---:|---:|
| `php-rs --no-jit --workers 4` | 1,122.1 ms | 35.6 req/s | 1.0× |
| **`php-rs --workers 4` (Tier-2 JIT + Thread-Persistent Cache)** | **58.0 ms** | **689.9 req/s** | **19.4×** |

*(With `--jit-stats --workers 1`, Request #1 compiles 6 functions + 1 loop; Requests #2..#4 report `funcs_compiled=0 loops_compiled=0 cache_hits=7`.)*

### Tier-3 Kernels (Dense-Packed `foreach` & Cross-Function Scalar CFG Inlining)

| Kernel | Ref PHP 8.5 `-n` | `php-rs --no-jit` (Interp) | **`php-rs` Cranelift JIT3** | **JIT3 vs Ref PHP** | **JIT3 vs Interp** |
|---|---:|---:|---:|---:|---:|
| `foreach_sum_1m` (`foreach ($a as $v)`) | 3.11 ms | 46.88 ms | **1.84 ms** | **1.69× faster** | **25.5×** |
| `foreach_kv_1m` (`foreach ($a as $k => $v)`) | 4.68 ms | 61.12 ms | **2.45 ms** | **1.91× faster** | **24.9×** |
| `foreach_top_1m` (top-level OSR `foreach`) | 4.71 ms | 60.99 ms | **2.46 ms** | **1.91× faster** | **24.8×** |
| `clamp_sq_2m` (`sq(clamp($i % 200, 10, 150))`) | 54.56 ms | 796.55 ms | **3.45 ms** | **15.81× faster** | **230.9×** |
| `lerp_loop_2m` (`lerp(1.0, 5.0, $t)` in OSR) | 35.71 ms | 542.04 ms | **2.56 ms** | **13.95× faster** | **211.7×** |

### Tier-4 Kernels (Native Builtin Intrinsics & `TypeCheck` Folding, 2M iters each)

| Kernel | Ref PHP 8.5 `-n` | `php-rs --no-jit` (Interp) | **`php-rs` Cranelift JIT4** | **JIT4 vs Ref PHP** | **JIT4 vs Interp** |
|---|---:|---:|---:|---:|---:|
| `math_int` (`abs` + `min` + `max` + `intdiv`) | 44.96 ms | 1,418.91 ms | **4.22 ms** | **10.65× faster** | **336.2×** |
| `math_float` (`sqrt` + `abs` + `floor` + `ceil` + `min`/`max`) | 74.63 ms | 1,943.42 ms | **2.94 ms** | **25.38× faster** | **661.0×** |
| `str_ord` (`is_string` + `strlen` + `ord`) | 18.87 ms | 574.00 ms | **4.37 ms** | **4.32× faster** | **131.4×** |
| **Total (6M iterations)** | **138.47 ms** | **3,936.34 ms** | **11.53 ms** | **12.01× faster** | **341.4×** |

### Tier-5 Kernels (Associative Array Literal-Key Access + String Predicates, 500K iters each)

Workload: 7-key associative request map (`active`, `path`, `method`, `region`, `price`, `qty`, `hits`) exercising `isset($req['path'])`, `str_starts_with`, `str_contains`, `str_ends_with`, `===`, `strcmp($req['region'], 'us-east')`, `$req['hits'] += 1`, and float scoring:

| Kernel | Ref PHP 8.5 `-n` | `php-rs --no-jit` (Interp) | **`php-rs` Cranelift JIT5** | **JIT5 vs Ref PHP** | **JIT5 vs Interp** |
|---|---:|---:|---:|---:|---:|
| `osr_route_500k` (OSR assoc read/write + strings) | 53.33 ms | 528.48 ms | **36.15 ms** | **1.48× faster** | **14.62×** |
| `func_route_500k` (500K calls `classify_route(array $req)`) | 57.86 ms | 685.57 ms | **77.95 ms** | 1.35× | **8.80×** |
| **Total (1M iterations)** | **111.18 ms** | **1,214.05 ms** | **114.10 ms** | **0.97× (parity)** | **10.64×** |

### Tier-6 Kernels (Standalone Object Method JIT + Process-Wide `PROCESS_JIT` Code Sharing)

#### A. Standalone Instance Methods & Typed Object Parameters (`Body::integrate` + `Body::pairEnergy`)

| Kernel | Ref PHP 8.5 `-n` | `php-rs --no-jit` (Interp) | **`php-rs` Cranelift JIT6** | **JIT6 vs Ref PHP** | **JIT6 vs Interp** |
|---|---:|---:|---:|---:|---:|
| `Body::integrate(500k)` (4× `$this->prop` float loop) | 16.37 ms | 353.41 ms | **10.94 ms** | **1.50× faster** | **32.30×** |
| `Body::pairEnergy(self $other)` (100K standalone calls) | 2.84 ms | 49.36 ms | **15.30 ms** | 5.39× | **3.23×** |

#### B. Process-Wide `PROCESS_JIT` Across 8 Workers (`php-rs serve --workers 8`, 400 concurrent requests)

| Metric | Measured (`--workers 8`) |
|---|---:|
| `phprs_jit_compilations_total` | **1** *(compiled once across all 8 OS worker threads!)* |
| `phprs_jit_cache_hits_total` | **400** *(100% cross-worker cache hit rate)* |
| `phprs_jit_shared_cache_entries` | **1** *(resets cleanly to 0 on `SIGHUP`)* |
| Concurrent HTTP throughput (`score(2000)` / req) | **4,683.1 req/s** |

#### C. Cross-Request & Cross-Worker OOP `PROCESS_JIT` (`php-rs serve --workers 8 --preload`, 400 concurrent OOP requests)

Workload per request: `$body->integrate(5000, 0.001)` (4× `$this->prop` float loop) + 2,000-iteration OOP loop calling `$c->inc(1)` and `$c->get()` (4 unique OOP JIT kernels across fresh per-request VMs & `ClassId`s):

| Mode | Throughput (400 reqs) | Latency `p50` / `p99` | Total Compilations | `PROCESS_JIT` Cache Hits | Deopts |
|---|---:|---:|---:|---:|---:|
| `php-rs serve --workers 8 --preload --no-jit` | 1,228.8 req/s | 6.26 ms / 8.12 ms | 0 | 0 | 0 |
| **`php-rs serve --workers 8 --preload` (OOP `PROCESS_JIT`)** | **4,388.9 req/s (3.57×)** | **1.69 ms / 2.87 ms** | **4** *(down from 1,604)* | **1,600 (100%)** | **0** |

### Tier-7 Kernels (String Concatenation, `.=`, Rope Interpolation & String-Returning Functions)

| Kernel | Ref PHP 8.5 `-n` | `php-rs --no-jit` (Interp) | **`php-rs` Cranelift JIT7** | **JIT7 vs Ref PHP** | **JIT7 vs Interp** |
|---|---:|---:|---:|---:|---:|
| `csv_rope_200k` (`$csv .= "row=$i,val=$v,ok=1\n"`) | 10.27 ms | 68.35 ms | **8.04 ms** | **1.28× faster** | **8.50×** |
| `html_concat_200k` (`$html .= '<tr ...>' . $i . ...`) | 17.95 ms | 98.32 ms | **16.97 ms** | **1.06× faster** | **5.79×** |
| `make_key_200k` (Tier-7 standalone, before Tier-8 inlining) | 12.99 ms | 135.26 ms | 104.27 ms | 8.03× | 1.30× |

### Tier-8 Kernels (Cross-Function Inlining of String, Assoc-Array & Builtin-Intrinsic Helpers)

| Kernel | Ref PHP 8.5 `-n` | `php-rs --no-jit` (Interp) | **`php-rs` Cranelift JIT8** | **JIT8 vs Ref PHP** | **JIT8 vs Interp** |
|---|---:|---:|---:|---:|---:|
| `make_key_200k` (inlined rope builder + `strlen`, **11.5×** vs JIT7) | 10.14 ms | 123.93 ms | **9.10 ms** | **1.11× faster** | **13.62×** |
| `decorate_200k` (inlined COW `$s .= ":#" . $n` + `strlen`) | 9.76 ms | 99.50 ms | **6.88 ms** | **1.42× faster** | **14.47×** |
| `func_route_500k` (inlined 7-key assoc `classify_route(array $req)`) | 54.52 ms | 658.22 ms | **32.20 ms** | **1.69× faster** | **20.44×** |
