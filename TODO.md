# TODO — extension coverage plan

Acceptance is unchanged: merged stdout+stderr **byte-identical** to
`/opt/homebrew/bin/php -n`. An extension with 300 passing phpt tests and 3 unexplained
failures is unfinished; the last few failures are usually where the real bugs are.

Counts below are the number of `.phpt` files under `ext/<name>/tests` in
`/Users/eagle/Sourcecode/php-src`, and `pass/fail` is what php-rs measures today.
Re-measure before planning off a number — they go stale every merge. A row with
`—` has **not** been measured since the last merge; a missing number is honest, a
stale one is not.

```bash
REF_PHP=/opt/homebrew/bin/php python3 -I scripts/phpt.py -j 12 -t 60 \
  /Users/eagle/Sourcecode/php-src/ext/<name>/tests      # absolute path, always
```

For the whole corpus, use `scripts/phpt_suites.py`: it runs the same
`phpt.check()` but records every verdict, so one run yields the per-suite table
(`phpt.py -o` writes only the failing paths). This is what produced the numbers
below:

```bash
CARGO_TARGET_DIR=$PWD/_t cargo build --release
PHP_RS=$PWD/_t/release/php-rs REF_PHP=/opt/homebrew/bin/php \
  python3 -I scripts/phpt_suites.py /Users/eagle/Sourcecode/php-src verdicts.tsv -j 4
python3 -I scripts/phpt_suites.py --table verdicts.tsv
```

Use `-j 4` when other agents are running suites on this machine. A starved harness
reports false timeouts (`iso8859_encodings.phpt` needs ~25 s of real CPU).

## Whole-corpus baseline (2026-10-31, master `19d654af`)

> **Superseded for the suites below.** Seven branches merged after this
> measurement (dom cache aliasing, traits linking, curl, session, sapi/fpm,
> tokenizer, ldap). The per-suite numbers in the P1 table are re-measured on
> `973d080c` where they changed; the whole-corpus total has not been re-run.

Measured once, in this session, with the commands above (`-t` defaults to 60).

**22,424 tests: 14,998 passed / 2,796 failed / 3,728 skipped / 902 stale** (24 min).
Every number in this file comes from that run or from a per-suite run of the same
binary in this session, unless the row says otherwise.

Of the 2,796 failures: 817 are in **extensions we do not implement at all** (soap 584,
ffi 86, ldap 57, tidy 48, dba 34, snmp 5, odbc 3 — a missing extension is a failure, not
a skip, because the reference has it), 533 are in the five libxml-tree extensions that
merged this week, 256 in the other three merged extensions (phar 199, mysqli 55, intl 2),
and the remaining **1,190 are the real bug list** inside modules that are supposed to
work. Lead rows:

| suite | failures | note |
|---|---|---|
| `ext/soap` | 584 | not implemented; needs WSDL on top of the merged tree layer |
| `ext/dom` + `ext/simplexml` + `ext/xmlreader` + `ext/xmlwriter` + `ext/xsl` | 533 | tree layer merged; dom is 528 of them (see "`dom` — what is left") |
| `ext/ffi`, `ext/tidy`, `ext/dba`, `ext/snmp`, `ext/odbc` | 176 | P2, one dylib each (`ext/ldap` is done, below) |
| `ext/phar` | 199 | merged; see "`phar` — what is left" |
| `ext/mysqli` | 55 | merged; libmysqlclient shim, not mysqlnd — 416 skips are connection-gated |
| `ext/intl` | 3 | ICU 78; done but for `uconverter_oop_callback*` |
| `sapi/phpdbg`, `sapi/cgi` | 0 | all skip; `sapi/fpm` is implemented — 72 passed / 42 failed / 23 skipped |

**The failures inside extensions we DO implement** are the real bug list, in
priority order (all four columns measured in the same run):

| suite | pass | fail | skip | stale |
|---|---|---|---|---|
| `Zend/tests` | 5094 | 168 | 126 | 23 |
| `ext/standard` | 3147 | 172 | 519 | 54 |
| `ext/curl` | 149 | 13 | 18 | 2 |
| `ext/tokenizer` | 52 | 1 | 0 | 1 |
| `ext/session` | 207 | 36 | 22 | 8 |
| `ext/openssl` | 186 | 37 | 12 | 2 |
| `tests/security` | 1 | 32 | 3 | 15 |
| `sapi/cli` | 71 | 28 | 15 | 4 |
| `ext/opcache` | 283 | 21 | 678 | 9 |
| `tests/output` | 54 | 16 | 20 | 5 |
| `ext/spl` | 776 | 14 | 2 | 9 |
| `ext/ctype` | 35 | 13 | 1 | 0 |
| `ext/date` | 669 | 11 | 12 | 14 |
| `tests/classes` | 248 | 10 | 0 | 25 |
| `ext/sockets`, `ext/mbstring` | 66, 405 | 10 each | 43, 9 | 1, 24 |
| also failing (failure counts): `ext/hash` 8, `tests/basic` 7, `ext/reflection` 5, `ext/pcntl` 5, `ext/iconv` 5, `tests/lang` 3, `ext/posix` 3, `ext/pcre` 3, `ext/sodium` 3, `ext/libxml` 2, `ext/random` 2, `ext/zip` 1, `ext/sqlite3` 1, `ext/gettext` 1, `ext/filter` 1, `ext/pdo_odbc` 1, `ext/sysvsem` 1, `ext/sysvshm` 1, `tests/func` 1 | | | | |

`Zend/tests` re-measured 2026-11-04 with run-tests.php's own `ini_overwrites`
(see `scripts/phpt.py`): **5094 passed / 168 failed / 126 skipped / 23 stale**.
That change matters: without `fatal_error_backtraces=Off` the reference appends
a `Stack trace:` to every fatal, so a test whose failure message we do not emit
at all was classified `stale` (the reference "disagreed with EXPECT") instead of
`fail`. The 168 are the real list. Rough shape: ~40 missing compile-time
diagnostics (`<eof>` — our engine prints nothing where Zend fatals), ~25
`memory_limit` figures whose `(tried to allocate N bytes)` differs from the
reference's allocation, and the rest are message or ordering differences.

A handful of the 168 are still nondeterministic (`anon/004` uses `rand()`, the
`attributes/deprecated/.../value_unknown_at_compile_time_001` tests use
`random_int()`, `constexpr/constant_expressions_cast` and
`inheritance/deprecation_to_exception_during_inheritance_can_be_caught` print the
current time, `fibers/signal-async` prints its PID, the `settype` NAN tests use
`random_bytes()`, `gc/gc_037`/`gc/gc_045` print timing floats) and
`memory_get_peak_usage` compares our calibrated heap model against Zend's actual
startup usage. Re-run any of them serially before believing a failure.

`fibers/gh19983` flakes under parallel load (it allocates until `memory_limit`),
but it matches the reference byte for byte in a serial run: the huge-allocation
branch reports a power-of-two request without the zend_string overhead, since
such a request is a growing raw buffer rather than a string payload.

The release profile sets `incremental = false` for a reason: with rustc 1.97.1 an
incremental release build miscompiles `php-engine` (the word match at the top of
`ini_eval` collapses every arm into its `false` arm, so every unquoted `-d` value
becomes empty). The same source built without incremental is correct — do not turn
incremental back on without first checking `php-rs -d precision=20`.

`ext/standard`'s 172 split as: `tests/file` 36, `tests/http` 36, `tests/array` 19,
`tests/general_functions` 15, `tests/streams` 15, `tests/filters` 10, `tests/image` 9,
`tests/misc` 9, `tests/strings` 6, `tests/network` 5, `tests/serialize` 5, the rest 7.
A second full run of this suite reported 173 failures instead of 172. Six tests
differed between the two runs and **all six pass when run alone**, so ~3% of this
suite's failures are load flakes — re-run a single test serially before believing
it. Two shapes recur and are worth fixing once:
- **errno text on a direct `include`/`fopen` of a directory**: the reference says
  `Inappropriate ioctl for device`, ours `No such file or directory`
  (`file/bug35740.phpt`).
- **http tests compare `resource(N)` ids** (ours allocates fewer resources before
  the stream), which is a resource-table accounting gap, not an HTTP bug
  (`http/bug38802.phpt`).

## P0 — infrastructure, do before the next wave

These are cheaper than the extensions they unblock, and several are prerequisites
for more than one extension.

1. **`Zend/tests` is the largest oracle we have — 5411 core-language tests.**
   Re-measured on `9559728b`: **4422 passed / 478 failed / 126 skipped /
   385 stale**. That is the number to beat; a drop means a regression.
   - Remaining major clusters: `type_declarations` (32), `generators` (18),
     `closures` (20), `lazy_objects` (18), `magic_methods` (17), `property_hooks`
     (12), `type_coercion` (12), `list` (11), `gc` (9), `heredoc_nowdoc` (7),
     `fibers` (10), `offsets` (5).
   - Deferred, with what blocks each:
     - **flexible heredoc indentation errors** (7 left of 27): the scanner now
       validates every body line (`check_body_indentation` in
       `crates/php-lexer/`). What remains is `${expr}` deprecation line numbers
       inside nested heredocs, `heredoc_013`'s line, and the
       `warning_during_heredoc_scan_ahead` scan-ahead replay.
     - **lazy objects** (19 still failing): the core and the reflection API
       merged, with per-slot gating, proxy forwarding, `reset`, serialization and
       the debug tables done. What is left is per-behaviour diffs.
     - **fibers/generators GC cycle teardown** (fibers 27 + generators 30): the
       reference frees a suspended generator's frame during cycle collection and
       runs its `finally` blocks there; ours leaks or reorders them. Needs the
       cycle collector to own generator frames.
   Two blockers found while measuring, both still worth knowing before anyone
   re-runs it:
   - `Zend/tests/arginfo_zpp_mismatch.phpt` calls every internal function as
     `f(null, null)`. That used to chmod the *cwd* to mode 000 and leave the suite
     directory unreadable. **The destructive path is fixed** (measured today:
     `chmod("")`, `chmod(null, null)`, `mkdir("")`, `touch("")`, `is_dir("")`,
     `file_exists("")`, `filesize("")`, `lstat("")` all return `false` on both
     interpreters, and `realpath("")` still returns the cwd). These probes were
     run in a throwaway `/tmp` directory, not in the suite. Keep the history:
     this is what P0.7 was, and it is why the suite was run on a copy.
   - `tests/cases/recursion/var_dump_depth.php` is near the timeout on a loaded
     machine; `tests/run.sh` was raised to 30 s for it.
2. **Linkage parity check** (`scripts/check_linkage.sh`): compare `otool -L` basenames
   and versions of the built binary against the reference. It reports
   `linkage OK` on today's binary; the libraries the reference links and we do not
   are exactly the unported extensions (`libffi`, `libgmp`, `libicuio`, `liblber`/
   `libldap`, `libncurses`, `libnetsnmp`, `libodbc`, `libonig`, `libsasl2`,
   `libtidy`). We have already shipped two bugs of this class: a hardcoded
   `PCRE_VERSION` that beat the live 10.49 query, and a macOS SDK link path that
   silently swapped Homebrew libcurl 8.22 for the system 8.7.1. Both were invisible
   until a byte diff did not match. Run it with the binary you actually built:
   `scripts/check_linkage.sh _t/release/php-rs` (the default path is
   `target/release/php-rs`).
3. ~~**Server-backed fixtures**~~ — `scripts/test_servers.sh up` starts MySQL 8.0,
   PostgreSQL 16 and SQL Server (Azure SQL Edge, the arm64 build) on ports 53306,
   55432, 51433 and exports `PDO_{MYSQL,PGSQL,DBLIB}_TEST_*` plus `PG*`. Source it,
   don't execute it, when you need the variables in the shell. Two traps it handles:
   SQL Edge ships no `test` database (dblib reports a *login* failure without it) and
   `caching_sha2_password` over TCP needs a real account, so it creates `phpt`.
   **Not measured this session**: Docker/OrbStack is not running on this machine, so
   every server-backed PDO/mysqli test skipped with `could not connect`. Do not
   quote a server-backed pass count from today's baseline; bring the servers up and
   re-measure with `scripts/test_servers.sh up` first.
4. ~~**PDO driver trait**~~ — merged, and four drivers now sit on it: `sqlite`, `dblib`,
   `pgsql`, `mysql`. Measured today **without servers** (most connection tests skip):

   | suite | passed | failed | skipped | stale |
   |---|---|---|---|---|
   | `ext/pdo` | 7 | 0 | 128 | 0 |
   | `ext/pdo_sqlite` | 81 | 0 | 5 | 3 |
   | `ext/pdo_dblib` | 1 | 0 | 32 | 0 |
   | `ext/pdo_pgsql` | 3 | 0 | 74 | 0 |
   | `ext/pdo_mysql` | 5 | 0 | 164 | 0 |
   | `ext/pdo_odbc` | 1 | 1 | 9 | 15 |

   The counts from the last server-backed run (`pdo_mysql` 148/10, `pdo_pgsql` 69/3,
   `pdo_dblib` 31/0) are **deleted**: they cannot be reproduced without the
   containers, and today's skips are not a regression.

   Open, in order of user-visible impact:
   - **`odbc` is the only missing driver** (`getAvailableDrivers()` returns
     `dblib,mysql,pgsql,sqlite`, and `phpinfo()`'s `PDO drivers` row differs). Not
     attempted: this machine's `unixodbc` has no data sources configured
     (`odbcinst -q -d` is empty), so it could not be measured. Do not fake the driver.
   - `PDO::ATTR_PERSISTENT` is accepted and ignored — no connection pooling.
   - `pdo_mysql` is a **libmysqlclient shim, not mysqlnd**: `ATTR_CLIENT_VERSION` is
     presented as `mysqlnd 8.5.11`, but `_client_name` cannot be overridden
     (`pdo_mysql_connect_attr` fails on it, unfixable without porting mysqlnd), and
     statement rowsets are cancelled on close where mysqlnd keeps them on the connection.
   - `PDO::pgsql*` and `PDO::sqliteCreate*` are declared on `PDO` for every connection
     where the reference exposes them only on the matching driver (`pdo_mysql_interface`).
   - user stream wrappers do not emit `Deprecated: Creation of dynamic property
     <Wrapper>::$context is deprecated` when the engine sets the wrapper's `$context`
     property, so `ext/pdo_pgsql/tests/bug70861.phpt` fails on that line before it ever
     reaches PDO (engine gap, not a driver bug).
   - two `pdo_pgsql` tests (`bug62498`, `bug68371`) compare server-generated values — a
     table OID and a backend PID — across two connections, so they cannot match.
5. ~~**libxml2 tree layer**~~ — **merged and done this week**. See "Done this
   week (merged; do not re-plan)".
6. **Native stream-wrapper registry**: the wrapper boundary is now explicit enough
   for phar. Verified today against a real archive, byte-identical to the reference:
   `phar://` works through `file_exists`, `file_get_contents`, `stat`, `opendir` and
   `include`. What is still ad hoc is the *lookup*: `open_wrapper` special-cases
   `phar://` (`streams.rs:886`) and `zip://` inline instead of consulting a
   registry. One registry entry per scheme would be cleaner before a seventh
   caller, but it is no longer a blocker for anything.
7. **Empty paths are resolved to the cwd for syscalls** — **fixed this week**; kept
   here because the table is the record of the bug. Measured today on master, the
   two interpreters agree on every row (`false` on both, except `realpath("")`):

   | call | reference | php-rs today |
   |---|---|---|
   | `chmod("", 0755)` | `false` + Warning "No such file or directory" | `false` |
   | `chmod(null, null)` | `false`, nothing happens | `false`, nothing happens |
   | `mkdir("")` | `false` | `false` |
   | `touch("")`, `is_dir("")`, `file_exists("")`, `filesize("")`, `lstat("")` | `false` | `false` |
   | `realpath("")` | cwd | cwd (must stay) |

   It was not cosmetic: `abs_path("")` fabricated the cwd for syscall callers, and
   that is what destroyed the `Zend/tests` permissions via `arginfo_zpp_mismatch.phpt`.
8. **`open_basedir` is enforced on stream opens but not on the metadata calls.**
   Measured today with `-d open_basedir=/nonexistent`:

   | call | reference | php-rs |
   |---|---|---|
   | `file_get_contents`, `fopen`, `file_put_contents`, `unlink`, `copy`, `readfile` | `false` + warning | `false` + warning |
   | `include` | `false` | **succeeds** |
   | `opendir` | `false` | **returns a resource** |
   | `stat` | `false` | **returns the array** |
   | `scandir` | `false` | **returns 91 entries** |
   | `file_exists`, `is_dir`, `realpath` | `false` | **`true` / the path** |
   | `glob("/etc/*")` | `false` | **returns 85 paths** |

   Zend checks in `php_stream_open_wrapper` and in the stat family; the stream path
   is matched now (`fs::check_open_basedir`), the stat/dir/include path is not.
   This is a real security gap, not a test-count gap.
9. ~~**`phpinfo()` is unimplemented**~~ — implemented in `builtins/phpinfo.rs`
   (`phpinfo()` and `phpcredits()`), data-driven: one function per module builds that
   `PHP_MINFO_FUNCTION`'s rows, and `phpinfo_ini.rs` carries each directive's module,
   displayer and printed order. Both output modes are implemented: plain text for the
   CLI and the HTML page for `cli-server`.

   Measured today against `/opt/homebrew/bin/php -n`, byte for byte:
   INFO_GENERAL, INFO_CONFIGURATION, INFO_LICENSE, INFO_CREDITS and every
   `phpcredits()` flag are **identical**. Across `phpinfo(INFO_MODULES)`, **101 of
   the reference's 138 sections are byte-identical**; 4 differ and 33 are missing
   (modules we do not implement). The 4:
   - `PDO drivers` — no `odbc` driver (P0.4).
   - `Zip` — the reference prints `Libzip headers version 1.11.4` + `Libzip library
     version 1.12`; ours prints the one linked release, `Libzip version 1.12`.
     Hardcoding `LIBZIP_HEADERS_VERSION` would match; deliberately not faked.
   - `mbstring.substitute_character` — declared with a NULL default in php-src
     (`PHP_INI_ENTRY(..., NULL, ...)`, mbstring.c:943) but `errfuncs::ini_default`
     lists `"?"`, so phpinfo prints `?` where the reference prints `no value`.
     Fixing it changes what `mb_substitute_character()` reports at startup.
   - `mysqlnd` — we print a `Directive` table (`mysqlnd.collect_statistics`,
     `collect_memory_statistics`) that the reference does not print. Cause not
     verified: our `display_ini_entries` attaches every `phpinfo_ini.rs` row whose
     module is `mysqlnd`, and the reference's `PHP_MINFO_FUNCTION(mysqlnd)` does
     not appear to display those two.
   Missing sections are `dba`, `dom`, `FFI`, `intl`, `ldap`, `lexbor`, `odbc`,
     `opcache`, `PDO_ODBC`, `shmop`, `snmp`, `soap`, `sysvmsg`, `sysvsem`,
     `sysvshm`, `tidy`, plus MHASH rows — a missing extension, not a phpinfo bug,
     except `dom`/`intl`, which are implemented and simply have no
     `PHP_MINFO_FUNCTION` port yet (see their sections below).

   What genuinely remains:
   - `get_loaded_extensions()` lists 42 modules where the reference lists 66.
     `extension_loaded()` uses the same table, so it answers `false` for `ctype`,
     `mbstring`, `session`, `sockets`, `posix`, `filter`, `pdo`, `iconv`,
     `tokenizer`, ... even though those modules' functions are implemented. That is
     a registry gap: add each to the list in `errfuncs.rs` as it lands.
     `get_loaded_extensions_basic.phpt` fails on the count.
   - `phpinfo(INFO_VARIABLES)` prints `$_SERVER['REQUEST_TIME_FLOAT']`, so any test
     that compares whole output across the two interpreters flakes on the timestamp —
     `bug67498.phpt` is the known one; it matches the test's own `%A` expectation.
   - The HTML head omits the PHP/Zend logo data URIs (20 KB of base64 in `info.h`;
     no test reads them).
   - `zend_version()` still returns `4.5.0-dev` while the reference returns
     `4.5.11`; `ZEND_CORE_VERSION_INFO` in phpinfo reports `v4.5.11` so the Zend box
     matches. `tests/lang/bug20175.phpt` fails on exactly this. One of the two is
     wrong and they should agree.
10. **`prepare_builtin_args` materializes omitted arguments**: Zend leaves them absent.
    This shifts object handles (`spl_object_id`, `var_dump` `#n`) whenever a default is
    an object. It is engine-wide and touches every internal function, so it needs one
    focused investigation, not a drive-by fix. Not re-probed this session; the padding
    is still in `vm/calls.rs::prepare_builtin_args`.
11. **Timeout policy for large suites**: the interpreter is ~20× slower than Zend, and
    `tests/run.sh` already needed 30 s. Recording a per-suite timeout in AGENTS.md beats
    rediscovering a false FAIL.
12. **`max_execution_time` only covers the opcode loop**: the timer itself is
    implemented (`crates/php-engine/src/timer.rs`), so `set_time_limit()`,
    `-d max_execution_time=N` and `hard_timeout` behave as in Zend — including
    the second message from the shutdown phase and `_exit(124)` on the hard
    timeout. `tests/lang/045.phpt` passes and no longer leaks a process.
    What remains:
    - Only the dispatch loop, the return from an internal call, and
      `sleep()`/`usleep()`/`time_nanosleep()` poll the deadline (`timer.rs`'s
      `shortcut:` note). A script blocked inside one long builtin
      (`array_intersect` over millions of entries) answers a soft timeout
      through the hard timer's `(terminated)` message instead of Zend's plain
      one. Fix by polling from the hot loops of the builtins that can run longer
      than a second.
    - `ini_restore()` now replays the handler, which the timer needed; the other
      directives' `OnUpdate*` handlers still are not replayed.
13. **`cargo test` does not run the PHP corpus.** Conversion attempted and paused — see
    "PHP corpus as Rust tests — paused" below; read it before restarting that work.

### The PHPT runner has no output cap (found 2026-10-29, investigated, not fixed)

`run-tests.php`'s `system_with_timeout` appends every `fread` chunk to one PHP
string, so an interpreter that prints without bound kills the *runner* before its
timer fires — that is how a `goto` loop printing 39 MB in 5 s turned into
`Allowed memory size of 134217728 bytes exhausted`. The reference is no safer:
`memory_limit=128M` in `$ini_overwrites` is passed to the *tested* process with
`-d`, and the runner never calls `ini_set('memory_limit', …)` on itself, so its
own string is bounded only by the CLI default. php-rs has no output cap either,
and `memory_limit` (`crates/php-engine/src/mem.rs`) only bounds the script's own
heap, so a runaway `echo` loop is unbounded on both sides. The cheapest guard is
a byte budget in `system_with_timeout`: stop reading and fail the test once
`strlen($data)` passes ~16 MB. Left alone here — output buffering and
`memory_limit` are their own subsystem.

## Done this week (merged; do not re-plan)

- **libxml2 tree layer** (P0.5): `xmlSetTreeDoc`/namespace shims, create/append,
  XPath, serialization, schema/RelaxNG validation. It landed with the four
  extensions below and with the dom crash fix recorded under "`dom` — what is
  left".
- **openssl TLS half**: `tls://`/`ssl://` transports, `stream_socket_enable_crypto`,
  peer-cert capture, SNI, ALPN, version pins. `ext/openssl` is 186/37 today, and
  the 37 are not one cluster: 7 `san_*` + `peer_verification` (name matching),
  2 `sni_server*`, 5 `stream_*` (crypto flags/timeout/reneg/security level),
  2 `tls_min_v1.0_max_v1.1_wrapper`, the `openssl_spki_*` pair, and a dozen
  `bug*` cases. CMS/PKCS7 is a separate remaining item.
- **`mysqli`**: ported on the same libmysqlclient shim as `pdo_mysql`
  (`third_party/pdo_mysql/mysql_shim.c`), with mysqlnd's identity strings and
  protocol typing reproduced. 19/55 today; the 416 skips are connection-gated.
- **`phar`**: containers, signatures, metadata, the `phar://` wrapper, conversions,
  aliases, `setStub`, `phar.readonly`, phpinfo section. 203/199 today.
- **`include_path`**: `errfuncs::ini_default` now carries the reference's
  `.:/opt/homebrew/Cellar/php/8.5.11/share/php/pear`; measured today,
  `ini_get("include_path")` is identical on both interpreters. What still reads the
  old Debian value is a *nested* include failure: `tests/lang/bug43958.phpt` still
  prints `include_path='.:/usr/share/php'`, because `VM::new` seeds the field with
  that string (`vm/mod.rs:555`) and one include path reads the field instead of the
  INI entry. The item stays half-done.

## PHP corpus as Rust tests — paused (2026-10-28)

Attempted and stopped the same day: the conversion itself worked, but converting the rest
of the corpus (21,997 `.phpt`) is more work than the payoff justifies right now. What was
proven lives on branch `worktree-agent-phpt-harness` (17 commits, tip `a0396b8a`): a
generator (`crates/phpt-gen`), a parser/EXPECTF translator (`crates/php-phpt`), an
in-process runner (`crates/php-testkit`), 517 checked-in `tests/cases` and the
generated `Zend/tests` cases (`crates/php-corpus-tests/tests/gen_*.rs`) turned into
`#[test]` fns, and a coverage manifest under `tests/gen/` (`COVERAGE.md`, which lists
3415 of 5411 `Zend/tests` converted). Resume:

    git worktree add .claude/worktrees/phpt-gen worktree-agent-phpt-harness

Until then `.phpt` suites stay the coverage oracle (`scripts/phpt.py`) and the gate that
would have required converting them is not in force.

## Deferred from tests/lang

`tests/lang` is at **276 passed / 3 failed / 13 skipped / 2 stale** (13 skips are
platform gates). The three failures, measured today:

- `bug43958.phpt` — the nested-include `include_path` above.
- `bug20175.phpt` — `zend_version()` (`4.5.0-dev` vs `4.5.11`), P0.9.
- `bug19566.phpt` — `get_declared_classes()` returns 0 entries with no userland
  class and 1 after `class foo {}`, where the reference returns 300 and 301, so
  `array_search('foo', …)` is 0 vs 300. The test's `--EXPECTF--` is `int(%d)`, so
  it only fails because the values differ; the real bug is that our class table
  does not list the internal classes.

### `tests/lang/bug21820.phpt` — bison's `, expecting ...` clause (done)

Fixed in the parser crate. The earlier conclusion ("this needs bison's own state table,
lrpar's states do not line up") was **wrong in its premise**: Zend's grammar declares
`%expect 0`, so bison and lrpar build the same canonical LALR(1) automaton. State
*numbering* differs, but the expected-token set is a purely local function of a state,
so it can be recomputed over lrpar's table.

What bison actually does (`yypcontext_expected_tokens` / `yy_syntax_error_arguments`):

- a state with no shift actions reduces **without reading a lookahead**, so the error is
  reported from a later state than lrpar's first `Action::Error`; and a token missing
  from the table takes the state's default reduction rather than erroring;
- the default reduction is the state's modal reduce action (a reduction matching it is
  never listed);
- the list is capped at four (`YYARGS_MAX` is 5, one slot going to the unexpected
  token); with more than four bison prints **no** clause;
- terminals are ordered by `%token`/precedence declaration order, and `zend_yytnamerr`
  quotes a literal spelling but not a bare name.

`build.rs` now emits the parse table in bison's shape (`err_table.rs`: explicit actions
only, per-state default rule, bison's terminal ranks), and the error path replays the
token stream over it to reach the state bison would have reported from.

Known remaining divergences, all traced to the grammar rather than the new code:
mid-rule actions (`$@1`) that php-src's grammar has and ours does not, so the two
automata really do differ around `namespace <name> {`. `namespace A` reports
`expecting ";" or "{"` where Zend says `expecting "{"` (`Zend/tests/namespaces/
namespace_name_namespace_start.phpt`), and one interpolation-in-heredoc case differs
for the same reason. Restoring the `$@` markers in `zend.y` would remove the
divergence; that is a grammar change and was not attempted here.

## P1 — extensions whose library is installed and whose oracle runs locally

Ordered by tests-per-unit-of-new-risk. "Pattern" means we have already done exactly this
kind of integration before; follow the existing code rather than inventing a new one.
`tests` is the `.phpt` count; `today` is the measured pass/fail from the whole-corpus
run.

| # | ext | tests | today | what it needs |
|---|---|---|---|---|
| 1 | `pdo_sqlite` + PDO core | 89 + 135 pdo | 81/0 + 7/0 | merged; four drivers on one boundary — see P0.4, and the one missing driver (`odbc`). Server-backed counts were not measurable today |
| 2 | `calendar` | 54 | 48/0 | merged; 6 skipped are 32-bit only |
| 3 | `fileinfo` | 65 | 63/0 | native rule engine and embedded v19 database |
| 4 | `sodium` | 31 | 28/3 | merged; links Homebrew libsodium 26/31.0.0; the 3 are `random_bytes`/`password_hash` in the tests |
| 5 | `phar` | 575 | 203/199 | merged; remaining work in "`phar` — what is left" below |
| 6 | `pgsql` + `pdo_pgsql` | 102 + 77 | 3/0 + 3/0 | both merged over `libpq.5`. The counts are server-gated: 99 + 74 skip without the fixtures |
| 7 | `dom` + `simplexml` + `xmlreader` + `xmlwriter` | 907 + 166 + 63 + 51 | 326/528, 159/1, 61/0, 51/0 | tree layer merged. `dom` is the work: see its section below. **`simplexml`, `xmlreader`, `xmlwriter` are effectively green** |
| 8 | `gd` | 336 | 277/0 | merged; links `libgd.3` (4.11.0). 59 skips are libgd features the Homebrew dylib is not built with (bundled-GD-only, XPM, GD <= 2.3.2) |
| 9 | `intl` | 515 | 464/0 | Bounded serial upstream run, with 50 skips and one expected failure. The executable still links ICU4C 78.3 and exposes ICU 79.1 compatibility data. |
| 10 | `xsl` | 85 | 75/4 | merged. The 4: `xslt008`/`xslt008-mb` (libxml2 input callbacks bridged to PHP streams), `gh21357_2` (modern-DOM namespace-declaration attributes), `xsl-phpinfo` (missing `dba`/`dom` sections). See its section |
| 11 | `openssl` | 237 | 186/37 | merged; the TLS half is done. The remainder is CMS/PKCS7 plus 37 per-behaviour cases (7 `san_*`/`peer_verification`, 2 SNI, 5 `stream_*`, `spki`, `bug*`) |
| 12 | `zlib`, `hash`, `zip`, `bz2`, `exif`, `gmp`, `bcmath`, `random`, `posix`, `pcntl`, `xml`, `uri`, `sqlite3`, `ftp`, `gettext`, `readline`, `ctype` | — | merged | keep green; these are the regression canaries. Measured: `zlib` 132/0, `hash` 73/8, `zip` 123/1, `bz2` 21/0, `exif` 100/0, `gmp` 98/0, `bcmath` 167/0, `random` 66/2, `posix` 56/3, `pcntl` 28/5, `xml` 58/0, `uri` 311/0, `sqlite3` 92/1, `ftp` 65/0, `gettext` 18/1 (`gettext_phpinfo`), `readline` 15/0, `ctype` 35/13 |

### Native dependency removal

Migrate one backend at a time. Build the release executable, run the
affected php-src suites serially with the bounded harness, and compare
stdout, stderr and exit status with the pinned PHP reference. Verify
removal of each old backend in the build scripts, Cargo dependency tree,
and executable symbols or linked libraries. Vendored static libraries
also require a symbol or build-input check.

| C backend | Rust replacement | Compatibility work and removal check |
|---|---|---|
| libxml2 | [xmloxide](https://github.com/jonwiggins/xmloxide) | Modern HTML parsing has started. Replace the shared tree, XML parser, serialization, XPath, validation and stream adapters. Verify DOM, SimpleXML, libxml, XMLReader, XMLWriter and XSL before removing the link. |
| libxslt / libexslt | [Xee](https://github.com/Paligo/xee) | Verify the XSLT 1.0 surface, EXSLT, PHP callbacks, stream loading, parameters and security preferences. Reuse the native DOM interchange and remove both links after XSL passes. |
| ICU4C | [ICU4X](https://github.com/unicode-org/icu4x) | See the intl migration below. |
| libmagic | Native Rust evaluator | Removed the C build. Rust reads PHP's compiled v19 database and runs the detectors and custom rules. See the fileinfo migration below. |
| PCRE2 | Native Rust engine or port | [rust-pcre2](https://github.com/BurntSushi/rust-pcre2) still links PCRE2. Inventory PCRE-specific syntax, byte and Unicode matching, captures, limits and errors before selecting or porting an engine. Verify the preg callers and removal of `pcre2-sys`. |
| timelib | Rust date/time implementation using `std::time` for clocks | Preserve PHP's signed timestamps, calendar and relative arithmetic, time zone transitions, date parsing and diagnostic offsets. Verify DateTime, date and intl callers before dropping the vendored build. |
| bundled POSIX glob | [glob](https://github.com/rust-lang/glob) and PHP compatibility code | Removed the vendored C build and verified that the release binary has no bundled glob symbols. The affected standard, SPL, ZIP and open_basedir tests pass on macOS, with 5 platform or build skips. A 5,031-case pattern and flag matrix matched PHP. Malformed POSIX class syntax that can crash the reference returns safely in Rust. |
| uriparser | [fluent-uri](https://github.com/yescallop/fluent-uri-rs) | Removed the vendored build and RFC 3986 FFI. Bounded functional URI suite: 317 passes and 3 Zend-test skips. The 1,715-case URI matrix matched the reference. Six RFC 3986 OOM fixtures complete within the Rust memory budget where PHP reaches its allocator limit. The remaining RFC fixture passes the upstream harness. The separate WHATWG parser still uses Lexbor, and its validation-errors OOM case reached the suite memory watchdog. |

Xee 0.1.6 now executes `transformToXml`, `transformToUri` and
`transformToDoc` for a bounded subset of XSLT
1.0 documents with root and unqualified element templates, literal elements,
unqualified attributes and text, and simple XPath selections in
`value-of` and `for-each`. Attribute value templates support paths and
doubled braces. Attributes retain their order and use PHP's XML escaping
in string and stream output.
Downward `apply-templates` dispatch supports explicit child paths and the
built-in rules for unmatched nodes. The adapter implements
first-node semantics for `value-of`, literal `xsl:text`, top-level string
parameters with namespace resolution, and text output. Conditional templates
support `xsl:if` and `xsl:choose` with node-set existence, string comparisons,
boolean constants, and negation. Xee 0.1.6 lacks
external XSLT parameter binding, so supplied
values are quoted as XPath string literals and compiled into a temporary
program for that transformation. XML result output supports declaration
omission, XML version, standalone, `indent="no"`, and UTF-8, ISO-8859-1,
and US-ASCII encodings. Imports accepted by the Rust backend
keep a cloned stylesheet document and compile it with libxslt only when
a later operation needs the fallback. Document results are constructed
from Xee's result tree when the original stylesheet line for each literal
element can be recovered. Extend template matching and dispatch, result
namespaces, lexical parameter keys and computed defaults,
callbacks, serialization, limits and stream loading before removing the
libxslt and libexslt links.

Audit remaining native libraries after these replacements, including the
separate WHATWG URI parser and the libraries built or linked by workspace
crate dependencies.

### `fileinfo` — native Rust migration

Rust now loads compiled v19 databases, including the embedded database,
and handles header validation, byte swapping, numeric masks and
comparisons, Pascal and 16-bit string conversion, string and search rule
matching, indirect offsets, DER rule matching, text encoding and description
details, and the CSV, JSON, SIMH and tar detectors. CDF header decoding,
allocation tables, directory decoding, stream lookup, long and short stream
assembly, summary properties, and document classification also run in Rust.
Local file opening and reads also run in Rust. The build no longer
compiles `cdf.c`, `readcdf.c`, or `fsmagic.c`. The probe dispatcher
and buffer entry point run in Rust. Rust invokes the magic rule engine and handles default
results and MIME charset suffixes. The text path now owns decoding, rule
input preparation, and description assembly in Rust. The release build
no longer compiles libmagic's `ascmagic.c` or `encoding.c`.
Rust also owns initialization and end-of-file reads for the shared rule
buffer, replacing `buffer.c`.
Rust formats Windows, Unix and DOS date/time operands, varints, and
printable byte strings. Locale-dependent calendar output still calls
the host libc.
Rust traverses the loaded rule groups for both regular and indirect
lookups, including continuation levels, conditionals and default rules.
Rust also resolves named rules across databases and manages nested
`use` evaluation. Rust reads rule operands, checks the recursion limits,
and dispatches indirect and named rules. It prepares initial, relative and end-of-file offsets
and calculates continuation offsets for numeric, string, search, regex
and DER rules. Rust prepares operand bytes and search regions and converts
operands to host order. Rust checks rule operands and tracks match
positions. Rust selects annotations, expands executable-mode expressions,
and formats description operands. Rule regex validation and matching call
PCRE2 through Rust's existing bindings. Fileinfo no longer compiles its
C PCRE bridge. Formatted output still calls the C printf helper.
CDF allocation requests are checked
against the request's PHP memory limit. The upstream
and differential suites each report 64 passes and one locale skip,
including a pass for the CDF memory-limit regression.
PHP's CDF classification returns after successful summary handling in
every flag combination, so the standalone catalog parser has no caller
in the detection path.
Local paths are opened as streams before classification, including
`/dev/null` and Unix socket paths. File-backed rules retain access to
the descriptor for reads beyond the initial buffer.
The release configuration had no compression probe enabled. Removing
`compress.c` drops that build input. Compression detection still needs
implementation if PHP exposes it in the target configuration.

Rust selects database paths, including `MAGIC` lists and the built-in
database, owns the loaded rule maps, and reads custom text database files
and directories in sorted order. Rust dispatches each rule line, parses
MIME, Apple, extension and strength annotations, decodes string and numeric
operands and their modifiers, parses direct and indirect offsets,
selects rule types and relations, and copies descriptions with PHP
spacing and truncation rules. Rust also allocates continuation records
and tracks conditional branches at each level during parsing. The rule
type table and description format validation are also in Rust. Text
database loading now classifies rule groups, computes strength, and
orders groups with PHP's bytewise tie-breaker. It uses the host sort
for the ordering of duplicate roots with different continuations.
Rust coalesces the sorted groups into the same records used for compiled
databases. Rust owns the runtime handle, continuation snapshots, output
buffer reset, and printable output. Rule diagnostics and debug dumps
run in Rust. Rust validates dynamic rule formats before dispatching to
the platform formatter. It embeds the byte-identical v19 magic database.
The release build compiles no Fileinfo C sources or libmagic archive.
Fileinfo regex matching still uses the project's PCRE2 bindings.
Keep PHP's stream handling and flags in the existing extension adapter.
Port the remaining format-specific detection stages outside the rule evaluator. Check exact
description and MIME output against the same fixture corpus, including
date formatting, unsigned values, and nested compression. Verify custom
database diagnostics and the full bounded suite before removing the C
library.

### `intl` — native Rust migration

Normalization now uses [ICU4X](https://docs.rs/icu_normalizer/2.4.0/icu_normalizer/)
and generated Unicode 17 mappings for NFKC casefold and raw compatibility
decomposition. All 55,695 form and input combinations in the differential
probe matched PHP, and the release binary no longer imports `unorm2_*`.
The bounded functional intl run had 450 passes, 7 failures, and 50 skips.
Allocation-stress cases were omitted.

`IntlChar` predicates, simple case mappings, bidi mirroring and paired
brackets, combining classes, and category enumeration now use ICU4X.
The differential probe covered 13,677 code points and the complete category
range sequence. Numeric values, digit conversion, and block codes now use
Rust tables generated from the pinned PHP reference. All 1,114,112 code
points matched for numeric value, block code, decimal value and radix-36
conversion. Character age, Unicode version, integer property bounds, digit
formatting and FC_NFKC closures also use Rust. The age and closure sweep
matched all code points, and property bounds matched IDs -1 through 0x8000.
Binary and integer property queries now use packed ranges from the
reference. A differential probe matched 151,140 property and code-point
combinations around range boundaries. The four property alias methods now
use generated ICU 79.1 name tables. All 2,631 aliases matched the reference
trie, and a 31,791-case PHP probe covered name choices and loose matching.
Forward character names and enumeration now use generated Rust data, with
algorithmic Hangul and hexadecimal names. All four name choices matched
the reference across the full code-point range. Reverse lookup now uses
Rust and matched 3,726 differential cases, including loose matching, name
choices, and synthetic extended names. IntlChar has no remaining ICU4C
calls.

Grapheme length, slicing, splitting, extraction and edit distance use
ICU4X segmentation with the reference ICU 79 rule for Indic conjuncts.
The Unicode 17 and 18 break corpora and 1,500 mixed valid and malformed
UTF-8 cases matched the reference. The bounded functional suite retained
450 passes, 7 existing failures, 50 skips and 1 expected failure.
Character break iteration now shares the ICU4X grapheme boundaries and
uses a Rust cursor for navigation. Its Unicode 18 and randomized navigation
probe matched 1,089 cases. The ICU4C handle still provides locale metadata
and compiled rules. Grapheme search now uses ICU4X boundaries for offsets,
match filtering, and UTF-8 slicing, and matched 1,995 input combinations.
Grapheme edit distance uses ICU4X collation for supported locale options
and matched 1,674 reference comparisons. Search collation tailoring,
unsupported locale options, and rejected locale tags use ICU4C for
compatibility. Locale-tag translation and grapheme substring matching
still use ICU4C.

IntlListFormatter now uses ICU4X for list patterns and Rust compatibility
patterns for locale data absent from the compiled provider. It preserves
ICU 79 Hebrew punctuation and process-default fallback. All 8,343
locale, type and width combinations and all eight list formatter PHPTs
matched the reference. Locale primary-language extraction and ISO 639
validation now use Rust in list, number and date formatters. All 18,276
locale IDs in the primary-language and validation probe matched. Script
and region extraction now also use Rust and matched 20,773 locale IDs.
The same probe matched 19,273 structured inputs through parseLocale.
Locale variant extraction now uses Rust and matched 3,613 IDs through
getAllVariants and parseLocale, including legacy separators and POSIX
extensions. Locale keyword enumeration and value validation also use Rust
and matched 1,611 locale IDs. Calendar keyword values now use the pinned
preference table with Rust region resolution, including rg and sd. The
release binary no longer imports ucal_getKeywordValuesForLocale. All
5,446 probe cases and 69 calendar and iterator PHPTs matched PHP.
Locale direction now uses Rust for explicit
scripts and common-language defaults, with ICU4X likely-script inference
for the remaining cases. The direction probe matched 19,452 locale IDs.
Likely-subtag expansion and minimization use ICU4X CLDR 49 with the pinned
ICU alias tables and PHP compatibility rules. The probe matched 26,074 IDs.
Process-default selection and normalization now use Rust. Locale
canonicalization and the number/date formatter callers also use the Rust
normalizer, which matched 1,275 IDs. BCP 47 to ICU locale ID conversion
now uses Rust and generated ICU 79.1 alias and keyword data. The direct
probe matched 5,532 tags, and the release binary no longer imports
uloc_forLanguageTag. The reverse conversion also uses Rust and matched
6,080 strict and permissive cases against ICU 79.1. The release binary
no longer imports uloc_toLanguageTag. The locale, list formatter and
grapheme edit-distance run reported 37 passes and seven ICU-version
skips. List formatter lookup now uses the base locale for pattern data
and follows ICU process-default fallback for the legacy Yiddish ID.
The list formatter matched 8,271 cases plus 1,404 checks across three
process locales.
Locale::setDefault updates request INI state without changing the process
locale. The probe matched 65 environment and runtime cases. Malformed
environment IDs that crash the reference use en_US_POSIX.

Strict UTF-8 and UTF-16 conversion and byte-to-UTF-16 offsets now use
shared Rust helpers across intl. The executable no longer imports
u_strFromUTF8, u_strToUTF8, or their substitution variants. Shared ICU error
name lookup now uses a Rust table from the pinned PHP reference and
matched 67,329 numeric codes. HTTP language
negotiation still uses ICU's distance-based LocaleMatcher.

Built-in resource bundle locale enumeration uses Rust tables generated
from the pinned ICU 79.1 reference. External bundle enumeration and
resource access still use ICU4C.

IntlTimeZone::getTZDataVersion uses the pinned Rust timezone metadata
(2026e). The release binary no longer imports ucal_getTZDataVersion.
IntlTimeZone::useDaylightTime uses the same pinned zoneinfo data to
check the current UTC year, including historical transitions and
recurring rules. Its ICU4C shim entry point was removed.
IntlTimeZone::getOffset and timezone debug output use Rust with the pinned
zoneinfo history and recurring rules. The differential probe covered all 639
named IDs, historical transition boundaries, and sub-second and non-finite
timestamps. The timezone PHPTs reported 45 passes and six skips.
Windows-to-IANA time zone lookup uses Rust and the ICU 79.1 mapping
table. All 1,218 lookup cases matched the pinned PHP reference. Canonical,
IANA and Windows ID lookups use the generated Rust tables and track the
cache behavior for embedded NULs. A fresh-process probe matched all 638
system IDs. The ICU canonical ID and IANA shim calls were removed. Date parsing
now writes back the UTF-8 offset on failure.

The explicit GMT display styles and all eight styles for custom fixed offsets
and unknown zones use Rust and pinned locale patterns and digits. The
fixed-offset matrix matched 6,356 rows across the installed locales and
numbering system options, including Hebrew directional marks.
A 5,851-row comparison covered installed locales, system IDs, and numbering
system options. The date formatter applies the pinned Portuguese GMT wrapper
to timezone fields. Both ICU 79.1 formatObject regression tests pass.
IntlTimeZone now stores Rust-owned IDs and rule types. Construction, cloning,
and GMT offset conversion to DateTimeZone no longer allocate ICU calendars.
A 659-case comparison covered system IDs, custom offsets, and unknown IDs.
`IntlTimeZone::createDefault()` now uses the host TZ setting, zoneinfo path, and
system standard offset. The process default is cached across Intl calendar
and formatter construction. Finish migrating localized names for named
zones and preserve fixed host-zone objects when passing them to calendars
and date formatters.

UConverter's availability, alias, and standards enumeration use generated
Rust tables. The metadata probe matched 6,207 rows, and the six ICU
enumeration symbols were removed from the release binary.
Base UConverter objects and transcode use Rust for pairs of UTF-8, ASCII,
ISO-8859-1, UTF-16 and UTF-32 encodings, including explicit byte orders. The
2,511-row and 4,896-row probes covered malformed input, byte-order marks,
substitution, clones, reverse direction, and ICU fallback. Mixed conversions
now run the supported side in Rust, passing UTF-16 to or from ICU for the
other encoding. The mixed-conversion probe matched 7,448 rows, including
isolated surrogates from CESU-8. Rust handles UTF-16 versions 1 and 2 and
the Java UnicodeBig and UnicodeLittle aliases. Rust resolves the four
platform-endian UTF-16 and UTF-32 aliases and handles their version and
locale options. A 100-case comparison matched pinned PHP. A 20,102-row probe checked
byte-order marks, error substitution, aliases, and mixed conversions.
CESU-8 uses Rust and preserves isolated UTF-16 surrogates until the
destination encodes or substitutes them. The CESU-8 probe compared
136,214 input sequences against the pinned PHP reference. Subclasses
still use ICU converter handles.
Generated Rust maps cover 135 legacy single-byte converters, including
Windows-1252, ISO-8859 code pages, and EBCDIC. The differential probe checked
all 256 input bytes and every generated reverse mapping per code page.
Ambiguous aliases retain the ICU warning. Rust also handles 54 EBCDIC
newline-swap variants. The 195-row differential probe covers all generated
maps and selected aliases. Stateful code pages and combinations of
converter options still use ICU.

Rust now dispatches subclass callbacks during ICU conversion, clone and
close. It retains both conversion passes and their reset events, passes the
status by reference, and checks target capacity when appending substitutions.
The four callback and shutdown PHPTs match the pinned reference. The bounded
serial upstream intl suite has 464 passes, zero unexpected failures, 50 skips
and one expected failure. To replace ICU converter handles in subclasses,
implement the same callback events, preflight capacity and error behavior
in the native codecs. Verify reentrant conversion and encoding replacement.

The complete serial Intl differential run against PHP 8.5.14-dev now has
465 passes and 50 skips. BreakIterator debug output uses the pinned ICU
version. Grapheme edit distance and normalization preserve PHP's UTF-16
allocation checks under `memory_limit`.

Migrate the remaining character properties, break iteration and locale
operations. Compare collation and localized formatting against the PHP
reference with pinned Unicode, CLDR and time zone data. Port the PHP-facing
semantics for offsets, parsing, error codes, options and locale fallback.
Inventory message formatting, transliteration rules, resource bundles,
spoof checks and converter callbacks individually, and implement missing
operations in Rust. Verify the complete serial `ext/intl` suite and remove
the ICU4C links and C++ shim after their last consumers migrate.

DOM, XMLWriter and XSL callback registration share Rust XML name
validation generated from the pinned libxml 2.9.13 reference. The DOM
probe matched 253,808 checks. A further 4,530 malformed and mixed byte
inputs matched through both legacy element factory paths. The three libxml
name validator imports are gone. Invalid XML scalar diagnostics now
come from Rust and appear in the shared PHP error APIs.

The xmloxide HTML parser path now prescans the first 1024 bytes for
meta encoding declarations after checking the override and BOM. It matched
228 reference charset probes. The HTML encoding suite still has 16
failures, including serialization differences after decoding succeeds.

Modern HTML saveHTML/saveHTMLFile now serialize the existing DOM tree in
Rust, including HTML escaping and output encoding. Bounded DOM results
improved from 506 passes / 385 failures to 542 passes / 349 failures,
with 19 skips and no newly failing tests. The serializer still reads
libxml-backed nodes. Modern HTML innerHTML and outerHTML getters now
share the Rust serializer and return UTF-8 independent of document charset.
The bounded modern HTML suite has 54 passes, 58 failures and one skip.
Modern HTML property setters now parse fragments with xmloxide, then
splice them into the libxml-backed tree. XML fragment parsing and
serialization have separate paths.

Modern HTML document factories also use xmloxide for LIBXML_HTML_NOIMPLIED.
The Rust tokenizer tracks explicit wrappers and hoists children of implied
ones. The bounded modern HTML suite improved to 59 passes, 53 failures and
one skip. Wrapper detection approximates the initial tree builder modes;
the XML serializer still differs on the NOIMPLIED namespace fixture.

Dom\Implementation::createHTMLDocument uses the xmloxide document path
and inserts the supplied title as text. The legacy DOM parser no longer
has a modern HTML mode. The bounded DOM suite has 550 passes, 341 failures
and 19 skips.

Modern XML factories validate parser flags and file paths before entering
the parser. Single-line documents with explicit UTF-8 or Windows-1252
overrides can now decode in Rust and parse with xmloxide. The fallback applies
the override through libxml2. DTD named access and declaration cloning now
match PHP. The modern XML differential run improved from 35 to 44 passes
out of 48. The serial upstream DOM run before the DTD changes yielded 610 passes,
280 failures and 19 skips with `oom_xpath.phpt` excluded after it hit the
512 MiB process-group watchdog. Match PHP's allocation limits for that
million-node fixture before attempting another full run at the same cap.

Legacy `DOMDocument::loadXML`, `simplexml_load_string`, and the string form
of `SimpleXMLElement::__construct` parse supported XML with xmloxide. The
shared tree retains legacy base URI, encoding, standalone metadata, and
scoped namespace declarations, including prefix rebinding and default
namespace resets. The parser preserves DOM source lines and normalizes
physical XML line endings. Modern DOM also parses supported multiline
namespace declarations with xmloxide. XPath resolves the in-scope bindings,
and C14N temporarily exposes declarations to libxml while preserving the
original DOM attributes. Ambiguous text line metadata, DTDs, and parser
diagnostics still use libxml2. SimpleXML stops building XPath results once
the PHP allocator reports a pending memory-limit error. DOM prunes its
wrapper cache when the table grows, avoiding a scan on every insertion.
Both million-node XPath fixtures match the pinned reference and pass the
serial upstream harness under a 384 MiB process-group watchdog. The full
SimpleXML suite has 164 passes and two skips. The full DOM suite has
622 passes, 269 failures and 19 skips.

The xmloxide path decodes XML declarations and explicit encoding overrides
for UTF-8, US-ASCII, ISO-8859-1, Windows-1251 and Windows-1252. It preserves
the original encoding label and source lines. A pinned-reference probe
matched DOM and SimpleXML file and string loads with both libxml2 parser
entry points disabled. The same path handles UTF-8, UTF-16LE and UTF-16BE
BOMs with compatible declarations or explicit matching overrides.
Bare, SYSTEM and PUBLIC document type declarations with absent or empty
internal subsets use xmloxide under the supported parser flags. The adapter preserves
their position, identifiers and line-number behavior, including in UTF-16
documents. Internal subsets containing unique element declarations,
comments and processing instructions parse through xmloxide. Element
declarations cover `EMPTY`, `ANY`, mixed content, and element-only
sequences and choices. The adapter adds them to the shared DTD tree in source
order, and modern DOM writes them in Rust. Subsets containing only comments
and processing instructions are visible through legacy `internalSubset`,
while document serialization omits them. The content tree bridge bounds
depth at 128. A 318-model comparison with the C parser and modern XML
serializer entry points disabled matched the pinned PHP reference.
SYSTEM and PUBLIC notation declarations also parse through xmloxide.
The shared notation map preserves identifiers, and modern DOM serializes
notations in libxml hash-table order before the other declarations.
Multiple entries can appear in a different order across requests because
libxml seeds its hash tables per instance. Literal internal general
entities and unparsed external entities with `NDATA` now parse through
xmloxide and serialize through the modern Rust serializer. The adapter
preserves their declaration order, original literal, identifiers, and
base URI. Numeric character references in internal general entity values
retain their original spelling in the declaration and are decoded in the
replacement text. References to internal entities in content and ordinary
attributes preserve their reference nodes and share the declaration's
replacement tree. Text replacements can reference other text entities,
with dependency and expansion limits before materialization. Markup
replacements use the shared xmloxide tree when their namespace bindings
are local to the replacement and no DTD attribute defaults are present.
Context-dependent markup and attribute expansions through `&lt;` still
use libxml2.
Internal `ATTLIST` declarations for
`#IMPLIED` and `#REQUIRED` use xmloxide for scalar, enumeration, and NOTATION
types. The bridge normalizes tokenized values and registers IDs in the
shared tree. The modern Rust serializer writes one declaration per attribute,
including qualified names and ordered enumeration values. The libxml2 parser
still supplies diagnostics for duplicate enumeration tokens and duplicate IDs.
Internal defaults and `#FIXED` values parse through xmloxide. Ordinary defaults
support character references and references to previously declared plain-text
entities. The adapter preserves PHP's DTD spelling and inserts ordinary
attribute nodes when `LIBXML_DTDATTR` is set. Namespace defaults bind
prefixes with and without that flag, after explicit namespace declarations.
Supported character and plain-text entity references in namespace defaults
preserve PHP's lexical namespace URI. Explicit tokenized attributes preserve character references
and plain-text entity references, including the lexical ID lookup used
before tree mutation. With `LIBXML_DTDLOAD` or `LIBXML_DTDATTR`, xmloxide
parses supported local external subsets up to 256 KiB. It decodes UTF-8
and UTF-16 BOMs and supported text declaration encodings, including
ISO-8859-1 and Windows-1252. Relative
system identifiers resolve against the document's directory. The adapter
preserves internal declaration precedence and keeps the external subset
out of document serialization. Literal external `INCLUDE` and `IGNORE`
sections are processed in Rust, with section nesting bounded to 128.
Literal internal parameter entities in an external subset can supply
complete declarations and conditional section keywords. The Rust path
bounds cumulative input to 256 KiB and parameter expansion depth to 31.
Referenced local parameter files resolve relative to their declarations,
with up to 64 parameter file reads. Parameter references can also supply
tokens inside external `ELEMENT` and `ATTLIST` declarations. References
inside quoted attribute defaults remain literal. Custom loaders, nonlocal
resources, unsupported encodings, entity-value expansion, and unsupported
conditional section contents still use libxml2.
Entity references in namespace
declarations and `xml:id`, markup replacement text, other entity forms,
and unsupported encodings also use the libxml2 parser.
Conflicting encoding declarations also use it.
The modern DOM Rust serializer writes generic UTF-16 with PHP's BOM
placement for documents and subtrees. Byte comparisons cover explicit
document nodes, attributes, non-BMP text, file output and save flags.

Legacy and modern DOM and SimpleXML also parse eligible local regular files
with xmloxide. The Rust path uses the VM working directory and preserves
each API's document URI, including local `file://` and `file://localhost`
URLs with percent escapes. Valid `data://` streams use the PHP stream wrapper
and xmloxide within the 256 KiB native input budget. Local
`compress.zlib://` streams use the same budget for both compressed and
decoded bytes. This XML path and compressed SWF image probing use flate2's
Rust `miniz_oxide` backend. PHP's one-shot and incremental inflate APIs,
Phar's in-memory inflate helpers, and the `zlib.inflate` stream filter use
`libz-rs-sys` 0.6.8. The serial zlib suite has 142 passes and 20 skips, including
all nine memory-limit fixtures. The compression entry points reuse the
input string and preflight the output allocation.
The `libz-rs-sys` 0.6.8 probe with its gzip file APIs enabled passed 138
tests with 20 skips. Four tests differed from the pinned reference.
Default-level `gzdeflate`, `gzcompress`, and `gzencode` produced longer
output in `001.phpt`, `002.phpt`, and `003.phpt`. The sync-flush stream
in `bug48725.phpt` emitted 137 bytes where PHP emitted 69. Keep the C
encoder until a Rust implementation matches stock zlib 1.2.12's match
selection and block emission at every PHP compression level, strategy,
window size and flush boundary. The Rust inflater matched the pinned
reference across 90 combinations of input, encoding and chunk size.
The differential zlib suite has 141 passes, three allocator-size
diagnostic differences reproduced by the C baseline, and 18 skips.
Gzip file reads use the same Rust backend. A pinned-reference comparison
covered seeking across gzip members, transparent reads of uncompressed
files, truncated trailers, checksum errors, and trailing bytes. The
serial zlib and differential verdicts stayed the same. The binary no
longer imports C `inflate*`, `gzread`, `gzeof`, or `gzerror`.
Gzip file writes still use `libz-sys`. Verify them with the full suite and a
compressed-byte differential matrix and verify the executable imports.
`curl-sys` also depends on `libz-sys` in the Cargo graph.
Other stream wrappers, external loaders, and larger inputs
still use the existing parser path.

### `dom` — what is left (2026-10-31)

The serial upstream `run-tests.php -P` audit against php-src `50207d1f5ad`
now reports **506 passed / 385 failed / 19 skipped**. The xmloxide HTML5
integration gained 19 passes. Adoption and insertion fixes gained another
10 passes, including the legacy teardown crash and both GH-23352 variants.
Modern attribute adoption passes the upstream harness and still differs
from the reference by the trailing newline from HTML serialization.
The preceding run reported **478 passed / 413 failed / 19 skipped**, 106 more passes
than the run after the entity-reference traversal and attribute namespace
fixes, with every previous pass retained. All 30 `modern/token_list`
tests pass. The new passes include reflected class-name coercion, modern
XML document output, and XInclude invalidation. Normalization also
preserves live wrappers for the text nodes it unlinks. Canonicalization now
handles documents, subtrees, and XPath node sets, and the 100,000-node
serialization test completes within the bounded run.
Attribute replacement and removal now detach live children before libxml
frees the old value. All three GH-23331 cases pass against the reference.
The latest run gained 13 passes from DOM property writes and serialization
hooks. Replacing text content preserves live descendant and attribute wrappers
and keeps their namespace declarations valid. The DOM rows in
`phpinfo(INFO_MODULES)` match the reference.
The initial run crossed the 1 GiB process-group memory threshold at
`DOMElement_hasAttributes_basic.phpt`. The fixed test and its differential
regression now pass. The audit used offline mode, skipped slow and
resource-heavy tests, and allowed 30 seconds per test.

`ext/dom` measures **326 passed / 528 failed / 39 skipped / 14 stale** on master
`19d654af` (103 of the failures are under `tests/modern/html/`). Merged:
document load/save (XML and HTML),
the node property tables and tree editing, node creation, DTD entity/notation maps,
namespace-declaration attributes, `DOMXPath` evaluate/query/registerNamespace/quote,
C14N, schema and RelaxNG validation, and the modern `Dom\*` factories.

Fixed in the last two rounds (each with its root cause):

- **The exit-133/134 crash.** Every `append`/`before`/`replaceWith` went
  through `xmlAddChild`/`xmlAdd*Sibling`, which merge adjacent text nodes and
  **free** the absorbed one; a live PHP wrapper then pointed at freed storage.
  `php_dom_shim_pre_insert` now splices by hand (no merging), and the Zend-side
  `pre_insert_valid`/`dom_hierarchy`/empty-fragment warning were ported. Verified
  today: `ParentNode_append_fragment_text_coalesce.phpt` passes.
- **The modern `Dom` node classes had no native registration**, so a
  `Dom\Attr`/`Dom\Text`/`Dom\Node` wrapper carried no node at all and every
  property read raised "must not be accessed before initialization".
- **Attribute names**: `valid_name` checked `xmlValidateNCName`, so `foo:bar`
  was an Invalid Character Error; the reference checks `xmlValidateName`.
- **`getElementById`** trusted libxml2's ID cache after the tree was edited
  (also `ext/libxml/tests/bug42112`).
- **Write fetches on a NodeList** (`$list[0]->textContent = ...`) raised
  "Cannot use object of type DOMNodeList as array".
- **`isset`/`empty` on lists** went to the SPL ArrayAccess hook, which claims
  any object; `empty($list->length)` also returned the value's truthiness
  instead of its negation (`dom_property_exists`).
- **Live collections**: the modern `getElementsByTagName`/
  `getElementsByClassName`/`children` are `Dom\HTMLCollection` (they have
  `namedItem`, named dimension reads, and the HTML-namespace rules).
- **Modern `Dom\XMLDocument`** property order/`baseURI`/`documentURI`.
- **XPath registered PHP functions.** DOMXPath and Dom\XPath use the same
  callback conversion as XSL. DOM evaluations have independent libxml
  contexts for callback reentry. Registrations participate in cycle
  collection, and XPath node lists retain their PHP node wrappers, including
  nodes and namespace-axis results from foreign documents. The focused
  32-test XPath run passes under the bounded upstream harness.

The target is a native Rust DOM using
[xmloxide](https://github.com/jonwiggins/xmloxide) with the same observable
results as the pinned PHP reference. Keep library node handles behind the
parser and query boundaries.
PHP wrappers need stable identities across detach, adoption, document
reload and imports. An XPath namespace-axis result also needs a PHP node
identity, which xmloxide's current namespace-axis representation does not
provide.

An isolated `xmloxide 0.5.0` build with default features disabled parsed an
HTML document with implicit head/body and SVG foreign content and retained an
XML entity-reference node. Its HTML root had no namespace URI and its HTML
serializer added a newline after the doctype. The PHP reference exposes the
XHTML namespace by default and emits no such newline. Its legacy XPath also
exposes `namespace::p` as a `DOMNameSpaceNode`, while xmloxide returned an
element handle. Use these as adapter acceptance cases. Modern attribute
lookup now runs in Rust and folds ASCII case only on XHTML elements in HTML
documents. The complete bounded DOM suite retained all 910 verdicts.

Migration order:

1. Move DOM policies out of the C shim. Model document, attribute, text,
   fragment, entity reference, DTD and namespace nodes with stable Rust
   handles. Use the same storage for legacy DOM and modern DOM, with each
   API retaining its own mutation and serialization semantics. Verify live
   lists, wrapper identity and destruction across documents.
2. Parse modern HTML documents and fragments directly into the Rust tree.
   Cover template contents, foreign content, encoding, parser errors and
   fragment context. Add CSS queries and matching against the live tree.
3. Connect XML and legacy HTML parsing, then Rust serialization. Verify
   encodings, DTD/entity and loader policies, namespace fixups, recover
   flags, error codes, paths, and exact output. Use iterative traversal and
   enforce the reference's depth and expansion limits.
4. Connect XPath with PHP callbacks and namespace nodes. Verify callback
   reentry, cross-document results and retained nodes. Add canonicalization,
   XInclude, DTD, XSD and Relax NG. Gate each library operation on focused
   differential tests before routing the extension through it.
5. Migrate the shared tree boundary for SimpleXML imports and XSL callbacks.
   Move XMLReader, XMLWriter and libxml error and stream plumbing off
   DOM-owned FFI before deleting it. Run each affected extension serially
   before removing the old DOM backend, and verify the Rust path does not
   load libxml2 for DOM operations.

Existing compatibility gaps:

1. **Modern HTML parity.** Document factories use xmloxide for the default
   tree-building mode, then materialize into shared DOM storage. Port
   `LIBXML_HTML_NOIMPLIED`, fragment parsing, template content ownership,
   byte-accurate parser diagnostics, meta and stream charset detection, and
   HTML serialization. Use php-src's `html_document.c` and
   `html5_parser.c` as the reference for the adapters.
   **`modern/html/gh23887.phpt` hangs under the reference too** (exit 124;
   re-confirmed today at `-t 60`) — upstream's bug, not ours; treat its timeout
   as expected.
2. **`querySelector`/`querySelectorAll`/`matches`/`closest` (~40 tests).**
   Compare the Rust selector engine with PHP's selector tests for namespace
   handling, document-dependent case folding, scoping, result order and
   parser exceptions. Use `ext/dom/lexbor/selectors-adapted/selectors.c` to
   identify PHP's selector matching rules.
3. **Modern `Dom` serialisation.** The document writer now emits the
   declaration and serializes each top-level child in order. Port
   `xml_serializer.c`'s remaining per-node behavior onto that writer, including
   namespace-prefix generation, attribute and text escaping, well-formedness
   checks, and formatting. `saveXML` and `innerHTML` check the VM stack before
   handing the tree to libxml. `modern/xml/gh22570.phpt` passes because
   insertion skips the namespace walk for detached unqualified roots without
   declarations. Moved and namespace-bearing roots still need the insertion
   fixup until the serializer handles namespace scope. Once it does, remove
   that fixup from modern insertion as in php-src's `parentnode/tree.c`.
4. **Cross-document collection lifetime.** Adoption now updates live
   node wrappers, including attributes and value nodes, and preserves their
   names and namespace bindings. Collections with an adopted base node
   still store the old document reference. Make their ownership follow the
   base node while preserving collection behavior when a document wrapper
   is reloaded. Exercise retained child lists, attribute maps and query
   collections after the source and destination variables are released.
5. **The rest are per-behaviour diffs** (document order in
   `compareDocumentPosition`, `.phpt` files that compare `time()`/`uniqid()`
   across the two interpreters, `getElementById` needing `xml:id`, serializer
   details) — each a few tests, none sharing a root cause.

### `simplexml` — what is left (2026-10-31)

`ext/simplexml` measures **159 passed / 1 failed / 2 skipped / 4 stale**. The whole
extension is a view over the dom tree: `simplexml_import_dom` /
`dom_import_simplexml` share the `DocRef` and the `xmlNodePtr`, so a change on
either side is seen by the other.

The object-handle cluster this file used to list (11 tests whose `var_dump` `#N`
differed) **is gone**: all of `000`, `007`, `014a`, `014b`, `016`, `022`, `033`,
`bug12170`, `bug52751`, `bug62639`, `bug66084_0` pass today. The one failure is
`simplexml_import_new_dom`, and it differs only in `Dom\XMLDocument::saveXML()`
(a trailing newline) — the dom modern-serialiser shortcut above.

Also still different, but counted `stale` (the reference disagrees with the test
too): `gh12929` needs the engine's instantiate-without-constructor path for stream
wrappers, and `oom_array_cast`/`oom_json_encode` are too slow (750k elements under
a 64M limit; per-element Rust cost dwarfs the reference's).

### `xsl` — what is left (2026-11-13)

`ext/xsl` measures **80 passed / 1 failed / 2 skipped / 2 stale** against
the pinned reference. `run-tests.php -P` reports 81 passed, 2 failed, and
2 skipped. Merged:
`XSLTProcessor` over libxslt — importStylesheet (clone, `__clone()` retention
check, `cloneDocument`/`xsl:key` copy, modern-DOM nsDef lifting), the three
transforms, the clark-notation parameter table, security prefs, profiling,
`registerPHPFunctions`/`registerPHPFunctionNS` through the shared ext/dom XPath
callback bridge, the libxslt error handler wired to PHP warnings, the extension
registration, stubs and `XSL_*`/`LIBXSLT_*` constants. The binary links
`/usr/lib/libxslt.1.dylib` and `/usr/lib/libexslt.0.dylib` from the SDK tbd
stubs, not Homebrew's libxslt.

The Xee adapter expands bounded `xsl:include` trees for local files and
`compress.zlib://` resources with matching stylesheet-root attributes. It
uses PHP streams and resolves nested local includes against their stylesheet
path. Document transforms track source lines per literal element, including
repeated names, multiline tags, and PHP's handling of mixed line endings.
The same module loader handles nested `xsl:import` for supported templates
and string parameters. It preserves import precedence ahead of the default
match priority. Supported `xsl:output` properties inherit independently
by import precedence, with later declarations at the same precedence
taking priority. An included stylesheet shares its caller's precedence,
and its imports retain their own lower precedence. For supported match
patterns, `xsl:apply-imports` uses Xee modes restricted to lower-precedence
rules. If no imported rule matches, the built-in rule dispatches to children
in the original mode.

The differential runner flags `xsl-phpinfo` because it compares the complete
`phpinfo()` output, including the interpreter build date and module list.
The test's own expectation passes in `run-tests.php -P`.

Shortcuts, on purpose: `transformToURI` serialises and writes through
`file_put_contents` (above); `setProfiling()` does not run the reference's
`php_check_open_basedir`; `importStylesheet` accepts a DOM/SimpleXML node
but not an `XMLReader`; `phpversion()`/`get_extension_funcs()` match the
reference (the latter is `false` for xsl).

### `phar` — what is left (2026-10-31)

`ext/phar` measures **203 passed / 199 failed / 157 skipped / 16 stale** with
`scripts/phpt.py`. php-src's own `run-tests.php` on the same binary counts
differently (it does not separate stale tests and its SKIPIF/EXPECTF handling
differs); use `scripts/phpt.py` for the bug list.

Merged: `Phar`/`PharData`/`PharFileInfo`/`PharException`, the phar, tar and zip
containers (parse and flush, per-entry and whole-archive gzip/bzip2), signatures,
metadata, buffered writes, `phar://` as a real stream-wrapper boundary (fopen,
file_get_contents, file_put_contents, readfile, stat, opendir, include,
rename/unlink/mkdir/rmdir), conversions between formats, aliases, chmod,
filename validation, `setStub` (string and deprecated resource form),
`phar.readonly` at runtime, and the phpinfo section.

Open clusters, largest first:

1. **`Phar::interceptFileFuncs()` relative paths (~12 tests: `fopen`,
   `file_get_contents`, `readfile`, `stat`, `opendir`, the three `*_edgecases`,
   `stat2_5.3`).** Zend's interceptor (`func_interceptors.c`,
   `phar_get_name_for_relative_paths`) resolves a plain relative path against the
   archive of the executing script (or include_path when asked) before falling
   back to the real cwd. php-rs leaves it as a no-op, so `fopen("dir/file1.txt")`
   inside a phar fails. Needs an `intercepted` flag, a manifest lookup helper, and
   a hook in `fopen`/`file_get_contents`/`readfile`/`opendir`/`file_put_contents`
   and the stat family. Not attempted.
2. **`Phar::mount()` and mounted directories (`phar_mount`, `mounteddir`,
   `gh23418`, `rename_dir_and_mount`)** — a mount registry plus wrapper
   resolution; a subsystem of its own.
3. **`Phar::webPhar()` / front controllers (18 tests, ×phar/tar/zip/cache_list)**
   — request dispatch and `$_SERVER` munging.
4. **`Phar::buildFromIterator` / `buildFromDirectory` (~12)** — the iterator
   protocol (`SplFileInfo`, `RecursiveIteratorIterator`, `RegexIterator`) feeding
   `addFile`; a few need SplFileInfo behaviour we do not have.
5. **Copy-on-write / `phar.cache_list` (7)** — persistent cached archives and the
   copy-on-write split that Zend does on first write.
6. **The zip flush never writes `.phar/alias.txt`** (nor the tar flush checks
   for it), so a copied zip-based phar loses its alias (`zip/alias_acrobatics`,
   `zip/getalias`); `phar_zip_flush` writes it when the alias differs from the
   archive name. Related: `phar_zip_flush` also writes `.phar/stub.php`.
7. **`PharFileInfo` extras (`pharfileinfo_compression`, `getcrc32`,
   `setmetadata`, `construct`) and the `dir`/`rename`/`rmdir`/`unlink` wrapper
   edge cases** — per-behaviour diffs, no shared root cause.

## P2 — heavy or niche, do after P1 or on demand

- `ext/com_dotnet` is Windows-only in php-src. The upstream harness on macOS
  skipped all 39 tests because php-rs does not register the module.
  1. Build php-rs and the pinned PHP reference on Windows. Inventory the COM
     and CLR fixtures required by the upstream tests and add a serial Windows
     test job with those dependencies.
  2. Add Windows-only module registration from `com_extension.stub.php` and
     `com_persist.stub.php`, including INI settings and constants. Use Windows
     OLE Automation bindings to manage COM apartments, reference counts,
     VARIANT and BSTR conversions, SAFEARRAY indexing and iteration, and
     HRESULT-to-`com_exception` conversion.
  3. Port COM activation, dispatch and by-reference parameters, type libraries,
     event sinks and message pumping, persistence, and CLR hosting for
     `DOTNET`. Match PHP object handlers for properties, casts, comparison,
     and destruction.
  4. Verify the public surface by reflection and run the upstream suite on
     Windows against the pinned reference, including activation failures,
     callbacks and cleanup. Keep the module absent on platforms where php-src
     does not build it.

- `sapi/fpm` — **now in scope** (it used to be "out of scope by construction").
  Design decision: it is a **multi-threaded server**, one process with N worker
  threads and **one `Vm` per thread, no fork**
  (`crates/php-cli/src/worker.rs::Pool`; `Vm` is `!Send`, so a thread builds its
  own and keeps it, and each request calls `php_engine::reset_thread_state()`).
  `php-rs --workers N --run a.php b.php ...` already exercises the pool. The
  consequence of not forking: **process-isolated state is now shared across
  threads** — the `memory_limit` counter (`mem::LIMIT`, an `AtomicUsize`), `putenv`
  (the whole environment), `chdir`/cwd (the process's, though our `Vm` keeps its
  own `vm.cwd`), `umask` (`libc::umask`), and `setlocale` (`libc::setlocale`,
  already serialized under `LOCALE_LOCK` but still leaking between requests).
  Zend's php-fpm gets isolation for free from `fork()`; anything ported to this
  pool must be audited for per-request state that lives in a process global.
  Measured today: all 151 `sapi/fpm` tests **skip** (`php-fpm binary not found` in
  the test's own SKIPIF), so the FPM protocol itself has no measured coverage yet;
  `PHP_SAPI` is `cli`, not `fpm`. Per-suite numbers there are meaningless until
  the SAPI exists.

  **Status (2026-11-01, master `973d080c`)**: implemented — FastCGI framing,
  `php-fpm.conf` parsing with `-t`/`-tt`, `static`/`dynamic`/`ondemand` over
  worker threads, status/ping pages, access log, `zlog_stream`, SIGUSR1/USR2.
  `sapi/fpm/tests` goes from 0/151 (all skip: no binary) to **72 passed / 42
  failed / 23 skipped / 13 stale**, measured serially. **Run it with `-j 1`**:
  with `-j 2` `bug74083-concurrent-reload` leaves a master and a pool process
  behind and the run never prints a summary. Rig: symlink `bin/php-rs` and
  `sbin/php-fpm` from `target/release`, pass `-p <rig>/bin/php-rs`.
  The 42 failures are the thread-not-process consequences listed above plus
  daemonize (`gh9754`, `gh-11086`), which is not implemented.
- `net::TlsStream` gained `ssl_read_blocking`/`ssl_write_blocking`
  (`crates/php-engine/src/net.rs`) with **no default timeout** —
  the `Option<Duration>` is passed through to `poll_ready`, where `None` means
  `poll(…, -1)`, i.e. wait forever. Every future TLS caller must pass `Some(…)` or
  it hangs on a dead peer. Today's only callers (`ftp.rs`'s `my_send`/`my_recv`)
  pass `Some(timeout_sec)`. Make the timeout non-optional in the signature, or
  document the rule at the function until every caller does.
- `soap` (615 tests, 584 failing): needs the libxml2 tree layer (now merged) +
  WSDL; large, but no longer blocked on P0.5.
- `ext/dba` needs a runtime implementation. The upstream harness reported
  5 failures and 56 borks because functions such as `dba_handlers()` are absent.
  The pinned local reference provides `ndbm`, `cdb`, `cdb_make`, `inifile`,
  and `flatfile`.
  1. Implement the `dba.stub.php` surface and native `Dba\\Connection` state.
     Port handler selection, open mode and flag validation, path resolution,
     locking, persistent handle reuse, resource ownership, and failure cleanup
     from `dba.c`. Wire module registration, INI, and phpinfo to the actual
     compiled-in handlers.
  2. Implement NDBM through the platform library and port or wrap php-src's
     bundled CDB, INI, and flat-file handlers so on-disk files remain compatible.
     Match iteration, duplicate keys, binary keys and values, sync and optimize
     through the common handler interface.
  3. Add build-gated backends for the remaining php-src configurations (LMDB,
     Berkeley DB, GDBM, DBM, QDBM, and Tokyo Cabinet) where their native
     libraries are available. Verify each against a reference with the same
     handler enabled.
  4. Run the redirected tests and direct PHPTs serially. Verify round trips
     using files created by both interpreters, lock contention, invalid opens,
     and persistent cleanup.
- `ext/dl_test` is a shared-module fixture for the native `dl()` lifecycle.
  All three upstream tests skipped on the audit host. The non-OPcache test
  needs a Linux CGI build, `setarch -R`, and the shared fixture. First define
  the Zend module ABI and CGI prerequisites, then support module startup,
  per-request function registration, removal before unloading, and shutdown.
  Build the pinned fixture and validate repeat load and unload with its
  upstream CGI test and a sanitizer build on Linux. The other two PHPTs
  exercise OPcache and follow the project's OPcache scope.
- `tidy`, `snmp`, `ldap`, `dba`, `odbc`, `ffi`, `ftp`, `shmop`, `sysvmsg`,
  `sysvsem`, `sysvshm`, `readline`: each small-to-medium; all dylibs are present
  in `otool -L /opt/homebrew/bin/php`. Measured today: `ffi` 1/86, `ldap` 0/57,
  `tidy` 1/48, `dba` 1/34, `snmp` 0/5, `odbc` 0/3, and `sysvsem` 1, `sysvshm` 1,
  `sysvmsg` 0, `shmop` 0. `ftp` (65/0) and `readline` (15/0) are already green.
  `gettext` is 18/19; the last is `gettext_phpinfo` (the `include_path`/registry
  gap, P0.9).
- `tokenizer` (54 tests, 52 failing): `token_get_all` and `token_name` do not
  exist (`function_exists` is `false`), `defined("T_INCLUDE")` is `false`, and the
  `PhpToken` class is registered from the stub but exposes 2 properties where the
  reference exposes 4. The tests carry `--EXTENSIONS-- tokenizer`, which the
  reference satisfies, so they run against us and count as failures, not skips.
  The lexer already produces the token stream `--tokens` uses, so this is a
  mapping layer plus the `T_*` constants, not a new lexer.
- `opcache` (21 failing, 678 skipped): the skip count is the whole opcode-cache
  surface, which does not exist. Low value while the interpreter is 20× off Zend's
  speed and nothing is compiled. OPcache-only PHPT failures (e.g. `gh16508`,
  delayed early binding) are out of scope — see AGENTS.md.
- `sysv*`, `shmop`, `odbc`: one C dylib each; see the list above.
- Sub-extensions of `intl` and `pdo_mysql`/`pdo_pgsql`/`pdo_dblib`/`PDO_ODBC` follow
  their parents (`intl` itself is effectively done at 446/2).

## Merge discipline (learned the hard way, 2026-10-31)

**A merge is not trusted until it builds and its dependent suites are re-measured.**
Git will merge overlapping `extern "C"` and helper *declarations* without a
conflict, and only the compiler catches the duplicate. Four merges this week lost
something this way:

- `xmlSetTreeDoc` — both sides declared the same extern; only `E0428` caught it
  (fixed in `b93b521c`'s round).
- `php_dom_shim_ns_set_next` — same shape, declared twice in `dom/ffi.rs`
  (`b93b521c`).
- a **lost `ce` binding** in `reflection.rs` — the two sides' bodies were combined
  and `class_by_id(p.ce)` was inlined into a filename lookup while `Some(&ce)`
  still referred to it (`59277172`).
- an **`object_props_no_init` hook that bypassed `get_properties`** — the lazy
  branch routed the `(array)` cast through a new helper that did not consult the
  hook, silently dropping SimpleXML's `sxe_get_properties`, so `(array)$sxe`
  yielded an empty array (`19d654af` moved it back to the cast site).

Cost of a silent merge is not the compile error; it is a behaviour change that the
suite would have caught, found days later. After **every** merge: build, then run
the suites of every module the branch touched, and compare against the pre-merge
number from this file.

**Build directories leaking into commits.** `git add -A` has committed `_b/`
(3186 cargo artifacts, removed in `e75f05a9`) and both spellings of an agent
scratch marker (`.scratch_dir`, `.scratchdir`; the latter was dropped in
`5ca9b7da`). `/_t` and `/_b` are now in `.gitignore`, as are both marker
spellings. Before committing, check `git status --short` for `_t/`, `_b/`,
`target/` and scratch markers; never use `git add -A` in a tree that has a build
directory in it.

## Stale or flaky classes confirmed this week

- `ext/curl/tests/curl_postfields_array.phpt` binds `0.0.0.0:29999`
  and sends a request to `127.0.0.1:29999`. On the audit host both the
  pinned PHP reference and php-rs time out connecting to a wildcard
  listener. With an ephemeral listener bound to loopback, both send the
  expected multipart request, including the repeated `multi` field.
  Recheck the original PHPT on a host that permits this wildcard connection.

- `ext/dom/tests/ParentNode_append_fragment_text_coalesce.phpt` **crashed**
  (exit 133/134) from the libxml2 text-node merge freeing a node a PHP wrapper
  still pointed at. Fixed; passes today.
- `ext/dom/tests/modern/html/gh23887.phpt` **hangs under the reference too**
  (exit 124 at 15 s; re-confirmed today at `-t 60`). Upstream's bug; its timeout
  is expected and is a `fail` verdict by design.
- `time()`/`date`-comparing tests flip across a second boundary: the `sqlite3`
  family listed in AGENTS.md, `touch_basic.phpt` (`ctime=…741` vs `…742`), and
  `copy_variation4.phpt` (failed in the corpus run, passed on a re-run).
- `ext/session/tests/bug36459.phpt` compares a generated session id (`sid=%s`
  in its own EXPECTF); the two interpreters get different random ids, so it is a
  differential-only failure, not a php-rs bug.
- The `ext/standard` load flakes above (`bug60602`, `touch`, `bug60723`,
  `filesize_basic`, `filestat`, and two more) — all pass when run alone.

## No local oracle — implement only on explicit request

`xdiff`, `lzf`, `inotify`, `xattr`, `dio`, `rar`, `mongodb` are PECL-only: there is no
php-src test directory and no reference build to diff against. We can port them, but
"byte-identical" becomes unverifiable, which is the one thing this repo refuses to give
up silently. Say so up front if a task needs one.

## Code bugs found while measuring (not fixed — other agents own these files)

- **`posix_getcwd()` ignores `chdir()`.** After `chdir("/tmp/x")`, the reference's
  `posix_getcwd()` returns `/tmp/x`; ours calls `libc::getcwd` and returns the
  process cwd, because `chdir()` only updates `vm.cwd` (`errfuncs.rs:1856`) and
  never calls `set_current_dir`. `getcwd()` — the standard function — is correct.
  `posix.rs:399` is the site.
- **Nested `include` failure prints the old `include_path`.** Top-level
  `ini_get("include_path")` matches the reference, but the warning from an
  `include` that fails inside an included file still says
  `include_path='.:/usr/share/php'` (`tests/lang/bug43958.phpt`). `VM::new` starts
  the field at that Debian value (`vm/mod.rs:555`) and one path in the include
  machinery still reads the field rather than the INI entry.
- **`get_declared_classes()` does not list internal classes.** It returns 0 entries
  before any userland class and 1 after `class foo {}` (the reference: 300, then
  301) — `tests/lang/bug19566.phpt`.
- **`zend_version()`** returns `4.5.0-dev` where the reference returns `4.5.11`
  (`tests/lang/bug20175.phpt`, P0.9).
- **`curl_multi_select()` timeout message** truncates the seconds: ours prints
  `… between 0 and 2147483.647`, the reference `… 2147483.647000`
  (`ext/curl/tests/gh15547.phpt`).
