//! `common_error.c`: the four global-error accessors, plus the `intl.*` INI
//! entries and the module's own registration.

use super::{error_message, icu, set_custom_msg, set_error_code};
use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::arg;

pub fn intl_get_error_code(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Long(vm.ext.intl.error.code as i64)
}

pub fn intl_get_error_message(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::from(error_message(vm))
}

/// `U_FAILURE(code)`: positive codes are errors, zero and the negative
/// warnings are not.
pub fn intl_is_failure(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    Zval::Bool(to_long(&arg(a, 0)) > 0)
}

pub fn intl_error_name(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    Zval::from(icu::error_name(to_long(&arg(a, 0)) as i32))
}

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("intl_get_error_code", intl_get_error_code),
    ("intl_get_error_message", intl_get_error_message),
    ("intl_is_failure", intl_is_failure),
    ("intl_error_name", intl_error_name),
];

// ---- INI -------------------------------------------------------------------------------------

/// The three `intl.*` entries (`PHP_INI_BEGIN` in php_intl.c:130).
pub const INI_DEFAULTS: &[(&str, &str)] = &[
    ("intl.default_locale", ""),
    ("intl.error_level", "0"),
    ("intl.use_exceptions", "0"),
];

pub fn ini_names() -> impl Iterator<Item = &'static str> {
    INI_DEFAULTS.iter().map(|(k, _)| *k)
}

pub fn ini_default(name: &[u8]) -> Option<&'static str> {
    INI_DEFAULTS
        .iter()
        .find(|(k, _)| k.as_bytes() == name)
        .map(|(_, v)| *v)
}

/// The handlers run for every `ini_set()`. `OnUpdateStringUnempty` refuses an
/// empty `intl.default_locale`, so the directive keeps its old value.
/// `OnUpdateErrorLevel` parses a quantity and deprecates any non-zero value
/// (php_intl.c:115).
pub fn ini_handler(vm: &mut Vm, name: &[u8], value: &[u8], startup: bool) -> bool {
    match name {
        b"intl.default_locale" => {
            if value.is_empty() {
                return false;
            }
            // OnUpdateStringUnempty stores only non-empty values
            vm.ext.intl.default_locale = Some(String::from_utf8_lossy(value).into_owned());
        }
        b"intl.error_level" => {
            // zend_ini_parse_quantity_warn, then the deprecation the handler
            // raises for a non-zero result
            let v = crate::builtins::errfuncs::parse_quantity(value).0;
            if v != 0 {
                let msg = "Using a value different than 0 for intl.error_level is deprecated, \
                           as the intl.error_level INI setting is deprecated. Instead the \
                           intl.use_exceptions INI setting should be enabled to throw exceptions \
                           on errors or intl_get_error_code()/intl_get_error_message() should be \
                           used to manually deal with errors";
                if startup {
                    vm.error_at(crate::vm::E::DEPRECATED, msg, ZStr::from("Unknown"), 0);
                } else {
                    vm.deprecated(format!("ini_set(): {msg}"));
                }
            }
            vm.ext.intl.error_level = v;
        }
        b"intl.use_exceptions" => {
            vm.ext.intl.use_exceptions =
                crate::builtins::errfuncs::ini_on_value_pub(&String::from_utf8_lossy(value));
        }
        _ => return true,
    }
    true
}

/// `intl_locale_get_default()` for the `intl.default_locale` directive when
/// another module (Collator, NumberFormatter, …) needs the active locale.
pub fn locale_get_default(vm: &Vm) -> String {
    super::default_locale(&vm.ext.intl)
}

/// `locale_set_default()` writes the directive and ICU's own default.
pub fn locale_set_default(vm: &mut Vm, value: &str) -> bool {
    if !ini_handler(vm, b"intl.default_locale", value.as_bytes(), false) {
        return false;
    }
    let mut status = super::U_ZERO_ERROR;
    let c = super::icu::cstring(value.as_bytes());
    unsafe { icu::uloc_setDefault(c.as_ptr(), &mut status) };
    super::u_failure(status) == false
}

/// Reset the global error and clear the custom message; used by every wrapper
/// before it parses arguments (`intl_error_reset(NULL)`).
pub fn reset(vm: &mut Vm) {
    super::error_reset(vm);
}

/// `intl_error_set(NULL, code, msg)`, exported for the sub-modules.
pub fn set(vm: &mut Vm, code: i32, msg: &str) {
    super::error_set(vm, code, msg);
}

/// `intl_error_set_code` only (no message).
pub fn set_code(vm: &mut Vm, code: i32) {
    set_error_code(vm, code);
}

/// `intl_error_set_custom_msg` only.
pub fn set_msg(vm: &mut Vm, msg: &str) {
    set_custom_msg(vm, msg);
}
