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

1. **`Zend/tests` is the largest oracle we have — 5331 core-language tests — and it had
   never been run**: the directory was `d---------` in the checkout. First measurement
   (2026-10-28, on a copy): **3429 passed / 1232 failed / 120 skipped / 549 stale**.
   Record it in AGENTS.md and treat a drop as a hard regression; it guards the engine far
   better than `tests/lang` (272 tests).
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
9. **`phpinfo()` is unimplemented** and 31 php-src tests reference it. Byte-identical
   output is close to impossible (it dumps every INI directive and module), so treat
   this as "implement the shapes tests actually read", not as a fidelity target.
10. **`prepare_builtin_args` materializes omitted arguments**: Zend leaves them absent.
    This shifts object handles (`spl_object_id`, `var_dump` `#n`) whenever a default is
    an object. It is engine-wide and touches every internal function, so it needs one
    focused investigation, not a drive-by fix.
11. **Timeout policy for large suites**: the interpreter is ~20× slower than Zend, and
    `tests/run.sh` already needed 30 s. Recording a per-suite timeout in AGENTS.md beats
    rediscovering a false FAIL.
12. **`cargo test` does not run the PHP corpus.** See "PHP corpus as Rust tests" below.

## PHP corpus as Rust tests (design)

Goal: `cargo test` becomes the single gate. Every PHP test case is a Rust test you can
filter (`cargo test -- np_clone`), run in parallel, and read a failure from — instead of a
Python runner that shells out to two interpreters per case.

Scale: **21,997** `.phpt` files in php-src, plus 507 in `tests/cases/**`.

Decisions, and why:

- **Harness: `libtest-mimic` 0.8** with `[[test]] name = "phpt", harness = false`, one
  `Trial` per case. Not proc-macro test generation (`test-case`, `rstest`): expanding 22k
  cases at compile time trades a 2-minute test run for a 10-minute build. libtest-mimic
  gives real filters, `--list`, `--test-threads`, and nextest compatibility.
- **Execution: in-process.** One `php_engine::Vm` per trial, output captured from the VM's
  own buffer (the `--run` path php-cli already uses), one temp cwd per trial, thread state
  reset between trials. This is the whole point: 5331 Zend cases currently cost 10,662
  process spawns.
- **But keep a subprocess lane.** A C library that segfaults, `memory_limit` exhaustion,
  `max_execution_time`, stack overflow, `pcntl_fork` and socket cases must not take the
  test binary down. Those go in `tests/phpt/isolate.txt` (one path per line) and run the
  `php-rs` binary; everything else runs in-process.
- **Expectations: cached reference output, not live differential.** `cargo test` must work
  without a `php` binary. A snapshot step (`cargo test -- --snapshot`, or `php-rs
  --phpt-snapshot DIR`) runs the reference once, writes merged stdout+stderr per case into
  a cache keyed by (case path, case mtime, `REF_PHP` version), and records the version.
  A cache from a different reference version is refused, not silently trusted. For
  `tests/cases/**` the snapshots are checked in; for the php-src corpus the cache is
  gitignored and regenerated in a couple of minutes.
- **Port the PHPT parser from `scripts/phpt.py`; do not write a second one.** That parser
  already reproduces `run-tests.php`: sections, `--SKIPIF--`, `--INI--`, `--ENV--`,
  `--CLEAN--`, `--EXTENSIONS--`, and the `--EXPECTF--` translation. Port it to Rust and add
  a cross-check test that feeds both implementations all 21,997 expectation blocks and
  asserts byte-identical regexes. Two subtly different translators is the one failure mode
  this migration must not introduce.
- **Nondeterminism becomes data**: `tests/phpt/nondeterministic.txt`, one `<path> <reason>`
  per line (`time()`, `uniqid()`, PID, rusage, ephemeral port). That list exists today only
  as prose in AGENTS.md; the harness needs it to mark cases ignored rather than failing.
- **Corpus location**: `PHP_SRC` (default `/Users/eagle/Sourcecode/php-src`). Unset means
  the corpus trials are reported as ignored with a visible reason — never silently absent.
  `--EXTENSIONS--` is checked against the reference's `php -n -m`, exactly as phpt.py does.

Phases:

0. Port PHPT parsing + `--EXPECTF--` translation; cross-check against `phpt.py`.
1. `tests/cases/**` (507) through the harness, snapshots checked in — `cargo test` then
   covers them with no `php` binary present.
2. `Zend/tests` (5331): wire the corpus, pin the 3429/1232 baseline as a ratchet, and put
   the crashy cases in the isolate manifest.
3. All 21,997: per-extension gating, then measure wall time (target: under a minute).

Non-goal: replacing `scripts/phpt.py`. It stays the reference-differential authority on
what "identical" means; the Rust harness must agree with it case for case, and a
disagreement is a harness bug.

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
| 11 | `openssl` (crypto half) | 89 of 222 | 137/85 | merged; the remainder is TLS stream wrappers, CMS and PKCS7 — treat as its own item below |
| 12 | `zlib`, `hash`, `zip`, `bz2`, `exif`, `gmp`, `bcmath`, `random`, `posix`, `pcntl`, `xml`, `uri`, `sqlite3` | — | merged | keep green; these are the regression canaries |

## P2 — heavy or niche, do after P1 or on demand

- `mysqli` / `mysqlnd` (490 tests): mysqlnd is PHP's own wire-protocol implementation,
  statically linked — there is no dylib to borrow. Needs a protocol layer, TLS through
  `ext/openssl`, and P0.3 to be measurable at all.
- `soap` (581): needs libxml2 tree layer + WSDL; large.
- `openssl` TLS half: `tls://`/`ssl://` stream wrappers, capture_peer_cert, SNI, ALPN,
  session resumption, and CMS/PKCS7. Now unblocked on the crypto half, but needs the
  server fixtures from P0.3 to test anything end to end.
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
