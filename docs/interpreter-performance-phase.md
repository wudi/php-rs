# Interpreter performance phase

This phase started with literal instance method dispatch and extended to frame
storage, property and array access, and common interpreter and checked JIT
paths. The compatibility reference was PHP 8.5.14-dev (`50207d1f5ad`) with
`-n`. Timings below are medians from alternating release binaries on the same
machine. Each row compares against the immediately preceding build unless
otherwise specified. A negative percentage means less elapsed time. The
percentages describe individual workloads and cannot be added together.

## First comparison: method lookup

`tests/bench/method_call.php` measures four cases with `--no-jit`. The trivial
and alternating cases execute the same literal call instruction and rotate two
objects. The function control uses the same loop and swaps. The property case
keeps the original getter benchmark. Each mode checks its result.

| Workload | Baseline ns/iteration | Cache ns/iteration | Change | Faster pairs |
| --- | ---: | ---: | ---: | ---: |
| Getter, one receiver class | 189.46 | 181.48 | −4.21% | 19/19 |
| Literal return, one receiver class | 206.96 | 203.62 | −1.61% | 17/19 |
| Literal return, alternating classes | 207.88 | 214.00 | +2.94% | 0/19 |
| Plain function control | 188.22 | 192.54 | +2.30% | 1/19 |

The trivial call saved about 3.3 ns per iteration in the raw comparison. The
function control also shifted, so the difference estimates the net effect of
the cache and does not isolate lookup cost precisely. The first nine framework
medians varied from −1.98% to +1.39%, and the alternating-class miss penalty
was repeatable in this run. Prioritizing call setup, argument transfers and
frame ownership was warranted by the small lookup gain and the cost still
visible in plain calls.

Each eligible literal call site stores one successful lookup keyed by receiver
`ClassId`, following the existing receiver checks. Public, concrete,
non-static methods qualify when the result is independent of caller scope.
The regular call setup and frame entry handle hits. Misses go through the
normal lookup, visibility, `__call` and native object paths. Preloaded code
clears cached entries before request teardown and before reuse. Compiled
templates start with empty entries. Tests exercise `ClassId` reuse across
requests, inherited and overridden methods, changing receivers, dynamic
names, visibility, magic dispatch and first-class callables.

## Subsequent changes and measurements

| Change | Representative result against the previous build |
| --- | --- |
| Cache declared property reads and writes; update eligible declared slots in place | Integer prefix/postfix and result-producing compound updates took 78–80% less time in focused loops. |
| Cache explicit class constants and enum cases | Explicit, aliased and internal names took 35–40% less time; enum case lookup took 44% less. |
| Reuse call storage and move owned argument values into frames | Small-argument calls took 10.9% less time in the follow-up comparison (23/23 faster). A 391-slot workload took 4.1% less time with wider frame reuse. |
| Return a verified constant directly and expose inferred method returns to checked JIT | A literal-return leaf fell from 84.0 to 48.5 ns without JIT. A checked JIT getter loop fell from 242.8 to 31.0 ns after moving the leaf path ahead of standalone JIT and inferring the method return. |
| Reuse adjacent compiler temporaries | Representative functions fell from 391 to 335 slots and from 105 to 83 slots; a repeated expression went from 98 to 3. The focused timing improved 11.4%; repeated WordPress HTML measurements moved less than 1%. |
| Borrow array and string operands for eligible reads and queries | Projected array-property `empty`, `count` and membership improved 24.1%, 10.4% and 4.4%, respectively. In a separate run, a 192-byte string-key array read took 32.4% less time. |
| Specialize builtin calls and adjacent instructions | Direct `strlen` on a local fell from about 204 to 30 ns. Small `strspn`/`strcspn` cases improved 61–68%. An adjacent strict string comparison and branch improved 9.1%. |
| Batch safe integer loops and extend checked JIT for eligible calls and membership tests | A checked object-argument call loop improved from 570 to 321 ns per iteration. Guards cover receiver shape, values, interrupts and fallback to the interpreter. |

Profiling and framework results informed which experiments to keep. Two common
call-dispatch rewrites were dropped after framework measurements. Wider
property-plus-arithmetic fusion increased read-loop and arithmetic-loop time
by 2.6% and 4.7%. It also slowed WordPress HTML and the bookmarks workload in
both execution modes, so it was reverted. The borrowed array-property change
improved the 11-workload geometric mean by about 1.0% with checked JIT and
1.3% without it, while the isolated ordinary property read became 2.5% slower.
The final candidate updates an existing integer temporary in place after an
integer property cache hit. In 13 interpreter pairs, the ordinary read took
5.9% less time and the property arithmetic loop took 7.4% less time, with all
13 pairs faster for both. The getter benchmark took 1.4% more time. In seven
checked JIT framework pairs, changes ranged from −1.11% to +1.29% across 11
workloads. The candidate was retained on that evidence.

## End-to-end comparison

The final release was compared with the release from the starting `master`
at `18d30373`. The interpreter microbenchmarks used 13 alternating pairs.
All 13 pairs improved for each workload below.

| Workload | Starting release ns/iteration | Final release ns/iteration | Change |
| --- | ---: | ---: | ---: |
| Getter, one receiver class | 192.25 | 130.05 | −32.35% |
| Literal return, one receiver class | 210.32 | 116.37 | −44.67% |
| Literal return, alternating classes | 210.66 | 126.74 | −39.83% |
| Plain function control in the method benchmark | 189.61 | 109.83 | −42.07% |
| Ordinary property read | 60.11 | 36.23 | −39.73% |
| Plain function call | 173.58 | 134.70 | −22.40% |

The empty loop went from 18.21 to 0.078 ns per nominal iteration because the
interpreter batches counted loops that match the guarded shape. That number
measures batched execution and should be read alongside the call controls.

In seven pairs across the nine committed framework workloads, the geometric
mean elapsed time fell 20.5% with the interpreter and 20.4% with checked JIT.
All nine interpreter workloads improved, ranging from 6.5% for Laravel
Collections to 47.9% for WordPress HTML and hooks.
The supplemental WordPress bookmarks and SimplePie probes improved 50.9%
and 38.9%, respectively, in interpreter mode. Across the nine committed
framework workloads the final build still took about 10 times as long as
pinned PHP in both modes.

## Verification

Run `php-rs -n --no-jit tests/bench/method_call.php MODE` for `property`,
`trivial`, `alternating` and `function`. Warm each binary, alternate which
binary runs first on each pair, and compare medians.
`tests/bench/frameworks.py` checks workload results
against pinned PHP with both execution modes; it accepts `PHPRS_CORPORA` for
third-party sources. The bookmarks and SimplePie probes supplemented the
committed framework workloads. Use `cargo test --workspace --no-fail-fast`,
`tests/run.sh` with the release binary, and `tests/bench/source_cache_check.py`
for Rust, PHP differential and warm-cache checks.

The final warm-cache run matched all 344 cross-request responses byte for
byte. The two-request preload test, dirty-cache retirement test and template
isolation test passed. The workspace suite passed 1,094 tests and ignored
two. Two existing INI tests still failed:
`configuration_files_preserve_multiple_extension_entries_and_no_ini` and
`builtins::phpinfo::tests::ini_defaults`.

The repository PHP differential run passed 1,302 cases and skipped four.
It reported five differences. The dynamic-property stack case, two PHAR
cases and the SOAP case reproduced the prior release's output and exit
status. The realpath cache case matched pinned PHP when run from the
repository root. With JIT disabled, the pinned Zend suites for dynamic
calls, first-class callables, lazy objects and property hooks passed 536
tests and skipped six, with zero failures.

## Possible follow-up

Dynamic, property- and array-heavy user code still accounts for much of the
framework gap. Checked JIT coverage that can cross guarded dynamic
calls, with precise deoptimization on receiver or value changes, is the
largest remaining opportunity indicated by these runs. Separating logical
JIT values from physical interpreter temporary slots could allow broader
liveness-based reuse while preserving destructor and exception ordering.
A compact class-and-scope property cache is another hypothesis that would
need isolated timing and request-reuse coverage. Use alternating-class,
function-call and framework controls before retaining any of these changes.
