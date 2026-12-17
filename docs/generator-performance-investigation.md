# Generator resumption and framework costs at e93fdc42

The strongest explanation for the depth penalty is the work done **between
two yields**. Identical output, instruction counts and frame counts can
give substantially different runtimes. For a computed value, php-rs can
visit every parent on the way into and out of the leaf. PHP can link
the active leaf to a placeholder for the trace. Both engines still have
to preserve the entire logical stack.

On the standard Twig input, eliminating the inheritance and block structure
in a diagnostic template saved 18.5 µs out of 162.4 µs. Replacing all
120 successful attribute calls by direct indexing saved 35.6 µs. The
largest combined control still used 93.6 µs, nearly three times the
32.5 µs target. On WordPress, removing 141 wrapper calls alone gave no
repeatable gain. These comparisons rank experiments. Several change
observable PHP behavior and would be invalid as general optimizations.

## Scope and method

Use the [VM baseline](vm-performance-investigation.md) and
[benchmark setup](performance-roadmap.md) on the same M4 Pro. The
unchanged release at `e93fdc42` has SHA-256
`fbcd8aeae7b7f1d98c97505f73e1c65558b50f527eea54238949be6d76e05498`.
The reference is PHP 8.5.14-dev at `50207d1f5ad`. Both use `-n` with
OPcache, JIT and PCRE JIT off. All substitutions below ran in memory
in fresh CLI processes. Installed dependencies and engine sources were
unchanged by this investigation.

Report median time per operation in the second of two loops. Discard
one process pair, then run nine pairs, reversing engine order each round
and rotating case order. Run selected comparisons again over seven pairs.
Prepare data, compile templates and evaluate variants before timing.
For rendering, compare the total size and final HTML digest across timed
passes and check SHA-256 over the serialized sequence of **all** pages
in a separate run. Compare WordPress tag counts and complete output
digests. Generator probes check the sum and final value or cursor state.
A separate vm-profile executable measures counts by differencing runs
of two lengths and dividing by the extra operations across both loops.
Clones count handle operations. They do not indicate a full object copy.
Other builds ran during parts of the measurements. Treat small differences
and differences of medians cautiously.

## A controlled change of one suspension boundary

Use a function that delegates to itself d times with `yield from`.
Consume the root by value in `foreach` and add every item. A one-value
leaf costs 405 ns at d = 0 and 24,590 ns at d = 64 in php-rs, including
creation and teardown. A separate leaf with a counted loop yielding
0 through 511 amortizes that fixed work.

| Depth | php-rs ns/value, 512 values | PHP ns/value, 512 values |
| ---: | ---: | ---: |
| 0 | 79.2 | 16.8 |
| 1 | 98.8 | 20.3 |
| 4 | 147.5 | 20.5 |
| 8 | 208.0 | 20.8 |
| 9 | 233.9 | 20.9 |
| 16 | 339.4 | 22.1 |
| 32 | 609.6 | 23.0 |
| 64 | 1,133.7 | 26.8 |

For a tighter control, set `$x = 7` and repeat a group of eight yields
64 times. In one version compute `$x + 0` on the first yield, in the
other on the second. The other seven yield `$x`. Both return 512 sevens.
The disassemblies have identical slot counts and opcode histograms.
Only instructions 13–16 differ, including the temporary numbering.

| Depth | php-rs first / second, ns/value | PHP first / second, ns/value | Extra KernelRc clones per chain |
| ---: | ---: | ---: | ---: |
| 0 | 36.8 / 44.6 | 16.2 / 16.4 | 128 |
| 4 | 49.4 / 65.4 | 20.1 / 21.2 | 384 |
| 16 | 82.6 / 121.3 | 21.4 / 22.4 | 1,152 |
| 32 | 126.1 / 196.7 | 23.2 / 24.0 | 2,176 |
| 64 | 210.8 / 345.2 | 26.6 / 26.7 | 4,224 |

The loop back edge already needs VM execution before the first yield.
Placing the addition second forces one more trip through the VM in
each group. Every row adds exactly **64 × (d + 2)** handle clones and
zero new frames. At depth 64 the extra per-value time is 134.408 ns.
Subtract the depth-zero delta of 7.764 ns, multiply by eight values
per group and divide by 64 parents. That gives **15.83 ns per parent
per extra full resume**. The corresponding estimate at depth 32 is
15.70 ns. With all eight values computed the depth-32 result reaches
622.4 ns/value. With none computed it is 127.8 ns/value.

### Why the two interpreters diverge

- [By-value iteration](../crates/php-engine/src/vm/iter.rs#L826) tries
  `gen_fetch_parked`. [The parked path](../crates/php-engine/src/vm/generator.rs#L133)
  can consume an optional `Free` and then a simple `Yield` of a plain
  local or literal. It also handles special array cases. An intervening
  `Add` fails that test. The fast path validates the sequence before
  committing any state.
- [Regular resume](../crates/php-engine/src/vm/generator.rs#L519)
  descends through delegates, collects parent handles, lifts each
  parent frame for PHP execution and parks the frames again on yield.
  [The parent list](../crates/php-engine/src/vm/generator.rs#L90)
  holds eight entries inline. The slope is already visible below eight.
  Increasing that capacity cannot remove the per-parent work.
- In the pinned reference, `Zend/zend_generators.h:117–135` checks a
  cached root and repairs the path when necessary. In
  `Zend/zend_generators.c:762–815`, resume links the executing frame
  through `execute_fake` for a delegated trace. Completion, errors and
  sharing still require extra work. The measurements concern a stable
  chain between yields.

### An independent source of repeated traversal

There is [one shortcut per VM](../crates/php-engine/src/vm/mod.rs#L509).
[The root and leaf are weak](../crates/php-engine/src/vm/generator.rs#L81).
Entering `gen_resume_inner` clears the shortcut even for an unrelated
generator. Isolate that effect with a leaf doing `yield from $items`
over 8,192 integers and two independent, rewound generators, b and p.

1. Iterate the delegated chain, sum each value and call `$p->current()`.
   Iterate the array separately and call `$b->next()` per value.
2. Swap only those two calls. The same number of reads and advances
   take place, with identical checks on the sum, last value, b at end
   and p still at zero.

| Depth | php-rs read / advance inside, ns/item | PHP read / advance inside, ns/item |
| ---: | ---: | ---: |
| 0 | 301.1 / 302.6 | 38.8 / 38.7 |
| 1 | 303.0 / 322.9 | 42.9 / 42.5 |
| 8 | 302.7 / 357.4 | 42.5 / 43.3 |
| 32 | 303.8 / 496.2 | 42.7 / 42.8 |
| 64 | 306.2 / 643.4 | 43.6 / 43.3 |

At depth 64 every paired difference exceeded 324 ns/item. A second
512-item probe without the extra current reads also showed a penalty
from interleaving, 553.1 vs 223.6 ns/item. Losing the leaf shortcut can
require descent even when the leaf can still publish the next value
without executing PHP. This case is cheaper per parent than the full
resume above. No evidence here establishes frequent interleaving on the
standard Twig input.

## Twig 3.31.1 on the actual order template

The [template benchmark](../tests/bench/frameworks/twig3_render.php)
loads the template before timing. The earlier [file inventory](compiler-performance-investigation.md)
excludes eval. Capture `compileSource` for both templates on both CLIs.
The emitted PHP matched byte for byte. The default path is
`TemplateWrapper::render` → `Template::render` → buffered `display`.
For the body, the generator chain runs through child `yield`, child
`doDisplay`, parent `yield`, parent `doDisplay`, `yieldBlock`, then
`block_body`. See `Template.php:431–480,487–510` and the generated
methods. The default render emits 260 chunks for 30 orders, including
ten VIP labels. The first page is 1,403 bytes.

The original 3,015 main-thread samples put `unlift_frames` on top
103 times, `gen_resume_inner` 91 times and `reset_slot_owners` 170 times.
A stack containing generator iteration also includes the template body,
filters and their callees. Counting that entire stack as iteration
cost would overstate the opportunity.

### Add depth without removing any template work

Insert a chain of forwarding generator methods before `block_body`.
Each uses `yield from` with the same context and blocks. Evaluate the
emitted class before loading it in both controls. Preserve the exact
number of chunks, rendered bytes and original filters. For 30 orders
and 0, 1, 3, 8 and 16 additional levels, php-rs took 163.32, 164.51,
170.99, 187.48 and 214.27 µs/page. PHP took 40.13, 40.18, 40.31,
40.14 and 41.43 µs. The 0-to-16 difference repeated at 53.06 µs
on php-rs. Varying item counts gives a second check.

| Rows | Chunks | php-rs +0 / +16, µs | PHP +0 / +16, µs | Extra handle clones per added level |
| ---: | ---: | ---: | ---: | ---: |
| 0 | 10 | 14.90 / 22.03 | 2.85 / 3.92 | 11 |
| 1 | 18 | 21.26 / 30.02 | 4.29 / 5.54 | 16 |
| 30 | 260 | 163.32 / 214.27 | 40.13 / 41.43 | 161 |
| 120 | 1,010 | 602.32 / 788.38 | 153.81 / 155.63 | 611 |

The count per added level fits **11 + 5 × rows** at all four sizes.
Use the 30-row time difference minus the empty-page difference to
estimate 91.3 ns/row/level. That predicts 182.4 µs extra at 120 rows
including the fixed cost. Observed extra time was 186.1 µs. The
placement probe above would give about 79 ns for five extra parent
visits. This is consistent with repeated resumption, though handle counts
cannot identify every resume or separate the cost of the handle itself.

Removing four delegation levels from the row-dependent part of this
model gives about **11 µs/page** at 30 rows. Halving that component
would save around 3.4% of render time. This extrapolates from extra
forwarders to the existing chain. Confirm on the untouched template
before crediting a speedup.

### Separate nesting, attribute access and chunk count

Keep escaping, case conversion, number formatting and the loop. Use
160 renders per pass with varying title and heading. An ordinary load
took 162.52 µs in php-rs and 39.84 µs in PHP. The first row below
evaluates the original generated class explicitly. Each other row
uses a separate process. Frame counts use fixed title and heading in
the profiling run.

| Diagnostic change | Chunks | Frames | php-rs µs | PHP µs |
| --- | ---: | ---: | ---: | ---: |
| Original generated class | 260 | 309 | 162.36 | 40.11 |
| Keep body block in one template | 260 | — | 150.54 | 38.73 |
| F · Flatten both inheritance and block | 258 | 289 | 143.84 | 38.14 |
| A · Replace successful attribute calls with indexing | 260 | 189 | 126.75 | 29.73 |
| C · Concatenate adjacent yielded expressions | 76 | 309 | 140.78 | 36.35 |
| F + A | 258 | — | 108.43 | 28.08 |
| F + C | 72 | — | 129.33 | 34.70 |
| A + C | 76 | — | 104.49 | 26.16 |
| F + A + C | 72 | 169 | 93.57 | 24.68 |

The combined control saved 42.4%, or 1.74×. A repeat against normal
loading gave 161.22 → 94.20 µs. The original and combined median
absolute deviations were both about 0.7 µs in the first series.
Simply enabling Twig's `use_yield` option took 161.08 µs. It changes
the output collector and retains the delegation chain.

These are deliberately different programs. Flattening changes block
resolution. Indexing assumes known array keys. Combining yields changes
suspension points, output timing and exception behavior. Even equal
page bytes cannot justify applying these transformations to arbitrary
PHP. The flattening and chunk experiments overlap, as shown by the
smaller benefit of C after F.

### What costs time inside the 120 attribute calls?

Four sites read loop index, name, price and VIP status for every order.
Each passes ten arguments. In `Extension/CoreExtension.php:1754–1791`
the array hit returns early. Disassembly shows 247 slots and four
exception regions for the complete method. Re-evaluate the same class
before loading Twig, vary only the access method, and retain the
signature and all argument expressions except in the indexing control.
Use 170 renders per pass.

| Method body or call site | Slots | php-rs µs/page | PHP µs/page |
| --- | ---: | ---: | ---: |
| Complete | 247 | 161.84 | 40.10 |
| Original through successful return, throw on remaining paths | 51 | 156.85 | 39.08 |
| Add a guarded array hit, retain complete fallback | 259 | 152.44 | 38.27 |
| Same guard, throw on miss | 19 | 149.56 | 36.41 |
| Only return the indexed value | 11 | 137.33 | 34.68 |
| Index at caller | — | 125.66 | 29.91 |

The guard requires sandbox off, access mode `any`, no defined test,
an array, a string key and a key hit. It still pays to pass ten
arguments and initialize the callee. It cuts 480 string-handle clones
per page despite increasing slot count. The short prefix keeps the
original successful path and shrinks the cold tail by 196 slots, yet
saved only 5.0 µs. The guard with fallback saved 9.4 µs, 7.6 µs on
repeat. Removing the remaining trivial call and argument work saved
another 11.7 µs relative to the 11-slot version. These differences mix
code layout, frame management and executed instructions. They do not
support treating all 247 slots as fully initialized and individually
destroyed on every call. [Slot cleanup](../crates/php-engine/src/kernel/vec.rs#L552)
already checks for unused tails in groups of eight.

## WordPress 7.1.4 on the actual HTML and hooks input

Use the [original document and hooks](../tests/bench/frameworks/wordpress_html_and_hooks.php).
A separate in-memory copy counts entries to all 51 declared processor
methods and selected statements in `class-wp-html-tag-processor.php`.
Check the method count against reflection. Both CLIs agreed on the full
counter map and output digest. The 15-block input produces 47 tags and
2,166 bytes. The 90-block input produces 272 tags and 12,516 bytes.

| Per document | 15 blocks | 90 blocks |
| --- | ---: | ---: |
| Public next_token | 141 | 816 |
| Private base_class_next_token | 142 | 817 |
| parse_next_tag | 140 | 815 |
| after_tag | 282 | 1,632 |
| Class update helper / early return | 283 / 283 | 1,633 / 1,633 |
| Whole queue visits | 2,145 | 73,620 |
| Visits inside parse_next_tag's second pass | 1,065 | 36,765 |
| Rekeys / forward flushes on second pass | 0 / 0 | 0 / 0 |

This confirms the [earlier visit estimates](vm-performance-investigation.md).
Counting just public calls misses an internal advance at line 4956.
The two `after_tag` calls are at 967 and 1733. The queue loop begins
at 2405. Lines 2423–2434 issue twelve `AssignObj`/`OpData` pairs and
one class-constant fetch, or 3,384 property assignments per standard
document. The class-update helper has 51 slots and returns at line 2449
on every call in this workload.

### Keep the scanner, vary the second pass

Run 65 documents per pass. For separate tests of the loop and the resets,
duplicate the private method under a different name for the second call.
The unchanged duplicate controls for the new call site. Use a separate
run for the counters. Timing excludes all diagnostic counter increments.

| In-memory variant | Frames | php-rs µs/document | PHP µs/document |
| --- | ---: | ---: | ---: |
| Ordinary require | 1,716 | 501.40 | 130.39 |
| Unchanged eval | 1,716 | 498.12 | 130.27 |
| Second call to identical copy | 1,716 | 498.28 | 130.73 |
| Copy omits only 12 resets | 1,716 | 486.19 | 127.40 |
| Copy omits only queue loop | 1,716 | 466.46 | 118.76 |
| Copy omits both | 1,716 | 456.00 | 114.31 |
| D · Omit second call entirely | 1,436 | 440.51 | 110.23 |
| W · Bypass public wrapper inside next_tag | 1,575 | 499.63 | 129.06 |
| G · Check empty class queue before calling helper | 1,434 | 485.15 | 127.29 |
| W + G | 1,293 | 479.72 | 123.04 |
| W + G + D | 1,153 | 421.08 | 106.64 |

Removing the second loop saves 31.82 µs, about 29.9 ns per omitted
visit including loop setup and release. This agrees in scale with
the earlier isolated 25.3 ns slope. Omitting 1,680 resets saves 12.1 µs,
about 7.2 ns each including the constant fetch. Even making those
second-pass stores free would save only 2.4% here. Shortening the
51-slot helper after the early return while keeping the call took
498.40 µs. G saves more by avoiding the call when its guard succeeds.

W removes 8.2% of frames. Its elapsed difference changes sign on
repeat, 499.26 → 495.12 µs. The combined control repeats at 418.94 µs.
At 90 blocks, eight documents per pass, the unchanged eval took
4,566.75 µs. D took 3,381.25 µs and W + G + D took 3,270.50 µs.
The combined ratios are 1.18× and 1.40× at 15 and 90 blocks.

W has a concrete counterexample. Override public `next_token()` in
a subclass to print a marker and return false. On `<a>`, inherited
`next_tag()` prints the marker and returns false. W silently returns
true in both interpreters. G and D passed an extra pending class edit
on two tags, which cannot prove safety for cursor changes, forward edits,
references, object destruction or callbacks. Preserve the application
calls and all required state transitions in the VM.

## What to prototype and how to reject it

1. **Measure full resumes separately from parked hits.** Count parent
   edges walked, frames lifted, successful parked publications, missed
   shortcuts and actual trace requests. Distinguish an intervening opcode
   from an invalid root or leaf. Compare counts with the placement and
   swapped-call experiments. Keep profiling out of release timing.
2. **Test a lazy representation of delegated callers.** Keep suspended
   parents owned by their generators. Represent the logical caller chain
   explicitly at a resume boundary. First audit every stack observer,
   including backtraces, reflection, argument access, error attribution,
   GC, destructors, interrupts and fiber transfers. Materialize the exact
   chain before an observer that needs it. Preserve return promotion,
   exception order and lifetime on every exit. Reject a design that needs
   a second interpreter or cannot share the existing unwind semantics.
   A separate experiment can cache the weak leaf per iterator, provided
   shared-link changes, completion and destruction invalidate every
   affected hint. A live weak reference alone proves no such relationship.
3. **Test general early exits in the compiler.** Start with resolved,
   non-overridable targets and a short side-effect-free prefix. Check
   argument order, types, references, scope and runtime identity before
   avoiding frame work. Reuse existing property guards and the generic
   path on any miss. Never rerun an argument or a prefix that could
   trigger user code. Use the Twig array case and WordPress queue guard
   as measurement targets. Avoid special cases keyed by framework names.
4. **Require a measurable end-to-end gain.** Repeat both stress controls
   and the unmodified nine workloads from the VM baseline. For the
   generator design, an initial decision threshold is to halve the
   depth-dependent slope and recover at least 3% on normal Twig rendering
   in two independent series. Track startup, peak RSS, deep-chain memory,
   shallow calls and tail latency. Discard a microbenchmark win with a
   reproducible regression elsewhere. The threshold is a proposed
   experiment gate. The original 5× goal still requires an 80% time cut.

Direct comparisons on the unchanged CLIs matched merged output and exit
status for `tests/cases/generators/{shared_parked_chain,resume_running_delegate,yield_from_shared_delegate}.php`
and `tests/cases/php_src_lang/{generator_shared_delegate_exception,generator_shared_delegate_backtrace,generator_delegate_destructor_exception}.php`.
The last deliberately exits 255. After an implementation, also run
the full engine and differential suites, upstream generator and fiber
PHPTs, the warm HTTP cache check and coverage-enabled builds. Exercise
shared leaves, send and throw, references, forced close, reentrant
destruction, suspended fibers and trace requests at multiple depths.
The direct comparisons establish a baseline only.
