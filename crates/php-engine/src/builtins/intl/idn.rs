//! ext/intl/idn: `idn_to_ascii` / `idn_to_utf8` (idn.cpp). UTS #46 conversion
//! is ICU's `uidna_*`; this is PHP's fixed output buffer, the variant check and
//! the `$idna_info` array.

use super::icu::{self, U_ZERO_ERROR};
use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::{arg, has_arg};

/// `INTL_IDNA_VARIANT_UTS46` in php-src's `php_intl.stub.php`.
const INTL_IDNA_VARIANT_UTS46: i64 = 1;

fn to_46(vm: &mut Vm, a: &mut CallArgs, to_ascii: bool) -> Zval {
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
    let info_ref = match a.get(3).as_deref() {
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
    let cap = if to_ascii { 255 } else { 252 * 4 };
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
    let result = Zval::Str(ZStr::new(buf));
    if let Some(r) = &info_ref {
        let mut arr = ZArray::new();
        arr.set(Key::from("result"), result.clone());
        arr.set(
            Key::from("isTransitionalDifferent"),
            Zval::Bool(info.is_transitional_different != 0),
        );
        arr.set(Key::from("errors"), Zval::Long(info.errors as i64));
        r.set(Zval::arr(arr));
    }
    unsafe { icu::uidna_close(uts46) };
    if info.errors == 0 {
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

fn idn_to_ascii(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    to_46(vm, a, true)
}
fn idn_to_utf8(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    to_46(vm, a, false)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("intl", idn_to_ascii(
        php_param!(domain: string),
        php_param!(flags: int = php_constant_default!(IDNA_DEFAULT)),
        php_param!(variant: int = php_constant_default!(INTL_IDNA_VARIANT_UTS46)),
        php_param!(&idna_info: none = php_default!(null))
    ) -> (false|string)),
    php_function!("intl", idn_to_utf8(
        php_param!(domain: string),
        php_param!(flags: int = php_constant_default!(IDNA_DEFAULT)),
        php_param!(variant: int = php_constant_default!(INTL_IDNA_VARIANT_UTS46)),
        php_param!(&idna_info: none = php_default!(null))
    ) -> (false|string)),
];
