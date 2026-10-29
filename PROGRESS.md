# pdo_pgsql

Rebased onto master (`b3e6107`, after pdo_dblib). The pgsql driver now plugs
into dblib's dispatch shape: an `OpenFn` match arm in `construct_driver`, a
`Pdo\Pgsql` entry in `create_driver_specific`'s `specific` match and its
`called_specific` class list, and a `pgsql` entry in `get_available_drivers`.

## Surface

- `build.rs`: links `/opt/homebrew/opt/libpq/lib` (`PQ_LIB_DIR` overrides) and
  maps `ext_pdo_pgsql_*` stubs to the `pdo_pgsql` module.
- `builtins/pdo_pgsql.rs`: `PgsqlDb`/`PgsqlDriver`/`PgsqlStmt` over libpq —
  connect, transactions, `quote` (incl. `PARAM_LOB` bytea), `lastInsertId`,
  attributes, `errorInfo` SQLSTATE from libpq, native/emulated/disable-prepares
  statements, lazy single-row fetching, scroll cursors, `getColumnMeta`,
  bytea and large objects, COPY, LISTEN/NOTIFY, notice callbacks, and the
  deprecated `PDO::pgsql*` aliases.
- Master's `PdoStmt` hooks extended additively: `describe_precision`,
  `stmt_get_attribute`, `fetch_lob`, `normalize_param`, `emulate_override`.
  dblib's `placeholder_mode`/`fill_error_info` are untouched. pgsql keeps
  `placeholder_mode` at BOTH (its scanner is its own) and answers
  `ATTR_EMULATE_PREPARES` through `emulate_override`.
- `scripts/gen_stub_constants.php`: `#[` is one `T_ATTRIBUTE` token; the
  docblock scan now steps over it, so `@cvalue` + `#[\Deprecated]` constants
  resolve (also fixes `ZipArchive::FL_RECOMPRESS`). `stub_consts.rs` was
  regenerated, never merged.

## Suite (rebased)

`ext/pdo_pgsql/tests`: **69 passed / 3 failed / 5 skipped / 0 stale**.

The three are not driver bugs:
- `bug62498`, `bug68371`: compare a server-generated value (table OID, backend
  PID) across two separate connections; the metadata/attribute strings agree.
- `bug70861`: needs the dynamic-property deprecation for user stream wrappers
  (recorded in TODO.md as an engine gap).

## Gates (rebased)

- `cargo build --release` 0 warnings; `cargo test` 107 passed / 1 ignored
  (master baseline).
- `tests/run.sh` 554 passed / 0 failed (master baseline).
- `ext/pdo/tests` + `ext/pdo_sqlite/tests` (default DSN): 88 passed / 0 failed
  / 133 skipped / 3 stale — master's 86/2/133/3 improved by two, no regressions.
- `scripts/check_linkage.sh` OK; `libpq.5.dylib` is in the linked list.
