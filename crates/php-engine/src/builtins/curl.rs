//! The curl extension (`ext/curl/interface.c`).
//!
//! One `curl::easy::Easy` lives in the `CurlHandle` object's `Extra::Native`.
//! Options the curl crate models go through it; everything else falls through
//! to `curl_easy_setopt` by the option's type tag, which is how libcurl itself
//! dispatches. Callbacks and `CURLOPT_FILE` are installed on the handle and run
//! live during `perform`: libcurl aborts the transfer the moment a callback
//! returns the wrong length, so replaying buffered chunks afterwards cannot
//! match PHP.

use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_double, c_long, c_void};
use std::rc::Rc;

use curl::easy::{Easy2, Handler};

use super::{BuiltinClass, arg, has_arg};
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::func::BuiltinFn;
use crate::object::{Extra, ZObj};
use crate::resource::ResourceKind;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

mod consts {
    include!("curl_consts.rs");
}

/// curl-sys stops at `CURLINFO_LOCAL_PORT`; the rest are libcurl's own values
/// (curl.h), verified against the reference PHP.
const CURLINFO_HTTP_VERSION: curl_sys::CURLINFO = 2_097_198;
const CURLINFO_PROXY_SSL_VERIFYRESULT: curl_sys::CURLINFO = 2_097_199;
const CURLINFO_PROTOCOL: curl_sys::CURLINFO = 2_097_200;
const CURLINFO_SCHEME: curl_sys::CURLINFO = 1_048_625;
const CURLINFO_TOTAL_TIME_T: curl_sys::CURLINFO = 6_291_506;
const CURLINFO_NAMELOOKUP_TIME_T: curl_sys::CURLINFO = 6_291_507;
const CURLINFO_CONNECT_TIME_T: curl_sys::CURLINFO = 6_291_508;
const CURLINFO_PRETRANSFER_TIME_T: curl_sys::CURLINFO = 6_291_509;
const CURLINFO_STARTTRANSFER_TIME_T: curl_sys::CURLINFO = 6_291_510;
const CURLINFO_REDIRECT_TIME_T: curl_sys::CURLINFO = 6_291_511;
const CURLINFO_APPCONNECT_TIME_T: curl_sys::CURLINFO = 6_291_512;
const CURLINFO_CONN_ID: curl_sys::CURLINFO = 6_291_520;
const CURLINFO_QUEUE_TIME_T: curl_sys::CURLINFO = 6_291_521;
const CURLINFO_POSTTRANSFER_TIME_T: curl_sys::CURLINFO = 6_291_523;
const CURLINFO_EFFECTIVE_METHOD: curl_sys::CURLINFO = 1_048_634;
const CURLINFO_CAINFO: curl_sys::CURLINFO = 1_048_637;
const CURLINFO_CAPATH: curl_sys::CURLINFO = 1_048_638;
const CURLINFO_USED_PROXY: curl_sys::CURLINFO = 2_097_218;
const CURLINFO_HTTPAUTH_USED: curl_sys::CURLINFO = 2_097_221;
const CURLINFO_PROXYAUTH_USED: curl_sys::CURLINFO = 2_097_222;
const CURLINFO_OFF_T: i64 = 0x600000;

/// PHP-only options (ext/curl/curl_arginfo.h).
const OPT_RETURNTRANSFER: i64 = 19913;
const OPT_SAFE_UPLOAD: i64 = -1;
const OPT_URL: i64 = 10002;
const OPT_HTTPHEADER: i64 = 10023;
const OPT_WRITEFUNCTION: i64 = 20011;
const OPT_HEADERFUNCTION: i64 = 20079;
const OPT_FILE: i64 = 10001;
const OPT_WRITEHEADER: i64 = 10029;
const OPT_POSTFIELDS: i64 = 10015;
const OPT_TIMEOUT: i64 = 13;
const OPT_CONNECTTIMEOUT: i64 = 78;
const OPT_SSL_VERIFYHOST: i64 = 81;
const OPT_HEADER: i64 = 42;

/// libcurl option type tags (curl.h): the low bits are the option index.
const TYPE_LONG: i64 = 0;
const TYPE_STRING: i64 = 10_000;
const TYPE_FUNCTION: i64 = 20_000;
const TYPE_OFF_T: i64 = 30_000;
const TYPE_BLOB: i64 = 40_000;

/// Where response body bytes go (`php_curl_write`).
#[derive(Clone)]
enum WriteMode {
    /// `CURLOPT_RETURNTRANSFER`: kept for curl_exec's return value
    Return(Rc<RefCell<Vec<u8>>>),
    /// `CURLOPT_FILE`: a PHP stream
    File(Rc<crate::resource::Resource>),
    /// `CURLOPT_WRITEFUNCTION`: `(handle, chunk)` callback
    Callback(Zval),
    /// libcurl's default: stdout
    Stdout,
}

/// Where response header bytes go.
#[derive(Clone)]
enum HeaderMode {
    /// `CURLOPT_HEADER`: prepended to the body
    Body,
    /// `CURLOPT_WRITEHEADER`: a PHP stream
    File(Rc<crate::resource::Resource>),
    /// `CURLOPT_HEADERFUNCTION`
    Callback(Zval),
    Ignore,
}

/// The `Easy2` handler. Callbacks run on it with `&mut self`, so it can
/// reach back into the VM; `vm` is only set while `perform` runs.
struct CurlData {
    write: WriteMode,
    header: HeaderMode,
    /// last transfer's error (`ch->err.no`)
    errno: i32,
    /// libcurl's error buffer (`CURLOPT_ERRORBUFFER`, `CURL_ERROR_SIZE + 1`)
    errbuf: Box<[u8; 257]>,
    vm: *mut Vm,
    /// the CurlHandle zval passed to callbacks
    handle: Zval,
    /// a callback threw or returned the wrong length
    failed: bool,
    /// `CURLOPT_HTTPHEADER` list; libcurl keeps the pointer, freed with the handle
    headers: *mut curl_sys::curl_slist,
    /// raw handle, so a multi handle can find this one back in its message queue
    raw: *mut curl_sys::CURL,
}

impl Drop for CurlData {
    fn drop(&mut self) {
        unsafe { curl_sys::curl_slist_free_all(self.headers) };
    }
}

impl Handler for CurlData {
    fn write(&mut self, data: &[u8]) -> Result<usize, curl::easy::WriteError> {
        if self.failed {
            return Ok(0);
        }
        Ok(self.deliver(data, true))
    }
}

impl CurlData {
    /// Deliver one body chunk. Returns the number of bytes accepted.
    fn deliver(&mut self, data: &[u8], body: bool) -> usize {
        if self.failed {
            return 0;
        }
        if !body {
            return match &self.header {
                HeaderMode::Ignore => data.len(),
                HeaderMode::Body => self.deliver(data, true),
                HeaderMode::File(_) | HeaderMode::Callback(_) => self.deliver_header(data),
            };
        }
        let vm = unsafe { &mut *self.vm };
        match &self.write {
            WriteMode::Return(buf) => {
                buf.borrow_mut().extend_from_slice(data);
                data.len()
            }
            WriteMode::File(res) => self.write_file(&res.clone(), data),
            WriteMode::Callback(cb) => self.write_callback(&cb.clone(), data),
            WriteMode::Stdout => {
                vm.output_write(data);
                data.len()
            }
        }
    }

    fn deliver_header(&mut self, data: &[u8]) -> usize {
        match &self.header {
            HeaderMode::File(res) => self.write_file(&res.clone(), data),
            HeaderMode::Callback(cb) => self.write_callback(&cb.clone(), data),
            _ => data.len(),
        }
    }

    fn write_file(&mut self, res: &Rc<crate::resource::Resource>, data: &[u8]) -> usize {
        let vm = unsafe { &mut *self.vm };
        if write_to(res, data, vm) {
            data.len()
        } else {
            self.failed = true;
            0
        }
    }

    fn write_callback(&mut self, cb: &Zval, data: &[u8]) -> usize {
        let vm = unsafe { &mut *self.vm };
        let ret = vm.call_value(cb, vec![self.handle.clone(), Zval::from(data.to_vec())]);
        if vm.exception.is_some() {
            self.failed = true;
            return 0;
        }
        let n = ret.map(|v| vm.to_long_cast(&v)).unwrap_or(0);
        if n != data.len() as i64 {
            self.failed = true;
        }
        n.max(0) as usize
    }
}

fn create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(Easy2::new(CurlData {
        write: WriteMode::Stdout,
        header: HeaderMode::Ignore,
        errno: 0,
        errbuf: Box::new([0; 257]),
        vm: std::ptr::null_mut(),
        handle: Zval::Null,
        failed: false,
        headers: std::ptr::null_mut(),
        raw: std::ptr::null_mut(),
    })))
}

fn with_easy<R>(o: &ZObj, f: impl FnOnce(&mut Easy2<CurlData>) -> R) -> Option<R> {
    match &mut *o.extra.borrow_mut() {
        Extra::Native(b) => b.downcast_mut::<Easy2<CurlData>>().map(f),
        _ => None,
    }
}

fn is_curl(o: &ZObj) -> bool {
    matches!(&*o.extra.borrow(), Extra::Native(b) if b.is::<Easy2<CurlData>>())
}

/// Argument `n` as a CurlHandle, or the engine's type error.
fn handle_arg(vm: &mut Vm, args: &[Zval], n: usize) -> Option<ZObj> {
    match arg(args, n - 1) {
        Zval::Obj(o) if is_curl(&o) => Some(o),
        other => {
            vm.arg_type_error(
                n,
                &format!("must be of type CurlHandle, {} given", other.value_name()),
            );
            None
        }
    }
}

fn new_handle(vm: &mut Vm) -> Option<ZObj> {
    let ce = vm.find_class(b"CurlHandle")?;
    Some(vm.instantiate_raw(&ce))
}

fn setopt_long(
    easy: &mut Easy2<CurlData>,
    opt: curl_sys::CURLoption,
    v: i64,
) -> curl_sys::CURLcode {
    unsafe { curl_sys::curl_easy_setopt(easy.raw(), opt, v as c_long) }
}

fn setopt_str(
    easy: &mut Easy2<CurlData>,
    opt: curl_sys::CURLoption,
    v: &CStr,
) -> curl_sys::CURLcode {
    unsafe { curl_sys::curl_easy_setopt(easy.raw(), opt, v.as_ptr()) }
}

fn setopt_ptr(
    easy: &mut Easy2<CurlData>,
    opt: curl_sys::CURLoption,
    v: *const c_void,
) -> curl_sys::CURLcode {
    unsafe { curl_sys::curl_easy_setopt(easy.raw(), opt, v) }
}

fn setopt_off(easy: &mut Easy2<CurlData>, opt: curl_sys::CURLoption, v: i64) -> curl_sys::CURLcode {
    unsafe { curl_sys::curl_easy_setopt(easy.raw(), opt, v) }
}

/// `php_curl_option_str`: strings may not contain NUL.
fn c_string(vm: &mut Vm, bytes: &[u8]) -> Option<CString> {
    match CString::new(bytes.to_vec()) {
        Ok(s) => Some(s),
        Err(_) => {
            vm.value_error(format!(
                "{}(): cURL option must not contain any null bytes",
                vm.current_function_name()
            ));
            None
        }
    }
}

/// A stream resource that can be written, with PHP's own error text.
fn writable_stream(vm: &mut Vm, v: &Zval) -> Option<Rc<crate::resource::Resource>> {
    let Zval::Resource(r) = v else {
        vm.type_error(format!(
            "{}(): supplied argument is not a valid File-Handle resource",
            vm.current_function_name()
        ));
        return None;
    };
    let ok = match &*r.kind.borrow() {
        ResourceKind::Stream(s) => s.writable,
        _ => false,
    };
    if !ok {
        vm.value_error(format!(
            "{}(): The provided file handle must be writable",
            vm.current_function_name()
        ));
        return None;
    }
    Some(r.clone())
}

fn write_to(res: &Rc<crate::resource::Resource>, data: &[u8], vm: &mut Vm) -> bool {
    let mut kind = res.kind.borrow_mut();
    match &mut *kind {
        ResourceKind::Stream(s) => s.write(data, vm).is_some(),
        _ => false,
    }
}

/// Apply one option. Returns false when it raised or libcurl rejected it.
fn apply_option(
    vm: &mut Vm,
    e: &mut Easy2<CurlData>,
    option: i64,
    value: &Zval,
    from_array: bool,
) -> bool {
    let value = value.deref();
    // PHP handles these itself; libcurl never sees them.
    match option {
        OPT_SAFE_UPLOAD => {
            if !vm.is_true(&value) {
                vm.value_error(format!(
                    "{}(): Disabling safe uploads is no longer supported",
                    vm.current_function_name()
                ));
                return false;
            }
            return true;
        }
        OPT_RETURNTRANSFER => {
            e.get_mut().write = if vm.is_true(&value) {
                WriteMode::Return(Rc::new(RefCell::new(Vec::new())))
            } else {
                WriteMode::Stdout
            };
            return true;
        }
        _ => {}
    }
    let known = option_known(option);
    if !known {
        let msg = if from_array {
            "must contain only valid cURL options"
        } else {
            "is not a valid cURL option"
        };
        vm.arg_value_error(2, msg);
        return false;
    }
    let opt = option as curl_sys::CURLoption;
    let code = match option {
        o if o == OPT_URL => {
            let Some(s) = vm.to_zstr(&value) else {
                return false;
            };
            let Some(cs) = c_string(vm, &s) else {
                return false;
            };
            setopt_str(e, opt, &cs)
        }
        o if o == OPT_HTTPHEADER => {
            let Some(arr) = value.as_arr() else {
                vm.type_error(format!(
                    "{}(): The CURLOPT_HTTPHEADER option must have an array value",
                    vm.current_function_name()
                ));
                return false;
            };
            let mut raw: *mut curl_sys::curl_slist = std::ptr::null_mut();
            for (_, v) in arr.iter() {
                let s = vm.to_zstr(&v.deref()).unwrap_or_else(ZStr::empty);
                let Some(cs) = c_string(vm, &s) else {
                    unsafe { curl_sys::curl_slist_free_all(raw) };
                    return false;
                };
                raw = unsafe { curl_sys::curl_slist_append(raw, cs.as_ptr()) };
            }
            let code = setopt_ptr(e, opt, raw as *const c_void);
            let d = e.get_mut();
            unsafe { curl_sys::curl_slist_free_all(d.headers) };
            d.headers = raw;
            code
        }
        o if o == OPT_WRITEFUNCTION => {
            e.get_mut().write = WriteMode::Callback(value.clone());
            0
        }
        o if o == OPT_HEADERFUNCTION => {
            e.get_mut().header = HeaderMode::Callback(value.clone());
            0
        }
        o if o == OPT_FILE || o == OPT_WRITEHEADER => {
            let Some(res) = writable_stream(vm, &value) else {
                return false;
            };
            if o == OPT_FILE {
                e.get_mut().write = WriteMode::File(res);
            } else {
                e.get_mut().header = HeaderMode::File(res);
            }
            0
        }
        o if o == OPT_POSTFIELDS => {
            let s = vm.to_zstr(&value).unwrap_or_else(ZStr::empty);
            // CURLOPT_POSTFIELDSIZE before CURLOPT_POSTFIELDS makes libcurl copy
            let _ = setopt_off(e, curl_sys::CURLOPT_COPYPOSTFIELDS, 0);
            let _ = setopt_off(e, curl_sys::CURLOPT_POSTFIELDSIZE, s.len() as i64);
            let ptr = if s.is_empty() {
                std::ptr::null()
            } else {
                s.as_ptr() as *const c_void
            };
            setopt_ptr(e, curl_sys::CURLOPT_COPYPOSTFIELDS, ptr)
        }
        o if o == OPT_TIMEOUT || o == OPT_CONNECTTIMEOUT => {
            setopt_long(e, opt, vm.to_long_cast(&value).max(0))
        }
        o if o == OPT_SSL_VERIFYHOST => {
            let mut l = vm.to_long_cast(&value);
            if l == 1 {
                vm.notice(
                    "curl_setopt(): CURLOPT_SSL_VERIFYHOST no longer accepts the value 1, value 2 will be used instead",
                );
                l = 2;
            }
            setopt_long(e, opt, l)
        }
        o if o == OPT_HEADER => {
            e.get_mut().header = if vm.is_true(&value) {
                HeaderMode::Body
            } else {
                HeaderMode::Ignore
            };
            0
        }
        _ => dispatch_by_type(vm, e, option, opt, &value),
    };
    code == 0
}

fn option_known(option: i64) -> bool {
    consts::CURL_CONSTANTS
        .iter()
        .any(|(n, v)| n.starts_with("CURLOPT_") && *v == option)
}

/// Generic fallback: libcurl's type tag says whether the value is a long, a
/// string or an off_t. Options that need a list, a blob or a callback are not
/// handled here.
fn dispatch_by_type(
    vm: &mut Vm,
    e: &mut Easy2<CurlData>,
    option: i64,
    opt: curl_sys::CURLoption,
    value: &Zval,
) -> curl_sys::CURLcode {
    let base = option - (option % 10_000);
    match base {
        TYPE_LONG => setopt_long(e, opt, vm.to_long_cast(value)),
        TYPE_STRING => {
            if value.is_null() {
                return setopt_ptr(e, opt, std::ptr::null());
            }
            let s = vm.to_zstr(value).unwrap_or_else(ZStr::empty);
            let Some(cs) = c_string(vm, &s) else {
                return curl_sys::CURLE_BAD_FUNCTION_ARGUMENT;
            };
            setopt_str(e, opt, &cs)
        }
        TYPE_OFF_T => setopt_off(e, opt, vm.to_long_cast(value)),
        TYPE_FUNCTION | TYPE_BLOB => {
            // shortcut: slist/blob/function options beyond HTTPHEADER and the
            // write/header callbacks are not implemented; upgrade when one is hit
            curl_sys::CURLE_UNKNOWN_OPTION
        }
        _ => curl_sys::CURLE_UNKNOWN_OPTION,
    }
}

/// The curl crate keeps `Easy2`'s raw handle in a private field, and
/// `curl_easy_duphandle` is the only way a copy keeps the options libcurl
/// stored itself. This mirrors `curl::easy::handler::Inner` (curl 0.4.51) so
/// the duplicated handle can replace the fresh one.
/// shortcut: field layout is the crate's private struct for curl 0.4.51 only;
/// if curl is bumped and Inner changes, this misreads silently (memory
/// corruption, no compile error) — re-verify against the crate source.
#[allow(dead_code)] // the fields exist to match the layout, not to be read
struct EasyInner {
    handle: *mut curl_sys::CURL,
    header_list: Option<curl::easy::List>,
    resolve_list: Option<curl::easy::List>,
    connect_to_list: Option<curl::easy::List>,
    proxy_header_list: Option<curl::easy::List>,
    form: Option<curl::easy::Form>,
    error_buf: Box<std::cell::UnsafeCell<[u8]>>,
    handler: CurlData,
}

fn inner_ptr(e: &mut Easy2<CurlData>) -> *mut EasyInner {
    // Easy2 is { inner: Box<Inner> }, so the first word is the box pointer
    unsafe { *(e as *mut Easy2<CurlData> as *mut *mut EasyInner) }
}

/// Hand `easy` the duplicated raw handle and throw away the fresh one it came
/// with. The fresh handle's callbacks point into its own memory, so cleaning it
/// up now would free that memory while the duplicate still references it; the
/// duplicate's own callbacks are reinstalled afterwards.
fn adopt_dup(easy: Box<Easy2<CurlData>>, dup: *mut curl_sys::CURL) -> Easy2<CurlData> {
    let mut easy = *easy;
    let old = std::mem::replace(&mut unsafe { &mut *inner_ptr(&mut easy) }.handle, dup);
    unsafe { curl_sys::curl_easy_cleanup(old) };
    easy.get_mut().raw = dup;
    install_callbacks(&mut easy);
    // duphandle copies the crate's callback data pointers, which still point at
    // the source handle's Inner; repoint them all at this one
    let inner = inner_ptr(&mut easy) as *const c_void;
    for opt in [
        curl_sys::CURLOPT_WRITEDATA,
        curl_sys::CURLOPT_READDATA,
        curl_sys::CURLOPT_SEEKDATA,
        curl_sys::CURLOPT_PROGRESSDATA,
        curl_sys::CURLOPT_DEBUGDATA,
        curl_sys::CURLOPT_SSL_CTX_DATA,
        curl_sys::CURLOPT_OPENSOCKETDATA,
    ] {
        setopt_ptr(&mut easy, opt, inner);
    }
    easy
}

/// `CURLOPT_HEADERFUNCTION`. The curl crate's own only accepts or rejects a
/// header, so a short callback return would be reported as a wrapped length.
/// This one returns the byte count, which is what libcurl checks.
extern "C" fn header_cb(
    buffer: *mut c_char,
    size: usize,
    nitems: usize,
    user: *mut c_void,
) -> usize {
    let len = size * nitems;
    let data = unsafe { std::slice::from_raw_parts(buffer as *const u8, len) };
    let d = unsafe { &mut (*(user as *mut EasyInner)).handler };
    d.deliver(data, false)
}

/// Point libcurl at the handle's error buffer (`CURLOPT_ERRORBUFFER`) and at
/// the header callback that reports the real byte count.
fn install_callbacks(e: &mut Easy2<CurlData>) {
    let p = e.get_mut().errbuf.as_mut_ptr();
    setopt_ptr(e, curl_sys::CURLOPT_ERRORBUFFER, p as *const c_void);
    let inner = inner_ptr(e) as *const c_void;
    setopt_ptr(
        e,
        curl_sys::CURLOPT_HEADERFUNCTION,
        header_cb as *const c_void,
    );
    setopt_ptr(e, curl_sys::CURLOPT_HEADERDATA, inner);
}

fn curl_init(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = new_handle(vm) else {
        return Zval::Bool(false);
    };
    with_easy(&o, |e| {
        e.get_mut().raw = e.raw();
        install_callbacks(e);
        // libcurl's default is unlimited; PHP caps it, and the cap changes the
        // error text for a missing URL ("No URL set" vs the generic message)
        setopt_long(e, curl_sys::CURLOPT_MAXREDIRS, 20);
    });
    if has_arg(args, 0) && !arg(args, 0).is_null() {
        let url = arg(args, 0);
        let failed = with_easy(&o, |e| {
            let opt = OPT_URL;
            !apply_option(vm, e, opt, &url, false)
        })
        .unwrap_or(true);
        if failed {
            return Zval::Bool(false);
        }
    }
    Zval::Obj(o)
}

/// `curl_copy_handle`: libcurl copies the options (`curl_easy_duphandle`), PHP
/// copies the write and header handlers. The curl crate's callbacks stay with
/// the fresh handle, so they keep delivering into the copy's own handler.
fn curl_copy_handle(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(src) = handle_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let Some(o) = new_handle(vm) else {
        return Zval::Bool(false);
    };
    let dup = with_easy(&src, |e| unsafe { curl_sys::curl_easy_duphandle(e.raw()) });
    let Some(dup) = dup.filter(|p| !p.is_null()) else {
        vm.warn("Cannot duplicate cURL handle");
        return Zval::Bool(false);
    };
    // lift the handle out so the duplicated raw handle can replace the fresh one
    let extra = std::mem::replace(&mut *o.extra.borrow_mut(), Extra::None);
    let Extra::Native(b) = extra else {
        unsafe { curl_sys::curl_easy_cleanup(dup) };
        return Zval::Bool(false);
    };
    let Some(easy) = b.downcast::<Easy2<CurlData>>().ok() else {
        unsafe { curl_sys::curl_easy_cleanup(dup) };
        return Zval::Bool(false);
    };
    *o.extra.borrow_mut() = Extra::Native(Box::new(adopt_dup(easy, dup)));
    let modes = with_easy(&src, |e| {
        let d = e.get_ref();
        (d.write.clone(), d.header.clone())
    });
    if let Some((write, header)) = modes {
        with_easy(&o, |e| {
            let d = e.get_mut();
            d.write = write;
            d.header = header;
        });
    }
    Zval::Obj(o)
}

fn curl_setopt(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let option = vm.to_long_cast(&arg(args, 1));
    let value = arg(args, 2);
    let ok = with_easy(&o, |e| apply_option(vm, e, option, &value, false)).unwrap_or(false);
    Zval::Bool(ok && vm.exception.is_none())
}

fn curl_setopt_array(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let Some(arr) = arg(args, 1).as_arr().cloned() else {
        vm.arg_type_error(2, "must be of type array");
        return Zval::Bool(false);
    };
    for (k, v) in arr.iter() {
        let option = match k {
            Key::Int(i) => *i,
            Key::Str(_) => {
                vm.arg_value_error(2, "contains an invalid cURL option");
                return Zval::Bool(false);
            }
        };
        let value = v.clone();
        let ok = with_easy(&o, |e| apply_option(vm, e, option, &value, true)).unwrap_or(false);
        if !ok || vm.exception.is_some() {
            return Zval::Bool(false);
        }
    }
    Zval::Bool(true)
}

fn curl_exec(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    // Lift the handle out of the object for the transfer: callbacks fire with
    // `&mut self` and PHP lets them call back into the same handle, which would
    // double-borrow the slot's RefCell if the Easy2 stayed in it.
    let mut easy = match std::mem::replace(&mut *o.extra.borrow_mut(), Extra::None) {
        Extra::Native(b) => match b.downcast::<Easy2<CurlData>>() {
            Ok(e) => *e,
            Err(b) => {
                *o.extra.borrow_mut() = Extra::Native(b);
                return Zval::Bool(false);
            }
        },
        other => {
            *o.extra.borrow_mut() = other;
            return Zval::Bool(false);
        }
    };
    {
        let d = easy.get_mut();
        if let WriteMode::Return(buf) = &d.write {
            buf.borrow_mut().clear();
        }
        d.errno = 0;
        d.errbuf.fill(0);
        d.failed = false;
        d.vm = vm as *mut Vm;
        d.handle = Zval::Obj(o.clone());
    }
    let result = easy.perform();
    let failed = {
        let d = easy.get_mut();
        d.vm = std::ptr::null_mut();
        d.handle = Zval::Null;
        d.failed
    };
    *o.extra.borrow_mut() = Extra::Native(Box::new(easy));
    match result {
        Ok(()) if !failed => {
            let buf = with_easy(&o, |e| match &e.get_ref().write {
                WriteMode::Return(b) => Some(b.borrow().clone()),
                _ => None,
            });
            match buf.flatten() {
                Some(b) => Zval::from(b),
                None => Zval::Bool(true),
            }
        }
        Err(err) => {
            with_easy(&o, |e| e.get_mut().errno = err.code() as i32);
            Zval::Bool(false)
        }
        // a callback rejected the data: libcurl reports success, PHP false
        Ok(()) => Zval::Bool(false),
    }
}

fn getinfo_string(easy: &Easy2<CurlData>, info: curl_sys::CURLINFO) -> Option<Option<String>> {
    unsafe {
        let mut p: *mut c_char = std::ptr::null_mut();
        if curl_sys::curl_easy_getinfo(easy.raw(), info, &mut p) != 0 {
            return None;
        }
        if p.is_null() {
            Some(None)
        } else {
            Some(Some(CStr::from_ptr(p).to_string_lossy().into_owned()))
        }
    }
}

fn getinfo_long(easy: &Easy2<CurlData>, info: curl_sys::CURLINFO) -> Option<i64> {
    unsafe {
        let mut v: c_long = 0;
        if curl_sys::curl_easy_getinfo(easy.raw(), info, &mut v) != 0 {
            return None;
        }
        Some(v as i64)
    }
}

fn getinfo_double(easy: &Easy2<CurlData>, info: curl_sys::CURLINFO) -> Option<f64> {
    unsafe {
        let mut v: c_double = 0.0;
        if curl_sys::curl_easy_getinfo(easy.raw(), info, &mut v) != 0 {
            return None;
        }
        Some(v)
    }
}

fn getinfo_off(easy: &Easy2<CurlData>, info: curl_sys::CURLINFO) -> Option<i64> {
    unsafe {
        let mut v: i64 = 0;
        if curl_sys::curl_easy_getinfo(easy.raw(), info, &mut v) != 0 {
            return None;
        }
        Some(v)
    }
}

/// `curl_getinfo` with no option: the fixed key list (interface.c:2483).
fn getinfo_all(easy: &Easy2<CurlData>) -> ZArray {
    let mut a = ZArray::new();
    // CAAS (interface.c): a NULL libcurl string becomes "", not null
    let s = |a: &mut ZArray, k: &str, info| {
        if let Some(v) = getinfo_string(easy, info) {
            a.set(Key::from(k), Zval::from(v.unwrap_or_default()));
        }
    };
    let l = |a: &mut ZArray, k: &str, info| {
        if let Some(v) = getinfo_long(easy, info) {
            a.set(Key::from(k), Zval::Long(v));
        }
    };
    let d = |a: &mut ZArray, k: &str, info| {
        if let Some(v) = getinfo_double(easy, info) {
            a.set(Key::from(k), Zval::Double(v));
        }
    };
    let o = |a: &mut ZArray, k: &str, info| {
        if let Some(v) = getinfo_off(easy, info) {
            a.set(Key::from(k), Zval::Long(v));
        }
    };
    s(&mut a, "url", curl_sys::CURLINFO_EFFECTIVE_URL);
    // content_type is null when libcurl has none, unlike the other strings
    if let Some(v) = getinfo_string(easy, curl_sys::CURLINFO_CONTENT_TYPE) {
        a.set(
            Key::from("content_type"),
            v.map(Zval::from).unwrap_or(Zval::Null),
        );
    }
    l(&mut a, "http_code", curl_sys::CURLINFO_RESPONSE_CODE);
    l(&mut a, "header_size", curl_sys::CURLINFO_HEADER_SIZE);
    l(&mut a, "request_size", curl_sys::CURLINFO_REQUEST_SIZE);
    l(&mut a, "filetime", curl_sys::CURLINFO_FILETIME);
    l(
        &mut a,
        "ssl_verify_result",
        curl_sys::CURLINFO_SSL_VERIFYRESULT,
    );
    l(&mut a, "redirect_count", curl_sys::CURLINFO_REDIRECT_COUNT);
    d(&mut a, "total_time", curl_sys::CURLINFO_TOTAL_TIME);
    d(
        &mut a,
        "namelookup_time",
        curl_sys::CURLINFO_NAMELOOKUP_TIME,
    );
    d(&mut a, "connect_time", curl_sys::CURLINFO_CONNECT_TIME);
    d(
        &mut a,
        "pretransfer_time",
        curl_sys::CURLINFO_PRETRANSFER_TIME,
    );
    d(&mut a, "size_upload", curl_sys::CURLINFO_SIZE_UPLOAD);
    d(&mut a, "size_download", curl_sys::CURLINFO_SIZE_DOWNLOAD);
    d(&mut a, "speed_download", curl_sys::CURLINFO_SPEED_DOWNLOAD);
    d(&mut a, "speed_upload", curl_sys::CURLINFO_SPEED_UPLOAD);
    d(
        &mut a,
        "download_content_length",
        curl_sys::CURLINFO_CONTENT_LENGTH_DOWNLOAD,
    );
    d(
        &mut a,
        "upload_content_length",
        curl_sys::CURLINFO_CONTENT_LENGTH_UPLOAD,
    );
    d(
        &mut a,
        "starttransfer_time",
        curl_sys::CURLINFO_STARTTRANSFER_TIME,
    );
    d(&mut a, "redirect_time", curl_sys::CURLINFO_REDIRECT_TIME);
    s(&mut a, "redirect_url", curl_sys::CURLINFO_REDIRECT_URL);
    s(&mut a, "primary_ip", curl_sys::CURLINFO_PRIMARY_IP);
    a.set(Key::from("certinfo"), Zval::new_arr());
    l(&mut a, "primary_port", curl_sys::CURLINFO_PRIMARY_PORT);
    s(&mut a, "local_ip", curl_sys::CURLINFO_LOCAL_IP);
    l(&mut a, "local_port", curl_sys::CURLINFO_LOCAL_PORT);
    l(&mut a, "http_version", CURLINFO_HTTP_VERSION);
    l(&mut a, "protocol", CURLINFO_PROTOCOL);
    l(&mut a, "ssl_verifyresult", CURLINFO_PROXY_SSL_VERIFYRESULT);
    s(&mut a, "scheme", CURLINFO_SCHEME);
    o(&mut a, "appconnect_time_us", CURLINFO_APPCONNECT_TIME_T);
    o(&mut a, "queue_time_us", CURLINFO_QUEUE_TIME_T);
    o(&mut a, "connect_time_us", CURLINFO_CONNECT_TIME_T);
    o(&mut a, "namelookup_time_us", CURLINFO_NAMELOOKUP_TIME_T);
    o(&mut a, "pretransfer_time_us", CURLINFO_PRETRANSFER_TIME_T);
    o(&mut a, "redirect_time_us", CURLINFO_REDIRECT_TIME_T);
    o(
        &mut a,
        "starttransfer_time_us",
        CURLINFO_STARTTRANSFER_TIME_T,
    );
    o(&mut a, "posttransfer_time_us", CURLINFO_POSTTRANSFER_TIME_T);
    o(&mut a, "total_time_us", CURLINFO_TOTAL_TIME_T);
    s(&mut a, "effective_method", CURLINFO_EFFECTIVE_METHOD);
    s(&mut a, "capath", CURLINFO_CAPATH);
    s(&mut a, "cainfo", CURLINFO_CAINFO);
    l(&mut a, "used_proxy", CURLINFO_USED_PROXY);
    l(&mut a, "httpauth_used", CURLINFO_HTTPAUTH_USED);
    l(&mut a, "proxyauth_used", CURLINFO_PROXYAUTH_USED);
    o(&mut a, "conn_id", CURLINFO_CONN_ID);
    a
}

fn curl_getinfo(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    if !has_arg(args, 1) || arg(args, 1).is_null() {
        return with_easy(&o, |e| Zval::arr(getinfo_all(e))).unwrap_or(Zval::Bool(false));
    }
    let option = vm.to_long_cast(&arg(args, 1));
    with_easy(&o, |e| getinfo_one(e, option)).unwrap_or(Zval::Bool(false))
}

fn getinfo_one(easy: &Easy2<CurlData>, option: i64) -> Zval {
    let info = option as curl_sys::CURLINFO;
    match option & 0xf00000 {
        // a NULL libcurl string is false here; only the no-option array turns it into ""
        x if x == curl_sys::CURLINFO_STRING as i64 => getinfo_string(easy, info)
            .and_then(|s| s.map(Zval::from))
            .unwrap_or(Zval::Bool(false)),
        x if x == curl_sys::CURLINFO_LONG as i64 => getinfo_long(easy, info)
            .map(Zval::Long)
            .unwrap_or(Zval::Bool(false)),
        x if x == curl_sys::CURLINFO_DOUBLE as i64 => getinfo_double(easy, info)
            .map(Zval::Double)
            .unwrap_or(Zval::Bool(false)),
        CURLINFO_OFF_T => getinfo_off(easy, info)
            .map(Zval::Long)
            .unwrap_or(Zval::Bool(false)),
        _ => Zval::Bool(false),
    }
}

fn curl_errno(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::Long(0);
    };
    Zval::Long(with_easy(&o, |e| e.get_ref().errno as i64).unwrap_or(0))
}

fn curl_error(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::from("");
    };
    // PHP returns the error buffer, falling back to curl_easy_strerror
    Zval::from(
        with_easy(&o, |e| {
            let d = e.get_ref();
            if d.errno == 0 {
                return String::new();
            }
            let end = d
                .errbuf
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(d.errbuf.len());
            if end > 0 {
                String::from_utf8_lossy(&d.errbuf[..end]).into_owned()
            } else {
                let p = unsafe { curl_sys::curl_easy_strerror(d.errno as curl_sys::CURLcode) };
                if p.is_null() {
                    String::new()
                } else {
                    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
                }
            }
        })
        .unwrap_or_default(),
    )
}

fn curl_strerror(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let code = vm.to_long_cast(&arg(args, 0)) as curl_sys::CURLcode;
    let p = unsafe { curl_sys::curl_easy_strerror(code) };
    if p.is_null() {
        return Zval::Null;
    }
    Zval::from(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

fn curl_reset(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::Null;
    };
    with_easy(&o, |e| {
        e.reset();
        // reset() reinstalls the curl crate's own error buffer
        install_callbacks(e);
        let d = e.get_mut();
        d.write = WriteMode::Stdout;
        d.header = HeaderMode::Ignore;
        d.errno = 0;
        d.errbuf.fill(0);
    });
    Zval::Null
}

fn curl_escape(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let s = vm.to_zstr(&arg(args, 1)).unwrap_or_else(ZStr::empty);
    Zval::from(with_easy(&o, |e| e.url_encode(&s)).unwrap_or_default())
}

fn curl_unescape(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = handle_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let s = vm.to_zstr(&arg(args, 1)).unwrap_or_else(ZStr::empty);
    let text = String::from_utf8_lossy(&s);
    Zval::from(with_easy(&o, |e| e.url_decode(&text)).unwrap_or_default())
}

fn curl_close(_vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    // no-op since PHP 8.0; the stub's #[\Deprecated] emits the warning
    Zval::Null
}

fn c_str<'a>(p: *const c_char) -> &'a str {
    if p.is_null() {
        ""
    } else {
        unsafe { CStr::from_ptr(p) }.to_str().unwrap_or("")
    }
}

fn curl_version(_vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let d = unsafe { curl_sys::curl_version_info(curl_sys::CURLVERSION_NOW) };
    if d.is_null() {
        return Zval::Bool(false);
    }
    let d = unsafe { &*d };
    let mut a = ZArray::new();
    a.set(
        Key::from("version_number"),
        Zval::Long(d.version_num as i64),
    );
    a.set(Key::from("age"), Zval::Long(d.age as i64));
    a.set(Key::from("features"), Zval::Long(d.features as i64));
    // feature_list order matches ext/curl/interface.c:1003
    let feats = [
        ("AsynchDNS", curl_sys::CURL_VERSION_ASYNCHDNS),
        ("CharConv", curl_sys::CURL_VERSION_CONV),
        ("Debug", curl_sys::CURL_VERSION_DEBUG),
        ("GSS-Negotiate", curl_sys::CURL_VERSION_GSSNEGOTIATE),
        ("IDN", curl_sys::CURL_VERSION_IDN),
        ("IPv6", curl_sys::CURL_VERSION_IPV6),
        ("krb4", curl_sys::CURL_VERSION_KERBEROS4),
        ("Largefile", curl_sys::CURL_VERSION_LARGEFILE),
        ("libz", curl_sys::CURL_VERSION_LIBZ),
        ("NTLM", curl_sys::CURL_VERSION_NTLM),
        ("NTLMWB", curl_sys::CURL_VERSION_NTLM_WB),
        ("SPNEGO", curl_sys::CURL_VERSION_SPNEGO),
        ("SSL", curl_sys::CURL_VERSION_SSL),
        ("SSPI", curl_sys::CURL_VERSION_SSPI),
        ("TLS-SRP", curl_sys::CURL_VERSION_TLSAUTH_SRP),
        ("HTTP2", curl_sys::CURL_VERSION_HTTP2),
        ("GSSAPI", 1 << 17),
        ("KERBEROS5", 1 << 18),
        ("UNIX_SOCKETS", curl_sys::CURL_VERSION_UNIX_SOCKETS),
        ("PSL", 1 << 20),
        ("HTTPS_PROXY", curl_sys::CURL_VERSION_HTTPS_PROXY),
        ("MULTI_SSL", 1 << 22),
        ("BROTLI", curl_sys::CURL_VERSION_BROTLI),
        ("ALTSVC", curl_sys::CURL_VERSION_ALTSVC),
        ("HTTP3", curl_sys::CURL_VERSION_HTTP3),
        ("UNICODE", curl_sys::CURL_VERSION_UNICODE),
        ("ZSTD", curl_sys::CURL_VERSION_ZSTD),
        ("HSTS", curl_sys::CURL_VERSION_HSTS),
        ("GSASL", curl_sys::CURL_VERSION_GSASL),
    ];
    let mut fl = ZArray::new();
    for (name, bit) in feats {
        fl.set(Key::from(name), Zval::Bool(d.features & bit != 0));
    }
    a.set(Key::from("feature_list"), Zval::arr(fl));
    a.set(
        Key::from("ssl_version_number"),
        Zval::Long(d.ssl_version_num as i64),
    );
    a.set(Key::from("version"), Zval::from(c_str(d.version)));
    a.set(Key::from("host"), Zval::from(c_str(d.host)));
    a.set(Key::from("ssl_version"), Zval::from(c_str(d.ssl_version)));
    a.set(Key::from("libz_version"), Zval::from(c_str(d.libz_version)));
    let mut protocols = ZArray::new();
    if !d.protocols.is_null() {
        let mut p = d.protocols;
        while !unsafe { *p }.is_null() {
            protocols.push(Zval::from(c_str(unsafe { *p })));
            p = unsafe { p.add(1) };
        }
    }
    a.set(Key::from("protocols"), Zval::arr(protocols));
    a.set(Key::from("ares"), Zval::from(c_str(d.ares)));
    a.set(Key::from("ares_num"), Zval::Long(d.ares_num as i64));
    a.set(Key::from("libidn"), Zval::from(c_str(d.libidn)));
    a.set(
        Key::from("iconv_ver_num"),
        Zval::Long(d.iconv_ver_num as i64),
    );
    a.set(
        Key::from("libssh_version"),
        Zval::from(c_str(d.libssh_version)),
    );
    a.set(
        Key::from("brotli_ver_num"),
        Zval::Long(d.brotli_ver_num as i64),
    );
    a.set(
        Key::from("brotli_version"),
        Zval::from(c_str(d.brotli_version)),
    );
    Zval::arr(a)
}

/// A `CurlMultiHandle`: the raw multi plus the easy handles added to it, in
/// add order (`php_curlm.easyh`).
struct MultiData {
    multi: *mut curl_sys::CURLM,
    handles: Vec<ZObj>,
    errno: i32,
}

impl Drop for MultiData {
    fn drop(&mut self) {
        unsafe { curl_sys::curl_multi_cleanup(self.multi) };
    }
}

fn create_multi(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(MultiData {
        multi: unsafe { curl_sys::curl_multi_init() },
        handles: Vec::new(),
        errno: 0,
    }))
}

fn with_multi<R>(o: &ZObj, f: impl FnOnce(&mut MultiData) -> R) -> Option<R> {
    match &mut *o.extra.borrow_mut() {
        Extra::Native(b) => b.downcast_mut::<MultiData>().map(f),
        _ => None,
    }
}

fn is_multi(o: &ZObj) -> bool {
    matches!(&*o.extra.borrow(), Extra::Native(b) if b.is::<MultiData>())
}

fn multi_arg(vm: &mut Vm, args: &[Zval], n: usize) -> Option<ZObj> {
    match arg(args, n - 1) {
        Zval::Obj(o) if is_multi(&o) => Some(o),
        other => {
            vm.arg_type_error(
                n,
                &format!(
                    "must be of type CurlMultiHandle, {} given",
                    other.value_name()
                ),
            );
            None
        }
    }
}

fn curl_multi_init(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some(ce) = vm.find_class(b"CurlMultiHandle") else {
        return Zval::Bool(false);
    };
    Zval::Obj(vm.instantiate_raw(&ce))
}

fn curl_multi_add_handle(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let (Some(m), Some(h)) = (multi_arg(vm, args, 1), handle_arg(vm, args, 2)) else {
        return Zval::Long(0);
    };
    let raw = with_easy(&h, |e| e.get_ref().raw).unwrap_or(std::ptr::null_mut());
    let code = with_multi(&m, |d| {
        let code = unsafe { curl_sys::curl_multi_add_handle(d.multi, raw) };
        d.errno = code as i32;
        if code == curl_sys::CURLM_OK {
            d.handles.push(h);
        }
        code as i64
    })
    .unwrap_or(0);
    Zval::Long(code)
}

fn curl_multi_remove_handle(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let (Some(m), Some(h)) = (multi_arg(vm, args, 1), handle_arg(vm, args, 2)) else {
        return Zval::Long(0);
    };
    let raw = with_easy(&h, |e| e.get_ref().raw).unwrap_or(std::ptr::null_mut());
    let code = with_multi(&m, |d| {
        let code = unsafe { curl_sys::curl_multi_remove_handle(d.multi, raw) };
        d.errno = code as i32;
        if code == curl_sys::CURLM_OK {
            d.handles.retain(|x| !ZObj::ptr_eq(x, &h));
        }
        code as i64
    })
    .unwrap_or(0);
    Zval::Long(code)
}

fn curl_multi_exec(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(m) = multi_arg(vm, args, 1) else {
        return Zval::Long(0);
    };
    let mut running = if let Some(Zval::Ref(r)) = args.get(1) {
        vm.to_long_cast(&r.borrow()) as i32
    } else {
        0
    };
    let code = with_multi(&m, |d| {
        let code = unsafe { curl_sys::curl_multi_perform(d.multi, &mut running) };
        d.errno = code as i32;
        code as i64
    })
    .unwrap_or(0);
    if let Some(Zval::Ref(r)) = args.get(1) {
        r.set(Zval::Long(running as i64));
    }
    Zval::Long(code)
}

fn curl_multi_select(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(m) = multi_arg(vm, args, 1) else {
        return Zval::Long(-1);
    };
    let timeout = if has_arg(args, 1) {
        vm.to_double_cast(&arg(args, 1))
    } else {
        1.0
    };
    if !(0.0..=(i32::MAX as f64 / 1000.0)).contains(&timeout) {
        vm.arg_value_error(
            2,
            &format!("must be between 0 and {}", i32::MAX as f64 / 1000.0),
        );
        return Zval::Null;
    }
    let mut numfds: i32 = 0;
    let code = with_multi(&m, |d| unsafe {
        curl_sys::curl_multi_wait(
            d.multi,
            std::ptr::null_mut(),
            0,
            (timeout * 1000.0) as i32,
            &mut numfds,
        )
    })
    .unwrap_or(curl_sys::CURLM_OK);
    if code != curl_sys::CURLM_OK {
        with_multi(&m, |d| d.errno = code as i32);
        return Zval::Long(-1);
    }
    Zval::Long(numfds as i64)
}

fn curl_multi_getcontent(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(h) = handle_arg(vm, args, 1) else {
        return Zval::Null;
    };
    with_easy(&h, |e| match &e.get_ref().write {
        WriteMode::Return(b) => Zval::from(b.borrow().clone()),
        _ => Zval::Null,
    })
    .unwrap_or(Zval::Null)
}

fn curl_multi_info_read(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(m) = multi_arg(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let mut queued: i32 = 0;
    let (msg, easy, result) = {
        let got = with_multi(&m, |d| {
            let msg = unsafe { curl_sys::curl_multi_info_read(d.multi, &mut queued) };
            if msg.is_null() {
                return None;
            }
            let msg = unsafe { &*msg };
            // curl-sys types `data` as a pointer, but it is a union and the
            // CURLcode occupies its first word
            let result = msg.data as usize as i64;
            Some((msg.msg as i64, msg.easy_handle, result))
        });
        match got {
            Some(Some(x)) => x,
            _ => return Zval::Bool(false),
        }
    };
    if let Some(Zval::Ref(r)) = args.get(1) {
        r.set(Zval::Long(queued as i64));
    }
    let handle = with_multi(&m, |d| {
        d.handles
            .iter()
            .find(|h| with_easy(h, |e| e.get_ref().raw) == Some(easy))
            .cloned()
    });
    if let Some(Some(h)) = &handle {
        // PHP stores the result so curl_errno/curl_error work after a multi transfer
        with_easy(h, |e| e.get_mut().errno = result as i32);
    }
    let mut a = ZArray::new();
    a.set(Key::from("msg"), Zval::Long(msg));
    a.set(Key::from("result"), Zval::Long(result));
    if let Some(Some(h)) = handle {
        a.set(Key::from("handle"), Zval::Obj(h));
    }
    Zval::arr(a)
}

fn curl_multi_errno(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(m) = multi_arg(vm, args, 1) else {
        return Zval::Long(0);
    };
    Zval::Long(with_multi(&m, |d| d.errno as i64).unwrap_or(0))
}

fn curl_multi_strerror(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let code = vm.to_long_cast(&arg(args, 0)) as curl_sys::CURLMcode;
    let p = unsafe { curl_sys::curl_multi_strerror(code) };
    if p.is_null() {
        return Zval::Null;
    }
    Zval::from(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

fn curl_multi_close(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(m) = multi_arg(vm, args, 1) else {
        return Zval::Null;
    };
    with_multi(&m, |d| {
        for h in d.handles.drain(..) {
            if let Some(raw) = with_easy(&h, |e| e.get_ref().raw) {
                unsafe { curl_sys::curl_multi_remove_handle(d.multi, raw) };
            }
        }
    });
    Zval::Null
}

fn unimplemented(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let name = vm.current_function_name();
    vm.plain_error(format!("{name}() is not implemented in php-rs"));
    Zval::Null
}

pub fn register(vm: &mut Vm) {
    for (name, value) in consts::CURL_CONSTANTS {
        vm.define_constant(ZStr::from(*name), Zval::Long(*value), true);
    }
}

pub static CURL_HANDLE: BuiltinClass = BuiltinClass {
    name: "curlhandle",
    methods: &[],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static CURL_MULTI_HANDLE: BuiltinClass = BuiltinClass {
    name: "curlmultihandle",
    methods: &[],
    create: Some(create_multi),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("curl_init", curl_init),
    ("curl_setopt", curl_setopt),
    ("curl_setopt_array", curl_setopt_array),
    ("curl_exec", curl_exec),
    ("curl_getinfo", curl_getinfo),
    ("curl_errno", curl_errno),
    ("curl_error", curl_error),
    ("curl_strerror", curl_strerror),
    ("curl_reset", curl_reset),
    ("curl_escape", curl_escape),
    ("curl_unescape", curl_unescape),
    ("curl_version", curl_version),
    ("curl_close", curl_close),
    ("curl_copy_handle", curl_copy_handle),
    ("curl_upkeep", unimplemented),
    ("curl_pause", unimplemented),
    ("curl_file_create", unimplemented),
    ("curl_share_init", unimplemented),
    ("curl_share_close", unimplemented),
    ("curl_share_setopt", unimplemented),
    ("curl_share_errno", unimplemented),
    ("curl_share_strerror", unimplemented),
    ("curl_multi_init", curl_multi_init),
    ("curl_multi_close", curl_multi_close),
    ("curl_multi_add_handle", curl_multi_add_handle),
    ("curl_multi_remove_handle", curl_multi_remove_handle),
    ("curl_multi_exec", curl_multi_exec),
    ("curl_multi_select", curl_multi_select),
    ("curl_multi_getcontent", curl_multi_getcontent),
    ("curl_multi_info_read", curl_multi_info_read),
    ("curl_multi_errno", curl_multi_errno),
    ("curl_multi_strerror", curl_multi_strerror),
    ("curl_multi_setopt", unimplemented),
    ("curl_multi_get_handles", unimplemented),
];
