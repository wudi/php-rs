//! ext/intl/normalizer: `Normalizer::normalize` / `isNormalized` /
//! `getRawDecomposition` (normalizer_normalize.cpp). ICU's `unorm2_*` does the
//! work; the PHP layer chooses the normalizer form and the growth buffer.

use super::icu::{self, U_ZERO_ERROR};
use crate::args::Arguments as CallArgs;
use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::{BuiltinClass, arg, has_arg};

/// `NORMALIZER_FORM_*` (normalizer.h:20).
const FORM_D: i64 = 0x4;
const FORM_KD: i64 = 0x8;
const FORM_C: i64 = 0x10;
const FORM_KC: i64 = 0x20;
const FORM_KC_CF: i64 = 0x30;

/// `intl_get_normalizer`: an unknown form sets `U_ILLEGAL_ARGUMENT_ERROR`.
fn normalizer(form: i64) -> Option<*const icu::UNormalizer2> {
    let mut status: i32 = U_ZERO_ERROR;
    let n = unsafe {
        match form {
            FORM_C => icu::unorm2_getNFCInstance(&mut status),
            FORM_D => icu::unorm2_getNFDInstance(&mut status),
            FORM_KC => icu::unorm2_getNFKCInstance(&mut status),
            FORM_KD => icu::unorm2_getNFKDInstance(&mut status),
            FORM_KC_CF => icu::unorm2_getNFKCCasefoldInstance(&mut status),
            _ => return None,
        }
    };
    if icu::u_failure(status) {
        return None;
    }
    Some(n)
}

fn utf16(b: &[u8]) -> Option<Vec<u16>> {
    let mut status: i32 = U_ZERO_ERROR;
    let mut len = 0i32;
    unsafe {
        icu::u_strFromUTF8(
            std::ptr::null_mut(),
            0,
            &mut len,
            b.as_ptr() as *const _,
            b.len() as i32,
            &mut status,
        );
    }
    if status != super::U_BUFFER_OVERFLOW_ERROR && status != super::U_STRING_NOT_TERMINATED_WARNING
    {
        if !icu::u_failure(status) && len == 0 {
            return Some(Vec::new());
        }
        return None;
    }
    let bytes = (len as usize).saturating_add(1).saturating_mul(2);
    if crate::mem::demand_raw(bytes) {
        return Some(Vec::new());
    }
    let mut out = vec![0u16; len as usize + 1];
    status = U_ZERO_ERROR;
    let mut got = 0i32;
    unsafe {
        icu::u_strFromUTF8(
            out.as_mut_ptr(),
            out.len() as i32,
            &mut got,
            b.as_ptr() as *const _,
            b.len() as i32,
            &mut status,
        );
    }
    if icu::u_failure(status) {
        return None;
    }
    out.truncate(got.max(0) as usize);
    Some(out)
}

fn from_utf16(s: &[u16]) -> Option<Vec<u8>> {
    let mut status: i32 = U_ZERO_ERROR;
    let mut len = 0i32;
    unsafe {
        icu::u_strToUTF8(
            std::ptr::null_mut(),
            0,
            &mut len,
            s.as_ptr(),
            s.len() as i32,
            &mut status,
        );
    }
    if status != super::U_BUFFER_OVERFLOW_ERROR && status != super::U_STRING_NOT_TERMINATED_WARNING
    {
        if !icu::u_failure(status) && len == 0 {
            return Some(Vec::new());
        }
        return None;
    }
    let mut out = vec![0u8; len as usize + 1];
    status = U_ZERO_ERROR;
    let mut got = 0i32;
    unsafe {
        icu::u_strToUTF8(
            out.as_mut_ptr() as *mut _,
            len + 1,
            &mut got,
            s.as_ptr(),
            s.len() as i32,
            &mut status,
        );
    }
    if icu::u_failure(status) {
        return None;
    }
    out.truncate(got.max(0) as usize);
    Some(out)
}

fn normalize(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some(input) = vm.to_zstr(&arg(a, 0)) else {
        return Zval::Null;
    };
    let form = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        FORM_C
    };
    // NFD/NFKD can expand up to 3x
    let expansion = match form {
        FORM_D | FORM_KD => 3,
        FORM_C | FORM_KC | FORM_KC_CF => 1,
        _ => {
            vm.arg_value_error(2, "must be a a valid normalization form");
            return Zval::Null;
        }
    };
    let Some(norm) = normalizer(form) else {
        vm.arg_value_error(2, "must be a a valid normalization form");
        return Zval::Null;
    };
    let Some(uinput) = utf16(input.as_bytes()) else {
        let code = icu::U_INVALID_CHAR_FOUND;
        super::set_error_code(vm, code);
        super::set_custom_msg(vm, "Error converting input string to UTF-16");
        return Zval::Bool(false);
    };
    if crate::mem::overflow_pending() {
        return Zval::Null;
    }
    let mut status: i32 = U_ZERO_ERROR;
    let mut cap = (uinput.len() * expansion).max(1);
    if crate::mem::demand_raw(cap.saturating_add(1).saturating_mul(2)) {
        return Zval::Null;
    }
    let mut buf = vec![0u16; cap + 1];
    let mut needed = unsafe {
        icu::unorm2_normalize(
            norm,
            uinput.as_ptr(),
            uinput.len() as i32,
            buf.as_mut_ptr(),
            cap as i32,
            &mut status,
        )
    };
    if icu::u_failure(status)
        && status != super::U_BUFFER_OVERFLOW_ERROR
        && status != super::U_STRING_NOT_TERMINATED_WARNING
    {
        super::set_custom_msg(vm, "Error normalizing string");
        return Zval::Bool(false);
    }
    if needed as usize > cap {
        cap = needed as usize;
        buf = vec![0u16; cap + 1];
        status = U_ZERO_ERROR;
        needed = unsafe {
            icu::unorm2_normalize(
                norm,
                uinput.as_ptr(),
                uinput.len() as i32,
                buf.as_mut_ptr(),
                cap as i32,
                &mut status,
            )
        };
        if icu::u_failure(status) {
            super::set_custom_msg(vm, "Error normalizing string");
            return Zval::Bool(false);
        }
    }
    match from_utf16(&buf[..needed.max(0) as usize]) {
        Some(s) => Zval::Str(ZStr::new(s)),
        None => {
            super::error_set(vm, status, "error converting normalized text UTF-8");
            Zval::Bool(false)
        }
    }
}

fn is_normalized(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let input = vm.zval_to_bytes_silent(&arg(a, 0));
    let form = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        FORM_C
    };
    let Some(norm) = normalizer(form) else {
        vm.arg_value_error(2, "must be a a valid normalization form");
        return Zval::Null;
    };
    let Some(uinput) = utf16(&input) else {
        super::set_error_code(vm, icu::U_INVALID_CHAR_FOUND);
        super::set_custom_msg(vm, "Error converting string to UTF-16.");
        return Zval::Bool(false);
    };
    let mut status: i32 = U_ZERO_ERROR;
    let r = unsafe {
        icu::unorm2_isNormalized(norm, uinput.as_ptr(), uinput.len() as i32, &mut status)
    };
    if icu::u_failure(status) {
        super::set_custom_msg(
            vm,
            "Error testing if string is the given normalization form.",
        );
        return Zval::Bool(false);
    }
    Zval::Bool(r != 0)
}

fn get_raw_decomposition(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let input = vm.zval_to_bytes_silent(&arg(a, 0));
    let form = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        FORM_C
    };
    let Some(norm) = normalizer(form) else {
        vm.arg_value_error(2, "must be a a valid normalizer form");
        return Zval::Null;
    };
    let cp = match std::str::from_utf8(&input) {
        Ok(text)
            if let Some(ch) = text.chars().next()
                && ch.len_utf8() == input.len() =>
        {
            ch as i32
        }
        invalid => {
            let message = match invalid {
                Err(error)
                    if error.valid_up_to() == 0
                        && error.error_len().unwrap_or(input.len()) == input.len() =>
                {
                    "Code point out of range"
                }
                _ => "Input string must be exactly one UTF-8 encoded code point long.",
            };
            super::error_set(vm, super::U_ILLEGAL_ARGUMENT_ERROR, message);
            return Zval::Null;
        }
    };
    let mut status: i32 = U_ZERO_ERROR;
    let mut buf = [0u16; 32];
    let n = unsafe { icu::unorm2_getRawDecomposition(norm, cp, buf.as_mut_ptr(), 32, &mut status) };
    if n == -1 {
        return Zval::Null;
    }
    match from_utf16(&buf[..n.max(0) as usize]) {
        Some(s) => Zval::Str(ZStr::new(s)),
        None => Zval::Null,
    }
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("intl", "normalizer_normalize" => normalize(
        php_param!(string: string),
        php_param!(form: int = ("Normalizer::FORM_C", crate::constexpr::CExpr::ClassConst { class: crate::constexpr::CClass::Named { name: crate::zval::ZStr::from_slice(b"Normalizer"), attr: crate::constexpr::NameAttr::NotFq }, src: crate::zval::ZStr::from_slice(b"Normalizer"), line: 1, name: Box::new(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"FORM_C")))) }))
    ) -> (false|string)),
    php_function!("intl", "normalizer_is_normalized" => is_normalized(
        php_param!(string: string),
        php_param!(form: int = ("Normalizer::FORM_C", crate::constexpr::CExpr::ClassConst { class: crate::constexpr::CClass::Named { name: crate::zval::ZStr::from_slice(b"Normalizer"), attr: crate::constexpr::NameAttr::NotFq }, src: crate::zval::ZStr::from_slice(b"Normalizer"), line: 1, name: Box::new(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"FORM_C")))) }))
    ) -> bool),
    php_function!("intl", "normalizer_get_raw_decomposition" => get_raw_decomposition(
        php_param!(string: string),
        php_param!(form: int = ("Normalizer::FORM_C", crate::constexpr::CExpr::ClassConst { class: crate::constexpr::CClass::Named { name: crate::zval::ZStr::from_slice(b"Normalizer"), attr: crate::constexpr::NameAttr::NotFq }, src: crate::zval::ZStr::from_slice(b"Normalizer"), line: 1, name: Box::new(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"FORM_C")))) }))
    ) -> (null|string)),
];

pub static NORMALIZER_METHODS: &[(&str, BuiltinFn)] = &[
    ("normalize", normalize),
    ("isnormalized", is_normalized),
    ("getrawdecomposition", get_raw_decomposition),
];

pub static NORMALIZER: BuiltinClass = BuiltinClass {
    name: "normalizer",
    methods: NORMALIZER_METHODS,
    create: None,
    no_new: true,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
