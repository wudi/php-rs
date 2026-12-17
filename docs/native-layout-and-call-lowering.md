# Native stack layout and call lowering at e93fdc42

An unchanged release took **77.99 or 97.92 ms** to run the same
PHP-Parser script with the same arguments and results. The difference
was 64 bytes in an unused environment variable. The slower placement
recurs at 16 KiB intervals on the test machine. In a reduced example
an ordinary integer array read took 11.47 or 31.25 ns per loop iteration.
A debugger showed a 16-byte result straddling a page boundary at the
slow placement. A neighboring copy can also cross the boundary.

This changes how to evaluate small compiler wins. Keep process inputs
comparable, run each candidate at multiple placements and compare the
distributions. The [original baseline](vm-performance-investigation.md)
already ran near the faster placement. Removing the slow case could
improve stability without moving that baseline appreciably.

## A misleading compiler result

Use PHP-Parser 5.10.0 and the [two original input files](../tests/bench/frameworks/nikic_php_parser.php).
A separate instrumented run counted 16,793 tokens, 11,395 shifts,
31,222 reductions, 15,109 callback invocations across 181 rules and
9,080 calls to `getAttributes`. The two CLIs agreed on every rule count.
For every control compare SHA-256 of the serialized AST, serialized
tokens and complete pretty-printed text for **each** file against the
original on both engines. The second timed pass covers both files once.

The generated parser often indexes a stack with `$stackPos-(1-1)`.
The compiler already folds the inner subtraction. In a disassembly
of the [previous 579-file inventory](compiler-performance-investigation.md),
all 393 remaining `Sub` instructions with zero right operand occur in
the PHP-Parser workload. It also contains 1,019 of 1,078 occurrences
of `PathBegin → PathObj → PathDim → SendVarEx`. A successful by-value
send can already consume this sequence using
[`try_send_dimension`](../crates/php-engine/src/vm/calls.rs#L1685).

Use separate in-memory copies of ParserAbstract and the generated
Php8 class. Z removes subtraction by zero for the known stack index.
K casts token start and end stack elements to int, forcing a read
before argument passing. S aliases the token cursor to a local by
reference in the parse loop. J substitutes the bodies of the eight
most frequent callbacks in a rule test with the original fallback.
They cover 6,359 calls. None of these source substitutions is a
proposed language transformation.

| Control | Initial php-rs ms | Equal-length php-rs ms | Equal-length PHP ms |
| --- | ---: | ---: | ---: |
| Unchanged eval | 38.94 | 40.12 | 11.25 |
| Z | 38.74 | 39.55 | 11.23 |
| K | 39.00 | 40.36 | 11.54 |
| Z + K | 45.41 | 40.20 | 11.30 |
| S | 45.68 | 46.79 | 11.37 |
| J | 38.44 | 40.09 | 11.49 |

The apparent Z + K interaction vanished when adding phase timers.
Appending 64 spaces alone changed 45.47 to 38.96 ms with identical
disassembly. Appending 16,384 spaces restored 45.44 ms. The second
series pads all CLI programs to 16,000 bytes and checks each opcode
dump against its unpadded counterpart. S remains slower and adds
about 156,000 handle clones per file pair. J removes about 6,359
frames from 81,682, with negligible impact on elapsed time. Removing
calls indiscriminately is a poor priority here.

## Reproduce without changing a single byte of PHP

Run the unmodified script using the pinned CLIs, Apple M4 Pro, macOS
arm64, Rust 1.100.1, release SHA-256
`fbcd8aeae7b7f1d98c97505f73e1c65558b50f527eea54238949be6d76e05498`.
Use `-n`, disable OPcache, JIT and PCRE JIT, and set
`PHPRS_BENCH_WARM=1`. Measure the second pass returned by
[the standard helper](../tests/bench/framework_pass.php). Keep absolute
paths and all other variables fixed. Change the length of a variable
named `ZZPAD` containing only x characters. An initial sweep of 128
lengths in permuted 128-byte increments found one slow region. Use a
finer sweep around the peak, then confirm in fresh processes.

For one iteration per pass the checksum is `2:83482`. With only
`PHPRS_CORPORA`, `PHPRS_BENCH_WARM` and `ZZPAD` in the environment, five
fresh-process medians reproduced the effect. Lengths depend on the
binary, path names, arguments and environment. A different launch
requires a new sweep.

| ZZPAD bytes | Median ms | ZZPAD bytes with runtime metrics | Median ms with metrics |
| ---: | ---: | ---: | ---: |
| 23,813 | 50.03 | 23,782 | 49.88 |
| 23,877 | 39.77 | 23,846 | 39.30 |
| 40,197 | 49.96 | 40,166 | 49.88 |
| 40,261 | 39.88 | 40,230 | 39.67 |

Compensate for the metrics option and its argument pointer. The
instrumented groups reported two automatic collections, 30,000
roots scanned, zero cycles collected, 2.76–2.83 ms median aggregate
GC pauses, 15,566,432 bytes peak request memory and no source cache
entries. These metrics give no support for a 10 ms shift caused by
collection or source caching.

### Localize the difference

Run the same parsing and printing closure either directly or on a
[separate native fiber stack](../crates/php-engine/src/builtins/fiber.rs#L3).
Select the mode with a one-character change in an equal-length variable.
Use six fresh processes per point. At the peak the direct closure took
50.21 ms and the fiber 39.61 ms. At +64 bytes they took 39.91 and
39.63 ms. At +16,384 bytes the times were 48.11 and 39.94 ms.
The fiber changes the caller chain too. This control localizes the
effect without establishing which instruction causes it.

Use an independent closure with 130,000 iterations per loop, two passes,
seven processes per placement, a packed array of 0 through 255, a copy
with one added string key, and an object holding the same packed array.
Use integer key 7. Check every sum. Each cell includes the loop and
accumulation. A and B are 96 bytes apart in this sweep.

| Expression added to the sum | php-rs A / B, ns | php-rs fiber A / B, ns | PHP A / B, ns |
| --- | ---: | ---: | ---: |
| Local key | 4.50 / 4.52 | 4.47 / 4.48 | 2.30 / 2.30 |
| Packed array, fixed key | 31.25 / 11.47 | 11.69 / 11.67 | 3.85 / 3.87 |
| Packed array, varying index | 30.79 / 14.23 | 14.34 / 14.31 | 4.65 / 4.64 |
| Mixed array, fixed integer key | 29.71 / 13.44 | 13.51 / 13.33 | 4.28 / 4.34 |
| isset on packed element | 17.30 / 17.08 | 17.46 / 16.89 | 10.58 / 10.54 |
| Integer property | 14.78 / 14.40 | 14.19 / 14.55 | 4.06 / 4.03 |
| Array property then element | 33.59 / 22.67 | 23.02 / 22.73 | 6.23 / 6.20 |
| Two packed reads | 58.18 / 22.25 | 22.50 / 22.42 | 6.21 / 6.24 |

After another 16,384 bytes the fixed-key results were 31.04 and 11.75 ns.
The two-read penalty is roughly twice the single-read penalty. Arithmetic
alone and the property alone stay almost unchanged at this pair.

### The ARM64 evidence

The machine reports a 16,384-byte page. [DimensionRead::query](../crates/php-engine/src/vm/execute.rs#L68)
sends ordinary and silent integer reads to `query_int` with
`Zval::deref`. The `isset` path is different. Inspect the exact measured
executable with `nm` and `xcrun llvm-objdump`. In this build
[`run_ops`](../crates/php-engine/src/vm/execute.rs#L1295) reserves
0x60 + 0x760 bytes on the native stack. The code at one hot call site
does the following.

| Instruction or address | Observed operation |
| --- | --- |
| `run_ops + 0x204c` | Form the indirect result address in x0 at SP + 0x1f8. |
| `run_ops + 0x2054` | Call the integer query specialized for dereference. |
| `query_int + 0x17c`, then +0x180 | Load 16 bytes into q0, then store them through the saved result pointer. |
| `run_ops + 0x2058`, then +0x2068 | Read the result tag, then load 16 bytes from SP + 0x1f8 on a hit. |
| `run_ops + 0x2134`, then +0x2154 | Store and reload eight bytes at SP + 0x1e8 + 7 while moving the result. |

Separate LLDB runs stopped at the entry of the specialized query
before its prologue, recorded x0, SP and the caller, disabled the
breakpoint and continued. Ignore early autoloader calls. The parser
probe skipped the first 800 hits and selected x0 − SP = 504. The
return site was `run_ops + 8280` in both the microbenchmark and the
actual parser. The following are individual diagnostic runs, separate
from the release medians.

| Result pointer modulo page size | Fixed-key ns | Parser ms | Relevant access |
| --- | ---: | ---: | --- |
| 0x3fb8 | 11.3 | 40.26 | Within page |
| 0x3fe8 | 11.7 | 41.04 | Within page |
| 0x3ff8 | 30.8 | 49.84 | 16-byte result touches both pages |
| 0x0008 | 27.7 | 46.31 | Neighboring eight-byte access begins at 0x3fff |
| 0x3ff8 after another page | 30.8 | 50.47 | Same split repeats |

At the second slow placement, the result itself is within the new
page. Subtracting nine from its address gives the address of the
neighboring store. A second breakpoint directly on `stur x9, [x10, #7]`
confirmed the effective address at the last byte of a page with a
27.2 ns fixed-key loop. Neighboring placements with no split measured
about 11–12 ns. This identifies two concrete split accesses. It does
not establish the fraction of the slowdown caused by each instruction
or a particular CPU stall mechanism. A controlled change to generated
machine code would be needed for that attribution.

Four separate three-second, 1 ms profiles support the localization.
The specialized integer query was on top in 115/2,483 and 99/2,511
main-thread samples at the two slow placements, versus 43/2,496 and
66/2,515 in their controls. The counted samples do not include all
costs in the inlined caller.

### Test across unmodified frameworks

Use the default iteration count explicitly, match the aggregate byte
lengths of the command arguments by adjusting the padding, and compare
two placements 64 bytes apart. Alternate engine and placement order,
discard one warmup and take five fresh-process medians. Verify identical
checksums on both engines and placements. These points deliberately
target the PHP-Parser peak and a nearby control. They do not sample a
production distribution.

| Workload | php-rs peak setting / control, ms | PHP same settings, ms |
| --- | ---: | ---: |
| CommonMark | 133.90 / 129.96 | 28.37 / 28.26 |
| Doctrine DBAL | 28.05 / 27.53 | 14.26 / 14.39 |
| Laravel Collections | 36.79 / 34.58 | 7.38 / 7.35 |
| PHP-Parser | 97.92 / 77.99 | 20.65 / 20.81 |
| Symfony expressions | 34.77 / 32.88 | 6.21 / 6.25 |
| Symfony routing | 29.45 / 27.85 | 6.30 / 6.32 |
| Symfony YAML | 301.76 / 287.75 | 71.07 / 71.27 |
| Twig | 79.82 / 79.69 | 19.77 / 19.77 |
| WordPress HTML | 80.52 / 74.70 | 19.49 / 19.56 |

Geometric mean of the paired elapsed-time ratios was 1.066 for php-rs
and 0.997 for PHP. The earlier 77.81 ms PHP-Parser baseline is already
close to 77.99 ms. Even a perfect fix for this peak cannot be credited
as a further 25.6% gain against the baseline. PHP-Parser would still
need to reach 15.56 ms for 5×.

## When optimizing the callee slows down the caller

The reference compiler at `50207d1f5ad` skips return verification
for a literal whose actual value type is already admitted by the
declaration (`Zend/zend_compile.c:2676–2689`). In php-rs
[`compile_return`](../crates/php-engine/src/compile/stmt.rs#L1310)
emits verification for ordinary non-void, non-mixed returns.
[The implicit fallthrough](../crates/php-engine/src/compile/class.rs#L1364)
also reserves a temporary for checking a missing return, including
for mixed. Arrow functions lack that trailing block.

In the same 5,485 non-main units, 6,979 verification instructions
include 3,104 with no operand and 928 with a printed scalar literal
operand. In 222 units the first instructions are a literal verification
and a return. These are static candidates. Type acceptance, reachability,
actual calls and runtime guards still need checking. PHP-Parser accounts
for 114 such units, Twig 66 and Symfony YAML two.

### An unreachable statement changes dispatch

Sum 180,000 calls per pass. Compare `return 7;`, the same body followed
by an unreachable `$unused = 1;`, and a declared int return. The dead
assignment introduces one local. The executed body remains one return
in the first two cases. Report nine-pair medians in ns/call including
the loop. The second series uses seven pairs of 16,000-byte scripts.

| Caller | Plain / dead / int, php-rs | Same order, PHP | Frames per call, php-rs |
| --- | ---: | ---: | ---: |
| Named function | 44.1 / 38.7 / 41.5 | 11.0 / 12.3 / 11.1 | 0 / 1 / 1 |
| Function by string | 51.9 / 42.1 / 44.5 | 15.9 / 16.6 / 16.0 | 0 / 1 / 1 |
| Closure | 88.4 / 41.2 / 44.3 | 11.8 / 12.7 / 12.0 | 1 / 1 / 1 |
| Static closure | 87.8 / 41.6 / 44.2 | 11.9 / 12.6 / 11.8 | 1 / 1 / 1 |
| Method on a local | 15.8 / 44.1 / 47.2 | 10.3 / 11.1 / 10.3 | 0 / 1 / 1 |
| Method on a new temporary | 115.0 / 79.3 / 82.0 | 18.9 / 19.6 / 18.8 | 1 / 1 / 1 |
| Static method | 16.8 / 44.9 / 46.8 | 11.6 / 12.8 / 11.5 | 0 / 1 / 1 |

At equal source length the closure still took 87.94 vs 40.86 ns,
and the local method 15.62 vs 44.25 ns. Untyped and mixed arrow
functions took 86.96 and 86.84 ns against 43.55 ns for int in a
separate 230,000-call series. Removing the explicit check on a
regular method alone can still leave the implicit check's slot.
The mixed method has one slot and took 43.39 ns.

[`OpArrayRef::allocate`](../crates/php-engine/src/opcode.rs#L1723)
recognizes a zero-slot immediate scalar return. Local and static
method calls can consume the constant directly. The
[dynamic path](../crates/php-engine/src/vm/calls_fast.rs#L704) rejects
that marker before it can use a fused frame. The
[general constant shortcut](../crates/php-engine/src/vm/calls.rs#L3613)
then rejects closures. Thus the closure misses both shortcuts and
still enters a frame. Its handle clones rise from one to two per call.
A temporary method receiver meets a similar rejection
[at the direct site](../crates/php-engine/src/vm/calls_fast.rs#L323).
The marker describes a callee property. Whether it pays off depends
on the caller and the available fallback.

### Check the budget in Symfony YAML

Instrument methods in five Symfony YAML 7.4.26 classes for one
[standard parse and dump](../tests/bench/frameworks/symfony_yaml.php).
Compare the complete parsed data and dump by digest on both engines.
The two typed regex literal helpers each execute 39 times. Removing
their return declarations in an in-memory copy removes about 78 frames
out of 1,911, yet time changes from 724.54 to 723.92 µs in the
equal-length control. That difference is too small to count.

`Parser::preg_match` runs 246 times. During parsing, 80 of 90 calls
supply a matches argument. All 156 dump calls use two arguments,
return zero and originate at `Inline.php:196–199`. The wrapper at
`Parser.php:1505–1511` forwards five arguments including an output
variable and checks for failure. Calling the builtin directly at
those four sites took 704.42 µs. Bypassing the wrapper throughout
Parser and Inline took 696.86 µs. The latter saves about 3.8% on
valid input and removes the wrapper's exception handling. Keep that
handling in any implementation. The VM already distinguishes
[two arguments and capture output](../crates/php-engine/src/builtins/pcre.rs#L634).
A future compiler can test whether an omitted by-reference output
is unobservable on the successful path. It must preserve errors,
last-error state, namespace resolution, offsets and live aliases.

## Proposed order and rejection tests

1. **Stabilize measurements first.** Include a launch-size sweep for
   each binary and a separate ordinary launch. Record median, slowest
   reproducible band and width. Compare matched settings and rescan
   after any code generation change. Reject a patch that merely moves
   the peak to another offset. The current result is specific to this
   Apple Silicon release. Repeat independently on Linux and on server
   worker stacks.
2. **Test eliminating the split temporary.** Start with the by-value
   integer read. Compare a caller-provided aligned result, a checked
   scalar result returned in registers and the existing lowering.
   Inspect generated assembly, including neighboring copies and both
   page boundaries. Keep existing value layout and the generic miss
   path. Validate references, undefined-key diagnostics, silent reads,
   overlapping temporaries, destructor order, GC and exceptions.
   A useful first gate is a worst-to-typical ratio below 1.05 for
   integer reads and PHP-Parser with no loss at ordinary placement.
3. **Decouple constant classification from dispatch.** On an ineligible
   constant shortcut, attempt the usual fused frame if all its guards
   hold. Then test literal return proofs separately. Preserve signatures
   and reflection, missing-return checks, by-reference verification
   after finally, runtime overrides, coverage, interrupts and last-owner
   release. Never insert a dummy local as a fix. Compare closures,
   temporary receivers and local methods in the same run.
4. **Recheck complete workloads.** Twelve direct comparisons matched
   PHP's merged output and exit status, including int-to-float widening,
   strict rejection, mixed fallthrough, a reference changed by finally,
   subclass dispatch, temporary destruction, by-reference arguments
   and subtraction on non-integers. Casting an argument can break
   reference passing. Removing subtraction can suppress a type error.
   After implementation require release differential and engine tests,
   upstream return-type, array and fiber tests, warm HTTP cache checks
   and the nine untouched workloads. No proposed optimization has been
   implemented or credited toward 5×.
