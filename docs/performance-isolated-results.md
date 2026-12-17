# Isolated framework acceptance facts

The [later experiments](performance-delegation-results.md) cover temporary key
operands, delegated caller checks and the return to the previous release.
The [VM2b follow-up](performance-root-overwrite-results.md) measures
scalar overwrites and repeats the unchanged nine-program comparison.

The recovered runs and the [VM follow-up](#vm-follow-up) use separate binaries.
Only the nine unchanged workloads count toward the global target. The
supplemental inputs measure specific complexity and compatibility gates.

## Inputs and fingerprints

| Binary | SHA-256 |
|---|---|
| base | `1784e47dd509ecdea78ba6cfd319d88ee529519699690624774f1adce00cc87e` |
| cursor | `d26f0b159886507a9b2eb1fb377b91d6763302d65f8f4356cef83ea461643dc0` |
| roots | `5fdefe5f1b29efd73dfd870510f8ed02910acd7b68adcdffbb6dfdde729cb94c` |
| c1 | `8024c70e13ffb09743b9dd0f216fb277b31a610d7a1a98c61cdf59cd559053ee` |

The four A/B pairs of `*.pre.crates.sha256` and `*.post.crates.sha256` manifests each contain 1,177 entries. For every variant, pre/post manifests are byte-identical (verified by SHA-256 of the manifest files). The recovered main log records `DONE Wed Dec 16 23:05:17 CST 2026`; no build/framework log contains error, fail, timeout, killed, nonzero-exit, or exception text.

## Completeness and validation

- Eight JSON inputs are present: base/cursor/roots/c1 × cold/warm; each has `warm` matching its filename and exactly 9 workloads.
- Each workload has PHP, baseline, and php-rs run arrays with 10 records: 1 `warmup:true` plus 9 measured (`warmup:false`). Thus each recovered comparison has 81 measured workload-side samples (9×9) per runner and phase.
- All measured records have one stable `check` value within a workload and runner; no measured record has an exit/error marker. Checksums therefore validate within-workload outputs, but the JSON does not provide a single cross-variant checksum digest.
- Medians below exclude the one warmup. RSS is peak RSS, shown in MiB; wall is process wall median in ms.

The compatibility runner used the pinned reference at
`target/php-reference-8.5.14-dev/sapi/cli/php`.
All four arms have end records for `Zend/tests/{match,switch,gc}` and
`ext/spl/tests`; the helper then failed only in its final shell tail
(`helper.sh: line 36: v: command not found`, followed by a syntax error at
`done`). This is a runner-tail error, not a missing c1 suite.

### Compatibility queue verdicts

| Arm | Zend match | Zend switch | Zend GC | ext/spl |
|---|---|---|---|---|
| base | 35 passed, 0 failed | 12 passed, 0 failed | 73 passed, 2 failed, 1 skipped | 796 passed, 3 failed, 2 skipped |
| cursor | 35 passed, 0 failed | 12 passed, 0 failed | 73 passed, 2 failed, 1 skipped | 796 passed, 3 failed, 2 skipped |
| roots | 35 passed, 0 failed | 12 passed, 0 failed | 73 passed, 2 failed, 1 skipped | 796 passed, 3 failed, 2 skipped |
| c1 | 34 passed, 1 failed | 12 passed, 0 failed | 73 passed, 2 failed, 1 skipped | 796 passed, 3 failed, 2 skipped |

The pre-existing failures are `Zend/tests/gc/gc_037.phpt` and `gc_045.phpt`,
and the same three ext/spl tests in every arm:
`DirectoryIterator_getInode_basic.phpt` (inode),
`SplObjectStorage/concurrent_deletion.phpt` (reference `int(1357)`, got
`int(1024)`), and `bug65328.phpt` (UID text). c1 adds exactly one failure:
`Zend/tests/match/042.phpt` (reference `string(3) "bar"`; got an undefined
variable warning). The GC skip is unchanged (`bug78010.phpt`), and the
ext/spl skips are the Windows-only test and `dit_001_noglob.phpt`.

The c1 match-subject probes also differ from the reference (`match_subject_matrix.php`
starts with `01-live-cv-assignment=... 'C'` versus `'B'`; `match_live_subject.php`
starts `C2` versus `B2`). VM1 probes independently show base/cursor/roots
remain incompatible for typed-property append and declared-property append,
while the combined build matches; cursor alone matches the two SPL iterator
observer/hole probes, roots does not. See the recovered VM1 probe evidence.

## Cold results

| Workload | base ms / wall / RSS | cursor | roots | c1 |
|---|---:|---:|---:|---:|
| CommonMark | 140.405 / 172.520 / 38.1 | 144.151 / 176.953 / 38.0 | 149.693 / 185.028 / 38.2 | 143.668 / 176.808 / 38.1 |
| Doctrine DBAL SQLite | 30.559 / 69.680 / 33.5 | 30.781 / 70.432 / 33.6 | 31.505 / 73.117 / 33.6 | 31.007 / 70.713 / 33.6 |
| Laravel Collections | 38.938 / 61.435 / 29.6 | 40.780 / 65.635 / 29.8 | 40.805 / 66.009 / 29.7 | 39.429 / 63.334 / 29.6 |
| PHP Parser | 84.684 / 125.948 / 58.4 | 93.574 / 138.331 / 58.8 | 92.697 / 137.368 / 59.6 | 93.514 / 138.816 / 59.8 |
| Symfony ExpressionLanguage and String | 46.953 / 74.320 / 39.8 | 49.642 / 79.855 / 40.0 | 46.847 / 74.095 / 39.8 | 50.031 / 80.326 / 40.0 |
| Symfony Routing and HTTP | 35.389 / 61.576 / 32.3 | 37.066 / 65.485 / 32.4 | 35.254 / 61.647 / 32.3 | 37.174 / 65.630 / 32.2 |
| Symfony YAML | 288.629 / 314.940 / 30.8 | 300.399 / 327.200 / 30.7 | 287.427 / 312.596 / 30.7 | 303.184 / 330.683 / 30.9 |
| Twig | 80.446 / 127.932 / 35.9 | 84.192 / 134.628 / 36.1 | 79.816 / 127.084 / 35.7 | 83.206 / 134.961 / 36.2 |
| WordPress HTML and hooks | 73.947 / 107.764 / 37.0 | 76.391 / 112.380 / 37.1 | 73.006 / 106.943 / 37.1 | 77.086 / 113.770 / 37.5 |

| Variant | GM php-rs/PHP | paired GM vs base php-rs | median wall delta vs base | median RSS delta vs base |
|---|---:|---:|---:|---:|
| base | 3.662x | +0.097% | +0.007% | 0.000% |
| cursor | 3.681x | +0.122% | +0.237% | +0.048% |
| roots | 3.657x | −0.258% | −0.549% | +0.039% |
| c1 | 3.674x | +0.243% | +0.323% | +0.078% |

**Pairing correction.** The earlier summary divided the candidate column by
the separate base run. For example, the cursor cold trial measured CommonMark
against 144.224 ms in its own run, while the base column above came from a
different invocation. The corrected tables compare each arm with the
`baseline` recorded in the same JSON. The base row compares two launches of
the same binary. Both summaries exclude warmups. Take the
geometric mean of nine ratios of loop medians and the median of the nine
percentage changes in wall time and peak RSS. The individual columns are
historical absolute values. Recompute paired values with
`python3 -I tests/bench/framework_pairs.py *-cold.json *-warm.json`.
Use `--json` for the within-run baseline, candidate, PHP and MAD by workload.

## Warm results

| Workload | base ms / wall / RSS | cursor | roots | c1 |
|---|---:|---:|---:|---:|
| CommonMark | 136.321 / 323.118 / 38.7 | 134.242 / 321.602 / 38.7 | 135.404 / 323.009 / 38.6 | 135.819 / 324.930 / 39.6 |
| Doctrine DBAL SQLite | 28.166 / 102.659 / 34.0 | 28.077 / 103.308 / 33.9 | 27.904 / 101.460 / 34.0 | 27.894 / 101.535 / 34.1 |
| Laravel Collections | 35.166 / 101.875 / 29.9 | 35.300 / 102.150 / 29.7 | 35.257 / 100.549 / 29.8 | 34.666 / 100.714 / 30.0 |
| PHP Parser | 82.038 / 221.512 / 59.9 | 78.968 / 213.410 / 58.5 | 79.581 / 215.669 / 61.0 | 80.921 / 218.105 / 60.1 |
| Symfony ExpressionLanguage and String | 33.182 / 113.057 / 40.5 | 32.078 / 106.876 / 40.0 | 33.017 / 111.788 / 40.5 | 33.194 / 113.496 / 40.7 |
| Symfony Routing and HTTP | 28.695 / 94.987 / 32.7 | 27.132 / 89.397 / 32.4 | 28.138 / 94.076 / 32.5 | 28.507 / 96.368 / 32.7 |
| Symfony YAML | 293.000 / 624.661 / 31.1 | 284.920 / 601.662 / 30.8 | 294.179 / 624.288 / 30.8 | 295.477 / 626.073 / 31.3 |
| Twig | 81.607 / 217.845 / 36.1 | 81.135 / 213.658 / 35.8 | 81.395 / 217.915 / 36.0 | 79.734 / 211.650 / 35.8 |
| WordPress HTML and hooks | 75.918 / 189.543 / 37.4 | 76.756 / 192.758 / 37.3 | 75.326 / 189.423 / 38.1 | 74.945 / 185.965 / 37.0 |

| Variant | GM php-rs/PHP | paired GM vs base php-rs | median wall delta vs base | median RSS delta vs base |
|---|---:|---:|---:|---:|
| base | 3.928x | −0.211% | −0.245% | −0.275% |
| cursor | 3.924x | +0.109% | +0.116% | −0.276% |
| roots | 3.924x | −0.302% | −0.270% | −0.040% |
| c1 | 3.936x | +0.017% | +0.162% | +0.368% |

## VM2a/VM2b independent micro-measurements

These are separate `spl_cursor_early_exit.py` JSONL runs, not framework workload timings. Each case has 5 samples after the runner's first warm-up trial; cursor has 60 cases (300 samples per binary), roots has 20 cases (100 samples per binary). The runner used `rounds=3` for cursor and `rounds=1000` for roots. Cursor is ns/visited-element: its denominator is `rounds × actual visited elements` (size for dense cases, size−1 for one-hole sparse cases). Roots is ns/exit, divided by `rounds`. The micro-run used exactly `-n -d opcache.enable_cli=0 -d pcre.jit=0` and 5 measured samples; this differs from the framework runner's 9 measured samples.

| Suite | Cases | Baseline median | php-rs median | Geometric php-rs/baseline | Interpretation |
|---|---:|---:|---:|---:|---|
| VM2a cursor | 60 | per-case medians; see full traversals below | per-case medians; see full traversals below | Do not collapse into one geometric mean | Dense and end-hole cases must be read as ns/visited-element; sparse holes have fewer visited elements. |
| VM2b roots | 20 | 5149 ns/exit | 792 ns/exit | 0.468x (−53.2%) | `same-array` drives the gain; direct-ref/write/cold-build include their respective boundary costs. |

For complete traversals, median ns/visited-element (php-rs / PHP) at sizes
1024, 4096, and 16384 is respectively: int-dense `87.6/18.1`, `53.5/15.9`,
`45.8/15.8`; string-dense `89.8/20.8`, `57.4/20.0`, `51.1/19.8`; int-sparse-0
`87.8/18.1`, `54.9/16.0`, `46.5/15.8`; int-sparse-last (`1023`, `4095`,
`16383`) `87.0/18.2`, `53.4/15.8`, `46.1/15.6`. Total
traversal time grows with an approximate 0.77 power of size for php-rs
int-dense over this range (not a universal slope claim).

The roots boundary medians (php-rs / PHP, ns/exit) at array sizes 100, 1,000,
10,000, and 100,000 are: `same-array` 33/13.9, 34/13.5, 38/13.6, 84/13.6;
`direct-ref` 100/13.7, 562/13.4, 5130/13.5, 50751/13.8;
`write-after-ref` 100/13.4, 561/13.2, 5233/13.2, 50850/13.6;
`direct-write` 112/18.5, 581/18.3, 5213/18.3, 50804/18.6; and `cold-build`
1003/124.9, 6749/850.2, 65128/8350.3, 638749/149182.3. `cold-build` includes
construction cost.

The JSONL checksums/states matched for every case and binary. These
micro-measurements do not make the compatibility queue pass; the recorded
SPL/Zend failures remain listed above. The helper's final shell-tail error
prevented only a consolidated c1 summary, not the already-recorded c1 suite
logs.

## Method and limits

The JSON command records show fresh CLI processes. The micro-run specifically uses `-n -d opcache.enable_cli=0 -d pcre.jit=0`, discards one warmup, and measures five runs; it compares the pinned PHP reference, the recovered baseline, and each candidate. The framework runner is separate and measures nine runs per workload. These figures describe the recovered binaries.

## C1v3 isolated acceptance

C1v3 is the pure semantic patch at SHA-256 `b71305be124daf4c17d76217c6d9dfa4af5268337c46c8c18fd7530071342898`. The recovered source comparison against git `e93fdc42` found exactly one tracked `crates/**` difference: `crates/php-engine/src/compile/expr.rs`; there is no shared `case_result` change. Both cold and warm trials completed with 9 requested rounds and 9 measured samples per workload. Three direct probes matched the reference with status 0, and PHPT queues passed `match` 35/0 and `switch` 12/0 (failed/stale counts zero).

| Phase | php-rs/PHP GM | paired GM vs baseline | median wall delta | median RSS delta |
|---|---:|---:|---:|---:|
| Cold | 3.631x | −0.85% | +0.06% | +0.10% |
| Warm | 3.927x | +0.50% | +0.27% | +0.14% |

These geometric means are over nine workload medians; wall and RSS are per-workload paired medians. C1v3 remains Partial; v1 failure history is retained elsewhere in this report.

## VM2b root-cost isolated acceptance

The isolated `roots` binary is SHA-256 `5fdefe5f1b29efd73dfd870510f8ed02910acd7b68adcdffbb6dfdde729cb94c`, against required baseline `1784e47dd509ecdea78ba6cfd319d88ee529519699690624774f1adce00cc87e`. The JSONL contains 3 trials per case/size, with 2,000 rounds for memory and 20,000 for writes, at array sizes 1, 8, and 64. Memory medians (roots/base bytes/array) are identical: 190.48/190.48, 190.58/190.58, 246.48/246.48 at sizes 1 and 8; 638.48/638.48, 638.58/638.58, 694.48/694.48 at size 64. Write medians (roots/base) at sizes 1/8/64 are 72.35/75.45, 73.30/76.10, 73.30/76.40 ns/op unscanned; 72.35/75.15, 72.60/76.00, 73.35/76.85 scanned-no-refs; and 254.90/261.90, 263.25/266.50, 263.75/266.70 ns/pair ref-insert-delete. Reference PHP remains faster (e.g. 12.23 ns/op and 30.34 ns/pair at size 64). This is evidence only; VM2b remains Partial.

The recovered artifacts establish completeness, stable per-workload checks, medians, geometric means, wall time, and peak RSS. They do not by themselves establish compatibility beyond the recorded checks, nor do they prove roadmap delivery thresholds; no independent PHPT/WASI/FPM evidence was present in this recovery directory.

## VM1 follow-up probes

These three direct probes are additional to the earlier 1,508 repository cases
and original six VM1 probes. `array_iterator_cursor_unwind.php` matches pinned
PHP in the cursor and retained candidate; base and roots advance to `c` during
`finally` and then become invalid after `next()`. The matching output includes
`finally:[true,"b",20,["b","c"]]` and
`after-next:[true,"c",30,["b","c"]]`.

The enhanced `typed_property_uninitialized_append.php` matches pinned PHP in
the retained candidate: the append reports `type`, event order is `construct`,
`rhs`, `destruct`, `catch:TypeError`, `finally`, and both reflection
initialization and `isset()` report `false`. Base, cursor, and roots report
`error` and `catch:Error`; their remaining visible state matches. The
`foreach_reference_cache_unwind.php` output is identical across pinned, base,
cursor, roots, and the retained candidate: `unwind`, `held`, `early`, `held`,
`drop owner`, `bool(true)`. These results do not change VM1/VM2 status or add
VM2b metadata.

## N1 isolated launch/worker evidence

Linux N1 acceptance is now measured as two separate, complete five-repetition
runs (baseline and candidate), not paired samples. Both runs use
`axis=env`, sizes 0..16,256 in 128-byte steps, `confirm=true`, the packed
integer mode, one parser iteration, and the exact settings `-n -d
opcache.enable=0 -d opcache.enable_cli=0 -d opcache.jit=disable -d
opcache.jit_buffer_size=0 -d pcre.jit=0`; PHP-Parser is its second warm pass.
The sweep and confirmation calculations are from
`tests/bench/native_launch_sweep.py` (lines 35-82, 85-127, 165-174).

| Linux run | integer ordinary / typical / worst (ns/iter) | integer worst/typical | PHP-Parser ordinary / typical / worst (ms) | parser worst/typical |
|---|---:|---:|---:|---:|
| baseline | 14.8303525 / 14.68785125 / 15.1709775 (size 6656) | 1.033x | 38.745933 / 38.7613705 / 40.653146 (size 1792) | 1.049x |
| candidate | 14.94785 / 14.76550625 / 16.2836875 (size 10240) | 1.103x | 37.977139 / 39.4078745 / 41.987083 (size 11136) | 1.065x |

Each run has 128 raw offset points with five repetitions per point. Ordinary
startup and confirmation points are excluded before calculating the typical
value; they are not removed from the sweep in a way that changes the count of
128 offsets. These are independent runs, so the table is evidence for N1 launch
stability only; it is not N2 or a 5x result.

The baseline and candidate raw JSON checksums are respectively
`cfc4c3f3fd60dd811aa5615dc9def216a18e00cbb7727086f0e459d21f64e092` and
`838ae52db5b764b03bbda6b92a37a38c21464f7ca9cde689b676310fc4dec3b3`.
Both runs report stable cross-binary checksums (`1800000` integer and
`2:83482` PHP-Parser), and both use the same benchmark-script hashes:
PHP-Parser `d9215c28f6e2948e5c0bff6db22871e59017dd43bfd2fc76fcf66463eb82b7b2`
and integer `bb829584f32b96ae166b7b21106079c4f4ebcc32e6521408838ed0afca8cc0ca`.
The PHP binary hash is `d69ad5b25013d6dadd77d9d69c5104bf2d6e9c17c0f54600c2d1c757a1211b90`;
php-rs is `7a6654bcebe3598918835faa9f3b31aa193b3dc439536a63f311e82d4235fa5d`
for baseline and `fc9e24271b6f5c8a7b8c3788f5ac124b9d787ddfc233546e5f42978ecd67e657`
for candidate (`raw.json:config`).

The macOS CLI launch run has 5 fresh-process repetitions over 128-byte points from 0 through 16,256, `axis=env`, with `confirm=true`; it uses `-n -d opcache.enable=0 -d opcache.enable_cli=0 -d opcache.jit=disable -d opcache.jit_buffer_size=0 -d pcre.jit=0`, and the PHP-Parser metric is the second warm pass (`ms`) while integer is `ns/iter` (`tests/bench/native_launch_sweep.py:35-82,85-127,165-174`).

| Launch workload | php-rs ordinary median | php-rs typical / worst (size) | worst/typical | baseline ordinary / typical / worst (size) | checksum |
|---|---:|---:|---:|---:|---|
| integer (`ns/iter`) | 14.635 | 14.6275 / 15.0675 (12544) | 1.030x | 14.885 / 14.7925 / 15.180 (12800) | `1800000` |
| PHP-Parser (`ms`) | 38.217 | 39.5645 / 41.285 (8832) | 1.043x | 37.172 / 39.487 / 41.372 (6272) | `2:83482` |

Checksums are cross-binary and ordinary checksums are stable. The ordinary
and confirmation observations are kept separate from the 128-point typical
calculation.

The separate macOS worker repeat used both arms, five repetitions, and all 128
offsets. Every 1,320 observation per workload returned HTTP 200 with stable
checksums (`2:83482` for PHP-Parser and `1800000` for integer). Per-offset
medians give:

| Workload / arm | ordinary median | typical (128 offset medians) | worst (offset) | worst/typical |
|---|---:|---:|---:|---:|
| PHP-Parser / baseline | 39.301 ms | 38.139 ms | 41.509 (8448) | 1.088x |
| PHP-Parser / php-rs | 38.691 ms | 38.309 ms | 40.275 (7424) | 1.051x |
| integer / baseline | 214.1625 ns/iter | 214.43875 ns/iter | 224.2625 (9984) | 1.046x |
| integer / php-rs | 223.725 ns/iter | 219.225 ns/iter | 229.1375 (13440) | 1.045x |

Worker confirmation medians (ordinary/peak) were PHP-Parser baseline `37.132/37.185` ms at 8448, php-rs `37.174/37.291` ms at 7424; integer baseline `213.7475/213.31` ns/iter at 9984, php-rs `223.7125/217.945` ns/iter at 13440. Worker integer and CLI integer use different execution scales/servers and must not be speed-compared. The old contaminated worker group is excluded. N1 remains prerequisite measurement only: N2 and the 5× target have not passed.

The launch script's worker mode and `--baseline` comparison remain separate from
these two Linux CLI sweeps (`tests/bench/native_launch_sweep.py:93,114-116`).

The latest macOS compile identity remains `57f5068f568138288abbabbbae2281f518718bb1a90a5bee64b3ddeba84af628`; it is not used as Linux evidence. N1 now has Linux measurement evidence, but this does not establish N2 or global roadmap completion.

## G1 counter evidence

The generator profile correctness gate passed for all six synthetic cases and the real Twig 3 entrypoint. Each case was run with `-n`; merged stdout/stderr and exit status matched the pinned PHP reference (status 0). The gate command was:

```sh
python3 tests/bench/generator_profile_check.py --depth 8 --count 64 --iterations 1 --corpora "$PHPRS_CORPORA"
```

For direct counter evidence, `PHPRS_VM_PROFILE=1` was set only on the php-rs debug process. The following table reports `parked_hits`, `parked_misses`, `generator_parent_edges`, and the six miss causes for count 8192. The six causes are ordered `intervening, invalid_leaf, missing_chain, invalid_root, unavailable, absent`; their sum equals `parked_misses` in every row.

| Depth | Case | Hits | Misses | Parent edges | Miss causes (six, in order) |
|---:|---|---:|---:|---:|---|
| 0 | placement before/after none | 7168 | 1024 | 0 | 0,0,0,0,0,1024 |
| 0 | placement before mul-first | 7168 | 1024 | 0 | 0,0,0,0,0,1024 |
| 0 | placement before mul-second | 6144 | 2048 | 0 | 0,0,0,0,0,2048 |
| 0 | swapped read | 8190 | 2 | 3 | 1,0,1,0,0,0 |
| 0 | swapped swap | 0 | 8192 | 8193 | 0,0,8192,0,0,0 |
| 1 | placement before/after none; mul-first | 7168 | 1024 | 1025 | 1024,0,0,0,0,0 |
| 1 | placement before mul-second | 6144 | 2048 | 2049 | 2048,0,0,0,0,0 |
| 1 | swapped read | 8190 | 2 | 6 | 1,0,1,0,0,0 |
| 1 | swapped swap | 0 | 8192 | 16386 | 0,0,8192,0,0,0 |
| 8 | placement before/after none; mul-first | 7168 | 1024 | 8200 | 1024,0,0,0,0,0 |
| 8 | placement before mul-second | 6144 | 2048 | 16392 | 2048,0,0,0,0,0 |
| 8 | swapped read | 8190 | 2 | 27 | 1,0,1,0,0,0 |
| 8 | swapped swap | 0 | 8192 | 73737 | 0,0,8192,0,0,0 |
| 64 | placement before/after none; mul-first | 7168 | 1024 | 65600 | 1024,0,0,0,0,0 |
| 64 | placement before mul-second | 6144 | 2048 | 131136 | 2048,0,0,0,0,0 |
| 64 | swapped read | 8190 | 2 | 195 | 1,0,1,0,0,0 |
| 64 | swapped swap | 0 | 8192 | 532545 | 0,0,8192,0,0,0 |

The real Twig 3 run (`PHPRS_CORPORA="$PHPRS_CORPORA" PHPRS_BENCH_WARM=0`, one iteration) returned status 0 and matching observable check `1403:2fa62547148d`. Its counters were `parked_hits=103`, `parked_misses=445`, `generator_parent_edges=784`, `parked_intervening=156`, `parked_invalid_leaf=0`, `parked_missing_chain=1`, `parked_invalid_root=0`, `parked_unavailable=0`, `parked_absent=288`; the six miss causes sum to 445 and `trace_requests=0`.

The direct reproduction shape (with local paths substituted) is:

```sh
PHPRS_VM_PROFILE=1 target/debug/php-rs -n tests/bench/generator_placement.php <depth> 8192 before none
PHPRS_VM_PROFILE=1 target/debug/php-rs -n tests/bench/generator_placement.php <depth> 8192 after none
PHPRS_VM_PROFILE=1 target/debug/php-rs -n tests/bench/generator_placement.php <depth> 8192 before mul-first
PHPRS_VM_PROFILE=1 target/debug/php-rs -n tests/bench/generator_placement.php <depth> 8192 before mul-second
PHPRS_VM_PROFILE=1 target/debug/php-rs -n tests/bench/generator_swapped_calls.php <depth> 8192 read
PHPRS_VM_PROFILE=1 target/debug/php-rs -n tests/bench/generator_swapped_calls.php <depth> 8192 swap
PHPRS_VM_PROFILE=1 PHPRS_CORPORA="$PHPRS_CORPORA" PHPRS_BENCH_WARM=0 target/debug/php-rs -n tests/bench/frameworks/twig3_render.php 1
```

Profiling-disabled release timing remains unmeasured and requires an independent test; these debug counter runs establish semantics only. G1 therefore remains Partial.

## C1v3 follow-up: mixed subjects and live-CV mutation

The final direct four-binary comparison ran `tests/cases/php_src_lang/branch_subject_order.php`
with `-n` against the pinned reference, recovered baseline, C1v3, and the post-isolation
binary. All four exited with `rc=0`. The mixed subject results were identical everywhere:
`'01'` matched `s01` in both forms; `'1e0'` matched `sci` in `match` and `s01` in
`switch`; `1`, `1.0`, and `true` matched `int`, `float`, and `true` in `match` but
`s01` in `switch`; `NULL` matched `null` in both; and `NAN` matched `other` in
`match` and `true` in `switch`. The exact mutation line is the `match` arm
`$helper($x) => 'helper'` (`branch_subject_order.php:33`), not a `switch` case:
the helper changes `$x` to `2` and returns `12`, so the reference, C1v3, and
post-isolation output is `live-cv=array ( 0 => 'two', 1 => 2, 2 => 1, )`, while
the recovered baseline is `live-cv=array ( 0 => 'one', 1 => 2, 2 => 1, )`.
`fixed-return` is `array ( 0 => 'one', 1 => 2, )` and `case-order` is
`array ( 0 => 'b', 1 => array ( 0 => 'a', 1 => 'b', ), )` in all four binaries.

## VM follow-up

### Comparisons and scope

The original target remains 20% of the elapsed time of `fbcd8aea` on the
nine unchanged applications. Use equal weights and the geometric mean of
the nine elapsed-time ratios. Keep cold and warm runs separate. A local
5× result earns no credit against a different workload.

The isolated cursor and root builds above each use `1784e47d` as their
control. For the subsequent cursor initialization correction, compare
the retained release `57f5068f568138288abbabbbae2281f518718bb1a90a5bee64b3ddeba84af628`
with `d2824098a5625646e9a727014d7a95c7d648b5cdaacf15f0c34363508717f794`.
Only `crates/php-engine/src/builtins/spl_array.rs` changed among the
tracked crate sources in the retained build manifest. The latter pair
already includes the original cursor repair, root tracking and other
prototypes. Its delta measures the initialization correction alone.

All direct checks use PHP 8.5.14-dev at `50207d1f5ad` with `-n` and compare
merged output and status. The PHP CLI SHA-256 is
`71f029b2319cd1952c02c9eeeea73619813a692490b2b6243eedb56e74b49b6f`.
Timing uses the release CLIs, identical INI switches with OPcache, JIT
and PCRE JIT off, one discarded warmup and nine measured trials per arm.
The supplemental runner rotates the three binaries and fails on nonzero
status, extra diagnostics, differing checksums or differing final state.
For the retained/corrected pair the standard runner alternated order and
checked both passes when warm. For the new global runs it rotates all three
positions and records checksums, binary hashes, exit status and stderr.

### VM1 regression capture

The six original files are `oop/typed_property_uninitialized_append.php`,
`oop/declared_property_append_guards.php`, `spl/array_iterator_cursor_observers.php`,
`spl/array_iterator_holes.php`, `spl/array_iterator_cursor_after_end.php`
and `spl/spl_object_storage_cursor_regression.php` under `tests/cases/`.
All six exit 0 on all arms. Base and roots match two, cursor matches four
and both retained and corrected builds match all six. Additional probes
are counted separately.

* `oop/typed_property_append_matrix.php` covers ten types, append and
  indexed writes, uninitialized and unset properties, and explicit null
  where allowed. Base differs in 20 of 44 rows. Both retained and corrected
  builds match 44/44 including exception class, message, file, line,
  reflection initialization, isset and visible properties.
* The temporary RHS probe prints `Cannot auto-initialize an array inside
  property TypedAppendRegression::$value of type int` at the assignment
  line. Events are construct, RHS, destruct, catch TypeError, finally.
  The property remains uninitialized. The cursor unwind probe destroys
  `a` before finally, observes `b` in finally and catch, and advances to
  `c`. It also compares the RuntimeException message, file and line.
* `spl/array_iterator_cursor_matrix.php` exercises the two key types,
  an intact array and five deletion positions, each under five operations.
  Base differs on six reference updates, all twelve previous-entry
  deletions and all twelve seek/delete cases. Plain reads and current
  deletions agree. The isolated cursor, retained and corrected builds
  match all 60 rows, including the unchanged input array.
* `spl/array_iterator_cursor_initialization.php` distinguishes an untouched
  iterator from one at bucket zero. With two leading holes, first access
  saves physical position two. After sorting, PHP reads key 4 and value
  14. After exchange it reads key 2 and value 32. An ordinary read after
  deletion skips holes without moving the stored position. Rewind saves
  the first live bucket again. The retained release differs in 13 of 32
  rows and the corrected release matches all 32. This covers both foreach
  modes, public observers, seek, insertion and deletion at positions 0 and 1.

### VM2a traversal and Laravel

The supplemental Laravel 13.45.0 input calls the installed Collection's
`filter(fn($v) => $v !== 4)->sum()` without reindexing. Each cell gives
milliseconds per call. The two pairs use three and five calls per trial,
respectively. The last row's expected result is 134225916.

| Items | Base | Cursor only | PHP | Retained | Corrected | PHP |
|---:|---:|---:|---:|---:|---:|---:|
| 2,048 | 1.776 | 0.685 | 0.149 | 0.474 | 0.477 | 0.150 |
| 8,192 | 20.581 | 2.713 | 0.597 | 1.882 | 1.892 | 0.592 |
| 16,384 | 78.129 | 5.468 | 1.180 | 3.754 | 3.781 | 1.167 |

The isolated repair is 14.29× faster at 16,384, below the 15.40 ms
budget. The initialization fix adds 0.027 ms versus the retained release
at that size. Its purpose is correct observable state. Median absolute
deviations there were 0.555 / 0.016 ms and 0.026 / 0.020 ms for the two
php-rs pairs. The standard Collections workload is separate.

Full walks cover 48 inputs, 12 traversals per trial, 432 measured samples
per binary. The table gives retained / corrected ns per visited element.
The denominator excludes the deleted bucket. At 8,192 and 16,384 the
ratios of total traversal time range from 1.935 to 2.020 across the five
hole positions and both dense controls.

| Slots | Dense int | First int missing | Dense string | First string missing |
|---:|---:|---:|---:|---:|
| 1,024 | 53.1 / 55.3 | 55.7 / 56.4 | 58.3 / 59.5 | 62.9 / 63.9 |
| 4,096 | 44.9 / 45.9 | 47.0 / 47.2 | 49.1 / 49.5 | 53.7 / 54.2 |
| 8,192 | 44.1 / 44.4 | 45.3 / 45.7 | 47.0 / 47.3 | 51.7 / 52.4 |
| 16,384 | 42.4 / 43.5 | 44.2 / 44.3 | 46.4 / 47.0 | 51.3 / 52.7 |

### VM2b repeated exits

The earlier `same-array` measurement included the initial negative scan.
The new `steady` cases prime the same array once outside the timer, then
perform 3,000 early exits. Cold construction, writes, references and the
first scan remain covered by the earlier controls. Each cell is the
median in ns per exit for base / roots / PHP.

| Items | break | return |
|---:|---:|---:|
| 1,000 | 543.0 / 21.0 / 6.4 | 599.3 / 74.0 / 17.2 |
| 10,000 | 5,164.7 / 21.0 / 6.4 | 5,251.7 / 74.3 / 17.2 |
| 100,000 | 50,584.0 / 21.0 / 6.4 | 50,752.3 / 74.7 / 17.2 |

On a first hit, Laravel `Str::startsWith` took 354.3 / 343.3 / 53.5 ns
at 8 candidates and 34,228.0 / 345.3 / 54.3 ns at 65,536. WordPress
7.1.4 `WP_Hook::has_filters` took 145.9 / 141.4 / 31.5 ns at 8 populated
priorities and 4,524.6 / 141.5 / 30.8 ns at 8,192. These are installed
framework methods with synthetic inputs and a common invocation wrapper.
The negative scan is cached in a bit of the existing flags byte. Exclusive
inline storage clears it on mutable borrow and on escape. Escaped storage
does not cache it. See the [separate write and memory measurements](#vm2b-root-cost-isolated-acceptance).

### Reproduction

Set `PHPRS_CORPORA` to the prepared corpus root including Laravel's
Composer autoloader, and set `BASE`, `CURSOR`, `ROOTS`, `BEFORE` and
`AFTER` to the saved releases identified above. Run from the workspace
root. Each comparison needs its own output file.

```sh
out=$(mktemp -d)
probe=tests/bench/spl_cursor_early_exit.py
PHP_RS="$CURSOR" python3 -I "$probe" --baseline "$BASE" -r 9 --suite filter-sum --sizes 2048,8192,16384 --rounds 3 --trials "$out/filter-old.jsonl"
PHP_RS="$AFTER" python3 -I "$probe" --baseline "$BEFORE" -r 9 --suite filter-sum --sizes 2048,8192,16384 --rounds 5 --trials "$out/filter-new.jsonl"
PHP_RS="$AFTER" python3 -I "$probe" --baseline "$BEFORE" -r 9 --suite cursor --sizes 1024,4096,8192,16384 --rounds 12 --trials "$out/cursor.jsonl"
PHP_RS="$ROOTS" python3 -I "$probe" --baseline "$BASE" -r 9 --suite steady --sizes 1000,10000,100000 --rounds 3000 --trials "$out/steady.jsonl"
PHP_RS="$ROOTS" python3 -I "$probe" --baseline "$BASE" -r 9 --suite starts-with --sizes 8,65536 --rounds 3000 --trials "$out/starts.jsonl"
PHP_RS="$ROOTS" python3 -I "$probe" --baseline "$BASE" -r 9 --suite has-filters --sizes 8,8192 --rounds 8000 --trials "$out/hook.jsonl"
PHP_RS="$AFTER" python3 -I tests/bench/frameworks.py --interpreter-only -r 9 --baseline "$BEFORE" --trials "$out/cold.json"
PHP_RS="$AFTER" python3 -I tests/bench/frameworks.py --interpreter-only --warm -r 9 --baseline "$BEFORE" --trials "$out/warm.json"
python3 -I tests/bench/framework_pairs.py "$out/cold.json" "$out/warm.json"
```

### VM verification

The nine unchanged applications below were run against the release
immediately before the cursor initialization fix. The columns give loop
medians in milliseconds, candidate MAD in milliseconds and median peak RSS
in MiB. Every workload checksum matched the reference. Across the nine
applications the loop GM changed by −0.081% cold and −0.078% warm. Median
wall time changed by +0.015% and −0.330%, and median RSS by +0.186% and
+0.106%. These deltas are too small to establish a general gain.

| Application | Cold before / after | Warm before / after | Warm MAD | Warm RSS before / after |
|---|---:|---:|---:|---:|
| CommonMark | 143.804 / 143.890 | 129.304 / 128.970 | 0.338 | 38.28 / 38.28 |
| Doctrine DBAL | 30.011 / 30.159 | 26.740 / 26.900 | 0.102 | 33.64 / 33.77 |
| Laravel Collections | 32.155 / 32.133 | 27.437 / 27.194 | 0.172 | 29.83 / 29.92 |
| PHP-Parser | 87.262 / 86.915 | 76.041 / 75.755 | 0.383 | 58.78 / 58.84 |
| Symfony expressions | 47.282 / 47.143 | 31.657 / 31.626 | 0.158 | 40.05 / 39.94 |
| Symfony routing | 36.077 / 35.926 | 27.467 / 27.418 | 0.066 | 32.50 / 32.59 |
| Symfony YAML | 283.987 / 284.588 | 286.585 / 286.871 | 2.216 | 31.05 / 31.02 |
| Twig | 79.075 / 79.457 | 80.060 / 80.483 | 0.420 | 36.05 / 36.33 |
| WordPress | 71.333 / 70.767 | 72.353 / 72.262 | 0.474 | 37.45 / 37.19 |

The release build, formatting and all three workspace Clippy configurations
passed. The optimized engine suite passed 436 tests. The focused repository
run passed 79 tests before the 60-row matrix was added as a separate case.
The subsequent full `tests/run.sh` run passed 1,515 cases, failed zero
and skipped 49. The later prefix fallback probe ran in the separate
77-case comparison on both releases. The WASI release build passed with SDK 27.0 and
`RUSTFLAGS=-Dwarnings`.
Warm HTTP returned 803 byte-identical responses and the FPM cache check
returned 42 with clean shutdown.

| Pinned upstream suite | Passed | Failed | Skipped | Stale | Observed differences |
|---|---:|---:|---:|---:|---|
| ext/spl | 796 | 3 | 2 | 0 | DirectoryIterator inode, bug65328 UID, SplObjectStorage gh14639 allocation size |
| Zend GC | 73 | 2 | 1 | 0 | gc_037 and gc_045 timing fields |
| Zend fibers | 116 | 4 | 0 | 0 | Three OOM allocation sizes and signal-async PID |

In a separate reproduction of each failure, the pinned PHP, retained and
corrected CLIs ran the same FILE body with the runner's default INI and
test overrides. All 27 outputs satisfied their PHPT EXPECTF and the three
statuses agreed per test. The four OOM tests and signal-async exited 255,
the other four exited 0. In the repeated run, comparing all lines after
accounting for inode, UID, PID, GC clocks and requested allocation bytes
found no additional differences. The original nine strict failures remain
in the table. The isolated cursor's earlier concurrent deletion discrepancy
belongs to that earlier build and is recorded separately above.

### Global comparison with the original release

The global baseline is `fbcd8aea` and the corrected build is `d2824098`.
These results include all intervening changes. The standard workload files
are unchanged. Each phase has nine fresh trials per program after a discarded
warmup. Each binary runs first, second and third three times per workload.
All 810 launches across the three series returned zero, emitted no stderr
and matched the reference checksum, including warmups. The warm repeat
is a separate invocation. Wall time includes the entire process and both
loops in warm mode.

Recompute the three series with
`python3 -I tests/bench/framework_pairs.py --strict "$out"/global-*.json`.
This checks binary fingerprint format, standard script names and default
loop counts, balanced rotation, presence of status and stderr, matching
checksums and timing pass counts. The runner hashes each binary before
and after the run. Historical files without those fields can only be
recomputed in the default mode. The strict check rejected ten malformed
trial variants, including one with the stderr field removed. It also
rejected a loop override, an extra OPcache arm and a missing baseline.

| Series | Loop GM change | Speedup | php-rs / PHP | Median wall change | Median RSS change |
|---|---:|---:|---:|---:|---:|
| Cold | -3.496% | 1.036× | 3.523× | -0.739% | -0.173% |
| Warm 1 | -4.392% | 1.046× | 3.764× | -0.922% | -0.130% |
| Warm 2 | -3.815% | 1.040× | 3.769× | -0.699% | -0.192% |

Each pair is original / corrected median loop time in ms. The final
column gives the corrected build's MAD for the two warm series.

| Workload | Cold | Warm 1 | Warm 2 | Warm MAD 1 / 2 |
|---|---:|---:|---:|---:|
| CommonMark | 141.851 / 142.895 | 133.265 / 132.673 | 127.906 / 129.080 | 3.383 / 0.993 |
| Doctrine DBAL | 30.329 / 30.067 | 27.310 / 26.929 | 27.283 / 27.035 | 0.275 / 0.271 |
| Laravel Collections | 39.448 / 32.082 | 34.762 / 27.689 | 34.321 / 27.367 | 0.311 / 0.071 |
| PHP-Parser | 86.862 / 87.341 | 80.374 / 80.812 | 75.397 / 75.366 | 1.501 / 0.523 |
| Symfony expressions | 47.501 / 47.403 | 33.140 / 32.661 | 32.518 / 31.687 | 0.109 / 0.138 |
| Symfony routing | 35.922 / 35.767 | 28.985 / 28.173 | 27.370 / 27.385 | 0.828 / 0.096 |
| Symfony YAML | 289.603 / 280.069 | 290.444 / 281.314 | 286.638 / 278.337 | 2.972 / 1.121 |
| Twig | 80.940 / 79.880 | 79.740 / 78.390 | 80.151 / 78.710 | 0.311 / 0.687 |
| WordPress | 76.128 / 71.360 | 75.915 / 70.664 | 75.821 / 72.098 | 0.481 / 0.157 |

**The 5× gate fails.** The two warm runs consume 95.61% and 96.19%
of original time. The required maximum is 20%. Laravel improves by
20.35% and 20.26%. CommonMark, PHP-Parser and Symfony routing change
direction between series. Twig improves by 1.69% and 1.80%, below 3%
even before isolating generator changes. No row reaches 5×. Repeat the
framework commands above with the original binary as the baseline and
save each series to a different file.

### N1 follow-up on the corrected macOS release

The Apple Silicon CLI sweep compares the retained release `57f5068f`,
the cursor correction `d2824098` and pinned PHP. Five repetitions cover
each of 128 shuffled environment padding sizes, 0 through 16,256 bytes
in steps of 128. Typical is the median of the 128 offset medians.
The separate group then called ordinary used an empty `ZZPAD`. See
the [driver correction](#native-placement-recheck). All 3,975 launches
returned zero with a single checksum per workload and identical stderr
hashes. The table uses ns per iteration for integer reads and ms for
PHP-Parser. Padding is in bytes.

| Probe | Build | Empty ZZPAD | Typical | Worst | Padding | Repeat at peak | Worst / typical |
|---|---|---:|---:|---:|---:|---:|---:|
| Integer | Retained | 14.553 | 14.555 | 14.877 | 2816 | 14.495 | 1.022 |
| Integer | Corrected | 14.602 | 14.520 | 14.777 | 3584 | 14.500 | 1.018 |
| Integer | PHP | 5.293 | 5.313 | 5.393 | 9600 | 5.338 | 1.015 |
| PHP-Parser | Retained | 38.981 | 39.129 | 46.140 | 2176 | 45.888 | 1.179 |
| PHP-Parser | Corrected | 38.690 | 38.671 | 44.937 | 2176 | 45.396 | 1.162 |
| PHP-Parser | PHP | 10.855 | 10.793 | 11.151 | 3200 | 10.848 | 1.033 |

At 95% of the worst median, both php-rs builds have a single high
PHP-Parser sample at 2,176 bytes (observed width 0 at 128-byte
resolution). All 128 integer offsets fall inside the band (width
16,256). PHP-Parser still exceeds the strict 1.05 limit. Integer time
with empty padding also rose 0.34% on this shared host. This measurement
cannot establish N2. The three separate lowerings, assembly review and
matched Linux and worker reruns remain open.

```sh
PHP_RS="$AFTER" python3 -I tests/bench/native_launch_sweep.py --baseline "$BEFORE" --reps 5 --confirm --raw "$out/launch.json"
python3 -I tests/bench/native_launch_sweep.py --summarize "$out/launch.json"
```

### VM3a single surplus scalar

The implementation in the working tree can put one surplus positional
scalar after the last local slot of a fused call. The independent release
control `c3f24299d1443839366beb946aabb490099990f4534152ac20a650e6740e5c36`
removes only `has_extra_scalar` and the `nargs == num_params + 1` branch of
`fused_arguments` in `vm/calls_fast.rs`. This forces the ordinary path
for that shape on both dynamic and direct calls. The candidate is the
same `d2824098` used above. Both builds retain ordinary argument storage,
exact-arity fusion and the other pending optimizations.

Each arm passed 77 differential cases in `tests/cases/functions` and
`tests/cases/arrays/callback_frame_lifetime.php` with no skips.
`functions/fused_scalar_tail.php` checks that locals and temporaries
cannot overwrite surplus arguments. It compares the visible arguments
and backtrace on calls with null, booleans, integers, floats, strings
and arrays. It alternates eligible and ineligible calls at the same
site, then exercises reference, named and unpacked arguments, an
undefined argument, error-handler reentry, throw and finally.

The call controls used 150,000 iterations, one discarded process per
binary and nine timed processes in rotating order. Values are median
ns per iteration with MAD. The ordinary extra argument is a literal 7
despite the historical `ordinary_extra_cv` label.

| Call shape | Disabled | Enabled | Change | PHP |
|---|---:|---:|---:|---:|
| Closure, surplus CV | 201.0 ± 0.6 | 122.7 ± 0.9 | -38.95% | 38.8 |
| Function, surplus literal | 150.4 ± 0.7 | 98.8 ± 0.8 | -34.35% | 27.3 |
| Closure, exact | 113.6 ± 0.7 | 113.8 ± 0.8 | +0.13% | 31.4 |
| Function, exact | 98.0 ± 0.6 | 98.8 ± 1.5 | +0.91% | 26.2 |

The two exact-arity controls show small increases on the shared host.
The following commands use the separately built control CLI and FPM
paths in `NO_TAIL` and `FPM_OFF`. Set `FPM_ON` to the candidate FPM.

```sh
for arm in "$NO_TAIL" "$AFTER"; do
  PHP_RS="$arm" tests/run.sh tests/cases/functions tests/cases/arrays/callback_frame_lifetime.php
done
python3 -I tests/bench/interpreter_guards.py --calls-only --loops 150000 -r 9 --baseline "$NO_TAIL" --candidate "$AFTER"
PHP_RS="$AFTER" python3 -I tests/bench/frameworks.py --interpreter-only -r 9 --baseline "$NO_TAIL" --trials "$out/args-cold.json"
PHP_RS="$AFTER" python3 -I tests/bench/frameworks.py --interpreter-only --warm -r 9 --baseline "$NO_TAIL" --trials "$out/args-warm.json"
python3 -I tests/bench/framework_pairs.py --strict "$out"/args-*.json
for fixture in request laravel_request; do
  python3 -I tests/bench/fpm.py --baseline "$FPM_OFF" --candidate "$FPM_ON" --pairs 4 --workers 4 --clients 4 --requests 1000 --script "tests/bench/fpm_$fixture.php" > "$out/fpm-$fixture.jsonl"
done
```

#### Unmodified framework comparison

The three series cover 810 launches including warmups. The cold loop
geometric mean fell 0.902%. The two independent warm means fell 1.418%
and 1.134%. Median per-workload process wall changes were +0.041%,
−0.083% and −0.310% and peak RSS changes were +0.144%, +0.211% and
+0.082%. Each cell below shows median loop ms with the branch disabled
and enabled. The last column gives enabled warm MAD in ms.

| Program | Cold | Warm 1 | Warm 2 | Warm MAD 1 / 2 |
|---|---:|---:|---:|---:|
| CommonMark | 143.249 / 143.576 | 129.262 / 129.032 | 128.742 / 128.964 | 0.340 / 0.552 |
| Doctrine DBAL | 30.265 / 30.169 | 26.891 / 26.999 | 26.929 / 26.814 | 0.227 / 0.105 |
| Laravel Collections | 34.481 / 32.198 | 29.704 / 27.328 | 29.645 / 27.270 | 0.080 / 0.067 |
| PHP-Parser | 86.675 / 86.667 | 78.720 / 77.365 | 77.343 / 77.492 | 1.123 / 0.510 |
| Symfony expressions | 47.682 / 47.409 | 31.780 / 31.735 | 31.757 / 31.973 | 0.102 / 0.218 |
| Symfony routing | 36.025 / 35.921 | 27.235 / 27.026 | 27.489 / 27.375 | 0.105 / 0.069 |
| Symfony YAML | 283.314 / 283.486 | 276.495 / 277.285 | 278.378 / 277.607 | 4.479 / 1.348 |
| Twig | 79.590 / 79.535 | 80.123 / 80.190 | 78.385 / 77.725 | 0.503 / 0.513 |
| WordPress | 71.240 / 71.003 | 72.028 / 70.276 | 70.831 / 70.134 | 0.753 / 0.202 |

Laravel Collections improved 6.62% cold and 8.00% and 8.01% warm.
The two warm times still exceed the VM investigation's 6.910 ms budget.
These isolated results overlap the global comparison. Adding their
percentages to the global changes would count the same work twice.

#### Separate execution and allocation counts

An isolated diagnostic copy of the candidate added counters under
`php-engine/vm-profile`. Both arms used the same debug executable. The
disabled arm returned a miss immediately after the surplus argument
guards passed. No diagnostic build contributed timing samples. The
pinned CLI and both diagnostic modes agreed on checksums or exact case
output and returned zero for all 13 inputs. The local evidence bundle
includes the diagnostic patch, launch script and per-site counts.

| Input | Eligible sites | Executions passing argument guards | Enabled fused calls | Non-scalar or unsupported tail | Backtrace requests |
|---|---:|---:|---:|---:|---:|
| Scalar-tail regression | 5 | 18 | 18 | 8 | 30 |
| Call controls, 1,000 plus warmup | 2 | 2,094 | 2,094 | 0 | 0 |
| Laravel, 1 batch | 2 | 288 | 288 | 0 | 0 |
| Laravel, 3 batches | 2 | 864 | 864 | 0 | 0 |
| Laravel, standard 100 batches | 2 | 28,736 | 28,736 | 0 | 0 |
| CommonMark | 0 | 0 | 0 | 9 | 5 |
| Other seven framework programs | 0 | 0 | 0 | 0 | 0 |

Sites use the caller file, start line and instruction offset. In the
standard Laravel chain, `Collection::groupBy` accounted for 14,336 calls
and the `EnumeratesValues::sum` callback for 14,400. All 28,736 used
stack-backed slots. Frame counts stayed at 170,099 in both modes.
The other eight workloads had no hits. Their timing differences cannot
be attributed to executing this fast path.

The counters cover the single-surplus branch of `fused_arguments` only.
No capacity or prefix guard failures occurred there in these inputs.
Earlier exclusions such as cache misses, non-adjacent sends and timer
checks are outside the denominator. The observed count falls 64 short
of extrapolating 288 calls over 100 batches. The missing executions
cannot be assigned to a specific earlier guard from this probe.

In the same 100-batch process, allocations in `KernelVec::grow_for`
fell from 97,162 to 83,205. The `KernelVec<Zval>` subset rose from 4,079
to 4,443. The counter records a new backing block, excluding in-place
capacity changes and VM stack reservations. It covers the entire process,
including initialization, and cannot establish total allocator traffic
or bytes saved. The guard-failure, interrupt, memory-limit and combined
VM3 experiments remain open.

A further probe in `functions/fused_scalar_prefix.php` changes the first
argument at a single call site from an ordinary value to a reference,
then an undefined variable and back to an ordinary value. It recorded
two prefix rejections, three successful calls including error-handler
reentry and five trace requests. Both releases and the diagnostic build
matched the pinned CLI byte for byte with exit status zero.

#### Fixed-concurrency FPM verification

Two independent series each used four alternating pairs of fresh
php-rs servers, four workers and four clients per server. Each server
received a first request, 40 warmups and 1,000 measured requests. All
33,312 responses passed the status and reference-body checks. The catalog
is the existing static reset control. The second fixture runs one batch
of the unchanged Laravel Collections chain and returns its checksum
`11880`. Its FastCGI time covers the whole request including autoloading.
It does not measure a complete routed Laravel application.

The disabled FPM is `7aa6ca9d` and the enabled FPM is `fb749489`. Each
row is the median of four server results. Startup includes the first
response. Times are ms, throughput is requests per second and RSS is
the post-run process sum in KiB.

| Fixture and series | Branch | Startup | First | p50 | p95 | p99 | Requests/s | RSS |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| Catalog 1 | Off | 26.195 | 2.153 | 0.313 | 0.424 | 0.488 | 11700 | 33712 |
| Catalog 1 | On | 26.012 | 2.150 | 0.326 | 0.448 | 0.524 | 11218 | 33752 |
| Catalog 2 | Off | 26.232 | 2.165 | 0.311 | 0.407 | 0.455 | 11779 | 33832 |
| Catalog 2 | On | 25.983 | 2.162 | 0.313 | 0.411 | 0.475 | 11761 | 33568 |
| Laravel Collections 1 | Off | 48.257 | 13.421 | 1.634 | 2.572 | 3.930 | 2415 | 47944 |
| Laravel Collections 1 | On | 43.399 | 9.649 | 1.451 | 2.513 | 5.069 | 2573 | 47936 |
| Laravel Collections 2 | Off | 32.339 | 8.350 | 0.617 | 0.700 | 0.756 | 6186 | 48184 |
| Laravel Collections 2 | On | 32.071 | 8.355 | 0.597 | 0.679 | 0.739 | 6399 | 47912 |

Laravel p99 worsened in the first series and improved in the repeat.
Catalog p99 increased in both. Throughput changed substantially between
series on this shared host, where another release build was active
during part of testing. No stable tail-latency gain is established.
VM3a remains partial. Repeat the matrix and server checks after testing
the remaining frame, write and transfer variants independently and in
combination.

## VM3 controlled releases

This round used a new snapshot of the working tree based on `e93fdc42`.
It includes changes to the VM, compiler, arrays and compiled cache made
since the earlier `d2824098` run. No timing ratio below uses a sample
from that earlier series. All four experimental builds use the same
source snapshot, Cargo.lock, release settings and default features.
Only the controls in the table vary. They were built in a separate
directory so the broader existing prototypes remain available for
comparison.

| Build | VM3a, surplus scalar | VM3b, scalar append | VM3c, immediate local | CLI SHA-256 prefix |
|---|---|---|---|---|
| `none` | off | off | off | aab5834e |
| `frame` | on | off | off | 0396d6af |
| `plain` | on | off | on | e8acfe32 |
| `scalar` | on | on | on | 4655a76d |

* **VM3a** compares `none` with `frame`. Remove the single surplus
  argument branch in `fused_arguments` and its `has_extra_scalar` helper
  for the control. Exact-arity calls keep their usual behavior.
* **VM3b** compares `plain` with `scalar`. Disable the second reserved
  append after ordinary path resolution in `op_assign_dim` in all four
  builds. At `try_property_path`, the control falls back for every
  unkeyed append. The candidate tries the direct path only for an
  unused result, a defined integer, float, bool or string and no pending
  interrupt. Keep the receiver, scope, slot, visibility and property
  checks, exclusive array ownership and reserved packed capacity. Only
  the successful push invokes the closure that takes a temporary.
  The ordinary handler still owns growth, references and all uncertain
  cases. Keyed overwrites are unchanged.
* **VM3c** compares `frame` with `plain`. The only difference is the
  `immediate_assignment` branch of `deliver_return`. A plain user return
  into an empty temporary may write directly to a local if the next
  instruction is its unused-result assignment and the old destination
  can be safely released. Other temporary stores, forwarding through
  another return and positional sends stay enabled in all four builds.

These are conditional A/B comparisons. They do not measure all interactions.
Compare `none` with `scalar` directly for the combined effect. Compare the
original `fbcd8aea` with `scalar` independently for the global target.
The latter includes other changes in the snapshot. Keep the nine original
programs and default iterations for every series. Each comparison has a
cold run and two independently launched warm runs. Each run discards one
warmup then rotates the three interpreters for nine measured trials per
program. The supplemental inputs below have no weight in the global mix.

### VM3b append controls

Each trial traverses 131,072 integers in batches of 512 or 8,192.
The loop replaces its destination every round. Outside the timer, the
probe compares complete arrays, including key order and serialized
contents, then checks the digest against pinned PHP. The traversal-only
case checks the final value. The grouping control runs 128 batches of
144 filtered Laravel orders with the original keys, and checks all
three groups in insertion order. All 390 child processes across the 13
controls matched PHP with zero exits and empty stderr.

| Case | Size | Disabled ns/item | Scalar ns/item | PHP ns/item | Time change |
|---|---:|---:|---:|---:|---:|
| traverse | 512 | 6.23 ± 0.08 | 6.19 ± 0.10 | 1.68 | -0.61% |
| local | 512 | 13.57 ± 0.19 | 12.99 ± 0.06 | 4.64 | -4.27% |
| nested | 512 | 156.62 ± 0.77 | 155.27 ± 0.88 | 9.82 | -0.87% |
| declared | 512 | 149.60 ± 1.07 | 25.44 ± 0.47 | 9.77 | -82.99% |
| implicit | 512 | 175.23 ± 0.81 | 25.62 ± 0.30 | 9.93 | -85.38% |
| collection | 512 | 245.96 ± 1.50 | 84.47 ± 0.27 | 22.85 | -65.66% |
| traverse | 8192 | 6.40 ± 0.11 | 6.26 ± 0.04 | 1.73 | -2.26% |
| local | 8192 | 12.97 ± 0.24 | 12.36 ± 0.13 | 4.47 | -4.71% |
| nested | 8192 | 156.01 ± 0.50 | 153.88 ± 0.64 | 9.52 | -1.36% |
| declared | 8192 | 149.25 ± 0.77 | 23.04 ± 0.34 | 9.49 | -84.56% |
| implicit | 8192 | 175.65 ± 1.59 | 22.42 ± 0.18 | 9.39 | -87.24% |
| collection | 8192 | 244.61 ± 0.64 | 81.10 ± 0.20 | 22.71 | -66.85% |

Medians and MAD are per element. At 8,192 items the direct and implicit
property loops were 6.48× and 7.83× faster respectively. Collection
`offsetSet` on integers improved 3.02×. The original `groupBy('tier')`
control took 158.109 / 157.141 µs per batch with the shortcut off / on
and 35.994 µs in PHP. Its 0.61% change falls within the scale of
variation on unrelated controls. In particular the local append loop,
which never uses the property shortcut, changed by 4.71%. Do not
attribute that movement or the full grouping result to the new guard.
An order row is an array and cannot pass a scalar-only check.

### VM3 compatibility probes

The focused comparison includes the existing typed-property, frame
retirement, argument, callback and memory cases. These new probes also
run against pinned PHP with `-n`, comparing merged output and exit status.

* `oop/declared_append_transitions.php` reuses call sites across property
  and capacity transitions. It covers array copies, reference aliases,
  mixed keys, trailing deletion, exhausted integer keys, by-reference
  hooks and magic access, lazy initialization, readonly and private setters.
  A warning handler replaces the target and appends to it. The result
  stays `[20,21]`. Suspension, replacement, resumption and a used-result
  assignment leave `[22,23,24]`.
* `functions/return_local_transitions.php` checks a shared array, a
  destructor that throws, a callee exception, an alias and a chained
  assignment. The throwing destructor observes the caller and the
  assignment to the local remains visible in finally.
* `functions/fused_scalar_interrupt.php` delivers a signal inside a
  callback and reenters the callback from the signal handler. The nested
  frame reports the extra value 12 and the interrupted frame retains 11.
* `memory/fused_scalar_limit.php` and `memory/declared_append_limit.php`
  impose an 8 MiB request limit. Both compare the fatal error, line,
  call trace and exit code 255. The previous VM3a pair also agreed on
  the signal and both limit probes.

The first focused pass ran 21 cases per build with no failures or skips.
Every build returned 818 byte-identical HTTP responses and 81
byte-identical FPM responses with clean shutdown. The cache suites
include the new property and local transition probes.

### VM3 reproduction

The local evidence directory contains `workspace.sha256` for the input
source, normalized patches, raw measurements and `SHA256SUMS`. In a
disposable copy matching the input manifest, apply `candidate.patch`
for the scalar release. To reproduce the other builds, add
`disable-append.patch` for plain, then `disable-transfer.patch` for
frame, then `disable-tail.patch` for none. At each step save the CLI
and FPM from `cargo build --release --locked -p php-cli --bin php-rs --bin php-fpm`.
Use the separate `diagnostics.patch` on a copy of the scalar source for
counters only. Set `out` to a fresh output directory, `bin` to the
saved executables and `PHPRS_CORPORA` to the installed corpus root.
The global comparator is the original CLI identified above.

```sh
PHP_RS="$bin/scalar" python3 -I tests/bench/declared_append_matrix.py \
  --baseline "$bin/plain" --trials "$out/append-matrix.json" -r 9
compare_vm3() {
    for phase in cold warm repeat; do
        warm_flag=
        if [ "$phase" != cold ]; then warm_flag=--warm; fi
        PHP_RS="$bin/$3" python3 -I tests/bench/frameworks.py \
            --interpreter-only -r 9 --baseline "$bin/$2" $warm_flag \
            --trials "$out/$1-$phase.json" || return 1
    done
}
compare_vm3 vm3a none frame
compare_vm3 vm3b plain scalar
compare_vm3 vm3c frame plain
compare_vm3 combined none scalar
compare_vm3 global original scalar
python3 -I tests/bench/vm3_results.py "$out"
```

The audit uses the same executable digest for every occurrence of an
arm. It checks that flags, scripts, corpus path and checksums match
across series. It exits 2 on malformed evidence, 1 for a missed time
budget and 0 only when all three original-baseline series use at most
20% of original time. A timing pass alone is insufficient for delivery.

### VM3 release comparisons

Each cell gives the geometric mean loop time change, the median change
in process wall time and the median change in peak RSS respectively.
A positive time change is slower. The nine programs have equal weight.
The 15 series included 4,050 successful CLI launches across the three
interpreters, counting warmups. All reference checksums matched and all
stderr streams were empty.

| Comparison | Cold, loop / wall / RSS | Warm 1 | Warm 2 |
|---|---:|---:|---:|
| vm3a | -0.600% / +0.291% / -0.082% | -1.027% / +0.093% / -0.173% | -0.806% / -0.079% / -0.162% |
| vm3b | -0.487% / -0.128% / +0.289% | -0.629% / -0.453% / +0.253% | -1.022% / -0.698% / +0.196% |
| vm3c | +0.160% / -0.026% / +0.139% | +0.260% / -0.078% / +0.079% | +0.076% / +0.088% / +0.093% |
| combined | -1.203% / -0.556% / +0.355% | -1.708% / -0.307% / +0.266% | -1.348% / -0.465% / -0.043% |
| global | -4.432% / -0.392% / -0.043% | -5.698% / -1.100% / +0.160% | -5.328% / -0.804% / +0.080% |

The next table gives the two warm loop changes for each comparison,
relative to the control in the same series. Small changes on this shared
host are provisional. In particular, the VM3c change was slightly slower
in all three series. The transfer shortcut has no demonstrated overall
speed benefit.

| Program | VM3a | VM3b | VM3c | Combined | Global |
|---|---:|---:|---:|---:|---:|
| CommonMark | +0.45% / +0.91% | -0.33% / -0.78% | +0.54% / +0.66% | -0.94% / -0.67% | -1.14% / -0.44% |
| Doctrine DBAL | +0.51% / +0.34% | -1.22% / -2.14% | +0.13% / -0.09% | -0.97% / -1.25% | -1.37% / -0.93% |
| Laravel Collections | -7.75% / -7.82% | +0.02% / -0.30% | +0.29% / -0.47% | -7.71% / -8.12% | -13.90% / -12.81% |
| PHP-Parser | -0.45% / -0.10% | -0.75% / -0.75% | -0.31% / -0.02% | -0.88% / -0.57% | -0.82% / -0.40% |
| Symfony expressions | -0.23% / +0.06% | -1.01% / -1.00% | -0.07% / +0.42% | +0.38% / +0.57% | -22.44% / -22.43% |
| Symfony routing | +0.27% / +0.00% | +0.76% / -1.06% | +0.01% / -0.04% | -0.84% / +0.56% | +0.11% / +0.06% |
| Symfony YAML | -0.11% / -0.45% | -0.67% / -0.62% | +0.37% / +0.15% | -0.78% / +0.06% | -1.78% / -1.75% |
| Twig | +0.25% / +0.99% | -0.49% / +0.04% | +0.15% / -0.31% | -0.16% / +0.09% | +0.69% / +0.48% |
| WordPress | -1.89% / -0.88% | -1.95% / -2.56% | +1.23% / +0.39% | -3.24% / -2.48% | -7.76% / -6.91% |

The original comparison uses the same work as the investigation. Cells
show the original and combined scalar release medians in ms. The final
column gives the two warm MAD values for the scalar release.

| Program | Cold | Warm 1 | Warm 2 | Warm MAD 1 / 2 |
|---|---:|---:|---:|---:|
| CommonMark | 135.473 / 135.554 | 122.763 / 121.362 | 122.187 / 121.645 | 0.471 / 0.685 |
| Doctrine DBAL | 28.918 / 28.834 | 26.250 / 25.890 | 25.982 / 25.741 | 0.077 / 0.099 |
| Laravel Collections | 37.784 / 33.741 | 33.600 / 28.929 | 33.377 / 29.102 | 0.037 / 0.090 |
| PHP-Parser | 82.329 / 81.725 | 72.177 / 71.585 | 72.408 / 72.119 | 0.128 / 0.389 |
| Symfony expressions | 45.164 / 37.762 | 30.985 / 24.033 | 31.118 / 24.137 | 0.126 / 0.055 |
| Symfony routing | 34.098 / 34.065 | 26.419 / 26.449 | 26.316 / 26.332 | 0.137 / 0.078 |
| Symfony YAML | 278.661 / 273.871 | 273.438 / 268.580 | 272.392 / 267.613 | 0.408 / 0.727 |
| Twig | 78.992 / 78.217 | 76.197 / 76.720 | 76.660 / 77.025 | 0.189 / 0.713 |
| WordPress | 72.796 / 67.332 | 71.787 / 66.213 | 71.541 / 66.600 | 0.234 / 0.182 |

**The global gate fails.** The candidate retains 95.568% of original
time cold (1.046×), 94.302% in warm series 1 (1.060×) and 94.672%
in warm series 2 (1.056×). The required maximum remains 20%. The
Symfony expressions gain also occurs in a comparison that includes
unrelated snapshot changes. No individual VM3 pair reproduced it.
Twig is 0.69% and 0.48% slower globally. Neither result supports the
generator-specific requirement of at least 3% improvement twice.

### VM3 execution counts

A separate debug build with `php-engine/vm-profile` ran the four modes
and pinned PHP on 20 inputs. The probes matched exact case output or
framework checksums and all exited zero. The instrumentation records
the caller file, function start line and opcode offset. It did not
participate in the timing runs. Cells show distinct successful sites
and successful executions on the scalar arm. The last column counts
local assignments rejected at the destination or result-use guard.

| Program | Surplus argument | Scalar append | Immediate local | Local rejects |
|---|---:|---:|---:|---:|
| CommonMark | 0 / 0 | 2 / 303 | 120 / 45,628 | 23,286 |
| Doctrine DBAL | 0 / 0 | 3 / 1,991 | 23 / 5,857 | 839 |
| Laravel Collections | 2 / 28,736 | 0 / 0 | 5 / 14,701 | 14,300 |
| PHP-Parser | 0 / 0 | 1 / 186 | 33 / 10,489 | 1,153 |
| Symfony expressions | 0 / 0 | 0 / 0 | 17 / 4,635 | 1,232 |
| Symfony routing | 0 / 0 | 0 / 0 | 30 / 20,174 | 4,023 |
| Symfony YAML | 0 / 0 | 0 / 0 | 37 / 127,608 | 13,606 |
| Twig | 0 / 0 | 1 / 1 | 98 / 2,525 | 15,634 |
| WordPress | 0 / 0 | 0 / 0 | 5 / 7,202 | 0 |

In the Laravel program, the two surplus argument sites bypassed the
ordinary call path 28,736 times. Array rows failed the scalar check.
The group-only probe with a warmup and a timed batch rejected all 288
row writes at that check. WordPress also had zero scalar append hits.
Small timing changes there cannot establish a benefit from the shortcut.

The explicit and implicit 512-integer probes each recorded 503 direct
appends, one non-exclusive destination and six reserved-push misses.
Two executions per probe were outside the measured guards. The property
transition regression produced eight hits, three source or interrupt
rejections, nine property lookup or permission rejections, three
non-array slots, seven failed exclusivity checks and two reserved-push
misses. The local transition probe recorded two transfers and five
rejections. The counters do not classify earlier interpreter exits,
including dispatch polling, or separate capacity from bucket shape.

The diagnostic allocator count records new backing blocks in
`KernelVec::grow_for`, excluding stack reservations and in-place capacity
changes. In Laravel the count fell from 97,160 to 83,204 on enabling
the surplus frame path. Enabling immediate local transfer or scalar
append did not reduce this count on any of the nine programs. These
figures do not cover other allocators, total bytes or peak RSS. Even
127,608 direct local transfers in Symfony YAML did not give a measurable
end-to-end improvement.


### Combined FPM requests

The two series use four alternating pairs per fixture. Each fresh
server starts four workers, checks the first response, checks 40 warmups
and serves 1,000 measured requests at four concurrent clients. All
33,312 responses matched the reference body and passed the FastCGI status
checks. The Laravel fixture is one Collections batch. It includes loading
and response processing but does not exercise an application router.

Entries are medians across four servers for each arm. Startup includes
the first response. Times are ms, throughput is requests per second,
and RSS is the post-run process sum in KiB.

| Fixture | Arm | Startup | First | p50 | p95 | p99 | Requests/s | RSS |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| Catalog 1 | none | 41.333 | 2.720 | 0.308 | 0.417 | 0.488 | 11721 | 33232 |
| Catalog 1 | scalar | 43.121 | 2.669 | 0.313 | 0.407 | 0.481 | 11643 | 33136 |
| Catalog 2 | none | 34.620 | 2.483 | 0.310 | 0.419 | 0.480 | 11674 | 33344 |
| Catalog 2 | scalar | 42.980 | 2.724 | 0.309 | 0.414 | 0.484 | 11732 | 33112 |
| Laravel 1 | none | 43.296 | 10.380 | 0.621 | 0.701 | 0.772 | 6153 | 47832 |
| Laravel 1 | scalar | 49.817 | 10.387 | 0.600 | 0.683 | 0.752 | 6364 | 47856 |
| Laravel 2 | none | 43.399 | 10.426 | 0.620 | 0.704 | 0.780 | 6147 | 47720 |
| Laravel 2 | scalar | 46.972 | 10.399 | 0.598 | 0.689 | 0.758 | 6361 | 47728 |

Laravel throughput increased 3.41% and 3.48% and p99 fell in both
series. Startup through the first response was slower in both. The
catalog throughput changed direction. These are combined comparisons
with all three paths disabled as control. They do not isolate any single
optimization or establish a production latency benefit.

### VM3 acceptance checks

All four experimental builds passed the same 571 upstream tests for
property hooks, asymmetric visibility, lazy objects, return types,
array appends and dimension assignments. Six were skipped and none were
stale per build. The five new repository cases were also run separately
on all four builds, with no failures or skips. The full scalar release
`tests/run.sh` run passed 1,527, failed zero and skipped 49.
The workspace formatting check and all three locked Clippy configurations
passed with warnings denied.

| Scalar release upstream suite | Passed | Failed | Skipped | Stale |
|---|---:|---:|---:|---:|
| SPL | 796 | 3 | 2 | 0 |
| GC | 73 | 2 | 1 | 0 |
| Fibers | 116 | 4 | 0 | 0 |

The nine strict failures have the same test names as in the
[earlier run](#vm-verification). Keep them in the acceptance record.
The optimized engine suite passed 439 tests with no failures or
ignored tests. The scalar source also passed the WASI release build
with SDK 27.0 and warnings denied. The three workspace Clippy runs
covered the working tree. The isolated variants used warning-free
release builds.

Replaying each failed PHPT body with the runner defaults and its own
INI overrides on pinned PHP, `none` and `scalar` produced 27 matches to
the respective EXPECTF patterns. Exit statuses agreed per case. Only
inode, UID, PID, four GC timing fields and requested allocation sizes
differed after replay. The strict verdicts above remain unchanged.
The audit rejected nine deliberately corrupted trial sets covering
binary identity, flags, checksums, pass count, stderr, rotation,
iteration override, exit status and corpus path. The actual 15 series
passed the evidence checks and returned status 1 for the missed 5× gate.

## Architecture implementation pass

This series keeps framework comparisons pending until implementation of
the four documents. Earlier application measurements remain historical.
Unless explicitly marked Linux, timings here use macOS arm64 releases. They do not
change the baseline, nine-workload mix, regression policy or global 5× gate.

### C1 through C3

Each pair uses the previous executable as its control, plus the pinned
PHP 8.5.14-dev CLI. The first C1 attempt printed the type of an ordinary
eval variable. It was discarded. C1b passed the branch probes, including
a single eval scope. A later nested eval probe exposed another transparent
cell holder. The final correction walks the actual shared variables.

| Arm | SHA-256 prefix | Change isolated in this arm |
| --- | --- | --- |
| base | `bbb13b6e085c` | Current VM implementation before this pass |
| C1b | `43edea04f975` | Borrow CVs, preserve temporary ownership, lower folded literal chains and format match errors |
| C2 | `1d37decfb339` | Bounded integer index and sparse fallback |
| C3 | `adc09f416ab1` | Constrain reuse by exception edges, blocks and ownership |

Run `tests/bench/literal_dispatch.py --interpreter-only --opcodes --sizes 4,16,256,1024 --loops 60000 --warmup 1 --reps 5 --baseline A B`
with and without `--integers`. The control uses a local static array.
The program verifies the sum and rejects unexpected diagnostics or a
nonzero status. Each cell below is the median in ns per call including
the lookup and sum. Order alternates. Each row uses 1,024 labels.

| Distribution | Integer match C1b → C2 | Integer switch C1b → C2 | String match C1b → C2 | String switch C1b → C2 |
| --- | ---: | ---: | ---: | ---: |
| First | 103.62 → 103.73 | 99.65 → 99.10 | 107.07 → 106.50 | 103.07 → 103.40 |
| Last | 193.42 → 174.57 | 171.38 → 152.23 | 203.13 → 207.78 | 203.43 → 206.42 |
| Miss | 176.92 → 173.82 | 163.45 → 150.27 | 190.52 → 190.70 | 197.78 → 197.38 |
| Uniform | 178.88 → 158.58 | 155.80 → 135.53 | 183.10 → 192.35 | 179.40 → 178.45 |
| Skew | 117.58 → 111.97 | 107.98 → 103.77 | 120.38 → 121.65 | 114.72 → 115.32 |

Base → C1b reduced the generated match from 4 to 3 slots and 4,104 to
4,102 opcodes. The integer first hit changed from 107.68 to 103.58 ns
and a miss from 174.98 to 173.80 ns. C2 bounds dense storage at 4,096
entries and at twice the integer label count. The 1,024 contiguous
integer targets take 4,096 bytes, excluding table and site overhead.
The string uniform regression stays open.

Run `python3 -I tests/bench/protected_slots.py --baseline A --candidate B`.
One warmup and seven alternating trials each call the function 50,000
times and verify 350,000. The stack threshold is unchanged.

| Cold branch | C2 slots → C3 slots | C2 → C3 ns per call |
| --- | ---: | ---: |
| 510 assignments inside try | 512 → 3 | 92.82 → 43.96 |
| 511 assignments inside try | 513 → 3 | 196.52 → 44.26 |
| 2,048 assignments inside try | 2,050 → 3 | 556.00 → 44.96 |
| 2,048 assignments after a separate handler | 2,050 → 3 | 555.40 → 45.24 |
| 2,048 assignments without a handler | 3 → 3 | 44.88 → 44.84 |

These reductions describe a cold branch with many adjacent assignments.
They provide no estimate of an application's time reduction.

### C4 and G1 controls

The first C4 snapshot carried timestamps older than the previous build.
Cargo rebuilt the CLI alone. That trial was excluded. Building the engine
and CLI again with the same locked release profile produced a median of
9.883 ms versus C3 at 15.664 ms and PHP at 8.286 ms. Each of nine measured
processes after warmup ran 200,000 groups of four unqualified namespace
queries on a two-element array and a string key. The queries were
`is_array`, `is_string`, `count` and `array_key_exists`. Every sum was
1,000,000. Both php-rs builds passed ten focused cases.

The observer case `generators/lazy_caller_chain.php` combines an unrelated
resume, arithmetic, reflection, backtrace, arguments, send, return promotion
and finally blocks. The earlier profiling build matched the pinned CLI at
depths 1, 4 and 16, with three actual trace requests, 105 parent edges and
102 lifted frames across the three depths. Profile builds are excluded from
timing.

### Generator caller chain and early exits

Each sample consumed 8,192 items. Timings are median ns per item over
nine alternating trials after one warmup. The reference and both php-rs
executables produced the same payload before the timing field and exited
successfully. Each build passed the same 19 generator cases.

| Test | Depth 0 | Depth 1 | Depth 8 | Depth 64 |
| --- | ---: | ---: | ---: | ---: |
| C4 → G2a, unrelated read | 337.89 → 334.47 | 334.72 → 333.98 | 331.79 → 334.84 | 335.69 → 338.13 |
| C4 → G2a, unrelated next | 346.80 → 338.38 | 350.95 → 335.57 | 399.66 → 328.74 | 716.19 → 331.54 |
| G2a → G2, multiply first | 36.13 → 36.13 | 41.14 → 40.89 | 53.59 → 54.08 | 163.57 → 159.91 |
| G2a → G2, multiply second | 42.97 → 37.48 | 50.54 → 42.24 | 74.95 → 55.91 | 287.60 → 163.57 |

G2a retains a valid weak delegation hint when an unrelated non-delegating
generator resumes. G2 extends the plain yield path to scalar arithmetic.
With multiplication second, depth 64 minus depth 0 fell from 244.63 to
126.09 ns, a 48.5% reduction. This falls short of halving the slope.
Multiplication first still incurs the full loop boundary cost.

G2 → G3 tested 200,000 direct calls to functions with an array-key guard
and to a final class method with an empty-array property guard. Array hits
took 17.748 → 5.469 ms and empty properties took 12.460 → 4.264 ms. An
absent key cost 13.648 → 14.896 ms. Both builds passed eight cases.
The initial plan handles only the successful prefix. An omitted frame on
the other edge requires separate proof of the first operation there.

### Native integer controls

Each pair used 128 shuffled environment sizes from 0 through 16,256 bytes,
in steps of 128, five launches per size, a separate zero-byte group and
independent peak confirmations. The old CLI driver set an empty `ZZPAD`
for that group. [Corrected ordinary runs](#native-placement-recheck) omit it. Run
`python3 -I tests/bench/native_launch_sweep.py --integer-only --reps 5 --confirm --baseline A --php-rs B --raw output.json`.
Every arm passed ten focused differential cases. All scan checksums and
exit statuses matched. These tests exercise the packed integer loop only.

| macOS arm | Empty ZZPAD ns | Typical ns | Worst ns | Worst offset | Worst / typical | Confirmation ns |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Original lowering, pair 1 | 14.530 | 14.149 | 14.562 | 15,360 | 1.029 | 14.095 |
| Aligned result, pair 1 | 14.715 | 14.790 | 15.245 | 896 | 1.031 | 14.460 |
| Original lowering, pair 2 | 14.258 | 14.189 | 14.553 | 5,120 | 1.026 | 14.258 |
| Checked scalar, pair 2 | 13.357 | 13.499 | 13.935 | 4,480 | 1.032 | 13.583 |

At the inspected ARM64 call site, the original lowering returned through
`sp + 0x1f0` and copied a vector to `sp + 0x730`. Both addresses are
16-byte aligned in this build. The explicit alignment arm used
`sp + 0x690` and overlapping eight-byte copies at offsets 0 and 7.
The checked scalar arm received a discriminator in `x0` and the integer
in `x1`. It still spills later values. No offset in these integer scans
reproduces the earlier large peak. Parser placement and ordinary workload
costs remain unverified for these builds.

In 24 ordinary trials after two warmups, rotating all three builds with
PHP, the original, aligned and register arms took 14.204, 14.875 and
13.630 ns on packed integers. Nested reads took 31.799, 33.296 and
38.024 ns. Coalescing took 18.804, 19.864 and 20.834 ns. A separate
nine-trial comparison found that the register path had to repeat the
same lookup for non-integer values. Strings went from 22.210 to 27.750 ns,
references from 21.253 to 26.835 ns and doubles from 20.457 to 26.218 ns.
Both alternatives are rejected for general use. The initial integer
ratio by itself is insufficient.

### C2 per-site lookup follow-up

A second 11-trial, 100,000-call C1b → C2 run reproduced the uniform
string match regression at 182.34 → 192.10 ns. A separate isolated
comparison changed only the per-site storage on the G3 source snapshot.
The candidate checks the IP directly when the op array contains one
indexed chain. Several chains use a binary search over sorted starting
IPs. Both builds passed seven cases including two sites in one function
with different key types, string duplicates and independent miss edges.
Both retained the same signed range and equality checks as C2.

| Distribution, 1,024 labels | Integer match | Integer switch | String match | String switch |
| --- | ---: | ---: | ---: | ---: |
| First | 105.95 → 106.00 | 101.24 → 100.47 | 107.64 → 106.69 | 104.00 → 103.47 |
| Last | 177.97 → 129.95 | 155.26 → 125.74 | 210.93 → 170.17 | 209.63 → 172.20 |
| Miss | 176.50 → 129.62 | 155.86 → 125.52 | 191.81 → 154.69 | 200.79 → 167.31 |
| Uniform | 161.27 → 123.59 | 138.38 → 116.23 | 194.37 → 162.72 | 181.96 → 152.81 |
| Skew | 113.73 → 105.83 | 104.72 → 101.65 | 123.16 → 117.67 | 115.97 → 110.08 |

Each cell reports median ns per dispatch for G3 → C2-sites. The same
11-trial protocol alternated process order, validated the payload and
included a separate static map. Differences between unrelated builds do
not isolate the effect of a single change.

### G2 bounded scalar resume

The next comparison keeps the per-site change in both arms and varies
only the generator resume and interpreter path. A suspended delegation
can lend the leaf frame to the ordinary dispatcher for up to 16 guarded
steps. The parents stay in their generators. The dispatcher saves the
first unconsumed instruction before any observer, unsafe store, callback,
unwind or interrupt can be reached. The generator then either publishes
a plain yield or restores the full caller chain for normal execution.
There is no second set of arithmetic or exception handlers.

Both releases passed 20 differential cases, including the new prefix
limit, owner release, reference, overflow, send, throw and close paths.
The following medians come from nine alternating trials after warmup.
The slope is a least-squares fit of ns per element against depths
0, 1, 8 and 64. Depth 512 is reserved for a separate memory control.

| Test | Depth 0 ns | Depth 64 ns | ns per element per level |
| --- | ---: | ---: | ---: |
| Add first | 36.50 → 35.77 | 160.77 → 40.77 | 1.9221 → 0.0540 |
| Add second | 37.11 → 38.09 | 164.31 → 40.77 | 1.9600 → 0.0417 |
| Multiply first | 36.13 → 35.77 | 163.57 → 42.48 | 1.9629 → 0.0818 |
| Multiply second | 36.99 → 37.23 | 164.06 → 40.77 | 1.9546 → 0.0494 |
| Read control | 328.74 → 324.10 | 329.10 → 328.49 | 0.0312 → 0.0422 |
| Swap control | 324.59 → 323.49 | 325.81 → 323.98 | −0.0089 → −0.0079 |

The four placement slopes pass the local halving test. The swapped
control already had a flat slope before this change. A change in the
sign or ratio of a near-zero slope carries no speedup credit.

### Single integer lookup

The next variant moved the by-value read into a dedicated inline
projection. It reads the bucket once, copies integers directly and uses
the ordinary dereference for everything else. It keeps the existing
container, key and destination guards. A miss still distinguishes silent
reads from those requiring the diagnostic handler. The optimized
`run_ops` contained no calls to `query_int` or `read_int_value` in this
build. This removes that indirect result address from the call sequence.
It does not prove the absence of every possible split access elsewhere.

The empty-ZZPAD, typical and worst times were 14.018 → 13.625,
13.945 → 13.660 and 14.453 → 13.900 ns. Worst/typical was
1.036 → 1.018. Peaks at 16,000 and 9,600 bytes confirmed at 13.770 and
13.820 ns respectively. All ten focused cases passed. In the non-integer
control, strings took 21.872 → 21.030 ns, references 20.957 → 20.922 ns,
doubles 20.160 → 19.775 ns, nulls 19.663 → 19.805 ns and mixed values
20.915 → 21.095 ns. Nested reads were still slower in the separate
24-trial rotation at 31.379 → 32.464 ns.

### G3 literal miss edge

G3 → G3-miss changed only the array lookup plan and its call-site guards.
Missing keys can return the default directly when the first instruction
at the false destination is a scalar literal return. A key with a null
value is still a hit. References, owners, conversions, a diagnostic or
other work on the false path require normal execution. Both releases
passed the expanded eight-case matrix.

| 200,000 calls, nine alternating trials | G3 ms | G3-miss ms | PHP ms |
| --- | ---: | ---: | ---: |
| Array hit | 5.345 | 5.391 | 4.678 |
| Missing key with literal default | 14.841 | 4.606 | 3.817 |
| Empty property control | 4.167 | 4.146 | 2.498 |

### Isolated release identities

| Build | SHA-256 prefix | Compared with | Changed production code |
| --- | --- | --- | --- |
| C4 | `cba8777d8af2` | C3 | Resolved namespace query dispatch |
| G2a | `1d4af6c85da3` | C4 | Delegation invalidation and explicit resume |
| G2 | `c796b85959d0` | G2a | Scalar arithmetic before plain yields |
| G3 | `d13187ce55d3` | G2 | Resolved array and property prefixes |
| C2-sites | `a16e4f0e672e` | G3 | Ordered sites and direct singleton lookup |
| G2-lazy | `a1edac5c10ed` | C2-sites | Bounded dispatch with parked callers |
| G3-miss | `ce50d3fbc106` | G3 | Literal default on missing key |
| N2-original | `189c7169f0fd` | G3 | Ordinary by-value integer read in place of the alignment experiment |
| N2-register | `026bad1f5df4` | N2-original | Checked integer result in registers |
| N2-single | `85a4d1ae7c8d` | N2-original | One inline bucket read |

### Repeated depth controls

Run `python3 -I tests/bench/generator_stress.py --baseline A --candidate B --raw first.json`
and repeat with `--reverse --raw second.json`. Each series rotates
C2-sites, G2-lazy and the pinned reference through one warmup and
21 trials per point. All 4,092 launches passed the payload and status
checks. Timing fields are excluded from the checksum. The deep control
uses 64 items, while the slope uses 8,192 at each of the four depths.

| Placement | Series 1 ns/item/level | Series 2 ns/item/level |
| --- | ---: | ---: |
| Add first | 1.8921 → 0.0636 | 1.8971 → 0.0589 |
| Add second | 1.9413 → 0.0523 | 1.9503 → 0.0493 |
| Multiply first | 1.9037 → 0.0628 | 1.9370 → 0.0679 |
| Multiply second | 1.9314 → 0.0525 | 1.9666 → 0.0648 |

For multiplication second at depth 64, p50/p95/p99 in ns per item
were 162.72/167.60/169.07 → 41.14/43.33/44.07 and
165.16/178.10/185.30 → 41.87/46.88/51.88. At depth zero, p50 was
37.11 → 36.87 and 37.35 → 36.99. At depth 512, median peak process RSS
in MiB rose from 25.297 to 25.344 and from 25.312 to 25.328. Startup
medians changed direction at 20.284 → 19.899 and 19.816 → 20.267 ms.
Read-only controls at depth 64 took 324.83 → 325.44 and
326.42 → 327.39 ns. Swapped calls took 325.68 → 324.46 and
330.93 → 327.03 ns. With only 21 trials nearest-rank p99 is the
maximum. No startup or memory saving is claimed. Both placement series
clear the 50% slope threshold. The normal rendering threshold is open.

### N2 repeated ordinary controls

Reversing the 24-trial rotation reproduced the single-lookup tradeoff.
Packed reads went from 13.812 to 13.558 ns, but nested reads went from
31.035 to 32.261 ns. The nested loss repeated in both series. The
combined build therefore keeps the original by-value projection.
The Linux and worker tests of the single-lookup prototype remain
independent of that production choice.

### N3 classification and dispatch

Three isolated comparisons used the same nine call shapes, 180,000
invocations per process, one warmup and nine measured runs. Each sum
was 1,260,000. The release binaries in order were G3, N3-frame
(`bd7e2cc11e0d`), N3-literal (`41a89ccfaabc`) and N3-direct
(`cd061fd761e0`). Each column uses its own alternating baseline.
The first two pairs passed 13 focused comparisons each. The last pair
passed 14 including the combined call matrix.

| ns per call | Fused-frame fallback | Literal proof | Cached free-function dispatch |
| --- | ---: | ---: | ---: |
| Direct untyped | 41.71 → 43.74 | 43.94 → 43.92 | 43.74 → 16.92 |
| Dynamic string | 44.99 → 45.22 | 44.97 → 45.54 | 44.82 → 20.34 |
| Direct typed | 37.81 → 37.92 | 37.97 → 43.83 | 43.88 → 16.37 |
| Local receiver | 15.22 → 16.42 | 16.12 → 16.13 | 16.14 → 16.24 |
| Typed local receiver | 44.19 → 44.06 | 44.16 → 16.08 | 16.06 → 15.99 |
| Typed static method | 43.71 → 42.97 | 43.77 → 17.32 | 17.34 → 17.34 |
| Temporary receiver | 77.82 → 77.69 | 78.08 → 77.82 | 77.75 → 78.34 |
| Closure | 43.99 → 43.83 | 43.56 → 43.58 | 44.05 → 43.75 |
| Static closure | 43.71 → 43.86 | 44.21 → 43.80 | 43.66 → 44.45 |

The frame fallback did not demonstrate a closure or temporary receiver
gain. Its local-receiver cost remains visible. The typed literal proof
requires a leading literal return. An actual widening, coercion or
rejection emits verification before the return and cannot use that
proof. The missing-return check remains in the op array. The standalone
proof slowed down typed free functions by routing them to general
dispatch. The last comparison removes this cost for cached zero-argument
free functions with no owner, hook, reference return or observable
destination replacement. It preserves the fused path on an omission miss.
No dummy local or signature change was used.

### Closing an unrelated finished generator

The integrated release before this fix was `b4d403b39db8`. All 14
focused PHP comparisons and the HTTP and FPM checks passed, but the
profile gate failed at all four depths. Each isolated depth in
`lazy_caller_chain.php` produced two lazy resumes. Together they produced
only four instead of six. Replacing the previous reflection object released
an already finished generator and discarded the hint for an unrelated
suspended chain. Keeping the reflection objects alive reproduced six.

The corrected build keeps the existing invalidation for either endpoint
and for any generator that is still active. A finished unrelated generator
cannot be an interior delegator. The unchanged case now reports six lazy
resumes, 63 instead of 83 parent edges, 60 lifted frames, six arithmetic
yields and three trace requests. All four 8,192-item profile checks passed.
At depths 1, 8 and 64 each placement performed 1,023 successful prefix
resumes. For multiplication second at depth 64 the engine walked and
lifted 128 parent edges with 130 full resumes. The swap control had
8,191 parked hits, one terminal miss and no missing-chain misses at
every depth. These counters come from the separate profiling build.

### Integrated verification

The integrated macOS release is `e0a576a97590`. The pinned reference
is PHP 8.5.14-dev at `50207d1f5ad` with `-n`. No new application
timings are included. The unchanged nine workloads, the two independent
Twig runs and all other application gates remain open.

| Check | Result |
| --- | --- |
| Formatting, Clippy default, all features and no default features | Passed with warnings denied on all three Clippy runs |
| Locked release, WASI SDK 27 release | Both passed without warnings |
| Optimized php-engine tests | 444 passed, one ignored measurement passed separately |
| Repository differential suite | 1,535 passed, 49 skipped, no failures |
| Focused branch and call tests | 14 passed, including nested eval, warning attribution and object lifetimes |
| Generator close correction | 20 cases per build passed before and after. Unrelated next at depth 64 took 330.81 → 329.96 ns per item |
| Warm cache | 842 HTTP and 111 FPM responses byte-identical, FPM shut down cleanly |
| Active coverage | Nine scripts under both PCOV and Xdebug. Each produced executed lines and matched the reference output |
| Direct N4 matrix | 12 cases × five builds. G3, frame fallback, typed literal, cached direct and integrated releases matched merged output and exit status |
| Upstream control flow, exceptions and return types | 310 passed, 8 skipped |
| Upstream generators and fibers | 302 passed, 5 strict differences |
| Upstream arrays, SPL and GC | 1,697 passed, 19 strict differences, 12 skipped |

**The upstream byte comparison remains at 2,309 passed, 24 failed and
20 skipped.** All 24 extracted cases independently matched their upstream
expectations on the reference, base and integrated builds. Thirteen
`array_rand` and `shuffle` cases used independent random streams. Seeding
each with 1 and 1703 gave 26 exact comparisons per php-rs build. In ten
other cases, only two GC clock reports, one inode, one unique ID, one
process ID and five attempted allocation sizes differed. The last case,
`bug29253`, prints globals. Its first difference was the executable path.
With the same minimal environment on all
three executables only `REQUEST_TIME_FLOAT` differed. These diagnostics
leave the strict verdicts intact.

### C5 compiler and process measurements

Run `cargo test --release --locked -p php-engine literal_dispatch_metrics -- --ignored --nocapture`.
Each of the 16 configurations uses a parsed AST, one initial compile and
11 timed compilations. The median excludes parsing and dropping the
result. Table bytes are the cache charge for the dispatch data. Peak live
values are specific to these generated functions. The freeze and rebuild
test also checked the relocated targets in the optimized engine suite.

| 1,024 labels | Ops | Slots | Peak live | Table bytes | Compile µs |
| --- | ---: | ---: | ---: | ---: | ---: |
| Integer switch | 3,076 | 2 | 2 | 4,216 | 164.834 |
| String switch | 3,076 | 2 | 2 | 49,272 | 238.000 |
| Integer match | 4,102 | 3 | 2 | 4,216 | 170.583 |
| String match | 4,102 | 3 | 2 | 49,272 | 251.458 |

The following comparison alternates the base and integrated releases with
the reference, using 8,192 dispatches, one warmup and five timed runs.
All uniform checksums were 4,190,208. Process wall time includes startup,
parsing, compilation, execution and shutdown. RSS is the median of the
child process peaks. The local improvements did not consistently reduce
wall time, and each of these peak RSS medians rose.

| Uniform distribution | Loop ns per dispatch | Process wall µs | Peak RSS bytes |
| --- | ---: | ---: | ---: |
| Integer switch | 153.69 → 114.14 | 22,323 → 22,068 | 27,934,720 → 28,049,408 |
| String switch | 178.71 → 152.95 | 22,313 → 22,177 | 27,951,104 → 28,114,944 |
| Integer match | 172.61 → 121.09 | 22,078 → 22,340 | 26,935,296 → 27,131,904 |
| String match | 183.23 → 160.03 | 22,135 → 22,383 | 27,049,984 → 27,181,056 |

First-label switch regressed from 100.59 to 102.54 ns for integers and
103.15 to 104.74 ns for strings. The separate profiling build counted
1.000, 11.232, 11.236, 7.551 and 1.436 probes per dispatch for first,
last, missing, uniform and skewed inputs respectively. Uniform input
produced 30,969 comparisons and 30,889 table attempts. The event guard
can decline the table jump and leave an ordered comparison tail. The
attempt count includes those later probes. These observations preclude
a claim of one lookup per dispatch.

On repeating the C2 → C3 control with 2,048 cold assignments, protected
functions again fell from 2,050 to 3 slots. Timings were 563.16 → 44.86
ns inside try, 552.94 → 45.46 ns after a separate handler and 44.72 →
44.94 ns without a handler.

### G1 and G3 counter reconciliation

An initial diagnostic assumed over 199,900 omissions per 200,000 calls.
It failed. To identify actual fallback work we measured setup frames on
the same program with zero calls and counted the remaining ordinary
frames. All three checksums and totals matched. These counts describe
the synthetic probes only.

| 200,000 calls | Successful shortcuts | Frames including setup | Setup | Ordinary calls |
| --- | ---: | ---: | ---: | ---: |
| Array key present | 199,218 | 786 | 4 | 782 |
| Array key absent, literal default | 199,218 | 786 | 4 | 782 |
| Empty property | 199,803 | 201 | 4 | 197 |

The ordinary release emitted no profiling diagnostics with
`PHPRS_VM_PROFILE` set to either 0 or 1. Across 21 alternating trials
after warmup, multiply-second took 37.23 → 37.35 ns at depth 0 and
40.65 → 40.41 ns at depth 64. Only the separate instrumented executable
supplied counters. The small timing changes give no speedup credit.

### Native placement recheck

The first CLI driver used an empty `ZZPAD` for its separately timed
launches. The environment entry can itself move the stack. Those groups
are labelled empty above. Earlier `--summarize` files without an
`ordinary_launch` field now trigger a warning. The corrected driver
removes inherited padding, omits it altogether for an ordinary launch,
and preserves a real empty variable or empty argument at sweep offset
zero. Twelve direct child-process observations on PHP and the integrated
release verified absence, zero and 128 bytes on both axes. The earlier
24-trial rotating loop controls use a separate driver and are unaffected.

The macOS worker pair used the same executables as the single-lookup CLI
test, `189c7169f0fd` and `85a4d1ae7c8d`. Each request used a fresh
single-worker process. All 1,320 responses returned HTTP 200 and the
expected sum of 1,800,000. These are script loop times under HTTP,
excluding network and server startup. They are compared within this
pair only.

| Worker | Ordinary ns | Empty ZZPAD ns | Typical ns | Worst ns | Offset | Ratio | Peak repeat ns |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Original | 215.010 | 215.768 | 215.703 | 221.085 | 8,960 | 1.025 | 214.943 |
| Single lookup | 212.235 | 214.433 | 214.069 | 223.520 | 9,984 | 1.044 | 213.535 |

For the static page check, enumerate the 1,024 possible 16-byte-aligned
stack pointer residues on this machine's 16 KiB pages. The historical
16-byte result at SP + 0x1f8 crosses at residue 0x3e00. The neighboring
eight-byte copy at SP + 0x1ef crosses at 0x3e10. The respective first
bytes are 0x3ff8 and 0x3fff within the page. The original N2 build
instead uses SP + 0x1f0, 0x730 and 0x750 for the selected vector copies.
The two eight-byte transfers at 0x720 and 0x727 fit within the page at
all residues. The aligned arm moves the 15-byte payload from 0x691 to
0x201 with overlapping loads and stores. The register arm still copies
vectors at 0x690, 0x200 and 0x740. In the inlined variant the integer
payload spills at 0x6a8 and the adjacent transfers include 0x770 and
0x777. The listed accesses remain within one page for all residues.
This static check covers selected instructions in these particular
executables. It cannot establish runtime placement for unrelated sites.

The independent Linux arm64 run used the local reference image, Rust
1.100.0 and the same two source snapshots as the worker run. Both Linux
binaries passed 10 focused cases. Across 1,995 CLI launches including
the pinned reference, all exits were zero, stderr was empty and sums
matched. Ordinary runs omitted padding. Band width is the span in bytes
of the widest contiguous group at or above 95% of the worst median.
A wide band can simply indicate a flat distribution.

| Linux CLI | Ordinary ns | Typical ns | Worst ns | Offset | Ratio | Peak repeat ns | Width |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Original `476567db788f` | 14.567 | 14.482 | 14.970 | 3,456 | 1.034 | 14.401 | 14,336 |
| Single lookup `470fc891e34c` | 14.153 | 14.050 | 14.466 | 896 | 1.030 | 14.040 | 16,256 |

The initial integrated macOS CLI sweep reached **1.064** at 1,408 bytes
(14.435 ns vs a typical 13.564 ns, band width 384). The peak repeat
was 13.828 ns. The control in these comparisons is N2-original,
which isolates the earlier native projection when paired with N2-single.
Its comparison with the integrated build also includes other changes
and cannot assign a speedup to a single optimization.

A separate ordinary comparison rotated all five php-rs builds with PHP
for 24 trials after warmup. No child inherited a padding entry. All
checksums matched with empty stderr. Values are median ± median absolute
deviation in ns per iteration.

| N2 original | Aligned | Register | Single lookup | Integrated | PHP |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 14.236 ± 0.210 | 14.773 ± 0.201 | 13.419 ± 0.114 | 13.904 ± 0.106 | 13.689 ± 0.185 | 5.228 ± 0.046 |

The integrated release's ordinary dispatcher places the inspected
result and vector copies at SP + 0x1e0, 0x720, 0x740 and 0x610.
All four fit within one page for every aligned stack pointer residue.
The two following macOS sweeps use the corrected driver with distinct
shuffles. Each contains 128 sizes and five repetitions per size.

| CLI series | Ordinary ns | Typical ns | Worst ns | Offset | Ratio | Peak repeat ns | Width |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 original | 14.425 | 14.367 | 14.690 | 13,568 | 1.022 | 14.308 | 16,256 |
| 1 integrated | 13.842 | 13.881 | 14.315 | 6,272 | 1.031 | 14.213 | 5,376 |
| 2 original | 14.185 | 14.150 | 14.530 | 4,096 | 1.027 | 14.058 | 16,256 |
| 2 integrated | 13.715 | 13.742 | 14.148 | 3,712 | 1.029 | 13.878 | 14,592 |

The integrated median at the initial 1,408-byte peak was 13.793 and
13.673 ns in these two repeats. Both stayed below the 1.05 ratio
threshold on the packed loop. The initial exceedance remains recorded.
All 3,990 launches across the two repeats matched checksum and exit
status with empty stderr. The parser and application results are still
outstanding. The three N2 candidates remain rejected on the ordinary,
nested or non-integer controls above.

## Remaining architecture experiments

This series starts from the previous integrated release `e0a576a97590`.
Each retained change has a separate preceding release as its control.
The VM probes rotate the two release CLIs and the pinned PHP 8.5.14-dev
CLI with `-n`, reverse order on alternate trials, discard one warmup and
keep 15 samples per binary. Each child must exit successfully and produce
one line with the same result and a positive time. The tables report
median ns per operation. Negative changes mean less elapsed time.
No applications were run in this series. The global limit remains 20%
of the original workload time.

### VM3a array tests and VM3b nested appends

The compiler follows the true edge of an array test or the exact return
of a key existence test. The VM requires positional values, matching
parameter and return types, a safe destination and stack-backed slots.
Only the taken edge is omitted. The first prototype lacked the slot check
and was discarded. Even an untaken OR expression can reserve heap slots.
The guarded comparison includes both tests in each timed iteration.

| Array tests | Previous | Guarded | Change |
| --- | ---: | ---: | ---: |
| Final class, present | 126.533 | 63.061 | −50.16% |
| Final class, missing | 125.811 | 60.683 | −51.77% |
| Function, present | 122.633 | 55.200 | −54.99% |
| Function, missing | 120.022 | 51.294 | −57.26% |
| Direct, present | 29.433 | 29.872 | +1.49% |
| Direct, missing | 25.783 | 26.606 | +3.19% |

The next pair adds an in-place push through an existing outer bucket.
It requires exclusive ownership of both arrays, disjoint source and
destination slots, an unused assignment result and reserved capacity.
A temporary moves only after all fallible checks. Each sample constructs
131,072 elements. The probe checks the entire final array and its keys.

| Append, 8,192 per array | Guarded | Nested | Change |
| --- | ---: | ---: | ---: |
| Integer index | 155.731 | 23.575 | −84.86% |
| Variable index | 157.005 | 23.254 | −85.19% |
| String index | 165.344 | 25.505 | −84.57% |
| Array row | 157.906 | 25.101 | −84.10% |
| Temporary row | 242.874 | 102.936 | −57.62% |
| Shared by reference | 160.217 | 163.513 | +2.06% |
| Local control | 12.482 | 12.451 | −0.24% |
| Declared property control | 21.980 | 22.079 | +0.45% |

At 512 elements the integer index fell from 156.616 to 26.047 ns.
The shared reference rose from 161.003 to 166.130 ns (+3.18%).
The guarded predicate and nested pairs passed 13 and 14 focused cases
per release respectively. The extended key conversion case also passed
on all three binaries. Direct and shared regressions remain visible.

### VM3c local return ownership

After the nested pair, a used inline return can move an array or string
out of a plain CV immediately before frame retirement. Unused returns
still release their result before the locals. Symbols, live iterators,
references and objects keep their original handling. Both binaries
passed 12 cases, including destructor reentry and return verification.

| Source | Nested | Local | Change |
| --- | ---: | ---: | ---: |
| Array parameter | 51.856 | 49.267 | −4.99% |
| Type-checked array | 55.594 | 55.356 | −0.43% |
| New array | 106.072 | 103.267 | −2.64% |
| Reference control | 85.289 | 85.383 | +0.11% |
| String | 46.961 | 46.500 | −0.98% |
| Scalar control | 40.522 | 40.889 | +0.90% |

The smaller movements are within or close to measured dispersion.
Use the isolated reverse run and the counted ownership transfers to
interpret them. No ratio in these tables establishes a framework gain.

### C2 idle polls at indexed sites

The ordinary timer poll returns immediately without an armed timer or
parallel interrupt. When the first comparison would straddle that idle
poll, the VM can renew the budget at the exact indexed site. Pending
events, asynchronous signals, an active timer and non-indexed positions
retain the original boundary. The first comparison still runs before
table lookup. The table and emitted instructions are unchanged.

Both releases passed 12 focused cases. The mixed-subject test repeats
before, during and after a 60-second timer. The separate performance
comparison used 65,536 dispatches per sample, one warmup and nine trials
per binary, alternating order with PHP. It covered two label counts,
two key types, five distributions and three operations including a map
control. All 1,800 timed and warmup children returned the expected checksum.

| 1,024 labels | Integer match | Integer switch | String match | String switch |
| --- | ---: | ---: | ---: | ---: |
| First | 103.74 → 104.11 | 100.07 → 100.48 | 107.77 → 107.99 | 104.05 → 104.10 |
| Last | 129.29 → 107.76 | 123.76 → 103.87 | 170.55 → 136.09 | 171.60 → 119.52 |
| Missing | 129.43 → 107.79 | 124.77 → 103.88 | 152.86 → 118.07 | 167.11 → 115.42 |
| Uniform | 123.23 → 108.84 | 115.20 → 103.00 | 163.86 → 142.44 | 154.43 → 123.57 |
| Skew | 105.93 → 105.80 | 100.92 → 100.45 | 118.32 → 117.32 | 110.64 → 108.67 |

At 16 labels the uniform integer switch rose from 103.45 to 104.69 ns
(+1.2%). Uniform string match moved from 137.16 to 137.12 ns. The
large-chain reduction does not generalize to short or first-hit sites.

### N3 constant closure dispatch

The last isolated pair starts with the indexed dispatch release.
It handles an unbound, genuine closure held in a CV, with no arguments,
slots or captured state and a proven literal return. The closure must
already have a GC root. The ordinary release can register that root on
the first call after collection. A temporary, bound or first-class
callable still uses the original path. The 16 cases per arm include
a check that the root count increases once after each of three collections,
a captured owner and temporary destruction.

| Call | Dispatch | Closure | Change |
| --- | ---: | ---: | ---: |
| Closure | 43.772 | 16.911 | −61.37% |
| Static closure | 43.472 | 16.939 | −61.04% |
| Temporary receiver | 77.750 | 77.694 | −0.07% |
| Local receiver | 16.539 | 16.444 | −0.57% |
| Typed local receiver | 16.406 | 16.500 | +0.58% |
| Typed static method | 18.283 | 17.867 | −2.28% |
| Free function | 16.111 | 16.189 | +0.48% |
| Dynamic name | 20.294 | 20.278 | −0.08% |
| Typed function | 16.078 | 16.033 | −0.28% |

### Reproducing the remaining pairs

The SHA-256 prefixes identify the executable used on each side.
The rejected predicate prototype was `fb5f223b9782`. An initial
profiling build failed because the nested push counter captured its
outcome. A profile-only correction selects a noncapturing function
pointer for each outcome. All integrated checks use that correction.

| Experiment | Control | Candidate |
| --- | --- | --- |
| VM3a predicate | `e0a576a97590` | `696a72060a93` |
| VM3b nested | `696a72060a93` | `2119a25b3721` |
| VM3c local | `2119a25b3721` | `fc28435faed2` |
| C2 dispatch | `fc28435faed2` | `13243f500a01` |
| N3 closure | `13243f500a01` | `f32abb2f6a3c` |

Build each side with the locked release profile. Set A and B to the
corresponding CLI paths and GROUP to predicate, nested, local or closure.
Run the dispatch command separately with and without `--integers`.
Use distinct output paths for each run.

```sh
python3 -I tests/bench/architecture_pairs.py "$GROUP" "$A" "$B" --reps 15 --json "$GROUP.json"
python3 -I tests/bench/literal_dispatch.py --interpreter-only --baseline "$A" "$B" \
  --sizes 16,1024 --loops 65536 --warmup 1 --reps 9 --opcodes --raw dispatch.json
```

### Remaining execution counts

The integrated CLI is `b33b74b76a78`. A separate VM profile build ran
the same probes as the earlier integrated profile. The output checksum
also matched the release and pinned PHP. Release profiling remained
silent. Frame counts below include setup.

| Probe | Previous frames | Current frames | Omitted calls |
| --- | ---: | ---: | ---: |
| Static array tests | 360,004 | 1,059 | 179,998 type + 178,947 key |
| Function array tests | 360,004 | 2,109 | 178,948 type + 178,947 key |
| Direct array tests | 4 | 4 | 0 |
| Ordinary or static closure | 180,004 | 355 | 179,649 |
| Temporary receiver | 180,004 | 180,004 | 0 |

In each row the omitted calls equal the frame difference. The ordinary
and typed array returns reduced reference-counted handle clones from
360,018 to 180,018. Fresh arrays went from 180,018 to 18. String handle
clones went from 366,653 to 186,653. All four had 180,000 moves each.
The alias and scalar controls had zero moves. The return probes still
entered 180,005 frames each. These counts describe handle operations,
not allocated bytes.

### Remaining compatibility checks

The same PHP 8.5.14-dev reference, revision `50207d1f5ad`, ran with
`-n`. All 19 focused cases passed. The 12 selectable call cases each
matched merged output and exit status on base, closure and integrated
release. HTTP returned 854 identical bodies and FPM returned 123 with
clean shutdown. The generator counter checks at depths 0, 1, 8 and 64
used 8,192 elements and no application corpus.

| Upstream PHPT selection | Passed | Strict differences | Skipped |
| --- | ---: | ---: | ---: |
| Closures, functions and arguments | 171 | 1 | 0 |
| Branches, exceptions and return types | 310 | 0 | 8 |
| Generators and fibers | 302 | 5 | 0 |
| Arrays, SPL and GC | 1,697 | 19 | 12 |
| Total | 2,480 | 25 | 20 |

All 25 extracted cases satisfied their PHPT expectations on PHP, the
previous release and the integrated release. The 13 random cases also
matched exactly on both php-rs releases with seeds 1 and 1703. The
other differences involved two GC clocks, one inode, one unique ID,
one PID, the environment and six attempted allocation sizes. With a
minimal environment the globals case differed only at `REQUEST_TIME_FLOAT`.
Two allocation failures also differed in location. The recursive fiber
reported line 6 on PHP and line 5 on both php-rs binaries. The added
closure test `gh12073` reported line 5 on PHP and line 4 on both php-rs
binaries. All six memory failures exited 255. The 25 strict verdicts
remain in the count. The earlier suite omitted the new calls group.

The final checks passed formatting, Clippy under all three feature
configurations with warnings denied, the locked release build, 444
optimized engine tests and the single ignored compiler measurement run
separately. The repository differential suite passed 1,540 cases with
49 skips and no failures. The WASI SDK 27 release build passed with
warnings denied. Fourteen scripts ran under PCOV and Xdebug separately.
All 28 runs recorded executed lines and matched the reference output.

### Integrated dispatch and reversed VM3c comparison

The integrated comparison used 8,192 dispatches with five measured
samples following one warmup per binary. At 1,024 labels the earlier
profile averaged 7.55103 probes per uniform dispatch, 11.23193 on
last and 11.23645 on missing. The integrated profile measured 1.99902,
2 and 2 respectively. First stayed at 1. The comparison counts include
the first-label test and any table probes. There were 20 idle budget
renewals per 8,192 dispatches. Compilation kept two live values,
4,216 integer table bytes or 49,272 string table bytes. The table
reports the uniform distribution. Wall includes process startup.

| Labels and construct | Ops / slots | Compile µs | Loop ns | Wall ms | Peak RSS MiB |
| --- | --- | ---: | ---: | ---: | ---: |
| Integer match | 4,102 / 3 | 167.67 | 122.68 → 109.62 | 23.07 → 22.52 | 25.86 → 25.50 |
| Integer switch | 3,076 / 2 | 160.71 | 115.23 → 105.71 | 22.37 → 22.39 | 26.67 → 26.45 |
| String match | 4,102 / 3 | 246.83 | 163.09 → 142.70 | 22.44 → 22.67 | 25.84 → 25.64 |
| String switch | 3,076 / 2 | 238.54 | 156.01 → 123.90 | 22.90 → 23.20 | 26.83 → 26.52 |

The reversed isolated VM3c comparison put the transfer build first.
Reported in the original control → transfer direction, ordinary arrays
took 51.833 → 49.994 ns, fresh arrays 106.672 → 104.578 ns and
strings 47.061 → 46.478 ns. Checked arrays changed direction at
56.133 → 56.350 ns. The alias control was 85.867 → 85.944 ns
and the scalar control 40.989 → 41.250 ns.

### Previous release against the remaining changes

The paired runner repeated all 37 VM and call shapes on the previous
and integrated releases. The first two columns are medians in ns.
The isolated tests above establish which changes can explain each
movement. These comparisons cannot establish a gain on an application.

| Probe | Previous | Integrated | Time change |
| --- | ---: | ---: | ---: |
| Final class, present | 129.233 | 64.817 | −49.85% |
| Function, missing | 122.039 | 51.967 | −57.42% |
| Direct, present | 30.339 | 29.928 | −1.36% |
| Direct, missing | 26.161 | 26.211 | +0.19% |
| Nested index, 8,192 | 158.073 | 23.720 | −84.99% |
| Nested row, 8,192 | 159.355 | 25.345 | −84.10% |
| Temporary row, 8,192 | 245.728 | 89.714 | −63.49% |
| Shared reference, 512 | 163.452 | 166.046 | +1.59% |
| Shared reference, 8,192 | 162.491 | 164.711 | +1.37% |
| Array return | 51.172 | 50.100 | −2.10% |
| New array return | 107.633 | 104.522 | −2.89% |
| Scalar return | 40.706 | 41.789 | +2.66% |
| Closure | 43.694 | 16.939 | −61.23% |
| Static closure | 43.972 | 17.022 | −61.29% |
| Temporary receiver | 77.322 | 77.906 | +0.75% |

Direct predicates did not reproduce the full isolated slowdown. Shared
references slowed in both sizes in both comparisons. The scalar control
also moved against the transfer in both isolated orders. These costs
remain open and the performance rows remain partial.

### Remaining native placement controls

Each CLI ran the same ordinary launch, 128 shuffled environment sizes
with five trials per point and independent peak confirmations. Across
the seven php-rs builds and PHP, all 5,480 fresh processes returned the
same integer result and status 0. The width is the widest contiguous
range of offsets at or above 95% of the worst median. A wide band can
therefore accompany a flat series. Times are ns per packed read and
offsets and widths are bytes.

| Build | Ordinary | Typical | Worst | Ratio | Offset | Repeat | Width |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Previous | 13.705 | 13.656 | 14.185 | 1.039 | 7,168 | 13.850 | 2,560 |
| Guarded | 13.425 | 13.580 | 14.027 | 1.033 | 7,424 | 13.603 | 16,256 |
| Nested | 13.373 | 13.620 | 14.152 | 1.039 | 1,664 | 13.478 | 2,560 |
| Local | 13.515 | 13.641 | 14.303 | 1.048 | 4,736 | 13.628 | 768 |
| Dispatch | 13.592 | 13.605 | 14.053 | 1.033 | 7,424 | 13.655 | 8,320 |
| Closure | 13.360 | 13.622 | 14.260 | 1.047 | 12,928 | 13.613 | 1,408 |
| Integrated | 13.617 | 13.631 | 14.095 | 1.034 | 14,208 | 13.755 | 4,992 |

The integrated packed control stayed below 1.05. The existing integer
projection remains in place. The PHP-Parser threshold, ordinary and
nested controls on alternate hosts and the complete workload gate
remain open. The sweep runner accepts repeated `--variant LABEL BINARY`
arguments to check every isolated binary in one run.

### Allocation and fallback accounting

Two isolated diagnostic builds counted a new backing block in
`KernelVec::grow_for` only after the in-place capacity check failed.
These builds were separate from release timing. Across 29 shapes the
previous and integrated counts agreed in every pair. They included
48 for each predicate probe, 250 for indexed appends, 16,636 for row
appends, 147,708 for temporary rows, 46 for an array parameter, 180,046
for a newly created return array and 50 for each closure probe. The
measured changes reduce dispatch and handle operations. They show no
reduction in these backing allocations. This counter excludes stack
reservations, capacity changes in place and other allocators.

At 8,192 elements per array each of the integer, variable, string, row
and temporary shapes had 130,384 successful pushes, 16 guard failures,
160 storage misses and 512 earlier poll exits. Together they account
for all 131,072 appends per shape. The shared reference had 130,688
guard failures and 384 earlier poll exits, with zero in-place pushes.
Local and declared controls did not enter this shortcut.

## Reference appends and argument returns

This follow-up investigates the earlier shared-reference and scalar-return
regressions. The previous integrated CLI `b33b74b76a78` is the control.
The pairs use the same locked release settings, a warmup and 15 timed
samples per binary. The runner rotates and reverses order with the pinned
PHP CLI, checks status, requires empty stderr and compares every result.
All times below are median ns per operation. None of these probes uses
a framework.

### VM3b untyped array references

The first prototype `512e10fc9dd4` required a previously registered
GC root. It took 163.719 ns versus 164.230 at 512 elements and 164.032
versus 162.621 at 8,192. These results fail to establish a benefit.
The ordinary dimension path uses `ReferenceOwner::read`, whose read
pin suppresses root registration when the real owner remains live.
The extra condition excluded the very aliases this probe exercises.

After the separate return experiment below, the corrected arm compares
`af155d67d142` with `455965e09088`. Both use identical call handling.
The write borrows an untyped reference cell only for a scalar source
and only if its inner array and the outer bucket are exclusive.
It requires reserved packed capacity and never moves the source on a
miss. A typed property binding, shared storage, a conflicting borrow,
an object or array source through a reference and any diagnostic take
the ordinary path. Three successive collections followed by 128 pushes
each produced counts of 128, 256 and 384 with zero additional GC roots.

| Shape | Before | Corrected | Time change |
| --- | ---: | ---: | ---: |
| Shared reference, 512 | 166.901 | 26.192 | −84.31% |
| Shared reference, 8,192 | 165.512 | 22.942 | −86.14% |
| Direct index, 8,192 | 23.552 | 23.651 | +0.42% |
| Array row, 8,192 | 25.429 | 25.345 | −0.33% |
| Temporary row, 8,192 | 89.508 | 89.333 | −0.20% |
| Local control, 8,192 | 13.031 | 13.092 | +0.47% |

### VM3a and VM3c direct parameter returns

The pair `512e10fc9dd4` → `af155d67d142` isolates a compiler proof of a
required receive followed by return of that same CV, optionally through
a return-type check. Only a cached function or non-overridable static
target with a single positional value qualifies. Both types must accept
the existing representation. The VM checks observer state, frame capacity,
stack space and the destination before cloning the borrowed value once.
Coercion, widening, references, calls with extra arguments and real work
in the function body keep normal behavior.

| Source | Before | Direct return | Time change |
| --- | ---: | ---: | ---: |
| Array | 49.783 | 32.267 | −35.19% |
| Checked array | 55.000 | 33.172 | −39.69% |
| String | 46.417 | 27.533 | −40.68% |
| Scalar | 41.294 | 24.039 | −41.79% |
| New array control | 103.811 | 105.089 | +1.23% |
| By-reference control | 103.439 | 107.011 | +3.45% |

The initial by-reference path checked an ineligible send twice. The
separate validation experiment measures that cost below.

### Shared send validation

On the fallback, a second positional check repeated information already
available to the adjacent call dispatcher. The `455965e09088` →
`4513ee41353d` pair validates free-function sends before either the leaf
or fused-frame path. Static calls reuse their existing validated sends.
The normal handler remains responsible for rejected references and
conversions. The surplus argument stays in the frame tail and remains
visible to argument inspection.

| Probe | Separate checks | Shared check | Time change |
| --- | ---: | ---: | ---: |
| By-reference array | 107.767 | 104.611 | −2.93% |
| Scalar | 24.172 | 24.339 | +0.69% |
| Fresh array | 105.933 | 104.656 | −1.21% |
| Static predicate, present | 64.611 | 61.878 | −4.23% |
| Static predicate, missing | 60.911 | 58.189 | −4.47% |
| Function predicate, present | 56.811 | 57.789 | +1.72% |
| Function predicate, missing | 52.950 | 53.672 | +1.36% |

All five releases from the previous baseline through the shared check
passed the same 35 focused cases. The extended GC root test ran separately
on the first two binaries and in the remaining focused runs.

### Declared property row isolation

An earlier scalar-only build rejected array rows. The previous integrated
source already allowed them in `try_property_path`. For this comparison
`ba07af357ced` disables only array-valued appends at that site, before
any operand is consumed. Its control and the enabled release
`455965e09088` share all other source. This isolates existing behavior
and earns no new speedup against the previous release. Both passed the
eight focused cases. The new case covers row copies containing references,
self-appends, an aliased property and destructor order with a retained
snapshot.

| 8,192 rows per array | Disabled | Enabled | PHP | Change |
| --- | ---: | ---: | ---: | ---: |
| Explicit property | 156.700 | 25.322 | 15.877 | −83.84% |
| Implicit receiver | 180.893 | 24.605 | 15.534 | −86.40% |
| Method per row | 230.347 | 66.666 | 24.977 | −71.06% |
| Temporary row | 310.219 | 164.139 | 32.274 | −47.09% |
| Scalar control | 23.239 | 22.835 | 10.432 | −1.74% |

At 512 elements, explicit and implicit writes fell by 82.41% and
85.06%. The per-row method fell by 70.00% and temporary rows by 45.86%.
These probes construct 131,072 items per trial and check the final
array against a serialization made before the timed loop.

### Follow-up execution counts

The integrated CLI is `d1e9216a9865`. Two separate profiling binaries
measured the previous and current source. Each output was checked
against the release and PHP. Counts include setup. In each eligible
return probe the difference in frame counts equals the number of direct
returns.

| Shape | Previous frames | Current frames | Direct returns |
| --- | ---: | ---: | ---: |
| Scalar, string, ordinary or checked array, each | 180,005 | 7 | 179,998 |
| Exact integer parameter and result | 180,005 | 7 | 179,998 |
| Final static method | 180,005 | 6 | 179,999 |

Weak conversion, widening, a by-reference parameter, a fresh array
and an arithmetic body all recorded zero direct returns. String and
array arguments still made two moves through the earlier frame path.
For 131,072 shared appends, the number of counted reference-counted
handle clones fell from 393,328 to 1,792. The direct-index row retained
130,384 hits. Explicit declared rows retained 130,512, implicit rows
130,896 and per-row methods 130,516. These equal counts independently
confirm that declared row handling predates this implementation.

### Follow-up compatibility

The previous and current locked releases used the same PHP 8.5.14-dev
reference at `50207d1f5ad` and `-n`. The integrated release passed 22
focused cases, 444 optimized engine tests, formatting and all three
Clippy configurations with warnings denied. The four generator depth
checks passed without an application corpus. All 863 warm HTTP responses
and 132 FPM responses matched byte for byte. FPM shut down cleanly.
The 12 selectable call cases matched output and exit status on all
seven php-rs builds, including the diagnostic row control.

| Upstream suites | Passed | Strict differences | Skipped |
| --- | ---: | ---: | ---: |
| Added foreach, argument unpack, assignment and typing cases | 667 | 2 | 8 |
| Closures, functions and arguments | 171 | 1 | 0 |
| Control flow and return types | 310 | 0 | 8 |
| Generators and fibers | 302 | 5 | 0 |
| Arrays, SPL and GC | 1,697 | 19 | 12 |
| Total | 3,147 | 27 | 28 |

All 27 extracted scripts matched their upstream expectations on PHP,
the previous release and the new one. The two added differences were
`settype_array_nan_with_error_handler3` and
`settype_object_nan_with_error_handler3`. Their handlers insert four
random bytes as eight hexadecimal digits. Only those digits differed.
Replacing the random source in separate diagnostic copies with
`0011feff` and `cf1482c3` yielded exact output and status for each
input on all three CLIs. Both seeds for the 13 shuffle and random-key
cases also gave 26 exact matches per php-rs build. The remaining
[previous differences](#remaining-compatibility-checks) still include
clock and identity fields, memory allocation sizes and two OOM locations.
The strict verdicts above include all of these cases.

### Reversed pairs and conversion controls

Reversing the order of the binaries reproduced the shared-reference
effect at 512 elements (168.030 → 26.855 ns) and 8,192 elements
(166.565 → 23.331 ns). On the reversed direct-return pair, scalars went
from 41.728 to 24.250 ns and checked arrays from 56.000 to 33.656 ns.
Reversing the shared validation pair gave 108.333 → 105.089 ns for
aliased arrays.

The separate `forward` group checks the PHP type and total after
180,000 calls per trial. The first two columns isolate the direct
return proof. The last two compare the previous release with the first
integrated release `d1e9216a9865`, including the shared send check.

| Argument or body | Before proof | With proof | Previous | First integrated | Integrated change |
| --- | ---: | ---: | ---: | ---: | ---: |
| Exact integer | 46.667 | 23.133 | 47.239 | 23.622 | −49.99% |
| Final static | 52.789 | 27.928 | 52.150 | 26.983 | −48.26% |
| Numeric string to integer | 76.750 | 84.056 | 76.922 | 83.433 | +8.46% |
| Integer to float return | 67.178 | 75.789 | 67.639 | 74.967 | +10.83% |
| By reference | 94.072 | 98.667 | 94.117 | 93.917 | −0.21% |
| Addition in body | 46.239 | 46.439 | 46.356 | 46.300 | −0.12% |

Sharing send validation alone reduced the two conversion costs by 1.22%
and 1.50% against `455965e09088`. Both still regressed against the
previous release. The guarded leaf reserved stack space before checking
the argument and result types. Any conversion then also entered a real
frame. The next pair isolates the ordering of these checks.

On the same integrated comparison, shared references at 8,192 took
165.459 → 23.300 ns. Local scalar returns took 41.800 → 24.489 ns.
The existing declared-row timings moved between −0.58% and +0.63%.
Static array predicates improved by 3.93–4.92%, while their free-function
counterparts regressed by 1.32–2.71%. The nine literal call controls
ranged from −0.56% to +0.92%.

### Follow-up integer placement

The 5,480 fresh CLI samples include ordinary launches, 128 shuffled
environment sizes, five repetitions and peak confirmations. Every
integer checksum was 1,800,000. The previous release had a worst to
typical ratio of 1.030. In experiment order the five isolated builds
had ratios of 1.057, 1.034, 1.056, 1.048 and 1.035. The first and
third exceeded 1.05. The first integrated build had a ratio of 1.034
at 384 bytes, 14.155 ns against a typical 13.693 ns. The confirmation
median at that offset was 13.643 ns. PHP-Parser remains unmeasured on
these builds.

### Follow-up allocation and dispatch controls

The diagnostic builds counted kernel vector backing allocations in 45
input shapes. Every count was unchanged, including 250 per shared
reference process, 46 per scalar-return process and 48 per conversion
process. At 8,192 elements the shared case had 130,512 hits, 16 guard
misses, 160 storage misses and 384 polls. The index, variable, string,
row and temporary cases each had 130,384 hits, 16 guard misses, 160
storage misses and 512 polls. Each breakdown accounts for all 131,072
attempts. The time savings do not establish a reduction in allocations.

All 17 selected scripts matched the pinned output while recording
coverage separately with PCOV and Xdebug. WASI SDK 27 passed with
warnings denied. The 60 dispatch controls at 16 and 1,024 labels used
five measured samples and one warmup with 8,192 dispatches. At 1,024
uniform labels, string match and switch took 145.75 → 142.46 and
124.39 → 126.46 ns respectively. Integer match and switch took
111.45 → 113.04 and 106.20 → 105.22 ns. These mixed movements do not
establish a compiler improvement.

### Conversion guard ordering

This change was **rejected**. Moving the first operand and type checks
ahead of the common frame guards helped conversions, but also put more
work on the array predicate path. The direct pair was `d1e9216a9865`
and `7b89ffbdb6ec`. Both runs below report the same before → after
direction even when the arguments to the runner were reversed.

| Shape | Before | Reordered | Reversed before | Reversed reordered |
| --- | ---: | ---: | ---: | ---: |
| Exact integer | 24.228 | 24.411 | 24.228 | 24.406 |
| Weak input | 85.044 | 82.139 | 84.689 | 82.111 |
| Widened return | 76.294 | 73.000 | 75.828 | 72.617 |
| Local scalar | 25.111 | 26.644 | 25.122 | 26.322 |
| Static key hit | 63.078 | 65.994 | 63.117 | 65.206 |
| Function key hit | 57.989 | 61.772 | 58.200 | 61.850 |
| Function key miss | 54.383 | 57.456 | 55.067 | 57.428 |

Against the earlier `b33b74b76a78` control, the weak and widened cases
were still 4.78% and 5.83% slower. Function predicates were 8.54% and
8.47% slower for present and missing keys. Diagnostic copies counted
179,999 rejected parameter checks in the weak case and 179,999 rejected
return checks for widening. Both went from 179,999 speculative stack
reservations to zero. Each process still constructed 180,005 frames.
Exact free and static calls still omitted 179,998 and 179,999 frames.

Both arms passed 35 focused comparisons, the 12 call matrix cases and
an alternating sequence of valid inputs, coercions, boundary values and
type errors. All 100 lines and the exit status matched PHP. The reordered
binary also passed the 22-case selection, HTTP and FPM checks, generator
depth checks and three Clippy configurations. Its integer placement ratio
was 1.040. The first integrated build measured 1.051 in this sweep, above
the 1.05 gate despite its earlier 1.034. The full regression and WASI
checks were reserved for the retained implementation.

### Separate argument and array checks

The next build `d9b76d309f56` keeps the shared frame, capacity and
result guards. For a direct parameter return it obtains the PHP value
kind once and tests both masks before reserving stack slots. Undefined
values, objects, resources and references cannot pass. The array path
has its own validation and always returns a boolean. The two callers
still require matching argument counts and eligible positional sends.

The first pair isolates the split against `7b89ffbdb6ec`. Columns
three and four give an independent run with the CLI arguments swapped.
The final column measures the split against the first integrated build
`d1e9216a9865` in a separate comparison.

| Shape | Reordered | Split | Reversed reordered | Reversed split | Change vs first integrated |
| --- | ---: | ---: | ---: | ---: | ---: |
| Exact | 23.806 | 22.672 | 23.778 | 22.633 | −3.73% |
| Final static | 27.156 | 24.894 | 27.078 | 24.900 | −7.04% |
| Weak input | 80.722 | 79.356 | 80.717 | 79.006 | −5.32% |
| Widening | 71.844 | 70.294 | 71.800 | 70.156 | −5.92% |
| Static key hit | 64.300 | 62.044 | 65.117 | 62.317 | +0.84% |
| Static key miss | 60.917 | 59.067 | 60.872 | 59.400 | +1.33% |
| Function key hit | 60.278 | 58.817 | 60.117 | 59.122 | +4.29% |
| Function key miss | 56.156 | 55.767 | 56.261 | 55.667 | +4.51% |

### Full change against the previous release

These measurements compare `b33b74b76a78` to `d9b76d309f56` in
the same trial series. Each cell in the timing columns is a median
with its median absolute deviation, in ns. A positive change is slower.

| Shape | Previous | Current | Change |
| --- | ---: | ---: | ---: |
| Exact integer | 46.494 ± 0.267 | 22.894 ± 0.178 | −50.76% |
| Final static | 52.050 ± 1.056 | 25.128 ± 0.272 | −51.72% |
| Numeric string to integer | 77.511 ± 0.372 | 78.944 ± 0.294 | +1.85% |
| Integer to float return | 67.289 ± 0.294 | 70.144 ± 0.228 | +4.24% |
| Reference | 74.917 ± 0.222 | 74.906 ± 0.083 | −0.01% |
| Addition | 45.867 ± 0.267 | 46.056 ± 0.267 | +0.41% |
| Array | 50.228 ± 0.328 | 32.989 ± 0.250 | −34.32% |
| Checked array | 55.506 ± 0.444 | 33.339 ± 0.178 | −39.94% |
| Fresh array | 105.200 ± 0.411 | 105.544 ± 0.622 | +0.33% |
| Aliased array | 86.094 ± 0.344 | 85.856 ± 0.183 | −0.28% |
| String | 47.333 ± 0.494 | 28.367 ± 0.144 | −40.07% |
| Scalar | 41.611 ± 0.500 | 24.867 ± 0.150 | −40.24% |
| Static key hit | 64.833 ± 0.589 | 62.656 ± 0.778 | −3.36% |
| Static key miss | 61.133 ± 0.506 | 58.939 ± 0.367 | −3.59% |
| Function key hit | 55.822 ± 0.461 | 59.828 ± 0.644 | +7.18% |
| Function key miss | 53.050 ± 0.678 | 55.983 ± 0.817 | +5.53% |
| Direct key hit | 29.972 ± 0.317 | 30.356 ± 0.200 | +1.28% |
| Direct key miss | 26.422 ± 0.217 | 26.544 ± 0.322 | +0.46% |
| Shared reference, 512 | 167.252 ± 0.847 | 26.802 ± 0.298 | −83.98% |
| Shared reference, 8,192 | 166.069 ± 0.771 | 23.491 ± 0.259 | −85.85% |

The ten declared-row controls were within −0.66% to +0.56%, and the nine
literal dispatch controls were within −0.52% to +1.46%. The other nested
write shapes ranged from −1.83% to +0.21%. The current profile has 130,512
shared-reference append hits and 1,792 counted reference-counted clones,
down from 393,328. The shape still has 16 guard and 160 storage misses.
The exact and static forwarding probes omit 179,998 and 179,999 frames.
Both conversion cases and both negative controls omit zero.

### Split release compatibility

The locked release `d9b76d309f56` passed all three Clippy configurations,
formatting and 444 optimized engine tests. Its first HTTP and FPM checks
matched 863 and 132 responses. The 22-case selection and four generator
depth checks also passed. The 12 direct call cases matched PHP on this
binary and the reordered binary, bringing this series to nine distinct
php-rs releases and 108 successful comparisons.

| Upstream suites | Passed | Strict differences | Skipped |
| --- | ---: | ---: | ---: |
| Foreach, argument unpack, assignment and typing | 666 | 3 | 8 |
| Closures, functions and arguments | 171 | 1 | 0 |
| Control flow and return types | 310 | 0 | 8 |
| Generators and fibers | 302 | 5 | 0 |
| Arrays, SPL and GC | 1,697 | 19 | 12 |
| Total | 3,146 | 28 | 28 |

The only change to the [earlier strict differences](#follow-up-compatibility)
was `non-rep-float-as-int-extra1.phpt`. Its input includes `rand(40,42)`.
PHP printed exponent 42 in the warning and php-rs printed 41. Diagnostic
copies fixed each exponent in turn to 40, 41 and 42. All four compared
php-rs binaries matched PHP for each of the three inputs, including the
warning, integer result and exit status. The upstream file stayed intact.
The 28 extracted scripts and 26 additional seeded cases matched their
expectations on PHP, the reordered build and the split build. All statuses
agreed and all 26 seeded comparisons were byte-exact on both builds.
The unmodified verdicts above remain the compatibility record.

The original randomized PHPT was also repeated five times in isolation.
One invocation matched. Four differed in the generated exponent. The
persistent [weak transition case](../tests/cases/functions/forward_weak_transitions.php)
alternates input types at the same sites and reads the caller from a
reentrant diagnostic handler. It passed on all four binaries. Adding it
to the warm suites gave 866 identical HTTP responses and 135 identical
FPM responses with clean shutdown. The complete repository suite passed
1,544 cases, failed zero and skipped 49. WASI SDK 27 built successfully
with warnings denied.

The ignored compiler measurement passed separately. A further 60
dispatch checks compared the reordered and split builds. At 1,024
uniform labels the integer match and switch medians moved from 110.84
to 111.33 and 104.86 to 105.35 ns. The corresponding string measurements
were 143.31 → 143.92 and 125.37 → 127.32 ns.

### Repetition against the original control

We swapped the release arguments after the compatibility suites. The
percentages below use the same denominator in both runs. Each reports
the split release relative to `b33b74b76a78`.

| Call | First | Reversed |
| --- | ---: | ---: |
| Exact integer | −50.76% | −51.73% |
| Final static | −51.72% | −53.33% |
| Local scalar | −40.24% | −40.03% |
| Numeric string to integer | +1.85% | +2.68% |
| Integer to float return | +4.24% | +4.30% |
| By reference | −0.01% | −0.33% |
| Addition in body | +0.41% | −0.04% |
| Function key hit | +7.18% | +4.96% |
| Function key miss | +5.53% | +5.95% |

The improved forwarding times and the conversion and predicate costs
repeat in both orders. VM3a and VM3c remain partial. The relative
frequency of these calls in unchanged programs has not been measured
on this build. The 5× decision still requires at most 20% of baseline
time on the preselected application mix.

### Split release allocation and placement

The split and reordered diagnostic copies had identical backing
allocation counts in all 45 shapes. The parameter and result conversion
controls each retained 179,999 early rejections, zero speculative
reservations and 180,005 real frames per process. All 18 scripts passed
with PCOV and again with Xdebug enabled, including the reentrant weak
transition case.

The first placement sweep used five CLIs and 3,375 launches. Each build
ran at 128 offsets with five measurements per offset, ordinary launches
and peak checks. The following times are ns per packed integer read.
The first three php-rs rows correspond to the previous release, the first
integration and the rejected ordering.

| Build | Ordinary | Typical | Worst | Offset in bytes | Worst / typical | Peak recheck |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `b33b74b76a78` | 13.807 | 13.650 | 14.530 | 8,960 | 1.064 | 13.470 |
| `d1e9216a9865` | 13.557 | 13.686 | 14.477 | 12,672 | 1.058 | 13.848 |
| `7b89ffbdb6ec` | 13.665 | 13.580 | 14.175 | 2,688 | 1.044 | 13.548 |
| `d9b76d309f56` | 14.225 | 13.718 | 14.627 | 3,712 | 1.066 | 13.583 |
| PHP | 5.181 | 5.208 | 5.330 | 13,184 | 1.024 | 5.172 |

The split build's widest band within 95% of the slowest point stretched
from 2,048 to 2,304 bytes. Its individual peak did not reproduce at
3,712 bytes. The observed worst ratio still exceeds 1.05 and the ordinary
median was higher than the previous release's.

An independent three-CLI sweep added 1,980 launches. The split release
had an ordinary median of 13.568 ns, typical 13.710 ns, worst 14.355 ns
at 7,552 bytes and a peak recheck of 13.633 ns. Its 95% band moved to
6,912–8,192 bytes. The ratio was 1.047 against 1.028 for the previous
release and 1.028 for PHP. The previous release's ordinary median was
13.765 ns. All 5,355 launches in the two sweeps returned 1,800,000.
Ordinary placement changed direction and the first sweep exceeded the
limit. N1 and N2 stay open, including PHP-Parser, Linux and workers on
the same build.

The local evidence archive `target/performance-followup.wtNG79Kj.zip`
contains the independent patches, raw samples, per-stage binary hashes,
diagnostic drivers and test verdicts. The `early` directory records the
rejected ordering and `split` records the current candidate. The
`base-final` patch starts at the previous integrated working tree.

## Return conversion and frame capacity

This series addresses the [repeated conversion and predicate costs](#repetition-against-the-original-control).
The starting CLI is `d9b76d309f56`. The older control `b33b74b76a78`
predates direct parameter returns. We keep the two comparisons separate.
No framework is used in these timings. Each
[isolated pair](../tests/bench/architecture_pairs.py) rotates and
reverses two releases and PHP 8.5.14-dev at `50207d1f5ad`. Each input
has one warmup and 15 measured processes per CLI with `-n`. The driver
checks exit status, stderr, and the reported PHP result before accepting
a sample. Times are median ns per operation. Changes use the first
binary as denominator, with lower times preferred.

### VM3a integer widening

The `d9b76d309f56` → `95a4a82771f5` pair checks the operand kind
against both declared masks. If both accept the incoming kind, the
existing direct return applies. Otherwise an integer can become a
double when the parameter accepts an integer or double and the result
accepts a double. This covers widening at either verification point
and preserves an integer if both unions accept it. An input widened to
a double and then required to return an integer still needs both ordinary
checks. All other frame, result, observer, reference and call guards stay
in place.

| Probe | Before | Widening | Change |
| --- | ---: | ---: | ---: |
| Integer to float return | 68.661 | 22.044 | −67.89% |
| Exact integer | 22.050 | 22.178 | +0.58% |
| Static integer | 24.300 | 24.372 | +0.30% |
| Weak input | 77.589 | 78.683 | +1.41% |
| By reference | 73.233 | 73.606 | +0.51% |
| Addition in body | 44.589 | 44.678 | +0.20% |

### VM3a numeric strings

The `95a4a82771f5` → `c771d2667c77` pair adds only the weak
integer-string conversion proof. The argument uses the caller's
strictness. The result uses the defining function's strictness. The
conversion target must be an integer, optionally nullable. The guard
rejects callable checks and requires a full numeric parse. The
[conversion probe](../tests/bench/return_conversions.php) checks the
type as well as the accumulated value after 180,000 calls.

| Probe | Widening | Numeric strings | Change |
| --- | ---: | ---: | ---: |
| Numeric string argument | 78.722 | 24.233 | −69.22% |
| Numeric string return | 74.606 | 27.094 | −63.68% |
| Nullable integer | 82.317 | 27.222 | −66.93% |
| Static numeric return | 79.261 | 29.494 | −62.79% |
| Exact decimal string | 87.417 | 97.378 | +11.39% |
| Two conversions | 104.628 | 103.150 | −1.41% |

The first version parsed `"7.0"` as a double and rejected it. The
ordinary receive then repeated the parse. The additional cost on that
control required a separate correction.

### VM3a contiguous stack capacity

The pair `c771d2667c77` → `f888b69cc2c5` isolates the cost of
reserving and releasing a stack range that the callee never uses. The
kernel reads the active segment's contiguous tail. A missing segment,
zero slots, a frame above 512 slots or insufficient space forces ordinary
entry. A hole below the current stack pointer cannot supply an incoming
frame. The capacity result grants no ownership of the slots. Only
non-reentrant value reads use it, and the callee still needs to pass
the existing observer, stack limit, frame vector and destination checks.

| Probe | Reserve and release | Check capacity | Change |
| --- | ---: | ---: | ---: |
| Static key hit | 62.022 | 59.589 | −3.92% |
| Static key miss | 58.256 | 55.600 | −4.56% |
| Function key hit | 58.194 | 55.094 | −5.33% |
| Function key miss | 55.283 | 51.217 | −7.36% |
| Exact argument | 22.344 | 20.056 | −10.24% |
| Widened result | 22.306 | 19.983 | −10.41% |
| Checked array | 32.922 | 30.539 | −7.24% |
| Local scalar | 24.461 | 22.272 | −8.95% |
| Fresh array control | 104.189 | 104.028 | −0.15% |
| By-reference control | 74.450 | 74.328 | −0.16% |

### VM3a exact decimal strings

The pair `f888b69cc2c5` → `4e6f810cf75b` admits a parsed double
only if it is in the integer range and converting it to an integer
and back reproduces the double. The range test matters because
`i64::MAX` rounds up as a double. A fraction which would issue a
precision diagnostic must run in the original frame. An exact decimal
string went from 97.578 to 30.239 ns (−69.01%). The two-conversion
control went from 104.106 to 104.483 ns (+0.36%). Nullable integer
inputs went from 24.872 to 25.106 ns (+0.94%).

### Return conversion exception ordering

The final pair `4e6f810cf75b` → `1b41886d4e06` contains a compatibility
fix in `Vm::coerce_return`. The pinned engine calls
`verify_return_error` after a failed type check even when the conversion
itself threw (`vm_def.h`, handler 124, and `execute.c:1421–1435`).
The normal exception path attaches the earlier exception as the previous
one. Parameter verification propagates the original exception directly.
Bailout and exit still take priority.

The [exception test](../tests/cases/functions/return_conversion_exception.php)
prints the complete chain, messages and lines. The baseline and four
intermediate builds omitted five outer type errors. The final build
matches all 25 lines, including two failed object casts. All six releases
also match the [77-line conversion test](../tests/cases/functions/forward_conversion_edges.php),
which changes caller and callee strictness independently and exercises
union types, callable values, static targets, embedded nulls, exact
decimals, overflow, very large exponents and both integer limits.
The 12 call-lowering comparisons on each of the six releases also
matched merged output and status in all 72 comparisons.

### Integrated return measurements

The following pair is `d9b76d309f56` → `1b41886d4e06`. The columns
show median and median absolute deviation in ns.

| Probe | Previous | Integrated | Change |
| --- | ---: | ---: | ---: |
| Weak input | 78.406 ± 0.428 | 21.961 ± 0.156 | −71.99% |
| Widened return | 69.850 ± 0.183 | 20.289 ± 0.139 | −70.95% |
| Exact input | 22.589 ± 0.233 | 20.044 ± 0.111 | −11.26% |
| Exact static input | 24.622 ± 0.150 | 22.233 ± 0.106 | −9.70% |
| Widened input | 70.550 ± 0.472 | 20.072 ± 0.267 | −71.55% |
| Float parameter, union result | 72.417 ± 0.283 | 20.189 ± 0.178 | −72.12% |
| Integer retained by union | 22.433 ± 0.161 | 20.256 ± 0.278 | −9.71% |
| Weak return | 75.756 ± 0.500 | 25.072 ± 0.178 | −66.90% |
| Nullable integer | 81.544 ± 0.400 | 25.228 ± 0.272 | −69.06% |
| Exact decimal | 87.494 ± 0.411 | 30.544 ± 0.350 | −65.09% |
| Static widening | 77.911 ± 0.356 | 22.539 ± 0.211 | −71.07% |
| Static weak return | 80.067 ± 0.556 | 27.306 ± 0.200 | −65.90% |
| Static key hit | 61.856 ± 0.383 | 59.044 ± 0.511 | −4.54% |
| Static key miss | 58.156 ± 0.294 | 55.650 ± 0.228 | −4.31% |
| Function key hit | 58.544 ± 0.589 | 54.900 ± 0.450 | −6.23% |
| Function key miss | 55.433 ± 0.339 | 51.517 ± 0.333 | −7.07% |
| Local scalar | 24.583 ± 0.178 | 22.383 ± 0.139 | −8.95% |
| Checked array | 32.800 ± 0.189 | 30.906 ± 0.156 | −5.78% |
| By reference | 74.361 ± 0.572 | 74.744 ± 0.289 | +0.52% |
| Two conversions | 104.722 ± 0.700 | 104.739 ± 0.917 | +0.02% |
| Addition in body | 45.511 ± 0.511 | 45.661 ± 0.306 | +0.33% |
| Fresh array | 104.861 ± 0.461 | 104.567 ± 0.383 | −0.28% |
| Direct key hit | 29.750 ± 0.206 | 30.861 ± 0.311 | +3.73% |
| Direct key miss | 26.211 ± 0.106 | 27.328 ± 0.317 | +4.26% |

The nine literal call controls ranged from −0.64% to +0.72%. Nested
writes ranged from −0.83% to +1.88%, with shared references at 8,192
moving from 23.361 to 23.384 ns. Declared rows ranged from −1.14% to
+1.92%. These are controls for the call changes.

A separate comparison against `b33b74b76a78` measured 76.700 → 22.128 ns
on the weak input and 67.422 → 20.383 ns on the widened return.
Free-function predicate hits and misses went from 55.161 to 54.933 ns
and 51.594 to 51.428 ns respectively. These differences are small.
Direct key checks increased by 2.35% and 3.24% in this comparison.
The direct controls do not call a forwarding wrapper.

### Frame counts and safety checks

Only the profiling binaries have the new counters. The weak input
and widened return each removed 179,997 of 180,005 constructed frames
per process. Static receive and return each removed 179,998. The weak
input reduced counted string clones from 366,726 to 6,732. The numeric
return probe went from 546,759 to 6,768. The unchanged integer union,
two-step conversion, aliased argument and arithmetic body all recorded
zero new conversion shortcuts. The existing direct-return counts
remained unchanged across all shapes. No call is omitted solely on
the basis of the return type.

Six separate diagnostic builds counted stack reservations, capacity
checks and backing allocations in the kernel vector implementation.
For every one of the 27 inputs, reservations in `c771d2667c77` equalled
checks in `f888b69cc2c5`. The vector allocation count for each input
was identical across all six builds. The final two builds agreed on
every counter. The decimal shortcut was introduced after the capacity
pair, so its first two columns are both zero.

| Input | Reservations before | Checks after | Integrated frames | Vector allocations |
| --- | ---: | ---: | ---: | ---: |
| Function key hit | 357,895 | 357,895 | 2,109 | 48 |
| Function key miss | 357,895 | 357,895 | 2,109 | 48 |
| Direct key hit | 0 | 0 | 4 | 48 |
| Weak input | 179,997 | 179,997 | 8 | 48 |
| Widened return | 179,997 | 179,997 | 8 | 48 |
| Exact decimal | 0 | 0 | 8 | 60 |
| Two conversions | 0 | 0 | 180,005 | 60 |
| Checked array | 179,998 | 179,998 | 7 | 46 |

These counts distinguish the elimination of frame construction and
stack bookkeeping from heap savings. They cover the measured vector
allocations only. The diagnostic binaries were excluded from timings.

### ARM64 integer result locations

The measured macOS releases all have four selected integer dereference
calls in the non-profiled interpreter loop. Two form their result
addresses at SP + 0x1e0. The other two use x29 − 0xa0, which is
SP + 0x720 after the prologue. A static check of all 1,024 possible
16-byte stack pointer residues on 16 KiB pages found no split in
the selected 16-byte transfers at 0x1e0, 0x720, 0x740 or 0x610 or
in the neighboring eight-byte accesses at 0x720 and 0x727. As positive
controls, the historical offsets 0x1f8 and 0x1ef still cross at
residues 0x3e00 and 0x3e10 respectively. This checks those instructions
only. The placement sweeps remain necessary.

### Reversed return pairs

An independent run swapped the release arguments after compatibility
testing. All percentages below report the later release relative to
the earlier one. Rows tagged integrated compare the current candidate
with `d9b76d309f56`. The other rows change one component at a time.

| Pair and probe | First run | Reversed before, ns | Reversed after, ns | Reversed change |
| --- | ---: | ---: | ---: | ---: |
| Widening, integer result to float | −67.89% | 70.367 | 22.678 | −67.77% |
| Integer string, weak input | −69.22% | 79.983 | 24.694 | −69.13% |
| Integer string, decimal control | +11.39% | 89.083 | 99.317 | +11.49% |
| Capacity, function key hit | −5.33% | 58.967 | 55.239 | −6.32% |
| Capacity, function key miss | −7.36% | 55.350 | 51.600 | −6.78% |
| Exact decimal correction | −69.01% | 98.406 | 30.689 | −68.81% |
| Integrated, weak input | −71.99% | 78.667 | 22.106 | −71.90% |
| Integrated, widened result | −70.95% | 69.856 | 20.211 | −71.07% |
| Integrated, decimal control | −65.09% | 87.822 | 30.678 | −65.07% |
| Integrated, function key hit | −6.23% | 58.883 | 55.144 | −6.35% |
| Integrated, function key miss | −7.07% | 55.233 | 51.211 | −7.28% |
| Integrated, direct key hit | +3.73% | 29.983 | 30.772 | +2.63% |
| Integrated, direct key miss | +4.26% | 26.583 | 27.161 | +2.17% |

The older `b33b74b76a78` comparison also repeated the direct key cost,
with a 3.45% increase on hits and 3.12% on misses. Wrapped hits improved
by 0.62% and misses regressed by 0.66% in this order. The mixed small
differences on the wrappers do not establish a gain against that binary.

### Return series compatibility

All six builds passed the same 35 focused cases. The integrated release
also passed 25 selected cases, 1,546 repository cases with 49 skips,
445 optimized engine tests and the separate compiler measurement.
The stack test filled the contiguous tail, freed an interior reservation,
then verified that a one-slot request could only succeed after releasing
the top. The warm suites matched 872 HTTP responses and 141 FPM responses
with a clean shutdown. Formatting, all three Clippy configurations, the
locked release and WASI SDK 27 builds passed. Generator profiling at
depths 0, 1, 8 and 64 passed without an application corpus.
For each of 20 files, PCOV and Xdebug independently recorded executed
lines in the target file. All 40 runs preserved the reference output
and exit status, including the two new conversion cases.

The pinned upstream comparison repeated the [same selection and
verdicts](#split-release-compatibility) with 3,146 passes, 28 strict
differences and 28 skips. The failed and skipped file sets were identical.
All 28 extracted files matched their upstream expectations on the reference
and both releases. The 26 additional seeded cases matched exactly. The
fixed random-byte and exponent diagnostics passed again. These follow-up
results do not change the strict verdicts.

The 60 literal-dispatch controls used five repetitions at 16 and 1,024
labels. At 1,024 labels, first-hit integer match and switch took
105.35 → 105.10 and 100.95 → 100.71 ns respectively. Uniform integer
dispatch took 111.82 → 114.87 and 105.59 → 105.83 ns. First-hit string
match and switch took 110.60 → 110.11 and 105.71 → 107.06 ns. Uniform
string dispatch took 143.31 → 144.53 and 125.61 → 126.10 ns.

### Return series native placement

The first Apple Silicon sweep included every intermediate release, the
baseline, the integrated build and PHP. The second used just the two
endpoints and PHP. Each covered 128 shuffled environment sizes at 128-byte
intervals, five samples per placement and ordinary launches without
padding. The 4,795 and 1,995 launches all returned 1,800,000. Times below
are ns per packed integer read. Each width is the end minus the start
of the widest contiguous run at or above 95% of the observed maximum.

| Sweep | Build | Ordinary | Typical | Worst | Worst offset | Ratio | Width | Repeat at worst |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| First | Previous | 13.703 | 13.703 | 14.242 | 2,816 | 1.039 | 2,176 | 13.730 |
| First | Integrated | 13.627 | 13.681 | 14.190 | 14,720 | 1.037 | 4,992 | 13.568 |
| Second | Previous | 13.410 | 13.688 | 14.490 | 9,088 | 1.059 | 768 | 14.085 |
| Second | Integrated | 13.607 | 13.672 | 14.275 | 4,736 | 1.044 | 896 | 13.588 |

The four intermediate ratios were 1.038, 1.029, 1.050 and 1.037
in implementation order, rounded to three decimals. The integrated
maximum moved between runs, and neither worst offset reproduced in
the confirmation sample. Both current integer ratios fell below 1.05.
Ordinary placement changed direction. Neither this result nor the
static page check establishes the PHP-Parser gate.

The macOS worker sweep used fresh single-worker servers and counted
1,320 HTTP 200 responses with the same expected sum. Each timing is the
script loop, excluding server startup and transport.

| Worker | Ordinary | Empty padding | Typical | Worst | Offset | Ratio | Repeat at worst |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Previous | 213.343 | 211.438 | 212.459 | 217.825 | 4,224 | 1.025 | 212.413 |
| Integrated | 210.540 | 211.940 | 211.814 | 215.058 | 1,792 | 1.015 | 213.220 |

The ordinary worker medians were 212.610 and 214.450 ns on repeat.
This reversed their order. No ordinary-launch gain is credited.

The Linux container rebuilt the two endpoints with Rust 1.100.0.
Both passed 15 targeted cases against PHP 8.5.14-dev. The integrated
build also passed the new return exception test. All 1,995 launches
returned 1,800,000. Both 95% bands covered 0 through 16,256 bytes.

| Linux release | Ordinary | Typical | Worst | Offset | Ratio | Repeat at worst |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Previous `fbfa7b657321` | 14.156 | 14.212 | 14.459 | 5,248 | 1.017 | 14.183 |
| Integrated `cbdd193a54be` | 14.144 | 14.184 | 14.609 | 14,080 | 1.030 | 14.327 |

Both Linux ratios were below 1.05, with a higher ratio in the integrated
build. The small ordinary difference needs replication. The integer
results leave the separate PHP-Parser requirement open.

### Direct array key controls

The direct loop executes `is_array` and `array_key_exists`. Neither
input reached `try_value_leaf` in any diagnostic build. The first-order
measurements below compare each stage to its immediate predecessor.
Each pair had its own baseline run, so the percentages cannot be added
to recover the end-to-end change.

| Isolated change | Direct hit | Direct miss |
| --- | ---: | ---: |
| Widening | +1.13% | +0.95% |
| Numeric strings | −0.37% | −0.61% |
| Capacity check | −0.96% | −1.58% |
| Exact decimal | +1.96% | +2.66% |
| Exception ordering | −0.44% | +0.18% |

The ARM64 mnemonic sequences for the interpreter loop, `type_check`,
`op_array_key_exists` and `array_key_exists_fast` each matched across
all six releases. The last three symbols moved by 0x240 bytes between
the endpoints. The `try_function_at` symbol range grew from 1,600 to
1,680 disassembled instructions including padding. Comparing mnemonics
does not check operands, address placement or dynamic execution cost.
These observations leave the cause of the direct regression open.

To test sensitivity to argument and environment size, another run used
equal-length paths for the two releases, an ordinary launch and 16
shuffled `ZZPAD` lengths from 0 to 15,360 bytes in 1,024-byte steps.
Each placement and input used 15 timed runs of each release and the
reference after warmup. All 34 controls returned the expected sum.

| Input | Ordinary before | Ordinary after | Ordinary change | Median padded change | Padded range | Slower placements |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Hit | 29.756 | 30.933 | +3.96% | +2.79% | +0.89% to +4.56% | 16/16 |
| Miss | 26.300 | 27.272 | +3.70% | +2.62% | +0.92% to +4.13% | 16/16 |

The regression persisted across the sampled placements. The 16-offset
control tests this particular loop. The N1 integer sweep above still
uses its full 128 offsets and independent confirmations.

### Shared conversion helper

We tested moving the numeric string guards and parse into one shared
function. The ordinary and static dispatch symbol ranges each shrank
by 128 bytes. The new helper occupied 212 bytes, leaving a 44-byte
reduction across those three ranges including padding. Both builds
passed 35 focused cases, four additional call and conversion cases
and the direct transition comparison.

The first trial compared the workspace release with the separate
prototype build. Direct hits improved by 1.24% and 3.91% in the two
orders, but weak returns slowed by 4.11% and 4.36%. To isolate the
code change, the inline control was rebuilt in the prototype directory
using the same Cargo command, sources and settings as the prototype
except for the helper patch. Both executable names had eight bytes.
The following table compares that control `25be922951bd` with the
shared helper `5fba6ce2e66a`. Both columns use the inline time as
denominator.

| Probe | First order | Reversed order |
| --- | ---: | ---: |
| Direct hit | +0.11% | +0.61% |
| Direct miss | −0.65% | −0.40% |
| Weak input | +2.62% | +2.52% |
| Weak return | +4.64% | +3.67% |
| Exact decimal | +2.78% | +1.81% |
| Static weak return | +3.62% | +2.76% |

The two integer sweeps returned the expected sum on all 1,995 and
1,980 launches. The second sweep confirmed three distinct offsets
because the helper's worst offset was zero, already included in the
confirmation set. The matched ordinary medians were 13.678 and 13.613
ns, with worst/typical ratios of 1.035 and 1.028. The selected ARM64
transfers fit at all 1,024 stack residues on both builds.

As a control, the unchanged inline sources built in the prototype
directory measured 1.70% and 3.79% faster on direct hits and 2.77%
and 2.28% faster on misses than the workspace release. We checked
the source trees, Cargo manifests, lockfile and build configuration.
The workspace build selected the full workspace and the prototype
build selected the two CLI binaries. This comparison cannot identify
which build difference caused the shift. It shows why an improvement
between these binaries cannot be attributed to the helper alone.
We rejected the helper because the matched runs retained a cost on
all four conversion controls and failed to improve direct hits.
The workspace regression remains open.

### Return series evidence

The local archive `target/performance-returns.Z5Xsnpir.zip` includes
the four initial Rust files, five incremental patches, the combined
patch, test drivers, raw timing samples, compatibility logs, binary
hashes and a checksum manifest. The main series contains 40 groups
with 287 input comparisons. The separate `out-of-line` directory
contains the rejected patch and 19 groups with 132 input comparisons,
including the same-source rebuilds. The 34 placement controls are
recorded separately. No application timing is credited to this series.

## Resolved key predicates

This C4 and VM3 follow-up addresses the [direct regression](#direct-array-key-controls).
The compiler already emits `ArrayKeyExists` after resolving the internal
target. Previously even a successful query on two locals left the pure
dispatch loop. The new path borrows CVs and literals, checks the result
slot and pending events, and charges one timer tick. It calls the same
key lookup as ordinary dispatch, including PHP's integer-string rules
and the distinction between an absent key and a null element. The
normal handler retains both operands when the query needs a diagnostic.
Temporary inputs still use the original release order. No new call
cache or request-specific fact is stored in the compiled code.

All four builds used `cargo build --release --locked` from the same
workspace. Each pair used a fresh invocation of
[architecture_pairs.py](../tests/bench/architecture_pairs.py) with
the pinned PHP CLI, a warmup and 15 measured processes per input and
binary. The reverse run exchanged the two release arguments. Both
percentage columns use the earlier build as denominator. Times are
median ns per iteration. Each process checked its sum after 180,000
iterations. Profiled binaries ran separately.

| Build | SHA-256 prefix | Parent | Decision |
| --- | --- | --- | --- |
| Previous | `1b41886d4e06` | | Same binary as the return series |
| Borrow | `3abb677e5afe` | Previous | Retain the borrowed query, fix the reference fallback |
| Forward | `06a2e6a907aa` | Borrow | Reject general boolean forwarding |
| Integrated | `2de1001c4064` | Borrow | Reuse the existing read-only reference query |

### Isolated key tests

| Pair and input | Before | After | Change | Reversed change |
| --- | ---: | ---: | ---: | ---: |
| Previous → Borrow, direct hit | 29.944 | 23.272 | −22.28% | −21.70% |
| Previous → Borrow, direct miss | 26.328 | 20.239 | −23.13% | −25.29% |
| Previous → Borrow, reference hit | 23.550 | 25.928 | +10.10% | +9.05% |
| Previous → Borrow, reference miss | 20.089 | 22.344 | +11.23% | +10.69% |
| Borrow → Forward, direct hit | 24.089 | 23.261 | −3.44% | −3.03% |
| Borrow → Forward, direct miss | 20.633 | 19.567 | −5.17% | −3.17% |
| Borrow → Forward, conditional hit | 15.078 | 16.800 | +11.42% | +9.71% |
| Borrow → Forward, literal array hit | 14.744 | 16.006 | +8.55% | +8.09% |
| Borrow → Integrated, reference hit | 26.261 | 17.567 | −33.11% | −32.55% |
| Borrow → Integrated, reference miss | 22.850 | 14.189 | −37.90% | −37.98% |
| Borrow → Integrated, direct hit | 23.839 | 24.050 | +0.89% | +0.51% |
| Borrow → Integrated, direct miss | 20.600 | 20.494 | −0.51% | −0.32% |

Forward tried to pass the result of a type or key check directly to
an adjacent boolean consumer or assignment. Its branch and literal
regressions repeated in both orders. The integrated release excludes
that change. The reference correction allows the existing query to
borrow a reference cell only for the duration of the lookup. No borrow
is held when the VM writes the result or reenters a diagnostic handler.

### Integrated key tests

The first two rows use [the original direct loop](../tests/bench/array_predicate_edges.php).
The [additional consumers](../tests/bench/key_consumers.php) vary the
destination and input shape. All rows below compare Previous with
Integrated.

| Input | Previous | Integrated | Change | Reversed change |
| --- | ---: | ---: | ---: | ---: |
| Direct hit | 30.833 | 24.011 | −22.13% | −22.10% |
| Direct miss | 27.378 | 20.600 | −24.76% | −23.08% |
| Assignment | 24.339 | 17.417 | −28.44% | −28.27% |
| Conditional | 22.694 | 15.472 | −31.82% | −32.27% |
| Negation | 24.683 | 18.183 | −26.33% | −26.27% |
| Left operand of AND | 31.483 | 24.950 | −20.75% | −21.61% |
| Literal array | 21.744 | 14.567 | −33.01% | −33.19% |
| Reference hit | 24.494 | 17.689 | −27.78% | −27.71% |
| Reference miss | 20.728 | 14.000 | −32.46% | −32.45% |

Against the older `d9b76d309f56` control, direct hits improved by
18.74% and 18.59%, and misses by 21.20% and 21.35%. An independent
placement run used equal-length executable paths, unpadded launches
and the same 16 shuffled environment lengths as the previous study.
Ordinary hits and misses improved by 21.43% and 24.32%. All 16 padded
placements improved for both inputs. Median improvements were 21.49%
on hits and 24.35% on misses. The observed ranges were 20.62–22.25%
and 23.61–25.10% respectively.

In the integrated profile, 179,649 direct queries stayed in the pure
loop and 351 reached the general handler. The same split held for
the reference inputs. Borrow alone had sent all 180,000 reference
queries to the general handler. The profile's ordinary temporary
write counter excludes stores made directly by the pure loop.
Its decrease does not measure allocation savings.

### Key compatibility checks

Each of the four releases passed 44 focused differential files, 12
separate call comparisons, 875 warm HTTP comparisons and 144 FPM
responses. The [new case](../tests/cases/arrays/borrowed_key_predicates.php)
checks repeated transitions, short-circuit effects, references,
same-local assignments and an error handler that replaces both inputs
before throwing. Separate direct checks with disabled and redefined
functions, namespace shadowing, an exception and a timer transition
matched the pinned CLI output and status on all four builds.

The locked integrated build passed formatting, all three workspace
Clippy configurations, 445 optimized engine tests, a separate compiler
measurement, WASI SDK 27 and 1,547 repository cases with 49 skips.
PCOV and Xdebug each recorded executed lines and preserved the reference
output on 23 cases. The pinned upstream selection yielded 3,148 passes,
26 strict differences, 28 skips and zero stale results. No new file
differed. The two previously differing files that matched this time
were `array_rand.phpt` and `non-rep-float-as-int-extra1.phpt`. Both
draw random inputs, so this movement earns no compatibility credit.
Replaying all 28 previously differing files on the pinned PHP CLI
and both endpoints matched the expected outputs and exit statuses.
The 26 seeded controls also matched byte for byte. The float conversion
probe passed for each of the three possible exponents. These controls
do not change the strict verdicts.

### Short dispatch and generator controls

The remaining 56 paired controls covered return conversions, argument
forwarding, local transfers, constant calls, declared rows and nested
writes. Changes ranged from −4.36% to +1.45% against `1b41886d4e06`.
The dispatch run used the same endpoints and PHP, with five measured
processes after a warmup at 4, 6, 8, 16 and 1,024 labels. The 150
inputs include integer and string match, switch and map controls for
first, last, missing, skewed and uniform probes. The archive retains
per-process loop time, wall time, peak RSS and checksums.

| Selected site | First hit before → after, ns | Uniform before → after, ns |
| --- | ---: | ---: |
| Integer match, 4 | 104.74 → 102.78 | 115.60 → 115.48 |
| Integer switch, 6 | 101.44 → 98.51 | 102.17 → 101.81 |
| Integer match, 8 | 103.76 → 106.69 | 107.91 → 106.45 |
| String switch, 6 | 100.46 → 102.42 | 119.38 → 119.63 |
| String match, 8 | 108.03 → 107.79 | 133.79 → 132.45 |
| Integer match, 1,024 | 105.35 → 105.22 | 112.92 → 109.99 |
| String match, 1,024 | 110.35 → 109.38 | 144.17 → 145.75 |

First hits moved in both directions. There was no table at four
labels. At 1,024 labels the compiler measurement recorded two peak
live values and 4,216 integer or 49,272 string table bytes. Integer
and string switch compilation took 163,333 and 237,625 ns for 3,076
ops and two slots. Match took 173,083 and 248,167 ns for 4,102 ops
and three slots. These measurements apply to this compiler probe.

For G4 the earlier pre-lazy build `a16e4f0e672e` was compared with
the integrated release. This is a cumulative comparison. The separate
[G2 pair](#repeated-depth-controls) isolates bounded dispatch. Each
of two opposite orders used 21 measured processes per input and CLI.
Each slope uses median ns per item at depths 0, 1, 8 and 64.

| Placement | First slope before → after | Reverse slope before → after |
| --- | ---: | ---: |
| Add first | 1.9806 → 0.0556 | 1.9880 → 0.0589 |
| Add second | 2.0187 → 0.0494 | 2.0117 → 0.0488 |
| Multiply first | 1.9795 → 0.0715 | 1.9769 → 0.0641 |
| Multiply second | 2.0208 → 0.0542 | 2.0042 → 0.0596 |

The smallest slope reduction was 96.39%. For multiplication second
at depth 64 the median/p95/p99 changed from 168.95/176.64/177.61 to
41.38/44.43/46.88 ns and from 168.33/175.90/176.76 to 41.50/46.75/47.36
ns. With 21 repetitions p99 is the maximum. Depth-zero medians moved
from 37.60 to 37.23 and from 37.72 to 36.99 ns. At depth 512 peak
RSS medians were unchanged at 26,574,848 bytes in one series and
fell by 49,152 bytes in the other. Startup changed direction at
21.205 → 21.105 and 20.984 → 21.225 ms. The slope evidence alone
cannot establish the normal Twig rendering requirement.

### Predicate series native placement

The four macOS releases retained the [selected ARM64 result locations](#arm64-integer-result-locations).
All six checked accesses fit at all 1,024 possible stack residues.
The historical positive controls crossed the page as expected. Fresh
CLI processes used 128 shuffled environment sizes, five repetitions,
a separate ordinary launch and confirmation at the observed peaks.
Every one of the 3,375 macOS and 1,995 Linux processes returned
1,800,000. Times are ns per packed read. Width is the extent in bytes
of the widest contiguous run at or above 95% of the worst median.

| Platform and build | Ordinary | Typical | Worst | Offset | Ratio | Width | Repeat |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| macOS Previous | 13.588 | 13.726 | 14.207 | 9,728 | 1.035 | 4,864 | 13.853 |
| macOS Borrow | 13.393 | 13.475 | 13.780 | 12,160 | 1.023 | 16,256 | 13.585 |
| macOS Forward | 13.258 | 13.236 | 13.675 | 12,800 | 1.033 | 16,256 | 13.255 |
| macOS Integrated | 13.385 | 13.275 | 13.758 | 12,288 | 1.036 | 2,816 | 13.333 |
| Linux Previous `d9d526fafb0f` | 14.431 | 14.220 | 15.780 | 12,800 | 1.110 | 0 | 14.248 |
| Linux Integrated `3459ce1d1e93` | 13.512 | 13.422 | 13.869 | 9,856 | 1.033 | 5,376 | 13.427 |

The Linux baseline peak failed to reproduce. Both Linux builds passed
17 targeted comparisons against PHP 8.5.14-dev. The integrated build
also passed the return exception case. The integer ratios for the
integrated builds fall below 1.05 on both platforms.

The macOS worker sweep checked 1,320 HTTP responses. Previous and
Integrated had worst/typical ratios of 1.016 and 1.014. The first
ordinary medians were 211.950 and 222.605 ns. The immediate repeat
gave 211.680 and 212.690 ns. Two additional series alternated fresh
single-worker servers using equal-length executable names. Each
discarded one warmup per build and measured 31 ordinary launches per
build. All 128 responses, including warmups, returned HTTP 200 and
the expected sum. The results were 211.428 → 211.608 and 210.783 →
211.045 ns (+0.09% and +0.12%). Both gaps were smaller than the
respective median absolute deviations. We retain the initial slower
sample and claim no worker speedup.

### Predicate series evidence

The subsequent [framework comparisons](performance-framework-results.md)
use the same four releases and the archived architecture controls. The
[implementation checklist](performance-implementation-checklist.md)
tracks the outstanding gates. The integrated direct-key improvement
did not produce a repeatable nine-program improvement over its parent.

The local archive `target/performance-predicates.a7j463Cu.zip` includes
the initial sources for the two changed Rust files, four independently
checked patches, binary hashes, trial inputs, measurements, test
verdicts, and a SHA-256 manifest. The two paths from the borrowed
implementation lead to the rejected forwarding build and the integrated
reference fix respectively. Use the direct base-to-integrated patch
to reproduce both retained changes in one step.
