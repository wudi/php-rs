//! ext/intl: ICU bindings, error handling and the `intl.*` INI entries.
//!
//! `php_intl.c` keeps one global `intl_error` (`INTL_G(g_error)`) and one per
//! object; every wrapper resets the global one before doing anything, so a
//! failed call's code is what `intl_get_error_code()` reports afterwards. The
//! same code also decides whether ICU's warnings (`U_USING_FALLBACK_WARNING`,
//! …) are failures, and whether a custom message is prefixed with the active
//! function name (intl_error.c:87).

mod gmt;
mod host_timezone;
pub mod icu;
mod icu_error_names;
mod timezone_offsets;

use super::ExtState;
use crate::array::ZArray;
use crate::object::ZObj;
use crate::zval::{ZStr, Zval};

pub use icu::{
    U_AMBIGUOUS_ALIAS_WARNING, U_BUFFER_OVERFLOW_ERROR, U_FILE_ACCESS_ERROR,
    U_ILLEGAL_ARGUMENT_ERROR, U_INTERNAL_PROGRAM_ERROR, U_INVALID_STATE_ERROR,
    U_STRING_NOT_TERMINATED_WARNING, U_UNSUPPORTED_ERROR, U_ZERO_ERROR, UChar, UErrorCode,
    error_name, u_failure,
};

/// `intl_error` (intl_error.h): the custom message plus ICU's code. `None`
/// message is a null `custom_error_message`.
#[derive(Clone, Default)]
pub struct IntlError {
    pub code: UErrorCode,
    pub message: Option<String>,
}

/// The globals `INTL_G(...)` holds: the shared error, the INI-managed default
/// locale and the two error-reporting knobs.
pub struct IntlState {
    /// `INTL_G(g_error)`
    pub error: IntlError,
    /// `INTL_G(default_locale)`: `None` = `intl.default_locale` unset, so ICU's
    /// process locale applies.
    pub default_locale: Option<String>,
    /// `INTL_G(error_level)`
    pub error_level: i64,
    /// `INTL_G(use_exceptions)`
    pub use_exceptions: bool,
    /// `INTL_G(current_collator)`, set by `collator_set_default`; the pointer
    /// is the object's address so the entry does not keep it alive.
    pub current_collator: Option<usize>,
}

impl Default for IntlState {
    fn default() -> Self {
        IntlState {
            error: IntlError::default(),
            default_locale: None,
            error_level: 0,
            use_exceptions: false,
            current_collator: None,
        }
    }
}

fn posix_locale_id() -> Vec<u8> {
    #[cfg(unix)]
    {
        let _guard = crate::builtins::locale::locale_lock();
        let locale = unsafe { libc::setlocale(libc::LC_MESSAGES, std::ptr::null()) };
        if !locale.is_null() {
            let bytes = unsafe { std::ffi::CStr::from_ptr(locale) }.to_bytes();
            if !matches!(bytes, b"C" | b"POSIX") {
                return bytes.to_vec();
            }
        }
    }
    let _guard = crate::builtins::errfuncs::env_lock();
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(std::env::var_os)
        .map_or_else(
            || b"en_US_POSIX".to_vec(),
            |id| id.as_encoded_bytes().to_vec(),
        )
}

pub(super) fn process_default_locale() -> &'static str {
    static DEFAULT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DEFAULT.get_or_init(|| {
        let posix = posix_locale_id();
        let mut id = posix
            .split(|&byte| matches!(byte, b'.' | b'@'))
            .next()
            .unwrap_or_default()
            .to_vec();
        if matches!(id.as_slice(), b"C" | b"POSIX") {
            id = b"en_US_POSIX".to_vec();
        }
        if let Some(at) = posix.iter().rposition(|&byte| byte == b'@') {
            let suffix = &posix[at + 1..];
            let variant = if suffix == b"nynorsk" {
                b"NY"
            } else {
                suffix
                    .split(|&byte| byte == b'.')
                    .next()
                    .unwrap_or_default()
            };
            if !id.contains(&b'_') {
                id.push(b'_');
            }
            id.push(b'_');
            id.extend_from_slice(variant);
        }
        locale::normalize_locale_id(&id, false).map_or_else(
            || "en_US_POSIX".to_owned(),
            |id| String::from_utf8_lossy(&id).into_owned(),
        )
    })
}

/// `intl_locale_get_default()` (php_intl.c:93).
pub fn default_locale(st: &IntlState) -> String {
    st.default_locale
        .clone()
        .unwrap_or_else(|| process_default_locale().to_owned())
}

// ---- error handling (intl_error.c) ----------------------------------------------------------

impl ExtState {
    #[inline]
    pub fn intl(&self) -> &IntlState {
        &self.intl
    }
    #[inline]
    pub fn intl_mut(&mut self) -> &mut IntlState {
        &mut self.intl
    }
}

/// `intl_error_reset(NULL)`.
pub fn error_reset(vm: &mut crate::vm::Vm) {
    let e = &mut vm.ext.intl.error;
    e.code = U_ZERO_ERROR;
    e.message = None;
}

/// The `intl_error_reset(NULL)` that opens every ext/intl C function runs
/// before its argument parsing, so a ZPP failure still clears the last error.
/// php-rs parses arguments before the body, so repeat it at the error site.
pub fn zpp_failed(vm: &mut crate::vm::Vm, func: &crate::func::Func) {
    let in_intl = match func.scope {
        Some(s) => classes::find(crate::class::class_by_id(s).lcname.as_bytes()).is_some(),
        // intl_get_error_* and intl_error_name/intl_is_failure read the error
        None => {
            !matches!(
                func.name.as_bytes(),
                b"intl_get_error_code"
                    | b"intl_get_error_message"
                    | b"intl_error_name"
                    | b"intl_is_failure"
            ) && crate::builtins::stubs::module_name(func.name.to_ascii_lowercase().as_bytes())
                == Some("intl")
        }
    };
    if in_intl {
        error_reset(vm);
    }
}

/// `intl_error_set_code(NULL, code)`.
pub fn set_error_code(vm: &mut crate::vm::Vm, code: UErrorCode) {
    vm.ext.intl.error.code = code;
}

/// The `intl_error_set_custom_msg(NULL, msg)` message prefix: the active
/// function or method name followed by "(): " (intl_error.c:96).
fn active_name(vm: &crate::vm::Vm) -> String {
    vm.current_function_name()
}

/// `intl_error_set(NULL, code, msg)`: set the global code and message.
pub fn error_set(vm: &mut crate::vm::Vm, code: UErrorCode, msg: &str) {
    set_error_code(vm, code);
    set_custom_msg(vm, msg);
}

/// `intl_error_set_custom_msg(NULL, msg)`: store the message, and raise it as
/// a warning/exception when `intl.error_level` / `intl.use_exceptions` ask for
/// it (`err == NULL` is the only path that reports).
pub fn set_custom_msg(vm: &mut crate::vm::Vm, msg: &str) {
    let name = active_name(vm);
    let prefixed = format!("{name}(): {msg}");
    let level = vm.ext.intl.error_level;
    if level != 0 {
        // php_error_docref prefixes the function itself, so pass the raw text
        if vm.bailout {
            return;
        }
        let (file, line) = vm.current_location();
        let file = if file.as_bytes() == b"[no active file]" {
            ZStr::from("Unknown")
        } else {
            file
        };
        vm.error_at(level, &prefixed, file, line);
    }
    if vm.ext.intl.use_exceptions && vm.exception.is_none() {
        vm.throw_error("IntlException", &prefixed);
    }
    vm.ext.intl.error.message = Some(prefixed);
}

/// `intl_error_get_message(NULL)`: `"<custom message>: <U_ERROR_NAME>"`, or just
/// the ICU name when there is no custom message.
pub fn error_message(vm: &mut crate::vm::Vm) -> String {
    let name = error_name(vm.ext.intl.error.code);
    match &vm.ext.intl.error.message {
        Some(m) => format!("{m}: {name}"),
        None => name.to_string(),
    }
}

/// `INTL_CHECK_LOCALE_LEN`: overlong locale strings are rejected before ICU
/// sees them. Returns false with the global error already set.
pub fn check_locale_len(vm: &mut crate::vm::Vm, len: usize) -> bool {
    // INTL_MAX_LOCALE_LEN == ULOC_FULLNAME_CAPACITY - 1 == 156
    if len > INTL_MAX_LOCALE_LEN {
        error_set(
            vm,
            U_ILLEGAL_ARGUMENT_ERROR,
            &format!(
                "Locale string too long, should be no longer than {INTL_MAX_LOCALE_LEN} characters"
            ),
        );
        return false;
    }
    true
}

pub const INTL_MAX_LOCALE_LEN: usize = 156;

/// `INTL_CHECK_STATUS(err, msg)`: report a failed ICU call globally.
pub fn check_status(vm: &mut crate::vm::Vm, code: UErrorCode, msg: &str) -> bool {
    set_error_code(vm, code);
    if u_failure(code) {
        set_custom_msg(vm, msg);
        return false;
    }
    true
}

/// The `intl_get_error_code` / `intl_get_error_message` / `intl_is_failure` /
/// `intl_error_name` set (common_error.c).
pub mod common;

/// Register the classes whose native state this module owns. Everything else
/// (constants, the function table, the stubs) is already wired by the generic
/// stub machinery.
pub fn register(vm: &mut crate::vm::Vm) {
    classes::register(vm);
}

pub mod breakiter;
pub mod calendar;
pub mod classes;
pub mod collator;
pub mod dateformat;
pub mod datepatterngenerator;
pub mod formatter;
pub mod grapheme;
pub mod idn;
pub mod iterator;
pub mod listformatter;
pub mod locale;
mod locale_languages;
mod locale_likely_aliases;
mod locale_tag;
pub mod msgformat;
mod native_collation;
mod normalization_boundaries;
pub mod normalizer;
mod normalizer_tables;
pub mod resourcebundle;
pub mod spoofchecker;
pub mod timezone;
pub mod transliterator;
pub mod uchar;
mod uchar_aliases;
mod uchar_name_ranges;
mod uchar_tables;
pub mod uconverter;
mod utf;

pub use common::FUNCS;

/// The engine's class registry asks here for the intl entries (classes.rs).
pub use classes::clone_data;

/// `zend_parse_method_parameters`'s object slot: `$this` for a method, the
/// first argument for the procedural alias.
pub fn common_obj(vm: &crate::vm::Vm, a: &[Zval]) -> Option<crate::object::ZObj> {
    match vm.this() {
        Some(o) => Some(o),
        None => match a.first()?.deref() {
            Zval::Obj(o) => Some(o),
            _ => None,
        },
    }
}

/// The index of the first real argument (see `common_obj`).
pub fn common_base(vm: &crate::vm::Vm) -> usize {
    if vm.this().is_some() { 0 } else { 1 }
}

/// The `get_debug_info` object handlers intl installs (`var_dump` only).
pub fn debug_props(o: &ZObj) -> Option<ZArray> {
    // the handler is inherited: `class A extends IntlTimeZone` keeps the
    // native debug shape (valid => false when not constructed)
    if o.ce().is_subclass_of_name(b"intltimezone") {
        return Some(timezone::debug_info(o));
    }
    if o.ce().is_subclass_of_name(b"intlbreakiterator") {
        return Some(breakiter::debug_info(o));
    }
    if o.ce().is_subclass_of_name(b"intlcalendar") {
        return Some(calendar::debug_info(o));
    }
    None
}

/// `get_extension_funcs("intl")`: every procedural function the module
/// registers. The stub file declares them grouped by sub-extension, and
/// `ext_functions` lists them in that order.
pub fn all_funcs() -> Vec<(&'static str, crate::func::BuiltinFn)> {
    let tables: &[&[(&str, crate::func::BuiltinFn)]] = &[
        FUNCS,
        locale::FUNCS,
        collator::FUNCS,
        normalizer::FUNCS,
        grapheme::FUNCS,
        idn::FUNCS,
        formatter::FUNCS,
        calendar::FUNCS,
        timezone::FUNCS,
        dateformat::FUNCS,
        msgformat::FUNCS,
        transliterator::FUNCS,
        resourcebundle::FUNCS,
    ];
    tables.iter().flat_map(|t| t.iter().copied()).collect()
}
