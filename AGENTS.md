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
- **ext/imap is not in this reference.** php-src unbundled it to PECL before
  `50207d1f5ad`, and the pinned CLI was built without `--with-imap`. The in-tree
  test and the PHP 8.3 corpus all carry `--EXTENSIONS-- imap` and skip
  (0 pass / 0 fail / 90 skip). Registering the module would diverge from
  `extension_loaded("imap")` and the undefined-function fatal. Do not port it
  until the reference itself links imap.
- **ext/enchant is not in this reference either.** The pinned CLI was built
  without `--with-enchant` (the Homebrew configure it mirrors has no enchant,
  and no libenchant exists on the system). All 33 tests in
  `ext/enchant/tests` carry `--EXTENSIONS-- enchant` and skip
  (0 pass / 0 fail / 33 skip). php-rs is already byte-identical on every
  observable behaviour: `extension_loaded("enchant")`/`class_exists("EnchantBroker")`
  are false and calling `enchant_broker_init()` fatals with the same
  `Call to undefined function` trace and exit 255. Registering the module
  would break `tests/cases/reflection/extension_registry.php` (loaded-extension
  list) and `declared_registry.php` (constant/class counts). Do not port it
  until the reference itself links enchant.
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
- `ext/openssl/tests` latest remasure is **208 passed / 17 failed / 13 skipped**.
  `bug74796.phpt` (TLS via HTTP proxy CONNECT + SNI) and
  `stream_server_reneg_limit.phpt` pass. The 17 fails are not logic bugs:
  13 are ephemeral `127.0.0.1` / `[::1]` ports (`GHSA-xr7j-rvgx-xq5p`,
  `bug54992`, `bug65729`, `bug68920`, `openssl_peer_fingerprint_basic`,
  `san_absent_cn_fallback`, `san_ipv6_peer_matching`, `san_no_cn_fallback`,
  `san_peer_matching`, `san_srv_no_cn_fallback`, `san_uri_no_cn_fallback`,
  `stream_security_level`, `stream_verify_peer_name_003`) and match the
  reference after port normalization; 4 differ only by random bytes
  (`bug41033` DSA signature, `openssl_random_pseudo_bytes_basic`,
  `openssl_spki_export_challenge_basic`, `openssl_spki_new_basic`) while both
  sides still match the test's own EXPECTF. Do not chase them.
- `ext/reflection` **536/0**, `ext/json` **97/0**, `ext/hash` **82/0**.
  `ext/iconv` **67/7**: the 7 are `gh17399_*` and `oom_iconv*` (allocator).
  `ext/filter` **105/3**: the 3 are `oom_filter_var*`. `ext/pcntl` **31/5**:
  `pcntl_fork_basic`, `pcntl_fork_variation` and `pcntl_signal` differ only by
  the live PID; `pcntl_wait_rusage1` and `pcntl_waitpid_rusage1` also differ in
  `ru_utime.tv_usec` (the reference itself moves that field between runs).
  Do not chase these. `pcntl_signal_sigkill_sigstop` is stale: the reference
  fatals on signal 9 while the test expects warnings and `false`.
- `ext/simplexml` **162/2**, `ext/xsl` **81/1**, `ext/xml` **57/4**. The
  simplexml fails (`oom_array_cast`, `oom_json_encode`) and all four xml fails
  (`gh14124`, `gh14637`, `oom_xml_parse_attributes`, `oom_xml_parse_ns`) are
  memory-limit size or timeout mismatches. `xsl-phpinfo.phpt` matches on the
  XSL block (`libxslt 1.1.35`); the first differing line is the phpinfo module
  header `dba` versus `dom`. Same module-order dump shows up in
  `gettext_phpinfo.phpt` and CLI `019`. Do not chase these as XML bugs.
- `ext/pcre` **172/0/3/0**, `ext/libxml` **26/0**. The extra pass is
  `preg_inline_utf_backslash_c`, which now matches the reference abort.
  Remaining fails elsewhere in this
  wave are not logic bugs: sodium `php_password_hash_argon2*` /
  `php_password_verify` print `random_bytes` hashes; random
  `lcg_value_deprecation` is an unseeded `lcg_value()` float (`getFloat_error`
  flips between two adjacent floats and `bug46587` passed on rerun); gettext
  `gettext_phpinfo` now matches module bodies and differs on
  `TEST_PHP_EXECUTABLE`; tokenizer
  `token_get_all_TOKEN_PARSE_oom_feedback` is `memory_limit`; posix
  `posix_getpid_basic` is the live PID and `posix_times` / `posix_times_basic`
  differ by a few clock ticks. `posix_get_last_error_request_scope` is stale.
  `preg_inline_utf_backslash_c` now matches the reference: an inverted
  `(*UTF)\C` span wraps to `SIZE_MAX` and both sides abort with
  `Possible integer overflow in memory allocation (18446744073709551615 * 1 + 32)`
  (exit 134). Do not chase the posix stale.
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
  With a live server (OrbStack container `php-rs-mysql`, host port 53306,
  user `phpt` / password `phpt`) a filtered `-j 1` run that drops
  `fake_server.inc` plus `bug42378` and `mysqli_fetch_array_large` is
  **395 passed / 8 failed / 29 skipped / 3 stale** (435 tests). Read timeout,
  a corrupt `mysqlnd.sha256_server_public_key`, client/connection statistics,
  and the killed-connection `COM_STMT_CLOSE` warning now match. The 8 fails
  are not logic bugs: `bug36949` prints `NOW()` and flips when the run
  crosses a second (passes alone); `bug34810`, `mysqli_kill`,
  `mysqli_open_bug74432`, `mysqli_class_mysqli_interface`, `mysqli_poll` and
  `mysqli_poll_reference` differ only by the live `thread_id`;
  `mysqli_connect_attr` is libmysql forcing `_client_name=libmysql`.
  Do not chase them. Parallel runs race on several `CONFLICTS` tests (they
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
- Fresh `Zend/tests` remasure on `target-cli-agent` is **5272/31/130/3**
  (was 5269/33). The 31 fails are the known random, clock, PID, and
  allocator-size cases, including `oom_call_function_002` which times out at
  the default 60s and passes with `-t 120`. Stale: `GHSA-8mjj-2r7p-4hg2`,
  `asymmetric_visibility/trait_readonly_public_set`,
  `property_hooks/ast_printing_by_ref`. No new logic bugs. Do not chase them.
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
  `Zend/tests/gh18572.phpt` now matches the reference: dynamic-property
  objects compare through the property hashtable, so the stack-limit error
  is `during comparison` rather than `during object comparison`.
- `ext/sqlite3/tests/sqlite3_21_security.phpt` — same class: the filename comes
  from `uniqid()`, so only the hex digits differ. Tests that compare `time()`
  (`sqlite3_10_bound_value_name.phpt`, `sqlite3_12_unfinalized_stmt_cleanup.phpt`,
  `sqlite3_13_skip_all_cleanup.phpt`, `sqlite3_23_escape_string.phpt`) flip
  between pass and fail whenever the reference and php-rs runs straddle a
  second boundary. Fresh remasure: sqlite3 **97/1**, fileinfo **64/0**, zip
  **126/1** (`bug64342_0` is the other `uniqid` name). Do not chase them.
- `ext/pgsql` **94/3** and `ext/pdo_pgsql` **71/2** (together **165/5**)
  against `php-rs-pg` on port 55432. The 5 fails are live values:
  `00version` is `serialize($_ENV)`, `80_bug42783` is `now()`, `bug72197` is
  a large-object OID, `bug62498` is a temp-table OID, `bug68371` is the
  backend PID. Fixed timestamps and `pg_version()` match. Do not chase them.
  Fresh `-j 1` remasure after the PDO reentrancy change, on
  `target-zlib-agent`: pdo_mysql **157/2/10/1** (was 156/2), pdo_pgsql
  **71/2/5/0**. The four fails are live server counters (`pdo_mysql`
  `bug68371` `Questions`), libmysql connection attributes
  (`pdo_mysql_connect_attr`: `_server_host` missing and `_client_name` is
  `libmysql` rather than `mysqlnd`), the temp-table OID (`pdo_pgsql`
  `bug62498`), and the backend PID (`pdo_pgsql` `bug68371`). Stale:
  `pdo_mysql___construct` (socket error wording). Do not chase them.
- `ext/tidy` **51/0/1/0**. `tidy_repair_file("")` with `use_include_path`
  now raises `ValueError: Path must not be empty` before include_path
  resolution. The skip is resource-heavy `parsing_file_too_large`.
  `ext/pdo_dblib` **1/0/32/0**: 30 skips are no TDS server, plus one
  resource-heavy test and `common.phpt`. No SQL Server was started.
  `tests/run-test` **8/0/5/0**; skips are static OpenSSL and unsupported
  `--STDIN--` / `--EXPECT*_EXTERNAL--` sections. Do not chase them.
- `sapi/cgi/tests` **0/0/25/0** and `sapi/phpdbg/tests` **0/0/76/0** when
  run through the CLI harness. php-rs has no `php-cgi` or `phpdbg` binary.
  CGI skips are `CGI not found` or unsupported `--CGI--`/`--GET--`/`--POST--`.
  phpdbg skips are `--PHPDBG--`, `no --FILE--`, or
  `No TEST_PHPDBG_EXECUTABLE specified`. Do not treat these as CLI bugs.
- `ext/date` **686/9/13/0**. All 9 fails are the current clock:
  microseconds of `now` (`DateTime_construct_basic1`, `bug46108`,
  `date_create_basic`, `gh10218`, `gh10747-1`, `microtime_basic`),
  `gettimeofday()` usec (`bug35143`, `gettimeofday_basic`), and one GMT
  second on `gmstrftime_variation6` (the fixed `2008-08-08 08:08:08` input
  matches; three immediate reruns passed). `minuteswest` and `dsttime` match.
  Skips are Windows, 32-bit, `--CGI--`, or Darwin `strftime` TZ. Do not chase
  them.
- `sapi/cli/tests` **95/15/12/0**. The 15 fails are known flakes: clap help
  and exit 2 (`015`, `bug78323`, `gh9670`); `019` is `$_SERVER['_']` plus
  `REQUEST_TIME` (module order matches after that); Date headers
  (`bug65066_100`, `bug70470`, `bug81305`, `php_cli_server_013` through
  `015`); ephemeral ports (`bug69655`, `bug70264`, `bug73630a`,
  `php_cli_server_002`); `/private/var` versus `/var` plus a random upload
  name (`php_cli_server_005`). `php -i` now leaves `PHP_SELF`,
  `SCRIPT_NAME`, `SCRIPT_FILENAME`, and `PATH_TRANSLATED` empty, matching
  the reference (`tests/cases/output/cli_info_server.php`). `-r` still
  reports `Standard input code`. `ext/intl/uchar` **5/0**. `ext/zend_test`
  **0/0/159/0** and `ext/dl_test` **0/0/3/0**: the reference CLI does not
  load those modules. Do not port them.
- `ext/pdo_firebird` (52), `ext/com_dotnet` (39) and `ext/skeleton` (3) all
  carry `--EXTENSIONS--` for modules the reference CLI does not load
  (`pdo_firebird`, `com_dotnet`, `%EXTNAME%`). `scripts/phpt.py` skips those
  before running either interpreter. Do not port them.
- `ext/standard/tests/file/005_basic.phpt` and `copy_variation4.phpt` — both pass on a
  rerun; they flake under load. `touch_basic.phpt` compares a ctime that can cross a second
  boundary between the two interpreters.
- `tests/security` serial (`-j 1`) is **46/2/3/0**. The 2 fails are
  `open_basedir_fileinode.phpt` (each interpreter creates its own file, so the
  inodes differ) and `open_basedir_tempnam.phpt` (random suffix). Both sides
  still match the test's own placeholders. `open_basedir_disk_free_space.phpt`
  can move between runs, and `open_basedir_filectime` / `fileatime` / `filemtime`
  flake when the two runs straddle a second boundary. `-j 4` is not
  authoritative: every `open_basedir` test shares `tests/security/test`, so
  `open_basedir_lstat` (`mkdir(): File exists`) and `open_basedir_opendir`
  (`resource(N)`) fail only under parallel load and pass alone. Same-directory
  classes **283/0**, output **75/0** (20 skips are Windows or
  `--CAPTURE_STDIO--`), strings **9/0**. Do not chase them.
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
  Fresh remasure: filters **57/0**, misc **19/0**, image **39/2**. The two
  image fails are `oom_getimagesize_cws` and `oom_getimagesizefromstring_cws`
  (tried 83492864 vs 167002112). Do not chase them.
  `array_rand*` / `shuffle_*` remain random between interpreters.
  Fresh remasure: array **829/14** (12 unseeded `array_rand`/`shuffle`,
  `gh25311` allocation size, `bug29253` interpreter path plus `REQUEST_TIME`),
  serialize **168/0**, strings **697/4** (`004` shuffle histogram, two
  `str_shuffle`, `oom_str_word_count`). Do not chase them.
  Network/password/hrtime/general_functions remasure (`phpt.py -j 4`):
  network **47/4/17/0**, password **17/1/0/0**, hrtime **0/2/0/0**,
  general_functions **256/11/65/1**. Zero unexplained logic fails after
  `parse_ini_*` `${}` started reading `PG(configuration_hash)` (`vm.cfg`)
  so unknown `-d INI:WITH:COLON=…` expands. Remaining FAILs are flakes only:
  ephemeral ports (`ghsa-3cr5-j632-f35r`, `socket_get_status_basic`);
  syslog PIDs (`syslog_new_line`, `syslog_null_byte`); random bcrypt
  (`password_hash`); hrtime noise (`hrtime`, `hrtime_array`); PID /
  session id / `TEST_PHP_EXECUTABLE` path / rusage / sleep timing / `rand` /
  `uniqid` under general_functions (`bug39322`, `bug44394_2`, `bug67498`,
  `getmypid_basic`, `getrusage_basic`, `phpinfo`, `proc_open02`, `rand`,
  `sleep_basic`, `uniqid_basic`, `usleep_basic`). Stale:
  `gh24743_2`. Fresh remasure of the next standard dirs is already clean:
  url **31/0**, crypt **4/0**, dir **44/0**, directory **10/0**, mail **30/0**.
  math **162/0**, assert **21/0**, class_object **46/0**.
  time **7/0**, versioning **6/0**, ini_info **2/0**. Loose
  `ext/standard/tests/*.phpt` is **16/2**: `bug64370_var1` is
  `REQUEST_TIME_FLOAT`, `gh14643_longname` is an allocator size. Do not chase
  them.
  Do not chase them.
- `ext/bcmath` **169/0**, `ext/gmp` **98/0**, `ext/calendar` **48/0**,
  `ext/ftp` **65/0**. `ftp_nb_get_during_nb_transfer.phpt` can time out when
  the machine is loaded (the 60s harness fires before the 90s FTP poll); five
  serial reruns and a second `-j 4` pass were clean. Re-run it alone before
  treating a timeout as a logic bug.
- `ext/bz2` **22/3/2/0** and `ext/exif` **104/2/0/0**. Every remaining FAIL is
  an `oom_*` / `memory_limit` mismatch: bz2 `oom_bzcompress`,
  `oom_bzdecompress`, `oom_bzip2_decompress_filter`; exif
  `oom_exif_read_data_tags`, `oom_exif_scan_jpeg_header`. The two bz2 skips
  are resource-heavy. Do not chase them.
- `ext/gd` **280/0/59/1**. The stale test is
  `imagecreatefromstring_too_long.phpt`: the reference prints `Done`, while
  the test expects the too-long warning. The 59 skips are bundled-GD-only,
  old GD, xpm, Windows, or 32-bit. Do not chase them.
- `ext/sockets` **75/3/41/3**, `ext/xmlreader` **61/0/2/0**, `ext/xmlwriter`
  **51/0**. The sockets fails are ephemeral ports only
  (`socket_getsockname`, `socket_sentto_recvfrom_ipv4_udp`,
  `socket_sentto_recvfrom_ipv6_udp`). Stale: `mcast_ipv6_recv`,
  `mcast_ipv6_recv_limited` (macOS `Invalid argument`), and
  `socket_last_error_request_scope`. `socket_set_option` for `SO_LINGER` /
  `SO_RCVTIMEO` / `SO_SNDTIMEO` now array-casts objects, so `ArrayObject`
  storage is visible and `gh24748` matches. Do not chase the port flakes.
- `ext/zlib` **140/4/18/0**. The 4 fails are `oom_gzdecode`, `oom_gzgets`,
  `oom_inflate_add`, and `oom_zlib_inflate_filter`. Skips are CGI, Windows,
  or an older zlib header. `ext/pdo` **7/0/128/0**; every skip is the
  suite's own `no driver` result because `REDIR_TEST_DIR` is unset. The
  reference already loads `pdo` and `pdo_sqlite`. `ext/pdo_sqlite` **86/0/5/1**.
  A parameter `__toString()` during SQLite `EXEC_PRE` can no longer
  `bindValue`, `execute`, or `closeCursor`; those throw
  `Cannot modify a PDOStatement while parameter hooks are running`, and
  `pdo_sqlite_reentrant_bind` passes. Stale: `gh25588` (the reference prints
  `int(2)` and disagrees with the test's own `--EXPECT--`). Do not chase
  the OOM fails.
- `ext/intl` **459/4**, `ext/ldap` **58/0**, `ext/readline` **15/0**,
  `ext/uri` **319/10**. The intl and uri fails are all `oom_*` (reference
  OOMs while php-rs prints `not reached`, or both OOM at different sizes).
  `ldap_modify_batch_type_error_value.phpt` is stale: the pinned reference
  says `string given` for every type, while the test file expects the real
  type name. LDAP server tests stayed skipped. Do not chase these.
- `tests/cases/output/ob_memory_limit.php` — the buffer growth step that trips
  `memory_limit` depends on the live-set size the allocator reports, and this
  engine's heap model is ~5 KB above the reference's at that point, which moves
  the fatal one realloc earlier (1425408 vs 1441792). The case still exercises
  the growth model; the exact step is allocator-layout dependent, like the
  `oom_*` family.
- `ext/spl` remasure is **797/3/2/1**. The 3 fails are the known flakes:
  `SplObjectStorage/concurrent_deletion.phpt` (re-entrant `getHash()` count,
  `int(1357)` vs `int(1024)`), `bug65328.phpt` (`uniqid()`), and
  `DirectoryIterator_getInode_basic.phpt` (separate fixture inodes). Stale:
  `SplObjectStorage_unserialize_int_property_keys.phpt` (reference exits -11).
  Skips: Windows `SplFileInfo_getExtension_basic-win32` and `dit_001_noglob`
  (`GLOB_ERR`). `gh14639` did not fail this run. Do not chase them.
  `SplObjectStorage/gh14639.phpt` quotes the allocation that tripped the
  limit. Its fatal line also depends on executable/test-path footprint: the
  saved frame-location binary passes from its long artifact path, but copying
  both that binary and the reference-location candidate to the same
  `target/release/php-rs` path makes both report line 4 versus reference line
  5, with identical 2 MB limit and allocation size. Compare identical
  executable paths before treating a changed verdict here as a regression;
  the test remains enabled.
- `tests/basic/timeout_variation_0.phpt` and `timeout_variation_7.phpt` now
  match the reference. A taken jump reports the target opcode, which is the
  line Zend prints. `timeout_variation_8`, `tests/lang/045.phpt` and
  `tests/func/005a.phpt` also match. `tests/lang` is **281/0**, `tests/basic`
  **46/0** with stale `bug20539` (random `sess_<id>`), `tests/func` **14/0**.
  `bug71273.phpt` passes: the ISO-8859-1 `extension_dir` byte is accepted and
  the startup warning names the resolved library path.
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
