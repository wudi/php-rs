//! ext/libxml's function surface (`ext/libxml/libxml.c`): the internal
//! error list and the entity-loader toggles.
//!
//! `libxml_use_internal_errors(true)` installs libxml2's global structured
//! error handler, exactly as Zend does. libxml2 prefers it over a parser
//! context's `sax->error`, so every parse path (dom, SimpleXML, ext/xml,
//! XMLReader, libxslt) reports into `LIBXML(error_list)` instead of a PHP
//! warning without each path knowing about the flag.

use crate::args::Arguments as CallArgs;
use std::os::raw::{c_char, c_int, c_void};

use super::ffi;
use crate::array::ZArray;
use crate::builtins::{arg, has_arg};
use crate::resource::ResourceKind;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// One entry of `LIBXML(error_list)` (`xmlError`).
#[derive(Clone, Default)]
pub struct XmlError {
    pub level: i64,
    pub code: i64,
    pub column: i64,
    pub message: Vec<u8>,
    pub file: Vec<u8>,
    pub line: i64,
}

/// `LIBXML(error_list)` plus the loader/context settings, per VM.
#[derive(Default)]
pub struct LibxmlState {
    /// the structured error handler is installed
    pub internal: bool,
    pub errors: Vec<XmlError>,
    last_rust_error: Option<XmlError>,
    /// `LIBXML(entity_loader_callback)`
    pub entity_loader: Option<Zval>,
    /// `LIBXML(entity_loader_disabled)`
    pub entity_loader_disabled: bool,
    /// `LIBXML(stream_context)`
    pub streams_context: Option<Zval>,
}

/// `php_libxml_structured_error_handler`: libxml2 hands over a complete
/// `xmlError`; the fields are copied into the VM's list.
unsafe extern "C" fn structured_error(
    level: c_int,
    code: c_int,
    column: c_int,
    message: *const c_char,
    file: *const c_char,
    line: c_int,
    _user: *mut c_void,
) {
    let Some(p) = crate::builtins::xmlrw::cb_vm() else {
        return;
    };
    let bytes = |p: *const c_char| {
        if p.is_null() {
            Vec::new()
        } else {
            unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec()
        }
    };
    let vm = unsafe { &mut *p.cast::<Vm<'_>>() };
    vm.ext.libxml.errors.push(XmlError {
        level: level as i64,
        code: code as i64,
        column: column as i64,
        message: bytes(message),
        file: bytes(file),
        line: line as i64,
    });
}

/// `php_libxml_issue_error` for a message outside a parser (libxslt): the
/// internal list gets an `XML_ERR_ERROR`/`XML_ERR_INTERNAL_ERROR` with no
/// location, otherwise the caller reports its usual warning.
pub fn issue_generic_error(vm: &mut Vm, msg: &[u8]) -> bool {
    if !vm.ext.libxml.internal {
        return false;
    }
    let mut message = msg.to_vec();
    while message.last() == Some(&b'\n') {
        message.pop();
    }
    vm.ext.libxml.errors.push(XmlError {
        level: 2,
        code: 1,
        column: 0,
        message,
        file: Vec::new(),
        line: 0,
    });
    true
}

/// Report an invalid scalar encountered by the Rust XML name validator.
pub(in crate::builtins) fn report_invalid_name_scalar(code: u32) {
    let message = format!("Char 0x{code:X} out of allowed range");
    let Some(vm) = crate::builtins::xmlrw::cb_vm() else {
        return;
    };
    let vm = unsafe { &mut *vm.cast::<Vm<'_>>() };
    record_parser_error(
        vm,
        XmlError {
            level: 3,
            code: 9,
            message: format!("{message}\n").into_bytes(),
            ..XmlError::default()
        },
    );
    if !vm.ext.libxml.internal && !vm.bailout && !vm.exiting && vm.exception.is_none() {
        let function = vm.current_function_name();
        vm.docref_warning(&function, message.as_bytes());
    }
}

pub(super) fn record_parser_error(vm: &mut Vm, error: XmlError) {
    // A later native error takes precedence over this Rust error.
    unsafe { ffi::xmlResetLastError() };
    vm.ext.libxml.last_rust_error = Some(error.clone());
    if vm.ext.libxml.internal {
        vm.ext.libxml.errors.push(error);
    }
}

/// The `LibXMLError` object `php_libxml_create_error_object` builds.
fn error_object(vm: &mut Vm, e: &XmlError) -> Zval {
    let Some(ce) = vm.find_class_noload(b"LibXMLError") else {
        return Zval::Bool(false);
    };
    let Some(o) = vm.instantiate(&ce) else {
        return Zval::Bool(false);
    };
    let values: [(&str, Zval); 6] = [
        ("level", Zval::Long(e.level)),
        ("code", Zval::Long(e.code)),
        ("column", Zval::Long(e.column)),
        ("message", Zval::Str(ZStr::from_slice(&e.message))),
        ("file", Zval::Str(ZStr::from_slice(&e.file))),
        ("line", Zval::Long(e.line)),
    ];
    {
        let mut props = o.props.borrow_mut();
        for (name, value) in values {
            if let Some(info) = ce.props.get(&ZStr::from(name))
                && let Some(slot) = props.get_mut(info.slot as usize)
            {
                *slot = value;
            }
        }
    }
    Zval::Obj(o)
}

/// Re-parse `source` with libxml2 so a failed WSDL load can quote
/// `xmlGetLastError()->message` exactly as `php_sdl.c` does (bug44811).
/// `soap_xmlParse_ex` nulls SAX error/warning callbacks; `NOERROR`/`NOWARNING`
/// keep the probe from emitting PHP warnings while still filling last_error.
pub(crate) fn soap_wsdl_parse_error_message(source: &[u8]) -> Option<String> {
    unsafe { ffi::xmlResetLastError() };
    let nul = crate::zval::prefix_nul(source);
    let _quiet = crate::builtins::xmlrw::Quiet::new();
    let doc = unsafe {
        ffi::xmlReadMemory(
            nul.as_ptr() as *const c_char,
            nul.len() as c_int,
            std::ptr::null(),
            std::ptr::null(),
            ffi::XML_PARSE_HUGE | ffi::XML_PARSE_NOERROR | ffi::XML_PARSE_NOWARNING,
        )
    };
    if !doc.is_null() {
        unsafe { ffi::xmlFreeDoc(doc) };
        return None;
    }
    libxml_last_error().map(|error| String::from_utf8_lossy(&error.message).into_owned())
}

/// `xmlGetLastError()` as a `LibXMLError`, for when the internal list is off.
fn libxml_last_error() -> Option<XmlError> {
    let (mut level, mut code, mut column, mut line) = (0, 0, 0, 0);
    let (mut message, mut file) = (std::ptr::null(), std::ptr::null());
    let found = unsafe {
        ffi::php_dom_shim_get_last_error(
            &mut level,
            &mut code,
            &mut column,
            &mut message,
            &mut file,
            &mut line,
        )
    };
    if found == 0 {
        return None;
    }
    let bytes = |p: *const c_char| {
        if p.is_null() {
            Vec::new()
        } else {
            unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec()
        }
    };
    Some(XmlError {
        level: level as i64,
        code: code as i64,
        column: column as i64,
        message: bytes(message),
        file: bytes(file),
        line: line as i64,
    })
}

pub fn use_internal_errors(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let previous = vm.ext.libxml.internal;
    let value = arg(a, 0);
    // Z_PARAM_BOOL_OR_NULL: an omitted or null argument only queries
    if value.is_null() {
        return Zval::Bool(previous);
    }
    if crate::vm::ops::truthy(&value) {
        if !previous {
            vm.ext.libxml.internal = true;
            unsafe {
                ffi::php_dom_shim_set_structured_errors(
                    Some(structured_error),
                    std::ptr::null_mut(),
                )
            };
        }
    } else {
        vm.ext.libxml.internal = false;
        vm.ext.libxml.errors.clear();
        unsafe { ffi::php_dom_shim_set_structured_errors(None, std::ptr::null_mut()) };
    }
    Zval::Bool(previous)
}

pub fn get_last_error(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let error = if vm.ext.libxml.internal {
        vm.ext.libxml.errors.last().cloned()
    } else {
        libxml_last_error().or_else(|| vm.ext.libxml.last_rust_error.clone())
    };
    match error {
        Some(e) => error_object(vm, &e),
        None => Zval::Bool(false),
    }
}

pub fn get_errors(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let errors = if vm.ext.libxml.internal {
        vm.ext.libxml.errors.clone()
    } else {
        Vec::new()
    };
    let mut out = ZArray::new();
    for e in &errors {
        out.push(error_object(vm, e));
    }
    Zval::arr(out)
}

pub fn clear_errors(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    unsafe { ffi::xmlResetLastError() };
    vm.ext.libxml.last_rust_error = None;
    if vm.ext.libxml.internal {
        vm.ext.libxml.errors.clear();
    }
    Zval::Null
}

pub fn disable_entity_loader(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let old = vm.ext.libxml.entity_loader_disabled;
    vm.ext.libxml.entity_loader_disabled = !has_arg(a, 0) || crate::vm::ops::truthy(&arg(a, 0));
    Zval::Bool(old)
}

pub fn set_external_entity_loader(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let cb = arg(a, 0);
    if !cb.is_null() {
        if !vm.is_callable(&cb, None) {
            crate::builtins::funcs::callback_type_error(vm, &cb, 1, true);
            return Zval::Null;
        }
        vm.ext.libxml.entity_loader = Some(cb);
    } else {
        vm.ext.libxml.entity_loader = None;
    }
    // `php_libxml_initialize` installs the pre-loader; the trampoline must be
    // in place before the first parse needs it
    unsafe { ffi::php_dom_shim_set_entity_loader(Some(entity_loader)) };
    Zval::Bool(true)
}

pub fn get_external_entity_loader(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    vm.ext.libxml.entity_loader.clone().unwrap_or(Zval::Null)
}

/// `php_libxml_ctx_error`: a message from the entity loader belongs to a
/// parser context, so it carries ` in <file>, line: N` (or `Entity`) and goes
/// through `php_error_docref`, not the bare generic warning.
fn ctx_error(vm: &mut Vm, ctxt: ffi::xmlParserCtxtPtr, msg: &[u8]) {
    let mut message = msg.to_vec();
    while message.last() == Some(&b'\n') {
        message.pop();
    }
    let line = unsafe { ffi::php_dom_shim_ctxt_line(ctxt) };
    if vm.ext.libxml.internal {
        // `php_list_set_error_structure(NULL, ...)`: XML_ERR_INTERNAL_ERROR
        let column = unsafe { ffi::php_dom_shim_ctxt_col(ctxt) };
        vm.ext.libxml.errors.push(XmlError {
            level: 2,
            code: 1,
            column: column as i64,
            message,
            file: Vec::new(),
            line: line as i64,
        });
        return;
    }
    // `!EG(exception)`: the resolver's own failure already threw
    if vm.exception.is_some() {
        return;
    }
    let c = std::ffi::CString::new(message).unwrap_or_default();
    let suffixed = unsafe { ffi::php_dom_shim_ctx_suffix(ctxt, c.as_ptr(), line) };
    if suffixed.is_null() {
        return;
    }
    let text = unsafe { std::ffi::CStr::from_ptr(suffixed) }
        .to_bytes()
        .to_vec();
    unsafe { libc::free(suffixed as *mut _) };
    let fname = vm.current_function_name();
    vm.docref_warning(&fname, &text);
}

/// Hand a resolver's bytes to libxml2; the shim takes ownership of the copy.
fn bytes_input(ctxt: ffi::xmlParserCtxtPtr, bytes: &[u8]) -> *mut c_void {
    unsafe {
        let buf = libc::malloc(bytes.len().max(1)) as *mut u8;
        if buf.is_null() {
            return std::ptr::null_mut();
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
        ffi::php_dom_shim_new_input_from_bytes(ctxt, buf as *mut c_char, bytes.len() as c_int)
    }
}

/// `php_libxml_external_entity_loader`: hand the request to the user callback
/// and turn its return value into a parser input.
unsafe extern "C" fn entity_loader(
    url: *const c_char,
    id: *const c_char,
    ctxt: ffi::xmlParserCtxtPtr,
) -> *mut c_void {
    let Some(p) = crate::builtins::xmlrw::cb_vm() else {
        return std::ptr::null_mut();
    };
    let vm = unsafe { &mut *p.cast::<Vm<'_>>() };
    // `php_libxml_external_entity_loader`: no user callback installed means
    // the trampoline delegates to the loader libxml2 had before ext/libxml
    let Some(cb) = vm.ext.libxml.entity_loader.clone() else {
        return unsafe { ffi::php_dom_shim_call_default_entity_loader(url, id, ctxt) };
    };
    let string = |p: *const c_char| {
        if p.is_null() {
            Zval::Null
        } else {
            Zval::Str(ZStr::from_slice(
                unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes(),
            ))
        }
    };
    let (mut directory, mut int_sub_name, mut ext_sub_uri, mut ext_sub_system) = (
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
    );
    unsafe {
        ffi::php_dom_shim_ctxt_subset_names(
            ctxt,
            &mut directory,
            &mut int_sub_name,
            &mut ext_sub_uri,
            &mut ext_sub_system,
        )
    };
    let mut context = ZArray::new();
    for (k, v) in [
        ("directory", directory),
        ("intSubName", int_sub_name),
        ("extSubURI", ext_sub_uri),
        ("extSubSystem", ext_sub_system),
    ] {
        context.set(
            crate::array::Key::from(k),
            if v.is_null() {
                Zval::Null
            } else {
                Zval::Str(ZStr::from_slice(
                    unsafe { std::ffi::CStr::from_ptr(v) }.to_bytes(),
                ))
            },
        );
    }
    let retval = vm.call_value(&cb, vec![string(id), string(url), Zval::arr(context)]);
    // the resolver exited (`die`) or bailed out: nothing more is reported
    if vm.is_exiting() || vm.bailout {
        return std::ptr::null_mut();
    }
    match retval {
        // a string names a file; libxml2's own loader opens it
        Some(Zval::Str(path)) => {
            let path = super::cstr(&path);
            unsafe { ffi::xmlNewInputFromFile(ctxt, path.as_ptr() as *const c_char) }
        }
        // a stream is read to the end and handed over as memory
        Some(v @ Zval::Resource(_)) => {
            let is_stream = matches!(v.deref(), Zval::Resource(r)
                if matches!(*r.kind.borrow(), ResourceKind::Stream(_)));
            if !is_stream {
                if vm.exception.is_none() {
                    let name = crate::vm::calls::callable_name(&cb);
                    let fname = vm.current_function_name();
                    let msg = format!(
                        "{fname}(): The user entity loader callback \"{}\" has returned a resource, but it is not a stream",
                        name.to_string_lossy()
                    );
                    vm.throw_error("TypeError", msg);
                }
                return std::ptr::null_mut();
            }
            let Some(bytes) = crate::builtins::streams::read_stream(vm, &v, None) else {
                return std::ptr::null_mut();
            };
            bytes_input(ctxt, &bytes)
        }
        // not string/resource/null: convert to string, as `try_convert_to_string`
        Some(v) if !v.is_null() => {
            let bytes = vm.zval_to_bytes_silent(&v);
            bytes_input(ctxt, &bytes)
        }
        // null: the resolver gave up
        Some(_) => {
            let msg = if id.is_null() {
                b"Failed to load external entity because the resolver function returned null\n"
                    .to_vec()
            } else {
                let mut m = b"Failed to load external entity \"".to_vec();
                m.extend_from_slice(unsafe { std::ffi::CStr::from_ptr(id) }.to_bytes());
                m.extend_from_slice(b"\"\n");
                m
            };
            ctx_error(vm, ctxt, &msg);
            std::ptr::null_mut()
        }
        // `Z_ISUNDEF(retval)`: the call itself failed
        None => {
            if vm.exception.is_none() {
                let name = crate::vm::calls::callable_name(&cb);
                let msg = format!(
                    "Call to user entity loader callback '{}' has failed",
                    name.to_string_lossy()
                );
                ctx_error(vm, ctxt, msg.as_bytes());
            }
            std::ptr::null_mut()
        }
    }
}

/// Returns 0 when PHP should not serve the URL (libxml2's own loader takes
/// it), -1 when the open failed, and 1 with an owned `malloc` copy on success.
unsafe extern "C" fn streams_io_read(
    url: *const c_char,
    out_data: *mut *mut c_char,
    out_len: *mut c_int,
    out_charset: *mut *mut c_char,
) -> c_int {
    let Some(p) = crate::builtins::xmlrw::cb_vm() else {
        return 0;
    };
    let vm = unsafe { &mut *p.cast::<Vm<'_>>() };
    if url.is_null() {
        return -1;
    }
    // `php_libxml_input_buffer_create_filename`: a disabled loader refuses
    // every read, so libxml2 reports "failed to load external entity"
    if vm.ext.libxml.entity_loader_disabled {
        return -1;
    }
    let mut path = unsafe { std::ffi::CStr::from_ptr(url) }.to_bytes().to_vec();
    if path.windows(3).any(|w| w == b"%00") {
        let fname = vm.current_function_name();
        vm.docref_warning(&fname, b"URI must not contain percent-encoded NUL bytes");
        return -1;
    }
    // `php_libxml_streams_IO_open_wrapper`: a `file:` URL is unescaped first
    if path.starts_with(b"file:") {
        let c = std::ffi::CString::new(path).unwrap_or_default();
        let unescaped = unsafe { ffi::php_dom_shim_unescape_uri(c.as_ptr()) };
        if unescaped.is_null() {
            return -1;
        }
        path = unsafe { std::ffi::CStr::from_ptr(unescaped) }
            .to_bytes()
            .to_vec();
        unsafe { ffi::php_dom_shim_free(unescaped as *mut c_void) };
    }
    // `php_libxml_get_stream_context`: the set context, else the default one
    let ctx = match vm.ext.libxml.streams_context.clone() {
        Some(c) => Some(c),
        None => Some(crate::builtins::context::default_context(vm)),
    };
    // Files and user wrappers implement url_stat. Built-in wrappers without
    // it (including compress.zlib) go straight to the open, as in PHP.
    let fname = vm.current_function_name();
    let supports_stat = crate::builtins::streams::path_scheme(&path)
        .is_none_or(|scheme| scheme.eq_ignore_ascii_case(b"file"))
        || crate::builtins::streams::user_wrapper_class(vm, &path).is_some();
    if supports_stat && crate::builtins::fs::stat_path_quiet(vm, &fname, &path, &ctx).is_none() {
        return -1;
    }
    // the wrapper's own warnings carry the running function's name
    let Some(o) =
        crate::builtins::streams::open_wrapper_as(vm, &path, b"rb", true, false, &fname, &ctx)
    else {
        return -1;
    };
    let mut stream = o.into_stream(vm, &path, true, false, &fname);
    crate::builtins::streams::burn_stream_id(vm, &stream);
    let charset = super::methods::sniff_charset(stream.wrapper_data.as_deref().map(|w| &**w));
    let mut bytes = Vec::new();
    loop {
        match stream.read_exact_up_to(8192, vm) {
            Some(b) if b.is_empty() => break,
            Some(b) => bytes.extend_from_slice(&b),
            None => return -1,
        }
    }
    let buf = unsafe { libc::malloc(bytes.len().max(1)) } as *mut c_char;
    if buf.is_null() {
        return -1;
    }
    let cs_buf = if let Some(cs) = charset.filter(|c| !c.contains(&0)) {
        let p = unsafe { libc::malloc(cs.len() + 1) } as *mut c_char;
        if !p.is_null() {
            unsafe {
                std::ptr::copy_nonoverlapping(cs.as_ptr(), p.cast::<u8>(), cs.len());
                *p.add(cs.len()) = 0;
            }
        }
        p
    } else {
        std::ptr::null_mut()
    };
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf.cast::<u8>(), bytes.len());
        *out_data = buf;
        *out_len = bytes.len() as c_int;
        *out_charset = cs_buf;
    }
    1
}

pub fn set_streams_context(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let context = arg(a, 0);
    let Zval::Resource(resource) = context.deref() else {
        vm.arg_type_error(
            1,
            &format!("must be of type resource, {} given", context.value_name()),
        );
        return Zval::Null;
    };
    let is_context = matches!(*resource.kind.borrow(), ResourceKind::Context(_));
    if !is_context {
        let fname = vm.current_function_name();
        vm.throw_error(
            "TypeError",
            format!("{fname}(): supplied resource is not a valid Stream-Context resource"),
        );
        return Zval::Null;
    }
    vm.ext.libxml.streams_context = Some(context);
    Zval::Null
}

/// `get_extension_funcs('libxml')` reports the reference registration order.
pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("libxml", "libxml_set_streams_context" => set_streams_context(php_param!(context: none)) -> void),
    php_function!("libxml", "libxml_use_internal_errors" => use_internal_errors(
        php_param!(use_errors: (bool|null) = php_default!(null))
    ) -> bool),
    php_function!("libxml", "libxml_get_last_error" => get_last_error() -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LibXMLError"))] }]),
    php_function!("libxml", "libxml_get_errors" => get_errors() -> array),
    php_function!("libxml", "libxml_clear_errors" => clear_errors() -> void),
    php_function!("libxml", "libxml_disable_entity_loader" => disable_entity_loader(
        php_param!(disable: bool = php_default!(true))
    ) -> bool; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"as external entity loading is disabled by default"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("libxml", "libxml_set_external_entity_loader" => set_external_entity_loader(
        php_param!(resolver_function: (null|callable))
    ) -> true),
    php_function!("libxml", "libxml_get_external_entity_loader" => get_external_entity_loader() -> (null|callable)),
];

/// `php_libxml_streams_IO_open_write_wrapper`: the bytes libxml2 serialised
/// go out through PHP's streams, so wrappers and open_basedir apply.
unsafe extern "C" fn streams_io_write(
    url: *const c_char,
    data: *const c_char,
    len: c_int,
) -> c_int {
    let Some(p) = crate::builtins::xmlrw::cb_vm() else {
        return -1;
    };
    let vm = unsafe { &mut *p.cast::<Vm<'_>>() };
    if url.is_null() {
        return -1;
    }
    let mut path = unsafe { std::ffi::CStr::from_ptr(url) }.to_bytes().to_vec();
    if path.starts_with(b"file:") {
        let c = std::ffi::CString::new(path).unwrap_or_default();
        let unescaped = unsafe { ffi::php_dom_shim_unescape_uri(c.as_ptr()) };
        if unescaped.is_null() {
            return -1;
        }
        path = unsafe { std::ffi::CStr::from_ptr(unescaped) }
            .to_bytes()
            .to_vec();
        unsafe { ffi::php_dom_shim_free(unescaped as *mut c_void) };
    }
    let bytes = if data.is_null() || len <= 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len as usize) }
    };
    let ctx = match vm.ext.libxml.streams_context.clone() {
        Some(c) => Some(c),
        None => Some(crate::builtins::context::default_context(vm)),
    };
    let fname = vm.current_function_name();
    let Some(mut stream) = crate::builtins::streams::open_write(vm, &path, b"wb", &fname, &ctx)
    else {
        return -1;
    };
    let written = stream.write(bytes, vm);
    crate::builtins::streams::close_owned_stream(vm, stream);
    match written {
        Some(_) => 0,
        None => -1,
    }
}

/// `php_libxml_error_handler` (`PHP_LIBXML_ERROR`): a message libxml2 raises
/// outside a parse context. `php_error_docref(NULL, E_WARNING, "%s", msg)`.
extern "C" fn generic_error(
    _is_warning: c_int,
    msg: *const c_char,
    _line: c_int,
    _user: *mut c_void,
) {
    let Some(p) = crate::builtins::xmlrw::cb_vm() else {
        return;
    };
    let vm = unsafe { &mut *p.cast::<Vm<'_>>() };
    if msg.is_null() || vm.bailout || vm.is_exiting() {
        return;
    }
    let bytes = unsafe { std::ffi::CStr::from_ptr(msg) }.to_bytes().to_vec();
    if vm.ext.libxml.internal {
        issue_generic_error(vm, &bytes);
        return;
    }
    if vm.exception.is_some() {
        return;
    }
    let fname = vm.current_function_name();
    vm.docref_warning(&fname, &bytes);
}

/// Initialize the shared native parser once and its thread-local callbacks once
/// per worker thread. SimpleXML/XMLReader also need this without the DOM module.
pub fn register(vm: &mut Vm) {
    super::super::xml::register(vm);
    static PROCESS: std::sync::Once = std::sync::Once::new();
    PROCESS.call_once(|| unsafe {
        ffi::php_dom_shim_init();
        // The external entity loader and node-free hook are process-global.
        ffi::php_dom_shim_set_entity_loader(Some(entity_loader));
        ffi::php_dom_shim_set_deregister_hook(Some(super::forget_freed_node));
    });
    thread_local! {
        static INITIALIZED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    INITIALIZED.with(|initialized| {
        if initialized.replace(true) {
            return;
        }
        unsafe {
            ffi::php_dom_shim_set_io_reader(Some(streams_io_read));
            ffi::php_dom_shim_set_io_writer(Some(streams_io_write));
            ffi::php_dom_shim_set_fallback_error(Some(generic_error), std::ptr::null_mut());
        }
    });
}

pub fn rshutdown(vm: &mut Vm) {
    // libxml.c releases the user entity-loader callback during RSHUTDOWN.
    vm.ext.libxml.entity_loader = None;
}

pub fn post_deactivate(vm: &mut Vm) {
    // libxml.c delays error/context cleanup until after resource destruction.
    unsafe {
        ffi::php_dom_shim_set_structured_errors(None, std::ptr::null_mut());
        ffi::xmlResetLastError();
        ffi::php_dom_shim_reset_request_error_buffer();
    }
    vm.ext.libxml.internal = false;
    vm.ext.libxml.errors.clear();
    vm.ext.libxml.last_rust_error = None;
    vm.ext.libxml.streams_context = None;
}
