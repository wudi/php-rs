# Performance implementation checklist

`Complete` requires independent A/B evidence, compatibility evidence, real-framework evidence, and every gate in the row. `Partial` records evidence with at least one gate open. `Not started` records no qualifying evidence.

Each section cites the four source documents below. Isolated run details are recorded in [performance-isolated-results.md](performance-isolated-results.md).

[VM investigation](vm-performance-investigation.md#decision-and-verification-order)  [Compiler investigation](compiler-performance-investigation.md#proposed-implementation-and-acceptance-criteria)  [Generator investigation](generator-performance-investigation.md#what-to-prototype-and-how-to-reject-it)  [Native layout investigation](native-layout-and-call-lowering.md#proposed-order-and-rejection-tests)

The 21 rows contain **1 Complete** (regression capture), **20 Partial**
and **0 Not started**. No performance optimization has passed all gates.
The [VM2b candidate](performance-root-overwrite-results.md#application-times)
`e23b44e3159d` measured **1.0682× cold** and **1.0786× / 1.0812× warm**
against the original `fbcd8aeae7b7`. All nine unchanged workloads
remain over budget. The working tree is experimental.

Against the previous release `2de1001c4064`, the candidate took 0.046%
and 0.073% longer in the warm runs. Preserving a negative scan after a
scalar overwrite eliminated repeated scans in the isolated test. The
[scan counts](performance-root-overwrite-results.md#scan-counts) were
identical on all nine applications. VM2b remains partial.

The [candidate checks](performance-root-overwrite-results.md#compatibility)
passed 1,550 repository cases with 49 skips, 446 optimized engine tests,
60 PCOV and Xdebug checks, three Clippy configurations and WASI SDK 27.
Both releases matched the pinned CLI on 884 HTTP and 153 FPM responses
each. The upstream run retained 27 strict differences alongside 3,147
passes and 28 skips. Expectation replays leave the strict verdicts intact.

The [earlier temporary key and generator experiments](performance-delegation-results.md)
were rejected after warm regressions of 0.587% and 0.781%. The earlier
candidate also regressed on direct key tests at all 16 padded placements.

## Implementation sequence and acceptance

The [architecture prototypes](performance-isolated-results.md#architecture-implementation-pass),
[follow-up controls](performance-isolated-results.md#remaining-architecture-experiments)
and [predicate series](performance-isolated-results.md#resolved-key-predicates)
preceded the [application comparisons](performance-framework-results.md#individual-comparisons).
Each comparison used the pinned PHP CLI and its own two release builds.
The VM2 rows distinguish the earlier cursor and root work from the
new scalar overwrite comparison. Unless otherwise labeled, framework
percentages are changes in warm loop time across nine programs. Negative
means less time. The isolated figures cannot be added together.
The [previous series](performance-framework-results.md) is preserved
in `target/performance-predicates.a7j463Cu.zip`. The
[temporary key and delegation series](performance-delegation-results.md#independent-changes)
added 537 isolated input comparisons and seven verified patches. Each
of the six independent changes has its own release pair, compatibility
results and two warm application series. Raw trials, release fingerprints,
profiles and per-workload summaries are in
`target/performance-delegation.fk0nfEHq.zip`. The [VM2b follow-up](performance-root-overwrite-results.md)
adds 84 isolated inputs in both orders, nine extended write controls,
six application series and fresh worker and native comparisons.
The measurements and verified engine patch are in
`target/performance-root-overwrite.XkTsil1d.zip`.

## VM order

The [VM follow-up](performance-isolated-results.md#vm-follow-up) separates
the original cursor and root experiments from the [VM3 release series](performance-isolated-results.md#vm3-controlled-releases). The first row covers regression capture only. The timing gates
for those code paths belong to VM2 and VM3. No optimization has earned
global 5× credit.

| ID | Work | Status | Isolated A/B | Compatibility | Unmodified frameworks | Gate and remaining work |
| --- | --- | --- | --- | --- | --- | --- |
| VM1 | Capture the six original cursor and typed-property regressions | Complete | Base matched 2/6, isolated cursor 4/6, retained and corrected releases 6/6. All exited 0. | Added exact file, line, exception text, RHS effects, destruction and finally order. The corrected release matches all 44 typed-write, 60 cursor and 32 initialization rows. | The affected paths are exercised separately below. | Regression capture only. No speedup attributed to VM1. |
| VM2a | One physical SPL array cursor | Partial | Isolated Laravel filter/sum 78.129 → 5.468 ms at 16,384, beating the 15.40 ms budget. The correction restores first-access position. Doubling traversal size costs 1.935–2.020× initially and [1.940–1.998× on the new control](performance-root-overwrite-results.md#independent-measurements). | All focused cases match on the corrected build. Isolated cursor still fails the two storage walk cases. See [upstream results](performance-isolated-results.md#vm-verification). | Isolated nine-app GM +0.122% cold / +0.109% warm. Incremental correction −0.081% / −0.078%. | Local scaling passes. Keep compatibility failures and the small dense traversal cost visible. |
| VM2b | Cache complete negative root scans through proven scalar overwrites | Partial | Original primed break 21 ns. [New A/B](performance-root-overwrite-results.md#independent-measurements) at 100k slots, packed write and break 49,039 → 25 ns and 49,444 → 26 ns. The alias still scans. [Heap charges](performance-root-overwrite-results.md#write-and-memory-controls) unchanged. | Both builds passed 70 focused cases, 12 call probes, HTTP and FPM. Escaped buckets, references, copies and fibers checked. Two upstream GC clock differences remain. | Initial root cache −0.258% cold / −0.302% warm. Incremental overwrite +0.127% cold and +0.046% / +0.073% warm. | Flat repeated exits pass. No fewer scans on the nine programs and no isolated write gain. No global credit. |
| VM3a | Smaller call frames and omitted calls | Partial | [Surplus scalar A/B](performance-isolated-results.md#vm3-release-comparisons) on the earlier snapshot, nine-program warm means −1.027% / −0.806%. [Array wrappers](performance-isolated-results.md#vm3a-array-tests-and-vm3b-nested-appends) −50.16% to −57.26%. Direct controls +1.49% to +3.19%. [Single send check](performance-isolated-results.md#shared-send-validation) reference −2.93%, static tests −4.23% to −4.47%, function tests +1.36% to +1.72%. | Signal reentry and 8 MiB failures match PHP. All four earlier builds passed the focused cases and 571 upstream tests with six skips each. Both arms passed 13 cases and the extended key conversion test. | Earlier Laravel surplus −7.75% / −7.82%. Current profiles show 28,736 surplus hits. Predicate −0.271%, sends +0.040%, split −0.734%. | Candidate Laravel 25.472 ms against a 6.910 ms budget. [Scope controls](performance-root-overwrite-results.md#static-predicate-controls) isolate two restrictions. No array predicate or return conversion hits on the nine programs. |
| VM3b | Guarded array writes | Partial | [Scalar-only control](performance-isolated-results.md#vm3b-append-controls) at 8,192 integers, declared 149.25 → 23.04 ns, implicit 175.65 → 22.42 ns. [Nested index](performance-isolated-results.md#vm3a-array-tests-and-vm3b-nested-appends) 155.731 → 23.575 ns. [Reference correction](performance-isolated-results.md#vm3b-untyped-array-references) 165.512 → 22.942 ns. [Existing declared rows](performance-isolated-results.md#declared-property-row-isolation) explicit −83.84%, implicit −86.40% against a disabled control. | Guard transitions, aliases, lazy objects, hooks, reentry, allocation failure, HTTP and FPM checked. 35 focused cases passed per new arm and eight per row control. [All 131,072 attempts](performance-isolated-results.md#allocation-and-fallback-accounting) reconcile per shape. | Nested +0.374%, reference +0.078%, declared rows −1.121%. Laravel rows −8.24%. | 17,346 declared hits and 924 misses. All 898 nested attempts failed their guards. No nested write benefit established on the nine programs. |
| VM3c | Local value transfer | Partial | [Immediate return to local](performance-isolated-results.md#vm3-execution-counts), nine-program times +0.160% cold and +0.260% / +0.076% warm. [CV transfer](performance-isolated-results.md#vm3c-local-return-ownership) array −4.99%, fresh array −2.64%, scalar +0.90%. [Direct parameter returns](performance-isolated-results.md#vm3a-and-vm3c-direct-parameter-returns) scalar −41.79%, checked array −39.69%. | Two direct transfers and five guarded rejections in the local transition case. Aliases, destructor exception, finally and old value lifetime match. Both arms passed 12 additional cases. | Local +0.098%, argument +0.118%. The profiles recorded 78,319 local moves, 60,224 in YAML, and no direct argument returns. | Isolated [scalar transfers](performance-isolated-results.md#integrated-return-measurements) improved. No demonstrated reduction in application time or backing allocations. |
| VM4 | Rotating release baseline and candidate | Partial | [Three isolated pairs, combined and original](performance-isolated-results.md#vm3-controlled-releases). Combined vs all off −1.708% / −1.348% warm. | [Earlier series](performance-delegation-results.md#application-times) verified 6,750 launches and 33,312 FPM responses. The [new series](performance-root-overwrite-results.md#application-times) verified 1,620 launches and [99,936 responses on two FPM fixtures](performance-root-overwrite-results.md#fpm-measurements). | [53 historical application series](performance-framework-results.md#individual-comparisons) plus separate cold and two warm runs for each of the overwrite and global pairs. | No established startup or throughput win. Retain startup and tail measurements. |
| VM5 | Full compatibility and 5× validation | Partial | Original release → overwrite candidate. Three fresh series and 810 launches. | [Latest verification](performance-root-overwrite-results.md#compatibility) retains 27 strict differences. | Warm speedups 1.0786× and 1.0812×. No workload reached 5×. | **Failed.** Cold time 93.619%, warm time 92.714% and 92.491%. Require at most 20% and no unexplained regressions. |

### VM3a component checks

The following four checks belong to the VM3a row. Each remains partial
because the application budget is still open. The four respective warm
changes were +0.245%, +0.116%, +0.150% and −0.297%.

| Component | Isolated time change | Compatibility and remaining controls |
| --- | ---: | --- |
| [Integer widening](performance-isolated-results.md#vm3a-integer-widening) | −67.89% on return, −67.88% on receive | Keep the original kind when both union types accept it. No widened returns appeared in the application profiles. |
| [Integer strings](performance-isolated-results.md#vm3a-numeric-strings) | −69.22% on input, −63.68% on return | Caller and callee strictness and error-handler tests pass. The first decimal control regressed 11.39%. The profiles showed no integer string returns. |
| [Contiguous stack capacity](performance-isolated-results.md#vm3a-contiguous-stack-capacity) | Function key hit −5.33%, miss −7.36% | A full stack and a hole below the top reject the shortcut. [Sharing the conversion helper](performance-isolated-results.md#shared-conversion-helper) was rejected. The [C4 follow-up](performance-isolated-results.md#integrated-key-tests) addresses the direct control. |
| [Exact decimals](performance-isolated-results.md#vm3a-exact-decimal-strings) | −69.01% against the capacity build | Fractional diagnostics and out-of-range inputs retain their ordinary frames. [Chained exceptions](performance-isolated-results.md#return-conversion-exception-ordering) now match PHP. |

## Compiler order

| ID | Work | Status | Isolated A/B | Compatibility | Unmodified frameworks | Gate and remaining work |
| --- | --- | --- | --- | --- | --- | --- |
| C1 | Branch semantics and lowering | Partial | Base → C1b removes one slot and two ops from an eligible CV match. | The first nine cases and direct probe passed. The nested eval alias correction passed the final lifetime, warning, destruction and warm-cache checks. | C1b −0.008%. | No measurable application gain. Retain the branch-order and lifetime regressions. |
| C2 | Per-site dispatch | Partial | C1b → C2, 1,024 integer labels, uniform match 178.88 → 158.58 ns, switch 155.80 → 135.53 ns. After two string regressions, [per-site follow-up](performance-isolated-results.md#c2-per-site-lookup-follow-up) took 194.37 → 162.72 ns on strings and 161.27 → 123.59 ns on integers. [Idle polls](performance-isolated-results.md#c2-idle-polls-at-indexed-sites) uniform integer match 123.23 → 108.84 ns, string switch 154.43 → 123.57 ns. | Multi-site, distinct-target, freeze and rebuild, signed-range, HTTP and FPM checks passed. Both arms passed 12 cases including timer transitions. | Index −0.453%, site choice +0.172%, idle polls +0.470%. 5,390 indexed hits and 5,596 misses. | [First hits](performance-isolated-results.md#short-dispatch-and-generator-controls) moved in both directions. Preserve ordered comparisons for active events. |
| C3 | Temporary retention | Partial | C2 → C3, 2,048 protected assignments, 2,050 → 3 slots, 556.00 → 44.96 ns per cold call. | 18 focused cases and the optimized engine suite passed. Generators remain pinned. Owners cannot cross handler entries. | Temporary reuse −0.274%. | The application evidence is a single series. Strict fiber differences remain in the upstream record. |
| C4 | Resolved-call specialization | Partial | C3 → rebuilt C4, 200,000 query groups in 15.664 → 9.883 ms. A stale build was excluded. | Both releases passed ten cases including shadowing, references, named and unpacked inputs, callbacks, types and warnings. Warm cache and coverage passed. | Initial calls +0.561% / +0.508%. [Routing and Twig regressed twice](performance-framework-results.md#regressions-and-coverage). Borrow +0.219% / +0.325%, reference −0.007% / −0.055%, rejected forwarding −0.258%. | [Profiles](performance-framework-results.md#profile-coverage) show 11,182 borrowed tests in YAML and none in Twig or Laravel. The [temporary operand series](#c4-component-checks) was rejected. No repeatable overall speedup established. |
| C5 | Cross-workload measurement | Partial | [1,024 labels](performance-isolated-results.md#c5-compiler-and-process-measurements), 2 live values, 4,216 / 49,272 table bytes. Uniform integer match 172.61 → 121.09 ns. First switch regressed. [60 dispatch controls](performance-isolated-results.md#integrated-dispatch-and-reversed-vm3c-comparison) include per-trial wall time, loop time and peak RSS. Uniform probes 7.551 → 1.999. | Engine, control flow, warm HTTP, FPM and WASI passed. | Global warm −7.286% / −7.509%. [Supplemental inputs](performance-framework-results.md#translation-and-svg) matched 4,777 plural and 429 SVG results. | Uniform index −86.29%, first label +3.37%. Retain first-label and process costs. Supplemental results carry no global weight. |

### C4 component checks

The first three pairs use the [same four builds and compatibility checks](performance-isolated-results.md#key-compatibility-checks).
The two retained changes remain partial under C4. Boolean forwarding was removed.

| Change | Isolated first and reversed comparisons | Decision |
| --- | --- | --- |
| [Borrowed CV and literal inputs](performance-isolated-results.md#isolated-key-tests) | Direct hit −22.28% / −21.70%. Reference hit +10.10% / +9.05%. | Keep with the reference correction below. |
| [Boolean forwarding](performance-isolated-results.md#isolated-key-tests) | Conditional hit +11.42% / +9.71%. Literal array hit +8.55% / +8.09%. | Rejected despite gains on short-circuit expressions. |
| [Reference correction](performance-isolated-results.md#isolated-key-tests) | Reference hit −33.11% / −32.55%. Miss −37.90% / −37.98%. | Eligible references use a scoped read. Reentry after a failed query matches PHP. |

The [temporary operand follow-up](performance-delegation-results.md#temporary-key-operands)
was rejected. The [real profiles](performance-delegation-results.md#application-profiles)
recorded 60,742 temporary key tests in Twig and 15,623 in routing.
The individual framework comparisons below are two warm series per
change. Each pair passed the [seven-build checks](performance-delegation-results.md#compatibility).

| Change | Isolated first and reversed comparisons | Nine-program time | Decision |
| --- | --- | --- | --- |
| Temporary operands | Assigned key −23.36% / −23.75%, local key +4.34% / +1.75% | +0.477% / +0.353% | Reject the direct regression. |
| Separate temporary handling | Local hit −5.65% / −6.39%, property hit +6.43% / +3.86% | −0.315% / −0.284% | Property regression remains. |
| Inline the stable check | Local hit −4.30% / −2.72% | +0.158% / +0.225% | Both application runs slowed. |
| Separate value and reference queries | Local hit −5.12% / −3.86% | −0.036% / −0.370% | Combined direct hit still +5.52% / +5.10% against the previous release. |

## Generator order

| ID | Work | Status | Isolated A/B | Compatibility | Unmodified frameworks | Gate and remaining work |
| --- | --- | --- | --- | --- | --- | --- |
| G1 | Real generator counters | Partial | [Integrated counters](performance-isolated-results.md#closing-an-unrelated-finished-generator) at 0, 1, 8 and 64 levels with 8,192 elements. All seven miss categories reconcile. | Three trace requests, 63 parent edges, 60 lifted frames. Fixed the failure of the six-resume assertion without relaxing it. | [Twig](performance-framework-results.md#profile-coverage) recorded 51,500 parked hits, 78,500 intervening misses and 288 absent chains. All 392,000 walked edges lifted a parent. | No lazy resumes in the standard render. The [new precheck](performance-delegation-results.md#application-profiles) skipped 78,500 speculative entries and still lifted every parent. G4 remains open. |
| G2 | Lazy delegated callers | Partial | Unrelated next at depth 64 took 716.19 → 331.54 ns. The arithmetic-only change missed the slope gate. [Bounded dispatch](performance-isolated-results.md#g2-bounded-scalar-resume) subsequently cut the multiply-second slope from 1.9546 to 0.0494 ns per element per level. | Both releases passed 20 cases, including observer and reflection probes at depths 1, 4 and 16. Full descent remains the fallback before user code and unwind. | Twig entry +0.177% / +0.094%, arithmetic +0.738% / −0.317%, bounded dispatch +1.863% / +2.075%, close −0.492% / −0.600%. | Reject bounded dispatch for promotion. The [new precheck](performance-delegation-results.md#delegated-caller-boundaries) reduced depth-5 call time 6.43% / 5.39% but Twig only 0.921% / 0.599%. Lifting during descent cost 1.12% / 1.38% at depth 64 and missed the Twig threshold too. |
| G3 | General compiler early exits | Partial | Array hits 17.748 → 5.469 ms, empty property 12.460 → 4.264 ms. After the initial miss regression, the [literal miss edge](performance-isolated-results.md#g3-literal-miss-edge) took 14.841 → 4.606 ms. | Hit, miss, alias, shadowing, hook, override, argument-order and coverage cases passed. [Counters](performance-isolated-results.md#g1-and-g3-counter-reconciliation) reconcile 200,000 calls per shape. | Array hit +0.094% / +0.376%. Literal miss +0.263% / −0.194%. No array prefix or empty property exits in the nine profiles. | Narrow proofs exclude the intended real sites. Any expansion must preserve target identity, prefix side effects and argument evaluation order. |
| G4 | End-to-end generator gate | Partial | [Two reversed series](performance-isolated-results.md#repeated-depth-controls) cut all four placement slopes by over 96%. Startup changed direction. Peak RSS rose slightly. | Engine, differential, cache, coverage and WASI checks passed. Strict generator and fiber differences remain in the report. | [Previous endpoints](performance-framework-results.md#generator-rendering-gate) +0.936% / +2.024%. [New depth pair](performance-delegation-results.md#application-times) +0.089% / +0.949%. | **Failed.** The [new slopes](performance-delegation-results.md#depth-and-placement-controls) fell by at least 96.48%. Normal Twig requires at least 3% less time twice. Keep startup, RSS, shallow, deep and tail controls. |

## Native layout and call-lowering order

| ID | Work | Status | Isolated A/B | Compatibility | Unmodified frameworks | Gate and remaining work |
| --- | --- | --- | --- | --- | --- | --- |
| N1 | Stack-layout measurement | Partial | [Overwrite candidate](performance-root-overwrite-results.md#launch-measurements) integer worst/typical 1.044 on macOS, 1.107 on Linux and 1.014 on HTTP. | 3,975 macOS and 3,990 Linux CLI results plus 2,640 worker responses matched. Both Linux releases passed 28 cases. | Ordinary PHP-Parser 35.949 → 35.646 ms on macOS, 36.823 → 37.565 on Linux and 35.928 → 35.982 on HTTP. | Linux PHP-Parser reached 1.094. Neither Linux peak repeated at the same offset. Keep both breaches and the ordinary losses visible. |
| N2 | Split-temporary elimination | Partial | Packed worst/typical 1.029 original, 1.031 aligned, 1.032 checked scalar. Rejected both candidates for ordinary or nested regressions. Single lookup 1.018, rejected after nested reads slowed 3.5% and 4.0%. Original projection retained. | Ten cases per arm. Linux and fresh workers measured the original and single-lookup variants. The [earlier six releases](performance-isolated-results.md#arm64-integer-result-locations) avoid both historical page splits at the selected instructions for all 1,024 stack residues. | Aligned +0.727%, register +2.663%, single lookup +0.373%. PHP-Parser alone +1.81%, +2.90% and +0.13%. | All three alternatives rejected. The integrated release uses the original lowering. [Both overwrite builds](performance-root-overwrite-results.md#launch-measurements) avoid the six selected page splits on macOS. The Linux ordinary placement gate remains open. The [experimental stack layout](performance-delegation-results.md#arm64-result-locations) again permits page splits at SP residue 0x38d0. Base retains the earlier safe locations. |
| N3 | Constant classification and dispatch | Partial | [Three separate comparisons](performance-isolated-results.md#n3-classification-and-dispatch). Typed local 44.16 → 16.08 ns. Cached typed function 43.88 → 16.37 ns. [Guarded closures](performance-isolated-results.md#n3-constant-closure-dispatch) 43.772 → 16.911 ns. Temporary receiver 77.750 → 77.694 ns. | Pairs passed 13, 13, 14 and 16 focused cases. The last pair checks GC roots and captured owners. The integrated release, both coverage modes and the 12 direct comparisons passed. | YAML frame +0.26%, literal −0.29%, direct −0.21%, closure −0.72%. | The literal closure counter remained zero across the nine profiles. No demonstrated closure benefit in YAML. Preserve the ordinary temporary path. |
| N4 | Direct and complete workload recheck | Partial | 12 independently selectable cases in `functions/call_lowering_matrix.php`. Repeated on [seven builds](performance-delegation-results.md#compatibility) and both VM2b releases. | All 84 earlier and 24 new comparisons passed. The new upstream run retains 27 strict differences. | All nine workloads matched reference checksums. Global warm routing +1.575% / +1.101%, Twig −0.046% / −0.653%. | Resolve the repeated routing regression. Retain widening, strict rejection, fallthrough, finally references, subclass, destruction, by-reference and subtraction controls. |

## Global gates

| Gate | Acceptance |
| --- | --- |
| Original workloads | Preserve all nine unchanged workloads |
| 5× target | Complete the same work in at most 20% of baseline time, an 80% time reduction |
| A/B evidence | Identify baseline and candidate, use matched release settings, verify output, stderr, and status, and report repeatable measurements |
| Compatibility | Run the repository compatibility workflow and required lint and build checks before completion |

## C1v3 follow-up case

The earlier direct `-n` comparison of `tests/cases/php_src_lang/branch_subject_order.php`
used the pinned reference, recovered baseline, C1v3, and post-isolation binaries;
all returned status 0. Mixed strings, numbers, `true`, `NULL`, and `NAN` matched
identically across the reference, C1v3, and post-isolation binary (including
`'1e0'`: `match=sci`, `switch=s01`; `NAN`: `match=other`, `switch=true`). The
live-CV mutation is in the `match` subject arm `$helper($x)` at
`tests/cases/php_src_lang/branch_subject_order.php:33`; it yields
`live-cv=[two, 2, 1]` in reference/C1v3/post-isolation versus the recovered
baseline's `[one, 2, 1]`. This is additional direct evidence, not a rerun of the
older suite or duplicate probes.
