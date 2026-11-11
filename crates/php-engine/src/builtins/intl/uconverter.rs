//! ext/intl/converter: the `UConverter` class (converter.c) and its
//! `transcode`/`convert` paths. Encoding conversion, substitution characters
//! and alias/standard enumeration are ICU's; this holds PHP's call sequencing
//! and the callback protocol subclasses use.

use super::icu::{self, U_ZERO_ERROR};
use super::{U_AMBIGUOUS_ALIAS_WARNING, U_INVALID_STATE_ERROR};
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::{BuiltinClass, arg, has_arg};

/// The `php_converter_object`. `src`/`dest` are ICU converters owned by the
/// object; `Drop` closes them like `php_converter_free_object`.
pub struct ConvData {
    pub src: *mut icu::UConverter,
    pub dest: *mut icu::UConverter,
    pub error: super::IntlError,
}

impl Drop for ConvData {
    fn drop(&mut self) {
        unsafe {
            if !self.src.is_null() {
                icu::ucnv_close(self.src);
            }
            if !self.dest.is_null() {
                icu::ucnv_close(self.dest);
            }
        }
    }
}

fn create(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(ConvData {
        src: std::ptr::null_mut(),
        dest: std::ptr::null_mut(),
        error: Default::default(),
    }))
}

/// The native state of `$this`; `None` only when the object is not a
/// UConverter.
fn this_obj(vm: &Vm) -> Option<ZObj> {
    vm.this()
}

fn ptrs(o: &ZObj) -> Option<(*mut icu::UConverter, *mut icu::UConverter)> {
    o.native(|d: &mut ConvData| (d.src, d.dest))
}

/// `THROW_UFAILURE(obj, error)`: `"returned error N: U_..."`, recorded on the
/// object (when there is one) and the global error.
fn throw_ufailure(vm: &mut Vm, obj: Option<&ZObj>, code: i32) {
    let msg = format!("returned error {code}: {}", icu::error_name(code));
    if let Some(o) = obj {
        o.native(|d: &mut ConvData| {
            d.error.code = code;
            d.error.message = Some(format!("{}(): {msg}", vm.current_function_name()));
        });
    }
    super::error_set(vm, code, &msg);
}

/// `intl_errors_reset(&objval->error)`: the instance methods clear the object's
/// error too.
fn reset_obj(vm: &mut Vm, o: &ZObj) {
    super::error_reset(vm);
    o.native(|d: &mut ConvData| {
        d.error.code = U_ZERO_ERROR;
        d.error.message = None;
    });
}

/// `php_converter_throw_failure(objval, code, msg)`: sets the object's error and
/// the global one.
fn throw_failure(vm: &mut Vm, o: &ZObj, code: i32, msg: &str) {
    super::error_set(vm, code, msg);
    o.native(|d: &mut ConvData| {
        d.error.code = code;
        d.error.message = Some(format!("{}(): {msg}", vm.current_function_name()));
    });
}

/// The encoding name ICU reports, or "(unknown)" when it cannot.
fn converter_name(cnv: *const icu::UConverter) -> String {
    let mut gerr: i32 = U_ZERO_ERROR;
    let actual = unsafe { icu::ucnv_getName(cnv, &mut gerr) };
    if icu::u_failure(gerr) || actual.is_null() {
        "(unknown)".to_string()
    } else {
        unsafe { std::ffi::CStr::from_ptr(actual) }
            .to_string_lossy()
            .into_owned()
    }
}

/// `php_converter_set_encoding` (converter.c:361). `is_src` picks the slot;
/// `obj` is `None` for `transcode`/`transcode`'s global-only reporting.
fn set_encoding(vm: &mut Vm, obj: Option<&ZObj>, is_src: bool, enc: &[u8]) -> bool {
    let c = icu::cstring(enc);
    let mut status: i32 = U_ZERO_ERROR;
    let cnv = unsafe { icu::ucnv_open(c.as_ptr(), &mut status) };
    if status == U_AMBIGUOUS_ALIAS_WARNING {
        let actual = converter_name(cnv);
        super::error_set(
            vm,
            status,
            &format!("Ambiguous encoding specified, using {actual}"),
        );
    } else if icu::u_failure(status) {
        match obj {
            Some(_) => throw_ufailure(vm, obj, status),
            None => super::error_set(
                vm,
                status,
                &format!(
                    "Error setting encoding: {status} - {}",
                    icu::error_name(status)
                ),
            ),
        }
        if !cnv.is_null() {
            unsafe { icu::ucnv_close(cnv) };
        }
        return false;
    }
    if let Some(o) = obj {
        o.native(|d: &mut ConvData| unsafe {
            let slot = if is_src { &mut d.src } else { &mut d.dest };
            if !(*slot).is_null() {
                icu::ucnv_close(*slot);
            }
            *slot = cnv;
        });
    } else if !cnv.is_null() {
        unsafe { icu::ucnv_close(cnv) };
    }
    true
}

/// `UConverter::__construct` (converter.c:522): the source converter first,
/// then the destination; a failure throws `IntlException`.
fn construct(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let dest = if has_arg(a, 0) && !arg(a, 0).is_null() {
        vm.zval_to_bytes_silent(&arg(a, 0))
    } else {
        b"utf-8".to_vec()
    };
    let src = if has_arg(a, 1) && !arg(a, 1).is_null() {
        vm.zval_to_bytes_silent(&arg(a, 1))
    } else {
        b"utf-8".to_vec()
    };
    let old_exc = vm.ext.intl.use_exceptions;
    let old_level = vm.ext.intl.error_level;
    vm.ext.intl.use_exceptions = true;
    vm.ext.intl.error_level = 0;
    super::error_reset(vm);
    let ok = set_encoding(vm, Some(&o), true, &src);
    if ok {
        set_encoding(vm, Some(&o), false, &dest);
    }
    vm.ext.intl.use_exceptions = old_exc;
    vm.ext.intl.error_level = old_level;
    Zval::Null
}

fn do_set_encoding(vm: &mut Vm, a: &mut [Zval], is_src: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    let enc = vm.zval_to_bytes_silent(&arg(a, 0));
    Zval::Bool(set_encoding(vm, Some(&o), is_src, &enc))
}

fn set_source_encoding(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    do_set_encoding(vm, a, true)
}
fn set_destination_encoding(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    do_set_encoding(vm, a, false)
}

fn do_get_encoding(vm: &mut Vm, is_src: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    let Some((src, dest)) = ptrs(&o) else {
        return Zval::Null;
    };
    let cnv = if is_src { src } else { dest };
    if cnv.is_null() {
        return Zval::Null;
    }
    let mut status: i32 = U_ZERO_ERROR;
    let name = unsafe { icu::ucnv_getName(cnv, &mut status) };
    if icu::u_failure(status) {
        throw_ufailure(vm, Some(&o), status);
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::new(
        unsafe { std::ffi::CStr::from_ptr(name) }
            .to_bytes()
            .to_vec(),
    ))
}

fn get_source_encoding(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    do_get_encoding(vm, true)
}
fn get_destination_encoding(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    do_get_encoding(vm, false)
}

fn do_get_type(vm: &mut Vm, is_src: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    let Some((src, dest)) = ptrs(&o) else {
        return Zval::Null;
    };
    let cnv = if is_src { src } else { dest };
    if cnv.is_null() {
        return Zval::Null;
    }
    Zval::Long(unsafe { icu::ucnv_getType(cnv) } as i64)
}

fn get_source_type(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    do_get_type(vm, true)
}
fn get_destination_type(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    do_get_type(vm, false)
}

fn set_subst_chars(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    let chars = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some((src, dest)) = ptrs(&o) else {
        return Zval::Null;
    };
    let mut ret = true;
    if !src.is_null() {
        let mut e: i32 = U_ZERO_ERROR;
        unsafe {
            icu::ucnv_setSubstChars(src, chars.as_ptr() as *const _, chars.len() as i8, &mut e)
        };
        if icu::u_failure(e) {
            throw_ufailure(vm, Some(&o), e);
            ret = false;
        }
    } else {
        throw_failure(
            vm,
            &o,
            U_INVALID_STATE_ERROR,
            "Source Converter has not been initialized yet",
        );
        ret = false;
    }
    if !dest.is_null() {
        let mut e: i32 = U_ZERO_ERROR;
        unsafe {
            icu::ucnv_setSubstChars(dest, chars.as_ptr() as *const _, chars.len() as i8, &mut e)
        };
        if icu::u_failure(e) {
            throw_ufailure(vm, Some(&o), e);
            ret = false;
        }
    } else {
        throw_failure(
            vm,
            &o,
            U_INVALID_STATE_ERROR,
            "Destination Converter has not been initialized yet",
        );
        ret = false;
    }
    Zval::Bool(ret)
}

fn get_subst_chars(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    let Some((src, _)) = ptrs(&o) else {
        return Zval::Null;
    };
    if src.is_null() {
        return Zval::Null;
    }
    let mut buf = [0u8; 127];
    let mut len: i8 = 127;
    let mut e: i32 = U_ZERO_ERROR;
    unsafe { icu::ucnv_getSubstChars(src, buf.as_mut_ptr() as *mut _, &mut len, &mut e) };
    if icu::u_failure(e) {
        throw_ufailure(vm, Some(&o), e);
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::new(buf[..len.max(0) as usize].to_vec()))
}

fn get_error_code(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    match this_obj(vm).and_then(|o| o.native(|d: &mut ConvData| d.error.code)) {
        Some(c) => Zval::Long(c as i64),
        None => Zval::Null,
    }
}

fn get_error_message(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some((code, msg)) = this_obj(vm)
        .and_then(|o| o.native(|d: &mut ConvData| (d.error.code, d.error.message.clone())))
    else {
        return Zval::Null;
    };
    let name = icu::error_name(code);
    Zval::from(match msg {
        Some(m) => format!("{m}: {name}"),
        None => name.to_string(),
    })
}

/// `php_converter_do_convert` (converter.c:624).
fn do_convert(
    vm: &mut Vm,
    obj: Option<&ZObj>,
    dest_cnv: *mut icu::UConverter,
    src_cnv: *mut icu::UConverter,
    src: &[u8],
) -> Option<Vec<u8>> {
    if src_cnv.is_null() || dest_cnv.is_null() {
        let msg = "Internal converters not initialized";
        match obj {
            Some(o) => throw_failure(vm, o, U_INVALID_STATE_ERROR, msg),
            None => super::error_set(vm, U_INVALID_STATE_ERROR, msg),
        }
        return None;
    }
    let report = |vm: &mut Vm, code: i32| throw_ufailure(vm, obj, code);
    let mut status: i32 = U_ZERO_ERROR;
    let need = unsafe {
        icu::ucnv_toUChars(
            src_cnv,
            std::ptr::null_mut(),
            0,
            src.as_ptr() as *const _,
            src.len() as i32,
            &mut status,
        )
    };
    if icu::u_failure(status) && status != super::U_BUFFER_OVERFLOW_ERROR {
        report(vm, status);
        return None;
    }
    let mut temp = vec![0u16; need.max(0) as usize + 1];
    status = U_ZERO_ERROR;
    let tlen = unsafe {
        icu::ucnv_toUChars(
            src_cnv,
            temp.as_mut_ptr(),
            temp.len() as i32,
            src.as_ptr() as *const _,
            src.len() as i32,
            &mut status,
        )
    };
    if icu::u_failure(status) {
        report(vm, status);
        return None;
    }
    let temp = &temp[..tlen.max(0) as usize];
    status = U_ZERO_ERROR;
    let need = unsafe {
        icu::ucnv_fromUChars(
            dest_cnv,
            std::ptr::null_mut(),
            0,
            temp.as_ptr(),
            temp.len() as i32,
            &mut status,
        )
    };
    if icu::u_failure(status) && status != super::U_BUFFER_OVERFLOW_ERROR {
        report(vm, status);
        return None;
    }
    let mut out = vec![0u8; need.max(0) as usize + 1];
    status = U_ZERO_ERROR;
    let n = unsafe {
        icu::ucnv_fromUChars(
            dest_cnv,
            out.as_mut_ptr() as *mut _,
            out.len() as i32,
            temp.as_ptr(),
            temp.len() as i32,
            &mut status,
        )
    };
    if icu::u_failure(status) {
        report(vm, status);
        return None;
    }
    out.truncate(n.max(0) as usize);
    Some(out)
}

fn convert(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    let s = vm.zval_to_bytes_silent(&arg(a, 0));
    let reverse = crate::vm::ops::truthy(&arg(a, 1));
    let Some((src, dest)) = ptrs(&o) else {
        return Zval::Null;
    };
    let (d_cnv, s_cnv) = if reverse { (src, dest) } else { (dest, src) };
    match do_convert(vm, Some(&o), d_cnv, s_cnv, &s) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

/// `UConverter::transcode` (converter.c:740): both converters are created and
/// closed per call; the options array may override the substitution chars.
fn transcode(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let s = vm.zval_to_bytes_silent(&arg(a, 0));
    let dest = vm.zval_to_bytes_silent(&arg(a, 1));
    let src = vm.zval_to_bytes_silent(&arg(a, 2));
    let options = match arg(a, 3) {
        Zval::Arr(x) => Some(x),
        _ => None,
    };
    let mut status: i32 = U_ZERO_ERROR;
    let cd = icu::cstring(&src);
    let src_cnv = unsafe { icu::ucnv_open(cd.as_ptr(), &mut status) };
    if icu::u_failure(status) {
        if !src_cnv.is_null() {
            unsafe { icu::ucnv_close(src_cnv) };
        }
        super::error_set(
            vm,
            status,
            &format!(
                "Error setting encoding: {status} - {}",
                icu::error_name(status)
            ),
        );
        return Zval::Bool(false);
    }
    let mut status: i32 = U_ZERO_ERROR;
    let cdd = icu::cstring(&dest);
    let dest_cnv = unsafe { icu::ucnv_open(cdd.as_ptr(), &mut status) };
    if icu::u_failure(status) {
        unsafe { icu::ucnv_close(src_cnv) };
        if !dest_cnv.is_null() {
            unsafe { icu::ucnv_close(dest_cnv) };
        }
        super::error_set(
            vm,
            status,
            &format!(
                "Error setting encoding: {status} - {}",
                icu::error_name(status)
            ),
        );
        return Zval::Bool(false);
    }
    let mut error: i32 = U_ZERO_ERROR;
    if let Some(opts) = &options {
        if !opts.is_empty() {
            if let Some(Zval::Str(sub)) = opts.get_str(b"from_subst").map(|v| v.deref()) {
                error = U_ZERO_ERROR;
                unsafe {
                    icu::ucnv_setSubstChars(
                        src_cnv,
                        sub.as_bytes().as_ptr() as *const _,
                        (sub.as_bytes().len() & 0x7f) as i8,
                        &mut error,
                    )
                };
            }
            if icu::u_success(error) {
                if let Some(Zval::Str(sub)) = opts.get_str(b"to_subst").map(|v| v.deref()) {
                    error = U_ZERO_ERROR;
                    unsafe {
                        icu::ucnv_setSubstChars(
                            dest_cnv,
                            sub.as_bytes().as_ptr() as *const _,
                            (sub.as_bytes().len() & 0x7f) as i8,
                            &mut error,
                        )
                    };
                }
            }
        }
    }
    let mut result = Zval::Null;
    if icu::u_success(error) {
        if let Some(v) = do_convert(vm, None, dest_cnv, src_cnv, &s) {
            result = Zval::Str(ZStr::new(v));
        }
    }
    if icu::u_failure(error) {
        throw_ufailure(vm, None, error);
        result = Zval::Bool(false);
    }
    unsafe {
        icu::ucnv_close(src_cnv);
        icu::ucnv_close(dest_cnv);
    }
    result
}

fn to_u_callback(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    default_callback(vm, a)
}
fn from_u_callback(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    default_callback(vm, a)
}

/// `php_converter_default_callback` (converter.c:64).
fn default_callback(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let reason = to_long(&arg(a, 0));
    // UCNV_UNASSIGNED / UCNV_ILLEGAL / UCNV_IRREGULAR are 0..=2
    if !(0..=2).contains(&reason) {
        return Zval::Null;
    }
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some((src, _)) = ptrs(&o) else {
        return Zval::Null;
    };
    if src.is_null() {
        throw_failure(
            vm,
            &o,
            U_INVALID_STATE_ERROR,
            "Source Converter has not been initialized yet",
        );
        set_ref_long(&arg(a, 3), U_INVALID_STATE_ERROR as i64);
        return Zval::Str(ZStr::from_slice(&[0x1A]));
    }
    let mut buf = [0u8; 127];
    let mut len: i8 = 127;
    let mut e: i32 = U_ZERO_ERROR;
    unsafe { icu::ucnv_getSubstChars(src, buf.as_mut_ptr() as *mut _, &mut len, &mut e) };
    if icu::u_failure(e) {
        throw_ufailure(vm, Some(&o), e);
        set_ref_long(&arg(a, 3), e as i64);
        return Zval::Str(ZStr::from_slice(&[0x1A]));
    }
    set_ref_long(&arg(a, 3), e as i64);
    Zval::Str(ZStr::new(buf[..len.max(0) as usize].to_vec()))
}

/// `ZEND_TRY_ASSIGN_REF_LONG`: write only when the parameter is a reference.
fn set_ref_long(v: &Zval, n: i64) {
    if let Zval::Ref(r) = v {
        r.set(Zval::Long(n));
    }
}

fn reason_text(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let r = to_long(&arg(a, 0));
    // UCNV_UNASSIGNED..UCNV_CLONE are 0..=5
    if (0..=5).contains(&r) {
        const NAMES: [&str; 6] = [
            "REASON_UNASSIGNED",
            "REASON_ILLEGAL",
            "REASON_IRREGULAR",
            "REASON_RESET",
            "REASON_CLOSE",
            "REASON_CLONE",
        ];
        return Zval::from(NAMES[r as usize]);
    }
    vm.arg_value_error(1, "must be a UConverter::REASON_* constant");
    Zval::Null
}

fn cstr_at(p: *const std::os::raw::c_char) -> Vec<u8> {
    if p.is_null() {
        Vec::new()
    } else {
        unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec()
    }
}

fn get_available(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let count = unsafe { icu::ucnv_countAvailable() };
    let mut out = crate::array::ZArray::with_capacity(count.max(0) as usize);
    for i in 0..count {
        out.push(Zval::Str(ZStr::new(cstr_at(unsafe {
            icu::ucnv_getAvailableName(i)
        }))));
    }
    Zval::arr(out)
}

fn get_aliases(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let name = vm.zval_to_bytes_silent(&arg(a, 0));
    let c = icu::cstring(&name);
    let mut status: i32 = U_ZERO_ERROR;
    let count = unsafe { icu::ucnv_countAliases(c.as_ptr(), &mut status) };
    if icu::u_failure(status) {
        throw_ufailure(vm, None, status);
        return Zval::Bool(false);
    }
    let mut out = crate::array::ZArray::with_capacity(count as usize);
    for i in 0..count {
        let mut e: i32 = U_ZERO_ERROR;
        let p = unsafe { icu::ucnv_getAlias(c.as_ptr(), i, &mut e) };
        if icu::u_failure(e) {
            throw_ufailure(vm, None, e);
            return Zval::Null;
        }
        out.push(Zval::Str(ZStr::new(cstr_at(p))));
    }
    Zval::arr(out)
}

fn get_standards(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let count = unsafe { icu::ucnv_countStandards() };
    let mut out = crate::array::ZArray::with_capacity(count as usize);
    for i in 0..count {
        let mut e: i32 = U_ZERO_ERROR;
        let p = unsafe { icu::ucnv_getStandard(i, &mut e) };
        if icu::u_failure(e) {
            throw_ufailure(vm, None, e);
            return Zval::Null;
        }
        out.push(Zval::Str(ZStr::new(cstr_at(p))));
    }
    Zval::arr(out)
}

pub static CONVERTER: BuiltinClass = BuiltinClass {
    name: "uconverter",
    methods: &[
        ("__construct", construct),
        ("toucallback", to_u_callback),
        ("fromucallback", from_u_callback),
        ("setsourceencoding", set_source_encoding),
        ("setdestinationencoding", set_destination_encoding),
        ("getsourceencoding", get_source_encoding),
        ("getdestinationencoding", get_destination_encoding),
        ("getsourcetype", get_source_type),
        ("getdestinationtype", get_destination_type),
        ("setsubstchars", set_subst_chars),
        ("getsubstchars", get_subst_chars),
        ("convert", convert),
        ("transcode", transcode),
        ("reasontext", reason_text),
        ("geterrorcode", get_error_code),
        ("geterrormessage", get_error_message),
        ("getavailable", get_available),
        ("getaliases", get_aliases),
        ("getstandards", get_standards),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

/// `UConverter` clones by `ucnv_clone`, so a clone gets its own converters.
pub fn clone_data(o: &ZObj) -> Option<Extra> {
    let Some((src, dest)) = o.native(|d: &mut ConvData| (d.src, d.dest)) else {
        return None;
    };
    let mut e: i32 = U_ZERO_ERROR;
    let nsrc = unsafe { icu::ucnv_clone(src, &mut e) };
    let ndest = if icu::u_success(e) {
        e = U_ZERO_ERROR;
        unsafe { icu::ucnv_clone(dest, &mut e) }
    } else {
        std::ptr::null_mut()
    };
    let data = ConvData {
        src: nsrc,
        dest: ndest,
        error: Default::default(),
    };
    Some(Extra::Native(Box::new(data)))
}

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    ConvData,
    ConvData {
        src: _,
        dest: _,
        error: _
    }
);
