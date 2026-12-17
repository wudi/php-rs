# Compiler investigation at e93fdc42

This extends the [VM investigation](vm-performance-investigation.md).
All timings use the same saved php-rs release and pinned PHP 8.5.14-dev
at `50207d1f5ad`. The engine was unchanged. The controls below change
the PHP submitted to the CLI in memory to measure the effects of different
bytecode. They do not measure a new compiler.

| Decision | Evidence | Limit |
| --- | --- | --- |
| Fix match subject lifetime before changing dispatch | A condition that assigns to the subject changes which arm PHP takes. Warning counts and destructor order also differ. | A variable and an evaluated temporary need different lifetimes. |
| Index eligible literal branches | A table control reduced the mean cost per lookup over all Laravel plural rules by a factor of 6.68. | The enclosing translation operation improved by 1.46×. Early matches can regress. |
| Test specialization after function resolution | Explicit builtin imports reduced a 100-batch Laravel control from 34.711 to 31.748 ms. | A namespace may supply its own function. Resolution is observable per call site. |
| Bound frame size with liveness information | One unexecuted catch can block all temporary reuse. | Only two non-main units exceeded 512 slots in this inventory. |

## Protocol and static inventory

Use the [framework runner](performance-roadmap.md) and the versions in
the VM investigation. Each program runs with `-n`, OPcache and PCRE JIT
off, JIT disabled, and no JIT buffer. Discard a process pair for warmup,
alternate engine order, rotate the test cases and report the median
second pass over nine fresh processes per engine. The Laravel imports
and combined controls use eleven. Prepare classes, inputs and diagnostic
source variants outside the timer. Check both engines' outputs. The
machine was shared, including other builds during parts of the experiment.
Treat small differences cautiously.

Run each of the nine standard scripts with output buffering, capture
its normal checksum, then collect `get_included_files()`. Both engines
returned the expected workload checksums. Deduplicate the php-rs paths
and run `php-rs -n --opcodes FILE` separately for each. Count non-main
op arrays, including methods and closures. The union contains 579 files,
5,485 units and 148,808 instructions. Each file disassembled successfully.
This procedure excludes code created by eval and can differ from actual
include-time compilation environments. Loaded declarations may never run.

| Workload | Files | Non-main units | Case | CaseStrict | Namespace calls | Units with handlers | Over 512 slots |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| CommonMark | 195 | 1,029 | 24 | 22 | 175 | 10 | 0 |
| Doctrine DBAL | 66 | 947 | 15 | 32 | 37 | 39 | 0 |
| Laravel Collections | 13 | 482 | 11 | 48 | 355 | 2 | 0 |
| PHP-Parser | 150 | 1,422 | 24 | 0 | 233 | 5 | 0 |
| Symfony expressions | 58 | 578 | 46 | 7 | 606 | 31 | 1 |
| Symfony routing | 47 | 604 | 5 | 2 | 507 | 10 | 0 |
| Symfony YAML | 32 | 291 | 86 | 26 | 290 | 9 | 1 |
| Twig | 151 | 1,034 | 67 | 25 | 645 | 28 | 0 |
| WordPress HTML | 13 | 294 | 233 | 0 | 0 | 0 | 0 |
| Unique across workloads | 579 | 5,485 | 511 | 162 | 2,626 | 134 | 2 |

The columns count individual comparison instructions and
`InitNsFcallByName` sites. Multiple instructions can belong to one
switch. Common files appear in multiple workload rows.

## Literal dispatch and match semantics

[`compile_switch`](../crates/php-engine/src/compile/stmt.rs) emits
one `Case` and `JmpNz` per label. [`compile_match`](../crates/php-engine/src/compile/expr.rs)
does the same with `CaseStrict`. The VM already combines eligible pairs
in [`scalar_case`](../crates/php-engine/src/vm/execute.rs). It still has
to visit every preceding label. Each comparison also gets a separate
temporary. Neither case opcode is classified as a reusable scalar by
[`produces_scalar_temporary`](../crates/php-engine/src/compile/slots.rs).

In the pinned reference, `Zend/zend_compile.c` lines 6250–6337 and
6442–6478, 6558–6638 distinguish two problems.

- A strict match can index folded integer and string labels with at least
  two conditions. Preserve key types and the first target for duplicates.
  The reference can address the integer 1 and the string "1" separately.
- A loose switch needs a uniform key type, excludes numeric string labels
  from string indexing and retains a comparison path for incompatible
  subjects. The reference thresholds are five case-list entries for
  integers and two for strings. They are starting points for measurement.

### Two independent scaling costs

Generate a function with n labels from `"id0000"` through the relevant
suffix. Return the index at each label and −1 on miss. For a miss supply
the key for n + 4. For the control use a local static associative array
and a null-coalescing lookup. Time the loop including the call and sum,
then verify the sum. Here all keys are nonnumeric strings.

| Labels | php-rs match miss, ns | php-rs switch miss, ns | php-rs static lookup miss, ns | PHP match / switch miss, ns |
| ---: | ---: | ---: | ---: | ---: |
| 4 | 83.9 | 102.9 | 73.6 | 15.3 / 15.2 |
| 16 | 170.9 | 257.8 | 74.9 | 18.0 / 16.1 |
| 64 | 511.8 | 874.1 | 73.0 | 15.3 / 15.3 |
| 256 | 1,817.4 | 3,244.9 | 72.8 | 15.9 / 15.0 |
| 1,024 | 8,173.5 | 13,045.8 | 72.5 | 16.5 / 15.0 |

At 1,024 labels the match function had 1,027 slots and the switch
function 1,025. A first-label switch hit changed from 48.3 ns at four
labels to 319.0 ns at 1,024 despite evaluating just one case in both.
PHP stayed near 18 ns. The frame-size probe below reproduces a similar
increase without executing extra comparisons. Measure first hits and
misses separately to distinguish frame and search costs. Compilation,
table construction and request memory need separate cold measurements.

### A correctness constraint on lowering

```php
$x = 1;
echo match ($x) {
    ($x = 2) + 10 => 'A',
    1 => 'B',
    2 => 'C',
    default => 'D',
}, $x;
```

PHP prints `C2` and php-rs prints `B2`. The condition produces 12
and leaves the current variable equal to 2. PHP compares against the
live variable. php-rs first copies that variable to a temporary with
`QmAssign` and keeps it through the arm. With the evaluated subject
`$x + 0` and a condition calling a mutating by-reference function,
both engines correctly kept the previously evaluated value.

The same difference affects destruction and diagnostics. Give the
subject an object whose destructor prints D. For a default arm calling
`show($x = 2)`, where show prints arm and returns R, PHP produced
`DarmR` and php-rs `armDR`. With an undefined subject, a default-only
match emitted zero versus one warning. A chain comparing true, false
and null emitted three versus one. Two literal integer labels and a
default emitted one on both engines. Of 18 targeted match and switch
probes, 12 differed. Six separate namespace probes agreed.

Preserve a live CV operand where PHP reads it at comparison time.
Retain an owning temporary for evaluated expressions. Default-only and
empty matches require their own diagnostic behavior. Distinguish the
single read of a table dispatch from multiple reads on the linear path.
Keep side-effecting conditions in order, retain first-match and
fall-through behavior, and test references, exception text, line numbers
and exact release order. The existing `CaseStrict` handler already
distinguishes a CV read from a temporary peek. A compiler change still
has to cover the fast handler and unmatched-error path.

## What real applications gain from a table

### Laravel plural rules

`Illuminate/Translation/MessageSelector.php` lines 110–414 has 280
distinct string labels, 15 return groups and a default. The measured
method compiled to 873 instructions and 371 slots. A diagnostic subclass
kept the original numeric normalization and return expressions. A
static map selected the group, followed by a 15-case switch. Its method
had 364 instructions and 109 slots. The base class and subclass both
executed the original `choose()` when measuring the entire operation.
No result was memoized.

Across the 280 labels plus an unknown key and 17 numeric inputs,
all 4,777 original and control results agreed in both engines. For the
timings pass 2 and call either `getPluralIndex($locale, 2)` or
`choose("apple|apples", 2, $locale)`. Each cell reports ns per call
including the loop and accumulation. The mixed sweeps also include
foreach overhead. The uniform sweep processes each label in source order.

| Input | php-rs index | Table index | PHP index | php-rs choose | Table choose |
| --- | ---: | ---: | ---: | ---: | ---: |
| az, first label | 247 | 265 | 26 | 4,248 | 4,263 |
| en_US | 1,356 | 294 | 27 | 5,364 | 4,317 |
| ar_YE, last label | 3,956 | 410 | 28 | 8,132 | 4,406 |
| zz_ZZ, miss | 3,838 | 341 | 21 | 7,948 | 4,341 |
| Uniform 280 labels | 2,308 | 346 | 39 | 6,465 | 4,429 |

All nine pairs improved on the uniform sweep, at both levels. The
first-label index regressed in all nine. A sweep containing 99 first
labels and one last label yielded only 1.06× for index in this run.
The PHP-level map adds its own array and second dispatch. A native
compiler table needs its own measurements. The translation workload
is a separate probe from the standard Collections benchmark.

### WordPress SVG attribute normalization

The WordPress 7.1.4 tag processor's `get_qualified_attribute_name`
has 58 SVG cases followed by 11 non-HTML cases. A control used two
static string maps in the corresponding branches. Load each source
variant identically in memory before timing. The unmodified file loaded
normally is another control. Advance to a matched SVG tag first.
All 429 results agreed across HTML, SVG and MathML, including uppercase
inputs, namespace-specific keys and misses.

| Key | php-rs file, ns | php-rs unchanged eval, ns | php-rs maps, ns | PHP file, ns |
| --- | ---: | ---: | ---: | ---: |
| attributename | 179 | 177 | 217 | 60 |
| viewbox | 735 | 730 | 217 | 58 |
| zoomandpan | 804 | 796 | 217 | 60 |
| xlink:href | 844 | 853 | 252 | 63 |
| unmatched | 971 | 968 | 229 | 61 |

The late hits and misses improved while the first hit regressed. The
standard HTML fixture does not exercise this SVG path. Another useful
negative control is WordPress's bundled SimplePie `Misc::encoding`.
It has 807 cases, including numeric strings such as "437". PHP itself
rose from 615 ns for an early alias to 2,195 ns for a miss. Regex
normalization also varies with the input. Never apply an unconditional
string table to this function just because its case list is long.

## Frame allocation when a branch never executes

Call `f(7, false)` 50,000 times per pass. In the untaken branch,
repeat `$v = $v + 1;` n times. Compare a plain block with the same
statements inside `try { ... } catch (Throwable) {}`. A third control
places a separate try and catch inside the same cold branch but before
the assignments. In all three the executed function returns 7 without
entering the branch. Check the sum, then inspect the frame with
`--opcodes`.

| Repetitions in cold branch | Plain slots | Try slots | Plain php-rs ns | Try php-rs ns | Try PHP ns |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 8 | 3 | 10 | 43.50 | 45.00 | 13.12 |
| 128 | 3 | 130 | 43.04 | 56.52 | 13.02 |
| 510 | 3 | 512 | 42.86 | 94.22 | 13.08 |
| 511 | 3 | 513 | 43.32 | 204.98 | 13.26 |
| 1,024 | 3 | 1,026 | 42.60 | 318.54 | 13.07 |
| 2,048 | 3 | 2,050 | 43.26 | 591.38 | 13.07 |

At 2,048 statements the separate cold handler took 592.30 ns. A
handler elsewhere in the function is enough. [`finish_op_array`](../crates/php-engine/src/compile/mod.rs)
numbers temporaries first. [`reuse_temporaries`](../crates/php-engine/src/compile/slots.rs)
skips the whole function if its handler list is nonempty. The
[stack allocator](../crates/php-engine/src/kernel/stack.rs) accepts
at most 512 slots per frame. At 513 the reservation can no longer
use that path. The large discontinuity is consistent with this cutoff.

The only two units above this limit in the inventory were Symfony
YAML `Parser::doParse` with 618 slots and Symfony's DeepClone polyfill
`reconstruct` with 614. Both had six exception regions. The polyfill's
presence does not establish that it ran.

For a valid-input sensitivity test, load the YAML parser in memory and
vary only the handlers in `doParse`. Retain the try bodies. Keep all
other functions, including the outer finally cleanup, unchanged.
The last control removes the six catch blocks and therefore changes
exception behavior. It is unsuitable for deployment. All variants
matched the parsed data and dump for this fixture.

| Handler control | Slots | Standard parse and dump, µs | Empty parse, µs |
| --- | ---: | ---: | ---: |
| Normally loaded parser | 618 | 723.30 | 7.43 |
| Unchanged eval | 618 | 724.08 | 7.42 |
| Last catch retained | 607 | 726.37 | 7.65 |
| No catches in doParse | 423 | 711.87 | 7.25 |

The full valid-input difference was about 1.7%, with seven wins out
of nine versus unchanged eval. It includes changed instruction layout
and exception setup. Treat it as a weak signal. The 13.7× synthetic
ratio describes a deliberately cold function with a very large body.

## Namespace fallback and the standard Laravel workload

The [call compiler](../crates/php-engine/src/compile/expr.rs) can emit
`TypeCheck` for a statically resolved builtin. An unqualified
`is_array($v)` inside a namespace can instead generate
`InitNsFcallByName`, `SendVarEx`, `DoFcall`. The
[VM](../crates/php-engine/src/vm/calls.rs) already caches the resolved
function and has [fast builtin calls](../crates/php-engine/src/vm/calls_fast.rs).
The remaining work includes entering the call handling path. The
following example constrains further specialization.

```php
namespace N;
function f($x) { return is_array($x); }
echo (int) f([]);
function install() { function is_array($x) { return 42; } }
install();
echo (int) f([]), "-", is_array([]);
```

Both engines print `11-42`. The warmed site in f continues using the
original function. A fresh site resolves the new namespaced one.
See `ZEND_INIT_NS_FCALL_BY_NAME` in `Zend/zend_vm_def.h:4025` and
`op_init_fcall` in php-rs. A per-name global cache or a fresh lookup
on every optimized call could change the result.

### Measure the same PHP business logic

In the first experiment, load unchanged copies of Arr, Collection and
EnumeratesValues in memory, then add explicit global function imports
to copies of those declarations before compilation. Leave the original
files untouched. The 200-order benchmark still applies the same filter,
grouping and sums for 100 batches. Each trial verifies 1188000 and the
serialized result digest. The imports exercise static resolution on this
fixture. They would be unsafe for an application with local overrides.

| Imported global functions | php-rs ms | PHP ms |
| --- | ---: | ---: |
| Normal files, no new imports | 34.623 | 7.414 |
| In-memory control, no new imports | 34.711 | 7.327 |
| Arr only | 32.791 | 6.832 |
| Collection only | 33.403 | 7.066 |
| EnumeratesValues only | 34.603 | 7.279 |
| Only array_key_exists in Arr and Collection | 34.057 | 7.110 |
| Predicates and count, no array_key_exists | 32.256 | 6.771 |
| All selected imports | 31.748 | 6.457 |

Arr imports is_array, is_float, is_null and array_key_exists.
Collection imports is_array, is_null, is_bool and array_key_exists.
EnumeratesValues imports is_array, is_null, is_string and count.
The combined variant improved in all eleven pairs. The separate
vm-profile build recorded about 2,217 versus 754 instrumented temporary
writes per batch. Both versions constructed 1,700 frames. Only stores through selected VM helpers contribute to these counters.

### Test interactions before estimating gains

A second experiment also loads the global helpers in memory. I adds the
same imports. A lets the value retriever declare a second optional key
parameter, which the caller supplies. M omits the five special string
cases in `data_get` solely for the ordinary keys tier and amount.
M estimates the cost of avoiding those checks on this input. It loses
special-key semantics and is more optimistic than a real dispatch table.

| Control | php-rs ms | PHP ms |
| --- | ---: | ---: |
| Unchanged | 34.594 | 7.334 |
| I | 31.585 | 6.516 |
| A | 31.998 | 7.275 |
| M | 33.691 | 7.264 |
| I + A | 29.248 | 6.389 |
| I + M | 31.086 | 6.361 |
| A + M | 30.984 | 7.146 |
| I + A + M | 28.395 | 6.282 |

I + A saved 15.45% of this baseline. Adding M yielded 1.22× overall,
still 4.10 times the 6.919 ms target. Avoid multiplying independent
microbenchmark ratios. The aggregate improvement is bounded by the
time spent in these paths.

## Repeatability

A separate nine-pair run repeated 21 controls. The largest change
in a php-rs median between runs was 3.38%. Uniform Laravel index
lookup went from 2,252 to 334 ns and choose from 6,321 to 4,360 ns.
The SVG miss changed from 955 to 224 ns, while its first hit went
from 175 to 215 ns. The three combined Collections controls took
34.208, 28.996 and 27.945 ms for unchanged, I + A and I + A + M
respectively. The 512 to 513 slot step was 93 to 202 ns.

## Proposed implementation and acceptance criteria

1. **Define branch semantics in the compiler.** Keep the evaluated
   subject, the label evaluation sequence and the destination blocks
   separate until lowering. Represent read timing and ownership
   explicitly. Test the 18 match and switch cases above against the
   pinned CLI before pursuing faster dispatch. Include no-default errors,
   mutation by reference, object destruction, duplicate labels, numeric
   strings, mixed types, NaN, fall-through, break and finally.
2. **Choose a dispatch strategy per site.** Start with immutable
   type-separated indices for proven literal labels. Consider a dense
   integer range only when the span is bounded. Preserve first targets,
   default and unmatched-error edges. Keep the ordered comparison path
   for unsupported subjects and side effects. Test a first-label check
   before lookup for skewed sites. Measure its cost on misses too.
   Use an existing runtime string representation and collision-safe
   equality. Share only request-independent metadata. Record table
   memory in cache accounting and validate freeze, thaw, include remaps,
   target relocation and request isolation.
3. **Reduce unnecessary temporary retention.** First prove that case
   booleans have a single consuming branch and no other live reads.
   Reuse a scalar slot or branch directly. Keep cleanup and error
   paths functional when fusion is disabled. Next consider scalar
   intervals confined to one basic block with no exceptional live-out.
   Model catch and finally edges explicitly before expanding reuse.
   Preserve owning-value release order, constructor ranges, generator
   suspension and fiber transfer. Keep the ordinary path for uncertain
   ownership. Do not raise the stack threshold to hide inflated frames.
4. **Specialize resolved calls.** Validate the cached target identity
   and builtin semantics at a call site before consuming any argument.
   Honor disabled functions, by-reference parameters, named and unpacked
   inputs, warning lines, strict conversion, observers, timeouts and
   exceptions. Retain the original entry point on guard failure. Reset
   request-specific decisions on cached compilation reuse. Separate
   this work from accepting extra arguments on the fused closure path.
5. **Measure cross-workload impact.** For each prototype report emitted
   instructions, slots, live values, table bytes, compilation latency,
   executed probes per dispatch, full-chain time and RSS. Rotate baseline
   and candidate builds. Keep first, last, missing, skewed and uniform
   distributions. Validate exact outputs, diagnostics and side effects
   with the [compatibility workflow](../AGENTS.md), particularly control
   flow PHPTs, optimizer-sensitive engine tests, warm HTTP, FPM and WASI.
   Rerun the nine original workloads unchanged and keep supplemental
   translation and SVG results separate.
