//! `SimpleXMLElement` methods and the class registration
//! (`ext/simplexml/simplexml.c`).

use crate::args::Arguments as CallArgs;
use std::cell::Cell;
use std::rc::Rc;

use super::properties;
use super::*;
use crate::builtins::dom::{self, ffi};
use crate::builtins::{BuiltinClass, arg, has_arg, this_obj};
use crate::zval::{ZStr, Zval};

// ---- class registration ---------------------------------------------------------------------

fn create(vm: &mut Vm, ce: &Rc<crate::class::ClassEntry>) -> Extra {
    super::create_extra(vm, ce)
}

macro_rules! sxe_class {
    ($name:literal, $methods:expr) => {
        BuiltinClass {
            name: $name,
            methods: $methods,
            create: Some(create),
            no_new: false,
            no_clone: false,
            inherit_to_implementors: false,
            on_inherit: None,
            ctor_error: None,
        }
    };
}

pub static SIMPLE_XML_ELEMENT: BuiltinClass = sxe_class!("simplexmlelement", METHODS);

pub static SIMPLE_XML_ITERATOR: BuiltinClass = sxe_class!("simplexmliterator", &[]);

pub const METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("__construct", construct),
    ("xpath", xpath),
    ("registerxpathnamespace", register_xpath_namespace),
    ("asxml", as_xml),
    ("savexml", as_xml),
    ("getnamespaces", get_namespaces),
    ("getdocnamespaces", get_doc_namespaces),
    ("children", children),
    ("attributes", attributes),
    ("addchild", add_child),
    ("addattribute", add_attribute),
    ("getname", get_name),
    ("__tostring", to_string),
    ("__debuginfo", debug_info),
    ("count", count),
    ("rewind", rewind),
    ("valid", valid),
    ("current", current),
    ("key", key),
    ("next", next),
    ("haschildren", has_children),
    ("getchildren", get_children),
];

fn attr_next(a: *mut ffi::xmlNode) -> *mut ffi::xmlNode {
    unsafe { ffi::php_dom_shim_attr_next(a as *mut ffi::xmlAttr) as *mut ffi::xmlNode }
}

fn attr_ns(a: *mut ffi::xmlNode) -> *mut ffi::xmlNs {
    unsafe { ffi::php_dom_shim_attr_ns(a as *const ffi::xmlAttr) }
}

fn this_sxe(vm: &mut Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    if !is_sxe(&o) {
        vm.plain_error("SimpleXMLElement is not properly initialized");
        return None;
    }
    Some(o)
}

/// `zend_parse_parameters(none)`: the stub arginfo already checked the count.
fn no_args(_vm: &mut Vm, _a: &mut CallArgs) {}

fn opt_ns(a: &CallArgs) -> (Option<Vec<u8>>, bool) {
    let ns = match arg(a, 0) {
        Zval::Str(s) if !s.is_empty() => Some(s.as_bytes().to_vec()),
        _ => None,
    };
    let is_prefix = crate::vm::ops::truthy(&arg(a, 1));
    (ns, is_prefix)
}

// ---- construction ---------------------------------------------------------------------------

/// `SimpleXMLElement::__construct`.
fn construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let data = dom::zstr_bytes(vm, &arg(a, 0));
    let options = crate::vm::ops::to_long(&arg(a, 1));
    let is_url = crate::vm::ops::truthy(&arg(a, 2));
    let ns = dom::zstr_bytes(vm, &arg(a, 3));
    let is_prefix = crate::vm::ops::truthy(&arg(a, 4));
    if options > std::os::raw::c_int::MAX as i64 {
        vm.arg_error("Exception", 2, "is invalid");
        return Zval::Null;
    }
    if is_url && super::has_percent_nul(&data) {
        vm.docref_warning(
            "SimpleXMLElement::__construct",
            b"URI must not contain percent-encoded NUL bytes",
        );
        super::io_warning(vm, "SimpleXMLElement::__construct", &data);
        vm.throw_error("Exception", "String could not be parsed as XML");
        return Zval::Null;
    }
    let (docp, errors) = if is_url {
        dom::document::parse_simplexml_file(vm, &data, options)
    } else {
        // `xmlReadMemory` directly: no DOMDocument parser options, and a NULL
        // error context, so the messages come from the global handler
        dom::document::parse_ex(
            vm,
            &dom::DocProps::default(),
            dom::document::LoadMode::String,
            &data,
            options,
            false,
            true,
        )
    };
    super::emit_parse_errors(vm, "SimpleXMLElement::__construct", &errors);
    if docp.is_none() && is_url && errors.entries.is_empty() {
        super::io_warning(vm, "SimpleXMLElement::__construct", &data);
    }
    let Some(docp) = docp else {
        vm.throw_error("Exception", "String could not be parsed as XML");
        return Zval::Null;
    };
    // replace whatever the object held
    if let Some(old) = docref_of(&o) {
        let x = with(&o, |d| d.xpath.replace(std::ptr::null_mut())).unwrap_or(std::ptr::null_mut());
        if !x.is_null() {
            unsafe { ffi::xmlXPathFreeContext(x) };
        }
        drop(old);
    }
    let root = unsafe { ffi::xmlDocGetRootElement(docp) };
    with(&o, |d| {
        d.node.set(root);
        d.iter_type.set(IterType::None);
        d.iter_name.replace(None);
        d.iter_nsprefix.replace(if ns.is_empty() {
            None
        } else {
            Some(ns.clone())
        });
        d.iter_isprefix.set(is_prefix);
        *d.doc.borrow_mut() = Some(DocRef::new(docp, false));
    });
    Zval::Null
}

// ---- serialisation --------------------------------------------------------------------------

/// `SimpleXMLElement::asXML(?string $filename = null)`: the alias `saveXML`.
fn as_xml(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    let Some(node) = get_node(vm, &o) else {
        return Zval::Null;
    };
    let node = first_node(vm, &o, node);
    if node.is_null() {
        return Zval::Bool(false);
    }
    let docref = docref_of(&o);
    let modern = docref.as_ref().is_some_and(|d| d.modern.get());
    let doc = docref.map(|d| d.ptr()).unwrap_or(std::ptr::null_mut());
    let is_root = {
        let parent = dom::node_parent(node);
        !parent.is_null() && dom::node_type(parent) == dom::XML_DOCUMENT_NODE
    };
    let encoding = unsafe { dom::xmlbytes(ffi::php_dom_shim_doc_encoding(doc)) };
    let filename = match arg(a, 0) {
        Zval::Str(s) => Some(s.as_bytes().to_vec()),
        _ => None,
    };
    if let Some(name) = filename {
        if super::has_percent_nul(&name) {
            let who = crate::builtins::serialize::active_function_name(vm);
            vm.docref_warning(&who, b"URI must not contain percent-encoded NUL bytes");
            return Zval::Bool(false);
        }
        if modern {
            // `php_new_dom_dump_node_to_file`: the modern serializer, not
            // libxml's filename dump, so no trailing newline.
            // shortcut: plain file write, no libxml compression by extension;
            // upgrade if asXML() to a compressed filename is required.
            use std::os::unix::ffi::OsStrExt;
            let selected = (!is_root).then_some(node);
            let path = std::ffi::OsStr::from_bytes(&name);
            return match dom::serialize::dump_modern(doc, selected).map(|b| std::fs::write(path, b))
            {
                Some(Ok(())) => Zval::Bool(true),
                _ => Zval::Bool(false),
            };
        }
        let cname = cstr(&name);
        let cenc = encoding.as_deref().map(cstr);
        let bytes = unsafe {
            if is_root {
                ffi::php_dom_shim_dump_doc_to_file(
                    cname.as_ptr() as *const std::os::raw::c_char,
                    doc,
                    0,
                    cenc.as_ref().map_or(std::ptr::null(), |c| {
                        c.as_ptr() as *const std::os::raw::c_char
                    }),
                )
            } else {
                ffi::php_dom_shim_dump_node_to_file(
                    cname.as_ptr() as *const std::os::raw::c_char,
                    doc,
                    node,
                    0,
                    cenc.as_ref().map_or(std::ptr::null(), |c| {
                        c.as_ptr() as *const std::os::raw::c_char
                    }),
                )
            }
        };
        return if bytes == -1 {
            Zval::Bool(false)
        } else {
            Zval::Bool(true)
        };
    }
    let out = if modern {
        dom::serialize::dump_modern(doc, (!is_root).then_some(node))
    } else if is_root {
        dom::serialize::dump_doc(doc, 0, false, encoding.as_deref())
    } else {
        dom::serialize::dump_node(doc, node, false, encoding.as_deref())
    };
    match out {
        Some(b) => Zval::Str(ZStr::from_slice(&b)),
        None => Zval::Bool(false),
    }
}

/// `SimpleXMLElement::__toString`: `sxe_object_cast_ex(IS_STRING)`.
fn to_string(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Str(ZStr::empty());
    };
    match properties::cast_string(vm, &o) {
        Some(s) => Zval::Str(ZStr::from_slice(&s)),
        None => Zval::Str(ZStr::empty()),
    }
}

/// `SimpleXMLElement::__debugInfo`: `sxe_get_prop_hash(is_debug=1)`.
fn debug_info(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    if !is_sxe(&o) {
        return Zval::Null;
    }
    match properties::prop_hash(vm, &o, true) {
        Some(a) => Zval::arr(a),
        None => Zval::Null,
    }
}

// ---- namespaces -----------------------------------------------------------------------------

fn add_namespace_name(
    prefix: Option<Vec<u8>>,
    href: Option<Vec<u8>>,
    arr: &mut crate::array::ZArray,
) {
    let prefix = prefix.unwrap_or_default();
    let k = crate::array::Key::from_bytes(&prefix);
    if arr.get(&k).is_none() {
        arr.set(k, Zval::Str(ZStr::from_slice(&href.unwrap_or_default())));
    }
}

fn add_namespaces(node: *mut ffi::xmlNode, recursive: bool, arr: &mut crate::array::ZArray) {
    let ns = dom::node_ns(node);
    if !ns.is_null() {
        add_namespace_name(dom::ns_prefix(ns), dom::ns_href(ns), arr);
    }
    let mut attr = unsafe { ffi::php_dom_shim_node_properties(node) };
    while !attr.is_null() {
        let ans = attr_ns(attr);
        if !ans.is_null() {
            add_namespace_name(dom::ns_prefix(ans), dom::ns_href(ans), arr);
        }
        attr = attr_next(attr);
    }
    if recursive {
        let mut c = dom::node_children(node);
        while !c.is_null() {
            if dom::node_type(c) == dom::XML_ELEMENT_NODE {
                add_namespaces(c, recursive, arr);
            }
            c = dom::node_next(c);
        }
    }
}

/// `SimpleXMLElement::getNamespaces(bool $recursive = false)`.
fn get_namespaces(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    let recursive = crate::vm::ops::truthy(&arg(a, 0));
    let mut arr = crate::array::ZArray::new();
    let Some(node) = get_node(vm, &o) else {
        return Zval::Null;
    };
    let node = first_node(vm, &o, node);
    if !node.is_null() {
        if dom::node_type(node) == dom::XML_ELEMENT_NODE {
            add_namespaces(node, recursive, &mut arr);
        } else if dom::node_type(node) == dom::XML_ATTRIBUTE_NODE {
            let ns = dom::node_ns(node);
            if !ns.is_null() {
                add_namespace_name(dom::ns_prefix(ns), dom::ns_href(ns), &mut arr);
            }
        }
    }
    Zval::arr(arr)
}

fn add_registered_namespaces(
    node: *mut ffi::xmlNode,
    recursive: bool,
    include_xmlns_attributes: bool,
    arr: &mut crate::array::ZArray,
) {
    if dom::node_type(node) != dom::XML_ELEMENT_NODE {
        return;
    }
    let mut ns = unsafe { ffi::php_dom_shim_node_ns_def(node) };
    while !ns.is_null() {
        add_namespace_name(dom::ns_prefix(ns), dom::ns_href(ns), arr);
        ns = unsafe { ffi::php_dom_shim_ns_next(ns) };
    }
    if include_xmlns_attributes {
        let mut attr = unsafe { ffi::php_dom_shim_node_properties(node) };
        while !attr.is_null() {
            let ans = attr_ns(attr);
            if !ans.is_null()
                && dom::ns_href(ans).as_deref() == Some(b"http://www.w3.org/2000/xmlns/")
            {
                let prefix = dom::ns_prefix(ans);
                let prefix = match prefix {
                    Some(_) => Some(dom::node_name_bytes(attr)),
                    None => Some(Vec::new()),
                };
                let mut should_free = 0;
                let href = unsafe {
                    ffi::php_dom_shim_attr_value(attr as *const ffi::xmlAttr, &mut should_free)
                };
                let bytes = dom::xmlbytes(href).unwrap_or_default();
                if should_free != 0 {
                    unsafe { ffi::php_dom_shim_xml_free(href as *mut _) };
                }
                add_namespace_name(prefix, Some(bytes), arr);
            }
            attr = attr_next(attr);
        }
    }
    if recursive {
        let mut c = dom::node_children(node);
        while !c.is_null() {
            add_registered_namespaces(c, recursive, include_xmlns_attributes, arr);
            c = dom::node_next(c);
        }
    }
}

/// `SimpleXMLElement::getDocNamespaces(bool $recursive = false, bool $fromRoot = true)`.
fn get_doc_namespaces(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    let recursive = crate::vm::ops::truthy(&arg(a, 0));
    let from_root = !has_arg(a, 1) || crate::vm::ops::truthy(&arg(a, 1));
    let node = if from_root {
        let Some(d) = docref_of(&o) else {
            vm.plain_error("SimpleXMLElement is not properly initialized");
            return Zval::Null;
        };
        unsafe { ffi::xmlDocGetRootElement(d.ptr()) }
    } else {
        match get_node(vm, &o) {
            Some(n) => n,
            None => return Zval::Null,
        }
    };
    if node.is_null() {
        return Zval::Bool(false);
    }
    let include_xmlns_attributes = is_modern_doc(&o);
    let mut arr = crate::array::ZArray::new();
    add_registered_namespaces(node, recursive, include_xmlns_attributes, &mut arr);
    Zval::arr(arr)
}

/// `SimpleXMLElement::registerXPathNamespace(prefix, namespace)`.
fn register_xpath_namespace(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    let prefix = dom::zstr_bytes(vm, &arg(a, 0));
    let uri = dom::zstr_bytes(vm, &arg(a, 1));
    let Some(docref) = docref_of(&o) else {
        vm.plain_error("SimpleXMLElement is not properly initialized");
        return Zval::Null;
    };
    let ctx = ensure_xpath(&o, docref.ptr());
    if ctx.is_null() {
        return Zval::Bool(false);
    }
    let p = cstr(&prefix);
    let u = cstr(&uri);
    if unsafe { ffi::xmlXPathRegisterNs(ctx, p.as_ptr(), u.as_ptr()) } != 0 {
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn ensure_xpath(o: &ZObj, doc: *mut ffi::xmlDoc) -> *mut ffi::xmlXPathContext {
    let existing = with(o, |d| d.xpath.get()).unwrap_or(std::ptr::null_mut());
    if !existing.is_null() {
        return existing;
    }
    let ctx = unsafe { ffi::xmlXPathNewContext(doc) };
    with(o, |d| d.xpath.set(ctx));
    ctx
}

/// `sxe_get_object_type_name`.
fn xpath_type_name(t: i32) -> &'static str {
    match t {
        ffi::XPATH_BOOLEAN => "bool",
        ffi::XPATH_NUMBER => "number",
        ffi::XPATH_STRING => "string",
        _ => "undefined",
    }
}

/// `SimpleXMLElement::xpath(string $expression)`.
fn xpath(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    let query = dom::zstr_bytes(vm, &arg(a, 0));
    if with(&o, |d| d.iter_type.get()) == Some(IterType::AttrList) {
        // attributes don't have attributes
        return Zval::Null;
    }
    let Some(node) = get_node(vm, &o) else {
        return Zval::Null;
    };
    let node = first_node(vm, &o, node);
    if node.is_null() {
        return Zval::Null;
    }
    let docp = doc_of(&o);
    let ctx = ensure_xpath(&o, docp);
    if ctx.is_null() {
        return Zval::Null;
    }
    unsafe { (*ctx).node = node };
    let ns = unsafe { ffi::xmlGetNsList(docp, node) };
    let mut nsnbr = 0;
    if !ns.is_null() {
        while !unsafe { *ns.add(nsnbr) }.is_null() {
            nsnbr += 1;
        }
    }
    // `sxe->xpath->namespaces` / `nsNr` are the leading members after `node`
    unsafe { dom::ffi::php_dom_shim_xpath_set_namespaces(ctx, ns, nsnbr as std::os::raw::c_int) };
    let q = cstr(&query);
    // ext/libxml's global handler reports libxml2's fragments as warnings;
    // without it they would go to stderr in libxml2's own format
    let (retval, errors) = dom::document::with_validation_errors(vm, || unsafe {
        ffi::xmlXPathEvalExpression(q.as_ptr(), ctx)
    });
    for (_, msg) in &errors.entries {
        let m = String::from_utf8_lossy(msg);
        vm.docref_warning(
            "SimpleXMLElement::xpath",
            m.trim_end_matches('\n').as_bytes(),
        );
    }
    unsafe { dom::ffi::php_dom_shim_xpath_set_namespaces(ctx, std::ptr::null_mut(), 0) };
    if !ns.is_null() {
        unsafe { libc::free(ns as *mut _) };
    }
    if retval.is_null() {
        return Zval::Bool(false);
    }
    let t = unsafe { (*retval).type_ };
    if t != ffi::XPATH_NODESET {
        vm.docref_warning(
            "SimpleXMLElement::xpath",
            format!(
                "XPath expression must return a node set, {} returned",
                xpath_type_name(t)
            )
            .as_bytes(),
        );
        unsafe { ffi::xmlXPathFreeObject(retval) };
        return Zval::Bool(false);
    }
    let set = unsafe { (*retval).nodesetval };
    let count = if set.is_null() {
        0
    } else {
        unsafe { (*set).nodeNr.max(0) as usize }
    };
    if count > 0 && crate::mem::demand_raw(count.max(8).next_power_of_two().saturating_mul(16)) {
        unsafe { ffi::xmlXPathFreeObject(retval) };
        return Zval::Null;
    }
    let mut out = crate::array::ZArray::new();
    if !set.is_null() {
        let n = unsafe { (*set).nodeNr };
        for i in 0..n {
            let np = unsafe { *(*set).nodeTab.add(i as usize) };
            if np.is_null() {
                continue;
            }
            let ty = dom::node_type(np);
            let v = match ty {
                dom::XML_TEXT_NODE => {
                    let parent = dom::node_parent(np);
                    node_as_view(vm, &o, parent, IterType::None, None, None, false)
                }
                dom::XML_ATTRIBUTE_NODE => {
                    let parent = dom::node_parent(np);
                    let name = dom::node_name_bytes(np);
                    let href = dom::node_ns_href(np);
                    node_as_view(
                        vm,
                        &o,
                        parent,
                        IterType::AttrList,
                        Some(&name),
                        href.as_deref(),
                        false,
                    )
                }
                dom::XML_ELEMENT_NODE | dom::XML_PI_NODE | dom::XML_COMMENT_NODE => {
                    node_as_view(vm, &o, np, IterType::None, None, None, false)
                }
                _ => continue,
            };
            out.push(v);
            if crate::mem::overflow_pending() {
                unsafe { ffi::xmlXPathFreeObject(retval) };
                return Zval::Null;
            }
        }
    }
    unsafe { ffi::xmlXPathFreeObject(retval) };
    Zval::arr(out)
}

// ---- children / attributes ------------------------------------------------------------------

/// `SimpleXMLElement::children(?string $namespaceOrPrefix = null, bool $isPrefix = false)`.
fn children(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    let (ns, is_prefix) = opt_ns(a);
    if with(&o, |d| d.iter_type.get()) == Some(IterType::AttrList) {
        return Zval::Null;
    }
    let Some(node) = get_node(vm, &o) else {
        return Zval::Null;
    };
    let node = first_node(vm, &o, node);
    if node.is_null() {
        return Zval::Null;
    }
    node_as_view(
        vm,
        &o,
        node,
        IterType::Child,
        None,
        ns.as_deref(),
        is_prefix,
    )
}

/// `SimpleXMLElement::attributes(?string $namespaceOrPrefix = null, bool $isPrefix = false)`.
fn attributes(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    let (ns, is_prefix) = opt_ns(a);
    let Some(node) = get_node(vm, &o) else {
        return Zval::Null;
    };
    let node = first_node(vm, &o, node);
    if node.is_null() {
        return Zval::Null;
    }
    if with(&o, |d| d.iter_type.get()) == Some(IterType::AttrList) {
        return Zval::Null;
    }
    node_as_view(
        vm,
        &o,
        node,
        IterType::AttrList,
        None,
        ns.as_deref(),
        is_prefix,
    )
}

/// `SimpleXMLElement::getName()`.
fn get_name(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    let Some(node) = get_node(vm, &o) else {
        return Zval::Null;
    };
    let node = first_node(vm, &o, node);
    if node.is_null() {
        return Zval::Str(ZStr::empty());
    }
    bstr(&dom::node_name_bytes(node))
}

// ---- mutation -------------------------------------------------------------------------------

/// `SimpleXMLElement::addChild(qualifiedName, value = null, namespace = null)`.
fn add_child(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    let qname = dom::zstr_bytes(vm, &arg(a, 0));
    if qname.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let value = match arg(a, 1) {
        Zval::Str(s) => Some(s.as_bytes().to_vec()),
        _ => None,
    };
    let nsuri = match arg(a, 2) {
        Zval::Str(s) => Some(s.as_bytes().to_vec()),
        _ => None,
    };
    let Some(node) = get_node(vm, &o) else {
        return Zval::Null;
    };
    if with(&o, |d| d.iter_type.get()) == Some(IterType::AttrList) {
        vm.docref_warning(
            "SimpleXMLElement::addChild",
            b"Cannot add element to attributes",
        );
        return Zval::Null;
    }
    let node = first_node(vm, &o, node);
    if node.is_null() {
        vm.docref_warning(
            "SimpleXMLElement::addChild",
            b"Cannot add child. Parent is not a permanent member of the XML tree",
        );
        return Zval::Null;
    }
    if let Some(dr) = docref_of(&o) {
        dr.bump();
    }
    let (prefix, localname) = split_qname(&qname);
    let cname = cstr(&localname);
    let cval = value.as_deref().map(cstr);
    let newnode = unsafe {
        ffi::xmlNewChild(
            node,
            std::ptr::null_mut(),
            cname.as_ptr(),
            cval.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
        )
    };
    if newnode.is_null() {
        return Zval::Null;
    }
    let mut retprefix = None;
    if let Some(uri) = &nsuri {
        let nsptr = unsafe {
            if uri.is_empty() {
                let n = ffi::xmlNewNs(
                    newnode,
                    std::ptr::null(),
                    prefix.as_deref().map_or(std::ptr::null(), |p| {
                        let c = cstr(p);
                        // leaked only for the duration of the call
                        let raw = c.as_ptr();
                        std::mem::forget(c);
                        raw
                    }),
                );
                dom::ffi::php_dom_shim_node_set_ns(newnode, std::ptr::null_mut());
                n
            } else {
                let chref = cstr(uri);
                let p = prefix.as_deref().map(cstr);
                let mut found = ffi::xmlSearchNsByHref(doc_of(&o), node, chref.as_ptr());
                if found.is_null() {
                    found = ffi::xmlNewNs(
                        newnode,
                        chref.as_ptr(),
                        p.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
                    );
                }
                found
            }
        };
        if !nsptr.is_null() {
            unsafe { dom::ffi::php_dom_shim_node_set_ns(newnode, nsptr) };
        }
    }
    if (prefix.is_some() || nsuri.is_some()) && !dom::node_ns(newnode).is_null() {
        retprefix = dom::node_prefix(newnode);
    }
    node_as_view(
        vm,
        &o,
        newnode,
        IterType::None,
        Some(&localname),
        retprefix.as_deref(),
        true,
    )
}

/// `xmlSplitQName2`: `(prefix, localname)`.
fn split_qname(qname: &[u8]) -> (Option<Vec<u8>>, Vec<u8>) {
    match qname.iter().position(|&c| c == b':') {
        Some(i) => (Some(qname[..i].to_vec()), qname[i + 1..].to_vec()),
        None => (None, qname.to_vec()),
    }
}

/// `SimpleXMLElement::addAttribute(qualifiedName, value, namespace = null)`.
fn add_attribute(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    let qname = dom::zstr_bytes(vm, &arg(a, 0));
    if qname.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let value = dom::zstr_bytes(vm, &arg(a, 1));
    let nsuri = match arg(a, 2) {
        Zval::Str(s) => Some(s.as_bytes().to_vec()),
        _ => None,
    };
    let Some(node) = get_node(vm, &o) else {
        return Zval::Null;
    };
    let mut node = first_node(vm, &o, node);
    if !node.is_null() && dom::node_type(node) != dom::XML_ELEMENT_NODE {
        node = dom::node_parent(node);
    }
    if node.is_null() {
        vm.docref_warning(
            "SimpleXMLElement::addAttribute",
            b"Unable to locate parent Element",
        );
        return Zval::Null;
    }
    let (prefix, localname) = split_qname(&qname);
    if prefix.is_none() && nsuri.as_deref().is_some_and(|u| !u.is_empty()) {
        vm.docref_warning(
            "SimpleXMLElement::addAttribute",
            b"Attribute requires prefix for namespace",
        );
        return Zval::Null;
    }
    let cn = cstr(&localname);
    let cu = nsuri.as_deref().map(cstr);
    let existing = unsafe {
        ffi::xmlHasNsProp(
            node,
            cn.as_ptr(),
            cu.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
        )
    };
    if !existing.is_null() {
        vm.docref_warning(
            "SimpleXMLElement::addAttribute",
            b"Attribute already exists",
        );
        return Zval::Null;
    }
    let nsptr = match &nsuri {
        Some(uri) => {
            let chref = cstr(uri);
            let mut found = unsafe { ffi::xmlSearchNsByHref(doc_of(&o), node, chref.as_ptr()) };
            if found.is_null() {
                let p = prefix.as_deref().map(cstr);
                found = unsafe {
                    ffi::xmlNewNs(
                        node,
                        chref.as_ptr(),
                        p.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
                    )
                };
            }
            found
        }
        None => std::ptr::null_mut(),
    };
    let cv = cstr(&value);
    unsafe { ffi::xmlNewNsProp(node, nsptr, cn.as_ptr(), cv.as_ptr()) };
    Zval::Null
}

// ---- iteration ------------------------------------------------------------------------------

/// `php_sxe_count_elements_helper`.
fn count_helper(vm: &mut Vm, o: &ZObj) -> i64 {
    let mut count = 0i64;
    let mut node = reset_iter_no_clear(vm, o, false);
    while !node.is_null() {
        count += 1;
        node = iter_fetch(o, dom::node_next(node), false);
    }
    count
}

/// `SimpleXMLElement::count()`.
fn count(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    // `php_sxe_count_elements_helper` reaches `php_sxe_reset_iterator_*`,
    // whose `GET_NODE` reports the uninitialised object.
    if !has_node(&o) {
        get_node(vm, &o);
        return Zval::Null;
    }
    Zval::Long(count_helper(vm, &o))
}

/// `SimpleXMLElement::rewind()`.
fn rewind(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    if get_node(vm, &o).is_none() {
        return Zval::Null;
    }
    with(&o, |d| *d.iter_data.borrow_mut() = Zval::Undef);
    reset_iter_no_clear(vm, &o, true);
    Zval::Null
}

/// `SimpleXMLElement::valid()`.
fn valid(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    let defined = with(&o, |d| !matches!(*d.iter_data.borrow(), Zval::Undef)).unwrap_or(false);
    Zval::Bool(defined)
}

/// `SimpleXMLElement::current()`.
fn current(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    let data = with(&o, |d| d.iter_data.borrow().clone()).unwrap_or(Zval::Undef);
    if matches!(data, Zval::Undef) {
        vm.plain_error("Iterator not initialized or already consumed");
        return Zval::Null;
    }
    data.deref()
}

/// `SimpleXMLElement::key()`.
fn key(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    let data = with(&o, |d| d.iter_data.borrow().clone()).unwrap_or(Zval::Undef);
    if matches!(data, Zval::Undef) {
        vm.plain_error("Iterator not initialized or already consumed");
        return Zval::Null;
    }
    let Zval::Obj(cur) = data.deref() else {
        vm.plain_error("Iterator not initialized or already consumed");
        return Zval::Null;
    };
    let node = node_of(&cur);
    if node.is_null() {
        vm.plain_error("Iterator not initialized or already consumed");
        return Zval::Null;
    }
    bstr(&dom::node_name_bytes(node))
}

/// `php_sxe_move_forward_iterator`.
fn move_forward(vm: &mut Vm, o: &ZObj) {
    let mut node = std::ptr::null_mut();
    let data = with(o, |d| d.iter_data.borrow().clone()).unwrap_or(Zval::Undef);
    if let Zval::Obj(cur) = &data {
        node = node_of(cur);
    }
    with(o, |d| *d.iter_data.borrow_mut() = Zval::Undef);
    drop(data);
    if !node.is_null() {
        let found = iter_fetch(o, dom::node_next(node), false);
        set_iter_data(vm, o, found);
    }
}

/// `SimpleXMLElement::next()`.
fn next(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    if get_node(vm, &o).is_none() {
        return Zval::Null;
    }
    move_forward(vm, &o);
    Zval::Null
}

/// `SimpleXMLElement::hasChildren()`.
fn has_children(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    // `hasChildren()` reads the iterator's current child, whose GET_NODE
    // reports an uninitialised view
    if !has_node(&o) {
        get_node(vm, &o);
        return Zval::Null;
    }
    let data = with(&o, |d| d.iter_data.borrow().clone()).unwrap_or(Zval::Undef);
    if matches!(data, Zval::Undef) || with(&o, |d| d.iter_type.get()) == Some(IterType::AttrList) {
        return Zval::Bool(false);
    }
    let Zval::Obj(child) = data.deref() else {
        return Zval::Bool(false);
    };
    let node = node_of(&child);
    let mut node = if node.is_null() {
        std::ptr::null_mut()
    } else {
        dom::node_children(node)
    };
    while !node.is_null() && dom::node_type(node) != dom::XML_ELEMENT_NODE {
        node = dom::node_next(node);
    }
    Zval::Bool(!node.is_null())
}

/// `SimpleXMLElement::getChildren()`.
fn get_children(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_sxe(vm) else {
        return Zval::Null;
    };
    let data = with(&o, |d| d.iter_data.borrow().clone()).unwrap_or(Zval::Undef);
    if matches!(data, Zval::Undef) || with(&o, |d| d.iter_type.get()) == Some(IterType::AttrList) {
        return Zval::Null;
    }
    let _ = vm;
    data.deref()
}

// ---- the iterator a `foreach` drives --------------------------------------------------------

/// `php_sxe_get_iterator`: the object is its own cursor, so foreach hands back
/// the SimpleXMLElement itself (the engine calls its Iterator methods).
pub fn native_iterator(o: &ZObj) -> bool {
    is_sxe(o) && !iterator_overridden(o)
}

fn iterator_overridden(o: &ZObj) -> bool {
    let ce = o.ce();
    ["rewind", "valid", "key", "current", "next"]
        .iter()
        .any(|m| {
            ce.methods
                .get(m.as_bytes())
                .is_some_and(|f| f.is_user() && f.scope == Some(ce.id))
        })
}

/// The `foreach` bodies for an "uninitialised" SimpleXMLElement look at
/// `iter_type`; nothing extra is needed beyond the object.
pub fn iter_noop(_vm: &mut Vm) {}

/// Unused placeholder kept for symmetry with the other native iterators.
pub fn _unused(_c: &Cell<u8>) {}
