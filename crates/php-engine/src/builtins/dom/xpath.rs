//! `DOMXPath` (`ext/dom/xpath.c`) and `DOMImplementation`
//! (`ext/dom/domimplementation.c`).
//!
//! Evaluation is libxml2's `xmlXPathEvalExpression`. The registered PHP
//! functions (ext/dom/xpath_callbacks.c) are registered with libxml2 through
//! its extension-function registry; that half is not ported yet
//! (shortcut: `registerPhpFunctions` records the restriction and
//! `php:function()` raises the "not implemented" error; upgrade when a test
//! calls a PHP function from XPath).

use std::cell::Cell;
use std::rc::Rc;

use super::document;
use super::node::{class_for_node_in_doc, create_object_in, wrap_node};
use super::*;
use crate::builtins::{arg, this_obj};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

pub struct XPathData {
    pub doc: Cell<*mut ffi::xmlDoc>,
    pub docref: Option<Rc<DocRef>>,
    pub ctx: Cell<*mut ffi::xmlXPathContext>,
    pub register_node_ns: Cell<bool>,
    pub namespaces: std::cell::RefCell<Vec<(Vec<u8>, Vec<u8>)>>,
    /// the `registerPhpFunctions()` restriction: None = all functions
    pub php_functions: std::cell::RefCell<Option<Vec<Vec<u8>>>>,
}

pub fn create_extra() -> Extra {
    Extra::Native(Box::new(XPathData {
        doc: Cell::new(std::ptr::null_mut()),
        docref: None,
        ctx: Cell::new(std::ptr::null_mut()),
        register_node_ns: Cell::new(true),
        namespaces: Default::default(),
        php_functions: Default::default(),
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
            let docref = o.native(|d: &mut XPathData| d.docref.clone()).flatten()?;
            let docp = docref.ptr();
            if docp.is_null() {
                return Some(Zval::Null);
            }
            Some(create_object_in(vm, docp as *mut ffi::xmlNode, docref))
        }
        b"registerNodeNamespaces" => Some(Zval::Bool(
            o.native(|d: &mut XPathData| d.register_node_ns.get())
                .unwrap_or(true),
        )),
        _ => None,
    }
}

pub fn init_state(o: &ZObj, docp: *mut ffi::xmlDoc, docref: Option<Rc<DocRef>>, register_ns: bool) {
    o.native(|d: &mut XPathData| {
        d.doc.set(docp);
        d.docref = docref;
        d.register_node_ns.set(register_ns);
    });
}

fn ensure_ctx(o: &ZObj) -> *mut ffi::xmlXPathContext {
    let existing = o
        .native(|d: &mut XPathData| d.ctx.get())
        .unwrap_or(std::ptr::null_mut());
    if !existing.is_null() {
        return existing;
    }
    let docp = o
        .native(|d: &mut XPathData| d.doc.get())
        .unwrap_or(std::ptr::null_mut());
    if docp.is_null() {
        return std::ptr::null_mut();
    }
    let ctx = unsafe { ffi::xmlXPathNewContext(docp) };
    o.native(|d: &mut XPathData| {
        d.ctx.set(ctx);
        for (prefix, uri) in d.namespaces.borrow().iter() {
            let p = cstr(prefix);
            let u = cstr(uri);
            unsafe { ffi::xmlXPathRegisterNs(ctx, p.as_ptr(), u.as_ptr()) };
        }
    });
    ctx
}

/// `DOMXPath::evaluate` / `query`.
pub fn evaluate(vm: &mut Vm, a: &mut [Zval], query_only: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    if !is_xpath(&o) {
        return Zval::Bool(false);
    }
    let expr = zstr_bytes(vm, &arg(a, 0));
    let ctx = ensure_ctx(&o);
    if ctx.is_null() {
        return Zval::Bool(false);
    }
    if expr.is_empty() {
        let msg = format!(
            "{}(): Argument #1 ($expression) must not be empty",
            vm.current_function_name()
        );
        vm.value_error(msg);
        return Zval::Null;
    }
    // context node, defaulting to the document element
    let mut nodep = std::ptr::null_mut();
    if let Zval::Obj(cn) = arg(a, 1)
        && let Some(np) = node_of(&cn)
    {
        nodep = np;
    }
    if nodep.is_null() {
        nodep = unsafe { ffi::xmlDocGetRootElement((*ctx).doc) };
    }
    unsafe { (*ctx).node = nodep };
    // register_node_ns: the in-scope declarations override the registered ones
    let mut register_ns = o
        .native(|d: &mut XPathData| d.register_node_ns.get())
        .unwrap_or(true);
    if crate::builtins::has_arg(a, 2) {
        let v = arg(a, 2);
        register_ns = vm.is_true(&v);
    }
    let mut ns_list = std::ptr::null_mut();
    let mut ns_nr = 0;
    if register_ns && !nodep.is_null() {
        ns_list = unsafe { ffi::xmlGetNsList((*ctx).doc, nodep) };
        if !ns_list.is_null() {
            while !unsafe { *ns_list.add(ns_nr) }.is_null() {
                ns_nr += 1;
            }
        }
        unsafe {
            ffi::php_dom_shim_xpath_set_namespaces(ctx, ns_list, ns_nr as std::os::raw::c_int)
        };
    }
    let cexpr = cstr(&expr);
    let obj = unsafe { ffi::xmlXPathEvalExpression(cexpr.as_ptr(), ctx) };
    // restore the context node and its namespace list
    unsafe {
        (*ctx).node = std::ptr::null_mut();
        if !ns_list.is_null() {
            ffi::php_dom_shim_xpath_set_namespaces(ctx, std::ptr::null_mut(), 0);
            ffi::php_dom_shim_xml_free(ns_list as *mut std::os::raw::c_void);
        }
    }
    if obj.is_null() {
        return Zval::Bool(false);
    }
    let r = object_to_zval(vm, &o, obj, query_only);
    unsafe { ffi::xmlXPathFreeObject(obj) };
    r
}

fn object_to_zval(
    vm: &mut Vm,
    xpath_obj: &ZObj,
    obj: *mut ffi::xmlXPathObject,
    query_only: bool,
) -> Zval {
    let t = unsafe { (*obj).type_ };
    match t {
        ffi::XPATH_NODESET => {
            let set = unsafe { (*obj).nodesetval };
            let nodes = if set.is_null() || unsafe { (*set).nodeNr } <= 0 {
                Vec::new()
            } else {
                let n = unsafe { (*set).nodeNr } as usize;
                let tab = unsafe { (*set).nodeTab };
                (0..n)
                    .map(|i| unsafe { *tab.add(i) })
                    .filter(|p| !p.is_null())
                    .collect::<Vec<_>>()
            };
            if query_only {
                return super::nodelist::new_nodeset_list(vm, xpath_obj, nodes);
            }
            let _ = vm;
            super::nodelist::new_nodeset_list(vm, xpath_obj, nodes)
        }
        ffi::XPATH_BOOLEAN => Zval::Bool(unsafe { (*obj).boolval } != 0),
        ffi::XPATH_NUMBER => Zval::Double(unsafe { (*obj).floatval }),
        ffi::XPATH_STRING => {
            let s = xmlbytes(unsafe { (*obj).stringval }).unwrap_or_default();
            Zval::Str(ZStr::from_slice(&s))
        }
        _ => Zval::Bool(false),
    }
}

/// `DOMXPath::registerNamespace(string $prefix, string $namespace)`.
pub fn register_namespace(vm: &mut Vm, a: &mut [Zval]) -> Zval {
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
        d.namespaces
            .borrow_mut()
            .push((prefix.clone(), uri.clone()));
        let ctx = d.ctx.get();
        if !ctx.is_null() {
            let p = cstr(&prefix);
            let u = cstr(&uri);
            unsafe { ffi::xmlXPathRegisterNs(ctx, p.as_ptr(), u.as_ptr()) };
        }
    });
    Zval::Bool(true)
}

/// `DOMXPath::registerPhpFunctions` — records the restriction only.
pub fn register_php_functions(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let restrict = match arg(a, 0) {
        Zval::Null => None,
        Zval::Arr(arr) => {
            let mut v = Vec::new();
            for (_k, x) in arr.iter() {
                v.push(zstr_bytes(vm, x));
            }
            Some(v)
        }
        other => Some(vec![zstr_bytes(vm, &other)]),
    };
    o.native(|d: &mut XPathData| {
        *d.php_functions.borrow_mut() = restrict.clone();
    });
    Zval::Null
}

pub fn register_php_function_ns(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let _ = vm;
    Zval::Null
}

/// `DOMXPath::quote`: pick a quoting form that does not collide.
pub fn quote(s: &[u8]) -> Vec<u8> {
    if !s.contains(&b'\'') {
        let mut v = b"'".to_vec();
        v.extend_from_slice(s);
        v.push(b'\'');
        return v;
    }
    if !s.contains(&b'"') {
        let mut v = b"\"".to_vec();
        v.extend_from_slice(s);
        v.push(b'"');
        return v;
    }
    // wrap in concat()
    let mut parts: Vec<Vec<u8>> = Vec::new();
    let mut cur = Vec::new();
    for &c in s {
        if c == b'\'' {
            if !cur.is_empty() {
                parts.push(cur.clone());
                cur.clear();
            }
            parts.push(b"'".to_vec());
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    let mut out = b"concat(".to_vec();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            out.extend_from_slice(b", ");
        }
        out.push(b'\'');
        out.extend_from_slice(p);
        out.push(b'\'');
    }
    out.push(b')');
    out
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
    let _ = impl_obj;
    let docp = unsafe { ffi::xmlNewDoc(std::ptr::null()) };
    if docp.is_null() {
        return Zval::Null;
    }
    let name = cstr(qname);
    let pid = cstr(public_id);
    let sid = cstr(system_id);
    let dtd = unsafe {
        ffi::xmlCreateIntSubset(
            docp,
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
        unsafe { ffi::xmlFreeDoc(docp) };
        return Zval::Null;
    }
    let docref = DocRef::new(docp, false);
    // the DTD is wrapped on its own (the document it lives in is dropped when
    // the wrapper's DocRef dies, which is the reference's lifetime)
    let Some((kind, ce)) = class_for_node_in_doc(vm, dtd as *mut ffi::xmlNode, &docref) else {
        return Zval::Null;
    };
    match wrap_node(vm, dtd as *mut ffi::xmlNode, docref, kind, &ce) {
        Some(o) => Zval::Obj(o),
        None => Zval::Null,
    }
}

/// `DOMImplementation::createDocument(?string $namespace, string $qualifiedName, ?DOMDocumentType $doctype = null)`.
pub fn create_document(vm: &mut Vm, uri: Option<&[u8]>, qname: &[u8]) -> Zval {
    let version = cstr(b"1.0");
    let docp = unsafe { ffi::xmlNewDoc(version.as_ptr()) };
    if docp.is_null() {
        return Zval::Null;
    }
    if !qname.is_empty() {
        let (prefix, local) = match document::check_qname(qname, uri) {
            Ok(v) => v,
            Err(_) => {
                unsafe { ffi::xmlFreeDoc(docp) };
                return Zval::Null;
            }
        };
        let ln = cstr(&local);
        let root = unsafe {
            ffi::xmlNewDocNode(docp, std::ptr::null_mut(), ln.as_ptr(), std::ptr::null())
        };
        if !root.is_null() {
            if let Some(uri) = uri {
                let ns = document::get_ns(root, uri, prefix.as_deref());
                if !ns.is_null() {
                    unsafe { ffi::xmlSetNs(root, ns) };
                }
            }
            unsafe { ffi::xmlDocSetRootElement(docp, root) };
        }
    }
    let docref = DocRef::new(docp, false);
    let Some((kind, ce)) = class_for_node_in_doc(vm, docp as *mut ffi::xmlNode, &docref) else {
        return Zval::Null;
    };
    match wrap_node(vm, docp as *mut ffi::xmlNode, docref, kind, &ce) {
        Some(o) => Zval::Obj(o),
        None => Zval::Null,
    }
}

pub fn _unused(_c: &Rc<ClassEntry>) {}

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    XPathData,
    XPathData {
        doc: _,
        docref: _,
        ctx: _,
        register_node_ns: _,
        namespaces: _,
        php_functions: _
    }
);
