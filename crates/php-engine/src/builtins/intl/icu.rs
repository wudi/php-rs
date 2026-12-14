//! FFI declarations for the ICU the reference PHP links
//! (`/opt/homebrew/opt/icu4c@79`).
//!
//! ICU renames every entry point with the major-version suffix (`ucnv_open_79`),
//! so each declaration goes through the `icu!`/`icu_v!` macros, which build
//! `link_name` from `PHPRS_ICU_SYMSUFFIX` (emitted by build.rs from
//! `uvernum.h`). Only the functions `ext/intl` calls are declared.

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use std::os::raw::{c_char, c_double, c_int, c_void};

/// `UChar` (UTF-16 code unit), `UChar32`, `UBool`, `UErrorCode` (`utypes.h`).
pub type UChar = u16;
pub type UChar32 = i32;
pub type UBool = i8;
pub type UErrorCode = c_int;

/// Opaque ICU handles, named after their C typedefs.
macro_rules! opaque {
    ($($t:ident),* $(,)?) => { $( #[repr(C)] pub struct $t { _p: [u8; 0] } )* };
}
opaque!(
    UConverter,
    UCollator,
    UNumberFormat,
    UDateFormat,
    UCalendar,
    UDateFormatSymbols,
    UMessageFormat,
    UTransliterator,
    UResourceBundle,
    USpoofChecker,
    USpoofCheckResult,
    UBreakIterator,
    UTimeZoneFormat,
    UListFormatter,
    UDateIntervalFormat,
    UDateTimePatternGenerator,
    UNormalizer2,
    UIDNA,
    UEnumeration,
    UStringSearch,
    USet,
    UText,
    UFieldPosition,
);

/// The `U_*` codes the ported code compares against.
pub const U_ZERO_ERROR: UErrorCode = 0;
pub const U_ILLEGAL_ARGUMENT_ERROR: UErrorCode = 1;
pub const U_INVALID_FORMAT_ERROR: UErrorCode = 3;
pub const U_FILE_ACCESS_ERROR: UErrorCode = 4;
/// `U_PARSE_ERROR` (utypes.h:554)
pub const U_PARSE_ERROR: UErrorCode = 9;
/// `U_INVALID_CHAR_FOUND` (utypes.h:555)
pub const U_INVALID_CHAR_FOUND: UErrorCode = 10;
/// `U_PATTERN_SYNTAX_ERROR` (utypes.h:653; the formatting range starts at 0x10100)
pub const U_PATTERN_SYNTAX_ERROR: UErrorCode = 0x10107;
/// `U_ARGUMENT_TYPE_MISMATCH` (utypes.h:658), the last formatting-range code
pub const U_ARGUMENT_TYPE_MISMATCH: UErrorCode = 0x1010C;
pub const U_BUFFER_OVERFLOW_ERROR: UErrorCode = 15;
pub const U_INVALID_STATE_ERROR: UErrorCode = 27;
pub const U_INTERNAL_PROGRAM_ERROR: UErrorCode = 5;
pub const U_UNSUPPORTED_ERROR: UErrorCode = 16;
pub const U_STRING_NOT_TERMINATED_WARNING: UErrorCode = -124;
/// `U_USING_FALLBACK_WARNING` / `U_USING_DEFAULT_WARNING` (utypes.h): the two
/// codes ResourceBundle treats as failures when `$fallback` is false.
pub const U_USING_FALLBACK_WARNING: UErrorCode = -128;
pub const U_USING_DEFAULT_WARNING: UErrorCode = -127;
pub const U_AMBIGUOUS_ALIAS_WARNING: UErrorCode = -122;

#[inline]
pub fn u_failure(code: UErrorCode) -> bool {
    code > U_ZERO_ERROR
}

#[inline]
pub fn u_success(code: UErrorCode) -> bool {
    code <= U_ZERO_ERROR
}

/// A C string view of a byte slice, stopping at the first NUL (`ZSTR_VAL`).
pub fn cstr_bytes(b: &[u8]) -> &[u8] {
    match b.iter().position(|&c| c == 0) {
        Some(p) => &b[..p],
        None => b,
    }
}

/// A NUL-terminated copy of a byte slice, stopping at the first NUL.
pub fn cstring(b: &[u8]) -> std::ffi::CString {
    std::ffi::CString::new(cstr_bytes(b)).unwrap_or_default()
}

/// `u_errorName`.
pub fn error_name(code: UErrorCode) -> &'static str {
    let p = unsafe { u_errorName(code) };
    if p.is_null() {
        return "U_UNKNOWN";
    }
    // ICU's error names are static ASCII literals
    unsafe { std::ffi::CStr::from_ptr(p) }
        .to_str()
        .unwrap_or("U_UNKNOWN")
}

/// A declaration with a return type.
macro_rules! icu {
    ($n:ident($($p:ident : $t:ty),* $(,)?) -> $r:ty) => {
        #[link_name = concat!(stringify!($n), env!("PHPRS_ICU_SYMSUFFIX"))]
        pub fn $n($($p: $t),*) -> $r;
    };
}

/// A declaration returning `void`.
macro_rules! icu_v {
    ($n:ident($($p:ident : $t:ty),* $(,)?)) => {
        #[link_name = concat!(stringify!($n), env!("PHPRS_ICU_SYMSUFFIX"))]
        pub fn $n($($p: $t),*);
    };
}

// Keep the compact C ABI declaration table stable across rustfmt versions.
#[rustfmt::skip]
unsafe extern "C" {
    // ---- uchar (uchar.h) ----
    icu!(u_errorName(code: UErrorCode) -> *const c_char);
    icu!(u_strlen(s: *const UChar) -> i32);
    icu!(u_countChar32(s: *const UChar, length: i32) -> i32);
    icu!(u_strFromUTF8(dest: *mut UChar, destCapacity: i32, pDestLength: *mut i32, src: *const c_char, srcLength: i32, pErrorCode: *mut UErrorCode) -> *mut UChar);
    icu!(u_strToUTF8(dest: *mut c_char, destCapacity: i32, pDestLength: *mut i32, src: *const UChar, srcLength: i32, pErrorCode: *mut UErrorCode) -> *mut c_char);
    icu!(u_strFromUTF8WithSub(dest: *mut UChar, destCapacity: i32, pDestLength: *mut i32, src: *const c_char, srcLength: i32, subchar: UChar32, pNumSubstitutions: *mut i32, pErrorCode: *mut UErrorCode) -> *mut UChar);
    icu!(u_strToUTF8WithSub(dest: *mut c_char, destCapacity: i32, pDestLength: *mut i32, src: *const UChar, srcLength: i32, subchar: UChar32, pNumSubstitutions: *mut i32, pErrorCode: *mut UErrorCode) -> *mut c_char);
    icu!(u_strCompare(s1: *const UChar, length1: i32, s2: *const UChar, length2: i32, codepointOrder: UBool) -> i32);
    icu!(u_strchr(s: *const UChar, c: UChar) -> *mut UChar);
    icu!(u_strToLower(dest: *mut UChar, destCapacity: i32, src: *const UChar, srcLength: i32, locale: *const c_char, pErrorCode: *mut UErrorCode) -> i32);
    icu!(u_strToUpper(dest: *mut UChar, destCapacity: i32, src: *const UChar, srcLength: i32, locale: *const c_char, pErrorCode: *mut UErrorCode) -> i32);
    icu!(u_strFoldCase(dest: *mut UChar, destCapacity: i32, src: *const UChar, srcLength: i32, options: u32, pErrorCode: *mut UErrorCode) -> i32);
    icu!(u_foldCase(c: UChar32, options: u32) -> UChar32);
    icu!(u_tolower(c: UChar32) -> UChar32);
    icu!(u_toupper(c: UChar32) -> UChar32);
    icu!(u_totitle(c: UChar32) -> UChar32);
    icu!(u_digit(ch: UChar32, radix: i8) -> c_int);
    icu!(u_forDigit(digit: i32, radix: i8) -> UChar32);
    icu!(u_charDigitValue(c: UChar32) -> c_int);
    icu!(u_charDirection(c: UChar32) -> c_int);
    icu!(u_charType(c: UChar32) -> i8);
    icu!(u_charMirror(c: UChar32) -> UChar32);
    icu!(u_getBidiPairedBracket(c: UChar32) -> UChar32);
    icu_v!(u_charAge(c: UChar32, versionArray: *mut u8));
    icu!(u_charName(code: UChar32, nameChoice: c_int, buffer: *mut c_char, bufferLength: i32, pErrorCode: *mut UErrorCode) -> i32);
    icu!(u_charFromName(nameChoice: c_int, name: *const c_char, pErrorCode: *mut UErrorCode) -> UChar32);
    icu!(u_getIntPropertyValue(c: UChar32, which: c_int) -> i32);
    icu!(u_getIntPropertyMinValue(which: c_int) -> i32);
    icu!(u_getIntPropertyMaxValue(which: c_int) -> i32);
    icu!(u_getNumericValue(c: UChar32) -> c_double);
    icu!(u_hasBinaryProperty(c: UChar32, which: c_int) -> UBool);
    icu!(u_getPropertyEnum(alias: *const c_char) -> c_int);
    icu!(u_getPropertyName(property: c_int, nameChoice: c_int) -> *const c_char);
    icu!(u_getPropertyValueEnum(property: c_int, alias: *const c_char) -> c_int);
    icu!(u_getPropertyValueName(property: c_int, value: c_int, nameChoice: c_int) -> *const c_char);
    icu_v!(u_getVersion(versionInfo: *mut u8));
    icu_v!(ulocdata_getCLDRVersion(versionInfo: *mut u8, status: *mut UErrorCode));
    icu_v!(u_getUnicodeVersion(versionInfo: *mut u8));
    icu!(u_getFC_NFKC_Closure(c: UChar32, dest: *mut UChar, destCapacity: i32, pErrorCode: *mut UErrorCode) -> i32);
    icu!(u_isalnum(c: UChar32) -> UBool);
    icu!(u_isalpha(c: UChar32) -> UBool);
    icu!(u_isbase(c: UChar32) -> UBool);
    icu!(u_isblank(c: UChar32) -> UBool);
    icu!(u_iscntrl(c: UChar32) -> UBool);
    icu!(u_isdefined(c: UChar32) -> UBool);
    icu!(u_isdigit(c: UChar32) -> UBool);
    icu!(u_isgraph(c: UChar32) -> UBool);
    icu!(u_isIDIgnorable(c: UChar32) -> UBool);
    icu!(u_isIDPart(c: UChar32) -> UBool);
    icu!(u_isIDStart(c: UChar32) -> UBool);
    icu!(u_isISOControl(c: UChar32) -> UBool);
    icu!(u_isJavaIDPart(c: UChar32) -> UBool);
    icu!(u_isJavaIDStart(c: UChar32) -> UBool);
    icu!(u_isJavaSpaceChar(c: UChar32) -> UBool);
    icu!(u_islower(c: UChar32) -> UBool);
    icu!(u_isMirrored(c: UChar32) -> UBool);
    icu!(u_isprint(c: UChar32) -> UBool);
    icu!(u_ispunct(c: UChar32) -> UBool);
    icu!(u_isspace(c: UChar32) -> UBool);
    icu!(u_istitle(c: UChar32) -> UBool);
    icu!(u_isUAlphabetic(c: UChar32) -> UBool);
    icu!(u_isULowercase(c: UChar32) -> UBool);
    icu!(u_isupper(c: UChar32) -> UBool);
    icu!(u_isUWhiteSpace(c: UChar32) -> UBool);
    icu!(u_isUUppercase(c: UChar32) -> UBool);
    icu!(u_isWhitespace(c: UChar32) -> UBool);
    icu!(u_isxdigit(c: UChar32) -> UBool);

    // ---- UEnumeration (uenum.h) ----
    icu_v!(uenum_close(en: *mut UEnumeration));
    icu!(uenum_count(en: *mut UEnumeration, status: *mut UErrorCode) -> i32);
    icu!(uenum_next(en: *mut UEnumeration, pLength: *mut i32, status: *mut UErrorCode) -> *const c_char);
    icu!(uenum_unext(en: *mut UEnumeration, pLength: *mut i32, status: *mut UErrorCode) -> *const UChar);
    icu_v!(uenum_reset(en: *mut UEnumeration, status: *mut UErrorCode));

    // ---- uloc (uloc.h) ----
    icu!(uloc_getDefault() -> *const c_char);
    icu_v!(uloc_setDefault(localeID: *const c_char, status: *mut UErrorCode));
    icu!(uloc_getLanguage(localeID: *const c_char, language: *mut c_char, capacity: i32, err: *mut UErrorCode) -> i32);
    icu!(uloc_getScript(localeID: *const c_char, script: *mut c_char, capacity: i32, err: *mut UErrorCode) -> i32);
    icu!(uloc_getCountry(localeID: *const c_char, country: *mut c_char, capacity: i32, err: *mut UErrorCode) -> i32);
    icu!(uloc_getVariant(localeID: *const c_char, variant: *mut c_char, capacity: i32, err: *mut UErrorCode) -> i32);
    icu!(uloc_getName(localeID: *const c_char, name: *mut c_char, capacity: i32, err: *mut UErrorCode) -> i32);
    icu!(uloc_getISO3Language(localeID: *const c_char) -> *const c_char);
    icu!(uloc_canonicalize(localeID: *const c_char, name: *mut c_char, capacity: i32, err: *mut UErrorCode) -> i32);
    icu!(uloc_getDisplayLanguage(locale: *const c_char, displayLocale: *const c_char, language: *mut UChar, capacity: i32, status: *mut UErrorCode) -> i32);
    icu!(uloc_getDisplayScript(locale: *const c_char, displayLocale: *const c_char, script: *mut UChar, capacity: i32, status: *mut UErrorCode) -> i32);
    icu!(uloc_getDisplayCountry(locale: *const c_char, displayLocale: *const c_char, country: *mut UChar, capacity: i32, status: *mut UErrorCode) -> i32);
    icu!(uloc_getDisplayVariant(locale: *const c_char, displayLocale: *const c_char, variant: *mut UChar, capacity: i32, status: *mut UErrorCode) -> i32);
    icu!(uloc_getDisplayName(localeID: *const c_char, inLocaleID: *const c_char, result: *mut UChar, maxResultSize: i32, err: *mut UErrorCode) -> i32);
    icu!(uloc_openKeywords(localeID: *const c_char, status: *mut UErrorCode) -> *mut UEnumeration);
    icu!(uloc_getKeywordValue(localeID: *const c_char, keywordName: *const c_char, buffer: *mut c_char, bufferCapacity: i32, status: *mut UErrorCode) -> i32);
    icu!(uloc_addLikelySubtags(localeID: *const c_char, maximizedLocaleID: *mut c_char, capacity: i32, err: *mut UErrorCode) -> i32);
    icu!(uloc_minimizeSubtags(localeID: *const c_char, minimizedLocaleID: *mut c_char, capacity: i32, err: *mut UErrorCode) -> i32);
    icu!(uloc_acceptLanguageFromHTTP(result: *mut c_char, resultAvailable: i32, outResult: *mut c_int, httpAcceptLanguage: *const c_char, availableLocales: *mut UEnumeration, status: *mut UErrorCode) -> i32);
    icu!(uloc_isRightToLeft(locale: *const c_char) -> UBool);
    icu!(uloc_forLanguageTag(langtag: *const c_char, localeID: *mut c_char, localeIDCapacity: i32, parsedLength: *mut i32, err: *mut UErrorCode) -> i32);
    icu!(uloc_toLanguageTag(localeID: *const c_char, langtag: *mut c_char, langtagCapacity: i32, strict: UBool, err: *mut UErrorCode) -> i32);

    // ---- ures (ures.h) ----
    icu!(ures_open(packageName: *const c_char, locale: *const c_char, status: *mut UErrorCode) -> *mut UResourceBundle);
    icu_v!(ures_close(resourceBundle: *mut UResourceBundle));
    icu!(ures_openAvailableLocales(packageName: *const c_char, status: *mut UErrorCode) -> *mut UEnumeration);

    // ---- ucnv (ucnv.h) ----
    icu!(ucnv_open(converterName: *const c_char, err: *mut UErrorCode) -> *mut UConverter);
    icu_v!(ucnv_close(converter: *mut UConverter));
    icu!(ucnv_clone(cnv: *const UConverter, status: *mut UErrorCode) -> *mut UConverter);
    icu!(ucnv_toUChars(cnv: *mut UConverter, dest: *mut UChar, destCapacity: i32, src: *const c_char, srcLength: i32, pErrorCode: *mut UErrorCode) -> i32);
    icu!(ucnv_fromUChars(cnv: *mut UConverter, dest: *mut c_char, destCapacity: i32, src: *const UChar, srcLength: i32, pErrorCode: *mut UErrorCode) -> i32);
    icu!(ucnv_getName(converter: *const UConverter, err: *mut UErrorCode) -> *const c_char);
    icu!(ucnv_getType(converter: *const UConverter) -> i32);
    icu_v!(ucnv_setSubstChars(converter: *mut UConverter, subChars: *const c_char, len: i8, err: *mut UErrorCode));
    icu_v!(ucnv_getSubstChars(converter: *const UConverter, subChars: *mut c_char, len: *mut i8, err: *mut UErrorCode));
    icu!(ucnv_countAvailable() -> i32);
    icu!(ucnv_getAvailableName(n: i32) -> *const c_char);
    icu!(ucnv_countAliases(alias: *const c_char, pErrorCode: *mut UErrorCode) -> u16);
    icu!(ucnv_getAlias(alias: *const c_char, n: u16, pErrorCode: *mut UErrorCode) -> *const c_char);
    icu!(ucnv_countStandards() -> u16);
    icu!(ucnv_getStandard(n: u16, pErrorCode: *mut UErrorCode) -> *const c_char);
    icu_v!(ucnv_setToUCallBack(converter: *mut UConverter, newAction: usize, newContext: *const c_void, oldAction: *mut usize, oldContext: *mut *const c_void, err: *mut UErrorCode));
    icu_v!(ucnv_setFromUCallBack(converter: *mut UConverter, newAction: usize, newContext: *const c_void, oldAction: *mut usize, oldContext: *mut *const c_void, err: *mut UErrorCode));

    // ---- ucol (ucol.h) ----
    icu!(ucol_open(loc: *const c_char, status: *mut UErrorCode) -> *mut UCollator);
    icu_v!(ucol_close(coll: *mut UCollator));
    icu!(ucol_strcoll(coll: *const UCollator, source: *const UChar, sourceLength: i32, target: *const UChar, targetLength: i32) -> i32);
    icu!(ucol_getSortKey(coll: *const UCollator, source: *const UChar, sourceLength: i32, result: *mut u8, resultLength: i32) -> i32);
    icu!(ucol_getAttribute(coll: *const UCollator, attr: i32, status: *mut UErrorCode) -> i32);
    icu_v!(ucol_setAttribute(coll: *mut UCollator, attr: i32, value: i32, status: *mut UErrorCode));
    icu!(ucol_getStrength(coll: *const UCollator) -> i32);
    icu_v!(ucol_setStrength(coll: *mut UCollator, strength: i32));
    icu!(ucol_getLocaleByType(coll: *const UCollator, type_: i32, status: *mut UErrorCode) -> *const c_char);

    // ---- unorm2 (unorm2.h) ----
    icu!(unorm2_normalize(norm2: *const UNormalizer2, src: *const UChar, length: i32, dest: *mut UChar, capacity: i32, pErrorCode: *mut UErrorCode) -> i32);
    icu!(unorm2_isNormalized(norm2: *const UNormalizer2, s: *const UChar, length: i32, pErrorCode: *mut UErrorCode) -> UBool);
    icu!(unorm2_getRawDecomposition(norm2: *const UNormalizer2, c: UChar32, dest: *mut UChar, capacity: i32, pErrorCode: *mut UErrorCode) -> i32);
    icu!(unorm2_getNFCInstance(pErrorCode: *mut UErrorCode) -> *const UNormalizer2);
    icu!(unorm2_getNFDInstance(pErrorCode: *mut UErrorCode) -> *const UNormalizer2);
    icu!(unorm2_getNFKCInstance(pErrorCode: *mut UErrorCode) -> *const UNormalizer2);
    icu!(unorm2_getNFKDInstance(pErrorCode: *mut UErrorCode) -> *const UNormalizer2);
    icu!(unorm2_getNFKCCasefoldInstance(pErrorCode: *mut UErrorCode) -> *const UNormalizer2);

    // ---- ubrk (ubrk.h) ----
    icu!(ubrk_open(type_: i32, locale: *const c_char, text: *const UChar, textLength: i32, status: *mut UErrorCode) -> *mut UBreakIterator);
    icu!(ubrk_openRules(rules: *const UChar, rulesLength: i32, text: *const UChar, textLength: i32, parseErr: *mut c_void, status: *mut UErrorCode) -> *mut UBreakIterator);
    icu_v!(ubrk_close(bi: *mut UBreakIterator));
    icu!(ubrk_first(bi: *mut UBreakIterator) -> i32);
    icu!(ubrk_last(bi: *mut UBreakIterator) -> i32);
    icu!(ubrk_next(bi: *mut UBreakIterator) -> i32);
    icu!(ubrk_previous(bi: *mut UBreakIterator) -> i32);
    icu!(ubrk_current(bi: *const UBreakIterator) -> i32);
    icu!(ubrk_following(bi: *mut UBreakIterator, offset: i32) -> i32);
    icu!(ubrk_preceding(bi: *mut UBreakIterator, offset: i32) -> i32);
    icu!(ubrk_isBoundary(bi: *mut UBreakIterator, offset: i32) -> UBool);
    icu_v!(ubrk_setText(bi: *mut UBreakIterator, text: *const UChar, textLength: i32, status: *mut UErrorCode));
    icu!(ubrk_getRuleStatus(bi: *mut UBreakIterator) -> i32);
    icu!(ubrk_getLocaleByType(bi: *const UBreakIterator, type_: i32, status: *mut UErrorCode) -> *const c_char);
    icu!(ubrk_getRuleStatusVec(bi: *mut UBreakIterator, fillInVec: *mut i32, capacity: i32, status: *mut UErrorCode) -> i32);
    icu!(ubrk_getBinaryRules(bi: *mut UBreakIterator, binaryRules: *mut u8, rulesCapacity: i32, status: *mut UErrorCode) -> i32);
    icu!(ubrk_openBinaryRules(binaryRules: *const u8, rulesLength: i32, text: *const UChar, textLength: i32, status: *mut UErrorCode) -> *mut UBreakIterator);

    // ---- uidna (uidna.h) ----
    icu!(uidna_openUTS46(options: u32, pErrorCode: *mut UErrorCode) -> *mut UIDNA);
    icu_v!(uidna_close(idna: *mut UIDNA));
    icu!(uidna_nameToASCII_UTF8(idna: *const UIDNA, name: *const c_char, length: i32, dest: *mut c_char, capacity: i32, pInfo: *mut c_void, pErrorCode: *mut UErrorCode) -> i32);
    icu!(uidna_nameToUnicodeUTF8(idna: *const UIDNA, name: *const c_char, length: i32, dest: *mut c_char, capacity: i32, pInfo: *mut c_void, pErrorCode: *mut UErrorCode) -> i32);

    // ---- ubrk extras / utext / usearch ----
    icu!(ubrk_clone(bi: *const UBreakIterator, status: *mut UErrorCode) -> *mut UBreakIterator);
    icu_v!(ubrk_setUText(bi: *mut UBreakIterator, text: *mut UText, status: *mut UErrorCode));
    icu!(utext_openUTF8(ut: *mut UText, s: *const c_char, length: i64, status: *mut UErrorCode) -> *mut UText);
    icu_v!(utext_close(ut: *mut UText));
    icu!(usearch_open(pattern: *const UChar, patternlength: i32, text: *const UChar, textlength: i32, locale: *const c_char, breakiter: *mut UBreakIterator, status: *mut UErrorCode) -> *mut UStringSearch);
    icu!(usearch_openFromCollator(pattern: *const UChar, patternlength: i32, text: *const UChar, textlength: i32, collator: *const UCollator, breakiter: *mut UBreakIterator, status: *mut UErrorCode) -> *mut UStringSearch);
    icu_v!(usearch_close(searchiter: *mut UStringSearch));
    icu_v!(usearch_setOffset(strsrch: *mut UStringSearch, position: i32, status: *mut UErrorCode));
    icu!(usearch_next(strsrch: *mut UStringSearch, status: *mut UErrorCode) -> i32);
    icu!(usearch_last(strsrch: *mut UStringSearch, status: *mut UErrorCode) -> i32);
    icu!(usearch_getCollator(strsrch: *const UStringSearch) -> *mut UCollator);
    icu_v!(usearch_reset(strsrch: *mut UStringSearch));

    // ---- remaining uchar entry points ----
    icu!(u_getCombiningClass(c: UChar32) -> u8);
    icu!(ublock_getCode(c: UChar32) -> i32);
    icu_v!(u_enumCharTypes(enumRange: usize, context: *const c_void));
    icu_v!(u_enumCharNames(start: UChar32, limit: UChar32, f: usize, context: *mut c_void, nameChoice: i32, pErrorCode: *mut UErrorCode));

    // ---- unum (unum.h) ----
    icu!(unum_open(style: i32, pattern: *const UChar, patternLength: i32, locale: *const c_char, parseErr: *mut c_void, status: *mut UErrorCode) -> *mut UNumberFormat);
    icu_v!(unum_close(fmt: *mut UNumberFormat));
    icu!(unum_clone(fmt: *const UNumberFormat, status: *mut UErrorCode) -> *mut UNumberFormat);
    icu!(unum_format(fmt: *const UNumberFormat, number: i32, result: *mut UChar, resultLength: i32, pos: *mut UFieldPosition, status: *mut UErrorCode) -> i32);
    icu!(unum_formatInt64(fmt: *const UNumberFormat, number: i64, result: *mut UChar, resultLength: i32, pos: *mut UFieldPosition, status: *mut UErrorCode) -> i32);
    icu!(unum_formatDouble(fmt: *const UNumberFormat, number: f64, result: *mut UChar, resultLength: i32, pos: *mut UFieldPosition, status: *mut UErrorCode) -> i32);
    icu!(unum_formatDoubleCurrency(fmt: *const UNumberFormat, number: f64, currency: *mut UChar, result: *mut UChar, resultLength: i32, pos: *mut UFieldPosition, status: *mut UErrorCode) -> i32);
    icu!(unum_parse(fmt: *const UNumberFormat, text: *const UChar, textLength: i32, parsePos: *mut i32, status: *mut UErrorCode) -> i32);
    icu!(unum_parseInt64(fmt: *const UNumberFormat, text: *const UChar, textLength: i32, parsePos: *mut i32, status: *mut UErrorCode) -> i64);
    icu!(unum_parseDouble(fmt: *const UNumberFormat, text: *const UChar, textLength: i32, parsePos: *mut i32, status: *mut UErrorCode) -> f64);
    icu!(unum_parseDoubleCurrency(fmt: *const UNumberFormat, text: *const UChar, textLength: i32, parsePos: *mut i32, currency: *mut UChar, status: *mut UErrorCode) -> f64);
    icu!(unum_getAttribute(fmt: *const UNumberFormat, attr: i32) -> i32);
    icu_v!(unum_setAttribute(fmt: *mut UNumberFormat, attr: i32, newValue: i32));
    icu!(unum_getDoubleAttribute(fmt: *const UNumberFormat, attr: i32) -> f64);
    icu_v!(unum_setDoubleAttribute(fmt: *mut UNumberFormat, attr: i32, newValue: f64));
    icu!(unum_getTextAttribute(fmt: *const UNumberFormat, tag: i32, result: *mut UChar, resultLength: i32, status: *mut UErrorCode) -> i32);
    icu_v!(unum_setTextAttribute(fmt: *mut UNumberFormat, tag: i32, newValue: *const UChar, newValueLength: i32, status: *mut UErrorCode));
    icu!(unum_toPattern(fmt: *const UNumberFormat, isPatternLocalized: UBool, result: *mut UChar, resultLength: i32, status: *mut UErrorCode) -> i32);
    icu_v!(unum_applyPattern(format: *mut UNumberFormat, localized: UBool, pattern: *const UChar, patternLength: i32, parseError: *mut c_void, status: *mut UErrorCode));
    icu!(unum_getSymbol(fmt: *const UNumberFormat, symbol: i32, buffer: *mut UChar, size: i32, status: *mut UErrorCode) -> i32);
    icu_v!(unum_setSymbol(fmt: *mut UNumberFormat, symbol: i32, value: *const UChar, length: i32, status: *mut UErrorCode));
    icu!(unum_getLocaleByType(fmt: *const UNumberFormat, type_: i32, status: *mut UErrorCode) -> *const c_char);

    // ---- udat (udat.h) ----
    icu!(udat_open(timeStyle: i32, dateStyle: i32, locale: *const c_char, tzID: *const UChar, tzIDLength: i32, pattern: *const UChar, patternLength: i32, status: *mut UErrorCode) -> *mut UDateFormat);
    icu_v!(udat_close(format: *mut UDateFormat));
    icu!(udat_clone(fmt: *const UDateFormat, status: *mut UErrorCode) -> *mut UDateFormat);
    icu!(udat_format(format: *const UDateFormat, dateToFormat: f64, result: *mut UChar, resultLength: i32, position: *mut UFieldPosition, status: *mut UErrorCode) -> i32);
    icu!(udat_parse(format: *const UDateFormat, text: *const UChar, textLength: i32, parsePos: *mut i32, status: *mut UErrorCode) -> f64);
    icu_v!(udat_parseCalendar(format: *const UDateFormat, calendar: *mut UCalendar, text: *const UChar, textLength: i32, parsePos: *mut i32, status: *mut UErrorCode));
    icu!(udat_isLenient(fmt: *const UDateFormat) -> UBool);
    icu_v!(udat_setLenient(fmt: *mut UDateFormat, isLenient: UBool));
    icu!(udat_getCalendar(fmt: *const UDateFormat) -> *const UCalendar);
    icu_v!(udat_setCalendar(fmt: *mut UDateFormat, calendarToSet: *const UCalendar));
    icu!(udat_getLocaleByType(fmt: *const UDateFormat, type_: i32, status: *mut UErrorCode) -> *const c_char);
    icu!(udat_toPattern(fmt: *const UDateFormat, localized: UBool, result: *mut UChar, resultLength: i32, status: *mut UErrorCode) -> i32);
    icu_v!(udat_applyPattern(format: *mut UDateFormat, localized: UBool, pattern: *const UChar, patternLength: i32));

    // ---- udatpg (udatpg.h) ----
    icu!(udatpg_open(locale: *const c_char, status: *mut UErrorCode) -> *mut UDateTimePatternGenerator);
    icu_v!(udatpg_close(dtpg: *mut UDateTimePatternGenerator));
    icu!(udatpg_clone(dtpg: *const UDateTimePatternGenerator, status: *mut UErrorCode) -> *mut UDateTimePatternGenerator);
    icu!(udatpg_getBestPattern(dtpg: *mut UDateTimePatternGenerator, skeleton: *const UChar, length: i32, bestPattern: *mut UChar, capacity: i32, status: *mut UErrorCode) -> i32);
    icu!(udatpg_getSkeleton(dtpg: *mut UDateTimePatternGenerator, pattern: *const UChar, length: i32, skeleton: *mut UChar, capacity: i32, status: *mut UErrorCode) -> i32);

    // ---- ucal (ucal.h) ----
    icu!(ucal_clone(cal: *const UCalendar, status: *mut UErrorCode) -> *mut UCalendar);
    icu_v!(ucal_close(cal: *mut UCalendar));
    icu!(ucal_getMillis(cal: *const UCalendar, status: *mut UErrorCode) -> f64);
    icu_v!(ucal_setDateTime(cal: *mut UCalendar, year: i32, month: i32, date: i32, hour: i32, minute: i32, second: i32, status: *mut UErrorCode));
    icu!(ucal_get(cal: *const UCalendar, field: i32, status: *mut UErrorCode) -> i32);
    icu!(ucal_inDaylightTime(cal: *const UCalendar, status: *mut UErrorCode) -> UBool);
    icu!(ucal_getTimeZoneID(cal: *const UCalendar, result: *mut UChar, resultLength: i32, status: *mut UErrorCode) -> i32);
    icu!(ucal_getDefaultTimeZone(result: *mut UChar, resultCapacity: i32, ec: *mut UErrorCode) -> i32);

    // ---- ucal extended (calendar + timezone) ----
    icu!(ucal_open(zoneID: *const UChar, len: i32, locale: *const c_char, type_: i32, status: *mut UErrorCode) -> *mut UCalendar);
    icu_v!(ucal_setTimeZone(cal: *mut UCalendar, zoneID: *const UChar, len: i32, status: *mut UErrorCode));
    icu!(ucal_getLimit(cal: *const UCalendar, field: i32, type_: i32, status: *mut UErrorCode) -> i32);
    icu!(ucal_getAttribute(cal: *const UCalendar, attr: i32) -> i32);
    icu_v!(ucal_setAttribute(cal: *mut UCalendar, attr: i32, newValue: i32));
    icu!(ucal_getLocaleByType(cal: *const UCalendar, type_: i32, status: *mut UErrorCode) -> *const c_char);
    icu!(ucal_getType(cal: *const UCalendar, status: *mut UErrorCode) -> *const c_char);
    icu!(ucal_getNow() -> f64);
    icu!(ucal_isSet(cal: *const UCalendar, field: i32) -> UBool);
    icu_v!(ucal_set(cal: *mut UCalendar, field: i32, value: i32));
    icu_v!(ucal_add(cal: *mut UCalendar, field: i32, amount: i32, status: *mut UErrorCode));
    icu_v!(ucal_roll(cal: *mut UCalendar, field: i32, amount: i32, status: *mut UErrorCode));
    icu_v!(ucal_clear(cal: *mut UCalendar));
    icu!(ucal_getDayOfWeekType(cal: *const UCalendar, dayOfWeek: i32, status: *mut UErrorCode) -> i32);
    icu!(ucal_getWeekendTransition(cal: *const UCalendar, dayOfWeek: i32, status: *mut UErrorCode) -> i32);
    icu_v!(ucal_setMillis(cal: *mut UCalendar, dateTime: f64, status: *mut UErrorCode));
    icu!(ucal_getDSTSavings(zoneID: *const UChar, ec: *mut UErrorCode) -> i32);
    icu!(ucal_getTZDataVersion(status: *mut UErrorCode) -> *const c_char);
    icu!(ucal_getCanonicalTimeZoneID(id: *const UChar, len: i32, result: *mut UChar, resultCapacity: i32, isSystemID: *mut UBool, status: *mut UErrorCode) -> i32);
    icu!(ucal_getWindowsTimeZoneID(id: *const UChar, len: i32, winid: *mut UChar, winidCapacity: i32, status: *mut UErrorCode) -> i32);
    icu!(ucal_getTimeZoneIDForWindowsID(winid: *const UChar, len: i32, region: *const c_char, id: *mut UChar, idCapacity: i32, status: *mut UErrorCode) -> i32);
    icu!(ucal_getTimeZoneDisplayName(cal: *const UCalendar, type_: i32, locale: *const c_char, result: *mut UChar, resultLength: i32, status: *mut UErrorCode) -> i32);
    icu_v!(ucal_getTimeZoneOffsetFromLocal(cal: *const UCalendar, nonExistingTimeOpt: i32, duplicatedTimeOpt: i32, rawOffset: *mut i32, dstOffset: *mut i32, status: *mut UErrorCode));
    icu!(ucal_openTimeZoneIDEnumeration(zoneType: i32, region: *const c_char, rawOffset: *const i32, ec: *mut UErrorCode) -> *mut UEnumeration);
    icu!(ucal_openTimeZones(ec: *mut UErrorCode) -> *mut UEnumeration);
    icu!(ucal_openCountryTimeZones(country: *const c_char, ec: *mut UErrorCode) -> *mut UEnumeration);
    icu!(ucal_getTimeZoneTransitionDate(cal: *const UCalendar, type_: i32, transition: *mut f64, status: *mut UErrorCode) -> UBool);
    icu_v!(ucal_clearField(cal: *mut UCalendar, field: i32));
    icu!(ucal_getFieldDifference(cal: *mut UCalendar, target: f64, field: i32, status: *mut UErrorCode) -> i32);
    icu!(ucal_equivalentTo(cal1: *const UCalendar, cal2: *const UCalendar) -> UBool);
    icu!(ucal_isWeekend(cal: *const UCalendar, date: f64, status: *mut UErrorCode) -> UBool);
    icu!(ucal_getGregorianChange(cal: *const UCalendar, status: *mut UErrorCode) -> f64);
    icu_v!(ucal_setGregorianChange(cal: *mut UCalendar, date: f64, status: *mut UErrorCode));
    icu!(ucal_getAvailable(localeIndex: i32) -> *const c_char);
    icu!(ucal_countAvailable() -> i32);
    icu!(ucal_getKeywordValuesForLocale(key: *const c_char, locale: *const c_char, commonlyUsed: UBool, status: *mut UErrorCode) -> *mut UEnumeration);

    // ---- uspoof (uspoof.h) + uset ----
    icu!(uspoof_open(status: *mut UErrorCode) -> *mut USpoofChecker);
    icu_v!(uspoof_close(sc: *mut USpoofChecker));
    icu!(uspoof_clone(sc: *const USpoofChecker, status: *mut UErrorCode) -> *mut USpoofChecker);
    icu!(uspoof_check2UTF8(sc: *const USpoofChecker, id: *const c_char, length: i32, checkResult: *mut USpoofCheckResult, status: *mut UErrorCode) -> i32);
    icu!(uspoof_areConfusableUTF8(sc: *const USpoofChecker, id1: *const c_char, length1: i32, id2: *const c_char, length2: i32, status: *mut UErrorCode) -> i32);
    icu_v!(uspoof_setChecks(sc: *mut USpoofChecker, checks: i32, status: *mut UErrorCode));
    icu_v!(uspoof_setAllowedLocales(sc: *mut USpoofChecker, localesList: *const c_char, status: *mut UErrorCode));
    icu_v!(uspoof_setAllowedChars(sc: *mut USpoofChecker, chars: *const USet, status: *mut UErrorCode));
    icu_v!(uspoof_setRestrictionLevel(sc: *mut USpoofChecker, level: i32));
    icu!(uspoof_openCheckResult(status: *mut UErrorCode) -> *mut USpoofCheckResult);
    icu_v!(uspoof_closeCheckResult(checkResult: *mut USpoofCheckResult));
    icu!(uspoof_getCheckResultChecks(checkResult: *const USpoofCheckResult, status: *mut UErrorCode) -> i32);
    icu!(uspoof_getChecks(sc: *const USpoofChecker, status: *mut UErrorCode) -> i32);
    icu!(uset_openEmpty() -> *mut USet);
    icu_v!(uset_close(set: *mut USet));
    icu_v!(uset_applyPattern(set: *mut USet, pattern: *const UChar, length: i32, options: u32, status: *mut UErrorCode));
    icu_v!(uset_compact(set: *mut USet));

    // ---- ulistfmt (ulistfmt.h) ----
    icu!(ulistfmt_open(locale: *const c_char, status: *mut UErrorCode) -> *mut UListFormatter);
    icu!(ulistfmt_openForType(locale: *const c_char, type_: i32, width: i32, status: *mut UErrorCode) -> *mut UListFormatter);
    icu_v!(ulistfmt_close(listfmt: *mut UListFormatter));
    icu!(ulistfmt_format(listfmt: *const UListFormatter, strings: *const *const UChar, stringLengths: *const i32, stringCount: i32, result: *mut UChar, resultCapacity: i32, status: *mut UErrorCode) -> i32);
    icu!(ulistfmt_formatStringsToResult(listfmt: *const UListFormatter, strings: *const *const UChar, stringLengths: *const i32, stringCount: i32, uresult: *mut c_void, status: *mut UErrorCode) -> i32);

    // ---- utrans (utrans.h) ----
    icu!(utrans_openU(id: *const UChar, idLength: i32, dir: i32, rules: *const UChar, rulesLength: i32, parseError: *mut UParseError, status: *mut UErrorCode) -> *mut UTransliterator);
    icu_v!(utrans_close(trans: *mut UTransliterator));
    icu!(utrans_transUChars(trans: *const UTransliterator, text: *mut UChar, textLength: *mut i32, textCapacity: i32, start: i32, limit: *mut i32, status: *mut UErrorCode) -> i32);
    icu!(utrans_openInverse(trans: *const UTransliterator, status: *mut UErrorCode) -> *mut UTransliterator);
    icu!(utrans_getUnicodeID(trans: *const UTransliterator, resultLength: *mut i32) -> *const UChar);
    icu!(utrans_openIDs(status: *mut UErrorCode) -> *mut UEnumeration);
    icu!(utrans_clone(trans: *const UTransliterator, status: *mut UErrorCode) -> *mut UTransliterator);

    // ---- ures extended (resource bundles) ----
    icu!(ures_openDirect(packageName: *const c_char, locale: *const c_char, status: *mut UErrorCode) -> *mut UResourceBundle);
    icu!(ures_openU(packageName: *const UChar, localeID: *const c_char, status: *mut UErrorCode) -> *mut UResourceBundle);
    icu!(ures_getByKey(resB: *const UResourceBundle, key: *const c_char, fillIn: *mut UResourceBundle, status: *mut UErrorCode) -> *mut UResourceBundle);
    icu!(ures_getByIndex(resB: *const UResourceBundle, indexR: i32, fillIn: *mut UResourceBundle, status: *mut UErrorCode) -> *mut UResourceBundle);
    icu!(ures_getString(resB: *const UResourceBundle, len: *mut i32, status: *mut UErrorCode) -> *const UChar);
    icu!(ures_getUTF8String(resB: *const UResourceBundle, dest: *mut c_char, pLength: *mut i32, forceCopy: UBool, status: *mut UErrorCode) -> i32);
    icu!(ures_getInt(resB: *const UResourceBundle, status: *mut UErrorCode) -> i32);
    icu!(ures_getUInt(resB: *const UResourceBundle, status: *mut UErrorCode) -> u32);
    icu!(ures_getIntVector(resB: *const UResourceBundle, len: *mut i32, status: *mut UErrorCode) -> *const i32);
    icu!(ures_getBinary(resB: *const UResourceBundle, len: *mut i32, status: *mut UErrorCode) -> *const u8);
    icu!(ures_getSize(resB: *const UResourceBundle) -> i32);
    icu!(ures_getType(resB: *const UResourceBundle) -> i32);
    icu!(ures_getKey(resB: *const UResourceBundle) -> *const c_char);
    icu!(ures_getLocaleByType(resB: *const UResourceBundle, type_: i32, status: *mut UErrorCode) -> *const c_char);

    // ---- umsg (umsg.h) ----
    icu!(umsg_open(pattern: *const UChar, patternLength: i32, locale: *const c_char, parseError: *mut UParseError, status: *mut UErrorCode) -> *mut UMessageFormat);
    icu_v!(umsg_close(fmt: *mut UMessageFormat));
    icu!(umsg_clone(fmt: *const UMessageFormat, status: *mut UErrorCode) -> *mut UMessageFormat);
    icu!(umsg_format(ap: *const c_void, fmt: *const UMessageFormat, result: *mut UChar, resultLength: i32, status: *mut UErrorCode) -> i32);
    icu!(umsg_vformat(fmt: *const UMessageFormat, arguments: *const c_void, argumentNames: *const *const c_char, argumentCount: i32, result: *mut UChar, resultLength: i32, status: *mut UErrorCode) -> i32);
    icu_v!(umsg_applyPattern(fmt: *mut UMessageFormat, pattern: *const UChar, patternLength: i32, parseError: *mut UParseError, status: *mut UErrorCode));
    icu!(umsg_toPattern(fmt: *const UMessageFormat, result: *mut UChar, resultLength: i32, status: *mut UErrorCode) -> i32);
    icu!(umsg_getLocale(fmt: *const UMessageFormat) -> *const c_char);
}

// `shim/intl_shim.cpp`: the C++-only TimeZone entry points, called through
// our own C trampolines (their symbols carry no ICU version suffix).
// Keep the compact C ABI declaration table stable across rustfmt versions.
#[rustfmt::skip]
unsafe extern "C" {
    pub fn phprs_calendar_keywords(key: *const c_char, locale: *const c_char,
        common: i8, status: *mut UErrorCode) -> *mut UEnumeration;
    pub fn phprs_tz_region(
        id: *const UChar,
        len: i32,
        out: *mut c_char,
        cap: i32,
        status: *mut UErrorCode,
    ) -> i32;
    pub fn phprs_tz_count_equivalent_ids(id: *const UChar, len: i32) -> i32;
    pub fn phprs_tz_equivalent_id(
        id: *const UChar,
        len: i32,
        index: i32,
        out: *mut UChar,
        cap: i32,
    ) -> i32;
    pub fn phprs_tz_open(id: *const UChar, len: i32, kind: i32) -> *mut c_void;
    pub fn phprs_tz_close(zone: *mut c_void);
    pub fn phprs_tz_clone(zone: *const c_void) -> *mut c_void;
    pub fn phprs_tz_id(zone: *const c_void, out: *mut UChar, cap: i32) -> i32;
    pub fn phprs_tz_offset(zone: *const c_void, date: f64, local: i32, raw: *mut i32,
        dst: *mut i32, status: *mut UErrorCode);
    pub fn phprs_tz_raw_offset(zone: *const c_void) -> i32;
    pub fn phprs_tz_dst_savings(zone: *const c_void) -> i32;
    pub fn phprs_tz_display_name(
        zone: *const c_void,
        daylight: i32,
        type_: i32,
        locale: *const c_char,
        out: *mut UChar,
        cap: i32,
    ) -> i32;
    pub fn phprs_tz_use_daylight_time(zone: *const c_void) -> i32;
    pub fn phprs_tz_has_same_rules(a: *const c_void, b: *const c_void) -> i32;
    pub fn phprs_tz_equals(a: *const c_void, b: *const c_void) -> i32;
    pub fn phprs_udat_set_time_zone(fmt: *mut UDateFormat, id: *const UChar, len: i32);
    pub fn phprs_tz_iana_id(
        id: *const UChar,
        len: i32,
        out: *mut UChar,
        cap: i32,
        status: *mut UErrorCode,
    ) -> i32;
    // ---- RuleBasedBreakIterator (shim/intl_shim.cpp) ----
    pub fn phprs_rbbi_get_rules(bi: *const UBreakIterator, out: *mut UChar, cap: i32) -> i32;
    pub fn phprs_locale_is_bogus(locale: *const c_char) -> i32;
    pub fn phprs_biter_get_locale(
        bi: *const UBreakIterator,
        kind: i32,
        out: *mut c_char,
        cap: i32,
        status: *mut UErrorCode,
    ) -> i32;
    // ---- MessageFormatter (shim/intl_shim.cpp) ----
    pub fn phprs_msgfmt_types(
        mf: *mut c_void,
        errbuf: *mut c_char,
        errcap: i32,
        status: *mut UErrorCode,
    ) -> *mut c_void;
    pub fn phprs_msgfmt_type_index(types: *mut c_void, index: i32) -> i32;
    pub fn phprs_msgfmt_type_name(types: *mut c_void, name: *const UChar, len: i32) -> i32;
    pub fn phprs_msgfmt_types_free(types: *mut c_void);
    pub fn phprs_msgfmt_set_timezone(
        mf: *mut c_void,
        id: *const UChar,
        len: i32,
        status: *mut UErrorCode,
    );
    pub fn phprs_msgfmt_format(
        mf: *mut c_void,
        args: *const super::msgformat::MsgArg,
        n: i32,
        out: *mut UChar,
        cap: i32,
        status: *mut UErrorCode,
    ) -> i32;
    pub fn phprs_msgfmt_parse(
        mf: *mut c_void,
        src: *const UChar,
        len: i32,
        count: *mut i32,
        status: *mut UErrorCode,
    ) -> *mut c_void;
    pub fn phprs_msgfmt_val_kind(handle: *mut c_void, i: i32) -> i32;
    pub fn phprs_msgfmt_val_double(handle: *mut c_void, i: i32) -> f64;
    pub fn phprs_msgfmt_val_i64(handle: *mut c_void, i: i32) -> i64;
    pub fn phprs_msgfmt_val_str(handle: *mut c_void, i: i32, out: *mut UChar, cap: i32) -> i32;
    pub fn phprs_msgfmt_parse_free(handle: *mut c_void);
}

/// `UParseError` (parseerr.h): line, offset and two 16-UChar contexts.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct UParseError {
    pub line: i32,
    pub offset: i32,
    pub pre_context: [UChar; 16],
    pub post_context: [UChar; 16],
}
