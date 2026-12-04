//! ext/xmlreader: `xmlTextReader`, a pull parser over libxml2
//! (`ext/xmlreader/php_xmlreader.c`).
//!
//! The reader owns an `xmlTextReader` plus, for `XML()`/`fromString()`, the
//! input buffer it was built from; `close()` releases both in the reference's
//! order. The virtual properties are answered from libxml on every read, so
//! they have no backing slot and no storage of their own.

use crate::args::Arguments as CallArgs;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr;
use std::rc::Rc;

use super::dom::{self, DocRef, ffi};
use super::xmlrw::{self, cbuf};
use super::{BuiltinClass, BuiltinFn, arg, fs, has_arg, this_obj};
use crate::array::Key;
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::resource::{Resource, ResourceKind, make_resource, stream_of_resource};
use crate::vm::Vm;
use crate::vm::ops::{to_long, truthy};
use crate::zval::{ZStr, Zval};

// ---- native state ----------------------------------------------------------------------------

pub struct ReaderData {
    ptr: ffi::xmlTextReaderPtr,
    /// The buffer `fromString` built; php-src keeps it and frees it explicitly.
    input: ffi::xmlParserInputBufferPtr,
    schema: ffi::xmlRelaxNGPtr,
}

/// `xmlreader_free_resources`: buffer, reader, then the RelaxNG schema.
fn free_resources(d: &mut ReaderData) {
    if !d.input.is_null() {
        unsafe { ffi::xmlFreeParserInputBuffer(d.input) };
        d.input = ptr::null_mut();
    }
    if !d.ptr.is_null() {
        unsafe { ffi::xmlFreeTextReader(d.ptr) };
        d.ptr = ptr::null_mut();
    }
    if !d.schema.is_null() {
        unsafe { ffi::xmlRelaxNGFree(d.schema) };
        d.schema = ptr::null_mut();
    }
}

impl Drop for ReaderData {
    fn drop(&mut self) {
        free_resources(self);
    }
}

fn create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(ReaderData {
        ptr: ptr::null_mut(),
        input: ptr::null_mut(),
        schema: ptr::null_mut(),
    }))
}

pub fn is_reader(o: &ZObj) -> bool {
    o.ce().is_subclass_of_name(b"xmlreader")
}

fn state<R>(o: &ZObj, f: impl FnOnce(&mut ReaderData) -> R) -> Option<R> {
    o.native::<ReaderData, _>(f)
}

fn ptr_of(o: &ZObj) -> ffi::xmlTextReaderPtr {
    state(o, |d| d.ptr).unwrap_or(ptr::null_mut())
}

fn free_state(o: &ZObj) {
    let _ = state(o, free_resources);
}

fn set_state(o: &ZObj, ptr: ffi::xmlTextReaderPtr, input: ffi::xmlParserInputBufferPtr) {
    let _ = state(o, |d| {
        d.ptr = ptr;
        d.input = input;
    });
}

// ---- libxml error reporting ------------------------------------------------------------------

/// ext/libxml installs its handler process-wide; the port installs the same
/// accumulator for the duration of one libxml call, matching
/// `php_libxml_internal_error_handler_ex`'s "one warning per complete
/// message".
extern "C" fn error_cb(is_warning: c_int, msg: *const c_char, _line: c_int, _user: *mut c_void) {
    if msg.is_null() {
        return;
    }
    let Some(p) = xmlrw::cb_vm() else { return };
    let vm = unsafe { &mut *p.cast::<Vm<'_>>() };
    if vm.exception.is_some() {
        return;
    }
    let bytes = unsafe { CStr::from_ptr(msg) }.to_bytes();
    let func = vm.current_function_name();
    let level = if is_warning != 0 {
        crate::vm::errors::E::NOTICE
    } else {
        crate::vm::errors::E::WARNING
    };
    vm.docref_message(level, &func, bytes);
}

/// Run `f` with libxml's error output routed to PHP warnings.
fn with_errors<T>(f: impl FnOnce() -> T) -> T {
    unsafe { ffi::php_dom_shim_set_global_error_handler(Some(error_cb), ptr::null_mut()) };
    let r = f();
    unsafe { ffi::php_dom_shim_clear_global_error_handler() };
    r
}

// ---- small conversions -----------------------------------------------------------------------

fn bstr(b: &[u8]) -> Zval {
    Zval::Str(ZStr::from_slice(b))
}

/// Bytes of a C string the caller must free with `xmlFree`.
fn take(ptr: *mut ffi::xmlChar) -> Option<Vec<u8>> {
    if ptr.is_null() {
        return None;
    }
    let b = dom::xmlbytes(ptr as *const ffi::xmlChar).unwrap_or_default();
    unsafe { ffi::php_dom_shim_xml_free(ptr as *mut c_void) };
    Some(b)
}

/// Bytes of a reader-interned string (never freed).
fn peek(ptr: *const ffi::xmlChar) -> Vec<u8> {
    if ptr.is_null() {
        Vec::new()
    } else {
        dom::xmlbytes(ptr).unwrap_or_default()
    }
}

fn opt_bytes(vm: &Vm, args: &CallArgs, i: usize) -> Option<Vec<u8>> {
    match arg(args, i).deref() {
        Zval::Null | Zval::Undef => None,
        v => Some(cbuf(&vm.zval_to_bytes_silent(&v))),
    }
}

/// ZPP's `p` type: the argument's raw bytes may not contain a null byte.
fn nul_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> bool {
    let Zval::Str(s) = arg(args, i).deref() else {
        return false;
    };
    if !s.as_bytes().contains(&0) {
        return false;
    }
    vm.arg_value_error(i + 1, "must not contain any null bytes");
    true
}

/// Was the optional argument given as an empty string? (`opt_bytes` keeps the
/// terminating NUL, so the empty string is one byte.)
fn given_empty(s: &Option<Vec<u8>>) -> bool {
    matches!(s, Some(b) if b == b"\0")
}

fn long_arg(args: &CallArgs, i: usize) -> i64 {
    if has_arg(args, i) {
        to_long(&arg(args, i))
    } else {
        0
    }
}

/// `xmlreader_valid_encoding`: libxml must know the name.
fn valid_encoding(enc: &Option<Vec<u8>>) -> bool {
    let Some(name) = enc else { return true };
    let h = unsafe { ffi::xmlFindCharEncodingHandler(name.as_ptr() as *const c_char) };
    if h.is_null() {
        return false;
    }
    unsafe { ffi::xmlCharEncCloseFunc(h) };
    true
}

// ---- stream callbacks (fromStream) -----------------------------------------------------------

unsafe extern "C" fn io_read(ctx: *mut c_void, buffer: *mut c_char, len: c_int) -> c_int {
    if ctx.is_null() || len <= 0 {
        return -1;
    }
    let res = unsafe { &*(ctx as *const Rc<Resource>) };
    let Some(p) = xmlrw::cb_vm() else { return -1 };
    let vm = unsafe { &mut *p.cast::<Vm<'_>>() };
    let Some(mut s) = stream_of_resource(vm, res) else {
        return -1;
    };
    match s.read_some(len as usize, vm) {
        Some(b) if !b.is_empty() => {
            unsafe { ptr::copy_nonoverlapping(b.as_ptr(), buffer.cast::<u8>(), b.len()) };
            b.len() as c_int
        }
        Some(_) => 0,
        None => -1,
    }
}

unsafe extern "C" fn io_close(ctx: *mut c_void) -> c_int {
    if !ctx.is_null() {
        drop(unsafe { Box::from_raw(ctx as *mut Rc<Resource>) });
    }
    0
}

/// `php_libxml_streams_IO_open_read_wrapper`: the source is opened through the
/// PHP stream layer, so the reader holds a stream resource `fclose()` refuses.
fn open_input(vm: &mut Vm, path: &[u8]) -> Option<Rc<Resource>> {
    let fname = vm.current_function_name();
    // ext/libxml stats the path quietly first, so a missing file is not a
    // stream warning. shortcut: other schemes' wrappers are not stat'ed here.
    if !fs::is_stream_path(path) && std::fs::metadata(fs::os_path(path)).is_err() {
        return None;
    }
    let opened = super::streams::open_wrapper_as(vm, path, b"rb", true, false, &fname, &None)?;
    let s = opened.into_stream(vm, path, true, false, &fname);
    let z = make_resource(vm, ResourceKind::Stream(s));
    let Zval::Resource(r) = &z else { return None };
    r.no_fclose.set(true);
    Some(r.clone())
}

// ---- object construction ---------------------------------------------------------------------

/// Release a reader that never reached an object (the buffer too, if any).
fn discard(ptr: ffi::xmlTextReaderPtr, input: ffi::xmlParserInputBufferPtr) {
    if !input.is_null() {
        unsafe { ffi::xmlFreeParserInputBuffer(input) };
    }
    if !ptr.is_null() {
        unsafe { ffi::xmlFreeTextReader(ptr) };
    }
}

/// The called scope, with its constructor run (the `from*` forms).
fn new_static(
    vm: &mut Vm,
    ptr: ffi::xmlTextReaderPtr,
    input: ffi::xmlParserInputBufferPtr,
) -> Zval {
    let Some(ce) = vm.frames.last().and_then(|f| f.called_scope.clone()) else {
        discard(ptr, input);
        return Zval::Null;
    };
    let Some(o) = vm.instantiate(&ce) else {
        discard(ptr, input);
        return Zval::Null;
    };
    set_state(&o, ptr, input);
    if ce.methods.get(b"__construct".as_slice()).is_some() {
        vm.call_method_by_name(&Zval::Obj(o.clone()), b"__construct", vec![]);
        if vm.exception.is_some() {
            free_state(&o);
            return Zval::Null;
        }
    }
    Zval::Obj(o)
}

// ---- virtual properties ----------------------------------------------------------------------

const PROPS: &[&[u8]] = &[
    b"attributeCount",
    b"baseURI",
    b"depth",
    b"hasAttributes",
    b"hasValue",
    b"isDefault",
    b"isEmptyElement",
    b"localName",
    b"name",
    b"namespaceURI",
    b"nodeType",
    b"prefix",
    b"value",
    b"xmlLang",
];

enum Prop {
    No,
    /// the int reader returned -1: no XML data has been read yet
    Failed,
    Value(Zval),
}

fn int_prop(
    p: ffi::xmlTextReaderPtr,
    f: unsafe extern "C" fn(ffi::xmlTextReaderPtr) -> c_int,
) -> Prop {
    let v = if p.is_null() { 0 } else { unsafe { f(p) } };
    if v == -1 {
        Prop::Failed
    } else {
        Prop::Value(Zval::Long(v as i64))
    }
}

fn bool_prop(
    p: ffi::xmlTextReaderPtr,
    f: unsafe extern "C" fn(ffi::xmlTextReaderPtr) -> c_int,
) -> Prop {
    match int_prop(p, f) {
        Prop::Value(Zval::Long(v)) => Prop::Value(Zval::Bool(v != 0)),
        other => other,
    }
}

fn str_prop(
    p: ffi::xmlTextReaderPtr,
    f: unsafe extern "C" fn(ffi::xmlTextReaderPtr) -> *const ffi::xmlChar,
) -> Prop {
    let s = if p.is_null() {
        ptr::null()
    } else {
        unsafe { f(p) }
    };
    Prop::Value(bstr(&peek(s)))
}

/// `xmlreader_property_reader`.
fn prop_read(d: &ReaderData, name: &[u8]) -> Prop {
    let p = d.ptr;
    match name {
        b"attributeCount" => int_prop(p, ffi::xmlTextReaderAttributeCount),
        b"baseURI" => str_prop(p, ffi::xmlTextReaderConstBaseUri),
        b"depth" => int_prop(p, ffi::xmlTextReaderDepth),
        b"hasAttributes" => bool_prop(p, ffi::xmlTextReaderHasAttributes),
        b"hasValue" => bool_prop(p, ffi::xmlTextReaderHasValue),
        b"isDefault" => bool_prop(p, ffi::xmlTextReaderIsDefault),
        b"isEmptyElement" => bool_prop(p, ffi::xmlTextReaderIsEmptyElement),
        b"localName" => str_prop(p, ffi::xmlTextReaderConstLocalName),
        b"name" => str_prop(p, ffi::xmlTextReaderConstName),
        b"namespaceURI" => str_prop(p, ffi::xmlTextReaderConstNamespaceUri),
        b"nodeType" => int_prop(p, ffi::xmlTextReaderNodeType),
        b"prefix" => str_prop(p, ffi::xmlTextReaderConstPrefix),
        b"value" => str_prop(p, ffi::xmlTextReaderConstValue),
        b"xmlLang" => str_prop(p, ffi::xmlTextReaderConstXmlLang),
        _ => Prop::No,
    }
}

fn is_handler(name: &[u8]) -> bool {
    PROPS.contains(&name)
}

fn prop_of(o: &ZObj, name: &[u8]) -> Prop {
    state(o, |d| prop_read(d, name)).unwrap_or(Prop::No)
}

const NO_DATA: &str = "Failed to read property because no XML data has been read yet";

pub fn read_property(vm: &mut Vm, o: &ZObj, name: &ZStr) -> Option<Zval> {
    if !is_reader(o) {
        return None;
    }
    match prop_of(o, name.as_bytes()) {
        Prop::No => None,
        Prop::Failed => {
            vm.plain_error(NO_DATA);
            Some(Zval::Null)
        }
        Prop::Value(v) => Some(v),
    }
}

/// `has_property`: `empty` selects ZEND_PROPERTY_NOT_EMPTY over ISS​ET.
pub fn has_property(_vm: &mut Vm, o: &ZObj, name: &ZStr, empty: bool) -> Option<bool> {
    if !is_reader(o) {
        return None;
    }
    Some(match prop_of(o, name.as_bytes()) {
        Prop::No => return None,
        Prop::Failed => false,
        Prop::Value(v) => {
            if empty {
                !truthy(&v)
            } else {
                !matches!(v, Zval::Null)
            }
        }
    })
}

pub fn property_exists(_vm: &mut Vm, o: &ZObj, name: &ZStr) -> Option<bool> {
    if !is_reader(o) {
        return None;
    }
    match prop_of(o, name.as_bytes()) {
        Prop::No => None,
        _ => Some(true),
    }
}

pub fn write_property(vm: &mut Vm, o: &ZObj, name: &ZStr) -> bool {
    if !is_reader(o) || !is_handler(name.as_bytes()) {
        return false;
    }
    vm.plain_error(format!(
        "Cannot modify readonly property {}::${}",
        o.ce().name.to_string_lossy(),
        name.to_string_lossy()
    ));
    true
}

pub fn unset_property(vm: &mut Vm, o: &ZObj, name: &ZStr) -> bool {
    if !is_reader(o) || !is_handler(name.as_bytes()) {
        return false;
    }
    vm.plain_error(format!(
        "Cannot unset {}::${}",
        o.ce().name.to_string_lossy(),
        name.to_string_lossy()
    ));
    true
}

/// `xmlreader_get_debug_info`: the std properties, then every virtual property
/// whose read succeeded (a failed one leaves its Error pending).
pub fn debug_props(vm: &mut Vm, o: &ZObj) -> Option<crate::array::ZArray> {
    if !is_reader(o) {
        return None;
    }
    let mut a = vm.object_std_props(o, true);
    for name in PROPS {
        match prop_of(o, name) {
            Prop::Value(v) => {
                a.set(Key::Str(ZStr::from_slice(name)), v);
            }
            Prop::Failed => vm.plain_error(NO_DATA),
            Prop::No => {}
        }
    }
    Some(a)
}

/// `xmlreader_get_method`: `open` and `XML` are declared static and also get a
/// non-static override, so `$reader->open()` loads into that object.
pub fn wants_this(f: &crate::func::Func) -> bool {
    match &f.body {
        crate::func::FuncBody::Builtin(b) => {
            std::ptr::fn_addr_eq(*b, m_open as BuiltinFn)
                || std::ptr::fn_addr_eq(*b, m_xml as BuiltinFn)
        }
        _ => false,
    }
}

// ---- methods ---------------------------------------------------------------------------------

fn m_close(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    if let Some(o) = this_obj(vm) {
        free_state(&o);
    }
    Zval::Bool(true)
}

/// `php_xmlreader_string_arg`.
fn string_arg(
    vm: &mut Vm,
    a: &mut CallArgs,
    f: impl Fn(ffi::xmlTextReaderPtr, *const ffi::xmlChar) -> *mut ffi::xmlChar,
) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(a, 0));
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let p = ptr_of(&o);
    if p.is_null() {
        return Zval::Null;
    }
    let r = f(p, cbuf(&name).as_ptr() as *const ffi::xmlChar);
    match take(r) {
        Some(b) => bstr(&b),
        None => Zval::Null,
    }
}

fn m_get_attribute(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    string_arg(vm, a, |p, n| unsafe {
        ffi::xmlTextReaderGetAttribute(p, n)
    })
}

fn m_get_attribute_no(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let pos = long_arg(a, 0);
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let p = ptr_of(&o);
    if p.is_null() {
        return Zval::Null;
    }
    let r = unsafe { ffi::xmlTextReaderGetAttributeNo(p, pos as c_int) };
    match take(r) {
        Some(b) => bstr(&b),
        None => Zval::Null,
    }
}

fn m_get_attribute_ns(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(a, 0));
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let ns = vm.zval_to_bytes_silent(&arg(a, 1));
    if ns.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let p = ptr_of(&o);
    if p.is_null() {
        return Zval::Null;
    }
    let r = unsafe {
        ffi::xmlTextReaderGetAttributeNs(
            p,
            cbuf(&name).as_ptr() as *const ffi::xmlChar,
            cbuf(&ns).as_ptr() as *const ffi::xmlChar,
        )
    };
    match take(r) {
        Some(b) => bstr(&b),
        None => Zval::Null,
    }
}

fn m_get_parser_property(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let prop = long_arg(a, 0);
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let p = ptr_of(&o);
    if p.is_null() {
        vm.plain_error("Cannot access parser properties before loading data");
        return Zval::Null;
    }
    let r = unsafe { ffi::xmlTextReaderGetParserProp(p, prop as c_int) };
    if r == -1 {
        vm.arg_value_error(1, "must be a valid parser property");
        return Zval::Null;
    }
    Zval::Bool(r != 0)
}

fn m_is_valid(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let p = ptr_of(&o);
    Zval::Bool(!p.is_null() && unsafe { ffi::xmlTextReaderIsValid(p) } == 1)
}

fn m_lookup_namespace(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    string_arg(vm, a, |p, n| unsafe {
        ffi::xmlTextReaderLookupNamespace(p, n)
    })
}

fn m_move_to_attribute(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(a, 0));
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(o) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let p = ptr_of(&o);
    Zval::Bool(
        !p.is_null() && unsafe { ffi::xmlTextReaderMoveToAttribute(p, cbuf(&name).as_ptr()) } == 1,
    )
}

fn m_move_to_attribute_no(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let pos = long_arg(a, 0);
    let Some(o) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let p = ptr_of(&o);
    Zval::Bool(!p.is_null() && unsafe { ffi::xmlTextReaderMoveToAttributeNo(p, pos as c_int) } == 1)
}

fn m_move_to_attribute_ns(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(a, 0));
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let ns = vm.zval_to_bytes_silent(&arg(a, 1));
    if ns.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    let Some(o) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let p = ptr_of(&o);
    if p.is_null() {
        return Zval::Bool(false);
    }
    let r = unsafe {
        ffi::xmlTextReaderMoveToAttributeNs(
            p,
            cbuf(&name).as_ptr() as *const ffi::xmlChar,
            cbuf(&ns).as_ptr() as *const ffi::xmlChar,
        )
    };
    Zval::Bool(r == 1)
}

fn no_arg_bool(vm: &mut Vm, f: unsafe extern "C" fn(ffi::xmlTextReaderPtr) -> c_int) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let p = ptr_of(&o);
    Zval::Bool(!p.is_null() && unsafe { f(p) } == 1)
}

fn m_move_to_element(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    no_arg_bool(vm, ffi::xmlTextReaderMoveToElement)
}

fn m_move_to_first_attribute(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    no_arg_bool(vm, ffi::xmlTextReaderMoveToFirstAttribute)
}

fn m_move_to_next_attribute(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    no_arg_bool(vm, ffi::xmlTextReaderMoveToNextAttribute)
}

fn m_read(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let p = ptr_of(&o);
    if p.is_null() {
        vm.plain_error("Data must be loaded before reading");
        return Zval::Null;
    }
    let r = with_errors(|| unsafe { ffi::xmlTextReaderRead(p) });
    Zval::Bool(r == 1)
}

fn m_next(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = opt_bytes(vm, a, 0);
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let p = ptr_of(&o);
    if p.is_null() {
        vm.plain_error("Data must be loaded before reading");
        return Zval::Null;
    }
    let mut r = with_errors(|| unsafe { ffi::xmlTextReaderNext(p) });
    while let Some(n) = &name {
        if r != 1 {
            break;
        }
        let local = unsafe { ffi::xmlTextReaderConstLocalName(p) };
        if unsafe { ffi::xmlStrEqual(local, cbuf(n).as_ptr()) } != 0 {
            return Zval::Bool(true);
        }
        r = with_errors(|| unsafe { ffi::xmlTextReaderNext(p) });
    }
    Zval::Bool(r == 1)
}

/// `php_xmlreader_no_arg_string`: empty string when there is nothing to read.
fn no_arg_string(
    vm: &mut Vm,
    f: unsafe extern "C" fn(ffi::xmlTextReaderPtr) -> *mut ffi::xmlChar,
) -> Zval {
    let Some(o) = this_obj(vm) else {
        return bstr(b"");
    };
    let p = ptr_of(&o);
    if p.is_null() {
        return bstr(b"");
    }
    match take(with_errors(|| unsafe { f(p) })) {
        Some(b) => bstr(&b),
        None => bstr(b""),
    }
}

fn m_read_inner_xml(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    no_arg_string(vm, ffi::xmlTextReaderReadInnerXml)
}

fn m_read_outer_xml(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    no_arg_string(vm, ffi::xmlTextReaderReadOuterXml)
}

fn m_read_string(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    no_arg_string(vm, ffi::xmlTextReaderReadString)
}

// ---- loading ---------------------------------------------------------------------------------

fn m_open(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    from_uri(vm, a, false)
}

fn m_from_uri(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    from_uri(vm, a, true)
}

/// `xml_reader_from_uri`.
fn from_uri(vm: &mut Vm, a: &mut CallArgs, throw: bool) -> Zval {
    let source = vm.zval_to_bytes_silent(&arg(a, 0));
    let encoding = opt_bytes(vm, a, 1);
    let options = long_arg(a, 2);
    if nul_arg(vm, a, 0) || nul_arg(vm, a, 1) {
        return Zval::Null;
    }
    // the instance form reloads in place and releases the old state first,
    // even when the new source is rejected
    let obj = this_obj(vm);
    if let Some(o) = &obj {
        free_state(o);
    }
    if source.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    if !valid_encoding(&encoding) {
        vm.arg_value_error(2, "must be a valid character encoding");
        return Zval::Null;
    }
    let enc = encoding.as_ref().map(|e| e.as_ptr() as *const c_char);
    let mut reader = ptr::null_mut();
    if let Some(path) = xmlrw::valid_file_path(vm, &source, false)
        && let Some(res) = open_input(vm, &path)
    {
        let ctx = Box::into_raw(Box::new(res)) as *mut c_void;
        let uri = cbuf(&path);
        reader = with_errors(|| unsafe {
            ffi::xmlReaderForIO(
                Some(io_read),
                Some(io_close),
                ctx,
                uri.as_ptr() as *const c_char,
                enc_ptr(enc),
                options as c_int,
            )
        });
    }
    if reader.is_null() {
        if throw {
            vm.plain_error("Unable to open source data");
            return Zval::Null;
        }
        let func = vm.current_function_name();
        vm.docref_warning(&func, b"Unable to open source data");
        return Zval::Bool(false);
    }
    match obj {
        Some(o) => {
            set_state(&o, reader, ptr::null_mut());
            Zval::Bool(true)
        }
        None => new_static(vm, reader, ptr::null_mut()),
    }
}

fn enc_ptr(e: Option<*const c_char>) -> *const c_char {
    e.unwrap_or(ptr::null())
}

fn m_xml(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    from_string(vm, a, false)
}

fn m_from_string(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    from_string(vm, a, true)
}

/// `xml_reader_from_string`.
fn from_string(vm: &mut Vm, a: &mut CallArgs, throw: bool) -> Zval {
    let source = vm.zval_to_bytes_silent(&arg(a, 0));
    let encoding = opt_bytes(vm, a, 1);
    let options = long_arg(a, 2);
    if nul_arg(vm, a, 0) || nul_arg(vm, a, 1) {
        return Zval::Null;
    }
    let obj = this_obj(vm);
    if let Some(o) = &obj {
        free_state(o);
    }
    if source.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    if !valid_encoding(&encoding) {
        vm.arg_value_error(2, "must be a valid character encoding");
        return Zval::Null;
    }
    let input = unsafe {
        ffi::xmlParserInputBufferCreateMem(
            source.as_ptr() as *const c_char,
            source.len() as c_int,
            ffi::XML_CHAR_ENCODING_NONE,
        )
    };
    if !input.is_null() {
        // the base directory is the current working directory
        let uri = match std::env::current_dir() {
            Ok(dir) => {
                let mut p = dir.to_string_lossy().into_owned().into_bytes();
                if !p.ends_with(b"/") {
                    p.push(b'/');
                }
                unsafe { ffi::xmlCanonicPath(cbuf(&p).as_ptr()) }
            }
            Err(_) => ptr::null_mut(),
        };
        let enc = encoding.as_ref().map(|e| e.as_ptr() as *const c_char);
        let (reader, ret) = with_errors(|| {
            let reader = unsafe { ffi::xmlNewTextReader(input, uri as *const c_char) };
            if reader.is_null() {
                return (reader, -1);
            }
            let ret = unsafe {
                ffi::xmlTextReaderSetup(
                    reader,
                    ptr::null_mut(),
                    uri as *const c_char,
                    enc_ptr(enc),
                    options as c_int,
                )
            };
            (reader, ret)
        });
        if !reader.is_null() && ret == 0 {
            if !uri.is_null() {
                unsafe { ffi::php_dom_shim_xml_free(uri as *mut c_void) };
            }
            return match obj {
                Some(o) => {
                    set_state(&o, reader, input);
                    Zval::Bool(true)
                }
                None => new_static(vm, reader, input),
            };
        }
        if !uri.is_null() {
            unsafe { ffi::php_dom_shim_xml_free(uri as *mut c_void) };
        }
        unsafe { ffi::xmlFreeParserInputBuffer(input) };
    }
    if throw {
        vm.plain_error("Unable to load source data");
        Zval::Null
    } else {
        let func = vm.current_function_name();
        vm.docref_warning(&func, b"Unable to load source data");
        Zval::Bool(false)
    }
}

fn m_from_stream(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let v = arg(a, 0);
    let Zval::Resource(r) = &v else {
        vm.arg_type_error(
            1,
            &format!("must be of type resource, {} given", v.value_name()),
        );
        return Zval::Null;
    };
    if r.is_closed() || !matches!(*r.kind.borrow(), crate::resource::ResourceKind::Stream(_)) {
        let func = vm.current_function_name();
        vm.type_error(format!(
            "{func}(): supplied resource is not a valid stream resource"
        ));
        return Zval::Null;
    }
    let encoding = opt_bytes(vm, a, 1);
    let flags = long_arg(a, 2);
    let doc_uri = opt_bytes(vm, a, 3);
    if nul_arg(vm, a, 1) || nul_arg(vm, a, 3) {
        return Zval::Null;
    }
    if !valid_encoding(&encoding) {
        vm.arg_value_error(2, "must be a valid character encoding");
        return Zval::Null;
    }
    let ctx = Box::into_raw(Box::new(r.clone())) as *mut c_void;
    let enc = encoding.as_ref().map(|e| e.as_ptr() as *const c_char);
    let uri = doc_uri.as_ref().map(|u| u.as_ptr() as *const c_char);
    let reader = with_errors(|| unsafe {
        ffi::xmlReaderForIO(
            Some(io_read),
            Some(io_close),
            ctx,
            uri.unwrap_or(ptr::null()),
            enc_ptr(enc),
            flags as c_int,
        )
    });
    if reader.is_null() {
        // libxml released the context through the close callback
        vm.plain_error("Could not construct libxml reader");
        return Zval::Null;
    }
    new_static(vm, reader, ptr::null_mut())
}

// ---- schema ----------------------------------------------------------------------------------

/// `_xmlreader_get_relaxNG`.
fn get_relaxng(vm: &mut Vm, source: &[u8], from_file: bool) -> ffi::xmlRelaxNGPtr {
    let parser = if from_file {
        let Some(path) = xmlrw::valid_file_path(vm, source, false) else {
            return ptr::null_mut();
        };
        unsafe { ffi::xmlRelaxNGNewParserCtxt(cbuf(&path).as_ptr() as *const c_char) }
    } else {
        unsafe {
            ffi::xmlRelaxNGNewMemParserCtxt(source.as_ptr() as *const c_char, source.len() as c_int)
        }
    };
    if parser.is_null() {
        return ptr::null_mut();
    }
    let schema = with_errors(|| unsafe { ffi::xmlRelaxNGParse(parser) });
    unsafe { ffi::xmlRelaxNGFreeParserCtxt(parser) };
    schema
}

/// `php_xmlreader_set_relaxng_schema`.
fn set_relaxng(vm: &mut Vm, a: &mut CallArgs, from_file: bool) -> Zval {
    let source = opt_bytes(vm, a, 0);
    if given_empty(&source) {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let p = ptr_of(&o);
    if p.is_null() {
        vm.plain_error("Schema must be set prior to reading");
        return Zval::Null;
    }
    let mut retval = -1;
    let mut schema = ptr::null_mut();
    match &source {
        Some(src) => {
            schema = get_relaxng(vm, src, from_file);
            if !schema.is_null() {
                retval = with_errors(|| unsafe { ffi::xmlTextReaderRelaxNGSetSchema(p, schema) });
            }
        }
        None => {
            retval =
                with_errors(|| unsafe { ffi::xmlTextReaderRelaxNGSetSchema(p, ptr::null_mut()) })
        }
    }
    if retval == 0 {
        let _ = state(&o, |d| {
            if !d.schema.is_null() {
                unsafe { ffi::xmlRelaxNGFree(d.schema) };
            }
            d.schema = schema;
        });
        Zval::Bool(true)
    } else {
        if !schema.is_null() {
            unsafe { ffi::xmlRelaxNGFree(schema) };
        }
        let func = vm.current_function_name();
        vm.docref_warning(&func, b"Schema contains errors");
        Zval::Bool(false)
    }
}

fn m_set_relaxng_schema(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    set_relaxng(vm, a, true)
}

fn m_set_relaxng_schema_source(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    set_relaxng(vm, a, false)
}

fn m_set_schema(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let source = opt_bytes(vm, a, 0);
    if given_empty(&source) {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let p = ptr_of(&o);
    if p.is_null() {
        vm.plain_error("Schema must be set prior to reading");
        return Zval::Null;
    }
    let r = match &source {
        Some(s) => with_errors(|| unsafe {
            ffi::xmlTextReaderSchemaValidate(p, cbuf(s).as_ptr() as *const c_char)
        }),
        None => with_errors(|| unsafe { ffi::xmlTextReaderSchemaValidate(p, ptr::null()) }),
    };
    if r == 0 {
        Zval::Bool(true)
    } else {
        let func = vm.current_function_name();
        vm.docref_warning(&func, b"Schema contains errors");
        Zval::Bool(false)
    }
}

fn m_set_parser_property(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let prop = long_arg(a, 0);
    let value = truthy(&arg(a, 1));
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let p = ptr_of(&o);
    if p.is_null() {
        vm.plain_error("Cannot access parser properties before loading data");
        return Zval::Null;
    }
    let r = unsafe { ffi::xmlTextReaderSetParserProp(p, prop as c_int, value as c_int) };
    if r == -1 {
        vm.arg_value_error(1, "must be a valid parser property");
        return Zval::Null;
    }
    Zval::Bool(true)
}

// ---- expand ----------------------------------------------------------------------------------

fn m_expand(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let mut docp = ptr::null_mut();
    let mut base_doc: Option<Rc<DocRef>> = None;
    let base = arg(a, 0);
    if let Zval::Obj(n) = base.deref() {
        if !n.ce().is_subclass_of_name(b"domnode") {
            vm.arg_type_error(
                1,
                &format!("must be of type ?DOMNode, {} given", base.value_name()),
            );
            return Zval::Null;
        }
        let Some(node) = dom::node_of(&n) else {
            let func = vm.current_function_name();
            vm.docref_warning(
                &func,
                format!("Couldn't fetch {}", n.ce().name.to_string_lossy()).as_bytes(),
            );
            return Zval::Bool(false);
        };
        docp = unsafe { ffi::php_dom_shim_node_doc(node) };
        base_doc = dom::docref_of(&n);
    }
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let p = ptr_of(&o);
    if p.is_null() {
        vm.plain_error("Data must be loaded before expanding");
        return Zval::Null;
    }
    let node = with_errors(|| unsafe { ffi::xmlTextReaderExpand(p) });
    if node.is_null() {
        let func = vm.current_function_name();
        vm.docref_warning(&func, b"An Error Occurred while expanding");
        return Zval::Bool(false);
    }
    let nodec = unsafe { ffi::xmlDocCopyNode(node, docp, 1) };
    if nodec.is_null() {
        let func = vm.current_function_name();
        vm.docref_message(
            crate::vm::errors::E::NOTICE,
            &func,
            b"Cannot expand this node type",
        );
        return Zval::Bool(false);
    }
    let doc = match base_doc {
        Some(d) => d,
        None => DocRef::new(unsafe { ffi::php_dom_shim_node_doc(nodec) }, false),
    };
    dom::node::create_object_in(vm, nodec, doc)
}

// ---- registry --------------------------------------------------------------------------------

pub static XML_READER: BuiltinClass = BuiltinClass {
    name: "xmlreader",
    methods: &[
        ("close", m_close),
        ("getattribute", m_get_attribute),
        ("getattributeno", m_get_attribute_no),
        ("getattributens", m_get_attribute_ns),
        ("getparserproperty", m_get_parser_property),
        ("isvalid", m_is_valid),
        ("lookupnamespace", m_lookup_namespace),
        ("movetoattribute", m_move_to_attribute),
        ("movetoattributeno", m_move_to_attribute_no),
        ("movetoattributens", m_move_to_attribute_ns),
        ("movetoelement", m_move_to_element),
        ("movetofirstattribute", m_move_to_first_attribute),
        ("movetonextattribute", m_move_to_next_attribute),
        ("read", m_read),
        ("next", m_next),
        ("open", m_open),
        ("fromuri", m_from_uri),
        ("fromstream", m_from_stream),
        ("readinnerxml", m_read_inner_xml),
        ("readouterxml", m_read_outer_xml),
        ("readstring", m_read_string),
        ("setschema", m_set_schema),
        ("setparserproperty", m_set_parser_property),
        ("setrelaxngschema", m_set_relaxng_schema),
        ("setrelaxngschemasource", m_set_relaxng_schema_source),
        ("xml", m_xml),
        ("fromstring", m_from_string),
        ("expand", m_expand),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static FUNCS: &[crate::builtins::signatures::Function] = &[];

pub fn register(_vm: &mut Vm) {}

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    ReaderData,
    ReaderData {
        ptr: _,
        input: _,
        schema: _
    }
);
