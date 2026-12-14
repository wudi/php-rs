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

### Short-circuit expressions and direct property paths

A separate instrumented build of `2e98cda5` counted entries to the inner
interpreter loop and transfers to `dispatch_cold`. Subtracting a one-iteration
run from a longer run (four iterations for PHP Parser, fourteen for the
other workloads) removes most startup work. Across the nine frameworks,
giving each equal weight, 26.05% of entries reached the general handler.
`Bool`, `JmpZEx` and `JmpNzEx` alone accounted for 6.09% of all entries.
These are frequency measurements. The timing builds had no instrumentation.

The interpreter now converts plain values and evaluates short-circuit
jumps in the inner loop. NAN and temporary containers still take the
general path for diagnostics and destruction. For a direct property
argument, it checks the active declaration and parameter mode before
copying a value. A write through an array property can replace an existing
packed scalar in place when the array has a unique owner. The interpreter
also uses the existing class constant lookup for lexical names.

Those changes reduced the share of entries reaching the general handler
to 16.87% in a second diagnostic build. A 21-trial control also exposed
a 3.60% increase in time for the two-argument function. The final build
avoids rechecking a leading sequence of supplied, untyped positional
arguments after the caller has validated and copied them. It stops at
a typed parameter, a missing argument or any other instruction. The
interpreter copies literal defaults into empty slots and keeps deferred
expressions on the ordinary evaluation path.

Median milliseconds from nine trials on ARM64 macOS with
`frameworks.py --interpreter-only -r 9 --baseline /path/to/php-rs-2e98cda5`
and the pinned PHP CLI follow. Both php-rs builds visited individual loop
iterations. All first and second loop checksums matched the reference.

| Workload | PHP | php-rs at `2e98cda5` | php-rs after |
|---|---:|---:|---:|
| CommonMark | 33.02 | 171.57 | 166.94 |
| Doctrine DBAL SQLite | 14.98 | 30.87 | 30.13 |
| Laravel Collections | 8.35 | 44.33 | 42.24 |
| PHP Parser | 24.81 | 141.93 | 127.77 |
| Symfony ExpressionLanguage and String | 13.12 | 50.96 | 49.56 |
| Symfony Routing and HTTP | 9.03 | 39.69 | 38.40 |
| Symfony YAML | 70.10 | 339.95 | 303.24 |
| Twig | 20.16 | 120.79 | 108.14 |
| WordPress HTML and hooks | 19.66 | 115.40 | 98.00 |

The geometric mean of first-loop times fell 7.01% relative to the saved
build. The new build took 4.290 times PHP's time. Including startup and
file loading, wall time fell 5.07% and was 1.912 times PHP's wall time.
Peak RSS was 1.339 times PHP's. With `--warm`, second-loop time fell
7.22% and was 4.611 times PHP's. The separate 19-case interpreter suite
measured 4.929 times PHP's time. PHP remained faster in all 19 cases.

A separate comparison rotated the three executables over 21 trials after
one discarded warmup. The table gives medians in nanoseconds per iteration.
The two `interpreter_paths.php` modes check the result outside the timer.

| Script and argument | PHP | Before | After |
|---|---:|---:|---:|
| `func_call.php` | 12.28 | 54.37 | 52.82 |
| `frame_local_write.php` | 15.03 | 59.06 | 57.98 |
| `dispatch_regions.php send` | 28.65 | 143.03 | 142.98 |
| `interpreter_paths.php send` | 12.79 | 132.13 | 82.15 |
| `method_call.php` | 10.53 | 25.76 | 26.16 |
| `dispatch_regions.php branch` | 14.03 | 127.04 | 120.89 |
| `interpreter_paths.php branch` | 8.62 | 51.61 | 22.18 |
| `prop_dimension_write.php` | 9.77 | 117.21 | 21.23 |

The simple function and local-write controls recovered the time lost in
the intermediate build. The array-element send control was essentially
unchanged. The method-call control took 1.56% longer than the saved build.

### Array iteration and immediate assignments

The interpreter can reuse allocated iterator storage for a by-value array
loop. The snapshot still owns the array until the loop exits. Replacing
a shared array leaves its elements alive. For objects, a direct overwrite
also requires an existing GC root entry, so releasing the old handle cannot
schedule collection. References and last owners still use the ordinary
assignment and cleanup handlers.

Arithmetic, property reads and foreach keys can move a temporary directly
to the local that consumes it. A property write now borrows the receiver
and checks its class, scope, slot and accepted types before taking an
OP_DATA temporary. A miss leaves the input available for conversion or
diagnostics. Integer bit tests can pass their result to a boolean operation
or a forward branch. Loop backedges retain interrupt polling.

The following local comparison used the release build from the preceding
section as its baseline. The table gives median nanoseconds per iteration
over 21 trials after a discarded warmup, rotating PHP and both php-rs
executables. The new foreach benchmark checks the key sum and final value
after timing. Its short mode runs 100,000 passes over five rows.

| Script and argument | PHP | Before | After |
|---|---:|---:|---:|
| `foreach_values.php array` | 7.89 | 23.43 | 13.62 |
| `foreach_values.php object` | 7.85 | 23.68 | 13.84 |
| `foreach_values.php short` | 8.58 | 35.63 | 18.42 |
| `foreach_loop.php` | 3.16 | 15.10 | 12.76 |
| `temporary_property_write.php` | 4.46 | 22.64 | 13.70 |
| `prop_write.php` | 3.64 | 12.42 | 10.75 |
| `prop_access.php` | 3.69 | 15.09 | 12.66 |
| `func_call.php` | 12.39 | 53.62 | 53.36 |
| `method_call.php` | 10.57 | 26.42 | 24.67 |
| `arith_loop.php` | 2.59 | 15.09 | 8.95 |
| `interpreter_paths.php branch` | 8.81 | 22.25 | 21.66 |

The intermediate build took 4.50% longer for short-circuit conditions
and 1.73% longer for simple property writes. Passing bit tests directly
to condition handlers and splitting the receiver and temporary borrows
brought both below the previous build's medians. The function call
difference was small, with 12 of 21 trials faster.

In nine trials with `frameworks.py --interpreter-only`, the geometric
mean of first-loop times fell 0.72% from the preceding build. WordPress
improved 7.10%, Symfony ExpressionLanguage and String improved 2.00%,
and Laravel improved 1.59%. The other six took 0.24% to 2.00% longer.
The new build took 4.291 times PHP's first-loop time, 1.901 times its
wall time and 1.353 times its peak RSS.

The 19-case run with `run.py --interpreter-only -r 9` measured 4.452
times PHP's time. PHP was faster in every case. The largest ratios
were cyclic garbage collection (19.8), dynamic property writes (11.4)
and array writes (7.5).

With `--warm`, the second loop took 0.97% less time than the preceding
build and 4.582 times PHP's time. A separate nine-trial comparison against
the saved `2e98cda5` executable measured the cumulative effect of both
sets of changes. All nine workloads improved, ranging from 1.17% for
Doctrine to 20.51% for WordPress. The geometric mean of first-loop times
fell 7.42% and wall time fell 5.35%. First-loop time was 4.273 times PHP's.
All framework checksums matched in each comparison.

To separate cycle collection from the rest of `gc_cycles.php`, a local
probe measured the change in `gc_status()['collector_time']` across the
timed loop, including the final collection. Both runtimes reported 20
collections and 40,000 collected objects. Median total and collector
times per pair over nine trials were 1,235.60 and 895.74 ns for php-rs,
and 62.42 and 30.78 ns for PHP. The collector interval includes freeing
objects. Changing the second assignment to `$right->next = null` left
no cycles and reduced the total to 277.40 ns for php-rs and 39.63 ns
for PHP. Removing both property assignments reduced it to 170.90 ns
and 29.39 ns respectively.

### Scalar writes and cycle collection

For an existing packed element or string key, the interpreter can replace
a scalar in a uniquely owned table. It converts numeric array keys first.
Dynamic properties use the original string name and require an existing
bucket with no conflicting declaration or special handler. Aliases to
elements, missing keys, array separation and payload destruction still
use the general handlers. Integer writes into temporary arrays retain
the array on the stack during separation and bucket assignment.

The collector reuses traversal stacks and edge storage across roots.
It records each object's release position as it walks the graph and
uses the existing nodes to address held values. This removes the sort
and three auxiliary hash tables. Multiple edges into the same child
delay nested destruction until the last reference is released. Freed
root slots are reused in last-in, first-out order. When no WeakMap
is registered, the collector skips weak edge enumeration.

The SPL identity functions read an object handle from the argument slot
without creating a temporary object owner. The hash places that handle
in its first sixteen hexadecimal digits, with zeroes in the second half.

In a differential probe, three objects formed a ring. Each object could
also point to any of the three objects or leave its second property
empty. Reusing the freed handles matched PHP in all 64 combinations
with array elements and all 64 with local variables. The previous
build differed in 51 and 46 combinations respectively. Separate tests
filled the root buffer to its threshold and reused two freed slots.
Both runtimes retained 10,000 live roots without triggering a collection.

The following comparison rotated the three executables for 21 trials
after one discarded warmup. The baseline was the previous section's
release build. Times are median nanoseconds per iteration. The first
seven workloads improved in all 21 trials.

| Script | PHP | Before | After |
|---|---:|---:|---:|
| `gc_cycles.php` | 60.99 | 1,211.10 | 632.30 |
| `array_gc_cycles.php` | 39.94 | 833.05 | 601.80 |
| `array_write.php` | 3.01 | 22.53 | 12.55 |
| `temporary_array_write.php` | 27.83 | 192.27 | 105.86 |
| `reference_array_write.php` | 3.26 | 18.83 | 12.79 |
| `associative_write.php` | 6.01 | 28.43 | 17.30 |
| `dynamic_prop_write.php` | 5.01 | 56.48 | 16.58 |
| `prop_write.php` | 3.62 | 10.69 | 10.74 |
| `temporary_property_write.php` | 4.42 | 13.61 | 13.59 |
| `arith_loop.php` | 2.58 | 8.90 | 8.88 |
| `foreach_loop.php` | 3.15 | 12.86 | 12.85 |
| `func_call.php` | 12.28 | 53.12 | 52.73 |
| `method_call.php` | 10.55 | 24.30 | 24.10 |

The separate nine-trial collector probe measured 297.42 ns in the
collector per object pair, down from 895.74 ns. PHP spent 30.17 ns
there. Both runtimes performed 20 collections in each cycle benchmark
and collected 40,000 objects or 20,000 arrays, respectively.

Across nine framework workloads with `--interpreter-only -r 9`, elapsed
time fell 1.21% from the preceding build. Eight workloads improved and
WordPress took 0.54% longer. The geometric means relative to PHP were
4.230 for first-loop time, 1.891 for wall time and 1.343 for peak RSS.

A second nine-trial comparison measured all changes since `2e98cda5`
against the saved release executable from that commit. All first-loop
checksums matched PHP. Median times in milliseconds follow.

| Workload | PHP | php-rs at `2e98cda5` | php-rs after |
|---|---:|---:|---:|
| CommonMark | 33.00 | 171.40 | 162.64 |
| Doctrine DBAL SQLite | 15.00 | 30.73 | 30.38 |
| Laravel Collections | 8.26 | 43.66 | 41.88 |
| PHP Parser | 24.83 | 142.44 | 124.63 |
| Symfony ExpressionLanguage and String | 12.97 | 50.62 | 48.12 |
| Symfony Routing and HTTP | 8.94 | 39.31 | 37.74 |
| Symfony YAML | 70.27 | 339.24 | 305.10 |
| Twig | 20.15 | 119.51 | 109.00 |
| WordPress HTML and hooks | 19.67 | 115.29 | 91.40 |

Relative to that commit, the geometric mean of first-loop time fell
8.11% and wall time fell 6.07%. The corresponding ratios to PHP were
4.231 and 1.881. The 19-case interpreter suite measured 3.713 times
PHP's time, with PHP faster in all 19 cases.

### Integer keys and string construction

The ordinary interpreter now reads integer offsets directly from arrays.
A missing key leaves both operands available for a warning. Writes to an
array property can move a temporary into an existing bucket after checking
visibility, ownership and the previous value. The request's property table
stores the declaration offset for a literal path, keyed by class and scope.
The interpreter checks the receiver and slot state again on each access.
A local or literal integer can replace a plain scalar at a packed array
offset directly. Shared arrays, references and holes still go through
the ordinary write handlers.

For string concatenation, integer digits can come directly from a stack
buffer. Only the result needs PHP string storage. Concatenation with an
empty string shares the other string, and single digit conversions reuse
the corresponding interned byte. Interpolation still evaluates expressions
in order and falls back to normal conversion for values that can run PHP
or raise a diagnostic. A soft memory limit trip returns control to the
ordinary event handler before the next assignment or jump.

Leaf methods share the same code for advancing the instruction pointer
and returning a result. Overwriting a scalar slot skips the work of
releasing an owned value. Other slots still release their previous owner.

The following medians are nanoseconds per iteration on ARM64 macOS.
The three executables rotated for 21 trials after a discarded warmup,
with the same settings as `--interpreter-only`. The previous section's
build supplied the baseline. All three string benchmarks check the final
value outside the timed loop. A separate run hashed every result of
`"x" . $i` for one million iterations and matched PHP's SHA-256 digest.

| Script and argument | PHP | Before | After |
|---|---:|---:|---:|
| `string_concat.php` | 23.57 | 105.79 | 20.97 |
| `integer_string.php` | 14.47 | 34.46 | 20.58 |
| `string_interpolation.php` | 29.27 | 135.63 | 48.85 |
| `property_dimension_values.php` | 12.04 | 216.92 | 36.22 |
| `prop_dimension_write.php` | 9.77 | 21.04 | 17.73 |
| `array_access.php` | 4.73 | 22.59 | 19.25 |
| `array_hash_access.php` | 7.26 | 22.93 | 22.58 |
| `func_call.php` | 12.30 | 52.80 | 53.78 |
| `argument_paths.php` this | 15.30 | 100.41 | 95.91 |
| `argument_paths.php` property | 15.32 | 99.57 | 95.43 |
| `dispatch_regions.php` send | 28.66 | 143.02 | 146.54 |
| `foreach_loop.php` | 3.15 | 12.62 | 12.86 |
| `method_call.php` | 10.53 | 24.06 | 25.07 |

A second run shuffled six workloads and four executables for 23 trials
after warmup. The fourth executable was an intermediate build without
the packed scalar write and method return changes. String concatenation
beat PHP in all 23 trials, with medians of 21.17 and 23.81 ns respectively.
The integer write to an array property fell from 21.07 to 17.80 ns
relative to the preceding section's build. The property getter
rose from 24.06 to 25.20 ns and the constant method workload rose
from 41.25 to 42.36 ns.

The 19-case interpreter suite measured a geometric mean of 3.363 times
PHP's time. Only `string_concat.php` was faster, at 20.99 ns versus
23.88 ns. The widest gap was cycle collection at 632.00 versus 62.15 ns.

Nine trials of `frameworks.py --interpreter-only` against the preceding
build reduced geometric mean script time by 3.83% and wall time by 2.71%.
All nine workloads improved, led by PHP Parser at 21.79%, WordPress at
2.93% and Twig at 1.87%. All checksums matched.

A separate nine-trial comparison against `2e98cda5` showed improvements
on all nine workloads. Script time fell 11.55% and wall time fell 8.39%.
The corresponding ratios to PHP were 4.069 and 1.845, with peak RSS
at 1.344 times PHP's. PHP was faster on every framework.

### Indexed cycle collection and pending calls

The collector assigns a dense index when it first encounters an object,
array or reference. Trial reference counts, colors and release positions
use that index throughout the pass. Weak handles still supply ownership.
Before destructors run, the registry releases every weak handle and
removes addresses that a callback could reuse.

For ordinary graphs the mark pass records the order of outgoing edges.
Later scans can reuse those indices until the graph can change. Weak maps,
native traces, lazy objects and separate dynamic property tables require a
fresh walk. A destructor invalidates the recorded edges before it runs.
Graphs with many duplicate edges fall back to traversal to bound memory.

Pending calls can now skip the same leading parameter receives as direct
calls. The first missing argument, reference parameter or type check ends
the prefix. The VM constructs ordinary frames directly in the frame stack
and releases stack slots without visiting the heap buffer pool.

The following medians use the preceding section's build as the baseline.
Each benchmark rotated three executables over 21 trials after warmup on
ARM64 macOS with all accelerators disabled. Times are ns per iteration.

| Script and argument | PHP | Before | After |
|---|---:|---:|---:|
| `gc_cycles.php` | 61.02 | 632.75 | 489.60 |
| `array_gc_cycles.php` | 39.41 | 595.45 | 447.85 |
| `func_call.php` | 12.28 | 53.86 | 53.11 |
| `method_call.php` | 10.54 | 25.02 | 24.49 |
| `nested_calls.php` | 115.07 | 541.89 | 523.83 |
| `pending_call_slots.php` | 82.73 | 153.34 | 150.10 |
| `argument_paths.php` property | 15.30 | 95.60 | 91.67 |
| `positional_calls.php` direct | 21.04 | 103.61 | 102.20 |

Both cycle benchmarks verify the number of collections and the number
of collected values after timing. Each run performed 20 collections and
reclaimed 40,000 objects or 20,000 arrays. In a separate 15-trial sample
using the change in `gc_status()['collector_time']`, time inside the
collector fell from 297.61 to 154.21 ns per object pair and from 315.24
to 164.63 ns per array. PHP spent 29.93 and 19.12 ns respectively.

Nine trials of `frameworks.py --interpreter-only` reduced geometric mean
script time by 1.06% and wall time by 0.68% versus the preceding build.
All nine script medians fell, with changes ranging from 0.04% for Symfony
YAML to 3.00% for WordPress. All checksums matched. The 19-case microbenchmarks
measured 3.307 times PHP's time, with only string concatenation faster.

A separate comparison against `2e98cda5` measured a 12.42% drop in script
time and a 9.13% drop in wall time across all nine frameworks. Script time,
wall time and peak RSS were 4.027, 1.827 and 1.338 times PHP's respectively.
PHP remained faster on every framework.

### Array literals, destructuring and string concatenation

A separate instrumented build counted entries into the ordinary interpreter
loop. Across nine equally weighted framework workloads, 13.62% of entries
reached the general opcode handler. Counts exclude startup by subtracting
a single iteration from a longer run. These counts measure frequency only.
All timings below use uninstrumented release builds.

A missing array key now takes one lookup and a direct insertion of its
value. Replacing a live key still transfers the old payload out of the
array borrow before releasing it. The interpreter can construct by-value
elements with implicit or constant integer and string keys directly in
the result slot. A failed append restores the input for the normal error
handler. Destructuring retains its array across reads and leaves missing
keys and reference binding to the regular handler.

The interpreter also handles an available `$this` and cached named call
setup in the dispatch loop when the pending call fits existing storage.
Cache misses retain namespace lookup and ordinary call initialization.

The following medians use 21 trials after warmup on ARM64 macOS. Each
trial rotates the order of the three interpreters with accelerators
disabled. The baseline is the preceding section's build. Times are ns
per iteration, including the loop and excluding the result check.

| `tests/bench/array_construction.php` mode | PHP | Before | After |
|---|---:|---:|---:|
| `packed` | 22.87 | 159.18 | 104.08 |
| `mixed` | 25.64 | 197.32 | 128.02 |
| `list` | 16.80 | 135.09 | 79.23 |

Concatenation now allocates the full result with its first span already
in place, then copies the suffix into the reserved space. Ordinary string
construction keeps its single-input allocator. In a separate 45-trial
comparison, `string_concat.php` fell from 20.98 to 19.72 ns per iteration.
PHP took 23.72 ns. Integer conversion and interpolation rose 1.00% and
0.95% respectively. A checksum of binary strings, repeated inputs,
integer bounds and one million concatenations matched PHP.

Across nine trials of `frameworks.py --interpreter-only`, seven of nine
script medians fell. Symfony Expression and String rose 0.02% and Twig
rose 0.12%. Geometric mean script time fell 1.46% and wall time fell
1.03%. All checksums matched. The 19 standard microbenchmarks measured
3.297 times PHP's time, with only string concatenation faster than PHP.

A separate nine-trial comparison against `2e98cda5` measured a 13.52%
drop in framework script time and a 9.93% drop in wall time. Script time,
wall time and peak RSS were 3.982, 1.811 and 1.330 times PHP's respectively.
PHP remained faster on every framework.

### Pending argument storage and builtin dispatch

For an ordinary positional user call, the first send can reserve the
callee's slots on the VM stack. Each later argument extends the live
prefix. The callee takes the same storage and initializes the remaining
locals. The heap pool still handles oversized reservations and stack
exhaustion. Generators and magic trampolines keep their existing argument
storage. Growing beyond the reservation moves the supplied arguments to
the heap and clears the old stack slots.

For a dynamic string call with intervening argument expressions, the
interpreter can prepare the call in the dispatch loop. It compares the
current name against the request's cached functions before evaluating
the arguments. Prepared builtin calls can also use the existing argument
checks directly on the pending call. An unsupported argument or a
diagnostic still enters the ordinary builtin handler.

The following medians are ns per iteration from 21 trials after warmup
on ARM64 macOS, rotating the three interpreters with accelerators disabled.
The baseline is the preceding section's build. Each mode of
`prepared_calls.php` checks its sum after timing.

| Script and argument | PHP | Before | After |
|---|---:|---:|---:|
| `prepared_calls.php` user | 16.60 | 85.69 | 77.06 |
| `prepared_calls.php` dynamic | 36.12 | 92.51 | 80.10 |
| `prepared_calls.php` builtin | 9.03 | 68.16 | 61.65 |
| `prepared_calls.php` nested | 23.25 | 86.25 | 77.68 |
| `pending_call_slots.php` | 84.37 | 149.38 | 142.03 |
| `nested_calls.php` | 115.14 | 520.92 | 511.06 |

A separate 45-trial run rotated through all six execution orders.
The dynamic mode of `prepared_calls.php` fell 12.02% and
`pending_call_slots.php` fell 5.79%. Three controls regressed.
Destructuring rose 3.48%, string concatenation rose 2.10% and method
calls rose 1.19%. Concatenation still took 20.17 ns against PHP's
23.73 ns.

Nine trials of `frameworks.py --interpreter-only` reduced geometric
mean script time by 1.43% and wall time by 0.96%. Peak RSS rose 0.22%.
All nine script medians fell, ranging from 0.33% for Laravel to 3.57%
for WordPress. All checksums matched. The standard 19 microbenchmarks
took 3.296 times PHP's time, with only string concatenation faster.

A separate nine-trial comparison against `2e98cda5` measured a 13.92%
drop in framework script time and a 10.06% drop in wall time. Script
time, wall time and peak RSS were 3.958, 1.813 and 1.333 times PHP's
respectively. PHP remained faster on all nine workloads.

### Array reads and strict comparisons

The interpreter borrows the instruction and literal slices for each frame.
The opcode now occupies the first byte of each 40-byte instruction on
ARM64 macOS. A successful dimension read can store its result directly
in the local that consumes it. A missing key still leaves the operands
available to the diagnostic handler. Strict comparisons can use the
identity of a shared array or resource. Distinct arrays still require
ordered, recursive comparison.

Median nanoseconds per iteration over 45 trials follow. The runs rotated
through all six orders of the pinned PHP CLI and the two php-rs release
builds, with accelerators disabled. The baseline includes the preceding
pending argument changes. Each identity iteration compares two handles
to one array and compares a float with an integer.

| Script and argument | PHP | Before | After |
|---|---:|---:|---:|
| `interpreter_paths.php identity` | 5.01 | 60.78 | 15.32 |
| `dimension_reads.php packed` | 5.33 | 20.54 | 17.84 |
| `dimension_reads.php hash` | 9.07 | 23.34 | 21.89 |
| `array_construction.php list` | 16.80 | 81.81 | 62.52 |
| `method_call.php` | 10.54 | 24.69 | 22.35 |
| `prop_access.php` | 3.69 | 12.33 | 12.33 |
| `pending_call_slots.php` | 83.97 | 140.53 | 142.72 |

Pending calls regressed 1.55%. Across nine frameworks, nine trials of
`frameworks.py --interpreter-only` measured a 0.72% drop in geometric mean
script time, a 0.52% drop in wall time and a 0.04% rise in peak RSS.
All checksums matched. The 19 standard microbenchmarks took 3.205 times
PHP's time. Only string concatenation was faster.

A separate nine-trial comparison against `2e98cda5` measured a 14.90%
drop in framework script time and a 10.90% drop in wall time. Script
time, wall time and peak RSS were 3.911, 1.792 and 1.334 times PHP's
respectively. PHP remained faster on all nine workloads.

### Backward jumps and integer arithmetic

Within an uninterrupted stretch of the dispatch loop, the first backward
jump checks the frame's control state. Every backward jump still checks
the timeout counter, pending heap work and asynchronous signals. The
interpreter visits each iteration. An earlier version checked the state
on every entry to this loop and cost 1.02% across nine frameworks.

An integer increment can update the existing value. Integer addition,
subtraction and multiplication now check for overflow before releasing
either operand. Overflow keeps the existing conversion to double. The
interpreter can also grow a frame's pending call buffer at a resolved
call site and check for events immediately after the allocation.

The table shows median nanoseconds per iteration over 21 trials on ARM64
macOS with accelerators disabled. The baseline includes the preceding
array read and strict comparison changes. The eight-argument functions
each perform seven additions.

| Script and argument | PHP | Before | After |
|---|---:|---:|---:|
| `empty_loop.php` | 1.87 | 5.22 | 3.73 |
| `arith_loop.php` | 2.58 | 8.61 | 6.80 |
| `compound_integer.php local` | 2.33 | 8.14 | 5.54 |
| `compound_integer.php temporary` | 2.83 | 10.80 | 7.89 |
| `compound_integer.php mixed` | 4.51 | 14.37 | 14.26 |
| `positional_calls.php direct` | 21.08 | 102.31 | 80.02 |
| `positional_calls.php dynamic` | 39.62 | 101.93 | 79.80 |
| `positional_calls.php closure` | 23.87 | 101.41 | 80.19 |

A 45-trial check using all six execution orders measured a 4.48% drop
for nested calls and a 3.19% drop for pending calls. The two-argument
function took 0.36% longer. Across nine trials of the framework suite,
script time rose 0.02%, wall time fell 0.07% and peak RSS rose 0.46%.
Laravel Collections took 1.68% longer and CommonMark took 1.15% longer.
PHP Parser and Symfony YAML each took about 1% less time. All checksums
matched. The standard 19 microbenchmarks took 2.876 times PHP's time.

A separate nine-trial comparison against `2e98cda5` measured a 14.61%
drop in framework script time and a 10.62% drop in wall time. Script
time, wall time and peak RSS were 3.919, 1.790 and 1.341 times PHP's
respectively. PHP remained faster on all nine workloads.

A separate 12-trial run rotated PHP and both php-rs binaries through all
six orders. Across the same 19 scripts, geometric mean time fell 9.78%.
Seventeen medians fell. Temporary array writes rose 2.81% and the
two-argument function rose 0.85%. Only string concatenation beat PHP.

Four-second samples of 18,000 Laravel iterations and 5,000 CommonMark
iterations point to two areas for further work. Laravel spent about a
third of the samples in one `array_map` call chain, including user code
inside its callbacks. CommonMark reached `utf8_units` from both
`mb_check_encoding` and `mb_strlen`. These operations build a temporary
vector even when the caller needs only validity or length. Both call
chains also appeared in the preceding build. The samples alone cannot
explain the timing differences.

### Array callbacks and multibyte strings

Laravel Collections filters 200 orders per iteration. Its predicate takes
one argument, but the filter passes both the order and its key. The map
that follows invokes a callback once per group, with most of the work
inside the sum. Measuring just the cost of mapping a value misses the
extra argument in the filter.

A positional callback can put its arguments directly in a reserved
frame. A single extra null, boolean, integer or double occupies a slot
after the opcode slots. Argument inspection and backtraces still see it.
Other extra values retain their usual ownership and destruction order.
Nested calls can skip the same defined, untyped receives as ordinary
calls. Missing arguments, defaults, references and type checks still
use their normal handlers.

A UTF-8 check records success on the shared, non-interned string storage.
In-place writes clear the result and a separated copy starts unchecked.
The string header remains 32 bytes. Length queries can count continuation
bytes on known UTF-8, and valid UTF-8 slices with negative offsets can
walk backwards from the end. Malformed strings still use the decoder for
character boundaries and substitution. UTF-16 length and slicing also
use the decoder to handle surrogate pairs and incomplete input.

The table shows medians from 21 trials on ARM64 macOS with accelerators
disabled. The baseline includes the preceding backward jump and integer
changes. Times are nanoseconds per call for strings and per input row
for arrays. Sorting includes all comparisons for each 128-element array.

| Script and argument | PHP | Before | After |
|---|---:|---:|---:|
| `mb_utf8.php ascii` | 230.98 | 956.25 | 30.62 |
| `mb_utf8.php length` | 684.25 | 1438.12 | 554.38 |
| `mb_utf8.php checked` | 35.32 | 1422.00 | 46.12 |
| `mb_utf8.php validate` | 16.48 | 1444.62 | 28.00 |
| `mb_utf8.php invalid` | 192.03 | 1599.50 | 512.62 |
| `mb_utf8.php slice` | 1388.02 | 2871.00 | 799.25 |
| `array_map_callback.php single` | 15.93 | 94.95 | 81.88 |
| `array_map_callback.php pair` | 21.98 | 96.72 | 92.25 |
| `array_callbacks.php filter` | 21.10 | 121.29 | 101.14 |
| `array_callbacks.php extra` | 23.16 | 168.83 | 107.98 |
| `array_callbacks.php reduce` | 16.66 | 104.00 | 76.15 |
| `array_callbacks.php find` | 18.82 | 110.85 | 89.55 |
| `array_callbacks.php sort` | 126.87 | 687.43 | 560.95 |

Across nine trials of each framework, the geometric mean of script time
fell 0.56%. A separate 15-trial run measured a 0.59% drop in script time,
a 0.38% drop in wall time and a 1.10% drop in peak RSS. Laravel Collections
took 5.29% less time and CommonMark took 3.70% less. Twig took 1.19% more
and WordPress took 1.06% more. The other five changes were under 1%.
All checksums matched. The nine scripts still took 3.900 times PHP's time.

A separate nine-trial comparison against `2e98cda5` measured a 14.98%
drop in framework script time and an 11.02% drop in wall time. Script
time, wall time and peak RSS were 3.918, 1.783 and 1.337 times PHP's
respectively. PHP remained faster on all nine workloads.

The 19 standard microbenchmarks took 2.895 times PHP's time. Another
12 trials rotating all three binaries through all six orders measured
2.887 times PHP's time and a 0.10% increase over the preceding build.
Array reads rose 1.92%, property dimension writes rose 2.13% and string
concatenation rose 2.19%. Only concatenation beat PHP in that suite.

Four-second samples of 29,000 Twig iterations and 11,500 WordPress
iterations showed the same two leading php-rs functions at the top of
the stack in both builds. In Twig, `run_ops_fast` went from 692 samples
to 709 and `reset_and_free_stack_slots` from 241 to 231. In WordPress
the counts went from 1,362 to 1,339 and from 232 to 190 respectively.
These samples identify shared costs but do not establish the cause of
the small regressions.

### Reusing frame slots and GC root storage

A pending call reserves slots on the VM stack before it receives its
arguments. A fresh reservation contains only undefined values beyond the
argument prefix, so entering the function can expose the rest by changing
the length. Shortening the buffer or moving it to the heap invalidates that
guarantee. When releasing a large stack frame, the interpreter checks
the tail in groups of eight and skips groups that are already undefined.
It still releases owned values in slot order. A guard clears remaining
live slots if a drop unwinds.

The collector reuses its empty root buffer across passes and checks for
holes and the automatic collection threshold in one borrow. When a graph
has a stable edge snapshot and at most one object to release, there is no
relative object order to compute. Arrays and references are still held
until after the object is released.

`frame_locals.php` builds the function before starting the timer. Sparse
calls fill the locals once every 64 calls. Dense and string calls fill them
on every invocation. The width counts generated locals, excluding the
two parameters and compiler temporaries. The 520-local case exceeds the
512-slot limit for a single frame on the VM stack.

### Positional variadic storage

Unpacking a list into a variadic call can reserve the known number of
arguments at once. If the function has no fixed parameters, its entire
positional buffer becomes the backing storage for the frame's extra
arguments. For untyped variadics without named extras, the receiver
copies the selected argument handles directly into packed array slots.
The frame still owns the originals for argument inspection, exception
traces and suspended calls.

Type checks that coerce a scalar also update the positional or named
frame entry so that argument inspection sees the converted value.
Errors in named extras use the argument number following the positional
arguments, as in `ZEND_RECV_VARIADIC`.

The following medians use nanoseconds per invocation on ARM64 macOS.
The baseline includes the preceding callback and multibyte changes.
Each interpreter ran once for warmup and 18 times for measurement,
rotating the three binaries through all six orders. Accelerators were
disabled throughout.

| Script and arguments | PHP | Before | After |
|---|---:|---:|---:|
| `frame_locals.php sparse 8` | 29.01 | 113.07 | 106.12 |
| `frame_locals.php sparse 64` | 48.64 | 149.30 | 112.80 |
| `frame_locals.php sparse 256` | 141.05 | 257.40 | 138.95 |
| `frame_locals.php sparse 500` | 232.80 | 391.45 | 171.75 |
| `frame_locals.php sparse 520` | 240.86 | 382.35 | 378.51 |
| `frame_locals.php dense 64` | 115.71 | 318.25 | 294.39 |
| `frame_locals.php strings 64` | 146.89 | 478.88 | 357.64 |
| `argument_variadic_copy.php 32` | 126.24 | 908.80 | 431.05 |
| `func_call.php` | 12.28 | 52.30 | 51.32 |
| `pending_call_slots.php` | 82.86 | 132.49 | 140.34 |
| `array_gc_cycles.php` | 39.77 | 440.18 | 430.02 |
| `gc_cycles.php` | 60.95 | 483.67 | 483.07 |

A separate comparison isolated the variadic changes from frame and GC
changes. Unpacking 8 values took 207 ns instead of 373 ns. At 255 values
it took 2,383 ns instead of 5,161 ns. At 256 values the existing
one-byte positional prefix limit sends the list through the general
unpack path. Time rose to 5,921 ns, down from 8,661 ns for the same
width on the previous build. PHP took 859 ns at that width.

The 19 standard interpreter benchmarks took 2.868 times PHP's time.
A second run rotating all three binaries through the six possible
orders for 12 trials measured 2.865 times PHP's time, a 0.69% drop
from the preceding build. Property reads took 2.45% longer and
`foreach` took 0.70% longer. String concatenation remained the only
case in that suite faster than PHP.

All nine framework checksums matched. The geometric mean of median
script time fell 2.42% over nine trials, with Twig down 8.29% and
WordPress down 4.75%. Compared with `2e98cda5`, the cumulative drop
was 17.24% for script time and 12.52% for wall time.
A further 15 trials measured a 2.35% reduction in script time,
a 1.79% reduction in wall time and a 0.35% rise in peak RSS relative
to the preceding build. Script time, wall time and peak RSS were
3.807, 1.755 and 1.337 times PHP's respectively. All nine scripts
still took longer than PHP.

The 5.92% increase for `pending_call_slots.php` did not repeat over
36 more trials. The medians were 143.00 ns before and 138.14 ns after,
with 23 of 36 paired wins. The six-fragment generator case took 0.36%
longer. The 32-argument variadic and 500-local sparse cases improved
in every pair, by 53.84% and 55.93% respectively across medians.

In four-second samples of 29,000 Twig and 11,500 WordPress iterations,
`run_ops_fast` remained the leading php-rs function at the top of the
stack with 804 and 1,438 samples. The new `reset_stack_values` helper
accounted for 106 and 94 samples. The earlier build attributed 189 and
177 samples to the combined reset and free helper. Inlining changes
which function receives a sample, so these counts do not isolate the
cost of clearing slots.

### Wide positional arguments and instruction dispatch

The function signature records the first parameter passed by reference
and the prefix of untyped receives using the same 32-bit width as the
frame argument count. Lists longer than 255 values no longer force a
key snapshot and individual argument lookups solely because of their
length. The first reference parameter still ends the by-value prefix.
A missing argument or a type check still ends the receive prefix.

The interpreter reads signature and scope information in the handlers
that need it. An integer increment or decrement with an unused result
can feed an immediately following integer comparison and branch without
returning to the dispatch table. It commits the update once. On a miss
or a pending interrupt it resumes at the comparison. Every loop iteration
still runs, and every taken backedge still polls for events.

By-value `foreach` scans the packed or ordered bucket storage once per
step, skipping holes as it goes. A user call returning a defined value
to an empty temporary can transfer that value into the following local
assignment when the destination can be released without a callback.
Reference returns and pending VM events retain the general path.

For existing integer elements, the interpreter can increment or
decrement a counter in a local array or in one nested array. It checks
each array for exclusive ownership, checks for outstanding readers of
the element and performs checked arithmetic before changing the value.
It also handles scalar assignment to an existing nested element.
A missing key, a reference, a shared array or integer overflow sends the
operation through the ordinary dimension handlers. The new
`dimension_counter.php` benchmark checks the final state in each mode,
including the accumulated sum of post-increment results.

These are median nanoseconds per iteration with accelerators disabled.
The comparison used one discarded warmup followed by 18 trials, with
each of the six orders of PHP, the preceding build and the new build
used three times.

| Benchmark | PHP | Before | After |
|---|---:|---:|---:|
| `dimension_counter.php nested` | 19.68 | 199.97 | 28.31 |
| `dimension_counter.php result` | 21.29 | 200.58 | 31.13 |
| `dimension_counter.php assign` | 16.80 | 175.14 | 30.91 |
| `dimension_counter.php direct` | 9.50 | 96.68 | 18.45 |
| `argument_variadic_copy.php 256` | 860.29 | 5,935.35 | 2,327.00 |
| `foreach_loop.php` | 3.15 | 11.48 | 9.98 |
| `foreach_values.php array` | 7.84 | 11.77 | 10.54 |
| `array_write.php` | 3.01 | 11.01 | 10.02 |
| `func_call.php` | 12.28 | 51.45 | 49.32 |
| `nested_calls.php` | 114.83 | 485.93 | 492.00 |
| `positional_calls.php direct` | 21.05 | 79.21 | 80.88 |
| `method_call.php` | 10.54 | 21.23 | 20.09 |
| `string_concat.php` | 23.92 | 18.34 | 18.42 |

The 19 standard benchmarks took 2.766 times PHP's time over nine
trials. Rotating all three binaries over 12 more trials gave 2.760
times PHP's time, down 3.61% from the preceding build. Writes to a
property, a temporary array and an array in a property took 2.72%,
0.43% and 3.54% longer respectively. String concatenation remained
the only standard microbenchmark faster than PHP.

All nine framework checksums matched. In nine trials the geometric
mean of median script times fell 1.43% relative to the preceding build.
Twig fell 15.25% and PHP Parser rose 3.11%. A separate nine-trial
comparison with `2e98cda5` measured a cumulative reduction of 18.65%
in script time and 13.34% in wall time, with peak RSS up 0.03%.

A further 15 trials put script time at 3.744 times PHP's, wall time
at 1.741 times and peak RSS at 1.340 times. Relative to the preceding
build, script time fell 1.49%, wall time fell 1.05% and peak RSS rose
0.23%. Only Twig and Laravel Collections improved in script time,
by 14.79% and 1.13% respectively. PHP Parser took 1.08% longer,
CommonMark took 1.19% longer and the other five increases were below
0.6%. All nine workloads still took longer than PHP.

In a four-second sample of 29,000 Twig renders, `step_dim` and
`op_incdec_dim` accounted for 43 and 23 top-of-stack samples before
the change. Neither reached the five-sample reporting threshold after
the change. The new `try_dimension_update` handler appeared 34 times.
`run_ops_fast` remained the leading php-rs function, with 835 samples
for Twig and 1,522 for 11,500 WordPress iterations. Inlining and the
number of iterations reached during a sample affect these counts.

A separate 36-trial comparison confirmed that unpacking 255 and 256
values now takes nearly the same time, 2,321.65 and 2,322.20 ns.
At 513 values time fell from 12,773.75 to 4,402.55 ns. PHP took
1,672.66 ns. Direct assignment of the result in `func_call.php` was
3.67% faster. Nested calls were 2.62% slower and direct calls with
eight arguments were 1.17% slower. Plain property writes and writes
to an array in a property took 2.35% and 2.25% longer respectively.
In the nested case, the inner call still writes its result to a
temporary that the next `SendVarEx` immediately consumes.

### Passing a user function result to the next call

After an ordinary value return, the interpreter checks the instruction
that will consume the caller's temporary. When a positional argument
takes that value directly, the pending call can accept it in its own
argument buffer. The temporary must be empty and the callee must have
released its frame without scheduling work. Named arguments, reference
parameters, magic calls and pending interrupts retain the ordinary
send instruction. The caller still evaluates each argument in order
and enters every user function.

The direct call handler separates builtin argument processing from
user frame setup. The user path validates the positional operands in
a loop and fills the callee's slots before growing the frame stack.
On ARM64 macOS the release build reserved 464 bytes of native stack
at entry to `try_direct_fused_fcall`, down from 784 bytes. The build
also inlined `push_fused_frame` into that function. These sizes describe
the generated native code on this machine. They do not measure the PHP
frame's argument storage.

The following medians are nanoseconds per iteration over 18 trials
with accelerators disabled. After one warmup, each of the six orders
of the three executables ran three times. The baseline is the build
from the preceding section. In `return_argument.php`, the pair and
four modes pass results directly to an enclosing call. The local
control assigns both results to variables first.

| Benchmark | PHP | Before | After |
|---|---:|---:|---:|
| `nested_calls.php` | 115.37 | 492.96 | 469.79 |
| `return_argument.php pair` | 34.66 | 152.61 | 144.29 |
| `return_argument.php four` | 62.11 | 261.91 | 247.34 |
| `return_argument.php local` | 36.23 | 138.03 | 130.47 |
| `func_call.php` | 12.28 | 49.72 | 46.84 |
| `positional_calls.php direct` | 21.04 | 80.94 | 77.02 |
| `pending_call_slots.php` | 82.79 | 137.94 | 122.33 |
| `method_call.php` | 10.53 | 20.02 | 20.17 |
| `prepared_calls.php builtin` | 8.91 | 56.86 | 57.78 |
| `array_write.php` | 3.01 | 10.05 | 10.30 |
| `foreach_loop.php` | 3.16 | 9.97 | 10.12 |

Separate builds isolated the two changes. Forwarding results alone
reduced `pending_call_slots.php` from 137.57 to 123.66 ns in 18 trials,
but `nested_calls.php` improved only 0.68%. With forwarding present
in both builds, changing frame setup reduced `nested_calls.php` by
3.62% and `func_call.php` by 5.30% in another 18 trials. The dynamic
pending call changed by less than 0.1% in that comparison.

Across the 19 standard microbenchmarks the geometric mean of the
median times was 2.751 times PHP's time in nine trials. In a separate
12-trial rotation of the three binaries it was 2.735 times PHP's
time, down 0.93% from the preceding build. Array writes took 2.48%
longer, builtin calls 1.72% longer and `foreach` 1.04% longer.
Temporary array writes took 4.40% less time. String concatenation
was the only standard microbenchmark faster than PHP.

The nine framework checksums matched. The initial nine trials gave
a 0.02% decrease in script time. A separate comparison against
`2e98cda5` showed cumulative decreases of 18.62% for script time
and 13.20% for wall time.

Over 15 additional trials, framework script time rose 0.05%, wall
time fell 0.17% and peak RSS fell 0.24%. The ratios to PHP were
3.749, 1.742 and 1.339 respectively. Laravel Collections improved
1.28%, while Symfony YAML took 0.95% longer and Twig took 0.82%
longer. Neither run established an overall framework speedup.

Four-second profiles with checksums verified against PHP put
`run_ops_fast` at the top of the php-rs stack for 899 samples in
CommonMark, 961 in Symfony YAML, 1,305 in PHP Parser and 822 in
Laravel Collections. Method dispatch accounted for 128 samples in
CommonMark and 71 in Symfony YAML. Laravel Collections had 102
samples in static method dispatch, 101 in direct function dispatch
and 95 in the separate builtin handler. These counts include inlined
code and do not measure the cost of individual instructions.

### Method arguments and constructor entry

The compiler records the distance to the final call instruction for
named classes with a literal static method or a constructor. The same
rules as for instance calls admit at most eight adjacent positional
sends of constants or locals. The high bits of the extended operand
hold the distance. The jump field retains the static method cache
index or the end of the new object's live range. Instance calls
borrow the receiver until method lookup succeeds. A successful call
can then take a temporary receiver directly from its slot.

Object creation and visibility checks run before the interpreter
decides how to pass constructor arguments. If the argument values
are defined and the signature permits value passing, the constructor
can take its arguments directly in its own frame. Pending events,
references, unpacking, argument expressions and named arguments keep
the ordinary pending call. Both paths retain the receiver until the
constructor returns or unwinds. Type checks and missing defaults still
run at entry. A class without a constructor still evaluates argument
expressions.

Median nanoseconds per iteration on ARM64 macOS with accelerators
disabled follow. The comparison used 18 measured trials after one
warmup, repeating each of the six orders of the three binaries three
times. The baseline is the build from the preceding section. The
two new benchmark scripts verify the accumulated result after timing.

| Script and argument | PHP | Before | After |
|---|---:|---:|---:|
| `method_arguments.php static` | 13.53 | 52.81 | 50.62 |
| `method_arguments.php inherited` | 13.54 | 53.15 | 50.92 |
| `method_arguments.php eight` | 24.58 | 90.29 | 84.18 |
| `method_arguments.php nine` | 23.04 | 124.90 | 119.81 |
| `method_arguments.php instance` | 12.80 | 53.86 | 52.61 |
| `method_arguments.php temporary` | 22.86 | 105.19 | 104.08 |
| `method_arguments.php expression` | 13.29 | 71.87 | 71.80 |
| `constructor_arguments.php pair` | 26.79 | 177.22 | 152.47 |
| `constructor_arguments.php inherited` | 27.82 | 176.66 | 154.85 |
| `constructor_arguments.php typed` | 30.76 | 171.45 | 149.28 |
| `constructor_arguments.php zero` | 24.56 | 165.19 | 146.71 |
| `constructor_arguments.php none` | 14.83 | 76.50 | 75.65 |
| `constructor_arguments.php expression` | 26.99 | 177.15 | 177.21 |
| `positional_calls.php constructor` | 37.05 | 215.90 | 178.15 |

The eight-argument constructor took 17.49% less time and the two-argument
constructor took 13.97% less. Both improved in every pair. The expression
control still uses a pending call and took 0.03% longer. For static
methods, the nine-argument case remains above the limit for adjacent
sends and also improved. Scope resolution and receiver handling changed
alongside the compiler's call metadata.

A separate 18-trial comparison held the method changes constant.
Direct constructor entry reduced the eight-argument case from 216.99
to 177.08 ns and the two-argument case from 175.85 to 151.93 ns.
The constructor taking an expression changed from 176.53 to 176.51 ns.

All nine framework checksums matched. In nine trials every workload
took less script time than the preceding build, with a geometric mean
reduction of 0.60%. Compared with `2e98cda5`, the cumulative reduction
was 18.89% in script time and 13.67% in wall time.

In 15 further trials, eight of nine workloads took less script time.
Laravel Collections improved 1.57% and Symfony Expression and String
took 0.32% longer. The geometric means of the median script and wall
times fell 0.50% and 0.63% respectively. Peak RSS rose 0.11%.
The corresponding ratios to PHP were 3.727, 1.735 and 1.342.
PHP remained faster on all nine workloads.

The 19 standard microbenchmarks took 2.751 times PHP's time. Rotating
the three binaries over 12 trials gave a ratio of 2.748, down 0.21%
from the preceding build. The empty loop took 1.94% less time and
builtin calls took 3.81% longer. Only string concatenation beat PHP.

Four-second profiles of the two-argument constructor loop placed
`try_fast_do_fcall_user` and `try_send_positional` at the top of
the baseline stack in 245 and 120 samples respectively. Neither
was among the top 19 entries after the change. The work inside
`op_new` now includes setting up the frame. It accounted for 388
samples, up from 154. The counts include inlined code.

### Object defaults and constructor ownership

The class entry records whether the declaration permits ordinary
allocation. The interpreter checks that default and static properties
are initialized for this request before using that path. It marks
reference sources while copying the default values. Classes with
native handlers, instantiation restrictions or exception setup still
use the general path.

The constructor frame already owns its receiver. Failure handling
can borrow that receiver, so an ordinary constructor no longer needs
a second handle or a separate allocation for cold frame data. In
`constructor_receiver.php`, PHP and php-rs now report a refcount of
three inside the constructor and four after creating an alias. The
previous build reported four and five.

A temporary returned from a constructor is released before its locals. Its
destructor can see the constructor and the return line on the stack.
If the destructor throws, execution leaves the frame and the caller
cleans up the failed construction. The differential cases cover
suspension, named and unpacked arguments, return by value through an
alias, and a catch block surrounding the return.

The table gives medians in nanoseconds per iteration on ARM64 macOS
with acceleration disabled. Each script ran once for warmup and 18
times for measurement, rotating through all six orders of the three
binaries. The baseline includes the preceding constructor entry changes.

| Script and argument | PHP | Before | After |
|---|---:|---:|---:|
| `object_defaults.php empty` | 22.04 | 85.19 | 82.21 |
| `object_defaults.php inherited` | 14.75 | 77.41 | 73.45 |
| `object_defaults.php scalar` | 25.00 | 100.42 | 95.58 |
| `object_defaults.php array` | 18.73 | 103.88 | 100.01 |
| `object_defaults.php native` | 64.02 | 334.15 | 310.07 |
| `constructor_arguments.php pair` | 26.61 | 151.06 | 140.31 |
| `constructor_arguments.php inherited` | 28.10 | 154.16 | 141.24 |
| `constructor_arguments.php typed` | 30.61 | 149.80 | 137.80 |
| `constructor_arguments.php zero` | 24.13 | 147.38 | 136.73 |
| `constructor_arguments.php none` | 14.90 | 76.13 | 73.27 |
| `constructor_arguments.php expression` | 27.14 | 177.42 | 163.05 |
| `positional_calls.php constructor` | 37.06 | 177.02 | 167.32 |

The two-argument constructor took 7.11% less time and the inherited
constructor took 8.38% less. An expression argument still uses a
pending call and took 8.10% less time. Nested calls took 0.26% longer
and ordinary function calls took 0.48% longer in the same rotation.

An additional experiment dispatched `NEW` directly and admitted
constructors with unused results to the fast return handler. It cut
another 1.70% from the two-argument case relative to the first build
with the ownership changes. Compared with the preceding section,
framework script time rose 0.44% in nine trials and 0.25% in another
15. The interpreter retains the earlier dispatch loop and handles
discarded constructor results in the general frame exit path.

All nine framework checksums matched. Script time fell 0.60% in nine
trials. In 15 further trials seven workloads improved, led by CommonMark
at 1.37% and Twig at 1.30%. Symfony YAML took 0.08% longer and PHP
Parser took 0.03% longer. The geometric means of the median script time,
wall time and peak RSS fell 0.51%, 0.32% and 0.21% respectively. The
ratios to PHP were 3.717, 1.735 and 1.339. The cumulative comparison
with `2e98cda5` showed 19.27% less script time and 13.74% less wall time.

The 19 standard microbenchmarks took 2.733 times PHP's time across
12 rotations, down 0.49% from the preceding build. String concatenation
was the only one faster than PHP. Ordinary calls took 0.61% less time
in this run. Array reads took 3.95% longer, builtin calls took 3.84%
less time and collecting cyclic objects took 2.74% less time.

In a separate 30-trial rotation, array reads took 0.09% less time.
Ordinary calls took 0.67% longer, nested calls took 0.45% longer
and builtin calls took 0.39% longer. The two-argument constructor
improved in all 30 pairs, from 150.89 to 141.46 ns.

Four-second profiles verified against PHP put `run_ops_fast` at the
top of the stack for 892 samples in CommonMark, 787 in Laravel
Collections and 1,323 in PHP Parser. The same profiles recorded
60, 92 and 52 samples in `reset_stack_values`. Laravel Collections
also had 127 samples in direct function dispatch, 109 in static
method dispatch and 105 in builtin dispatch. Counts include inlined
work and do not isolate the cost of the dispatch loop itself.

### Frame cleanup and shared strings

A frame with fewer than 32 live slots clears leading scalar values
without setting up an unwind guard. At the first owning value it hands
the remaining slice to the guarded loop. Large frames still skip groups
of eight undefined slots at the end. A frame that never pushes a pending
call can also skip initializing and dropping the inline vector for calls.

An earlier experiment collected references to positional arguments
before copying them into the callee. It cut 3.74% from an eight-argument
function but added 2.74% to a three-argument function and 2.99% to an
eight-argument method. Framework time rose 0.30%. The interpreter
keeps the original argument transfer.

With just the scalar cleanup change, the six untyped scalar cases in
`positional_width.php` took 1.25% to 2.33% less time. The mixed case
took 1.86% longer and framework time rose 0.17%. Delaying control buffer
initialization as well reduced ordinary call time by 3.65% against the
original baseline. Framework time rose 0.63% in nine trials and 0.88%
in another 15. In a separate 30-trial comparison, a frame with 64 string
locals took longer in every pair, with a 4.23% increase in median time.

The release build now keeps the last string owner's deallocation in a
separate function. ARM64 disassembly of `reset_stack_owners` shows an
inline reference count decrement for shared strings. Only the last
owner calls `free_last`, which uses the original allocation's bin and
capacity.

With those three changes, the 64-string case took 3.44% less time over
30 trials. Two other string workloads regressed. Incrementing a string
with a carry through all four bytes took 11.52% longer and copying and
unsetting a shared string took 6.80% longer.

### String increment and local variable cleanup

The increment operator and `str_increment()` share the byte carry rules.
The caller still handles numeric strings, deprecation notices and argument
validation. Scanning from the right tells the interpreter whether the
output needs a leading byte. It copies the input into the final allocation
and updates the suffix in place. A non-alphanumeric byte stops the carry.

In a 30-trial comparison, `string_increment.php` fell from 199.21 ns at
the start of this series to 147.39 ns, down 26.01%. The intermediate
build took 221.55 ns. Checks against PHP covered all 22,621 strings of
length zero through four over a 12-byte alphabet including NUL and 0xff.
They compared the original key, pre- and post-increment, and the builtin
result or exception. The copy and unset loop still took 7.35% longer
than at the start of the series.

`UnsetCv` can clear an ordinary local in the dispatch loop when its value
is undefined, null, boolean, numeric or a string. Shared symbol tables,
references and values that can run user destructors go through the
general handler. The new path uses the same event checks as a backward
branch and charges one step against the timer countdown.

The following medians are nanoseconds per iteration on ARM64 macOS
with acceleration disabled. The baseline includes the preceding
constructor changes. Each binary ran once for warmup and 18 times
for measurement, rotating through all six execution orders. The
`owners` case passes a string, an array, an object and an integer.

| Script and arguments | PHP | Before | After |
|---|---:|---:|---:|
| `positional_width.php zero` | 12.83 | 45.86 | 43.37 |
| `positional_width.php two` | 12.85 | 45.34 | 43.43 |
| `positional_width.php eight` | 18.35 | 56.88 | 53.26 |
| `positional_width.php owners` | 15.36 | 52.41 | 51.47 |
| `positional_width.php typed` | 13.10 | 52.88 | 50.86 |
| `func_call.php` | 12.13 | 46.70 | 44.81 |
| `nested_calls.php` | 111.83 | 468.10 | 449.28 |
| `method_arguments.php instance` | 12.62 | 52.28 | 49.42 |
| `prepared_calls.php user` | 16.34 | 71.31 | 68.96 |
| `frame_locals.php sparse 500` | 219.64 | 169.51 | 170.29 |
| `frame_locals.php strings 64` | 143.00 | 380.42 | 384.46 |
| `string_copy.php` | 2.65 | 13.55 | 9.39 |
| `string_increment.php` | 104.01 | 199.20 | 147.71 |
| `unset_locals.php integer` | 2.35 | 12.71 | 7.99 |
| `unset_locals.php array` | 2.64 | 13.54 | 14.39 |

A separate 30-trial run compared the original baseline, the build just
before the `UnsetCv` change and the final build. The string copy and
unset loop took 13.53, 14.30 and 9.37 ns respectively. Against the
original baseline, this loop, string increment, ordinary calls and
nested calls improved in every pair. The 64-string frame improved in
17 pairs, with median time down 0.55%. Unsetting a shared array still
takes the general path and took 6.28% longer in the 18-trial comparison.
Over 30 more trials the array case took 13.63, 14.47 and 14.48 ns in
the three builds. Almost all of that regression was already present
before the change to `UnsetCv`.

Across ten string workloads the geometric mean of median time fell
9.27% to 2.188 times PHP's time. Bitwise string operations and
concatenation beat PHP. The 19 standard microbenchmarks took 2.724
times PHP's time, down 0.83% over 12 trials. Ordinary calls took
3.87% less time, method calls 1.74% less and builtin calls 0.97% more.
Concatenation was the only case faster than PHP in the standard set.

All nine framework checksums matched. Script time fell 0.25% in nine
trials and 0.39% in 15 more. Seven scripts improved in the longer run,
led by Laravel Collections at 1.28% and WordPress at 0.89%. CommonMark
took 0.25% longer and Twig 0.19% longer. Wall time fell 0.33% and peak
RSS rose 0.13%. Script time, wall time and peak RSS were 3.718, 1.744
and 1.343 times PHP's respectively. In a separate comparison against
`2e98cda5`, all nine workloads improved, with script time down 19.76%
and wall time down 14.29%.

Four-second profiles verified against PHP put `run_ops_fast` at the
top of the stack for 881 samples in CommonMark, 793 in Laravel
Collections and 1,309 in PHP Parser. The corresponding counts for
`reset_stack_owners` were 42, 102 and 30. Scalar cleanup can now
appear in the caller, so these counts alone cannot measure the total
cost of clearing a frame.

### Releasing shared arrays and objects

`UnsetCv` and `Free` can drop an array handle in the dispatch loop if
another strong owner will keep its elements alive. Objects also need an
existing GC root entry. The first release that needs to mark an object,
the final release and unsetting through an include's shared symbol table
still use the general handlers. `KernelRc` now performs the shared
decrement inline. The last owner transfers the implicit weak count
to a guard that outlives payload destruction.

In the first build, copying and unsetting a shared array fell from
14.38 to 9.52 ns. A nested array took 34.02% less time and an object
34.25% less. All three improved in each of 18 paired trials. Script
time across nine frameworks fell 0.64% in nine trials and 0.62% in
15 more. Nested calls took 1.61% longer in the microbenchmarks.

An experiment inlined operand handling, integer lookup and scalar
projection into the main loop. Disassembly confirmed the calls to
`read_dimension_slots` and `query_int` disappeared. Against the original
baseline, `isset` took 7.16% less time and `empty` 12.24% less. Packed
reads took 4.19% longer, nested reads 7.26% longer and the string
assignment test 16.52% longer. Framework time rose 0.86% in both the
nine- and 15-trial runs. The interpreter keeps the separate lookup
helper.

A narrower integer predicate path cut 11.86% from `isset` and 12.75%
from `empty`. Its 15-trial framework improvement was only 0.03% and
the standard microbenchmarks took 0.25% longer. Separating borrowed
references from plain keys instead reduced string-key read time by
3.84% over 30 trials but added 2.96% when both the container and key
were references. In a direct 15-trial comparison with the first build,
this version took 0.18% longer across the frameworks and lost on seven
of nine scripts. The final build retains only the release changes.

The 19 standard microbenchmarks took 2.725 times PHP's time across
12 trials, down 0.27% from the preceding section. Builtin calls took
6.31% less time and dynamic property writes took 3.17% more. Only
string concatenation beat PHP in this set.

In a 30-trial confirmation the builtin result reversed, with time up
2.19%. The dynamic property write regression persisted at 3.41%.
All three shared release cases improved in every pair. The table shows
median nanoseconds per iteration on ARM64 macOS. Each interpreter ran
once for warmup, then the three binaries rotated through all six orders
with acceleration disabled. The baseline includes the preceding scalar
and string cleanup changes.

| Script and argument | PHP | Before | After |
|---|---:|---:|---:|
| `unset_locals.php array` | 2.59 | 14.36 | 9.46 |
| `unset_locals.php nested` | 2.65 | 14.37 | 9.41 |
| `unset_locals.php object` | 2.60 | 14.11 | 9.12 |
| `assignment_values.php array` | 8.89 | 49.37 | 47.72 |
| `array_access.php` | 4.66 | 15.66 | 15.99 |
| `dimension_reads.php packed` | 5.21 | 14.68 | 14.73 |
| `dimension_reads.php hash` | 8.85 | 18.52 | 18.61 |
| `dimension_reads.php references` | 9.32 | 18.27 | 18.33 |
| `dimension_reads.php isset` | 5.01 | 20.88 | 20.91 |
| `dimension_reads.php empty` | 5.52 | 21.27 | 21.51 |
| `dimension_reads.php coalesce` | 5.79 | 19.23 | 19.22 |
| `dimension_reads.php nested` | 9.85 | 29.36 | 29.43 |
| `nested_calls.php` | 110.15 | 449.55 | 452.13 |

All nine framework checksums matched. All nine script and wall time
medians fell in the 15-trial run, with the largest script gains in
Laravel Collections (1.30%), Twig (1.26%) and CommonMark (1.03%).
Wall time fell 0.64% and peak RSS fell 0.12%. The geometric means of
the ratios to PHP were 3.722 for script time, 1.745 for wall time and
1.343 for peak RSS. Another nine trials against `2e98cda5` showed
19.65% less script time and 14.39% less wall time.

Four-second profiles checked against PHP recorded 816 samples in
`run_ops_fast` for CommonMark, 785 for Laravel Collections and 1,318
for PHP Parser. The corresponding counts for dropping a `Zval` were
83, 97 and 84. Inline work is attributed to the caller. In the separate
`dimension_diagnostics.php` probe, all 1,320 lines matched the previous
build, including 44 lines that still differed from PHP.

### Existing dynamic properties and strict comparisons

For a literal property on a local object or `$this`, the interpreter now
looks up an existing dynamic bucket by its exact string key. The class
records whether its handlers allow this access. Each operation still
checks the object's flags, excludes declared names and looks up the key
in the current object. Creation, magic methods, lazy initialization and
writes through references retain the general handlers. A temporary moves
only after the bucket passes the replacement checks. The old owner is
released outside the property table borrow.

A declared property can become a reference or be unset after a successful
read. Comparing its slot tag directly with a boolean or null then gave a
wrong result or skipped the uninitialized property error. The comparison
now falls back to a normal read in both cases. The two operand orders in
`oop/property_branch_reads.php` exposed six differing lines before the fix.

Median nanoseconds per iteration on ARM64 macOS follow. The preceding
section's release, the current release and PHP ran with accelerators
disabled, rotating through all six orders over 30 trials after warmup.

| Script and argument | PHP | Before | After |
|---|---:|---:|---:|
| `dynamic_properties.php read` | 4.04 | 36.74 | 13.62 |
| `dynamic_properties.php std-read` | 4.03 | 31.77 | 13.59 |
| `dynamic_properties.php std-write` | 4.93 | 81.14 | 14.30 |
| `dynamic_properties.php reference` | 4.20 | 37.32 | 14.20 |
| `dynamic_properties.php coalesce` | 4.72 | 39.58 | 15.48 |
| `dynamic_properties.php string` | 5.43 | 54.79 | 16.35 |
| `dynamic_properties.php array` | 5.43 | 53.91 | 16.33 |
| `dynamic_properties.php temporary` | 5.08 | 15.71 | 16.05 |
| `dynamic_prop_write.php` | 4.95 | 13.82 | 14.37 |
| `prop_access.php` | 3.64 | 10.32 | 10.60 |
| `property_conditions.php branch` | 3.06 | 8.29 | 8.06 |
| `property_conditions.php strict` | 3.48 | 9.04 | 9.15 |
| `property_conditions.php isset` | 9.48 | 22.33 | 22.50 |
| `property_index.php direct` | 6.91 | 17.43 | 16.89 |

The two dynamic property helpers stay outside the main dispatch loop.
Inlining scalar writes while separating owner transfers raised framework
time 1.16% over 15 trials. Two experiments marked adjacent property
consumers during bytecode preparation. Outlining those consumers cost
10.46% on the strict comparison loop and inlining them cost 13.84% over
18 trials. Both experiments were discarded. The final release still
took 3.98% longer on existing user-class scalar writes and 2.69% longer
on declared property reads.

The 19 standard microbenchmarks took 0.81% longer over 12 trials, at
2.756 times PHP's time. Only string concatenation beat PHP. The dynamic
read and string and array write cases above are additional probes.

All nine framework checksums matched. The geometric mean script time
fell 0.02% in nine trials and 0.09% in 15 more, effectively unchanged.
In the latter run, four script medians fell, wall time fell 0.10% and
peak RSS rose 0.02%. The ratios to PHP were 3.713 for script time,
1.746 for wall time and 1.345 for peak RSS. Another nine trials against
`2e98cda5` measured 19.87% less script time and 14.33% less wall time.
PHP remained faster on all nine frameworks.

### Releasing call frames and heap buffers

A normal return detaches the last frame and drops it in place. Truncating
several frames still uses slice drop glue so an unwind retires the remaining
frames in order. The heap buffer destructor runs in a separate function.
On ARM64 the frame destructor now calls `reset_and_free_stack_slots`
directly for a stack reservation.

The guarded cleanup loop takes each value before releasing its handle.
Matching every value type lets the compiler emit reference count updates
without a second dispatch through the generic value destructor. The first
experiment handled only selected owners and made 64 string locals 6.22%
slower. Handling all variants cut that time by 1.23% and the 64-array
case by 18.66% over 18 trials. With 520 array locals the change was
only 0.08% because the VM stack accepts at most 512 slots per frame.

Heap buffers now use the same guarded loop over their initialized slots.
Resetting every scalar as well added 1.71% to the dense 520-integer case
over 30 trials. Heap buffers can skip the leading scalars because the
next growth initializes each slot. Stack reservations still restore
every slot to `Undef` for reuse. Both paths skip whole groups of eight
undefined slots at the end of large frames.

Median nanoseconds per iteration on ARM64 macOS follow. The preceding
section's build, the final build and PHP ran with accelerators disabled.
After warmup, the three executables rotated through all six orders over
30 trials. The local variable probes use the same value for each assignment
and check the returned value on every call.

| Script and arguments | PHP | Before | After |
|---|---:|---:|---:|
| `func_call.php` | 12.10 | 44.82 | 43.87 |
| `nested_calls.php` | 112.60 | 451.85 | 441.51 |
| `positional_width.php owners` | 15.40 | 51.23 | 47.93 |
| `method_arguments.php static` | 13.35 | 48.06 | 47.30 |
| `method_arguments.php instance` | 12.62 | 49.04 | 48.27 |
| `constructor_arguments.php pair` | 26.39 | 128.11 | 128.10 |
| `return_argument.php pair` | 34.09 | 139.70 | 135.36 |
| `pending_call_slots.php` | 82.37 | 117.18 | 114.28 |
| `frame_locals.php dense 64` | 113.71 | 304.85 | 303.45 |
| `frame_locals.php sparse 64` | 47.35 | 117.95 | 109.60 |
| `frame_locals.php strings 64` | 144.80 | 346.02 | 341.51 |
| `frame_locals.php arrays 8` | 37.95 | 170.21 | 147.52 |
| `frame_locals.php arrays 64` | 146.30 | 442.43 | 360.71 |
| `frame_locals.php objects 8` | 37.90 | 169.99 | 148.82 |
| `frame_locals.php objects 64` | 146.40 | 431.84 | 402.20 |
| `frame_locals.php arrays 520` | 897.80 | 2573.84 | 2128.68 |
| `frame_locals.php strings 520` | 895.37 | 2687.43 | 2047.26 |
| `frame_locals.php objects 520` | 894.68 | 2595.18 | 2547.80 |
| `frame_locals.php dense 520` | 701.16 | 1781.96 | 1789.81 |
| `frame_locals.php sparse 520` | 226.52 | 375.11 | 269.94 |

The dense 520-integer case still took 0.44% longer. In 12 trials of the
19 standard microbenchmarks, geometric mean time fell 0.39% to 2.740
times PHP's time. The largest improvement was 2.82% for array iteration.
The largest regression was 1.93% for `count_call.php`. Only concatenation
beat PHP.

All nine framework checksums matched. All nine script and wall time
medians fell in both runs. Geometric mean script time fell 1.09% in nine
trials and 1.32% in 15 more. Laravel Collections improved the most in the
longer run at 3.51%. Wall time fell 1.00% and peak RSS fell 0.22%. The
ratios to PHP were 3.668 for script time, 1.727 for wall time and 1.345
for peak RSS. PHP remained faster on every framework. Another nine trials
against `2e98cda5` measured 20.51% less script time and 14.83% less wall
time across all changes.

### Typed calls and method receivers

An exact scalar or null match can satisfy a union even when it includes
a class name. Argument and return checks now test the value's type bit
before doing class lookup or coercion. Simple instance methods reuse the
parameter and return class caches. A method returning its receiver checks
`self` against the declaring class and `static` against the called class.

The receiver also affects observable GC state. Releasing an explicit
receiver held in a local variable can add a possible root, even when
the interpreter executes the method without a frame. Synchronous calls
on implicit `$this` borrow the caller's receiver. Generators keep their
own receiver. Strict property comparisons fall back to ordinary reads
for references and uninitialized slots so dereferencing and errors still
occur on repeated calls.

The table gives median nanoseconds per iteration on ARM64 macOS. After
warmup, PHP, the preceding section's build and the new build ran in all
six orders over 30 trials with accelerators disabled. Each `typed_calls.php`
mode checks its result. The union case passes integers through
`TypedToken|int` and the nullable case passes null through `?TypedToken`.
The `static` and `write` cases read back a property after a setter returns
the receiver with a late-bound or interface return type, respectively.

| Script and arguments | PHP | Before | After |
|---|---:|---:|---:|
| `typed_calls.php scalar` | 12.42 | 48.93 | 47.17 |
| `typed_calls.php many` | 15.93 | 66.68 | 61.70 |
| `typed_calls.php union` | 12.40 | 100.72 | 47.31 |
| `typed_calls.php object` | 24.45 | 70.99 | 72.09 |
| `typed_calls.php nullable` | 19.68 | 103.75 | 50.06 |
| `typed_calls.php default` | 14.64 | 53.91 | 52.25 |
| `typed_calls.php read` | 11.09 | 19.79 | 20.59 |
| `typed_calls.php write` | 17.33 | 67.85 | 60.29 |
| `typed_calls.php identity` | 19.68 | 45.42 | 42.34 |
| `typed_calls.php compare` | 18.34 | 21.89 | 22.16 |
| `typed_calls.php implicit` | 13.47 | 52.70 | 52.64 |
| `typed_calls.php self` | 18.95 | 44.43 | 42.30 |
| `typed_calls.php static` | 20.68 | 135.50 | 59.22 |
| `typed_calls.php setter` | 14.81 | 29.07 | 28.52 |
| `typed_calls.php lookup` | 20.70 | 32.09 | 33.11 |
| `typed_calls.php isset` | 29.06 | 71.44 | 70.23 |
| `property_conditions.php strict` | 3.48 | 9.07 | 9.15 |
| `positional_width.php typed` | 12.95 | 49.83 | 48.11 |
| `positional_width.php two` | 12.69 | 42.52 | 42.77 |
| `positional_width.php owners` | 15.23 | 48.07 | 48.46 |
| `method_arguments.php static` | 13.22 | 47.28 | 47.36 |
| `method_arguments.php instance` | 12.59 | 48.12 | 49.48 |
| `method_arguments.php expression` | 13.07 | 66.98 | 67.80 |
| `func_call.php` | 12.01 | 44.10 | 44.20 |
| `method_call.php` | 10.40 | 19.77 | 20.94 |

The largest reductions were 56.30% for the setter returning `static`,
53.03% for the union and 51.75% for the nullable type. A simple typed
getter took 4.08% longer and `method_call.php` took 5.92% longer. The
19 standard microbenchmarks over 12 trials took 0.86% longer by geometric
mean, at 2.766 times PHP's time. Method calls and array iteration regressed
4.62% and 4.50% in that run. Only concatenation beat PHP.

All nine framework checksums matched. Geometric mean script time fell
0.55% in nine trials and 0.18% in 15 more. In the longer run, four script
medians improved. CommonMark took 1.39% less time and WordPress took 0.67%
more. Wall time fell 0.25% and peak RSS rose 0.07%. The ratios to PHP were
3.685 for script time, 1.735 for wall time and 1.346 for peak RSS. PHP
remained faster on every framework. A separate nine trials against
`2e98cda5` measured 20.79% less script time and 14.99% less wall time
across all changes.

Main-thread samples in `run_ops_fast` itself accounted for 882 of 2,990
in CommonMark, 777 of 3,035 in Laravel Collections and 1,325 of 3,033 in
PHP-Parser. The corresponding counts in `do_call` itself were 56, 38 and
9. The loop includes inlined handlers. Separating those handlers from
dispatch is necessary to estimate the benefit of changing dispatch alone.

### Boolean consumers and completed calls

A separate debug build counted entries to the inner dispatch loop in
the nine frameworks. Subtracting one iteration from 14 (four for
PHP-Parser) reduced the contribution from setup. Averaged across the
workloads, 2.16% of entries were `Bool` or `BoolNot` followed by a
conditional jump, 2.16% were `VerifyReturnType` followed by `Return`,
and 5.68% were parameter receives. These counts measure adjacency.
Some pairs use different operands or require a general handler.

For a forward branch consuming the same temporary, the interpreter
records both successors of a boolean conversion. A taken short-circuit
jump can also reach its final successor directly. Backedges keep their
normal interrupt checks. Consecutive parameter receives stop at the
first argument requiring general handling. A plain return can consume
the source of a successful adjacent type check when the destination
is empty and the frame can return immediately.

Direct calls share the same checks for a contiguous sequence of
positional arguments. When a call finishes without pushing a frame,
the interpreter advances past the call before servicing pending
destructors. Replaying the call could try to read an already released
receiver. In `preg_match` and `preg_match_all`, a destructor releasing
the previous untyped output sees null and can call PHP again before
the new matches are installed.

The table shows median nanoseconds per iteration on ARM64 macOS. The
pinned PHP CLI, the preceding section's build and the new release build
ran in all six orders over 30 trials after warmup, with accelerators
disabled. Each boolean probe checks its sum over 400,000 iterations.
The `value` probe assigns the result and the other four branch on it.

| Script and arguments | PHP | Before | After |
|---|---:|---:|---:|
| `boolean_dispatch.php and` | 5.04 | 10.59 | 9.90 |
| `boolean_dispatch.php or` | 3.39 | 8.18 | 6.85 |
| `boolean_dispatch.php not` | 3.38 | 8.34 | 6.73 |
| `boolean_dispatch.php mixed` | 5.78 | 13.07 | 12.70 |
| `boolean_dispatch.php value` | 8.40 | 14.28 | 14.41 |
| `string_dispatch.php captures` | 220.84 | 319.59 | 324.83 |
| `string_dispatch.php offsets` | 187.26 | 531.81 | 543.31 |
| `typed_calls.php read` | 11.02 | 20.41 | 20.24 |
| `typed_calls.php static` | 20.74 | 58.82 | 59.72 |
| `typed_calls.php many` | 15.87 | 61.45 | 57.92 |
| `typed_calls.php default` | 14.63 | 52.09 | 49.38 |
| `typed_calls.php scalar` | 12.39 | 46.87 | 44.49 |
| `typed_calls.php implicit` | 13.37 | 52.67 | 52.32 |
| `typed_calls.php object` | 24.35 | 71.61 | 70.15 |
| `positional_width.php typed` | 12.90 | 48.11 | 44.87 |
| `typed_calls.php identity` | 19.50 | 42.42 | 41.07 |
| `typed_calls.php union` | 12.34 | 46.94 | 44.81 |
| `method_arguments.php static` | 13.20 | 47.21 | 49.05 |
| `method_arguments.php instance` | 12.55 | 49.44 | 48.40 |
| `prepared_calls.php user` | 16.16 | 66.74 | 68.25 |
| `prepared_calls.php nested` | 22.85 | 72.75 | 73.01 |
| `prepared_calls.php dynamic` | 35.00 | 69.05 | 69.97 |
| `nested_calls.php` | 110.41 | 446.24 | 439.48 |
| `method_call.php` | 10.43 | 21.06 | 21.03 |
| `func_call.php` | 11.96 | 44.16 | 41.88 |

The `not`, `or` and `and` branches took 19.28%, 16.22% and 6.51% less
time, respectively. All three improved in every paired trial. Assigning
a boolean took 0.90% longer. Multiple typed parameters took 5.75% less
time, while static method arguments took 3.90% longer. Capturing matches
with offsets took 2.16% longer.

Over 12 trials of the 19 standard microbenchmarks, geometric mean time
fell 1.99% to 2.721 times PHP's time. Only string concatenation beat PHP.
A second implementation passed the checked source by borrowing the
instruction. It removed an initialization from the ARM64 dispatch loop
but improved the standard suite by just 0.50% over the same baseline.
The retained implementation uses an optional operand.

Checksums matched in all nine frameworks. Geometric mean script time
fell 0.87% over nine trials and 1.08% over 15 more. In the longer run,
all nine medians improved, ranging from 0.07% for Doctrine DBAL to 2.38%
for PHP-Parser. Wall time fell 0.93% and peak RSS fell 0.64%. The ratios
to PHP were 3.648 for script time, 1.722 for wall time and 1.338 for
peak RSS. PHP remained faster on every framework.

A separate nine trials compared all changes against `2e98cda5`. Script
time fell 21.50% and wall time fell 15.68% by geometric mean. PHP-Parser
showed the largest reduction in script time at 39.40%, followed by Twig
at 35.79% and WordPress at 32.39%.

Main-thread samples attributed to `run_ops_fast` itself accounted for
882 of 3,008 in CommonMark, 846 of 3,010 in Laravel Collections and
1,260 of 3,028 in PHP-Parser. These totals include inlined handlers.
Slot owner cleanup accounted for 52, 88 and 55 samples respectively.

### Declared property writes and integer comparisons

The interpreter records up to two concrete object classes after successful
type checks at a property write. The receiver class, visibility scope and
property offset must agree before reusing either class. Unconditional
type bits stay separate, so a match against one interface implementation
cannot authorize every object. The recorded classes disappear with the
request's runtime caches. A single recorded class made alternating writes
11.72% slower over 12 trials because each write evicted the previous class.

A setter that finishes without a frame now accounts for the release of
its object argument before releasing the receiver. Without that step,
repeated calls in `gc/setter_argument_roots.php` added one possible root
where PHP added two. This affected both plain setters and setters that
return the receiver.

In a separate debug build, one additional PHP-Parser iteration produced
25,087 property writes that left the inner loop because of the old slot
value. Of these, 25,073 held a reference with a single owner and no type
sources. An untyped reference can reuse the resolved property offset.
The interpreter can update its cell directly when releasing the old
value is safe and either the new value needs no GC traversal or the
reference is already in the root buffer. References linked to typed
properties still check their sources.

An integer property and a local or literal integer can be compared in
either order while the property is borrowed. A conditional branch uses
the same interrupt checks as a comparison of locals. A comparison used
as a value can store its boolean directly in the next assignment. The
interpreter still reads the property on every iteration.

The table reports median nanoseconds per iteration on ARM64 macOS. PHP,
the preceding section's release and the new release rotated through all
six orders over 30 trials after warmup with accelerators disabled. Each
`property_types.php` mode checks the result of 200,000 iterations. The
`class` and `nullable` modes perform two writes per iteration. The
`alias` mode retains an external reference and `detached` unsets it.

| Script and arguments | PHP | Before | After |
|---|---:|---:|---:|
| `property_types.php class` | 11.83 | 218.24 | 19.13 |
| `property_types.php nullable` | 8.40 | 114.06 | 16.70 |
| `property_types.php setter` | 18.51 | 162.85 | 25.83 |
| `property_types.php alternate` | 9.46 | 116.68 | 17.08 |
| `property_types.php alias` | 3.21 | 69.42 | 10.61 |
| `property_types.php detached` | 3.23 | 69.98 | 10.66 |
| `property_types.php comparison` | 6.53 | 15.75 | 13.06 |
| `property_types.php less` | 3.10 | 13.18 | 8.39 |
| `property_types.php at-most` | 3.09 | 12.89 | 8.30 |
| `property_types.php bound` | 2.88 | 12.48 | 7.71 |
| `property_conditions.php branch` | 3.09 | 8.07 | 8.05 |
| `property_conditions.php strict` | 3.52 | 9.25 | 9.15 |
| `property_conditions.php isset` | 9.66 | 22.92 | 23.63 |
| `typed_calls.php write` | 17.49 | 61.39 | 62.23 |
| `typed_calls.php read` | 11.25 | 20.66 | 21.02 |
| `typed_calls.php static` | 20.87 | 61.28 | 61.68 |
| `typed_calls.php setter` | 14.97 | 28.71 | 29.11 |
| `prop_write.php` | 3.61 | 9.36 | 9.28 |
| `prop_access.php` | 3.65 | 10.67 | 10.59 |
| `dynamic_prop_write.php` | 4.99 | 14.52 | 14.67 |
| `static_prop_write.php` | 3.49 | 10.32 | 10.34 |
| `method_call.php` | 10.46 | 21.34 | 21.72 |
| `func_call.php` | 12.20 | 42.75 | 43.61 |

Two writes to an interface property took 91.23% less time. Alternating
implementations took 85.36% less time and writes through an alias took
84.72% less. All three improved in every paired trial. Using the property
as a loop bound took 38.19% less time. The ordinary property write
improved by 0.87%. The `isset` test took 3.11% longer, function calls
took 2.00% longer and method calls took 1.78% longer.

Over 12 trials of the 19 standard microbenchmarks, geometric mean time
fell 1.76% to 2.694 times PHP's time. The cycle test, which assigns two
nullable object properties per iteration and checks the collection
counts, improved by 35.69%. Local variable writes in a function took
3.30% longer. Only string concatenation beat PHP.

Checksums matched in all nine frameworks. Geometric mean script time
fell 1.10% over nine trials and 0.89% over 15 more. In the longer run,
seven medians improved, led by PHP-Parser at 5.89% and CommonMark at
2.84%. WordPress took 2.35% longer and Twig took 0.28% longer. Wall
time fell 0.71% and peak RSS fell 0.07%. The ratios to PHP were 3.608
for script time, 1.706 for wall time and 1.340 for peak RSS. PHP
remained faster on every framework.

Across nine trials against `2e98cda5`, script time fell 22.32% and
wall time fell 15.81% by geometric mean. All nine workloads improved
against that revision. The largest reductions in script time were
43.06% for PHP-Parser, 36.04% for Twig and 31.32% for WordPress.

A separate 18 trials split the WordPress workload into three parts.
Scanning tags with `next_tag()` and reading the final HTML took 2.05%
longer over 230 iterations. Including the attribute edits took 2.25%
longer over 150 iterations. Applying the two filters alone to the input
HTML took 0.58% less time over 13,000 iterations. The complete workload
took 2.54% longer over 150 iterations and regressed in all 18 pairs.
The slowdown was already present when scanning without edits or filters.

Main-thread samples attributed to `run_ops_fast` itself accounted for
968 of 3,301 in CommonMark, 959 of 3,324 in Laravel Collections and
1,399 of 3,329 in PHP-Parser. These totals include inlined handlers.
Slot owner cleanup accounted for 65, 124 and 58 samples respectively.

### Property arguments and class constants

In a separate debug build, subtracting one WordPress iteration from nine
left 17,160 comparisons between a span's start and the parser position.
The same eight iterations made 3,760 prepared calls to `strspn`, 2,008 to
`strcspn`, 1,262 to `strpos` and 1,248 to `substr`. For 2,264 of the
`strspn` calls the arguments were a property, a literal and another
property.

The interpreter recognizes up to five consecutive positional arguments
drawn from locals, literals and simple property paths. It checks the
resolved builtin and its signature before evaluating the call. For a
defined scalar property it can borrow the value until the builtin
returns. The borrows end before the result is written. A hook, reference,
uninitialized property or invalid argument leaves the original call
sequence available for normal evaluation. Both string span functions
now share the byte scanner used by the ordinary builtin handlers.

An integer property comparison can consume another temporary, including
a value read from a second object. A taken backedge still checks for
interrupts before consuming the operands. The interpreter can also read
a string length or an array count directly from a declared property.
Class constant reads use the current visibility and called scopes,
including after rebinding a closure.

On ARM64 macOS the compiler had inlined the optional second compilation
tier into `run_ops_fast`. The release binary reserved 15,088 bytes of
native stack on entry even with JIT disabled. Keeping that compiler
entry out of line reduced the frame to 2,096 bytes, including saved
registers. An intermediate build borrowed the whole PHP frame for a
class constant and reloaded the slot pointer and length on each
dispatch. Across 15 trials the geometric mean framework time rose 1.11%.
Passing the two scopes separately allowed the slot borrow to span the
inner loop again.

The table shows median nanoseconds per iteration across 30 trials after
warmup, rotating PHP, the previous release and the new release through
all six orders with accelerators disabled. Each mode of
`property_arguments.php` and `class_constant_reads.php` checks the result
of 200,000 iterations. The `pair` mode branches on two integer properties,
`value` assigns the comparison to a local and `offset` compares an
arithmetic result against a property.

| Script and arguments | PHP | Before | After |
|---|---:|---:|---:|
| `class_constant_reads.php self` | 2.31 | 11.97 | 9.52 |
| `class_constant_reads.php named` | 2.32 | 14.09 | 10.76 |
| `class_constant_reads.php late` | 4.75 | 12.02 | 9.40 |
| `class_constant_reads.php label` | 5.03 | 25.30 | 22.16 |
| `class_constant_reads.php length` | 4.20 | 12.61 | 9.51 |
| `class_constant_reads.php count` | 4.82 | 12.32 | 10.25 |
| `property_arguments.php span` | 14.29 | 60.84 | 33.15 |
| `property_arguments.php skip` | 16.16 | 69.65 | 37.69 |
| `property_arguments.php single` | 19.02 | 74.88 | 37.37 |
| `property_arguments.php position` | 9.96 | 67.33 | 32.80 |
| `property_arguments.php slice` | 21.11 | 84.35 | 48.06 |
| `property_arguments.php pair` | 4.33 | 19.15 | 13.72 |
| `property_arguments.php value` | 7.43 | 21.25 | 17.71 |
| `property_arguments.php offset` | 3.60 | 16.18 | 11.15 |
| `builtin_arguments.php span` | 16.49 | 29.03 | 29.82 |
| `builtin_arguments.php prefix` | 11.53 | 25.09 | 24.90 |
| `builtin_arguments.php compare` | 28.17 | 71.85 | 70.32 |
| `prepared_calls.php builtin` | 8.96 | 56.76 | 56.53 |
| `prepared_calls.php nested` | 23.24 | 73.85 | 76.47 |
| `prepared_calls.php user` | 16.72 | 70.93 | 70.48 |
| `property_types.php bound` | 2.90 | 7.92 | 8.37 |
| `property_types.php less` | 3.15 | 8.75 | 9.46 |
| `property_types.php comparison` | 6.54 | 13.38 | 13.50 |
| `property_types.php alias` | 3.24 | 11.02 | 10.92 |
| `property_types.php class` | 11.78 | 19.38 | 18.91 |
| `property_conditions.php branch` | 3.12 | 8.28 | 8.29 |
| `prop_write.php` | 3.64 | 9.36 | 9.22 |
| `prop_access.php` | 3.69 | 10.77 | 10.62 |
| `func_call.php` | 12.26 | 44.43 | 42.78 |
| `method_call.php` | 10.57 | 22.01 | 21.94 |
| `string_dispatch.php slice` | 13.99 | 35.02 | 35.00 |
| `string_dispatch.php case` | 30.82 | 83.53 | 85.04 |
| `string_dispatch.php captures` | 227.92 | 335.56 | 337.48 |
| `string_dispatch.php offsets` | 191.89 | 557.16 | 625.88 |

Searching for a byte with a property offset took 51.28% less time,
comparing two integer properties took 28.34% less and fetching a named
class constant took 23.63% less. Each improved in all 30 pairs.
Comparing a local with a property took 8.11% longer and using a property
as a loop bound took 5.68% longer. The span test with ordinary arguments
took 2.74% longer. Matching with capture offsets took 12.33% longer,
compared with a 0.57% increase without offsets.

In 12 trials of the 19 standard microbenchmarks, geometric mean time
fell 0.80% to 2.679 times PHP's time. Function calls improved by 3.34%
and method calls by 0.34%. The largest increase was 1.42% for a builtin
call. String concatenation remained the only test faster than PHP.

All nine frameworks produced matching checksums. Geometric mean script
time fell 2.07% over nine trials and 2.34% over 15 more. In the longer
run seven scripts improved. WordPress took 12.48% less time, Symfony
YAML 2.81% less and Symfony Routing 2.51% less. Doctrine DBAL and
CommonMark took 0.22% and 0.21% longer. Wall time fell 1.57% and peak
RSS rose 0.16%. The ratios to PHP were 3.551 for script time, 1.677
for wall time and 1.346 for peak RSS. PHP was faster on every framework.

In a control with 20 measured trials per invocation, the capture offset
result varied with the path used to launch the same executable. The
relative release path gave a 10.22% increase and its absolute path a
1.09% increase. Copies of the two builds with equal-length paths gave
a 1.47% increase. These runs do not establish the cause of the variation.
The property offset passed to `strpos` took about 51% less time in all
three comparisons.

In 18 additional trials isolating the WordPress stages, scanning tags
and reading back the HTML took 14.93% less time. Scanning and editing
link attributes took 12.92% less time. The two filters alone took 0.05%
longer. The full script took 12.06% less time and improved in all 18
pairs.

Over nine trials against `2e98cda5`, geometric mean script time fell
23.59% and wall time fell 16.64%. All nine scripts improved. The largest
reductions in script time were 41.91% for PHP-Parser, 39.60% for
WordPress and 36.61% for Twig.

Main-thread samples attributed to `run_ops_fast` itself accounted for
986 of 3,306 in CommonMark, 911 of 3,295 in Laravel Collections and
1,360 of 3,312 in PHP-Parser. These totals include inlined handlers.
Slot owner cleanup accounted for 64, 107 and 58 samples respectively.

### Array iteration, parameter defaults and integer property updates

Subtracting the first iteration from nine iterations in a separate
instrumented build left 2,336 array iterator initializations in the
general handler for Laravel Collections. In PHP-Parser the difference
between two iterations and one included 10,600 optional parameter
receives and 14,109 property increments in the general handler.

The by-value array iterator can reuse the storage of a retired frame.
It checks for capacity and a free iterator slot before moving a
temporary array into the snapshot. Locals and literal arrays retain
their own handles. The general handler still releases the last owner
and handles by-reference iteration, object iterators and callbacks.

The first omitted argument that refers to a literal member of `self`
or `parent` evaluates the constant with the active scope and reports
any diagnostics. After successful evaluation the interpreter can
remember the declaration index for a scalar or interned string.
It checks the current scope on every hit and verifies the parameter
type before accepting the value. Throwing diagnostics leave the site
unresolved. The existing class constant cache clears these indices
at request boundaries.

PHP also interns class constant strings formed entirely from literal
fragments. A repeated call with a deprecated string constant as a
default demonstrated why this matters. PHP reported the deprecation
once for a concatenation of literals and on every call for a string
built from a runtime constant. The interpreter now makes the same
distinction. It retains the expression when any fragment is deferred.

A declared integer property can be incremented, decremented or updated
with a compound operator in the dispatch loop. Both dispatch paths use
the same checked arithmetic. Overflow, references, hooks, uninitialized
properties and visibility changes keep the original operands for the
general handler. Postfix updates return the previous value.

The HTTP comparison now disables OPcache and PCRE JIT explicitly on
both servers. PHP's built-in server can run OPcache even with CLI
caching disabled. That changed the number of deprecations for a
string default in the reference server.

Disabling OPcache also exposed a reference count difference when
an included file used a string defined by its caller. PHP copies
a shared string before interning it as a literal. The compiler now
keeps that literal separate from the caller's dynamic constant.
Already interned constants can still share their original buffers
on cold compilation and cache hits.

Inlining the iterator and property update handlers grew the ARM64
code for `run_ops_fast` from 69,472 to 71,960 bytes. In 12 trials,
the long array and object iteration tests took 9.10% and 9.17%
longer. A separate experiment handling numeric backward jumps in
the arithmetic handler grew the loop to 72,196 bytes and increased
geometric mean framework time by 0.23% over nine trials. Keeping
the general jump handler and moving both new handlers out of line
left 69,796 bytes in the dispatch loop.

The table reports median script times in milliseconds over 30 trials
after one warmup. The three binaries rotated through all six orders.
Both php-rs binaries used paths of equal length. The previous build
includes the property argument and class constant changes above.
All runs used ordinary interpreters with acceleration disabled.

| Workload | PHP | Previous | Current |
| --- | ---: | ---: | ---: |
| `property_updates.php prefix` | 4.06 | 13.20 | 9.82 |
| `property_updates.php postfix` | 4.69 | 16.08 | 11.39 |
| `property_updates.php local` | 4.23 | 13.59 | 9.88 |
| `property_updates.php compound` | 6.76 | 17.02 | 10.83 |
| `property_updates.php temporary` | 9.04 | 20.93 | 14.88 |
| `foreach_entry.php local` | 23.74 | 97.80 | 83.82 |
| `foreach_entry.php literal` | 22.64 | 92.94 | 78.53 |
| `foreach_entry.php property` | 24.91 | 102.75 | 89.29 |
| `parameter_defaults.php both` | 16.71 | 239.53 | 65.53 |
| `parameter_defaults.php parent` | 16.55 | 133.33 | 64.08 |
| `parameter_defaults.php explicit` | 16.73 | 61.95 | 62.24 |
| `parameter_defaults.php literal` | 16.57 | 58.75 | 58.77 |
| `foreach_values.php array` | 7.78 | 10.18 | 10.32 |
| `foreach_values.php object` | 7.90 | 10.74 | 10.77 |
| `foreach_values.php short` | 8.55 | 14.28 | 14.46 |
| `foreach_loop.php` | 3.15 | 9.87 | 9.92 |
| `func_call.php` | 12.29 | 42.85 | 43.23 |
| `method_call.php` | 10.63 | 21.84 | 21.94 |
| `frame_locals.php sparse 64` | 49.16 | 114.97 | 113.99 |

Omitting both class constant defaults reduced script time by 72.64%.
The five property updates improved by 25.64% to 36.40%. All six
workloads improved in every pair. Entering a short array iteration
took 13.10% to 15.51% less time. Traversing a longer array took
1.41% more time.

Across the 19 standard microbenchmarks, geometric mean script time
rose 0.40% in 12 trials to 2.701 times PHP's time. Builtin calls took
6.73% longer and temporary array writes took 6.73% less time. Only
string concatenation was faster than PHP.

All nine framework checksums matched. Compared with the previous
build, geometric mean script time fell 0.77% in nine trials and 1.13%
in 15 additional trials. All nine workloads improved in the longer
run, led by PHP-Parser at 4.15%. Wall time fell 0.88% and peak RSS
fell 0.31%. The ratios to PHP were 3.516 for script time, 1.662
for wall time and 1.344 for peak RSS.

After the dynamic constant fix, all 647 HTTP responses matched PHP
byte for byte. In nine trials against `2e98cda5`, the final release
build reduced geometric mean script time by 24.23% and wall time by
17.35%. Peak RSS fell 0.01%. PHP-Parser took 43.98% less script time,
WordPress 39.13% less and Twig 36.85% less. Script time was 3.528
times PHP's and wall time was 1.657 times PHP's. PHP remained faster
on every framework.

### Packed appends, array unpacking and mixed integer keys

An implicit append can fill the next bucket of a unique packed array
when both its logical capacity and its physical vector have room.
The interpreter checks the next numeric key against the length before
moving a temporary. A trailing deletion can leave a gap between those
two numbers. Growth still goes through the normal capacity check that
retires old bucket tokens. Self-appends and shared arrays still use
copy-on-write. A dynamic array literal with an implicit first key can
initialize its first bucket directly.

Unpacking a packed array into a private packed literal reserves room
for the live values once and skips deleted positions. Other array
sources use a snapshot so that replacing a string key can release the
old owner outside the source borrow. Array unpacking keeps a reference
when another owner exists. A generator yielding a reference contributes
the value at the time of each yield. Comparing the two forms separately
exposed both differences in the previous build.

Integer keys in mixed arrays now use an integer hash probe. Updating
an existing scalar can use this lookup even when the key is negative.
Writes through typed references and inserts still need the general
assignment handler.

Forcing the integer query into the dispatch loop increased the time
for four-element destructuring by 36.97% in 12 trials. Another build
kept the hash probe out of line and skipped a redundant temporary
release after destructuring. It improved that test by 2.20%, but
geometric mean framework time rose 0.47% in nine trials and 0.13% in
15 more. The selected build keeps the existing destructuring path.

The table shows median nanoseconds per iteration on ARM64 macOS over
12 trials after one warmup. PHP, php-rs at `3882f5da` and the current
build rotated through all six orders with acceleration disabled.
Each `array_append.php` iteration builds a whole array. The packed
input has 32 values, the sparse input has 28 and the mixed input has
four. Each `array_integer_keys.php` iteration reads or writes one key.

| Workload | PHP | Previous | Current |
| --- | ---: | ---: | ---: |
| `array_append.php packed` | 50.71 | 756.89 | 161.88 |
| `array_append.php prefix` | 56.59 | 797.95 | 185.45 |
| `array_append.php holes` | 49.31 | 696.57 | 149.23 |
| `array_append.php mixed` | 31.98 | 169.14 | 137.51 |
| `array_append.php local` | 193.75 | 885.12 | 583.07 |
| `array_append.php temporary` | 215.52 | 953.43 | 630.99 |
| `array_construction.php packed` | 23.37 | 98.31 | 77.02 |
| `array_construction.php mixed` | 26.24 | 114.31 | 116.77 |
| `array_construction.php list` | 16.76 | 46.05 | 48.60 |
| `array_write.php` | 3.01 | 10.23 | 10.64 |
| `dimension_reads.php hash` | 9.14 | 19.36 | 19.67 |
| `dimension_reads.php nested` | 10.13 | 30.76 | 31.11 |
| `dimension_reads.php packed` | 5.32 | 15.28 | 15.62 |
| `array_integer_keys.php indexed` | 5.79 | 34.35 | 20.23 |
| `array_integer_keys.php lookup` | 5.65 | 23.45 | 23.47 |

All six array append and unpack workloads improved in every pair.
Unpacking 32 values took 78.61% less time and integer updates in a
mixed array took 41.11% less. Integer lookup time changed by 0.07%.
Four-element destructuring took 5.54% longer.

The 19 standard microbenchmarks do not include the new append and
mixed integer key tests. All 19 medians increased in a separate
12-trial run, with the largest increase in array writes at 5.34%.
Geometric mean time rose 2.47% to 2.758 times PHP's. Only string
concatenation was faster than PHP.

All nine framework checksums matched. Geometric mean script time
fell 0.27% in nine trials and 0.41% in 15 additional trials. Six
workloads improved in the longer run, led by WordPress at 2.10%.
Wall time rose 0.07% and peak RSS fell 0.25%. The ratios to PHP
were 3.506 for script time, 1.661 for wall time and 1.340 for peak
RSS. PHP remained faster on every framework.

All 653 HTTP responses matched PHP byte for byte. A separate probe
found an existing difference when a missing key during destructuring
causes an error handler to throw. PHP releases the unread object in
the temporary array before entering the catch block. Both php-rs
builds released it later.

### Loop conditions, array callbacks and local destructuring

The interpreter previously recognized an increment, comparison and
branch by inspecting all three instructions each time. Opcode
preparation now records the backward target on an unused local update
when the next comparison and jump consume the expected operands.
This covers both ascending and descending loops. The comparison
retains the original operands for direct entry, include and eval.
Each iteration still executes the body, checks arithmetic overflow
and reads the current bound. A failed check after the update resumes
at the comparison. Every taken backedge still polls for events.

Fixed-size rows passed to ordinary user callbacks can fill the
callee's slots without first building a pending call. The builtin
retains its resolved callable and the frame owns its receiver, closure
and arguments. A scalar argument beyond the declared parameters stays
after the regular slots for reflection and backtraces. The direct and
general paths share nested execution and exception cleanup. Callbacks
that require reference diagnostics, magic calls, variadics and
generators still use general argument preparation.

For array filtering the interpreter takes one short borrow to capture
the original key, the argument and a token for the bucket. It releases
the borrow before calling PHP. If the callback accepts the element,
the interpreter reads its current value through the token. This matters
when a suspended callback lets another fiber finish a pending write.

When destructuring into a local, the assignment consumes the fetched
temporary. The compiler omits the following release for that temporary.
Nested source arrays and other write targets keep their own cleanup.
An integer write to a temporary array still separates a shared owner.
After separation it can overwrite a packed scalar without looking up
the bucket again. Writes to reference elements use normal assignment.

These measurements compare the release build at `8ce52a22` with the
working build on ARM64 macOS. The reference was PHP 8.5.14-dev. All
three ran with accelerators disabled, rotating through all six orders
for 12 trials after warmup. The table reports median nanoseconds per
iteration. Array callback timings are per input element, including
result construction and all comparisons in a sort.

| Workload | PHP | Previous | Current |
| --- | ---: | ---: | ---: |
| `empty_loop.php` | 1.88 | 3.69 | 2.86 |
| `arith_loop.php` | 2.62 | 6.87 | 5.83 |
| `func_call.php` | 12.28 | 44.94 | 43.70 |
| `method_call.php` | 10.57 | 22.75 | 22.12 |
| `array_write.php` | 3.00 | 10.53 | 9.90 |
| `temporary_array_write.php` | 27.74 | 118.50 | 91.55 |
| `loop_conditions.php up` | 2.66 | 5.02 | 4.02 |
| `loop_conditions.php inclusive` | 2.76 | 5.08 | 3.90 |
| `loop_conditions.php down` | 1.91 | 5.67 | 4.17 |
| `loop_conditions.php lower` | 1.92 | 5.90 | 4.00 |
| `loop_conditions.php tail` | 1.92 | 5.64 | 4.11 |
| `loop_conditions.php forward` | 2.75 | 7.19 | 6.49 |
| `numeric_dispatch.php predicate` | 7.92 | 10.17 | 9.46 |
| `numeric_dispatch.php branch` | 3.21 | 11.98 | 11.25 |
| `numeric_dispatch.php integer` | 16.27 | 49.44 | 48.62 |
| `array_construction.php list` | 17.07 | 47.82 | 44.18 |
| `dimension_reads.php packed` | 5.32 | 15.84 | 15.16 |
| `array_callbacks.php filter` | 21.08 | 91.24 | 75.48 |
| `array_map_callback.php single` | 16.02 | 73.59 | 60.94 |
| `array_map_callback.php pair` | 21.50 | 81.80 | 72.55 |
| `array_callbacks.php extra` | 23.21 | 97.73 | 80.13 |
| `array_callbacks.php reduce` | 16.68 | 68.93 | 56.16 |
| `array_callbacks.php find` | 18.66 | 80.25 | 68.41 |
| `array_callbacks.php sort` | 127.02 | 498.93 | 426.04 |

The six loop condition tests took 9.78% to 32.24% less time. The
seven callback tests improved by 11.31% to 18.53%. Four-element
destructuring took 7.61% less time. The build with only the counter
change had increased destructuring time by 14.89%.

Across the 19 standard microbenchmarks, 18 medians decreased. The
geometric mean fell 8.25% to 2.541 times PHP's time. The cycle
collector test took 0.49% longer. String concatenation was the only
test faster than PHP.

In 24 additional trials, destructuring improved in every pair and its
median time fell 8.21%. Temporary array writes improved in 23 of 24
pairs. The two medians were 118.21 and 92.53 ns, a decrease of 21.73%.
The median of the paired changes was smaller at 10.86%. The five
repeated callback workloads improved in all 24 pairs each.

All nine framework checksums matched. Geometric mean script time fell
0.09% in nine trials and 0.17% in 15 additional trials. Four workloads
improved in the longer run, led by PHP-Parser at 1.38%. WordPress took
1.19% longer. Wall time rose 0.13% and peak RSS rose 0.24%. The ratios
to PHP were 3.532 for script time, 1.674 for wall time and 1.342 for
peak RSS. In nine separate trials measuring a second pass in the same
process, script time rose 0.13% to 3.730 times PHP's. These runs
show no consistent change in overall framework performance.

The control-flow comparison covered 384 variations of counter direction,
prefix and postfix updates, mutable bounds and references. Both counter
directions reached the one-second execution limit. All 662 HTTP
responses matched PHP byte for byte. The pre-existing difference in
destructor timing for a throwing missing-key handler remained unchanged.
