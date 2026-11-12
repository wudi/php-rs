# PHP 8.5.14-dev standard compatibility upgrade

The compatibility target is php-src commit `50207d1f5ad`, PHP 8.5.14-dev.
This supersedes the Homebrew PHP 8.5.12 reference. It does not establish complete
Zend compatibility: unrelated differential failures remain recorded below.

## Reproduce

On the current Apple Silicon macOS host (Homebrew prefix `/opt/homebrew`), install `autoconf`, `bison >= 3`
and `re2c`, plus the development dependencies of the installed Homebrew PHP.
Then run from the php-rs checkout:

```sh
python3 scripts/build_reference_php.py /Users/eagle/workspace/php-src -j 4
cargo build --release
python3 -I scripts/phpt.py --self-test
tests/run.sh
```

The reference lives in `target/php-reference-8.5.14-dev/sapi/cli/php`. The build
script creates an isolated detached worktree at the pinned source revision,
derives extension/library configuration from `php-config --configure-options`,
and builds only the CLI. It refuses modified or differently pinned sources.
It leaves the installed PHP unchanged. Configure arguments, selected environment
variables and logs are saved in the worktree (`reference-build.json` and
`reference-*.log`, plus `reference-linkage.txt`). All configured Homebrew library
search paths precede SDK paths at link time. SDK openldap/tidy lack symbols
found in Homebrew headers; SDK libcurl links successfully but changes behavior.
The script forces the generated CLI to relink when flags change.
Dependency versions remain host-dependent and are not a hermetic build lock.

Both `tests/run.sh` and `scripts/phpt.py` default to this reference. `REF_PHP`
can override it explicitly. Build release before differential testing.
For the user's native PHPT suite, the working directory is significant:

```sh
cd /Users/eagle/workspace/php-src
/Users/eagle/workspace/php-rs/target/release/php-rs -n run-tests.php -q \
  -p /Users/eagle/workspace/php-rs/target/release/php-rs -j4 ext/standard/tests/
```

`open_basedir=.` tests must run from that checkout. The stale `bug41518` fixture
was removed only after confirming it was a generated test directory. Its BORK
was a fixture/working-directory issue, not an engine compatibility change.

## Changes and rationale

- User stream filters retain input buckets across `PSFS_FEED_ME`, per filter,
  and discard/warn on unprocessed closing input. Retained buckets are re-presented
  only to their owning filter. Nonblocking sockets now use the filtered read path
  without treating EAGAIN as EOF. Direction-specific RAII locks prevent removal
  during callbacks and wrapper writes, including exception/early-return paths.
- The reference's bundled glob replaces Darwin libc glob for all four consumers:
  `glob()`, `glob://`, SPL and ZipArchive. Source is vendored unchanged with its
  license. C owns its platform-dependent structure; Rust uses opaque handles and
  copies paths before freeing them. This avoids an ABI layout assumption and
  the partial fix of rewriting only negated brackets.
- TCP/UDP port parsing rejects out-of-range values before `u16` conversion.
  bcrypt identification validates the two-digit cost and range. Incomplete
  objects with serialization hooks no longer enqueue `__wakeup`/`__unserialize`
  or run destructors.
- `var_export` checks the native stack guard while descending arrays/objects.
  HTTP redirect userinfo decoding uses owned storage and PHP's plus-to-space
  decoding. FTP MDTM scanning stops at the actual reply terminator.
- `proc_open` omits environment entries whose converted value is empty, while
  preserving `"0"`; the PHPT harness applies the same environment semantics.
- Version constants and extension identity strings target 8.5.14-dev. The default
  include path matches the reference's `--without-pear` configuration.
- A raw allocation overflow while preparing a shutdown callback is reported at
  the shutdown boundary. Previously `invoke_call` refused it but the outer loop
  only handled published delayed OOMs, silently skipping subsequent callbacks.
  A fatal still terminates the callback list; it does not resume after failure.

Pending filter input intentionally retains memory until consumption or close.
A shared retained buffer needs a copy to preserve ownership semantics. Chain
locks use a small direction bitmask and constant-time restoration. Bundled glob
allocates in C and copies results to Rust; this is not a performance improvement
claim. No benchmark was run, and no production speedup is asserted.

## Validation

Initial measurements used the first reference build, before correcting its
SDK-libcurl link selection. Before the semantic changes,
`tests/run.sh` reported **802 passed / 17 failed / 0 skipped** (819 cases).
After the stream/glob/standard changes and 18 new regression cases, before
version metadata alignment: **820 passed / 17 failed / 0 skipped**. The failure
set was identical, and all 18 new cases passed. After version metadata/default
include-path alignment and two further regressions, the result was **833 passed /
6 failed / 0 skipped** (839 cases). Two of those failures were traced to the
reference linking SDK libcurl instead of configured Homebrew libcurl; this was a
reference build bug, not a reason to change the engine's curl behavior. The final
script was rebuilt end to end, and `otool -L` verifies Homebrew libcurl, openldap
and tidy. The final reference module list matches the installed Homebrew PHP.

The user's 20 failures plus the BORK test all passed against the new reference
in the focused differential run. The first full native PHPT run reported
**3385 passed / 1 failed / 526 skipped / 0 BORK**, out of 3912 tests. It exposed
the additional shutdown OOM error path described above.

Final native standard PHPT run: **3386 passed / 0 failed / 526 skipped /
0 warned / 0 BORK**, total 3912, elapsed 45.395 seconds. This is a test-run time,
not a performance benchmark or a comparison with the user's earlier elapsed time.

`cargo test`: **356 passed / 0 failed / 2 ignored**, no compiler warnings.
`cargo build --release`: successful, no compiler warnings.
`scripts/phpt.py --self-test`: **69 checks passed**.
Manual invalid-port probes (negative, 65536, IPv6 65536, and decimal overflow)
matched the reference output and exit status. The new version/default-path case
and shutdown OOM fatal-count/exit-status case also matched in direct invocations.

With the corrected reference linkage, the final full differential run is
**835 passed / 4 failed / 0 skipped** (839 cases). All 20 added upgrade regression
cases pass. The remaining four were already in the pre-change failure set:

| Case | Observed difference |
|---|---|
| `datetime/timezone_dst.php` | Engine timezone database `2026.5`; reference `2026.6`. |
| `memory/native_gc_opaque.php` | Existing SQLite3/DatePeriod opaque-resource GC behavior differs, including against the old reference. |
| `network/tcp.php` | Engine transport list still includes `sslv3`; reference does not. |
| `reflection/declared_registry.php` | Reference exposes standard function `chroot`; engine's platform registry excludes it (545 vs 544 functions). |

These are not included in the zero-failure claim for the native standard PHPT
suite. No test was weakened or skipped to obtain that result.

## Remaining compatibility boundaries

The reference source revision and loaded module set are pinned/checked, but
linked library and build-configuration differences still matter. In particular,
the current engine retains some historical Homebrew installation/build metadata;
its bundled timezone database and selected platform function registry require
separate alignment. The existing opaque-resource GC differential failure predates
this upgrade. Memory-limit allocation sizes and exact source locations depend on
the engine's allocator model; the shutdown regression compares fatal count and
exit status, not those incidental numbers. Native PHPT EXPECTF results are not
interchangeable with byte-exact differential results.
