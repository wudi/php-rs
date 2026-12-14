//! ext/xmlwriter: `xmlTextWriter`, a streaming document builder over libxml2.
//!
//! The output is always a libxml IO buffer whose callbacks write into a
//! `WriterOut` (an in-memory byte buffer for `toMemory()`/`openMemory()`, a PHP
//! stream otherwise), so one code path covers every construction form.

use crate::args::Arguments as CallArgs;
use std::ffi::{c_char, c_int, c_void};
use std::ptr;
use std::rc::Rc;

use super::dom::ffi;
use super::xmlrw::{self, cbuf};
use super::{BuiltinClass, arg, has_arg, this_obj};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::resource::{Resource, ResourceKind, make_resource, stream_of_resource};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// A pointer for the libxml call it appears in: the temporary lives to the end
/// of the enclosing statement, which is the whole call.
macro_rules! cptr {
    ($b:expr) => {
        cbuf($b).as_ptr() as *const ffi::xmlChar
    };
}

/// The pointer for an optional (already NUL-terminated) argument.
fn pc(o: &Option<Vec<u8>>) -> *const ffi::xmlChar {
    match o {
        Some(b) => b.as_ptr() as *const ffi::xmlChar,
        None => ptr::null(),
    }
}

// ---- native state ----------------------------------------------------------------------------

/// Where libxml's output lands (`xml_writer_stream_write_memory` or
/// `xml_writer_stream_write` in php_xmlwriter.c).
pub struct WriterOut {
    buf: Vec<u8>,
    /// None = a memory writer, whose `buf` the flush methods drain.
    stream: Option<Rc<Resource>>,
}

pub struct WriterData {
    ptr: ffi::xmlTextWriterPtr,
    /// The context handed to `xmlOutputBufferCreateIO`; libxml's close
    /// callback frees it.
    out: *mut WriterOut,
    /// php's `intern->output`: true for a memory writer.
    memory: bool,
}

impl Drop for WriterData {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            let _q = xmlrw::Quiet::new();
            // frees `out` through the output buffer's close callback
            unsafe { ffi::xmlFreeTextWriter(self.ptr) };
        }
    }
}

unsafe extern "C" fn out_write(ctx: *mut c_void, buffer: *const c_char, len: c_int) -> c_int {
    let out = unsafe { &mut *(ctx as *mut WriterOut) };
    let data = unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), len as usize) };
    match &out.stream {
        None => {
            out.buf.extend_from_slice(data);
            len
        }
        Some(r) => {
            // libxml also flushes while the writer is freed; with no
            // interpreter to run the stream's filters, drop the tail
            let Some(p) = xmlrw::cb_vm() else { return len };
            let vm = unsafe { &mut *p.cast::<Vm<'_>>() };
            let Some(mut s) = stream_of_resource(vm, r) else {
                return -1;
            };
            match s.write(data, vm) {
                Some(n) => n as c_int,
                None => -1,
            }
        }
    }
}

unsafe extern "C" fn out_close(ctx: *mut c_void) -> c_int {
    // php-src frees the smart_str here (streams: `zend_list_delete`)
    drop(unsafe { Box::from_raw(ctx as *mut WriterOut) });
    0
}

fn create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(WriterData {
        ptr: ptr::null_mut(),
        out: ptr::null_mut(),
        memory: false,
    }))
}

// ---- argument helpers ------------------------------------------------------------------------

/// Position of explicit argument `i` (1-based after the writer): the method
/// form has no writer argument, the function form does.
fn idx(off: usize, i: usize) -> usize {
    off + i - 1
}

fn str_arg(vm: &mut Vm, args: &CallArgs, off: usize, i: usize) -> Vec<u8> {
    vm.zval_to_bytes_silent(&arg(args, idx(off, i)))
}

fn opt_arg(vm: &Vm, args: &CallArgs, off: usize, i: usize) -> Option<Vec<u8>> {
    match arg(args, idx(off, i)).deref() {
        Zval::Null | Zval::Undef => None,
        v => Some(cbuf(&vm.zval_to_bytes_silent(&v))),
    }
}

fn bool_arg(_vm: &Vm, args: &CallArgs, off: usize, i: usize) -> bool {
    crate::vm::ops::truthy(&arg(args, idx(off, i)))
}

/// `ZPP`'s object check: the function form's first argument is the writer.
fn writer_obj(vm: &mut Vm, args: &CallArgs, off: usize) -> Option<ZObj> {
    if off == 0 {
        return this_obj(vm);
    }
    let v = arg(args, 0);
    let Zval::Obj(o) = &v else {
        vm.arg_type_error(
            1,
            &format!("must be of type XMLWriter, {} given", v.value_name()),
        );
        return None;
    };
    if !o.ce().is_subclass_of_name(b"xmlwriter") {
        vm.arg_type_error(
            1,
            &format!("must be of type XMLWriter, {} given", v.value_name()),
        );
        return None;
    }
    Some(o.clone())
}

struct WriterRef {
    ptr: ffi::xmlTextWriterPtr,
    out: *mut WriterOut,
    memory: bool,
}

/// `XMLWRITER_FROM_OBJECT`: the object's writer, or the Error php-src raises
/// for an object nobody opened.
fn writer_ref(vm: &mut Vm, o: &ZObj) -> Option<WriterRef> {
    o.native::<WriterData, _>(|d| {
        if d.ptr.is_null() {
            vm.plain_error("Invalid or uninitialized XMLWriter object");
            return None;
        }
        Some(WriterRef {
            ptr: d.ptr,
            out: d.out,
            memory: d.memory,
        })
    })?
}

/// `XMLW_NAME_CHK`.
fn name_chk(vm: &mut Vm, argno: usize, subject: &str, name: &[u8]) -> bool {
    if super::xml_names::name(name) {
        return true;
    }
    let reported = if vm.this().is_some() {
        argno.saturating_sub(1)
    } else {
        argno
    };
    vm.arg_value_error(
        reported,
        &format!(
            "must be a valid {subject}, \"{}\" given",
            String::from_utf8_lossy(name)
        ),
    );
    false
}

/// `RETURN_BOOL(retval != -1)`.
fn done(ret: c_int) -> Zval {
    Zval::Bool(ret != -1)
}

// ---- construction ----------------------------------------------------------------------------

/// `object_init_with_constructor(Z_CE_P(ZEND_THIS), 0, NULL)`: the class the
/// static method was called on, its constructor run if it has one.
fn new_static(vm: &mut Vm, ptr: ffi::xmlTextWriterPtr, out: *mut WriterOut, memory: bool) -> Zval {
    let Some(ce) = vm.frames.last().and_then(|f| f.called_scope.clone()) else {
        unsafe { ffi::xmlFreeTextWriter(ptr) };
        return Zval::Null;
    };
    let Some(o) = vm.instantiate(&ce) else {
        unsafe { ffi::xmlFreeTextWriter(ptr) };
        return Zval::Null;
    };
    let _ = o.native::<WriterData, _>(|d| {
        d.ptr = ptr;
        d.out = out;
        d.memory = memory;
    });
    if ce.methods.get(b"__construct".as_slice()).is_some() {
        vm.call_method_by_name(&Zval::Obj(o.clone()), b"__construct", vec![]);
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    Zval::Obj(o)
}

/// The base class, for the global construction functions.
fn new_base(vm: &mut Vm, ptr: ffi::xmlTextWriterPtr, out: *mut WriterOut, memory: bool) -> Zval {
    let Some(ce) = vm.find_class(b"XMLWriter") else {
        unsafe { ffi::xmlFreeTextWriter(ptr) };
        return Zval::Bool(false);
    };
    let o = vm.instantiate_raw(&ce);
    let _ = o.native::<WriterData, _>(|d| {
        d.ptr = ptr;
        d.out = out;
        d.memory = memory;
    });
    Zval::Obj(o)
}

/// `xmlwriter_destroy_libxml_objects` + store the new state.
fn replace_state(
    vm: &mut Vm,
    o: &ZObj,
    ptr: ffi::xmlTextWriterPtr,
    out: *mut WriterOut,
    memory: bool,
) {
    let _g = xmlrw::VmGuard::enter(vm);
    let _ = o.native::<WriterData, _>(|d| {
        if !d.ptr.is_null() {
            unsafe { ffi::xmlFreeTextWriter(d.ptr) };
        }
        d.ptr = ptr;
        d.out = out;
        d.memory = memory;
    });
}

/// `xml_writer_create_in_memory`: an IO buffer that appends to `WriterOut`.
fn create_memory() -> Option<(ffi::xmlTextWriterPtr, *mut WriterOut)> {
    let out = Box::into_raw(Box::new(WriterOut {
        buf: Vec::new(),
        stream: None,
    }));
    let ob = unsafe {
        ffi::xmlOutputBufferCreateIO(
            Some(out_write),
            Some(out_close),
            out as *mut c_void,
            ptr::null_mut(),
        )
    };
    if ob.is_null() {
        drop(unsafe { Box::from_raw(out) });
        return None;
    }
    let w = unsafe { ffi::xmlNewTextWriter(ob) };
    if w.is_null() {
        unsafe { ffi::xmlOutputBufferClose(ob) };
        return None;
    }
    Some((w, out))
}

/// `xml_writer_create_in_memory` for an existing stream (`toStream`) or a
/// freshly opened file (`openUri`).
fn create_stream(stream: Rc<Resource>) -> Option<(ffi::xmlTextWriterPtr, *mut WriterOut)> {
    let out = Box::into_raw(Box::new(WriterOut {
        buf: Vec::new(),
        stream: Some(stream),
    }));
    let ob = unsafe {
        ffi::xmlOutputBufferCreateIO(
            Some(out_write),
            Some(out_close),
            out as *mut c_void,
            ptr::null_mut(),
        )
    };
    if ob.is_null() {
        drop(unsafe { Box::from_raw(out) });
        return None;
    }
    let w = unsafe { ffi::xmlNewTextWriter(ob) };
    if w.is_null() {
        unsafe { ffi::xmlOutputBufferClose(ob) };
        return None;
    }
    Some((w, out))
}

/// `php_libxml_streams_IO_open_write_wrapper`: open the resolved URI "wb" as a
/// PHP stream the stream layer must not let `fclose()` close.
fn open_output(vm: &mut Vm, path: &[u8]) -> Option<Rc<Resource>> {
    let fname = vm.current_function_name();
    let opened = super::streams::open_wrapper_as(vm, path, b"wb", false, true, &fname, &None)?;
    let s = opened.into_stream(vm, path, false, true, &fname);
    let z = make_resource(vm, ResourceKind::Stream(s));
    let Zval::Resource(r) = &z else { return None };
    r.no_fclose.set(true);
    Some(r.clone())
}

/// `xmlNewTextWriterFilename(valid_file, 0)` with ext/libxml's output buffer
/// handler in place of libxml's own file opening.
fn create_uri(vm: &mut Vm, uri: &[u8]) -> Option<(ffi::xmlTextWriterPtr, *mut WriterOut)> {
    let fname = vm.current_function_name();
    if xmlrw::contains(uri, b"%00") {
        vm.docref_warning(&fname, b"URI must not contain percent-encoded NUL bytes");
        return None;
    }
    let mut stream = None;
    // a URI with a scheme is opened unescaped first, then verbatim
    let scheme = unsafe { ffi::php_xmlrw_uri_has_scheme(cbuf(uri).as_ptr() as *const c_char) } != 0;
    if scheme {
        stream = open_output(vm, &xmlrw::unescape_uri(uri));
    }
    if stream.is_none() {
        stream = open_output(vm, uri);
    }
    create_stream(stream?)
}

// ---- methods ---------------------------------------------------------------------------------

fn open_uri(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    let obj = if off == 0 { this_obj(vm) } else { None };
    let uri = str_arg(vm, args, off, 1);
    // Z_PARAM_PATH_STR's `p` type rejects a NUL before anything else
    if uri.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    if uri.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(path) = xmlrw::valid_file_path(vm, &uri, true) else {
        let f = vm.current_function_name();
        vm.docref_warning(&f, b"Unable to resolve file path");
        return Zval::Bool(false);
    };
    let Some((ptr, out)) = create_uri(vm, &path) else {
        return Zval::Bool(false);
    };
    match obj {
        Some(o) => {
            replace_state(vm, &o, ptr, out, false);
            Zval::Bool(true)
        }
        None => new_base(vm, ptr, out, false),
    }
}

fn to_uri(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let uri = str_arg(vm, args, 0, 1);
    if uri.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let Some(path) = xmlrw::valid_file_path(vm, &uri, true) else {
        vm.arg_value_error(1, "must resolve to a valid file path");
        return Zval::Null;
    };
    let Some((ptr, out)) = create_uri(vm, &path) else {
        vm.plain_error("Could not construct libxml writer");
        return Zval::Null;
    };
    new_static(vm, ptr, out, false)
}

fn open_memory(vm: &mut Vm, _args: &mut CallArgs, off: usize) -> Zval {
    let obj = if off == 0 { this_obj(vm) } else { None };
    let Some((ptr, out)) = create_memory() else {
        return Zval::Bool(false);
    };
    match obj {
        Some(o) => {
            replace_state(vm, &o, ptr, out, true);
            Zval::Bool(true)
        }
        None => new_base(vm, ptr, out, true),
    }
}

fn to_memory(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((ptr, out)) = create_memory() else {
        vm.plain_error("Could not construct libxml writer");
        return Zval::Null;
    };
    new_static(vm, ptr, out, true)
}

fn to_stream(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Zval::Resource(r) = &v else {
        vm.arg_type_error(
            1,
            &format!("must be of type resource, {} given", v.value_name()),
        );
        return Zval::Null;
    };
    if r.is_closed() || !matches!(*r.kind.borrow(), ResourceKind::Stream(_)) {
        let f = vm.current_function_name();
        vm.type_error(format!(
            "{f}(): supplied resource is not a valid stream resource"
        ));
        return Zval::Null;
    }
    let Some((ptr, out)) = create_stream(r.clone()) else {
        vm.plain_error("Could not construct libxml writer");
        return Zval::Null;
    };
    new_static(vm, ptr, out, false)
}

fn flush(vm: &mut Vm, args: &mut CallArgs, off: usize, force_string: bool) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let empty = if has_arg(args, idx(off, 1)) {
        bool_arg(vm, args, off, 1)
    } else {
        true
    };
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    // outputMemory() on a writer with no memory buffer is ""
    if force_string && !w.memory {
        return Zval::Str(ZStr::empty());
    }
    let n = {
        let _q = xmlrw::Quiet::new();
        unsafe { ffi::xmlTextWriterFlush(w.ptr) }
    };
    if !w.memory {
        return Zval::Long(n as i64);
    }
    let out = unsafe { &mut *w.out };
    if empty {
        Zval::Str(ZStr::new(std::mem::take(&mut out.buf)))
    } else if out.buf.is_empty() {
        Zval::Str(ZStr::empty())
    } else {
        Zval::Str(ZStr::new(out.buf.clone()))
    }
}

// The shared bodies: `off` is 0 for the method form (implicit $this) and 1 for
// the function form (the writer is argument #1 either way for error messages).
macro_rules! dual {
    ($( $imp:ident: $m:ident / $f:ident ),* $(,)?) => {
        $(
            fn $m(vm: &mut Vm, a: &mut CallArgs) -> Zval {
                let _g = xmlrw::VmGuard::enter(vm);
                $imp(vm, a, 0)
            }
            fn $f(vm: &mut Vm, a: &mut CallArgs) -> Zval {
                let _g = xmlrw::VmGuard::enter(vm);
                $imp(vm, a, 1)
            }
        )*
    };
}

dual! {
    set_indent: m_set_indent / xmlwriter_set_indent,
    set_indent_string: m_set_indent_string / xmlwriter_set_indent_string,
    start_comment: m_start_comment / xmlwriter_start_comment,
    end_comment: m_end_comment / xmlwriter_end_comment,
    start_attribute: m_start_attribute / xmlwriter_start_attribute,
    end_attribute: m_end_attribute / xmlwriter_end_attribute,
    write_attribute: m_write_attribute / xmlwriter_write_attribute,
    start_attribute_ns: m_start_attribute_ns / xmlwriter_start_attribute_ns,
    write_attribute_ns: m_write_attribute_ns / xmlwriter_write_attribute_ns,
    start_element: m_start_element / xmlwriter_start_element,
    end_element: m_end_element / xmlwriter_end_element,
    full_end_element: m_full_end_element / xmlwriter_full_end_element,
    start_element_ns: m_start_element_ns / xmlwriter_start_element_ns,
    write_element: m_write_element / xmlwriter_write_element,
    write_element_ns: m_write_element_ns / xmlwriter_write_element_ns,
    start_pi: m_start_pi / xmlwriter_start_pi,
    end_pi: m_end_pi / xmlwriter_end_pi,
    write_pi: m_write_pi / xmlwriter_write_pi,
    start_cdata: m_start_cdata / xmlwriter_start_cdata,
    end_cdata: m_end_cdata / xmlwriter_end_cdata,
    write_cdata: m_write_cdata / xmlwriter_write_cdata,
    text: m_text / xmlwriter_text,
    write_raw: m_write_raw / xmlwriter_write_raw,
    start_document: m_start_document / xmlwriter_start_document,
    end_document: m_end_document / xmlwriter_end_document,
    write_comment: m_write_comment / xmlwriter_write_comment,
    start_dtd: m_start_dtd / xmlwriter_start_dtd,
    end_dtd: m_end_dtd / xmlwriter_end_dtd,
    write_dtd: m_write_dtd / xmlwriter_write_dtd,
    start_dtd_element: m_start_dtd_element / xmlwriter_start_dtd_element,
    end_dtd_element: m_end_dtd_element / xmlwriter_end_dtd_element,
    write_dtd_element: m_write_dtd_element / xmlwriter_write_dtd_element,
    start_dtd_attlist: m_start_dtd_attlist / xmlwriter_start_dtd_attlist,
    end_dtd_attlist: m_end_dtd_attlist / xmlwriter_end_dtd_attlist,
    write_dtd_attlist: m_write_dtd_attlist / xmlwriter_write_dtd_attlist,
    start_dtd_entity: m_start_dtd_entity / xmlwriter_start_dtd_entity,
    end_dtd_entity: m_end_dtd_entity / xmlwriter_end_dtd_entity,
    write_dtd_entity: m_write_dtd_entity / xmlwriter_write_dtd_entity,
}

fn m_open_uri(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let _g = xmlrw::VmGuard::enter(vm);
    open_uri(vm, a, 0)
}
// openUri/openMemory take no writer argument in either form, so the explicit
// arguments start at index 0 for both (`this_obj` is None in the function
// form).
fn xmlwriter_open_uri(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let _g = xmlrw::VmGuard::enter(vm);
    open_uri(vm, a, 0)
}
fn m_open_memory(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let _g = xmlrw::VmGuard::enter(vm);
    open_memory(vm, a, 0)
}
fn xmlwriter_open_memory(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let _g = xmlrw::VmGuard::enter(vm);
    open_memory(vm, a, 0)
}
fn m_flush(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let _g = xmlrw::VmGuard::enter(vm);
    flush(vm, a, 0, false)
}
fn xmlwriter_flush(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let _g = xmlrw::VmGuard::enter(vm);
    flush(vm, a, 1, false)
}
fn m_output_memory(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let _g = xmlrw::VmGuard::enter(vm);
    flush(vm, a, 0, true)
}
fn xmlwriter_output_memory(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let _g = xmlrw::VmGuard::enter(vm);
    flush(vm, a, 1, true)
}
fn m_to_memory(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let _g = xmlrw::VmGuard::enter(vm);
    to_memory(vm, a)
}
fn m_to_uri(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let _g = xmlrw::VmGuard::enter(vm);
    to_uri(vm, a)
}
fn m_to_stream(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let _g = xmlrw::VmGuard::enter(vm);
    to_stream(vm, a)
}

/// `php_xmlwriter_string_arg` with a subject: name-check the string, then run
/// the one-string libxml call.
fn one_char(
    vm: &mut Vm,
    args: &mut CallArgs,
    off: usize,
    subject: Option<&str>,
    f: impl FnOnce(ffi::xmlTextWriterPtr, *const ffi::xmlChar) -> c_int,
) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let name = str_arg(vm, args, off, 1);
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    if let Some(subject) = subject
        && !name_chk(vm, 2, subject, &name)
    {
        return Zval::Null;
    }
    done(f(w.ptr, cptr!(&name)))
}

/// `php_xmlwriter_end`.
fn end_call(
    vm: &mut Vm,
    args: &mut CallArgs,
    off: usize,
    f: impl FnOnce(ffi::xmlTextWriterPtr) -> c_int,
) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    done(f(w.ptr))
}

fn set_indent(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let enable = bool_arg(vm, args, off, 1);
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { ffi::xmlTextWriterSetIndent(w.ptr, enable as c_int) } == 0)
}

fn set_indent_string(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    one_char(vm, args, off, None, |w, s| unsafe {
        ffi::xmlTextWriterSetIndentString(w, s)
    })
}

fn start_comment(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    no_str_arg(vm, args, off, |w| unsafe {
        ffi::xmlTextWriterStartComment(w)
    })
}

fn end_comment(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    end_call(vm, args, off, |w| unsafe {
        ffi::xmlTextWriterEndComment(w)
    })
}

fn start_cdata(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    no_str_arg(vm, args, off, |w| unsafe {
        ffi::xmlTextWriterStartCDATA(w)
    })
}

fn end_cdata(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    end_call(vm, args, off, |w| unsafe { ffi::xmlTextWriterEndCDATA(w) })
}

fn end_element(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    end_call(vm, args, off, |w| unsafe {
        ffi::xmlTextWriterEndElement(w)
    })
}

fn full_end_element(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    end_call(vm, args, off, |w| unsafe {
        ffi::xmlTextWriterFullEndElement(w)
    })
}

fn end_attribute(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    end_call(vm, args, off, |w| unsafe {
        ffi::xmlTextWriterEndAttribute(w)
    })
}

fn end_pi(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    end_call(vm, args, off, |w| unsafe { ffi::xmlTextWriterEndPI(w) })
}

fn end_document(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    end_call(vm, args, off, |w| unsafe {
        ffi::xmlTextWriterEndDocument(w)
    })
}

fn end_dtd(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    end_call(vm, args, off, |w| unsafe { ffi::xmlTextWriterEndDTD(w) })
}

fn end_dtd_element(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    end_call(vm, args, off, |w| unsafe {
        ffi::xmlTextWriterEndDTDElement(w)
    })
}

fn end_dtd_attlist(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    end_call(vm, args, off, |w| unsafe {
        ffi::xmlTextWriterEndDTDAttlist(w)
    })
}

fn end_dtd_entity(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    end_call(vm, args, off, |w| unsafe {
        ffi::xmlTextWriterEndDTDEntity(w)
    })
}

/// A call that takes only the writer (`START_CDATA`, `START_COMMENT`).
fn no_str_arg(
    vm: &mut Vm,
    args: &mut CallArgs,
    off: usize,
    f: fn(ffi::xmlTextWriterPtr) -> c_int,
) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    done(f(w.ptr))
}

fn start_attribute(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    one_char(vm, args, off, Some("attribute name"), |w, s| unsafe {
        ffi::xmlTextWriterStartAttribute(w, s)
    })
}

fn write_attribute(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let name = str_arg(vm, args, off, 1);
    let content = str_arg(vm, args, off, 2);
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    if !name_chk(vm, 2, "attribute name", &name) {
        return Zval::Null;
    }
    done(unsafe { ffi::xmlTextWriterWriteAttribute(w.ptr, cptr!(&name), cptr!(&content)) })
}

fn start_attribute_ns(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let prefix = opt_arg(vm, args, off, 1);
    let name = str_arg(vm, args, off, 2);
    let uri = opt_arg(vm, args, off, 3);
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    if !name_chk(vm, 3, "attribute name", &name) {
        return Zval::Null;
    }
    done(unsafe { ffi::xmlTextWriterStartAttributeNS(w.ptr, pc(&prefix), cptr!(&name), pc(&uri)) })
}

fn write_attribute_ns(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let prefix = opt_arg(vm, args, off, 1);
    let name = str_arg(vm, args, off, 2);
    let uri = opt_arg(vm, args, off, 3);
    let content = str_arg(vm, args, off, 4);
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    if !name_chk(vm, 3, "attribute name", &name) {
        return Zval::Null;
    }
    done(unsafe {
        ffi::xmlTextWriterWriteAttributeNS(
            w.ptr,
            pc(&prefix),
            cptr!(&name),
            pc(&uri),
            cptr!(&content),
        )
    })
}

fn start_element(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    one_char(vm, args, off, Some("element name"), |w, s| unsafe {
        ffi::xmlTextWriterStartElement(w, s)
    })
}

fn start_element_ns(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let prefix = opt_arg(vm, args, off, 1);
    let name = str_arg(vm, args, off, 2);
    let uri = opt_arg(vm, args, off, 3);
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    if !name_chk(vm, 3, "element name", &name) {
        return Zval::Null;
    }
    done(unsafe { ffi::xmlTextWriterStartElementNS(w.ptr, pc(&prefix), cptr!(&name), pc(&uri)) })
}

fn write_element(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let name = str_arg(vm, args, off, 1);
    let content = opt_arg(vm, args, off, 2);
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    if !name_chk(vm, 2, "element name", &name) {
        return Zval::Null;
    }
    match content {
        Some(content) => {
            done(unsafe { ffi::xmlTextWriterWriteElement(w.ptr, cptr!(&name), cptr!(&content)) })
        }
        None => {
            let r = unsafe { ffi::xmlTextWriterStartElement(w.ptr, cptr!(&name)) };
            if r == -1 {
                return Zval::Bool(false);
            }
            done(unsafe { ffi::xmlTextWriterEndElement(w.ptr) })
        }
    }
}

fn write_element_ns(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let prefix = opt_arg(vm, args, off, 1);
    let name = str_arg(vm, args, off, 2);
    let uri = opt_arg(vm, args, off, 3);
    let content = opt_arg(vm, args, off, 4);
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    if !name_chk(vm, 3, "element name", &name) {
        return Zval::Null;
    }
    match content {
        Some(content) => done(unsafe {
            ffi::xmlTextWriterWriteElementNS(
                w.ptr,
                pc(&prefix),
                cptr!(&name),
                pc(&uri),
                cptr!(&content),
            )
        }),
        None => {
            let r = unsafe {
                ffi::xmlTextWriterStartElementNS(w.ptr, pc(&prefix), cptr!(&name), pc(&uri))
            };
            if r == -1 {
                return Zval::Bool(false);
            }
            done(unsafe { ffi::xmlTextWriterEndElement(w.ptr) })
        }
    }
}

fn start_pi(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    one_char(vm, args, off, Some("PI target"), |w, s| unsafe {
        ffi::xmlTextWriterStartPI(w, s)
    })
}

fn write_pi(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let name = str_arg(vm, args, off, 1);
    let content = str_arg(vm, args, off, 2);
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    if !name_chk(vm, 2, "PI target", &name) {
        return Zval::Null;
    }
    done(unsafe { ffi::xmlTextWriterWritePI(w.ptr, cptr!(&name), cptr!(&content)) })
}

fn write_cdata(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    one_char(vm, args, off, None, |w, s| unsafe {
        ffi::xmlTextWriterWriteCDATA(w, s)
    })
}

fn text(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    one_char(vm, args, off, None, |w, s| unsafe {
        ffi::xmlTextWriterWriteString(w, s)
    })
}

fn write_raw(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    one_char(vm, args, off, None, |w, s| unsafe {
        ffi::xmlTextWriterWriteRaw(w, s)
    })
}

fn write_comment(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    one_char(vm, args, off, None, |w, s| unsafe {
        ffi::xmlTextWriterWriteComment(w, s)
    })
}

fn start_document(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let version = opt_arg(vm, args, off, 1);
    let encoding = opt_arg(vm, args, off, 2);
    let standalone = opt_arg(vm, args, off, 3);
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    done(unsafe {
        ffi::xmlTextWriterStartDocument(
            w.ptr,
            pc(&version) as *const c_char,
            pc(&encoding) as *const c_char,
            pc(&standalone) as *const c_char,
        )
    })
}

fn start_dtd(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let name = str_arg(vm, args, off, 1);
    let pubid = opt_arg(vm, args, off, 2);
    let sysid = opt_arg(vm, args, off, 3);
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    done(unsafe { ffi::xmlTextWriterStartDTD(w.ptr, cptr!(&name), pc(&pubid), pc(&sysid)) })
}

fn write_dtd(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let name = str_arg(vm, args, off, 1);
    let pubid = opt_arg(vm, args, off, 2);
    let sysid = opt_arg(vm, args, off, 3);
    let subset = opt_arg(vm, args, off, 4);
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    done(unsafe {
        ffi::xmlTextWriterWriteDTD(w.ptr, cptr!(&name), pc(&pubid), pc(&sysid), pc(&subset))
    })
}

fn start_dtd_element(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    one_char(vm, args, off, Some("element name"), |w, s| unsafe {
        ffi::xmlTextWriterStartDTDElement(w, s)
    })
}

fn write_dtd_element(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let name = str_arg(vm, args, off, 1);
    let content = str_arg(vm, args, off, 2);
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    if !name_chk(vm, 2, "element name", &name) {
        return Zval::Null;
    }
    done(unsafe { ffi::xmlTextWriterWriteDTDElement(w.ptr, cptr!(&name), cptr!(&content)) })
}

fn start_dtd_attlist(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    one_char(vm, args, off, Some("element name"), |w, s| unsafe {
        ffi::xmlTextWriterStartDTDAttlist(w, s)
    })
}

fn write_dtd_attlist(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let name = str_arg(vm, args, off, 1);
    let content = str_arg(vm, args, off, 2);
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    if !name_chk(vm, 2, "element name", &name) {
        return Zval::Null;
    }
    done(unsafe { ffi::xmlTextWriterWriteDTDAttlist(w.ptr, cptr!(&name), cptr!(&content)) })
}

fn start_dtd_entity(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let name = str_arg(vm, args, off, 1);
    let pe = bool_arg(vm, args, off, 2);
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    if !name_chk(vm, 2, "attribute name", &name) {
        return Zval::Null;
    }
    done(unsafe { ffi::xmlTextWriterStartDTDEntity(w.ptr, pe as c_int, cptr!(&name)) })
}

fn write_dtd_entity(vm: &mut Vm, args: &mut CallArgs, off: usize) -> Zval {
    let Some(obj) = writer_obj(vm, args, off) else {
        return Zval::Null;
    };
    let name = str_arg(vm, args, off, 1);
    let content = str_arg(vm, args, off, 2);
    let pe = if has_arg(args, off + 3) {
        bool_arg(vm, args, off, 3)
    } else {
        false
    };
    let pubid = opt_arg(vm, args, off, 4);
    let sysid = opt_arg(vm, args, off, 5);
    let ndataid = opt_arg(vm, args, off, 6);
    let Some(w) = writer_ref(vm, &obj) else {
        return Zval::Null;
    };
    if !name_chk(vm, 2, "element name", &name) {
        return Zval::Null;
    }
    done(unsafe {
        ffi::xmlTextWriterWriteDTDEntity(
            w.ptr,
            pe as c_int,
            cptr!(&name),
            pc(&pubid),
            pc(&sysid),
            pc(&ndataid),
            cptr!(&content),
        )
    })
}

// ---- registry --------------------------------------------------------------------------------

pub static XML_WRITER: BuiltinClass = BuiltinClass {
    name: "xmlwriter",
    methods: &[
        ("openuri", m_open_uri),
        ("touri", m_to_uri),
        ("openmemory", m_open_memory),
        ("tomemory", m_to_memory),
        ("tostream", m_to_stream),
        ("setindent", m_set_indent),
        ("setindentstring", m_set_indent_string),
        ("startcomment", m_start_comment),
        ("endcomment", m_end_comment),
        ("startattribute", m_start_attribute),
        ("endattribute", m_end_attribute),
        ("writeattribute", m_write_attribute),
        ("startattributens", m_start_attribute_ns),
        ("writeattributens", m_write_attribute_ns),
        ("startelement", m_start_element),
        ("endelement", m_end_element),
        ("fullendelement", m_full_end_element),
        ("startelementns", m_start_element_ns),
        ("writeelement", m_write_element),
        ("writeelementns", m_write_element_ns),
        ("startpi", m_start_pi),
        ("endpi", m_end_pi),
        ("writepi", m_write_pi),
        ("startcdata", m_start_cdata),
        ("endcdata", m_end_cdata),
        ("writecdata", m_write_cdata),
        ("text", m_text),
        ("writeraw", m_write_raw),
        ("startdocument", m_start_document),
        ("enddocument", m_end_document),
        ("writecomment", m_write_comment),
        ("startdtd", m_start_dtd),
        ("enddtd", m_end_dtd),
        ("writedtd", m_write_dtd),
        ("startdtdelement", m_start_dtd_element),
        ("enddtdelement", m_end_dtd_element),
        ("writedtdelement", m_write_dtd_element),
        ("startdtdattlist", m_start_dtd_attlist),
        ("enddtdattlist", m_end_dtd_attlist),
        ("writedtdattlist", m_write_dtd_attlist),
        ("startdtdentity", m_start_dtd_entity),
        ("enddtdentity", m_end_dtd_entity),
        ("writedtdentity", m_write_dtd_entity),
        ("outputmemory", m_output_memory),
        ("flush", m_flush),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("xmlwriter", xmlwriter_open_uri(
        php_param!(uri: string)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
    php_function!("xmlwriter", xmlwriter_open_memory() -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
    php_function!("xmlwriter", xmlwriter_set_indent(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(enable: bool)
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_set_indent_string(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(indentation: string)
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_start_comment(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }])
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_end_comment(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }])
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_start_attribute(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(name: string)
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_end_attribute(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }])
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_write_attribute(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(name: string),
        php_param!(value: string)
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_start_attribute_ns(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(prefix: (null|string)),
        php_param!(name: string),
        php_param!(namespace: (null|string))
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_write_attribute_ns(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(prefix: (null|string)),
        php_param!(name: string),
        php_param!(namespace: (null|string)),
        php_param!(value: string)
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_start_element(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(name: string)
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_end_element(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }])
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_full_end_element(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }])
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_start_element_ns(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(prefix: (null|string)),
        php_param!(name: string),
        php_param!(namespace: (null|string))
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_write_element(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(name: string),
        php_param!(content: (null|string) = php_default!(null))
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_write_element_ns(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(prefix: (null|string)),
        php_param!(name: string),
        php_param!(namespace: (null|string)),
        php_param!(content: (null|string) = php_default!(null))
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_start_pi(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(target: string)
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_end_pi(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }])
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_write_pi(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(target: string),
        php_param!(content: string)
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_start_cdata(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }])
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_end_cdata(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }])
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_write_cdata(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(content: string)
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_text(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(content: string)
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_write_raw(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(content: string)
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_start_document(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(version: (null|string) = ("'1.0'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"1.0"))))),
        php_param!(encoding: (null|string) = php_default!(null)),
        php_param!(standalone: (null|string) = php_default!(null))
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_end_document(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }])
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_write_comment(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(content: string)
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_start_dtd(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(qualifiedName: string),
        php_param!(publicId: (null|string) = php_default!(null)),
        php_param!(systemId: (null|string) = php_default!(null))
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_end_dtd(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }])
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_write_dtd(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(name: string),
        php_param!(publicId: (null|string) = php_default!(null)),
        php_param!(systemId: (null|string) = php_default!(null)),
        php_param!(content: (null|string) = php_default!(null))
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_start_dtd_element(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(qualifiedName: string)
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_end_dtd_element(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }])
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_write_dtd_element(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(name: string),
        php_param!(content: string)
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_start_dtd_attlist(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(name: string)
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_end_dtd_attlist(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }])
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_write_dtd_attlist(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(name: string),
        php_param!(content: string)
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_start_dtd_entity(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(name: string),
        php_param!(isParam: bool)
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_end_dtd_entity(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }])
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_write_dtd_entity(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(name: string),
        php_param!(content: string),
        php_param!(isParam: bool = php_default!(false)),
        php_param!(publicId: (null|string) = php_default!(null)),
        php_param!(systemId: (null|string) = php_default!(null)),
        php_param!(notationData: (null|string) = php_default!(null))
    ) -> bool),
    php_function!("xmlwriter", xmlwriter_output_memory(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(flush: bool = php_default!(true))
    ) -> string),
    php_function!("xmlwriter", xmlwriter_flush(
        php_param!(writer: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"XMLWriter"))] }]),
        php_param!(empty: bool = php_default!(true))
    ) -> (int|string)),
];

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    WriterData,
    WriterData {
        ptr: _,
        out: _,
        memory: _
    }
);
