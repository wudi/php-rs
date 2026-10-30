//! ext/libxml's function surface (`ext/libxml/libxml.c`): the internal
//! error list and the entity-loader toggles.
//!
//! `libxml_use_internal_errors(true)` installs libxml2's global structured
//! error handler, exactly as Zend does. libxml2 prefers it over a parser
//! context's `sax->error`, so every parse path (dom, SimpleXML, ext/xml,
//! XMLReader, libxslt) reports into `LIBXML(error_list)` instead of a PHP
//! warning without each path knowing about the flag.

use std::os::raw::{c_char, c_int, c_void};

use super::ffi;
use crate::array::ZArray;
use crate::builtins::{BuiltinFn, arg, has_arg};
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
    let vm = unsafe { &mut *p };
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

pub fn use_internal_errors(vm: &mut Vm, a: &mut [Zval]) -> Zval {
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

pub fn get_last_error(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let error = if vm.ext.libxml.internal {
        vm.ext.libxml.errors.last().cloned()
    } else {
        libxml_last_error()
    };
    match error {
        Some(e) => error_object(vm, &e),
        None => Zval::Bool(false),
    }
}

pub fn get_errors(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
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

pub fn clear_errors(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    unsafe { ffi::xmlResetLastError() };
    if vm.ext.libxml.internal {
        vm.ext.libxml.errors.clear();
    }
    Zval::Null
}

pub fn disable_entity_loader(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let old = vm.ext.libxml.entity_loader_disabled;
    vm.ext.libxml.entity_loader_disabled = !has_arg(a, 0) || crate::vm::ops::truthy(&arg(a, 0));
    Zval::Bool(old)
}

pub fn set_external_entity_loader(vm: &mut Vm, a: &mut [Zval]) -> Zval {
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
    Zval::Bool(true)
}

pub fn get_external_entity_loader(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    vm.ext.libxml.entity_loader.clone().unwrap_or(Zval::Null)
}

pub fn set_streams_context(vm: &mut Vm, a: &mut [Zval]) -> Zval {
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

/// `get_extension_funcs('libxml')` reports the stub's declaration order.
pub const FUNCS: &[(&str, BuiltinFn)] = &[
    ("libxml_set_streams_context", set_streams_context),
    ("libxml_use_internal_errors", use_internal_errors),
    ("libxml_get_last_error", get_last_error),
    ("libxml_get_errors", get_errors),
    ("libxml_clear_errors", clear_errors),
    ("libxml_disable_entity_loader", disable_entity_loader),
    (
        "libxml_set_external_entity_loader",
        set_external_entity_loader,
    ),
    (
        "libxml_get_external_entity_loader",
        get_external_entity_loader,
    ),
];

/// `LIBXML_VERSION`/`LIBXML_DOTTED_VERSION`/`LIBXML_LOADED_VERSION` are
/// registered by `ext/xml`'s `register()`, which shares the same dylib.
pub fn register(_vm: &mut Vm) {}
