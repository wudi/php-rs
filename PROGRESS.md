# phpinfo() — progress

Branch `phpinfo`, based on master `e7ea38b`.

## Done

- `crates/php-engine/src/builtins/phpinfo.rs`: `phpinfo()` and `phpcredits()`.
  `Printer` reproduces `main/php_ini.c`/`ext/standard/info.c`'s table
  primitives; `Table`/`Section`/`sections()` mirror `PHP_MINFO_FUNCTION` per
  module; `print_general`, `print_modules`, `print_environment`,
  `print_variables`, `print_credits`, `print_license` mirror `php_print_info`.
  Both modes: plain text (CLI) and HTML (cli-server).
- `phpinfo_ini.rs`: `(directive, module, displayer)` in the reference's printed
  order, generated from the reference build's `phpinfo(INFO_MODULES)`.
- `phpinfo_ini_defaults.rs`: the 56 directives no other table in the engine
  declares; everything else resolves through `errfuncs::ini_default`.
- `tests/cases/general_functions/phpinfo_{flags,ini,modules,variables}.php`.
- 5 unit tests in `phpinfo.rs` (displayers, `zend_ini_parse_bool`, table
  invariants, `zend_html_puts`).
- `TODO.md` P0 item 9 rewritten.

## Measured

Reference `/opt/homebrew/bin/php -n`, text mode:

| section | result |
|---|---|
| INFO_GENERAL | byte-identical |
| INFO_CONFIGURATION | byte-identical |
| INFO_LICENSE | byte-identical |
| INFO_CREDITS / `phpcredits()` (every flag) | byte-identical |
| INFO_VARIABLES | identical except `$_SERVER['_']` and `REQUEST_TIME_FLOAT` |
| INFO_MODULES | 36/40 sections identical |

Not identical, on purpose: `PDO drivers` (no odbc), libzip version rows (one
release here), MHASH rows (no mhash emulation), and Core's `include_path` /
`register_argc_argv` (this build's compiled defaults, not Homebrew's).

HTML mode (cli-server): the head, the tail, INFO_VARIABLES and 36 sections are
byte-identical; the logo data URIs are omitted.

## Gates

- `cargo build --release 2>&1 | grep -c warning` = 0
- `cargo fmt --all --check` clean
- `cargo test` 112 passed / 1 ignored
- `REF_PHP=/opt/homebrew/bin/php tests/run.sh` 558 passed / 0 failed
- `Zend/tests` at `-j 6`: 3648 passed / 1045 failed / 126 skipped / 592 stale
  (baseline 3648 / 1044; the +1 is a timestamp flake, see below)

## Targets

| test | before | after |
|---|---|---|
| fileinfo/finfo_phpinfo_basic | fail | pass |
| gettext/gettext_phpinfo | fail | fail (only `include_path` differs) |
| pdo_mysql/pdo_mysql_phpinfo | fail | pass |
| pcre/check_jit_enabled | fail | pass |
| curl/curl_version_features-array | fail | pass |
| bug80915, bug81048, bug80771 | fail | pass |
| pdo_mysql/tests suite | 141/17 | 148/10 |

`gettext_phpinfo` compares the whole dump against the reference, and our
compiled `include_path` is Debian's. Fixing that means changing
`errfuncs::ini_default` and `VM::new`'s include_path, which changes
`get_include_path()` for every script — out of scope for phpinfo.

## Open

- `get_loaded_extensions()` lists 26 modules, the reference 66.
- `zend_version()` returns `4.5.0-dev`; the Zend box in phpinfo prints
  `v4.5.11`. They should agree.
- `bug67498.phpt` flakes on `REQUEST_TIME_FLOAT` (matches its own `%A`).
