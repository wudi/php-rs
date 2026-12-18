# VM performance review at 47551746

Start with the cost of a **successful method call**, from receiver lookup
through frame retirement. Then test whether the compiler can remove repeated
work across ordinary property reads and their consumers. Keep a separate
latency budget for short requests. The evidence below covers nine component
workloads on one machine. It gives no production traffic weights.

The [method cost study](vm-method-costs.md) follows this review with
controlled release runs, per-target counts and a breakdown of slot
contents at retirement.

The unmodified release took **3.672× and 3.680×** the pinned PHP interpreter's
warm time by geometric mean. On the first pass in fresh processes the ratio
was **3.439×**. A prototype reduced integer summation time by 88% but made
both warm framework comparisons slightly slower. The prototype was withdrawn.
The dispatch counters in this review require the separate `vm-profile` build.

## Where the time goes

Each timed column is a median in ms. The cold column measures the script's
first timed loop, excluding setup outside that loop. Warm A and B are
independent series measuring the second loop in each process. PHP is the
warm A reference. The last three columns are percentages of main-thread
samples in a separate run of the unmodified release.

| Workload | Cold | Warm A | Warm B | PHP | run_ops | Calls | Cleanup |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| CommonMark | 138.76 | 123.58 | 123.62 | 27.13 | 29.1% | 19.7% | 7.0% |
| Doctrine DBAL and SQLite | 29.23 | 26.14 | 26.24 | 13.85 | 9.1% | 8.6% | 5.2% |
| Laravel Collections | 29.43 | 25.55 | 25.30 | 7.21 | 37.6% | 16.5% | 12.5% |
| PHP-Parser | 83.11 | 72.53 | 74.02 | 19.78 | 40.5% | 13.5% | 7.6% |
| Symfony expressions and strings | 37.61 | 24.27 | 24.87 | 5.97 | 25.0% | 10.2% | 6.4% |
| Symfony routing and HTTP | 34.82 | 27.26 | 27.47 | 6.07 | 28.7% | 21.4% | 7.8% |
| Symfony YAML | 279.00 | 269.27 | 270.35 | 67.75 | 31.2% | 18.4% | 6.8% |
| Twig | 82.20 | 78.39 | 78.51 | 18.95 | 29.6% | 8.6% | 9.6% |
| WordPress HTML and hooks | 69.60 | 67.97 | 68.52 | 18.78 | 50.1% | 15.5% | 9.1% |

The sample groups are exclusive. Each sample belongs to its innermost
symbol. Subtract immediate child counts at each node of the main thread's
call tree and check that the residuals sum to the thread total. The 29,988
samples include 3,278 to 3,349 per workload. Classify `run_ops` symbols
first, including inlined handlers. Next count `vm::calls`, `vm::calls_fast`,
`invoke_call` and `prepared_builtin` symbols. Cleanup counts
`reset_slot_owners`, `reset_and_free_stack_slots`, `reset_stack_values` and
drop glue for `Frame` and `Zval`. Other symbols are outside these columns.
Cleanup includes value drops outside frames. Inlining can move work between
categories. Sampling cannot isolate the cost of the dispatch branch itself.

As a fixed-work sensitivity check, halve a category's time in each workload
and take the geometric mean of the resulting ratios. Halving all time
attributed to `run_ops` would give 1.19× overall, halving the call symbols
1.08×, and halving cleanup 1.04×. Even removing all `run_ops` samples with
everything else fixed gives only 1.47×. These estimates do not predict the
effect of a redesign that also eliminates work in other categories.

## How the compiler and VM divide the work

The compiler emits a linear [Op array](../crates/php-engine/src/opcode.rs).
[Temporary reuse](../crates/php-engine/src/compile/slots.rs) computes block
boundaries and single-use intervals, pins uncertain owners and skips
generators. The analysis ends after mapping slots. `OpArrayRef::new` builds
request caches and marks adjacent branches, property consumers and calls.
These passes already avoid many individual dispatches. A new representation
would need to beat this baseline including its preparation and cache costs.

The [execution loop](../crates/php-engine/src/vm/execute.rs) has three useful
measurement points. **Inner** counts entries to the first match in
`run_ops`. **Outer** counts entries to the second match, including specialized
calls, sends through paths and returns. **General** counts the final fallback
to `dispatch` or `op_do_fcall`. The latter can still handle a prepared
builtin directly. A single instruction may appear at multiple stages.
A fused handler can consume instructions or advance the IP between stages.
For example, a verified return can enter the outer match directly.
Keep these as independent counts. Summing the columns or treating their
differences as cache misses gives misleading results. The counters exclude
`run_observed_ops`, which handles coverage, diagnostic location overrides
and delayed memory-limit errors. They also exclude the work of opcodes
consumed inside another handler.

The table estimates one additional warm pass by subtracting a one-pass
process from a two-pass process. This includes the small difference in the
benchmark harness and shutdown. All checksums matched the pinned interpreter.
Use counts to locate repeated work and release sampling to estimate its cost.

| Workload | Inner | Outer | General | Frames built | Most frequent general entry |
| --- | ---: | ---: | ---: | ---: | --- |
| CommonMark | 4,016,954 | 1,437,660 | 611,998 | 407,130 | DoFcall 57,342 |
| DBAL | 344,034 | 136,982 | 73,387 | 32,007 | AssignObj 10,000 |
| Laravel | 2,122,037 | 487,556 | 141,007 | 170,004 | BindStatic 43,201 |
| PHP-Parser | 5,460,517 | 704,309 | 194,196 | 147,494 | Assign 33,583 |
| Expressions | 1,168,842 | 223,375 | 118,545 | 35,440 | AssignObj 16,800 |
| Routing | 1,122,619 | 383,149 | 134,125 | 92,914 | DoFcall 28,240 |
| YAML | 13,002,232 | 3,460,911 | 1,344,239 | 701,147 | DoFcall 239,936 |
| Twig | 4,657,048 | 1,326,141 | 596,638 | 154,004 | FeFetchR 146,000 |
| WordPress | 6,310,576 | 813,114 | 183,701 | 257,403 | DoFcall 64,676 |

## Design priorities

### 1. Reduce work on successful calls

Routing entered `InitMethodCall` 96,320 times and reached general handling
126 times. Yet `try_method_at` alone was on top in 203 of 3,341 samples.
CommonMark and WordPress had 168 and 201 such samples respectively.
The [method path](../crates/php-engine/src/vm/calls_fast.rs) checks the
receiver class, scope and method cache, inspects the resolved function and
validates sends. The [general path](../crates/php-engine/src/vm/calls.rs)
can already transfer argument storage. A faster lookup alone leaves the
repeated eligibility, setup and retirement work on successful calls.

The [follow-up trace](vm-method-costs.md#where-calls-go) covers successful
direct pushes. Next record rejection reasons and separate user calls from
internal handlers at `DoFcall`. For stable sites test a request-local call plan that remembers
only the invariant signature and argument layout. Compare it with the
existing scoped method cache. Recheck dynamic target identity, receiver,
references, live argument types, stack limits, pending events and observers
on each hit. Fall back before consuming the first operand. Include two-target
and changing-scope controls, named and unpacked arguments, exceptions and
backtraces. Require a repeatable win on routing and CommonMark and check
the other seven workloads for regressions.

### 2. Lower ownership traffic across the call boundary

The nine default loop counts together produced about 2.00 million frame
constructions, 6.60 million `KernelRc` clones and 6.61 million counted
non-immortal string handle clones. Each count records a handle operation.
It gives no byte count. The totals weight longer scripts more heavily. Laravel's 170,004
frames and 12.5% cleanup share make it a useful control. The
[slot reset code](../crates/php-engine/src/kernel/vec.rs) already skips
empty tails and handles short scalar prefixes.

The [retirement profile](vm-method-costs.md#what-frame-cleanup-actually-sees)
measures storage and ownership at return. Test a compiler-derived
live range for one straight-line call and return at a time. Compare setup
and retirement together. Keep the existing ordered unwind guard and account
for early returns, pending calls, destructor reentry and references.
Use [the kernel contracts](safe-rust-kernel.md) for ownership and GC.

### 3. Reuse block information for common reads

WordPress entered `FetchObjR` 1,180,650 times and reached general handling
only 19 times. PHP-Parser entered `FetchDimR` 633,474 times with zero
general entries. Both spend substantial time inside `run_ops`. First
measure common pairs at the same instruction sites, including the consumer,
operand kinds and reasons for leaving the inner loop. The counts here
cannot establish which pairs dominate.

Use the compiler's existing jump and exception boundaries to describe a
short sequence with a single entry, known last uses and explicit exits.
Try a borrowed read followed by a scalar comparison and branch. Keep the
original ops for diagnostics, coverage and fallback. End every borrow
before a possible callback. Preserve the first unconsumed IP, line, slot
owners, exception edges and every backedge poll. Compare temporary owners,
code size and cold setup as well as warm time. The baseline arm64
`run_ops::<false>` symbol spans 75,904 bytes and `dispatch` spans 84,928
bytes up to the next symbol. This warrants checking instruction layout
when adding handlers. It does not establish an instruction-cache miss rate.

### 4. Keep separate budgets for generators and native work

Twig has 146,000 general `FeFetchR` entries, 78,500 general `Yield` entries
and 84,000 full generator resumes. Generator symbols account for about 14%
of its top samples. Measure [resume and parent restoration](../crates/php-engine/src/vm/generator.rs)
on real renders with shallow and deep delegation controls. A packed-array
optimization cannot accelerate a generator fetch. For DBAL, symbols
containing SQLite or Vdbe alone account for about 27% of samples. Measure
SQL preparation, stepping and row conversion separately before attributing
the entire gap to the VM.

## Short requests and cache reuse

In a separate six-trial series, each process ran two passes with one
iteration each. Subtract both loop times from that process's wall time,
then take the median. The residual includes launch, loading, setup,
autoloader work outside the loops and shutdown. First-use compilation
can also happen *inside* the first loop. These timings cannot isolate
parser cost.

| Workload | First iteration, ms | Second iteration, ms | Outside both loops, ms |
| --- | ---: | ---: | ---: |
| Laravel | 4.143 | 0.262 | 22.497 |
| WordPress | 0.633 | 0.487 | 31.245 |
| Twig | 0.819 | 0.175 | 43.397 |
| Routing | 6.234 | 0.106 | 25.313 |
| PHP-Parser | 46.465 | 37.328 | 37.259 |

The CLI normally compiles each file for the invocation. On a shared
[compiled cache](../crates/php-engine/src/compiled_cache.rs) hit,
`instantiate_cached` validates dependencies, rebinds strings and
[instantiates fresh declarations](../crates/php-engine/src/compile/template.rs).
FPM's `lookup_worker_fast` can reuse a worker-local graph when file
validation, request state and dependencies permit. Compare these paths
on the same script before deciding how much more work to move into
compilation. Preserve immediate invalidation where required, class linking,
static reset and observable string identity.

### Warm workers

Use a single local client and one worker in a fresh server per fixture.
Wrap the unchanged framework script with an output buffer, set its iteration
count to one, and return only the JSON checksum. Verify every response
against PHP CLI. After the first request and ten warmups, measure 120
requests. These are client-observed medians and 95th percentiles in ms.
HTTP opens a new loopback TCP connection and FPM uses a Unix socket.
The two columns include different transports and server policies.

| Workload | HTTP p50 / p95 | FPM p50 / p95 | Compiled hits per request |
| --- | ---: | ---: | ---: |
| Laravel | 1.315 / 1.421 | 0.511 / 0.538 | 14 |
| WordPress | 1.586 / 1.717 | 0.736 / 0.806 | 14 |
| Twig | 8.437 / 9.035 | 4.324 / 4.542 | 151 |
| Routing | 2.039 / 2.198 | 0.623 / 0.701 | 48 |

The hit counts were identical between hosts. Subtract the one lookup for
the metrics endpoint from the change in compiled hits over 120 requests.
Only Twig also recorded one compiled miss, one bypass and one source hit
per request. The compiled cache's internal compile timer rose by 27.9 ms
on HTTP and 20.7 ms on FPM across all 120 Twig requests. This timer
excludes thawing, linking, execution and teardown. Track the work per hit
as well as the hit count.

A second run sampled each request worker for three seconds after warmup.
The following counts include a stack once if it contains the indicated
function or a descendant. They include time waiting for work, and the
subtrees can overlap. These measurements use the final default release
with profiling disabled.

| Worker | Samples | Class linking | Template instantiation or thaw | File open on top |
| --- | ---: | ---: | ---: | ---: |
| Laravel HTTP | 2,208 | 479 | 180 | 132 |
| Laravel FPM | 2,272 | 108 | 2 | 33 |
| Twig HTTP | 2,248 | 334 | 145 | 321 |
| Twig FPM | 2,256 | 90 | 4 | 22 |

The [class linker](../crates/php-engine/src/vm/classes.rs) can reuse a
linked class under FPM when its dependencies and arena slot match.
The HTTP stacks justify measuring file validation, declaration creation
and linking separately. First compare two builds of the same server with
identical freshness guarantees. Try sharing immutable declaration metadata
while keeping mutable state per request. Include same-size file replacements
with unchanged timestamps, autoload during linking, failed variance checks
and a subsequent request that changes a constant. The transport difference
prevents assigning the observed latency gap to any one of these mechanisms.

## A fast microbenchmark that failed the application test

The discarded prototype marked a keyless, by-value array fetch followed
by one integer addition, subtraction or multiplication into a distinct
local and a jump back. It borrowed storage for a prefix, checked every
arithmetic operation, left timer polls to the original backedge and
resumed normal dispatch at the first rejected element. A direct comparison
on [overflow, holes, references, errors and exits](../tests/cases/control_flow/foreach_integer_reduction.php)
matched PHP, including merged output and exit status.

| Loop, ns per element | PHP | Baseline | Prototype |
| --- | ---: | ---: | ---: |
| Explicit addition in foreach_loop | 3.11 | 9.72 | 1.19 |
| Packed integers with += | 3.05 | 8.32 | 1.22 |
| Two integers | 4.94 | 24.05 | 16.84 |
| Sparse integers | 3.37 | 8.84 | 1.36 |
| Hash table | 3.07 | 8.49 | 1.24 |
| One numeric string | 3.08 | 8.32 | 1.32 |
| Floating-point accumulator | 4.18 | 8.94 | 10.70 |
| Numeric strings | 17.11 | 64.02 | 67.15 |
| Keyed foreach_values with array values | 7.60 | 10.29 | 10.98 |

The prototype raised the geometric mean of framework time by 0.54% cold
and 0.85% / 0.40% warm. Small shifts can come from code layout and
machine noise. There was no repeatable application benefit to offset
the roughly 20% floating-point regression. The extra checks on misses
and effects on unrelated handlers need separate controls before another
attempt. The [benchmark](../tests/bench/foreach_reduction.php) keeps the
same PHP loop across data shapes. No arithmetic shortcut is enabled.

## Reproduction

Apple M4 Pro, macOS arm64, Rust 1.100.1, default release features, PHP
8.5.14-dev at `50207d1f5ad`, Laravel `1b57d01aa8` and WordPress 7.1.4.
The SHA-256 prefixes are `d0c2fd8c9c73` for the original release,
`0c10b56c6d07` for the withdrawn experiment and `71f029b2319c` for PHP.
Prepare [the framework corpora](performance-roadmap.md#run-benchmarks)
and set `PHPRS_CORPORA`. The interpreter runner uses `-n` with OPcache,
JIT and PCRE JIT disabled. After a discarded warmup it rotates process
order for nine measured trials and checks results against PHP. When
comparing two releases, pass the saved executable with `--baseline`.

```sh
out=$(mktemp -d)
cargo build --release --locked -p php-cli --bin php-rs
python3 -I tests/bench/frameworks.py --interpreter-only -r 9 --trials "$out/cold.json"
python3 -I tests/bench/frameworks.py --interpreter-only --warm -r 9 --trials "$out/warm.json"
python3 -I tests/bench/frameworks.py --interpreter-only --warm --iterations 1 -r 6 --trials "$out/one.json"
python3 -I tests/bench/frameworks.py --interpreter-only --iterations 20000 \
  --profile-dir "$out/laravel" laravel_collections
cargo build --locked -p php-cli --bin php-rs --features php-engine/vm-profile
PHP_RS=target/debug/php-rs python3 -I tests/bench/vm_dispatch.py --json "$out/dispatch.json"
```

For the four-second macOS sampling runs, the iteration counts in table
order were 5,000, 95,000, 20,000, 170, 100,000, 95,000, 9,000, 40,000
and 14,000. Each run used a fresh profile directory and checked the
result against PHP. Use `PHPRS_VM_DISPATCH=1` on the profiling binary
to inspect another script. Counts are per thread and emitted on thread
exit. The existing `PHPRS_VM_PROFILE=1` switch controls the separate
event summary. Keep all instrumented runs out of timing comparisons.

## Validation

The default release and WASI SDK 27 release built successfully. Formatting
and all three workspace Clippy configurations passed. The optimized
engine library suite passed 340 tests with one ignored. The generator
profile checks and all 35 focused differential cases passed. The HTTP
and FPM cache suites matched 887 and 153 responses respectively.

The upstream foreach and fiber suites recorded 175 passes and three
strict differences. Replaying the three cases separately with PHP, the
unmodified release and the final release confirmed exit status 255 and
matching output apart from the requested allocation size in
`out-of-memory-in-fiber` and `out-of-memory-in-nested-fiber`, and the
process ID in `signal-async`. These remain strict differences.
