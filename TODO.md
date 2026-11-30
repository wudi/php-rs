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
- **`ext/standard/tests/http` ephemeral Host:port** (25 differential fails as of
  2026-11-30): each side starts its own loopback listener, so `Host:` /
  `Location:` / warning URLs differ only by port. After normalizing
  `[::1]|127.0.0.1|localhost` ports, all 25 match byte-for-byte including
  `resource(N)` ids (`bug38802.phpt` etc.). Not HTTP bugs — same class as soap
  `php_cli_server` and mysqli fake-server port cases.

### Post-baseline Zip verification

Native payloads supply their teardown hooks through `NativeData`. The VM releases
the payload borrow before invoking a hook, which lets Zip callbacks safely
enter the VM while the archive's closing guard is active.

On 2026-11-18, the final release build passed all three crash reproducers
against the same PHP 8.5.14-dev reference with the serial PHPT runner.
The complete `ext/zip` suite went from
121 pass / 6 fail / 3 skip to 126 pass / 1 fail / 3 skip. The two other fixed
tests cover cancellation callbacks and destructor callbacks. The one remaining
failure is `bug64342_0.phpt`, which uses `md5(uniqid())` as a filename in its
output.

The same PHPT cases ran before and after moving teardown to the generic hook.
Each case kept its verdict.

| Suite | Pass | Fail | Skip | Stale |
|---|---:|---:|---:|---:|
| `Zend/tests/fibers` | 117 | 3 | 0 | 0 |
| `Zend/tests/generators` | 186 | 1 | 0 | 0 |
| `ext/intl/tests/uconverter*.phpt` | 17 | 0 | 1 | 0 |

The three OOM cases (`out-of-memory-in-fiber.phpt`,
`out-of-memory-in-nested-fiber.phpt` and `generators/gh9801.phpt`) differ in
reported allocation sizes. `fibers/signal-async.phpt` prints a process-specific
PID. `uconverter_oop_callback.phpt` was gated by its ICU version check.
The UConverter clone and subclass shutdown callback cases passed.

The repository's differential suite reported the same four baseline failures
and one intermittent `streams/cast_buffered_warning.php` failure. That case
matched the reference in four standalone reruns with both release binaries.

### Post-baseline mbstring verification (2026-11-18)

The recursive array walkers in `mb_check_encoding()` and
`mb_convert_encoding()` use the VM stack guard. Conversion stops on the first
pending exception and drops partial output. The original
`mb_encoding_recursive_stack_limit.phpt` now matches PHP 8.5.14-dev
(`50207d1f5ad`) byte for byte, including exit status.

The full `ext/mbstring` suite went from 423 pass / 18 fail / 9 skip / 0 stale
to 424 pass / 17 fail / 9 skip / 0 stale. Only the stack overflow reproducer
changed verdict. The local regression also checks that both functions accept
shallow input after the exception is caught.

### Post-baseline DOM namespace verification (2026-11-18)

Namespace wrappers own a copy of the declaration and retain their element
wrapper. Cloning duplicates the declaration through the namespace constructor.
Parent, connectivity and containment queries resolve the retained element's
current node, so XInclude invalidation cannot leave a dangling parent pointer.
XSL callback namespaces use the same construction path and retain their owner.

Against PHP 8.5.14-dev (`50207d1f5ad`), both `clone_nodes.phpt` and
`dom_namespacenode_clone_xinclude.phpt` passed with identical merged output
and exit status. The complete `ext/dom` suite went from 606 pass / 264 fail /
39 skip / 1 stale to 608 pass / 262 fail / 39 skip / 1 stale. Only those two
cases changed verdict. The complete `ext/xsl` suite remained at 81 pass /
1 fail / 2 skip / 1 stale, with the same failing case (`xsl-phpinfo.phpt`).
Local regression cases cover cloning before and after XInclude, containment
and an XSL callback namespace clone. Both matched output and exit status.
The final release build reported zero warnings and formatting checks passed.
The remaining entity and DTD crashes still need separate fixes.

### Post-baseline predefined DOM entity verification (2026-11-18)

Document-less entity references borrow their declaration children.
Their release now skips those children. Wrappers around libxml's predefined
entity declarations also leave the library-owned declarations alive.
Legacy debug output omits ownerDocument when its reader has no document,
and localName is null for entity references and other non-element nodes.

`DOMEntityReference_predefined_free.phpt` now matches PHP 8.5.14-dev
(`50207d1f5ad`), including merged output and exit status. The full DOM
suite went from 608 pass / 262 fail / 39 skip / 1 stale to
609 pass / 261 fail / 39 skip / 1 stale. Only that case changed verdict.
The local regression covers repeated creation, debug output and release of
all five predefined references, plus multiple references to a shared entity.
Release built with zero warnings, and formatting checks passed.
DTD and other native-node crashes remain open.

### Post-baseline DOM native DTD verification (2026-11-18)

The native accessors now distinguish the common node header from type-specific
fields. DTD declaration tables, document metadata and declaration structures
must not be interpreted as an ordinary node's namespace, content or attribute
list. DTD equality reads the DTD name and public/system identifiers directly.

`createDocumentType()` now creates a genuinely document-less DTD in the
requested legacy/modern API family. Its wrapper owns it and releases it with
`xmlFreeDtd()`; lists/maps retain that wrapper and trace the reference for GC.
Synthetic notation nodes use their matching destructor. Document-associated
nodes continue to retain `DocRef`. Document-less baseURI/textContent reads
follow the pinned reference's fallback behavior.

Against PHP 8.5.14-dev (`50207d1f5ad`), `modern/common/gh21097.phpt` and the
new `php_src_lang/dom_dtd_native_nodes.php` regression match merged output and
exit status byte for byte. The regression covers repeated standalone DTD
release, lists/maps outliving their DTD variable, nonempty declaration tables,
DTD equality, declaration wrappers outliving their document variable, and
GH-25268 declaration clone rejection. The original
`modern/xml/gh25268_declarations.phpt` also passes.

The complete 910-case `ext/dom` suite went from 609 pass / 261 fail / 39 skip /
1 stale to 610 pass / 260 fail / 39 skip / 1 stale. Only `gh21097.phpt` changed
verdict; no new failures appeared. All four baseline SIGSEGVs are gone:
`gh21097.phpt`, `domobject_debug_handler.phpt`,
`modern/spec/Document_implementation_createDocument.phpt`, and
`DOMNode_isEqualNode.phpt`. The latter three still have pre-existing output
or semantic differences (the equality test remains stale).

DTD clone/import behavior remains unfinished. In particular, adding
`xmlCopyDtd()` with the source document pointer would create a detached root
which neither the wrapper nor `xmlFreeDoc()` owns under the current model.
A future implementation must explicitly own detached DTD roots and preserve
live declaration wrappers during transfer/release; no such leaking clone path
is added here. A modern cloned-notation probe also crashes the pinned reference
itself, so it is not used as a byte-parity acceptance case.

`cargo test` passed (630 tests, 2 ignored), and `cargo fmt --all --check`
was clean. `tests/run.sh` reported 1,030 pass / 4 fail / 0 skip; all four
failures (`datetime/timezone_dst.php`, `memory/native_gc_opaque.php`,
`network/tcp.php`, `reflection/declared_registry.php`) were reproduced with
the saved pre-fix binary, with identical output and exit status before/after.
Release builds reported zero warnings. Run artifacts are under
`target/dom-dtd-fix/`.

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
| 9 | `intl` | 515 | 464/0 | Pre-rollback bounded serial upstream run, with 50 skips and one expected failure. |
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

The Xee, ICU4X, and xmloxide XML parser experiments are preserved on
`codex/native-dependency-migration`. The rollback retains the modern HTML5
factory and PHP-visible DOM serialization and namespace handling. The
complete dependency-removal project is paused.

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

### Intl and zlib backend rollback

Intl uses the pinned reference's ICU 79.1 release, including UConverter
subclass callback dispatch and clone handling. Compression and decompression
use system zlib. The pre-rollback migration results are available on
`codex/native-dependency-migration`.

The rollback keeps PHP's Intl locale and timezone behavior, DOM namespace
validation and XML stream handling, and gzip EOF reporting after a read error.
The serial php-src audit used an 8 s test timeout, a 128 MiB default PHP memory
limit, and a process-group watchdog set to 384 MiB. The DOM suite returned to
630 passes with the same 265 failures as before the rollback. Intl and XSL
retained 464 and 83 passes. The repository's DOM, Intl, and zlib cases were
also compared byte for byte with the pinned PHP CLI, including exit status.

The bounded suite comparison excluded six memory stress cases:
`oom_deflate_add.phpt`, `oom_gzcompress.phpt`,
`oom_xml_parse_into_struct.phpt`, `oom_xmlreader_readouterxml.phpt`,
`oom_xmlreader_readstring.phpt`, and `oom_whatwg_validation_errors.phpt`.
The replayed suite counts matched the pre-rollback results for zlib (140),
XML (60), XMLReader (59), URI (322), and the glob subset (9).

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
### FFI checkpoint (2026-11-29)

The PHP 8.5.14-dev differential run for `ext/ffi/tests` reports 74 passed,
17 failed, 19 skipped and 0 stale. The local FFI cases cover declarations,
recursive records, flexible arrays, bit fields, allocation ownership, preload,
and real shared libraries with C variables and callable function pointers.
Function-pointer coverage includes exported functions, native variable slots,
native return values, and passing a C function pointer back to C.

To resume, build `target/release/php-rs` and run
`python3 -I scripts/phpt.py -j 3 -t 30 -o target/ffi-resume.fail target/php-reference-8.5.14-dev/ext/ffi/tests`.
Use `tests/cases/ffi/native_function_pointers.php` for a standalone comparison
against the pinned `php -n` binary.

- `100.phpt` and `101.phpt` need the process ABI exports `get_zend_version`,
  `zend_hash_func`, `zend_str_tolower`, and the `zend_printf` function-pointer
  slot. The shared-library case exercises the underlying call mechanism.
  The Zend output bridge should route process-ABI output through the VM.
- PHP closures assigned to C function-pointer storage need libffi closures
  and VM ownership through invocation and teardown. By-value aggregates
  also need ABI layout and marshaling in both directions.
- Remaining work includes external data pointer backing, CData temporary
  handle numbering in `addr_in_lval.phpt`, and platform-dependent loader
  diagnostics in `ffi_load_error.phpt`. Capture first differences with the
  pinned runner before grouping the remaining failures.

### Modern DOM selector and template checkpoint (2026-11-29)

`querySelectorAll()` uses Lexbor's per-node first-match option to return one
entry per matching element in document order. The HTML parser keeps typed ID
attributes in template contents outside the document's XPath ID table, both
on initial load and when replacing a template's `innerHTML`. The local cases
exercise overlapping selector groups, nested templates, duplicate IDs shared
with visible content, and ID indexing for ordinary `innerHTML` insertions.

Against PHP 8.5.14-dev (`50207d1f5ad`), the two suites went from 59 passed
and 2 failed to 61 passed. Only `gh24260.phpt` and `gh23334.phpt` changed
verdict. Both local cases match merged output and exit status.

To resume, build the release CLI and run the pinned DOM suites:

```bash
python3 -I scripts/phpt.py -j 4 -t 30 \
  target/php-reference-8.5.14-dev/ext/dom/tests/modern/css_selectors \
  target/php-reference-8.5.14-dev/ext/dom/tests/modern/html/interactions
```

Modern documents now consult libxml's ID index while their tree is
unmodified. After a change, `getElementById()` walks the live tree so it
can resolve duplicate IDs and ignore detached elements. With
`Dom\\HTML_NO_DEFAULT_NS`, a template child becomes visible to this lookup
after the first mutation, matching the reference. The expanded check
covered 101 upstream PHPTs and 62 local DOM cases with no failures.

### DatePeriod iterator checkpoint (2026-11-29)

Native `foreach` uses one iterator handle and preserves subclass
`getIterator()` overrides. The iterator retains its current result until
another fetch, advancement, or rewind. Iteration returns the base date class,
while `getStartDate()` and `getEndDate()` preserve the original start class.

Against PHP 8.5.14-dev (`50207d1f5ad`), the DatePeriod group went from
19 passed and 2 failed to 21 passed. The two fixed cases are
`DatePeriod_serialize-004.phpt` and `bug53437_var0.phpt`. The local
`datetime/dateperiod_iterator.php` case checks derived dates, weak references,
method overrides, and iteration by reference through an override.

`yield from`, `iterator_to_array()`, and IteratorAggregate chains now resolve
DatePeriod through its native iterator. The generator wrapper takes its
object-store slot before its first resume. The local
`datetime/dateperiod_iterator_consumers.php` checks keys, yielded dates,
object IDs, and overrides. The upstream DatePeriod group still passes all
21 tests. The Zend generators group stayed at 186 passed and one
allocator-dependent failure (`gh9801.phpt`).

One mixed-lifetime probe still differs. Construct a DatePeriod in a helper
with inline DateTime and DateInterval arguments, delegate through a temporary
generator in `foreach`, unset the last date and the period, then call
`iterator_to_array()` on a new period. The yielded IDs agree. The collected
IDs are `5 3 4` in PHP and `5 2 4` in php-rs. Follow up on the release
order of the temporary generator and its iterator.

### GD and PDO SQLite checkpoint (2026-11-29)

`imagetruecolortopalette()` accepts the inclusive range 1 through
`INT_MAX` and reports the same argument error as the reference.
PDO SQLite scalar and aggregate callbacks receive the full signed 64-bit
INTEGER value, including `PHP_INT_MIN` and `PHP_INT_MAX`.

The GD palette conversion and PDO SQLite callback PHPT group went from
11 passed and 3 failed to 14 passed against PHP 8.5.14-dev (`50207d1f5ad`).
The local cases cover actual image conversion at the upper bound and
round trips through bound parameters, scalar functions, and aggregates.

### Phar directory lookup checkpoint (2026-11-29)

Archive subscripting accepts a trailing slash when retrieving entries and
passes the original spelling to custom info constructors. `offsetExists()`
checks the exact key and recognizes virtual directories when the info class
extends `PharFileInfo`. `getContent()` reports the entry and archive names
when called on an explicit or virtual directory.

Native manifest parsing distinguishes a truncated stub end from an
incomplete manifest length. The directory wrapper reports archive-opening
errors directly. `rmdir()` checks that an entry exists and is an empty
directory before changing the archive. `addEmptyDir()` accepts an existing
directory and normalizes a leading or trailing slash.

The pinned `dir.phpt`, `mkdir.phpt`, `tar/dir.phpt`, `zip/dir.phpt`,
`phar_oo_getcontents.phpt`, `005.phpt`, and `006.phpt` all pass.
Local cases check the diagnostic boundary, directory creation and removal,
and preservation of archive bytes and regular file entries on failure.

### PharFileInfo checkpoint (2026-11-29)

`PharFileInfo` resolves its archive and entry during construction. CRC
queries reject directories and unchecked entries, and a successful stream
read marks an entry checked. Virtual directories reject metadata mutations.
Entry compression uses PHP's argument checks and short-circuits when the
entry already has the requested compression state.

The original `pharfileinfo_getcrc32.phpt`, `pharfileinfo_setmetadata.phpt`,
and `pharfileinfo_compression.phpt` now pass against PHP 8.5.14-dev.
The local ZIP case verifies actual gzip compression and decompression,
payload preservation, and metadata changes on explicit directories.

`pharfileinfo_construct.phpt` now passes. The native Phar scanner checks
for short reads before looking for the halt marker and retains overlap
across 1024-byte reads. TAR writers expose the emitted header checksum on
the live entry and readers return zero after reopening, as in php-src.
Both interpreters reopened TAR archives produced by either writer with
identical entry data and checksum state.

Seven focused upstream tests and all 16 local Phar cases matched output and
exit status.

### Phar whole-archive compression checkpoint (2026-11-29)

Native manifest writes preserve the live archive's compression flag.
Conversion, ordinary flushes and stub replacement use the same whole-file
encoder, and an archive rewrite reads untouched payloads from the decoded
image. The local compression case rewrites gzip and bzip2 native and TAR
archives in a fresh process, including buffering, stream flush and stub
replacement, then reopens the result.

The three upstream TAR conversion cases `phar_convert_phar{2,3,4}.phpt`
and `phar_decompress.phpt` now pass. `decompress()` reads its optional
extension from the first argument and reports a decompression error for
ZIP archives. All 18 local Phar cases matched output and exit status.

### Other entries from the original baseline

- `tidy`, `snmp`, `ldap`, `dba`, `odbc`, `ftp`, `shmop`, `sysvmsg`,
  `sysvsem`, `sysvshm`, `readline`: each small-to-medium; all dylibs are present
  in `otool -L /opt/homebrew/bin/php`. At the original baseline, `ldap` 0/57,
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
