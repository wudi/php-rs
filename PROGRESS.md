# Progress

Agent notes. `TODO.md` holds the cross-cutting backlog; this file is the running
log of what landed, one section per work slice.

## gettext (2026-10-29)

`ext/gettext` is ported onto the same libintl the reference PHP links
(`/opt/homebrew/opt/gettext/lib/libintl.8.dylib`, recorded in
`crates/php-engine/build.rs`); no MO parsing or catalog logic is reimplemented.

- Surface: `textdomain`, `gettext`, `_` (alias), `dgettext`, `dcgettext`,
  `bindtextdomain`, `ngettext`, `dngettext`, `dcngettext`,
  `bind_textdomain_codeset` — stub copied verbatim from
  `ext/gettext/gettext.stub.php` to `stubs/ext_gettext_gettext.stub.php`.
- PHP-side behavior reproduced from `ext/gettext/gettext.c`: the 1024-byte
  domain / 4096-byte msgid limits, the empty-domain and `textdomain('0')`
  ValueErrors, the `LC_ALL` rejection in `dcgettext`/`dcngettext`, the
  `realpath`/`getcwd` handling in `bindtextdomain` (with `""`/`"0"` meaning the
  cwd), and `| false` from the bind functions when libintl returns NULL.
- `bindtextdomain`'s two `Z_PARAM_PATH_STR` arguments reject NUL bytes through
  `zpp_path_arg` (GH-17400).
- Registration: `builtins/mod.rs`, `extension_loaded`, `get_loaded_extensions`,
  `get_extension_funcs`, `phpversion`, and `ReflectionExtension::getVersion`.

Measured with `scripts/phpt.py` on `/Users/eagle/Sourcecode/php-src/ext/gettext/tests`:
0 passed / 19 failed before, 18 passed / 1 failed after. The remaining failure is
`gettext_phpinfo.phpt`, which needs the unimplemented `phpinfo()` (TODO.md item 9).

Differential cases: `tests/cases/gettext/{errors,catalog_lookup,extension}.php`,
with the php-src MO catalogs copied under `tests/cases/gettext/locale/`.
