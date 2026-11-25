//! ext/intl/uchar: the `IntlChar` class (uchar.cpp). Every method is a thin
//! wrapper over an ICU `u_*` accessor; the shared part is
//! `parse_code_point_param`, which accepts an int or a one-code-point UTF-8
//! string and returns a string result when the caller gave a string.

use super::icu::{self, U_ZERO_ERROR};
use crate::args::Arguments as CallArgs;
use crate::array::ZArray;
use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::{BuiltinClass, arg, has_arg};

/// `UCHAR_MIN_VALUE` / `UCHAR_MAX_VALUE`.
const CP_MIN: i64 = 0;
const CP_MAX: i64 = 0x10FFFF;

/// `parse_code_point_param`: the code point, plus whether the caller passed a
/// string (some methods then answer with a UTF-8 string instead of an int).
fn parse_cp(vm: &mut Vm, a: &CallArgs) -> Option<(i64, bool)> {
    let v = arg(a, 0);
    let (cp, from_string) = match v {
        Zval::Str(s) => {
            let b = s.as_bytes();
            let it = std::str::from_utf8(b).ok();
            let first = it.and_then(|s| s.chars().next());
            match first {
                Some(c) if c.len_utf8() == b.len() => (c as i64, true),
                Some(_) => {
                    super::error_set(
                        vm,
                        super::U_ILLEGAL_ARGUMENT_ERROR,
                        "Passing a UTF-8 character for codepoint requires a string which is exactly one UTF-8 codepoint long.",
                    );
                    return None;
                }
                None => {
                    super::error_set(
                        vm,
                        super::U_ILLEGAL_ARGUMENT_ERROR,
                        "Passing a UTF-8 character for codepoint requires a string which is exactly one UTF-8 codepoint long.",
                    );
                    return None;
                }
            }
        }
        other => (to_long(&other), false),
    };
    if !(CP_MIN..=CP_MAX).contains(&cp) {
        super::error_set(
            vm,
            super::U_ILLEGAL_ARGUMENT_ERROR,
            "Codepoint out of range",
        );
        return None;
    }
    Some((cp, from_string))
}

fn utf8_of_cp(cp: i64) -> Vec<u8> {
    let c = char::from_u32(cp as u32).unwrap_or('\u{fffd}');
    let mut buf = [0u8; 4];
    c.encode_utf8(&mut buf).as_bytes().to_vec()
}

/// The shared body of `IC_CHAR_METHOD_CHAR` (charMirror/tolower/…): a string
/// in gives a string out.
fn char_method(vm: &mut Vm, a: &CallArgs, f: impl Fn(i32) -> i32) -> Zval {
    super::error_reset(vm);
    let Some((cp, from_string)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    let r = f(cp as i32);
    if from_string {
        Zval::Str(ZStr::new(utf8_of_cp(r as i64)))
    } else {
        Zval::Long(r as i64)
    }
}

macro_rules! bool_method {
    ($name:ident, $f:ident) => {
        fn $name(vm: &mut Vm, a: &mut CallArgs) -> Zval {
            super::error_reset(vm);
            let Some((cp, _)) = parse_cp(vm, a) else {
                return Zval::Null;
            };
            Zval::Bool(unsafe { icu::$f(cp as i32) } != 0)
        }
    };
}

bool_method!(is_alphabetic, u_isUAlphabetic);
bool_method!(is_lowercase, u_isULowercase);
bool_method!(is_uppercase, u_isUUppercase);
bool_method!(is_white_space, u_isUWhiteSpace);
bool_method!(is_lower, u_islower);
bool_method!(is_upper, u_isupper);
bool_method!(is_title, u_istitle);
bool_method!(is_digit, u_isdigit);
bool_method!(is_alpha, u_isalpha);
bool_method!(is_alnum, u_isalnum);
bool_method!(is_xdigit, u_isxdigit);
bool_method!(is_punct, u_ispunct);
bool_method!(is_graph, u_isgraph);
bool_method!(is_blank, u_isblank);
bool_method!(is_defined, u_isdefined);
bool_method!(is_space, u_isspace);
bool_method!(is_java_space_char, u_isJavaSpaceChar);
bool_method!(is_whitespace, u_isWhitespace);
bool_method!(is_cntrl, u_iscntrl);
bool_method!(is_iso_control, u_isISOControl);
bool_method!(is_print, u_isprint);
bool_method!(is_base, u_isbase);
bool_method!(is_mirrored, u_isMirrored);
bool_method!(is_id_start, u_isIDStart);
bool_method!(is_id_part, u_isIDPart);
bool_method!(is_id_ignorable, u_isIDIgnorable);
bool_method!(is_java_id_start, u_isJavaIDStart);
bool_method!(is_java_id_part, u_isJavaIDPart);

fn chr(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    Zval::Str(ZStr::new(utf8_of_cp(cp)))
}

fn ord(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(cp)
}

fn has_binary_property(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    let prop = to_long(&arg(a, 1));
    Zval::Bool(unsafe { icu::u_hasBinaryProperty(cp as i32, prop as i32) } != 0)
}

fn get_int_property_value(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    let prop = to_long(&arg(a, 1));
    Zval::Long(unsafe { icu::u_getIntPropertyValue(cp as i32, prop as i32) } as i64)
}

fn get_int_property_min_value(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    Zval::Long(unsafe { icu::u_getIntPropertyMinValue(to_long(&arg(a, 0)) as i32) } as i64)
}

fn get_int_property_max_value(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    Zval::Long(unsafe { icu::u_getIntPropertyMaxValue(to_long(&arg(a, 0)) as i32) } as i64)
}

fn get_numeric_value(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    Zval::Double(unsafe { icu::u_getNumericValue(cp as i32) })
}

fn get_block_code(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { icu::ublock_getCode(cp as i32) } as i64)
}

fn get_combining_class(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { icu::u_getCombiningClass(cp as i32) } as i64)
}

fn char_direction(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { icu::u_charDirection(cp as i32) } as i64)
}

fn char_type(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { icu::u_charType(cp as i32) } as i64)
}

fn char_digit_value(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { icu::u_charDigitValue(cp as i32) } as i64)
}

fn char_mirror(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    char_method(vm, a, |c| unsafe { icu::u_charMirror(c) })
}
fn to_lower(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    char_method(vm, a, |c| unsafe { icu::u_tolower(c) })
}
fn to_upper(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    char_method(vm, a, |c| unsafe { icu::u_toupper(c) })
}
fn to_title(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    char_method(vm, a, |c| unsafe { icu::u_totitle(c) })
}
fn get_bidi_paired_bracket(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    char_method(vm, a, |c| unsafe { icu::u_getBidiPairedBracket(c) })
}

fn fold_case(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some((cp, from_string)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    let options = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        0
    };
    let r = unsafe { icu::u_foldCase(cp as i32, options as u32) };
    if from_string {
        Zval::Str(ZStr::new(utf8_of_cp(r as i64)))
    } else {
        Zval::Long(r as i64)
    }
}

fn digit(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    let radix = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        10
    };
    let r = unsafe { icu::u_digit(cp as i32, radix as i8) };
    if r < 0 {
        super::error_set(vm, super::U_ILLEGAL_ARGUMENT_ERROR, "Invalid digit");
        return Zval::Bool(false);
    }
    Zval::Long(r as i64)
}

fn for_digit(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let d = to_long(&arg(a, 0));
    let radix = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        10
    };
    Zval::Long(unsafe { icu::u_forDigit(d as i32, radix as i8) } as i64)
}

fn char_age(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    let mut version = [0u8; 4];
    unsafe { icu::u_charAge(cp as i32, version.as_mut_ptr()) };
    // U_MAX_VERSION_LENGTH
    Zval::arr(
        version
            .iter()
            .map(|&v| Zval::Long(v as i64))
            .collect::<ZArray>(),
    )
}

fn get_unicode_version(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let mut version = [0u8; 4];
    unsafe { icu::u_getUnicodeVersion(version.as_mut_ptr()) };
    Zval::arr(
        version
            .iter()
            .map(|&v| Zval::Long(v as i64))
            .collect::<ZArray>(),
    )
}

fn char_name(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    let choice = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        0
    };
    let mut err: i32 = U_ZERO_ERROR;
    let len =
        unsafe { icu::u_charName(cp as i32, choice as i32, std::ptr::null_mut(), 0, &mut err) };
    let mut buf = vec![0u8; len.max(0) as usize + 1];
    err = U_ZERO_ERROR;
    let n = unsafe {
        icu::u_charName(
            cp as i32,
            choice as i32,
            buf.as_mut_ptr() as *mut _,
            buf.len() as i32,
            &mut err,
        )
    };
    if icu::u_failure(err) {
        super::error_set(vm, err, "Failure getting character name");
        return Zval::Null;
    }
    buf.truncate(n.max(0) as usize);
    Zval::Str(ZStr::new(buf))
}

fn char_from_name(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let name = vm.zval_to_bytes_silent(&arg(a, 0));
    let choice = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        0
    };
    let c = icu::cstring(&name);
    let mut err: i32 = U_ZERO_ERROR;
    let r = unsafe { icu::u_charFromName(choice as i32, c.as_ptr(), &mut err) };
    if icu::u_failure(err) {
        super::set_error_code(vm, err);
        return Zval::Null;
    }
    Zval::Long(r as i64)
}

fn get_property_name(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let prop = to_long(&arg(a, 0));
    let choice = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        1
    };
    let p = unsafe { icu::u_getPropertyName(prop as i32, choice as i32) };
    if p.is_null() {
        super::error_set(
            vm,
            super::U_ILLEGAL_ARGUMENT_ERROR,
            "Failed to get property name",
        );
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::new(
        unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec(),
    ))
}

fn get_property_enum(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let alias = vm.zval_to_bytes_silent(&arg(a, 0));
    let c = icu::cstring(&alias);
    Zval::Long(unsafe { icu::u_getPropertyEnum(c.as_ptr()) } as i64)
}

fn get_property_value_name(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let prop = to_long(&arg(a, 0));
    let value = to_long(&arg(a, 1));
    let choice = if has_arg(a, 2) {
        to_long(&arg(a, 2))
    } else {
        1
    };
    let p = unsafe { icu::u_getPropertyValueName(prop as i32, value as i32, choice as i32) };
    if p.is_null() {
        super::error_set(
            vm,
            super::U_ILLEGAL_ARGUMENT_ERROR,
            "Failed to get property name",
        );
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::new(
        unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec(),
    ))
}

fn get_property_value_enum(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let prop = to_long(&arg(a, 0));
    let name = vm.zval_to_bytes_silent(&arg(a, 1));
    let c = icu::cstring(&name);
    Zval::Long(unsafe { icu::u_getPropertyValueEnum(prop as i32, c.as_ptr()) } as i64)
}

fn get_fc_nfkc_closure(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    let mut err: i32 = U_ZERO_ERROR;
    let len = unsafe { icu::u_getFC_NFKC_Closure(cp as i32, std::ptr::null_mut(), 0, &mut err) };
    if len == 0 {
        return Zval::Str(ZStr::empty());
    }
    let mut buf = vec![0u16; len as usize + 1];
    err = U_ZERO_ERROR;
    let n = unsafe { icu::u_getFC_NFKC_Closure(cp as i32, buf.as_mut_ptr(), len, &mut err) };
    if icu::u_failure(err) {
        super::error_set(vm, err, "Failed getting closure");
        return Zval::Bool(false);
    }
    match super::grapheme::utf8_of(&buf[..n.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => {
            super::set_custom_msg(vm, "Failed converting output to UTF8");
            Zval::Bool(false)
        }
    }
}

/// `enumCharTypes`: the callback sees `(start, limit, type)` per contiguous
/// range. ICU's own walk is reproduced here rather than through the C
/// callback, which would need an FFI trampoline.
fn enum_char_types(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let cb = arg(a, 0);
    // Z_PARAM_FUNC resolves the callable once, before the walk starts; doing
    // it per range would repeat its deprecation warnings thousands of times
    let fi = vm.caller_frame_idx();
    let Some(call) = vm.callable_to_call(fi, &cb, false) else {
        return Zval::Null;
    };
    let mut start = 0i32;
    while start <= CP_MAX as i32 {
        let ty = unsafe { icu::u_charType(start) } as i32;
        let mut end = start + 1;
        while end <= CP_MAX as i32 && unsafe { icu::u_charType(end) } as i32 == ty {
            end += 1;
        }
        // ICU reports (start, limit, type) with limit exclusive
        let r = vm.invoke_call(
            call.clone(),
            vec![
                Zval::Long(start as i64),
                Zval::Long(end as i64),
                Zval::Long(ty as i64),
            ],
        );
        if r.is_none() {
            super::error_set(
                vm,
                super::U_INTERNAL_PROGRAM_ERROR,
                "enumCharTypes callback failed",
            );
            return Zval::Null;
        }
        if vm.exception.is_some() {
            return Zval::Null;
        }
        start = end;
    }
    Zval::Null
}

/// `enumCharNames`: `u_charName` over the range, calling back per character
/// that has a name.
fn enum_char_names(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some((start, _)) = parse_cp(vm, &CallArgs::from([arg(a, 0)])) else {
        return Zval::Bool(false);
    };
    let Some((limit, _)) = parse_cp(vm, &CallArgs::from([arg(a, 1)])) else {
        return Zval::Bool(false);
    };
    let cb = arg(a, 2);
    let choice = if has_arg(a, 3) {
        to_long(&arg(a, 3))
    } else {
        0
    };
    if choice >= 4 {
        super::set_error_code(vm, super::U_ILLEGAL_ARGUMENT_ERROR);
        return Zval::Bool(false);
    }
    let mut cp = start;
    while cp < limit {
        let mut err: i32 = U_ZERO_ERROR;
        let mut buf = vec![0u8; 0];
        let len =
            unsafe { icu::u_charName(cp as i32, choice as i32, std::ptr::null_mut(), 0, &mut err) };
        if len > 0 {
            buf.resize(len as usize + 1, 0);
            err = U_ZERO_ERROR;
            let n = unsafe {
                icu::u_charName(
                    cp as i32,
                    choice as i32,
                    buf.as_mut_ptr() as *mut _,
                    buf.len() as i32,
                    &mut err,
                )
            };
            if icu::u_failure(err) {
                super::error_set(vm, err, "");
                return Zval::Bool(false);
            }
            buf.truncate(n.max(0) as usize);
            let r = vm.call_value(
                &cb,
                vec![
                    Zval::Long(cp as i64),
                    Zval::Long(choice as i64),
                    Zval::Str(ZStr::new(buf)),
                ],
            );
            if r.is_none() {
                super::error_set(
                    vm,
                    super::U_INTERNAL_PROGRAM_ERROR,
                    "enumCharNames callback failed",
                );
                return Zval::Bool(false);
            }
            if vm.exception.is_some() {
                return Zval::Null;
            }
        }
        cp += 1;
    }
    Zval::Bool(true)
}

pub static METHODS: &[(&str, BuiltinFn)] = &[
    ("chr", chr),
    ("ord", ord),
    ("hasbinaryproperty", has_binary_property),
    ("getintpropertyvalue", get_int_property_value),
    ("getintpropertyminvalue", get_int_property_min_value),
    ("getintpropertymaxvalue", get_int_property_max_value),
    ("getnumericvalue", get_numeric_value),
    ("enumchartypes", enum_char_types),
    ("getblockcode", get_block_code),
    ("charname", char_name),
    ("charfromname", char_from_name),
    ("enumcharnames", enum_char_names),
    ("getpropertyname", get_property_name),
    ("getpropertyenum", get_property_enum),
    ("getpropertyvaluename", get_property_value_name),
    ("getpropertyvalueenum", get_property_value_enum),
    ("foldcase", fold_case),
    ("digit", digit),
    ("fordigit", for_digit),
    ("charage", char_age),
    ("getunicodeversion", get_unicode_version),
    ("getfc_nfkc_closure", get_fc_nfkc_closure),
    ("isualphabetic", is_alphabetic),
    ("isulowercase", is_lowercase),
    ("isuuppercase", is_uppercase),
    ("isuwhitespace", is_white_space),
    ("islower", is_lower),
    ("isupper", is_upper),
    ("istitle", is_title),
    ("isdigit", is_digit),
    ("isalpha", is_alpha),
    ("isalnum", is_alnum),
    ("isxdigit", is_xdigit),
    ("ispunct", is_punct),
    ("isgraph", is_graph),
    ("isblank", is_blank),
    ("isdefined", is_defined),
    ("isspace", is_space),
    ("isjavaspacechar", is_java_space_char),
    ("iswhitespace", is_whitespace),
    ("iscntrl", is_cntrl),
    ("isisocontrol", is_iso_control),
    ("isprint", is_print),
    ("isbase", is_base),
    ("ismirrored", is_mirrored),
    ("isidstart", is_id_start),
    ("isidpart", is_id_part),
    ("isidignorable", is_id_ignorable),
    ("isjavaidstart", is_java_id_start),
    ("isjavaidpart", is_java_id_part),
    ("chardirection", char_direction),
    ("chartype", char_type),
    ("getcombiningclass", get_combining_class),
    ("chardigitvalue", char_digit_value),
    ("charmirror", char_mirror),
    ("tolower", to_lower),
    ("toupper", to_upper),
    ("totitle", to_title),
    ("getbidipairedbracket", get_bidi_paired_bracket),
];

pub static INTL_CHAR: BuiltinClass = BuiltinClass {
    name: "intlchar",
    methods: METHODS,
    create: None,
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
