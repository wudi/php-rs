# VM2b after a scalar overwrite

The [VM investigation](vm-performance-investigation.md#early-exit-from-a-shared-array)
identified a linear scan when leaving a shared array. The
[first VM2b implementation](performance-isolated-results.md#vm2b-repeated-exits)
cached a complete scan that found no direct references. Even a scalar
replacement used to invalidate that proof. Alternating a write and
an early exit could therefore scan the entire table on every iteration.

## Implementation and invariants

The independent pair compares release `2de1001c4064` with `e23b44e3159d`.
The only engine change is in the
[array storage boundary](../crates/php-engine/src/array_api.rs), with a
new [unit test](../crates/php-engine/src/array.rs). The packed, integer
and string overwrite helpers preserve the existing bit. They use the
same guard on the destination and replacement. Only integers, doubles,
booleans and null are accepted. The lookup cannot insert a key, resize
the table or create an alias. A rejected overwrite changes nothing.

Unknown tables stay unknown. A general mutable borrow still invalidates
the proof. A copy starts without the proof. Escaping a bucket clears
it and prevents recaching. The collector continues to visit references
even when their current target is scalar. The negative result is valid
only after examining every live entry. There is no additional array
field, per-bucket metadata or allocation.

## Independent measurements

Locked release binaries ran with the pinned PHP 8.5.14-dev reference.
The driver rotated all three executables, discarded one warmup, measured
nine trials per input and repeated the series with the php-rs arguments
reversed. Checksums and final states matched. Both columns below report
the new version relative to the previous one, in ns per iteration.
Release timing excluded counters.

The [overwrite probe](../tests/bench/spl_cursor_early_exit.php) primes
the table once, then measures 2,000 iterations of an existing-slot write,
a fresh foreach, reading the first item and breaking. It writes the last
integer key or an existing string key. The hole is at index 1. The alias
control writes through a live reference to the last element.

| Input | Items | First, previous → new | Reversed, previous → new |
| --- | ---: | ---: | ---: |
| Packed | 1,000 | 497.0 → 25.0 | 505.0 → 25.0 |
| Packed | 10,000 | 4,954.5 → 25.0 | 4,996.5 → 25.0 |
| Packed | 100,000 | 49,039.0 → 25.0 | 49,444.0 → 26.0 |
| One hole | 100,000 | 69,704.5 → 25.5 | 72,587.5 → 25.0 |
| Hash, integer key | 100,000 | 65,976.5 → 25.5 | 71,873.5 → 28.0 |
| Hash, string key | 100,000 | 69,546.5 → 28.0 | 71,645.5 → 30.0 |
| Existing reference | 100,000 | 48,907.0 → 49,051.5 | 49,256.0 → 49,174.5 |

The older direct-write control includes the first full scan in 128
iterations. At 100,000 items its median fell from 48,125.0 to 429.7 ns
and from 48,671.9 to 429.7 ns. A genuine reference remains expensive.
Cold construction at 100,000 changed by +0.199% and +0.007%. These
figures cannot be extrapolated to a program that rarely alternates a
scalar overwrite with an early exit.

The unchanged primed controls used 250,000 iterations. At 1,000 through
100,000 items the new release took 19.76–20.11 ns for break and
73.13–73.73 ns for return across both orders. The SPL cursor controls
covered integer and string keys, dense tables and five deletion positions.
Doubling from 8,192 to 16,384 slots cost 1.940–1.998× in total traversal
time. These measurements retain the original scaling requirements.

## Write and memory controls

The [cost driver](../tests/bench/array_root_cost.py) now passes identical
CLI arguments to all three binaries. It also supports a separate write
run so long trials need not retain a proportional number of arrays.
The initial controls used 4,000 updates or 400 retained arrays. Median
logical heap bytes per array were identical across php-rs versions and
orders for all nine inputs. At 1,024 entries the medians were 20,614.98
before a scan, 20,615.46 after a negative scan and 20,670.98 for the
reference setup. These are PHP-visible heap charges. Process RSS is
measured separately.

Two longer runs used 21 measurements each with 100,000 operations
per sample. The first and reversed medians in ns are below. An update
reads, increments and stores a slot, then reads it for the checksum.
The last group creates and deletes a reference. None of these loops
uses foreach after each write.

| Operation | Size | First, previous → new | Reversed, previous → new |
| --- | ---: | ---: | ---: |
| Unscanned update | 64 | 67.19 → 67.59 | 66.99 → 66.66 |
| Unscanned update | 256 | 66.67 → 67.39 | 67.21 → 66.64 |
| Unscanned update | 1,024 | 67.10 → 67.32 | 67.25 → 67.59 |
| Primed update | 64 | 67.43 → 67.16 | 67.76 → 67.25 |
| Primed update | 256 | 66.84 → 67.68 | 67.17 → 66.88 |
| Primed update | 1,024 | 66.62 → 67.47 | 67.17 → 67.33 |
| Reference pair | 64 | 244.37 → 243.66 | 243.88 → 245.06 |
| Reference pair | 256 | 246.47 → 245.47 | 245.02 → 244.90 |
| Reference pair | 1,024 | 255.20 → 253.78 | 253.06 → 253.94 |

The 1,024-entry primed and unscanned updates cost slightly more in
both long runs. The advantage in the combined loop comes from avoiding
the subsequent scan. There is no evidence of a faster write in isolation.

## Compatibility

Each release matched PHP in 70 focused CLI files, 12 direct call
comparisons, 884 warm HTTP responses and 153 FPM responses.
The [new differential case](../tests/cases/gc/foreach_scalar_overwrite.php)
changes scalar kinds, copies the array, promotes a slot to a reference,
and tracks a cycle across a suspended fiber, collection and unwind.
Five focused files also matched directly with the timer off and on.

The candidate passed 446 optimized engine tests, 1,550 repository cases
with 49 skips, 30 cases under each of PCOV and Xdebug, formatting,
all three workspace Clippy configurations, a warning-free locked release
and WASI SDK 27 with warnings denied. The new Rust test checks a retained
read version, a rejected reference, a missing key, separation, a bucket
that escaped and a subsequent native write through that bucket.

The upstream selection had 3,147 passes, 27 strict differences, 28
skips and zero stale. Relative to the [previous release](performance-delegation-results.md#retained-release),
`array_rand_variation5.phpt` differed and `array_rand.phpt` matched.
Both GC cases matched after accounting for clock fields. All 27 current
and 28 historical cases matched their PHPT expectations in replay with
the same statuses. The historical random array cases matched byte for
byte with seeds 1 and 1703. Fixed random bytes and all three fixed
exponents matched. The two releases exhausted memory on the same
line in the recursive fiber and closure cases, respectively lines 5
and 4. PHP stopped on lines 6 and 5. Other differences included
timestamps, process and file identifiers and allocation sizes. The
strict verdicts stand.

## Supplemental application controls

After compatibility and isolated tests, the installed Laravel and
WordPress methods ran against synthetic inputs. The filter and sum
test used three calls per sample. The other two used 10,000 calls.
The following measurements have no weight in the global comparison.

| Method | Size | First, previous → new | Reversed, previous → new |
| --- | ---: | ---: | ---: |
| Laravel filter and sum, ms | 8,192 | 1.863 → 1.860 | 1.849 → 1.857 |
| Laravel filter and sum, ms | 16,384 | 3.707 → 3.712 | 3.708 → 3.713 |
| Laravel startsWith, ns | 8 | 332.5 → 330.6 | 333.4 → 332.5 |
| Laravel startsWith, ns | 65,536 | 331.4 → 333.0 | 330.3 → 332.1 |
| WordPress has_filters, ns | 8 | 137.5 → 139.6 | 137.9 → 137.7 |
| WordPress has_filters, ns | 8,192 | 138.5 → 137.0 | 138.5 → 139.7 |

The first-hit tests still scale independently of the length of the
unchanged input. Neither method exercises the alternating write pattern.

## Scan counts

Two separate instrumented builds counted calls that reused the proof,
full scans, entries examined, direct references found and proofs stored.
All outputs matched the pinned CLI. These runs used one pass per program
and were excluded from the timings.

With 10,000 items and 100 write and break cycles after priming, packed,
hole, integer hash and string hash each went from 101 scans and zero
skips to one scan and 100 skips. Packed entries examined fell from
1,010,000 to 10,000. The hole case fell from 1,009,899 to 9,999.
Both hash cases fell from 1,010,101 to 10,001. Both versions found 101
direct references in the alias control and skipped zero scans.

All five counts matched between versions in **each** of the nine
unchanged programs. Together they reused 57,264 proofs, scanned 44,907
tables, visited 152,452 entries, found zero direct references and stored
40,783 proofs. Laravel alone made 14,510 scans with zero skips. The
additional reuse demonstrated above did not occur in these programs.

## Application times

The [paired runs](../tests/bench/framework_pairs.py) compare the candidate
first with the previous release and separately with the original
`fbcd8aeae7b7`. The nine scripts match `e93fdc42`. All 1,620 launches
passed the strict checks on binary identity, order, exit, stderr,
checksums, timing and peak RSS. Each series rotated the two releases and
PHP 8.5.14-dev once for warmup and nine times for measurement. Cold
runs reported a single pass. Warm runs reported the second of two
matching passes. INI loading, OPcache, JIT and PCRE JIT were disabled.

Loop time uses the geometric mean of nine ratios of medians. Process
wall time and peak RSS use the median of the nine ratios. Negative
time changes mean less time. Each row has a fresh baseline.

| Pair and phase | Speedup | Loop time | Wall time | Peak RSS |
| --- | ---: | ---: | ---: | ---: |
| overwrite-cold | 0.9987× | +0.127% | +0.042% | −0.130% |
| overwrite-warm | 0.9995× | +0.046% | +0.042% | −0.042% |
| overwrite-repeat | 0.9993× | +0.073% | +0.156% | −0.053% |
| global-cold | 1.0682× | −6.381% | −2.155% | −0.463% |
| global-warm | 1.0786× | −7.286% | −2.436% | −0.293% |
| global-repeat | 1.0812× | −7.509% | −2.656% | −0.461% |

The first two times are medians ± MAD in ms from the global warm run.
The two overwrite columns compare with the previous release. The two
global columns compare with the original. The final column gives the
fixed [5× budget](vm-performance-investigation.md#baseline-and-scope)
in ms. No program met its budget in either warm series.

| Program | Original | Candidate | Overwrite | Overwrite repeat | Global | Global repeat | Budget |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `commonmark_markdown` | 124.411 ± 0.440 | 123.430 ± 0.439 | +0.021% | −0.103% | −0.789% | −0.621% | 25.936 |
| `doctrine_dbal_sqlite` | 26.548 ± 0.064 | 26.202 ± 0.090 | −0.023% | −0.150% | −1.303% | −0.772% | 5.472 |
| `laravel_collections` | 33.557 ± 0.122 | 25.472 ± 0.154 | +0.004% | +0.150% | −24.093% | −25.067% | 6.910 |
| `nikic_php_parser` | 73.523 ± 0.769 | 70.928 ± 0.296 | +0.018% | −0.444% | −3.530% | −3.063% | 15.561 |
| `symfony_expr_and_string` | 31.419 ± 0.084 | 24.085 ± 0.055 | +0.071% | +0.619% | −23.343% | −23.518% | 6.576 |
| `symfony_routing_http` | 26.858 ± 0.120 | 27.281 ± 0.107 | +0.107% | −0.088% | +1.575% | +1.101% | 5.563 |
| `symfony_yaml` | 276.541 ± 0.476 | 269.472 ± 0.611 | −0.027% | +0.410% | −2.556% | −2.706% | 57.770 |
| `twig3_render` | 78.142 ± 0.253 | 78.106 ± 0.244 | −0.281% | +0.015% | −0.046% | −0.653% | 16.022 |
| `wordpress_html_and_hooks` | 73.265 ± 0.281 | 68.197 ± 0.664 | +0.526% | +0.247% | −6.917% | −7.481% | 15.039 |

The overwrite comparison shows a small increase in overall time in all
three series. WordPress took 0.526% and 0.247% longer in the two warm
series. The routing regression against the original persists. The scan
counts give no basis to attribute any global improvement to this change.

## FPM measurements

Each fixture ran four alternating pairs twice with four workers and four
clients. Each server returned the reference body for one cold request,
40 warmups and 1,000 measured requests. All 33,312 responses matched.
Each row gives the median of four server launches. Times are in ms.
Startup includes the first response. RSS sums the processes in MiB.

| Fixture | Run | Build | Startup | First | Requests/s | p50 | p95 | p99 | RSS |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Catalog | 1 | base | 42.333 | 2.733 | 11816.908 | 0.306 | 0.409 | 0.484 | 32.570 |
| Catalog | 1 | next | 43.173 | 2.697 | 11829.878 | 0.307 | 0.416 | 0.488 | 32.641 |
| Catalog | 2 | base | 43.000 | 2.671 | 11782.602 | 0.307 | 0.410 | 0.477 | 32.445 |
| Catalog | 2 | next | 39.235 | 2.563 | 11762.423 | 0.309 | 0.409 | 0.485 | 32.578 |
| Laravel | 1 | base | 46.340 | 10.097 | 6757.743 | 0.562 | 0.645 | 0.702 | 46.883 |
| Laravel | 1 | next | 50.657 | 10.592 | 6710.018 | 0.565 | 0.656 | 0.719 | 47.016 |
| Laravel | 2 | base | 42.968 | 10.176 | 6758.172 | 0.561 | 0.647 | 0.707 | 46.836 |
| Laravel | 2 | next | 51.374 | 10.989 | 6742.028 | 0.564 | 0.650 | 0.718 | 47.047 |

Catalog throughput and startup changed direction. Laravel startup
increased by 4.317 and 8.406 ms and both p99 medians increased.
Laravel throughput fell 0.71% and 0.24%. This comparison provides no
evidence of a request-level improvement.

### Longer Laravel comparison

The startup increase prompted two more series of 16 alternating pairs.
The second exchanged baseline and candidate arguments. The same four
workers, four clients and 1,000 timed requests per server produced
66,624 additional checked responses including warmup and cold requests.
The columns use the same units as above.

| Fixture | Order | Build | Startup | First | Requests/s | p50 | p95 | p99 | RSS |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Laravel | first | base | 44.438 | 10.473 | 6665.902 | 0.568 | 0.655 | 0.725 | 46.812 |
| Laravel | first | next | 44.580 | 10.475 | 6675.385 | 0.568 | 0.662 | 0.726 | 47.031 |
| Laravel | reverse | base | 44.280 | 10.335 | 6683.854 | 0.567 | 0.658 | 0.734 | 46.844 |
| Laravel | reverse | next | 44.551 | 10.331 | 6701.236 | 0.565 | 0.657 | 0.730 | 46.984 |

The longer runs narrowed the startup increases to 0.142 and 0.271 ms.
Throughput changed direction relative to the initial runs. Tail latency
changed direction between the two longer runs. All four comparisons
are retained. No stable throughput or startup benefit is established.

## Static predicate controls

The VM3a profiles recorded no omitted array predicates or key predicates
on any standard program in either build. A separate [scope probe](../tests/bench/array_predicate_scope.php)
kept the ordinary array and the short-circuit expression fixed. Each
case ran 35,000 calls. Both instrumented builds produced the counts
below. Both releases and both instrumented builds matched PHP exactly.

| Static method | Array predicate hits | Total frames | True results | Shadow calls |
| --- | ---: | ---: | ---: | ---: |
| Final class, qualified builtin | 34,999 | 3 | 35,000 | 0 |
| Final class, namespace fallback | 0 | 35,002 | 35,000 | 0 |
| Open class, qualified builtin | 0 | 35,002 | 35,000 | 0 |
| Open class, namespace fallback | 0 | 35,002 | 35,000 | 0 |
| Namespaced function shadows builtin | 0 | 70,002 | 0 | 35,000 |
| Subclass overrides method | 0 | 35,002 | 0 | 0 |

The [leaf detector](../crates/php-engine/src/opcode.rs) requires a
resolved array test. The [static method path](../crates/php-engine/src/vm/calls_fast.rs)
also requires a final class, final method or private method. The
installed Laravel array accessibility test uses an unqualified
namespace fallback in an overridable method. Either condition by itself
excludes the optimization. Any broader proof must validate both resolved
targets and preserve the observable calls in the last two controls.
This diagnostic changes no execution rule and carries no timing credit.

## Launch measurements

The macOS arm64 release pair used the same four integer lookup result
offsets, twice at SP + `0x1e0` and twice at SP + `0x720`. All six
selected accesses fit inside a 16 KiB page at each of 1,024 aligned
stack positions. The historical positive controls at offsets `0x1f8`
and `0x1ef` each crossed the boundary at one position.

The [CLI sweep](../tests/bench/native_launch_sweep.py) and
[HTTP sweep](../tests/bench/native_worker_sweep.py) used 128 shuffled
padding sizes 128 bytes apart, five fresh processes per point and a
separate ordinary launch without the variable. CLI repeated each
observed peak and zero. HTTP ran a separate empty-variable control
and repeated each arm's own peak and ordinary launch. Integer values
are ns per packed read. PHP-Parser uses ms for the second pass with
one iteration. The worker includes the script through a router.

Typical is the median of 128 medians. Ratio divides the worst median
by typical. Width is the byte span of the widest contiguous range at
or above 95% of the worst median. Repeat gives the five new samples'
median at the observed peak. Offsets are in bytes.

The 3,975 macOS launches, 3,990 Linux launches and 2,640 HTTP
responses matched the expected checksums of 1,800,000 and `2:83482`.
Linux arm64 used Rust 1.100.0 and PHP 8.5.14-dev. Both releases
`46711590edca` and `a7bc1c065512` passed 28 focused cases each.

| Platform and build | Input | Ordinary | Typical | Worst | Offset | Ratio | Width | Repeat |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| macOS base | PHP-Parser | 35.949 | 35.603 | 37.138 | 0 | 1.043 | 3,840 | 37.628 |
| macOS php | PHP-Parser | 10.338 | 10.319 | 10.813 | 5,376 | 1.048 | 1,920 | 10.281 |
| macOS next | PHP-Parser | 35.646 | 35.650 | 36.332 | 1,152 | 1.019 | 16,256 | 36.301 |
| macOS base | integer | 13.137 | 13.102 | 13.595 | 8,192 | 1.038 | 2,560 | 13.023 |
| macOS php | integer | 5.151 | 5.171 | 5.240 | 3,840 | 1.013 | 16,256 | 5.234 |
| macOS next | integer | 13.398 | 13.088 | 13.662 | 5,248 | 1.044 | 2,944 | 13.117 |
| Linux base | PHP-Parser | 36.823 | 36.833 | 37.719 | 4,864 | 1.024 | 16,256 | 36.694 |
| Linux php | PHP-Parser | 10.136 | 10.189 | 10.361 | 6,400 | 1.017 | 16,256 | 10.109 |
| Linux next | PHP-Parser | 37.565 | 37.249 | 40.744 | 1,280 | 1.094 | 0 | 36.893 |
| Linux base | integer | 13.452 | 13.642 | 14.244 | 2,560 | 1.044 | 1,408 | 13.480 |
| Linux php | integer | 5.797 | 5.574 | 5.755 | 13,568 | 1.032 | 13,696 | 5.537 |
| Linux next | integer | 14.275 | 14.185 | 15.700 | 13,824 | 1.107 | 0 | 14.092 |
| HTTP next | PHP-Parser | 35.982 | 35.980 | 36.459 | 3,328 | 1.013 | 16,256 | 35.603 |
| HTTP base | PHP-Parser | 35.928 | 36.020 | 37.496 | 15,488 | 1.041 | 10,624 | 36.065 |
| HTTP next | integer | 212.023 | 211.136 | 214.048 | 7,936 | 1.014 | 16,256 | 211.765 |
| HTTP base | integer | 210.998 | 211.149 | 215.865 | 2,304 | 1.022 | 16,256 | 212.833 |

### Ordinary placement follow-up

The first macOS ordinary packed read rose from 13.137 to 13.398 ns.
Two longer controls used 31 launches per arm at each of four placements.
One grouped measurements by binary. The other rotated both launch order
and placement. The table gives medians ± MAD in ns. All 744 launches
including the PHP reference passed the checksum and stderr checks.

| Order | Offset | Base | Next | Change |
| --- | ---: | ---: | ---: | ---: |
| grouped | ordinary | 13.3525 ± 0.0925 | 13.3075 ± 0.2250 | −0.337% |
| grouped | 0 | 13.3600 ± 0.2125 | 13.3600 ± 0.2125 | +0.000% |
| grouped | 5248 | 13.2600 ± 0.1725 | 13.3325 ± 0.1375 | +0.547% |
| grouped | 8192 | 13.2300 ± 0.1725 | 13.2475 ± 0.1450 | +0.132% |
| rotated | ordinary | 13.2550 ± 0.1450 | 13.2525 ± 0.1700 | −0.019% |
| rotated | 0 | 13.3225 ± 0.1625 | 13.2800 ± 0.1550 | −0.319% |
| rotated | 5248 | 13.3125 ± 0.0700 | 13.3100 ± 0.1575 | −0.019% |
| rotated | 8192 | 13.3025 ± 0.1175 | 13.3300 ± 0.1700 | +0.207% |

The ordinary macOS loss did not repeat in the longer controls. On
HTTP both ordinary medians increased slightly and both ordinary
confirmations decreased. On Linux the candidate exceeded the 1.05
threshold for both inputs. Each peak was an isolated point and neither
repeated at its original offset. Ordinary integer reads rose from
13.452 to 14.275 ns and ordinary PHP-Parser rose from 36.823 to 37.565 ms.
The [native gate](native-layout-and-call-lowering.md#proposed-order-and-rejection-tests)
also requires no ordinary loss. The Linux results leave this gate open.

## Acceptance and reproduction

**VM2b remains partial.** The direct overwrite and exit sequence now
takes constant time after the first scan on the tested reference-free
inputs. The first scan, escaped buckets and true references still require
the general work. Neither the pure write controls nor the nine unchanged
applications establish a general gain. The candidate remains experimental.

Against the original release, the candidate retained 93.619% of cold
time and 92.714% and 92.491% of warm time. The maximum remains **20%**.
None of the nine programs achieved 5×. These comparisons include all
previous changes. The incremental overwrite results are separate.

The local archive `target/performance-root-overwrite.XkTsil1d.zip`
contains raw samples, counters, release hashes, assembly excerpts,
verification scripts, changed tests and two engine patches. Starting
at `e93fdc42`, apply `patches/head-base.patch` for the previous engine,
then `patches/base-next.patch` for the candidate. Both patches were
replayed against a fresh export and all 1,178 engine workspace files
outside the unchanged stubs submodule matched at each stage. Keep the
pinned submodule and external corpora in place. Build each version with
`cargo build --release --locked` and save the executables separately.
The archived test files overlay the checkout. The original reference
and release binaries are identified by hash and are excluded from the
archive.

With `BASE`, `NEXT` and `REF_PHP` pointing to the three CLI files,
run the following from the workspace root. Repeat with the release
arguments exchanged. The archived `drivers/bench.sh` lists all sizes
and loop counts. The other drivers retain local build paths.

```sh
PHP_RS="$NEXT" python3 -I tests/bench/spl_cursor_early_exit.py \
  --suite overwrite --baseline "$BASE" --reps 9 --rounds 2000 \
  --sizes 1000,10000,100000 --trials overwrite.jsonl
PHP_RS="$NEXT" python3 -I tests/bench/array_root_cost.py \
  --suite write --baseline "$BASE" --reps 21 --rounds 100000 \
  --sizes 64,256,1024 --trials writes.jsonl
```

To audit all six application series after extracting the archive, run
the following in its root.

```sh
python3 -I tests/bench/framework_pairs.py --strict \
  framework/overwrite-*.json framework/global-*.json
```
