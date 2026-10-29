# ext/pgsql port — progress

Working tree: worktree-agent-a1f595a745ab2a9a1, branched from master `090f33d`.

## Measured

| suite | baseline | now |
|---|---|---|
| `ext/pgsql/tests` (102 tests) | 0 passed / 3 failed / 99 skipped / 0 stale | **77 passed / 19 failed / 5 skipped / 1 stale** |
| `cargo test` | 112 passed / 1 ignored | 114 passed / 1 ignored |
| `tests/run.sh` | 562 passed / 0 failed | 562 passed / 0 failed |
| `cargo build --release` warnings | 0 | 0 |
| `scripts/check_linkage.sh` | OK | OK (libpq.5 already in the reference set) |

The 5 skips are `--SKIPIF--` seeing no PostgreSQL *server* on their own terms
(`SKIP_REPEAT`, the drop/create tests). The 1 stale is a test whose own
`--EXPECT--` disagrees with the reference.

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
  `get_extension_funcs`/`phpversion` know the module.
- `crates/php-engine/src/resource.rs`, `builtins/sockets.rs` — the
  `StreamData::PgsqlLink` variant behind `pg_socket()` (descriptor cast + the
  blocking flag), mirroring `php_stream_pgsql_fd_ops`.

## Deliberately partial

Nothing is stubbed silently: every function tbl entry has an implementation.
The known behaviour gaps are listed under "Open" below.

## Open

- 19 phpt failures, under investigation group by group.
