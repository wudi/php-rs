# WordPress performance investigation

Worktree: `codex/wordpress-performance`, based on `e7cbf629`.
The goal is faster execution than native PHP, with compatible observable behavior.
That goal is **not yet achieved** by these changes.

Measurements below are historical per-phase snapshots. Since phase 5, release
uses ThinLTO and one codegen unit; earlier release/dist comparisons used distinct
settings. See phase 5 for the current production build measurements.

## Fixture and measurement

Measured on an Apple M4 Pro (arm64), macOS 26.6.2, Rust 1.95.0,
Homebrew PHP 8.5.12, MySQL 26.10.0, and the supplied WordPress 7.1.4 tree. The source WordPress
checkout is untouched. The test copy is `/tmp/php-rs-wordpress-perf/site`;
the isolated Docker container `php-rs-wordpress-perf-db` exposes MySQL only at
`127.0.0.1:53316`. It contains a freshly installed site using the default theme,
one default post, and no active plugins. Cron, external HTTP and core updates
are disabled for both engines. This is a small site, not a production workload.

The HTTP benchmark runs engines sequentially on the same port and document
root, issues serial requests, discards three warmups, and retains twenty timing
samples. Every response must have status 200 and an exactly identical body;
otherwise the benchmark fails and saves the differing HTML. There is no response
cache. Timings include HTTP and database work. No throughput claim is made.

**PHP `-n` does not disable OPcache in this build's HTTP server.** OPcache is
built in. `ext/opcache/ZendAccelerator.c::accel_sapi_is_cli()` only classifies
`cli` and `phpdbg`, not `cli-server`, as affected by `opcache.enable_cli`.
The default HTTP baseline therefore has OPcache enabled. Explicitly set
`opcache.enable=0` for the uncached baseline.

```sh
cargo build --release
python3 tests/bench/wordpress.py --root /tmp/php-rs-wordpress-perf/site \
  --port 18081 --output /tmp/wp-default.json
python3 tests/bench/wordpress.py --root /tmp/php-rs-wordpress-perf/site \
  --port 18081 --reference-arg=-dopcache.enable=0 --output /tmp/wp-uncached.json
python3 tests/bench/source_cache_check.py
```

The fixture must already be installed; the benchmark does not modify an existing
WordPress installation or silently install/seed a database. For a new fixture,
copy the supplied tree, configure its database and matching site URL, then use
WordPress's `wp_install()` from `wp-admin/includes/upgrade.php`. The benchmark
requires a free port and shuts down only the servers it starts.

## Phase 1 results

A fresh run of the same harness after the shared-cache change produced:

| Workload / build | Median | p95 |
| --- | ---: | ---: |
| Homepage, original release | 1,186.204 ms | 1,191.614 ms |
| Homepage, optimized release | 382.182 ms | 387.362 ms |
| Homepage, optimized dist (ThinLTO, one codegen unit) | 373.160 ms | 382.677 ms |
| Homepage, PHP with default OPcache | 35.239 ms | 37.469 ms |
| Homepage, PHP with OPcache explicitly disabled | 103.183 ms | 106.668 ms |
| Single post, optimized dist | 403.399 ms | 411.131 ms |
| Single post, PHP with OPcache | 42.092 ms | 43.948 ms |
| Search, optimized dist | 382.205 ms | 386.780 ms |
| Search, PHP with OPcache | 38.071 ms | 39.876 ms |

The release-to-release homepage improvement is **3.10x** (67.8% less latency).
The dist build remains about **10.6x slower** than PHP with OPcache and **3.6x
slower** than PHP without it. Every response in every run was byte-identical
within its workload, including the warmups. Full commands and timing samples
are retained in [the benchmark data](benchmarks/wordpress-2026-11-11.json).
These measurements do not establish multi-worker throughput, production-site
performance, or a win over PHP. No such win is claimed.

## Evidence and changes

The original release build returned byte-identical 69,285-byte homepage HTML.
Its initial warmed median was 1,229 ms. Native sampling showed parser/AST
construction and allocator work dominating includes. Two concrete redundant
operations were identified:

* `Ctx::doc_before()` built a visibility-filtered token vector and scanned the
  whole file for attribute groups for each declaration. `Ctx` now indexes
  attribute scopes and doc-comment positions once. Lookup retains the same
  consumer/separator rules and uses binary search. The isolated intermediate
  median was 949 ms.
* Encoding-declaration detection considered the substring `declare`, including
  comments containing “declared”, sufficient reason to parse the entire file
  again. It now requires a real lexer `Declare` token before the second parse.
  Actual encoding declarations and scanner-error fallback retain their existing
  semantics.

Long-lived hosts now reuse immutable syntax trees. This removed the largest
repeated frontend cost. The first cache experiment measured 469 ms, and removing
spurious encoding pre-parses measured 395 ms. These are intermediate samples,
not independent proof of additive speedups.

The VM also captured a filename and line on every opcode solely for the rare
pending-OOM path. It now snapshots exceptional location overrides only and
constructs the ordinary location from the saved instruction index if OOM
actually occurs. SAVE_OPLINE handlers still report their own instruction;
ordinary handlers still report the preceding instruction. Timer, destructor,
exception and signal checks remain at their existing boundaries.

A final five-second native stack sample under warmed homepage traffic had
3,765 main-thread samples. Disjoint attribution (parser first, then compilation/
binding, then VM execution, then other) put approximately 3.2% in parsing,
33.7% in compilation/binding, 58.5% in VM execution and 4.7% elsewhere. These
are sampling estimates, not instrumented phase timers; execution includes
native calls and I/O. Allocation/free, opcode dispatch, value destruction and
hash lookup remain visible leaf hotspots. Removing compilation alone therefore
cannot close the remaining gap to PHP with OPcache.

The sampled process footprint peaked at about 285 MiB. Syntax caching trades
resident memory for repeated frontend work; the 128 MiB retention budget is
not a bound on total process RSS. Concurrent FPM memory/throughput still needs
separate measurement.

The final empty-loop microbenchmark fell from 22.09 to 16.30 ns/iteration
(release), while function calls fell from 208.72 to 185.33 ns/iteration. Those
local gains are not substituted for the end-to-end WordPress measurements.

## Phase 1 syntax cache design and alternatives

The cache stores `Arc<Program>` keyed by **exact scanned bytes and short-tag
mode**. It does not cache output, filesystem permissions, include resolution,
constant values, bytecode, functions, classes, static variables or exceptions.
All file/wrapper reads still occur. Every request compiles/binds against its
own VM, so the same bytes under another filename retain the right `__FILE__`,
constant folding and diagnostics. Multibyte literal filtering is applied after
lookup, in the current request's encoding context. Eval bypasses the cache.

A single mutex-protected cache is shared by FPM workers and the CLI server in
one process. This avoids a separate AST working set per worker. Cold parses
are serialized; warm hits only hash/compare source bytes and clone an Arc.
This choice needs concurrent FPM throughput measurement before further scaling
claims. CLI invocations do not opt in. There is no disk persistence or OPcache
API compatibility claim.

Retention is capped at 128 MiB of measured AST/source storage and 2,048 entries,
with least-recently-used eviction. Hash-table/allocator bookkeeping adds modest
extra overhead; transient parser allocations and live handles after eviction
are not part of that retained budget. Oversized scripts execute uncached and
parse failures are not retained. A scoped allocator meter measures net retained
allocations of a self-contained parser invocation; it counts allocation headers
and cancels temporary allocation/reallocation/free work. Persistent AST storage
is outside PHP's request heap, as the uncached parser AST already was.

A bytecode cache would remove more work than this syntax cache, but a shallow
clone of `CompiledFile` is incorrect. `CompileEnv` queries current constants,
class/function presence and declaration locations, performs auto-global
activation, and consults multibyte settings. Anonymous-class names also consume
a request-local RTD counter. `Func::statics`, `OpArray::fn_cache`,
`CExpr::FuncRef::cache`, nested closures and literal arrays require explicit
request-local instantiation. A proper immutable bytecode template plus a binding
phase is the next architectural step; bypassing those dependencies would hide
semantic regressions.

The initial WordPress benchmarks used the interpreter. They showed an
empty interpreted loop about 17 times slower than PHP, and a user function call
about 18 times slower. A JIT would need guards, exception/OOM safepoints and
fallback/deoptimization semantics; it would not remove repeated frontend work
by itself. The next measurements should use a cached bytecode representation
before deciding between further interpreter changes and a baseline JIT. The
[JIT roadmap](jit-roadmap.md) records the opt-in native tier and its benchmarks.

## Verification

The initial differential baseline was 801 passed / 0 failed. The added doc-comment
regression brings it to 802 passed / 0 failed. The cross-request HTTP regression
compares changing constants, static variables, classes, closures, the same source
under another filename, same-length/same-mtime edits, syntax errors and recovery
against PHP.

A targeted PHPT run covers attributes, reflection, encoding and OOM tests using
the same harness and corpus before and after: 777 passed / 18 failed / 20 skipped /
1 stale on both, with identical failure lists. The final rerun was 778 / 17 /
20 / 1: `attributes/deprecated/class_constants/value_unknown_at_compile_time_001`
uses `random_int()` and happened to match on that run. This is not claimed as
a fix; there were no new failing paths. Existing failures are not counted
as newly fixed behavior. All 350 executed Rust tests passed (two existing tests remain ignored).
Rust tests cover lexer-mode keys, content edits, LRU
retention, allocation limits, oversize bypass, temporary allocation accounting
and cross-worker sharing.

Raw development logs, profiler samples and the installed fixture are under
`/tmp/php-rs-wordpress-perf`. Stop its database when no longer needed with
`docker stop php-rs-wordpress-perf-db`; it is separate from existing containers.

## Final full Zend regression (requested runner)

Both the optimized engine (`207c6368`) and a freshly rebuilt isolated baseline
(`e7cbf629`) ran the exact requested command, without substituting `phpt.py`,
adding `-n`, changing timeouts, or limiting the selected corpus:

```sh
target/release/php-rs $HOME/workspace/php-src/run-tests.php -P $HOME/workspace/php-src/Zend/tests
```

| Result | Baseline | Optimized |
| --- | ---: | ---: |
| Total | 5,432 | 5,432 |
| PASS | 5,305 | 5,305 |
| FAIL | 7 | 7 |
| SKIP | 119 | 119 |
| XFAIL | 1 | 1 |

All 5,432 per-test verdicts match, not just the totals. The actual `.out` files
for all seven failures are byte-identical between versions. Thus this run found
no regression; it does not claim that all upstream tests pass. The seven
existing failures are recorded with output hashes in
[the regression comparison](benchmarks/wordpress-zend-regression-2026-11-11.json).
Candidate artifacts were snapshotted before starting the baseline to prevent
the upstream runner from overwriting comparison evidence. Complete logs and
per-test verdict inventories are retained under `/tmp/php-rs-wordpress-perf/`.


## Phase 2: guarded compiled templates

The long-lived host now also caches successful, warning-free compiled files.
`compiled_cache.rs` records the compiler's `CompileEnv` reads (constant values,
class/function existence and function declaration locations, stub/multibyte
settings). A hit requires exact filename, scanned bytes, short-tag mode and
matching recorded values. Deferred auto-global activation is replayed before
normal request binding. Source reads, encoding diagnostics and linking remain
in their original paths. Eval, converted multibyte sources, anonymous-class RTD
allocation, array constant dependencies and compiler warnings use the original
compiler. No WordPress-specific names or rules participate.

Two designs were considered: retaining request-local `CompiledFile` graphs or
storing a separate immutable template. Shallow runtime clones would share static
variables, resolved callable caches and request-local class IDs; making those
objects thread-safe would spread changes throughout the VM. The chosen
`compile/template.rs` representation contains only immutable plain data and
integer graph IDs. Instantiation reconstructs fresh strings, arrays, functions,
classes, opcode arrays and mutable cache cells while preserving sharing within
each graph. Normal class binding assigns scopes. Literal arrays regain their
immutable GC registration. Templates reject runtime objects, resources,
references, linked functions, used function caches and arrays with mutation
history. This costs conversion code and request allocations but keeps runtime
ownership and the PHP reference-counting model unchanged. Exhaustive enum
matches and explicit runtime struct initializers expose future representation
changes at build time.

Compiled templates have a separate 128 MiB measured-retention budget and 2,048
entry limit with LRU eviction. Combined AST/template budgets are 256 MiB, plus
hash-table bookkeeping, transient conversion allocations and any evicted entries
still held by active requests. This is not an RSS cap. Freeze/thaw trades cold
request work and resident memory for lower repeated compilation cost. Lookup
holds the mutex only while finding an entry; environment validation, compilation
and instantiation run outside it. Concurrent misses can duplicate compilation
and the last valid entry wins. No unsafe Send/Sync implementation is used.

The HTTP regression now runs 74 responses, including three requests each for
18 existing deterministic language cases. It covers actual repeated cache hits,
changing request constants, static state, closure captures, first-class callables,
arrays/COW, traits, inheritance, property hooks, enums, reflection, generators,
source edits and recovery. Unit tests verify retained-entry identity on hits,
fresh runtime storage, declaration/constant dependency invalidation, auto-global
replay, source/mode keys and conservative warning/anonymous-class fallback.

The conservative checkpoint bypassed string constant dependencies, even when
their bytes matched. A manual `define('S', str_repeat(...)); include ...` probe exposed
that copying a folded string loses its alias to the live constant and changes
`debug_zval_dump(constant('S'))` from refcount 3 to 2 on a warm request. The
HTTP regression includes this case. The subsequent binding implementation
records plain metadata for each string constant and maps template string nodes
to external binding indices. A hit checks the constant bytes, UTF-8/interned
flags and the equality partition of their Rc buffer identities. It then uses
the current request's buffers when instantiating those nodes. Templates retain
no runtime strings or pointers. Changing equal-valued constants from shared to
separate buffers (or back) invalidates the entry. Temporary validation handles
are dropped before executing the code. Array constants remain uncached.

The committed conservative checkpoint (`f6bd7d1b`) measured 357.525 ms median / 361.855 ms p95
versus a same-session pre-template binary at 407.978 / 410.549 ms (12.4% less
median latency). Its PHP OPcache baseline was 38.051 ms. All HTTP bodies matched.
The initial prototype's 293.742 ms result is **not an accepted result**: it
preceded the string-alias fix. Raw accepted samples are in
[the phase 2 data](benchmarks/wordpress-compiled-template-2026-11-11.json).
The Rust suite passed 354 tests (two ignored); CLI differential remained 802/0.
The initial template full Zend run again returned 5305 PASS / 7 FAIL / 119 SKIP /
1 XFAIL, with all 5432 statuses identical to the original baseline. The latest
host-only string dependency guard is additionally covered by HTTP differential.

### Phase 2 bound-template results

With the external string binding fix, the same homepage workload measured
**303.701 ms median / 308.858 ms p95**, versus the pre-template binary's
407.978 / 410.549 ms in this session: 25.6% less median latency. PHP with OPcache
measured 38.966 / 41.258 ms. The engine remains 7.79x slower in this run; the
original goal is not achieved. All warmup and measured HTML bodies matched.
This accepted result includes the refcount/alias checks missing in the initial
prototype. It is recorded separately from that invalid prototype measurement.

A fresh five-second native sample observed 3,729 main-thread samples and a
327.3 MiB footprint. The `run_ops` top-of-stack count was 474; array lookup,
zval destruction and allocation/free bookkeeping remained prominent. Template
thaw leaf counts were small (`Thaw::code` 11, `value` 6, `string` 5). Inclusive
nested include/execute stacks overlap and must not be summed into percentages.
This sample supports investigating execution, arrays and allocation overhead
next; it does not establish throughput or total time saved by any individual
function. Raw sample: `/tmp/php-rs-wordpress-perf/phase2/bindings-active.sample.txt`.

An additional alias probe found a pre-existing discrepancy when two same-byte
constants are folded into the same opcode array: php-rs deduplicates their
literals and reports refcount 5 where PHP reports 6. It reproduces with the
saved pre-template binary. The cache does not fix or claim to fix it. The
accepted HTTP alias regression uses separate functions (distinct opcode arrays)
and matches PHP on both the pre-template binary and the bound-template version.

### Final validation of bound templates (`e26c4c1f`)

The exact requested Zend command was rerun after the final release build:
5,432 total, 5,305 PASS, 7 FAIL, 119 SKIP, 1 XFAIL. Every per-test status matches
`e7cbf629`, and all seven failure `.out` files are byte-identical. See
[the final per-test comparison and hashes](benchmarks/wordpress-compiled-zend-regression-2026-11-11.json).
No orphan test processes remained. This establishes no observed regression in
that run, not universal PHP compatibility. Ordinary CLI does not use the cache;
the 74-request HTTP regression specifically covers warm cached execution.

Final verification: release build without warnings, `cargo fmt --all --check`,
355 Rust tests passed (two existing ignored), 802 differential cases passed,
and 74 cross-request HTTP responses byte-identical. Independent reviews covered
the snapshot representation, compiler dependency surface and string binding.

Additional final workloads (all response bodies byte-identical):

| Workload | Engine median / p95 | PHP median / p95 |
| --- | ---: | ---: |
| Single post, OPcache reference | 346.800 / 351.978 ms | 46.470 / 51.903 ms |
| Search, OPcache reference | 322.240 / 329.859 ms | 40.373 / 43.818 ms |
| Homepage, explicitly uncached PHP reference | 314.219 / 323.070 ms | 114.179 / 118.870 ms |

The engine is still slower even than uncached PHP (2.75x on that homepage run).
The cold homepage in the bound-template run was 911.756 ms versus 916.468 ms
for the pre-template binary; these single cold observations are not a reliable
cold-latency distribution. All command lines and per-request samples remain in
the phase 2 benchmark JSON. No JIT, output cache, workload-specific special case
or claim of outperforming native PHP was introduced.


## Phase 3: argument storage and dedicated type predicates

Code commit: `b29f32c3`, compared with the saved `e26c4c1f` release binary.
Temporary opcode/builtin counters (removed from production sources and binaries)
measured about 4.16 million opcodes per homepage, including 327,209 DO_FCALLs.
Of 230,241 builtin calls, 63,342 were `is_array` and 35,523 were `is_string`.
These counters identified a stronger target than speculative array/hash changes;
instrumented timing is not used as performance evidence.

Three generic changes were tested:

* User calls without extra positional arguments or auto-global binding move the
  owned argument vector into frame slots. Exact reserve/resize initializes the
  remaining slots to Undef. Named holes, closure capture, generator suspension,
  extra arguments and reference behavior keep their existing paths. Frames are
  neither pooled nor omitted; normal slot destruction remains unchanged.
* Positional by-value SEND_VAL/SEND_VAR_EX with an initialized CV or literal
  avoid general name/reference preparation and a temporary callee Rc clone.
  References, undefined variables, paths, temporaries, named arguments, magic
  calls and by-ref parameters use the original handler. All per-op safepoints
  remain in place.
* Statically resolved standard type predicates now emit the already-declared
  `TypeCheck` opcode, following `zend_compile_func_typecheck` and
  `ZEND_TYPE_CHECK`. One positional argument is required; wrong arity, unpack,
  named calls, namespace fallback and first-class callables remain normal calls.
  `CompileEnv::function_is_builtin` distinguishes internal functions from disabled
  or user-replaced functions and is a recorded compiled-cache dependency. Alias
  resolution precedes specialization. CV/literal values are borrowed, reference
  containers are preserved, temporary operands are released, and closed resources
  fail `is_resource`. Multiline undefined-variable diagnostics retain the operand
  line. No WordPress-specific function, filename or value is recognized.

The alternative was to optimize every call at runtime or broadly cache/reuse
frames. The narrow SEND fast path yields small application gains; the compiler
intrinsic removes INIT/SEND/CALL machinery entirely for semantics already
specified by Zend. Frame pooling was not introduced because it needs explicit
memory-accounting and destructor-lifetime design. Buffer reuse retains ownership
and can reduce actual live allocation; the exact regression below checks the
existing OOM corpus as well as ordinary call behavior.

### Measurements

The argument-only experiments did not establish a large homepage win: a first
reuse run was 304.204 ms against an earlier 297.670 ms baseline. Reversed-order
pairs with both argument changes measured 310.745 → 307.039 ms and
309.834 → 305.320 ms (roughly 1.2–1.5%). These small gains are not substituted
for the final end-to-end measurements.

With dedicated predicates included, the same-window AB/BA pairs measured:

| Engine order | Before median / p95 | After median / p95 |
| --- | ---: | ---: |
| Before, then after | 306.268 / 312.330 ms | 289.450 / 291.866 ms |
| After, then before | 308.890 / 311.446 ms | 288.669 / 293.615 ms |

That is **5.5–6.5% less median homepage latency**. All bodies matched exactly.
A separate final native-reference run measured:

| Workload | Engine median / p95 | PHP + OPcache median / p95 |
| --- | ---: | ---: |
| Homepage | 281.654 / 288.649 ms | 38.955 / 41.759 ms |
| Single post | 316.497 / 336.228 ms | 45.130 / 54.339 ms |
| Search | 293.989 / 299.288 ms | 36.644 / 40.469 ms |

The native-reference run is a separate observation, not another before/after
pair. The engine remains about 7.23x slower on its homepage. The original goal
is still not achieved. Per-request samples, commands, counters and manual probe
results are in [phase 3 data](benchmarks/wordpress-vm-2026-11-11.json).

Five alternating microbenchmark samples per version had median ns/iteration:
`func_call` 179.009 → 145.591, `method_call` 220.930 → 216.527,
`builtin_call` 139.852 → 130.658. These workloads include loop/other opcode costs;
they are not isolated call latency and do not establish application speedups.

### Verification

Final release build: zero warnings. Formatting and diff checks clean. All 356
Rust tests passed (two existing ignored), 804 differential cases passed, and
80 HTTP cross-request responses matched PHP byte for byte. Added cases exercise
parameter slots, named gaps, variadics, refs, closures, generators, auto-globals,
argument destruction, predicate aliases/namespaces, closed resources, temporary
objects and warning/exception lines. Both new cases were also compared directly
against `php -n`. A separate `disable_functions=is_array` probe verified a user
replacement and imported alias; a unit test checks cache invalidation when the
callee changes between internal and user-defined.

The exact requested full Zend command was rerun on the final source:
5,432 total, 5,305 PASS, 7 FAIL, 119 SKIP, 1 XFAIL. Every verdict matches
`e26c4c1f`, and all seven failure outputs are byte-identical. There were no
orphan test processes. See [the complete comparison and hashes](benchmarks/wordpress-vm-zend-regression-2026-11-11.json).
This is no observed regression in the tested corpus, not a claim of universal
compatibility. Independent reviews checked argument ownership, predicate
compilation/guards and runtime resource/reference handling.

## Phase 4: dedicated array counting (2026-11-11)

The phase 3 profile still contained 13,580 `count` calls per homepage. Resolved
internal `count` and `sizeof` calls with exactly one positional argument now use
`Count`, following Zend's compiler and VM. Arrays and references to arrays are
borrowed for their length. Countable receivers transfer an owned handle into the
method call; temporary/reference operands remain alive until the opcode finishes.
This avoids a builtin argument frame and preserves Zend's callback backtrace,
receiver refcount, destructor timing and undefined-variable exception chaining.
`sizeof` retains its own diagnostic name. Named/unpacked calls, recursive mode,
namespace fallback and user replacements retain the general call path. Existing
builtin identity cache dependencies guard specialization across requests.

This is a narrow implementation of an existing opcode, with no WordPress names
or values embedded in the engine. The ordinary dynamic count builtin keeps its
existing frame/lifetime policy. Its pre-existing extra receiver refcounts are not
fixed here. The engine also lacks Zend's generic object `count_elements` handler;
this change retains the existing Countable-based object model.

Two reversed-order homepage comparisons measured:

| Engine order | Before median | After median |
| --- | ---: | ---: |
| Before, then after | 282.689 ms | 278.755 ms |
| After, then before | 286.090 ms | 278.195 ms |

The observed median reduction is **1.4–2.8%**; every response was byte-identical.
A separate native-reference run measured 282.659 ms against PHP + OPcache's
39.447 ms: the engine remains **7.17x slower**, so the original goal is unmet.
An alternating six-sample count-loop microbenchmark measured median
350.698 → 36.247 ns/iteration (native PHP 3.121 ns). This includes loop and
arithmetic costs and must not be presented as isolated call latency or an
application-wide 9.7x improvement. Raw samples and commands are in
[phase 4 data](benchmarks/wordpress-count-2026-11-11.json).

The release build has zero warnings; formatting and diff checks pass. All 356
Rust tests passed (two existing ignored), 805 differential cases passed, and
83 cross-request HTTP responses matched PHP byte for byte. The added case checks
array/reference inputs, aliases, namespace shadowing, named/unpacked/recursive
fallbacks, Countable callback refcounts/backtraces, temporary destruction,
returned references, error names and undefined-variable exception chains. It was
also compared directly with `php -n`; a separate disabled-function replacement
probe matched. Independent source review found no definite introduced regression.

The exact requested Zend command completed in 201.898 seconds with 5,432 tests:
5,305 PASS, 7 FAIL, 119 SKIP and 1 XFAIL. Every test status matches `ecfbb9bb`,
and all seven existing failure outputs are byte-identical. This establishes no
observed regression in this corpus, not universal compatibility. The command,
comparison and output hashes are in
[the phase 4 regression record](benchmarks/wordpress-count-zend-regression-2026-11-11.json).

## Phase 5: production cross-crate optimization (2026-11-11)

The release profile now uses ThinLTO and one codegen unit, matching the previous
`dist` profile. `dist` remains available and inherits release, preventing a
separate benchmark-only optimization level. Incremental compilation remains
explicitly disabled because of the previously documented compiler issue. The release configuration adds no application-specific behavior. A Fiber state
fix was also required by the stronger optimizer, described below.
An independent configuration review found no in-repository profile override or
new linkage setting; the effective dist profile is unchanged.

The initial full Zend regression exposed 41 new Fiber-related failures. Simply
making stack sampling non-inline did not help. Saving only the stack bound in
FiberData reduced that to two failures, but still leaked error-reporting state
and crashed during recursive Fiber OOM. That partial workaround was rejected.
The same state issue reproduced with one codegen unit and no cross-crate LTO.

The final implementation carries the shared VM pointer explicitly in both
directions of the coroutine transfer. After resume/suspend, the active context
reacquires the VM from the returned transfer before reading or updating its
state. Previously the pointer was hidden in the coroutine closure, allowing
optimized callers to retain stale fields across a native-stack switch. This
preserves the ordinary saving/restoring of stack bounds and error_reporting,
rather than special-casing one stale field. Normal, nested, exception and GC
destructor fibers use the same transfer contract. The VM must still outlive its
fibers and only the running context may access it, as before.

The added differential case exercises resume/throw calls, nested returns,
main-context restoration, error suppression across suspension, changes to the
size of future stacks and rejection of runtime reserved-size changes. It also
runs through the warm HTTP corpus. Independent review checked transfer lifetime
and all resume/suspend paths. Both single-codegen-unit and ThinLTO builds passed all 120 Fiber
PHPTs after this refactor; earlier failing LTO/partial-fix results remain recorded
as rejected experiments, never as passing validation.

Two smaller code experiments were rejected before this change: direct iterator
collection into array buckets and borrowed CV/literal truth tests both passed
compatibility checks but slightly worsened homepage medians in both run orders.
Neither ships. Their raw measurements remain in the phase 5 data so they are not
mistaken for successful optimizations.

| Workload/order | Previous release median | ThinLTO release median |
| --- | ---: | ---: |
| Homepage: before, then after | 265.169 ms | 255.247 ms |
| Homepage: after, then before | 265.473 ms | 257.386 ms |
| Single post: before, then after | 296.393 ms | 285.405 ms |
| Search: before, then after | 276.798 ms | 266.404 ms |

Homepage latency fell **3.0–3.7%**, single-post latency **3.7%**, and search
latency **3.8%** in these measurements. Only homepage order was reversed; all
HTTP bodies were byte-identical. The first build after switching profiles,
including rebuilt dependencies, took 122.66 seconds. This is not a matched
incremental-build comparison. The binary shrank from 34,926,528 to 31,795,632
bytes. Stronger optimization trades compilation cost for runtime performance.

Separate native-reference runs measured:

| Workload | Engine median | PHP + OPcache median |
| --- | ---: | ---: |
| Homepage | 263.755 ms | 37.923 ms |
| Single post | 286.972 ms | 38.772 ms |
| Search | 268.064 ms | 40.348 ms |

The engine is still **6.95x slower** on this homepage comparison. Native timings
also vary between rounds, so changes in that ratio must not replace matched
before/after measurements. The objective of beating native PHP remains unmet.

Final alternating five-sample microbenchmarks were **mixed**, so this is not a
universal opcode-speed improvement. Median ns/iteration: empty loop
16.543 → 16.217, string concatenation 144.485 → 138.924, method call
222.779 → 218.579 and property access 74.452 → 72.766 improved. Array access
75.925 → 79.639 (4.9% slower), arithmetic 29.764 → 31.190 (4.8% slower),
foreach 56.828 → 58.336 (2.7% slower) and count 36.671 → 39.138 (6.7% slower)
regressed in these samples; arithmetic/count ranges overlap. Function calls
were nearly flat, 151.515 → 151.908. These workloads include loop and other
opcode costs. The retained configuration favors the measured WordPress workload;
the microbenchmark tradeoffs are recorded rather than called noise or hidden.
Full commands, samples and rejected-experiment records are in
[phase 5 data](benchmarks/wordpress-lto-2026-11-11.json).

Release builds reported zero warnings. Formatting and diff checks passed. All
356 Rust tests passed (two existing ignored), all 806 differential cases passed,
and all 86 HTTP cross-request responses matched PHP byte for byte.

The final exact requested Zend command completed in 186.479 seconds:
5,432 total, 5,305 PASS, 7 FAIL, 119 SKIP and 1 XFAIL. Every verdict matches
`86f8c2c0`; all seven pre-existing failure outputs are byte-identical. There is
no observed **functional** regression in the required corpus. This does not
claim that every workload became faster; the microbenchmark tradeoffs above
remain. See [the full comparison and output hashes](benchmarks/wordpress-lto-zend-regression-2026-11-11.json).

## Phase 6: integer operand and array-key paths (2026-11-11)

The array-access microbenchmark computes `$i & 7` before each lookup. This was
missing both optimizations: the existing dispatch integer path excluded literal
operands and did not implement integer bitwise operators, while integer keys
still queried the array's immutable status and conversion-time refcount guard.

The dispatch path now borrows plain integers from CV, TMP or literal operands.
It handles the existing checked add/subtract/multiply and comparisons, plus
integer AND/OR/XOR. Overflow falls back to the existing floating-point promotion
path. References and other types retain ordinary operand reads and conversion.
The integer array-key path returns `Key::Int` directly: an integer cannot invoke
a conversion warning or an error handler that destroys the container. All
warning-capable types retain the existing guard. This follows Zend's specialized
integer handlers and changes no application names, compiler cache dependencies,
call frames or safepoints. Independent source review found no introduced semantic
regression; integer TMP handling follows the existing non-refcounted fast path.

Five alternating microbenchmark samples measured median **76.629 → 52.171
ns/iteration** for `array_access`, a **31.9% reduction**. This includes the mask,
lookup, addition and loop; it is not isolated array lookup latency. Arithmetic
was nearly flat (30.322 → 30.399), count unchanged (37.337 → 37.337), and string
concatenation slightly higher (131.634 → 132.720). The other measured medians
improved modestly. These measurements compare the same ThinLTO release profile.

| Workload/order | Before median / p95 | After median / p95 |
| --- | ---: | ---: |
| Homepage: before, then after | 262.072 / 266.659 ms | 260.385 / 264.157 ms |
| Homepage: after, then before | 261.447 / 263.873 ms | 258.029 / 260.780 ms |
| Single post: before, then after | 285.376 / 294.287 ms | 283.850 / 299.027 ms |
| Search: before, then after | 266.854 / 270.136 ms | 264.890 / 270.972 ms |

Observed homepage median reduction is **0.6–1.3%**. Post/search median reductions
are only 0.5%/0.7%, and their p95 values did not improve. These small application
changes should not be presented as a large or statistically established gain.
Every response was byte-identical. Separate native-reference runs measured:

| Workload | Engine median | PHP + OPcache median |
| --- | ---: | ---: |
| Homepage | 257.433 ms | 40.312 ms |
| Single post | 287.257 ms | 46.885 ms |
| Search | 266.340 ms | 43.313 ms |

The homepage remains **6.39x slower** than PHP + OPcache in this run. Native
latency varies between rounds, so that ratio is not a before/after speedup.
The original objective remains unmet. Full commands and samples are in
[phase 6 data](benchmarks/wordpress-integers-2026-11-11.json).

The focused differential case covers integer extrema/overflow, literal operands
on either side, temporaries, reference and numeric-string fallback, string
bitwise behavior, float fallback, negative/max integer array keys, COW writes,
isset and deletion. It matches `php -n` directly and is included in the warm HTTP
corpus. Release build: zero warnings; formatting and diff checks clean. All 356
Rust tests passed (two existing ignored), 807 differential cases passed and
89 HTTP cross-request responses matched PHP byte for byte.

The exact requested full Zend command completed in 188.375 seconds:
5,432 total, 5,305 PASS, 7 FAIL, 119 SKIP and 1 XFAIL. Every verdict matches
`0d4d5cb1`, and all seven pre-existing failure outputs are byte-identical. No
functional regression was observed in the required corpus. See
[the complete comparison and output hashes](benchmarks/wordpress-integers-zend-regression-2026-11-11.json).
