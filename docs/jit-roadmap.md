# Cranelift JIT roadmap

The Cranelift tier is opt-in with `PHPRS_JIT=1`. It compiles eligible user
functions on demand and can compile an isolated script entry point with its
eligible callees. Each compiled invocation owns its temporary values and
buffers output before committing it. Guard failures replay the body in the
interpreter. Interpreter call frames, compiled-source caching, and request
startup follow the current master implementation.

## Compatibility baseline

Release builds on arm64 macOS compared with PHP 8.5.14-dev at php-src
`50207d1f5ad`. The master baseline was `71063d6f`. Each PHPT run compared
merged stdout and stderr and process exit status.

| Suite | Build | Pass | Fail | Skip | Stale |
| --- | --- | ---: | ---: | ---: | ---: |
| Zend/tests | master | 5,265 | 36 | 130 | 1 |
| Zend/tests | JIT enabled | 5,265 | 36 | 130 | 1 |
| ext/standard | master | 3,272 | 116 | 520 | 4 |
| ext/standard | JIT enabled | 3,274 | 114 | 520 | 4 |

The two Zend verdict changes came from `random_int()` selecting which suffix
the tests print. Both deterministic substitutions passed on both binaries.
The two standard-library changes were passes for `array_rand.phpt` and
`bug60602.phpt`, which are sensitive to randomness and timing respectively.

The rebase exposed observable changes in first-output location, output-handler
chunk boundaries, variables read by `auto_append_file`, string literal
refcounts, and the OOM line for recursive fibers. Focused differential probes
and the original PHPTs cover those fixes. Native code now borrows literals
from pinned op arrays. The VM owns compiled entries and releases the executable
memory and call tables at destruction.

## Measuring the native tier

Time a call from an interpreted wrapper so the same script can measure startup,
compilation, and the native loop without putting `hrtime()` inside the
compiled body.

```sh
PHPRS_JIT=0 python3 tests/bench/run.py -k jit_arith_loop
PHPRS_JIT=1 python3 tests/bench/run.py -k jit_arith_loop
```

On an arm64 macOS host, the 11-run medians for 3,000,000 iterations were
38.41 ns per iteration on master and 1.12 ns with JIT enabled, including the
first native compilation. End-to-end times were 145.9 ms and 33.6 ms. At 10,000
iterations both configurations took about 30 ms end to end. The benchmark
checks the sum before reporting a timing.

An experiment with Cranelift's `speed` optimization level reduced the long
loop to 1.01 ns per iteration. The measured single-iteration function call,
which includes compilation, rose from 0.36 ms to 0.44 ms. The long script's
end-to-end median was 35.8 ms with `speed`. Keep the default code-generation
configuration for now and revisit stronger optimization for hot bodies.

## Compilation and fallback profile

Set `PHPRS_JIT=1 PHPRS_JIT_STATS=1` to emit one `PHPRS_JIT_STATS` JSON
line to stderr when a profiled VM is destroyed. The profile runner collects
the reports from fresh CLI processes.

```sh
python3 tests/bench/jit_profile.py tests/bench/jit_cold_leaves.php
python3 tests/bench/jit_profile.py tests/bench/func_call.php
python3 tests/bench/jit_profile.py tests/bench/jit_arith_loop.php 3000000
```

- `compile_user` and `compile_program` report attempts, emitted variants,
  nanoseconds inside compilation, and rejection counts for analysis, the
  call table, and the backend. A nested callee's compilation is charged once.
  Admission checks, whole-program preparation, and native execution are
  outside this timing.
- `entry_cache_hits / entry_lookups` measures successful reuse of an existing
  native variant. Lookups include compiler queries about callees.
- `native_completed / attempts` measures how often a VM boundary completes
  natively. `native_completed / native_entries` measures the success rate
  after native entry. Main scripts and user calls have separate counters.
  Calls inside a native body contribute their exit reason when one propagates
  to the VM boundary. The reason counters distinguish admission, compile
  rejection, warmup, output replay, and classes of native guards.

Seven fresh-process profiles before and after the warmup change on arm64
macOS produced these compile-time medians.

| CLI workload | Compile time before / after | Native behavior after warmup |
| --- | ---: | --- |
| 200 one-shot leaves | 7.25 / 0.005 ms | 200 calls interpreted during warmup, 0 user variants emitted |
| Integer sum loop | 0.314 / 0.287 ms | 1 of 1 user calls completed natively |
| 1 million scalar calls | 0.671 / 0.647 ms | 1,000,000 of 1,000,000 completed natively, 1,000,002 of 1,000,005 variant lookups hit |
| 1 million property-reading method calls | 0 / 0 ms | 1,000,000 ineligible user calls |
| Top-level array benchmark | 0.552 / 0.520 ms | 1 native main entry replayed after an unresolved callee |

Short straight-line leaves with at most 12 eligible opcodes now compile on
the eighth eligible direct VM call. Native callees can still compile on
demand, and a loop can compile on its first call. The one-shot benchmark
dropped from 200 emitted user variants to zero. In nine paired runs with
statistics disabled, its median process time went from 31.58 ms to 22.66 ms.
The scalar call benchmark measured 156.27 ms and 155.38 ms end to end.

With statistics disabled, the warmup change was compared per test against
the same master baseline over all 9,344 PHPTs in `Zend/tests` and
`ext/standard`. Raw results were 5,264 pass / 37 fail / 130 skip / 1 stale
for Zend and 3,273 pass / 115 fail / 520 skip / 4 stale for standard.
Serial rechecks reproduced the same existing diagnostic difference on both
binaries for `gh18572.phpt`, and both passed `filesize_basic.phpt`.
All 29 JIT differential cases passed.

## Warm WordPress requests

The local WordPress 7.1.4 fixture used the default theme and its existing
loopback MySQL database. PHP 8.5.14-dev supplied the reference homepage with
OPcache disabled. Three HTTP warmups preceded each set of twenty sampled
requests. All sampled response bodies matched the reference.

The previous JIT attempted 652 ordinary variants per warm request. Analysis
rejected 541 and emitted 104. It completed 3,517 of 102,560 user-call
attempts natively, or 3.43%. Of 3,756 native entries, 239 replayed for a
callee guard. The largest interpreter fallback buckets were arguments
(41,342), compilation rejection (24,894), and ineligibility (21,151).

An opcode rejected during ordinary lowering is shared across argument
signatures for that body. Type-dependent analysis failures keep their
per-signature behavior, and the whole-program tier has independent
eligibility. Per request, the change removed 70 compilation attempts and
recorded 19,288 hits on the new rejection cache. Emitted variants and native
completions matched the prior build. The optional profile now includes
`unsupported_opcodes` within each compile report and
`structural_cache_hits` per VM. The most frequent opcode rejections were
`BindGlobal` (102), `TypeCheck` (56), and `InitMethodCall` (48).

Across 60 warm samples per build with statistics disabled, HTTP median
latency was 267.17 ms before and 266.81 ms after, with p95 of 275.00 ms and
272.96 ms. The highest post-request RSS sample was about 384 MiB in both
builds. Profiled compilation time was around 19 ms per warm request in both
runs.

A single static FPM worker served the same homepage over a local FastCGI
socket. With statistics disabled and twenty samples after three warmups,
median latency was 235.85 ms with JIT disabled and 266.75 ms with JIT
enabled. The corresponding p95 values were 241.09 ms and 278.02 ms, and
the highest sampled RSS was 383 MiB and 386 MiB. Both modes matched the PHP
HTTP reference body for every request.

The two CLI PHPT suites were rerun against master `71063d6f`. Zend reported
5,265 pass / 36 fail / 130 skip / 1 stale and standard reported 3,274 pass /
113 fail / 520 skip / 5 stale. Serial rechecks of changed verdicts found
existing diagnostic or fixture variability and randomized output.
All 29 JIT differential cases passed.

## Request-local compilation threshold

CLI-server and FPM now wait until the 64th eligible direct call to compile
ordinary bodies. A backward branch in a body without a call opcode still
allows immediate compilation. The threshold resets with the request VM.
CLI call admission and native callee resolution keep their existing paths.

On the WordPress homepage, sampled ordinary compile attempts fell from 582
to 96 per request, and emitted variants from 104 to 21. Profiled compile time
fell from 20.36 to 4.15 ms. The new tier completed 3,325 calls natively per
request, down from 3,517, and callee replays fell from 239 to 58.

| Same-session WordPress HTTP, JIT enabled | Previous policy | 64-call policy |
| --- | ---: | ---: |
| Warm median, 60 samples per build | 290.83 ms | 276.76 ms |
| Warm p95 | 309.96 ms | 292.10 ms |

Both versions returned the PHP reference body on every measured request.
For FPM with statistics disabled, two alternating runs gave 40 warm samples
per mode. Median latency went from 298.73 to 273.32 ms with JIT enabled.
The updated build with JIT disabled measured 254.00 ms. Corresponding p95
values were 305.49, 299.59, and 264.63 ms. Every FPM response body matched
the PHP reference.

A five-request HTTP check verified that a standalone arithmetic loop compiled
on its first call and a short leaf compiled on call 64 in each request.
The paired CLI medians were 0.93 ns per iteration on both builds for the
arithmetic loop and 169.76 versus 169.65 ms end to end for the million-call
benchmark.

Against master `71063d6f`, Zend reported 5,265 pass / 36 fail / 130 skip /
1 stale and standard reported 3,273 pass / 114 fail / 520 skip / 5 stale.
Serial rechecks of changed verdicts found the same existing differences,
fixture variability, or randomized output. All 29 JIT cases passed.

## Argument preparation and cached rejection

Signature decoding uses a fixed-size array. In CLI-server and FPM, calls to
bodies with an existing structural rejection, ineligibility marker, or
deopt limit go directly to the interpreter before argument preparation.
Signature-specific compilation failures still require a signature lookup.

The new `early_rejections` counter recorded 47,618 skips per warm WordPress
request. Native completions stayed at 3,325. Fallback classification records
the first reason encountered, so some calls previously counted under
arguments now appear under their cached body rejection.

| Workload | Previous median | Updated median |
| --- | ---: | ---: |
| WordPress HTTP, 60 warm samples | 268.35 ms | 267.18 ms |
| WordPress FPM, 40 warm samples | 271.53 ms | 271.79 ms |
| CLI million-call benchmark, 9 paired samples | 166.08 ms | 138.98 ms |
| CLI arithmetic loop, per iteration | 0.893 ns | 0.896 ns |

These timing comparisons disabled statistics and enabled JIT on both
builds. The updated FPM build with JIT disabled measured 256.19 ms in the
same session. All measured HTTP and FPM bodies matched PHP.

In a separate HTTP stress case with statistics enabled on both builds,
2,000 calls passed a 10,000-element array into a function whose bytecode
cannot compile. Each warm request skipped 1,936 redundant argument checks,
and median latency went from 8.36 to 2.52 ms. Both versions returned the
same body as PHP.

Against master `71063d6f`, Zend reported 5,263 pass / 38 fail / 130 skip /
1 stale and standard reported 3,273 pass / 114 fail / 520 skip / 5 stale.
Serial rechecks and deterministic random-input probes found no reproducible
new compatibility differences. All 29 JIT cases passed.

## FPM profile and admission experiment

The same WordPress fixture, one static worker and a local FastCGI socket
were used for all variants. Performance runs used the branch based on
master `71063d6f`. Every run compared the homepage bytes with
PHP 8.5.14-dev. Timing runs disabled telemetry and alternated the order of
the variants. CPU sampling ran separately for six seconds per mode at a
nominal 1 ms interval, after four warm requests.

With JIT enabled, the before profile included 110 stack hits in JIT entry
handling and 83 in lowering, counted inclusively. Lowering is part of JIT
entry, so those counts overlap. The interpreter user-call stack also
appeared more often with JIT enabled, and the JIT admission work is partly
inlined there. The JIT-off sample had 20 matched requests and the JIT-on
sample had 21. The stack counts locate work in compilation and admission
without assigning exact wall-time differences to either.

The first candidate moved signature preparation past the web warmup for
already observed, arity-compatible calls. Full checks still run before any
native entry. It also reused the Cranelift frontend and backend contexts
within one VM. The backend code context is cleared on successful and failed
compilation, and each request keeps ownership of its own executable code.
On the homepage, this candidate bypassed about 17,000 warmup preparations.
Its first paired FPM run measured 267.88 ms before and 267.23 ms after,
alongside 259.55 ms for JIT off. This leaves the latency effect of that
candidate small on this fixture.

A second run compared four configurations with 40 warm samples per
configuration, split across two opposite-order passes.

| Configuration | Median | p95 |
| --- | ---: | ---: |
| Previous build, JIT on | 270.91 ms | 278.86 ms |
| Reused contexts and early warmup, threshold 64 | 273.48 ms | 283.28 ms |
| Reused contexts and early warmup, threshold 512 | 261.35 ms | 282.07 ms |
| Updated build, JIT off | 254.89 ms | 259.88 ms |

The 512-call variant improved the median in both passes. It reduced the
same-session JIT-on gap over JIT off from 6.3% to 2.5%. Its p95 was
3.21 ms higher than the previous JIT-on build in this run. The threshold
selection targets median request latency for this workload.

A separate, fully crossed run measured both builds with JIT on and off
(40 warm samples per cell).

| Build | JIT on median | JIT off median | JIT on p95 | JIT off p95 |
| --- | ---: | ---: | ---: | ---: |
| Previous | 256.36 ms | 253.63 ms | 263.30 ms | 269.30 ms |
| Updated | 252.76 ms | 248.27 ms | 266.42 ms | 256.31 ms |

The JIT-on median fell in both sessions, by 3.5% and 1.4%. The updated
build's measured JIT-on overhead ranged from 1.8% to 2.5%. The off control
also moved between builds and sessions, so the data support an improvement
in measured JIT-on median latency on this fixture. The relative on/off
overhead varied by session. The paired CLI
million-call median was 133.43 versus 133.45 ms.

Separate runs with telemetry enabled measured a median 5.03 to 1.05 ms in
compilation per request. User compile attempts dropped from 96 to 20,
emitted variants from 21 to 6, and native completions from 3,325 to 2,051.
The follow-up six-second worker sample covered 22 matched requests and
counted 23 inclusive JIT entry hits and 15 lowering hits. A five-request
HTTP probe confirmed that the standalone arithmetic loop still compiled on
its first call and the leaf compiled on call 512 in every new request VM.

The updated web policy counts arity-compatible calls during an established
warmup and validates the actual argument types before invoking or compiling
native code. CLI admission, immediate standalone loops and the request-local
ownership of native code keep the earlier paths.

After rebasing onto local master `25d8633d`, both release binaries were
built from clean source and compared against the pinned PHP reference.
Zend passed 5,262 on master and 5,264 on the JIT branch, with 39 and 37
failures. Standard passed 3,272 and 3,273, with 115 and 114 failures.
Serial rechecks found no reproducible new regression. All 29 JIT cases
passed, and the rebased FPM build matched the reference homepage in both
JIT modes.

### Evidence for further admission changes

Treat eligibility and profitability as separate decisions. Profile by
bytecode body and parameter signature, with ordinary and whole-program
variants measured separately. Reuse the actual compilation timer and
measure the complete interpreted and native call paths, including argument
preparation and replay. Compare compile cost with the observed saving per
call and the number of calls remaining in a replayed request. Compare any
resulting policy with the fixed thresholds and JIT off under the same
request stream, checking tail latency and long-loop results alongside median
latency.

Inside one VM the bytecode identity can use the existing op-array owner.
Request-to-request profiles would need validated immutable compiled-template
identity and dependency versions. Generated code currently holds pointers
to request-owned literals and callee tables, so executable sharing would
also require a design for rebinding and lifetime. The current results support
the chosen median-latency policy on this fixture. Per-body payback and
cross-workload thresholds still need measurement.

## Numeric division, internal calls and type checks

### Numeric division

PHP's `int / int` is an int when the quotient is exact and a float otherwise.
The first lowering treated every int quotient as an int and deoptimised when
the remainder was nonzero, which replayed the whole body in the interpreter.
Every per-opcode benchmark ends with `(hrtime(true) - $t) / $n`, so that
deoptimisation discarded all of the loop's native work.

Division now carries a run-time kind. The analysis marks an `int/int`
quotient `M_NUM`, a tag bit outside the single-value set; a companion I32 slot
per value carries the tag the quotient actually has. The runtime helper
`php_jit_num_div` writes both words: the int when the remainder is zero, the
double's bits otherwise, and the `PHP_INT_MIN / -1` double. Only the ops that
pass a value through without inspecting its kind accept `M_NUM` -- copy,
assign, echo and the rope ops. When a quotient reaches anything else, the
analysis retries the body with the tag disabled, which restores the previous
static-tag analysis for those bodies. `numeric_division.php` covers the exact,
inexact, copied, `/=` and rope cases, and `division_by_zero.php` checks that a
zero divisor still deopts into PHP's fatal error.

### Internal calls and node defaults

`range(int, int)` joins the internal-call intrinsics: the helper builds the
array through the interpreter's own `range`, allocates it in the call's arena,
and deopts when the span exceeds a bound, so the element bytes and the memory
behaviour stay the interpreter's. `foreach_loop` fell from 70.05 to 4.67
ns/op. A whole-program method body may now read `$this` properties: a fresh
node stores the class's scalar literal defaults, and a property is marked
null-capable only when a store can put null there, so `return $this->v;` no
longer rejects the body. Eligibility is decided after class detection, which
lets the entry body of a node program compile.

### Type checks

`is_int()` and the other dedicated predicates compile to `TYPE_CHECK`. The
answer follows from the operand's static tag, so the op becomes a constant.
A number of run-time kind and a null-capable scalar reject the body, since
their answer varies; an undefined read keeps its interpreter warning through
the existing deopt. A whole-program node tests its word instead, because a
node word is null when it is 0. `type_check.php` covers the folded predicates,
a discarded result and the undefined-variable warning, and
`node_type_check.php` covers `is_object`/`is_null` on node words.

### Growing a string in place

`$s .= $x` allocated a fresh arena string on every execution, so a loop that
builds one string cost a copy of its whole prefix per iteration and doubled
the arena, and a large one deoptimised at the arena poll and replayed the
whole body interpreted. It now takes Zend's own fast path,
`!ZSTR_IS_INTERNED && Z_REFCOUNT == 1` then `zend_string_extend`: the bytes
grow inside the existing buffer, and the arena is charged only the growth.

Whether a slot may be grown is a must-dataflow over the lowered body,
`grow_sites()`. A slot holds a string only it refers to when every write on
the path produced a fresh arena string -- a concatenation, a rope append, a
dimension read, or its own copy of a literal -- and no op since then handed
its word to another holder: a slot copy, a cast or rope start that returns the
same string, an argument buffer, or a node property. Paths meet with "and", so
an alias taken on one branch, or a loop-carried value the header cannot prove,
keeps the copying helper. A literal's bytes belong to the op array, so a
literal assigned to a slot that may be grown is copied into the arena
(`php_jit_str_copy`) once and the growth proceeds from there; that copy is what
makes the classic `$s = ""; while (...) { $s .= $piece; }` grow at all. The
copy is not paid elsewhere: `own[]` names exactly the slots with a growth site,
and every other slot keeps the literal's pointer, so `$s = "x";` in a loop is a
pointer store rather than an allocation. That is safe because no other compiled
path mutates a string in place, and the interpreter's own mutation paths
(`ZEND_FAST_CONCAT`, `zend_string_extend`) copy when the refcount shows the op
array's own reference. The refcount test still covers every holder the compiled
subset does not see: an array element, a return value, an interpreter variable.
`string_assign.php` covers a literal-initiated growth, a shared literal, an
expression result, a parameter and an array element.

`string_append.php` measures the accumulating idiom, and `string_grow.php`
covers the aliasing cases: a copy taken before the append, an array element, a
parameter and its caller, a rope's first operand, a cast, a self-append, a
loop-carried alias, and two calls that build their own strings.

### A concat result that takes over its destination

`$s = $a . $b` lowers to a concat into a temporary and a copy of that temporary
into the slot, so `$s = "x" . $i;` in a loop built a fresh string every
iteration even though the string `$s` already owned was about to be dropped.
The analysis now pairs a concat whose temporary has exactly one reader with the
assignment that immediately follows it, when that assignment targets a different
slot and both sides are provably strings (`pair[]`). `grow_sites()` treats such
a destination like a `.=` target: the ordinary freshness dataflow decides
whether the string in the slot is the slot's own, and the site records a `reuse`
destination. The lowering then calls `php_jit_concat_into` instead of the
pooled constructor: it clears the existing bytes, refills them, and charges only
the growth. The temporary dies at the assignment, so no other compiled path can
observe the old bytes; a string that is interned, shared with a slot, an array
element or an argument falls through to the ordinary allocation, because the
runtime guard is the same `!ZSTR_IS_INTERNED && Z_REFCOUNT == 1` test as `.=`.

A bare `$s = a . b` where the concatenation itself reads `$s` (`$s = $s . $i;`)
is not a reuse: the destination is an operand.

A rewind and a reuse site in the same loop are mutually exclusive, and
`rewind_sites()` decides which. The slot a concat builds into does not read its
old value opcode-level, so liveness does not protect it: the reuse makes the
slot live across the back edge even when nothing else reads it. A body with no
other allocation has nothing to reclaim, so it keeps the reuse and stays whole.
A body that does allocate elsewhere keeps its rewind and drops the reuse, since
each iteration's reclaimed storage is worth more than the one string.
`concat_reuse.php` covers the rewritten destination, a pre-loop alias, an array
escape, a loop that also allocates, a self-concat, every scalar operand type, a
value that outlives the loop, nested loops and a parameter.

A scalar cast has the same shape -- `$s = (string)$i` is a cast into a temporary
and an assignment -- and the same takeover. `pair[]` now also pairs a
`CAST` with string result whose operand is statically an int, bool or null (the
kinds `php_jit_text_into` formats itself: itoa digits, `"1"`, nothing) with the
assignment that follows it. The helper mirrors `php_jit_concat_into`: it
rewrites the destination's own bytes under the same interned/refcount guard,
sets the UTF-8 flag the way a fresh `ZStr::new` would, and charges only the
growth. A float, array or object operand keeps the general conversion, which
needs the `Vm`, and a string operand hands its own word back rather than making
one -- neither is a reuse. `string_cast` went from 42.7 to 11.4 ns/op against
PHP's 18.2; `cast_reuse.php` covers the rewritten destination, a pre-loop alias,
bool and null operands, an array escape, a loop that also allocates, a value
that outlives the loop, a parameter and a float operand.

### Freeing an iteration's arena

Compiled values live in a per-call arena that the interpreter boundary would
otherwise own, so a loop that discards a value each iteration - `$s = "x" . $i;`
- accumulated every one of them. The 8 MB budget then deoptimised the call and
replayed it interpreted, which made such a loop *slower* with the JIT on than
off (201 vs 166 ns). A rewindable loop now reclaims its storage at the back
edge: `php_jit_arena_rewind` truncates the arena's string and array lists to a
mark recorded when the loop was entered, and drops their references there.

The mark cannot simply be recorded at the loop head. The compiler lays a loop
out bottom-tested, so the head is the body's first instruction and the only
edge *into* it is the back edge; the entry passes through the test instead. The
analysis therefore marks the edges that enter the loop's natural region
(`fwd ∩ bwd` around the head) from outside it. Head 0 is the exception: its
entry is the function's start, which is no edge, so its mark is recorded once in
the prologue - never at the back edge, where it would record the position the
rewind is about to free to.

Whether the rewind is sound is a may-taint fixpoint over the region that starts
at the entry points and asks, at the head, which slots may hold a pointer into
the arena allocated *since the mark*. It is intersected with must-liveness:
a slot that survives the head must not be tainted. A value that was already in
the arena before the loop sits behind the mark and is never freed; an array
holds its strings through `Rc` clones, so truncating the arena's own list
cannot free bytes the array still refers to; node words are raw and node mode
does not rewind at all. A body whose region never allocates is skipped, because
the two calls cost more than the loop spends - so an intrinsic counts as
allocating only when it builds something (`range`), not when it returns a word
(`count`, `strlen`, `intdiv`, `abs`, `hrtime`). The loop
`$s = $s + count($a);` had been paying a rewind per iteration for a body that
allocates nothing; `count_call` went from 4.3 to 2.5 ns/op (PHP: 5.0).
`arena_rewind.php` covers the
discarded operand, a pre-loop value read in the loop, an alias taken inside it,
a dimension read feeding a concatenation, nested loops, output written inside a
rewindable loop, and a non-allocating loop.

The arena budget is polled at the safepoint from the same bytes counter. A
rewind restores that counter, which would hide the peak, so the arena keeps a
sticky `over` flag that `charge()` sets and the poll reads: a loop may pass the
budget for one iteration and still deoptimise, even though the next rewind
brings the counter back down. Strings live in fixed-size chunks whose entries
a rewind empties rather than frees, so the chunk allocations - not the dropped
string refs - are what the arena keeps between iterations.

The rewind also recycles the buffers of the strings it frees. `ZStr` is an
`Rc<Vec<u8>>`, so building one asks the allocator twice - once for the bytes,
once for the `Rc` header - and freeing it asks twice more. `truncate_strings`
now unwraps a string whose `Rc` nothing else holds and keeps up to 16 buffers
of at most 4 KiB in the arena; the concat, append and literal-copy helpers
build in one of those, so the per-iteration sequence is a single `Rc`
allocation and a single free. A shared `Rc` (an array element, an argument)
and a large buffer just drop.

`string_concat.php` goes from 166 ns interpreted to 46 ns compiled (reference
php: 30 ns): the bytes are reused across iterations and only the string header
is allocated, instead of 20 MB accumulating before a deopt; the remainder is
the `Rc` allocation, which the value representation fixes. A loop that
discards 39 MB of strings stays native for its whole run.

### Read-only `global` in a calling body

`global $x` binds the CV to a copy of the value, not the interpreter's `ZRef`
alias. The old gate required a body to contain no call at all, because a call
could change the global through `$GLOBALS` or an extension hook. That was
stronger than necessary: no lowered op writes the global table (`$GLOBALS` and
`$_SESSION` read through `FETCH_R`, which this subset does not lower), a
compiled callee cannot either, and a call that could reach such a body leaves
native code and replays the entire body in the interpreter before anything is
observable. The gate now keeps only the write scan over the bound CV, which is
the case the interpreter's alias actually requires. The runtime helper still
re-reads the VM's current global on every native entry and deopts on a tag or
element-kind change. `bind_global_isset.php` now covers a read-only `global`
body that calls a user function and an intrinsic: it completes natively, a
later native entry sees the updated global, and a tag change deopts.

## Optimization order

1. **Reduce the cost of low-coverage requests.** Use the WordPress profile to
   measure which compiled functions repay their compile cost within one
   request. Compare request-level admission and hotness policies with JIT
   disabled, using both the default site and workloads with long native loops.
2. **Make fallback boundaries explicit.** Audit the generated-call ABI and
   specialize PHP signatures only where the interpreter's coercions and
   diagnostics agree. Expand focused coverage for overflow, array COW, short
   writes, timeouts, signals and recursive calls. Use interpreter-owned
   execution points for effects that callbacks or shutdown code can observe.
3. **Bound request and variant costs.** Put a budget on native variants and
   code bytes per VM. Stress repeated eval and warm HTTP/FPM workers. Track
   memory across requests and verify extension and class identities before any
   cross-request code-cache reuse.
4. **Expand coverage from measurements.** Start with hot unsupported opcodes
   in the measured workloads. Keep method lookup visibility, argument
   ownership, return checks, and source locations in the acceptance criteria.
   Measure loop polling and native call overhead before changing either.

Use the same release settings and pinned reference for each comparison. Compare
per-test results from `scripts/phpt_suites.py` for `Zend/tests` and
`ext/standard`, then rerun changed verdicts serially with
`scripts/phpt.py -v -j 1`. Run the JIT cases with the opt-in enabled. A
default-enable decision also needs representative HTTP/FPM runs across
multiple requests and process-level performance measurements.
