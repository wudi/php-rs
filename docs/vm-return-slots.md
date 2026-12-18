# How much of a frame must a return clear?

This experiment follows the [array-count change](vm-method-costs.md#implementation-follow-up-for-array-counts).
The previous release already skips groups of eight undefined slots at the
end of large frames. It still reads every tag in those groups. Can the
compiler prove that some of these slots were never touched?

## What the compiler can prove

After physical slot numbering, keep every compiled variable and every
temporary mentioned by either input or the output of an instruction that
could already have executed. Some instructions mutate an input. Examining
results alone would miss these writes.

For an ordinary return, every earlier instruction is a possible predecessor.
A later instruction can precede the return only if execution travels back
over it. A reverse scan merges overlapping backward jump intervals and
tracks the highest referenced slot in each reachable suffix. A forward
scan combines that bound with the highest slot in the lexical prefix.
This overestimates possible use. It takes two linear scans and no scratch
allocation. Any new instruction that can resume at an earlier offset needs
to be covered by the [edge classifier](../crates/php-engine/src/compile/slots.rs)
or excluded from the analysis.

The compiler stores the number of untouched trailing slots in the existing
`Return.jmp` field. Zero retains the full range. No instruction grows and
no per-write bookkeeping is needed. The pass skips main bodies, generators,
functions with exception regions, frames below 32 slots and bodies with
fewer than eight temporaries. The VM uses the hint on ordinary inline
returns only. A forwarded return resets the bound for the caller. Extra
scalar arguments keep the full length. Heap frames retain normal cleanup.
The allocator releases the full reservation even when the visible prefix
shrinks. Owner order and the unwind guard stay unchanged.

## The first version traded reads for writes

The first release (`3ef0e8a2a222`) used the general vector shortening
operation. That clears `FLAG_UNDEF_TAIL` because a pop or move can leave
uninitialized bytes. The [stack destructor](../crates/php-engine/src/kernel/vec.rs)
then wrote `Undef` to every hidden slot. At 480 temporaries, 200,000 early
returns went from 21.305 to 24.905 ms (+16.90%). The two warm framework
means rose 0.33% and 0.60%. This version was rejected.

The corrected clamp preserves the existing flag. It never sets a cleared
flag. The debug assertion checks every skipped slot, and a kernel test
checks both fresh reservations and a previously popped value before reuse.
Both versions produced identical warm profiles on all nine workloads.
The counters measure the slice passed to cleanup. They cannot distinguish
the hidden writes in the first version.

## Coverage

The [dispatch tool](../tests/bench/vm_dispatch.py) subtracts one-pass
counts from two-pass counts. The baseline observed 53,272,102 slots
across 1,789,585 frame retirements. The candidate exposed 49,949,665,
a reduction of 3,322,437 (6.24%). In each workload the reduction was
identical for total slots, temporaries, undefined temporaries, undefined
slots and contiguous undefined suffixes. All other event counts agreed,
including the 2,714,121 slots holding owners. These totals weight the
individual programs by their event counts. The timing comparison weights
each program equally.

The remaining suffix contains 36,291,368 undefined slots. Many temporary
values have already been consumed. An undefined tag at return cannot by
itself prove a slot was never written. The next useful measurement would
separate proven final takes from values retained across calls, branches
and exceptional exits, before adding any more lifetime tracking.

## Paired releases

The base and corrected candidate have SHA-256 prefixes `e23c74c9b390`
and `da55d65517fb`. The profile builds are `2387a9b6ce4d` and
`85377725feaf`. Each series rotated the two default release executables
and the pinned PHP CLI through all three positions. Discard one round
and take nine measurements. The warm columns use the second loop in
each process. Cold measures the first timed loop. Positive changes mean
longer elapsed times. All 810 launches passed strict result checks.

| Component | Slots omitted | Share of original | Warm A | Warm B | Cold |
| --- | ---: | ---: | ---: | ---: | ---: |
| CommonMark | 566,700 | 15.49% | +0.60% | −0.51% | −0.41% |
| DBAL | 400 | 0.17% | −0.15% | +0.46% | +0.03% |
| Laravel | 0 | 0% | +0.76% | +0.11% | +0.72% |
| PHP-Parser | 17,670 | 0.53% | +0.85% | −0.41% | +0.54% |
| Expressions | 76,307 | 7.33% | +0.16% | +0.24% | +0.12% |
| Routing | 6,800 | 0.70% | +0.51% | −0.02% | +0.74% |
| YAML | 753,200 | 4.05% | +0.17% | +0.31% | −0.05% |
| Twig | 803,000 | 5.69% | +0.87% | +0.40% | +0.45% |
| WordPress | 1,098,360 | 11.15% | −0.81% | −1.34% | −0.72% |
| **Geometric mean of time ratios** | | | **+0.33%** | **−0.09%** | **+0.16%** |

Median process wall ratios changed by +0.19%, +0.08% and +0.22%.
The corresponding median peak RSS ratios changed by −0.05%, −0.19%
and −0.04%. The corrected release still took 3.66× and 3.65× the PHP
time in the two warm runs. The evidence supports a specific improvement
in large early returns. It does not establish an overall speedup.

## Isolated controls

The [probe](../tests/bench/return_slots.php) fixes the three local slots,
varies the number of temporaries in a later expression sequence and
compiles the body once before timing. The mixed loop runs that sequence
once per 64 calls. Eight temporaries leave the frame below the threshold,
and 520 exceed the stack allocator's 512-slot limit.

| Path | Temps | Calls | Base ms A | Candidate ms A | Change A | Change B |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Early | 8 | 200,000 | 13.932 | 13.922 | −0.07% | −0.10% |
| Early | 32 | 200,000 | 13.776 | 13.244 | −3.86% | −3.87% |
| Early | 128 | 200,000 | 15.482 | 13.236 | −14.51% | −14.73% |
| Early | 480 | 200,000 | 21.429 | 13.247 | −38.18% | −38.00% |
| Mixed | 128 | 100,000 | 9.305 | 8.272 | −11.10% | −11.86% |
| Late | 128 | 5,000 | 5.368 | 5.456 | +1.64% | −0.96% |
| Early | 520 | 50,000 | 10.808 | 10.803 | −0.05% | +1.38% |

A separate stress test evaluated a generated static closure 400 times in
each timed loop. The final closure ran outside the timer to verify its
result. The nine-round medians for 8, 32 and 128 temporaries changed by
−1.54%, +0.78% and +2.26%. This includes parsing, compiling and replacing
the closure. At 128 temporaries the extra 0.611 ms per 400 evaluations
works out to 1.53 µs each. That is roughly 136 early calls at the observed
11.23 ns saving per call in series A. This is a scale comparison between
two synthetic tests. A cached application may compile a function only once.

## Sensitivity to process layout

Vary the length of one environment variable from 0 to 15,360 bytes in
1,024-byte steps. Use equal-length executable paths, alternate the order
of the releases four times per setting and check each result against PHP.
Compare the second-loop medians at each setting. These are 16 launch
conditions on one machine. They do not guarantee specific stack addresses.

| Path | Median time change | Range | Faster settings |
| --- | ---: | ---: | ---: |
| Early, 8 | 0.00% | −0.34% to +0.67% | 8/16 |
| Early, 128 | −15.12% | −15.93% to −13.68% | 16/16 |
| Late, 128 | +0.03% | −3.43% to +2.79% | 8/16 |
| Early, 520 | +0.14% | −0.70% to +1.55% | 5/16 |
| WordPress | −1.27% | −2.14% to −0.06% | 16/16 |
| Twig | +0.54% | −0.45% to +1.69% | 3/16 |
| CommonMark | −0.60% | −1.54% to −0.03% | 16/16 |

**Decision.** Keep the candidate experimental. WordPress and CommonMark
benefit across the padded launches, but Twig regresses in 13 settings and
in both ordinary warm series. Even Laravel, which omitted zero slots,
moved between releases. Changing a shared return path can affect code
generation at unrelated sites. Isolate the extra work on returns with a
nonzero bound and compare Twig against a same-binary control before
considering broader use.

## Compatibility and reproduction

The [focused case](../tests/cases/functions/return_slot_bounds.php)
exercises a 74-slot function. The first return skips 65 slots and the
return reached by chained backward jumps skips only two. A smaller caller
forwards the result. Extra arguments, reordered named arguments and local
destructor order are observable. The reference, baseline, debug profile
and corrected release produced identical merged output and status. Another
60 generated functions took 480 bounded paths through shuffled labels and
backward jumps. All four executables matched on output and status.

The optimized engine suite passed 436 tests with one ignored. The 292
focused differential cases passed, as did 148 cases with debug assertions
enabled. The HTTP and FPM checks matched 893 and 159 responses respectively.
The release and WASI SDK 27 builds, formatting, three workspace Clippy
configurations and the dispatch self-test passed.

Upstream function arguments, return types and fibers recorded 239 passes,
three skips and three strict failures. In isolated replays of the failures,
both releases and PHP exited with status 255. The two fiber OOM messages
differed only in allocation bytes. The asynchronous signal trace differed
only in the PID. The original strict verdicts remain failures.

Use the [release and profile instructions](vm-method-costs.md#reproduce-the-persistent-counters)
with a saved baseline. Run the following for each release to check the
isolated inputs. The timing table uses nine measured rounds after one
discarded round per input, with PHP included in the rotation.

```sh
export PHPRS_BENCH_WARM=1
for width in 8 32 128 480; do
    target/release/php-rs -n tests/bench/return_slots.php early "$width" 200000
done
target/release/php-rs -n tests/bench/return_slots.php early 520 50000
target/release/php-rs -n tests/bench/return_slots.php mixed 128 100000
target/release/php-rs -n tests/bench/return_slots.php late 128 5000
```
