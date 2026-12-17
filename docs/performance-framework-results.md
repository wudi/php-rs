# Framework acceptance after the predicate series

The [later experiments](performance-delegation-results.md) cover temporary key
operands, delegated caller checks and the return to the previous release.
The [VM2b follow-up](performance-root-overwrite-results.md) measures
scalar overwrites and repeats the unchanged nine-program comparison.

The integrated CLI is `2de1001c4064`. Its immediate parent for the
release comparison is `1b41886d4e06`. The original 5× baseline remains
`fbcd8aeae7b7`. All release IDs below are SHA-256 prefixes.

## Protocol

The nine PHP inputs matched the checked-in files at `e93fdc42` before
and after the runs. Each series checked the reference arguments,
corpus path and output against the original VM trial. PHP 8.5.14-dev,
the selected baseline and candidate used identical flags with INI
loading, OPcache, JIT and PCRE JIT disabled. Each workload had one
discarded warmup and nine measured process groups in rotating order.
Warm runs used the second of two matching passes per process. Cold
runs used the single pass in a fresh process. All programs used their
standard iteration counts. The [pair auditor](../tests/bench/framework_pairs.py)
checked all three hashes, launch order, zero exit codes, empty stderr,
positive timings and memory values, and matching output checksums.

The 37 comparisons used 53 separate series and 14,310 launches including warmups.
Each row uses its own baseline samples. Loop time is the geometric mean
of the nine candidate-to-baseline median ratios with equal weight per
program. Process wall time and peak RSS use the median of the nine
ratios. A negative change means less time or memory. Small shifts in
one series are provisional. Do not sum the percentages across rows.

## Global decision

| Series | Loop time retained | Speedup | Wall change | RSS change |
| --- | ---: | ---: | ---: | ---: |
| Cold | 93.970% | 1.064× | −1.773% | −0.046% |
| Warm | 92.836% | 1.077× | −1.780% | −0.139% |
| Repeat | 92.626% | 1.080× | −2.050% | −0.080% |

**The global gate failed.** Every series must retain at most 20% of
the original loop time. The current pair below compares the two
latest builds independently and cannot replace this denominator.
The two warm trials still need another 4.64× and 4.63× speedup to
reach the budget. Laravel Collections and Symfony expressions improved
most. Symfony routing and Twig took longer in all three global series.

### Per-program warm results

Times are medians in ms with median absolute deviation. The first
three timing columns use the first warm global series. Each percentage
uses the baseline recorded in its own series.

| Program | PHP | Original | Integrated | Warm change | Repeated change | Cold change |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `commonmark_markdown` | 26.976 ± 0.152 | 124.073 ± 0.760 | 123.904 ± 0.530 | −0.136% | −0.223% | −0.394% |
| `doctrine_dbal_sqlite` | 13.874 ± 0.104 | 26.523 ± 0.166 | 26.230 ± 0.131 | −1.105% | −1.606% | −0.634% |
| `laravel_collections` | 7.140 ± 0.036 | 34.297 ± 0.091 | 25.438 ± 0.074 | −25.830% | −25.885% | −22.998% |
| `nikic_php_parser` | 19.760 ± 0.076 | 73.403 ± 0.152 | 71.454 ± 0.596 | −2.655% | −3.570% | −2.726% |
| `symfony_expr_and_string` | 6.046 ± 0.027 | 31.964 ± 0.262 | 24.424 ± 0.088 | −23.589% | −23.702% | −16.469% |
| `symfony_routing_http` | 6.086 ± 0.061 | 26.732 ± 0.109 | 27.307 ± 0.126 | +2.151% | +2.602% | +2.338% |
| `symfony_yaml` | 67.989 ± 0.226 | 278.364 ± 1.035 | 271.398 ± 0.765 | −2.502% | −2.487% | −2.497% |
| `twig3_render` | 19.187 ± 0.173 | 77.503 ± 0.203 | 78.685 ± 0.345 | +1.525% | +0.690% | +0.651% |
| `wordpress_html_and_hooks` | 18.817 ± 0.080 | 73.130 ± 0.717 | 67.989 ± 0.392 | −7.030% | −6.942% | −8.129% |

### Distance to the target

These are the fixed [VM budgets](vm-performance-investigation.md#baseline-and-scope)
in ms. The last two columns divide the measured time by that budget.
The same-run original release above is the control for relative gains.

| Program | Budget | Warm / budget | Repeat / budget |
| --- | ---: | ---: | ---: |
| `commonmark_markdown` | 25.936 | 4.78× | 4.79× |
| `doctrine_dbal_sqlite` | 5.472 | 4.79× | 4.78× |
| `laravel_collections` | 6.910 | 3.68× | 3.66× |
| `nikic_php_parser` | 15.561 | 4.59× | 4.55× |
| `symfony_expr_and_string` | 6.576 | 3.71× | 3.71× |
| `symfony_routing_http` | 5.563 | 4.91× | 4.93× |
| `symfony_yaml` | 57.770 | 4.70× | 4.70× |
| `twig3_render` | 16.022 | 4.91× | 4.90× |
| `wordpress_html_and_hooks` | 15.039 | 4.52× | 4.51× |

All nine workloads exceed their individual budgets in both warm series.
The original 36 comparisons are followed by a cumulative G4 comparison
with exactly the endpoints used in the depth sweeps. The original C4
call specialization also received a second warm run after the first
showed higher routing and rendering times.

## Individual comparisons

IDs refer to the [implementation checklist](performance-implementation-checklist.md).
The earlier experiments use their saved release binaries. N2 compares
three alternatives with the same original lowering. Boolean forwarding
and the reference correction each start from the borrow-only build.
The three N2 alternatives and boolean forwarding are absent from the
integrated build.

Each row reports its warm series. The last two columns give independent
repetitions or cold runs where performed. A dash means no additional
series for that control. The archive contains a per-workload CSV with
all three medians, MADs, wall times and memory usage for every row.

| Pair | Baseline → Candidate | Warm loop | Wall | RSS | Warm repeat | Cold loop |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| vm3a-pred | `e0a576a97590` → `696a72060a93` | −0.271% | −0.465% | −0.251% | — | — |
| vm3b-nested | `696a72060a93` → `2119a25b3721` | +0.374% | +0.425% | −0.202% | — | — |
| vm3c-local | `2119a25b3721` → `fc28435faed2` | +0.098% | +0.054% | +0.000% | — | — |
| vm3b-ref | `af155d67d142` → `455965e09088` | +0.078% | +0.263% | +0.192% | — | — |
| vm3b-rows | `ba07af357ced` → `455965e09088` | −1.121% | −0.101% | +0.000% | — | — |
| vm3c-arg | `512e10fc9dd4` → `af155d67d142` | +0.118% | +0.148% | −0.293% | — | — |
| vm3a-sends | `455965e09088` → `4513ee41353d` | +0.040% | −0.046% | −0.086% | — | — |
| vm3a-split | `7b89ffbdb6ec` → `d9b76d309f56` | −0.734% | −0.371% | +0.156% | — | — |
| vm3a-widen | `d9b76d309f56` → `95a4a82771f5` | +0.245% | +0.349% | −0.430% | — | — |
| vm3a-numeric | `95a4a82771f5` → `c771d2667c77` | +0.116% | +0.092% | +0.042% | — | — |
| vm3a-capacity | `c771d2667c77` → `f888b69cc2c5` | +0.150% | +0.126% | +0.000% | — | — |
| vm3a-decimal | `f888b69cc2c5` → `4e6f810cf75b` | −0.297% | −0.166% | +0.039% | — | — |
| c1 | `bbb13b6e085c` → `43edea04f975` | −0.008% | +0.082% | +0.039% | — | — |
| c2 | `43edea04f975` → `1d37decfb339` | −0.453% | −0.663% | +0.191% | — | — |
| c2-sites | `d13187ce55d3` → `a16e4f0e672e` | +0.172% | +0.130% | +0.233% | — | — |
| c2-poll | `fc28435faed2` → `13243f500a01` | +0.470% | +0.387% | +0.202% | — | — |
| c3 | `1d37decfb339` → `adc09f416ab1` | −0.274% | −0.023% | −0.202% | — | — |
| c4-calls | `adc09f416ab1` → `cba8777d8af2` | +0.561% | +0.727% | −0.693% | +0.508% | — |
| c4-borrow | `1b41886d4e06` → `3abb677e5afe` | +0.219% | −0.042% | +0.046% | +0.325% | −0.011% |
| c4-reference | `3abb677e5afe` → `2de1001c4064` | −0.007% | +0.118% | −0.121% | −0.055% | −0.277% |
| c4-forward-rejected | `3abb677e5afe` → `06a2e6a907aa` | −0.258% | −0.130% | −0.185% | — | — |
| g2-entry | `cba8777d8af2` → `1d4af6c85da3` | −0.147% | −0.059% | +0.381% | −0.046% | — |
| g2-arithmetic | `1d4af6c85da3` → `c796b85959d0` | +0.076% | +0.125% | +0.325% | −0.047% | — |
| g2-lazy | `a16e4f0e672e` → `a1edac5c10ed` | −0.891% | −0.671% | +0.472% | −0.898% | — |
| g2-close | `b4d403b39db8` → `e0a576a97590` | −0.201% | +0.163% | +0.323% | −0.366% | — |
| g3-hit | `c796b85959d0` → `d13187ce55d3` | +0.094% | −0.029% | −0.847% | +0.376% | — |
| g3-miss | `d13187ce55d3` → `ce50d3fbc106` | +0.263% | +0.140% | +0.535% | −0.194% | — |
| n2-aligned | `189c7169f0fd` → `d13187ce55d3` | +0.727% | +0.661% | −0.574% | — | — |
| n2-register | `189c7169f0fd` → `026bad1f5df4` | +2.663% | +2.085% | −0.048% | — | — |
| n2-single | `189c7169f0fd` → `85a4d1ae7c8d` | +0.373% | +0.394% | −0.168% | — | — |
| n3-frame | `d13187ce55d3` → `bd7e2cc11e0d` | +0.121% | +0.116% | +0.661% | — | — |
| n3-literal | `bd7e2cc11e0d` → `41a89ccfaabc` | −0.173% | −0.071% | −0.212% | — | — |
| n3-direct | `41a89ccfaabc` → `cd061fd761e0` | −0.115% | +0.063% | +0.046% | — | — |
| n3-closure | `13243f500a01` → `f32abb2f6a3c` | −0.733% | −0.489% | −0.048% | — | — |
| current | `1b41886d4e06` → `2de1001c4064` | −0.047% | −0.253% | +0.000% | +0.109% | −0.054% |
| global | `fbcd8aeae7b7` → `2de1001c4064` | −7.164% | −1.780% | −0.139% | −7.374% | −6.030% |
| g4-depth | `a16e4f0e672e` → `2de1001c4064` | −1.136% | −0.778% | +0.434% | −0.990% | — |

### Regressions and coverage

The initial C4 call specialization reduced Laravel time by 3.889% and
2.693% but raised routing time by 2.153% and 1.836% and Twig time by
1.691% and 1.361%. These are isolated release comparisons. They locate
a regression in that pair without proving the cause of every subsequent
change. The latest combined key changes reduced routing time by 0.533%
and 0.241%, while Laravel took 0.417% and 0.453% longer. Neither program
recorded a borrowed key hit. The integrated key pair changed direction
across the nine programs. It earns no application speedup credit.

## Generator rendering gate

The [depth controls](performance-isolated-results.md#short-dispatch-and-generator-controls)
are separate from normal Twig rendering. The trial below uses the
unchanged order template. Both series must reduce rendering time by
at least 3% to clear this part of G4.

| Pair | First warm change | Second warm change |
| --- | ---: | ---: |
| g2-entry | +0.177% | +0.094% |
| g2-arithmetic | +0.738% | −0.317% |
| g2-lazy | +1.863% | +2.075% |
| g2-close | −0.492% | −0.600% |
| g3-hit | −0.405% | −0.023% |
| g3-miss | −0.169% | −0.110% |
| current | −0.309% | −0.049% |
| global | +1.525% | +0.690% |
| g4-depth | +0.936% | +2.024% |

The independent bounded-dispatch trial increased ordinary Twig time
twice. This fails G4 and disqualifies the experiment from acceptance.
The cumulative depth comparison includes all intervening changes.
Its slope reduction exceeded 96% in every stress control. The same
two releases took 0.936% and 2.024% longer on the unmodified render.
The integrated working tree still contains the earlier prototype.
It remains experimental and is excluded from accepted optimizations.

## Profile coverage

Profiles used separate instrumented builds with the same nine scripts
and their standard arguments. Counts include initialization. Borrowed
reads and ordinary handlers count the dedicated key opcode only.
Property consumers and wrapper shortcuts have other counters.

| Program | Borrowed keys | Of which references | General key handler | Constructed frames |
| --- | ---: | ---: | ---: | ---: |
| `commonmark_markdown` | 26 | 18 | 3,008 | 409,316 |
| `doctrine_dbal_sqlite` | 2,795 | 0 | 805 | 46,878 |
| `laravel_collections` | 0 | 0 | 0 | 170,099 |
| `nikic_php_parser` | 0 | 0 | 0 | 150,552 |
| `symfony_expr_and_string` | 2,845 | 0 | 405 | 36,477 |
| `symfony_routing_http` | 0 | 0 | 15,641 | 94,787 |
| `symfony_yaml` | 11,182 | 0 | 18 | 701,274 |
| `twig3_render` | 0 | 0 | 60,743 | 163,629 |
| `wordpress_html_and_hooks` | 0 | 0 | 0 | 257,598 |

Symfony YAML accounted for 11,182 borrowed tests. Laravel Collections
recorded 28,736 fused surplus argument calls but no borrowed key
tests. Twig recorded 51,500 parked hits, 78,500 intervening-opcode
misses, 288 absent chains and 392,000 parent edges. All 392,000
parents were lifted. No lazy resume was recorded in this rendering
profile. The array and property early-return counters also remained
zero for these nine inputs. The weak string and widening shortcuts
had zero hits across the same nine profiles. These coverage limits
explain why large isolated improvements do not establish a general
application speedup.

The same profiles recorded 17,346 guarded declared appends and 924
misses. Of the hits, 13,175 were in Laravel. The nested append guards
rejected all 898 attempts before the storage check. Local returns moved
78,319 values, including 60,224 in YAML. Neither the argument-return
shortcut nor the literal closure shortcut fired. Indexed dispatch had
5,390 hits and 5,596 misses. Five trace requests came from CommonMark.
All the counter totals above use one standard invocation per workload,
including initialization. Execution counts alone cannot establish time saved.

## Translation and SVG

The unmodified Laravel selector and WordPress tag processor produced
the same digests as the pinned PHP CLI and the archived cases across
4,777 plural results and 429 attribute results. Each row is ns per call
for the second pass, with the loop overhead included. A discarded
warmup and nine rotated trials used the original and integrated CLIs.
The 280-label sweeps use source order. These supplemental probes carry
zero weight in the nine-program decision.

| Input | PHP | Original | Integrated | Change |
| --- | ---: | ---: | ---: | ---: |
| Index az | 26.23 | 244.50 | 252.75 | +3.37% |
| Index en_US | 26.55 | 1326.25 | 293.33 | −77.88% |
| Index ar_YE | 27.76 | 3930.25 | 323.17 | −91.78% |
| Index zz_ZZ | 21.10 | 3770.83 | 265.25 | −92.97% |
| Choose az | 731.50 | 4257.56 | 4110.89 | −3.44% |
| Choose en_US | 734.72 | 5340.89 | 4152.22 | −22.26% |
| Choose ar_YE | 727.40 | 8013.11 | 4195.33 | −47.64% |
| Choose zz_ZZ | 715.56 | 7858.89 | 4139.33 | −47.33% |
| Index all | 37.97 | 2220.50 | 304.43 | −86.29% |
| Choose all | 751.88 | 6278.06 | 4172.96 | −33.53% |
| Index head90 | 32.96 | 625.77 | 257.46 | −58.86% |
| Index head99 | 31.08 | 291.23 | 241.38 | −17.12% |
| Index mixed | 36.62 | 2178.31 | 319.00 | −85.36% |
| Choose mixed | 754.46 | 6284.00 | 4338.75 | −30.96% |
| SVG attributename | 58.21 | 174.47 | 167.49 | −4.00% |
| SVG viewbox | 55.62 | 722.88 | 183.63 | −74.60% |
| SVG zoomandpan | 56.86 | 783.12 | 187.67 | −76.03% |
| SVG xlink:href | 62.18 | 830.60 | 209.40 | −74.79% |
| SVG unmatched | 61.35 | 941.49 | 202.84 | −78.46% |

The uniform index improved by 86.29% and the corresponding full
`choose` call by 33.53%. The first-label index took 3.37% longer.
All five SVG inputs improved, with the largest reduction on a missing
attribute. The standard WordPress workload uses HTML.

## FPM response checks

Each fixture ran in two series of four alternating release pairs.
The catalog fixture is a request-isolation control. The Laravel fixture
executes one Collections batch per request. The two FPM binaries came
from the same builds as the immediate parent and integrated CLIs.
Each fresh server used four workers and four clients. All 33,312
response bodies, including the initial requests and 40 warmups per
server, matched the reference CLI. The table uses the median of four
server measurements per arm, each with 1,000 timed requests. Startup
includes the first response. Latencies are in ms and RSS sums the
server and child processes.

| Fixture | Run | Build | Startup | First | Requests/s | p50 | p95 | p99 | RSS MiB |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Catalog | 1 | Previous | 39.479 | 2.725 | 11746.9 | 0.307 | 0.416 | 0.478 | 32.5 |
| Catalog | 1 | Integrated | 43.215 | 2.683 | 11826.6 | 0.307 | 0.407 | 0.476 | 32.6 |
| Catalog | 2 | Previous | 37.971 | 2.603 | 11846.3 | 0.305 | 0.399 | 0.467 | 32.5 |
| Catalog | 2 | Integrated | 41.978 | 2.651 | 11676.7 | 0.311 | 0.416 | 0.491 | 32.6 |
| Laravel | 1 | Previous | 43.354 | 10.257 | 6722.7 | 0.563 | 0.658 | 0.726 | 46.9 |
| Laravel | 1 | Integrated | 50.510 | 10.683 | 6731.0 | 0.563 | 0.654 | 0.718 | 46.8 |
| Laravel | 2 | Previous | 42.989 | 10.172 | 6751.3 | 0.561 | 0.651 | 0.712 | 47.0 |
| Laravel | 2 | Integrated | 46.041 | 10.441 | 6745.9 | 0.560 | 0.660 | 0.729 | 46.8 |

Startup through first response increased for both fixtures in both
series. The follow-up used hard links with equal-length names to the
same binaries, kept all other request settings and reversed the initial
arm in the second series. Each row summarizes 16 alternating pairs.
All 133,248 additional responses matched the same reference digests.
The signed changes compare arm medians. The last column counts pairs
where the integrated release took longer to start.

| Fixture | Run | Startup ms, previous → integrated | Startup change | Requests/s change | p99 change | Slower starts |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Catalog | 1 | 42.061 → 42.008 | −0.13% | −0.005% | +1.26% | 9/16 |
| Catalog | 2 | 42.077 → 41.493 | −1.39% | +0.74% | −1.70% | 8/16 |
| Laravel | 1 | 49.597 → 50.504 | +1.83% | +0.55% | −0.71% | 9/16 |
| Laravel | 2 | 50.307 → 49.572 | −1.46% | +0.30% | −0.16% | 8/16 |

The startup gap seen in the first four-pair trials did not repeat
consistently. The integrated build started more slowly in 17 of 32
pairs for each fixture. Throughput changes stayed below 1% in the
larger runs. No startup or throughput improvement is established.

## Native placement with PHP-Parser

The [placement runner](../tests/bench/native_launch_sweep.py) used the
unchanged PHP-Parser script with one iteration and timed the second
pass in ms. The [worker runner](../tests/bench/native_worker_sweep.py)
provided the same probe in a fresh HTTP server per response. Every
sweep used five measurements at each of 128 shuffled offsets, separate
ordinary launches, and five confirmations at the observed peak.
The typical value is the median of the 128 medians. Width measures the
widest contiguous range at or above 95% of the worst median in bytes.
The Linux row uses the same integrated Linux binary as the
[integer sweep](performance-isolated-results.md#predicate-series-native-placement).
The Linux comparison here only checks placement against the pinned PHP
reference. No Linux before/after speedup is inferred.

| System | Build | Ordinary | Typical | Worst | Offset | Ratio | Width | Confirmation |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| macOS CLI | Previous | 35.778 | 35.871 | 36.652 | 15,360 | 1.022 | 16,256 | 36.072 |
| macOS CLI | Integrated | 35.632 | 35.699 | 36.407 | 2,048 | 1.020 | 16,256 | 35.834 |
| Linux CLI | Integrated | 36.156 | 36.133 | 37.130 | 1,408 | 1.028 | 16,256 | 35.939 |
| macOS HTTP | Previous | 36.778 | 36.344 | 38.839 | 2,688 | 1.069 | 0 | 36.420 |
| macOS HTTP | Integrated | 36.173 | 36.227 | 38.429 | 2,688 | 1.061 | 128 | 36.347 |

All three sweeps returned the same parser checksum `2:83482`.

The repeat integer sweep on macOS returned 1.036 for the integrated
release, with ordinary time falling from 13.395 to 13.125 ns. The
integrated Linux integer ratio was 1.037. Both CLI workloads stayed
below 1.05 in these runs. HTTP exceeded that limit at a single offset
in both releases. The immediate five-worker confirmation at 2,688 bytes
was close to the typical value in both.

A second worker run shuffled the four placements below and alternated
the release order for each placement. Each cell is the median and MAD
in ms after discarding the first of 32 pairs. All 256 responses passed.

| Environment padding | Previous | Integrated |
| --- | ---: | ---: |
| Ordinary | 36.295 ± 0.326 | 36.083 ± 0.331 |
| 2,560 | 36.353 ± 0.217 | 36.279 ± 0.253 |
| 2,688 | 36.190 ± 0.281 | 36.145 ± 0.231 |
| 2,816 | 36.336 ± 0.305 | 36.060 ± 0.283 |

The peak did not reproduce. The original ratios remain over the limit
and the three rejected N2 alternatives retain their original verdicts.

## Evidence archive

The workspace archive `target/performance-predicates.a7j463Cu.zip`
includes the plans, raw rotations, per-program CSV, FPM records, profiles,
worker measurements and [isolated results](performance-isolated-results.md#predicate-series-evidence).
Each framework trial can be audited from the repository root with
`python3 -I tests/bench/framework_pairs.py --strict TRIAL.json`.
Use the release identifiers in the plan to distinguish historical
controls from the original baseline and the latest pair.
