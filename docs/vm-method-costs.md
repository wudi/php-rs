# What a cached method call costs

The [implementation follow-up](#implementation-follow-up-for-array-counts)
records the results of the subsequent change. The original study below
follows the [VM dispatch review](vm-dispatch-review.md) at `47551746`.
The evidence supports keeping the existing adjacent calls and empty-tail
scan. Two questions guide the experiments. **How soon can a method return?**
**How many slots does that path need?** The two questions are related.
A short path through a large function pays for a frame sized for every path.

## What changes when a shortcut is disabled?

Use one temporary release binary with five settings, chosen at VM startup.
Compare the second timed loop in fresh CLI processes. Each workload has a
discarded round followed by ten rounds. Rotate the five settings through all
positions, then repeat in reverse order. Compare every checksum with PHP
using the [interpreter settings](../tests/bench/frameworks.py). All 495
php-rs processes passed. The tests use the same inputs as the dispatch
review. This experiment measures sensitivity to removing existing code.
It cannot predict the gain from adding an optimization.

* **Default** keeps all paths, including the experimental switch checks.
* **Frame** exits the user-method leaf block in
  [`try_method_at`](../crates/php-engine/src/vm/calls_fast.rs) without a
  result. The normal argument checks, direct push and fallback remain.
  Reflection's earlier builtin path stays enabled.
* **Pending** lets the existing cached, non-static user-method initializer
  claim adjacent sites too. It builds a pending `Call` and resumes at the
  next instruction. Failed lookups take the general path. This also
  bypasses the adjacent reflection shortcut.
* **General** skips both specialized `InitMethodCall` arms in
  [`run_ops`](../crates/php-engine/src/vm/execute.rs).
  [`literal_method_call_for`](../crates/php-engine/src/vm/calls.rs)
  can still hit the same scoped method cache. `fuse_call_tail` can still
  consume sends. This setting changes more than the cost of cache lookup.
* **Full scan** leaves all calls enabled and disables the eight-slot
  empty-suffix check for slices of at least 32 slots in
  [`reset_slot_owners`](../crates/php-engine/src/kernel/vec.rs).
  This affects every user of that routine, including non-frame buffers.

The first column of numbers is the default median in milliseconds.
Other columns give the change in median elapsed time from that default.
A positive number means slower. The settings overlap. Do not add columns.

| Component | Default ms | Frame | Pending | General | Full scan |
| --- | ---: | ---: | ---: | ---: | ---: |
| CommonMark | 123.20 | +2.99% | +7.13% | +9.78% | −0.03% |
| DBAL | 25.78 | +1.44% | +2.37% | +4.38% | +0.99% |
| Laravel | 25.39 | −0.18% | +0.59% | +0.72% | −0.06% |
| PHP-Parser | 71.71 | 0.00% | +0.87% | +2.54% | +1.57% |
| Expressions | 24.18 | −0.95% | +0.39% | +1.34% | +0.37% |
| Routing | 27.06 | +3.25% | +11.17% | +14.37% | −0.06% |
| YAML | 268.27 | −0.20% | +2.25% | +3.81% | +1.43% |
| Twig | 78.33 | +0.71% | +3.07% | +3.44% | +5.32% |
| WordPress | 67.30 | −0.59% | +8.29% | +11.51% | +6.73% |
| Geometric mean | 55.92 | +0.71% | +3.95% | +5.67% | +1.78% |

Across the first and last five rounds respectively, General cost 5.77%
and 5.56% more, Pending 3.97% and 3.65%, Frame 0.92% and 0.53%, and Full
scan 1.89% and 1.62%. These are order checks on one machine. Even with
identical machine code across settings, branch direction, guard overhead
and thermal variation remain. In particular, Frame shifted WordPress by
−0.59% despite zero observed warm frameless calls. Treat small differences
cautiously. The temporary switches are absent from the delivered VM.

## Where calls go

The separate profiling build counts the four exits from the outer
`InitMethodCall` match. Direct pushes a user frame. Frameless finishes in
the adjacent handler, including eligible builtin shortcuts. Pending saves
a cached user call for later sends. General reaches ordinary dispatch.
The profiler checks that they partition the outer count in each process.
The table subtracts one-pass counts from two-pass counts. **Zero** is a
subset of Direct with an implicit receiver, no supplied arguments and
a declaring class matching the receiver class. It can include optional
parameters whose defaults still need to execute.

| Component | Direct | Frameless | Pending | General | Zero |
| --- | ---: | ---: | ---: | ---: | ---: |
| CommonMark | 167,368 | 108,265 | 55,900 | 22,467 | 34,074 |
| DBAL | 13,588 | 5,197 | 4,800 | 4,015 | 2,000 |
| Laravel | 2,394 | 100 | 15,100 | 6 | 300 |
| PHP-Parser | 31,877 | 5,074 | 38,788 | 28,825 | 0 |
| Expressions | 9,421 | 798 | 1,600 | 816 | 800 |
| Routing | 57,823 | 27,971 | 10,400 | 126 | 17,969 |
| YAML | 329,560 | 0 | 40,800 | 23,240 | 307,218 |
| Twig | 10,498 | 34,500 | 47,500 | 502 | 0 |
| WordPress | 232,950 | 0 | 150 | 300 | 208,983 |
| Total | 855,479 | 181,905 | 215,038 | 80,297 | 571,344 |

Of 1,090,967 attempts at an adjacent call, 53,583 went on to general
handling. Reasons include a cold site, an ineligible target, an argument
requiring ordinary evaluation or an interrupt. Counts alone cannot split
these reasons. Among direct pushes, 139,205 entered before completing the
receive sequence for supplied arguments. The profiler compares the initial
instruction pointer with the number of supplied arguments.

A separate trace grouped successful pushes within each workload by caller
file, function start line, instruction offset and source line. Of 855,479
pushes, 832,185 (97.3%) came from locations where the trace saw just one
combination of caller scope, receiver class and resolved method. This
remains 831,493 when requiring at least 100 pushes at a location. Source
locations can alias, and the trace excludes failed attempts, pending calls
and frameless successes. It provides no guarantee that a site will remain
monomorphic. Keep runtime checks for the class and scope.

The zero-argument subset accounts for 66.8% of direct pushes, but YAML and
WordPress alone supply 90.3% of that subset. PHP-Parser frequently calls
inherited implementations. A shortcut that assumes the declaring class
always matches would miss that workload. Routing and CommonMark benefit
from the existing frameless path. WordPress benefits from direct pushes
even though the frameless counter stays at zero.

## Inspect the first branch before specializing a whole call

In separate copies of the corpus, count entry to a hot method and the
taken edge of its first conditional. Reset both counts at each loop.
The pinned PHP interpreter and php-rs agreed on counts and application
checksums. These source probes include all invocation paths, which explains
the small differences from the successful direct-push trace.

| Method | Direct pushes | Calls in second loop | Early returns | Condition |
| --- | ---: | ---: | ---: | --- |
| Routing `Route::compile` | 11,510 | 11,520 | 11,520 | Compiled route already set |
| CommonMark `Cursor::getNextNonSpacePosition` | 12,894 | 12,900 | 7,000 | Cached position already set |
| WordPress `WP_HTML_Tag_Processor::class_name_updates_to_attributes_updates` | 42,360 | 42,450 | 42,450 | No queued class updates |

Routing took the early return 11,478 times in the first loop. The other
42 calls did real compilation. CommonMark missed the guard 5,900 times
in each loop. WordPress exercises the empty queue throughout this fixture.
Any optimization needs a nonempty queue control with visible mutations.

The existing [leaf recognizer](../crates/php-engine/src/opcode.rs) supports
a negated property followed by a constant return. Its
[`EmptyPropertyReturn` handler](../crates/php-engine/src/vm/calls_fast.rs)
requires an untyped return and a cached, empty array. WordPress uses a
strict comparison of a count with zero and declares a void return.
The existing handler recorded zero hits across these nine warm loops.
The other two methods test for a non-null property and return that same
property on the taken edge. The slow path of each can execute arbitrary
PHP. Matching a PHP source string would be insufficient.

### Does avoiding the call help?

In private copies of the WordPress processor, guard each of the four
calls to the update method with a nonzero count check. Keep the original
callee intact on the taken edge. A second variant tests the array directly.
Use the standard fixture and a control that calls `add_class` on each
matched anchor. In the control 2,250 of 42,450 entries performed updates.
Check the tag count, output length and a hash of the last edited HTML
against PHP. Both engines agreed on branch counts and outputs.

Run each variant in a fresh process, discard one round and rotate the
order for twelve rounds per engine and fixture. Repeat with the final
ordinary release. The table shows second-loop medians for php-rs in ms.

| Fixture | Original A / B | Caller checks count A / B | Caller checks array A / B |
| --- | ---: | ---: | ---: |
| Standard | 68.557 / 68.077 | 66.544 / 66.041 | 66.636 / 65.709 |
| Class edits | 88.193 / 87.175 | 86.084 / 85.363 | 86.067 / 84.879 |

The count check reduced time 2.94% and 2.99% on the standard fixture,
and 2.39% and 2.08% with edits. It beat the original in all 48 paired
rounds. PHP also benefited from the source change. This measures the value
of avoiding the call on these inputs. A VM implementation would still
need target, property and observer checks. The input variants change the
caller bytecode and cannot establish a VM speedup or general equivalence.

## What frame cleanup actually sees

At [`pop_or_recycle_frame_used`](../crates/php-engine/src/vm/calls.rs)
the profiler reads the clamped stack range or the full heap buffer, after
releasing a borrowed receiver and before resetting storage. The 1,831,945
observations include all kinds of calls passing that point. They cannot
be paired one-to-one with the 1,997,543 frame constructions. For example,
exceptional unwinds can pop frames directly.

| Observation | Count | Share |
| --- | ---: | ---: |
| Stack-backed observations | 1,829,245 | 99.85% of observed frames |
| Frames containing at least one owning value | 1,168,959 | 63.81% of observed frames |
| Temporary slots | 46,355,068 | 83.75% of 55,347,742 visible slots |
| Undefined temporaries | 45,818,875 | 98.84% of temporary slots |
| Contiguous undefined suffix | 41,689,445 | 75.32% of visible slots |

A temporary can be consumed before return. Its final tag cannot prove it
was never written. The stack allocator can also expose an already-cleared
range without initializing each slot at entry. The suffix count measures
layout at retirement, including groups already handled efficiently by the
reset routine. It gives neither the number of stores nor recoverable CPU
time. Direct calls to WordPress `parse_next_tag` alone account for 20,991
pushes × 266 slots. Twig has 14,124,015 visible slots at retirement, yet
its direct instance-method pushes account for only 162,474 nominal slots.
The two counters have different populations. Restricting a cleanup
experiment to adjacent instance methods would miss most of Twig.

## Experiments to carry forward

1. Profile guarded returns at the resolved method. Use the existing
   four-entry scoped cache. Test a compact description of a pure prefix
   with a single success edge. Verify the same declared property on both
   reads, the actual branch target, the return type and the precise
   builtin identity of any count operation. Admit only a plain array
   for the count test. Keep references, hooks, lazy objects, uninitialized
   slots, user callbacks, observers and pending events on the ordinary
   path. On a miss leave every operand untouched and start at the original
   entry. Retain receiver lifetime, stack checks, GC and timeout semantics.
2. For large frames, test a compiler-proved bound on slots needing reset at
   each ordinary return. Include all predecessor writes, loop backedges,
   argument storage, CV aliases and handlers. Fall back to the full range
   whenever proof fails. Keep owner destruction in slot order and retain
   the existing unwind guard. The [temporary allocator](../crates/php-engine/src/compile/slots.rs)
   already restricts reuse to preserve that order. No runtime high-water
   update on every write should be assumed free.
3. Evaluate both separately against the unmodified release. Require a
   repeatable gain on whole workloads, unchanged diagnostics and checksums,
   and controls for mixed receivers, cache misses, throws, destructor
   reentry and warm worker state. Include the cost of extra metadata and
   compilation. The original study collected its measurements before the
   array-count optimization below.

## Implementation follow-up for array counts

A subsequent compiler and VM change handles the empty update queue in WordPress.
The [recognizer](../crates/php-engine/src/opcode.rs) verifies a leading
read of a literal property on the implicit receiver, a dedicated `Count`,
strict identity with integer zero in either order, a conditional jump over
one literal return and the data flow between those instructions. The
[compiler](../crates/php-engine/src/compile/expr.rs) emits `Count` only
after validating the builtin identity of `count` or `sizeof`. The existing
compiled cache records that dependency.

On a scoped, direct method hit the [VM](../crates/php-engine/src/vm/calls_fast.rs)
requires a final class or final/private instance method, no arguments or
parameters, a non-temporary receiver and a cached plain array. The method
must have no declared return type or return null under a void declaration.
The existing checks for hooks, events, stack space, observers and safe
result storage still apply.

* An empty array returns the literal without a frame.
* A nonempty array gets the usual frame at the verified jump target.
  The count and comparison have no live outputs beyond the branch.
  This lets the tail perform mutations, throw and expose its real backtrace.
  The older negated-property pattern still enters at zero on a miss.
* An unknown slot, a reference or a `Countable` object executes the original
  method from its entry. User callbacks and diagnostics remain observable.

The [profile counters](../tests/bench/vm_dispatch.py) recorded 42,360
additional frameless returns on the standard WordPress loop. Frame
constructions fell by 42,360, and the visible slot count at retirement
fell by 2,075,640. The other eight workloads recorded no hits. The class
edit control recorded 40,117 frameless returns and 2,250 nonempty resumes.
These counts measure completed shortcuts. A call may still use the regular
path, for example at a timer poll boundary.

### Release comparison

Compare the unmodified release `f1f9fe29396d` with `e23c74c9b390` on the
same machine and corpus. Each series rotates PHP, baseline and candidate
in fresh processes for nine measured rounds after a discarded warmup.
Negative percentages mean less elapsed time. The cold measurement covers
the first script loop. Warm A and B cover the second loop in separate series.

| Time change | Cold | Warm A | Warm B |
| --- | ---: | ---: | ---: |
| WordPress | −2.00% | −1.80% | −1.11% |
| Nine-component geometric mean | −0.368% | −0.287% | −0.019% |
| Median whole-process change | +0.003% | −0.137% | +0.163% |
| Median peak RSS change | 0.000% | +0.053% | 0.000% |

The WordPress control that queues class edits improved 2.01% and 1.53%.
It verified the tag count, total output length and last edited HTML hash.
The benefit is concentrated in one application. The tiny aggregate change
in the second warm run provides little evidence of a general throughput gain.
DBAL took 0.70% and 1.02% longer in the warm comparisons.

### Why the nonempty edge matters

The first variant checked frame and observer state before looking at the
array and repeated the test in the callee on a miss. The always-nonempty
loop regressed 7.65% and 8.42%. Checking the array first reduced the
regression to 3.95% and 3.74%. Resuming at the branch target removed
that repeated work. The [control loop](../tests/bench/empty_property_return.php)
uses one call site for all data shapes.

The table compares equal-length executable paths. The two path columns
cross the baseline and candidate with the longer absolute and shorter
relative paths, using ten rounds each. The last column is the median of
16 changes with equal-length paths, four rounds per padding size and
`ZZPAD` lengths from 0 to 15,360 bytes in increments of 1,024. The
padded runs use 100,000 calls or 50 WordPress iterations.

| Input | Long paths | Short paths | Padded median |
| --- | ---: | ---: | ---: |
| Empty | −46.74% | −46.17% | −46.26% |
| Nonempty | −0.93% | −1.29% | −1.34% |
| Alternating | −30.00% | −29.71% | −29.24% |
| Countable | +2.15% | +1.85% | +1.56% |
| WordPress | −1.91% | −2.09% | −1.83% |

**Remaining cost.** The Countable loop regressed at every padded placement
by 0.91% to 2.23%. Both builds executed all callbacks. The initial unequal
path comparison reported +10.58% and +10.64%. With the same baseline binary
alone, changing the path shifted the median from 30.995 to 33.872 ms.
The path comparison explains much of the original difference. It does not
remove the cost of trying an ineligible property. All four other inputs
improved at every padded placement.

### Checks for the array-count change

The default release and WASI SDK 27 release built successfully. Formatting
and all three workspace Clippy configurations passed. The optimized engine
unit and integration run passed 434 tests with one ignored. The 258 focused
repository cases passed. The HTTP and FPM cache checks matched 890 and 156
responses respectively.

The [focused case](../tests/cases/oop/empty_property_return.php) matched
PHP and the baseline in merged output and exit status. The profile check
observed six empty returns and four nonempty resumes, including a throwing
tail with a backtrace and a finally block. With PCOV or Xdebug line
coverage active, both shortcut counts were zero and the condition,
early return and nonempty body all recorded hits.

The upstream property hook, return type and fiber suites recorded 413
passes, six skips and three strict failures. On individual replays, PHP,
the baseline and the candidate all exited with status 255. The two fiber
OOM cases differed only in allocation sizes and the asynchronous signal
case only in the process ID.

## Reproduce the persistent counters

Use the [same corpora and toolchain](vm-dispatch-review.md#reproduction).
The self-test runs without framework corpora. The JSON file retains both
processes, signed differences, fingerprints and checksums. The timing and
source probes above used disposable builds and copies of the inputs.
The SHA-256 prefixes are `e6b64e54a15b` for the five-setting experiment,
`1ca5e5df01f7` and `f1f9fe29396d` for the ordinary releases in A and B,
and `1b651201245b` for the original profile build. The follow-up used
`2387a9b6ce4d` for its profile.

```sh
out=$(mktemp -d)
cargo build --locked -p php-cli --bin php-rs --features php-engine/vm-profile
PHP_RS=target/debug/php-rs python3 -I tests/bench/vm_dispatch.py --self-test
PHP_RS=target/debug/php-rs python3 -I tests/bench/vm_dispatch.py --calls --json "$out/calls.json"
```

For a release comparison, save the unmodified executable in `$out/base`.
Build the candidate with `cargo build --release --locked` and use the
same paths and corpus for all rounds.

```sh
for run in warm repeat; do
    python3 -I tests/bench/frameworks.py --interpreter-only --baseline "$out/base" \
        --warm -r 9 --trials "$out/$run.json"
done
python3 -I tests/bench/frameworks.py --interpreter-only --baseline "$out/base" \
    -r 9 --trials "$out/cold.json"
python3 -I tests/bench/framework_pairs.py --strict "$out"/{warm,repeat,cold}.json
for mode in empty nonempty mixed countable; do
    PHPRS_BENCH_WARM=1 target/release/php-rs -n tests/bench/empty_property_return.php "$mode"
done
```

### Checks for the original study

The default and WASI release builds, formatting, all three workspace
Clippy checks and both profile checks passed. The release engine suite
passed 340 tests with one ignored. The 99 focused differential cases and
97 upstream argument and call tests passed. The HTTP and FPM checks
matched 887 and 153 responses. The earlier review records separate
strict differences in the upstream fiber suite.
