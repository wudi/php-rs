# TODO — extension coverage plan

Acceptance is unchanged: merged stdout+stderr **byte-identical** to
`/opt/homebrew/bin/php -n`. An extension with 300 passing phpt tests and 3 unexplained
failures is unfinished; the last few failures are usually where the real bugs are.

Counts below are the number of `.phpt` files under `ext/<name>/tests` in
`/Users/eagle/Sourcecode/php-src`, and `pass/fail` is what php-rs measures today.
Re-measure before planning off a number — they go stale every merge.

```bash
REF_PHP=/opt/homebrew/bin/php python3 -I scripts/phpt.py -j 12 -t 60 \
  /Users/eagle/Sourcecode/php-src/ext/<name>/tests      # absolute path, always
```

## P0 — infrastructure, do before the next wave

These are cheaper than the extensions they unblock, and several are prerequisites
for more than one extension.

1. **`Zend/tests` is the largest oracle we have — 5331 core-language tests**:
   - First measurement (2026-10-28): 3429 passed / 1232 failed / 120 skipped / 549 stale.
   - Batch 1 (weakrefs, get_class_vars, clone typecheck, gc frame scan, fibers limit): 3510 passed / 1159 failed.
   - Batch 2 (readonly & asymmetric visibility, typed property inc/dec & compound assign, anonymous class names/methods, float NAN coercion, AST exit format, const redefinition warning text): **3608 passed / 1061 failed / 120 skipped / 542 stale** (+179 passed / -171 failed overall).
   - Batch 3 (weakrefs, `tests/lang` root causes, PDO drivers, `phpinfo`, `max_execution_time`): **3648 passed / 1045 failed / 126 skipped / 593 stale** as of `8b3e905`. Treat this as the number to beat; a drop means a regression.
   - Batch 4 (implicit non-void returns and their line, closure `__invoke`
     callables, `ZEND_ATTRIBUTE_FLAGS`, `Generator::getReturn()` before the
     first resume, assign-by-reference to overloaded/hooked properties,
     `get_class()` deprecation, by-ref generator iteration and yield checks,
     `callable_name` for closures, NaN vs an array, `#[\Deprecated]` traits,
     magic-method visibility warning, `(void)` suppressing `#[\NoDiscard]`,
     constant expressions reading a property of a non-object, trait abstract
     requirements, `gc_enable()`/`gc_disable()` and `class_alias()` naming):
     **3685 passed / 1015 failed / 126 skipped / 585 stale** at base `44808e8`,
     then **3734 passed / 964 failed** at `0a72e9a` (−51 failures, +49 passed).
   - Remaining major clusters: lazy objects (~225 tests), parser error lookahead
     tokens (~69, owned by the parser agent), property hooks (~46),
     `type_declarations` (~46), flexible heredoc indentation (~29),
     fibers/generators GC cycle teardown (~28).
   - Deferred from batch 4, with what blocks each:
     - **flexible heredoc indentation errors** (~29): the scanner accepts bodies
       the reference rejects with `Invalid body indentation level (expecting an
       indentation level of at least N)` / `Invalid indentation - tabs and spaces
       cannot be mixed`. Needs the scanner to track the closing marker's
       indentation incrementally; it lives in `crates/php-lexer/`, which another
       agent owns.
     - **lazy objects** (~225): `ReflectionClass::newLazyGhost`/`newLazyProxy`/
       `resetAsLazyGhost` — a whole subsystem (`zend_lazy_objects.c`:
       initialization ordering, proxy forwarding, property hooks on lazy
       objects), not a patch.
     - **fibers/generators GC cycle teardown** (~28): the reference frees a
       suspended generator's frame during cycle collection and runs its
       `finally` blocks there; ours leaks or reorders them. Needs the cycle
       collector to own generator frames.
   Two blockers found while measuring, both worth fixing before anyone re-runs it:
   - `Zend/tests/arginfo_zpp_mismatch.phpt` calls every internal function as
     `f(null, null)`, and our `chmod(null, null)` chmods the *cwd* to mode 000 —
     it left the suite directory unreadable. The cause is P0.7's empty-path bug
     (`abs_path("")` fabricating the cwd for syscall callers). Run the suite on a
     copy (`cp -a … /tmp/zend-tests-copy`) until that is fixed.
   - `tests/cases/recursion/var_dump_depth.php` is near the timeout on a loaded
     machine; `tests/run.sh` was raised to 30 s for it.
2. **Linkage parity check** (`scripts/check_linkage.sh`): compare `otool -L` basenames
   and versions of `target/release/php-rs` against the reference binary. We have already
   shipped two bugs of this class: a hardcoded `PCRE_VERSION` that beat the live 10.49
   query, and a macOS SDK link path that silently swapped Homebrew libcurl 8.22 for the
   system 8.7.1. Both were invisible until a byte diff did not match.
3. ~~**Server-backed fixtures**~~ — `scripts/test_servers.sh up` starts MySQL 8.0,
   PostgreSQL 16 and SQL Server (Azure SQL Edge, the arm64 build) on ports 53306,
   55432, 51433 and exports `PDO_{MYSQL,PGSQL,DBLIB}_TEST_*` plus `PG*`. Source it,
   don't execute it, when you need the variables in the shell. Two traps it handles:
   SQL Edge ships no `test` database (dblib reports a *login* failure without it) and
   `caching_sha2_password` over TCP needs a real account, so it creates `phpt`.
   Baselines with the servers up, reference in parentheses: `pdo_mysql` 2 (154),
   `pdo_pgsql` 1 (71), `pdo_dblib` 0 (30), `pdo` 7.
4. ~~**PDO driver trait**~~ — merged, and four drivers now sit on it: `sqlite`, `dblib`,
   `pgsql`, `mysql`. Measured (`scripts/test_servers.sh up` first):

   | suite | passed | failed | skipped | stale | reference passes |
   |---|---|---|---|---|---|
   | `ext/pdo` + `ext/pdo_sqlite` | 88 | 0 | 133 | 3 | — |
   | `ext/pdo_dblib` | 31 | 0 | 2 | 0 | 30 |
   | `ext/pdo_pgsql` | 69 | 3 | 5 | 0 | 71 |
   | `ext/pdo_mysql` | 148 | 10 | 11 | 1 | 154 |

   Open, in order of user-visible impact:
   - **`odbc` is the only missing driver** (`getAvailableDrivers()` now returns
     `dblib,mysql,pgsql,sqlite`), so `PDO_ODBC` is absent and `phpinfo()`'s `PDO drivers`
     row differs. Not attempted: this machine's `unixodbc` has no data sources configured
     (`odbcinst -q -d` is empty), so it could not be measured. Do not fake the driver.
   - `PDO::ATTR_PERSISTENT` is accepted and ignored — no connection pooling. This is the
     reason for several `stale` verdicts and `pdo_mysql`'s `persistent_liveness_evict`.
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
5. **libxml2 tree layer**: `ext/xml` gave us the SAX path only. `dom`, `simplexml`,
   `xmlreader`, `xmlwriter` and `xsl` all need the node tree (create/append, xpath,
   namespaces, serialization, `libxml_disable_entity_loader`-era options). One layer,
   five extensions, ~1200 tests.
6. **Native stream-wrapper registry**: `zip://` and `phar://` are in
   `stream_get_wrappers()` and `zip://` already works, but the routing is ad hoc.
   Phar needs `phar://` inside `fopen`, `include`, `stat`, `opendir`, `file_exists`,
   `getimagesize`. Make the wrapper boundary explicit before adding a sixth caller.
7. **Empty paths are resolved to the cwd for syscalls, which is both wrong and
   destructive.** `abs_path("")` returns the cwd ("same as `.`"), and that is right for
   `realpath("")` but wrong for every filestat call: Zend passes the raw string to
   `VCWD_CHMOD`/`VCWD_MKDIR` and gets ENOENT. Measured on master:

   | call | reference | php-rs |
   |---|---|---|
   | `chmod("", 0755)` | `false` + Warning "No such file or directory" | `true`, chmods the cwd |
   | `chmod(null, null)` | `false`, nothing happens | chmods the cwd to **mode 000** |
   | `mkdir("")` | `false` | `create_dir_all(".")` succeeds, then `set_permissions(cwd, mode)` |
   | `touch("")`, `is_dir("")`, `file_exists("")`, `filesize("")`, `lstat("")` | `false` | operate on the cwd |
   | `realpath("")` | cwd | cwd (correct, must stay) |

   This is what destroyed the `Zend/tests` permissions. The fix belongs in one place
   (`abs_path`'s contract, with `realpath` keeping the cwd behavior explicitly) and needs
   a differential case per call above.

8. **`open_basedir` is not enforced on ordinary stream opens**: with
   `-d open_basedir=/nonexistent`, `file_get_contents("/etc/hosts")` succeeds in php-rs
   and raises in the reference. Only `sqlite3`, `zip` and one `fs.rs` call site check it.
   Zend checks in `php_stream_open_wrapper`; matching that closes a real security gap.
9. ~~**`phpinfo()` is unimplemented**~~ — implemented in `builtins/phpinfo.rs`
   (`phpinfo()` and `phpcredits()`), data-driven: one function per module builds that
   `PHP_MINFO_FUNCTION`'s rows, and `phpinfo_ini.rs` (generated from the reference's own
   `phpinfo(INFO_MODULES)` output) carries each directive's module, displayer and printed
   order. Both output modes are implemented: plain text for the CLI and the HTML page for
   `cli-server`, which is what makes `phpinfo2.phpt`/`phpinfo-header-anchors.phpt` reachable
   once the harness can run `--CGI--` tests.

   Measured against `/opt/homebrew/bin/php -n`, byte for byte: INFO_GENERAL,
   INFO_CONFIGURATION, INFO_LICENSE, INFO_CREDITS, `phpcredits()` for every flag, and
   INFO_VARIABLES apart from the process environment itself (`$_SERVER['_']` names the
   running binary, `REQUEST_TIME_FLOAT` differs per run). 36 of the 40 module sections we
   print are identical in both modes. The three that are not, and why:
   - `PDO drivers`: no `odbc` driver, which is a missing extension, not a phpinfo bug.
   - libzip: the reference prints two rows because its headers (1.11.4) differ from the
     linked library (1.12); here they are one release, so one row. Hardcoded
     `LIBZIP_HEADERS_VERSION` in `zip_rows` would match; it is deliberately not faked.
   - MHASH: the hash extension has no mhash emulation, so those two rows are absent.
   Whole-output diffs are then only the reference modules php-rs does not implement
   (`dba`, `dom`, `intl`, `mysqli`, `Phar`, ...), which get no section by design, plus the
   reference's build strings (`Build Date`, `Configure Command`), which now report the
   reference's values so `%s` expectations hold.

   What genuinely remains:
   - `get_loaded_extensions()` still lists 26 modules where the reference lists 66 (our
     registry, not phpinfo's). `get_loaded_extensions_basic.phpt` fails on the count.
   - `phpinfo(INFO_VARIABLES)` prints `$_SERVER['REQUEST_TIME_FLOAT']`, so any test that
     compares whole output across the two interpreters flakes on the timestamp —
     `bug67498.phpt` is the known one; it matches the test's own `%A` expectation.
   - `include_path` still has this build's Debian default (`.:/usr/share/php`) where the
     reference's is `.:/opt/homebrew/Cellar/php/8.5.11/share/php/pear`. Changing
     `errfuncs::ini_default`, `VM::new` and `DEFAULT_INCLUDE_PATH` together is a separate
     change; until then `gettext_phpinfo.phpt` (which diffs the whole dump) compares two
     *correct* outputs and fails.
   - `mbstring.substitute_character` is declared with a NULL default in php-src
     (`PHP_INI_ENTRY(..., NULL, ...)`, mbstring.c:943) but `errfuncs::ini_default` lists
     `"?"`, so phpinfo prints `?` where the reference prints `no value`, and
     `ini_get()` differs. Fixing it changes what `mb_substitute_character()` reports at
     startup, so it belongs with that function, not here.
   - The HTML head omits the PHP/Zend logo data URIs (they are 20 KB of base64 in
     `info.h`; no test reads them).
   - `zend_version()` still returns `4.5.0-dev`; `ZEND_CORE_VERSION_INFO` in phpinfo
     reports `v4.5.11` so the Zend box matches. One of the two is wrong and they should
     agree; changing `zend_version()` is outside this item.

10. **`prepare_builtin_args` materializes omitted arguments**: Zend leaves them absent.
    This shifts object handles (`spl_object_id`, `var_dump` `#n`) whenever a default is
    an object. It is engine-wide and touches every internal function, so it needs one
    focused investigation, not a drive-by fix.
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

## PHP corpus as Rust tests — paused (2026-10-28)

Attempted and stopped the same day: the conversion itself worked, but converting the rest
of the corpus (21,997 `.phpt`) is more work than the payoff justifies right now. What was
proven lives on branch `worktree-agent-phpt-harness` (17 commits, HEAD `cd94481`): a
generator (`crates/phpt-gen`), a parser/EXPECTF translator (`crates/php-phpt`), an
in-process runner (`crates/php-testkit`), 517 `tests/cases` and 3411 `Zend/tests` cases
turned into checked-in `#[test]` fns, and a coverage manifest under `tests/gen/`. Resume:

    git worktree add .claude/worktrees/phpt-gen worktree-agent-phpt-harness

Until then `.phpt` suites stay the coverage oracle (`scripts/phpt.py`) and the gate that
would have required converting them is not in force.

## Deferred from tests/lang

`tests/lang` is at 281 passed / 0 failed / 13 skipped (13 skips are platform gates),
`045.phpt` passes now that the execution timer exists, and `bug21820.phpt` passes now
that syntax errors carry bison's `, expecting ...` clause.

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

Measured: 0 → 52 of the 68 `Zend/tests` phpt files whose `--EXPECTF--` mentions
`expecting`; all 103 `syntax error` tests went 33 → 83 passed, and the whole
`Zend/tests` suite 3648 → 3718 passed (1045 → 980 failed), with no regressions.

Known remaining divergences, all traced to the grammar rather than the new code:
mid-rule actions (`$@1`) that php-src's grammar has and ours does not, so the two
automata really do differ around `namespace <name> {`. `namespace A\` reports
`expecting ";" or "{"` where Zend says `expecting "{"` (`Zend/tests/namespaces/
namespace_name_namespace_start.phpt`), and one interpolation-in-heredoc case differs
for the same reason. Restoring the `$@` markers in `zend.y` would remove the
divergence; that is a grammar change and was not attempted here.

## Whole-corpus baseline (2026-10-30)

The full php-src corpus, measured on master `b11af92` with

```bash
REF_PHP=/opt/homebrew/bin/php python3 -I scripts/phpt.py -j 6 -t 30 \
    -o failures.txt /Users/eagle/Sourcecode/php-src     # 26 min
```

is **22,424 tests: 13,112 passed / 5,111 failed / 3,091 skipped / 1,110 stale**.
After the pgsql/mysqli/standard/parser/exceptions round (`e396024`) a re-measure gave
**13,645 passed / 4,687 failed / 2,993 skipped / 1,099 stale** — the numbers in the
tables below are the *original* baseline; re-measure before planning off them.

Of the 5,111 failures, **the overwhelming majority are extensions we do not
implement at all** — a missing extension is a failure, not a skip, because the
reference has it:

| suite | failures | note |
|---|---|---|
| `ext/dom` + `ext/simplexml` + `ext/xmlreader` + `ext/xmlwriter` + `ext/xsl` | 1,138 | all one prerequisite: the libxml2 tree layer (P0.5) |
| `ext/soap` | 584 | needs the same tree layer + WSDL |
| `ext/intl` | 444 | ICU 78 |
| `ext/phar` | 404 → 201 | merged; see "phar — what is left" below |
| `ext/mysqli` | 342 | **in flight** |
| `ext/ffi`, `ext/ldap`, `ext/ftp`, `ext/tidy`, `ext/dba` | 303 | P2, one dylib each |
| `sapi/fpm`, `sapi/phpdbg`, `sapi/cgi` | ~240 | different SAPIs; out of scope by construction |

**The 639 failures inside extensions we DO implement** are the real bug list,
in priority order:

| suite | failures |
|---|---|
| `ext/standard` | 285 |
| `ext/openssl` | 86 |
| `ext/curl` | 72 |
| `ext/tokenizer` | 52 |
| `ext/session` | 41 |
| `ext/spl` | 14 |
| `ext/ctype` | 13 |
| `ext/date` | 12 |
| `ext/sockets`, `ext/reflection`, `ext/mbstring` | 10 each |
| `ext/hash` 8, `ext/pcntl` 5, `ext/iconv` 5, `ext/sodium` 4, `ext/posix` 3, `ext/pcre` 3, `ext/random` 2, `ext/zip`/`sqlite3`/`gettext`/`filter` 1 each |

Plus **1,039 in `Zend/tests`** — the core language, where every fix also lifts
the rest of the corpus. That is the highest-leverage number on this page.

## P1 — extensions whose library is installed and whose oracle runs locally

Ordered by tests-per-unit-of-new-risk. "Pattern" means we have already done exactly this
kind of integration before; follow the existing code rather than inventing a new one.

| # | ext | tests | today | what it needs |
|---|---|---|---|---|
| 1 | `pdo_sqlite` + PDO core | 89 + 125 pdo | 88 passed / 0 failed | merged; four drivers now on the same boundary — see P0.4 for counts and the one missing driver (`odbc`) |
| 2 | `calendar` | 54 | 48 passed / 0 failed | merged; 6 skipped are 32-bit only |
| 3 | `fileinfo` | 63 | 63 passed / 0 failed | merged; vendored libmagic + embedded data_file.c (static archive, linkage OK). Full green once `phpinfo()` landed |
| 4 | `sodium` | 31 | 27 passed / 4 failed | merged; links Homebrew libsodium 26/31.0.0; remaining 4: bug78516 needs password_hash, 3 are random_bytes in tests |
| 5 | `phar` | 574 | 203 passed / 199 failed | merged; no new C dependency; remaining work in "`phar` — what is left" below |
| 6 | `pgsql` + `pdo_pgsql` | 102 + n | pdo_pgsql 69/3 | pdo_pgsql merged over `libpq.5`; the `pgsql` (non-PDO) extension is still unported |
| 7 | `dom` + `simplexml` + `xmlreader` + `xmlwriter` | 898 + 161 + n | 0/158 (simplexml) | P0.5 |
| 8 | `gd` | 322 | 277 passed / 0 failed | merged; links `libgd.3` (4.11.0). 60 skips are libgd features the Homebrew dylib is not built with (bundled-GD-only, XPM, GD <= 2.3.2) |
| 9 | `intl` | 439 | 220 failed / 227 passed | links ICU 78 (`icu4c@78`). Done: error model, INI, Locale, UConverter, Collator, Normalizer, grapheme_*, idn_to_*, IntlChar, NumberFormatter, IntlDateFormatter, IntlTimeZone, Spoofchecker, IntlListFormatter, Transliterator. Remaining: IntlCalendar, IntlGregorianCalendar, MessageFormatter, ResourceBundle, the IntlBreakIterator family, IntlIterator, IntlDatePatternGenerator, and UConverter's subclass callback protocol; the biggest gaps each need either a C trampoline or a CLDR-only table ICU's C API does not expose. See `PROGRESS.md`. |
| 10 | `xsl` | n | — | link `libxslt.1` + `libexslt.0`; needs P0.5 |
| 11 | `openssl` (crypto half) | 89 of 222 | 137/85 | merged; the remainder is TLS stream wrappers, CMS and PKCS7 — treat as its own item below |
| 12 | `zlib`, `hash`, `zip`, `bz2`, `exif`, `gmp`, `bcmath`, `random`, `posix`, `pcntl`, `xml`, `uri`, `sqlite3` | — | merged | keep green; these are the regression canaries |

### `dom` — what is left (2026-10-31)

`ext/dom` measures **331 passed / 523 failed / 39 skipped / 14 stale** on the
branch that ported the libxml2 tree layer (baseline 0/848; 269/584 when this
round started). Merged so far:
document load/save (XML and HTML), the node property tables and tree editing,
node creation, DTD entity/notation maps, namespace-declaration attributes,
`DOMXPath` evaluate/query/registerNamespace/quote, C14N, schema and RelaxNG
validation, and the modern `Dom\*` factories.

Fixed in this round (each with its root cause):

- **The exit-133/134 crash.** Every `append`/`before`/`replaceWith` went
  through `xmlAddChild`/`xmlAdd*Sibling`, which merge adjacent text nodes and
  **free** the absorbed one; a live PHP wrapper then pointed at freed storage.
  `php_dom_shim_pre_insert` now splices by hand (no merging), and the Zend-side
  `pre_insert_valid`/`dom_hierarchy`/empty-fragment warning were ported.
- **The modern `Dom\` node classes had no native registration**, so a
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

Open clusters, largest first:

1. **`Dom\HTMLDocument` is libxml2's HTML parser, not the reference's
   parse5-style builder (~105 tests).** The reference's builder puts the XHTML
   namespace on `<html>`/`<body>`, implies `<head>`, and normalises the tree;
   libxml2's `htmlReadMemory` does none of that, so `Dom\HTMLElement`
   classification, `$body`/`$head`, the DOM-4 placement rules and the HTML
   serializer differ. `ext/dom/html5_parser.c` is the reference port.
   **`modern/html/gh23887.phpt` hangs under the reference too** (exit 124 at
   15 s) — upstream's bug, not ours; treat its timeout as expected.
2. **`querySelector`/`querySelectorAll`/`matches`/`closest` (~40 tests).**
   Needs lexbor's CSS selector engine. **lexbor cannot be linked as a system
   library**: `otool -L /opt/homebrew/bin/php` shows libxml2/libxslt/libexslt
   as dylibs but no lexbor, and there is no `liblexbor*` in Homebrew — the
   reference statically links its own vendored copy (`ext/lexbor/lexbor`).
   Porting therefore means vendoring `lexbor/css/{parser,selectors,syntax}`
   (~31 sources from `ext/lexbor/config.m4`) plus `ext/dom/lexbor/
   selectors-adapted/selectors.c`, which includes `Zend/*`, `php.h` and
   `php_dom.h` and needs those calls re-pointed at our shim layer. The adapted
   file is only 57 KB and its php-src dependencies are few
   (`php_dom_ns_is_html_and_document_is_html`, `php_dom_throw_error_with_
   message`, `php_libxml_attr_value`, `dom_compare_value`), but the CSS subtree
   does not exist in this tree yet. Not attempted.
3. **XPath registered PHP functions (14 tests).** `registerPhpFunctions` /
   `registerPhpFunctionNS` record the restriction but `php:function()` is not
   wired into libxml2's `xmlXPathRegisterFuncNS`; a callback needs to re-enter
   the VM from a libxml2 evaluation.
4. **Modern `Dom\` serialisation** uses libxml2's dumper rather than
   `xml_serializer.c`'s spec algorithm (namespace fixup, comment placement).
5. **The rest are per-behaviour diffs** (document order in
   `compareDocumentPosition`, `.phpt` files that compare `time()`/`uniqid()`
   across the two interpreters, `getElementById` needing `xml:id`, serializer
   details) — each a few tests, none sharing a root cause.

### `simplexml` — what is left (2026-10-30)

`ext/simplexml` measures **145 passed / 17 failed / 2 skipped / 2 stale**
(baseline 0/159). The whole extension is a view over the dom tree:
`simplexml_import_dom` / `dom_import_simplexml` share the `DocRef` and the
`xmlNodePtr`, so a change on either side is seen by the other.

Open clusters:

1. **Object handles in `var_dump` output (11 tests: `000`, `007`, `014a`,
   `014b`, `016`, `022`, `033`, `bug12170`, `bug52751`, `bug62639`,
   `bug66084_0`).** The dumps are otherwise identical; only the `#N` of the
   temporary SimpleXMLElement views differs, and not by a constant offset
   (some are one lower than the reference, others one higher). Zend's numbers
   come from the order `sxe_property_get_adr` creates views during
   `get_properties` plus the object store's LIFO free list; reproducing them
   means matching that allocation sequence exactly. Not attempted.

2. **Parse warnings carry `in Entity, line: N` in ext/dom but not here
   (`bug81325`).** `php_libxml_ctx_error_level` appends the suffix only when
   the callback gets a parser context; `dom::document::parse_error_cb` already
   receives `line` but drops it, and `emit_parse_errors` never appends it, so
   every dom parse warning is missing the suffix. Validation errors
   (`validation_error_cb`) must stay suffix-free, so the entries need a
   per-entry "had a parser context" flag (plus the filename for file loads,
   which is `in <path>, line: N`). Not done: it changes every dom parse
   warning, so it needs the ext/dom suite re-measured.
   Related, same layer: `simplexml_load_file` should print libxml2's three
   bare fragments (`<file>:1: parser error :`, the source line, the caret)
   the way `xmlReadFile` does with a NULL context; our file path uses dom's
   buffered parser context and prints one message.

3. **`gh12929`**: `stream_wrapper_register` with a `SimpleXMLElement` class
   name. The reference instantiates the class *without* its constructor and
   fails assigning the stream resource ("It's not possible to assign a complex
   type to properties, resource given"); php-rs calls the constructor, so the
   error is "expects at least 1 argument". Needs the engine's
   instantiate-without-constructor path for stream wrappers, not a simplexml
   change.

4. ~~**`gh17153`** needs `XSLTProcessor` (`ext/xsl`)~~ — `ext/xsl` is ported,
   see below.

5. **`oom_array_cast` / `oom_json_encode`** time out at 60 s: 750k elements
   under a 64M limit, so per-element Rust cost dwarfs the reference's. A
   performance/memory-layout matter, not a semantic one.

6. **`simplexml_import_new_dom`** differs only in `Dom\XMLDocument::saveXML()`
   (trailing newline) — the dom modern-serialiser shortcut above, item 4 of
   the dom list. The interop itself (mutation through SimpleXML visible in the
   DOM tree) is byte-identical.
### `xsl` — what is left (2026-10-30)

`ext/xsl` measures **75 passed / 4 failed / 2 skipped / 4 stale** (baseline
0/79/2/4). Merged: `XSLTProcessor` over libxslt — importStylesheet (clone,
`__clone()` retention check, `cloneDocument`/`xsl:key` copy, modern-DOM nsDef
lifting), the three transforms, the clark-notation parameter table, security
prefs, profiling, `registerPHPFunctions`/`registerPHPFunctionNS` through the
shared ext/dom XPath callback bridge, the libxslt error handler wired to PHP
warnings, the extension registration, stubs and `XSL_*`/`LIBXSLT_*`
constants. The binary links `/usr/lib/libxslt.1.dylib` and
`/usr/lib/libexslt.0.dylib` from the SDK tbd stubs, not Homebrew's libxslt.

Open:

1. **`xslt008` / `xslt008-mb`**: `<xsl:include href="compress.zlib://...">`
   needs libxml2's input callbacks bridged to PHP streams — ext/libxml
   registers `xmlRegisterInputCallbacks` whose callbacks open the URI through
   `php_stream_open_wrapper`. Shape: a C shim registers callbacks that call
   `extern "C"` Rust functions; those reach the VM through the same
   thread-local `ACTIVE_VM` the error handler uses and read the stream with
   the existing stream layer. The output side is the same bridge
   (`xmlRegisterOutputCallbacks`), which would also let `transformToURI`
   revert to `xsltSaveResultToFilename` instead of the
   `file_put_contents` shortcut it uses today.

2. **`gh21357_2`**: a `Dom\XMLDocument` stylesheet keeps its `xmlns`
   declarations as *attributes* (namespace `http://www.w3.org/2000/xmlns/`),
   and `xsl_add_ns_defs` lifts them back into `nsDef` before
   `xsltParseStylesheetDoc`. php-rs's modern DOM does not synthesise those
   attributes at all (`attributes->length` is 0 where the reference has 1),
   so there is nothing to lift. Needs the modern-DOM namespace-declaration
   attribute model in `ext/dom`, not an xsl change.

3. **`xsl-phpinfo`**: the xsl rows are byte-identical to the reference, but
   the test runs `phpinfo()` and the full module list still lacks sections
   for unported modules (`dba`) and for `dom` itself.

Shortcuts, on purpose: `transformToURI` serialises and writes through
`file_put_contents` (above); `setProfiling()` does not run the reference's
`php_check_open_basedir`; `importStylesheet` accepts a DOM/SimpleXML node
but not an `XMLReader`; `phpversion()`/`get_extension_funcs()` match the
reference (the latter is `false` for xsl).

### `phar` — what is left (2026-10-30)

`ext/phar` measures **203 passed / 199 failed / 157 skipped / 16 stale** with
`scripts/phpt.py`. php-src's own `run-tests.php` on the same binary counts
**223 passed / 235 failed / 117 skipped**: it does not separate stale tests and
its SKIPIF/EXPECTF handling differs, so use `scripts/phpt.py` for the bug list.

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

- `mysqli` / `mysqlnd` (490 tests): mysqlnd is PHP's own wire-protocol implementation,
  statically linked — there is no dylib to borrow. Needs a protocol layer, TLS through
  `ext/openssl`, and P0.3 to be measurable at all.
- `soap` (581): needs libxml2 tree layer + WSDL; large.
- `openssl` TLS half: `tls://`/`ssl://` stream wrappers, capture_peer_cert, SNI, ALPN,
  session resumption, and CMS/PKCS7. Now unblocked on the crypto half, but needs the
  server fixtures from P0.3 to test anything end to end.
- `tidy`, `snmp`, `ldap`, `dba`, `odbc`, `ftp`, `shmop`, `sysvmsg`,
  `sysvsem`, `sysvshm`, `readline`, `ffi`: each small-to-medium; all dylibs are present
  in `otool -L /opt/homebrew/bin/php`. Good fill-in work between large ports.
  `gettext` is done (18/19; the last needs `phpinfo()`, item 9).
- Sub-extensions of `intl` and `pdo_mysql`/`pdo_pgsql`/`pdo_dblib`/`PDO_ODBC` follow
  their parents.

## No local oracle — implement only on explicit request

`xdiff`, `lzf`, `inotify`, `xattr`, `dio`, `rar`, `mongodb` are PECL-only: there is no
php-src test directory and no reference build to diff against. We can port them, but
"byte-identical" becomes unverifiable, which is the one thing this repo refuses to give
up silently. Say so up front if a task needs one.
