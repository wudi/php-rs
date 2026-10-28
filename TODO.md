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

Goal: `cargo test` becomes the single gate. Each PHP test case is a real Rust `#[test]`
function you can filter (`cargo test -- sqlite3_01`), run in parallel, and read a failure
from — instead of a Python runner that shells out to two interpreters per case.

Scale: **21,997** `.phpt` files in php-src (27.8 MB, avg 1.3 KB), plus 507 plain `.php`
files in `tests/cases/**` (513 KB).

This is a **conversion**, not a new runner. The `.phpt` files are build-time input to a
generator; the artefacts are checked-in `.rs` files containing ordinary `#[test]`
functions. Afterwards nothing depends on the php-src `.phpt` corpus: there is no `.phpt`
file and no PHPT parser at test time, and re-running the generator is only how newly
passing cases get absorbed.

Decisions, and why:

- **No `libtest-mimic`, no data-driven runtime harness.** Generated `#[test]` fns get
  filters, `--list`, `--test-threads` and nextest compatibility from the default harness
  for free. Two smaller moving parts instead of one runtime interpreter.
- **The generator owns all PHPT knowledge** (`cargo run -p xtask -- gen-phpt`): section
  parsing, `--SKIPIF--`, `--INI--`, `--ENV--`, `--CLEAN--`, `--EXTENSIONS--`, and the
  `--EXPECTF--`/`--EXPECTREGEX--` translation, all ported from `scripts/phpt.py` — that
  parser already reproduces `run-tests.php` and must not be re-derived. **The EXPECTF
  translation runs at generation time**, so the generated literal is already the final
  matcher:

  ```rust
  #[test]
  fn ext_sqlite3_tests_sqlite3_01() {
      php_testkit::run("<?php $db = new SQLite3(':memory:'); …", php_testkit::Expect::Exact("…"));
  }
  ```

- **Skips are resolved at generation time**, not at test time: an unavailable
  `--EXTENSIONS--` or a `--SKIPIF--` returning "skip" is emitted as
  `#[ignore = "<SKIPIF reason>"]`, so `cargo test` reports it honestly. A case is never
  silently dropped.
- **Execution is in-process** (`crates/php-testkit`): one `php_engine::Vm` per test,
  merged stdout+stderr captured from the VM's own buffer (the `--run` path php-cli uses),
  a fresh temp cwd per test, thread state reset between tests. This is the point: 5331
  Zend cases currently cost 10,662 process spawns. A few cases must not share the test
  process (a C library that segfaults, `memory_limit` exhaustion, `max_execution_time`,
  stack overflow, `pcntl_fork`, sockets); those are marked at generation time and emitted
  as tests that call `run_bin` against the `php-rs` binary.
- **Only the currently-passing surface is converted** (`scripts/phpt.py` verdict `passed`,
  i.e. php-rs output == reference output). `failed`, `skipped` and `stale` stay in the
  corpus: for `stale` php-rs ≠ reference, so it is not passing under our criterion. Each
  exclusion is data, counted per suite, never silently dropped.
- **Expectations are frozen at generation time**, so `cargo test` needs neither a `php`
  binary nor the php-src checkout. For `tests/cases/**` the files carry no expectation at
  all (today `tests/run.sh` diffs them against the live reference), so the generator runs
  `REF_PHP -n` once and inlines the merged output. The reference version that produced the
  checked-in expectations is recorded, and the generator refuses to rewrite them against a
  different reference binary without an explicit flag. Regenerating against the same corpus
  and reference must be a byte-identical no-op.
- **Cross-check the translator**: feed all 21,997 expectation blocks through both the
  Rust generator and `scripts/phpt.py` and assert byte-identical regexes. Two subtly
  different translators is the one failure mode this migration must not introduce.
- **Nondeterminism becomes data**: `tests/phpt/nondeterministic.txt`, one `<path> <reason>`
  per line (`time()`, `uniqid()`, PID, rusage, ephemeral port), consumed by the generator
  to exclude the case with its reason. That list exists today only as prose in AGENTS.md.
- **Layout**: all generated targets are **checked into git and self-contained** —
  `tests/cases/**` as one target, the php-src corpus as one target per top-level suite
  (`tests/gen/ext_sqlite3.rs`, `tests/gen/Zend.rs`, …), so suites compile in parallel and
  touching one rebuilds only that target. The converting run is the only time `PHP_SRC` is
  read. Costs to watch and record: checked-in size, rustc time per target.
- **Corpus location**: `PHP_SRC` (default `/Users/eagle/Sourcecode/php-src`), generator
  only. `--EXTENSIONS--` is checked against the reference's `php -n -m`, as phpt.py does.

Phases:

- **A.** Generator + `php_testkit` + the 507 `tests/cases` as checked-in real `#[test]`
  targets. `cargo test` then covers them with no `php` binary present.
- **B.** `Zend/tests` (5331) through the corpus path, ratcheted at the measured
  3429 passed / 1232 failed / 120 skipped / 549 stale.
- **C.** All 21,997, then measure wall time and compile time (target: test wall time under
  a minute on a warm build).

Non-goal: replacing `scripts/phpt.py`. It stays the authority for *live* differential
runs (`tests/run.sh` included); the Rust tests compare against a frozen expectation, so a
disagreement between the two is a signal to regenerate, and a `.phpt` whose expectation the
reference itself contradicts stays `stale` in phpt.py's verdicts, not a Rust failure.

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
