# WordPress performance investigation

Worktree: `codex/wordpress-performance`, based on `e7cbf629`.
The goal is faster execution than native PHP, with compatible observable behavior.
That goal is **not yet achieved** by these changes.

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

JIT compilation is not implemented here. Initial microbenchmarks showed even an
empty interpreted loop about 17 times slower than PHP, and a user function call
about 18 times slower. A JIT would need guards, exception/OOM safepoints and
fallback/deoptimization semantics; it would not remove repeated frontend work
by itself. The next measurements should use a cached bytecode representation
before deciding between further interpreter changes and a baseline JIT.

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
