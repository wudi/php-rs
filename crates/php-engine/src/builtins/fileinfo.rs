//! ext/fileinfo (`ext/fileinfo/fileinfo.c`) using the Rust libmagic port.

#![deny(unsafe_code)]

mod buffer;
mod buffer_native;
mod cdf;
mod cdf_decode;
mod cdf_native;
mod cdf_time;
mod database;
mod database_native;
mod der;
mod detectors;
mod encoding;
mod evaluator;
mod filesystem;
mod format;
mod format_bytes;
mod format_native;
mod groups;
mod json;
mod matching;
mod offset;
mod offset_native;
mod operand;
mod output;
mod printf;
mod printf_native;
mod regex;
mod regex_native;
mod rule;
mod rule_database;
mod rule_format;
mod simh;
mod state;
mod storage;
mod text;

use crate::args::Arguments as CallArgs;
use std::cell::RefCell;
use std::ffi::CString;
use std::os::raw::c_int;
use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg, this_obj};
use crate::class::ClassEntry;
use crate::object::Extra;
use crate::resource::ResourceKind;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::Zval;

// ---- Fileinfo state ---------------------------------------------------------

use state::{
    MagicHandle, file_getbuffer, file_reset, magic_errno, magic_error, magic_getflags, magic_open,
    magic_set, magic_setflags,
};

fn magic_buffer(ms: &mut magic_set, bytes: &[u8]) -> bool {
    file_reset(ms, 1) >= 0 && detectors::file_buffer(ms, None, bytes) >= 0
}

thread_local! {
    static CAPTURED_ERRORS: RefCell<Vec<(i32, String)>> = const { RefCell::new(Vec::new()) };
}

fn capture_diagnostic(err_type: i32, bytes: &[u8]) {
    let bytes = bytes.split(|&byte| byte == 0).next().unwrap_or_default();
    let message = String::from_utf8_lossy(bytes);
    let message = message.into_owned();
    CAPTURED_ERRORS.with(|cell| cell.borrow_mut().push((err_type, message)));
}

fn with_error_capture<R>(vm: &mut Vm, fname: &str, f: impl FnOnce() -> R) -> R {
    CAPTURED_ERRORS.with(|cell| cell.borrow_mut().clear());
    let result = f();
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

/// An owned result leaves the engine borrow before PHP diagnostics can reenter.
struct Detection {
    bytes: Option<Vec<u8>>,
    error: Option<(c_int, Vec<u8>)>,
}

impl Detection {
    fn capture(state: &mut magic_set, success: bool) -> Self {
        // Snapshots replace borrowed native-style views, not PHP owning strings.
        let _pause = crate::mem::pause();
        if success && let Some(bytes) = file_getbuffer(state) {
            return Self {
                bytes: Some(format_bytes::c_text(bytes).to_bytes().to_vec()),
                error: None,
            };
        }
        let errno = magic_errno(state);
        Self {
            bytes: None,
            error: magic_error(state)
                .map(|bytes| (errno, format_bytes::c_text(bytes).to_bytes().to_vec())),
        }
    }

    fn plain_zval(self) -> Zval {
        self.bytes
            .map_or(Zval::Bool(false), |bytes| Zval::from(bytes.as_slice()))
    }

    fn into_zval(self, vm: &mut Vm, fname: &str, always_warn: bool) -> Zval {
        if let Some(bytes) = self.bytes {
            return Zval::from(bytes.as_slice());
        }
        if let Some((errno, bytes)) = self.error {
            let message = String::from_utf8_lossy(&bytes);
            vm.warn(format!("{fname}(): Failed identify data {errno}:{message}"));
        } else if always_warn {
            vm.warn(format!("{fname}(): Failed identify data 0:(null)"));
        }
        Zval::Bool(false)
    }
}

fn identify_buffer(vm: &mut Vm, magic: &MagicHandle, bytes: &[u8], fname: &str) -> Detection {
    identify_buffer_impl(vm, magic, bytes, fname, true)
}

fn prepare_stream(magic: &MagicHandle) -> bool {
    magic.with(|state| file_reset(state, 1) == 0)
}

fn identify_buffer_impl(
    vm: &mut Vm,
    magic: &MagicHandle,
    bytes: &[u8],
    fname: &str,
    reset: bool,
) -> Detection {
    with_error_capture(vm, fname, || {
        magic.with(|state| {
            let success = if reset {
                magic_buffer(state, bytes)
            } else {
                !state::has_error(state) && detectors::file_buffer(state, None, bytes) >= 0
            };
            Detection::capture(state, success)
        })
    })
}

// ---- Finfo object state -----------------------------------------------------

pub struct FinfoObj {
    magic: Option<MagicHandle>,
}

const _: () = assert!(std::mem::size_of::<FinfoObj>() == std::mem::size_of::<usize>());

fn create_finfo(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(FinfoObj { magic: None }))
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

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("fileinfo", "finfo_open" => finfo_open_func(
        php_param!(flags: int = php_constant_default!(FILEINFO_NONE)),
        php_param!(magic_database: (null|string) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"finfo"))] }]),
    php_function!("fileinfo", "finfo_close" => finfo_close_func(
        php_param!(finfo: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"finfo"))] }])
    ) -> true; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.5")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"as finfo objects are freed automatically"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("fileinfo", "finfo_set_flags" => finfo_set_flags_func(
        php_param!(finfo: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"finfo"))] }]),
        php_param!(flags: int)
    ) -> true),
    php_function!("fileinfo", "finfo_file" => finfo_file_func(
        php_param!(finfo: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"finfo"))] }]),
        php_param!(filename: string),
        php_param!(flags: int = php_constant_default!(FILEINFO_NONE)),
        php_param!(context: none = php_default!(null))
    ) -> (false|string)),
    php_function!("fileinfo", "finfo_buffer" => finfo_buffer_func(
        php_param!(finfo: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"finfo"))] }]),
        php_param!(string: string),
        php_param!(flags: int = php_constant_default!(FILEINFO_NONE)),
        php_param!(context: none = php_default!(null))
    ) -> (false|string)),
    php_function!("fileinfo", "mime_content_type" => mime_content_type_func(
        php_param!(filename: none)
    ) -> (false|string)),
];

// ---- Implementation helpers -------------------------------------------------

fn open_magic(
    vm: &mut Vm,
    flags: i64,
    db_file: Option<&[u8]>,
    is_ctor: bool,
    fname: &str,
) -> Option<MagicHandle> {
    let mut resolved_cstr: Option<CString> = None;
    if let Some(file_bytes) = db_file
        && !file_bytes.is_empty()
    {
        if file_bytes.contains(&0) {
            vm.value_error(format!(
                "{fname}(): Argument #2 ($magic_database) must not contain any null bytes"
            ));
            return None;
        }

        let maxpathlen = libc::PATH_MAX as usize;
        if file_bytes.len() >= maxpathlen {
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
                                "finfo::__construct(): File name is longer than the maximum allowed path length on this platform ({maxpathlen}): {shown}"
                            ),
                        );
                } else {
                    vm.warn(format!(
                            "finfo_open(): File name is longer than the maximum allowed path length on this platform ({maxpathlen}): {shown}"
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

    let Some(magic) = magic_open(flags as c_int) else {
        if is_ctor {
            vm.throw_error("Exception", "Constructor failed");
        } else {
            vm.warn(format!("{fname}(): Invalid mode '{flags}'."));
        }
        return None;
    };

    let rc = with_error_capture(vm, fname, || {
        magic.with(|state| database::load(state, resolved_cstr.as_deref()))
    });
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
        return None;
    }

    Some(magic)
}

// ---- Methods & Functions ----------------------------------------------------

fn finfo_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
            obj.magic = Some(magic);
        });
    }

    Zval::Null
}

fn finfo_open_func(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
            return Zval::Bool(false);
        }
    };

    let obj = vm.instantiate_raw(&ce);
    let _ = obj.native::<FinfoObj, _>(|f| {
        f.magic = Some(magic);
    });

    Zval::Obj(obj)
}

fn finfo_close_func(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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

fn finfo_set_flags_impl(vm: &mut Vm, magic: Option<MagicHandle>, flags: i64) -> Zval {
    let Some(magic) = magic else {
        vm.plain_error("Invalid finfo object");
        return Zval::Null;
    };
    magic.with(|state| state.flags = flags as c_int);
    Zval::Bool(true)
}

fn finfo_set_flags_method(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let flags = to_long(&arg(args, 0));
    let this = match this_obj(vm) {
        Some(t) => t,
        None => {
            vm.plain_error("Invalid finfo object");
            return Zval::Null;
        }
    };
    let magic = this.native::<FinfoObj, _>(|f| f.magic.clone()).flatten();
    finfo_set_flags_impl(vm, magic, flags)
}

fn finfo_set_flags_func(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
    let magic = o.native::<FinfoObj, _>(|f| f.magic.clone()).flatten();
    finfo_set_flags_impl(vm, magic, flags)
}

fn finfo_buffer_impl(
    vm: &mut Vm,
    magic: Option<MagicHandle>,
    buffer: &[u8],
    options: i64,
    has_context: bool,
    fname: &str,
) -> Zval {
    let Some(magic) = magic else {
        vm.plain_error("Invalid finfo object");
        return Zval::Null;
    };

    if has_context {
        vm.deprecated(format!(
            "{fname}(): The $context parameter has no effect for finfo_buffer()"
        ));
    }

    let old_options = magic.with(|state| state.flags);
    if options != 0 {
        magic.with(|state| state.flags = options as c_int);
    }

    let result = identify_buffer(vm, &magic, buffer, fname);

    if options != 0 {
        magic.with(|state| state.flags = old_options);
    }
    result.into_zval(vm, fname, false)
}

fn finfo_buffer_method(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let this = match this_obj(vm) {
        Some(t) => t,
        None => {
            vm.plain_error("Invalid finfo object");
            return Zval::Null;
        }
    };
    let magic = this.native::<FinfoObj, _>(|f| f.magic.clone()).flatten();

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

fn finfo_buffer_func(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
    let magic = o.native::<FinfoObj, _>(|f| f.magic.clone()).flatten();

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
    magic: Option<MagicHandle>,
    path: &[u8],
    options: i64,
    context_val: &Zval,
    is_method: bool,
    fname: &str,
) -> Zval {
    let Some(magic) = magic else {
        vm.plain_error("Invalid finfo object");
        return Zval::Null;
    };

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

    let old_options = magic.with(|state| state.flags);
    if options != 0 {
        magic.with(|state| state.flags = options as c_int);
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
                    let ready = prepare_stream(&magic);
                    let mut data = Vec::new();
                    while ready && data.len() < 65536 {
                        match stream.read_exact_up_to(8192, vm) {
                            Some(b) if b.is_empty() => break,
                            Some(b) => data.extend_from_slice(&b),
                            None => break,
                        }
                    }
                    identify_buffer_impl(vm, &magic, &data, fname, false).plain_zval()
                }
            }
            None => Zval::Bool(false),
        }
    } else {
        filesystem::classify(vm, &magic, path, fname)
    };

    if options != 0 {
        magic.with(|state| state.flags = old_options);
    }

    res
}

fn finfo_file_method(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let this = match this_obj(vm) {
        Some(t) => t,
        None => {
            vm.plain_error("Invalid finfo object");
            return Zval::Null;
        }
    };
    let magic = this.native::<FinfoObj, _>(|f| f.magic.clone()).flatten();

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

fn finfo_file_func(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
    let magic = o.native::<FinfoObj, _>(|f| f.magic.clone()).flatten();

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

fn mime_content_type_func(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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

            let Some(magic) = magic_open(16) else {
                // MAGIC_MIME_TYPE = 16
                vm.warn("mime_content_type(): Failed to load magic database");
                return Zval::Bool(false);
            };
            if magic.with(|state| database::load(state, None)) == -1 {
                let (errno, err_str) = magic.with(|state| {
                    let _pause = crate::mem::pause();
                    let err = magic_error(state);
                    let text = err.map_or_else(String::new, |bytes| {
                        String::from_utf8_lossy(format_bytes::c_text(bytes).to_bytes()).into_owned()
                    });
                    (magic_errno(state), text)
                });
                vm.warn(format!(
                    "mime_content_type(): Failed identify data {errno}:{err_str}"
                ));
                drop(magic);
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
                            let ready = prepare_stream(&magic);
                            let mut data = Vec::new();
                            while ready && data.len() < 65536 {
                                match stream.read_exact_up_to(8192, vm) {
                                    Some(b) if b.is_empty() => break,
                                    Some(b) => data.extend_from_slice(&b),
                                    None => break,
                                }
                            }
                            identify_buffer_impl(vm, &magic, &data, "mime_content_type", false)
                                .plain_zval()
                        }
                    }
                    None => Zval::Bool(false),
                }
            } else {
                filesystem::classify(vm, &magic, path, "mime_content_type")
            };

            drop(magic);
            res
        }
        Zval::Resource(r) => {
            let Some(magic) = magic_open(16) else {
                vm.warn("mime_content_type(): Failed to load magic database");
                return Zval::Bool(false);
            };
            if magic.with(|state| database::load(state, None)) == -1 {
                drop(magic);
                return Zval::Bool(false);
            }

            let mut borrow = r.kind.borrow_mut();
            match &mut *borrow {
                ResourceKind::Stream(s) => {
                    let pos = s.position;
                    let _ = s.seek(0, 0, vm);
                    let ready = prepare_stream(&magic);
                    let mut data = Vec::new();
                    while ready && data.len() < 65536 {
                        match s.read_exact_up_to(8192, vm) {
                            Some(b) if b.is_empty() => break,
                            Some(b) => data.extend_from_slice(&b),
                            None => break,
                        }
                    }
                    let out = identify_buffer_impl(vm, &magic, &data, "mime_content_type", false)
                        .plain_zval();
                    drop(magic);
                    let _ = s.seek(pos, 0, vm);
                    out
                }
                _ => {
                    drop(magic);
                    vm.type_error(
                        "mime_content_type(): Argument #1 ($filename) must be of type resource|string, resource given",
                    );
                    Zval::Null
                }
            }
        }
        Zval::Obj(o) => {
            let name = String::from_utf8_lossy(o.class_name()).to_string();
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
