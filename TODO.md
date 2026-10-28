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

1. **`Zend/tests` was unreadable** (`d---------`), so the largest oracle we have —
   5331 core-language tests — had never been run. Fixed 2026-10-28. Measure it, record
   the number in AGENTS.md, and treat a drop as a hard regression. This is a better
   guard on engine changes than `tests/lang` (272 tests).
2. **Linkage parity check** (`scripts/check_linkage.sh`): compare `otool -L` basenames
   and versions of `target/release/php-rs` against the reference binary. We have already
   shipped two bugs of this class: a hardcoded `PCRE_VERSION` that beat the live 10.49
   query, and a macOS SDK link path that silently swapped Homebrew libcurl 8.22 for the
   system 8.7.1. Both were invisible until a byte diff did not match.
3. **Server-backed fixtures** (`scripts/test_servers.sh`): start MySQL and PostgreSQL
   (docker is installed; `postgresql@14` and `mysql-client` are present) and export the
   `MYSQL_TEST_*` / `PG*` variables `run-tests.php` expects. Without this, the ~600
   mysqli/pgsql/pdo_mysql/pdo_pgsql tests are unmeasurable, and "port it" turns into
   "port it blind", which is the failure mode we keep paying for.
4. **PDO driver trait**: `PDO`/`PDOStatement`/`PDOException` plus a `PdoDriver` boundary
   that `pdo_sqlite` implements over the existing `sqlite3.rs`. Doing this first makes
   pdo_mysql and pdo_pgsql thin instead of three unrelated ports.
5. **libxml2 tree layer**: `ext/xml` gave us the SAX path only. `dom`, `simplexml`,
   `xmlreader`, `xmlwriter` and `xsl` all need the node tree (create/append, xpath,
   namespaces, serialization, `libxml_disable_entity_loader`-era options). One layer,
   five extensions, ~1200 tests.
6. **Native stream-wrapper registry**: `zip://` and `phar://` are in
   `stream_get_wrappers()` and `zip://` already works, but the routing is ad hoc.
   Phar needs `phar://` inside `fopen`, `include`, `stat`, `opendir`, `file_exists`,
   `getimagesize`. Make the wrapper boundary explicit before adding a sixth caller.
7. **`open_basedir` is not enforced on ordinary stream opens**: with
   `-d open_basedir=/nonexistent`, `file_get_contents("/etc/hosts")` succeeds in php-rs
   and raises in the reference. Only `sqlite3`, `zip` and one `fs.rs` call site check it.
   Zend checks in `php_stream_open_wrapper`; matching that closes a real security gap.
8. **`phpinfo()` is unimplemented** and 31 php-src tests reference it. Byte-identical
   output is close to impossible (it dumps every INI directive and module), so treat
   this as "implement the shapes tests actually read", not as a fidelity target.
9. **`prepare_builtin_args` materializes omitted arguments**: Zend leaves them absent.
   This shifts object handles (`spl_object_id`, `var_dump` `#n`) whenever a default is
   an object. It is engine-wide and touches every internal function, so it needs one
   focused investigation, not a drive-by fix.
10. **Timeout policy for large suites**: the interpreter is ~20× slower than Zend, and
    `tests/run.sh` already needed 30 s. Recording a per-suite timeout in AGENTS.md beats
    rediscovering a false FAIL.

## P1 — extensions whose library is installed and whose oracle runs locally

Ordered by tests-per-unit-of-new-risk. "Pattern" means we have already done exactly this
kind of integration before; follow the existing code rather than inventing a new one.

| # | ext | tests | today | what it needs |
|---|---|---|---|---|
| 1 | `pdo_sqlite` (after P0.4) | 89 + 125 pdo | 0/78 | reuses `sqlite3.rs`; PDO core classes |
| 2 | `calendar` | 54 | 0/48 | pure arithmetic, `ext/calendar/cal_*.c`; no new dependency |
| 3 | `fileinfo` | 63 | 0/61 | vendor php-src `ext/fileinfo/libmagic` (it is statically linked into the reference, so there is no dylib to use) — same pattern as `third_party/xml` |
| 4 | `sodium` | 31 | 1/30 | link `/opt/homebrew/opt/libsodium` (26/31.0.0 — same dylib the reference links) |
| 5 | `phar` | 574 | — | no new C dependency; needs `hash`, `zlib`, `bz2`, `openssl` signatures, the stream wrapper from P0.6, and `include` through `phar://` |
| 6 | `pgsql` + `pdo_pgsql` | 102 + n | — | link `libpq.5` (5.18). Blocked on P0.3 for measurement |
| 7 | `dom` + `simplexml` + `xmlreader` + `xmlwriter` | 898 + 161 + n | 0/158 (simplexml) | P0.5 |
| 8 | `gd` | 261 | — | link `libgd.3` (4.11.0); image ops are a wide surface — do not hand-roll codecs |
| 9 | `intl` | 439 | — | link ICU 78 (`icu4c@78`); huge class surface (Collator, NumberFormatter, IntlDateFormatter, Transliterator, …). Split into several agents |
| 10 | `xsl` | n | — | link `libxslt.1` + `libexslt.0`; needs P0.5 |
| 11 | `zlib`, `hash`, `zip`, `bz2`, `exif`, `gmp`, `bcmath`, `random` | — | merged | keep green; these are the regression canaries |

## P2 — heavy or niche, do after P1 or on demand

- `mysqli` / `mysqlnd` (490 tests): mysqlnd is PHP's own wire-protocol implementation,
  statically linked — there is no dylib to borrow. Needs a protocol layer, TLS through
  `ext/openssl`, and P0.3 to be measurable at all.
- `soap` (581): needs libxml2 tree layer + WSDL; large.
- `tidy`, `snmp`, `ldap`, `dba`, `odbc`, `ftp`, `gettext`, `shmop`, `sysvmsg`,
  `sysvsem`, `sysvshm`, `readline`, `ffi`: each small-to-medium; all dylibs are present
  in `otool -L /opt/homebrew/bin/php`. Good fill-in work between large ports.
- Sub-extensions of `intl` and `pdo_mysql`/`pdo_pgsql`/`pdo_dblib`/`PDO_ODBC` follow
  their parents.

## No local oracle — implement only on explicit request

`xdiff`, `lzf`, `inotify`, `xattr`, `dio`, `rar`, `mongodb` are PECL-only: there is no
php-src test directory and no reference build to diff against. We can port them, but
"byte-identical" becomes unverifiable, which is the one thing this repo refuses to give
up silently. Say so up front if a task needs one.
