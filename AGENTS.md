# Working on php-rs

Practical notes for AI agents. `CLAUDE.md` has the architecture; this has the
workflow, the scripts worth reusing, and the traps that have already cost us
time. Read this before starting a task.

## Ground rules

- **Success = byte-identical output to `target/php-reference-8.5.14-dev/sapi/cli/php -n`**, merged
  stdout+stderr, including exit code. Not "close enough", not "the test's
  `--EXPECT--`".
- The reference is authoritative over the test file. Many php-src tests carry
  stale or nondeterministic expectations — see "Stale expectations" below.
- Build `target/release/php-rs` before any differential run. `tests/run.sh`
  does not build.
- `cargo fmt --all --check` must stay clean; `git rebase master` before you
  start, and again before you report.

The active compatibility target is PHP **8.5.14-dev**, php-src commit
`50207d1f5ad`. Build it with `python3 scripts/build_reference_php.py /path/to/php-src`.
Both primary runners use this binary by default; `REF_PHP` explicitly overrides it.
Older measurements below used Homebrew PHP 8.5.12 and are historical, not the new baseline.

## Scripts that exist — use them, don't rewrite them

| script | what it does |
|---|---|
| `tests/run.sh` | every `tests/cases/**/*.php` through php-rs and `$REF_PHP -n`; merged output must match. `tests/run.sh` |
| `scripts/phpt.py` | **the PHPT runner.** After the reference's CLEAN it reruns `--SKIPIF--` so a fixture SKIPIF created (a DB user, a table) exists for php-rs's run too; `-j N`, `-t SECONDS`, `-v`, `-o failures.txt`, `--self-test`. Parses every section, honors `--EXTENSIONS--`/`--SKIPIF--`/`--ENV--`/`--INI--`/`--CLEAN--`, translates `--EXPECTF--` exactly as `run-tests.php` does. Prints `passed N, failed M, skipped K, stale S`. `python3 -I scripts/phpt.py -j 16 DIR...` |
| `scripts/phpt_suites.py` | same `check()` over a whole corpus, but records **every** verdict to a TSV and aggregates a per-suite table (`--table`). Use it to refresh TODO.md's baseline; `-o` on `phpt.py` only keeps failures. |
| `tests/run_phpt.sh` | older PHPT shell runner; no `--EXTENSIONS--`, no stale verdict, fixed `/tmp` paths. Superseded by `scripts/phpt.py`. |
| `scripts/diff_phpt.py` | older Python PHPT runner. Still correct for a single test (`-v path/to/x.phpt`), but it skips every `--EXTENSIONS--` test and has no stale verdict. Prefer `phpt.py`. |
| `scripts/check_expect.sh` | one file at a time: does the reference agree with the test's own `--EXPECT--`? `phpt.py`'s `stale` verdict does this for every test. |
| `scripts/diff_lexer.py`, `scripts/diff_parser.py` | lexer/parser differential runs |
| `scripts/gen_mbstring_tables.php` | regenerates `mb_tables.rs` from php-src; must reproduce byte-identically |
| `scripts/dump_tokens.php` | reference token dump for lexer work |

`scripts/phpt.py` is the one to reach for; import it rather than copying its
sections. It is parallel per test file (not per directory), gives each test an
exclusive lock on its `.phpt` so several agents can run the same php-src
checkout at once, and writes the `--FILE--` to `<name>.php` next to the test
because ~28 tests print their own basename and ~65 expectations contain an
absolute `__DIR__` path. Verify a change to it with `--self-test`.

### Reading the verdicts

`passed` / `failed` / `skipped` are as expected, but **`stale` is not a
failure**: the two interpreters disagreed *and* the reference also disagrees
with the test's own `--EXPECT--`/`--EXPECTF--`/`--EXPECTREGEX--`, so the test
is wrong, not php-rs. A timeout on either side is a `fail`, never a pass or a
skip. `-v` prints a first-diff line for every fail/stale, and the skip reason
for every skip.

### Running two agents at once

Ad-hoc runners that write fixed paths (`/tmp/d_actual.txt`, `/tmp/d_ref.txt`)
**corrupt each other**: two concurrent runs overwrite the same files and you get
invented counts (one run reported "92 passed / 313 failed" on a suite that was
actually ~400 passing). `scripts/phpt.py` is safe here — it uses no fixed temp
paths, writes atomically, and locks each test while it runs. Verified: two
concurrent runs of mbstring+iconv report identical counts.

**`sapi/fpm/tests` must run with `-j 1`.** Those tests start real `php-fpm`
processes, and two of them at once fight over the same pool: with `-j 2`
`bug74083-concurrent-reload` left a master and a pool process behind plus a
`.pid` in the source tree, and the run never printed a summary. Point the
harness at a rig where `tester.inc` can find the binary — `bin/php-rs` and
`sbin/php-fpm` symlinked from the wave binary (`target-wave-next/release` or
equivalent), with `-p <rig>/bin/php-rs` and `PHP_RS` set to that same binary —
and afterwards check `pgrep -f php-fpm` for strays. Latest serial remasure is
**118 passed / 8 failed / 23 skipped / 9 stale**. The 8 remaining are not
ordinary logic bugs: 5 need true worker `fork()` isolation
(`reload-uses-sigkill-as-last-measure`, `bug80024-socket-reduced-inherit`,
`bug68458-pm-no-start-server`, `proc-no-start-server`,
`socket-uds-too-long-filename-start`); 2 are SIGUSR1/USR2 reload races
(`gh8885-stderr-fd-reload-usr{1,2}`); 1 compares a live pid
(`fpm_get_status_basic`). The thread-pool worker model cannot match Zend on
the fork set.

Counts from different runners are **not comparable**. `phpt.py`, the older
`diff_phpt.py`/`run_phpt.sh`, and php-src's own `run-tests.php` disagree because
they treat `--EXTENSIONS--`, `--SKIPIF--` and section support differently (e.g.
`diff_phpt.py` skips all 466 mbstring tests that carry `--EXTENSIONS--`; the
hand-rolled shadow-copy trick in the add-extension skill strips the section so
the reference runs them, at the cost of not honoring it). Always compare
before/after with the *same* harness, or re-measure the baseline yourself.

## Traps that have already burned us

**A branch based on a stale commit.** Every single worktree agent so far has
started from an old base. Before starting: `git log --oneline -1` vs
`git log --oneline -1 master`. A "rebase" that shows thousands of deletions
means you are merging an ancient tree — abort and rebase, never resolve that by
hand.

**Hand-resolving a semantic conflict.** Two branches rewrote the same mbstring
INI handlers in incompatible shapes; the hand resolution silently dropped a
security fix (GHSA-74r9). If both sides changed the same *logic*, pick one
shape and re-apply the other side's work on top, or send it back to the agent
that wrote it.

**Trusting a reported test count.** Re-measure on master after merging. Agents
have reported "67 passed" for a suite that measures 63 on the same tree.

**Running several agents' suites at once.** A release build plus a test suite per
agent saturates the machine: load reached 156 and the host became unusable
twice. Keep one heavy command per agent, never a suite in parallel with a
release build, and lower `-j` when more than one agent is active. A command that
is slow under that load is not a hang — killing and relaunching it only adds
another competing process.

**Assuming the bottleneck is where the profile points.** A "frameless builtins"
effort cut 23% off builtin calls — real, but the actual gap is that the
interpreter is ~20× slow on *every* opcode, including an empty loop. Micro-
optimizing the call path cannot close that. Measure an empty loop first.

**Guessing at Zend.** For anything user-visible (warning text, error class,
evaluation order, `var_dump` shape) read `zend_*.c` / the relevant
`ext/*/*.c`. Where the stub says `@tentative-return-type`, a signature mismatch
is a `Deprecated:`, not a `Fatal error:` — this is easy to get backwards.

**`@cvalue ... = UNKNOWN` in stubs.** Class constants declared this way are not
resolved; using one raises `Undefined constant "UNKNOWN"`. If you need such a
constant, the fix belongs in the generator, not in a hand-written table.

**Generated files.** `crates/php-engine/src/builtins/mb_tables.rs` is generated
by `scripts/gen_mbstring_tables.php` and must never be hand-edited — edit the
script and regenerate. Regeneration must be byte-identical. Any new generated
table should follow the same pattern and be documented in `CLAUDE.md`.

## Stale or nondeterministic tests

Acceptance is "our output == reference output", so a test whose `--EXPECT--`
does not match what the reference prints is **not our bug** — `scripts/phpt.py`
reports those as `stale`, not `failed`. Known cases:

- **OPcache-only failures are out of scope — do not work them.** php-rs has no
  opcode cache; the target is `php -n` parity, and `scripts/phpt.py` skips every
  `--EXTENSIONS-- opcache` test (the reference reports the module as
  `Zend OPcache`, which the harness does not remap), so these never become
  differential failures. `Zend/tests/inheritance/gh16508.phpt` is the example:
  php-src's `run-tests.php` adds `opcache.enable_cli=1` and
  `opcache.file_update_protection=0`, and OPcache's delayed early binding links
  top-level classes whose parent is declared later in the same file *before*
  the main script runs, so Zend reports the abstract-method fatal on line 5.
  With `php -n` the reference itself prints `Class "Test2" not found` on line 3,
  byte-identical to php-rs. A failure in `/tmp/test-results.log` that disappears
  with `php -n` is an OPcache behavior, not a php-rs bug.
- `gh23106.phpt` — the reference returns uninitialized memory; the values vary
  run to run. Untouchable, always skipped.
- `iso8859_encodings.phpt` — takes ~25 s; a 5 s per-test timeout reports it as a
  failure. Use a 60 s timeout before believing it.
- `tests/cases/exec/proc_open.php` — pre-existing intermittent flake, unrelated
  to any change. Re-run before investigating.
- `tests/cases/openssl/pkey.php` — the generated EC key's x/y/d byte lengths
  are random too: minimal big-endian encoding can be 31 rather than 32 bytes.
  Independent runs can differ even though no key material is printed. Confirmed
  with both the unchanged checkpoint and reference; inspect the actual diff and
  rerun rather than treating these lengths as deterministic metadata.
- `ext/zip/tests/bug64342_0.phpt` — echoes `md5(uniqid())`; each interpreter
  prints a different random name (both match the test's own EXPECTF), so the
  differential comparison can never pass. Not a php-rs bug.
- `ext/mysqli/tests/ghsa-h35g-vwh6-m678-*.phpt` (13),
  `ghsa-r6x9-5r99-36j7-*.phpt` (38) and
  `protocol_{query,stmt}_row_fetch_data.phpt` (2) — all 53 drive
  `fake_server.inc`, which binds an ephemeral port and prints it (the first
  differing line, always `[*] Server started on 127.0.0.1:%d`). The real
  content is a deliberate mysqlnd wire-protocol overread/corruption probe:
  the reference is PHP's mysqlnd while php-rs drives Homebrew's libmysqlclient
  through `mysql_shim.c`, so handshakes, malformed packets and warnings differ
  (`Malformed packet` vs `Premature end of data`, different client flags).
  The two interpreters also bind different ephemeral ports, so the first
  differing line is always `[*] Server started on 127.0.0.1:%d` and the
  differential comparison can never pass; both still match the test's own
  EXPECTF on the reference side. 4 differ *only* by port/PID/handshake hex,
  49 have a real wire-protocol difference. Not fixable on libmysql: a C probe
  against the installed libmysqlclient showed `mysql_real_connect` forces
  capabilities `0x19bea285` even when asked for mysqlnd's `0x001aa285`,
  hardcodes 6 connection attributes (`_pid`, `_os`, `_platform`,
  `_client_version`, `_client_name=libmysql`, `_server_host`) that
  `MYSQL_OPT_CONNECT_ATTR_RESET/DELETE` cannot remove, and ignores direct
  patches to `MYSQL::client_flag`. Pinning `MYSQLI_TEST_FAKE_SERVER_PORT` for
  both interpreters still gives 0/53 because the handshake bytes themselves
  differ. Closing these needs a mysqlnd-compatible wire protocol (the
  `ext/mysqlnd/*.c` sources are ~21k lines and depend on Zend internals).
  With a live server (OrbStack container `php-rs-mysql`, host port 53306)
  `MYSQL_TEST_PORT=53306` unlocks the rest of `ext/mysqli/tests`: `-j 8` is
  236 passed / 99 failed / 30 skipped / 126 stale, and a clean `-j 1` run is
  395 / 66 / 26 / 4. The remaining failures are the 53 fake-server tests above,
  the mysqlnd-only counters (`{client,connection}_stats`),
  `mysqli_connect_attr` (hardcoded libmysql attributes), six tests that print a
  server-assigned `thread_id` or an ephemeral port, and two timing tests:
  `mysqli_fetch_array_large` stops at a 128 MB packet or a time limit, and
  `mysqli_stmt_close_killed_connection` races a 1 ms sleep against COM_STMT_CLOSE
  writes; both pass when run alone. Parallel runs race on several `CONFLICTS` tests (they
  share the `test` database and `table.inc`), so only `-j 1` counts mean
  anything. `pdo_mysql` needs `PDO_MYSQL_TEST_DSN` in addition to the
  host/port vars (`getDSN()` otherwise ignores the port):
  with `mysql:host=127.0.0.1;port=53306;dbname=test` it is 156 / 2 / 10 / 1.
  Persistent (`PDO::ATTR_PERSISTENT`) handles are pooled in `pdo.rs` and
  reused across objects; the pool pings a cached handle before reuse (mysqlnd
  semantics: a dead one is replaced), and destroying the last object using it
  rolls back an open transaction. `mysqli` (`p:` host prefix) has its own pool
  in `mysqli.rs`: `free_links` is a per-key stack, reuse is
  `mysql_change_user` on the cached handle (a failure closes it and connects
  fresh), `mysqli.max_persistent` and `mysqli.rollback_on_cached_plink` are
  honoured, and `mysqli_get_links_stats()` / phpinfo report the live counters.
  mysqlnd negotiates TLS only when the caller passes `CLIENT_SSL`, so `do_connect`
  sets `MYSQL_OPT_SSL_MODE=DISABLED` otherwise (and
  `MYSQL_OPT_GET_SERVER_PUBLIC_KEY=1`, which is what makes a caching_sha2_password
  login work without TLS). `MYSQLI_SERVER_PUBLIC_KEY` /
  `mysqlnd.sha256_server_public_key` is not passed to libmysql: mysqlnd reads
  that file itself and fails auth with 1045 when it will not parse, which
  `sha256_key_unusable()` reproduces.
  Without the server those suites are 21 / 53 / 416 / 1 and 5 / 0 / 164 / 0.
- `Zend/tests/anon/004.phpt` — the output is `rand(1, 100)`; both sides match
  the test's `int(%d)`, but the two interpreters draw different numbers.
- **Do not chase memory-limit / OOM cases.** Any `oom_*` test, `memory_limit`
  fatal, or `(tried to allocate N bytes)` mismatch — including php-rs printing
  `not reached` while the reference OOMs, or both sides OOMing at different
  sizes — is out of scope. Allocator layout and the request-heap model will not
  match Zend's block sizes. Leave them.
- The `Zend/tests/oom_*.phpt` family, `Zend/tests/bug70258.phpt`,
  `Zend/tests/class_alias/bug54268.phpt`, `Zend/tests/closures/gh12073.phpt`,
  `Zend/tests/generators/gh9801.phpt` and `Zend/tests/memory_get_peak_usage.phpt`
  — memory-limit fatals quote the allocation size (and sometimes the line) that
  tripped the limit, which depends on the allocator's block layout. Both sides
  match the tests' `%d` placeholders; the numbers cannot agree.
- `Zend/tests/bug76846.phpt` is also sensitive to the executable/test path's
  allocation footprint: resolving the reference-worktree symlink can move the
  fatal from the caller's `new C` (line 14) to its constructor (line 6), while
  both report the same limit and allocation size. Controlled runs of the old
  and new binaries at the same executable path reproduce the same outcomes.
  Check both paths before treating an isolated verdict change as a regression;
  keep the test enabled.
- `Zend/tests/constexpr/constant_expressions_cast.phpt`,
  `Zend/tests/inheritance/deprecation_to_exception_during_inheritance_can_be_caught.phpt`
  — `DateTime` startup microseconds differ between the two runs.
- `Zend/tests/attributes/deprecated/message_004.phpt` and
  `.../constants/value_unknown_at_compile_time_001.phpt` — `random_int()`.
  `Zend/tests/type_coercion/settype/settype_*_nan_with_error_handler3.phpt` —
  `random_bytes()` produces different NaN payloads.
  `Zend/tests/type_coercion/float_to_int/non-rep-float-as-int-extra1.phpt` —
  `rand(40, 42)` inside the string.
- `Zend/tests/fibers/signal-async.phpt` — the trace prints `posix_kill(<pid>)`,
  and the two interpreters are different processes.
- `Zend/tests/gc/gc_037.phpt` and `gc_045.phpt` — timing floats.
  `Zend/tests/gh18572.phpt` — its `--EXPECTREGEX--` admits both wordings, but
  the two interpreters pick different ones.
- `ext/sqlite3/tests/sqlite3_21_security.phpt` — same class: the filename comes
  from `uniqid()`, so only the hex digits differ. Tests that compare `time()`
  (`sqlite3_10_bound_value_name.phpt`, `sqlite3_12_unfinalized_stmt_cleanup.phpt`,
  `sqlite3_13_skip_all_cleanup.phpt`, `sqlite3_23_escape_string.phpt`) flip
  between pass and fail whenever the reference and php-rs runs straddle a
  second boundary.
- `ext/standard/tests/file/005_basic.phpt` and `copy_variation4.phpt` — both pass on a
  rerun; they flake under load. `touch_basic.phpt` compares a ctime that can cross a second
  boundary between the two interpreters.
- `tests/security/open_basedir_disk_free_space.phpt`, `open_basedir_fileinode.phpt`
  and `open_basedir_tempnam.phpt` — the compared value differs between the two
  runs: free bytes move, inodes belong to separately created fixtures, and
  tempnam's suffix is random. Both sides still match the test's own placeholders.
  `open_basedir_filectime.phpt` flakes the same way when the two runs straddle a
  second boundary.
- `ext/zip/tests/gh23747.phpt`, `ext/zip/tests/oo_extract_array_keys.phpt` —
  php-rs matches the test's own `--EXPECT--`; the Homebrew reference build
  differs (an extra libzip close warning, and an extractTo result), so they
  count as `stale`. Not php-rs bugs.
- `ext/soap/tests/bugs/{bug49278,bug55639,bug73182,bug76232}.phpt` — each side
  starts its own `php_cli_server` and prints `Host: localhost:%d`; the two
  interpreters bind different ephemeral ports, so the first differing line is
  always the port. Soap payload matches after port normalization; same class as
  the mysqli fake-server port cases. `bug44811.phpt` fetches live `https://php.net`
  twice; libxml “Premature end of data in tag …” suffixes can differ run-to-run.
  `GHSA-q23r-hr55-xmpg(-wsdl)` often flips between `stale` and timeout under load.
- `ext/standard/tests/http` (25 fails: `bug38802`, `bug47021`, `bug48929`,
  `bug53198`, `bug60570`, `bug61548`, `bug65634`, `bug67430`, `bug69337`,
  `bug76342`, `bug79265_2`, `gh16810`, `ghsa-52jp-hrpf-2jff-{001,002}`,
  `ghsa-c5f2-jwm7-mmq2`, `ghsa-fpwc-w8rq-cr92-002`,
  `ghsa-hgf5-96fm-v528-{001,002,003}`, `ghsa-pcmh-g36c-qc44-{001,002}`,
  `ghsa-v8xr-gpvj-cx9g-{004,005}`, `http_response_header_03`, `ignore_errors`) —
  each side binds its own ephemeral loopback listener; first diff is always the
  port in `Host:` / `Location:` / warning URLs. Port-normalized output matches
  including `resource(N)` ids. Not HTTP bugs.
- `ext/phar/tests/{phar_setsignaturealgo2,stat}.phpt` — both sides stamp entries
  with `time()`; sequential ref then php-rs can cross a second boundary and
  diverge on mtime (±1) and the SHA256 that includes it. Re-run serially before
  treating as a regression.
- `ext/curl/tests/{bug48203,bug48203_multi,bug54798,bug54798-unix,bug79033,
  curl_setopt_CURLOPT_ACCEPT_ENCODING,curl_setopt_CURLOPT_DEBUGFUNCTION,
  curl_setopt_basic002}.phpt` — ephemeral `Host: localhost:%d` (or verbose
  resolve lines with the port). `curl_postfields_array.phpt` prints a random
  multipart boundary; `curl_basic_008.phpt` uses a random `.invalid` hostname.
  Not curl logic bugs once OOM (`oom_curl_exec` / `oom_curl_multi_exec`) is fixed.
- `ext/standard/tests/file` remaining differential fails after the include-directory
  ENOTTY fix (`bug35740` / `include` of a dir or `/dev/null`) are flakes:
  inode/`getmypid` (`fileinode_*`, `fstat`, `lstat_stat_*`, `statpage`),
  `tempnam_variation*` / `bug40374` random suffixes, `disk*_space` free-byte drift,
  `touch_basic` ctime race, `oom_file` allocator size, and parallel dir-size races
  (`file_get_contents_error_folder`, `filesize_basic`, `copy_variation4`).
- `ext/standard/tests/{general_functions,streams,strings,network,password,image,hrtime}`
  leftovers after `nl2br`/`strtr` OOM fixes are PID/port/timing/random/`phpinfo`
  Build Date / allocator-layout (`oom_str_word_count`, `oom_getimagesize*_cws`).
  `array_rand*` / `shuffle_*` remain random between interpreters.
- `tests/cases/output/ob_memory_limit.php` — the buffer growth step that trips
  `memory_limit` depends on the live-set size the allocator reports, and this
  engine's heap model is ~5 KB above the reference's at that point, which moves
  the fatal one realloc earlier (1425408 vs 1441792). The case still exercises
  the growth model; the exact step is allocator-layout dependent, like the
  `oom_*` family.
- `ext/spl/tests/SplObjectStorage/concurrent_deletion.phpt` — the count comes
  from how far a re-entrant `getHash()` walk got before the table changed under
  it; `--EXPECTF--` accepts `int(%d)`, and the two runs stop at different
  points. `ext/spl/tests/bug65328.phpt` prints `uniqid()` values.
  `ext/spl/tests/DirectoryIterator_getInode_basic.phpt` compares inodes of
  separately created fixtures, and `SplObjectStorage/gh14639.phpt` quotes the
  allocation that tripped the limit (the `oom_*` family). Its fatal line also
  depends on executable/test-path footprint: the saved frame-location binary
  passes from its long artifact path, but copying both that binary and the
  reference-location candidate to the same `target/release/php-rs` path makes
  both report line 4 versus reference line 5, with identical 2 MB limit and
  allocation size. Compare identical executable paths before treating a changed
  verdict here as a regression; the test remains enabled.
- `tests/basic/timeout_variation_7.phpt` — the fatal names the opline that was
  running when the alarm fired (`zend_get_executed_lineno`), which differs by
  one opcode between the two engines. `timeout_variation_0` covers the
  while-loop form that does agree.
- `ext/session/tests/{session_create_id_basic,session_basic2,bug36459,
  session_id_basic2,session_regenerate_id_*,session_start_variation{8,9},
  session_save_path_variation{2,3},session_commit_variation5,
  session_destroy_variation3,bug50308,bug68063,deprecations,
  user_session_module/*}.phpt` and the rest of the session id family compare
  random `session_id()` / `session_create_id()` values (hex or sid_bits_per_character
  alphabet). Differential comparison can never pass; not php-rs bugs. Do not chase.

Check a suspicious failure with the harness itself (`-v` prints the first
differing line of reference vs php-rs output):

```bash
python3 -I scripts/phpt.py -j 1 -v the.phpt   # STALE = the test is wrong
```

## Tests that never terminate

`max_execution_time`, `set_time_limit()` and `hard_timeout` are implemented
(`crates/php-engine/src/timer.rs`), so a test that loops forever behind a limit
now stops on its own — `tests/lang/045.phpt` prints its two messages and exits
255. The timer only polls from the opcode loop and the sleeping builtins, so a
script stuck inside one very long builtin still answers through the hard
timer's `(terminated)` message after `max_execution_time + hard_timeout`
seconds (default `hard_timeout` is 2).

php-src's `run-tests.php` still only kills the wrapper it thinks it owns, so a
genuinely hung php-rs (a bug, not a limit) leaves an orphan. Keep:

```bash
timeout 300 php-rs run-tests.php --set-timeout 10 -P tests/lang/
pkill -f 'tests/lang/045.php'      # afterwards, unconditionally
```

`scripts/phpt.py` already kills its children on timeout, so it is safe.

## Linux (Docker)

The workspace only builds on macOS. To exercise `#[cfg(target_os = "linux")]`
paths and php-src suites on Linux, use the container in
[`docker/linux-test`](docker/linux-test) — the builder image, the Linux
reference PHP image (which also supplies `stub_consts_linux.rs` and `REF_PHP`)
and the link shims are described in
[`docs/linux-testing.md`](docs/linux-testing.md).

## Adding behavior

- One focused differential case per behavior under `tests/cases/<area>/`. No
  expected-output files are stored — the reference is the expectation.
- For php-src regressions, keep the extracted case under
  `tests/cases/php_src_lang/` and also run the original `.phpt`.
- Verify against `php -n` by hand *as well as* through a suite: the suites are
  small and pass while edge cases are still wrong. Every merged branch this
  session had at least one behavior the suite did not cover and that manual
  probing caught.

## Reuse before writing

Standard instruction for this repo: prefer an existing crate or the standard
library over hand-rolling (crypto, base64, hashing, time zones, MIME). The
DateTime work vendored php's own `timelib` rather than reimplementing date
parsing — that is the right instinct for anything with a large format surface.
Where a crate cannot match the reference byte for byte, say so with evidence
rather than silently diverging.
