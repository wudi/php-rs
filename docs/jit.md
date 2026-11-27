# Cranelift Tier-1 through Tier-9 Native JIT (`php-jit`)

`php-rs` ships an embedded, pure-Rust **Cranelift native JIT compiler** (`crates/php-engine/src/jit/`) with **zero LLVM/C++ dependencies**:

- **Tier 1**: Compiles hot monomorphic scalar PHP functions (including direct register-ABI native self-recursion) and hot scalar loop regions (via On-Stack Replacement on backward jumps) directly to native ARM64 / x86_64 machine code.
- **Tier 2**: Extends the type lattice (`ValTy::{Scalar, PackedArr, Obj}`) to accelerate **packed `ZArray` indexing** (`count()`, `sizeof()`, `$a[$i]`, `$a[$i] = $v`, `$a[$i] += $v`), **typed `ZObject` property fast paths** (`$c->v`, `$c->v = $x`, `$c->v += $d`, `$c->v++`), and **monomorphic straight-line method inlining** inside hot loops (`$c->inc(1)`, `$c->get()`).
- **Tier 3**: Adds **native dense-packed `foreach ($arr as [$k =>] $v)` iteration** (both whole-function and mid-loop OSR, with exact `JitIterBuf` cursor writeback/materialization on deopt) and **cross-function acyclic pure-scalar CFG inlining** (e.g., `clamp()`, `sq()`, `lerp()`, supporting branches & multiple `return`s inside inlined helpers, with exact caller-IP deopt replay and cache fingerprinting).
- **Tier 4**: Adds **native builtin call intrinsics** (`abs`, `intdiv`, `min`, `max`, `sqrt`, `floor`, `ceil`, `fmod`, `sin`, `cos`, `exp`, `log`, `is_nan`, `is_finite`, `is_infinite`, `strlen`, `ord`), copied read-only string metadata (`ValTy::Str`), and **compile-time `Opcode::TypeCheck` constant folding** (`is_int`, `is_float`, `is_bool`, `is_string`, `is_array`, `is_object`, `is_null`, `is_scalar`) — eliminating PHP frame push and ZPP overhead for hot math, clamp, and string-inspection loops while preserving exact PHP 8.5 deopt guards (`abs(PHP_INT_MIN)`, `intdiv` division-by-zero / `PHP_INT_MIN / -1`, `min`/`max` NaN, PHP 8.5 `ord()` `len != 1` deprecation, `disable_functions`, and namespace shadowing).
- **Tier 5**: Extends JIT into real-world web/routing/data workloads with **associative array literal-key access (`ValTy::AssocArr`)** using compile-time precomputed key hashes (`$req['price']`, `$req['path']`, `$req['hits'] += 1`, `isset($req['active'])`, `count($req)`), **native string comparison & predicates** (`===`, `!==`, PHP string truthiness `""`/`"0"`, `strcmp`, `str_starts_with`, `str_ends_with`, SIMD `str_contains` via `memchr::memmem`), **`PathBegin` + `PathDim` + `SendVarEx PATH` direct array-element builtin arguments** (e.g. `strcmp($req['region'], 'us-east')`), `PROCESS_JIT`-safe literal resolution through execution-local checked string owners, and full `ValTy::Str` CV/TMP writeback on loop exit and deopt.
- **Tier 6**: Replaces the per-thread worker cache with a **process-wide shared JIT code cache (`PROCESS_JIT`)** so multi-worker `php-rs serve` / worker pools compile each kernel **once across all OS worker threads** (with `SharedCodeOwner` RAII page pinning across zero-downtime `SIGHUP` reloads and the `phprs_jit_shared_cache_entries` Prometheus gauge), adds **standalone Object Method JIT & `$this->prop` Loop OSR** (`$this->prop` reads/writes/increments and typed `Class` / `self` object parameters in `try_jit_function` and `try_jit_loop`, with exact `Frame::this` materialization on mid-method deopt), and makes **all OOP kernels VM-independent via `JitCtx::class_ids` indirection** (`SharedFuncCode` / `SharedLoopCode` + layout-hashed `PersistentKey` bound to each request's `ClassId`s in ~50 ns, eliminating per-request recompilation for `$this->prop` methods, object-param functions, and inlined-method OSR loops!).
- **Tier 7**: Accelerates real-world template/CSV/HTML/JSON rendering with **native string concatenation (`Concat`), in-place `.=` (`AssignOp(Concat)`), double-quoted string interpolation (`RopeInit`/`RopeAdd`), `(string)` casts, and string-returning functions** backed by a stack-inline `JitStrPool` (`[Vec<u8>; 24]`) with zero-copy entry/exit moves, fixed-point PHP COW alias closure, stack decimal integer formatting, runtime `precision` INI support, PHP 8.5 `NAN`-to-string warning deopt, and `memory_limit` enforcement.
- **Tier 8**: Generalizes **cross-function helper inlining (`InlinedFuncSite` v2)** from pure-scalar functions to full **string-building, rope-interpolating, associative-array, packed-array, and Tier-4/5 builtin-intrinsic helpers** (`<= 64` ops, side-effect-free, full CFG with branches and multiple `return`s), reusing `Lowerer` directly via child lowering with `JitCtx::inlined_literals` pointer switching (`PROCESS_JIT`-safe across workers/requests), disjoint callee scratch slots in `JitStrPool` with COW isolation across multiple helper calls and mutated `string` parameters, and exact caller-`InitFcallByName` deopt replay.
- **Tier 9**: Extends cross-function inlining to **2-level nested helper chains** (`caller -> outer_helper -> inner_helpers`, e.g. `build_entry -> make_key + pick_label`, guarded by an ancestor `inlining_stack` against mutual recursion, recursive `inlined_oas` literal interning, disjoint `JitStrPool` `[Vec<u8>; 32]` scratch slices, and root-caller `deopt_override` replay preserving full nested stack traces), adds **native dense-packed array push (`$arr[] = $v` for `int`/`float`/`bool`)**, and adds **`array_key_exists` / `key_exists` and `array_sum` builtin intrinsics** with exact PHP 8.5 deopt guards (`memory_limit`, `i64` overflow promotion, empty `array_sum([]) -> int(0)`, sparse holes, and canonical numeric string keys).

All tiers preserve **100% byte-identical `php -n` semantics** through cold deoptimization stubs.

---

## 1. Architecture & Execution Pipeline

```mermaid
flowchart TD
    A["PHP Bytecode (OpArray)"] --> B{"Hot Trigger"}
    B -->|"Function call count >= 16<br/>(or >= 1 if body has loop)"| C["analyze_function()<br/>Monomorphic Scalar Type Inference<br/>+ Self-Call Pattern Matcher"]
    B -->|"Loop back-edge hits >= 32<br/>(inside run_ops)"| D["analyze_loop()<br/>Natural Loop Extractor<br/>+ Definite-Init Dataflow"]
    C --> E["Cranelift SSA Lowering<br/>(lower.rs: unboxed I64/F64/I8)"]
    D --> E
    E --> F["Native Machine Code<br/>(JITModule, lazy per-Vm)"]
    F -->|"Normal Return / Loop Exit"| G["Box Scalar / Writeback Live Slots"]
    F -->|"Overflow / Div0 / Shift / NaN-bool<br/>Timeout / pcntl Signal / Rec Depth"| H["Cold Deopt Stub<br/>Spill Valid Slots & Return resume_ip"]
    H --> I["Vm::run_ops() resumes exact opcode<br/>(100% byte-identical php -n behavior)"]
```

### Core Components

| Module | Responsibility |
|---|---|
| [`crates/php-engine/src/jit/mod.rs`](../crates/php-engine/src/jit/mod.rs) | `JitRuntime`, process-wide `PROCESS_JIT` shared code cache (`RwLock<Option<Arc<ProcessJitGen>>>`, `SharedCodeOwner` RAII page pinning, double-checked compile deduplication, `clear_process_jit_cache()` for `SIGHUP`), `JitCtx` (including `this_ptr`), `OpArrayJit` O(1) cache scoped by `vm_id`, `JitStats`, and `PHPRS_JIT` / `PHPRS_JIT_STATS` env defaults. |
| [`crates/php-engine/src/jit/compiler_service.rs`](../crates/php-engine/src/jit/compiler_service.rs) | Thread-confined Cranelift backend, bounded Send-only lowering snapshots, checked recursive plan conversion and shared service leases; no handwritten Send/Sync. |
| [`crates/php-engine/src/jit/helpers.rs`](../crates/php-engine/src/jit/helpers.rs) | Fast C-ABI helpers registered on `JITBuilder` for packed `ZArray` reads/writes/len (`phprs_jit_arr_*`) and typed `ZObject` slot reads/writes/checked-add (`phprs_jit_obj_*`). |
| [`crates/php-engine/src/jit/analyze.rs`](../crates/php-engine/src/jit/analyze.rs) | Fixed-point Tier-2 `ValTy` abstract interpreter (`Scalar`, `PackedArr`, `Obj`), definite-initialization bitmask (`def_before`), loop-region extraction, self-call matcher, and monomorphic straight-line method inliner. |
| [`crates/php-engine/src/jit/lower.rs`](../crates/php-engine/src/jit/lower.rs) | Cranelift `0.138` SSA code generator: unboxed `I64` / `F64` / `I8` / pointer registers, hardware overflow checks (`sadd_overflow`/`ssub_overflow`/`smul_overflow`), native self-recursion, inline method bodies, back-edge interrupt polling, and cold deopt stubs. |
| [`crates/php-engine/src/jit/runtime.rs`](../crates/php-engine/src/jit/runtime.rs) | `Vm::try_jit_loop` (OSR hook in `Vm::run_ops`) and `Vm::try_jit_function` (call hook in `Vm::do_call`), pre-entry `Rc::make_mut` COW separation for mutated arrays, symmetric `mem::pause()` heap isolation, and frame materialization on mid-function deopt. |

---

## 2. Two Complementary Compilation Modes

### A. Loop-Region OSR (On-Stack Replacement)
Top-level scripts and methods frequently surround hot numeric loops with I/O, `hrtime()`, `echo`, or object allocations. Requiring an entire function to be pure scalar would miss those loops.

Instead, whenever a taken backward jump (`target_ip <= ip`) hits `LOOP_OSR_THRESHOLD` (32 iterations) in `Vm::run_ops`:
1. `analyze_loop()` extracts the natural loop region `[header_ip..=backedge_ip]`, ignoring non-scalar code outside the loop.
2. Live-in slots are seeded from the current runtime `frame.slots` types; any slot written inside the loop is verified not to be a PHP `&` reference (and frames with `fflags::ATTACHED` aliased variables are skipped).
3. All remaining iterations execute in native CPU registers (`I64`/`F64`/`I8`).
4. On any exit edge leaving `[header_ip..=backedge_ip]` (or on deopt), only slots in the exact definite-initialization bitmask (`def_before`) are written back to `frame.slots`, and `Vm::run_ops` resumes at `target_ip`.

### B. Whole-Function Scalar JIT + Native Self-Recursion
When a user function (typed **or** untyped!) is invoked with scalar arguments (`int`, `float`, `bool`):
- Functions containing a loop compile eagerly on **call #1**; loop-free functions compile at **call #16**.
- **Leaf functions** take `(slots_buf, ctx) -> raw_bits` with full mid-body OSR deoptimization: if an overflow or timeout occurs at `resume_ip`, the runtime materializes the exact PHP `Frame` at `resume_ip` with spilled slots and hands off seamlessly to `Vm::run_ops`.
- **Self-recursive functions** (e.g. `fib(int $n): int` or untyped `fib($n)`) compile to a **direct register-ABI inner function** `(arg0, ..., argN, ctx_ptr) -> ret` wrapped by a thin C-ABI trampoline. Recursive calls execute as raw native `bl`/`call` instructions with **0 PHP frames and 0 `Zval` allocations**. Because Tier-1 pure scalar functions have zero observable side effects before returning, any deopt (overflow, timeout, or recursion depth `> 512`) returns `STATUS_FALLBACK_ENTRY` and lets the interpreter re-run the call with the exact PHP stack trace and error semantics.

---

## 3. Exact PHP 8.5 Semantics & Safety Guarantees

Every operation that can diverge from raw machine instructions is explicitly guarded and deopts to the interpreter:

| Edge Case | JIT Guard & Behavior |
|---|---|
| **Signed `i64` overflow** (`+`, `-`, `*`, `+=`, `++`, `--`) | Uses Cranelift `sadd_overflow` / `ssub_overflow` / `smul_overflow`; branches to cold deopt stub so the VM promotes to `float` identically. |
| **Division / Modulo by zero** | Checks `rhs == 0.0` (catches `+0.0` and `-0.0`) or `rhs == 0` -> deopts so VM throws `DivisionByZeroError`. |
| **`PHP_INT_MIN % -1`** | Explicitly branches to `0` (avoiding hardware `SIGFPE` trap on `srem`). |
| **Bit shifts (`<<`, `>>`)** | Unsigned check `rhs < 64`; negative shifts (`ArithmeticError`) and `>= 64` shifts deopt to the interpreter. |
| **PHP 8.5 `(bool)NAN` warning** | Before converting any `Float` to `Bool` (`JmpZ`/`JmpNz`/`Bool`/`BoolNot`/`(bool)`), checks `fcmp(Unordered, x, x)` -> deopts so VM emits `"unexpected NAN value was coerced to bool"`. |
| **IEEE-754 `NaN` comparisons** | Matches Zend's `threeway` (`<=>` returns `1` for `NAN`) and `<`/`<=`/`===`/`!==` bit-for-bit. |
| **`max_execution_time` & `pcntl` async signals** | Loop back-edges decrement a register countdown (`4096`) and poll `*ctx.timer_expired \| *ctx.pcntl_interrupt` (2 byte loads every 4,096 iterations). Recursive functions share `ctx.poll_countdown`. On signal/expiry, JIT deopts cleanly so timeout fatal messages and signal handlers match `php -n`. |
| **Deep / Infinite recursion** | Recursive JIT caps native call depth (`512` frames) and returns `STATUS_FALLBACK_ENTRY`, letting the VM hit `zend.max_allowed_stack_size` / `MAX_FRAMES` with the exact PHP fatal error. |
| **`memory_get_usage()` & `memory_limit` isolation** | Analysis runs **before** lazily creating `JitRuntime`, and all JIT metadata/Cranelift allocations and drops are wrapped in symmetric `crate::mem::pause()` guards so internal compiler memory never perturbs PHP request heap accounting. |
| **Polymorphic calls & references** | Entry type-guards verify argument/slot `ValTy`, packed flag, `ClassId`, and non-reference status; mismatched calls fall through to the interpreter with zero penalty. |
| **Packed array COW & heterogeneous elements** | Mutated arrays undergo `Rc::make_mut` once at JIT entry (preserving Copy-On-Write aliases). Out-of-bounds indices, holes, refs, or non-matching element types trigger `STATUS_DEOPT` so PHP emits exact warnings or type promotions. |
| **Object hooks, readonly, lazy & typed `TypeError`** | Properties with hooks, `readonly`, virtual, lazy, frozen, or unset flags are rejected/deopted. Checked `phprs_jit_obj_add_int` never mutates on overflow, so inlined methods replay cleanly from `InitMethodCall` to promote untyped properties or throw `TypeError` on typed properties. |
| **Process-wide `PROCESS_JIT` cache safety (Scalar + OOP)** | All `!uses_ns_builtins` kernels touching `<= MAX_JIT_CLASSES` (8) distinct classes — including pure scalar/array/string functions, standalone `$this->prop` instance methods, typed object-param functions, and OSR loops with inlined methods — share machine code via `PROCESS_JIT` (capped at 512 entries). Generated Cranelift code never embeds VM-local `ClassId` immediates; instead it loads `ctx.class_ids[class_slot]` at runtime, and `PersistentKey` hashes normalized `ValTy::Obj(class_slot)`, property slot offsets & scalar types, and each inlined method's `OpArray` fingerprint. On each request, `analyze_*` validates the live `ClassEntry` layout/visibility/hooks/readonly flags and binds the cached `SharedFuncCode`/`SharedLoopCode` (`entry_fn` + `SharedCodeOwner` RAII guard) to that VM's `ClassId`s in O(1) with zero Cranelift compilation. `SIGHUP` (`clear_process_jit_cache()`) atomically swaps the generation while keeping in-flight executable pages pinned. |
| **Standalone Object Method JIT & `$this` OSR** | `try_jit_function` and `try_jit_loop` guard exact `this_class_id` and `ValTy::Obj(cid)` parameter `ClassId`s on entry (`Point`, `self`, `object`, `mixed`), rejecting subclasses or hooked/readonly/lazy properties cleanly. Mid-method deopt materializes `Frame::this = call.this.take()` at the exact failing `resume_ip` without re-executing prior property writes. |
| **Tier-7 String Concat, `.=`, Rope & `(string)` Casts** | Stack-inline `JitStrPool` (`[Vec<u8>; 24]`) separates unique live-in strings with zero copy on entry and moves results back into `ZStr::new` with zero copy on exit. Fixed-point COW closure gives any slot receiving a copy from a mutable buffer its own exclusive buffer (`$snap = $s; $s .= $s;` is 100% isolated). Float-to-string checks `val.is_nan()` and `mem::overflow_pending()` *before* mutating buffers so PHP 8.5 NaN warnings and `memory_limit` fatals fire cleanly with zero double-appends, while `JitCtx::precision` keeps `ini_set('precision', ...)` exact across `PROCESS_JIT` cache hits. |
| **Packed `foreach` cursor & holes** | Only dense packed arrays (`is_dense_packed()`, zero holes) enter native `foreach`. On heterogeneous element deopt, `FeFetchR` leaves `iter_pos` un-incremented, spills `JitCtx::iters[i]` back to `frame.iters` (or materializes `FeIter::Arr` at exact `pos`), and resumes `FeFetchR` in the interpreter. |
| **Cross-function inlining (Tier-3, Tier-8 & Tier-9)** | Inlined acyclic helpers (`<= 64` ops, zero array/object writes, nested up to **depth 2** with ancestor `inlining_stack` mutual-recursion rejection) may take `Scalar`/`Str`/`PackedArr`/`AssocArr` parameters, return `Scalar`/`Str`/`void`, and execute `Concat`/`Rope`/`.=`/assoc reads/all 23 builtin intrinsics. `ctx.literals` is saved/swapped/restored across each inlining level via root-interned `ctx.inlined_literals[lit_slot]` (`PROCESS_JIT`-safe across workers with pinned callee `OpArray`s); callee scratch occupies disjoint `JitStrPool` (`[Vec<u8>; 32]`) ranges and every returned string copies into an owned caller buffer. Any guard failure at depth 1 or depth 2 propagates `deopt_override` to the root caller's `InitFcallByName` IP so PHP produces the exact warning/exception and full nested stack trace. |
| **Tier-9 Packed Push & Array Intrinsics** | `$arr[] = $v` (`AssignDim` with `Unused` key) checks `mem::overflow_pending()`, dense-packed flag, and `next_free < i64::MAX` before appending on the active PHP heap (preserving `memory_limit` and COW via entry `Rc::make_mut`). `array_key_exists` handles canonical numeric string keys (`"12" -> 12`), preserves `null` values, and skips deleted holes in packed arrays. `array_sum` uses checked `i64` addition (deopting to float promotion on overflow) and deopts on empty `float[]` so PHP returns `int(0)`. |
| **Tier-4 Builtin Intrinsics & PHP 8.5 edge cases** | `abs(PHP_INT_MIN)` deopts to float promotion; `intdiv` guards `rhs == 0` (`DivisionByZeroError`) and `PHP_INT_MIN / -1` (`ArithmeticError`); `min`/`max` on floats guard `NaN`; `ord($s)` guards `strlen($s) == 1` and deopts otherwise so PHP 8.5 emits its exact deprecation warning; `disable_functions` and namespace-scoped builtins skip persistent caching and respect user overrides. |
| **Tier-5 Associative Arrays & Strings** | Only non-numeric string keys (`numeric_key(k).is_none()`) use pre-hashed `jit_get_str_hashed` lookups; missing keys or mismatched element types trigger clean `STATUS_DEOPT`; in-place writes (`AssignDim` / `AssignDimOp`) separate COW once via `Rc::make_mut` on entry and only overwrite existing plain scalar slots (never reallocating buckets); string truthiness matches PHP (`""` and `"0"` falsy); `strcmp` matches `zend_binary_strcmp` (`memcmp` + three-way length); `ValTy::Str` CVs/TMPs are materialized safely back into `frame.slots` on loop exit and deopt. |

---

## 4. Interpreter Hot-Path Improvements (`--no-jit` & Non-JIT Code)

Alongside Cranelift JIT, `crates/php-engine/src/vm/execute.rs` adds two zero-dependency interpreter fast paths that benefit all PHP code (including `php-rs-runtime` builds with `default-features = false`):
- **Inline `AssignOp` fast path** for `$cv += / -= / *= / &= / |= / ^= / /= scalar` with unused result (`checked_*` on `Zval::Long`, direct arithmetic on `Zval::Double`).
- **Inline numeric float fast path** for binary `+`, `-`, `*`, `/` (`y != 0.0`), `==`, `!=`, `===`, `!==`, `<`, `<=`, `<=>`.

---

## 5. Usage, CLI Flags & Feature Gating

The JIT is **enabled by default** in `php-rs` (`php-cli` and `php-engine` default features), with zero initialization overhead for scripts that never hit a hot loop or function.

```bash
# Default: Cranelift Tier-1 JIT enabled automatically
target/release/php-rs script.php

# Disable JIT (force pure interpreter, useful for A/B benchmarking)
target/release/php-rs --no-jit script.php
PHPRS_JIT=0 target/release/php-rs script.php

# Print JIT compilation, entry, deopt, and fallback counters to stderr
target/release/php-rs --jit-stats script.php
PHPRS_JIT_STATS=1 target/release/php-rs script.php
```

### Cargo Feature Matrix
- `php-engine`: feature `jit` (enabled in `default`) pulls in pure-Rust `cranelift-{codegen,frontend,jit,module,native} 0.138`.
- `php-cli` (`php-rs`): `jit` enabled by default (`target/release/php-rs` grows by only ~2 MiB to 49 MiB).
- `php-runtime` (`php-rs-runtime`): `jit` is **opt-in** (disabled in `default`), preserving the minimal **18 MiB / 4-dylib** single-file executable stub. Build with `--features jit` if a minimal single-file binary also needs native JIT.

---

## 6. Measured Benchmarks (Apple Silicon macOS, Release Build)

All benchmarks execute inside PHP measured via `hrtime(true)` (median of 5 runs), verifying identical output checksums across all modes. Compared against the pinned `target/php-reference-8.5.14-dev/sapi/cli/php -n` baseline (interpreter mode, no active OPcache JIT).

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

### Tier-9 Kernels (Depth-2 Nested Helper Inlining, Packed Push `$arr[] = $v`, `array_key_exists` & `array_sum`)

| Kernel | Ref PHP 8.5 `-n` | `php-rs --no-jit` (Interp) | **`php-rs` Cranelift JIT9** | **JIT9 vs Ref PHP** | **JIT9 vs Interp** |
|---|---:|---:|---:|---:|---:|
| `build_entry_200k` (depth-2 `build_entry -> make_key + pick_label`) | 21.31 ms | 260.57 ms | **22.09 ms** | **0.96× (parity)** | **11.79×** |
| `key_exists_1m` (2M `array_key_exists` calls in 1M loop) | 13.76 ms | 361.13 ms | **15.28 ms** | **0.90× (parity)** | **23.64×** |
| `arr_push_sum_500k` (500K `$arr[] = $i * 3` + `array_sum`) | 2.78 ms | 33.03 ms | **6.69 ms** | 2.41× | **4.94×** |
| `array_sum_10k_x200` (200× `array_sum` over 10k `int[]`+`float[]`) | 4.54 ms | 24.67 ms | **6.11 ms** | 1.35× | **4.04×** |

### Differential Parity Gate
- `tests/cases/jit/*.php`: 14 dedicated differential suites covering scalar kernels, overflow promotion, division/modulo/shift/NaN deopts, polymorphic fallback, reference aliasing, deep recursion, packed arrays (COW, mixed types, OOB warnings), typed object properties, monomorphic method inlining, PHP 8.4 property hooks, packed `foreach` (value, key+value, mid-loop heterogeneous deopt, sparse holes, empty arrays), cross-function scalar CFG inlining, Tier-4 native builtin intrinsics + `TypeCheck` folding, Tier-5 associative array literal-key access + string predicates/comparison (`isset`, COW isolation, `strcmp` edge cases, shape-change deopt, CV string writeback), Tier-6 standalone object method JIT (`$this->prop`, typed `self`/`Class` params, mid-method overflow deopt, subclass `ClassId` guard, `$this->prop` OSR loops, and property hook safety), Tier-7 native string concatenation, `.=`, `RopeInit`/`RopeAdd`, `(string)` casts, self-concat COW isolation, `precision` INI sensitivity, and PHP 8.5 `NAN`-to-string warning deopt, Tier-8 cross-function inlining of string/rope builders, COW string parameter mutations, associative-array route classifiers, and builtin intrinsics, and Tier-9 depth-2 nested helper inlining (with mutual-recursion rejection & exact nested stack traces on deopt), packed-array push (`$arr[] = $v`), `array_key_exists`/`key_exists`, and `array_sum` intrinsics.
- `crates/php-cli/tests/jit_shared_cache.rs`: verifies `PROCESS_JIT` compiles scalar, OOP, Tier-8 inlined helpers, and Tier-9 depth-2 nested helper + push kernels **exactly once** across 4 concurrent OS workers, achieves 100% cross-worker cache hits (`160/160` OOP hits, `96/96` Tier-8 hits, `64/64` Tier-9 hits, `0` deopts), exposes `phprs_jit_shared_cache_entries` on `/metrics`, and resets/recompiles safely on `SIGHUP` even when class property slot layouts shift.
- `set_time_limit(1)` infinite-loop timeout inside JIT: byte-identical to `php -n`.
- Full differential regression suite `tests/run.sh`: **`passed 1065, failed 0, skipped 0`** with JIT enabled by default.

---

## 7. Future Roadmap

- **Native In-Process WebSocket & Server-Sent Events (SSE) Streaming in `php-rs serve`** for real-time PHP applications without external Node/Go sidecars.
- *(Completed in Phase 23)* Tier-9 depth-2 nested helper inlining, packed-array push (`$arr[] = $v`), and `array_key_exists`/`array_sum` intrinsics.
- *(Completed in Phase 22)* Persistent PDO connection pool governance, idle/LRU eviction, `phprs_pdo_pool_*` builtins, and `/__health` + Prometheus `/metrics` telemetry: see [`docs/pdo-pool.md`](pdo-pool.md).
- *(Completed in Phase 21)* Tier-8 cross-function inlining of string/rope builders, associative-array helpers, and builtin-intrinsic helpers (`InlinedFuncSite` v2 + `JitCtx::inlined_literals`).
- *(Completed in Phase 20)* Built-in recurring interval & 5-field UTC cron scheduler (`phprs_task_schedule` / `phprs_task_unschedule` / `phprs_task_schedules`): see [`docs/task-queue.md`](task-queue.md).
- *(Completed in Phase 19)* Tier-7 native string concatenation, `.=`, `RopeInit`/`RopeAdd`, `(string)` casts, and string-returning functions.
- *(Completed in Phase 18)* In-process asynchronous background PHP task queue (`phprs_task_*`): see [`docs/task-queue.md`](task-queue.md).
- *(Completed in Phase 17)* Cross-request & cross-worker `PROCESS_JIT` code sharing for OOP kernels via `JitCtx::class_ids` indirection.
- *(Completed in Phase 16)* Standalone method JIT (`$this->prop` + typed object params) and process-wide `PROCESS_JIT` code sharing.
- *(Completed in Phase 12)* Cross-worker immutable shared KV store (`phprs_shared_*`): see [`docs/shared-store.md`](shared-store.md).

Shared lowering snapshots retain literal indices but omit opaque PHP values only
when the lowered operation set cannot read them; a required opaque literal or a
transfer over 16 MiB falls back to local compilation. Intrinsic selection excludes
custom host functions, and shared keys include the intrinsic lowering descriptor.
After `pcntl_fork()`, the child avoids inherited process-cache locks and compiler
channels, using its local compiler for new kernels. Existing native entries remain
usable. Inherited service handles are retained without joining vanished parent
threads; this does not make arbitrary multithreaded host code fork-safe.
