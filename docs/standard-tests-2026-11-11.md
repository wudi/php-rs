> Historical PHP 8.5.12 baseline. The active target was subsequently upgraded to
> PHP 8.5.14-dev; see [the upgrade report](php-8.5.14-upgrade.md).

# Standard test failure triage (2026-11-11)

Reference: `/opt/homebrew/bin/php -n`, PHP 8.5.12. Scope: the 52 PHPT files
supplied in the task. The php-src checkout includes newer behavior than this
reference binary. Acceptance remains merged output **and exit status** matching
the reference, rather than blindly implementing every current EXPECT section.

## Changes

- Honor `fopen`'s include-path argument without treating a remote `file://`
  authority as a local pathname; reject NUL bytes in both `tempnam` arguments.
- Return the user filter's consumed byte count. Reject `pclose` while a filter
  callback holds the stream, instead of panicking on its active RefCell borrow.
- Close process pipes on implicit process-resource destruction and on cached
  `proc_close` paths; match the invalid-mode warning text.
- Connect UDP sockets without first binding a wildcard address. An independent
  Python/Rust probe reproduced Darwin errno 49 with wildcard bind and successful
  loopback sends without it. Preserve nonblocking and close-on-exec fd flags.
- Probe socket liveness without consuming bytes or blocking in `feof`, including
  unrecoverable socket errors. Route DOM HTTP file input through PHP streams,
  preserving the parser input filename for relative resolution and diagnostics.
- Add stdin script execution, explicit INI loading/scanning and INI file queries.
  Apply already-parsed configuration values without evaluating them twice.
- Implement cached browscap lookup using the existing raw INI scanner.
- Invalidate reference slots from failed nested session decodes; retain successful
  non-array values for the `php_serialize` session decoder. Exclude persistent GC
  root-buffer capacity from request memory accounting, matching Zend's allocator
  category instead of subtracting a test-specific constant.
- Preserve the reference build's libc bcrypt cost parsing, including overflow.
- Add the limited owned integer CData subset documented in `CLAUDE.md`. This is
  sufficient for the two supplied FFI cases, not a full FFI/native-call interface.
- The PHPT runner now supplies escaped child-interpreter environment variables
  with `-p` and compares exit codes. Both differential runners pass `-n` to php-rs.
- `tests/run.sh` now uses the PHPT runner's Python timeout support and checks
  runner errors before comparing output. GNU `timeout` is absent on this host;
  the old runner compared two identical command-not-found errors and falsely
  passed. The earlier reported 807/818 pass counts are invalid and withdrawn.

## Cost and scope decisions

Browscap parses once per VM, then scans cached patterns on each lookup; no
index or regex compilation cache was added without workload evidence. Explicit
INI files are read and parsed for each new VM, which can add worker startup
cost. Socket EOF detection adds a nonblocking peek syscall when no buffered data
is available. FFI pointer views share an Rc-backed allocation and add bounds
checks instead of exposing native pointers. None of these changes has a
production performance claim or benchmark result attached.

The small safe CData subset is sufficient for these regressions; a complete C
parser/libffi/native ABI integration would be a separate project. Configuration
and browscap reuse the existing INI parser rather than adding another parser.

## Follow-up: 20 EXPECT failures and one BORK

The supplied source tree is **PHP 8.5.14-dev**, commit `50207d1f5ad`; the
configured Homebrew reference is **PHP 8.5.12**. New EXPECT behavior must not be
treated as the pinned reference's behavior without changing the compatibility
target explicitly.

Two failures were fixture/work-directory issues. `run-tests.php` was launched
from `php-rs`, so `open_basedir=.` excluded its sibling `php-src` tree. Running
from `php-src` makes both `bug41518` and `bug70362` pass. `bug41518` also had an
empty fixture directory left behind: its SKIPIF and CLEAN call `unlink()` on a
directory. Only that empty directory was removed; the upstream test was not
edited. Subsequent runs leave no fixture behind.

Using reference PHP to host `run-tests.php`, both reference and php-rs report
**3 passed / 18 failed / 0 borked** for these 21 selected tests. This is an
EXPECT-based result, not evidence that the two interpreters match on all 21.

`parse_ini_basic` exposed a real runner-hosting discrepancy: PHP's
`php_array_to_envp` skips values whose string conversion is empty, while php-rs
passed an empty value to the child. The missing-versus-empty distinction changes
INI fallback expansion. `proc_open` now omits those entries after conversion;
`"0"` remains present, explicit environments still replace inheritance, and the
parent environment is unchanged. The direct regression covers both shell and
argv commands, empty string/null/false values, and nonempty values. The Python
PHPT runner now applies the same empty-value omission; its self-test has 69
checks. This adds one empty-string check per environment entry and no new ABI,
dependency, or native allocation path.

After the fix, php-rs itself hosts `run-tests.php` and the three tests above
all pass. The 21-test self-hosted rerun reports **3 passed / 18 failed / 0
borked**, with exactly the same failing test names as the reference-hosted,
reference-interpreter run. The differential runner reports **12 passed / 0
failed / 9 stale**; `parse_ini_basic` now also matches its EXPECT section.
The new direct environment regression is byte-identical with exit status 0 on
both interpreters (before the fix, eight absent-variable results differed).
Final follow-up validation: `tests/run.sh` 818 passed / 1 existing GC failure /
0 skipped; `cargo test` 356 passed / 0 failed / 2 ignored; release build has
zero warnings; formatting, whitespace checks, and the 69 harness self-tests pass.

To run the upstream harness with the correct working directory:

```sh
cd /Users/eagle/workspace/php-src
/Users/eagle/workspace/php-rs/target/release/php-rs -n run-tests.php -q \
  -p /Users/eagle/workspace/php-rs/target/release/php-rs ext/standard/tests/
```

## Validation

Final target run: **40 passed / 2 failed / 10 stale**, using the release binary
and comparing merged output plus exit status. Both failed cases are random
tempnam filenames; both interpreters satisfy their EXPECTF and exit 0.

Release build, formatting and diff-whitespace checks pass. `cargo test`: 356 passed / 0 failed / 2 ignored, with no compiler warnings. The PHPT harness
self-test passes all 67 checks. Five direct CLI probes (CData alias/int32
conversion, tempnam NUL validation, INI metadata under `-n`, GC bookkeeping,
and partial filter consumption) also match output and exit status.

The corrected `tests/run.sh` completes with **817 passed / 1 failed / 0 skipped**.
All 11 new regression cases pass. The remaining failure is described below;
this is not an all-green project regression run.

`tests/cases/memory/native_gc_opaque.php` exposes an existing GC policy
discrepancy: reference `0,true,0,true`, engine `3,false,2,false`. HEAD's
`extra_children` calls `NativeData::trace`, bypassing SQLite/DatePeriod's
explicit empty `gc_trace` methods (introduced by commit `026970ce`). This patch
does not change that traversal. This is source-level attribution, not a measured
before/after baseline build.

The broader 3,912-test standard corpus was also run with `phpt.py -j 4 -p ...`:
3,269 passed / 111 failed / 518 skipped / 14 stale. This diagnostic run preceded
the remote-file-URL guard correction, which was found by `fopen_variation15`.
These counts are not comparable with php-src's EXPECT-based runner: strict
comparison also flags random values, timestamps, PID/port numbers, separate-file
inodes, executable paths and allocator-dependent OOM sizes.

The broader run additionally exposed four deterministic discrepancies outside the
supplied list, which this patch does not resolve: `get_cfg_var_variation8` has
exit status 255 versus 1; `strings/gh20906_{1,2,3}` differ in destructor/output-
buffer exception ordering. They must not be described as random failures or as
verified regressions from this patch.

## Remaining target differences

The two `tempnam_variation{3,7}` cases print independently generated random
filenames. NUL validation is covered by the deterministic regression case;
randomness has not been fixed, masked or seeded to make these tests agree.

The reference differs from current EXPECT sections for five `user_filter_feed_me`
cases, the var_export stack-guard case, and the WHATWG redirect userinfo case.
Those newer semantics are not substituted for the project's pinned reference.
The reference also crashes in `pclose_in_filter`, `gh22063` and
`gh22063_wrapper`; reproducing a memory-safety failure is not an acceptance goal.
The pclose path now returns the new test's warning/-1 safely, so it intentionally
cannot be byte-identical to the crashing reference.

An additional FFI boundary probe found that releasing a temporary derived
pointer can invalidate subsequent operations on another pointer in the reference
build. The deterministic regression retains its pointer views until shutdown;
php-rs keeps shared backing storage alive and does not reproduce this unsafe
lifetime behavior. Native FFI ABI and full CType compatibility remain out of scope.

## Reproduction

```sh
cargo build --release
cargo test
cargo fmt --all --check
REF_PHP=/opt/homebrew/bin/php tests/run.sh
python3 -I scripts/phpt.py --self-test
REF_PHP=/opt/homebrew/bin/php python3 -I scripts/phpt.py \
  -p "$PWD/target/release/php-rs" -j 1 -v path/to/test.phpt
```

## Exact target verdicts

Paths are relative to `php-src/ext/standard/tests`. Negative exit codes denote
signals reported by Python subprocess. `stale` means the reference itself does
not match the test expectation; it is not evidence of full engine compatibility.

| Test | Verdict | Reference exit | php-rs exit |
|---|---|---:|---:|
| `array/array_sum_objects_operation_no_cast_FFI.phpt` | pass | 0 | 0 |
| `file/fopen_variation1.phpt` | pass | 0 | 0 |
| `file/fopen_variation5.phpt` | pass | 0 | 0 |
| `file/fopen_variation8.phpt` | pass | 0 | 0 |
| `file/glob_bracket_negation.phpt` | pass | 0 | 0 |
| `file/proc_open01.phpt` | pass | 0 | 0 |
| `file/tempnam_variation3.phpt` | fail | 0 | 0 |
| `file/tempnam_variation7.phpt` | fail | 0 | 0 |
| `filters/pclose_in_filter.phpt` | stale | -10 | 0 |
| `filters/user_filter_feed_me_across_reads.phpt` | stale | 0 | 0 |
| `filters/user_filter_feed_me_chained.phpt` | pass | 0 | 0 |
| `filters/user_filter_feed_me_closing_warning.phpt` | pass | 0 | 0 |
| `filters/user_filter_feed_me_keeps_input.phpt` | stale | 0 | 0 |
| `filters/user_filter_feed_me_read_closing.phpt` | stale | 0 | 0 |
| `filters/user_filter_feed_me_untouched_input.phpt` | stale | 0 | 0 |
| `filters/user_filter_feed_me_write.phpt` | stale | 0 | 0 |
| `filters/user_filter_no_consume_leak.phpt` | pass | 0 | 0 |
| `filters/user_filter_unprocessed_buckets_reentrant.phpt` | pass | 0 | 0 |
| `general_functions/bug41518.phpt` | pass | 0 | 0 |
| `general_functions/bug77638_2.phpt` | pass | 0 | 0 |
| `general_functions/gh24605_var_export_stack_guard.phpt` | stale | 0 | 255 |
| `general_functions/parse_ini_basic.phpt` | pass | 0 | 0 |
| `general_functions/proc_open_pipes1.phpt` | pass | 0 | 0 |
| `general_functions/proc_open_pipes3.phpt` | pass | 0 | 0 |
| `http/http_redirect_userinfo_whatwg_decode.phpt` | stale | 0 | 0 |
| `ini_info/php_ini_loaded_file.phpt` | pass | 0 | 0 |
| `ini_info/php_ini_scanned_files.phpt` | pass | 0 | 0 |
| `misc/bug65550.phpt` | pass | 0 | 0 |
| `misc/bug69983.phpt` | pass | 0 | 0 |
| `misc/bug77338.phpt` | pass | 0 | 0 |
| `misc/get_browser_basic.phpt` | pass | 0 | 0 |
| `misc/get_browser_error.phpt` | pass | 0 | 0 |
| `misc/get_browser_no_default.phpt` | pass | 0 | 0 |
| `misc/get_browser_variation1.phpt` | pass | 0 | 0 |
| `misc/get_browser_variation2.phpt` | pass | 0 | 0 |
| `misc/get_browser_variation3.phpt` | pass | 0 | 0 |
| `network/fsockopen_variation2.phpt` | pass | 0 | 0 |
| `network/gh24616.phpt` | pass | 0 | 0 |
| `network/http-stream.phpt` | pass | 0 | 0 |
| `network/udp4loop.phpt` | pass | 0 | 0 |
| `password/password_get_info.phpt` | pass | 0 | 0 |
| `password/password_needs_rehash.phpt` | pass | 0 | 0 |
| `serialize/__unserialize_malformed.phpt` | pass | 0 | 0 |
| `serialize/__wakeup_malformed.phpt` | pass | 0 | 0 |
| `serialize/bug70219.phpt` | pass | 0 | 0 |
| `serialize/bug70219_1.phpt` | pass | 0 | 0 |
| `serialize/bug81142.phpt` | pass | 0 | 0 |
| `streams/bug70198.phpt` | pass | 0 | 0 |
| `streams/bug70362.phpt` | pass | 0 | 0 |
| `streams/ftp_url_stat_mdtm_no_digits.phpt` | pass | 0 | 0 |
| `streams/gh22063.phpt` | stale | -10 | 0 |
| `streams/gh22063_wrapper.phpt` | stale | -11 | 0 |
