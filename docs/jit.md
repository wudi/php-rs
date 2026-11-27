# Cranelift Tier-1 Native JIT (`php-jit`)

`php-rs` ships an embedded, pure-Rust **Cranelift Tier-1 native JIT compiler** (`crates/php-engine/src/jit/`) with **zero LLVM/C++ dependencies**. It compiles hot monomorphic scalar PHP functions (including direct native self-recursion) and hot scalar loop regions (via On-Stack Replacement on backward jumps) directly to native ARM64 / x86_64 machine code while preserving **100% byte-identical `php -n` semantics** through cold deoptimization stubs.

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
| [`crates/php-engine/src/jit/mod.rs`](../crates/php-engine/src/jit/mod.rs) | `JitRuntime` (lazy per-`Vm` Cranelift `JITModule`), `JitCtx` C-ABI context struct, `OpArrayJit` O(1) cache scoped by `vm_id`, `JitStats`, and `PHPRS_JIT` / `PHPRS_JIT_STATS` env defaults. |
| [`crates/php-engine/src/jit/analyze.rs`](../crates/php-engine/src/jit/analyze.rs) | Fixed-point monomorphic scalar abstract interpreter (`Uninit < {Int, Float, Bool} < Conflict`), definite-initialization bitmask analysis (`def_before`), loop-region extraction, and self-recursive call sequence matcher. |
| [`crates/php-engine/src/jit/lower.rs`](../crates/php-engine/src/jit/lower.rs) | Cranelift `0.138` SSA code generator: unboxed `I64` / `F64` / `I8` registers, hardware overflow checks (`sadd_overflow`/`ssub_overflow`/`smul_overflow`), direct register-ABI native self-recursion, back-edge interrupt countdown polling, and cold deopt stubs. |
| [`crates/php-engine/src/jit/runtime.rs`](../crates/php-engine/src/jit/runtime.rs) | `Vm::try_jit_loop` (OSR hook in `Vm::run_ops`) and `Vm::try_jit_function` (call hook in `Vm::do_call`), symmetric `mem::pause()` heap isolation, and frame materialization on mid-function deopt. |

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
| **Polymorphic calls & references** | Entry type-guards verify argument/slot `ScalarTy` and non-reference status; mismatched calls fall through to the interpreter with zero penalty. |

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

### Differential Parity Gate
- `tests/cases/jit/*.php`: 4 dedicated differential suites covering scalar kernels, overflow promotion, division/modulo/shift/NaN deopts, polymorphic fallback, reference aliasing, and deep recursion.
- `set_time_limit(1)` infinite-loop timeout inside JIT: byte-identical to `php -n`.
- Full differential regression suite `tests/run.sh`: **`passed 1055, failed 0, skipped 0`** with JIT enabled by default.

---

## 7. Future Roadmap (Tier-2 JIT)

- **Packed-array (`Vec<Zval>`) element loads/stores & `foreach` loops** inside JIT via inline bounds + packed-flag guards.
- **Typed object property inline caches** (`$this->v += $d` -> direct slot load/store after class-id guard) to accelerate OOP hot loops like `Counter::inc`.
- **Cross-function scalar inlining & direct calls** between JIT-compiled functions.
- **Process-wide shared `JITModule` across worker/FPM threads** so long-lived worker pools compile each hot function once per process rather than once per VM.
