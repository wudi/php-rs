//! ext/fileinfo (`ext/fileinfo/fileinfo.c`) on top of vendored libmagic.

#![allow(unsafe_op_in_unsafe_fn)]

mod cdf;
mod database;
mod json;
mod simh;

use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg, this_obj};
use crate::class::ClassEntry;
use crate::func::BuiltinFn;
use crate::object::Extra;
use crate::resource::ResourceKind;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::Zval;

/// CSV recognition for the libmagic dispatch and the future Rust backend.
/// The original BSD-licensed detector and its output bridge are credited in
/// third_party/fileinfo/libmagic/is_csv.c.
///
/// # Safety
/// A non-empty buffer must point to `len` readable bytes for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn php_rs_fileinfo_is_csv(data: *const u8, len: usize) -> c_int {
    if data.is_null() || len == 0 {
        return 0;
    }
    let bytes = unsafe { std::slice::from_raw_parts(data, len) };
    is_csv(bytes).into()
}

fn is_csv(bytes: &[u8]) -> bool {
    let mut bytes = bytes.iter().copied().peekable();
    let mut fields = 0;
    let mut expected = 0;
    let mut lines = 0;
    while let Some(byte) = bytes.next() {
        match byte {
            b'"' => {
                while let Some(byte) = bytes.next() {
                    if byte == b'"' && bytes.next_if_eq(&b'"').is_none() {
                        break;
                    }
                }
            }
            b',' => fields += 1,
            b'\n' => {
                lines += 1;
                if lines == 10 {
                    return expected > 1 && fields == expected;
                }
                if fields == 0 || (expected != 0 && fields != expected) {
                    return false;
                }
                expected = fields;
                fields = 0;
            }
            _ => {}
        }
    }
    // A partial last row is ignored, and one comma alone is insufficient.
    expected > 1 && lines >= 2
}

/// Recognize tar headers at libmagic's tar detection stage.
///
/// The original BSD-licensed detector and its output bridge are credited in
/// third_party/fileinfo/libmagic/is_tar.c.
///
/// # Safety
/// If non-null and at least 512 bytes long, the buffer must have 512 readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn php_rs_fileinfo_tar_type(data: *const u8, len: usize) -> c_int {
    if data.is_null() || len < 512 {
        return 0;
    }
    let header = unsafe { std::slice::from_raw_parts(data, 512) };
    let name = &header[..100];
    if let Some(end) = name.iter().position(|&byte| byte == 0)
        && end >= 8
        && name[..end].ends_with(b"/gpkg-1")
    {
        return 0;
    }

    let checksum = &header[148..156];
    let is_space = |byte: u8| matches!(byte, b' ' | b'\t'..=b'\r');
    let mut field = checksum
        .iter()
        .copied()
        .skip_while(|&byte| is_space(byte))
        .peekable();
    let mut recorded = 0;
    while let Some(&byte @ b'0'..=b'7') = field.peek() {
        recorded = recorded * 8 + u32::from(byte - b'0');
        field.next();
    }
    if field
        .peek()
        .is_some_and(|&byte| byte != 0 && !is_space(byte))
    {
        return 0;
    }
    let sum = header[..148]
        .iter()
        .chain(&header[156..])
        .map(|&byte| u32::from(byte))
        .sum::<u32>()
        + 8 * u32::from(b' ');
    if recorded != sum {
        return 0;
    }
    match &header[257..265] {
        b"ustar  \0" => 3,
        field if field.starts_with(b"ustar\0") => 2,
        _ => 1,
    }
}

// ---- libmagic FFI bindings --------------------------------------------------

#[allow(non_camel_case_types)]
pub enum magic_set {}

type PhpErrorCb = unsafe extern "C" fn(c_int, *const c_char);

unsafe extern "C" {
    fn magic_open(flags: c_int) -> *mut magic_set;
    fn magic_close(ms: *mut magic_set);
    fn magic_load(ms: *mut magic_set, magicfiles: *const c_char) -> c_int;
    fn magic_setflags(ms: *mut magic_set, flags: c_int) -> c_int;
    fn magic_getflags(ms: *mut magic_set) -> c_int;
    fn magic_file(ms: *mut magic_set, inname: *const c_char) -> *const c_char;
    fn magic_buffer(ms: *mut magic_set, buf: *const c_void, nb: usize) -> *const c_char;
    fn magic_error(ms: *mut magic_set) -> *const c_char;
    fn magic_errno(ms: *mut magic_set) -> c_int;
    fn php_compat_set_error_cb(cb: Option<PhpErrorCb>);
}

thread_local! {
    static CAPTURED_ERRORS: RefCell<Vec<(i32, String)>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "C" fn error_trampoline(err_type: c_int, msg: *const c_char) {
    if !msg.is_null() {
        let s = unsafe { CStr::from_ptr(msg).to_string_lossy().to_string() };
        CAPTURED_ERRORS.with(|cell| {
            cell.borrow_mut().push((err_type as i32, s));
        });
    }
}

fn with_error_capture<R>(vm: &mut Vm, fname: &str, f: impl FnOnce() -> R) -> R {
    CAPTURED_ERRORS.with(|cell| cell.borrow_mut().clear());
    unsafe { php_compat_set_error_cb(Some(error_trampoline)) };
    let result = f();
    unsafe { php_compat_set_error_cb(None) };
    let errors = CAPTURED_ERRORS.with(|cell| cell.borrow_mut().split_off(0));
    for (err_type, msg) in errors {
        if err_type == 8 {
            vm.notice(format!("{fname}(): {msg}"));
        } else {
            vm.warn(format!("{fname}(): {msg}"));
        }
    }
    result
}

// ---- Finfo object state -----------------------------------------------------

pub struct FinfoObj {
    pub magic: *mut magic_set,
}

impl Drop for FinfoObj {
    fn drop(&mut self) {
        if !self.magic.is_null() {
            unsafe { magic_close(self.magic) };
            self.magic = std::ptr::null_mut();
        }
    }
}

fn create_finfo(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(FinfoObj {
        magic: std::ptr::null_mut(),
    }))
}

pub static FINFO: BuiltinClass = BuiltinClass {
    name: "finfo",
    methods: &[
        ("__construct", finfo_construct),
        ("file", finfo_file_method),
        ("buffer", finfo_buffer_method),
        ("set_flags", finfo_set_flags_method),
    ],
    create: Some(create_finfo),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("finfo_open", finfo_open_func),
    ("finfo_close", finfo_close_func),
    ("finfo_set_flags", finfo_set_flags_func),
    ("finfo_file", finfo_file_func),
    ("finfo_buffer", finfo_buffer_func),
    ("mime_content_type", mime_content_type_func),
];

// ---- Implementation helpers -------------------------------------------------

fn open_magic(
    vm: &mut Vm,
    flags: i64,
    db_file: Option<&[u8]>,
    is_ctor: bool,
    fname: &str,
) -> Option<*mut magic_set> {
    let mut resolved_cstr: Option<CString> = None;
    if let Some(file_bytes) = db_file {
        if !file_bytes.is_empty() {
            if file_bytes.contains(&0) {
                vm.value_error(format!(
                    "{fname}(): Argument #2 ($magic_database) must not contain any null bytes"
                ));
                return None;
            }

            if file_bytes.len() >= 1024 {
                let basedir_set = vm
                    .ini
                    .get(b"open_basedir".as_slice())
                    .is_some_and(|v| !v.is_empty());
                let shown = String::from_utf8_lossy(file_bytes);
                if basedir_set {
                    if is_ctor {
                        vm.throw_error(
                            "Exception",
                            format!(
                                "finfo::__construct(): File name is longer than the maximum allowed path length on this platform (1024): {shown}"
                            ),
                        );
                    } else {
                        vm.warn(format!(
                            "finfo_open(): File name is longer than the maximum allowed path length on this platform (1024): {shown}"
                        ));
                    }
                } else if is_ctor {
                    vm.throw_error("Exception", "Constructor failed");
                }
                return None;
            }

            if crate::builtins::fs::check_open_basedir(vm, file_bytes) {
                if is_ctor {
                    vm.throw_error("Exception", "Constructor failed");
                }
                return None;
            }
            let abs = crate::builtins::fs::abs_path(vm, file_bytes);
            let shown = String::from_utf8_lossy(&abs);
            if !std::path::Path::new(std::str::from_utf8(&abs).unwrap_or("")).exists() {
                if is_ctor {
                    vm.throw_error(
                        "Exception",
                        format!("finfo::__construct({shown}): Failed to open stream: No such file or directory"),
                    );
                } else {
                    vm.warn(format!(
                        "{fname}({shown}): Failed to open stream: No such file or directory"
                    ));
                    vm.warn(format!(
                        "{fname}({shown}): Failed to open stream: No such file or directory"
                    ));
                    let quote = if vm.ini_on(b"html_errors") {
                        "&quot;"
                    } else {
                        "\""
                    };
                    vm.warn(format!(
                        "{fname}(): Failed to load magic database at {quote}{shown}{quote}"
                    ));
                }
                return None;
            }
            resolved_cstr = Some(CString::new(abs).unwrap());
        }
    }

    let magic = unsafe { magic_open(flags as c_int) };
    if magic.is_null() {
        if is_ctor {
            vm.throw_error("Exception", "Constructor failed");
        } else {
            vm.warn(format!("{fname}(): Invalid mode '{flags}'."));
        }
        return None;
    }

    let file_ptr = match &resolved_cstr {
        Some(c) => c.as_ptr(),
        None => std::ptr::null(),
    };

    let rc = with_error_capture(vm, fname, || unsafe { magic_load(magic, file_ptr) });
    if rc == -1 {
        if is_ctor {
            vm.throw_error("Exception", "Constructor failed");
        } else {
            let shown = match &resolved_cstr {
                Some(c) => c.to_string_lossy().to_string(),
                None => String::new(),
            };
            let quote = if vm.ini_on(b"html_errors") {
                "&quot;"
            } else {
                "\""
            };
            vm.warn(format!(
                "{fname}(): Failed to load magic database at {quote}{shown}{quote}"
            ));
        }
        unsafe { magic_close(magic) };
        return None;
    }

    Some(magic)
}

// ---- Methods & Functions ----------------------------------------------------

fn finfo_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let flags = if has_arg(args, 0) {
        to_long(&arg(args, 0))
    } else {
        0
    };

    let db_arg = arg(args, 1);
    let db_file = match &db_arg {
        Zval::Null => None,
        Zval::Str(s) => Some(s.as_bytes().to_vec()),
        _ if has_arg(args, 1) => Some(vm.zval_to_bytes_silent(&db_arg)),
        _ => None,
    };

    let magic = match open_magic(vm, flags, db_file.as_deref(), true, "finfo::__construct") {
        Some(m) => m,
        None => return Zval::Null,
    };

    if let Some(this) = this_obj(vm) {
        let _ = this.native::<FinfoObj, _>(|obj| {
            if !obj.magic.is_null() {
                unsafe { magic_close(obj.magic) };
            }
            obj.magic = magic;
        });
    }

    Zval::Null
}

fn finfo_open_func(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let flags = if has_arg(args, 0) {
        to_long(&arg(args, 0))
    } else {
        0
    };

    let db_arg = arg(args, 1);
    let db_file = match &db_arg {
        Zval::Null => None,
        Zval::Str(s) => Some(s.as_bytes().to_vec()),
        _ if has_arg(args, 1) => Some(vm.zval_to_bytes_silent(&db_arg)),
        _ => None,
    };

    let magic = match open_magic(vm, flags, db_file.as_deref(), false, "finfo_open") {
        Some(m) => m,
        None => return Zval::Bool(false),
    };

    let ce = match vm.find_class(b"finfo") {
        Some(c) => c,
        None => {
            unsafe { magic_close(magic) };
            return Zval::Bool(false);
        }
    };

    let obj = vm.instantiate_raw(&ce);
    let _ = obj.native::<FinfoObj, _>(|f| {
        f.magic = magic;
    });

    Zval::Obj(obj)
}

fn finfo_close_func(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let a0 = arg(args, 0);
    match &a0 {
        Zval::Obj(o) if o.class_name().eq_ignore_ascii_case(b"finfo") => Zval::Bool(true),
        _ => {
            vm.type_error(format!(
                "finfo_close(): Argument #1 ($finfo) must be of type finfo, {} given",
                a0.type_name()
            ));
            Zval::Null
        }
    }
}

fn finfo_set_flags_impl(vm: &mut Vm, magic: *mut magic_set, flags: i64) -> Zval {
    if magic.is_null() {
        vm.plain_error("Invalid finfo object");
        return Zval::Null;
    }
    unsafe { magic_setflags(magic, flags as c_int) };
    Zval::Bool(true)
}

fn finfo_set_flags_method(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let flags = to_long(&arg(args, 0));
    let this = match this_obj(vm) {
        Some(t) => t,
        None => {
            vm.plain_error("Invalid finfo object");
            return Zval::Null;
        }
    };
    let magic = this
        .native::<FinfoObj, _>(|f| f.magic)
        .unwrap_or(std::ptr::null_mut());
    finfo_set_flags_impl(vm, magic, flags)
}

fn finfo_set_flags_func(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let a0 = arg(args, 0);
    let o = match &a0 {
        Zval::Obj(o) if o.class_name().eq_ignore_ascii_case(b"finfo") => o.clone(),
        _ => {
            vm.type_error(format!(
                "finfo_set_flags(): Argument #1 ($finfo) must be of type finfo, {} given",
                a0.type_name()
            ));
            return Zval::Null;
        }
    };
    let flags = to_long(&arg(args, 1));
    let magic = o
        .native::<FinfoObj, _>(|f| f.magic)
        .unwrap_or(std::ptr::null_mut());
    finfo_set_flags_impl(vm, magic, flags)
}

fn finfo_buffer_impl(
    vm: &mut Vm,
    magic: *mut magic_set,
    buffer: &[u8],
    options: i64,
    has_context: bool,
    fname: &str,
) -> Zval {
    if magic.is_null() {
        vm.plain_error("Invalid finfo object");
        return Zval::Null;
    }

    if has_context {
        vm.deprecated(format!(
            "{fname}(): The $context parameter has no effect for finfo_buffer()"
        ));
    }

    let old_options = unsafe { magic_getflags(magic) };
    if options != 0 {
        unsafe { magic_setflags(magic, options as c_int) };
    }

    let ret = with_error_capture(vm, fname, || unsafe {
        magic_buffer(magic, buffer.as_ptr() as *const c_void, buffer.len())
    });

    if options != 0 {
        unsafe { magic_setflags(magic, old_options) };
    }

    if ret.is_null() {
        let err = unsafe { magic_error(magic) };
        let errno = unsafe { magic_errno(magic) };
        if errno != 0 && !err.is_null() {
            let err_str = unsafe { CStr::from_ptr(err).to_string_lossy() };
            vm.warn(format!("{fname}(): Failed identify data {errno}:{err_str}"));
        }
        Zval::Bool(false)
    } else {
        let s = unsafe { CStr::from_ptr(ret).to_bytes() };
        Zval::from(s)
    }
}

fn finfo_buffer_method(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let this = match this_obj(vm) {
        Some(t) => t,
        None => {
            vm.plain_error("Invalid finfo object");
            return Zval::Null;
        }
    };
    let magic = this
        .native::<FinfoObj, _>(|f| f.magic)
        .unwrap_or(std::ptr::null_mut());

    let buf_val = arg(args, 0);
    let buffer = vm.zval_to_bytes_silent(&buf_val);
    let options = if has_arg(args, 1) {
        to_long(&arg(args, 1))
    } else {
        0
    };
    let nargs = vm.frames.last().map(|f| f.num_args).unwrap_or(0);
    let has_ctx = nargs >= 3;

    finfo_buffer_impl(vm, magic, &buffer, options, has_ctx, "finfo::buffer")
}

fn finfo_buffer_func(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let a0 = arg(args, 0);
    let o = match &a0 {
        Zval::Obj(o) if o.class_name().eq_ignore_ascii_case(b"finfo") => o.clone(),
        _ => {
            vm.type_error(format!(
                "finfo_buffer(): Argument #1 ($finfo) must be of type finfo, {} given",
                a0.type_name()
            ));
            return Zval::Null;
        }
    };
    let magic = o
        .native::<FinfoObj, _>(|f| f.magic)
        .unwrap_or(std::ptr::null_mut());

    let buf_val = arg(args, 1);
    let buffer = vm.zval_to_bytes_silent(&buf_val);
    let options = if has_arg(args, 2) {
        to_long(&arg(args, 2))
    } else {
        0
    };
    let nargs = vm.frames.last().map(|f| f.num_args).unwrap_or(0);
    let has_ctx = nargs >= 4;

    finfo_buffer_impl(vm, magic, &buffer, options, has_ctx, "finfo_buffer")
}

fn finfo_file_impl(
    vm: &mut Vm,
    magic: *mut magic_set,
    path: &[u8],
    options: i64,
    context_val: &Zval,
    is_method: bool,
    fname: &str,
) -> Zval {
    if magic.is_null() {
        vm.plain_error("Invalid finfo object");
        return Zval::Null;
    }

    if path.is_empty() {
        if is_method {
            vm.value_error("finfo::file(): Argument #1 ($filename) must not be empty");
        } else {
            vm.value_error("finfo_file(): Argument #2 ($filename) must not be empty");
        }
        return Zval::Null;
    }

    if path.contains(&0) {
        let arg_num = if is_method { 1 } else { 2 };
        vm.value_error(format!(
            "{fname}(): Argument #{arg_num} ($filename) must not contain any null bytes"
        ));
        return Zval::Null;
    }

    if !matches!(context_val, Zval::Null | Zval::Undef) {
        let valid_context = match context_val {
            Zval::Resource(r) => matches!(*r.kind.borrow(), ResourceKind::Context(_)),
            _ => false,
        };
        if !valid_context {
            vm.throw_error(
                "TypeError",
                format!("{fname}(): supplied resource is not a valid Stream-Context resource"),
            );
            return Zval::Null;
        }
    }

    let old_options = unsafe { magic_getflags(magic) };
    if options != 0 {
        unsafe { magic_setflags(magic, options as c_int) };
    }

    // Check if path is a stream wrapper (contains ://)
    let res = if path.windows(3).any(|w| w == b"://") {
        let ctx = if matches!(context_val, Zval::Null | Zval::Undef) {
            None
        } else {
            Some(context_val.clone())
        };
        match crate::builtins::streams::open_wrapper_as(vm, path, b"rb", true, false, fname, &ctx) {
            Some(opened) => {
                let mut stream = opened.into_stream(vm, path, true, false, fname);
                if path.ends_with(b"/")
                    || matches!(&stream.data, crate::resource::StreamData::UserDir(_))
                {
                    Zval::from("directory")
                } else {
                    let mut data = Vec::new();
                    while data.len() < 65536 {
                        match stream.read_exact_up_to(8192, vm) {
                            Some(b) if b.is_empty() => break,
                            Some(b) => data.extend_from_slice(&b),
                            None => break,
                        }
                    }
                    let ret = with_error_capture(vm, fname, || unsafe {
                        magic_buffer(magic, data.as_ptr() as *const c_void, data.len())
                    });
                    if ret.is_null() {
                        Zval::Bool(false)
                    } else {
                        let s = unsafe { CStr::from_ptr(ret).to_bytes() };
                        Zval::from(s)
                    }
                }
            }
            None => Zval::Bool(false),
        }
    } else {
        // Local file
        if crate::builtins::fs::check_open_basedir(vm, path) {
            Zval::Bool(false)
        } else {
            let abs = crate::builtins::fs::abs_path(vm, path);
            let shown = String::from_utf8_lossy(path);
            let path_str = match std::str::from_utf8(&abs) {
                Ok(s) => s,
                Err(_) => {
                    vm.warn(format!(
                        "{fname}({shown}): Failed to open stream: No such file or directory"
                    ));
                    return Zval::Bool(false);
                }
            };
            let p = std::path::Path::new(path_str);
            match std::fs::symlink_metadata(p) {
                Ok(meta) => {
                    if meta.is_dir() {
                        Zval::from("directory")
                    } else {
                        let c_path = CString::new(abs.clone()).unwrap();
                        let ret = with_error_capture(vm, fname, || unsafe {
                            magic_file(magic, c_path.as_ptr())
                        });
                        if ret.is_null() {
                            let err = unsafe { magic_error(magic) };
                            let errno = unsafe { magic_errno(magic) };
                            if errno != 0 && !err.is_null() {
                                let err_str = unsafe { CStr::from_ptr(err).to_string_lossy() };
                                vm.warn(format!(
                                    "{fname}(): Failed identify data {errno}:{err_str}"
                                ));
                            }
                            Zval::Bool(false)
                        } else {
                            let s = unsafe { CStr::from_ptr(ret).to_bytes() };
                            Zval::from(s)
                        }
                    }
                }
                Err(_) => {
                    vm.warn(format!(
                        "{fname}({shown}): Failed to open stream: No such file or directory"
                    ));
                    Zval::Bool(false)
                }
            }
        }
    };

    if options != 0 {
        unsafe { magic_setflags(magic, old_options) };
    }

    res
}

fn finfo_file_method(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let this = match this_obj(vm) {
        Some(t) => t,
        None => {
            vm.plain_error("Invalid finfo object");
            return Zval::Null;
        }
    };
    let magic = this
        .native::<FinfoObj, _>(|f| f.magic)
        .unwrap_or(std::ptr::null_mut());

    let path_val = arg(args, 0);
    let path = vm.zval_to_bytes_silent(&path_val);
    let options = if has_arg(args, 1) {
        to_long(&arg(args, 1))
    } else {
        0
    };
    let context_val = arg(args, 2);

    finfo_file_impl(vm, magic, &path, options, &context_val, true, "finfo::file")
}

fn finfo_file_func(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let a0 = arg(args, 0);
    let o = match &a0 {
        Zval::Obj(o) if o.class_name().eq_ignore_ascii_case(b"finfo") => o.clone(),
        _ => {
            vm.type_error(format!(
                "finfo_file(): Argument #1 ($finfo) must be of type finfo, {} given",
                a0.type_name()
            ));
            return Zval::Null;
        }
    };
    let magic = o
        .native::<FinfoObj, _>(|f| f.magic)
        .unwrap_or(std::ptr::null_mut());

    let path_val = arg(args, 1);
    let path = vm.zval_to_bytes_silent(&path_val);
    let options = if has_arg(args, 2) {
        to_long(&arg(args, 2))
    } else {
        0
    };
    let context_val = arg(args, 3);

    finfo_file_impl(vm, magic, &path, options, &context_val, false, "finfo_file")
}

fn mime_content_type_func(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let a0 = arg(args, 0);
    match &a0 {
        Zval::Str(s) => {
            let path = s.as_bytes();
            if path.is_empty() {
                vm.value_error("mime_content_type(): Argument #1 ($filename) must not be empty");
                return Zval::Null;
            }
            if path.contains(&0) {
                vm.type_error(
                    "mime_content_type(): Argument #1 ($filename) must not contain any null bytes",
                );
                return Zval::Null;
            }

            let magic = unsafe { magic_open(16) }; // MAGIC_MIME_TYPE = 16
            if magic.is_null() {
                vm.warn("mime_content_type(): Failed to load magic database");
                return Zval::Bool(false);
            }
            if unsafe { magic_load(magic, std::ptr::null()) } == -1 {
                let err = unsafe { magic_error(magic) };
                let errno = unsafe { magic_errno(magic) };
                let err_str = if !err.is_null() {
                    unsafe { CStr::from_ptr(err).to_string_lossy().to_string() }
                } else {
                    String::new()
                };
                vm.warn(format!(
                    "mime_content_type(): Failed identify data {errno}:{err_str}"
                ));
                unsafe { magic_close(magic) };
                return Zval::Bool(false);
            }

            let res = if path.windows(3).any(|w| w == b"://") {
                match crate::builtins::streams::open_wrapper_as(
                    vm,
                    path,
                    b"rb",
                    true,
                    false,
                    "mime_content_type",
                    &None,
                ) {
                    Some(opened) => {
                        let mut stream =
                            opened.into_stream(vm, path, true, false, "mime_content_type");
                        if path.ends_with(b"/")
                            || matches!(&stream.data, crate::resource::StreamData::UserDir(_))
                        {
                            Zval::from("directory")
                        } else {
                            let mut data = Vec::new();
                            while data.len() < 65536 {
                                match stream.read_exact_up_to(8192, vm) {
                                    Some(b) if b.is_empty() => break,
                                    Some(b) => data.extend_from_slice(&b),
                                    None => break,
                                }
                            }
                            let ret = with_error_capture(vm, "mime_content_type", || unsafe {
                                magic_buffer(magic, data.as_ptr() as *const c_void, data.len())
                            });
                            if ret.is_null() {
                                Zval::Bool(false)
                            } else {
                                let s = unsafe { CStr::from_ptr(ret).to_bytes() };
                                Zval::from(s)
                            }
                        }
                    }
                    None => Zval::Bool(false),
                }
            } else {
                if crate::builtins::fs::check_open_basedir(vm, path) {
                    unsafe { magic_close(magic) };
                    return Zval::Bool(false);
                }
                let abs = crate::builtins::fs::abs_path(vm, path);
                let shown = String::from_utf8_lossy(path);
                let path_str = match std::str::from_utf8(&abs) {
                    Ok(s) => s,
                    Err(_) => {
                        vm.warn(format!("mime_content_type({shown}): Failed to open stream: No such file or directory"));
                        unsafe { magic_close(magic) };
                        return Zval::Bool(false);
                    }
                };
                let p = std::path::Path::new(path_str);
                match std::fs::symlink_metadata(p) {
                    Ok(meta) => {
                        if meta.is_dir() {
                            Zval::from("directory")
                        } else {
                            let c_path = CString::new(abs.clone()).unwrap();
                            let ret = with_error_capture(vm, "mime_content_type", || unsafe {
                                magic_file(magic, c_path.as_ptr())
                            });
                            if ret.is_null() {
                                let err = unsafe { magic_error(magic) };
                                let errno = unsafe { magic_errno(magic) };
                                if errno != 0 && !err.is_null() {
                                    let err_str = unsafe { CStr::from_ptr(err).to_string_lossy() };
                                    vm.warn(format!("mime_content_type(): Failed identify data {errno}:{err_str}"));
                                }
                                Zval::Bool(false)
                            } else {
                                let s = unsafe { CStr::from_ptr(ret).to_bytes() };
                                Zval::from(s)
                            }
                        }
                    }
                    Err(_) => {
                        vm.warn(format!("mime_content_type({shown}): Failed to open stream: No such file or directory"));
                        Zval::Bool(false)
                    }
                }
            };

            unsafe { magic_close(magic) };
            res
        }
        Zval::Resource(r) => {
            let magic = unsafe { magic_open(16) };
            if magic.is_null() {
                vm.warn("mime_content_type(): Failed to load magic database");
                return Zval::Bool(false);
            }
            if unsafe { magic_load(magic, std::ptr::null()) } == -1 {
                unsafe { magic_close(magic) };
                return Zval::Bool(false);
            }

            let mut borrow = r.kind.borrow_mut();
            match &mut *borrow {
                ResourceKind::Stream(s) => {
                    let pos = s.position;
                    let _ = s.seek(0, 0, vm);
                    let mut data = Vec::new();
                    while data.len() < 65536 {
                        match s.read_exact_up_to(8192, vm) {
                            Some(b) if b.is_empty() => break,
                            Some(b) => data.extend_from_slice(&b),
                            None => break,
                        }
                    }
                    let ret = with_error_capture(vm, "mime_content_type", || unsafe {
                        magic_buffer(magic, data.as_ptr() as *const c_void, data.len())
                    });
                    let out = if ret.is_null() {
                        Zval::Bool(false)
                    } else {
                        let bytes = unsafe { CStr::from_ptr(ret).to_bytes() };
                        Zval::from(bytes)
                    };
                    unsafe { magic_close(magic) };
                    let _ = s.seek(pos, 0, vm);
                    out
                }
                _ => {
                    unsafe { magic_close(magic) };
                    vm.type_error(
                        "mime_content_type(): Argument #1 ($filename) must be of type resource|string, resource given",
                    );
                    Zval::Null
                }
            }
        }
        Zval::Obj(o) => {
            let name = String::from_utf8_lossy(&o.class_name()).to_string();
            vm.type_error(format!(
                "mime_content_type(): Argument #1 ($filename) must be of type resource|string, {name} given"
            ));
            Zval::Null
        }
        _ => {
            let type_str = match &a0 {
                Zval::Null => "null",
                Zval::Long(_) => "int",
                Zval::Double(_) => "float",
                Zval::Bool(_) => "bool",
                Zval::Arr(_) => "array",
                _ => a0.type_name(),
            };
            vm.type_error(format!(
                "mime_content_type(): Argument #1 ($filename) must be of type resource|string, {type_str} given"
            ));
            Zval::Null
        }
    }
}

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(FinfoObj, FinfoObj { magic: _ });
