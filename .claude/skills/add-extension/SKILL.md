---
name: add-extension
description: Port a new php-src extension (iconv, curl, intl, gd, ...) into php-rs — vendor stubs, register functions/classes/constants/INI, implement against the php-src C source, and add differential tests. Use when asked to add or finish an ext/* port.
---

# Adding a php-src extension to php-rs

Read `CLAUDE.md` (architecture, generated tables) and `AGENTS.md` (workflow, traps)
first; this is the port checklist on top of those.

Precedents: **iconv** (`crates/php-engine/src/builtins/iconv.rs`, `iconv_translit.rs` —
a small ext reusing another ext's codec layer) and **mbstring** (`mbstring.rs`,
`mb_tables.rs`, `mbregex.rs`). Actual order (`git log --oneline | head -80`): stubs
landed with the VM rewrite (`241dec5`); mbstring grew codec-by-codec, then INI
(`cae01b4`), then `mb_output_handler` (`211462e`); the table *generator* came last
(`ec76e39`) after hand-copied tables — do it the other way round. iconv was one
1427-line commit (`99eee83`) plus two fixes (`84d02a1`, `aa600e5`).

**Before anything:** `git log --oneline -1` must equal `git log --oneline -1 master`.

## 1. Vendor the stubs

```bash
cp /path/to/php-src/ext/<ext>/<ext>.stub.php crates/php-engine/stubs/ext_<ext>_<ext>.stub.php
```

`crates/php-engine/build.rs` does not preprocess C: it scans for
`function`/`class`/`interface`/`enum` declarations and emits `FUNC_STUBS` and
`CLASS_STUBS` (plus `NOT_SERIALIZABLE`/`STRICT_PROPERTIES` from docblocks) into
`$OUT_DIR/stubs_gen.rs`, read by `crates/php-engine/src/builtins/stubs.rs`. Copy the
file **verbatim** — `#ifdef` lines are `#` comments to the PHP lexer, and every
vendored stub is byte-identical to php-src today. Stubs load lazily on first call, so
exercise them all; silence below = done.

```bash
cargo build --release
printf '<?php foreach (get_defined_functions()["internal"] as $n) function_exists($n);\n' > /tmp/all_stubs.php
PHPRS_DEBUG=1 ./target/release/php-rs --run /tmp/all_stubs.php 2>&1 | grep -v '^[0-9]*$'
```

`PHPRS_DEBUG` prints `stub parse error for X` / `stub compile error for X`
(`stubs.rs:42`, `classes.rs:103/119`); it never fails the run. Today the only expected
residual line is `stub parse error for clone`. If a new stub uses syntax the parser
rejects, fix the parser or trim that one declaration — never invent a hand-written
signature table. (`clone` takes the variadic no-stub path as a result, so `clone()` on
zero args returns `NULL` instead of raising `ArgumentCountError`.)

## 2. Register the module

`crates/php-engine/src/builtins/mod.rs` is the single wiring point: `pub mod <ext>;`,
add `myext::FUNCS` to the `tables` slice in `register(vm)`, and add `myext::register(vm)`
at its tail for constants or MINIT work (`curl::register`, `mbregex::register`). C
globals (`MBSTRG(...)`) become fields on `ExtState` in that file, named after the C
macro. Extension classes are `BuiltinClass` values in `REGISTRY`
(`crates/php-engine/src/builtins/classes.rs`); unbound methods raise
`Error: <name>() is not implemented in php-rs` (`classes.rs:64`).

```rust
use super::{arg, has_arg};
use crate::func::BuiltinFn;                  // fn(&mut Vm, &mut [Zval]) -> Zval, func.rs:104
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

pub const FUNCS: &[(&str, BuiltinFn)] = &[("my_func", my_func)];
```

Names are lowercase, exactly as PHP sees them (`iconv_mime_decode`, `mb_strlen`).
`arg(args, i)` / `has_arg(args, i)` are `mod.rs:241/247`. If the stub's declared type
differs from what ZPP accepts, add an arm to `zpp_arg_override` (`mod.rs:200`) rather
than hand-parsing.

## 3. Constants

Stub constants are **not** auto-defined. Scalars/strings go in
`crates/php-engine/src/builtins/constants.rs` `register()` (`ICONV_IMPL` :320,
`MB_CASE_UPPER` :165); big generated sets follow `curl_consts.rs`, iterated at
`curl.rs:1327`. `@cvalue NAME = UNKNOWN` class constants stay unresolved unless listed
in `BUILTIN_CONST_VALUES` (`classes.rs:72`) — otherwise `Error: Undefined constant
"UNKNOWN"` (e.g. `SplFileObject::DROP_NEW_LINE`); fix the generator, not with a second
table. `extension_loaded()`, `get_loaded_extensions()` and `phpversion($ext)` are
hardcoded lists in `errfuncs.rs:1175/1192/1056` — add the name or
`extension_loaded("mbstring")` stays `false`.

## 4. Implement against the php-src C, not the manual

The manual and the C disagree on edge cases; the C is what the reference binary does.
Quote the C function in a `//` comment at non-obvious branches (`php_iconv_show_error`,
`zend_ini_parse_quantity`).

```rust
vm.warn(format!("{}(): Cannot open converter", vm.current_function_name()));
vm.notice(..); vm.deprecated(..);        // crates/php-engine/src/vm/errors.rs:104
vm.value_error(..); vm.arg_type_error(2, "must be of type string, int given");
vm.throw_error("TypeError", "..");
```

`vm.current_function_name()` is what Zend's `php_error_docref` prefixes, so shared
helpers report the right function.

## 5. INI directives

Two places only: `ini_default()` (`errfuncs.rs:223`) for the default and a match arm in
`ini_set_impl()` (`errfuncs.rs:670`) implementing the C `OnUpdate*` handler. Startup-only
work goes in `startup_ini()` (:562) or `startup_ini_finish()` (:614), called from
`crates/php-cli/src/main.rs:61-63`; `ini_set()` reuses the same `ini_set_impl` with
`startup=false`.

- `PHP_INI_ALL` → arm runs for both.
- `PHP_INI_SYSTEM`/`PERDIR` → arm must start `if !startup { return Zval::Bool(false); }`
  (`zend.max_allowed_stack_size`, `max_memory_limit`).
- Deprecated directives raise `E_DEPRECATED` at `ACTIVATE|RUNTIME` only — see
  `ini_deprecated()` and `ext/iconv/iconv.c:169-213`.

Done: `-d ext.dir=v` and `ini_set()` agree with the reference for valid, invalid and
unknown values, including return values.

## 6. Generate tables, don't type them

For anything machine-extractable from php-src (codec maps, case mappings, entity
names), write a generator under `scripts/` following `scripts/gen_mbstring_tables.php`;
`CLAUDE.md` "Generated tables" is the contract. Done = regeneration is byte-identical:

```bash
php scripts/gen_mbstring_tables.php /path/to/php-src crates/php-engine/src/builtins/mb_tables.rs
git diff --stat crates/php-engine/src/builtins/mb_tables.rs   # must be empty
cargo fmt --all --check
```

Never hand-edit the output; the rule applies to any new generated table.

## 7. Differential tests

One focused case per behaviour, no expected-output files:
`tests/cases/<ext>/<behaviour>.php`, with `// requires: <ext>` as the first line after
`<?php` (space-separated if several) so `tests/run.sh` skips it when `php -m` lacks it.

php-src's own suite is the real target, but `scripts/diff_phpt.py` **skips every test
with an `--EXTENSIONS--` section** (nearly all), so run a shadow copy:

```bash
rm -rf /tmp/<ext>_phpt && cp -R /path/to/php-src/ext/<ext>/tests /tmp/<ext>_phpt
find /tmp/<ext>_phpt -name '*.phpt' -exec perl -0777 -i -pe \
  's/^--EXTENSIONS--\n(?:[^\n]*\n)*?(?=^--[A-Z_]+--$)//mg' {} +
REF_PHP=/opt/homebrew/bin/php python3 -I scripts/diff_phpt.py -j 8 /tmp/<ext>_phpt
REF_PHP=/opt/homebrew/bin/php python3 -I scripts/diff_phpt.py -v -o /tmp/fails.txt /tmp/<ext>_phpt
```

`cp -R` brings the `data/`, `constants/`, `*.inc` fixtures the tests include. Baselines
on this tree: iconv **62 pass / 11 fail / 3 skip**, mbstring **399 / 14 / 9**; compare
before/after with the same harness only. Stale-test check:
`bash scripts/check_expect.sh /tmp/<ext>_phpt/foo.phpt` (MISMATCH = stale test, not our
bug). Per-test timeout is 10 s (`diff_phpt.py:37`). `iso8859_encodings.phpt` is the known
slow one (~2.5 s here; `AGENTS.md` records ~25 s on other trees) — run its `--FILE--`
body under `timeout 60` before believing a failure. `gh23106.phpt` returns uninitialized
memory and is always skipped.

## 8. Verification bar before reporting

```bash
cargo build --release
cargo test                                   # 32 passed today
cargo fmt --all --check
REF_PHP=/opt/homebrew/bin/php tests/run.sh   # 180 passed, 0 failed, 0 skipped — must not drop
```

Then the extension's PHPT shadow run before/after, plus one by-hand `php -n` probe of an
edge case the suites miss (`AGENTS.md`: every merged branch this session had one
suite-invisible behaviour that manual probing caught).

## Engine gaps a port will hit — do not rediscover these

- **No stream-filter subsystem.** `stream_filter_append()` is undefined, failing iconv's
  `iconv_stream_filter*.phpt`; `php://filter` is a `shortcut:` in `streams.rs:658`.
- **`memory_limit` accounting is a model, not exact.** `crates/php-engine/src/mem.rs`
  charges bin-sized allocations at half their request (`SMALL_SCALE`) to approximate
  Zend's packed zvals/hashtables. Units are close, bytes are not: `range(1, 50000)` + a
  1 KB string reports 2,605,064 here vs 1,545,624 in the reference, so any test printing
  `memory_get_usage()` diverges.
- **`popen`/`pclose` are implemented** (`builtins/exec.rs:976`) and the stream read/write
  failure notices landed (`346946a`); `mb_send_mail*.phpt` fail on `mail()`'s shell path.
- **Locale-dependent behaviour is not modelled.** `setlocale()` reports the right string
  via libc, but `ctype_*` is ASCII-only and `strtoupper()` is `to_ascii_uppercase()` —
  under `de_DE.UTF-8`, `ctype_alpha("\xC4")` is `false` here, `true` in the reference;
  `localeconv()` is not implemented. Do not build extension behaviour on locale.
- **Charset-name tables differ.** PHP-level iconv names are libiconv's, not mbstring's:
  different spellings (`EUC_JP` vs `EUC-JP`, `UCS2` vs `UCS-2`) and a smaller converter
  set. `iconv.rs:104` (`iconv_rejects`) and `:188` (`lookup_iconv`) make that decision
  explicit; a byte-oriented port must decide which name table it matches and say so.
- **Two live INI bugs**, worth filing rather than copying:
  `ini_set("mbstring.encoding_translation", ...)` succeeds here but returns `false` in
  the reference (`PHP_INI_SYSTEM|PERDIR`, `mbstring.c:941`; the arm at `errfuncs.rs:812`
  has no `startup` guard), and `ini_set("iconv.internal_encoding", ...)` emits no
  `E_DEPRECATED` (`iconv.c:169`; no `iconv.*` arm in `ini_set_impl`).
