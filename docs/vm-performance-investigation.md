# Where the interpreter spends time at e93fdc42

These are measurements of an unchanged php-rs release. The 5× target
means completing the same work in 20% of the baseline time. The probes
below separate defects that affect particular inputs from costs shared
by the standard workloads. All proposed engine changes remain untested.

The [compiler follow-up](compiler-performance-investigation.md) measures
literal dispatch, match evaluation order, cold exception regions and
namespace fallback across the same nine workloads and additional probes.

| Question | Main observation | Next measurement |
| --- | --- | --- |
| Which inputs change complexity? | One hole can make SPL traversal quadratic. Releasing a shared foreach iterator can scan the entire array. | Double input sizes and verify cursor and GC behavior. |
| What matters on the standard inputs? | Laravel pays for repeated helper calls and writes through properties. WordPress revisits pending edits on each token. | Count safe fast-path hits on unmodified framework code. |
| Will one optimization reach 5×? | None of the measured shared paths covers enough time alone. | Combine independently measured changes and rerun all nine workloads. |

## Baseline and scope

Apple M4 Pro, macOS arm64, Rust 1.100.1, default release features,
PHP 8.5.14-dev at `50207d1f5ad`, Laravel 13.45.0 at `1b57d01a` and
WordPress 7.1.4. The measured php-rs CLI has SHA-256
`fbcd8aeae7b7f1d98c97505f73e1c65558b50f527eea54238949be6d76e05498`.
Use the [benchmark and profiling instructions](performance-roadmap.md)
to prepare the corpora and the reference.

```sh
run_dir=$(mktemp -d)
python3 -I tests/bench/frameworks.py --interpreter-only --warm -r 11 \
  --trials "$run_dir/trials.json"
```

Times are median milliseconds for the second loop in a fresh process,
after one discarded warmup, alternating engine order. Both CLIs use
`-n` with OPcache, JIT and PCRE JIT off. The runner verifies checksums.
The separate component probes below use nine trials unless specified.
Sampled and counter-enabled runs are excluded from timing.

| Workload | php-rs | PHP | 5× budget |
| --- | ---: | ---: | ---: |
| CommonMark | 129.682 | 28.261 | 25.936 |
| Doctrine DBAL with SQLite | 27.360 | 14.171 | 5.472 |
| Laravel Collections | 34.551 | 7.334 | 6.910 |
| PHP-Parser | 77.807 | 20.719 | 15.561 |
| Symfony expressions and strings | 32.881 | 6.220 | 6.576 |
| Symfony routing and HTTP | 27.814 | 6.309 | 5.563 |
| Symfony YAML | 288.848 | 71.128 | 57.770 |
| Twig | 80.112 | 19.816 | 16.022 |
| WordPress HTML and hooks | 75.197 | 19.583 | 15.039 |

The geometric mean of php-rs/PHP elapsed time was 3.943 and 3.933
in an independent nine-trial repeat. Matching PHP would leave a gap.
A 5× improvement requires about 79% of PHP's time by this metric.
Report each workload alongside the geometric mean. No production traffic
weights were available.

In the nine main-thread profiles, `run_ops` includes inlined handlers.
Even removing all its top-of-stack time while holding other costs fixed
gives about 1.43× across workloads. For a fraction f reduced by a factor
r, the fixed-work estimate is `1 / (1 - f + f/r)`. A 10× local improvement
must cover at least 88.9% of time to deliver 5× overall. SQLite alone
accounted for 1,101/3,028 and 1,114/3,034 top samples in two DBAL runs.
Leaving that library work unchanged bounds this case near 2.75×.
Separate prepare, stepping, binding and row conversion before considering
statement reuse. Preserve SQL execution, locks, invalidation and errors.

### What the reference executes

With JIT and OPcache disabled, the PHP Laravel profile had 292/3,401
main-thread samples on top of
`ZEND_DO_FCALL_BY_NAME_SPEC_RETVAL_USED_TAILCALL_HANDLER` and 253 on
`ZEND_SEND_VAR_EX_SPEC_CV_UNUSED_QUICK_TAILCALL_HANDLER`. WordPress had
340/3,404 on `ZEND_FETCH_OBJ_R_SPEC_UNUSED_CONST_TAILCALL_HANDLER`.
The interpreter specializes handlers by operand shape and result use.
Those samples include work inside the handlers.

A separate eight-trial comparison kept PCRE JIT off. Times are ms.

| Workload | PHP interpreter | PHP with OPcache | PHP with OPcache and tracing JIT |
| --- | ---: | ---: | ---: |
| Laravel | 7.277 | 7.355 | 4.894 |
| WordPress | 19.525 | 18.146 | 8.537 |
| PHP-Parser | 21.000 | 19.557 | 25.763 |
| Doctrine DBAL | 14.447 | 14.198 | 13.406 |
| Symfony expressions and strings | 6.209 | 5.738 | 4.572 |

Even with OPcache held constant, the direction varies. Before adding
another execution tier, measure the fraction of dynamic work it can
safely remove on the framework matrix.

## ArrayIterator loses its place

Build an array with 16,384 string keys and remove the fourth entry.
Reinsert the remaining pairs into a fresh array in the original order.
Both engines verified strict identity and the sum 134225916. Prepare both
collections before timing repeated `sum()` calls.

```php
use Illuminate\Support\Collection;

$a = [];
for ($i = 0; $i < 16384; ++$i) {
    $a["k".$i] = $i + 1;
}
unset($a["k3"]);
$b = [];
foreach ($a as $k => $v) {
    $b[$k] = $v;
}
if ($a !== $b) exit(2);
$left = Collection::make($a);
$right = Collection::make($b);
```

| Initial size | php-rs after deletion, ms | php-rs rebuilt, ms | PHP after deletion, ms | PHP rebuilt, ms |
| ---: | ---: | ---: | ---: | ---: |
| 2,048 | 1.741 | 0.624 | 0.112 | 0.112 |
| 8,192 | 21.505 | 2.514 | 0.447 | 0.457 |
| 16,384 | 77.550 | 5.046 | 0.916 | 0.916 |

The 15.37× difference persisted in all nine pairs. With integer keys
starting at zero, preserving the missing index during reconstruction left
the two times at 76.309 and 76.292 ms. Copying the input is unreliable.

Laravel's `EnumeratesValues::sum` calls `reduce`, which iterates the
collection through `Collection::getIterator`. In [SPL](../crates/php-engine/src/builtins/spl_array.rs),
`it_next` increments a live-entry ordinal. `entry_at_vm` calls
[`nth_entry`](../crates/php-engine/src/array.rs). A single deleted slot
can force each fetch to start filtering at the beginning of the backing
store. With one hole, iteration becomes quadratic. PHP's
`ext/spl/spl_array.c` uses the current hash position in both
`spl_array_next_ex` and `spl_array_it_get_current_data`.

For `range(1, $n)` with key 3 removed, doubling n from 8,192 to 16,384
raised plain ArrayIterator summation from 17.018 to 67.582 ms. Native
array foreach took 0.150 ms at the larger size. In separate profiles of
Laravel sum, `nth_entry` had 3,081/3,282 top samples after unset and
3,138/3,332 after filtering. Including the filter in the timed operation,
`$collection->filter(fn($v) => $v !== 4)->sum()` took 76.983 ms against
PHP's 1.157 ms. Adding `values()` before sum reduced php-rs time to
5.462 ms but changed the keys. Use the original chain for acceptance.
The 5× budget is 15.40 ms. At 94% coverage, a 5× local reduction predicts
4.0× for sum alone and a 10× reduction predicts 6.5×.

### Observable errors on the same path

```php
$a = range(10, 14);
unset($a[1]);
$it = new ArrayIterator($a);
foreach ($it as $k => &$v) $v += 20;
unset($v);
echo json_encode($it->getArrayCopy());
```

For keys 0, 2, 3, 4 PHP returns 30, 32, 33, 34. The measured php-rs
returns 30, 52, 33, 14. In `it_current_ref_inner`, the key comes from
the ordinal lookup but the reference comes from `valid_pos(pos)`, which
expects a physical slot. Two ordinals can select the same reference.
Separately, deleting key 0 at key 1 while iterating [10,20,30,40]
skips key 2 in php-rs.

For both integer and string keys, test five deletion positions and
an untouched array of five elements. Across those twelve inputs, six
by-reference updates differed, all twelve deletions of the previous
entry differed, and all twelve seek-then-delete-previous probes differed
when reading the cursor before rewind. Plain reads and deletion of the
current item each agreed on all twelve.

Use one physical cursor for array-backed key, current, reference promotion
and advance. Resolve an ordinal on seek. Reuse the array layer's ability
to skip holes from a known position. Check cursor migration on deletion,
compaction, COW, sorting, storage exchange and append after end. Cover
multiple iterators, callback reentry, visibility and typed properties.
Never retain a borrow across a PHP callback. A successful change restores
the missing values and linear traversal in used slots.

## Early exit from a shared array

Prepare `$a = range(1, $n)` outside the timer and accumulate the first
value with `foreach ($a as $v) { $s += $v; break; }`. A long repeat used
2.5 million iterations per PHP pass and 50,000, 5,500 and 550 respectively
for php-rs. Verify the total equals the iteration count.

| Items | php-rs ns per iteration | PHP ns per iteration |
| ---: | ---: | ---: |
| 1,000 | 547 | 5.56 |
| 10,000 | 5,103 | 5.57 |
| 100,000 | 50,300 | 5.55 |

In an equal-count repeat at 100,000, break took 48.16 µs, return took
48.11 µs and disabling automatic GC still took 47.71 µs. In a separate
profile 3,337/3,344 main-thread samples landed in the array scan inside
[`possible_array_roots`](../crates/php-engine/src/vm/gc.rs).
[`FeIter::drop`](../crates/php-engine/src/vm/iter.rs) re-registers
potential reference roots after a collection during iteration. PHP's
`ZEND_FE_FREE` decrements a shared array count directly in this case.

With the first candidate matching, Laravel `Str::startsWith` took 274 ns
at 8 candidates and 32,172 ns at 65,536. PHP took 38 and 36 ns.
WordPress `WP_Hook::has_filters` with synthetic populated callback
priorities took 82 ns at 8 and 4,094 ns at 8,192. PHP took 20 and 19 ns.

A conservative proof that the array contains no direct reference wrappers
could avoid repeated scans. Start unknown, cache only a complete negative
scan and invalidate before any possible insertion or promotion, including
native writes and escaping slots. If a write can evade invalidation,
keep the slow path. A reference's target can change independently.
Check cold construction, repeated reads, write-heavy arrays, cycles
collected mid-loop, weak handles, exceptions, destructor order and fibers.

The original Laravel benchmark had only 6/3,317 top samples in
`nth_entry` and about 3/3,317 samples in the root scan. Its `groupBy`
iterates the items directly and appends into densely numbered groups.
The root scan accounted for 28/3,338 top samples in the original WordPress
benchmark. These two defects explain specific input shapes.

## WordPress edits and the cost of revisiting a queue

The standard document has 15 repeated blocks, 47 opening tags and 15
link edits. Separate median times per document were 322.97 µs for scanning,
341.81 µs including tag reads, 487.91 µs including edits and 501.84 µs
including hooks. The two hooks alone on the original input took 6.26 µs.
The 5× budget for the full document is about 100 µs.

### Vary when the same writes happen

Use the imports from [the WordPress workload](../tests/bench/frameworks/wordpress_html_and_hooks.php).
Set `$start` to 0, 72 or 144 and build the mask outside the timer.
Inside each timed pass process 16 documents. Verify the tag count and
hash the serialized pair of count and final HTML after the pass.

```php
$html = str_repeat('<a rel="v">', 192);
$mask = array_fill(0, 192, false);
for ($i = $start; $i < $start + 48; ++$i) $mask[$i] = true;

$p = new WP_HTML_Tag_Processor($html);
$n = 0;
while ($p->next_tag()) {
    if ($mask[$n++]) $p->set_attribute('rel', 'v');
}
$out = $p->get_updated_html();
```

All three schedules produce the original HTML and 192 tags. The no-write
control with an all-false mask gives the same result. This fixture
exercises the real replacement queue even when the new text is identical.
It does not justify skipping apparently redundant writes in the VM.

| First edited tag, zero based | php-rs µs | PHP µs | Frames | KernelRc clones |
| --- | ---: | ---: | ---: | ---: |
| None | 645.94 | 168.77 | 2,888 | 5,397 |
| 144 | 940.00 | 227.96 | 3,315 | 10,897 |
| 72 | 1,137.13 | 302.51 | 3,315 | 17,808 |
| 0 | 1,317.38 | 373.48 | 3,315 | 24,725 |

In WordPress 7.1.4, `class-wp-html-tag-processor.php` calls `after_tag`
from `base_class_next_token` and `parse_next_tag` (lines 967 and 1733).
The loop at 2405 revisits pending replacements. Moving 48 writes 144
positions earlier adds 48 × 144 × 2 = 13,824 visits, with no change in
frame count. The separate vm-profile run counted about 13,828 more
KernelRc clones. Counts use the difference between three and one
documents per pass, divided by four for two passes. They track handle
operations and include unrelated bookkeeping. They do not count copies
of entire objects. The difference of medians is about 27.3 ns per
additional visit in php-rs and 10.5 ns in PHP.

A second probe bound a closure to a real processor in its class scope,
prepared 0, 48 or 192 pending replacements, advanced one more tag, then
repeated `after_tag()` and checked the queue length. Time rose from
262 to 1,499 to 5,118 ns in php-rs and 73 to 554 to 1,967 ns in PHP.
The end-to-end slope agrees with this local slope of 25.3 vs 9.9 ns.

A reduced loop over 192 actual `WP_HTML_Text_Replacement` objects
took 1,748 ns for values, 1,966 ns with keys, 3,772 ns with keys and
the two-property comparison, and 4,801 ns including the integer-key
branch. Reading the invariant bound into a local before the last loop
reduced it to 4,047 ns. All starts were below the bound. This control
assumes the property is stable. General PHP code can observe each read.

### How much of the original workload does this explain?

A separate subclass counted pending replacements before each call to
`parent::next_token()`. For these inputs a successful token traverses
the queue twice and the terminal call once. There are no forward edits,
reentrant flushes or queues above the 1,000-update threshold. The visit
counts below are inferred from that control flow. Both engines agreed on
the entire sequence of queue lengths and the edited HTML hash.

| Repeated blocks | Calls to next_token | Inferred visits | Read tags, µs | Edit links, µs |
| ---: | ---: | ---: | ---: | ---: |
| 5 | 51 | 265 | 124.2 | 163.2 |
| 15 | 141 | 2,145 | 343.7 | 488.1 |
| 45 | 411 | 18,585 | 1,010.1 | 1,779.4 |
| 90 | 816 | 73,620 | 2,003.8 | 4,532.4 |
| 180 | 1,626 | 293,040 | — | — |

At 15 blocks, 2,145 × 25.3 ns is about 54 µs per document. Halving
that cost alone would save about 5% of the full benchmark. At 90 blocks
the estimate grows to 1.86 ms. These estimates transfer the local slope
to another input, with different queue sizes and storage. Both engines
execute the repeated traversal required by this PHP program.

Prioritize a guarded combination of the existing by-value fetch, scalar
property reads, comparison and branch. Inspect `FeFetchR` in
[the interpreter](../crates/php-engine/src/vm/execute.rs) and preserve
the key and value visible on exit. Prove that no callback, reference,
hook, diagnostic, destructor or interrupt can observe a stale property
or slot. Retain every loop poll and preserve the current item on fallback.
Do not change the application's update order.

## Laravel calls and field access

The standard 200 orders leave 144 rows after filtering. A separate run
measured 27.10 µs for make and filter, 186.56 µs for grouping the filtered
rows, 128.65 µs for the final map and sum, and 350.23 µs for the complete
chain. Object lifetimes differ between probes. Using direct field
closures on this input took 182.97 µs. A repeat counted 1,700 frames
per original batch and 841 for the direct control. The release timing
budget is about 69 µs per batch.

### Argument and frame controls

| Operation, including loop and accumulation | php-rs ns | PHP ns |
| --- | ---: | ---: |
| One declared and supplied closure argument | 42.70 | 13.42 |
| One declared, two supplied | 120.38 | 15.87 |
| Two declared and supplied | 45.14 | 14.77 |
| Named function, one declared, two supplied | 92.15 | 13.97 |

The closure returned its first argument. In
[`try_dynamic_call_at`](../crates/php-engine/src/vm/calls_fast.rs),
more supplied than declared parameters rejects adjacent call execution.
Laravel passes the value and key to a one-parameter value retriever.
Reuse existing argument storage for eligible extra values. Check
`func_num_args`, `func_get_args`, backtraces, named and reference
arguments, exceptions and destruction order before extending eligibility.

Additional locals placed in an untaken branch of `f($i, false)` cost
less than expected on large frames. At 0, 64, 256, 500, 512 and 1,024
additional locals the times were 43, 50, 68, 91, 200 and 312 ns for
php-rs against 13, 43, 138, 239, 245 and 457 ns for PHP. The preinitialized
stack holds at most 512 total slots per eligible frame, including arguments
and temporaries. [Slot reset](../crates/php-engine/src/kernel/vec.rs)
already skips empty groups at the end. Large-frame clearing does not
explain the small-call gap.

### Predicting the full cost of two helper calls

Use the [Laravel fixture](../tests/bench/frameworks/laravel_collections.php)
through construction of the orders, then take `$o = $orders[0]`,
`$k = 'tier'` and `$v = $o[$k]`. Accumulate strict matches against
`$v` over 35,000 iterations per pass. Each timed expression includes
the loop, the comparison and accumulation. Both engines matched on
every iteration.

| Expression on the existing string key | php-rs ns | PHP ns |
| --- | ---: | ---: |
| Direct array read | 26.69 | 12.76 |
| is_array and array_key_exists before reading | 52.17 | 21.37 |
| Two minimal static wrappers for the same tests | 142.74 | 44.06 |
| Arr::accessible and array_key_exists | 118.03 | 32.90 |
| is_array and Arr::exists | 165.89 | 48.25 |
| Arr::accessible and Arr::exists | 235.40 | 60.93 |
| data_get with a prepared single-element path | 480.20 | 111.00 |
| data_get with the string path | 553.74 | 128.94 |

The full pair creates two more frames per iteration in a separate
counter run. The measured difference of 183.23 ns includes function
bodies and argument handling. Applying it to two lookups for each of
144 rows across 100 batches predicts 5.28 ms. A separate 11-trial
full-chain experiment measured 5.40 ms. This agreement helps prioritize
the path. It cannot establish how much a general optimizer will save.

| Full chain, 100 batches | php-rs ms | PHP ms |
| --- | ---: | ---: |
| Standard string retrievers | 33.969 | 7.037 |
| Explicit one-argument closures invoking data_get | 33.454 | 7.119 |
| Explicit two-argument closures invoking data_get | 31.339 | 7.025 |
| Two arguments, local copy of the helper as control | 30.986 | 6.912 |
| Control without per-segment unset | 28.110 | 6.791 |
| Control with just the two Arr tests simplified | 25.589 | 5.569 |
| Control using a one-element path instead of explode | 30.308 | 6.726 |
| All three simplifications | 21.932 | 4.986 |
| Guarded existing simple string key | 19.356 | 4.402 |
| Helper body reduced to a subscript | 16.948 | 3.739 |

Every variant produced the same total of 1188000 and the same serialized
three-group digest. These are deliberately restricted controls. The normal
helper handles missing and special keys, object access, wildcard traversal
and defaults. Branches can release objects or invoke PHP. Even the last
control still takes 2.49× this run's 6.794 ms budget.

Investigate side-effect-free predicates on known ordinary arrays.
The existing `try_static_method_at` can already fill a user frame directly
for eligible arguments. Removing the frame requires a proof over the
resolved method body, scope and observability. Retain identity checks,
debugger visibility and fallback at the first unconsumed instruction.
Avoid resolving by framework name or hard-coding a vendor helper.

### Group insertion and array appends

Keep the 144 filtered rows, preserving their keys. In a separate nine-pair
run, construct and group collections inside the timer. Compare the full
serialized group arrays outside it, including key order and all rows.
The reduced loops are controls for these three string tiers.

| Grouping operation | php-rs µs | PHP µs | Frames per batch in counter build |
| --- | ---: | ---: | ---: |
| Collection::make and groupBy('tier') | 185.71 | 37.60 | 744 |
| Same call with a two-argument direct field closure | 90.07 | 17.77 | 314 |
| Direct loop calling Collection::offsetSet(null, $row) | 47.15 | 6.74 | 153 |
| Direct loop calling a minimal bucket method | 43.79 | 6.03 | 144 |
| Direct loop appending to the bucket property | 38.86 | 4.77 | 0 |
| Direct loop appending to a nested array | 34.58 | 4.17 | 0 |
| Three known local arrays, then assemble the groups | 8.31 | 3.20 | 0 |

Even with no additional user frames, a wide gap remains between the last
three controls. They also differ in key checks and storage, so isolate
the write next. A separate scale test used the same two-argument modulo
callback with 1, 3 and 128 groups. At three groups, increasing the
input from 512 to 8,192 integers raised php-rs groupBy time from 324 to
5,138 µs, close to linear growth. These writes incur high per-item cost.

Prepare `$a = range(1, 8192)` and build a fresh destination on each
iteration. Verify the entire resulting array and repeat at 512 items.
All populated variants agreed on the serialized result. Times include
traversal, destination construction and replacement of the previous
destination, amortized per input integer.

| Loop over the same 8,192 values | php-rs ns | PHP ns |
| --- | ---: | ---: |
| Traverse without appending | 7.36 | 1.81 |
| Local `$r[] = $x` | 14.75 | 4.62 |
| Nested `$r[0][] = $x` | 191.35 | 10.30 |
| Nested with local key zero | 171.82 | 10.43 |
| Declared property `$r->v[] = $x` | 147.67 | 9.34 |
| One method wrapping the entire loop, `$this->v[] = $x` | 172.82 | 9.16 |
| Per-item `$r->offsetSet(null, $x)` on a Collection | 249.39 | 23.05 |

At 512 items the counter build recorded 2, 1,027 and 2,052 KernelRc
clones for local, nested constant key and implicit receiver respectively.
The implicit receiver also incurred 1,024 string clones. These are events
per completed array. The method was called once for the whole loop.

[`append_dimension`](../crates/php-engine/src/vm/execute.rs) can push
into reserved storage of a unique packed local. The adjacent nested
overwrite optimization requires a concrete inner key. Appending through
a property or nested dimension goes through
[`op_assign_dim`](../crates/php-engine/src/vm/paths.rs). The general
location has to survive arbitrary PHP execution. `resolve_path_in` builds
a vector of owners. For implicit this, `temporary_location` retains a
[boxed temporary and shared metadata](../crates/php-engine/src/vm/location.rs).
Property binding can add another owner. The assignment checks the slot
kind, separates the array, guards its identity, then
`assign_dim_array_entry` temporarily replaces the container with Undef,
performs the append and restores the container.

Independent three-second profiles counted each main-thread stack once
per symbol or subtree. Columns overlap, especially allocation and cleanup.

| Profile | Total | In op_assign_dim | In resolve_path_in below it | In system allocator below it | Dropping keeper vector below it |
| --- | ---: | ---: | ---: | ---: | ---: |
| Nested constant key | 2,503 | 1,897 | 716 | 198 | 21 |
| Implicit receiver | 2,513 | 1,885 | 811 | 631 | 399 |
| Collection::offsetSet | 2,507 | 1,414 | 589 | 464 | 301 |
| Original Laravel | 3,317 | 245 | 122 | 71 | 47 |
| Original WordPress | 3,338 | 181 | 63 | 38 | 28 |

The original profiles include all forms of dimension assignment.
Halving that entire subtree predicts 1.038× for Laravel and 1.028× for
WordPress. Even removing all sampled time in the subtree across the nine
workloads predicts a geometric mean of only 1.038×. Inlining can hide
work outside these symbols. Do not extrapolate the per-write difference
to the entire VM.

**First prototype to test.** Start with an unused-result append to an
initialized, writable declared property on a proven ordinary receiver.
Guard the class, scope, property offset and flags. Require a unique packed
destination with space, a defined scalar source, no aliasing and no
possible callback. Validate before consuming any operand. Reuse the
array layer's reserved push, with the normal handler as fallback for
growth, references, hooks, lazy or magic access, diagnostics, and all
uncertain cases. Keep PHP heap accounting and allocation-limit behavior
observable. Extend to nested arrays only after measuring this case.
An order row is itself an array. A scalar-only prototype cannot claim
a speedup for those rows until safe transfer of array values is proven.

### An exception that changes control flow

```php
class Test {
    public int $v;
    public function put() { $this->v[] = 2; }
}
$b = new Test();
try {
    $b->put();
} catch (TypeError $e) {
    echo "type";
} catch (Error $e) {
    echo "error";
}
```

PHP prints `type`, php-rs prints `error`. At the measured revision,
[`property_location`](../crates/php-engine/src/vm/objects.rs) sends an
uninitialized type that excludes both arrays and null to the ordinary
uninitialized-read error. PHP's `zend_throw_auto_init_in_prop_error` in
`Zend/zend_execute.c` throws TypeError for the attempted promotion.

Of 17 focused append probes, this was the only mismatch. The others
included COW, self-append, references, cloning, readonly, exhausted
integer keys, magic access, hooks, a throwing RHS, reentry, fiber
suspension and a warning handler that replaces the destination.
An expanded matrix tried `[]` and `[0]`, initially uninitialized and
explicitly unset, for ten types. It also tried explicit null for
`?int` and `mixed`. All 20 cases involving int, string, bool, stdClass
and ArrayAccess differed. The other 24 with ?int, array, array|int,
iterable and mixed agreed. Compare caught branches and resulting object
state. Keep this discrepancy visible when testing the general fallback.

## Requests, startup and validation

The loop results exclude process startup. In a single-iteration CLI
test, wall time was 28.714 ms for Laravel and 35.649 ms for WordPress.
Only 5.185 and 0.707 ms were inside the respective loops. Accelerating
the loop alone has little effect on those short-lived processes.

A separate single-client loopback experiment used a single FPM worker
over a Unix socket or a built-in HTTP server over TCP. Each fixture had
three runs of 111 varying IDs, discarding eleven per run for warm
percentiles. Status and complete bodies were verified against PHP.
These are component requests with different transports and cache policies.
They do not establish production latency or a benefit from changing hosts.

| Fixture | php-rs HTTP p50 / p95 ms | php-rs FPM p50 / p95 ms |
| --- | ---: | ---: |
| WordPress edits and hooks | 1.858 / 2.147 | 0.902 / 1.040 |
| Laravel container, orders, pipeline and JSON | 4.454 / 4.966 | 0.883 / 1.109 |
| Echo ID | 0.255 / 0.329 | 0.081 / 0.104 |

Cached declaration instantiation appeared on 679/2,968 Laravel HTTP
stacks and 15/3,004 FPM stacks. Preserve immediate content validation
where required. Investigate sharing immutable work while resetting
runtime caches, links, constants, references and request statics. Verify
same-size same-mtime replacements, file deletion, autoload order, and
exceptions across requests.

### Independent repeat

A second nine-trial run covered the two WordPress edit schedules,
four append shapes, the pair of Arr calls versus inline tests, and
the two groupBy retrievers. All ten checksums matched the first run.
The php-rs medians were within 1.1% of the first set. For example,
an implicit-receiver append took 174.37 ns versus 14.65 ns for a local.
The field-test difference now predicted 5.26 ms for 100 batches.

### Decision and verification order

1. Capture the cursor and typed-property discrepancies as differential
   regressions before changing these paths. Check exact exceptions, merged
   output, exit status, visible state, side effects and destruction order.
2. Test SPL cursor repair and early-exit root tracking independently.
   Measure dense inputs as well as sparse ones. Require near-linear
   traversal in used slots and flat repeated early exits on unchanged
   reference-free arrays. Measure extra metadata and write costs.
3. On standard workloads, test smaller call frames or omitted calls,
   guarded array writes and local value transfer separately and together.
   Count eligible sites, successful executions, fallback reasons and
   allocations. Force guard failure before each consuming step. Keep
   [kernel ownership rules](safe-rust-kernel.md), error timing, interrupts,
   memory limits, backtrace arguments and observability under reentry.
4. Compare release builds in rotating order with the pinned PHP CLI.
   Repeat the full framework matrix, including held-out CommonMark,
   Twig and YAML. Record paired trials, dispersion, peak RSS, startup,
   p50/p95/p99 and fixed-concurrency throughput. Profile separately.
   The host was shared during this investigation. Treat small deltas as
   provisional and repeat before using them for design decisions.
5. Before accepting engine changes run the [compatibility workflow](../AGENTS.md),
   including optimized engine tests, upstream SPL, GC and fiber PHPTs,
   warm HTTP and FPM cache tests, and WASI checks for shared changes.
   A 5× claim needs a preselected workload mix, repeatable measurements
   on unchanged applications and no unexplained behavioral regressions.
