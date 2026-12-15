//! PHP UConverter APIs over ICU, including subclass callbacks.

mod callback;
pub(in crate::builtins) use callback::park_callback;

use super::icu::{self, U_ZERO_ERROR};
use super::{U_AMBIGUOUS_ALIAS_WARNING, U_INVALID_STATE_ERROR};
use crate::args::Arguments as CallArgs;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};
use std::rc::Rc;

use super::super::{BuiltinClass, arg, has_arg};

#[derive(Clone)]
struct Converter(Rc<IcuConverter>);

struct IcuConverter {
    ptr: *mut icu::UConverter,
    active: std::cell::Cell<bool>,
}

impl IcuConverter {
    fn new(ptr: *mut icu::UConverter) -> Rc<Self> {
        Rc::new(Self {
            ptr,
            active: std::cell::Cell::new(false),
        })
    }

    fn run<R>(
        &self,
        convert: impl FnOnce(*mut icu::UConverter) -> Result<R, i32>,
    ) -> Result<R, i32> {
        if self.active.replace(true) {
            // Re-entry must not reset an ICU handle already on the stack.
            let mut status = U_ZERO_ERROR;
            let ptr = callback::silent(|| unsafe { icu::ucnv_clone(self.ptr, &mut status) });
            if ptr.is_null() {
                return Err(status);
            }
            let duplicate = Self::new(ptr);
            let result = convert(duplicate.ptr);
            // This temporary is not a PHP converter and has no close event.
            callback::silent(|| drop(duplicate));
            return result;
        }
        struct Clear<'a>(&'a std::cell::Cell<bool>);
        impl Drop for Clear<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let _clear = Clear(&self.active);
        convert(self.ptr)
    }
}

impl Drop for IcuConverter {
    fn drop(&mut self) {
        unsafe { icu::ucnv_close(self.ptr) };
    }
}

impl Converter {
    fn open(name: &[u8]) -> Result<(Self, i32), i32> {
        let name = icu::cstring(name);
        let mut status = U_ZERO_ERROR;
        let ptr = unsafe { icu::ucnv_open(name.as_ptr(), &mut status) };
        if icu::u_failure(status) || ptr.is_null() {
            if !ptr.is_null() {
                unsafe { icu::ucnv_close(ptr) };
            }
            return Err(status);
        }
        Ok((Self(IcuConverter::new(ptr)), status))
    }

    fn duplicate(&self) -> Option<Self> {
        let mut status = U_ZERO_ERROR;
        let copy = unsafe { icu::ucnv_clone(self.0.ptr, &mut status) };
        (!copy.is_null()).then(|| Self(IcuConverter::new(copy)))
    }

    fn name(&self) -> String {
        converter_name(self.0.ptr)
    }

    fn kind(&self) -> i32 {
        unsafe { icu::ucnv_getType(self.0.ptr) }
    }

    fn set_substitution(&mut self, bytes: &[u8], len: i8) -> i32 {
        let mut status = U_ZERO_ERROR;
        unsafe { icu::ucnv_setSubstChars(self.0.ptr, bytes.as_ptr().cast(), len, &mut status) };
        status
    }

    fn substitution(&self) -> Result<Vec<u8>, i32> {
        let mut buf = [0u8; 127];
        let mut len = 127;
        let mut status = U_ZERO_ERROR;
        unsafe {
            icu::ucnv_getSubstChars(self.0.ptr, buf.as_mut_ptr().cast(), &mut len, &mut status)
        };
        if icu::u_failure(status) {
            return Err(status);
        }
        Ok(buf[..len.max(0) as usize].to_vec())
    }
}

#[derive(Default)]
pub struct ConvData {
    src: Option<Converter>,
    dest: Option<Converter>,
    error: super::IntlError,
}

fn create(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(ConvData::default()))
}

fn this_obj(vm: &Vm) -> Option<ZObj> {
    vm.this()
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

/// `php_converter_set_encoding` (converter.c:361).
fn open_converter(vm: &mut Vm, obj: Option<&ZObj>, name: &[u8]) -> Option<Converter> {
    match Converter::open(name) {
        Ok((converter, status)) => {
            if status == U_AMBIGUOUS_ALIAS_WARNING {
                super::error_set(
                    vm,
                    status,
                    &format!("Ambiguous encoding specified, using {}", converter.name()),
                );
            }
            Some(converter)
        }
        Err(status) => {
            if obj.is_some() {
                throw_ufailure(vm, obj, status);
            } else {
                super::error_set(
                    vm,
                    status,
                    &format!(
                        "Error setting encoding: {status} - {}",
                        icu::error_name(status)
                    ),
                );
            }
            None
        }
    }
}

fn set_encoding(vm: &mut Vm, obj: &ZObj, is_src: bool, name: &[u8]) -> bool {
    let Some(converter) = open_converter(vm, Some(obj), name) else {
        return false;
    };
    if is_callback_object(obj)
        && let Err(status) = callback::install(converter.0.ptr)
    {
        throw_ufailure(vm, Some(obj), status);
        return false;
    }
    let old = obj.native(|data: &mut ConvData| {
        let slot = if is_src {
            &mut data.src
        } else {
            &mut data.dest
        };
        slot.replace(converter)
    });
    callback::scoped(vm, obj, || drop(old));
    true
}

fn is_converting(obj: &ZObj) -> bool {
    obj.native(|data: &mut ConvData| {
        data.src.as_ref().is_some_and(|c| c.0.active.get())
            || data.dest.as_ref().is_some_and(|c| c.0.active.get())
    })
    .unwrap_or(false)
}

/// `UConverter::__construct` (converter.c:522): the source converter first,
/// then the destination; a failure throws `IntlException`.
fn construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    if is_converting(&o) {
        throw_failure(
            vm,
            &o,
            U_INVALID_STATE_ERROR,
            "Cannot reinitialize converter while conversion is in progress",
        );
        return Zval::Null;
    }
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
    let old_exc = vm.ext.intl_mut().use_exceptions;
    let old_level = vm.ext.intl_mut().error_level;
    vm.ext.intl_mut().use_exceptions = true;
    vm.ext.intl_mut().error_level = 0;
    super::error_reset(vm);
    let ok = set_encoding(vm, &o, true, &src);
    if ok {
        set_encoding(vm, &o, false, &dest);
    }
    vm.ext.intl_mut().use_exceptions = old_exc;
    vm.ext.intl_mut().error_level = old_level;
    Zval::Null
}

fn do_set_encoding(vm: &mut Vm, a: &mut CallArgs, is_src: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    if is_converting(&o) {
        throw_failure(
            vm,
            &o,
            U_INVALID_STATE_ERROR,
            "Cannot change encoding while conversion is in progress",
        );
        return Zval::Bool(false);
    }
    let enc = vm.zval_to_bytes_silent(&arg(a, 0));
    Zval::Bool(set_encoding(vm, &o, is_src, &enc))
}

fn set_source_encoding(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    do_set_encoding(vm, a, true)
}
fn set_destination_encoding(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    do_set_encoding(vm, a, false)
}

fn do_get_encoding(vm: &mut Vm, is_src: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    o.native(|data: &mut ConvData| {
        let converter = if is_src { &data.src } else { &data.dest };
        converter
            .as_ref()
            .map(|converter| Zval::from(converter.name()))
    })
    .flatten()
    .unwrap_or(Zval::Null)
}

fn get_source_encoding(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    do_get_encoding(vm, true)
}
fn get_destination_encoding(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    do_get_encoding(vm, false)
}

fn do_get_type(vm: &mut Vm, is_src: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    o.native(|data: &mut ConvData| {
        let converter = if is_src { &data.src } else { &data.dest };
        converter
            .as_ref()
            .map(|converter| Zval::Long(i64::from(converter.kind())))
    })
    .flatten()
    .unwrap_or(Zval::Null)
}

fn get_source_type(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    do_get_type(vm, true)
}
fn get_destination_type(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    do_get_type(vm, false)
}

fn set_subst_chars(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    let chars = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(statuses) = o.native(|data: &mut ConvData| {
        [&mut data.src, &mut data.dest].map(|slot| {
            slot.as_mut()
                .map(|converter| converter.set_substitution(&chars, chars.len() as i8))
        })
    }) else {
        return Zval::Null;
    };
    let mut ok = true;
    for (status, side) in statuses.into_iter().zip(["Source", "Destination"]) {
        match status {
            None => {
                throw_failure(
                    vm,
                    &o,
                    U_INVALID_STATE_ERROR,
                    &format!("{side} Converter has not been initialized yet"),
                );
                ok = false;
            }
            Some(status) if icu::u_failure(status) => {
                throw_ufailure(vm, Some(&o), status);
                ok = false;
            }
            _ => {}
        }
    }
    Zval::Bool(ok)
}

fn source_substitution(o: &ZObj) -> Option<Result<Vec<u8>, i32>> {
    o.native(|data: &mut ConvData| data.src.as_ref().map(Converter::substitution))
        .flatten()
}

fn get_subst_chars(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    match source_substitution(&o) {
        Some(Ok(bytes)) => Zval::Str(ZStr::new(bytes)),
        Some(Err(status)) => {
            throw_ufailure(vm, Some(&o), status);
            Zval::Bool(false)
        }
        None => Zval::Null,
    }
}

fn get_error_code(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    match this_obj(vm).and_then(|o| o.native(|d: &mut ConvData| d.error.code)) {
        Some(c) => Zval::Long(c as i64),
        None => Zval::Null,
    }
}

fn get_error_message(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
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
fn do_convert(dest: &Converter, source: &Converter, src: &[u8]) -> Result<Option<Vec<u8>>, i32> {
    let Some(temp) = source.0.run(|ptr| decode_icu(ptr, src))? else {
        return Ok(None);
    };
    dest.0.run(|ptr| encode_icu(ptr, &temp))
}

fn decode_icu(src_cnv: *mut icu::UConverter, src: &[u8]) -> Result<Option<Vec<u16>>, i32> {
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
        return Err(status);
    }
    let capacity = need.max(0) as usize + 1;
    if crate::mem::demand(capacity * 2 + 2) {
        return Ok(None);
    }
    let mut temp = Vec::new();
    if temp.try_reserve_exact(capacity).is_err() {
        return Ok(None);
    }
    temp.resize(capacity, 0u16);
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
        return Err(status);
    }
    temp.truncate(tlen.max(0) as usize);
    Ok(Some(temp))
}

fn encode_icu(dest_cnv: *mut icu::UConverter, temp: &[u16]) -> Result<Option<Vec<u8>>, i32> {
    let mut status = U_ZERO_ERROR;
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
        return Err(status);
    }
    let capacity = need.max(0) as usize + 1;
    if crate::mem::demand_string(capacity + 24) {
        return Ok(None);
    }
    let mut out = Vec::new();
    if out.try_reserve_exact(capacity).is_err() {
        return Ok(None);
    }
    out.resize(capacity, 0u8);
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
        return Err(status);
    }
    out.truncate(n.max(0) as usize);
    Ok(Some(out))
}

fn convert(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    let s = vm.zval_to_bytes_silent(&arg(a, 0));
    let reverse = crate::vm::ops::truthy(&arg(a, 1));
    let pair = o
        .native(|data: &mut ConvData| {
            let (dest, source) = if reverse {
                (&data.src, &data.dest)
            } else {
                (&data.dest, &data.src)
            };
            dest.clone().zip(source.clone())
        })
        .flatten();
    let result =
        pair.map(|(dest, source)| callback::scoped(vm, &o, move || do_convert(&dest, &source, &s)));
    if vm.exception.is_some() || vm.bailout {
        return Zval::Bool(false);
    }
    match result {
        Some(Ok(Some(bytes))) => Zval::Str(ZStr::new(bytes)),
        Some(Ok(None)) => Zval::Bool(false),
        Some(Err(status)) => {
            throw_ufailure(vm, Some(&o), status);
            Zval::Bool(false)
        }
        None => {
            throw_failure(
                vm,
                &o,
                U_INVALID_STATE_ERROR,
                "Internal converters not initialized",
            );
            Zval::Bool(false)
        }
    }
}

fn transcode(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let s = vm.zval_to_bytes_silent(&arg(a, 0));
    let dest = vm.zval_to_bytes_silent(&arg(a, 1));
    let src = vm.zval_to_bytes_silent(&arg(a, 2));
    let Some(mut source) = open_converter(vm, None, &src) else {
        return Zval::Bool(false);
    };
    let Some(mut dest) = open_converter(vm, None, &dest) else {
        return Zval::Bool(false);
    };
    if let Zval::Arr(options) = arg(a, 3) {
        for (key, converter) in [
            (b"from_subst".as_slice(), &mut source),
            (b"to_subst", &mut dest),
        ] {
            if let Some(Zval::Str(sub)) = options.query_str(key, Zval::deref) {
                let status =
                    converter.set_substitution(sub.as_bytes(), (sub.as_bytes().len() & 0x7f) as i8);
                if icu::u_failure(status) {
                    throw_ufailure(vm, None, status);
                    return Zval::Bool(false);
                }
            }
        }
    }
    match do_convert(&dest, &source, &s) {
        Ok(Some(bytes)) => Zval::Str(ZStr::new(bytes)),
        Ok(None) => Zval::Null,
        Err(status) => {
            throw_ufailure(vm, None, status);
            Zval::Null
        }
    }
}

fn to_u_callback(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    default_callback(vm, a)
}
fn from_u_callback(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    default_callback(vm, a)
}

/// `php_converter_default_callback` (converter.c:64).
fn default_callback(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let reason = to_long(&arg(a, 0));
    // UCNV_UNASSIGNED / UCNV_ILLEGAL / UCNV_IRREGULAR are 0..=2
    if !(0..=2).contains(&reason) {
        return Zval::Null;
    }
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let (bytes, status) = match source_substitution(&o) {
        Some(Ok(bytes)) => {
            set_ref_long(a.get(3).as_deref(), i64::from(U_ZERO_ERROR));
            return Zval::Str(ZStr::new(bytes));
        }
        Some(Err(status)) => {
            throw_ufailure(vm, Some(&o), status);
            (0x1A, status)
        }
        None => {
            throw_failure(
                vm,
                &o,
                U_INVALID_STATE_ERROR,
                "Source Converter has not been initialized yet",
            );
            (0x1A, U_INVALID_STATE_ERROR)
        }
    };
    set_ref_long(a.get(3).as_deref(), i64::from(status));
    Zval::Str(ZStr::from_slice(&[bytes]))
}

/// `ZEND_TRY_ASSIGN_REF_LONG`: write only when the parameter is a reference.
fn set_ref_long(v: Option<&Zval>, n: i64) {
    if let Some(Zval::Ref(r)) = v {
        r.set(Zval::Long(n));
    }
}

fn reason_text(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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

fn get_available(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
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

fn get_aliases(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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

fn get_standards(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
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

pub(crate) fn is_callback_object(o: &ZObj) -> bool {
    o.ce().is_subclass_of_name(b"uconverter")
        && !o.ce().name.as_bytes().eq_ignore_ascii_case(b"uconverter")
}

fn close_callbacks(vm: &mut Vm, o: &ZObj) {
    if let Some((source, dest)) =
        o.native(|data: &mut ConvData| (data.src.take(), data.dest.take()))
    {
        callback::scoped(vm, o, || {
            drop(source);
            drop(dest);
        });
    }
}

/// `UConverter` clones by `ucnv_clone`, so a clone gets its own converters.
pub fn clone_data(vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    let (source, dest) = o.native(|data: &mut ConvData| (data.src.clone(), data.dest.clone()))?;
    let (src, dest) = callback::scoped(vm, o, move || {
        let src = source.as_ref().and_then(Converter::duplicate);
        let dest = src
            .as_ref()
            .and_then(|_| dest.as_ref().and_then(Converter::duplicate));
        (src, dest)
    });
    if (src.is_none() || dest.is_none()) && vm.exception.is_none() {
        vm.plain_error("Failed to clone UConverter");
    }
    Some(Extra::Native(Box::new(ConvData {
        src,
        dest,
        error: Default::default(),
    })))
}

impl crate::object::NativeData for ConvData {
    fn destructor(&self) -> Option<crate::object::NativeDestructor> {
        Some(close_callbacks)
    }

    fn trace(&self, _: &mut dyn FnMut(&Zval)) {
        // Owns native handles and scalars only.
        let Self {
            src: _,
            dest: _,
            error: _,
        } = self;
    }
}
