# PROGRESS

## pdo_dblib

Status: complete. `ext/pdo_dblib/tests`: **31 passed / 0 failed / 2 skipped / 0 stale**
(baseline 0 / 30 / 2 / 1). The reference itself reports those 2 skips
(`--REDIRECTTEST--` only, no `--FILE--`, and the 32-bit-only GHSA test).

### What landed

- `crates/php-engine/src/builtins/pdo_dblib.rs`: the whole driver over
  FreeTDS's DB-lib (`libsybdb`), a statement-for-statement port of
  `dblib_driver.c` / `dblib_stmt.c` / `pdo_dblib.c`:
  - handlers (`pdo_dblib_error_handler` / `pdo_dblib_msg_handler`), including
    the `SYBESEOF`/`SYBEFCON`/`SYBEMEM`/`SYBEPWD` SQLSTATE mapping;
  - handle factory with `php_pdo_parse_data_source`, the TDS version table,
    DSN user/password, charset/appname and the factory's own
    `SQLSTATE[%s] %s (severity %d)` exception;
  - `doer`/`last_id` (`SELECT @@IDENTITY`)/`quoter` (N-prefix)/transactions;
  - statement execute/next_rowset/nextrowset/fetch/describe/get_col
    (datetime via `dbdatecrack`, money/decimal via `dbconvert`,
    `uniqueidentifier` binary or uppercased text), column meta, stringify rules;
  - `Pdo\Dblib` class registered from `pdo_dblib.stub.php` verbatim, constants
    from `scripts/gen_stub_constants.php`.
- `pdo.rs`: `PDO_PLACEHOLDER_NONE` support — `pdo_parse_params` (the
  `pdo_sql_parser.re` scanner plus the quote-and-substitute rewrite) in
  `execute()`, `active_query` for `debugDumpParams`, `PdoStmt::next_rowset` /
  `describe_maxlen` / `has_attribute_methods`, `PdoDriver::fill_error_info`
  (5-element `errorInfo`), `create_driver_specific_pdo_object` for two drivers,
  the generic `PDOStatement::getAttribute(ATTR_EMULATE_PREPARES)` path, and the
  `07009 invalid column index` / `ATTR_ORACLE_NULLS` checks.
- PDO stub: the deprecated `PDO::DBLIB_ATTR_*` aliases (8.5).
- `build.rs`: `-lsybdb` from `/opt/homebrew/opt/freetds/lib`; the stub module
  name maps to `pdo_dblib`.
- `extension_loaded()` reports `pdo_dblib`; `PDO::getAvailableDrivers()` lists
  `dblib` first, then `sqlite`.

### Known gaps

- `PDO::getAvailableDrivers()` lists only `dblib`/`sqlite`: `pdo_mysql`,
  `pdo_pgsql` and `PDO_ODBC` are separate ports (in flight).
- Persistent connections (`PDO::ATTR_PERSISTENT`) still connect fresh.
- `GHSA-5hqh-c84r-qjcv.phpt` is skipped by its own SKIPIF (32-bit only).

### Gates

- `cargo build --release 2>&1 | grep -c warning` → 0
- `cargo fmt --all --check` → clean
- `cargo test` → all pass
- `REF_PHP=/opt/homebrew/bin/php tests/run.sh` → 548 passed / 0 failed
- `ext/pdo/tests` 7/0/128/0; `ext/pdo_sqlite/tests` 79/2/5/3 (unchanged)
- `scripts/check_linkage.sh` → linkage OK, `libsybdb.5.dylib` no longer listed
  as unported
