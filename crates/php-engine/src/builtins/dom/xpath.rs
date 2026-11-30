//! `DOMXPath` (`ext/dom/xpath.c`) and `DOMImplementation`
//! (`ext/dom/domimplementation.c`).
//!
//! Evaluations have independent libxml contexts so callbacks can reenter
//! the same XPath object without overwriting the outer evaluation state.

use crate::args::Arguments as CallArgs;
use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use super::document;
use super::node::{class_for_node_in_doc, create_object_in, wrap_node};
use super::xpath_callbacks as callbacks;
use super::*;
use crate::builtins::{arg, this_obj};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::Zval;

type Namespaces = Vec<(Vec<u8>, Vec<u8>)>;

#[derive(Default)]
pub struct XPathData {
    pub docref: Option<Rc<DocRef>>,
    pub register_node_ns: bool,
    namespaces: Namespaces,
    callbacks: Rc<RefCell<callbacks::Callbacks>>,
    active_contexts: Vec<ffi::xmlXPathContextPtr>,
}

pub fn create_extra() -> Extra {
    Extra::Native(Box::new(XPathData {
        register_node_ns: true,
        ..XPathData::default()
    }))
}

pub fn is_xpath(o: &ZObj) -> bool {
    o.native::<XPathData, ()>(|_| ()).is_some()
}

pub fn xpath_docref(o: &ZObj) -> Option<Rc<DocRef>> {
    o.native(|d: &mut XPathData| d.docref.clone()).flatten()
}

pub fn read_property(vm: &mut Vm, o: &ZObj, name: &[u8]) -> Option<Zval> {
    if !is_xpath(o) {
        return None;
    }
    match name {
        b"document" => {
            let Some(docref) = xpath_docref(o) else {
                super::node::throw_dom_err(vm, super::node::DomErr::InvalidState, true);
                return Some(Zval::Null);
            };
            let docp = docref.ptr();
            if docp.is_null() {
                return Some(Zval::Null);
            }
            Some(create_object_in(vm, docp as *mut ffi::xmlNode, docref))
        }
        b"registerNodeNamespaces" => Some(Zval::Bool(
            o.native(|d: &mut XPathData| d.register_node_ns)
                .unwrap_or(true),
        )),
        _ => None,
    }
}

pub fn write_property(
    vm: &mut Vm,
    o: &ZObj,
    name: &crate::zval::ZStr,
    v: &Zval,
) -> Option<Option<Zval>> {
    if !is_xpath(o) || name.as_bytes() != b"registerNodeNamespaces" {
        return None;
    }
    let result = o
        .ce()
        .props
        .get(name)
        .and_then(|info| vm.coerce_prop_value(info, info.ty.as_ref()?, v.clone()));
    if let Some(Zval::Bool(value)) = result {
        o.native(|d: &mut XPathData| d.register_node_ns = value);
    }
    Some(result)
}

pub fn init_state(vm: &mut Vm, o: &ZObj, docref: Option<Rc<DocRef>>, register_ns: bool) {
    let old = o
        .native(|d: &mut XPathData| {
            if !d.active_contexts.is_empty() {
                return None;
            }
            Some(std::mem::replace(
                d,
                XPathData {
                    docref,
                    register_node_ns: register_ns,
                    ..XPathData::default()
                },
            ))
        })
        .flatten();
    if old.is_none() {
        vm.plain_error(format!(
            "Cannot call {}::__construct() while an XPath evaluation is in progress",
            o.class_name().c_str()
        ));
    }
}

const PHP_NAMESPACE: &[u8] = b"http://php.net/xpath";

unsafe extern "C" fn collect_xpath_error(user: *mut c_void, error: *const c_void) {
    let transform = unsafe { &*user.cast::<callbacks::Transform>() };
    if let Some(message) = xmlbytes(unsafe { ffi::php_dom_shim_xpath_error_message(error) }) {
        transform.xpath_errors.borrow_mut().push(message);
    }
}

struct EvaluationContext {
    owner: ZObj,
    ptr: ffi::xmlXPathContextPtr,
    in_scope_ns: *mut ffi::xmlNsPtr,
    modern_ns: Vec<ffi::xmlNsPtr>,
}

impl Drop for EvaluationContext {
    fn drop(&mut self) {
        self.owner.native(|d: &mut XPathData| {
            d.active_contexts.retain(|&ctx| ctx != self.ptr);
        });
        unsafe {
            ffi::php_dom_shim_xpath_set_namespaces(self.ptr, std::ptr::null_mut(), 0);
            ffi::php_dom_shim_xml_free(self.in_scope_ns.cast());
            ffi::xmlXPathFreeContext(self.ptr);
        }
    }
}

fn register_custom(ctx: ffi::xmlXPathContextPtr, uri: &[u8], name: &[u8]) {
    unsafe {
        ffi::xmlXPathRegisterFuncNS(
            ctx,
            cstr(name).as_ptr(),
            cstr(uri).as_ptr(),
            callbacks::xpath_custom,
        );
    }
}

/// `DOMXPath::evaluate` / `query`.
pub fn evaluate(vm: &mut Vm, a: &mut CallArgs, query_only: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let Some((Some(doc), cbs, register_ns)) =
        o.native(|d: &mut XPathData| (d.docref.clone(), d.callbacks.clone(), d.register_node_ns))
    else {
        vm.plain_error("Invalid XPath Context");
        return Zval::Bool(false);
    };
    let docp = doc.ptr();
    if docp.is_null() {
        if doc.modern.get() {
            vm.plain_error("Invalid XPath Document Pointer");
        } else {
            let name = vm.current_function_name();
            vm.docref_warning(&name, b"Invalid XPath Document Pointer");
        }
        return Zval::Bool(false);
    }
    let expr = zstr_bytes(vm, &arg(a, 0));
    let context = arg(a, 1);
    let node = if let Zval::Obj(context) = &context {
        let Some(node) = node_of(context) else {
            super::node::throw_dom_err(vm, super::node::DomErr::InvalidState, true);
            return Zval::Bool(false);
        };
        if unsafe { ffi::php_dom_shim_node_doc(node) } != docp {
            vm.plain_error("Node from wrong document");
            return Zval::Bool(false);
        }
        node
    } else {
        unsafe { ffi::xmlDocGetRootElement(docp) }
    };
    let ctx = unsafe { ffi::xmlXPathNewContext(docp) };
    if ctx.is_null() {
        super::node::throw_dom_err(vm, super::node::DomErr::InvalidState, true);
        return Zval::Bool(false);
    }
    let transform = callbacks::Transform::for_xpath(vm, cbs.clone(), doc.clone());
    let mut state = EvaluationContext {
        owner: o.clone(),
        ptr: ctx,
        in_scope_ns: std::ptr::null_mut(),
        modern_ns: Vec::new(),
    };
    o.native(|d: &mut XPathData| {
        d.active_contexts.push(ctx);
        for (prefix, uri) in &d.namespaces {
            unsafe { ffi::xmlXPathRegisterNs(ctx, cstr(prefix).as_ptr(), cstr(uri).as_ptr()) };
        }
    });
    let php_namespace = cstr(PHP_NAMESPACE);
    unsafe {
        (*ctx).node = node;
        ffi::php_dom_shim_xpath_set_errors(ctx, transform.userdata(), collect_xpath_error);
        ffi::xmlXPathRegisterFuncNS(
            ctx,
            c"functionString".as_ptr().cast(),
            php_namespace.as_ptr(),
            callbacks::xpath_string,
        );
        ffi::xmlXPathRegisterFuncNS(
            ctx,
            c"function".as_ptr().cast(),
            php_namespace.as_ptr(),
            callbacks::xpath_object,
        );
    }
    for (uri, table) in &cbs.borrow().namespaces {
        for (name, _) in &table.funcs {
            register_custom(ctx, uri, name);
        }
    }
    let register_ns = if vm.frames.last().is_some_and(|frame| frame.num_args >= 3) {
        vm.is_true(&arg(a, 2))
    } else {
        register_ns
    };
    if register_ns && doc.modern.get() && !node.is_null() {
        let mut bindings = std::collections::BTreeMap::new();
        let mut current = node;
        while !current.is_null() {
            if node_type(current) == XML_ELEMENT_NODE {
                if let (Some(prefix), Some(uri)) = (node_prefix(current), node_ns_href(current)) {
                    bindings.entry(prefix).or_insert(uri);
                }
                let mut attr = unsafe { ffi::php_dom_shim_node_properties(current) };
                while !attr.is_null() {
                    if node_prefix(attr).as_deref() == Some(b"xmlns")
                        && node_ns_href(attr).as_deref() == Some(b"http://www.w3.org/2000/xmlns/")
                    {
                        bindings.entry(node_name_bytes(attr)).or_insert_with(|| {
                            nodelist::attr_value(attr.cast()).unwrap_or_default()
                        });
                    }
                    attr = node_next(attr);
                }
                let mut ns = unsafe { ffi::php_dom_shim_node_ns_def(current) };
                while !ns.is_null() {
                    if let (Some(prefix), Some(uri)) = (ns_prefix(ns), ns_href(ns)) {
                        bindings.entry(prefix).or_insert(uri);
                    }
                    ns = unsafe { ffi::php_dom_shim_ns_next(ns) };
                }
            }
            current = node_parent(current);
        }
        state
            .modern_ns
            .extend(bindings.iter().filter_map(|(prefix, uri)| {
                let prefix = std::str::from_utf8(prefix).ok()?;
                let uri = std::str::from_utf8(uri).ok()?;
                let ns = html5::document_namespace(docp, uri, Some(prefix));
                (!ns.is_null()).then_some(ns)
            }));
        unsafe {
            ffi::php_dom_shim_xpath_set_namespaces(
                ctx,
                state.modern_ns.as_mut_ptr(),
                state.modern_ns.len() as i32,
            );
        }
    } else if register_ns && !node.is_null() {
        state.in_scope_ns = unsafe { ffi::xmlGetNsList(docp, node) };
        if !state.in_scope_ns.is_null() {
            let mut count = 0;
            while !unsafe { *state.in_scope_ns.add(count) }.is_null() {
                count += 1;
            }
            unsafe { ffi::php_dom_shim_xpath_set_namespaces(ctx, state.in_scope_ns, count as i32) };
        }
    }
    let result = unsafe { ffi::xmlXPathEvalExpression(cstr(&expr).as_ptr(), ctx) };
    let errors = transform.xpath_errors.take();
    if vm.exception.is_none() {
        let name = vm.current_function_name();
        for error in &errors {
            if vm.ext.libxml.internal {
                super::libxml::issue_generic_error(vm, error);
            } else {
                vm.docref_warning(&name, error.strip_suffix(b"\n").unwrap_or(error));
            }
        }
    }
    if result.is_null() {
        if doc.modern.get() && vm.exception.is_none() {
            vm.plain_error("Could not evaluate XPath expression");
        }
        return Zval::Bool(false);
    }
    let value = if vm.exception.is_none() {
        object_to_zval(vm, &transform, result, query_only)
    } else {
        Zval::Bool(false)
    };
    unsafe { ffi::xmlXPathFreeObject(result) };
    value
}

fn object_to_zval(
    vm: &mut Vm,
    transform: &callbacks::Transform,
    obj: *mut ffi::xmlXPathObject,
    query_only: bool,
) -> Zval {
    let value = unsafe { &*obj };
    if query_only || value.type_ == ffi::XPATH_NODESET {
        let mut nodes = Vec::new();
        if value.type_ == ffi::XPATH_NODESET && !value.nodesetval.is_null() {
            let set = unsafe { &*value.nodesetval };
            let count = set.nodeNr.max(0) as usize;
            if crate::mem::demand_raw(count.max(8).next_power_of_two().saturating_mul(16)) {
                return Zval::Null;
            }
            for index in 0..count {
                let node = unsafe { *set.nodeTab.add(index) };
                if !node.is_null() {
                    nodes.push(callbacks::wrap_xpath_result(vm, transform, node));
                }
                if vm.exception.is_some() || crate::mem::overflow_pending() {
                    return Zval::Null;
                }
            }
        }
        return super::nodelist::new_nodeset_list(vm, &transform.doc, nodes);
    }
    match value.type_ {
        ffi::XPATH_BOOLEAN => Zval::Bool(value.boolval != 0),
        ffi::XPATH_NUMBER => Zval::Double(value.floatval),
        ffi::XPATH_STRING => opt_bstr(xmlbytes(value.stringval)),
        _ => Zval::Bool(false),
    }
}

/// `DOMXPath::registerNamespace(string $prefix, string $namespace)`.
pub fn register_namespace(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let prefix = zstr_bytes(vm, &arg(a, 0));
    let uri = zstr_bytes(vm, &arg(a, 1));
    if prefix.is_empty() {
        let msg = format!(
            "{}(): Argument #1 ($prefix) must not be empty",
            vm.current_function_name()
        );
        vm.value_error(msg);
        return Zval::Null;
    }
    o.native(|d: &mut XPathData| {
        for &ctx in &d.active_contexts {
            unsafe { ffi::xmlXPathRegisterNs(ctx, cstr(&prefix).as_ptr(), cstr(&uri).as_ptr()) };
        }
        d.namespaces.retain(|(name, _)| *name != prefix);
        if !uri.is_empty() {
            d.namespaces.push((prefix, uri));
        }
    });
    Zval::Bool(true)
}

pub fn register_php_functions(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(table) = o.native(|d: &mut XPathData| d.callbacks.clone()) else {
        return Zval::Null;
    };
    // Callable validation can invoke autoloaders. Keep the live table free of
    // outstanding RefCell borrows while entering PHP.
    let mut staged = table.borrow().clone();
    let restrict = arg(a, 0);
    let (name, values) = match &restrict {
        Zval::Arr(values) => (None, Some(values.as_ref())),
        Zval::Str(name) => (Some(name.as_bytes()), None),
        _ => (None, None),
    };
    if callbacks::update_handler(
        vm,
        &mut staged,
        None,
        name,
        values,
        callbacks::Validate::Nulls,
    ) {
        let old = table.replace(staged);
        drop(old);
    }
    Zval::Null
}

pub fn register_php_function_ns(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let uri = zstr_bytes(vm, &arg(a, 0));
    let name = zstr_bytes(vm, &arg(a, 1));
    for (index, value) in [&uri, &name].into_iter().enumerate() {
        if value.contains(&0) {
            vm.arg_value_error(index + 1, "must not contain any null bytes");
            return Zval::Null;
        }
    }
    if uri == PHP_NAMESPACE {
        vm.arg_value_error(
            1,
            "must not be \"http://php.net/xpath\" because it is reserved by PHP",
        );
        return Zval::Null;
    }
    let Some((table, contexts)) =
        o.native(|d: &mut XPathData| (d.callbacks.clone(), d.active_contexts.clone()))
    else {
        return Zval::Null;
    };
    let mut staged = table.borrow().clone();
    if callbacks::update_single(
        vm,
        &mut staged,
        &uri,
        &name,
        arg(a, 2),
        callbacks::Validate::NcName,
    ) {
        for ctx in contexts {
            register_custom(ctx, &uri, &name);
        }
        let old = table.replace(staged);
        drop(old);
    }
    Zval::Null
}

/// Zend `smart_str` string-header + NUL overhead counted in growth steps.
const SMART_STR_OVERHEAD: usize = 25;

/// Grow like `zend_smart_str.c`: 256-byte first block, then 4096-byte steps
/// that include the zend_string header so the OOM size stays a chunk request.
fn smart_str_reserve(buf: &mut crate::byte_buffer::ByteBuffer, additional: usize) {
    let required = buf.len() + additional;
    let capacity = buf.capacity();
    if required <= capacity || crate::mem::overflow_pending() {
        return;
    }
    let request = if capacity == 0 && required <= 256 - SMART_STR_OVERHEAD {
        256
    } else {
        (required + SMART_STR_OVERHEAD).next_multiple_of(4096)
    };
    if capacity == 0 && crate::mem::demand_string(request) {
        return;
    }
    buf.reserve_exact(request - SMART_STR_OVERHEAD - buf.len());
}

fn smart_str_extend(buf: &mut crate::byte_buffer::ByteBuffer, bytes: &[u8]) {
    smart_str_reserve(buf, bytes.len());
    if !crate::mem::overflow_pending() {
        buf.extend_from_slice(bytes);
    }
}

fn smart_str_push(buf: &mut crate::byte_buffer::ByteBuffer, byte: u8) {
    smart_str_extend(buf, &[byte]);
}

/// `DOMXPath::quote`: pick a quoting form that does not collide.
///
/// The concat path mirrors Zend's `smart_str` growth so a huge mixed-quote
/// input trips `memory_limit` with the same chunk-sized request.
pub fn quote(s: &[u8]) -> Option<crate::byte_buffer::ByteBuffer> {
    use crate::byte_buffer::ByteBuffer;

    if !s.contains(&b'\'') {
        let mut out = ByteBuffer::with_capacity(s.len().saturating_add(2));
        if crate::mem::overflow_pending() {
            return None;
        }
        out.push(b'\'');
        out.extend_from_slice(s);
        out.push(b'\'');
        return (!crate::mem::overflow_pending()).then_some(out);
    }
    if !s.contains(&b'"') {
        let mut out = ByteBuffer::with_capacity(s.len().saturating_add(2));
        if crate::mem::overflow_pending() {
            return None;
        }
        out.push(b'"');
        out.extend_from_slice(s);
        out.push(b'"');
        return (!crate::mem::overflow_pending()).then_some(out);
    }
    let mut out = ByteBuffer::new();
    smart_str_extend(&mut out, b"concat(");
    let mut remaining = s;
    while !remaining.is_empty() {
        if crate::mem::overflow_pending() {
            return None;
        }
        let single = remaining
            .iter()
            .position(|&c| c == b'\'')
            .unwrap_or(remaining.len());
        let double = remaining
            .iter()
            .position(|&c| c == b'"')
            .unwrap_or(remaining.len());
        let (quote, length) = if single > double {
            (b'\'', single)
        } else {
            (b'"', double)
        };
        smart_str_push(&mut out, quote);
        smart_str_extend(&mut out, &remaining[..length]);
        smart_str_extend(&mut out, &[quote, b',']);
        remaining = &remaining[length..];
    }
    if crate::mem::overflow_pending() {
        return None;
    }
    *out.last_mut().expect("nonempty concat output") = b')';
    Some(out)
}

// ---- DOMImplementation ------------------------------------------------------------------------

/// `DOMImplementation::createDocumentType(string $qualifiedName, string $publicId, string $systemId)`.
pub fn create_document_type(
    vm: &mut Vm,
    impl_obj: &ZObj,
    qname: &[u8],
    public_id: &[u8],
    system_id: &[u8],
) -> Zval {
    let modern = impl_obj.ce().lcname.as_bytes() == b"dom\\implementation";
    // `xmlValidateQName` (domimplementation.c): only the modern API rejects it
    if modern && !crate::builtins::xml_names::qname(qname) {
        super::node::throw_dom_err(vm, super::node::DomErr::Namespace, true);
        return Zval::Null;
    }
    let name = cstr(qname);
    let pid = cstr(public_id);
    let sid = cstr(system_id);
    let dtd = unsafe {
        ffi::xmlNewDtd(
            std::ptr::null_mut(),
            name.as_ptr(),
            if public_id.is_empty() {
                std::ptr::null()
            } else {
                pid.as_ptr()
            },
            if system_id.is_empty() {
                std::ptr::null()
            } else {
                sid.as_ptr()
            },
        )
    };
    if dtd.is_null() {
        return Zval::Null;
    }
    // A new DocumentType has no owner document. Its wrapper owns the DTD
    // until insertion transfers it to a document; do not invent a hidden doc.
    let docref = DocRef::new(std::ptr::null_mut(), modern);
    let Some((kind, ce)) = class_for_node_in_doc(vm, dtd as *mut ffi::xmlNode, &docref) else {
        unsafe { ffi::xmlFreeDtd(dtd) };
        return Zval::Null;
    };
    match wrap_node(vm, dtd as *mut ffi::xmlNode, docref, kind, &ce) {
        Some(o) => Zval::Obj(o),
        None => Zval::Null,
    }
}

/// `DOMImplementation::createDocument(?string $namespace, string $qualifiedName, ?DOMDocumentType $doctype = null)`.
pub fn create_document(
    vm: &mut Vm,
    uri: Option<&[u8]>,
    qname: &[u8],
    doctype: Option<&ZObj>,
    modern: bool,
) -> Zval {
    use super::node::{DomErr, throw_dom_err};
    // the doctype must be an unowned DocumentType
    let dtd = match doctype {
        Some(obj) => {
            let Some(node) = super::node_of(obj) else {
                return Zval::Null;
            };
            if super::node_type(node) == super::XML_DOCUMENT_TYPE_NODE {
                vm.arg_value_error(3, "is an invalid DocumentType object");
                return Zval::Null;
            }
            if !unsafe { ffi::php_dom_shim_node_doc(node) }.is_null() {
                throw_dom_err(vm, DomErr::WrongDocument, true);
                return Zval::Null;
            }
            Some((obj, node))
        }
        None => None,
    };
    let mut parts = None;
    if !qname.is_empty() {
        // the modern API separates an invalid name from a namespace error
        if modern && !crate::builtins::xml_names::qname(qname) {
            throw_dom_err(vm, DomErr::InvalidCharacter, true);
            return Zval::Null;
        }
        match document::check_qname(qname, uri) {
            Ok(v) => parts = Some(v),
            Err(_) => {
                throw_dom_err(vm, DomErr::Namespace, true);
                return Zval::Null;
            }
        }
    }
    let version = cstr(b"1.0");
    let docp = unsafe { ffi::xmlNewDoc(version.as_ptr()) };
    if docp.is_null() {
        return Zval::Null;
    }
    if modern {
        let encoding = cstr(b"UTF-8");
        unsafe {
            ffi::php_dom_shim_doc_set_encoding(
                docp,
                ffi::php_dom_shim_xml_strdup(encoding.as_ptr().cast()),
            )
        };
    }
    if let Some((_, node)) = dtd {
        unsafe { ffi::php_dom_shim_doc_attach_dtd(docp, node.cast()) };
    }
    if let Some((prefix, local)) = parts {
        let ln = cstr(&local);
        let root = unsafe {
            ffi::xmlNewDocNode(docp, std::ptr::null_mut(), ln.as_ptr(), std::ptr::null())
        };
        if !root.is_null() {
            if let Some(uri) = uri.filter(|u| !u.is_empty()) {
                let ns = if modern {
                    super::methods::modern_mapper_ns(docp, uri, prefix.as_deref())
                } else {
                    document::get_ns(root, uri, prefix.as_deref(), false)
                };
                if !ns.is_null() {
                    unsafe { ffi::xmlSetNs(root, ns) };
                }
            }
            unsafe { ffi::xmlDocSetRootElement(docp, root) };
        }
    }
    let docref = DocRef::new(docp, modern);
    if let Some((obj, _)) = dtd {
        obj.native(|d: &mut NodeData| d.doc = docref.clone());
    }
    let Some((kind, ce)) = class_for_node_in_doc(vm, docp as *mut ffi::xmlNode, &docref) else {
        return Zval::Null;
    };
    match wrap_node(vm, docp as *mut ffi::xmlNode, docref, kind, &ce) {
        Some(o) => Zval::Obj(o),
        None => Zval::Null,
    }
}

pub fn _unused(_c: &Rc<ClassEntry>) {}

impl crate::object::NativeData for XPathData {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        let callbacks = self.callbacks.borrow();
        for ns in callbacks
            .php_ns
            .iter()
            .chain(callbacks.namespaces.iter().map(|(_, ns)| ns))
        {
            for (_, callable) in &ns.funcs {
                visit(callable);
            }
        }
    }
}
