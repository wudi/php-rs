# Cranelift JIT roadmap

The Cranelift tier is opt-in with `PHPRS_JIT=1`. It compiles eligible user
functions on demand and can compile an isolated script entry point with its
eligible callees. Each compiled invocation owns its temporary values and
buffers output before committing it. Guard failures replay the body in the
interpreter. Interpreter call frames, compiled-source caching, and request
startup follow the current master implementation.

## Compatibility baseline

Release builds on arm64 macOS compared with PHP 8.5.14-dev at php-src
`50207d1f5ad`. The master baseline was `71063d6f`. Each PHPT run compared
merged stdout and stderr and process exit status.

| Suite | Build | Pass | Fail | Skip | Stale |
| --- | --- | ---: | ---: | ---: | ---: |
| Zend/tests | master | 5,265 | 36 | 130 | 1 |
| Zend/tests | JIT enabled | 5,265 | 36 | 130 | 1 |
| ext/standard | master | 3,272 | 116 | 520 | 4 |
| ext/standard | JIT enabled | 3,274 | 114 | 520 | 4 |

The two Zend verdict changes came from `random_int()` selecting which suffix
the tests print. Both deterministic substitutions passed on both binaries.
The two standard-library changes were passes for `array_rand.phpt` and
`bug60602.phpt`, which are sensitive to randomness and timing respectively.

The rebase exposed observable changes in first-output location, output-handler
chunk boundaries, variables read by `auto_append_file`, string literal
refcounts, and the OOM line for recursive fibers. Focused differential probes
and the original PHPTs cover those fixes. Native code now borrows literals
from pinned op arrays. The VM owns compiled entries and releases the executable
memory and call tables at destruction.

## Measuring the native tier

Time a call from an interpreted wrapper so the same script can measure startup,
compilation, and the native loop without putting `hrtime()` inside the
compiled body.

```sh
PHPRS_JIT=0 python3 tests/bench/run.py -k jit_arith_loop
PHPRS_JIT=1 python3 tests/bench/run.py -k jit_arith_loop
```

On an arm64 macOS host, the 11-run medians for 3,000,000 iterations were
38.41 ns per iteration on master and 1.12 ns with JIT enabled, including the
first native compilation. End-to-end times were 145.9 ms and 33.6 ms. At 10,000
iterations both configurations took about 30 ms end to end. The benchmark
checks the sum before reporting a timing.

An experiment with Cranelift's `speed` optimization level reduced the long
loop to 1.01 ns per iteration. The measured single-iteration function call,
which includes compilation, rose from 0.36 ms to 0.44 ms. The long script's
end-to-end median was 35.8 ms with `speed`. Keep the default code-generation
configuration for now and revisit stronger optimization for hot bodies.

## Compilation and fallback profile

Set `PHPRS_JIT=1 PHPRS_JIT_STATS=1` to emit one `PHPRS_JIT_STATS` JSON
line to stderr when a profiled VM is destroyed. The profile runner collects
the reports from fresh CLI processes.

```sh
python3 tests/bench/jit_profile.py tests/bench/jit_cold_leaves.php
python3 tests/bench/jit_profile.py tests/bench/func_call.php
python3 tests/bench/jit_profile.py tests/bench/jit_arith_loop.php 3000000
```

- `compile_user` and `compile_program` report attempts, emitted variants,
  nanoseconds inside compilation, and rejection counts for analysis, the
  call table, and the backend. A nested callee's compilation is charged once.
  Admission checks, whole-program preparation, and native execution are
  outside this timing.
- `entry_cache_hits / entry_lookups` measures successful reuse of an existing
  native variant. Lookups include compiler queries about callees.
- `native_completed / attempts` measures how often a VM boundary completes
  natively. `native_completed / native_entries` measures the success rate
  after native entry. Main scripts and user calls have separate counters.
  Calls inside a native body contribute their exit reason when one propagates
  to the VM boundary. The reason counters distinguish admission, compile
  rejection, warmup, output replay, and classes of native guards.

Seven fresh-process profiles before and after the warmup change on arm64
macOS produced these compile-time medians.

| CLI workload | Compile time before / after | Native behavior after warmup |
| --- | ---: | --- |
| 200 one-shot leaves | 7.25 / 0.005 ms | 200 calls interpreted during warmup, 0 user variants emitted |
| Integer sum loop | 0.314 / 0.287 ms | 1 of 1 user calls completed natively |
| 1 million scalar calls | 0.671 / 0.647 ms | 1,000,000 of 1,000,000 completed natively, 1,000,002 of 1,000,005 variant lookups hit |
| 1 million property-reading method calls | 0 / 0 ms | 1,000,000 ineligible user calls |
| Top-level array benchmark | 0.552 / 0.520 ms | 1 native main entry replayed after an unresolved callee |

Short straight-line leaves with at most 12 eligible opcodes now compile on
the eighth eligible direct VM call. Native callees can still compile on
demand, and a loop can compile on its first call. The one-shot benchmark
dropped from 200 emitted user variants to zero. In nine paired runs with
statistics disabled, its median process time went from 31.58 ms to 22.66 ms.
The scalar call benchmark measured 156.27 ms and 155.38 ms end to end.

With statistics disabled, the warmup change was compared per test against
the same master baseline over all 9,344 PHPTs in `Zend/tests` and
`ext/standard`. Raw results were 5,264 pass / 37 fail / 130 skip / 1 stale
for Zend and 3,273 pass / 115 fail / 520 skip / 4 stale for standard.
Serial rechecks reproduced the same existing diagnostic difference on both
binaries for `gh18572.phpt`, and both passed `filesize_basic.phpt`.
All 29 JIT differential cases passed.

## Optimization order

1. **Profile longer-lived workloads.** Gather the same counters, latency
   distributions, and peak RSS for WordPress and warm HTTP/FPM requests.
   Measure repeated ineligible method lookups and whole-program callee
   fallbacks before choosing where to cut runtime overhead.
2. **Make fallback boundaries explicit.** Audit the generated-call ABI and
   specialize PHP signatures only where the interpreter's coercions and
   diagnostics agree. Expand focused coverage for overflow, array COW, short
   writes, timeouts, signals and recursive calls. Use interpreter-owned
   execution points for effects that callbacks or shutdown code can observe.
3. **Bound request and variant costs.** Put a budget on native variants and
   code bytes per VM. Stress repeated eval and warm HTTP/FPM workers. Track
   memory across requests and verify extension and class identities before any
   cross-request code-cache reuse.
4. **Expand coverage from measurements.** Start with hot unsupported opcodes
   in the measured workloads. Keep method lookup visibility, argument
   ownership, return checks, and source locations in the acceptance criteria.
   Measure loop polling and native call overhead before changing either.

Use the same release settings and pinned reference for each comparison. Compare
per-test results from `scripts/phpt_suites.py` for `Zend/tests` and
`ext/standard`, then rerun changed verdicts serially with
`scripts/phpt.py -v -j 1`. Run the JIT cases with the opt-in enabled. A
default-enable decision also needs representative HTTP/FPM runs across
multiple requests and process-level performance measurements.
