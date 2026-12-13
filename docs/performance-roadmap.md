# Interpreter performance roadmap

## Run benchmarks

Build the optimized binary and the [pinned PHP reference](php-8.5.14-upgrade.md).
The framework runner checks each workload's result against the reference:

```sh
python3 -I tests/bench/frameworks.py -r 5
python3 -I tests/bench/frameworks.py --no-jit-only
python3 -I tests/bench/frameworks.py --interpreter-only -r 9 --trials trials.json
python3 -I tests/bench/run.py --interpreter-only -r 9
PHPRS_CORPORA=/path/to/corpora python3 -I tests/bench/frameworks.py
```

Use `--interpreter-only` for an interpreter comparison. It requires every
selected corpus, runs fresh CLI processes with `-n`, disables OPcache and
PCRE JIT on both sides and probes the effective INI settings before timing.
It passes `--no-jit` to php-rs and sets `PHPRS_JIT`, `PHPRS_NATIVE_JIT` and
`PHP_RS_TIER2` to zero. This also disables algebraic integer loop batching
in current php-rs builds. Older executables supplied with `--baseline`
can still batch those loops. Keep that in mind when comparing revisions.
The interpreter executes ordinary bytecode handlers, including specialized
handlers for adjacent instructions. CLI runs do not use the server's
cross-request source or compilation caches.
The microbenchmark runner uses the same settings, alternates process
order and reports medians after one discarded warmup. Its timing scripts
isolate individual operations. Use the framework checksums and differential
tests to verify program behavior.

Optional third-party workloads use corpora under `target/lsp-corpora` or
`PHPRS_CORPORA`. The default mode skips missing corpora. Use `tests/bench/run.py` for
opcode microbenchmarks. The `property`, `trivial`, `alternating` and
`function` modes of `tests/bench/method_call.php` exercise dispatch controls.

Compare optimized builds on the same machine. Warm both binaries, alternate
their order, and report median results across pairs. Record the commit,
execution mode, and checksum for each run.

### Repeating a profile

Save the previous release executable before rebuilding. The framework
runner checks the PHP result during warmup and on every measured pass,
alternates process order, and reports the geometric mean of the per-case
time ratios. A negative change means less elapsed time. Keep the same
corpora, loop counts and execution mode for both binaries.

```sh
run_dir=$(mktemp -d)
cp target/release/php-rs "$run_dir/baseline"
cargo build --release --locked -p php-cli --bin php-rs
python3 -I tests/bench/frameworks.py -r 7 --jit-only \
  --baseline "$run_dir/baseline" --json "$run_dir/medians.json"
python3 -I tests/bench/frameworks.py -r 5 --no-jit-only \
  --baseline "$run_dir/baseline"
```

For sampling, each framework script accepts a positive loop count as its
first argument. The runner forwards `--iterations` to all selected scripts.
Increase the count until the measured loop lasts longer than the sample
window. On macOS, use a fresh directory for each profile. The following
command runs the PHP reference once and samples each php-rs build for
four seconds at 1 ms intervals. It saves the raw call graphs and, once
the results match PHP, the commands, corpus path and checksum in JSON.
Sampling runs are excluded from the timing table.

```sh
python3 -I tests/bench/frameworks.py --jit-only --iterations 26000 \
  --profile-dir "$run_dir/twig" --baseline "$run_dir/baseline" twig3_render
```

## Measured state

The December 1 optimization batch (`d0c44b23`) added request-local method and
declared-property caches, improved frame and argument storage, and extended
interpreter and checked JIT specialization. Cached entries that depend on
request state are cleared at preload boundaries.

Compared with `18d30373`, the geometric mean elapsed time across nine
framework workloads decreased 20.5% in interpreter mode and 20.4% with
checked JIT over seven alternating pairs. The final build took about ten
times as long as the pinned PHP build on those workloads. Thirteen paired
interpreter microbenchmark runs measured a 22% reduction in plain function
call time and a 40% reduction in ordinary property read time. These results
describe the tested revisions and workloads.

## Next measurements

- Measure guarded dynamic calls in checked JIT, including receiver changes
  and fallback.
- Evaluate temporary-slot reuse while preserving destruction and exception
  ordering.
- Measure compact property caches with mixed receiver classes and verify
  class identity reuse across preloaded requests.

Use focused interpreter and JIT cases, framework controls, and the
warm-cache regression when validating changes.

## Scalar loop execution on Apple Silicon

The native loop change was compared with `2cbff996` and the pinned PHP
8.5.14-dev CLI at `50207d1f5ad` on ARM64 macOS. Each CLI ran with `-n`
and its default execution settings. After warmup, nine alternating runs of
`tests/bench/scalar_regions.py` gave the following medians in milliseconds
per million iterations. Timings start inside the script and include loop
compilation. All runs returned the same checksums.

| Region | Checksum | PHP | php-rs before | php-rs with native loops |
|---|---:|---:|---:|---:|
| Square of a masked argument | 21716195424 | 12.932 | 42.382 | 1.264 |
| Helper with two returns | 30250000 | 13.670 | 46.966 | 1.128 |
| Nested helper | 21718195424 | 24.052 | 56.635 | 1.207 |
| Integer multiply and mask | 127499808 | 3.817 | 14.143 | 0.958 |

A separate run with `--jit-stats` reported four native loop entries and zero
deoptimizations. The same workload on the baseline reported four checked
loop entries. The nine framework workloads in `tests/bench/frameworks`
had matching checksums over three alternating runs after warmup. The
geometric mean of their median elapsed time ratios was 0.997 relative to
the baseline and 4.20 relative to PHP. The scalar loop gains did not yield
a measurable overall framework improvement in this comparison.

## Generator resumption and foreach

The next comparison used the scalar loop build above as the php-rs baseline.
The same machine and PHP reference ran the following workloads with `-n`.
After warmup, alternating runs produced these median times per element.
The generator tests used seven runs and the ArrayIterator test used nine.
Each script checks its sum before printing a time.

| Workload | PHP ns | php-rs before ns | php-rs after ns |
|---|---:|---:|---:|
| Direct yield | 17.83 | 150.60 | 69.68 |
| Yield through three parents | 21.08 | 250.32 | 100.43 |
| Array delegation | 12.16 | 162.12 | 59.86 |
| Array delegation through three parents | 15.34 | 265.14 | 74.66 |
| ArrayIterator | 13.48 | 64.27 | 47.49 |

Run `tests/bench/generator_delegation.php` with `yield` or `array` followed
by the number of delegating parents. Use `tests/bench/iterator_fetch.php`
for the object iterator control.

The Twig workload rendered 500 templates in 118.2 ms, down from 137.1 ms,
with the same byte count and hash. PHP took 19.5 ms. Across all nine framework
workloads, three alternating runs after warmup gave a geometric mean time
ratio of 0.979 to the preceding php-rs build and 4.12 to PHP.

## Pending call storage

The next build shares argument storage with the callee frame and recycles
empty heap buffers across calls in all hosts. On the same machine, 15
alternating runs after warmup with `PHPRS_JIT=0` gave these median times
in nanoseconds per iteration against the generator build.

| Workload | Before | After |
|---|---:|---:|
| Frame slot transfer, extended to two million iterations | 123.86 | 120.93 |
| Nested dynamic calls in `pending_call_slots.php` | 382.13 | 374.77 |
| Nested direct calls in `nested_calls.php` | 649.33 | 650.95 |

At default settings the nine framework checksums matched. The geometric
mean time ratio over three alternating runs after warmup was 0.995 to the
generator build and 4.09 to the pinned PHP CLI. The call storage change
simplifies frame ownership with little overall effect on these workloads.

## Fewer interpreter transitions

Profiling fallback instructions across nine framework workloads identified
case comparisons, array-element arguments, and length queries as common
transitions from ARM64 code into general dispatch. Both the interpreter and
the macOS ARM64 compiler can now branch directly on scalar cases. They also
send a plain array hit directly to a by-value parameter. The original path
remains available for missing keys, callbacks and reference parameters.

Run `tests/bench/dispatch_regions.php` with each mode below. The script warms
the selected function and checks the sum over 250,000 iterations. These
medians in nanoseconds per iteration use nine alternating runs after warmup,
on the same machine as above. The baseline is the pending call storage build.

| Mode | PHP | php-rs before | php-rs after | Interpreter before | Interpreter after |
|---|---:|---:|---:|---:|---:|
| `branch` | 13.72 | 103.95 | 72.74 | 184.66 | 166.07 |
| `match` | 20.53 | 183.05 | 140.31 | 226.02 | 198.71 |
| `send` | 27.68 | 175.31 | 127.43 | 222.94 | 180.27 |
| `sizes` | 14.33 | 101.48 | 81.56 | 107.79 | 96.62 |

The interpreter columns use `PHPRS_JIT=0`. The `sizes` workload exercises
both `count` and `strlen`. An array temporary passed to `count` may release
objects with destructors, so that case retains ordinary event processing.

Across nine framework workloads, seven alternating runs after warmup gave
a geometric mean elapsed time ratio of 0.978 against the pending call build.
Eight medians decreased. The PHP parser median rose from 102.06 to 102.43 ms.
An independent seven-run comparison against the original `2cbff996` binary
gave the cumulative results below. Each run checked the workload's output.

| Framework workload | PHP ms | Original php-rs ms | Current php-rs ms |
|---|---:|---:|---:|
| CommonMark | 31.98 | 159.37 | 157.32 |
| Doctrine DBAL SQLite | 14.63 | 28.51 | 28.26 |
| Laravel Collections | 8.19 | 41.25 | 39.40 |
| PHP Parser | 24.37 | 102.06 | 101.93 |
| Symfony ExpressionLanguage and String | 12.27 | 48.24 | 47.39 |
| Symfony Routing and HTTP | 8.64 | 34.77 | 34.18 |
| Symfony YAML | 58.91 | 299.91 | 286.04 |
| Twig | 19.72 | 139.33 | 115.38 |
| WordPress HTML and hooks | 19.25 | 63.18 | 60.87 |

The geometric mean ratio is 0.959 against the original build and 4.00
against PHP. Twig showed the largest cumulative reduction at 17.2%.

## Direct calls with multiple arguments

The next ARM64 macOS build shares argument checks and code generation
between direct and nested calls. This comparison uses the preceding dispatch
build as its baseline. Each mode checks its sum over 250,000 iterations.
Numbers are median nanoseconds per iteration over nine alternating runs
after warmup, with the pinned PHP CLI and both release builds using `-n`.

| Script and mode | PHP | php-rs before | php-rs after |
|---|---:|---:|---:|
| `wide_calls.php nested` | 42.02 | 221.82 | 27.80 |
| `wide_calls.php method` | 17.53 | 87.90 | 8.58 |
| `wide_calls.php static` | 18.82 | 96.17 | 9.50 |
| `dispatch_regions.php branch` | 14.59 | 77.58 | 50.08 |
| `dispatch_regions.php match` | 21.78 | 164.82 | 102.48 |
| `dispatch_regions.php send` | 29.56 | 132.46 | 132.13 |
| `dispatch_regions.php sizes` | 14.76 | 89.51 | 7.60 |

The nested case calls an eight-argument function that matches a string,
reads array and string lengths, and adds five integers. The instance and
static methods receive five and six arguments respectively. With
`PHPRS_JIT=0` the three wide call workloads took 259.86, 142.71 and 154.66 ns,
down from 327.84, 174.18 and 205.20 ns.

Seven alternating runs of the nine framework workloads produced matching
checksums and a geometric mean time ratio of 0.998 to the preceding build
and 4.08 to PHP. These direct call gains had little effect on the aggregate.
The five-argument `preg_match` in the YAML workload exposed a redundant
dispatch of completed sends. After synchronizing the call cursor with the
frame, a separate 15-run comparison measured 308.76 ms against 309.83 ms
for the preceding build.

## Temporary allocation and builtin dispatch

The compiler now tracks the last read of each reusable scalar slot in a
priority queue. It previously scanned all intervals assigned to the slot.
The separate pool for owning values also fixes a collision that overwrote
a live string length during concatenation. In the regression case
`operators/temporary_slot_lifetimes.php`, `combine` uses 22 slots, down
from 37, and returns the same strings as PHP.

Run `tests/bench/temporary_slots.php` with the statement count below.
The script times compilation of a generated function via `eval`, then
checks its output outside the timer. The baseline here and in the next
table is the multi-argument build above. Times are medians of nine
alternating runs after warmup on ARM64 macOS with each CLI using `-n`.

| Statements | PHP ms | php-rs before ms | php-rs after ms |
|---:|---:|---:|---:|
| 500 | 0.134 | 0.650 | 0.588 |
| 2,000 | 0.505 | 2.891 | 2.194 |
| 8,000 | 2.000 | 21.036 | 8.750 |

`tests/bench/builtin_arguments.php` warms the containing function 40 times
before measuring 250,000 iterations. The three modes call `str_starts_with`,
`strspn` and a wrapper around five-argument `substr_compare`. The table
shows nanoseconds per iteration with the same measurement protocol.

| Mode | PHP | php-rs before | php-rs after | Interpreter before | Interpreter after |
|---|---:|---:|---:|---:|---:|
| `prefix` | 11.83 | 59.46 | 58.28 | 94.31 | 94.36 |
| `span` | 16.86 | 14.83 | 13.76 | 57.91 | 58.95 |
| `nested` | 28.45 | 19.37 | 17.59 | 127.26 | 125.91 |

## Foreach over suspended generators

A by-value foreach can now read successive plain yields from the suspended
leaf. A single weak root and leaf pair avoids walking the delegation chain
on each fetch. A simple array loop can update the cursor and loop variables
in place. Setup, completion and resumes that can run PHP still visit the
chain. A separate exception fix keeps the instruction pointer at the
correct site when `Generator::throw()` interrupts array or iterator
delegation at the start of a try block.

Run `python3 -I tests/bench/generator_delegation.py --baseline /path/to/previous/php-rs`
to compare a saved executable with the current release and the pinned PHP
CLI. The baseline below includes the temporary allocation and builtin
dispatch changes. Each row shows the median nanoseconds per element over
seven alternating runs after warmup, with `-n` on ARM64 macOS. The scripts
check sums and the keyed loop also checks the last key and value on return.

| Producer | Parents | PHP ns | php-rs before ns | php-rs after ns |
|---|---:|---:|---:|---:|
| Array delegation | 0 | 12.84 | 62.06 | 32.48 |
| Array delegation | 3 | 16.34 | 78.68 | 33.22 |
| Array delegation | 32 | 15.89 | 295.22 | 33.52 |
| Array delegation | 128 | 16.45 | 909.44 | 34.44 |
| Four yields per array item | 0 | 18.64 | 71.75 | 38.34 |
| Four yields per array item | 3 | 21.83 | 103.75 | 39.19 |
| Four yields per array item | 32 | 22.02 | 475.77 | 39.21 |
| Four yields per array item | 128 | 22.27 | 1526.15 | 39.40 |
| Keyed foreach | 0 | 21.69 | 135.66 | 58.96 |
| Keyed foreach | 32 | 25.97 | 1027.64 | 60.56 |
| ArrayIterator control | 0 | 13.89 | 49.23 | 41.51 |

The nine framework workloads took 0.998 times as long as the preceding
build by geometric mean. Twig moved from 118.56 to 116.93 ms. The aggregate
change is within run-to-run variation. In a separate correctness run,
all 500 Twig renders (703,280 bytes) matched PHP byte for byte with the
default settings, `PHPRS_JIT=0` and `PHP_RS_TIER2=1`. The upstream generator
and foreach suites passed 244 of 245 tests under each configuration.
`generators/gh9801.phpt` reported different allocation sizes on memory
exhaustion in both the preceding build and this one.

## Cumulative framework comparison

A separate comparison used the original `2cbff996` executable. All nine
workload checksums matched the pinned PHP CLI in every run. After warmup,
seven alternating runs gave the following medians.

| Framework workload | PHP ms | Original php-rs ms | Current php-rs ms |
|---|---:|---:|---:|
| CommonMark | 32.90 | 164.41 | 163.24 |
| Doctrine DBAL SQLite | 15.15 | 29.41 | 29.51 |
| Laravel Collections | 8.55 | 42.75 | 40.39 |
| PHP Parser | 26.01 | 109.55 | 109.60 |
| Symfony ExpressionLanguage and String | 12.90 | 50.34 | 49.30 |
| Symfony Routing and HTTP | 9.09 | 36.27 | 35.43 |
| Symfony YAML | 60.73 | 307.02 | 295.27 |
| Twig | 20.39 | 145.21 | 116.79 |
| WordPress HTML and hooks | 19.70 | 65.14 | 63.15 |

The geometric mean elapsed time ratio was 0.957 to the original build
and 3.99 to PHP. Twig improved by 19.6% and Laravel Collections by 5.5%.
Differences under 1% are too small to draw conclusions on this machine.

## Numeric operations across call boundaries

The next ARM64 macOS build shares numeric destination selection between
the interpreter and the frame and frameless compilers. Run
`target/release/php-rs -n tests/bench/numeric_dispatch.php MODE` with the
mode names below. Each process warms the containing function 40 times and
verifies the result of 250,000 measured iterations. The baseline includes
the generator changes above. The PHP column uses the pinned 8.5.14-dev CLI
with `-n`. Times are median nanoseconds per iteration over nine alternating
runs after warmup, or seven for the interpreter columns.

| Mode | PHP | Before | After | Interpreter before | Interpreter after |
|---|---:|---:|---:|---:|---:|
| `integer` | 16.13 | 91.34 | 5.62 | 95.62 | 71.59 |
| `nested` | 30.79 | 243.86 | 13.00 | 202.18 | 125.30 |
| `predicate` | 7.93 | 59.08 | 3.00 | 83.02 | 20.21 |
| `branch` | 3.27 | 17.68 | 3.46 | 43.26 | 23.79 |

The integer case multiplies and adds in a local variable. The nested case
calls the same function with a double scale and a fractional offset. The
predicate adds a comparison result to an integer. The branch chooses
between two floating-point updates and remains slightly slower than PHP.

As controls, `builtin_arguments.php prefix` went from 58.48 to 11.30 ns
against 11.76 ns for PHP. The span and nested builtin cases took 3.3% and
1.5% longer. The three integer-only `wide_calls.php` controls took
2.2–2.6% longer than the preceding build, at 8.86, 9.95 and 28.28 ns
for the method, static and nested cases respectively.

Across seven alternating framework runs, Laravel Collections moved from
39.72 to 37.02 ms (6.8% less time). The other eight medians changed by
less than 1% each. The geometric mean time ratio was 0.995 to the previous
build, too small to establish a general improvement.

A separate seven-run comparison to the original `2cbff996` executable
gave a geometric mean time ratio of 0.948 to that executable and 3.98 to
the pinned PHP reference. Laravel Collections moved from 42.30 to 36.27 ms
and Twig from 143.99 to 117.84 ms. All nine checksums matched PHP in both
comparisons. A separate comparison checked all 500 rendered Twig documents
byte for byte, including the output of the interpreter-only and Tier 2 runs.

## Generator frames, strings and multibyte conversion

The next three changes used the preceding numeric build as a baseline
on ARM64 macOS. Mixed yields now reuse the parked delegation path and
construct lifted frames directly in reserved storage. String slices,
split fields and unnamed regex captures can populate their final storage
directly. ASCII case conversion uses a short path when the active encoding
is UTF-8. Other encodings still go through the encoding-specific converter.

In a 26,000-render Twig profile, `lift_frame` fell from 133 of 3,321 main
thread samples (4.00%) to 61 of 3,281 (1.86%) at the top of the stack.
After the first two changes, `mbstring::case_with` still appeared on
274 of 3,029 stacks (9.05%, including callees). It was absent from the
final sample. These shares describe the captured stacks. Use separate
timing runs to measure elapsed time. The original profiling script
hashed render 500. The runner now hashes the final render, giving
`36663780:2289eb77802f` for 26,000 iterations. A separate byte comparison
confirmed that all 26,000 documents (36,663,780 bytes) and their boundaries
matched PHP in both builds.

The following medians use nine alternating runs after warmup with `-n`.
Run each file under `tests/bench/` with the indicated argument. Times are
nanoseconds per iteration, or per yielded value for the generator cases.

| Script and argument | PHP 8.5.14-dev | Before | After |
|---|---:|---:|---:|
| `generator_fragments.php 6` | 22.67 | 286.65 | 143.97 |
| `generator_fragments.php 32` | 22.55 | 1012.58 | 378.17 |
| `generator_pairs.php 6` | 25.57 | 60.40 | 61.16 |
| `string_dispatch.php slice` | 13.98 | 92.93 | 64.25 |
| `string_dispatch.php split` | 90.47 | 512.63 | 276.38 |
| `string_dispatch.php negative` | 88.13 | 546.98 | 264.98 |
| `string_dispatch.php captures` | 125.68 | 533.00 | 255.95 |
| `string_dispatch.php offsets` | 126.56 | 731.65 | 532.38 |
| `mb_case.php implicit` | 52.76 | 1097.03 | 64.83 |
| `mb_case.php explicit` | 53.57 | 1130.00 | 71.93 |
| `mb_case.php convert` | 53.96 | 1174.47 | 265.87 |
| `mb_case.php unicode` | 52.59 | 792.27 | 627.37 |

An initial three-run ArrayIterator control moved from 41.57 to 61.37 ns.
In 21 alternating runs the medians were 41.75 and 41.93 ns. Direct array
delegation took 32.06 and 32.50 ns, plain yields 38.47 and 38.58 ns, and
mixed yields through six levels 287.55 and 142.40 ns.

The framework table uses seven alternating runs after warmup with default
loop counts. Each cell is the median time in milliseconds for a complete
workload. The last column comes from a separate seven-run comparison to
the original `2cbff996` executable.

| Workload | PHP | Before | After | Change this round | Change since `2cbff996` |
|---|---:|---:|---:|---:|---:|
| CommonMark | 35.38 | 178.20 | 175.24 | −1.66% | −0.85% |
| Doctrine DBAL SQLite | 15.38 | 30.43 | 30.64 | +0.69% | −1.65% |
| Laravel Collections | 8.62 | 36.91 | 35.32 | −4.31% | −18.29% |
| PHP Parser | 28.15 | 118.06 | 116.75 | −1.11% | +0.15% |
| Symfony ExpressionLanguage and String | 13.24 | 51.51 | 50.21 | −2.52% | −3.53% |
| Symfony Routing and HTTP | 9.30 | 37.24 | 36.65 | −1.58% | −5.06% |
| Symfony YAML | 61.85 | 305.00 | 287.14 | −5.85% | −8.91% |
| Twig | 20.34 | 118.64 | 98.71 | −16.80% | −31.33% |
| WordPress HTML and hooks | 19.88 | 64.81 | 61.19 | −5.58% | −8.40% |

The geometric mean time fell 4.43% this round and 9.22% since
`2cbff996`. The new build still took 3.82 times as long as PHP in the
first comparison. With JIT disabled, five alternating runs showed a
2.91% decrease this round and a time ratio of 5.03 to PHP. All framework
checks matched. The default, interpreter and Tier 2 modes also reproduced
all 703,280 bytes from the 500-render Twig workload. Repeating the
seven-run comparison with the final runner gave a 4.22% decrease across
all nine workloads and a 16.60% decrease for Twig.

The final Twig profile included `htmlspecialchars` on 114 of 3,281 stacks.
For the next comparison, `string_dispatch.php html` exercises plain ASCII
and `string_dispatch.php entities` expands special characters with the
same flags as Twig. The two medians were 370.03 and 436.00 ns, against
72.18 and 78.20 ns for PHP. Two other costs to isolate are object
destruction during frame cleanup in CommonMark and callback setup in
Laravel Collections. The `array_map` stacks include the callback body,
so their aggregate count cannot measure dispatch overhead on its own.

## HTML entities and array callbacks

The next release build shares a typed `htmlspecialchars` evaluator between
the VM and compiled calls. Valid UTF-8 input with double encoding enabled
and no disallowed-character filter can be measured once and written into
one PHP string allocation. The entity decoders copy literal spans and stop
parsing a name at the first non-alphanumeric byte. Previously each bare
ampersand could launch another search to the end of the string.

On ARM64 macOS, seven alternating runs with the preceding build gave a
Twig median of 86.77 ms, down from 97.30 ms (10.82%). The other eight
workloads ranged from 1.08% faster to 0.74% slower. The geometric mean
time decreased 1.31%. With JIT disabled, five runs showed a 7.55% decrease
for Twig and 1.07% across all nine workloads.

In a separate seven-run comparison to `2cbff996`, Twig went from 143.88
to 86.69 ms (39.75%), Laravel Collections from 42.07 to 34.42 ms (18.19%)
and Symfony YAML from 309.65 to 277.85 ms (10.27%). The geometric mean
time dropped 10.87% and was still 3.71 times the PHP 8.5.14-dev time.
All checksums matched. The 500-render Twig output also matched byte for
byte in default, interpreter and Tier 2 modes.

The tables below use the immediately preceding build as the baseline,
with nine alternating measured runs after warmup. Run the indicated
scripts under `tests/bench/` with `-n`. The first table reports median
nanoseconds per iteration for strings and per input row for arrays.

| Script and argument | PHP | Before | After |
|---|---:|---:|---:|
| `string_dispatch.php html` | 72.28 | 367.23 | 70.03 |
| `string_dispatch.php entities` | 78.77 | 436.15 | 97.53 |
| `string_dispatch.php slice` | 14.35 | 62.95 | 63.73 |
| `array_map_callback.php single` | 16.16 | 25.22 | 25.14 |
| `array_map_callback.php pair` | 22.12 | 69.66 | 59.80 |
| `array_map_callback.php zip` | 15.18 | 121.45 | 91.09 |

Transferring the argument buffer for every callback initially increased
the paired callback time by 7.68%. Restricting the change to fixed-size
rows in `array_map` reduced it by 14.15% versus the preceding build.
Mapping two arrays with a null callback writes the row directly into packed
buckets. The Laravel workload itself moved by less than 1% with JIT enabled.

`html_entities.php MODE SIZE REPETITIONS` reports nanoseconds per input
byte. The first three modes use SIZE bare ampersands followed by a valid
entity. The last two repeat a plain or mixed text fragment SIZE times.
Absolute improvements on incomplete input depend heavily on its length.

| Arguments | PHP | Before | After |
|---|---:|---:|---:|
| `decode 512 3` | 10.24 | 148.29 | 9.03 |
| `decode 2048 3` | 7.89 | 368.89 | 3.90 |
| `decode 8192 3` | 7.22 | 1240.29 | 2.64 |
| `special 8192 3` | 7.39 | 5321.62 | 2.60 |
| `escape 8192 3` | 3.22 | 1230.98 | 4.96 |
| `plain 128 64` | 0.049 | 1.106 | 0.259 |
| `mixed 128 64` | 0.970 | 4.099 | 2.742 |

## Frame transfer and property references

Four kinds of adjacent user calls now share the same frame construction
path. They validate the sends before consuming any temporaries. In the
interpreter, median time for the method and static modes of
`wide_calls.php` decreased 3.89% and 4.17% respectively. With JIT enabled
the same two timings changed by less than 0.6%. The nested mode took
27.97 ns with JIT against PHP's 41.84 ns.

For field paths, `explode` now uses a single-byte search for a one-byte
delimiter and writes an unsplit input directly into a packed result.
Deleting a key uses the position found before copy-on-write separation.
A lookup miss leaves the array shared. The `path_segments.php` benchmark
times splitting alone, splitting then removing the sole element during
iteration, and removing three segments from a nested path.

An untyped property no longer searches the object store on release.
For a typed property, dropping the object, unsetting the property and
rebinding the slot check whether another instance still holds the same
reference through the same declaration. A clone can keep a constraint
alive even when an external variable and an untyped alias also exist.

These ARM64 macOS medians use nine alternating measured runs after
warmup with each CLI invoked with `-n`. Times are nanoseconds per object
for the first five rows and per iteration for the rest. The baseline is
the immediately preceding build.

| Benchmark under `tests/bench/` and arguments | PHP | Before | After |
|---|---:|---:|---:|
| `property_reference_drop.php 512` | 7.97 | 699.22 | 87.89 |
| `property_reference_drop.php 2048` | 7.93 | 2673.34 | 88.87 |
| `property_reference_drop.php 8192` | 8.07 | 10245.73 | 90.82 |
| `property_reference_drop.php 512 typed` | 8.46 | 693.36 | 583.98 |
| `property_reference_drop.php 2048 typed` | 8.44 | 2672.36 | 2767.09 |
| `path_segments.php split` | 25.75 | 124.50 | 99.12 |
| `path_segments.php single` | 42.95 | 271.80 | 244.95 |
| `path_segments.php nested` | 99.77 | 493.65 | 481.52 |
| `pending_call_slots.php` | 84.90 | 303.82 | 314.55 |

The 8,192-object untyped case took 99.11% less time per object. Typed
references with surviving aliases can still require a full store scan.
The 2,048-object typed case took 3.54% longer, and nested pending calls
took 3.53% longer. Both remain targets for further work.

These measurements include two fixes to generated code. Sequential
helpers report whether an instruction completed, left the frame or
changed the resume position. Tier 2 now handles that status without
executing the operation twice or continuing past an exception. The
ARM64 compiler also stopped embedding addresses of parameter and return
declarations from short-lived closures. The original script from
`Zend/tests/bug75079.phpt` and a stress case with two trait consumers
matched the reference across 50 fresh processes each in both default
and Tier 2 modes.

Across all nine framework workloads, seven alternating JIT runs reduced
geometric mean time by 1.57% versus the preceding build. CommonMark went
from 163.42 to 156.37 ms and Laravel Collections from 34.74 to 33.85 ms.
Five interpreter runs reduced geometric mean time by 1.08%. A separate
seven-run JIT comparison against `2cbff996` measured a 12.15% reduction
overall, with Twig down 39.92% and Laravel Collections down 20.35%.
Geometric mean execution time remained 3.65 times that of PHP 8.5.14-dev.
All checksums matched.

Separate paired samples put `ZObject::drop` at the top of 143 of 3,038
main-thread stacks in CommonMark before the change and 21 of 3,033
afterwards. In Laravel, `explode_value` appeared on 154 of 3,038 stacks
before and 52 of 3,018 afterwards. Both builds recorded 213 samples
containing `op_unset_dim`, so the field-path improvement does not
establish a speedup for deletion in isolation. The profiles used 4,500
CommonMark iterations, 18,000 Laravel iterations and 30,000 Twig
iterations, with profiling disabled during the timing runs.

### Typed property owners and string call targets

An external alias can keep a value alive after its last typed property
disappears. It cannot keep the property's type constraint alive. The VM
now tracks whether more than one slot might hold a reference through
the same declaration. Repeated reads of the same slot leave this marker
alone. Binding the declaration again, copying references into a new
object or installing a hook reference can set it. Unshared properties
release their constraint directly. A possibly shared constraint still
requires the object-store check when another reference survives.

For a string in a local variable, a dynamic call can reuse the global
user function resolved at this instruction. The VM compares the current
name on every hit, including case changes and a leading namespace
separator. It resolves the target before evaluating the arguments.
Adjacent positional sends can then populate the callee's frame directly.
The outer call in `pending_call_slots.php` still needs a pending frame
while the inner invocation runs.

The first implementation kept one target per site. In nine alternating
measurements, `dynamic_calls.php alternate` rose from 103.53 to 113.51 ns
per call because every switch evicted the next target. Sharing a single
displaced target per op array improved that case but let two alternating
sites evict each other's targets. The second entry is now indexed by
instruction position. The array allocates the secondary table only after
a site resolves a different user function and releases the table at
request cleanup. A miss follows the full resolver. No PHP string is
retained to identify a cache hit.

On ARM64 macOS with `-n`, nine alternating runs after warmup gave these
medians in nanoseconds per released owner. Each owner had its own typed
property and a surviving external reference. The three counts exercise
the same release path at different object-store sizes.

| `property_reference_drop.php` arguments | PHP | Previous build | Current build |
|---|---:|---:|---:|
| `512 typed` | 8.14 | 582.03 | 89.84 |
| `2048 typed` | 8.40 | 2776.37 | 90.33 |
| `8192 typed` | 8.43 | 11320.56 | 91.31 |

A separate run rotated four binaries through each position three times
after warmup. These medians are nanoseconds per iteration. The two-site
and nested benchmarks each execute two calls per iteration.

| Benchmark | PHP | Previous build | Shared fallback | Per-site fallback |
|---|---:|---:|---:|---:|
| `dynamic_calls.php stable` | 36.49 | 105.96 | 62.99 | 63.60 |
| `dynamic_calls.php case` | 35.03 | 100.29 | 67.13 | 67.99 |
| `dynamic_calls.php alternate` | 43.55 | 104.29 | 74.59 | 74.58 |
| `dynamic_call_sites.php` | 89.36 | 204.90 | 227.02 | 145.49 |
| `pending_call_slots.php` | 86.69 | 310.58 | 176.99 | 176.72 |

In separate samples of the nested benchmark, `find_function` and
`resolve_callable` accounted for 97 and 58 of 2,519 main-thread stack
tops in the preceding build. Neither appeared in 1,505 samples of the
new build. The outer call still reached `do_call`, which accounted for
140 samples. With JIT disabled the nested benchmark fell from 364.11 to
224.51 ns. The three interpreter-only `wide_calls.php` modes took 2.0%
to 3.1% longer. JIT times for those modes changed by less than 1%.

Across nine framework workloads, the seven-run JIT geometric mean was
0.10% higher than the immediately preceding build. Five interpreter runs
measured a 0.48% reduction. The targeted microbenchmark gains had little
effect on this workload mix. Compared separately with `2cbff996`, the
JIT geometric mean fell 11.89%, with Twig down 39.95% and Laravel
Collections down 19.60%. Execution still took 3.65 times the PHP
8.5.14-dev geometric mean. All framework checksums matched.

Separate main-thread samples put destruction of `Zval` at the top of
143 of 3,052 Twig stacks, 142 of 3,052 Laravel Collections stacks and
114 of 3,032 CommonMark stacks. Twig also recorded 107 stack tops in
`gen_resume_inner`, Laravel 137 in `try_direct_fused_fcall` and
CommonMark 99 in `do_call`. Inclusive counts for generator resumption
include the PHP work performed by the generator itself.

### Positional arguments and loop interrupt checks

The compiler records the length of a contiguous sequence of up to eight
positional sends from local variables and literals at dynamic call sites.
Each function caches how many leading parameters accept values. A call
can populate fresh frame slots once the arguments pass both checks.
Undefined variables and references still go through the regular handlers.
On ARM64 macOS, a cached global function with an eligible leaf body can
also use the existing compiled calling convention directly.

The first native implementation ran the same arithmetic in 75.70 ns per
iteration in a counted loop and 35.13 ns in a loop with an explicit
break. A fused comparison jumping backwards skipped the interrupt check.
Once the remaining budget was too small for the call, the loop stayed
on the slow path. The JIT now checks the budget when taking the backward
branch. Ten rotating runs of one million iterations each gave medians of
34.54 and 35.31 ns respectively. A separate one-second timeout probe
previously reached hard termination after 3.04 seconds with exit code
124. It now reports the timeout after 1.03 seconds with exit code 255.
Both runtimes reported the call site in the last run. An earlier PHP
run reported the callee instead.

The following medians are nanoseconds per iteration with `-n`. After
warmup, each of four binaries ran in each position three times. The
positional build includes the argument changes alone. The final build
also includes the native call and interrupt changes. The two-site and
pending-call benchmarks each execute two calls per iteration.

| Benchmark | PHP 8.5.14-dev | Previous | Positional | Final |
|---|---:|---:|---:|---:|
| `dynamic_calls.php stable` | 37.20 | 63.54 | 58.00 | 28.16 |
| `dynamic_calls.php case` | 34.84 | 68.00 | 60.21 | 30.92 |
| `dynamic_calls.php alternate` | 43.69 | 74.86 | 63.62 | 34.56 |
| `dynamic_call_sites.php` | 91.05 | 144.45 | 127.47 | 63.25 |
| `pending_call_slots.php` | 83.77 | 177.59 | 172.25 | 171.49 |
| `positional_calls.php direct` | 21.47 | 12.75 | 12.75 | 13.01 |
| `positional_calls.php dynamic` | 40.28 | 94.74 | 85.60 | 44.67 |
| `positional_calls.php closure` | 24.29 | 146.42 | 136.64 | 46.78 |
| `positional_calls.php constructor` | 37.51 | 220.09 | 219.43 | 168.35 |

Separate two-second samples of alternating targets put
`helper_fast_do_fcall` and `helper_send_val` at the top of 211 and 104
of 1,529 main-thread stacks in the positional build. The final build
spent 374 of 1,517 samples in `cached_dynamic_function` and 328 in
`try_call_fast_abi_fused`. In nine-run comparisons, the three
`wide_calls.php` modes took 6.57% to 8.66% less time in the interpreter.
With JIT enabled, nested calls took 0.20% less time, method calls took
2.96% more and static calls took 2.70% more.

For argument unpacking, the same parameter check lets the VM copy list
entries directly into the pending call under one array borrow. This
avoids a key snapshot and a second buffer of prepared arguments for a
local list. The general path resolves saved keys after array separation
so a deleted bucket cannot be mistaken for a live argument. A temporary
array preserves existing aliases until each parameter mode is known.

A separate 12-run rotation measured the following medians in nanoseconds
per eight-argument call. The intermediate build includes the interrupt
fix and native call changes. Only the final build changes unpacking.

| Benchmark | PHP 8.5.14-dev | Previous | Intermediate | Final |
|---|---:|---:|---:|---:|
| `unpack_calls.php list` | 37.65 | 208.79 | 208.49 | 75.84 |
| `unpack_calls.php temporary` | 59.84 | 509.68 | 509.94 | 281.46 |

Four execution modes matched the reference across 330 positional call
combinations and another 324 unpacking combinations. The latter varied
the reference parameter, array shape, key types and aliasing.

Across the nine framework workloads, the seven-run JIT geometric mean
fell 0.64% from the preceding build. Five interpreter runs measured a
0.91% reduction. A separate seven-run JIT comparison against `2cbff996`
measured a 12.02% reduction, including 39.83% for Twig and 19.87% for
Laravel Collections. The geometric mean remained 3.65 times the PHP
execution time. All checksums matched.

### Assignment expressions and shared temporaries

Sampling showed that all nine framework workloads still spent time
entering the general VM dispatcher from compiled code. To identify the
instructions, a separate ARM64 macOS build counted entries to
`helper_exec_op` by opcode, operand kinds and the following opcode. One
default run of each workload produced 4,962,807 entries in total.
Assignments accounted for 573,482 entries. Of these, 303,832 moved a
temporary into a local and produced an expression result. Another
198,546 used the same operands with no result.

The two native frame types now share an assignment emitter. It checks
the result slot before touching the source or the previous local value.
A source temporary can become the expression result if both operands
use the same slot. The local then receives a copy. A shared array can
lose one owner during assignment, `FREE` or `COUNT` without releasing its
contents. The last owner still requires VM handling. The full-frame
compiler also skips `OpData` after its parent has consumed the operand.

Seven alternating runs of the uninstrumented builds with `-n` reduced
JIT geometric mean time across the nine frameworks by 2.10% from the
preceding build. WordPress fell from 60.18 to 58.25 ms, Symfony YAML
from 281.74 to 273.38 ms and Twig from 85.45 to 83.22 ms. Across five
interpreter runs, geometric mean time rose 0.01%. A separate seven-run
JIT comparison against `2cbff996` measured a 13.31% reduction overall,
42.04% for Twig and 20.98% for Laravel Collections. The geometric mean
remained 3.65 times the PHP 8.5.14-dev execution time. All checksums
matched.

Paired four-second profiles put `dispatch_cold` at the top of 36 of
3,138 WordPress main-thread stacks before the change and 15 of 3,050
afterwards. In Laravel Collections the counts were 42 of 3,342 and 28
of 3,345. CommonMark changed little, from 81 of 3,338 to 83 of 3,339.

Repeating the opcode count with the same workloads and instrumentation
gave 4,156,866 dispatcher entries, down 16.24%. Assignment entries fell
from 573,482 to 173,736, `Free` from 163,856 to 5,869, `OpData` from
149,886 to zero and `Count` from 98,402 to 16. WordPress had 50.60%
fewer entries and Laravel Collections had 32.94% fewer. The largest
remaining category was `SendVarEx` with 409,177 entries. These counts
measure the number of transitions. Timing runs used separate builds.

A single warmup call did not reach the function compilation threshold.
The final `assignment_values.php` benchmark warms up with 40 calls of
20 iterations each, then measures 250,000 iterations. The table gives
medians in nanoseconds per iteration over 12 runs rotating the three
uninstrumented binaries. The string case took 1.39% longer.

| Mode | PHP 8.5.14-dev | Previous | Current |
|---|---:|---:|---:|
| `string` | 8.51 | 30.24 | 30.66 |
| `array` | 9.07 | 49.84 | 33.77 |
| `overwrite` | 8.51 | 19.90 | 12.19 |
| `count` | 6.19 | 21.74 | 11.04 |
| `static` | 2.75 | 83.07 | 77.20 |

### Passing elements and referenced locals as arguments

Source locations recorded at `helper_exec_op` showed 20,789 attempts
to build a writable path at Symfony YAML's `Inline.php:297`. The code
read a byte for `in_array`. The generated PHP parser also passed elements
from declared properties to functions by value. Both cases can check
the resolved parameter and read the element before constructing any
writable path. A failed check leaves the key available for the VM.

The first implementation reduced the work in individual sends but
increased the time to forward a referenced local by value from 71.20 to
81.85 ns. A four-second sample showed `try_fast_do_fcall_user` and frame
management on this path. The frameless call helper now checks all inputs
before copying the values of referenced locals. A callee that needs type
coercion can restart without modifying those locals.

The table shows medians in nanoseconds per iteration with `-n` on ARM64
macOS. Each mode of `tests/bench/argument_paths.php` checks the result,
warms up with 40 calls of 20 iterations, then times 200,000 iterations.
The three binaries rotated for 12 measured runs after one warmup run.
The previous column uses the build with shared assignment temporaries.

| Mode | PHP 8.5.14-dev | Previous | Current |
|---|---:|---:|---:|
| `property` | 15.27 | 127.49 | 44.97 |
| `this` | 15.28 | 128.28 | 45.11 |
| `array` | 14.51 | 82.47 | 40.07 |
| `constant` | 13.53 | 83.07 | 38.53 |
| `value` | 12.77 | 70.85 | 14.92 |
| `reference` | 13.52 | 172.56 | 153.89 |
| `typed` | 14.40 | 196.95 | 156.83 |
| `string` | 19.45 | 82.59 | 43.30 |

Across nine frameworks, seven alternating runs reduced JIT geometric
mean time by 1.21% from the preceding build. Symfony YAML fell from
267.81 to 251.61 ms and PHP Parser from 101.31 to 96.07 ms. Laravel
Collections, WordPress, Twig and Symfony Routing rose by 0.09% to 0.66%.
Five interpreter runs measured a 0.82% reduction overall. A separate
seven-run JIT comparison against `2cbff996` measured a 14.44% reduction,
including 41.58% for Twig, 21.08% for Laravel Collections and 17.24% for
Symfony YAML. The geometric mean remained 3.55 times PHP's execution
time. All framework checksums matched.

Paired four-second samples found `op_send` in 156 of 3,039 main-thread
stacks for PHP Parser before the change and 7 of 3,038 afterwards.
Symfony YAML went from 108 of 3,059 to 40 of 3,052. A separate instrumented
build counted 3,169,670 entries to `helper_exec_op` across the nine default
workloads, down 23.75% from 4,156,866. PHP Parser had 46.00% fewer entries
and Symfony YAML had 34.88% fewer. Entries for `SendVarEx` fell from
409,177 to 108,766 and `RecvInit` from 268,825 to 52,984.

The most frequent remaining fallback was `FetchDimR`. Of its 201,048
entries, 148,735 read a string using a referenced integer offset.
Symfony YAML's `lexInlineQuotedString` accounted for 77,385 of those at
`Parser.php:1264` and `Parser.php:1284`.

### String offsets and computed array indices

The interpreter, ARM64 helpers and positional argument path now share
`DimensionRead`. It reads a string at a signed integer offset or queries
an array with an integer or string key. The lookup can borrow the current
value of a referenced key or container. Conversions, user handlers and
warnings still require the VM. Missing offsets use the semantics of the
requesting opcode.

The first build made `count($rows[$i & 1])` 19.46% slower and overwriting
a local with `$rows[$i & 1]` 16.70% slower. Both loops computed integer
keys in temporary slots and called the general dimension helper. The
ARM64 packed array path now checks these keys directly. It clears the
key after a successful lookup unless the result occupies the same slot.
A failed check preserves the key for the helper.

The table gives median nanoseconds per iteration on ARM64 macOS with
`-n`. The three binaries rotated for 12 measured runs after one warmup
run. The previous build includes the argument changes above.
`tests/bench/referenced_offsets.php` runs 40 warmup calls of 20 iterations
each, then checks the sum for 200,000 timed iterations. The final two
rows use 250,000 iterations of `tests/bench/assignment_values.php`.

| Benchmark and mode | PHP 8.5.14-dev | Previous | Current |
|---|---:|---:|---:|
| Referenced integer index | 12.80 | 26.86 | 16.43 |
| Referenced string and index | 12.28 | 27.10 | 16.63 |
| String property | 13.47 | 26.56 | 19.40 |
| Referenced array | 12.55 | 26.25 | 16.52 |
| Referenced array key | 12.57 | 29.40 | 17.06 |
| String `isset` | 5.37 | 19.12 | 9.35 |
| String `empty` | 5.21 | 19.22 | 8.46 |
| Missing byte with `??` | 6.22 | 20.47 | 9.19 |
| Array overwrite | 8.71 | 12.36 | 4.86 |
| Array count | 6.29 | 11.25 | 4.08 |

Seven alternating runs across nine frameworks measured a 0.80% reduction
in JIT geometric mean time from the previous build. Symfony YAML fell
3.22% and PHP Parser rose 1.50%. Five interpreter runs measured a 0.34%
reduction overall. A separate seven-run JIT comparison against `2cbff996`
measured a 14.92% reduction overall, 41.42% for Twig, 21.90% for Laravel
Collections and 19.00% for Symfony YAML. The geometric mean remained
3.56 times the PHP execution time. All framework checksums matched.

A further 15 alternating runs measured a 3.09% reduction for Symfony
YAML and a 1.03% increase for PHP Parser. In a second set of 21 rotating
microbenchmark runs, array count took 4.04 ns and overwrite took 4.79 ns.
The list argument unpacking benchmark took 2.30% longer than in the
previous build.

The separate instrumented build recorded 2,870,168 entries to
`helper_exec_op`, down 9.45% from 3,169,670 for one default run of each
framework. `FetchDimR` went from 201,048 entries to zero, `FetchDimIs`
from 15,576 to two and `IssetIsEmptyDimObj` from 81,641 to 4,839.
These counts exclude calls handled entirely by the dimension helper.
PHP Parser still entered that helper 730,615 times, including 669,368
ordinary reads of temporary arrays with integer keys. Four sites in
`ParserAbstract.php` at lines 328, 347, 349 and 350 accounted for
208,447 of those reads.

A differential probe compared ordinary reads, quiet reads, `isset`
and `empty` through properties, locals and functions returning references.
All 1,320 cases matched PHP when the diagnostic handler only logged the
message. With a handler that changed both the key and container, 44
cases differed from PHP in both builds. Changing only the key reproduced
12 of those differences and changing only the container reproduced 32.

## Warm framework comparisons and property array reads

The traditional CLI comparison measures a single loop in each new process.
Use `--warm` to repeat the same loop in that process, verify the two
checksums and report the second time. This removes much of the first
loop's compilation and setup cost. It does not guarantee that every
function has been compiled. Compare matching protocols only.

On ARM64 macOS, `--matrix` adds PHP CLI OPcache without JIT and with
tracing JIT, plus php-rs with Tier 2 enabled. The runner verifies OPcache
and JIT activation, fails if a requested corpus is absent and uses nine
measured runs by default. Each workload must match PHP with `-n` during
warmup and every trial. `--trials` records each loop time, process wall
time, peak RSS, checksum, command, median and median absolute deviation.
The wall time includes both loops in warm mode. Use a separate profiling
build for [VM event counts](jit.md#vm-event-counts).

```sh
run_dir=$(mktemp -d)
python3 -I tests/bench/frameworks.py --matrix --warm -r 9 \
  --baseline /path/to/saved/php-rs --trials "$run_dir/trials.json"
target/release/php-rs -n tests/bench/property_index.php direct
target/release/php-rs -n tests/bench/property_index.php getter
PHPRS_PROPERTY_INDEX=0 target/release/php-rs -n tests/bench/property_index.php direct
python3 -I tests/bench/fpm.py --reference-fpm /path/to/reference/php-fpm
```

The FPM comparison uses a separate Unix socket and static pool for each
mode, four workers, four clients and 1,000 measured requests by default.
Use `--script` for a deterministic PHP entry point. Each response body
must match the reference CLI, including the first request and warmup.
The default catalog fixture also checks that function statics start fresh.
The output separates first-request latency, startup through the first
response, throughput and warm latency percentiles. Summed RSS is a
post-run sample of the master and its direct children. It can count shared
pages more than once.

The diagnostic probe `tests/bench/dimension_diagnostics.php` takes
`log`, `key`, `container` or `both`. Compare its 1,320 output lines
per mode against PHP and a saved php-rs build. The first comparison
against `ffb17c7d` reproduced 0, 12, 32 and 44 differences from PHP
respectively, with identical old and new output in default, Tier 2,
interpreter and unfused configurations.

### First measurement

On ARM64 macOS the property read optimization was compared with
`ffb17c7d` using the pinned PHP 8.5.14-dev CLI and nine alternating
warm trials. The table gives geometric means of the nine per-workload
median time ratios. All checksums matched. The worker code index was
added after this comparison.

| php-rs mode | Relative to the saved build | PHP -n | PHP OPcache | PHP tracing |
|---|---:|---:|---:|---:|
| Interpreter | 1.000 | 5.376 | 5.701 | 7.407 |
| Default JIT | 0.990 | 3.675 | 3.897 | 5.064 |
| Tier 2 enabled | 0.996 | 4.508 | 4.781 | 6.212 |

PHP Parser showed the clearest default JIT improvement, from 84.68 ms
to 77.08 ms. Median absolute deviations were 0.75 and 1.11 ms.
Symfony ExpressionLanguage and String went from 30.12 to 30.47 ms.
These timings describe the measured loops. They do not establish an
end-to-end application speedup.

### Final release and controls

After adding the worker code index, nine alternating warm runs against
the same baseline measured 1.33% less default JIT time across the nine
frameworks, or 3.653 times PHP with `-n`. PHP Parser fell from 83.24 to
74.85 ms. Symfony ExpressionLanguage and String rose from 29.62 to
30.08 ms. A separate 15-run comparison toggling only
`PHPRS_PROPERTY_INDEX` in the same executable measured 9.47% less time
for PHP Parser and 0.14% more time for ExpressionLanguage and String.

A separate `vm-profile` build ran PHP Parser with the default loop count.
Toggling property fusion reduced dimension helper entries from 730,615 to
221,723. Temporary arrays with integer keys accounted for the full
difference. Rust strong handle drops fell by the same 508,892 events.
Frame construction remained at 132,168 and general branching dispatch
remained at 231,838. Both runs produced the checksum `4:140004`.

The following medians measure one million reads in milliseconds after
160 warmup calls. Eight configurations rotated through each position
twice. Both workloads returned 14,000,000 in every run.

| Access | PHP -n | OPcache | Tracing | Saved php-rs | Default JIT | Fusion disabled | Tier 2 | Tier 2 disabled fusion |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Direct property | 7.037 | 5.391 | 1.059 | 15.707 | 3.540 | 15.657 | 17.645 | 29.628 |
| Through a getter | 13.669 | 13.971 | 4.102 | 15.674 | 3.851 | 15.673 | 92.064 | 92.271 |

The getter optimization applies to the ARM64 frame compiler. Cranelift
lowers the direct read and keeps the original call path for the getter.

### FPM catalog fixture

Nine local runs with four static workers, four clients and 1,000 measured
requests per pool produced identical bodies in all three modes. The
reference FPM was built from the pinned PHP revision. Each cell is the
median of the corresponding statistic across runs.

| Mode | Requests/s | First request ms | Warm P95 ms | Warm P99 ms | Summed RSS KiB |
|---|---:|---:|---:|---:|---:|
| PHP OPcache | 18,664 | 0.631 | 0.279 | 0.327 | 50,848 |
| PHP tracing | 18,961 | 1.024 | 0.279 | 0.332 | 52,704 |
| php-rs | 11,246 | 2.185 | 0.422 | 0.481 | 33,712 |

A separate control alternated ten pairs of php-rs pools with 2,000
measured requests each. With `PHPRS_REUSE_CODE=0` and `1` respectively,
median throughput was 10,195 and 10,213 requests/s. Median summed RSS
was 39,120 and 33,768 KiB. The throughput difference was too small to
establish a speedup. These measurements include the local FastCGI
client and describe only the catalog fixture.

## Interpreter dispatch with accelerators disabled

Use the pinned PHP 8.5.14-dev CLI and a release build of php-rs. The
following comparison used ARM64 macOS and the default workload sizes.
Each process ran one measured loop. After one discarded warmup per binary,
the runner alternated order for nine trials. All checksums matched PHP.

```sh
python3 -I tests/bench/frameworks.py --interpreter-only -r 9 \
  --baseline /path/to/php-rs-001b55ea --trials trials.json
```

The table shows median script timings in milliseconds. The main frame now
uses the same interpreter loop as user functions when JIT is off. Numeric
branches can consume the comparison directly. Array iteration, temporary
length queries and plain property writes stay in that loop when they can
complete without a conversion, diagnostic or destructor.

| Workload | PHP | php-rs at `001b55ea` | php-rs after |
|---|---:|---:|---:|
| CommonMark | 33.64 | 177.56 | 174.41 |
| Doctrine DBAL SQLite | 15.20 | 31.55 | 30.93 |
| Laravel Collections | 8.30 | 45.71 | 44.18 |
| PHP Parser | 25.69 | 151.89 | 144.87 |
| Symfony ExpressionLanguage and String | 13.24 | 53.61 | 52.64 |
| Symfony Routing and HTTP | 9.09 | 41.61 | 40.75 |
| Symfony YAML | 71.30 | 353.30 | 343.24 |
| Twig | 20.28 | 120.25 | 119.21 |
| WordPress HTML and hooks | 19.75 | 131.17 | 116.21 |

Across nine workloads the geometric mean of the median elapsed time
ratios was 0.9654 to the saved build and 4.610 to PHP. Using the entire
child process wall time, including startup and file loading, the ratios
were 0.9741 and 2.016 respectively. The geometric mean peak RSS ratio to
PHP was 1.352. No framework ran faster than PHP.

Separate measurements rotated three executables for nine trials after
warmup. Median nanoseconds per iteration for `prop_write.php` went from
28.06 to 12.27, `array_access.php` from 45.03 to 23.51 and
`foreach_loop.php` from 26.41 to 15.04. With integer batching disabled,
`empty_loop.php` went from 0.08 to 5.46 and `arith_loop.php` from 0.22
to 15.09. PHP took 1.88 and 2.58 respectively. The previous two loop
timings included the algebraic shortcut even with `--no-jit`.

With `--warm` and the same nine-trial protocol, the second loop took
3.22% less time than the saved build and 5.025 times as long as PHP by
geometric mean. All checksums matched. The separate 19-case
`run.py --interpreter-only -r 9` comparison measured 6.044 times PHP's
time. Static property writes took 95.32 ns against 3.52 ns in PHP.
Creating and collecting pairs of cyclic objects took 1,229.60 ns per
pair against 62.57 ns.

Separate four-second samples of the plain interpreter put `run_ops_fast`
at the top of 1,323 of 3,311 main-thread stacks for WordPress, 940 of
3,331 for PHP Parser and 954 of 3,336 for Symfony YAML. The loop includes
inlined handlers, so these counts do not isolate the cost of dispatch.
The three profiles used 7,000, 100 and 7,000 iterations respectively.

### Static properties and frame storage

The next build reuses a resolved static property offset at literal access
sites. Each hit checks the active class and visibility scope and reads the
current request's cell. Reference writes, type conversions, trait diagnostics
and overwrites that could run a destructor still use the general handler.
The compiler also drops slots for discarded results that no longer occur
in any operand. Only generators need the temporary definition index used
during forced close.

For a storage check, compare the `slots=` lines from `--opcodes` on all nine
framework scripts and the WordPress `wp-includes` files `formatting.php`,
`functions.php`, `plugin.php`, `blocks.php`, `post.php` and `class-wp-hook.php`.
Of 623 op arrays, 241 shrank and none grew. Total slots fell from 10,792 to
10,055. This counts each declaration once, regardless of invocation count.

Using the previous interpreter build as the baseline, with batching off in
both builds, the nine-trial comparison measured the following medians in
nanoseconds per iteration.

| Workload | PHP | Before | After |
|---|---:|---:|---:|
| Static property write | 3.52 | 95.19 | 12.49 |
| Function with a local write | 15.29 | 60.60 | 59.65 |
| Two-argument function | 12.30 | 54.31 | 54.52 |

All framework checksums matched. The geometric mean change in script time
was −0.20% for the first loop and −0.02% for the warm loop. These small
differences do not establish a framework speedup. The new build took 4.630
times PHP's time in the first loop and 5.012 times in the warm loop. The
first-loop process wall time ratio was 2.013 and the peak RSS ratio was
1.344. The 19 microbenchmarks took 5.432 times PHP's time by geometric
mean. PHP remained faster on every workload.
