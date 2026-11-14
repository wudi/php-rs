//! ext/intl/idn: UTS #46 conversion and PHP's `$idna_info` array.

use super::icu::{self, U_ZERO_ERROR};
use crate::array::{Key, ZArray};
use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::{arg, has_arg};

/// `INTL_IDNA_VARIANT_UTS46` (php_intl.stub.php).
const INTL_IDNA_VARIANT_UTS46: i64 = 1;

const USE_STD3_RULES: u32 = 2;
const EMPTY_LABEL: u32 = 1;
const LABEL_TOO_LONG: u32 = 2;
const DOMAIN_NAME_TOO_LONG: u32 = 4;
const LEADING_HYPHEN: u32 = 8;
const TRAILING_HYPHEN: u32 = 16;
const HYPHEN_3_4: u32 = 32;
const DISALLOWED: u32 = 128;

/// ASCII labels need no Unicode mapping or contextual checks. ACE labels
/// still need Punycode decoding and validation.
fn ascii_domain(domain: &[u8], options: u32, to_ascii: bool) -> Option<(Vec<u8>, u32)> {
    if !domain.is_ascii()
        || domain.split(|&byte| byte == b'.').any(|label| {
            label
                .get(..4)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"xn--"))
        })
    {
        return None;
    }
    let cap = if to_ascii { 255 } else { 252 * 4 };
    if domain.len() >= cap {
        // The PHP entry point discards results that fill its fixed buffer.
        return Some((Vec::new(), DOMAIN_NAME_TOO_LONG));
    }
    let mut errors = 0;
    let mut output = Vec::with_capacity(domain.len());
    let mut labels = domain.split(|&byte| byte == b'.').peekable();
    while let Some(label) = labels.next() {
        if label.is_empty() && labels.peek().is_some() {
            errors |= EMPTY_LABEL;
        }
        if label.first() == Some(&b'-') {
            errors |= LEADING_HYPHEN;
        }
        if label.last() == Some(&b'-') {
            errors |= TRAILING_HYPHEN;
        }
        if label.get(2..4) == Some(b"--") {
            errors |= HYPHEN_3_4;
        }
        let mut disallowed = false;
        for &byte in label {
            if options & USE_STD3_RULES != 0 && !byte.is_ascii_alphanumeric() && byte != b'-' {
                output.extend_from_slice("�".as_bytes());
                disallowed = true;
            } else {
                output.push(byte.to_ascii_lowercase());
            }
        }
        if disallowed {
            errors |= DISALLOWED;
        } else if to_ascii && label.len() > 63 {
            errors |= LABEL_TOO_LONG;
        }
        if labels.peek().is_some() {
            output.push(b'.');
        }
    }
    if to_ascii && domain.len() > if domain.ends_with(b".") { 254 } else { 253 } {
        errors |= DOMAIN_NAME_TOO_LONG;
    }
    Some((output, errors))
}

fn to_46(vm: &mut Vm, a: &mut [Zval], to_ascii: bool) -> Zval {
    super::error_reset(vm);
    let domain = vm.zval_to_bytes_silent(&arg(a, 0));
    let option = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        0
    };
    let variant = if has_arg(a, 2) {
        to_long(&arg(a, 2))
    } else {
        INTL_IDNA_VARIANT_UTS46
    };
    // `zend_try_array_init($idna_info)`: the caller's array is emptied first,
    // even when the conversion later fails
    let info_ref = match a.get(3) {
        Some(Zval::Ref(r)) => {
            r.set(Zval::arr(ZArray::new()));
            Some(r.clone())
        }
        _ => None,
    };
    if domain.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    if domain.len() > i32::MAX as usize - 1 {
        vm.arg_value_error(1, &format!("must be less than {} bytes", i32::MAX));
        return Zval::Null;
    }
    if variant != INTL_IDNA_VARIANT_UTS46 {
        vm.arg_value_error(2, "must be INTL_IDNA_VARIANT_UTS46");
        return Zval::Null;
    }
    let cap = if to_ascii { 255 } else { 252 * 4 };
    if let Some((result, errors)) = ascii_domain(&domain, option as u32, to_ascii) {
        if result.is_empty() || result.len() >= cap {
            return Zval::Bool(false);
        }
        return conversion_result(result, false, errors, info_ref);
    }
    let mut status: i32 = U_ZERO_ERROR;
    let uts46 = unsafe { icu::uidna_openUTS46(option as u32, &mut status) };
    if !check_status(vm, status, "failed to open UIDNA instance") {
        return Zval::Bool(false);
    }
    // `UIDNAInfo` (uidna.h:203)
    #[repr(C)]
    struct Info {
        size: i16,
        is_transitional_different: i8,
        reserved_b3: i8,
        errors: u32,
        reserved_i2: i32,
        reserved_i3: i32,
    }
    let mut info = Info {
        size: std::mem::size_of::<Info>() as i16,
        is_transitional_different: 0,
        reserved_b3: 0,
        errors: 0,
        reserved_i2: 0,
        reserved_i3: 0,
    };
    let mut buf = vec![0u8; cap];
    let len = unsafe {
        if to_ascii {
            icu::uidna_nameToASCII_UTF8(
                uts46,
                domain.as_ptr() as *const _,
                domain.len() as i32,
                buf.as_mut_ptr() as *mut _,
                cap as i32,
                &mut info as *mut Info as *mut _,
                &mut status,
            )
        } else {
            icu::uidna_nameToUnicodeUTF8(
                uts46,
                domain.as_ptr() as *const _,
                domain.len() as i32,
                buf.as_mut_ptr() as *mut _,
                cap as i32,
                &mut info as *mut Info as *mut _,
                &mut status,
            )
        }
    };
    if len >= cap as i32 || !check_status(vm, status, "failed to convert name") {
        unsafe { icu::uidna_close(uts46) };
        return Zval::Bool(false);
    }
    buf.truncate(len.max(0) as usize);
    unsafe { icu::uidna_close(uts46) };
    conversion_result(
        buf,
        info.is_transitional_different != 0,
        info.errors,
        info_ref,
    )
}

fn conversion_result(
    buf: Vec<u8>,
    transitional: bool,
    errors: u32,
    info_ref: Option<crate::zval::ZRef>,
) -> Zval {
    let result = Zval::Str(ZStr::new(buf));
    if let Some(r) = &info_ref {
        let mut arr = ZArray::new();
        arr.set(Key::from("result"), result.clone());
        arr.set(
            Key::from("isTransitionalDifferent"),
            Zval::Bool(transitional),
        );
        arr.set(Key::from("errors"), Zval::Long(errors as i64));
        r.set(Zval::arr(arr));
    }
    if errors == 0 {
        result
    } else {
        Zval::Bool(false)
    }
}

fn check_status(vm: &mut Vm, code: i32, msg: &str) -> bool {
    super::set_error_code(vm, code);
    if icu::u_failure(code) {
        super::set_custom_msg(vm, msg);
        return false;
    }
    true
}

fn idn_to_ascii(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    to_46(vm, a, true)
}
fn idn_to_utf8(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    to_46(vm, a, false)
}

pub static FUNCS: &[(&str, BuiltinFn)] =
    &[("idn_to_ascii", idn_to_ascii), ("idn_to_utf8", idn_to_utf8)];
