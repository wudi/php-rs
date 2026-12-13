# JIT execution of hot PHP code

The `jit` feature analyzes frequently executed PHP functions and loop regions
and builds CPU-independent plans. The checked backend executes those plans in
safe Rust. The native backend generates machine code for supported scalar loops by
default on ARM64 macOS, ARM64 Linux and x86-64 Linux. Native function
promotion remains opt-in. Code outside the supported plans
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

A linear loop with no closed-form batch uses the same machine-code lowering
as a graph with one block and a backward branch. A call to a scalar helper can
become part of that graph, including argument calculations, nested helpers and
helpers with a conditional return. Each helper gets private compiler variables.
A failed guard writes back the caller state at the outer call setup. The VM
can then repeat the argument calculations and produce the PHP diagnostic or
promoted result. Resolved function names do not require runtime string owners.

Set `PHPRS_NATIVE_JIT=0` to use checked plans for loop regions, or
`PHPRS_NATIVE_JIT=1` to also enable native function promotion. The
`native_loop_entries` and `native_func_entries` counters in `--jit-stats`
count machine-code entries. Unsupported graphs use the checked path where it
applies. Closed-form integer batches keep their existing execution strategy.

With function promotion enabled, each VM routes calls through the
whole-function profiler before a direct frame push can bypass it.
Adjacent sends and builtin dispatch can still run together. The
`jit::runtime` tests select this path on their own VM, independently of
the host's frame compiler. This lets the same assertions exercise checked
plans on ARM64 macOS and other hosts without process-wide test settings.

Run `python3 -I tests/bench/scalar_regions.py --baseline /path/to/old/php-rs`
to compare the current release with a previous build and the pinned PHP CLI.
The runner warms each binary, alternates execution order, checks every result
and reports median timings. Each measured region includes the cost of entering
and compiling the loop in a fresh process.

Eligible functions start as checked code. After 256 successful checked calls,
a shared entry joins its cache generation's pending group. A worker compiles
the group when it reaches eight functions or one of its members completes
another 32 successful checked calls. A function that reaches a back-edge poll
in a successful call can trigger compilation immediately after that call.
Grouped entries share code pages until the last entry is released.
`native_funcs_compiled` counts published functions. `native_func_batches` counts
groups published together. After publication, existing calls can finish with
the checked plan, which is released as workers switch to the native entry.
Reload starts with a fresh cache generation. A fork child can execute inherited
code. Its newly bound entries promote individually.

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

## Direct calls on ARM64 macOS

The VM recognizes a complete sequence of up to eight consecutive positional
sends from CVs or literals. Named arguments, arguments requiring evaluation,
and longer sequences keep their ordinary instructions. The compiler records
the span for named functions, instance methods and dynamic calls, including
closures. Static methods and constructors use the same scan at runtime.
Static calls reserve the jump field for their method-cache index.

The resolved function records the number of positional arguments before
its first by-reference parameter, capped at 255. A call with up to eight
consecutive sends can check that bound once. Editing the function clears
the cached bound. The VM still checks each live local for an undefined
value or a reference before copying arguments.

For an individual positional argument, the interpreter and full-frame
ARM64 code can read an array element or a string byte directly from a
local or a declared property. They check the resolved parameter first.
A by-reference parameter needs the writable path. An ambiguous property,
a hook, a missing offset or a key requiring conversion also keeps the
original instructions. A temporary key is consumed only after a successful
read. The interpreter charges the entire sequence to its timer budget.

`DimensionRead` shares the rules for ordinary reads, quiet reads, `isset`
and `empty` across the interpreter and the ARM64 helpers. An array can
use an integer or string key. A string can use a signed integer offset.
The lookup borrows the current values of referenced operands without
retaining either borrow across diagnostics. An out-of-range ordinary
read falls back with the original operands. Quiet reads return null.
For a present byte, only ASCII `0` makes `empty` true.

The packed array emitter also accepts a computed integer index. Its
type, bounds and element checks precede any write. On success the
temporary index is cleared unless its slot now holds the result.
Temporary string keys still use the helper so their storage is released.

When a local already holds a reference, an individual send can copy the
handle for a by-reference parameter or copy the current value for a
by-value parameter. Full-frame code checks an exact type match inside
the reference and can initialize an omitted argument from a literal.
The VM handles conversions that may write back to the caller. Frameless
calls still exclude by-reference parameters. Their Rust helper can accept
a referenced local for a by-value parameter. It validates every argument
before copying the current values and leaves the caller's slots intact
if the callee needs to restart with a frame.

A string call to a cached global user function may enter an existing
native entry directly. The VM checks the current name and the argument
count. The span includes the final call instruction, so its length must
exceed the required parameter count. The eligible body can receive
arguments, assign local values, add, subtract, multiply, check the return
type and return. These operations cannot inspect a dynamic caller or
publish a write outside the frame. A failed guard leaves argument
evaluation intact for a normal dynamic frame. Calls that can inspect the
stack or invoke PHP code keep that frame throughout.

Full-frame ARM64 code shares a polling countdown between adjacent calls
and loop back edges. A fused predicate bypasses its branch instruction,
so the predicate emits the same check on the taken backward edge.
Reaching zero polls the timer at the target instruction and reloads the
budget. Forward jumps and fallthrough leave the counter unchanged.

The ARM64 compiler uses one call emitter for a full frame and a nested
frameless caller. A full frame takes its child slot range from the JIT
context. A frameless caller starts the next range after its own slots and
passes down the same upper bound. Both paths check capacity before copying
arguments and retain the original inputs until the callee succeeds. A nested
callee that can write an object property keeps a normal call boundary so
restarting its parent cannot repeat the write.

Case comparisons and length queries read the current callee's operands.
The interpreter and both ARM64 call paths use `Op::numeric_target` to
identify single-destination operations. Addition, subtraction, multiplication
and their compound forms can consume integer, double and boolean inputs.
References and PHP conversions retain the normal handlers.

Both ARM64 call paths use `emit_local_assign` for local assignment.
Before changing either slot, it verifies the source, the optional result
slot and the old destination. An assignment expression needs two owners.
If its result reuses the source temporary, the temporary stays live and
the local receives a copy. Otherwise the temporary moves into the local
and a used result receives its own copy.

Overwriting a local and freeing a temporary share a release check. A
shared string or array can lose one owner directly. A unique string uses
the normal allocator release. A last array owner can run destructors,
so the VM handles that case as well as objects and references. Counting
a temporary array also checks for another owner before reading its size
and releasing the temporary.

Integer pairs stay in the integer domain, including comparisons above
2⁵³. For multiplication, the high half of the signed product must match
the sign extension of the low half. An overflow guard returns to the VM
before either input is changed. A mixed pair converts the integer to
double. Each floating-point operation rounds independently. Both `<`
and `<=` reject unordered comparisons, and boolean comparisons keep PHP
truth conversion. The full-frame compiler can branch on the comparison
result directly without writing a temporary.

### Builtin arguments

The first lookup on a resolved global builtin records its operation in
`FuncRef`. Editing the declaration clears that classification. The
interpreter and ARM64 compiler use the same operation identifiers. Named
arguments and nonconsecutive sends keep the VM's parameter binding order,
including when a property read forms part of the argument sequence.

For eligible calls, both ARM64 frame kinds pass the context in `x0`, the
operation in `x1`, up to five borrowed argument addresses in `x2` through
`x6`, and a nullable result address in `x7`. Unused argument registers are
zero. Only helpers that cannot invoke user code may borrow these slots.
The helper finishes reading the inputs before writing the result. If it
declines a call, the original operands are still available to the VM.

For `htmlspecialchars`, the borrowed evaluator accepts a string and up to
three correctly typed positional arguments. A charset that would raise a
warning returns control to normal dispatch before any output allocation.
After parameter validation, an empty input returns the interned empty
string without resolving the charset. The interpreter and compiled calls
share the same conversion and entity rules.

### Sequential helper exits

On ARM64 macOS both compiler tiers distinguish sequential helpers from
helpers that return a bytecode position. Sequential status 0 advances one
instruction, 1 exits the compiled frame and 2 resumes the interpreter at
the position stored by the helper. The helper has already executed the
instruction, including any callbacks. A branching helper returns the next
position or `u64::MAX` to exit. The compiled function translates these
results to its own `RET_DONE` or `RET_DEOPT` convention.

Run `tests/cases/jit/sequential_exception_exit.php` with
`PHP_RS_TIER2=1` to check that throwing assignments, conversions and
argument reads stop at the correct instruction after promotion.

### Type guards for reusable code

Different closure instances can execute the same compiled op array. The
ARM64 compiler embeds scalar tags and cached class IDs in the generated
checks. A closure's parameter and return declarations belong to its
function and may be destroyed before the next invocation. When a check
requires reading one of these declarations, use the active function's
VM frame. The frameless compiler declines signatures it cannot check
using the available value guards.

### Temporary slots

The compiler keeps scalar results and potentially owning values in separate
slots. A scalar slot becomes available after its last read. For values that
can run destructors, the compiler only reuses a suffix of expired slots in
logical creation order. A value with an unknown lifetime ends the run.
Inputs and outputs of the same instruction have overlapping lifetimes.
Generators, exception regions and slots needed by native plans retain their
original identities.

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

## Borrowed property reads on ARM64 macOS

The frame compiler and Cranelift recognize a declared property followed by
an ordinary packed-array read with a local integer or nonnegative literal
key. The ARM64 frame compiler also recognizes the result of an inlined
zero-argument property getter after its method, property and return-type
guards. The receiver must be a local or the current object.

Both compilers check that the scratch and result slots contain only
non-owning scalar values before writing either one. A hit keeps the
array address in a register, copies the defined scalar element and
continues after the dimension read. The array never acquires a temporary
owner. A failed check continues with the original property copy. The
dimension instruction remains a valid entry point, including for
diagnostics, references, array holes and non-scalar elements. Set
`PHPRS_PROPERTY_INDEX=0` before startup to disable this optimization.

After a thread has completed a compiled request, its ARM64 code arena
can reuse an installed entry when every generated instruction and
embedded operand matches. The compiler still resolves the current
request's dependencies and emits the code. The index saves executable
space and installation work. It owns a copy of the instruction words,
bounded by the 4 MiB arena plus map overhead. A cache generation change
discards the index at the request boundary. Existing executable pages
remain valid until thread shutdown. A full arena can serve indexed hits
and declines new entries. Set `PHPRS_REUSE_CODE=0` to disable reuse.

## VM event counts

Build a separate executable for counting. Keep timing runs on the normal
release build. For example, run the following from the workspace root.

```sh
cargo build --locked -p php-cli --bin php-rs --features php-engine/vm-profile
PHPRS_VM_PROFILE=1 target/debug/php-rs -n tests/bench/frameworks/nikic_php_parser.php
PHPRS_VM_PROFILE=1 PHPRS_PROPERTY_INDEX=0 target/debug/php-rs -n tests/bench/frameworks/nikic_php_parser.php
```

The feature compiles in thread-local counters. The environment variable
prints a line to stderr at thread exit. Totals span all requests on
that thread. The default build contains no counter updates.

| Counter | Counted event |
|---|---|
| `frames`, `tmp_writes` | Frame construction through `with_slots_and_scope` and temporary writes through `Vm::set` |
| `rc_clones`, `rc_drops`, `string_clones`, `string_drops` | Rust strong handle and string clone/drop operations, excluding instructions emitted directly by the JIT |
| `direct_calls`, `direct_hits` | Entries and successful fusions in the direct function call helper |
| `dispatch` | Entries to the general branching opcode helper |
| `dimensions`, `tmp_arrays`, `integer_keys` | Dimension helper calls, the subset with temporary arrays, and the subset of those with integer keys |
| `dim_fallback` | Dimension helper calls that continue into general dispatch |
| `code_hits`, `compile_ns` | Identical code installations avoided and time spent in the two frame compilation entry points |

The frame compiler counters are specific to ARM64 macOS. Interpreting
a reduction in helper counts requires independent timing and output
checks. Use `--jit-stats` for the checked JIT's separate statistics.
