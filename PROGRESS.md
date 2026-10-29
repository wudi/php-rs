# ext/pgsql port — progress

Working tree: worktree-agent-a1f595a745ab2a9a1, branched from master `090f33d`.

## Measured

| suite | baseline | now |
|---|---|---|
| `ext/pgsql/tests` (102 tests) | 0 passed / 3 failed / 99 skipped / 0 stale | **92 passed / 3 failed / 5 skipped / 1 stale** |
| `ext/pdo_pgsql/tests` | 69 passed / 3 failed | 69 passed / 3 failed (unchanged) |
| `cargo test` | 112 passed / 1 ignored | 114 passed / 1 ignored |
| `tests/run.sh` | 562 passed / 0 failed | 563 passed / 0 failed (+ `tests/cases/ext_pgsql/registration.php`) |
| `cargo build --release` warnings | 0 | 0 |
| `scripts/check_linkage.sh` | OK | OK (libpq.5 was already in the reference set) |

The 5 skips are `--SKIPIF--` seeing no PostgreSQL *server* on their own terms
(`SKIP_REPEAT`, the drop/create tests). The 1 stale is a test whose own
`--EXPECT--` disagrees with the reference.

## The 3 remaining failures — all environmental, not pgsql bugs

- `80_bug42783.phpt` compares a `DEFAULT now()` timestamp. The reference and
  php-rs run the same test seconds apart, so the microseconds always differ.
  Re-run the reference against itself and it disagrees with itself too.
- `bug72197.phpt` prints two LOIDs from a *shared* server sequence; the
  reference run and the php-rs run consume different numbers because the
  `pg_lo_create` calls happen in different processes. The two values are two
  apart because the reference creates two LOs per run: `pg_lo_create($conn)`
  and `pg_lo_create()`. Likewise self-inconsistent when the reference is run
  twice against itself.
- `80_bug14383.phpt` needs the `dba` extension, which php-rs has not ported
  (`dba_handlers()` is undefined). It carries `--EXTENSIONS-- dba`, so it is
  out of scope for this task.

## Files

- `crates/php-engine/src/builtins/libpq.rs` — **new**. The shared `PQ*`/`lo_*`
  declarations, status/OID/`PG_DIAG_*` constants, and the two error-text helpers
  (`trim_message`, `conn_error`) that both PostgreSQL extensions need. Includes
  unit tests for the trimming rules and the live libpq version.
- `crates/php-engine/src/builtins/pgsql.rs` — **new**. The PHP surface:
  `PgSql\Connection` / `PgSql\Result` / `PgSql\Lob`, all 123 stub functions,
  notices, the `pgsql.*` INI directives.
- `crates/php-engine/stubs/ext_pgsql_pgsql.stub.php` — copied verbatim from
  `ext/pgsql/pgsql.stub.php`.
- `crates/php-engine/src/builtins/stub_consts.rs` — regenerated with
  `scripts/gen_stub_constants.php` (+76 PGSQL_* constants).
- `crates/php-engine/src/builtins/phpinfo.rs` — the data-driven `pgsql` section.
- `crates/php-engine/src/builtins/phpinfo_ini.rs`, `reflection.rs`,
  `errfuncs.rs` — the six `pgsql.*` directives in the phpinfo/`ini_get_all`/
  `ReflectionExtension` tables; `extension_loaded`/`get_loaded_extensions`/
  `get_extension_funcs`/`phpversion`/`getDependencies` know the module.
- `crates/php-engine/src/resource.rs`, `builtins/sockets.rs` — the
  `StreamData::PgsqlLink` variant behind `pg_socket()` (descriptor cast + the
  blocking flag), mirroring `php_stream_pgsql_fd_ops`.
- `crates/php-engine/src/vm/errors.rs` — `error_bytes` / `type_error_bytes` /
  `value_error_bytes`, for diagnostics that echo caller bytes (a table or field
  name need not be valid UTF-8; the `format!`/`lossy` path mangled them).
- `tests/cases/ext_pgsql/registration.php` — **new**. Byte-identical against the
  reference: `extension_loaded`, `phpversion`, the 123 `get_extension_funcs`
  names, the three final classes and their constructor errors, the six INI
  defaults, and every `PGSQL_*` constant.

## Deliberately partial

Nothing is stubbed silently: every function table entry has an implementation,
and all 123 stub functions are registered (name and signature byte-identical to
the reference). Known gaps, all inherited from the reference or accepted:

- `pg_insert` with `PGSQL_DML_ASYNC` sends the statement (C's `do_exec` calls
  `PQsendQuery` and returns without flushing) and reports true. Whether a
  following `pg_get_result()` sees it depends on whether libpq flushed in the
  meantime, and the reference itself flips; the outcome is not observable in
  any repeatable way.
- `PgSql\Lob` keeps the `PGconn` pointer `pg_lo_open()` saw, exactly as
  `pgLofp` does. Closing the connection while the handle is open then reads a
  freed `PGconn`: the reference segfaults (rc 139) and php-rs segfaults at the
  same place. That is inherited behavior, not a regression, but note it.
- `pg_result_error_field` returns NULL for a code libpq has no value for, as the
  C code does. The whitelist is pgsql.c's bitwise OR of the `PG_DIAG_*` codes,
  not a membership test, so the `#ifdef`-guarded codes (schema/table/column/
  datatype/constraint name, nonlocalized severity) are reachable too.
- `pg_socket_poll` accepts only true socket streams (`PHP_STREAM_AS_SOCKETD`),
  matching `pg_socket_poll.phpt`.
- The C code's `"Unable to jump to row N on PostgreSQL result index M"` derefs
  `Z_LVAL_P(result)`, uninitialised memory; php-rs prints the object handle. The
  reference's own value differs on every run, so no test can pin it.
- `pg_version()` on a `PGSQL_CONNECT_ASYNC` connection that has not finished
  connecting *segfaults the reference* (`PQparameterStatus` on a half-built
  conn, rc=139). php-rs reports the empty/NULL parameters instead.
- `pgsql.log_notice` / `pgsql.ignore_notice`: verified byte-identical for
  recording, `PGSQL_NOTICE_ALL`/`CLEAR`, and the E_NOTICE echo. The handler
  needs the running VM, so it publishes one for the duration of each libpq
  call and records nothing when none is published (outside a call it cannot
  run anyway).
- `pg_trace` leaks its `FILE*` on purpose (libpq keeps writing to it until
  `PQuntrace`), exactly as `pgsql.c` does.

## Oracle note

`ext/pgsql/tests` comes from a php-src checkout at **8.5.13-dev**, but the
reference binary is **8.5.11**. Where they differ the binary wins: `pg_convert`'s
per-type "must be of type ..." texts and the ValueError-then-TypeError chain in
the bool family were both read from `php-8.5.11:ext/pgsql/pgsql.c`, not from the
working tree.
