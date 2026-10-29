# pdo_mysql driver — progress

## Decision: (a) link Homebrew libmysqlclient

`/opt/homebrew/opt/mysql-client/lib/libmysqlclient.24.dylib` (client library
9.5.0) connects to the fixture server (MySQL 8.0.33 on 53306) and authenticates
over `caching_sha2_password`; verified with a standalone C probe before writing
any Rust (`mysql_real_connect` → `select 1, 1.5, 'x'`, field metadata, text
row values, `mysql_stat`).

The reference binary statically links mysqlnd instead, so the driver has to
*present* mysqlnd's observable behaviour on top of libmysqlclient. Everything
in `crates/php-engine/third_party/pdo_mysql/mysql_shim.c` exists only because
of that: struct layouts (`MYSQL`, `MYSQL_STMT`, `MYSQL_BIND`, `MYSQL_FIELD`)
that would be fragile to mirror in Rust, plus the binary-protocol row reader.

## Client-library divergences (measured against `/opt/homebrew/bin/php -n`)

| observable | reference (mysqlnd) | libmysqlclient | handling |
|---|---|---|---|
| `PDO::ATTR_CLIENT_VERSION` | `mysqlnd 8.5.11` | `9.5.0` | **presented as mysqlnd's string** |
| `_client_name` connect attribute | `mysqlnd` | `libmysql`, and `MYSQL_OPT_CONNECT_ATTR_ADD` cannot override it | unfixable; `pdo_mysql_connect_attr.phpt` self-skips via `isPDOMySQLnd()`? no — it is a `skipNotMySQLnd` test |
| `mysql_get_client_info()` | `mysqlnd 8.5.11` | n/a | function is not exposed by `-n` (no mysqli/mysqlnd ext) |
| persistent-handle liveness | closes and reconnects | `mysql_ping` reconnects silently | unfixable without a persistent cache; `persistent_liveness_evict.phpt` skips libmysql |
| `Pdo\Mysql::getWarningCount` | `mysql_warning_count` | same API | matched |

Presenting mysqlnd's client-version string is what keeps `isPDOMySQLnd()` (a
phpinfo grep of `Client API version.*mysqlnd`) and therefore ~14 tests on the
reference's code path.

## Baseline

`ext/pdo_mysql/tests` before: **2 passed / 154 failed / 10 skipped / 3 stale**.
The reference itself passes 158 (measured with a wrapper that runs the
reference in php-rs's CLI position).

## Slices

- [x] 1. linkage, module/class/constants, connect, attributes, quote,
        transactions, plain query/prepare/execute/fetch.
        After: 94 passed / 63 failed / 10 skipped / 2 stale.
- [x] 2. statement surface: rowCount, nextRowset, mysqlnd's escaping rules,
        per-statement vs per-connection error info, emulated-placeholder
        validation, LOB stream binding.
        After: 116 passed / 41 failed / 10 skipped / 2 stale.
- [x] 3. mysqlnd's two escapers (backslash and NO_BACKSLASH_ESCAPES) with
        per-charset multibyte validators, NULL bound parameters, per-statement
        error info ownership; the deprecated `PDO::MYSQL_ATTR_*` aliases now
        resolve through the generator's `#[` token fix.
        After: 121 passed / 36 failed / 10 skipped / 2 stale.
- [x] 4. multi-rowset advance keeps the column description
        (`pdo_stmt_do_next_rowset` only resets `executed` on failure), 2014's
        two message forms chosen by `mysql_more_results`.
        After: 124 passed / 33 failed / 10 skipped / 2 stale.
- [x] 5. `rewrite_name_to_position`: a named parameter bound after the query
        was rewritten takes its position from `bound_param_map`, and a name
        the query does not use is rejected; a query with no placeholders
        rejects any bound parameter.
        After: 126 passed / 30 failed / 10 skipped / 3 stale.
- [x] 6. multi-rowset: a DML rowset reports zero columns, a statement's
        destructor drains the remaining rowsets, mysqlnd's `UNKNOWN_SQLSTATE`
        ("HY000") for handshake failures, a NULL `ATTR_INIT_COMMAND`, and a
        stringified FLOAT under native prepares renders the double.
        After: 129 passed / 26 failed / 10 skipped / 4 stale; a failed `cursor_closer`
        now returns false with the statement's error (closeCursor over a broken
        rowset).
        After: 130 passed / 27 failed / 10 skipped / 2 stale; `mysqlnd_mbcharlen_utf8`
        receives a signed `char`, so a lone UTF-8 lead byte is never escaped
        (a GBK lead byte is).
        After: 131 passed / 25 failed / 10 skipped / 2 stale; mysqlnd runs init
        commands itself after connecting, so their failures carry the server's
        SQLSTATE (libmysql's `MYSQL_INIT_COMMAND` reports HY000).
        After: 133 passed / 24 failed / 10 skipped / 2 stale; an unsupported
        getAttribute reports once, fetchObject validates its class argument,
        and FETCH_SERIALIZE hands the payload to the class's unserialize.
        After: 137 passed / 20 failed / 10 skipped / 2 stale; bound parameters keep
        embedded NULs, and the SQL scanner treats an unterminated quote or
        comment the way re2c's longest-match fallback does.
        After: 139 passed / 17 failed / 10 skipped / 3 stale; binding more parameters
        than the statement has placeholders is HY093.
        After: 140 passed / 16 failed / 10 skipped / 3 stale; ATTR_STATEMENT_CLASS
        reports PDOStatement as the default and its TypeError carries the
        argument prefix.
        After: 141 passed / 16 failed / 10 skipped / 2 stale.

Remaining failures are one of: `phpinfo()` is unimplemented (6 tests reach it
through `MySQLPDOTest::isPDOMySQLnd()`), PHP-8.5 deprecation notices the
reference emits for methods (PDOStatement::setFetchMode FETCH_SERIALIZE etc.),
persistent connections (no cache at all), and the `_client_name` connection
attribute, which libmysql hardcodes to `libmysql`.

## Remaining failures at handoff (141 passed / 16 failed / 10 skipped / 2 stale)

Of the 16 failures, 9 are `phpinfo()` only (the harness's `isPDOMySQLnd()`
reaches it). The rest:

| test | reason |
|---|---|
| `persistent_liveness_evict` | no persistent-connection cache; libmysql's `mysql_ping` reconnects where mysqlnd closes. Test is `skip mysqlnd only` under the reference. |
| `pdo_mysql_phpinfo` | `phpinfo()` unimplemented (TODO P0 item 9) |
| `pdo_mysql_interface` | the reference hides `sqliteCreate*` from `PDO`'s method list (they live on `Pdo\Sqlite`); php-rs exposes them. Pre-existing sqlite-side behaviour. |
| `bug68371` | prints the live `mysql_stat()` uptime/questions, which differ between two runs; both interpreters match the test's own EXPECTF. |
| `pdo_mysql_connect_attr` | `_client_name` is `libmysql`, which `MYSQL_OPT_CONNECT_ATTR_ADD` cannot override. |
| `pdo_mysql_stmt_nextrowset` | after `nextRowset()` on an *unbuffered native* statement, closing the statement makes libmysql cancel the still-pending sets (2050), while mysqlnd keeps them on the connection. Needs mysqlnd's per-statement result buffering to close. |
| `pdo_mysql___construct_uri`, `pdo_mysql_class_constants`, `pdo_mysql_prepare_native`, `pdo_mysql_prepare_native_myisam_index`, `pdo_mysql_stmt_closecursor`, `pdo_mysql_stmt_fetch_non_select`, `pdo_mysql_stmt_variable_columncount`, `pdo_mysql_types`, `pdo_mysql_prepare_native_anonymous_placeholder` | `phpinfo()` |

The two `stale` verdicts are the reference disagreeing with its own tests:
`pdo_mysql___construct` (libmysql's socket error text vs mysqlnd's) and
`pdo_mysql_stmt_nextrowset_columncount`.

## Merge onto master (5710b62)

Master's pdo.rs refactor landed dblib and pgsql, replacing the driver
dispatch with one generic table and moving the emulated-prepare rewriter to
`placeholder_mode()` + `parse_params`. The conflict resolution:

- `pdo.rs` takes master's structure throughout. mysql is one extra arm in
  `create_driver_specific`'s match, in the `called_specific` driver list, and
  in `construct_driver`'s `OpenFn` table. `getAvailableDrivers()` lists dblib,
  mysql, pgsql, sqlite.
- `PdoStmt` gained `owns_err`/`fetch_err` (default off) and
  `close_cursor_checked` (default forwards to `close_cursor`), so mysql's
  per-statement `S->einfo` and closeCursor's failure report fit without
  touching the other drivers.
- mysql's scanner and `:name` rewrite live in `pdo_mysql.rs` as
  `mysql_parse_params`, the same shape pgsql uses for its `build_plan`.
- `stub_consts.rs` was regenerated, not merged: it now carries dblib, mysql,
  pgsql and the sqlite entries (362 class constants).
- `ext_pdo_pdo_dbh.stub.php` keeps master's DBLIB block and this branch's
  MYSQL block.

Measured after the merge: ext/pdo_mysql 138 passed / 16 failed / 10 skipped /
5 stale; ext/pdo + ext/pdo_sqlite 88 / 0 / 133 / 3; tests/run.sh 554 / 0.
