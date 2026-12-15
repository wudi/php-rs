//! ext/intl/formatter: the `NumberFormatter` class (formatter_*.c). ICU's
//! `unum_*` owns the whole style/pattern/symbol matrix; this is PHP's
//! 32-UChar fixed buffer that grows on `U_BUFFER_OVERFLOW_ERROR`, the type
//! dispatch (default/int32/int64/double/currency) and the `LC_NUMERIC` pin
//! around parsing.

use super::icu::{self, U_ZERO_ERROR};
use crate::args::Arguments as CallArgs;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::{BuiltinClass, arg, has_arg};

/// `FORMAT_TYPE_*` (formatter_format.h:20).
const TYPE_DEFAULT: i64 = 0;
const TYPE_INT32: i64 = 1;
const TYPE_INT64: i64 = 2;
const TYPE_DOUBLE: i64 = 3;
const TYPE_CURRENCY: i64 = 4;

/// `UNUM_FORMAT_SYMBOL_COUNT`: symbols past it are refused.
const SYMBOL_COUNT: i64 = 21;
/// `UNUM_ROUNDING_INCREMENT`: the one double attribute.
const ATTR_ROUNDING_INCREMENT: i64 = 12;
/// The integer attributes `numfmt_get/set_attribute` accept (formatter_attr.c:37).
const INT_ATTRIBUTES: [i64; 19] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 14, 15, 16, 17, 18, 19,
];
/// `ULOC_ACTUAL_LOCALE`.
const ULOC_ACTUAL_LOCALE: i64 = 0;

const BUF_SIZE: usize = 32;

pub struct FmtData {
    pub unum: *mut icu::UNumberFormat,
    pub error: super::IntlError,
}

impl Drop for FmtData {
    fn drop(&mut self) {
        if !self.unum.is_null() {
            unsafe { icu::unum_close(self.unum) };
            self.unum = std::ptr::null_mut();
        }
    }
}

fn create(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(FmtData {
        unum: std::ptr::null_mut(),
        error: Default::default(),
    }))
}

fn fmt(o: &ZObj) -> Option<*mut icu::UNumberFormat> {
    o.native(|d: &mut FmtData| d.unum)
}

fn obj_code(o: &ZObj) -> i32 {
    o.native(|d: &mut FmtData| d.error.code).unwrap_or(0)
}

fn set_obj(o: &ZObj, code: i32, msg: Option<String>) {
    o.native(|d: &mut FmtData| {
        d.error.code = code;
        d.error.message = msg;
    });
}

/// `FORMATTER_METHOD_INIT_VARS` + `FORMATTER_METHOD_FETCH_OBJECT`.
fn fetch(vm: &mut Vm, a: &CallArgs) -> Option<ZObj> {
    super::error_reset(vm);
    let o = super::common_obj(vm, a)?;
    set_obj(&o, U_ZERO_ERROR, None);
    let p = fmt(&o)?;
    if p.is_null() {
        vm.throw_error("Error", "Found unconstructed NumberFormatter");
        return None;
    }
    Some(o)
}

/// `INTL_METHOD_CHECK_STATUS` with the object's code already moved to the
/// global error.
fn check(vm: &mut Vm, o: &ZObj, msg: &str) -> bool {
    let code = obj_code(o);
    super::set_error_code(vm, code);
    if icu::u_failure(code) {
        let full = format!("{}(): {msg}", vm.current_function_name());
        set_obj(o, code, Some(full.clone()));
        super::set_custom_msg(vm, msg);
        return false;
    }
    true
}

// ---- UTF-16 ---------------------------------------------------------------------------

fn utf16_of(b: &[u8]) -> Vec<u16> {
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
        return Vec::new();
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
        return Vec::new();
    }
    out.truncate(got.max(0) as usize);
    out
}

fn utf16_failed(b: &[u8]) -> bool {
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
    icu::u_failure(status) && status != super::U_BUFFER_OVERFLOW_ERROR
}

fn utf8_of(s: &[u16]) -> Option<Vec<u8>> {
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

// ---- construction ---------------------------------------------------------------------

/// `numfmt_ctor` (formatter_main.c:26).
fn ctor(vm: &mut Vm, o: &ZObj, a: &CallArgs) -> bool {
    let locale = vm.zval_to_bytes_silent(&arg(a, 0));
    let style = to_long(&arg(a, 1));
    let pattern = if has_arg(a, 2) && !arg(a, 2).is_null() {
        Some(vm.zval_to_bytes_silent(&arg(a, 2)))
    } else {
        None
    };
    if !super::check_locale_len(vm, locale.len()) {
        return false;
    }
    if !fmt(o).map(|p| p.is_null()).unwrap_or(false) {
        vm.throw_error("Error", "NumberFormatter object is already constructed");
        return false;
    }
    let mut spattern: Vec<u16> = Vec::new();
    if let Some(p) = &pattern
        && !p.is_empty()
    {
        if utf16_failed(p) {
            set_obj(o, U_ZERO_ERROR, None);
            let code = obj_code(o);
            super::set_error_code(vm, code);
            set_obj(
                o,
                code,
                Some(format!(
                    "{}(): error converting pattern to UTF-16",
                    vm.current_function_name()
                )),
            );
            super::set_custom_msg(vm, "error converting pattern to UTF-16");
            return false;
        }
        spattern = utf16_of(p);
    }
    let loc = if locale.is_empty() {
        super::default_locale(&*vm.ext.intl_mut())
    } else {
        String::from_utf8_lossy(&locale).into_owned()
    };
    // `uloc_getISO3Language` is empty for a nonexistent language
    let cl = icu::cstring(loc.as_bytes());
    let iso3 = unsafe { icu::uloc_getISO3Language(cl.as_ptr()) };
    let is_empty = iso3.is_null()
        || unsafe { std::ffi::CStr::from_ptr(iso3) }
            .to_bytes()
            .is_empty();
    if is_empty {
        vm.arg_value_error(1, &format!("\"{loc}\" is invalid"));
        return false;
    }
    // canonicalize_locale_string
    let mut canon = vec![0u8; 157];
    let mut status: i32 = U_ZERO_ERROR;
    let n = unsafe {
        icu::uloc_canonicalize(cl.as_ptr(), canon.as_mut_ptr() as *mut _, 157, &mut status)
    };
    let final_loc = if !icu::u_failure(status) && n > 0 {
        canon.truncate(n as usize);
        String::from_utf8_lossy(&canon).into_owned()
    } else {
        loc
    };
    let cfl = icu::cstring(final_loc.as_bytes());
    let mut status: i32 = U_ZERO_ERROR;
    let unum = unsafe {
        icu::unum_open(
            style as i32,
            if spattern.is_empty() {
                std::ptr::null()
            } else {
                spattern.as_ptr()
            },
            spattern.len() as i32,
            cfl.as_ptr(),
            std::ptr::null_mut(),
            &mut status,
        )
    };
    set_obj(o, status, None);
    super::set_error_code(vm, status);
    if icu::u_failure(status) {
        let msg = "number formatter creation failed";
        let full = format!("{}(): {msg}", vm.current_function_name());
        set_obj(o, status, Some(full));
        super::set_custom_msg(vm, msg);
        return false;
    }
    o.native(|d: &mut FmtData| d.unum = unum);
    true
}

fn construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let old_exc = vm.ext.intl_mut().use_exceptions;
    let old_level = vm.ext.intl_mut().error_level;
    vm.ext.intl_mut().use_exceptions = true;
    vm.ext.intl_mut().error_level = 0;
    super::error_reset(vm);
    ctor(vm, &o, a);
    vm.ext.intl_mut().use_exceptions = old_exc;
    vm.ext.intl_mut().error_level = old_level;
    Zval::Null
}

/// `numfmt_create` / `NumberFormatter::create`.
fn create_fn(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some(ce) = vm.find_class(b"NumberFormatter") else {
        return Zval::Null;
    };
    let Some(o) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    if !ctor(vm, &o, a) {
        return Zval::Null;
    }
    Zval::Obj(o)
}

// ---- formatting -----------------------------------------------------------------------

fn format(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let num = arg(a, base);
    let mut type_ = if has_arg(a, base + 1) {
        to_long(&arg(a, base + 1))
    } else {
        TYPE_DEFAULT
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if type_ == TYPE_DEFAULT {
        type_ = match num.deref() {
            Zval::Long(_) => TYPE_INT64,
            Zval::Double(_) => TYPE_DOUBLE,
            _ => {
                vm.arg_type_error(base + 1, "must be of type int|float, string given");
                return Zval::Null;
            }
        };
    }
    let argoff = base + 2;
    let p = fmt(&o).unwrap_or(std::ptr::null_mut());
    let mut buf = vec![0u16; BUF_SIZE];
    let mut status: i32 = U_ZERO_ERROR;
    let mut len = match type_ {
        TYPE_INT32 => {
            let v = vm.to_long_cast(&num);
            unsafe {
                icu::unum_format(
                    p,
                    v as i32,
                    buf.as_mut_ptr(),
                    BUF_SIZE as i32,
                    std::ptr::null_mut(),
                    &mut status,
                )
            }
        }
        TYPE_INT64 => {
            let v = match num.deref() {
                Zval::Double(d) => d as i64,
                other => vm.to_long_cast(&other),
            };
            unsafe {
                icu::unum_formatInt64(
                    p,
                    v,
                    buf.as_mut_ptr(),
                    BUF_SIZE as i32,
                    std::ptr::null_mut(),
                    &mut status,
                )
            }
        }
        TYPE_DOUBLE => {
            let v = vm.to_double_cast(&num);
            unsafe {
                icu::unum_formatDouble(
                    p,
                    v,
                    buf.as_mut_ptr(),
                    BUF_SIZE as i32,
                    std::ptr::null_mut(),
                    &mut status,
                )
            }
        }
        TYPE_CURRENCY => {
            let msg = if vm.this().is_some() {
                "cannot be NumberFormatter::TYPE_CURRENCY constant, use NumberFormatter::formatCurrency() method instead".to_string()
            } else {
                "cannot be NumberFormatter::TYPE_CURRENCY constant, use numfmt_format_currency() function instead".to_string()
            };
            vm.arg_value_error(argoff, &msg);
            return Zval::Null;
        }
        _ => {
            vm.arg_value_error(argoff, "must be a NumberFormatter::TYPE_* constant");
            return Zval::Null;
        }
    };
    if status == super::U_BUFFER_OVERFLOW_ERROR {
        set_obj(&o, U_ZERO_ERROR, None);
        buf = vec![0u16; len.max(0) as usize];
        status = U_ZERO_ERROR;
        let cap = len;
        len = match type_ {
            TYPE_INT32 => unsafe {
                icu::unum_format(
                    p,
                    vm.to_long_cast(&num) as i32,
                    buf.as_mut_ptr(),
                    cap,
                    std::ptr::null_mut(),
                    &mut status,
                )
            },
            TYPE_INT64 => {
                let v = match num.deref() {
                    Zval::Double(d) => d as i64,
                    other => vm.to_long_cast(&other),
                };
                unsafe {
                    icu::unum_formatInt64(
                        p,
                        v,
                        buf.as_mut_ptr(),
                        cap,
                        std::ptr::null_mut(),
                        &mut status,
                    )
                }
            }
            _ => {
                let v = vm.to_double_cast(&num);
                unsafe {
                    icu::unum_formatDouble(
                        p,
                        v,
                        buf.as_mut_ptr(),
                        cap,
                        std::ptr::null_mut(),
                        &mut status,
                    )
                }
            }
        };
    }
    set_obj(&o, status, None);
    if !check(vm, &o, "Number formatting failed") {
        return Zval::Bool(false);
    }
    match utf8_of(&buf[..len.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

fn format_currency(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let amount = vm.to_double_cast(&arg(a, base));
    let currency = vm.zval_to_bytes_silent(&arg(a, base + 1));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let mut scur = utf16_of(&currency);
    if utf16_failed(&currency) {
        let code = obj_code(&o);
        super::set_error_code(vm, code);
        if !check(vm, &o, "Currency conversion to UTF-16 failed") {
            return Zval::Bool(false);
        }
    }
    scur.push(0);
    let p = fmt(&o).unwrap_or(std::ptr::null_mut());
    let mut buf = vec![0u16; BUF_SIZE];
    let mut status: i32 = U_ZERO_ERROR;
    let mut len = unsafe {
        icu::unum_formatDoubleCurrency(
            p,
            amount,
            scur.as_mut_ptr(),
            buf.as_mut_ptr(),
            BUF_SIZE as i32,
            std::ptr::null_mut(),
            &mut status,
        )
    };
    if status == super::U_BUFFER_OVERFLOW_ERROR {
        set_obj(&o, U_ZERO_ERROR, None);
        buf = vec![0u16; len.max(0) as usize];
        status = U_ZERO_ERROR;
        let cap = len;
        len = unsafe {
            icu::unum_formatDoubleCurrency(
                p,
                amount,
                scur.as_mut_ptr(),
                buf.as_mut_ptr(),
                cap,
                std::ptr::null_mut(),
                &mut status,
            )
        };
    }
    set_obj(&o, status, None);
    if !check(vm, &o, "Number formatting failed") {
        return Zval::Bool(false);
    }
    match utf8_of(&buf[..len.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

// ---- parsing ---------------------------------------------------------------------------

/// `intl_convert_utf8_offset_to_utf16`: `Err(status)` leaves the caller's
/// error code set, which `INTL_METHOD_CHECK_STATUS` turns into the failure.
fn utf8_offset_to_utf16(s: &[u8], pos: i32) -> Result<i32, i32> {
    if pos < 0 || pos as usize > s.len() {
        return Ok(pos);
    }
    let mut status: i32 = U_ZERO_ERROR;
    let mut len = 0i32;
    unsafe {
        icu::u_strFromUTF8(
            std::ptr::null_mut(),
            0,
            &mut len,
            s.as_ptr() as *const _,
            pos,
            &mut status,
        );
    }
    if status != super::U_BUFFER_OVERFLOW_ERROR && icu::u_failure(status) {
        return Err(status);
    }
    Ok(len)
}

/// `intl_convert_utf16_offset_to_utf8`.
fn utf16_offset_to_utf8(u: &[u16], pos: i32) -> i32 {
    if pos < 0 || pos > u.len() as i32 {
        return pos;
    }
    let mut pos = pos;
    if pos > 0
        && (pos as usize) < u.len()
        && (0xD800..=0xDBFF).contains(&u[pos as usize - 1])
        && (0xDC00..=0xDFFF).contains(&u[pos as usize])
    {
        pos -= 1;
    }
    match utf8_of(&u[..pos as usize]) {
        Some(v) => v.len() as i32,
        None => pos,
    }
}

fn parse(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let s = vm.zval_to_bytes_silent(&arg(a, base));
    let type_ = if has_arg(a, base + 1) {
        to_long(&arg(a, base + 1))
    } else {
        TYPE_DOUBLE
    };
    // the by-ref $offset is read before the object is fetched
    let offset_ref = match a.get(base + 2).as_deref() {
        Some(Zval::Ref(r)) => Some(r.clone()),
        _ => None,
    };
    let mut position = offset_ref
        .as_ref()
        .map(|r| vm.to_long_cast(&r.get()) as i32)
        .unwrap_or(0);
    let position_p: *mut i32 = if offset_ref.is_some() {
        &mut position
    } else {
        std::ptr::null_mut()
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let u = utf16_of(&s);
    if utf16_failed(&s) {
        let code = obj_code(&o);
        super::set_error_code(vm, code);
        if !check(vm, &o, "String conversion to UTF-16 failed") {
            return Zval::Bool(false);
        }
    }
    if offset_ref.is_some() {
        match utf8_offset_to_utf16(&s, position) {
            Ok(p) => position = p,
            Err(code) => {
                set_obj(&o, code, None);
                if !check(vm, &o, "Invalid UTF-8 offset") {
                    return Zval::Bool(false);
                }
            }
        }
    }
    let argoff = base + 2;
    let p = fmt(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;

    let out = match type_ {
        TYPE_INT32 => {
            let v =
                unsafe { icu::unum_parse(p, u.as_ptr(), u.len() as i32, position_p, &mut status) };
            Zval::Long(v as i64)
        }
        TYPE_INT64 => {
            let v = unsafe {
                icu::unum_parseInt64(p, u.as_ptr(), u.len() as i32, position_p, &mut status)
            };
            Zval::Long(v)
        }
        TYPE_DOUBLE => {
            let v = unsafe {
                icu::unum_parseDouble(p, u.as_ptr(), u.len() as i32, position_p, &mut status)
            };
            Zval::Double(v)
        }
        TYPE_CURRENCY => {
            let msg = if vm.this().is_some() {
                "cannot be NumberFormatter::TYPE_CURRENCY constant, use NumberFormatter::parseCurrency() method instead".to_string()
            } else {
                "cannot be NumberFormatter::TYPE_CURRENCY constant, use numfmt_parse_currency() function instead".to_string()
            };
            vm.arg_value_error(argoff, &msg);
            return Zval::Null;
        }
        _ => {
            vm.arg_value_error(argoff, "must be a NumberFormatter::TYPE_* constant");
            return Zval::Null;
        }
    };
    if let Some(r) = &offset_ref {
        let newpos = utf16_offset_to_utf8(&u, position);
        vm.assign_to_typed_ref(r, Zval::Long(newpos as i64));
    }
    set_obj(&o, status, None);
    if !check(vm, &o, "Number parsing failed") {
        return Zval::Bool(false);
    }
    out
}

fn parse_currency(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let s = vm.zval_to_bytes_silent(&arg(a, base));
    let currency_ref = match a.get(base + 1).as_deref() {
        Some(Zval::Ref(r)) => Some(r.clone()),
        _ => None,
    };
    let offset_ref = match a.get(base + 2).as_deref() {
        Some(Zval::Ref(r)) => Some(r.clone()),
        _ => None,
    };
    let mut position = offset_ref
        .as_ref()
        .map(|r| vm.to_long_cast(&r.get()) as i32)
        .unwrap_or(0);
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let u = utf16_of(&s);
    if utf16_failed(&s) {
        let code = obj_code(&o);
        super::set_error_code(vm, code);
        if !check(vm, &o, "String conversion to UTF-16 failed") {
            return Zval::Bool(false);
        }
    }
    let mut position_p: *mut i32 = std::ptr::null_mut();
    if offset_ref.is_some() {
        match utf8_offset_to_utf16(&s, position) {
            Ok(p) => {
                position = p;
                position_p = &mut position;
            }
            Err(code) => {
                set_obj(&o, code, None);
                if !check(vm, &o, "Invalid UTF-8 offset") {
                    return Zval::Bool(false);
                }
            }
        }
    }
    let p = fmt(&o).unwrap_or(std::ptr::null_mut());
    let mut currency = [0u16; 5];
    let mut status: i32 = U_ZERO_ERROR;
    let number = unsafe {
        icu::unum_parseDoubleCurrency(
            p,
            u.as_ptr(),
            u.len() as i32,
            position_p,
            currency.as_mut_ptr(),
            &mut status,
        )
    };
    if let Some(r) = &offset_ref {
        let newpos = utf16_offset_to_utf8(&u, position);
        vm.assign_to_typed_ref(r, Zval::Long(newpos as i64));
    }
    set_obj(&o, status, None);
    if !check(vm, &o, "Number parsing failed") {
        return Zval::Bool(false);
    }
    let clen = unsafe { icu::u_strlen(currency.as_ptr()) } as usize;
    match utf8_of(&currency[..clen]) {
        Some(v) => {
            if let Some(r) = &currency_ref {
                vm.assign_to_typed_ref(r, Zval::Str(ZStr::new(v)));
            }
            Zval::Double(number)
        }
        None => {
            if !check(vm, &o, "Currency conversion to UTF-8 failed") {
                return Zval::Bool(false);
            }
            Zval::Double(number)
        }
    }
}

// ---- attributes -----------------------------------------------------------------------

fn get_attribute(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let attr = to_long(&arg(a, base));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let p = fmt(&o).unwrap_or(std::ptr::null_mut());
    let mut out = Zval::Null;
    if INT_ATTRIBUTES.contains(&attr) {
        let v = unsafe { icu::unum_getAttribute(p, attr as i32) };
        if v == -1 {
            set_obj(&o, super::U_UNSUPPORTED_ERROR, None);
        } else {
            out = Zval::Long(v as i64);
        }
    } else if attr == ATTR_ROUNDING_INCREMENT {
        let v = unsafe { icu::unum_getDoubleAttribute(p, attr as i32) };
        if v == -1.0 {
            set_obj(&o, super::U_UNSUPPORTED_ERROR, None);
        } else {
            out = Zval::Double(v);
        }
    } else {
        set_obj(&o, super::U_UNSUPPORTED_ERROR, None);
    }
    if !check(vm, &o, "Error getting attribute value") {
        return Zval::Bool(false);
    }
    out
}

fn set_attribute(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let attr = to_long(&arg(a, base));
    let value = arg(a, base + 1);
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let p = fmt(&o).unwrap_or(std::ptr::null_mut());
    if INT_ATTRIBUTES.contains(&attr) {
        let v = vm.to_long_cast(&value);
        unsafe { icu::unum_setAttribute(p, attr as i32, v as i32) };
    } else if attr == ATTR_ROUNDING_INCREMENT {
        let v = vm.to_double_cast(&value);
        unsafe { icu::unum_setDoubleAttribute(p, attr as i32, v) };
    } else {
        set_obj(&o, super::U_UNSUPPORTED_ERROR, None);
    }
    Zval::Bool(check(vm, &o, "Error setting attribute value"))
}

fn get_text_attribute(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let attr = to_long(&arg(a, base));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let p = fmt(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let mut buf = vec![0u16; 64];
    let mut len =
        unsafe { icu::unum_getTextAttribute(p, attr as i32, buf.as_mut_ptr(), 64, &mut status) };
    if status == super::U_BUFFER_OVERFLOW_ERROR && len >= 64 {
        // the second call gets len+1 UChars so the result stays terminated
        let cap = len + 1;
        set_obj(&o, U_ZERO_ERROR, None);
        status = U_ZERO_ERROR;
        buf = vec![0u16; cap as usize];
        len = unsafe {
            icu::unum_getTextAttribute(p, attr as i32, buf.as_mut_ptr(), cap, &mut status)
        };
    }
    set_obj(&o, status, None);
    if !check(vm, &o, "Error getting attribute value") {
        return Zval::Bool(false);
    }
    match utf8_of(&buf[..len.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

fn set_text_attribute(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let attr = to_long(&arg(a, base));
    let value = vm.zval_to_bytes_silent(&arg(a, base + 1));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if utf16_failed(&value) {
        let code = obj_code(&o);
        super::set_error_code(vm, code);
        if !check(vm, &o, "Error converting attribute value to UTF-16") {
            return Zval::Bool(false);
        }
    }
    let u = utf16_of(&value);
    let p = fmt(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    unsafe { icu::unum_setTextAttribute(p, attr as i32, u.as_ptr(), u.len() as i32, &mut status) };
    set_obj(&o, status, None);
    Zval::Bool(check(vm, &o, "Error setting text attribute"))
}

fn get_symbol(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let symbol = to_long(&arg(a, base));
    if !(0..SYMBOL_COUNT).contains(&symbol) {
        super::error_set(vm, super::U_ILLEGAL_ARGUMENT_ERROR, "invalid symbol value");
        return Zval::Bool(false);
    }
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let p = fmt(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let mut buf = vec![0u16; 4];
    let mut len =
        unsafe { icu::unum_getSymbol(p, symbol as i32, buf.as_mut_ptr(), 4, &mut status) };
    if status == super::U_BUFFER_OVERFLOW_ERROR && len >= 4 {
        let cap = len + 1;
        set_obj(&o, U_ZERO_ERROR, None);
        status = U_ZERO_ERROR;
        buf = vec![0u16; cap as usize];
        len = unsafe { icu::unum_getSymbol(p, symbol as i32, buf.as_mut_ptr(), cap, &mut status) };
    }
    set_obj(&o, status, None);
    if !check(vm, &o, "Error getting symbol value") {
        return Zval::Bool(false);
    }
    match utf8_of(&buf[..len.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

fn set_symbol(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let symbol = to_long(&arg(a, base));
    let value = vm.zval_to_bytes_silent(&arg(a, base + 1));
    if !(0..SYMBOL_COUNT).contains(&symbol) {
        super::error_set(vm, super::U_ILLEGAL_ARGUMENT_ERROR, "invalid symbol value");
        return Zval::Bool(false);
    }
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if utf16_failed(&value) {
        let code = obj_code(&o);
        super::set_error_code(vm, code);
        if !check(vm, &o, "Error converting symbol value to UTF-16") {
            return Zval::Bool(false);
        }
    }
    let u = utf16_of(&value);
    let p = fmt(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    unsafe { icu::unum_setSymbol(p, symbol as i32, u.as_ptr(), u.len() as i32, &mut status) };
    set_obj(&o, status, None);
    Zval::Bool(check(vm, &o, "Error setting symbol value"))
}

fn get_pattern(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let p = fmt(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let mut buf = vec![0u16; 64];
    let mut len = unsafe { icu::unum_toPattern(p, 0, buf.as_mut_ptr(), 64, &mut status) };
    if status == super::U_BUFFER_OVERFLOW_ERROR && len >= 64 {
        let cap = len + 1;
        set_obj(&o, U_ZERO_ERROR, None);
        status = U_ZERO_ERROR;
        buf = vec![0u16; cap as usize];
        len = unsafe { icu::unum_toPattern(p, 0, buf.as_mut_ptr(), cap, &mut status) };
    }
    set_obj(&o, status, None);
    if !check(vm, &o, "Error getting formatter pattern") {
        return Zval::Bool(false);
    }
    match utf8_of(&buf[..len.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

fn set_pattern(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let value = vm.zval_to_bytes_silent(&arg(a, base));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if utf16_failed(&value) {
        let code = obj_code(&o);
        super::set_error_code(vm, code);
        if !check(vm, &o, "Error converting pattern to UTF-16") {
            return Zval::Bool(false);
        }
    }
    let u = utf16_of(&value);
    // `UParseError`: line, offset, preContext, postContext
    #[repr(C)]
    struct ParseError {
        line: i32,
        offset: i32,
        pre_context: [u16; 16],
        post_context: [u16; 16],
    }
    let mut pe = ParseError {
        line: 0,
        offset: 0,
        pre_context: [0; 16],
        post_context: [0; 16],
    };
    let p = fmt(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    unsafe {
        icu::unum_applyPattern(
            p,
            0,
            u.as_ptr(),
            u.len() as i32,
            &mut pe as *mut ParseError as *mut _,
            &mut status,
        )
    };
    set_obj(&o, status, None);
    if icu::u_failure(status) {
        let msg = format!(
            "Error setting pattern value at line {}, offset {}",
            pe.line, pe.offset
        );
        let full = format!("{}(): {msg}", vm.current_function_name());
        set_obj(&o, status, Some(full.clone()));
        super::set_custom_msg(vm, &msg);
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn get_locale(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let type_ = if has_arg(a, base) {
        to_long(&arg(a, base))
    } else {
        ULOC_ACTUAL_LOCALE
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let p = fmt(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let loc = unsafe { icu::unum_getLocaleByType(p, type_ as i32, &mut status) };
    set_obj(&o, status, None);
    if !check(vm, &o, "Error getting locale") {
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::new(if loc.is_null() {
        Vec::new()
    } else {
        unsafe { std::ffi::CStr::from_ptr(loc) }.to_bytes().to_vec()
    }))
}

/// `numfmt_get_error_code` / `numfmt_get_error_message`: they do not reset
/// the object's error, only the global one.
fn get_error_code(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some(o) = super::common_obj(vm, a) else {
        return Zval::Bool(false);
    };
    Zval::Long(obj_code(&o) as i64)
}

fn get_error_message(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let Some(o) = super::common_obj(vm, a) else {
        return Zval::Bool(false);
    };
    let (code, msg) = o
        .native(|d: &mut FmtData| (d.error.code, d.error.message.clone()))
        .unwrap_or((0, None));
    let name = icu::error_name(code);
    Zval::from(match msg {
        Some(m) => format!("{m}: {name}"),
        None => name.to_string(),
    })
}

/// `NumberFormatter`'s clone handler: `unum_clone`, or an Error when the
/// formatter was never constructed.
pub fn clone_data(vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    let p = fmt(o)?;
    if p.is_null() {
        vm.throw_error("Error", "Cannot clone uninitialized NumberFormatter");
        return Some(Extra::None);
    }
    let mut status: i32 = U_ZERO_ERROR;
    let n = unsafe { icu::unum_clone(p, &mut status) };
    if icu::u_failure(status) {
        vm.throw_error("Error", "Failed to clone NumberFormatter");
    }
    Some(Extra::Native(Box::new(FmtData {
        unum: n,
        error: Default::default(),
    })))
}

pub static NUMBER_FORMATTER: BuiltinClass = BuiltinClass {
    name: "numberformatter",
    methods: &[
        ("__construct", construct),
        ("create", create_fn),
        ("format", format),
        ("parse", parse),
        ("formatcurrency", format_currency),
        ("parsecurrency", parse_currency),
        ("setattribute", set_attribute),
        ("getattribute", get_attribute),
        ("settextattribute", set_text_attribute),
        ("gettextattribute", get_text_attribute),
        ("setsymbol", set_symbol),
        ("getsymbol", get_symbol),
        ("setpattern", set_pattern),
        ("getpattern", get_pattern),
        ("getlocale", get_locale),
        ("geterrorcode", get_error_code),
        ("geterrormessage", get_error_message),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("intl", "numfmt_create" => create_fn(
        php_param!(locale: string),
        php_param!(style: int),
        php_param!(pattern: (null|string) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"NumberFormatter"))] }]),
    php_function!("intl", "numfmt_format" => format(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"NumberFormatter"))] }]),
        php_param!(num: (int|float)),
        php_param!("type": int = ("NumberFormatter::TYPE_DEFAULT", crate::constexpr::CExpr::ClassConst { class: crate::constexpr::CClass::Named { name: crate::zval::ZStr::from_slice(b"NumberFormatter"), attr: crate::constexpr::NameAttr::NotFq }, src: crate::zval::ZStr::from_slice(b"NumberFormatter"), line: 1, name: Box::new(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"TYPE_DEFAULT")))) }))
    ) -> (false|string)),
    php_function!("intl", "numfmt_parse" => parse(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"NumberFormatter"))] }]),
        php_param!(string: string),
        php_param!("type": int = ("NumberFormatter::TYPE_DOUBLE", crate::constexpr::CExpr::ClassConst { class: crate::constexpr::CClass::Named { name: crate::zval::ZStr::from_slice(b"NumberFormatter"), attr: crate::constexpr::NameAttr::NotFq }, src: crate::zval::ZStr::from_slice(b"NumberFormatter"), line: 1, name: Box::new(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"TYPE_DOUBLE")))) })),
        php_param!(&offset: none = php_default!(null))
    ) -> (false|int|float)),
    php_function!("intl", "numfmt_format_currency" => format_currency(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"NumberFormatter"))] }]),
        php_param!(amount: float),
        php_param!(currency: string)
    ) -> (false|string)),
    php_function!("intl", "numfmt_parse_currency" => parse_currency(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"NumberFormatter"))] }]),
        php_param!(string: string),
        php_param!(&currency: none),
        php_param!(&offset: none = php_default!(null))
    ) -> (false|float)),
    php_function!("intl", "numfmt_set_attribute" => set_attribute(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"NumberFormatter"))] }]),
        php_param!(attribute: int),
        php_param!(value: (int|float))
    ) -> bool),
    php_function!("intl", "numfmt_get_attribute" => get_attribute(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"NumberFormatter"))] }]),
        php_param!(attribute: int)
    ) -> (false|int|float)),
    php_function!("intl", "numfmt_set_text_attribute" => set_text_attribute(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"NumberFormatter"))] }]),
        php_param!(attribute: int),
        php_param!(value: string)
    ) -> bool),
    php_function!("intl", "numfmt_get_text_attribute" => get_text_attribute(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"NumberFormatter"))] }]),
        php_param!(attribute: int)
    ) -> (false|string)),
    php_function!("intl", "numfmt_set_symbol" => set_symbol(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"NumberFormatter"))] }]),
        php_param!(symbol: int),
        php_param!(value: string)
    ) -> bool),
    php_function!("intl", "numfmt_get_symbol" => get_symbol(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"NumberFormatter"))] }]),
        php_param!(symbol: int)
    ) -> (false|string)),
    php_function!("intl", "numfmt_set_pattern" => set_pattern(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"NumberFormatter"))] }]),
        php_param!(pattern: string)
    ) -> bool),
    php_function!("intl", "numfmt_get_pattern" => get_pattern(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"NumberFormatter"))] }])
    ) -> (false|string)),
    php_function!("intl", "numfmt_get_locale" => get_locale(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"NumberFormatter"))] }]),
        php_param!("type": int = php_constant_default!(ULOC_ACTUAL_LOCALE))
    ) -> (false|string)),
    php_function!("intl", "numfmt_get_error_code" => get_error_code(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"NumberFormatter"))] }])
    ) -> int),
    php_function!("intl", "numfmt_get_error_message" => get_error_message(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"NumberFormatter"))] }])
    ) -> string),
];

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(FmtData, FmtData { unum: _, error: _ });
