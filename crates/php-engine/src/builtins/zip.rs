//! ext/zip (`ext/zip/php_zip.c`, `ext/zip/zip_stream.c`).
//!
//! Archive parsing and writing is libzip's: the phpt suite asserts byte-identical
//! re-writing (`md5_file` before/after `unchange*`) and libzip's own error
//! strings, so the container is never reimplemented here.

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use crate::args::Arguments as CallArgs;
use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_double, c_int, c_void};
use std::rc::Rc;

use super::{BuiltinClass, arg, this_obj};
use crate::array::{ArraySnapshot, Key, ZArray};
use crate::object::{Extra, ZObj};
use crate::resource::{ResourceKind, StreamData, make_resource};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// `MAXPATHLEN` (main/php.h: PATH_MAX).
const MAXPATHLEN: usize = libc::PATH_MAX as usize;

/// libzip 1.12 bindings (`<zip.h>`). Only what php_zip.c calls.
mod ffi {
    use std::os::raw::{c_char, c_double, c_int, c_void};

    pub type zip_uint8_t = u8;
    pub type zip_uint16_t = u16;
    pub type zip_uint32_t = u32;
    pub type zip_uint64_t = u64;
    pub type zip_int8_t = i8;
    pub type zip_int32_t = i32;
    pub type zip_int64_t = i64;
    pub type zip_flags_t = u32;

    #[repr(C)]
    pub struct zip_t {
        _p: [u8; 0],
    }
    #[repr(C)]
    pub struct zip_file_t {
        _p: [u8; 0],
    }
    #[repr(C)]
    pub struct zip_source_t {
        _p: [u8; 0],
    }
    /// `struct zip_error` (zip.h:373) — sized: `getStatusString` builds one by
    /// hand from the saved codes.
    #[repr(C)]
    pub struct zip_error_t {
        pub zip_err: c_int,
        pub sys_err: c_int,
        pub str_: *mut c_char,
    }

    /// `struct zip_stat` (zip.h), layout checked against the linked library.
    #[repr(C)]
    pub struct zip_stat {
        pub valid: zip_uint64_t,
        pub name: *const c_char,
        pub index: zip_uint64_t,
        pub size: zip_uint64_t,
        pub comp_size: zip_uint64_t,
        pub mtime: i64,
        pub crc: zip_uint32_t,
        pub comp_method: zip_uint16_t,
        pub encryption_method: zip_uint16_t,
        pub flags: zip_uint32_t,
    }

    pub type zip_progress_cb = extern "C" fn(*mut zip_t, c_double, *mut c_void);
    pub type zip_cancel_cb = extern "C" fn(*mut zip_t, *mut c_void) -> c_int;
    pub type zip_free_cb = extern "C" fn(*mut c_void);

    unsafe extern "C" {
        pub safe fn zip_open(path: *const c_char, flags: c_int, errp: *mut c_int) -> *mut zip_t;
        pub fn zip_close(za: *mut zip_t) -> c_int;
        pub fn zip_discard(za: *mut zip_t);
        pub fn zip_get_error(za: *mut zip_t) -> *mut zip_error_t;
        pub fn zip_error_init(err: *mut zip_error_t);
        pub fn zip_error_fini(err: *mut zip_error_t);
        pub fn zip_error_set(err: *mut zip_error_t, ze: c_int, se: c_int);
        pub fn zip_error_code_zip(err: *const zip_error_t) -> c_int;
        pub fn zip_error_code_system(err: *const zip_error_t) -> c_int;
        pub fn zip_error_strerror(err: *mut zip_error_t) -> *const c_char;
        pub fn zip_strerror(za: *mut zip_t) -> *const c_char;
        pub fn zip_error_clear(za: *mut zip_t);
        pub fn zip_get_num_entries(za: *mut zip_t, flags: zip_flags_t) -> zip_int64_t;
        pub fn zip_stat(
            za: *mut zip_t,
            name: *const c_char,
            flags: zip_flags_t,
            sb: *mut zip_stat,
        ) -> c_int;
        pub fn zip_stat_index(
            za: *mut zip_t,
            index: zip_uint64_t,
            flags: zip_flags_t,
            sb: *mut zip_stat,
        ) -> c_int;
        pub fn zip_name_locate(
            za: *mut zip_t,
            name: *const c_char,
            flags: zip_flags_t,
        ) -> zip_int64_t;
        pub fn zip_get_name(
            za: *mut zip_t,
            index: zip_uint64_t,
            flags: zip_flags_t,
        ) -> *const c_char;
        pub fn zip_fopen(
            za: *mut zip_t,
            name: *const c_char,
            flags: zip_flags_t,
        ) -> *mut zip_file_t;
        pub fn zip_fopen_index(
            za: *mut zip_t,
            index: zip_uint64_t,
            flags: zip_flags_t,
        ) -> *mut zip_file_t;
        pub fn zip_fread(zf: *mut zip_file_t, buf: *mut c_void, n: zip_uint64_t) -> zip_int64_t;
        pub fn zip_fseek(zf: *mut zip_file_t, off: zip_int64_t, whence: c_int) -> zip_int8_t;
        pub fn zip_ftell(zf: *mut zip_file_t) -> zip_int64_t;
        pub fn zip_fclose(zf: *mut zip_file_t) -> c_int;
        pub fn zip_file_is_seekable(zf: *mut zip_file_t) -> c_int;
        pub fn zip_file_get_error(zf: *mut zip_file_t) -> *mut zip_error_t;
        pub fn zip_file_add(
            za: *mut zip_t,
            name: *const c_char,
            src: *mut zip_source_t,
            flags: zip_flags_t,
        ) -> zip_int64_t;
        pub fn zip_dir_add(za: *mut zip_t, name: *const c_char, flags: zip_flags_t) -> zip_int64_t;
        pub fn zip_file_replace(
            za: *mut zip_t,
            index: zip_uint64_t,
            src: *mut zip_source_t,
            flags: zip_flags_t,
        ) -> c_int;
        pub fn zip_source_buffer(
            za: *mut zip_t,
            data: *const c_void,
            len: zip_uint64_t,
            freep: c_int,
        ) -> *mut zip_source_t;
        pub fn zip_source_file(
            za: *mut zip_t,
            name: *const c_char,
            start: zip_uint64_t,
            len: zip_int64_t,
        ) -> *mut zip_source_t;
        pub fn zip_source_filep(
            za: *mut zip_t,
            f: *mut libc::FILE,
            start: zip_uint64_t,
            len: zip_int64_t,
        ) -> *mut zip_source_t;
        pub fn zip_source_free(src: *mut zip_source_t);
        pub fn zip_delete(za: *mut zip_t, index: zip_uint64_t) -> c_int;
        pub fn zip_file_rename(
            za: *mut zip_t,
            index: zip_uint64_t,
            name: *const c_char,
            flags: zip_flags_t,
        ) -> c_int;
        pub fn zip_unchange(za: *mut zip_t, index: zip_uint64_t) -> c_int;
        pub fn zip_unchange_all(za: *mut zip_t) -> c_int;
        pub fn zip_unchange_archive(za: *mut zip_t) -> c_int;
        pub fn zip_set_archive_comment(
            za: *mut zip_t,
            comment: *const c_char,
            len: zip_uint16_t,
        ) -> c_int;
        pub fn zip_get_archive_comment(
            za: *mut zip_t,
            lenp: *mut c_int,
            flags: zip_flags_t,
        ) -> *const c_char;
        pub fn zip_set_archive_flag(za: *mut zip_t, flag: zip_flags_t, value: c_int) -> c_int;
        pub fn zip_get_archive_flag(za: *mut zip_t, flag: zip_flags_t, flags: zip_flags_t)
        -> c_int;
        pub fn zip_file_get_comment(
            za: *mut zip_t,
            index: zip_uint64_t,
            lenp: *mut zip_uint32_t,
            flags: zip_flags_t,
        ) -> *const c_char;
        pub fn zip_file_set_comment(
            za: *mut zip_t,
            index: zip_uint64_t,
            comment: *const c_char,
            len: zip_uint16_t,
            flags: zip_flags_t,
        ) -> c_int;
        pub fn zip_file_set_mtime(
            za: *mut zip_t,
            index: zip_uint64_t,
            mtime: i64,
            flags: zip_flags_t,
        ) -> c_int;
        pub fn zip_file_get_external_attributes(
            za: *mut zip_t,
            index: zip_uint64_t,
            flags: zip_flags_t,
            opsys: *mut zip_uint8_t,
            attr: *mut zip_uint32_t,
        ) -> c_int;
        pub fn zip_file_set_external_attributes(
            za: *mut zip_t,
            index: zip_uint64_t,
            flags: zip_flags_t,
            opsys: zip_uint8_t,
            attr: zip_uint32_t,
        ) -> c_int;
        pub fn zip_set_file_compression(
            za: *mut zip_t,
            index: zip_uint64_t,
            method: zip_int32_t,
            flags: zip_uint32_t,
        ) -> c_int;
        pub fn zip_file_set_encryption(
            za: *mut zip_t,
            index: zip_uint64_t,
            method: zip_uint16_t,
            password: *const c_char,
        ) -> c_int;
        pub fn zip_set_default_password(za: *mut zip_t, password: *const c_char) -> c_int;
        pub fn zip_register_progress_callback_with_state(
            za: *mut zip_t,
            precision: c_double,
            cb: Option<zip_progress_cb>,
            ud_free: Option<zip_free_cb>,
            ud: *mut c_void,
        ) -> c_int;
        pub fn zip_register_cancel_callback_with_state(
            za: *mut zip_t,
            cb: Option<zip_cancel_cb>,
            ud_free: Option<zip_free_cb>,
            ud: *mut c_void,
        ) -> c_int;
        pub fn zip_compression_method_supported(method: zip_int32_t, compress: c_int) -> c_int;
        pub fn zip_encryption_method_supported(method: zip_uint16_t, encode: c_int) -> c_int;
        pub fn zip_libzip_version() -> *const c_char;
    }
}

use ffi::*;

// libzip flags (zip.h).
const ZIP_CREATE: c_int = 1;
const ZIP_EXCL: c_int = 2;
const ZIP_CHECKCONS: c_int = 4;
const ZIP_TRUNCATE: c_int = 8;
const ZIP_RDONLY: c_int = 16;
/// libzip reads a buffer source until the archive is closed, so php_zip keeps
/// every `addFromString` payload alive on the archive.
const ZIP_FL_ENC_RAW: zip_flags_t = 64;
/// php_zip.h's own flag: `addFile` opens the file now instead of at close.
const ZIP_FL_OPEN_FILE_NOW: zip_flags_t = 1 << 30;
const ZIP_EM_NONE: u16 = 0;

/// `zip_stat.name` as bytes.
fn stat_name(sb: &zip_stat) -> Option<Vec<u8>> {
    if sb.name.is_null() {
        return None;
    }
    Some(unsafe { CStr::from_ptr(sb.name) }.to_bytes().to_vec())
}

/// A NUL-terminated copy of a PHP string, as C sees it: an embedded NUL ends it.
fn cstr(b: &[u8]) -> CString {
    CString::new(
        b.iter()
            .copied()
            .take_while(|&c| c != 0)
            .collect::<Vec<u8>>(),
    )
    .unwrap_or_default()
}

fn to_str(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        String::from_utf8_lossy(unsafe { CStr::from_ptr(p) }.to_bytes()).into_owned()
    }
}

fn bytes_at(p: *const c_char, len: usize) -> Vec<u8> {
    if p.is_null() {
        return Vec::new();
    }
    unsafe { std::slice::from_raw_parts(p.cast::<u8>(), len) }.to_vec()
}

// ---- archive state -----------------------------------------------------------

/// `php_zip_archive` (php_zip.h:56): shared by a ZipArchive and the streams it
/// hands out, so a stream keeps the `zip_t` alive past the object.
pub struct Archive {
    za: *mut zip_t,
    /// The archive is inside libzip close or is reporting its close error.
    closing: bool,
    /// payloads `addFromString` handed to libzip; never moved while the archive
    /// lives (a `Box<[u8]>` keeps its address)
    buffers: Vec<Box<[u8]>>,
    cb: Box<CbState>,
}

/// State libzip hands back to the progress/cancel trampolines. The `Box` never
/// moves, so `&mut *cb` stays a valid callback state for the archive's life;
/// libzip's own free callback is a no-op (PHP does the same and frees at
/// archive release).
pub struct CbState {
    vm: *mut c_void,
    progress: Option<Zval>,
    cancel: Option<Zval>,
}

extern "C" fn progress_trampoline(_za: *mut zip_t, state: c_double, ud: *mut c_void) {
    let cb = unsafe { &mut *(ud as *mut CbState) };
    if cb.vm.is_null() {
        return;
    }
    let vm = unsafe { &mut *cb.vm.cast::<Vm<'_>>() };
    if let Some(f) = cb.progress.clone() {
        let _ = vm.call_value(&f, vec![Zval::Double(state)]);
    }
}

extern "C" fn cancel_trampoline(_za: *mut zip_t, ud: *mut c_void) -> c_int {
    let cb = unsafe { &mut *(ud as *mut CbState) };
    if cb.vm.is_null() {
        return 0;
    }
    let vm = unsafe { &mut *cb.vm.cast::<Vm<'_>>() };
    let Some(f) = cb.cancel.clone() else {
        return 0;
    };
    let Some(ret) = vm.call_value(&f, Vec::new()) else {
        // an exception was thrown: cancel
        return -1;
    };
    let ret = ret.deref();
    match try_long(&ret) {
        Some(n) => n as c_int,
        None => {
            vm.type_error(format!(
                "Return value of callback provided to ZipArchive::registerCancelCallback() \
                 must be of type int, {} returned",
                ret.value_name()
            ));
            -1
        }
    }
}

extern "C" fn no_free(_ud: *mut c_void) {}

/// `zval_try_get_long`
fn try_long(v: &Zval) -> Option<i64> {
    match v {
        Zval::Long(i) => Some(*i),
        Zval::Null | Zval::Bool(false) => Some(0),
        Zval::Bool(true) => Some(1),
        Zval::Double(d) => Some(*d as i64),
        Zval::Str(s) => crate::vm::ops::is_numeric_str(s.as_bytes(), true).map(|n| match n.num {
            crate::vm::ops::Num::Long(i) => i,
            crate::vm::ops::Num::Double(d) => d as i64,
        }),
        _ => None,
    }
}

impl Archive {
    fn new(za: *mut zip_t) -> Archive {
        Archive {
            za,
            closing: false,
            buffers: Vec::new(),
            cb: Box::new(CbState {
                vm: std::ptr::null_mut(),
                progress: None,
                cancel: None,
            }),
        }
    }
    fn za(&self) -> *mut zip_t {
        self.za
    }

    fn release(&mut self, mut vm: Option<&mut Vm>) {
        if !self.za.is_null() {
            self.closing = true;
            if let Some(vm) = vm.as_deref_mut() {
                self.cb.vm = std::ptr::from_mut(vm).cast();
            }
            // php_zip_archive_release: a failing close discards the archive
            if unsafe { zip_close(self.za) } != 0 {
                if let Some(vm) = vm {
                    let msg = to_str(unsafe { zip_strerror(self.za) });
                    vm.warn(format!("Cannot destroy the zip context: {msg}"));
                }
                unsafe { zip_discard(self.za) };
            }
            self.za = std::ptr::null_mut();
            self.cb.vm = std::ptr::null_mut();
        }
    }
}

impl Drop for Archive {
    fn drop(&mut self) {
        self.release(None);
    }
}

/// `ze_zip_object`.
pub struct ZipObj {
    archive: Option<Rc<RefCell<Archive>>>,
    filename: Option<Vec<u8>>,
    last_id: i64,
    err_zip: c_int,
    err_sys: c_int,
}

fn create(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(ZipObj {
        archive: None,
        filename: None,
        last_id: -1,
        err_zip: 0,
        err_sys: 0,
    }))
}

fn with_obj<R>(o: &ZObj, f: impl FnOnce(&mut ZipObj) -> R) -> Option<R> {
    o.native::<ZipObj, R>(f)
}

/// The object's archive, plus the VM pointer the callbacks need. `None` when the
/// object holds no archive, which every caller turns into the ValueError.
fn with_za<R>(vm: &mut Vm, o: &ZObj, f: impl FnOnce(&mut Vm, *mut zip_t) -> R) -> Option<R> {
    with_obj(o, |d| {
        let a = d.archive.clone()?;
        let za = a.borrow().za();
        if za.is_null() {
            return None;
        }
        a.borrow_mut().cb.vm = std::ptr::from_mut(vm).cast();
        let r = f(vm, za);
        a.borrow_mut().cb.vm = std::ptr::null_mut();
        Some(r)
    })
    .flatten()
}

fn archive_for_mutation(vm: &mut Vm, o: &ZObj) -> Option<Rc<RefCell<Archive>>> {
    let archive = with_obj(o, |d| d.archive.clone()).flatten();
    let Some(archive) = archive.filter(|a| !a.borrow().za().is_null()) else {
        vm.value_error("Invalid or uninitialized Zip object");
        return None;
    };
    if archive.borrow().closing {
        vm.throw_error("Error", "Already being closed");
        return None;
    }
    Some(archive)
}

fn za_for_mutation(vm: &mut Vm, o: &ZObj) -> Option<*mut zip_t> {
    archive_for_mutation(vm, o).map(|archive| archive.borrow().za())
}

/// The `ZIP_FROM_OBJECT` macro: missing archive means this ValueError.
fn za_or_err(vm: &mut Vm, o: &ZObj) -> Option<*mut zip_t> {
    let za = with_obj(o, |d| d.archive.clone())
        .flatten()
        .map(|a| a.borrow().za());
    match za {
        Some(p) if !p.is_null() => Some(p),
        _ => {
            vm.value_error("Invalid or uninitialized Zip object");
            None
        }
    }
}

/// `php_zip_status`: the open archive's error, or the codes saved by `close()`.
fn zip_status(d: &ZipObj) -> i64 {
    match &d.archive {
        Some(a) if !a.borrow().za().is_null() => {
            let za = a.borrow().za();
            unsafe {
                let e = zip_get_error(za);
                let c = zip_error_code_zip(e);
                zip_error_fini(e);
                c as i64
            }
        }
        _ => d.err_zip as i64,
    }
}

fn zip_status_sys(d: &ZipObj) -> i64 {
    match &d.archive {
        Some(a) if !a.borrow().za().is_null() => {
            let za = a.borrow().za();
            unsafe {
                let e = zip_get_error(za);
                let c = zip_error_code_system(e);
                zip_error_fini(e);
                c as i64
            }
        }
        _ => d.err_sys as i64,
    }
}

// ---- virtual property handlers (php_zip.c:790) --------------------------------

/// `php_zip_register_prop_handler` order: lastId, status, statusSys, numFiles,
/// filename, comment. `Some` means the store answered.
pub fn read_property(vm: &mut Vm, o: &ZObj, name: &ZStr) -> Option<Zval> {
    let _ = vm;
    let n = name.as_bytes();
    if !o.ce().is_subclass_of_name(b"ziparchive") {
        return None;
    }
    match n {
        b"lastId" | b"status" | b"statusSys" | b"numFiles" => Some(Zval::Long(
            with_obj(o, |d| match n {
                b"lastId" => d.last_id,
                b"status" => zip_status(d),
                b"statusSys" => zip_status_sys(d),
                _ => match &d.archive {
                    Some(a) if !a.borrow().za().is_null() => unsafe {
                        let za = a.borrow().za();

                        zip_get_num_entries(za, 0)
                    },
                    _ => 0,
                },
            })
            .unwrap_or(0),
        )),
        b"filename" => Some(Zval::Str(ZStr::from_slice(
            &with_obj(o, |d| d.filename.clone().unwrap_or_default()).unwrap_or_default(),
        ))),
        b"comment" => {
            let c = with_obj(o, |d| {
                let a = d.archive.clone()?;
                let za = a.borrow().za();
                if za.is_null() {
                    return Some(Vec::new());
                }
                let mut len: c_int = 0;
                let p = unsafe { zip_get_archive_comment(za, &mut len, 0) };
                if p.is_null() {
                    return None;
                }
                Some(bytes_at(p, len.max(0) as usize))
            })
            .flatten();
            match c {
                Some(b) => Some(Zval::Str(ZStr::from_slice(&b))),
                // a NULL comment reads as the empty string (php_zip_property_reader)
                None => Some(Zval::Str(ZStr::from(""))),
            }
        }
        _ => None,
    }
}

/// A property `php_zip_get_properties` overwrites from its handler on every
/// access, so a value written into the property table never sticks.
pub fn is_handler_prop(o: &ZObj, name: &ZStr) -> bool {
    o.ce().is_subclass_of_name(b"ziparchive")
        && matches!(
            name.as_bytes(),
            b"lastId" | b"status" | b"statusSys" | b"numFiles" | b"filename" | b"comment"
        )
}

/// `php_zip_write_property`: true when `name` is a read-only handler property
/// (the caller turns that into the Error).
pub fn write_property(vm: &mut Vm, o: &ZObj, name: &ZStr) -> bool {
    if !o.ce().is_subclass_of_name(b"ziparchive") {
        return false;
    }
    if !matches!(
        name.as_bytes(),
        b"lastId" | b"status" | b"statusSys" | b"numFiles" | b"filename" | b"comment"
    ) {
        return false;
    }
    vm.throw_error(
        "Error",
        format!(
            "Cannot write read-only property {}::${}",
            o.ce().name.to_string_lossy(),
            name.to_string_lossy()
        ),
    );
    true
}

/// `php_zip_has_property` (`type`: 0 = isset, 1 = empty, 2 = property_exists).
pub fn has_property(vm: &mut Vm, o: &ZObj, name: &ZStr, empty: bool) -> Option<bool> {
    if !o.ce().is_subclass_of_name(b"ziparchive") {
        return None;
    }
    if !matches!(
        name.as_bytes(),
        b"lastId" | b"status" | b"statusSys" | b"numFiles" | b"filename" | b"comment"
    ) {
        return None;
    }
    if empty {
        // empty(): truthiness of the value
        let v = read_property(vm, o, name)?;
        return Some(!crate::vm::ops::truthy(&v));
    }
    // isset(): non-null; property_exists: always true
    let v = read_property(vm, o, name)?;
    Some(!v.deref().is_null())
}

/// `php_zip_get_properties`: std props first, then the virtual handlers land
/// in the table `var_dump`/`get_object_vars` read.
pub fn object_properties(vm: &mut Vm, o: &ZObj, _for_debug: bool) -> Option<ZArray> {
    if !o.ce().is_subclass_of_name(b"ziparchive") {
        return None;
    }
    // php_zip_get_properties writes the handler values into the std props
    // table in handler order, so they lead even for a subclass with real
    // properties of its own
    let mut a = ZArray::new();
    for n in [
        "lastId",
        "status",
        "statusSys",
        "numFiles",
        "filename",
        "comment",
    ] {
        if let Some(v) = read_property(vm, o, &ZStr::from(n)) {
            a.set(Key::from(n), v);
        }
    }
    for (k, v) in vm.object_std_props(o, _for_debug).iter() {
        if v.is_undef() {
            // the typed `@readonly` properties are never backed
            continue;
        }
        a.set(k.clone(), v.clone());
    }
    Some(a)
}

// ---- path helpers (php_zip.c:107) --------------------------------------------

fn is_slash(c: u8) -> bool {
    c == b'/'
}

/// `php_zip_make_relative_path`.
fn make_relative_path(path: &[u8]) -> Option<&[u8]> {
    if path.is_empty() {
        return None;
    }
    if path[0] == b'/' {
        return Some(&path[1..]);
    }
    let mut i = path.len();
    loop {
        while i > 0 && !(i < path.len() && is_slash(path[i])) {
            i -= 1;
        }
        if i == 0 {
            return Some(path);
        }
        if i >= 2 && path[i - 1] == b'.' {
            return Some(&path[i + 1..]);
        }
        i -= 1;
    }
}

/// `virtual_file_ex(..., CWD_EXPAND)` with an empty cwd: normalize only, no
/// symlink resolution (`tsrm_realpath_r` with `save == false`).
fn realpath_expand(path: &[u8]) -> Vec<u8> {
    let start = usize::from(path.first() == Some(&b'/'));
    let mut buf = path.to_vec();
    buf.push(0);
    let len = realpath_r(&mut buf, start, path.len());
    buf.truncate(len);
    buf
}

fn realpath_r(path: &mut [u8], start: usize, len: usize) -> usize {
    let mut len = len;
    loop {
        if len <= start {
            return start;
        }
        let mut i = len;
        while i > start && !is_slash(path[i - 1]) {
            i -= 1;
        }
        if i == len || (i + 1 == len && path[i] == b'.') {
            // drop a double slash or a "."
            len = if i > 0 { i - 1 } else { 0 };
            continue;
        }
        if i + 2 == len && path[i] == b'.' && path[i + 1] == b'.' {
            if i <= start + 1 {
                return if start != 0 { start } else { len };
            }
            let mut j = realpath_r(path, start, i - 1);
            if start == 0 && j == 0 {
                path[0] = b'.';
                path[1] = b'.';
                path[2] = b'/';
                return 2;
            }
            if j > start {
                j -= 1;
                while j > start && !is_slash(path[j]) {
                    j -= 1;
                }
                if start == 0 {
                    if j == 0
                        && path[0] == b'.'
                        && path[1] == b'.'
                        && is_slash(path.get(2).copied().unwrap_or(0))
                    {
                        path[3] = b'.';
                        path[4] = b'.';
                        path[5] = b'/';
                        return 5;
                    }
                    if j > 0
                        && path.get(j + 1) == Some(&b'.')
                        && path.get(j + 2) == Some(&b'.')
                        && is_slash(path.get(j + 3).copied().unwrap_or(0))
                    {
                        j += 4;
                        path[j] = b'.';
                        j += 1;
                        path[j] = b'.';
                        j += 1;
                        path[j] = b'/';
                    }
                }
            }
            return j;
        }
        path[len] = 0;
        let tail = path[i..len].to_vec();
        let mut j = if i <= start + 1 {
            start
        } else {
            let j = realpath_r(path, start, i - 1);
            if j > start {
                path[j] = b'/';
                j + 1
            } else {
                j
            }
        };
        path[j..j + tail.len()].copy_from_slice(&tail);
        j += tail.len();
        return j;
    }
}

fn basename(path: &[u8]) -> Vec<u8> {
    let end = path.len();
    let mut s = end;
    while s > 0 && !is_slash(path[s - 1]) {
        s -= 1;
    }
    let mut e = end;
    while e > s && is_slash(path[e - 1]) {
        e -= 1;
    }
    path[s..e].to_vec()
}

fn dirname(path: &[u8]) -> Vec<u8> {
    let end = path.len();
    let mut e = end;
    while e > 0 && is_slash(path[e - 1]) {
        e -= 1;
    }
    let mut s = e;
    while s > 0 && !is_slash(path[s - 1]) {
        s -= 1;
    }
    while s > 1 && is_slash(path[s - 1]) {
        s -= 1;
    }
    if s == 0 {
        b".".to_vec()
    } else {
        path[..s].to_vec()
    }
}

// ---- php_zip.c:149 php_zip_extract_file --------------------------------------

fn extract_file(vm: &mut Vm, za: *mut zip_t, dest: &[u8], file: &[u8], idx: i64) -> bool {
    let mut idx = idx;
    let name = cstr(file);
    if idx < 0 {
        idx = unsafe { zip_name_locate(za, name.as_ptr(), 0) };
        if idx < 0 {
            return false;
        }
    }
    let expanded = realpath_expand(file);
    // virtual_file_ex keeps a trailing slash (it marks a directory entry);
    // tsrm_realpath_r drops it, so restore it before the is_dir_only test
    let expanded = if file.last() == Some(&b'/') && expanded.last() != Some(&b'/') {
        let mut e = expanded;
        e.push(b'/');
        e
    } else {
        expanded
    };
    let Some(cleaned) = make_relative_path(&expanded).map(|c| c.to_vec()) else {
        return false;
    };
    if cleaned.len() >= MAXPATHLEN {
        return false;
    }
    let mut sb: zip_stat = unsafe { std::mem::zeroed() };
    if unsafe { zip_stat_index(za, idx as u64, 0, &mut sb) } != 0 {
        return false;
    }

    let is_dir_only = cleaned.len() > 1 && is_slash(cleaned[cleaned.len() - 1]);

    let (dir_full, file_basename) = if is_dir_only {
        let mut v = dest.to_vec();
        v.push(b'/');
        v.extend_from_slice(&cleaned);
        (v, Vec::new())
    } else {
        let d = dirname(&cleaned);
        (
            if d == b"." {
                dest.to_vec()
            } else {
                let mut v = dest.to_vec();
                v.push(b'/');
                v.extend_from_slice(&d);
                v
            },
            basename(&cleaned),
        )
    };

    if !std::fs::metadata(crate::builtins::fs::os_path(&dir_full)).is_ok()
        && std::fs::create_dir_all(crate::builtins::fs::os_path(&dir_full)).is_err()
    {
        // plain_wrapper.c:1446 reports strerror(errno) alone, not Rust's
        // Display ("Not a directory (os error 20)")
        let text = std::io::Error::last_os_error()
            .raw_os_error()
            .map(super::streams::os_error_text)
            .unwrap_or_default();
        vm.warn(format!("ZipArchive::extractTo(): {text}"));
        return false;
    }
    if is_dir_only {
        return true;
    }

    let mut fullpath = dir_full.clone();
    fullpath.push(b'/');
    fullpath.extend_from_slice(&file_basename);
    if fullpath.len() > MAXPATHLEN {
        vm.warn(format!(
            "ZipArchive::extractTo(): Full extraction path exceed MAXPATHLEN ({MAXPATHLEN})"
        ));
        return false;
    }

    let zf = unsafe { zip_fopen_index(za, idx as u64, 0) };
    if zf.is_null() {
        return false;
    }
    // php_stream_open_wrapper(fullpath, "w+b", REPORT_ERRORS) (php_zip.c:269):
    // a user wrapper's stream_open answers, and only plain files hit the disk
    let ctx = Some(super::context::default_context(vm));
    let opened = match super::streams::open_wrapper_as(
        vm,
        &fullpath,
        b"w+b",
        true,
        true,
        "ZipArchive::extractTo",
        &ctx,
    ) {
        Some(o) => o.into_stream(vm, &fullpath, true, true, "ZipArchive::extractTo"),
        None => {
            unsafe { zip_fclose(zf) };
            return false;
        }
    };
    let Zval::Resource(res) = make_resource(vm, ResourceKind::Stream(opened)) else {
        unreachable!()
    };
    let mut out = match crate::resource::stream_of_resource(vm, &res) {
        Some(s) => s,
        None => {
            unsafe { zip_fclose(zf) };
            return false;
        }
    };
    // n < 0 covers both a zip_fread error (CRC) and a failed write; the
    // "Cannot extract" warning only when libzip has an error code set
    // (php_zip.c:298)
    let mut n: i64;
    loop {
        let mut b = [0u8; 8192];
        n = unsafe { zip_fread(zf, b.as_mut_ptr() as *mut c_void, 8192) };
        if n <= 0 {
            break;
        }
        if out.write(&b[..n as usize], vm).is_none() {
            n = -1;
            break;
        }
    }
    drop(out);
    super::streams::close_stream(vm, &res, false);
    if n < 0 {
        let msg = unsafe {
            let e = zip_file_get_error(zf);
            to_str(zip_error_strerror(e))
        };
        if !msg.is_empty() && msg != "No error" {
            vm.warn(format!(
                "ZipArchive::extractTo(): Cannot extract \"{}\": \"{}\"",
                String::from_utf8_lossy(file),
                msg
            ));
        }
    }
    // restore the entry's mtime on the extracted file
    let c = cstr(&fullpath);
    let times = [
        libc::timeval {
            tv_sec: sb.mtime,
            tv_usec: 0,
        },
        libc::timeval {
            tv_sec: sb.mtime,
            tv_usec: 0,
        },
    ];
    unsafe { libc::utimes(c.as_ptr(), times.as_ptr()) };
    let close = unsafe { zip_fclose(zf) };
    n >= 0 && close == 0
}

// ---- php_zip.c:335 php_zip_add_file ------------------------------------------

#[allow(
    clippy::too_many_arguments,
    reason = "Keep ZipArchive inputs and operating flags explicit"
)]
fn add_file(
    za: *mut zip_t,
    vm: &mut Vm,
    filename: &[u8],
    entry_name: Option<&[u8]>,
    start: u64,
    len: i64,
    replace: i64,
    mut flags: zip_flags_t,
) -> i64 {
    let Some(resolved) = crate::builtins::fs::expand_filepath(vm, filename, None) else {
        vm.warn("ZipArchive::addFile(): No such file or directory");
        return -1;
    };
    if std::fs::metadata(crate::builtins::fs::os_path(&resolved)).is_err() {
        vm.warn("ZipArchive::addFile(): No such file or directory");
        return -1;
    }
    let path = cstr(&resolved);
    let zs;
    if flags & ZIP_FL_OPEN_FILE_NOW != 0 {
        flags ^= ZIP_FL_OPEN_FILE_NOW;
        let mode = cstr(b"rb");
        let fd = unsafe { libc::fopen(path.as_ptr(), mode.as_ptr()) };
        if fd.is_null() {
            return -1;
        }
        zs = unsafe { zip_source_filep(za, fd, start, len) };
        if zs.is_null() {
            unsafe { libc::fclose(fd) };
            return -1;
        }
    } else {
        zs = unsafe { zip_source_file(za, path.as_ptr(), start, len) };
        if zs.is_null() {
            return -1;
        }
    }
    if replace >= 0 {
        if unsafe { zip_file_replace(za, replace as u64, zs, flags) } < 0 {
            unsafe { zip_source_free(zs) };
            return -1;
        }
        unsafe { zip_error_clear(za) };
        return 1;
    }
    let id = unsafe { zip_file_add(za, cstr(entry_name.unwrap_or(b"")).as_ptr(), zs, flags) };
    if id < 0 {
        unsafe { zip_source_free(zs) };
        return -1;
    }
    unsafe { zip_error_clear(za) };
    id
}

// ---- zip_options (php_zip.c:384) ---------------------------------------------

#[derive(Default, Clone)]
struct ZipOptions {
    remove_all_path: bool,
    remove_path: Option<Vec<u8>>,
    add_path: Option<Vec<u8>>,
    flags: zip_flags_t,
    comp_method: i32,
    comp_flags: u32,
    enc_method: i32,
    enc_password: Option<Vec<u8>>,
}

/// `php_zip_parse_options`. `Err(())` means an exception was thrown.
fn parse_options(vm: &mut Vm, opts_z: &Zval) -> Result<ZipOptions, ()> {
    let mut o = ZipOptions {
        comp_method: -1,
        enc_method: -1,
        flags: ZIP_FL_OVERWRITE,
        ..Default::default()
    };
    let Zval::Arr(a) = opts_z.deref() else {
        return Ok(o);
    };
    let get = |k: &str| -> Option<Zval> {
        let key = Key::from(k);
        a.iter().find(|(kk, _)| **kk == key).map(|(_, v)| v.deref())
    };
    if let Some(v) = get("remove_all_path") {
        if !matches!(v, Zval::Bool(_)) {
            vm.warn(format!(
                "ZipArchive::addGlob(): Option \"remove_all_path\" must be of type bool, {} given",
                v.value_name()
            ));
        }
        o.remove_all_path = crate::vm::ops::to_long(&v) != 0;
    }
    if let Some(v) = get("comp_method") {
        if !matches!(v, Zval::Long(_)) {
            vm.warn(format!(
                "ZipArchive::addGlob(): Option \"comp_method\" must be of type int, {} given",
                v.value_name()
            ));
        }
        o.comp_method = crate::vm::ops::to_long(&v) as i32;
        if let Some(f) = get("comp_flags") {
            if !matches!(f, Zval::Long(_)) {
                vm.warn(format!(
                    "ZipArchive::addGlob(): Option \"comp_flags\" must be of type int, {} given",
                    f.value_name()
                ));
            }
            o.comp_flags = crate::vm::ops::to_long(&f) as u32;
        }
    }
    if let Some(v) = get("enc_method") {
        if !matches!(v, Zval::Long(_)) {
            vm.warn(format!(
                "ZipArchive::addGlob(): Option \"enc_method\" must be of type int, {} given",
                v.value_name()
            ));
        }
        o.enc_method = crate::vm::ops::to_long(&v) as i32;
        if let Some(p) = get("enc_password") {
            let Zval::Str(s) = p else {
                vm.type_error(format!(
                    "Option \"enc_password\" must be of type string, {} given",
                    p.value_name()
                ));
                return Err(());
            };
            o.enc_password = Some(s.as_bytes().to_vec());
        }
    }
    for (name, slot) in [("remove_path", 0usize), ("add_path", 1usize)] {
        if let Some(v) = get(name) {
            let Zval::Str(s) = v else {
                vm.type_error(format!(
                    "Option \"{name}\" must be of type string, {} given",
                    v.value_name()
                ));
                return Err(());
            };
            let b = s.as_bytes();
            if b.is_empty() {
                vm.value_error(format!("Option \"{name}\" must not be empty"));
                return Err(());
            }
            if b.len() >= MAXPATHLEN {
                vm.value_error(format!(
                    "Option \"{name}\" must be less than {} bytes",
                    MAXPATHLEN - 1
                ));
                return Err(());
            }
            if slot == 0 {
                o.remove_path = Some(b.to_vec());
            } else {
                o.add_path = Some(b.to_vec());
            }
        }
    }
    if let Some(v) = get("flags") {
        let Zval::Long(n) = v else {
            vm.type_error(format!(
                "Option \"flags\" must be of type int, {} given",
                v.value_name()
            ));
            return Err(());
        };
        o.flags = n as u32;
    }
    Ok(o)
}

// ---- RETURN_SB (php_zip.c:511) -----------------------------------------------

fn return_sb(sb: &zip_stat) -> Zval {
    let mut a = ZArray::new();
    a.set(
        Key::from("name"),
        Zval::Str(ZStr::from_slice(&stat_name(sb).unwrap_or_default())),
    );
    a.set(Key::from("index"), Zval::Long(sb.index as i64));
    a.set(Key::from("crc"), Zval::Long(sb.crc as i64));
    a.set(Key::from("size"), Zval::Long(sb.size as i64));
    a.set(Key::from("mtime"), Zval::Long(sb.mtime));
    a.set(Key::from("comp_size"), Zval::Long(sb.comp_size as i64));
    a.set(Key::from("comp_method"), Zval::Long(sb.comp_method as i64));
    a.set(
        Key::from("encryption_method"),
        Zval::Long(sb.encryption_method as i64),
    );
    Zval::arr(a)
}

const ZIP_FL_OVERWRITE: zip_flags_t = 8192;

// ---- ZipArchive methods -------------------------------------------------------

fn z_open(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let filename = vm.zval_to_bytes_silent(&arg(args, 0));
    let mut flags = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    if filename.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(resolved) = crate::builtins::fs::expand_filepath(vm, &filename, None) else {
        vm.warn("ZipArchive::open(): No such file or directory");
        return Zval::Bool(false);
    };

    // an already-open archive is closed first; it stays attached until the
    // close succeeds, so a callback's close()/open() sees "Already being
    // closed" exactly as php_zip.c:1538 does
    if let Some(a) = with_obj(&o, |d| d.archive.clone()).flatten() {
        if a.borrow().closing {
            vm.throw_error("Error", "Already being closed");
            return Zval::Null;
        }
        let za = a.borrow().za;
        if !za.is_null() {
            {
                let mut a = a.borrow_mut();
                a.closing = true;
                a.cb.vm = std::ptr::from_mut(vm).cast();
            }
            let err = unsafe { zip_close(za) };
            a.borrow_mut().cb.vm = std::ptr::null_mut();
            a.borrow_mut().closing = false;
            if err != 0 {
                vm.warn("ZipArchive::open(): Empty string as source");
                return Zval::Bool(false);
            }
            a.borrow_mut().za = std::ptr::null_mut();
            with_obj(&o, |d| d.archive = None);
        }
    }
    with_obj(&o, |d| d.filename = None);

    // libzip >= 1.6 refuses an empty file as an archive; PHP flips the flag
    if flags & (ZIP_TRUNCATE | ZIP_RDONLY) == 0
        && let Ok(m) = std::fs::metadata(crate::builtins::fs::os_path(&resolved))
        && m.len() == 0
    {
        vm.deprecated("ZipArchive::open(): Using empty file as ZipArchive is deprecated");
        flags |= ZIP_TRUNCATE;
    }

    let c = cstr(&resolved);
    let mut err: c_int = 0;
    let za = zip_open(c.as_ptr(), flags, &mut err);
    if za.is_null() || err != 0 {
        return Zval::Long(err as i64);
    }
    with_obj(&o, |d| {
        d.filename = Some(resolved.clone());
        d.archive = Some(Rc::new(RefCell::new(Archive::new(za))));
    });
    o.set_flag(crate::object::oflags::NATIVE_DTOR);
    Zval::Bool(true)
}

fn z_set_password(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let pw = vm.zval_to_bytes_silent(&arg(args, 0));
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if pw.is_empty() {
        return Zval::Bool(false);
    }
    Zval::Bool(unsafe { zip_set_default_password(za, cstr(&pw).as_ptr()) } == 0)
}

fn z_close(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(archive) = archive_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(close_archive(vm, &o, &archive, false))
}

fn close_archive(vm: &mut Vm, o: &ZObj, archive: &RefCell<Archive>, destroying: bool) -> bool {
    // Keep the guard set while reporting a close failure. The error handler
    // can also call into this object, before libzip's handle is discarded.
    let za = {
        let mut a = archive.borrow_mut();
        a.closing = true;
        a.cb.vm = std::ptr::from_mut(vm).cast();
        a.za()
    };
    let err = unsafe { zip_close(za) };
    let (err_zip, err_sys) = if err != 0 {
        let msg = to_str(unsafe { zip_strerror(za) });
        if destroying {
            vm.warn(format!("Cannot destroy the zip context: {msg}"));
        } else {
            vm.warn(format!("ZipArchive::close(): {msg}"));
        }
        let codes = unsafe {
            let e = zip_get_error(za);
            (zip_error_code_zip(e), zip_error_code_system(e))
        };
        unsafe { zip_discard(za) };
        codes
    } else {
        (0, 0)
    };
    {
        let mut a = archive.borrow_mut();
        a.za = std::ptr::null_mut();
        a.cb.vm = std::ptr::null_mut();
        a.closing = false;
    }
    with_obj(o, |d| {
        d.err_zip = err_zip;
        d.err_sys = err_sys;
        d.archive = None;
        d.filename = None;
    });
    if !destroying {
        // An empty ZIP can be removed during close, invalidating cached stat data.
        vm.ext.stat_cache.clear();
    }
    err == 0
}

fn destroy_object(vm: &mut Vm, o: &ZObj) {
    // Keep the object upgradeable through WeakReference while freeing its
    // archive. At request shutdown, other live objects can still use it.
    if o.refcount() != 1 {
        return;
    }
    if let Some(archive) = with_obj(o, |d| d.archive.clone()).flatten()
        && Rc::strong_count(&archive) == 2
        && !archive.borrow().za().is_null()
    {
        close_archive(vm, o, &archive, true);
    }
}

fn z_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    let n = unsafe { zip_get_num_entries(za, 0) };
    Zval::Long(n)
}

fn z_clear_error(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let za = with_obj(&o, |d| d.archive.clone())
        .flatten()
        .map(|a| a.borrow().za())
        .filter(|p| !p.is_null());
    match za {
        Some(p) => unsafe { zip_error_clear(p) },
        None => {
            with_obj(&o, |d| {
                d.err_zip = 0;
                d.err_sys = 0;
            });
        }
    }
    Zval::Null
}

fn z_get_status_string(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let za = with_obj(&o, |d| d.archive.clone())
        .flatten()
        .map(|a| a.borrow().za())
        .filter(|p| !p.is_null());
    match za {
        Some(p) => {
            let s = unsafe {
                let e = zip_get_error(p);
                let s = to_str(zip_error_strerror(e));
                zip_error_fini(e);
                s
            };
            Zval::Str(ZStr::from(s))
        }
        None => {
            let (ze, se) = with_obj(&o, |d| (d.err_zip, d.err_sys)).unwrap_or((0, 0));
            let s = unsafe {
                let mut e: zip_error_t = std::mem::zeroed();
                zip_error_init(&mut e);
                zip_error_set(&mut e, ze, se);
                let s = to_str(zip_error_strerror(&mut e));
                zip_error_fini(&mut e);
                s
            };
            Zval::Str(ZStr::from(s))
        }
    }
}

fn z_add_empty_dir(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let dirname = vm.zval_to_bytes_silent(&arg(args, 0));
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as zip_flags_t;
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if dirname.is_empty() {
        return Zval::Bool(false);
    }
    let mut s = dirname.clone();
    if !is_slash(*s.last().unwrap()) {
        s.push(b'/');
    }
    let id = unsafe { zip_dir_add(za, cstr(&s).as_ptr(), flags) };
    with_obj(&o, |d| d.last_id = id);
    if id == -1 {
        Zval::Bool(false)
    } else {
        unsafe { zip_error_clear(za) };
        Zval::Bool(true)
    }
}

fn z_add_from_string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let content = vm.zval_to_bytes_silent(&arg(args, 1));
    let flags = crate::vm::ops::to_long(&arg(args, 2)) as zip_flags_t;
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    let Some(a) = with_obj(&o, |d| d.archive.clone()).flatten() else {
        return Zval::Null;
    };
    // libzip keeps the pointer until the archive is closed
    let (ptr, len) = {
        let mut a = a.borrow_mut();
        a.buffers.push(content.into_boxed_slice());
        let b = a.buffers.last().unwrap();
        (b.as_ptr() as *const c_void, b.len())
    };
    let zs = unsafe { zip_source_buffer(za, ptr, len as u64, 0) };
    if zs.is_null() {
        return Zval::Bool(false);
    }
    let id = unsafe { zip_file_add(za, cstr(&name).as_ptr(), zs, flags) };
    with_obj(&o, |d| d.last_id = id);
    if id == -1 {
        unsafe { zip_source_free(zs) };
        Zval::Bool(false)
    } else {
        unsafe { zip_error_clear(za) };
        Zval::Bool(true)
    }
}

fn z_add_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let filename = vm.zval_to_bytes_silent(&arg(args, 0));
    let entry = vm.zval_to_bytes_silent(&arg(args, 1));
    let start = crate::vm::ops::to_long(&arg(args, 2)) as u64;
    let len = crate::vm::ops::to_long(&arg(args, 3));
    let flags = crate::vm::ops::to_long(&arg(args, 4)) as zip_flags_t;
    if filename.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let entry = if entry.is_empty() {
        filename.clone()
    } else {
        entry
    };
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    let id = add_file(za, vm, &filename, Some(&entry), start, len, -1, flags);
    with_obj(&o, |d| d.last_id = id);
    Zval::Bool(id >= 0)
}

fn z_replace_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let filename = vm.zval_to_bytes_silent(&arg(args, 0));
    let index = crate::vm::ops::to_long(&arg(args, 1));
    let start = crate::vm::ops::to_long(&arg(args, 2)) as u64;
    let len = crate::vm::ops::to_long(&arg(args, 3));
    let flags = crate::vm::ops::to_long(&arg(args, 4)) as zip_flags_t;
    if filename.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    if index < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(add_file(za, vm, &filename, None, start, len, index, flags) >= 0)
}

/// `php_zip_glob` (php_zip.c:626).
fn zip_glob(vm: &mut Vm, pattern: &[u8], flags: i64, out: &mut ZArray) -> i64 {
    let _ = vm;
    if pattern.len() >= MAXPATHLEN {
        vm.warn(format!(
            "ZipArchive::addGlob(): Pattern exceeds the maximum allowed length of {MAXPATHLEN} characters"
        ));
        return -1;
    }
    const ONLYDIR: i64 = 1 << 30;
    // PHP_GLOB_AVAILABLE_FLAGS = BRACE|MARK|NOSORT|NOCHECK|NOESCAPE|ERR|ONLYDIR
    const AVAILABLE: i64 = 128 | 8 | 32 | 16 | 4096 | 4 | 1073741824;
    if AVAILABLE & flags != flags {
        vm.warn(
            "ZipArchive::addGlob(): At least one of the passed flags is invalid or not supported on this platform",
        );
        return -1;
    }
    let c = cstr(pattern);
    let Ok(paths) = crate::glob::expand(vm.cwd.as_bytes(), &c, flags as i32) else {
        return 0;
    };
    let Some(first) = paths.first() else {
        return 0;
    };
    // php_zip.c:702: the dirname of the first match decides; -1 makes the
    // caller return false
    if crate::builtins::fs::check_open_basedir(vm, first) {
        return -1;
    }
    let mut n = 0i64;
    for path in &paths {
        let p = path.as_slice();
        if flags & ONLYDIR != 0 {
            match std::fs::metadata(crate::builtins::fs::os_path(
                &crate::builtins::fs::abs_path(vm, p),
            )) {
                Ok(m) if m.is_dir() => {}
                _ => continue,
            }
        }
        out.push(Zval::Str(ZStr::from_slice(p)));
        n += 1;
    }
    n
}

/// `php_zip_pcre` (php_zip.c:717).
fn zip_pcre(vm: &mut Vm, pattern: &[u8], path: &[u8], out: &mut ZArray) -> i64 {
    // php_zip.c:764
    if crate::builtins::fs::check_open_basedir(vm, path) {
        return -1;
    }
    let full = crate::builtins::fs::abs_path(vm, path);
    let mut names: Vec<Vec<u8>> = match std::fs::read_dir(crate::builtins::fs::os_path(&full)) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().as_encoded_bytes().to_vec())
            .collect(),
        Err(_) => return 0,
    };
    if names.is_empty() {
        return 0;
    }
    names.sort();
    let count = names.len() as i64;
    for name in names {
        if name == b"." || name == b".." {
            continue;
        }
        if path.len() + name.len() + 1 >= MAXPATHLEN {
            vm.warn(format!(
                "ZipArchive::addPattern(): add_path string too long (max: {}, {} given)",
                MAXPATHLEN - 1,
                path.len() + name.len() + 1
            ));
            break;
        }
        let Some(pce) = crate::builtins::pcre::get_compiled(vm, pattern) else {
            vm.warn("ZipArchive::addPattern(): Invalid expression");
            return -1;
        };
        if !crate::builtins::pcre::regex_is_match(vm, &pce, &ZStr::from_slice(&name)) {
            continue;
        }
        let mut fullpath = full.clone();
        fullpath.push(b'/');
        fullpath.extend_from_slice(&name);
        match std::fs::metadata(crate::builtins::fs::os_path(&fullpath)) {
            Ok(m) if m.is_dir() => continue,
            Ok(_) => {}
            Err(_) => {
                vm.warn(format!(
                    "ZipArchive::addPattern(): Cannot read <{}>",
                    String::from_utf8_lossy(&fullpath)
                ));
                continue;
            }
        }
        out.push(Zval::Str(ZStr::from_slice(&fullpath)));
    }
    count
}

/// `php_zip_add_from_pattern` (php_zip.c:1816).
fn add_from_pattern(vm: &mut Vm, args: &mut CallArgs, pcre: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let pattern = vm.zval_to_bytes_silent(&arg(args, 0));
    let (path, opts_z) = if pcre {
        (vm.zval_to_bytes_silent(&arg(args, 1)), arg(args, 2))
    } else {
        (b".".to_vec(), arg(args, 2))
    };
    let glob_flags = if pcre {
        0
    } else {
        crate::vm::ops::to_long(&arg(args, 1))
    };
    if pattern.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let opts = if matches!(opts_z.deref(), Zval::Arr(ref a) if !a.is_empty()) {
        match parse_options(vm, &opts_z) {
            Ok(o) => o,
            Err(()) => return Zval::Null,
        }
    } else {
        ZipOptions {
            comp_method: -1,
            enc_method: -1,
            flags: ZIP_FL_OVERWRITE,
            ..Default::default()
        }
    };
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };

    let mut found_arr = ZArray::new();
    let found = if pcre {
        zip_pcre(vm, &pattern, &path, &mut found_arr)
    } else {
        zip_glob(vm, &pattern, glob_flags, &mut found_arr)
    };
    if found <= 0 {
        return if found == 0 {
            Zval::arr(ZArray::new())
        } else {
            Zval::Bool(false)
        };
    }

    let files: Vec<Vec<u8>> = found_arr
        .iter()
        .map(|(_, v)| v.deref())
        .map(|v| match v {
            Zval::Str(s) => s.as_bytes().to_vec(),
            _ => Vec::new(),
        })
        .collect();
    for file in files {
        if file.is_empty() {
            continue;
        }
        let stripped = if opts.remove_all_path {
            basename(&file)
        } else if let Some(rp) = &opts.remove_path {
            if file.len() > rp.len() && file.starts_with(rp) {
                if is_slash(file[rp.len()]) {
                    file[rp.len() + 1..].to_vec()
                } else {
                    file[rp.len()..].to_vec()
                }
            } else {
                file.clone()
            }
        } else {
            file.clone()
        };
        let entry = match &opts.add_path {
            Some(ap) => {
                if ap.len() + stripped.len() > MAXPATHLEN {
                    vm.warn(format!(
                        "ZipArchive::addGlob(): Entry name too long (max: {}, {} given)",
                        MAXPATHLEN - 1,
                        ap.len() + stripped.len()
                    ));
                    return Zval::Bool(false);
                }
                let mut v = ap.clone();
                v.extend_from_slice(&stripped);
                v
            }
            None => stripped,
        };
        let id = add_file(za, vm, &file, Some(&entry), 0, 0, -1, opts.flags);
        if id < 0 {
            return Zval::Bool(false);
        }
        with_obj(&o, |d| d.last_id = id);
        if opts.comp_method >= 0
            && unsafe { zip_set_file_compression(za, id as u64, opts.comp_method, opts.comp_flags) }
                != 0
        {
            return Zval::Bool(false);
        }
        if opts.enc_method >= 0 {
            if unsafe { zip_file_set_encryption(za, id as u64, ZIP_EM_NONE, std::ptr::null()) } < 0
            {
                vm.warn("ZipArchive::addGlob(): password reset failed");
                return Zval::Bool(false);
            }
            let pw = opts.enc_password.clone().map(|p| cstr(&p));
            let p = pw.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
            if unsafe { zip_file_set_encryption(za, id as u64, opts.enc_method as u16, p) } != 0 {
                return Zval::Bool(false);
            }
        }
    }
    Zval::arr(found_arr)
}

fn z_add_glob(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    add_from_pattern(vm, args, false)
}

fn z_add_pattern(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    add_from_pattern(vm, args, true)
}

fn stat_or_none(za: *mut zip_t, name: &[u8], flags: zip_flags_t) -> Option<zip_stat> {
    let mut sb: zip_stat = unsafe { std::mem::zeroed() };
    if unsafe { zip_stat(za, cstr(name).as_ptr(), flags, &mut sb) } != 0 {
        return None;
    }
    Some(sb)
}

fn stat_index_or_none(za: *mut zip_t, index: i64, flags: zip_flags_t) -> Option<zip_stat> {
    let mut sb: zip_stat = unsafe { std::mem::zeroed() };
    if unsafe { zip_stat_index(za, index as u64, flags, &mut sb) } != 0 {
        return None;
    }
    Some(sb)
}

fn z_stat_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as zip_flags_t;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    match stat_or_none(za, &name, flags) {
        Some(sb) => return_sb(&sb),
        None => Zval::Bool(false),
    }
}

fn z_stat_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as zip_flags_t;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    match stat_index_or_none(za, index, flags) {
        Some(sb) => return_sb(&sb),
        None => Zval::Bool(false),
    }
}

fn z_locate_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as zip_flags_t;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    if name.is_empty() {
        return Zval::Bool(false);
    }
    let idx = unsafe { zip_name_locate(za, cstr(&name).as_ptr(), flags) };
    if idx >= 0 {
        Zval::Long(idx)
    } else {
        Zval::Bool(false)
    }
}

fn z_get_name_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as zip_flags_t;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    let p = unsafe { zip_get_name(za, index as u64, flags) };
    if p.is_null() {
        Zval::Bool(false)
    } else {
        Zval::Str(ZStr::from_slice(unsafe { CStr::from_ptr(p) }.to_bytes()))
    }
}

fn z_set_archive_comment(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let comment = vm.zval_to_bytes_silent(&arg(args, 0));
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if comment.len() > 0xffff {
        vm.arg_value_error(1, "must be less than 65535 bytes");
        return Zval::Null;
    }
    Zval::Bool(
        unsafe { zip_set_archive_comment(za, cstr(&comment).as_ptr(), comment.len() as u16) } == 0,
    )
}

fn z_get_archive_comment(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let flags = crate::vm::ops::to_long(&arg(args, 0)) as zip_flags_t;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    let mut len: c_int = 0;
    let p = unsafe { zip_get_archive_comment(za, &mut len, flags) };
    if p.is_null() {
        Zval::Bool(false)
    } else {
        Zval::Str(ZStr::from_slice(&bytes_at(p, len.max(0) as usize)))
    }
}

fn z_set_archive_flag(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let flag = crate::vm::ops::to_long(&arg(args, 0)) as zip_flags_t;
    let value = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { zip_set_archive_flag(za, flag, value) } == 0)
}

fn z_get_archive_flag(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let flag = crate::vm::ops::to_long(&arg(args, 0)) as zip_flags_t;
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as zip_flags_t;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { zip_get_archive_flag(za, flag, flags) } as i64)
}

/// `php_zip_set_file_comment` (php_zip.c:73): skips an unchanged comment, which
/// would otherwise be a libzip use-after-free.
fn set_file_comment(za: *mut zip_t, idx: u64, comment: &[u8]) -> bool {
    let mut cur_len: u32 = 0;
    let cur = unsafe { zip_file_get_comment(za, idx, &mut cur_len, ZIP_FL_ENC_RAW) };
    let cur_bytes = if cur.is_null() {
        None
    } else {
        Some(bytes_at(cur, cur_len as usize))
    };
    if cur_bytes.as_deref() == Some(comment) {
        return true;
    }
    if comment.is_empty() {
        return unsafe { zip_file_set_comment(za, idx, std::ptr::null(), 0, 0) } == 0;
    }
    unsafe { zip_file_set_comment(za, idx, cstr(comment).as_ptr(), comment.len() as u16, 0) == 0 }
}

fn z_set_comment_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let comment = vm.zval_to_bytes_silent(&arg(args, 1));
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if comment.len() > 0xffff {
        vm.arg_value_error(2, "must be less than 65535 bytes");
        return Zval::Null;
    }
    let idx = unsafe { zip_name_locate(za, cstr(&name).as_ptr(), 0) };
    if idx < 0 {
        return Zval::Bool(false);
    }
    Zval::Bool(set_file_comment(za, idx as u64, &comment))
}

fn z_set_comment_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let comment = vm.zval_to_bytes_silent(&arg(args, 1));
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if comment.len() > 0xffff {
        vm.arg_value_error(2, "must be less than 65535 bytes");
        return Zval::Null;
    }
    if stat_index_or_none(za, index, 0).is_none() {
        return Zval::Bool(false);
    }
    Zval::Bool(set_file_comment(za, index as u64, &comment))
}

fn z_set_external_attributes_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let opsys = crate::vm::ops::to_long(&arg(args, 1));
    let attr = crate::vm::ops::to_long(&arg(args, 2));
    let flags = crate::vm::ops::to_long(&arg(args, 3)) as zip_flags_t;
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    let idx = unsafe { zip_name_locate(za, cstr(&name).as_ptr(), 0) };
    if idx < 0 {
        return Zval::Bool(false);
    }
    Zval::Bool(
        unsafe {
            zip_file_set_external_attributes(za, idx as u64, flags, opsys as u8, attr as u32)
        } >= 0,
    )
}

fn z_set_external_attributes_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let opsys = crate::vm::ops::to_long(&arg(args, 1));
    let attr = crate::vm::ops::to_long(&arg(args, 2));
    let flags = crate::vm::ops::to_long(&arg(args, 3)) as zip_flags_t;
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if stat_index_or_none(za, index, 0).is_none() {
        return Zval::Bool(false);
    }
    Zval::Bool(
        unsafe {
            zip_file_set_external_attributes(za, index as u64, flags, opsys as u8, attr as u32)
        } >= 0,
    )
}

fn get_external_attributes(vm: &mut Vm, args: &mut CallArgs, by_name: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let (idx, opsys_i, attr_i, flags_i) = if by_name {
        (0i64, 1usize, 2usize, 3usize)
    } else {
        (crate::vm::ops::to_long(&arg(args, 0)), 1, 2, 3)
    };
    let _ = idx;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    let index = if by_name {
        let name = vm.zval_to_bytes_silent(&arg(args, 0));
        if name.is_empty() {
            vm.arg_value_error(1, "must not be empty");
            return Zval::Null;
        }
        let i = unsafe { zip_name_locate(za, cstr(&name).as_ptr(), 0) };
        if i < 0 {
            return Zval::Bool(false);
        }
        i
    } else {
        let i = crate::vm::ops::to_long(&arg(args, 0));
        if stat_index_or_none(za, i, 0).is_none() {
            return Zval::Bool(false);
        }
        i
    };
    let _ = (opsys_i, attr_i, flags_i);
    let flags = crate::vm::ops::to_long(&arg(args, 3)) as zip_flags_t;
    let mut opsys: u8 = 0;
    let mut attr: u32 = 0;
    if unsafe { zip_file_get_external_attributes(za, index as u64, flags, &mut opsys, &mut attr) }
        < 0
    {
        return Zval::Bool(false);
    }
    let op = args.get(1).as_deref().cloned();
    let at = args.get(2).as_deref().cloned();
    if let Some(Zval::Ref(r)) = op {
        r.set(Zval::Long(opsys as i64));
    }
    if let Some(Zval::Ref(r)) = at {
        r.set(Zval::Long(attr as i64));
    }
    Zval::Bool(true)
}

fn z_get_external_attributes_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_external_attributes(vm, args, true)
}

fn z_get_external_attributes_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_external_attributes(vm, args, false)
}

fn z_set_encryption_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let method = crate::vm::ops::to_long(&arg(args, 1)) as u16;
    let password = match arg(args, 2).deref() {
        Zval::Str(s) => Some(s.as_bytes().to_vec()),
        _ => None,
    };
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    let idx = unsafe { zip_name_locate(za, cstr(&name).as_ptr(), 0) };
    if idx < 0 {
        return Zval::Bool(false);
    }
    if unsafe { zip_file_set_encryption(za, idx as u64, ZIP_EM_NONE, std::ptr::null()) } < 0 {
        vm.warn("ZipArchive::setEncryptionName(): password reset failed");
        return Zval::Bool(false);
    }
    let pw = password.as_deref().map(cstr);
    let p = pw.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
    Zval::Bool(unsafe { zip_file_set_encryption(za, idx as u64, method, p) } == 0)
}

fn z_set_encryption_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let method = crate::vm::ops::to_long(&arg(args, 1)) as u16;
    let password = match arg(args, 2).deref() {
        Zval::Str(s) => Some(s.as_bytes().to_vec()),
        _ => None,
    };
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if unsafe { zip_file_set_encryption(za, index as u64, ZIP_EM_NONE, std::ptr::null()) } < 0 {
        vm.warn("ZipArchive::setEncryptionIndex(): password reset failed");
        return Zval::Bool(false);
    }
    let pw = password.as_deref().map(cstr);
    let p = pw.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
    Zval::Bool(unsafe { zip_file_set_encryption(za, index as u64, method, p) } == 0)
}

fn z_get_comment_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as zip_flags_t;
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    let idx = unsafe { zip_name_locate(za, cstr(&name).as_ptr(), 0) };
    if idx < 0 {
        return Zval::Bool(false);
    }
    let mut len: u32 = 0;
    let p = unsafe { zip_file_get_comment(za, idx as u64, &mut len, flags) };
    Zval::Str(ZStr::from_slice(&bytes_at(p, len as usize)))
}

fn z_get_comment_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as zip_flags_t;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    if stat_index_or_none(za, index, 0).is_none() {
        return Zval::Bool(false);
    }
    let mut len: u32 = 0;
    let p = unsafe { zip_file_get_comment(za, index as u64, &mut len, flags) };
    Zval::Str(ZStr::from_slice(&bytes_at(p, len as usize)))
}

fn z_set_compression_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let method = crate::vm::ops::to_long(&arg(args, 1)) as i32;
    let compflags = crate::vm::ops::to_long(&arg(args, 2)) as u32;
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    let idx = unsafe { zip_name_locate(za, cstr(&name).as_ptr(), 0) };
    if idx < 0 {
        return Zval::Bool(false);
    }
    Zval::Bool(unsafe { zip_set_file_compression(za, idx as u64, method, compflags) } == 0)
}

fn z_set_compression_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let method = crate::vm::ops::to_long(&arg(args, 1)) as i32;
    let compflags = crate::vm::ops::to_long(&arg(args, 2)) as u32;
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { zip_set_file_compression(za, index as u64, method, compflags) } == 0)
}

fn z_set_mtime_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let mtime = crate::vm::ops::to_long(&arg(args, 1));
    let flags = crate::vm::ops::to_long(&arg(args, 2)) as zip_flags_t;
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    let idx = unsafe { zip_name_locate(za, cstr(&name).as_ptr(), 0) };
    if idx < 0 {
        return Zval::Bool(false);
    }
    Zval::Bool(unsafe { zip_file_set_mtime(za, idx as u64, mtime, flags) } == 0)
}

fn z_set_mtime_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let mtime = crate::vm::ops::to_long(&arg(args, 1));
    let flags = crate::vm::ops::to_long(&arg(args, 2)) as zip_flags_t;
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { zip_file_set_mtime(za, index as u64, mtime, flags) } == 0)
}

fn z_delete_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if index < 0 {
        return Zval::Bool(false);
    }
    Zval::Bool(unsafe { zip_delete(za, index as u64) } >= 0)
}

fn z_delete_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if name.is_empty() {
        return Zval::Bool(false);
    }
    let Some(sb) = stat_or_none(za, &name, 0) else {
        return Zval::Bool(false);
    };
    Zval::Bool(unsafe { zip_delete(za, sb.index) } == 0)
}

fn z_rename_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let new_name = vm.zval_to_bytes_silent(&arg(args, 1));
    if index < 0 {
        return Zval::Bool(false);
    }
    if new_name.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { zip_file_rename(za, index as u64, cstr(&new_name).as_ptr(), 0) } == 0)
}

fn z_rename_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let new_name = vm.zval_to_bytes_silent(&arg(args, 1));
    if new_name.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    let Some(sb) = stat_or_none(za, &name, 0) else {
        return Zval::Bool(false);
    };
    Zval::Bool(unsafe { zip_file_rename(za, sb.index, cstr(&new_name).as_ptr(), 0) } == 0)
}

fn z_unchange_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let index = crate::vm::ops::to_long(&arg(args, 0));
    if index < 0 {
        return Zval::Bool(false);
    }
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { zip_unchange(za, index as u64) } == 0)
}

fn z_unchange_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    if name.is_empty() {
        return Zval::Bool(false);
    }
    let Some(sb) = stat_or_none(za, &name, 0) else {
        return Zval::Bool(false);
    };
    Zval::Bool(unsafe { zip_unchange(za, sb.index) } == 0)
}

fn z_unchange_all(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { zip_unchange_all(za) } == 0)
}

fn z_unchange_archive(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(za) = za_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { zip_unchange_archive(za) } == 0)
}

fn z_extract_to(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let pathto = vm.zval_to_bytes_silent(&arg(args, 0));
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    if pathto.is_empty() {
        return Zval::Bool(false);
    }
    if std::fs::metadata(crate::builtins::fs::os_path(&pathto)).is_err()
        && std::fs::create_dir_all(crate::builtins::fs::os_path(&pathto)).is_err()
    {
        // plain_wrapper.c:1446 reports strerror(errno) alone, not Rust's
        // Display ("Not a directory (os error 20)")
        let text = std::io::Error::last_os_error()
            .raw_os_error()
            .map(super::streams::os_error_text)
            .unwrap_or_default();
        vm.warn(format!("ZipArchive::extractTo(): {text}"));
        return Zval::Bool(false);
    }

    let files = arg(args, 1);
    match files.deref() {
        Zval::Str(s) => {
            if !extract_file(vm, za, &pathto, s.as_bytes(), -1) {
                return Zval::Bool(false);
            }
        }
        Zval::Arr(a) => {
            if a.is_empty() {
                return Zval::Bool(false);
            }
            let list: ArraySnapshot<Zval> = a.map_entries_owned(|_, v| v.deref());
            for v in list {
                if let Zval::Str(s) = v
                    && !extract_file(vm, za, &pathto, s.as_bytes(), -1)
                {
                    return Zval::Bool(false);
                }
            }
        }
        _ => {
            let filecount = unsafe { zip_get_num_entries(za, 0) };
            if filecount == -1 {
                vm.warn("ZipArchive::extractTo(): Illegal archive");
                return Zval::Bool(false);
            }
            for i in 0..filecount {
                let p = unsafe { zip_get_name(za, i as u64, ZIP_FL_UNCHANGED) };
                if p.is_null() {
                    return Zval::Bool(false);
                }
                let name = unsafe { CStr::from_ptr(p) }.to_bytes().to_vec();
                if !extract_file(vm, za, &pathto, &name, i) {
                    return Zval::Bool(false);
                }
            }
        }
    }
    Zval::Bool(true)
}

const ZIP_FL_UNCHANGED: zip_flags_t = 8;

/// `php_zip_get_from` (php_zip.c:3011).
fn get_from(vm: &mut Vm, args: &mut CallArgs, by_name: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let (sb, len_arg, flags_arg) = if by_name {
        (0usize, 1usize, 2usize)
    } else {
        (usize::MAX, 1usize, 2usize)
    };
    let flags = crate::vm::ops::to_long(&arg(args, flags_arg)) as zip_flags_t;
    let Some(za) = za_or_err(vm, &o) else {
        return Zval::Null;
    };
    let name = if by_name {
        vm.zval_to_bytes_silent(&arg(args, sb))
    } else {
        Vec::new()
    };
    let index = if by_name {
        -1i64
    } else {
        crate::vm::ops::to_long(&arg(args, 0))
    };
    let found = if by_name {
        stat_or_none(za, &name, flags)
    } else {
        stat_index_or_none(za, index, flags)
    };
    let Some(sb) = found else {
        return Zval::Bool(false);
    };

    let mut len = crate::vm::ops::to_long(&arg(args, len_arg));
    if len < 1 {
        len = sb.size.min(i64::MAX as u64) as i64;
    }
    let zf = if index >= 0 {
        unsafe { zip_fopen_index(za, index as u64, flags) }
    } else {
        unsafe { zip_fopen(za, cstr(&name).as_ptr(), flags) }
    };
    if zf.is_null() {
        return Zval::Bool(false);
    }
    let cap = len.max(0) as usize;
    let mut buf = vec![0u8; cap];
    let mut n: i64 = 0;
    while (n as usize) < cap {
        let rd = unsafe {
            zip_fread(
                zf,
                buf.as_mut_ptr().add(n as usize) as *mut c_void,
                (cap - n as usize) as u64,
            )
        };
        if rd < 0 {
            n = -1;
            break;
        }
        if rd == 0 {
            break;
        }
        n += rd;
    }
    if n >= 0 && n as u64 == sb.size {
        // read past the last byte so libzip validates the CRC
        let mut tmp = [0u8; 1];
        if unsafe { zip_fread(zf, tmp.as_mut_ptr() as *mut c_void, 1) } < 0 {
            n = -1;
        }
    }
    if n < 0 {
        // php_zip_file_error: read the message while zf is still open —
        // zip_fclose clears it (php_error_docref prints "func(): ...")
        let msg = unsafe {
            let e = zip_file_get_error(zf);
            zip_error_strerror(e)
        };
        let msg = to_str(msg);
        unsafe { zip_fclose(zf) };
        vm.warn(format!(
            "{}(): Cannot read entry: {msg}",
            vm.current_function_name()
        ));
        return Zval::Bool(false);
    }
    unsafe { zip_fclose(zf) };
    buf.truncate(n as usize);
    Zval::Str(ZStr::from_slice(&buf))
}

fn z_get_from_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_from(vm, args, true)
}

fn z_get_from_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_from(vm, args, false)
}

/// `php_zip_get_stream` (php_zip.c:3060): a fresh archive handle over the same
/// file, so closing the object does not pull the stream out from under a reader.
fn get_stream(vm: &mut Vm, args: &mut CallArgs, by_name: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let flags = crate::vm::ops::to_long(&arg(args, 1)) as zip_flags_t;
    let (filename, za_opt) = (
        with_obj(&o, |d| d.filename.clone()).flatten(),
        za_for_mutation(vm, &o),
    );
    let Some(za) = za_opt else {
        return Zval::Null;
    };
    let sb = if by_name {
        let name = vm.zval_to_bytes_silent(&arg(args, 0));
        stat_or_none(za, &name, flags)
    } else {
        let index = crate::vm::ops::to_long(&arg(args, 0));
        stat_index_or_none(za, index, flags)
    };
    let Some(sb) = sb else {
        return Zval::Bool(false);
    };
    let Some(_filename) = filename else {
        return Zval::Bool(false);
    };

    let zf = unsafe { zip_fopen_index(za, sb.index, flags) };
    if zf.is_null() {
        return Zval::Bool(false);
    }
    let archive = with_obj(&o, |d| d.archive.clone()).flatten();
    let seekable = unsafe { zip_file_is_seekable(zf) } > 0;
    let name = stat_name(&sb).unwrap_or_default();
    let data = StreamData::Zip(Box::new(ZipStream {
        za: std::ptr::null_mut(),
        zf,
        archive,
        seekable,
    }));
    let mut op = super::streams::Opened::new(data, None, "zip", b"rb");
    op.read_only = true;
    let s = op.into_stream(vm, &name, true, false, "ZipArchive::getStreamName");
    make_resource(vm, ResourceKind::Stream(s))
}

fn z_get_stream_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_stream(vm, args, true)
}

fn z_get_stream_index(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_stream(vm, args, false)
}

fn z_get_stream_alias(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_stream(vm, args, true)
}

fn z_register_progress_callback(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let rate = vm.to_double_cast(&arg(args, 0));
    let Some(cb) = archive_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    let za = cb.borrow().za();
    let f = arg(args, 1);
    let ret = {
        let mut a = cb.borrow_mut();
        let ud = &mut *a.cb as *mut CbState as *mut c_void;
        let r = unsafe {
            zip_register_progress_callback_with_state(
                za,
                rate,
                Some(progress_trampoline),
                Some(no_free),
                ud,
            )
        };
        if r == 0 {
            a.cb.progress = Some(f);
        }
        r
    };
    Zval::Bool(ret == 0)
}

fn z_register_cancel_callback(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(cb) = archive_for_mutation(vm, &o) else {
        return Zval::Null;
    };
    let za = cb.borrow().za();
    let f = arg(args, 0);
    let ret = {
        let mut a = cb.borrow_mut();
        let ud = &mut *a.cb as *mut CbState as *mut c_void;
        let r = unsafe {
            zip_register_cancel_callback_with_state(za, Some(cancel_trampoline), Some(no_free), ud)
        };
        if r == 0 {
            a.cb.cancel = Some(f);
        }
        r
    };
    Zval::Bool(ret == 0)
}

fn z_is_compression_method_supported(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let method = crate::vm::ops::to_long(&arg(args, 0)) as i32;
    let enc = match arg(args, 1).deref() {
        Zval::Bool(b) => b,
        _ => true,
    };
    Zval::Bool(unsafe { zip_compression_method_supported(method, enc as c_int) } != 0)
}

fn z_is_encryption_method_supported(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let method = crate::vm::ops::to_long(&arg(args, 0)) as u16;
    let enc = match arg(args, 1).deref() {
        Zval::Bool(b) => b,
        _ => true,
    };
    Zval::Bool(unsafe { zip_encryption_method_supported(method, enc as c_int) } != 0)
}

pub static ZIP_ARCHIVE: BuiltinClass = BuiltinClass {
    name: "ziparchive",
    methods: &[
        ("open", z_open),
        ("setpassword", z_set_password),
        ("close", z_close),
        ("count", z_count),
        ("getstatusstring", z_get_status_string),
        ("clearerror", z_clear_error),
        ("addemptydir", z_add_empty_dir),
        ("addfromstring", z_add_from_string),
        ("addfile", z_add_file),
        ("replacefile", z_replace_file),
        ("addglob", z_add_glob),
        ("addpattern", z_add_pattern),
        ("renameindex", z_rename_index),
        ("renamename", z_rename_name),
        ("setarchivecomment", z_set_archive_comment),
        ("getarchivecomment", z_get_archive_comment),
        ("setarchiveflag", z_set_archive_flag),
        ("getarchiveflag", z_get_archive_flag),
        ("setcommentindex", z_set_comment_index),
        ("setcommentname", z_set_comment_name),
        ("setmtimeindex", z_set_mtime_index),
        ("setmtimename", z_set_mtime_name),
        ("getcommentindex", z_get_comment_index),
        ("getcommentname", z_get_comment_name),
        ("deleteindex", z_delete_index),
        ("deletename", z_delete_name),
        ("statname", z_stat_name),
        ("statindex", z_stat_index),
        ("locatename", z_locate_name),
        ("getnameindex", z_get_name_index),
        ("unchangearchive", z_unchange_archive),
        ("unchangeall", z_unchange_all),
        ("unchangeindex", z_unchange_index),
        ("unchangename", z_unchange_name),
        ("extractto", z_extract_to),
        ("getfromname", z_get_from_name),
        ("getfromindex", z_get_from_index),
        ("getstreamindex", z_get_stream_index),
        ("getstreamname", z_get_stream_name),
        ("getstream", z_get_stream_alias),
        ("setexternalattributesname", z_set_external_attributes_name),
        (
            "setexternalattributesindex",
            z_set_external_attributes_index,
        ),
        ("getexternalattributesname", z_get_external_attributes_name),
        (
            "getexternalattributesindex",
            z_get_external_attributes_index,
        ),
        ("setcompressionname", z_set_compression_name),
        ("setcompressionindex", z_set_compression_index),
        ("setencryptionname", z_set_encryption_name),
        ("setencryptionindex", z_set_encryption_index),
        ("registerprogresscallback", z_register_progress_callback),
        ("registercancelcallback", z_register_cancel_callback),
        (
            "iscompressionmethodsupported",
            z_is_compression_method_supported,
        ),
        (
            "isencryptionmethodsupported",
            z_is_encryption_method_supported,
        ),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

// ---- the `zip://` stream (zip_stream.c) --------------------------------------

/// `struct php_zip_stream_data_t`.
pub struct ZipStream {
    /// owned unless `archive` holds the `zip_t` alive instead
    za: *mut zip_t,
    zf: *mut zip_file_t,
    archive: Option<Rc<RefCell<Archive>>>,
    pub seekable: bool,
}

impl Drop for ZipStream {
    fn drop(&mut self) {
        if !self.zf.is_null() {
            unsafe { zip_fclose(self.zf) };
            self.zf = std::ptr::null_mut();
        }
        if !self.za.is_null() {
            unsafe { zip_close(self.za) };
            self.za = std::ptr::null_mut();
        }
    }
}

impl ZipStream {
    pub(crate) fn needs_vm_to_close(&self) -> bool {
        self.archive.as_ref().is_some_and(|archive| {
            archive.try_borrow().map_or(true, |archive| {
                archive.cb.progress.is_some() || archive.cb.cancel.is_some()
            })
        })
    }

    pub(crate) fn close(&mut self, vm: &mut Vm) {
        let Some(archive) = self.archive.take() else {
            return;
        };
        if !self.zf.is_null() {
            unsafe { zip_fclose(self.zf) };
            self.zf = std::ptr::null_mut();
        }
        if let Ok(archive) = Rc::try_unwrap(archive) {
            archive.into_inner().release(Some(vm));
        }
    }

    /// `php_zip_ops_read`: a short read or a 0 sets eof; an error warns and
    /// fails hard.
    pub fn read(&mut self, n: usize, vm: &mut Vm) -> Option<Vec<u8>> {
        if self.zf.is_null() {
            return Some(Vec::new());
        }
        let mut buf = vec![0u8; n];
        let got = unsafe { zip_fread(self.zf, buf.as_mut_ptr() as *mut c_void, n as u64) };
        if got < 0 {
            let msg = unsafe {
                let e = zip_file_get_error(self.zf);
                let s = to_str(zip_error_strerror(e));
                zip_error_fini(e);
                s
            };
            // php_error_docref inside the op names the reading function
            let fname = vm.current_function_name();
            vm.warn(format!("{fname}(): Zip stream error: {msg}"));
            return None;
        }
        buf.truncate(got as usize);
        Some(buf)
    }

    /// `php_zip_ops_seek`: zip_fseek + zip_ftell give the new offset.
    pub fn seek(&mut self, offset: i64, whence: i64) -> bool {
        if self.zf.is_null() {
            return false;
        }
        unsafe { zip_fseek(self.zf, offset, whence as c_int) == 0 }
    }

    pub fn tell(&self) -> Option<i64> {
        if self.zf.is_null() {
            return None;
        }
        let p = unsafe { zip_ftell(self.zf) };
        if p < 0 { None } else { Some(p) }
    }

    /// php_zip_ops_stat re-reads the archive: `stream->orig_path` carries the
    /// entry after a `#`.
    pub fn stat(&self, path: &[u8]) -> Option<ZipStat> {
        let hash = path.iter().position(|&c| c == b'#')?;
        let p = if path.len() >= 6 && path[..6].eq_ignore_ascii_case(b"zip://") {
            &path[6..]
        } else {
            path
        };
        // `hash` indexes the original path; p dropped the scheme
        let hash = hash - (path.len() - p.len());
        let fragment = &p[hash + 1..];
        let dir = &p[..hash];
        if dir.len() >= MAXPATHLEN {
            return None;
        }
        let cd = cstr(dir);
        let za = zip_open(cd.as_ptr(), ZIP_CREATE, std::ptr::null_mut());
        if za.is_null() {
            return None;
        }
        let mut sb: zip_stat = unsafe { std::mem::zeroed() };
        let cf = cstr(fragment);
        let rc = unsafe { zip_stat(za, cf.as_ptr(), ZIP_FL_NOCASE, &mut sb) };
        unsafe { zip_close(za) };
        if rc != 0 {
            return None;
        }
        Some(ZipStat {
            size: sb.size,
            mtime: sb.mtime,
            is_dir: p.last() == Some(&b'/'),
        })
    }
}

pub struct ZipStat {
    pub size: u64,
    pub mtime: i64,
    pub is_dir: bool,
}

const ZIP_FL_NOCASE: zip_flags_t = 1;

/// `php_stream_zip_opener` (zip_stream.c:288).
pub fn open_zip_url(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    ctx: &Option<Zval>,
) -> Option<super::streams::Opened> {
    let hash = path.iter().position(|&c| c == b'#')?;
    let p = if path.len() >= 6 && path[..6].eq_ignore_ascii_case(b"zip://") {
        &path[6..]
    } else {
        path
    };
    // `hash` indexes the original path; p dropped the scheme
    let hash = hash - (path.len() - p.len());
    let fragment = &p[hash + 1..];
    if fragment.is_empty() || mode.first() != Some(&b'r') || p.len() >= MAXPATHLEN {
        return None;
    }
    let dir = &p[..hash];
    let cd = cstr(dir);
    let za = zip_open(cd.as_ptr(), ZIP_CREATE, std::ptr::null_mut());
    if za.is_null() {
        return None;
    }
    if let Some(pw) = ctx
        .as_ref()
        .and_then(|c| super::context::get_option_deref(c, "zip", "password"))
    {
        match pw.deref() {
            Zval::Str(s) => {
                if unsafe { zip_set_default_password(za, cstr(s.as_bytes()).as_ptr()) } != 0 {
                    vm.warn("Can't set zip password");
                }
            }
            _ => vm.warn("Can't set zip password"),
        }
    }
    let cf = cstr(fragment);
    let zf = unsafe { zip_fopen(za, cf.as_ptr(), 0) };
    if zf.is_null() {
        unsafe { zip_close(za) };
        return None;
    }
    let seekable = unsafe { zip_file_is_seekable(zf) } > 0;
    let data = StreamData::Zip(Box::new(ZipStream {
        za,
        zf,
        archive: None,
        seekable,
    }));
    let mut o = super::streams::Opened::new(data, Some("zip wrapper"), "zip", mode);
    o.read_only = true;
    o.context = ctx.clone();
    Some(o)
}

// ---- procedural API (php_zip.c:1231) -----------------------------------------

/// `zip_rsrc`.
pub struct ZipDir {
    za: *mut zip_t,
    index_current: u64,
    num_files: i64,
}

impl Drop for ZipDir {
    fn drop(&mut self) {
        if !self.za.is_null() {
            // php_zip_free_dir warns when the implicit close fails
            if unsafe { zip_close(self.za) } != 0 {
                unsafe { zip_discard(self.za) };
            }
            self.za = std::ptr::null_mut();
        }
    }
}

/// `zip_read_rsrc`.
pub struct ZipEntry {
    zf: *mut zip_file_t,
    sb: zip_stat,
    name: Vec<u8>,
    zip_rsrc_id: i64,
}

impl Drop for ZipEntry {
    fn drop(&mut self) {
        if !self.zf.is_null() {
            unsafe { zip_fclose(self.zf) };
            self.zf = std::ptr::null_mut();
        }
    }
}

fn res_kind<'a>(
    vm: &mut Vm,
    v: &'a Zval,
    want_dir: bool,
) -> Option<std::cell::Ref<'a, ResourceKind>> {
    // zend_parse_parameters("r") + zend_fetch_resource both throw TypeError
    // (zend_list.c:99); zend_list_close on the wrong kind throws as well
    let name = vm.current_function_name();
    let what = if want_dir {
        "Zip Directory"
    } else {
        "Zip Entry"
    };
    let Zval::Resource(r) = v else {
        vm.arg_type_error(
            1,
            &format!("must be of type resource, {} given", v.deref().value_name()),
        );
        return None;
    };
    let kind = r.kind.borrow();
    if matches!(&*kind, ResourceKind::ZipDir(_)) != want_dir || r.is_closed() {
        vm.type_error(format!(
            "{name}(): supplied resource is not a valid {what} resource"
        ));
        return None;
    }
    Some(kind)
}

fn zip_open_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let filename = vm.zval_to_bytes_silent(&arg(args, 0));
    if filename.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(resolved) = crate::builtins::fs::expand_filepath(vm, &filename, None) else {
        vm.warn("zip_open(): No such file or directory");
        return Zval::Bool(false);
    };
    let mut err: c_int = 0;
    let za = zip_open(cstr(&resolved).as_ptr(), 0, &mut err);
    if za.is_null() {
        return Zval::Long(err as i64);
    }
    let num = unsafe { zip_get_num_entries(za, 0) };
    make_resource(
        vm,
        ResourceKind::ZipDir(Box::new(ZipDir {
            za,
            index_current: 0,
            num_files: num,
        })),
    )
}

fn zip_close_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(kind) = res_kind(vm, &v, true) else {
        return Zval::Null;
    };
    let dir = matches!(&*kind, ResourceKind::ZipDir(_));
    drop(kind);
    if !dir {
        return Zval::Null;
    }
    let Zval::Resource(r) = &v else {
        return Zval::Null;
    };
    *r.kind.borrow_mut() = ResourceKind::Closed;
    Zval::Null
}

fn zip_read_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(kind) = res_kind(vm, &v, true) else {
        return Zval::Bool(false);
    };
    let ResourceKind::ZipDir(d) = &*kind else {
        return Zval::Bool(false);
    };
    if d.za.is_null() {
        return Zval::Bool(false);
    }
    if d.index_current as i64 >= d.num_files {
        return Zval::Bool(false);
    }
    let idx = d.index_current;
    let za = d.za;
    let Zval::Resource(rr) = &v else {
        return Zval::Bool(false);
    };
    let handle = rr.id;
    drop(kind);

    let mut sb: zip_stat = unsafe { std::mem::zeroed() };
    if unsafe { zip_stat_index(za, idx, 0, &mut sb) } != 0 {
        return Zval::Bool(false);
    }
    let zf = unsafe { zip_fopen_index(za, idx, 0) };
    if zf.is_null() {
        return Zval::Bool(false);
    }
    if let Ok(mut k) = rr.kind.try_borrow_mut()
        && let ResourceKind::ZipDir(d) = &mut *k
    {
        d.index_current += 1;
    }
    let name = stat_name(&sb).unwrap_or_default();
    make_resource(
        vm,
        ResourceKind::ZipEntry(Box::new(ZipEntry {
            zf,
            sb,
            name,
            zip_rsrc_id: handle,
        })),
    )
}

fn zip_entry_open_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let entry = arg(args, 1);
    let Some(kind) = res_kind(vm, &entry, false) else {
        return Zval::Null;
    };
    let ResourceKind::ZipEntry(e) = &*kind else {
        return Zval::Null;
    };
    let open = !e.zf.is_null();
    drop(kind);
    let zip_v = arg(args, 0);
    if res_kind(vm, &zip_v, true).is_none() {
        return Zval::Null;
    }
    Zval::Bool(open)
}

fn zip_entry_close_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(kind) = res_kind(vm, &v, false) else {
        return Zval::Null;
    };
    drop(kind);
    let Zval::Resource(r) = &v else {
        return Zval::Null;
    };
    *r.kind.borrow_mut() = ResourceKind::Closed;
    Zval::Bool(true)
}

fn zip_entry_read_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let mut len = crate::vm::ops::to_long(&arg(args, 1));
    let Some(kind) = res_kind(vm, &v, false) else {
        return Zval::Null;
    };
    if len <= 0 {
        len = 1024;
    }
    let ResourceKind::ZipEntry(e) = &*kind else {
        return Zval::Null;
    };
    if e.zf.is_null() {
        return Zval::Bool(false);
    }
    let mut buf = vec![0u8; len as usize];
    let n = unsafe { zip_fread(e.zf, buf.as_mut_ptr() as *mut c_void, len as u64) };
    if n > 0 {
        buf.truncate(n as usize);
        Zval::Str(ZStr::from_slice(&buf))
    } else {
        Zval::Str(ZStr::from(""))
    }
}

fn zip_entry_info(vm: &mut Vm, args: &mut CallArgs, opt: u8) -> Zval {
    let v = arg(args, 0);
    let Some(kind) = res_kind(vm, &v, false) else {
        return Zval::Null;
    };
    let ResourceKind::ZipEntry(e) = &*kind else {
        return Zval::Null;
    };
    // the archive resource must still exist (php_zip_entry_get_info)
    let alive = with_resource_exists(vm, e.zip_rsrc_id);
    if e.zf.is_null() || !alive {
        return Zval::Bool(false);
    }
    match opt {
        0 => Zval::Str(ZStr::from_slice(&e.name)),
        1 => Zval::Long(e.sb.comp_size as i64),
        2 => Zval::Long(e.sb.size as i64),
        _ => match e.sb.comp_method {
            0 => Zval::Str(ZStr::from("stored")),
            1 => Zval::Str(ZStr::from("shrunk")),
            2..=5 => Zval::Str(ZStr::from("reduced")),
            6 => Zval::Str(ZStr::from("imploded")),
            7 => Zval::Str(ZStr::from("tokenized")),
            8 => Zval::Str(ZStr::from("deflated")),
            9 => Zval::Str(ZStr::from("deflatedX")),
            10 => Zval::Str(ZStr::from("implodedX")),
            _ => Zval::Bool(false),
        },
    }
}

fn with_resource_exists(vm: &Vm, id: i64) -> bool {
    vm.resources
        .iter()
        .filter_map(|w| w.upgrade())
        .any(|r| r.id == id && !r.is_closed())
}

fn zip_entry_name_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    zip_entry_info(vm, args, 0)
}
fn zip_entry_compressedsize_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    zip_entry_info(vm, args, 1)
}
fn zip_entry_filesize_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    zip_entry_info(vm, args, 2)
}
fn zip_entry_compressionmethod_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    zip_entry_info(vm, args, 3)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("zip", "zip_open" => zip_open_fn(
        php_param!(filename: string)
    ) -> none; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use ZipArchive::open() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_close" => zip_close_fn(
        php_param!(zip: none)
    ) -> void; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use ZipArchive::close() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_read" => zip_read_fn(
        php_param!(zip: none)
    ) -> none; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use ZipArchive::statIndex() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_entry_open" => zip_entry_open_fn(
        php_param!(zip_dp: none),
        php_param!(zip_entry: none),
        php_param!(mode: string = ("'rb'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"rb")))))
    ) -> bool; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_entry_close" => zip_entry_close_fn(
        php_param!(zip_entry: none)
    ) -> bool; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_entry_read" => zip_entry_read_fn(
        php_param!(zip_entry: none),
        php_param!(len: int = php_default!(1024))
    ) -> (false|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use ZipArchive::getFromIndex() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_entry_name" => zip_entry_name_fn(
        php_param!(zip_entry: none)
    ) -> (false|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use ZipArchive::statIndex() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_entry_compressedsize" => zip_entry_compressedsize_fn(
        php_param!(zip_entry: none)
    ) -> (false|int); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use ZipArchive::statIndex() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_entry_filesize" => zip_entry_filesize_fn(
        php_param!(zip_entry: none)
    ) -> (false|int); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use ZipArchive::statIndex() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("zip", "zip_entry_compressionmethod" => zip_entry_compressionmethod_fn(
        php_param!(zip_entry: none)
    ) -> (false|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use ZipArchive::statIndex() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
];

/// `phpversion("zip")` / `ReflectionExtension::getVersion()`.
pub const VERSION: &str = "1.22.8";

impl crate::object::NativeData for ZipObj {
    fn destructor(&self) -> Option<crate::object::NativeDestructor> {
        Some(destroy_object)
    }

    // ext/zip/php_zip.c: php_zip_get_gc exposes properties only.
    fn gc_trace(&self, _: &mut dyn FnMut(&crate::zval::Zval)) {}

    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        if let Some(a) = &self.archive {
            // Streams can independently keep the archive and its callbacks
            // alive. Do not subtract their references as this object's edges.
            if Rc::strong_count(a) == 1 {
                let a = a.borrow();
                for v in [&a.cb.progress, &a.cb.cancel].into_iter().flatten() {
                    visit(v);
                }
            }
        }
    }
}

/// Write regular files and explicitly listed empty directories using the same
/// libzip backend as ZipArchive. The caller chooses archive-relative names.
pub fn write_archive<'a>(
    path: &std::path::Path,
    entries: impl IntoIterator<Item = (&'a std::path::Path, Option<(&'a std::path::Path, u32)>)>,
) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    use std::ptr::NonNull;

    struct Archive(NonNull<ffi::zip_t>);

    impl Archive {
        fn error(&self) -> Error {
            // libzip owns the message while this handle is open.
            Error::other(
                unsafe { CStr::from_ptr(ffi::zip_strerror(self.0.as_ptr())) }
                    .to_string_lossy()
                    .into_owned(),
            )
        }
    }

    impl Drop for Archive {
        fn drop(&mut self) {
            unsafe { ffi::zip_discard(self.0.as_ptr()) };
        }
    }

    let filename = CString::new(path.as_os_str().as_encoded_bytes())?;
    let mut entries = entries.into_iter().peekable();
    if entries.peek().is_none() {
        return std::fs::write(path, b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
    }
    let handle = ffi::zip_open(
        filename.as_ptr(),
        ZIP_CREATE | ZIP_TRUNCATE,
        std::ptr::null_mut(),
    );
    let archive = Archive(
        NonNull::new(handle)
            .ok_or_else(|| Error::new(ErrorKind::InvalidData, "could not open the ZIP output"))?,
    );
    for (name, file) in entries {
        let name = CString::new(name.as_os_str().as_encoded_bytes())?;
        if let Some((source, mode)) = file {
            let source = CString::new(source.as_os_str().as_encoded_bytes())?;
            let data = unsafe { ffi::zip_source_file(handle, source.as_ptr(), 0, -1) };
            if data.is_null() {
                return Err(archive.error());
            }
            let index = unsafe { ffi::zip_file_add(handle, name.as_ptr(), data, 0) };
            if index < 0 {
                unsafe { ffi::zip_source_free(data) };
                return Err(archive.error());
            }
            if unsafe {
                ffi::zip_file_set_external_attributes(handle, index as u64, 0, 3, mode << 16)
            } != 0
            {
                return Err(archive.error());
            }
        } else if unsafe { ffi::zip_dir_add(handle, name.as_ptr(), 0) } < 0 {
            return Err(archive.error());
        }
    }
    if unsafe { ffi::zip_close(handle) } != 0 {
        return Err(archive.error());
    }
    // zip_close freed the handle.
    std::mem::forget(archive);
    Ok(())
}
