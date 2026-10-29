# intl progress

Baseline (master, no ext/intl): **444 failed** of 510 in
`/Users/eagle/Sourcecode/php-src/ext/intl` (1 passed, 50 skipped, 20 stale).
Current: **220 failed / 227 passed** (50 skipped, 18 stale).

## Done

- ICU 78 linkage (`icu4c@78`, the build the reference PHP links; `icui18n` +
  `icuuc` now appear in `otool -L`, `scripts/check_linkage.sh` still OK) plus
  `PHPRS_ICU_SYMSUFFIX` from `uvernum.h`, so every `icu!` declaration binds the
  `_78`-suffixed symbol via `link_name`.
- All 19 intl stub files vendored (preprocessed for ICU 78; see below); all 22
  classes and 187 procedural functions load from stubs, with class/global
  constants regenerated from the reference binary.
- Error model (`intl_error_reset`/`_set`/`_set_custom_msg`/`_get_message`,
  `intl.error_level`, `intl.use_exceptions`) and the four `intl_*error*`
  functions.
- INI: `intl.default_locale`, `intl.error_level`, `intl.use_exceptions`;
  `extension_loaded`/`get_loaded_extensions`/`phpversion`/`get_extension_funcs`
  know `intl`.
- `Locale`, `UConverter` (except the subclass callback protocol), `Collator`,
  `Normalizer`, `grapheme_*`, `idn_to_*`, `IntlChar`, `NumberFormatter`,
  `IntlDateFormatter`, `IntlTimeZone`, `Spoofchecker`, `IntlListFormatter`,
  `Transliterator`.

## Stub preprocessing

`ext/intl`'s stubs use `#if U_ICU_VERSION_MAJOR_NUM >= N` / `#else` blocks
whose `#else` branches redeclare constants (IntlListFormatter, Spoofchecker,
uchar, timezone, php_intl, formatter). The engine's stub parser does not run
cpp, so the vendored copies were resolved for ICU 78: every `#if` on the ICU
major version (and `#ifdef U_ICU_DATA_VERSION`) is true in this build, so the
false branches are dropped. Regenerating for a different ICU would need the
same treatment.

## Remaining (220 tests)

| area | failing | notes |
|---|---|---|
| `IntlCalendar` / `IntlGregorianCalendar` | ~105 | not started |
| `IntlTimeZone` | ~44 | many need `TimeZone::getRegion` (no ICU C entry point: the id→country table is CLDR-only) and equivalent-id lists; `equals`/`hasSameRules`/enumeration ordering still differ |
| `MessageFormatter` | ~26 | not started; ICU's C `umsg_format` is variadic and `umsg_vformat` takes a `va_list`, so the Formattable-typed path the C++ code uses needs either an FFI trampoline or a hand-built argument marshaller |
| `IntlBreakIterator` family | ~19 | not started |
| `IntlDateFormatter` | ~13 | needs `IntlCalendar` (calendar/timezone args, `formatObject`) |
| `ResourceBundle` | ~13 | not started |
| `IntlDatePatternGenerator` | 3 | not started |
| `UConverter` callbacks | 2 | `toUCallback`/`fromUCallback` are never invoked: `ucnv_setToUCallBack` takes a C function pointer, which needs a trampoline |
| `IntlIterator` | 1 | needs the iterator class |
| misc (`gh*`, `bug*`) | rest | mostly the classes above |

`IntlIterator` is the protocol `IntlTimeZone::createEnumeration` and
`ResourceBundle` iteration return; the enumeration functions currently answer
with a plain array.
