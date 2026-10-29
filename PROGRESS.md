# intl progress

Baseline (master, no ext/intl): **444 failed** of 510 in
`/Users/eagle/Sourcecode/php-src/ext/intl` (1 passed, 50 skipped, 20 stale).

## Done

- ICU 78 linkage (`icu4c@78`, the build the reference PHP links) plus
  `PHPRS_ICU_SYMSUFFIX` from `uvernum.h`, so every `icu!` declaration binds the
  `_78`-suffixed symbol.
- All 19 intl stub files vendored (preprocessed for ICU 78); all 22 classes and
  187 procedural functions load from stubs, with class/global constants
  regenerated from the reference binary.
- Error model (`intl_error_reset`/`_set`/`_set_custom_msg`/`_get_message`,
  `intl.error_level`, `intl.use_exceptions`) and the four `intl_*error*`
  functions.
- INI: `intl.default_locale`, `intl.error_level`, `intl.use_exceptions`.
- `Locale`, `UConverter` (without the subclass callback protocol),
  `Collator`, `Normalizer`, `grapheme_*`, `idn_to_*`, `IntlChar`,
  `NumberFormatter`, `IntlDateFormatter`, `IntlTimeZone`, `Spoofchecker`,
  `IntlListFormatter`.

## Remaining

Classes: `IntlCalendar`, `IntlGregorianCalendar`, `MessageFormatter`,
`Transliterator`, `ResourceBundle`, `IntlBreakIterator`,
`IntlRuleBasedBreakIterator`, `IntlCodePointBreakIterator`,
`IntlPartsIterator`, `IntlIterator`, `IntlDatePatternGenerator`.
Plus `UConverter`'s subclass callback protocol (`toUCallback`/
`fromUCallback` are never invoked: `ucnv_setToUCallBack` needs a C
trampoline).
