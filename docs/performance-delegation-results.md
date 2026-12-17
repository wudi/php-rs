# Temporary key operands and delegated callers

**Decision.** Reject the new runtime changes. The rebuilt CLI and FPM
are byte-identical to base. Its [fresh comparison](#retained-release)
measured 1.061× cold and 1.076× / 1.076× warm. All nine programs
still exceed the fixed budgets. Keep the regression cases and benchmarks.

This series follows the [predicate comparisons](performance-framework-results.md).
The [implementation checklist](performance-implementation-checklist.md) keeps
the same four sets of gates. All release IDs below are SHA-256 prefixes.
The original global baseline is `fbcd8aeae7b7`. The generator baseline is
`a16e4f0e672e`, from before lazy delegation.

## Independent changes

Each build used the locked release profile. The profiles with VM counters
ran separately. The [A/B driver](../tests/bench/architecture_pairs.py)
checked the answer against PHP 8.5.14-dev. Each of 537 input comparisons
has 15 measured samples per executable, median and median absolute deviation
(MAD). They cover 240 temporary operand comparisons, 144 resume boundaries,
105 result consumers and 48 predicate comparisons, including reverse runs.
The table gives the percentage change in median time in the first and
reversed orders, always relative to the parent. Negative means faster.
The two columns sample both the intended path and a control.

| Build | Parent | Single change | Target | Control |
| --- | --- | --- | --- | --- |
| base `2de1001c4064` | Previous series | Same binary | Baseline | Baseline |
| keys `f1652e0d0927` | base | Borrow eligible temporaries | Assigned key hit −23.36% / −23.75% | Local key hit +4.34% / +1.75% |
| combined `028e0d20daf4` | keys | Inspect the parked leaf before moving it | Call at depth 5 −6.43% / −5.39% | Literal at depth 5 +1.39% / +2.21% |
| restore `65989031289e` | combined | Lift callers on descent | Call at depth 5 −2.23% / −2.85% | Call at depth 64 +1.12% / +1.38% |
| split `d55c4eadb57b` | combined | Move temporary handling out of line | Local key hit −5.65% / −6.39% | Property hit +6.43% / +3.86% |
| inline `2661771d0640` | split | Inline the stable operand check | Local key hit −4.30% / −2.72% | Both temporary, numeric key +0.79% / −0.05% |
| plain `03307d4d5f26` | inline | Query values separately from reference recursion | Local key hit −5.12% / −3.86% | Property numeric key +0.54% / +1.50% |

The descent experiment also cost +1.31% / +1.24% on depth-64 offset
reads. It was removed before building split. The integrated comparison
below is base to plain. It includes the interaction between changes.
Adding the individual percentages would misstate the effect.

## Temporary key operands

C4 keeps the existing resolved target and the original handler on every
failed check. Both operands must be readable before the query. Temporary
slots must admit a release without running user code. After a successful
query, reference borrows end and the array is released before the key.
A last-owner array goes through the general handler. No opcodes, slots,
branch indices or compile-time decisions were added.

The [temporary operand control](../tests/bench/temporary_key_operands.php)
runs 180,000 tests per input. The profile counted 179,650 temporary
queries for assignment or property and 179,649 when both operands were
temporary. All 180,000 fresh arrays took the general path. For each input
the borrowed and general counts sum to 180,000. The temporary count is a
subset of the borrowed count.

| Input | Base → plain ns, first series | First / reversed |
| --- | ---: | ---: |
| Assigned key hit | 32.833 → 27.061 | −17.58% / −17.22% |
| Assigned key miss | 28.889 → 23.272 | −19.44% / −19.04% |
| Shared property hit | 28.756 → 23.650 | −17.76% / −18.00% |
| Shared property miss | 25.450 → 20.178 | −20.72% / −20.02% |
| Both temporary, hit | 38.633 → 33.428 | −13.47% / −14.46% |
| Fresh array hit | 107.217 → 106.661 | −0.52% / −1.20% |
| Local key hit | 15.111 → 15.600 | +3.24% / +3.01% |
| Local numeric string hit | 12.661 → 13.778 | +8.82% / +8.60% |
| Existing direct hit | 24.039 → 25.367 | +5.52% / +5.10% |
| Existing direct miss | 20.467 → 21.733 | +6.19% / +6.16% |

A separate control used equal-length executable paths, a normal launch
without padding and 16 shuffled sizes from 0 to 15,360 bytes in 1,024-byte
steps. The ordinary direct hit cost +4.25% and miss +7.35%. All 16 padded
pairs also slowed for both cases. The median increases were 4.83% and
5.14%. The direct regression is reproducible across placements.

## Delegated caller boundaries

G2 uses the existing scalar eligibility test on the next operation after
an optional discard. When that operation already requires the caller
stack, resume goes straight to normal descent. The VM avoids moving
the leaf onto the stack and immediately moving it back. The original
unwind mechanism still owns calls, errors and observable exits.

The [boundary control](../tests/bench/delegated_call_boundaries.php)
yields 32,768 values. For calls and offset reads at depths 1, 5 and
64, the new counter recorded 24,576 bypasses per input. It stayed zero
at depth zero and on literals. Delegated literals kept 8,191 scalar
prefix yields. At depth 64 the call and offset cases each still lifted
2,097,216 parents. This explains the limited leverage on deep chains.

| Input | Base → plain ns, first series | First / reversed |
| --- | ---: | ---: |
| Call at depth 0 | 124.359 → 123.657 | −0.56% / +0.47% |
| Call at depth 1 | 165.039 → 153.748 | −6.84% / −6.56% |
| Call at depth 5 | 225.433 → 214.111 | −5.02% / −5.62% |
| Call at depth 64 | 1,148.621 → 1,148.102 | −0.05% / −1.07% |
| Offset at depth 5 | 178.833 → 170.898 | −4.44% / −5.00% |
| Offset at depth 64 | 1,099.091 → 1,095.367 | −0.34% / −0.85% |
| Literal at depth 5 | 41.992 → 43.823 | +4.36% / +3.94% |

## Compatibility

All seven builds passed 46 focused differential cases, 12 direct call
comparisons, five identity, reentry and timer checks, 881 warm HTTP
responses and 150 FPM responses each. New cases cover
[temporary retirement](../tests/cases/arrays/temporary_key_operands.php)
and [caller visibility](../tests/cases/generators/delegated_call_boundaries.php).
Each release also matched merged output and exit status for 180 combinations
of ten caller depths, six delegation depths and next, send or throw with
the timer off and again with it on. The shared array owner probe matched
destruction order in both modes.

The integrated release passed formatting, all three workspace Clippy
configurations, 445 optimized engine tests, the WASI SDK 27 build with
warnings denied and 1,549 repository cases with 49 skips. PCOV and Xdebug
each preserved reference output and recorded coverage in 25 cases.
Generator counter checks passed at depths 0, 1, 8 and 64.

| Pinned upstream selection | Passed | Strict differences | Skipped |
| --- | ---: | ---: | ---: |
| Foreach, unpacking, types and assignment | 666 | 3 | 8 |
| Closures, functions and arguments | 171 | 1 | 0 |
| Control flow, exceptions and returns | 310 | 0 | 8 |
| Generators and fibers | 302 | 5 | 0 |
| Arrays, GC and SPL | 1,698 | 18 | 12 |
| Total | 3,147 | 27 | 28 |

There were no stale results. The additional difference relative to base
was `non-rep-float-as-int-extra1.phpt`, which chooses a random exponent.
Fixing the exponent at 40, 41 and 42 gave identical results. The two
NaN cases also matched with both fixed byte inputs. Replays of the 27
current cases and the 28 historical cases met the PHPT expectations
on PHP, base and plain with matching statuses. The 13 historical random
array controls matched byte for byte with seeds 1 and 1703.

Other differences include clocks, process and file identifiers, globals
and allocation sizes. The recursive fiber exhausted memory on line 6
in PHP and line 5 in both php-rs builds. The closure case `gh12073`
exhausted memory on lines 5 and 4 respectively. All strict differences
remain in the count.

## Depth and placement controls

The [stress driver](../tests/bench/generator_stress.py) compared
`a16e4f0e672e`, plain and PHP twice in opposite orders. Each series
had 21 repetitions of 31 inputs. The slopes below are ns per value
per additional level, fitted to median times for 8,192 items at depths
0, 1, 8 and 64. The 64-item test at depth 512 measures deep memory
separately. The first four slopes fell by at least 96.48%, clearing the
50% slope test. The two swapped-call controls were close to flat at
baseline. Their slopes do not support a consistent improvement.

| Input | First baseline → plain | Reversed baseline → plain |
| --- | ---: | ---: |
| Before | 1.95389 → 0.06249 | 1.94285 → 0.06209 |
| After | 2.01768 → 0.06255 | 1.98895 → 0.05195 |
| Multiply first | 1.94995 → 0.06525 | 1.96006 → 0.06894 |
| Multiply second | 2.01178 → 0.04097 | 2.03560 → 0.05384 |
| Read | −0.00514 → 0.01543 | 0.04159 → 0.05205 |
| Swap | 0.00689 → 0.03457 | 0.13506 → 0.01738 |

Multiply second at depth 64 took 168.34 / 173.46 / 177.37 ns at
median / p95 / p99 versus 41.99 / 47.36 / 55.54 ns. In reverse
order it took 170.53 / 176.51 / 179.08 versus 42.11 / 46.39 / 47.97 ns.
With 21 samples p99 is the maximum. At depth zero the medians changed
from 37.60 to 38.82 and from 37.96 to 37.48 ns. Depth-512 peak RSS
increased by 49,152 and 32,768 bytes. Median startup changed direction
at 21.653 → 21.534 and 21.257 → 21.619 ms.

## ARM64 result locations

The static check enumerated all 1,024 possible 16-byte stack pointer
residues on 16 KiB pages. The [previous six accesses](performance-isolated-results.md#arm64-integer-result-locations)
still fit for base and keys. The historical positive controls crossed
at 0x3e00 and 0x3e10. From combined onward, the interpreter loop
contains three calls to the integer dereference specialization. The
first uses SP + 0x1e0 and copies to 0x170. The other two use x29 − 0x88,
which is SP + 0x728, and copy to 0x740. At residue 0x38d0 both the
16-byte transfer at 0x728 and a neighboring eight-byte access at 0x72f
can cross a page boundary. The first bytes are 0x3ff8 and 0x3fff within
the page. The scalar access at 0x728 fits. The same offsets occur in
restore, split, inline and plain. This reopens the static N2 concern.
The launch tests below cannot rule out an unsampled stack residue.

## Application profiles

All seven profiled builds matched the reference checksums on the nine
unchanged inputs. Each count comes from a separate single pass. The
temporary column is included in the borrowed column. General counts
include ordinary polling and fallback. The experiment changes where
polls land, so the decrease in general calls need not be identical to
the new counter.

| Program | General, base | General, plain | Borrowed, plain | Temporary, plain | Prefix bypasses, plain |
| --- | ---: | ---: | ---: | ---: | ---: |
| CommonMark | 3,008 | 16 | 3,018 | 2,992 | 0 |
| Doctrine DBAL | 805 | 6 | 3,594 | 799 | 0 |
| Laravel Collections | 0 | 0 | 0 | 0 | 0 |
| PHP-Parser | 0 | 0 | 0 | 0 | 0 |
| Symfony Expression and String | 405 | 5 | 3,245 | 398 | 0 |
| Symfony Routing | 15,641 | 18 | 15,623 | 15,623 | 0 |
| Symfony YAML | 18 | 18 | 11,182 | 0 | 0 |
| Twig | 60,743 | 1 | 60,742 | 60,742 | 78,500 |
| WordPress | 0 | 0 | 0 | 0 | 0 |

Twig recorded 51,500 parked hits and 78,788 misses. The misses comprised
78,500 intervening opcodes and 288 absent chains. The new check skipped
speculation on all 78,500 intervening operations. The VM still lifted
all 392,000 parents, and there were no lazy resumes. This limits how
much the change can save in normal rendering. Laravel recorded 28,736
surplus argument shortcuts and 13,175 guarded declared appends.

## Application times

After the isolated work and compatibility checks, nine release pairs ran
25 series over 6,750 processes. The [pair auditor](../tests/bench/framework_pairs.py)
verified the three binary hashes, launch order, successful exits, empty
stderr, positive timings, RSS and matching checksums. The scripts matched
`e93fdc42`. The arguments, corpora and expected results matched the
original experiment. Each series used one warmup and nine measured
rotations of PHP 8.5.14-dev and the two releases. Cold processes ran one
pass and warm processes reported the second of two matching passes.
INI loading, OPcache, JIT and PCRE JIT were disabled.

Loop changes are geometric means of the nine median ratios. Wall and
peak RSS changes are medians across the nine ratios for the first warm
series. Every series has its own baseline measurements. A dash indicates
that the pair only ran warm. The archive includes medians and MADs for
every program and arm.

| Pair | Builds | Cold | Warm | Repeat | Wall | RSS | Twig warm | Twig repeat |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| c4-temp | base → keys | +0.164% | +0.477% | +0.353% | −0.036% | +0.263% | −0.475% | −0.116% |
| g2-prefix | keys → combined | +0.314% | +0.407% | +0.566% | +0.299% | −0.240% | −0.921% | −0.599% |
| g2-lift-rejected | combined → restore | — | −0.190% | −0.347% | −0.130% | +0.239% | −1.176% | −0.845% |
| c4-split | combined → split | −0.029% | −0.315% | −0.284% | −0.065% | +0.336% | −0.377% | +0.234% |
| c4-inline | split → inline | +0.211% | +0.158% | +0.225% | +0.108% | −0.173% | +0.160% | −0.647% |
| c4-value | inline → plain | −0.293% | −0.036% | −0.370% | +0.164% | +0.130% | +0.302% | −0.863% |
| current | base → plain | +0.235% | +0.587% | +0.781% | +0.260% | +0.400% | −1.267% | −0.751% |
| depth | c2sites → plain | — | −0.452% | −0.843% | −0.043% | +0.629% | +0.089% | +0.949% |
| global | original → plain | −5.284% | −6.791% | −6.734% | −0.876% | +0.192% | +0.028% | −0.541% |

**Reject the integrated experiment.** Against base, PHP-Parser slowed
2.980% and 2.128% in warm runs and Laravel slowed 1.723% and 1.163%.
The nine-program average regressed twice. The G4 test uses the depth
pair, the exact endpoints of the stress tests. Normal Twig time rose
0.089% and 0.949%. Both runs needed to reduce it by at least 3%.

### Original to experimental release

| Series | Loop time retained | Speedup | Wall change | RSS change |
| --- | ---: | ---: | ---: | ---: |
| cold | 94.716% | 1.056× | −0.199% | +0.117% |
| warm | 93.209% | 1.073× | −0.876% | +0.192% |
| repeat | 93.266% | 1.072× | −0.737% | +0.240% |

The first three measurements are median ± MAD in milliseconds from the
first warm series. The last column uses the fixed [VM budgets](vm-performance-investigation.md#baseline-and-scope)
in milliseconds. Every program missed its budget in both warm runs.

| Program | PHP | Original | Plain | Cold change | Warm change | Repeat change | Budget |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `commonmark_markdown` | 26.944 ± 0.226 | 125.334 ± 1.188 | 124.735 ± 0.382 | −0.520% | −0.478% | −0.547% | 25.936 |
| `doctrine_dbal_sqlite` | 13.849 ± 0.057 | 26.563 ± 0.100 | 26.279 ± 0.143 | −0.453% | −1.069% | −0.573% | 5.472 |
| `laravel_collections` | 7.227 ± 0.045 | 33.958 ± 0.130 | 25.826 ± 0.069 | −21.276% | −23.947% | −23.620% | 6.910 |
| `nikic_php_parser` | 19.947 ± 0.087 | 75.378 ± 0.537 | 73.799 ± 0.246 | −0.623% | −2.095% | −1.177% | 15.561 |
| `symfony_expr_and_string` | 6.066 ± 0.041 | 31.563 ± 0.063 | 24.496 ± 0.052 | −14.771% | −22.390% | −22.690% | 6.576 |
| `symfony_routing_http` | 6.149 ± 0.031 | 27.034 ± 0.045 | 27.569 ± 0.117 | +2.057% | +1.979% | +2.381% | 5.563 |
| `symfony_yaml` | 68.193 ± 0.617 | 279.958 ± 1.024 | 273.517 ± 0.533 | −2.153% | −2.301% | −3.008% | 57.770 |
| `twig3_render` | 19.485 ± 0.105 | 78.036 ± 0.503 | 78.058 ± 0.477 | −0.482% | +0.028% | −0.541% | 16.022 |
| `wordpress_html_and_hooks` | 18.964 ± 0.175 | 73.072 ± 0.497 | 68.432 ± 0.518 | −6.507% | −6.350% | −6.307% | 15.039 |

## FPM measurements

Each fixture used two series of four pairs in alternating order with four
workers and four clients. Per server, one cold request, 40 warmups and
1,000 timed requests matched the reference CLI body. All 33,312 responses
were checked. The catalog is a separate control. Times are in ms and
the last column sums process RSS in MiB. Each row takes the median over
four launches. Startup includes the first response.

| Fixture | Run | Build | Startup | First | Requests/s | p50 | p95 | p99 | RSS |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Catalog | 1 | base | 38.362 | 2.595 | 11694.521 | 0.309 | 0.414 | 0.488 | 32.695 |
| Catalog | 1 | plain | 42.555 | 2.750 | 11793.729 | 0.307 | 0.405 | 0.475 | 32.508 |
| Catalog | 2 | base | 38.512 | 2.598 | 11720.068 | 0.309 | 0.411 | 0.476 | 32.414 |
| Catalog | 2 | plain | 43.509 | 2.794 | 11670.938 | 0.310 | 0.420 | 0.499 | 32.375 |
| Laravel | 1 | base | 43.213 | 10.224 | 6687.731 | 0.565 | 0.659 | 0.724 | 46.742 |
| Laravel | 1 | plain | 43.396 | 10.239 | 6664.256 | 0.569 | 0.647 | 0.714 | 46.602 |
| Laravel | 2 | base | 46.277 | 10.335 | 6738.007 | 0.564 | 0.650 | 0.707 | 47.000 |
| Laravel | 2 | plain | 46.787 | 10.655 | 6668.781 | 0.569 | 0.664 | 0.752 | 46.617 |

Catalog startup increased in both runs. Throughput changed direction.
Laravel throughput fell slightly in both series and p99 changed direction.
The results give no evidence of a repeatable request-level benefit.

## Launch measurements

The CLI sweep used 128 shuffled sizes spaced 128 bytes apart, five
samples each, an ordinary launch without padding and five confirmations
at each observed peak and zero. The HTTP sweep used a fresh worker for
each sample, separate ordinary and empty-variable controls, then repeated
each arm's own peak and ordinary launch. Typical is the median of the
128 medians. Width is the byte span of the widest contiguous band at or
above 95% of the worst median. Zero indicates an isolated point. Ratio
is worst divided by typical. Repeat is the median of the five extra
measurements at that arm's original peak.

Integer values are ns per packed read. PHP-Parser values are ms for the
second pass with one iteration. All 5,520 integer and 5,400 PHP-Parser
launches on macOS, 1,995 per input on Linux and 1,320 HTTP responses per
input matched the reference. The checksums were 1,800,000 and `2:83482`.
Linux arm64 used Rust 1.100.0 and the two release hashes
`3459ce1d1e93` and `70b501493dcb`. Both passed 22 cases and six more
checks including five repeats, covering 23 distinct cases.

| Platform and build | Input | Ordinary | Typical | Worst | Offset | Ratio | Width | Repeat |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| macOS base | integer | 13.485 | 13.225 | 13.768 | 12,800 | 1.041 | 4,480 | 13.085 |
| macOS keys | integer | 13.255 | 13.260 | 13.640 | 4,608 | 1.029 | 16,256 | 13.320 |
| macOS combined | integer | 15.185 | 14.919 | 15.488 | 6,912 | 1.038 | 2,944 | 15.182 |
| macOS restore | integer | 14.787 | 14.911 | 15.400 | 8,064 | 1.033 | 4,992 | 15.293 |
| macOS split | integer | 14.887 | 14.855 | 15.467 | 5,376 | 1.041 | 2,432 | 14.805 |
| macOS inline | integer | 14.910 | 14.939 | 15.695 | 14,592 | 1.051 | 1,152 | 14.910 |
| macOS plain | integer | 14.955 | 14.829 | 15.262 | 5,632 | 1.029 | 16,256 | 14.665 |
| Linux base | integer | 13.442 | 13.421 | 13.850 | 16,256 | 1.032 | 10,368 | 13.454 |
| Linux plain | integer | 14.200 | 14.253 | 14.549 | 16,128 | 1.021 | 16,256 | 14.424 |
| HTTP base | integer | 210.532 | 211.615 | 214.850 | 1,920 | 1.015 | 16,256 | 211.330 |
| HTTP plain | integer | 211.472 | 214.201 | 220.605 | 0 | 1.030 | 16,256 | 213.678 |
| macOS base | PHP-Parser | 36.500 | 36.512 | 37.439 | 640 | 1.025 | 16,256 | 36.637 |
| macOS keys | PHP-Parser | 36.553 | 36.630 | 37.592 | 640 | 1.026 | 16,256 | 36.448 |
| macOS combined | PHP-Parser | 36.944 | 37.240 | 37.997 | 1,280 | 1.020 | 16,256 | 37.147 |
| macOS restore | PHP-Parser | 37.190 | 36.461 | 38.959 | 10,112 | 1.069 | 0 | 36.387 |
| macOS split | PHP-Parser | 37.682 | 37.263 | 38.890 | 11,136 | 1.044 | 4,352 | 36.433 |
| macOS inline | PHP-Parser | 37.347 | 37.157 | 38.322 | 640 | 1.031 | 16,256 | 36.460 |
| macOS plain | PHP-Parser | 37.260 | 37.200 | 37.897 | 1,280 | 1.019 | 16,256 | 37.822 |
| Linux base | PHP-Parser | 36.848 | 36.611 | 37.768 | 6,272 | 1.032 | 16,256 | 36.499 |
| Linux plain | PHP-Parser | 36.669 | 36.505 | 37.425 | 9,856 | 1.025 | 16,256 | 36.351 |
| HTTP base | PHP-Parser | 37.033 | 37.065 | 37.508 | 15,872 | 1.012 | 16,256 | 37.015 |
| HTTP plain | PHP-Parser | 37.632 | 37.633 | 38.248 | 8,192 | 1.016 | 16,256 | 37.707 |

The macOS inline integer and restore parser peaks crossed 1.05 in
the first sweep. Neither breach recurred at that offset. Keep both
observations. Plain was below 1.05 on both inputs everywhere but lost
ordinary integer time on both CLI platforms, plus ordinary parser time
on macOS and HTTP. N2 requires both bounded variation and no ordinary
regression. The stack changes and these measurements rule out promotion.

## Retained release

After removing only the three experimental Rust file changes, the
locked release build reproduced the exact CLI and FPM hashes of base,
`2de1001c4064` and `56a5b8af0745`. The retained source includes both
new differential cases, the warm HTTP and FPM coverage for them, and
the `keytemps` and `boundaries` A/B inputs. The six individual patches
and the cumulative patch are in the local evidence archive
`target/performance-delegation.fk0nfEHq.zip`. Each patch was applied
to its recorded parent and compared byte for byte with its intended
sources. The archive includes the trial data, scripts and SHA-256 manifest.

The rebuilt version again passed the 46 focused cases, 12 call checks,
881 HTTP and 150 FPM responses, formatting, all three Clippy configurations,
445 optimized engine tests, 1,549 repository cases with 49 skips, 50
coverage checks and the WASI SDK 27 build. Upstream yielded 3,147 passes,
27 strict differences, 28 skips and zero stale. Compared with plain,
`array_rand.phpt` differed and `array_rand_variation5.phpt` matched.
The current 27 and the historical 28 met their PHPT expectations in
replay. The seeded array cases matched byte for byte. This does not
change the strict counts.

Three fresh series against `fbcd8aeae7b7` added 810 launches under
the same application protocol. All nine workload files still matched
the checked-in versions. The required maximum is 20% of original time.

| Series | Loop time retained | Speedup | Wall change | RSS change |
| --- | ---: | ---: | ---: | ---: |
| Cold | 94.222% | 1.061× | −0.817% | −0.314% |
| Warm | 92.956% | 1.076× | −1.759% | −0.470% |
| Repeat | 92.899% | 1.076× | −1.880% | −0.052% |

Times are first warm medians ± MAD in ms. Each percentage is relative
to its own original release samples. No workload reached the 5× budget
in either warm series.

| Program | Original | Retained | Cold change | Warm change | Repeat change |
| --- | ---: | ---: | ---: | ---: | ---: |
| `commonmark_markdown` | 125.371 ± 0.284 | 125.220 ± 0.602 | +0.351% | −0.120% | −0.601% |
| `doctrine_dbal_sqlite` | 26.724 ± 0.109 | 26.540 ± 0.135 | −0.513% | −0.689% | +0.461% |
| `laravel_collections` | 34.001 ± 0.124 | 25.541 ± 0.068 | −22.630% | −24.882% | −24.504% |
| `nikic_php_parser` | 75.220 ± 0.180 | 73.139 ± 0.271 | −1.989% | −2.767% | −3.109% |
| `symfony_expr_and_string` | 31.917 ± 0.252 | 24.370 ± 0.105 | −16.290% | −23.646% | −24.221% |
| `symfony_routing_http` | 27.072 ± 0.213 | 27.665 ± 0.129 | +1.930% | +2.190% | +2.359% |
| `symfony_yaml` | 279.884 ± 1.898 | 273.564 ± 0.233 | −2.470% | −2.258% | −2.770% |
| `twig3_render` | 78.223 ± 0.584 | 78.850 ± 0.334 | −0.054% | +0.802% | +0.625% |
| `wordpress_html_and_hooks` | 73.667 ± 0.510 | 68.541 ± 0.517 | −7.053% | −6.958% | −7.032% |
