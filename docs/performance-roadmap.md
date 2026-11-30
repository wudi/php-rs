# Interpreter performance roadmap

This plan follows the November 2026 framework audit (Symfony, Twig, YAML,
CommonMark, Doctrine DBAL, Laravel Collection, WordPress HTML API and
nikic/php-parser). It records the measured state of master after the safe
Rust kernel migration and the order in which the remaining gaps are closed.

## Measuring

`tests/bench/frameworks.py` runs the workloads in `tests/bench/frameworks/`
through the pinned reference and php-rs. Each workload times its own
steady-state loop and prints a checksum; the runner fails when php-rs does
not reproduce the reference checksum, so an output change is never reported
as a speedup.

```bash
python3 -I tests/bench/frameworks.py -r 5             # interpreter and checked JIT
python3 -I tests/bench/frameworks.py --no-jit-only    # interpreter only
PHPRS_CORPORA=/path/to/corpora python3 -I tests/bench/frameworks.py
```

The workloads load third-party sources from `target/lsp-corpora`
(`composer-demo/vendor`, `laravel/src`, `wordpress/wp-includes`) or from
`PHPRS_CORPORA`. Missing corpora are skipped. `tests/bench/run.py` remains the
per-opcode microbenchmark.

The development machine is often loaded. Compare a change against a baseline
binary built from the parent commit, alternating runs of the two binaries and
taking the minimum of each. Absolute numbers from separate sessions are not
comparable.

## State on 2026-11-30

Interpreter time relative to `php -n` on the reference build, median of five
runs, before the changes in this document:

| Workload | php-rs / PHP |
|---|---:|
| Doctrine DBAL + SQLite | 3.5× |
| Symfony ExpressionLanguage + String | 7.2× |
| Symfony Routing + HttpFoundation | 12.8× |
| CommonMark | 13.2× |
| nikic/php-parser | 13.9× |
| Symfony YAML | 15.8× |
| Twig | 17.3× |
| Laravel Collection | 19.2× |
| WordPress HTML API + hooks | 23.7× |

The checked JIT runs these workloads at 0.97–1.00× the interpreter. It
compiles only scalar leaf functions and loops; framework methods contain
calls, objects and strings that it does not represent.

The earlier Cranelift-era interpreter fast paths (per-opcode method,
property and class-constant caches, frameless builtins, frameless trivial
methods, pooled frame buffers) were removed when the checked kernel was
reconciled with master (`533346b0`). Only the function-call cache
(`OpArray::fn_cache`) remains.

Sampling the Laravel and YAML workloads attributes roughly 28% of time to
the dispatch loop itself, 14–18% to malloc/free, 8–11% to request heap
accounting, and 8–10% to `Zval` drop/clone.

## Done

1. **Fast hashing for VM symbol tables.** Function, class, constant, INI and
   builtin-function tables use the existing `FastHashMap` instead of SipHash.
   Enumeration order comes from the separate `*_order` vectors, so output is
   unaffected.
2. **In-place heap model.** The request heap model is mutated through a
   `RefCell` borrow instead of copying the whole 120-byte model in and out of
   a `Cell` on every accounting call and every overflow check.
3. **One safepoint word per opcode.** Destructor/GC requests and delayed
   memory-limit overflows mirror into a per-thread flag word
   (`safepoint.rs`). The VM keeps a clone and polls it with one load after
   each opcode instead of separate thread-local lookups.

Interleaved A/B against the parent commit (interpreter only, minimum of
seven runs): empty loop −23%, arithmetic loop −20%, property read −14%,
array read −11%, function call −7%, method call −4%. Framework workloads
move between −10% and +4%, within noise for most; php-parser and
ExpressionLanguage improve by 9–10%.

Validation of this stage: `tests/run.sh` 1,178/1,178, the warm HTTP cache
check (284 responses, run with `--reference
target/php-reference-8.5.14-dev/sapi/cli/php`; its `/opt/homebrew/bin/php`
default does not start here), workspace `cargo test` 1,084 passed, and zero
release warnings.

On arm64 macOS with rustc 1.97.1, the ThinLTO release build of
`cargo test --release -p php-engine --lib` reported impossible out-of-bounds
indices in `crypt_vectors` and `rejects_conflicting_native_handlers`, then
trapped in a fileinfo test. Full LTO also failed. Cross-crate LTO is disabled
in the release profile, and all 349 engine unit tests pass with that profile.

The bundle test uses `target/runtime/php-rs-runtime` when present. Rebuild a
stale stub with `cargo build --profile runtime -p php-runtime`.

## Next

Ordered by expected framework impact. Each step lands with its own
interleaved A/B, `tests/run.sh`, `cargo test` and the zero-warning gate.

1. **Per-opcode inline caches keyed by `ClassId`.** Extend `fn_cache` to
   method calls, static calls, property reads and writes, and class
   constants. Entries are plain `Rc`/`ClassId` values in `Cell`/`RefCell`
   slots, cleared by the existing dirty-flag reset for preloaded op arrays.
   Method calls currently cost about 190 ns against Zend's 11 ns.
2. **Call path allocation.** A user call currently allocates and frees an
   argument buffer, records both in the heap model, and moves a 304-byte
   frame. Reuse frame slot buffers across calls without changing destruction
   or argument order, and charge the heap model once per buffer lifetime
   rather than per grow/shrink.
3. **Frameless trivial methods and builtins.** Execute recognised getters,
   setters and pure builtins without pushing a frame, falling back to the
   ordinary path whenever a destructor, exception or diagnostic could observe
   the frame.
4. **Dispatch loop overhead.** The remaining per-opcode checks (`main_finished`,
   `const_expr_loc`, `delayed_oom`, the JIT back-edge test) can join the
   safepoint word so the common path is one load and one branch.

A contiguous VM stack (Zend's `vm_stack`) would remove most per-call
allocation, but CLAUDE.md forbids implicit frame pooling and changes to slot
destruction order. It needs its own design review before implementation.

JIT work is deferred until the interpreter is within roughly 3–5× of Zend
on these workloads; earlier measurements showed interpreter fast paths gave
1.2–2.4× while hybrid JIT gave 0.8–1.15× on the same frameworks.
