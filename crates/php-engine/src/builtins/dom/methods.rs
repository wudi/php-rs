//! Method bodies for the `DOM*` classes.

use crate::args::Arguments as CallArgs;
use std::os::raw::c_int;

use super::document::{self, LoadMode};
use super::document::{ret_obj, valid_name};
use super::node::*;
use super::nodelist::{self, ListKind};
use super::*;
use crate::builtins::{arg, has_arg, this_obj};
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

fn arg_bytes(vm: &mut Vm, a: &CallArgs, i: usize) -> Vec<u8> {
    zstr_bytes(vm, &arg(a, i))
}

fn arg_opt_bytes(vm: &mut Vm, a: &CallArgs, i: usize) -> Option<Vec<u8>> {
    match arg(a, i) {
        Zval::Null => None,
        v => Some(zstr_bytes(vm, &v)),
    }
}

fn arg_long(a: &CallArgs, i: usize) -> i64 {
    match arg(a, i) {
        Zval::Long(l) => l,
        Zval::Null => 0,
        v => crate::vm::ops::to_long(&v),
    }
}

fn this_dom(vm: &mut Vm) -> Option<(ZObj, *mut ffi::xmlNode)> {
    let o = this_obj(vm)?;
    if !is_dom_node(&o) {
        return None;
    }
    let n = node_of(&o)?;
    Some((o, n))
}

/// `DOM_GET_OBJ`'s failure: a method (unlike a property read) reports an
/// Error naming the class, not a DOMException.
fn node_unset_err(vm: &mut Vm, o: &ZObj) {
    vm.throw_error(
        "Error",
        format!("Couldn't fetch {}", o.ce().name.to_string_lossy()),
    );
}

fn this_node_unset_err(vm: &mut Vm) -> Option<(ZObj, *mut ffi::xmlNode)> {
    let o = this_obj(vm)?;
    if !is_dom_node(&o) {
        return None;
    }
    match node_of(&o) {
        Some(n) => Some((o, n)),
        None => {
            node_unset_err(vm, &o);
            None
        }
    }
}

// ---- DOMNode ---------------------------------------------------------------------------------

pub fn m_has_child_nodes(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((_o, n)) = this_node_unset_err(vm) else {
        return Zval::Bool(false);
    };
    Zval::Bool(!node_children(n).is_null())
}

pub fn m_has_attributes(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((_o, n)) = this_node_unset_err(vm) else {
        return Zval::Bool(false);
    };
    Zval::Bool(!unsafe { ffi::php_dom_shim_node_properties(n) }.is_null())
}

pub fn m_get_line_no(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((_o, n)) = this_node_unset_err(vm) else {
        return Zval::Long(0);
    };
    Zval::Long(unsafe { ffi::php_dom_shim_node_line(n) } as i64)
}

pub fn m_get_node_path(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((_o, n)) = this_node_unset_err(vm) else {
        return Zval::Null;
    };
    let p = unsafe { ffi::xmlGetNodePath(n) };
    let bytes = xmlbytes(p);
    if !p.is_null() {
        unsafe { ffi::php_dom_shim_xml_free(p as *mut _) };
    }
    opt_bstr(bytes)
}

pub fn m_clone_node(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Bool(false);
    };
    let deep = crate::vm::ops::truthy(&arg(a, 0));
    let cloned = super::clone_node_value(vm, &o, n, deep);
    // libxml2 drops an attribute's namespace when it cannot prove the
    // declaration stays alive; DOMNode::cloneNode reattaches it (`node.c`).
    if !super::follows_spec(&o)
        && node_type(n) == XML_ATTRIBUTE_NODE
        && let Zval::Obj(c) = &cloned
        && let Some(cn) = super::node_of(c)
    {
        let src = super::node_ns(n);
        if !src.is_null() && super::node_ns(cn).is_null() {
            unsafe { ffi::php_dom_shim_node_set_ns(cn, src) };
        }
    }
    cloned
}

pub fn m_is_same_node(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, _n)) = this_node_unset_err(vm) else {
        return Zval::Bool(false);
    };
    let Zval::Obj(other) = arg(a, 0) else {
        return Zval::Bool(false);
    };
    Zval::Bool(ZObj::ptr_eq(&o, &other))
}

pub fn m_is_equal_node(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Bool(false);
    };
    let Zval::Obj(other) = arg(a, 0) else {
        return Zval::Bool(false);
    };
    let Some(on) = node_of(&other) else {
        return Zval::Bool(false);
    };
    let modern = super::follows_spec(&o);
    Zval::Bool(nodes_equal(vm, n, on, modern))
}

pub fn m_normalize(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Null;
    };
    normalize_node(vm, n, follows_spec(&o));
    if let Some(doc) = docref_of(&o) {
        doc.bump();
    }
    Zval::Null
}

pub fn m_get_root_node(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((o, mut n)) = this_node_unset_err(vm) else {
        return Zval::Null;
    };
    loop {
        let p = node_parent(n);
        if p.is_null() {
            break;
        }
        n = p;
    }
    create_related(vm, n, &o)
}

pub fn m_contains(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Bool(false);
    };
    let Zval::Obj(other) = arg(a, 0) else {
        return Zval::Bool(false);
    };
    if !is_dom_node(&other) {
        return Zval::Bool(false);
    }
    let Some(on) = node_of(&other) else {
        return Zval::Bool(false);
    };
    if doc_of(&o) != doc_of(&other) {
        return Zval::Bool(false);
    }
    let mut cur = if node_type(on) == XML_NAMESPACE_DECL {
        super::node::namespace_parent(&other)
            .and_then(|owner| node_of(&owner))
            .unwrap_or(std::ptr::null_mut())
    } else {
        on
    };
    while !cur.is_null() {
        if cur == n {
            return Zval::Bool(true);
        }
        cur = node_parent(cur);
    }
    Zval::Bool(false)
}

pub fn m_compare_document_position(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Long(0);
    };
    let Zval::Obj(other) = arg(a, 0) else {
        return Zval::Long(0);
    };
    let Some(on) = node_of(&other) else {
        return Zval::Long(0);
    };
    Zval::Long(compare_position(&o, n, &other, on))
}

const POS_DISCONNECTED: i64 = 1;
const POS_PRECEDING: i64 = 2;
const POS_FOLLOWING: i64 = 4;
const POS_CONTAINS: i64 = 8;
const POS_CONTAINED_BY: i64 = 16;
const POS_IMPL_SPECIFIC: i64 = 32;

/// Port of `dom_node_compare_document_position` (ext/dom/node.c).
fn compare_position(
    this_obj: &ZObj,
    this: *mut ffi::xmlNode,
    other_obj: &ZObj,
    other: *mut ffi::xmlNode,
) -> i64 {
    if this == other {
        return 0;
    }
    let mut node1 = other;
    let mut node2 = this;
    let mut attr1 = std::ptr::null_mut::<ffi::xmlNode>();
    let mut attr2 = attr1;
    if node_type(node1) == XML_ATTRIBUTE_NODE {
        attr1 = node1;
        node1 = node_parent(node1);
    }
    if node_type(node2) == XML_ATTRIBUTE_NODE {
        attr2 = node2;
        node2 = node_parent(node2);
        if !attr1.is_null() && !node1.is_null() && node2 == node1 {
            // Two attributes of the same element: their order is the properties list order.
            let mut a = unsafe { ffi::php_dom_shim_node_properties(node2) } as *mut ffi::xmlAttr;
            while !a.is_null() {
                if attr_eq(a, attr1.cast()) {
                    return POS_IMPL_SPECIFIC | POS_PRECEDING;
                }
                if attr_eq(a, attr2.cast()) {
                    return POS_IMPL_SPECIFIC | POS_FOLLOWING;
                }
                a = unsafe { ffi::php_dom_shim_attr_next(a) };
            }
        }
    }
    if !node1.is_null() && !node2.is_null() {
        let mut node2_ancestor = false;
        let mut node1_depth = 0usize;
        let mut node1_root = node1;
        while !node_parent(node1_root).is_null() {
            node1_root = node_parent(node1_root);
            if node1_root == node2 {
                node2_ancestor = true;
            }
            node1_depth += 1;
        }
        let mut node1_ancestor = false;
        let mut node2_depth = 0usize;
        let mut node2_root = node2;
        while !node_parent(node2_root).is_null() {
            node2_root = node_parent(node2_root);
            if node2_root == node1 {
                node1_ancestor = true;
            }
            node2_depth += 1;
        }
        if node1_root == node2_root {
            if (node1_ancestor && attr1.is_null()) || (node1 == node2 && !attr2.is_null()) {
                return POS_CONTAINS | POS_PRECEDING;
            }
            if (node2_ancestor && attr2.is_null()) || (node1 == node2 && !attr1.is_null()) {
                return POS_CONTAINED_BY | POS_FOLLOWING;
            }
            // Attributes precede children in the pre-order traversal.
            if node1_ancestor {
                return POS_PRECEDING;
            }
            if node2_ancestor {
                return POS_FOLLOWING;
            }
            // Move to the same depth, then to common parents, then walk siblings.
            while node1_depth > node2_depth {
                node1 = node_parent(node1);
                node1_depth -= 1;
            }
            while node2_depth > node1_depth {
                node2 = node_parent(node2);
                node2_depth -= 1;
            }
            while node_parent(node1) != node_parent(node2) {
                node1 = node_parent(node1);
                node2 = node_parent(node2);
            }
            loop {
                node1 = node_next(node1);
                if node1 == node2 {
                    return POS_PRECEDING;
                }
                if node1.is_null() {
                    return POS_FOLLOWING;
                }
            }
        }
    }
    let ordering = if node1 == node2 {
        // Both attributes of unattached elements: the wrappers give the consistent order.
        if other_obj.handle() < this_obj.handle() {
            POS_PRECEDING
        } else {
            POS_FOLLOWING
        }
    } else if (node1 as usize) < (node2 as usize) {
        POS_PRECEDING
    } else {
        POS_FOLLOWING
    };
    POS_DISCONNECTED | POS_IMPL_SPECIFIC | ordering
}

fn attr_eq(a: *mut ffi::xmlAttr, b: *mut ffi::xmlAttr) -> bool {
    let (a, b) = (a.cast::<ffi::xmlNode>(), b.cast::<ffi::xmlNode>());
    node_name_bytes(a) == node_name_bytes(b)
        && node_ns_href(a) == node_ns_href(b)
        && node_content_bytes(a) == node_content_bytes(b)
}

pub fn m_is_supported(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let feature = arg_bytes(vm, a, 0);
    let version = arg_bytes(vm, a, 1);
    Zval::Bool(has_feature(&feature, &version))
}

pub fn has_feature(feature: &[u8], version: &[u8]) -> bool {
    if version == b"1.0" || version == b"2.0" || version.is_empty() {
        if feature.eq_ignore_ascii_case(b"XML") {
            return true;
        }
        if feature.eq_ignore_ascii_case(b"Core") && version == b"1.0" {
            return true;
        }
    }
    false
}

pub fn m_lookup_namespace_uri(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Null;
    };
    let prefix = arg_opt_bytes(vm, a, 0);
    if follows_spec(&o) {
        return opt_bstr(modern_namespace_uri(
            n,
            prefix.as_deref().unwrap_or_default(),
        ));
    }
    let docp = doc_of(&o);
    if docp.is_null() {
        return Zval::Null;
    }
    // a Document looks the namespace up on its root element
    let n = if matches!(node_type(n), XML_DOCUMENT_NODE | XML_HTML_DOCUMENT_NODE) {
        unsafe { ffi::xmlDocGetRootElement(n.cast()) }
    } else {
        n
    };
    if n.is_null() {
        return Zval::Null;
    }
    let p = prefix.as_ref().map(|p| cstr(p));
    let ns =
        unsafe { ffi::xmlSearchNs(docp, n, p.as_ref().map_or(std::ptr::null(), |c| c.as_ptr())) };
    if ns.is_null() {
        return Zval::Null;
    }
    opt_bstr(ns_href(ns))
}

fn namespace_context_element(node: ffi::xmlNodePtr) -> ffi::xmlNodePtr {
    let element = match node_type(node) {
        XML_ELEMENT_NODE => node,
        XML_DOCUMENT_NODE | XML_HTML_DOCUMENT_NODE => unsafe {
            ffi::xmlDocGetRootElement(node.cast())
        },
        XML_DOCUMENT_FRAG_NODE
        | XML_DTD_NODE
        | XML_DOCUMENT_TYPE_NODE
        | XML_ENTITY_NODE
        | XML_NOTATION_NODE => return std::ptr::null_mut(),
        _ => node_parent(node),
    };
    if node_type(element) != XML_ELEMENT_NODE {
        return std::ptr::null_mut();
    }
    element
}

/// `dom_locate_a_namespace`: only the element's own namespace and `xmlns`
/// attributes count, never a bare `nsDef`.
fn modern_namespace_uri(node: ffi::xmlNodePtr, prefix: &[u8]) -> Option<Vec<u8>> {
    let mut element = namespace_context_element(node);
    if element.is_null() {
        return None;
    }
    if prefix.eq_ignore_ascii_case(b"xml") {
        return Some(b"http://www.w3.org/XML/1998/namespace".to_vec());
    }
    if prefix.eq_ignore_ascii_case(b"xmlns") {
        return Some(b"http://www.w3.org/2000/xmlns/".to_vec());
    }
    while node_type(element) == XML_ELEMENT_NODE {
        if let Some(uri) = node_ns_href(element)
            && node_prefix(element).as_deref().unwrap_or_default() == prefix
        {
            return Some(uri);
        }
        let mut attr = unsafe { ffi::php_dom_shim_node_properties(element) };
        while !attr.is_null() {
            if node_ns_href(attr).as_deref() == Some(b"http://www.w3.org/2000/xmlns/") {
                let attr_prefix = node_prefix(attr);
                let name = node_name_bytes(attr);
                let matches = if prefix.is_empty() {
                    attr_prefix.is_none() && name == b"xmlns"
                } else {
                    attr_prefix.as_deref() == Some(b"xmlns") && name == prefix
                };
                if matches {
                    let value = nodelist::attr_value(attr.cast()).unwrap_or_default();
                    return (!value.is_empty()).then_some(value);
                }
            }
            attr = node_next(attr);
        }
        let parent = node_parent(element);
        if node_type(parent) != XML_ELEMENT_NODE {
            return None;
        }
        element = parent;
    }
    None
}

pub fn m_lookup_prefix(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Null;
    };
    let href = arg_bytes(vm, a, 0);
    if follows_spec(&o) {
        return opt_bstr(modern_namespace_prefix(n, &href));
    }
    if href.is_empty() {
        return Zval::Null;
    }
    let docp = doc_of(&o);
    if docp.is_null() {
        return Zval::Null;
    }
    let n = if matches!(node_type(n), XML_DOCUMENT_NODE | XML_HTML_DOCUMENT_NODE) {
        unsafe { ffi::xmlDocGetRootElement(n.cast()) }
    } else {
        n
    };
    if n.is_null() {
        return Zval::Null;
    }
    let h = cstr(&href);
    let ns = unsafe { ffi::xmlSearchNsByHref(docp, n, h.as_ptr()) };
    if ns.is_null() {
        return Zval::Null;
    }
    opt_bstr(ns_prefix(ns))
}

fn modern_namespace_prefix(node: ffi::xmlNodePtr, href: &[u8]) -> Option<Vec<u8>> {
    if href.is_empty() {
        return None;
    }
    let mut element = namespace_context_element(node);
    while node_type(element) == XML_ELEMENT_NODE {
        if node_ns_href(element).as_deref() == Some(href)
            && let Some(prefix) = node_prefix(element)
        {
            return Some(prefix);
        }
        let mut attr = unsafe { ffi::php_dom_shim_node_properties(element) };
        while !attr.is_null() {
            if node_prefix(attr).as_deref() == Some(b"xmlns")
                && node::node_content_bytes(node_children(attr)) == href
            {
                return Some(node_name_bytes(attr));
            }
            attr = node_next(attr);
        }
        element = node_parent(element);
    }
    None
}

pub fn m_is_default_namespace(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Bool(false);
    };
    let ns = arg_opt_bytes(vm, a, 0);
    if follows_spec(&o) {
        return Zval::Bool(modern_namespace_uri(n, b"") == ns.filter(|uri| !uri.is_empty()));
    }
    let Some(ns) = ns.filter(|ns| !ns.is_empty()) else {
        return Zval::Bool(false);
    };
    let docp = doc_of(&o);
    if docp.is_null() {
        return Zval::Bool(false);
    }
    let n = if matches!(node_type(n), XML_DOCUMENT_NODE | XML_HTML_DOCUMENT_NODE) {
        unsafe { ffi::xmlDocGetRootElement(n.cast()) }
    } else {
        n
    };
    if n.is_null() {
        return Zval::Bool(false);
    }
    let ns_ptr = unsafe { ffi::xmlSearchNs(docp, n, std::ptr::null()) };
    if ns_ptr.is_null() {
        return Zval::Bool(false);
    }
    Zval::Bool(ns_href(ns_ptr).as_deref() == Some(ns.as_slice()))
}

pub fn m_sleep(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    if let Some(o) = this_obj(vm) {
        vm.throw_error("Exception", format!(
            "Serialization of '{}' is not allowed, unless serialization methods are implemented in a subclass",
            o.class_name().c_str()
        ));
    }
    Zval::Null
}

pub fn m_wakeup(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    if let Some(o) = this_obj(vm) {
        vm.throw_error("Exception", format!(
            "Unserialization of '{}' is not allowed, unless unserialization methods are implemented in a subclass",
            o.class_name().c_str()
        ));
    }
    Zval::Null
}

// ---- tree editing ----------------------------------------------------------------------------

/// `dom_hierarchy`: a node cannot be inserted into its own subtree, and a
/// document is never a child. Only same-document pairs are checked.
fn dom_hierarchy(parent: *mut ffi::xmlNode, child: *mut ffi::xmlNode) -> bool {
    if parent.is_null()
        || child.is_null()
        || unsafe { ffi::php_dom_shim_node_doc(child) }
            != unsafe { ffi::php_dom_shim_node_doc(parent) }
    {
        return true;
    }
    if node_type(child) == XML_DOCUMENT_NODE {
        return false;
    }
    let mut cur = parent;
    while !cur.is_null() {
        if cur == child {
            return false;
        }
        cur = node_parent(cur);
    }
    true
}

fn has_child_of_type(parent: *mut ffi::xmlNode, t: c_int) -> bool {
    let mut c = node_children(parent);
    while !c.is_null() {
        if node_type(c) == t {
            return true;
        }
        c = node_next(c);
    }
    false
}

fn has_sibling_after(node: *mut ffi::xmlNode, t: c_int) -> bool {
    let mut c = node_next(node);
    while !c.is_null() {
        if node_type(c) == t {
            return true;
        }
        c = node_next(c);
    }
    false
}

fn has_sibling_before(node: *mut ffi::xmlNode, t: c_int) -> bool {
    let mut c = node_prev(node);
    while !c.is_null() {
        if node_type(c) == t {
            return true;
        }
        c = node_prev(c);
    }
    false
}

/// `dom_fragment_common_hierarchy_check_part`: a fragment destined for a
/// document may hold at most one element and no text.
fn fragment_part_ok(vm: &mut Vm, o: &ZObj, frag: *mut ffi::xmlNode, replacing: bool) -> bool {
    let mut seen_element = false;
    let mut c = node_children(frag);
    while !c.is_null() {
        match node_type(c) {
            XML_ELEMENT_NODE => {
                if seen_element {
                    throw_err_msg(
                        vm,
                        o,
                        DomErr::HierarchyRequest,
                        "Cannot have more than one element child in a document",
                    );
                    return false;
                }
                seen_element = true;
            }
            XML_TEXT_NODE | XML_CDATA_SECTION_NODE => {
                throw_err_msg(
                    vm,
                    o,
                    DomErr::HierarchyRequest,
                    "Cannot insert text as a child of a document",
                );
                return false;
            }
            _ => {}
        }
        c = node_next(c);
    }
    let _ = replacing;
    true
}

/// `dom_is_pre_insert_valid_without_step_1` (ext/dom/parentnode/tree.c).
fn pre_insert_valid(
    vm: &mut Vm,
    o: &ZObj,
    parent: *mut ffi::xmlNode,
    node: *mut ffi::xmlNode,
    child: *mut ffi::xmlNode,
) -> bool {
    pre_insert_valid_ex(vm, o, parent, node, child, true)
}

fn pre_insert_valid_ex(
    vm: &mut Vm,
    o: &ZObj,
    parent: *mut ffi::xmlNode,
    node: *mut ffi::xmlNode,
    child: *mut ffi::xmlNode,
    check_doc: bool,
) -> bool {
    let pt = node_type(parent);
    if !matches!(
        pt,
        XML_DOCUMENT_NODE | XML_HTML_DOCUMENT_NODE | XML_ELEMENT_NODE | XML_DOCUMENT_FRAG_NODE
    ) {
        throw_err(vm, o, DomErr::HierarchyRequest);
        return false;
    }
    let parent_is_document = pt == XML_DOCUMENT_NODE || pt == XML_HTML_DOCUMENT_NODE;
    let docnode = if parent_is_document {
        parent as *mut ffi::xmlDoc
    } else {
        unsafe { ffi::php_dom_shim_node_doc(parent) }
    };
    if check_doc && unsafe { ffi::php_dom_shim_node_doc(node) } != docnode {
        throw_err(vm, o, DomErr::WrongDocument);
        return false;
    }
    if !child.is_null() && node_parent(child) != parent {
        throw_err(vm, o, DomErr::NotFound);
        return false;
    }
    let nt = node_type(node);
    let modern = follows_spec(o);
    if !dom_hierarchy(parent, node)
        || nt == XML_ATTRIBUTE_NODE
        || (modern
            && matches!(
                nt,
                XML_ENTITY_REF_NODE | XML_ENTITY_NODE | XML_NOTATION_NODE
            ))
        || (modern && (nt == XML_DOCUMENT_NODE || nt == XML_HTML_DOCUMENT_NODE))
        || (modern && nt >= XML_ELEMENT_DECL)
    {
        throw_err(vm, o, DomErr::HierarchyRequest);
        return false;
    }
    if !modern {
        return true;
    }
    if parent_is_document && (nt == XML_TEXT_NODE || nt == XML_CDATA_SECTION_NODE) {
        throw_err_msg(
            vm,
            o,
            DomErr::HierarchyRequest,
            "Cannot insert text as a child of a document",
        );
        return false;
    }
    if !parent_is_document && nt == XML_DTD_NODE {
        throw_err_msg(
            vm,
            o,
            DomErr::HierarchyRequest,
            "Cannot insert a document type into anything other than a document",
        );
        return false;
    }
    if !parent_is_document {
        return true;
    }
    match nt {
        XML_DOCUMENT_FRAG_NODE => {
            if !fragment_part_ok(vm, o, node, false) {
                return false;
            }
            let mut seen_element = false;
            let mut c = node_children(node);
            while !c.is_null() {
                if node_type(c) == XML_ELEMENT_NODE {
                    seen_element = true;
                    break;
                }
                c = node_next(c);
            }
            if seen_element {
                if has_child_of_type(parent, XML_ELEMENT_NODE) {
                    throw_err_msg(
                        vm,
                        o,
                        DomErr::HierarchyRequest,
                        "Cannot have more than one element child in a document",
                    );
                    return false;
                }
                if !child.is_null()
                    && (node_type(child) == XML_DTD_NODE || has_sibling_after(child, XML_DTD_NODE))
                {
                    throw_err_msg(
                        vm,
                        o,
                        DomErr::HierarchyRequest,
                        "Document types must be the first child in a document",
                    );
                    return false;
                }
            }
        }
        XML_ELEMENT_NODE => {
            if has_child_of_type(parent, XML_ELEMENT_NODE) {
                throw_err_msg(
                    vm,
                    o,
                    DomErr::HierarchyRequest,
                    "Cannot have more than one element child in a document",
                );
                return false;
            }
            if !child.is_null()
                && (node_type(child) == XML_DTD_NODE || has_sibling_after(child, XML_DTD_NODE))
            {
                throw_err_msg(
                    vm,
                    o,
                    DomErr::HierarchyRequest,
                    "Document types must be the first child in a document",
                );
                return false;
            }
        }
        XML_DTD_NODE => {
            if has_child_of_type(parent, XML_DTD_NODE) {
                throw_err_msg(
                    vm,
                    o,
                    DomErr::HierarchyRequest,
                    "Cannot have more than one document type",
                );
                return false;
            }
            if (!child.is_null() && has_sibling_before(child, XML_ELEMENT_NODE))
                || (child.is_null() && has_child_of_type(parent, XML_ELEMENT_NODE))
            {
                throw_err_msg(
                    vm,
                    o,
                    DomErr::HierarchyRequest,
                    "Document types must be the first child in a document",
                );
                return false;
            }
        }
        _ => {}
    }
    true
}

/// `dom_replace_node_validity_checks` (ext/dom/node.c): the replace variant of
/// the pre-insertion checks, which differs in the document-children rules.
fn replace_valid(
    vm: &mut Vm,
    o: &ZObj,
    parent: *mut ffi::xmlNode,
    node: *mut ffi::xmlNode,
    child: *mut ffi::xmlNode,
) -> bool {
    if !matches!(
        node_type(parent),
        XML_DOCUMENT_NODE | XML_HTML_DOCUMENT_NODE | XML_ELEMENT_NODE | XML_DOCUMENT_FRAG_NODE
    ) {
        throw_err(vm, o, DomErr::HierarchyRequest);
        return false;
    }
    if !dom_hierarchy(parent, node) {
        throw_err(vm, o, DomErr::HierarchyRequest);
        return false;
    }
    if node_parent(child) != parent {
        throw_err(vm, o, DomErr::NotFound);
        return false;
    }
    let nt = node_type(node);
    if !matches!(
        nt,
        XML_DOCUMENT_FRAG_NODE
            | XML_DTD_NODE
            | XML_ELEMENT_NODE
            | XML_TEXT_NODE
            | XML_CDATA_SECTION_NODE
            | XML_COMMENT_NODE
            | XML_PI_NODE
    ) {
        throw_err(vm, o, DomErr::HierarchyRequest);
        return false;
    }
    let parent_is_document = matches!(
        node_type(parent),
        XML_DOCUMENT_NODE | XML_HTML_DOCUMENT_NODE
    );
    if parent_is_document && matches!(nt, XML_TEXT_NODE | XML_CDATA_SECTION_NODE) {
        throw_err_msg(
            vm,
            o,
            DomErr::HierarchyRequest,
            "Cannot insert text as a child of a document",
        );
        return false;
    }
    if !parent_is_document && nt == XML_DTD_NODE {
        throw_err_msg(
            vm,
            o,
            DomErr::HierarchyRequest,
            "Cannot insert a document type into anything other than a document",
        );
        return false;
    }
    if !parent_is_document {
        return true;
    }
    match nt {
        XML_DOCUMENT_FRAG_NODE => {
            let mut seen_element = false;
            let mut c = node_children(node);
            while !c.is_null() {
                match node_type(c) {
                    XML_ELEMENT_NODE => {
                        if seen_element {
                            throw_err_msg(
                                vm,
                                o,
                                DomErr::HierarchyRequest,
                                "Cannot have more than one element child in a document",
                            );
                            return false;
                        }
                        seen_element = true;
                    }
                    XML_TEXT_NODE | XML_CDATA_SECTION_NODE => {
                        throw_err_msg(
                            vm,
                            o,
                            DomErr::HierarchyRequest,
                            "Cannot insert text as a child of a document",
                        );
                        return false;
                    }
                    _ => {}
                }
                c = node_next(c);
            }
            if seen_element {
                let mut iter = node_children(parent);
                while !iter.is_null() {
                    if node_type(iter) == XML_ELEMENT_NODE && iter != child {
                        throw_err_msg(
                            vm,
                            o,
                            DomErr::HierarchyRequest,
                            "Cannot have more than one element child in a document",
                        );
                        return false;
                    }
                    iter = node_next(iter);
                }
                if has_sibling_after(child, XML_DTD_NODE) {
                    throw_err_msg(
                        vm,
                        o,
                        DomErr::HierarchyRequest,
                        "Document types must be the first child in a document",
                    );
                    return false;
                }
            }
        }
        XML_ELEMENT_NODE => {
            let root = unsafe { ffi::xmlDocGetRootElement(parent as *mut ffi::xmlDoc) };
            if root != child {
                throw_err_msg(
                    vm,
                    o,
                    DomErr::HierarchyRequest,
                    "Cannot have more than one element child in a document",
                );
                return false;
            }
            if has_sibling_after(child, XML_DTD_NODE) {
                throw_err_msg(
                    vm,
                    o,
                    DomErr::HierarchyRequest,
                    "Document types must be the first child in a document",
                );
                return false;
            }
        }
        XML_DTD_NODE => {
            let subset = unsafe { ffi::php_dom_shim_doc_int_subset(parent as *mut ffi::xmlDoc) }
                as *mut ffi::xmlNode;
            if subset != child || has_sibling_before(child, XML_ELEMENT_NODE) {
                throw_err_msg(
                    vm,
                    o,
                    DomErr::HierarchyRequest,
                    "Document types must be the first child in a document",
                );
                return false;
            }
        }
        _ => {}
    }
    true
}

/// `dom_node_check_legacy_insertion_validity`: the checks the legacy
/// `appendChild`/`insertBefore` make before touching the tree. An empty
/// fragment is a warning there, not an exception.
fn legacy_insert_valid(
    vm: &mut Vm,
    o: &ZObj,
    parent: *mut ffi::xmlNode,
    child: *mut ffi::xmlNode,
    warn_empty_fragment: bool,
) -> bool {
    let ct = node_type(child);
    let pt = node_type(parent);
    let cp = node_parent(child);
    if is_read_only(parent) || (!cp.is_null() && is_read_only(cp)) {
        throw_err(vm, o, DomErr::NoModificationAllowed);
        return false;
    }
    if !dom_hierarchy(parent, child) {
        throw_err(vm, o, DomErr::HierarchyRequest);
        return false;
    }
    let child_doc = unsafe { ffi::php_dom_shim_node_doc(child) };
    let parent_doc = doc_of(o);
    if !child_doc.is_null() && !parent_doc.is_null() && child_doc != parent_doc {
        throw_err(vm, o, DomErr::WrongDocument);
        return false;
    }
    if warn_empty_fragment && ct == XML_DOCUMENT_FRAG_NODE && node_children(child).is_null() {
        let fname = vm.current_function_name();
        vm.docref_warning(&fname, b"Document Fragment is empty");
        return false;
    }
    if pt == XML_ATTRIBUTE_NODE && ct != XML_TEXT_NODE && ct != XML_ENTITY_REF_NODE {
        throw_err(vm, o, DomErr::HierarchyRequest);
        return false;
    }
    if ct == XML_ATTRIBUTE_NODE && pt != XML_ELEMENT_NODE {
        throw_err(vm, o, DomErr::HierarchyRequest);
        return false;
    }
    if ct == XML_DOCUMENT_NODE || ct == XML_HTML_DOCUMENT_NODE {
        throw_err(vm, o, DomErr::HierarchyRequest);
        return false;
    }
    true
}

/// Insertion validity for `appendChild`/`insertBefore`/`replaceChild`: the
/// modern classes follow the spec's pre-insert algorithm.
fn insert_valid(
    vm: &mut Vm,
    o: &ZObj,
    parent: *mut ffi::xmlNode,
    node: *mut ffi::xmlNode,
    child: *mut ffi::xmlNode,
    warn_empty_fragment: bool,
) -> bool {
    if follows_spec(o) {
        pre_insert_valid(vm, o, parent, node, child)
    } else {
        legacy_insert_valid(vm, o, parent, node, warn_empty_fragment)
    }
}

/// `php_dom_pre_insert`: splice `node` into `parent` before `ref` (NULL =
/// append) without libxml2's adjacent-text merging; adopting `node` into the
/// parent's document first when it has none.
fn pre_insert(
    o: &ZObj,
    parent: *mut ffi::xmlNode,
    node: *mut ffi::xmlNode,
    ref_: *mut ffi::xmlNode,
) -> *mut ffi::xmlNode {
    let dp = doc_of(o);
    if unsafe { ffi::php_dom_shim_node_doc(node) }.is_null() && !dp.is_null() {
        unsafe { ffi::xmlSetTreeDoc(node, dp) };
        if let Some(d) = docref_of(o) {
            adopt_docref(node, &d);
        }
    }
    splice_node(o, parent, node, ref_)
}

fn splice_node(
    owner: &ZObj,
    parent: *mut ffi::xmlNode,
    node: *mut ffi::xmlNode,
    before: *mut ffi::xmlNode,
) -> *mut ffi::xmlNode {
    unsafe { ffi::php_dom_shim_pre_insert(parent, node, before, i32::from(follows_spec(owner))) }
}

pub fn m_append_child(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Bool(false);
    };
    let Zval::Obj(child_obj) = arg(a, 0) else {
        return Zval::Bool(false);
    };
    let Some(child) = node_of(&child_obj) else {
        return Zval::Bool(false);
    };
    // the modern path's pre-insert algorithm rejects an invalid parent itself
    if !follows_spec(&o) && !children_valid(n) {
        return Zval::Bool(false);
    }
    if !insert_valid(vm, &o, n, child, std::ptr::null_mut(), true) {
        return Zval::Bool(false);
    }
    if node_type(child) == XML_ATTRIBUTE_NODE {
        // `xmlAddChild` on an attribute replaces a same-named one and links
        // it into the element's property list instead of the child list
        let res = unsafe { ffi::xmlAddChild(n, child) };
        if res.is_null() {
            throw_err(vm, &o, DomErr::InvalidState);
            return Zval::Bool(false);
        }
        if !follows_spec(&o) {
            unsafe { ffi::php_dom_shim_reconcile_attribute_ns_after_insertion(res.cast()) };
        }
        if let Some(d) = docref_of(&o) {
            d.bump();
        }
        return Zval::Obj(child_obj);
    }
    if !follows_spec(&o) && node_type(child) == XML_DTD_NODE {
        // `dom_node_append_child_legacy` only allows one document type; the
        // unlink that precedes the check already clears the node's own subset
        let docp = doc_of(&o);
        let subset = if docp.is_null() {
            std::ptr::null_mut()
        } else {
            unsafe { ffi::php_dom_shim_doc_int_subset(docp) }
        };
        if !subset.is_null() && subset.cast::<ffi::xmlNode>() != child {
            throw_err_msg(
                vm,
                &o,
                DomErr::HierarchyRequest,
                "A document may only contain one document type",
            );
            return Zval::Bool(false);
        }
    }
    let inserted = pre_insert(&o, n, child, std::ptr::null_mut());
    if !follows_spec(&o) && node_type(child) == XML_DTD_NODE {
        let docp = doc_of(&o);
        if !docp.is_null() && !inserted.is_null() {
            unsafe { ffi::php_dom_shim_doc_set_int_subset(docp, inserted.cast()) };
        }
    }
    let d = docref_of(&o);
    if let Some(d) = &d {
        d.bump();
    }
    // legacy `DOM_RET_OBJ(new_child)`: a fragment hands back the node it moved
    match d {
        Some(d) if !follows_spec(&o) && node_type(child) == XML_DOCUMENT_FRAG_NODE => {
            create_object_in(vm, inserted, d)
        }
        _ => Zval::Obj(child_obj),
    }
}

pub fn m_insert_before(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Bool(false);
    };
    let Zval::Obj(child_obj) = arg(a, 0) else {
        return Zval::Bool(false);
    };
    let Some(child) = node_of(&child_obj) else {
        return Zval::Bool(false);
    };
    let mut refnode = match arg(a, 1) {
        Zval::Null => std::ptr::null_mut(),
        Zval::Obj(r) => match node_of(&r) {
            Some(p) => p,
            None => return Zval::Bool(false),
        },
        _ => std::ptr::null_mut(),
    };
    if !follows_spec(&o) && !children_valid(n) {
        return Zval::Bool(false);
    }
    if !insert_valid(vm, &o, n, child, refnode, true) {
        return Zval::Bool(false);
    }
    if !refnode.is_null() {
        if node_parent(refnode) != n {
            throw_err(vm, &o, DomErr::NotFound);
            return Zval::Bool(false);
        }
        if refnode == child {
            refnode = node_next(child);
        }
    }
    if !follows_spec(&o) && node_type(child) == XML_ATTRIBUTE_NODE {
        // `dom_node_insert_before_legacy`: an attribute belongs to the
        // element's property list, which the child-list splice never touches
        let dp = doc_of(&o);
        if unsafe { ffi::php_dom_shim_node_doc(child) }.is_null() && !dp.is_null() {
            unsafe { ffi::xmlSetTreeDoc(child, dp) };
            if let Some(d) = docref_of(&o) {
                adopt_docref(child, &d);
            }
        }
        unsafe { ffi::xmlUnlinkNode(child) };
        let target = if refnode.is_null() {
            n
        } else {
            node_parent(refnode)
        };
        let existing =
            unsafe { ffi::php_dom_shim_find_existing_attr(target, child, 1) } as *mut ffi::xmlNode;
        if !existing.is_null() && node_type(existing) != XML_ATTRIBUTE_DECL {
            unsafe { ffi::xmlUnlinkNode(existing) };
            invalidate_node_wrapper(existing);
        }
        let inserted = if refnode.is_null() {
            unsafe { ffi::xmlAddChild(n, child) }
        } else {
            unsafe { ffi::xmlAddPrevSibling(refnode, child) }
        };
        if inserted.is_null() {
            vm.throw_error(
                "Error",
                "Cannot add newnode as the previous sibling of refnode",
            );
            return Zval::Bool(false);
        }
        if let Some(d) = docref_of(&o) {
            d.bump();
        }
        return Zval::Obj(child_obj);
    }
    let inserted = pre_insert(&o, n, child, refnode);
    let d = docref_of(&o);
    if let Some(d) = &d {
        d.bump();
    }
    match d {
        Some(d) if !follows_spec(&o) && node_type(child) == XML_DOCUMENT_FRAG_NODE => {
            create_object_in(vm, inserted, d)
        }
        _ => Zval::Obj(child_obj),
    }
}

pub fn m_remove_child(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Bool(false);
    };
    let Zval::Obj(child_obj) = arg(a, 0) else {
        return Zval::Bool(false);
    };
    let Some(child) = node_of(&child_obj) else {
        return Zval::Bool(false);
    };
    if node_parent(child) != n {
        throw_err(vm, &o, DomErr::NotFound);
        return Zval::Bool(false);
    }
    unsafe { ffi::xmlUnlinkNode(child) };
    if let Some(d) = docref_of(&o) {
        d.bump();
    }
    Zval::Obj(child_obj)
}

pub fn m_replace_child(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Bool(false);
    };
    let Zval::Obj(new_obj) = arg(a, 0) else {
        return Zval::Bool(false);
    };
    let Zval::Obj(old_obj) = arg(a, 1) else {
        return Zval::Bool(false);
    };
    let (Some(new), Some(old)) = (node_of(&new_obj), node_of(&old_obj)) else {
        return Zval::Bool(false);
    };
    let modern = follows_spec(&o);
    if !modern && (!children_valid(n) || node_children(n).is_null()) {
        return Zval::Bool(false);
    }
    let dp = doc_of(&o);
    let nd = unsafe { ffi::php_dom_shim_node_doc(new) };
    if !nd.is_null() && !dp.is_null() && nd != dp {
        throw_err(vm, &o, DomErr::WrongDocument);
        return Zval::Bool(false);
    }
    let nt = node_type(new);
    let ot = node_type(old);
    // the modern path's pre-insert algorithm checks the parent and `old` itself
    if !modern && node_parent(old) != n {
        throw_err(vm, &o, DomErr::NotFound);
        return Zval::Bool(false);
    }
    let valid = if modern {
        replace_valid(vm, &o, n, new, old)
    } else {
        legacy_insert_valid(vm, &o, n, new, false)
    };
    if !valid {
        return Zval::Bool(false);
    }
    if (ot == XML_ATTRIBUTE_NODE) != (nt == XML_ATTRIBUTE_NODE) {
        throw_err(vm, &o, DomErr::HierarchyRequest);
        return Zval::Bool(false);
    }
    if unsafe { ffi::php_dom_shim_node_doc(new) }.is_null() && !dp.is_null() {
        unsafe { ffi::xmlSetTreeDoc(new, dp) };
        if let Some(d) = docref_of(&o) {
            adopt_docref(new, &d);
        }
    }
    if nt == XML_DOCUMENT_FRAG_NODE {
        let next = node_next(old);
        unsafe { ffi::xmlUnlinkNode(old) };
        splice_node(&o, n, new, next);
    } else if old != new {
        let replaced_doctype = !dp.is_null()
            && unsafe { ffi::php_dom_shim_doc_int_subset(dp) }.cast::<ffi::xmlNode>() == old;
        unsafe { ffi::xmlReplaceNode(old, new) };
        if nt == XML_DTD_NODE {
            if !dp.is_null()
                && (replaced_doctype
                    || (n == dp.cast::<ffi::xmlNode>()
                        && unsafe { ffi::php_dom_shim_doc_int_subset(dp) }.is_null()))
            {
                unsafe { ffi::php_dom_shim_doc_set_int_subset(dp, new.cast()) };
            }
        } else if replaced_doctype {
            unsafe { ffi::php_dom_shim_doc_set_int_subset(dp, std::ptr::null_mut()) };
        }
        if !dp.is_null() && !follows_spec(&o) {
            unsafe { ffi::php_dom_shim_reconcile_ns(dp, new) };
        }
    }
    if let Some(d) = docref_of(&o) {
        d.bump();
    }
    Zval::Obj(old_obj)
}

// ---- equality / clone ------------------------------------------------------------------------

fn nodes_equal(vm: &mut Vm, a: *mut ffi::xmlNode, b: *mut ffi::xmlNode, modern: bool) -> bool {
    if vm.stack_overflowed() {
        // `php_dom_node_is_equal_node` uses its own wording here
        vm.plain_error("Maximum call stack size reached.");
        return false;
    }
    if node_type(a) != node_type(b) {
        return false;
    }
    match node_type(a) {
        XML_DTD_NODE => unsafe {
            return node_name_bytes(a) == node_name_bytes(b)
                && xmlbytes(ffi::php_dom_shim_dtd_external_id(a.cast()))
                    == xmlbytes(ffi::php_dom_shim_dtd_external_id(b.cast()))
                && xmlbytes(ffi::php_dom_shim_dtd_system_id(a.cast()))
                    == xmlbytes(ffi::php_dom_shim_dtd_system_id(b.cast()));
        },
        XML_ELEMENT_NODE => {
            if qualified_name(a, false) != qualified_name(b, false) {
                return false;
            }
            if node_ns_href(a) != node_ns_href(b) {
                return false;
            }
            if !attrs_equal(a, b) {
                return false;
            }
            // The living spec drops the namespace declarations from the
            // comparison; legacy DOM compares them in any order.
            if !modern && !ns_defs_equal(a, b) {
                return false;
            }
        }
        XML_ATTRIBUTE_NODE => {
            if node_name_bytes(a) != node_name_bytes(b) || node_ns_href(a) != node_ns_href(b) {
                return false;
            }
        }
        XML_ENTITY_REF_NODE => {
            return node_name_bytes(a) == node_name_bytes(b);
        }
        XML_ENTITY_DECL | XML_ENTITY_NODE | XML_NOTATION_NODE => unsafe {
            let (ea, eb) = (a.cast::<ffi::xmlEntity>(), b.cast::<ffi::xmlEntity>());
            let content = |n: *mut ffi::xmlNode| {
                let p = ffi::xmlNodeGetContent(n);
                let bytes = xmlbytes(p);
                if !p.is_null() {
                    ffi::php_dom_shim_xml_free(p.cast());
                }
                bytes
            };
            return ffi::php_dom_shim_entity_etype(ea) == ffi::php_dom_shim_entity_etype(eb)
                && xmlbytes(ffi::php_dom_shim_entity_name(ea))
                    == xmlbytes(ffi::php_dom_shim_entity_name(eb))
                && xmlbytes(ffi::php_dom_shim_entity_external_id(ea))
                    == xmlbytes(ffi::php_dom_shim_entity_external_id(eb))
                && xmlbytes(ffi::php_dom_shim_entity_system_id(ea))
                    == xmlbytes(ffi::php_dom_shim_entity_system_id(eb))
                && content(a) == content(b);
        },
        XML_PI_NODE if node_name_bytes(a) != node_name_bytes(b) => {
            return false;
        }
        _ => {}
    }
    if node_content_bytes(a) != node_content_bytes(b) {
        return false;
    }
    let mut c1 = node_children(a);
    let mut c2 = node_children(b);
    loop {
        let n1 = c1.is_null();
        let n2 = c2.is_null();
        if n1 && n2 {
            return true;
        }
        if n1 || n2 {
            return false;
        }
        if !nodes_equal(vm, c1, c2, modern) {
            return false;
        }
        c1 = node_next(c1);
        c2 = node_next(c2);
    }
}

fn ns_defs_equal(a: *mut ffi::xmlNode, b: *mut ffi::xmlNode) -> bool {
    let mut list_a = Vec::new();
    let mut ns = unsafe { ffi::php_dom_shim_node_ns_def(a) };
    while !ns.is_null() {
        list_a.push((ns_prefix(ns), ns_href(ns)));
        ns = unsafe { ffi::php_dom_shim_ns_next(ns) };
    }
    let mut list_b = Vec::new();
    let mut ns = unsafe { ffi::php_dom_shim_node_ns_def(b) };
    while !ns.is_null() {
        list_b.push((ns_prefix(ns), ns_href(ns)));
        ns = unsafe { ffi::php_dom_shim_ns_next(ns) };
    }
    list_a.len() == list_b.len() && list_a.iter().all(|entry| list_b.contains(entry))
}

fn attr_list(n: *mut ffi::xmlNode) -> Vec<*mut ffi::xmlAttr> {
    let mut out = Vec::new();
    let mut a = unsafe { ffi::php_dom_shim_node_properties(n) } as *mut ffi::xmlAttr;
    while !a.is_null() {
        out.push(a);
        a = unsafe { ffi::php_dom_shim_attr_next(a) };
    }
    out
}

fn attrs_equal(a: *mut ffi::xmlNode, b: *mut ffi::xmlNode) -> bool {
    let la = attr_list(a);
    let lb = attr_list(b);
    if la.len() != lb.len() {
        return false;
    }
    for x in &la {
        let name = unsafe { xmlbytes(ffi::php_dom_shim_attr_name(*x)) }.unwrap_or_default();
        let ns = ns_href(unsafe { ffi::php_dom_shim_attr_ns(*x) });
        if !lb.iter().any(|y| {
            let yn = unsafe { xmlbytes(ffi::php_dom_shim_attr_name(*y)) }.unwrap_or_default();
            let yns = ns_href(unsafe { ffi::php_dom_shim_attr_ns(*y) });
            // `php_dom_is_equal_attr` also compares the attribute value
            name == yn && ns == yns && nodelist::attr_value(*x) == nodelist::attr_value(*y)
        }) {
            return false;
        }
    }
    true
}

fn unlink_normalized_text(node: *mut ffi::xmlNode) {
    let has_wrapper = cached_object(node).is_some();
    unsafe {
        ffi::xmlUnlinkNode(node);
        if !has_wrapper {
            ffi::xmlFreeNode(node);
        }
    }
}

fn normalize_node(vm: &mut Vm, base: *mut ffi::xmlNode, modern: bool) {
    if vm.stack_overflowed() {
        vm.plain_error("Maximum call stack size reached. Infinite recursion?");
        return;
    }
    let mut cur = node_children(base);
    while !cur.is_null() && vm.exception.is_none() {
        match node_type(cur) {
            XML_TEXT_NODE => {
                if !modern || !node_content_bytes(cur).is_empty() {
                    let mut adjacent = node_next(cur);
                    while !adjacent.is_null() && node_type(adjacent) == XML_TEXT_NODE {
                        let next = node_next(adjacent);
                        let content = unsafe { ffi::php_dom_shim_node_content(adjacent) };
                        if !content.is_null() {
                            unsafe { ffi::xmlNodeAddContent(cur, content) };
                        }
                        unlink_normalized_text(adjacent);
                        adjacent = next;
                    }
                }
                let next = node_next(cur);
                if node_content_bytes(cur).is_empty() {
                    unlink_normalized_text(cur);
                }
                cur = next;
                continue;
            }
            XML_ELEMENT_NODE => {
                normalize_node(vm, cur, modern);
                if !modern {
                    let mut attr = unsafe { ffi::php_dom_shim_node_properties(cur) };
                    while !attr.is_null() && vm.exception.is_none() {
                        normalize_node(vm, attr, false);
                        attr = node_next(attr);
                    }
                }
            }
            _ => {}
        }
        cur = node_next(cur);
    }
}

// ---- C14N ------------------------------------------------------------------------------------

fn c14n_query(
    vm: &mut Vm,
    doc: *mut ffi::xmlDoc,
    node: *mut ffi::xmlNode,
    options: &crate::array::ZArray,
    argno: usize,
) -> Option<ffi::xmlXPathObjectPtr> {
    let query = match options.query_str(b"query", Zval::deref) {
        Some(Zval::Str(query)) => cstr(query.as_bytes()),
        Some(value) => {
            vm.arg_type_error(
                argno,
                &format!(
                    "\"query\" option must be a string, {} given",
                    value.value_name()
                ),
            );
            return None;
        }
        None => {
            vm.arg_value_error(argno, "must have a \"query\" key");
            return None;
        }
    };
    let ctx = unsafe { ffi::xmlXPathNewContext(doc) };
    if ctx.is_null() {
        return None;
    }
    unsafe { (*ctx).node = node };
    if let Some(Zval::Arr(namespaces)) = options.query_str(b"namespaces", Zval::deref) {
        for (key, value) in namespaces.iter() {
            if let (crate::array::Key::Str(prefix), Zval::Str(uri)) = (&*key, value.deref()) {
                let prefix = cstr(prefix.as_bytes());
                let uri = cstr(uri.as_bytes());
                unsafe { ffi::xmlXPathRegisterNs(ctx, prefix.as_ptr(), uri.as_ptr()) };
            }
        }
    }
    let result = unsafe { ffi::xmlXPathEvalExpression(query.as_ptr(), ctx) };
    unsafe { ffi::xmlXPathFreeContext(ctx) };
    if result.is_null() || unsafe { (*result).type_ } != ffi::XPATH_NODESET {
        unsafe { ffi::xmlXPathFreeObject(result) };
        vm.plain_error("XPath query did not return a nodeset");
        return None;
    }
    Some(result)
}

fn canonicalize(vm: &mut Vm, a: &mut CallArgs, file: bool) -> Zval {
    let offset = usize::from(file);
    let filename = file.then(|| arg_bytes(vm, a, 0));
    if filename.as_ref().is_some_and(|name| name.contains(&0)) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    let Some((o, node)) = this_node_unset_err(vm) else {
        return Zval::Bool(false);
    };
    let doc = unsafe { ffi::php_dom_shim_node_doc(node) };
    let is_document = |n| matches!(node_type(n), XML_DOCUMENT_NODE | XML_HTML_DOCUMENT_NODE);
    let modern = follows_spec(&o);
    if modern {
        let mut root = node;
        while !node_parent(root).is_null() {
            root = node_parent(root);
        }
        if !is_document(root) {
            throw_dom_err_msg(
                vm,
                DomErr::HierarchyRequest,
                "Canonicalization can only happen on nodes attached to a document.",
                true,
            );
            return Zval::Null;
        }
    } else if doc.is_null() {
        vm.plain_error("Node must be associated with a document");
        return Zval::Null;
    }
    // must precede the XPath query: `//namespace::*` only sees `nsDef`
    let _namespaces = modern.then(|| LibxmlNamespaceDeclarations::new(doc));
    let exclusive = crate::vm::ops::truthy(&arg(a, offset));
    let comments = crate::vm::ops::truthy(&arg(a, offset + 1));
    let query = arg(a, offset + 2);
    let xpath = if let Zval::Arr(options) = query {
        let Some(result) = c14n_query(vm, doc, node, &options, offset + 3) else {
            return Zval::Bool(false);
        };
        result
    } else {
        std::ptr::null_mut()
    };
    let mut prefixes = Vec::new();
    if let Zval::Arr(values) = arg(a, offset + 3) {
        if exclusive {
            prefixes.extend(values.iter().filter_map(|(_, value)| {
                let Zval::Str(value) = value.deref() else {
                    return None;
                };
                Some(cstr(value.as_bytes()))
            }));
        } else {
            let name = vm.current_function_name();
            vm.docref_message(
                crate::vm::E::NOTICE,
                &name,
                b"Inclusive namespace prefixes only allowed in exclusive mode.",
            );
        }
    }
    let nodes = if xpath.is_null() {
        std::ptr::null_mut()
    } else {
        unsafe { (*xpath).nodesetval }
    };
    let subtree = if xpath.is_null() && !is_document(node) {
        node
    } else {
        std::ptr::null_mut()
    };
    let result = if vm.exception.is_none() {
        super::serialize::c14n(doc, subtree, nodes, exclusive, comments, &prefixes)
    } else {
        None
    };
    unsafe { ffi::xmlXPathFreeObject(xpath) };
    match (result, filename) {
        (Some(bytes), Some(filename)) => write_file(vm, &filename, &bytes),
        (Some(bytes), None) => bstr(&bytes),
        (None, _) => Zval::Bool(false),
    }
}

/// `dom_relink_ns_decls`: libxml's C14N only looks at `nsDef`, while the
/// modern tree keeps its declarations as `xmlns` attributes. The originals
/// are restored on drop.
struct LibxmlNamespaceDeclarations {
    decls: Vec<Declaration>,
    /// elements whose own default namespace was swapped for its `xmlSearchNs`
    /// result, which C14N's lookup inside ancestors otherwise misses
    node_ns: Vec<(ffi::xmlNodePtr, ffi::xmlNsPtr)>,
}

enum Declaration {
    /// a declaration moved out of the properties list
    Attr {
        node: ffi::xmlNodePtr,
        attr: ffi::xmlAttrPtr,
        previous: ffi::xmlAttrPtr,
        head: ffi::xmlNsPtr,
    },
    /// a declaration that only exists for the canonicalization
    Synthetic {
        node: ffi::xmlNodePtr,
        head: ffi::xmlNsPtr,
    },
}

impl LibxmlNamespaceDeclarations {
    fn new(doc: ffi::xmlDocPtr) -> Self {
        let mut links = Self {
            decls: Vec::new(),
            node_ns: Vec::new(),
        };
        let top = doc.cast();
        let mut node = node_children(top);
        while !node.is_null() {
            if node_type(node) == XML_ELEMENT_NODE {
                links.relink_element(doc, node);
            }
            node = next_in_tree_order(node, top);
        }
        links
    }

    fn relink_element(&mut self, doc: ffi::xmlDocPtr, node: ffi::xmlNodePtr) {
        let mut attr = unsafe { ffi::php_dom_shim_node_properties(node) };
        while !attr.is_null() {
            let next = node_next(attr);
            if node_ns_href(attr).as_deref() == Some(XMLNS_NS) {
                // a default declaration's `xmlns` attribute has no prefix
                let prefix = node_prefix(attr).map(|_| node_name_bytes(attr));
                let value = nodelist::attr_value(attr.cast()).unwrap_or_default();
                let head = unsafe { ffi::php_dom_shim_node_ns_def(node) };
                if prepend_ns(node, &value, prefix.as_deref()).is_some() {
                    self.decls.push(Declaration::Attr {
                        node,
                        attr: attr.cast(),
                        previous: node_prev(attr).cast(),
                        head,
                    });
                    unsafe { ffi::xmlUnlinkNode(attr) };
                }
            }
            attr = next;
        }
        // an element namespace without a matching `xmlns` attribute
        // (typical for `createElementNS`) still has to be declared
        let ns = node_ns(node);
        if !ns.is_null() {
            if ns_prefix(ns).is_none() {
                self.node_ns.push((node, ns));
                let found = unsafe { ffi::xmlSearchNs(doc, node, std::ptr::null()) };
                unsafe { ffi::php_dom_shim_node_set_ns(node, found) };
            } else {
                self.synthetic(node, ns);
            }
        }
        let mut attr = unsafe { ffi::php_dom_shim_node_properties(node) };
        while !attr.is_null() {
            let ns = node_ns(attr);
            if !ns.is_null() && ns_href(ns).as_deref() != Some(XMLNS_NS) {
                self.synthetic_for_attr(node, ns);
            }
            attr = node_next(attr);
        }
    }

    fn synthetic(&mut self, node: ffi::xmlNodePtr, ns: ffi::xmlNsPtr) {
        let Some(href) = ns_href(ns) else {
            return;
        };
        let prefix = ns_prefix(ns);
        let head = unsafe { ffi::php_dom_shim_node_ns_def(node) };
        if prepend_ns(node, &href, prefix.as_deref()).is_some() {
            self.decls.push(Declaration::Synthetic { node, head });
        }
    }

    fn synthetic_for_attr(&mut self, node: ffi::xmlNodePtr, ns: ffi::xmlNsPtr) {
        let prefix = ns_prefix(ns);
        let mut existing = unsafe { ffi::php_dom_shim_node_ns_def(node) };
        while !existing.is_null() {
            if ns_prefix(existing) == prefix {
                return;
            }
            existing = unsafe { ffi::php_dom_shim_ns_next(existing) };
        }
        self.synthetic(node, ns);
    }
}

fn prepend_ns(node: ffi::xmlNodePtr, href: &[u8], prefix: Option<&[u8]>) -> Option<ffi::xmlNsPtr> {
    let href = cstr(href);
    let prefix = prefix.map(cstr);
    let prefix = prefix.as_ref().map_or(std::ptr::null(), |p| p.as_ptr());
    unsafe {
        let ns = ffi::xmlNewNs(std::ptr::null_mut(), href.as_ptr(), prefix);
        if ns.is_null() {
            return None;
        }
        ffi::php_dom_shim_ns_set_next(ns, ffi::php_dom_shim_node_ns_def(node));
        ffi::php_dom_shim_node_set_ns_def(node, ns);
        Some(ns)
    }
}

/// Called by the shim after parsing the schema and before validating the document.
extern "C" fn begin_validation_namespaces(doc: ffi::xmlDocPtr, data: *mut std::ffi::c_void) {
    let guard = unsafe { &mut *data.cast::<Option<LibxmlNamespaceDeclarations>>() };
    *guard = Some(LibxmlNamespaceDeclarations::new(doc));
}

impl Drop for LibxmlNamespaceDeclarations {
    fn drop(&mut self) {
        for &(node, ns) in self.node_ns.iter().rev() {
            unsafe { ffi::php_dom_shim_node_set_ns(node, ns) };
        }
        for decl in self.decls.iter().rev() {
            let (node, head, attr) = match *decl {
                Declaration::Attr {
                    node,
                    attr,
                    previous,
                    head,
                } => (node, head, Some((attr, previous))),
                Declaration::Synthetic { node, head } => (node, head, None),
            };
            unsafe {
                let ns = ffi::php_dom_shim_node_ns_def(node);
                ffi::php_dom_shim_node_set_ns_def(node, head);
                ffi::php_dom_shim_ns_set_next(ns, std::ptr::null_mut());
                ffi::xmlFreeNs(ns);
                if let Some((attr, previous)) = attr {
                    ffi::php_dom_shim_restore_property(node, attr, previous);
                }
            }
        }
    }
}

pub fn m_c14n(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    canonicalize(vm, a, false)
}

pub fn m_c14n_file(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    canonicalize(vm, a, true)
}

// ---- DOMDocument -----------------------------------------------------------------------------

fn this_doc(vm: &mut Vm) -> Option<(ZObj, *mut ffi::xmlDoc)> {
    let o = this_obj(vm)?;
    if !is_dom_node(&o) {
        return None;
    }
    let doc = document::ensure_doc(vm, &o);
    Some((o, doc))
}

pub fn doc_construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let version = if has_arg(a, 0) {
        arg_bytes(vm, a, 0)
    } else {
        b"1.0".to_vec()
    };
    let encoding = if has_arg(a, 1) {
        arg_bytes(vm, a, 1)
    } else {
        Vec::new()
    };
    let v = cstr(&version);
    let docp = unsafe { ffi::xmlNewDoc(v.as_ptr()) };
    if docp.is_null() {
        throw_dom_err(vm, DomErr::InvalidState, true);
        return Zval::Null;
    }
    if !encoding.is_empty() {
        let e = cstr(&encoding);
        unsafe {
            ffi::php_dom_shim_doc_set_encoding(
                docp,
                ffi::php_dom_shim_xml_strdup(e.as_ptr() as *const _),
            )
        };
    }
    document::install_doc(&o, docp);
    remember_object(docp as *mut ffi::xmlNode, &o);
    Zval::Null
}

fn parse_into(
    vm: &mut Vm,
    o: &ZObj,
    mode: LoadMode,
    source: &[u8],
    options: i64,
    as_html: bool,
) -> Zval {
    let Some(d) = docref_of(o) else {
        return Zval::Bool(false);
    };
    let props = d.props.borrow().clone();
    let func = vm.current_function_name();
    let (parsed, errors) = if mode == LoadMode::File {
        if as_html {
            document::parse_html_file(vm, &props, source, options)
        } else {
            document::parse_file(vm, &props, source, options)
        }
    } else {
        document::parse(vm, &props, mode, source, options, as_html)
    };
    document::emit_parse_errors(vm, &func, &errors);
    let Some(newdoc) = parsed else {
        return Zval::Bool(false);
    };
    document::install_doc(o, newdoc);
    if let Some(dr) = docref_of(o) {
        // The loading document keeps its settings and registered node classes.
        // Wrappers that still refer to the previous tree lose those settings.
        dr.props.replace(d.props.take());
        dr.classmap.replace(d.classmap.take());
    }
    remember_object(newdoc as *mut ffi::xmlNode, o);
    Zval::Bool(true)
}

pub fn doc_load_xml(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let source = arg_bytes(vm, a, 0);
    if source.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    parse_into(vm, &o, LoadMode::String, &source, arg_long(a, 1), false)
}

pub fn doc_load(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let source = arg_bytes(vm, a, 0);
    if source.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    if source.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    parse_into(vm, &o, LoadMode::File, &source, arg_long(a, 1), false)
}

pub fn doc_load_html(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let source = arg_bytes(vm, a, 0);
    if source.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    parse_into(vm, &o, LoadMode::String, &source, arg_long(a, 1), true)
}

pub fn doc_load_html_file(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let source = arg_bytes(vm, a, 0);
    if source.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    if source.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    parse_into(vm, &o, LoadMode::File, &source, arg_long(a, 1), true)
}

pub fn doc_save_xml(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    let node = match arg(a, 0) {
        Zval::Obj(n) if is_dom_node(&n) => node_of(&n),
        _ => None,
    };
    if let Some(np) = node {
        let nd = unsafe { ffi::php_dom_shim_node_doc(np) };
        if nd != docp {
            throw_err(vm, &o, DomErr::WrongDocument);
            return Zval::Bool(false);
        }
    }
    let options = arg_long(a, 1);
    let props = docref_of(&o)
        .map(|d| d.props.borrow().clone())
        .unwrap_or_default();
    match super::serialize::save_xml(vm, docp, &props, node, options, follows_spec(&o)) {
        Some(b) => Zval::Str(ZStr::from_slice(&b)),
        None => {
            if vm.exception.is_none() {
                let fname = vm.current_function_name();
                vm.docref_warning(&fname, b"Could not save document");
            }
            Zval::Bool(false)
        }
    }
}

pub fn doc_save_html(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    let node = match arg(a, 0) {
        Zval::Obj(n) if is_dom_node(&n) => node_of(&n),
        _ => None,
    };
    if let Some(np) = node {
        let nd = unsafe { ffi::php_dom_shim_node_doc(np) };
        if nd != docp {
            throw_err(vm, &o, DomErr::WrongDocument);
            return Zval::Bool(false);
        }
    }
    super::save_html_value(vm, &o, node)
}

pub fn doc_save_html_file(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let filename = arg_bytes(vm, a, 0);
    if filename.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    if super::follows_spec(&o) {
        let Some(doc) = super::docref_of(&o) else {
            return Zval::Bool(false);
        };
        let docp = doc.ptr();
        if docp.is_null() {
            return Zval::Bool(false);
        }
        return write_file_with(vm, &filename, |vm, stream| {
            super::html5::serialize::save_to_stream(vm, docp, docp.cast(), stream)
        });
    }
    // `htmlSaveFileFormat` writes the file itself and injects the charset
    // meta tag, unlike `htmlDocDumpMemoryFormat` used by saveHTML().
    let Some(docp) = super::docref_of(&o).map(|d| d.ptr()) else {
        return Zval::Bool(false);
    };
    if docp.is_null() {
        return Zval::Bool(false);
    }
    let format = super::docref_of(&o)
        .map(|d| d.props.borrow().formatoutput)
        .unwrap_or(false);
    let filename = super::cstr(&filename);
    let bytes = unsafe {
        ffi::php_dom_shim_html_save_file(filename.as_ptr().cast(), docp, i32::from(format))
    };
    if bytes == -1 {
        return Zval::Bool(false);
    }
    Zval::Long(i64::from(bytes))
}

pub fn doc_save(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    let filename = arg_bytes(vm, a, 0);
    if filename.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    // The file handlers only honor LIBXML_NOEMPTYTAG.
    let options = arg_long(a, 1) & super::serialize::LIBXML_NOEMPTYTAG;
    let props = docref_of(&o)
        .map(|d| d.props.borrow().clone())
        .unwrap_or_default();
    let Some(bytes) = super::serialize::save_xml(vm, docp, &props, None, options, follows_spec(&o))
    else {
        return Zval::Bool(false);
    };
    write_file(vm, &filename, &bytes)
}

/// `dump_doc_to_file`: the bytes go out through PHP's streams (so wrappers,
/// the libxml stream context and open_basedir apply), not raw stdio.
fn write_file(vm: &mut Vm, filename: &[u8], bytes: &[u8]) -> Zval {
    write_file_with(vm, filename, |vm, stream| stream.write(bytes, vm))
}

fn write_file_with(
    vm: &mut Vm,
    filename: &[u8],
    write: impl FnOnce(&mut Vm, &mut crate::resource::Stream) -> Option<usize>,
) -> Zval {
    let ctx = match vm.ext.libxml.streams_context.clone() {
        Some(c) => Some(c),
        None => Some(crate::builtins::context::default_context(vm)),
    };
    let fname = vm.current_function_name();
    let Some(mut stream) = crate::builtins::streams::open_write(vm, filename, b"wb", &fname, &ctx)
    else {
        return Zval::Bool(false);
    };
    let written = write(vm, &mut stream);
    crate::builtins::streams::close_owned_stream(vm, stream);
    match written {
        Some(n) => Zval::Long(n as i64),
        None => Zval::Bool(false),
    }
}

// creation

pub fn doc_create_element(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    let name = arg_bytes(vm, a, 0);
    let value = arg_bytes(vm, a, 1);
    if !valid_name(&name) {
        throw_err(vm, &o, DomErr::InvalidCharacter);
        return Zval::Bool(false);
    }
    let html = follows_spec(&o) && node_type(docp.cast()) == XML_HTML_DOCUMENT_NODE;
    let name = if html {
        name.to_ascii_lowercase()
    } else {
        name
    };
    let n = cstr(&name);
    let v = cstr(&value);
    let node = unsafe {
        ffi::xmlNewDocNode(
            docp,
            std::ptr::null_mut(),
            n.as_ptr(),
            if value.is_empty() {
                std::ptr::null()
            } else {
                v.as_ptr()
            },
        )
    };
    if html && !node.is_null() {
        let ns = unsafe {
            ffi::xmlNewNs(
                node,
                cstr(b"http://www.w3.org/1999/xhtml").as_ptr(),
                std::ptr::null(),
            )
        };
        if ns.is_null() {
            unsafe { ffi::xmlFreeNode(node) };
            throw_err(vm, &o, DomErr::InvalidState);
            return Zval::Null;
        }
        unsafe { ffi::xmlSetNs(node, ns) };
    }
    ret_obj(vm, &o, node)
}

pub fn doc_create_element_ns(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    // the modern namespace mapper is empty-string-neutral: (`""`, `""`) is no ns
    let uri = arg_opt_bytes(vm, a, 0).filter(|u| !follows_spec(&o) || !u.is_empty());
    let qname = arg_bytes(vm, a, 1);
    let value = arg_bytes(vm, a, 2);
    if qname.is_empty() {
        throw_err(vm, &o, DomErr::InvalidCharacter);
        return Zval::Bool(false);
    }
    let checked = if follows_spec(&o) {
        document::validate_and_extract(&qname, uri.as_deref())
    } else {
        document::check_qname(&qname, uri.as_deref())
    };
    let (prefix, local) = match checked {
        Ok(v) => v,
        Err(e) => {
            throw_err(vm, &o, e);
            return Zval::Bool(false);
        }
    };
    if !follows_spec(&o) && !valid_name(&local) {
        throw_err(vm, &o, DomErr::InvalidCharacter);
        return Zval::Bool(false);
    }
    let ln = cstr(&local);
    let node =
        unsafe { ffi::xmlNewDocNode(docp, std::ptr::null_mut(), ln.as_ptr(), std::ptr::null()) };
    if node.is_null() {
        throw_err(vm, &o, DomErr::InvalidState);
        return Zval::Bool(false);
    }
    if let Some(uri) = &uri {
        let ns = document::get_ns(node, uri, prefix.as_deref(), follows_spec(&o));
        if ns.is_null() {
            unsafe { ffi::xmlFreeNode(node) };
            throw_err(vm, &o, DomErr::Namespace);
            return Zval::Bool(false);
        }
        unsafe {
            if follows_spec(&o) && ns == ffi::php_dom_shim_node_ns_def(node) {
                ffi::php_dom_shim_ns_mark_implicit(ns);
            }
            ffi::xmlSetNs(node, ns);
        }
    }
    if !value.is_empty() {
        let v = cstr(&value);
        unsafe { ffi::xmlNodeSetContent(node, v.as_ptr()) };
    }
    ret_obj(vm, &o, node)
}

pub fn doc_create_text_node(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    let data = arg_bytes(vm, a, 0);
    let d = cstr(&data);
    let node = unsafe { ffi::xmlNewDocText(docp, d.as_ptr()) };
    ret_obj(vm, &o, node)
}

pub fn doc_create_comment(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    let data = arg_bytes(vm, a, 0);
    let d = cstr(&data);
    let node = unsafe { ffi::xmlNewDocComment(docp, d.as_ptr()) };
    ret_obj(vm, &o, node)
}

pub fn doc_create_cdata_section(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    let data = arg_bytes(vm, a, 0);
    if follows_spec(&o) {
        if unsafe { ffi::php_dom_shim_doc_is_html(docp) } != 0 {
            throw_err_msg(
                vm,
                &o,
                DomErr::NotSupported,
                "This operation is not supported for HTML documents",
            );
            return Zval::Bool(false);
        }
        if data.windows(3).any(|w| w == b"]]>") {
            throw_err_msg(
                vm,
                &o,
                DomErr::InvalidCharacter,
                "Invalid character sequence \"]]>\" in CDATA section",
            );
            return Zval::Bool(false);
        }
    }
    let d = cstr(&data);
    let node = unsafe { ffi::xmlNewCDataBlock(docp, d.as_ptr(), data.len() as c_int) };
    ret_obj(vm, &o, node)
}

pub fn doc_create_pi(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    let target = arg_bytes(vm, a, 0);
    let has_data = vm.frames.last().is_some_and(|frame| frame.num_args >= 2);
    let data = has_data.then(|| arg_bytes(vm, a, 1));
    if !valid_name(&target) {
        throw_err(vm, &o, DomErr::InvalidCharacter);
        return Zval::Bool(false);
    }
    if follows_spec(&o)
        && data
            .as_ref()
            .is_some_and(|data| data.windows(2).any(|w| w == b"?>"))
    {
        throw_dom_err_msg(
            vm,
            DomErr::InvalidCharacter,
            "Invalid character sequence \"?>\" in processing instruction",
            true,
        );
        return Zval::Null;
    }
    let t = cstr(&target);
    let d = data.as_deref().map(cstr);
    let node = unsafe {
        ffi::xmlNewDocPI(
            docp,
            t.as_ptr(),
            d.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
        )
    };
    ret_obj(vm, &o, node)
}

pub fn doc_create_fragment(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    let node = unsafe { ffi::xmlNewDocFragment(docp) };
    ret_obj(vm, &o, node)
}

pub fn doc_create_attribute(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    let mut name = arg_bytes(vm, a, 0);
    if !valid_name(&name) {
        throw_err(vm, &o, DomErr::InvalidCharacter);
        return Zval::Bool(false);
    }
    // an HTML document's spec API lowercases the name
    if follows_spec(&o) && unsafe { ffi::php_dom_shim_doc_is_html(docp) } != 0 {
        name.make_ascii_lowercase();
    }
    let n = cstr(&name);
    let node = unsafe { ffi::xmlNewDocProp(docp, n.as_ptr(), std::ptr::null()) };
    ret_obj(vm, &o, node as *mut ffi::xmlNode)
}

pub fn doc_create_attribute_ns(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    let uri = arg_opt_bytes(vm, a, 0);
    let qname = arg_bytes(vm, a, 1);
    let modern = follows_spec(&o);
    let root = unsafe { ffi::xmlDocGetRootElement(docp) };
    if root.is_null() && !modern {
        let fname = vm.current_function_name();
        vm.docref_warning(&fname, b"Document Missing Root Element");
        return Zval::Bool(false);
    }
    let checked = if modern {
        document::validate_and_extract(&qname, uri.as_deref())
    } else {
        // legacy `DOMDocument::createAttributeNS` validates with the WHATWG
        // rules but reports every failure as a Namespace Error
        document::validate_and_extract(&qname, uri.as_deref()).map_err(|_| DomErr::Namespace)
    };
    let (prefix, local) = match checked {
        Ok(v) => v,
        Err(e) => {
            throw_err(vm, &o, e);
            return Zval::Bool(false);
        }
    };
    let ln = cstr(&local);
    let attr = unsafe { ffi::xmlNewDocProp(docp, ln.as_ptr(), std::ptr::null()) };
    if attr.is_null() {
        throw_err(vm, &o, DomErr::InvalidState);
        return Zval::Bool(false);
    }
    if let Some(uri) = &uri
        && !uri.is_empty()
    {
        let h = cstr(uri);
        let p = prefix.as_ref().map(|p| cstr(p));
        let pptr = p.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
        let ns = if modern {
            // the mapper's declarations are not tied to a tree; keep them
            // on the document's oldNs list until insertion
            let mut ns = unsafe { ffi::xmlNewNs(std::ptr::null_mut(), h.as_ptr(), pptr) };
            if ns.is_null() {
                // `xmlNewNs` refuses the reserved `xml` prefix
                ns = unsafe { ffi::php_dom_shim_new_detached_ns(h.as_ptr(), pptr) };
            }
            if !ns.is_null() {
                unsafe {
                    let head = ffi::php_dom_shim_doc_old_ns(docp);
                    ffi::php_dom_shim_ns_set_next(ns, head);
                    ffi::php_dom_shim_doc_set_old_ns(docp, ns);
                }
            }
            ns
        } else {
            let mut ns = unsafe { ffi::xmlSearchNsByHref(docp, root, h.as_ptr()) };
            if qname == b"xmlns" || prefix.as_deref() == Some(b"xml") {
                if ns.is_null() {
                    ns = unsafe { ffi::xmlNewNs(std::ptr::null_mut(), h.as_ptr(), pptr) };
                    unsafe {
                        let head = ffi::php_dom_shim_doc_old_ns(docp);
                        ffi::php_dom_shim_ns_set_next(ns, head);
                        ffi::php_dom_shim_doc_set_old_ns(docp, ns);
                    }
                }
            } else if ns.is_null() || unsafe { ffi::php_dom_shim_ns_prefix(ns) }.is_null() {
                let default = cstr(b"default");
                let pref = if prefix.is_some() {
                    pptr
                } else {
                    default.as_ptr()
                };
                ns = unsafe { ffi::php_dom_shim_dom_get_ns_unchecked(root, h.as_ptr(), pref) };
                if ns.is_null() {
                    throw_err(vm, &o, DomErr::Namespace);
                    return Zval::Bool(false);
                }
            }
            ns
        };
        if !ns.is_null() {
            unsafe { ffi::php_dom_shim_attr_set_ns(attr, ns) };
        }
    }
    ret_obj(vm, &o, attr as *mut ffi::xmlNode)
}

pub fn doc_create_entity_reference(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    let name = arg_bytes(vm, a, 0);
    if !valid_name(&name) {
        throw_err(vm, &o, DomErr::InvalidCharacter);
        return Zval::Bool(false);
    }
    let n = cstr(&name);
    let node = unsafe { ffi::xmlNewReference(docp, n.as_ptr()) };
    if node.is_null() {
        throw_err(vm, &o, DomErr::InvalidCharacter);
        return Zval::Bool(false);
    }
    ret_obj(vm, &o, node)
}

// queries

pub fn doc_get_elements_by_tag_name(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    if !is_dom_node(&o) {
        return Zval::Null;
    }
    let name = arg_bytes(vm, a, 0);
    if name.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    let base = node_of(&o).unwrap_or(std::ptr::null_mut());
    nodelist::new_collection_list(vm, &o, base, ListKind::TagName(name, follows_spec(&o)))
}

pub fn doc_get_elements_by_tag_name_ns(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    if !is_dom_node(&o) {
        return Zval::Null;
    }
    // a NULL namespace is the empty string ("no namespace"), as in the C map
    let ns = Some(arg_opt_bytes(vm, a, 0).unwrap_or_default());
    let local = arg_bytes(vm, a, 1);
    if ns.as_ref().is_some_and(|uri| uri.contains(&0)) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    if local.contains(&0) {
        vm.arg_value_error(2, "must not contain any null bytes");
        return Zval::Null;
    }
    let base = node_of(&o).unwrap_or(std::ptr::null_mut());
    nodelist::new_collection_list(vm, &o, base, ListKind::TagNameNs(ns, local))
}

pub fn doc_get_element_by_id(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Null;
    };
    let id = arg_bytes(vm, a, 0);
    let c = cstr(&id);
    if docref_of(&o).is_some_and(|doc| {
        doc.modification_nr.get() == 1
            && (doc.modern.get()
                || (unsafe { ffi::php_dom_shim_doc_type(docp) } == XML_DOCUMENT_NODE
                    && !unsafe { ffi::php_dom_shim_doc_int_subset(docp) }.is_null()))
    }) {
        let attr = unsafe { ffi::xmlGetID(docp, c.as_ptr()) };
        let element = unsafe { ffi::php_dom_shim_attr_parent(attr) };
        return create_related_opt(vm, element, &o);
    }
    let base = docp as *const ffi::xmlNode;
    let mut node = unsafe { ffi::php_dom_shim_node_children(base) };
    while !node.is_null() {
        if node_type(node) == XML_ELEMENT_NODE {
            let mut attr = unsafe { ffi::php_dom_shim_node_properties(node) } as *mut ffi::xmlAttr;
            while !attr.is_null() {
                // `XML_ATTRIBUTE_ID` (2) is libxml2's "this attribute is the id"
                if unsafe { ffi::php_dom_shim_attr_atype(attr) } == 2
                    && unsafe { ffi::php_dom_shim_attr_value_eq(attr, c.as_ptr()) } != 0
                {
                    return create_related_opt(vm, node, &o);
                }
                attr = unsafe { ffi::php_dom_shim_attr_next(attr) };
            }
        }
        node = next_in_tree_order(node, base);
    }
    Zval::Null
}

// import / adopt / register

pub fn doc_import_node(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    let Zval::Obj(src) = arg(a, 0) else {
        return Zval::Bool(false);
    };
    let Some(srcnode) = node_of(&src) else {
        node_unset_err(vm, &src);
        return Zval::Bool(false);
    };
    let deep = crate::vm::ops::truthy(&arg(a, 1));
    let t = node_type(srcnode);
    if t == XML_DOCUMENT_NODE || t == XML_HTML_DOCUMENT_NODE {
        if follows_spec(&o) {
            throw_err(vm, &o, DomErr::NotSupported);
        } else {
            let fname = vm.current_function_name();
            vm.docref_warning(&fname, b"Cannot import: Node Type Not Supported");
        }
        return Zval::Bool(false);
    }
    // `dom_import_node`: a node of the same document is returned as-is, and its
    // wrapper with it, so a later append moves the original node
    if unsafe { ffi::php_dom_shim_node_doc(srcnode) } == docp {
        return Zval::Obj(src);
    }
    let cloned = if t == XML_DTD_NODE {
        // `dom_clone_node`: the internal subset is copied regardless of `deep`
        let dtd = unsafe { ffi::xmlCopyDtd(srcnode.cast()) };
        unsafe { ffi::xmlSetTreeDoc(dtd.cast(), docp) };
        dtd.cast()
    } else if follows_spec(&o) {
        super::copy_modern_node(srcnode, docp, deep)
    } else {
        // mode 2 still copies the element's namespace declarations
        let extended = if !deep && t == XML_ELEMENT_NODE {
            2
        } else {
            deep as c_int
        };
        unsafe { ffi::xmlDocCopyNode(srcnode, docp, extended) }
    };
    if cloned.is_null() {
        throw_err(vm, &o, DomErr::NotSupported);
        return Zval::Bool(false);
    }
    // a copied attribute can lose its namespace (the declaration lives in the
    // source tree); `dom_import_node` reattaches it here
    if !follows_spec(&o) && node_type(cloned) == XML_ATTRIBUTE_NODE {
        let src_ns = unsafe { ffi::php_dom_shim_node_ns(srcnode) };
        if !src_ns.is_null() && unsafe { ffi::php_dom_shim_node_ns(cloned) }.is_null() {
            let href = unsafe { ffi::php_dom_shim_ns_href(src_ns) };
            let prefix = unsafe { ffi::php_dom_shim_ns_prefix(src_ns) };
            let root = unsafe { ffi::xmlDocGetRootElement(docp) };
            let mut ns = unsafe { ffi::xmlSearchNsByHref(docp, root, href) };
            if ns.is_null() || unsafe { ffi::php_dom_shim_ns_prefix(ns) }.is_null() {
                ns = unsafe { ffi::php_dom_shim_dom_get_ns_unchecked(root, href, prefix) };
                if !ns.is_null() && root.is_null() {
                    unsafe {
                        let head = ffi::php_dom_shim_doc_old_ns(docp);
                        ffi::php_dom_shim_ns_set_next(ns, head);
                        ffi::php_dom_shim_doc_set_old_ns(docp, ns);
                    }
                }
            }
            if !ns.is_null() {
                unsafe { ffi::php_dom_shim_node_set_ns(cloned, ns) };
            }
        }
    }
    let Some(d) = docref_of(&o) else {
        return Zval::Bool(false);
    };
    create_object_in(vm, cloned, d)
}

pub fn doc_adopt_node(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    let Zval::Obj(src) = arg(a, 0) else {
        return Zval::Bool(false);
    };
    let Some(srcnode) = node_of(&src) else {
        node_unset_err(vm, &src);
        return Zval::Bool(false);
    };
    if matches!(
        node_type(srcnode),
        XML_DOCUMENT_NODE
            | XML_HTML_DOCUMENT_NODE
            | XML_DOCUMENT_TYPE_NODE
            | XML_DTD_NODE
            | XML_ENTITY_NODE
            | XML_ELEMENT_DECL
            | XML_ATTRIBUTE_DECL
            | XML_ENTITY_DECL
            | XML_NOTATION_NODE
            | XML_NAMESPACE_DECL
    ) {
        if strict(vm, &src) {
            throw_dom_err(vm, DomErr::NotSupported, true);
        } else {
            let function = vm.current_function_name();
            vm.docref_warning(&function, DomErr::NotSupported.message().as_bytes());
        }
        return Zval::Bool(false);
    }
    let (Some(source), Some(target)) = (docref_of(&src), docref_of(&o)) else {
        return Zval::Bool(false);
    };
    let cur = unsafe { ffi::php_dom_shim_node_doc(srcnode) };
    if cur == docp {
        unsafe { ffi::xmlUnlinkNode(srcnode) };
        target.bump();
        return Zval::Obj(src);
    }
    if target.modern.get() {
        adopt_modern_node(srcnode, &source, &target);
    } else {
        let ret = unsafe {
            ffi::xmlDOMWrapAdoptNode(
                std::ptr::null_mut(),
                cur,
                srcnode,
                docp,
                std::ptr::null_mut(),
                0,
            )
        };
        if ret != 0 {
            return Zval::Bool(false);
        }
        transfer_docref(srcnode, &source, &target);
        source.bump();
        target.bump();
    }
    Zval::Obj(src)
}

fn adopt_modern_node(node: ffi::xmlNodePtr, source: &Rc<DocRef>, target: &Rc<DocRef>) {
    unsafe {
        ffi::xmlUnlinkNode(node);
        ffi::xmlSetTreeDoc(node, target.ptr());
    }
    transfer_docref(node, source, target);
    source.bump();
    target.bump();
}

pub fn doc_register_node_class(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let given = arg_bytes(vm, a, 0);
    let ext = arg_opt_bytes(vm, a, 1);
    let Some(d) = docref_of(&o) else {
        return Zval::Null;
    };
    let modern = d.modern.get();
    let (root_lc, root_name): (&[u8], &str) = if modern {
        (b"dom\\node", "Dom\\Node")
    } else {
        (b"domnode", "DOMNode")
    };
    let Some(base_ce) = vm.find_class(&given) else {
        vm.arg_type_error(
            1,
            &format!(
                "must be a class name derived from {root_name}, {} given",
                String::from_utf8_lossy(&given)
            ),
        );
        return Zval::Null;
    };
    let root = vm.find_class(root_lc);
    if !root
        .as_ref()
        .is_some_and(|r| base_ce.id == r.id || base_ce.instance_of(r))
    {
        vm.arg_type_error(
            1,
            &format!(
                "must be a class name derived from {root_name}, {} given",
                String::from_utf8_lossy(&given)
            ),
        );
        return Zval::Null;
    }
    if base_ce.is_abstract() {
        vm.arg_value_error(1, "must not be an abstract class");
        return Zval::Null;
    }
    let base = base_ce.lcname.as_bytes().to_vec();
    if let Some(name) = &ext {
        let Some(ce) = vm.find_class(name) else {
            vm.arg_type_error(
                2,
                &format!(
                    "must be a valid class name or null, {} given",
                    String::from_utf8_lossy(name)
                ),
            );
            return Zval::Null;
        };
        if !(ce.id == base_ce.id || ce.instance_of(&base_ce)) {
            vm.arg_error(
                "Error",
                2,
                &format!(
                    "must be a class name derived from {} or null, {} given",
                    base_ce.name.to_string_lossy(),
                    String::from_utf8_lossy(name)
                ),
            );
            return Zval::Null;
        }
        if ce.is_abstract() {
            vm.arg_value_error(2, "must not be an abstract class");
            return Zval::Null;
        }
        if !vm.ensure_class_constants(&ce) || !vm.init_statics(&ce) {
            return Zval::Null;
        }
        let mut map = d.classmap.borrow_mut();
        map.retain(|(b, _)| b.as_slice() != base.as_slice());
        map.push((base, name.clone()));
    } else {
        d.classmap
            .borrow_mut()
            .retain(|(b, _)| b.as_slice() != base.as_slice());
    }
    if modern { Zval::Null } else { Zval::Bool(true) }
}

// validation

pub fn doc_validate(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    if docp.is_null() {
        return Zval::Bool(false);
    }
    // the validity context's errors go through the global accumulator, like
    // schema/RelaxNG validation
    let (ok, errors) = document::with_validation_errors(vm, || {
        let _namespaces = follows_spec(&o).then(|| LibxmlNamespaceDeclarations::new(docp));
        unsafe { ffi::php_dom_shim_validate_document(docp) }
    });
    let fname = vm.current_function_name();
    document::emit_parse_errors(vm, &fname, &errors);
    Zval::Bool(ok == 1)
}

pub fn doc_xinclude(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    let modern = follows_spec(&o);
    let Ok(options) = c_int::try_from(arg_long(a, 0)) else {
        if modern {
            vm.arg_value_error(1, "is too large");
        } else {
            vm.docref_warning("DOMDocument::xinclude", b"Invalid flags");
        }
        return Zval::Bool(false);
    };
    strip_xinclude_wrappers(docp.cast());
    let flags = options | ffi::XML_PARSE_NOXINCNODE;
    let r = unsafe { ffi::xmlXIncludeProcessFlags(docp, flags) };
    if let Some(doc) = docref_of(&o) {
        doc.bump();
    }
    if modern && r < 0 {
        throw_dom_err(vm, DomErr::InvalidModification, true);
        Zval::Null
    } else if !modern && r == 0 {
        Zval::Bool(false)
    } else {
        Zval::Long(r as i64)
    }
}

/// libxml clones the replacement content and frees the original include.
fn strip_xinclude_wrappers(doc: *mut ffi::xmlNode) {
    let mut node = node_children(doc);
    while !node.is_null() {
        if node_type(node) == XML_ELEMENT_NODE
            && node_name_bytes(node) == b"include"
            && matches!(
                node_ns_href(node).as_deref(),
                Some(b"http://www.w3.org/2001/XInclude" | b"http://www.w3.org/2003/XInclude")
            )
        {
            let mut current = node;
            loop {
                invalidate_node_wrapper(current);
                if node_type(current) == XML_ELEMENT_NODE {
                    let mut attr = unsafe { ffi::php_dom_shim_node_properties(current) };
                    while !attr.is_null() {
                        invalidate_node_wrapper(attr);
                        let mut child = node_children(attr);
                        while !child.is_null() {
                            invalidate_node_wrapper(child);
                            child = node_next(child);
                        }
                        attr = node_next(attr);
                    }
                }
                current = next_in_tree_order(current, node);
                if current.is_null() {
                    break;
                }
            }
        }
        node = next_in_tree_order(node, doc);
    }
}

pub fn doc_normalize_document(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    m_normalize(vm, _a)
}

/// `DOMDocument::schemaValidate(string $filename, int $flags = 0)` /
/// `schemaValidateSource(string $source, int $flags = 0)`.
fn schema_validate(vm: &mut Vm, a: &mut CallArgs, is_file: bool) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    let source = arg_bytes(vm, a, 0);
    if source.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    if is_file && source.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    if is_file {
        // `dom_get_valid_file_path`: PHP rejects an unresolvable schema path
        // before libxml2 can emit its own loading errors.
        let path = super::super::fs::abs_path_from(vm.cwd.as_bytes(), &source);
        let c = cstr(&path);
        let resolved = unsafe { ffi::php_dom_shim_valid_file_path(c.as_ptr().cast()) };
        if resolved.is_null() {
            let fname = vm.current_function_name();
            vm.docref_warning(&fname, b"Invalid Schema file source");
            return Zval::Bool(false);
        }
        unsafe { libc::free(resolved as *mut _) };
    }
    let flags = arg_long(a, 1) as c_int;
    let src = cstr(&source);
    let (r, errors) = document::with_validation_errors(vm, || {
        let mut namespaces: Option<LibxmlNamespaceDeclarations> = None;
        let begin = follows_spec(&o).then_some(begin_validation_namespaces as extern "C" fn(_, _));
        let guard = std::ptr::from_mut(&mut namespaces).cast();
        unsafe {
            ffi::php_dom_shim_schema_validate(
                docp,
                src.as_ptr() as *const std::os::raw::c_char,
                is_file as c_int,
                flags,
                begin,
                guard,
            )
        }
    });
    let fname = vm.current_function_name();
    document::emit_parse_errors(vm, &fname, &errors);
    let _ = o;
    // a resolver that called die() ends the script here
    if vm.is_exiting() || vm.bailout {
        return Zval::Bool(false);
    }
    if r < 0 {
        let fname = vm.current_function_name();
        vm.docref_warning(&fname, b"Invalid Schema");
        return Zval::Bool(false);
    }
    Zval::Bool(r == 0)
}

pub fn doc_schema_validate(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    schema_validate(vm, a, true)
}

pub fn doc_schema_validate_source(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    schema_validate(vm, a, false)
}

/// `DOMDocument::relaxNGValidate(string $filename)` /
/// `relaxNGValidateSource(string $source)`.
fn relaxng_validate(vm: &mut Vm, a: &mut CallArgs, is_file: bool) -> Zval {
    let Some((o, docp)) = this_doc(vm) else {
        return Zval::Bool(false);
    };
    let source = arg_bytes(vm, a, 0);
    if source.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    // a file source reaches libxml2 as a filename, so its own "failed to load
    // external entity" error (and any resolver) applies; only a source
    // string goes through the memory parser
    let src = cstr(&source);
    let (r, errors) = document::with_validation_errors(vm, || {
        let mut namespaces: Option<LibxmlNamespaceDeclarations> = None;
        let begin = follows_spec(&o).then_some(begin_validation_namespaces as extern "C" fn(_, _));
        let guard = std::ptr::from_mut(&mut namespaces).cast();
        unsafe {
            ffi::php_dom_shim_relaxng_validate(
                docp,
                src.as_ptr() as *const std::os::raw::c_char,
                is_file as c_int,
                begin,
                guard,
            )
        }
    });
    let fname = vm.current_function_name();
    document::emit_parse_errors(vm, &fname, &errors);
    if vm.is_exiting() || vm.bailout {
        return Zval::Bool(false);
    }
    if r < 0 {
        let fname = vm.current_function_name();
        vm.docref_warning(&fname, b"Invalid RelaxNG");
        return Zval::Bool(false);
    }
    Zval::Bool(r == 0)
}

pub fn doc_relaxng_validate(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    relaxng_validate(vm, a, true)
}

pub fn doc_relaxng_validate_source(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    relaxng_validate(vm, a, false)
}

// parent-node helpers on a document

pub fn doc_append(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    parent_node_op(vm, a, ParentOp::Append)
}
pub fn doc_prepend(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    parent_node_op(vm, a, ParentOp::Prepend)
}
pub fn doc_replace_children(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    parent_node_op(vm, a, ParentOp::Replace)
}

/// `dom_sanity_check_node_list_types`: each argument must be a node of the
/// document's node class or a string; the error names the class
/// (`DOMNode|string` for the legacy API, `Dom\Node|string` for the modern one)
/// and carries no parameter name because the parameter is variadic.
fn check_node_list_types(vm: &mut Vm, o: &ZObj, a: &CallArgs) -> bool {
    let class = if follows_spec(o) {
        "Dom\\Node"
    } else {
        "DOMNode"
    };
    for (i, v) in a.iter().enumerate() {
        let d = v.deref();
        let ok = match &d {
            Zval::Str(_) => true,
            Zval::Obj(n) => {
                let want = if follows_spec(o) {
                    b"dom\\node".as_slice()
                } else {
                    b"domnode".as_slice()
                };
                n.ce().lcname.as_bytes() == want || n.ce().is_subclass_of_name(want)
            }
            _ => false,
        };
        if !ok {
            // `zend_zval_type_name`: objects name their class, bools stay "bool"
            let given = match &d {
                Zval::Obj(n) => n.class_name().c_str(),
                _ => d.type_name().to_owned(),
            };
            let fname = vm.current_function_name();
            vm.type_error(format!(
                "{fname}(): Argument #{} must be of type {class}|string, {given} given",
                i + 1,
            ));
            return false;
        }
    }
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ParentOp {
    Append,
    Prepend,
    Replace,
}

/// `dom_zvals_to_single_node`: the node list these methods operate on. One
/// argument is that node (a string becomes a text node); any other count,
/// including zero, is packed into a temporary document fragment, without
/// merging adjacent text. `true` says the caller owns the returned fragment.
fn convert_nodes(
    vm: &mut Vm,
    o: &ZObj,
    a: &CallArgs,
    context: *mut ffi::xmlNode,
) -> (*mut ffi::xmlNode, bool) {
    let docnode = if matches!(
        node_type(context),
        XML_DOCUMENT_NODE | XML_HTML_DOCUMENT_NODE
    ) {
        context as *mut ffi::xmlDoc
    } else {
        unsafe { ffi::php_dom_shim_node_doc(context) }
    };
    // a node built by `createAttribute` & co. has no document until it enters
    // a tree, and the validity check compares documents first
    let adopt = |vm: &mut Vm, n: *mut ffi::xmlNode| {
        if !n.is_null() && unsafe { ffi::php_dom_shim_node_doc(n) }.is_null() && !docnode.is_null()
        {
            unsafe { ffi::xmlSetTreeDoc(n, docnode) };
            if let Some(d) = docref_of(o) {
                adopt_docref(n, &d);
            }
        }
        let _ = vm;
    };
    if a.len() == 1 {
        return match (*a.at(0)).deref() {
            Zval::Obj(x) => {
                let n = node_of(&x).unwrap_or(std::ptr::null_mut());
                adopt(vm, n);
                (n, false)
            }
            other => {
                let s = zstr_bytes(vm, &other);
                let c = cstr(&s);
                (unsafe { ffi::xmlNewDocText(docnode, c.as_ptr()) }, false)
            }
        };
    }
    let frag = unsafe { ffi::xmlNewDocFragment(docnode) };
    for v in a.iter() {
        match v.deref() {
            Zval::Obj(x) if is_dom_node(&x) => {
                let Some(n) = node_of(&x) else {
                    // `dom_zvals_to_single_node` throws regardless of
                    // strictErrorChecking
                    throw_dom_err(vm, DomErr::InvalidState, true);
                    unsafe { ffi::php_dom_shim_free_temp_fragment(frag) };
                    // already freed: the caller must not release it again
                    return (std::ptr::null_mut(), false);
                };
                adopt(vm, n);
                if !pre_insert_valid(vm, o, frag, n, std::ptr::null_mut()) {
                    unsafe { ffi::php_dom_shim_free_temp_fragment(frag) };
                    return (std::ptr::null_mut(), false);
                }
                splice_node(o, frag, n, std::ptr::null_mut());
            }
            other => {
                let s = zstr_bytes(vm, &other);
                let c = cstr(&s);
                let t = unsafe { ffi::xmlNewDocText(docnode, c.as_ptr()) };
                if !t.is_null() {
                    splice_node(o, frag, t, std::ptr::null_mut());
                }
            }
        }
    }
    (frag, true)
}

/// `dom_parent_node_append` / `prepend` / `replace_children`.
pub fn parent_node_op(vm: &mut Vm, a: &mut CallArgs, op: ParentOp) -> Zval {
    let Some((o, parent)) = this_node_unset_err(vm) else {
        return Zval::Null;
    };
    if !check_node_list_types(vm, &o, a) {
        return Zval::Null;
    }
    let (single, temp) = convert_nodes(vm, &o, a, parent);
    if single.is_null() {
        return Zval::Null;
    }
    // prepend pre-inserts before the parent's first child; the other
    // operations always insert at the end
    let insertion_point = match op {
        ParentOp::Prepend if !node_children(parent).is_null() => node_children(parent),
        _ => std::ptr::null_mut(),
    };
    if !pre_insert_valid(vm, &o, parent, single, insertion_point) {
        if temp {
            unsafe { ffi::php_dom_shim_free_temp_fragment(single) };
        }
        return Zval::Null;
    }
    if let Some(d) = docref_of(&o) {
        d.bump();
    }
    if op == ParentOp::Replace {
        let mut c = node_children(parent);
        while !c.is_null() {
            let next = node_next(c);
            unsafe { ffi::xmlUnlinkNode(c) };
            c = next;
        }
    }
    splice_node(&o, parent, single, insertion_point);
    if temp {
        unsafe { ffi::php_dom_shim_free_temp_fragment(single) };
    }
    Zval::Null
}

pub fn parent_node_append(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    parent_node_op(vm, a, ParentOp::Append)
}
pub fn parent_node_prepend(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    parent_node_op(vm, a, ParentOp::Prepend)
}
pub fn parent_node_replace_children(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    parent_node_op(vm, a, ParentOp::Replace)
}

// ---- child-node (remove/before/after/replaceWith) --------------------------------------------

pub fn child_node_remove(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Null;
    };
    if node_parent(n).is_null() {
        throw_err(vm, &o, DomErr::NotFound);
        return Zval::Null;
    }
    unsafe { ffi::xmlUnlinkNode(n) };
    if let Some(doc) = docref_of(&o) {
        doc.bump();
    }
    Zval::Null
}

pub fn child_node_before(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    child_node_insert(vm, a, true)
}

pub fn child_node_after(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    child_node_insert(vm, a, false)
}

fn child_node_insert(vm: &mut Vm, a: &mut CallArgs, before: bool) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Null;
    };
    if !check_node_list_types(vm, &o, a) {
        return Zval::Null;
    }
    let parent = node_parent(n);
    if parent.is_null() {
        return Zval::Null;
    }
    // viablePreviousSibling / viableNextSibling: skip the nodes being moved
    let mut anchor = if before { node_prev(n) } else { node_next(n) };
    while !anchor.is_null()
        && a.iter()
            .any(|v| matches!(v.deref(), Zval::Obj(x) if node_of(&x) == Some(anchor)))
    {
        anchor = if before {
            node_prev(anchor)
        } else {
            node_next(anchor)
        };
    }
    let (frag, temp) = convert_nodes(vm, &o, a, parent);
    if frag.is_null() {
        return Zval::Null;
    }
    // the reference point is resolved after conversion: moving `this` into the
    // fragment can change the parent's first child
    let insertion_point = if before {
        if anchor.is_null() {
            node_children(parent)
        } else {
            node_next(anchor)
        }
    } else if anchor.is_null() {
        std::ptr::null_mut()
    } else {
        anchor
    };
    if !pre_insert_valid(vm, &o, parent, frag, insertion_point) {
        if temp {
            unsafe { ffi::php_dom_shim_free_temp_fragment(frag) };
        }
        return Zval::Null;
    }
    splice_node(&o, parent, frag, insertion_point);
    if temp {
        unsafe { ffi::php_dom_shim_free_temp_fragment(frag) };
    }
    Zval::Null
}

pub fn child_node_replace_with(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Null;
    };
    if !check_node_list_types(vm, &o, a) {
        return Zval::Null;
    }
    let parent = node_parent(n);
    if parent.is_null() {
        return Zval::Null;
    }
    // viableNextSibling: the first following sibling not in the list
    let mut viable_next = node_next(n);
    while !viable_next.is_null()
        && a.iter()
            .any(|v| matches!(v.deref(), Zval::Obj(x) if node_of(&x) == Some(viable_next)))
    {
        viable_next = node_next(viable_next);
    }
    let (frag, temp) = convert_nodes(vm, &o, a, parent);
    if frag.is_null() {
        return Zval::Null;
    }
    if !pre_insert_valid(vm, &o, parent, frag, viable_next) {
        if temp {
            unsafe { ffi::php_dom_shim_free_temp_fragment(frag) };
        }
        return Zval::Null;
    }
    // `dom_child_replace_with`: conversion may have moved the child into the
    // fragment (`$target->replaceWith($target, ...)`), in which case it stays.
    if node_parent(n) != frag {
        unsafe { ffi::xmlUnlinkNode(n) };
    }
    splice_node(&o, parent, frag, viable_next);
    if temp {
        unsafe { ffi::php_dom_shim_free_temp_fragment(frag) };
    }
    Zval::Null
}

// ---- DOMElement ------------------------------------------------------------------------------

fn this_element(vm: &mut Vm) -> Option<(ZObj, *mut ffi::xmlNode)> {
    let (o, n) = this_node_unset_err(vm)?;
    if node_type(n) != XML_ELEMENT_NODE {
        throw_err(vm, &o, DomErr::InvalidState);
        return None;
    }
    Some((o, n))
}

pub fn element_construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = arg_bytes(vm, a, 0);
    let value = arg_bytes(vm, a, 1);
    let uri = arg_opt_bytes(vm, a, 2).filter(|u| !u.is_empty());
    if !valid_name(&name) {
        throw_dom_err(vm, DomErr::InvalidCharacter, true);
        return Zval::Null;
    }
    // `DOMElement::__construct`: namespace handling applies only when a URI is
    // passed. Without one a prefix is a Namespace Error.
    let checked = match &uri {
        Some(uri) => document::check_qname(&name, Some(uri)),
        None => match name.iter().position(|&b| b == b':') {
            Some(i) if i != 0 => Err(DomErr::Namespace),
            _ => Ok((None, name.clone())),
        },
    };
    let (prefix, local) = match checked {
        Ok(v) => v,
        Err(e) => {
            throw_dom_err(vm, e, true);
            return Zval::Null;
        }
    };
    let ln = cstr(&local);
    let node = unsafe {
        ffi::xmlNewDocNode(
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            ln.as_ptr(),
            std::ptr::null(),
        )
    };
    if node.is_null() {
        throw_dom_err(vm, DomErr::InvalidState, true);
        return Zval::Null;
    }
    if let Some(uri) = &uri {
        let ns = document::get_ns(node, uri, prefix.as_deref(), false);
        if ns.is_null() {
            unsafe { ffi::xmlFreeNode(node) };
            throw_dom_err(vm, DomErr::Namespace, true);
            return Zval::Null;
        }
        unsafe { ffi::xmlSetNs(node, ns) };
    }
    if !value.is_empty() {
        let v = cstr(&value);
        unsafe { ffi::xmlNodeSetContent(node, v.as_ptr()) };
    }
    install_standalone_node(vm, &o, node);
    Zval::Null
}

/// `xmlNewText` etc. produce a node with no document; the wrapper owns no
/// `DocRef` document, so the node is freed when the wrapper dies
/// (shortcut: a standalone node is leaked, not freed, because it has no
/// document — upgrade if a test counts memory).
fn install_standalone_node(_vm: &mut Vm, o: &ZObj, node: *mut ffi::xmlNode) {
    o.native(|d: &mut NodeData| {
        d.node.set(node);
    });
    remember_object(node, o);
}

/// `dom_get_attribute_or_nsdecl`: a `xmlns`/`xmlns:prefix` name resolves to
/// the element's namespace declaration, which libxml2 does not expose as an
/// attribute. Returns the `xmlNsPtr` when the name is a declaration.
pub(crate) fn ns_decl_for(elem: *mut ffi::xmlNode, name: &[u8]) -> *mut ffi::xmlNs {
    let prefix = if name == b"xmlns" {
        None
    } else if let Some(prefix) = name.strip_prefix(b"xmlns:") {
        Some(prefix)
    } else {
        return std::ptr::null_mut();
    };
    ns_decl_by_prefix(elem, prefix)
}

fn ns_decl_by_prefix(elem: *mut ffi::xmlNode, prefix: Option<&[u8]>) -> *mut ffi::xmlNs {
    let mut ns = unsafe { ffi::php_dom_shim_node_ns_def(elem) };
    while !ns.is_null() {
        if ns_prefix(ns).as_deref() == prefix {
            return ns;
        }
        ns = unsafe { ffi::php_dom_shim_ns_next(ns) };
    }
    std::ptr::null_mut()
}

pub fn element_get_attribute(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Str(ZStr::empty());
    };
    let name = arg_bytes(vm, a, 0);
    if follows_spec(&o) {
        let attr = find_modern_attribute(n, &name);
        if attr.is_null() {
            return Zval::Null;
        }
        let mut free = 0;
        let p = unsafe { ffi::php_dom_shim_attr_value(attr, &mut free) };
        let v = xmlbytes(p as *const ffi::xmlChar);
        if free != 0 {
            unsafe { ffi::php_dom_shim_xml_free(p as *mut _) };
        }
        // the spec API returns null, the legacy one an empty string
        return match v {
            Some(v) => Zval::Str(ZStr::from_slice(&v)),
            None => Zval::Null,
        };
    }
    // legacy: a `xmlns*` name reads the namespace declaration's href
    let ns = ns_decl_for(n, &name);
    if !ns.is_null() {
        return match ns_href(ns) {
            Some(h) => Zval::Str(ZStr::from_slice(&h)),
            None => Zval::Str(ZStr::empty()),
        };
    }
    let attr = find_attribute(&o, n, &name);
    match if attr.is_null() {
        None
    } else {
        nodelist::attr_value(attr)
    } {
        Some(v) => Zval::Str(ZStr::from_slice(&v)),
        None => Zval::Str(ZStr::empty()),
    }
}

fn find_modern_attribute(element: ffi::xmlNodePtr, name: &[u8]) -> ffi::xmlAttrPtr {
    let name = name.split(|&byte| byte == 0).next().unwrap_or_default();
    let html = unsafe {
        ffi::php_dom_shim_ns_is_html(element) != 0
            && ffi::php_dom_shim_doc_is_html(ffi::php_dom_shim_node_doc(element)) != 0
    };
    let name = if html {
        std::borrow::Cow::Owned(name.to_ascii_lowercase())
    } else {
        std::borrow::Cow::Borrowed(name)
    };
    let mut attr = unsafe { ffi::php_dom_shim_node_properties(element) }.cast::<ffi::xmlAttr>();
    while !attr.is_null() {
        let node = attr.cast::<ffi::xmlNode>();
        let local = unsafe { CStr::from_ptr(ffi::php_dom_shim_node_name(node).cast()) };
        let ns = node_ns(node);
        let prefix = unsafe { ffi::php_dom_shim_ns_prefix(ns) };
        let candidate = if prefix.is_null() {
            Some(name.as_ref())
        } else {
            let prefix = unsafe { CStr::from_ptr(prefix.cast()) }.to_bytes();
            name.strip_prefix(prefix)
                .and_then(|rest| rest.strip_prefix(b":"))
        };
        if candidate == Some(local.to_bytes()) {
            return attr;
        }
        attr = unsafe { ffi::php_dom_shim_attr_next(attr) };
    }
    std::ptr::null_mut()
}

fn find_attribute(o: &ZObj, n: *mut ffi::xmlNode, name: &[u8]) -> ffi::xmlAttrPtr {
    let cname = cstr(name);
    if follows_spec(o) {
        find_modern_attribute(n, name)
    } else if let Some(split) = name.iter().position(|&byte| byte == b':')
        && split != 0
        && split + 1 < name.len()
    {
        let prefix = cstr(&name[..split]);
        let local = cstr(&name[split + 1..]);
        let ns = unsafe { ffi::xmlSearchNs(doc_of(o), n, prefix.as_ptr()) };
        if ns.is_null() {
            unsafe { ffi::xmlHasNsProp(n, cname.as_ptr(), std::ptr::null()) }
        } else {
            let uri = unsafe { ffi::php_dom_shim_ns_href(ns) };
            unsafe { ffi::xmlHasNsProp(n, local.as_ptr(), uri) }
        }
    } else {
        unsafe { ffi::xmlHasNsProp(n, cname.as_ptr(), std::ptr::null()) }
    }
}

/// `dom_get_attribute_or_nsdecl`: the legacy lookup also addresses an
/// `xmlns`/`xmlns:*` declaration, which is not an attribute node.
fn find_attribute_or_nsdecl(o: &ZObj, n: *mut ffi::xmlNode, name: &[u8]) -> *mut ffi::xmlNode {
    if follows_spec(o) {
        return find_modern_attribute(n, name).cast();
    }
    let cname = cstr(name);
    unsafe { ffi::php_dom_shim_get_attribute_or_nsdecl(n, cname.as_ptr()) }
}

/// `dom_remove_attribute`: namespace declarations are detached (and re-declared
/// where still referenced) instead of freed.
fn remove_attribute_or_nsdecl(n: *mut ffi::xmlNode, attr: *mut ffi::xmlNode) -> bool {
    match node_type(attr) {
        XML_NAMESPACE_DECL => {
            unsafe { ffi::php_dom_shim_remove_ns_decl_node(n, attr.cast()) };
            true
        }
        XML_ATTRIBUTE_NODE => remove_attribute_node(attr.cast()),
        _ => false,
    }
}

fn remove_attribute_node(attr: ffi::xmlAttrPtr) -> bool {
    if attr.is_null() || node_type(attr.cast()) != XML_ATTRIBUTE_NODE {
        return false;
    }
    let live = cached_object(attr.cast()).is_some();
    unsafe {
        if !live {
            preserve_attribute_children(attr);
        }
        ffi::xmlUnlinkNode(attr.cast());
        if !live {
            ffi::xmlFreeProp(attr);
        }
    }
    true
}

pub fn element_set_attribute(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Null;
    };
    let name = arg_bytes(vm, a, 0);
    let value = arg_bytes(vm, a, 1);
    if !valid_name(&name) {
        throw_err(vm, &o, DomErr::InvalidCharacter);
        return Zval::Null;
    }
    let modern = follows_spec(&o);
    let existing = find_attribute(&o, n, &name);
    let cval = cstr(&value);
    let attr = unsafe {
        preserve_attribute_children(existing);
        if modern && !existing.is_null() {
            ffi::xmlSetNsProp(
                n,
                ffi::php_dom_shim_attr_ns(existing),
                ffi::php_dom_shim_attr_name(existing),
                cval.as_ptr(),
            )
        } else if modern {
            let mut name = name;
            if ffi::php_dom_shim_ns_is_html(n) == 1
                && ffi::php_dom_shim_is_html_doc(doc_of(&o)) != 0
            {
                name.make_ascii_lowercase();
            }
            ffi::xmlSetNsProp(n, std::ptr::null_mut(), cstr(&name).as_ptr(), cval.as_ptr())
        } else {
            ffi::xmlSetProp(n, cstr(&name).as_ptr(), cval.as_ptr())
        }
    };
    mark_html_id(&o, attr);
    if let Some(d) = docref_of(&o) {
        d.bump();
    }
    if modern {
        return Zval::Null;
    }
    // `DOM_RET_OBJ(attr, intern)`: setAttribute hands back the attribute node
    if attr.is_null() {
        return Zval::Bool(false);
    }
    create_related(vm, attr as *mut ffi::xmlNode, &o)
}

pub fn element_remove_attribute(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Null;
    };
    let name = arg_bytes(vm, a, 0);
    let removed = remove_attribute_or_nsdecl(n, find_attribute_or_nsdecl(&o, n, &name));
    if removed && let Some(doc) = docref_of(&o) {
        doc.bump();
    }
    if follows_spec(&o) {
        Zval::Null
    } else {
        Zval::Bool(removed)
    }
}

pub fn element_has_attribute(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Bool(false);
    };
    let name = arg_bytes(vm, a, 0);
    if follows_spec(&o) {
        return Zval::Bool(!find_modern_attribute(n, &name).is_null());
    }
    if !ns_decl_for(n, &name).is_null() {
        return Zval::Bool(true);
    }
    let cname = cstr(&name);
    Zval::Bool(!unsafe { ffi::xmlHasProp(n, cname.as_ptr()) }.is_null())
}

pub fn element_get_attribute_ns(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Str(ZStr::empty());
    };
    let ns = arg_opt_bytes(vm, a, 0);
    let name = arg_bytes(vm, a, 1);
    let modern = follows_spec(&o);
    match attribute_ns_value(n, ns.as_deref(), &name, modern) {
        Some(value) => bstr(&value),
        None if modern => Zval::Null,
        None => bstr(b""),
    }
}

fn attribute_ns_value(
    n: *mut ffi::xmlNode,
    ns: Option<&[u8]>,
    name: &[u8],
    modern: bool,
) -> Option<Vec<u8>> {
    let cname = cstr(name);
    let href = ns.filter(|uri| !modern || !uri.is_empty()).map(cstr);
    let href_ptr = href.as_ref().map_or(std::ptr::null(), |uri| uri.as_ptr());
    let p = unsafe { ffi::xmlGetNsProp(n, cname.as_ptr(), href_ptr) };
    let v = xmlbytes(p);
    if !p.is_null() {
        unsafe { ffi::php_dom_shim_xml_free(p as *mut _) };
    }
    if v.is_none() && !modern && ns == Some(b"http://www.w3.org/2000/xmlns/") {
        return ns_href(unsafe { ffi::php_dom_shim_get_nsdecl(n, cname.as_ptr()) });
    }
    v
}

pub fn element_set_attribute_ns(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Null;
    };
    let uri = arg_opt_bytes(vm, a, 0).filter(|uri| !follows_spec(&o) || !uri.is_empty());
    let qname = arg_bytes(vm, a, 1);
    let value = arg_bytes(vm, a, 2);
    let checked = if follows_spec(&o) {
        document::validate_and_extract(&qname, uri.as_deref())
    } else {
        document::check_qname(&qname, uri.as_deref())
    };
    let (prefix, local) = match checked {
        Ok(v) => v,
        Err(e) => {
            throw_err(vm, &o, e);
            return Zval::Null;
        }
    };
    let lname = cstr(&local);
    let cval = cstr(&value);
    match &uri {
        Some(uri) if follows_spec(&o) => {
            let uri_text = String::from_utf8_lossy(uri);
            let prefix_text = prefix.as_deref().map(String::from_utf8_lossy);
            let ns = html5::document_namespace(doc_of(&o), &uri_text, prefix_text.as_deref());
            let href = cstr(uri);
            if ns.is_null() {
                throw_err(vm, &o, DomErr::Namespace);
                return Zval::Null;
            }
            unsafe {
                preserve_attribute_children(ffi::xmlHasNsProp(n, lname.as_ptr(), href.as_ptr()));
                ffi::xmlSetNsProp(n, ns, lname.as_ptr(), cval.as_ptr());
            }
        }
        Some(uri) => {
            let curi = cstr(uri);
            let cprefix = prefix.as_ref().map(|p| cstr(p));
            let r = unsafe {
                ffi::php_dom_shim_set_attribute_ns_legacy(
                    n,
                    curi.as_ptr(),
                    cprefix.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
                    lname.as_ptr(),
                    cval.as_ptr(),
                    preserve_attribute_children,
                )
            };
            if r != 0 {
                throw_err(vm, &o, DomErr::Namespace);
                return Zval::Null;
            }
        }
        None => {
            // `dom_set_attribute_ns_legacy`'s no-namespace arm checks the name
            // as a `Name`, and a bad one is always an exception
            if !follows_spec(&o) && !valid_name(&local) {
                throw_dom_err(vm, DomErr::InvalidCharacter, true);
                return Zval::Null;
            }
            let attr = unsafe {
                preserve_attribute_children(ffi::xmlHasNsProp(n, lname.as_ptr(), std::ptr::null()));
                if follows_spec(&o) {
                    ffi::xmlSetNsProp(n, std::ptr::null_mut(), lname.as_ptr(), cval.as_ptr())
                } else {
                    ffi::xmlSetProp(n, lname.as_ptr(), cval.as_ptr())
                }
            };
            mark_html_id(&o, attr);
        }
    }
    if let Some(d) = docref_of(&o) {
        d.bump();
    }
    Zval::Null
}

pub fn element_remove_attribute_ns(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Null;
    };
    let uri = arg_opt_bytes(vm, a, 0);
    let raw_name = arg_bytes(vm, a, 1);
    let name = cstr(&raw_name);
    let href = uri
        .as_deref()
        .filter(|uri| !follows_spec(&o) || !uri.is_empty())
        .map(cstr);
    let href = href.as_ref().map_or(std::ptr::null(), |uri| uri.as_ptr());
    let attr = unsafe { ffi::xmlHasNsProp(n, name.as_ptr(), href) };
    if !follows_spec(&o) {
        // `dom_eliminate_ns`: the name is a prefix (or empty for the
        // default declaration), not a qualified name
        let ns = unsafe { ffi::php_dom_shim_get_nsdecl(n, name.as_ptr()) };
        if !ns.is_null() {
            let same = match (uri.as_deref(), ns_href(ns)) {
                (None, None) => true,
                (Some(a), Some(b)) => a == b,
                _ => false,
            };
            if !same {
                return Zval::Null;
            }
            unsafe { ffi::php_dom_shim_eliminate_ns(n, ns) };
            if let Some(doc) = docref_of(&o) {
                doc.bump();
            }
        }
    }
    if remove_attribute_node(attr)
        && let Some(doc) = docref_of(&o)
    {
        doc.bump();
    }
    Zval::Null
}

pub fn element_has_attribute_ns(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Bool(false);
    };
    let uri = arg_opt_bytes(vm, a, 0);
    let name = arg_bytes(vm, a, 1);
    Zval::Bool(attribute_ns_value(n, uri.as_deref(), &name, follows_spec(&o)).is_some())
}

pub fn element_get_attribute_node(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Null;
    };
    let name = arg_bytes(vm, a, 0);
    let modern = follows_spec(&o);
    // a `xmlns*` name yields a DOMNameSpaceNode (`php_dom_create_fake_namespace_decl`)
    if !modern {
        let ns = ns_decl_for(n, &name);
        if !ns.is_null() {
            let Some(d) = docref_of(&o) else {
                return Zval::Null;
            };
            let namespace = super::node::create_namespace_node(vm, ns, Zval::Obj(o.clone()), d);
            if !matches!(namespace, Zval::Null) {
                return namespace;
            }
        }
    }
    let attr = find_attribute(&o, n, &name);
    if attr.is_null() {
        return if modern {
            Zval::Null
        } else {
            Zval::Bool(false)
        };
    }
    let Some(d) = docref_of(&o) else {
        return Zval::Null;
    };
    create_object_in(vm, attr as *mut ffi::xmlNode, d)
}

pub fn element_get_attribute_node_ns(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Null;
    };
    let uri = arg_opt_bytes(vm, a, 0);
    let name = arg_bytes(vm, a, 1);
    let modern = follows_spec(&o);
    let href = uri.as_deref().filter(|uri| !modern || !uri.is_empty());
    let cname = cstr(&name);
    let chref = href.map(cstr);
    let attr = unsafe {
        ffi::xmlHasNsProp(
            n,
            cname.as_ptr(),
            chref.as_ref().map_or(std::ptr::null(), |h| h.as_ptr()),
        )
    };
    if attr.is_null() {
        // legacy: an XMLNS namespace name addresses a declaration
        if !modern && uri.as_deref() == Some(b"http://www.w3.org/2000/xmlns/") {
            let prefix = if name.is_empty() {
                None
            } else {
                Some(name.as_slice())
            };
            let ns = ns_decl_by_prefix(n, prefix);
            if ns.is_null() {
                return Zval::Null;
            }
            let Some(d) = docref_of(&o) else {
                return Zval::Null;
            };
            return super::node::create_namespace_node(vm, ns, Zval::Obj(o.clone()), d);
        }
        return Zval::Null;
    }
    let Some(d) = docref_of(&o) else {
        return Zval::Null;
    };
    create_object_in(vm, attr as *mut ffi::xmlNode, d)
}

pub fn element_set_attribute_node(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Null;
    };
    let Zval::Obj(attr_obj) = arg(a, 0) else {
        return Zval::Null;
    };
    let Some(attr) = node_of(&attr_obj) else {
        return Zval::Null;
    };
    if node_type(attr) != XML_ATTRIBUTE_NODE {
        throw_err(vm, &o, DomErr::InvalidState);
        return Zval::Null;
    }
    let modern = follows_spec(&o);
    let parent = unsafe { ffi::php_dom_shim_attr_parent(attr as *mut ffi::xmlAttr) };
    let adoc = unsafe { ffi::php_dom_shim_node_doc(attr) };
    let pdoc = doc_of(&o);
    if modern {
        // `dom_element_set_attribute_node_common`: an attached attribute
        // belongs to this element or nothing; a stray one is adopted
        if !parent.is_null() && parent != n {
            throw_err(vm, &o, DomErr::InuseAttribute);
            return Zval::Null;
        }
        if adoc != pdoc
            && !pdoc.is_null()
            && let (Some(source), Some(target)) = (docref_of(&attr_obj), docref_of(&o))
        {
            adopt_modern_node(attr, &source, &target);
        }
    } else if !adoc.is_null() && adoc != pdoc {
        throw_err(vm, &o, DomErr::WrongDocument);
        return Zval::Null;
    }
    // `Dom\Element::setAttributeNode` is an implementation alias of
    // `setAttributeNodeNS`; only legacy `setAttributeNode` replaces across
    // namespaces.
    let use_ns = follows_spec(&o)
        || vm
            .current_function_name()
            .to_ascii_lowercase()
            .ends_with("setattributenodens");
    let existing = unsafe { ffi::php_dom_shim_find_existing_attr(n, attr, i32::from(use_ns)) }
        as *mut ffi::xmlNode;
    // a DTD default declaration is not a replaceable attribute
    let existing = if !existing.is_null() && node_type(existing) == XML_ATTRIBUTE_DECL {
        std::ptr::null_mut()
    } else {
        existing
    };
    if !existing.is_null() {
        if cached_object(existing).is_some_and(|old| node_of(&old) == Some(attr)) {
            return Zval::Null;
        }
        unsafe { ffi::xmlUnlinkNode(existing) };
    }
    if !parent.is_null() {
        unsafe { ffi::xmlUnlinkNode(attr) };
    }
    if adoc.is_null()
        && !pdoc.is_null()
        && let Some(d) = docref_of(&o)
    {
        adopt_docref(attr, &d);
    }
    let attached = unsafe { ffi::xmlAddChild(n, attr) };
    if !modern {
        unsafe { ffi::php_dom_shim_reconcile_attribute_ns_after_insertion(attached.cast()) };
    }
    mark_html_id(&o, attached.cast());
    if let Some(d) = docref_of(&o) {
        d.bump();
    }
    // returns the attribute it replaced, if any
    match cached_object(existing) {
        Some(old) if !existing.is_null() => Zval::Obj(old),
        _ if !existing.is_null() => create_related(vm, existing, &o),
        _ => Zval::Null,
    }
}

pub fn element_remove_attribute_node(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Null;
    };
    let Zval::Obj(attr_obj) = arg(a, 0) else {
        return Zval::Null;
    };
    let Some(attr) = node_of(&attr_obj) else {
        return Zval::Null;
    };
    if node_type(attr) != XML_ATTRIBUTE_NODE {
        throw_err(vm, &o, DomErr::NotFound);
        return Zval::Null;
    }
    if unsafe { ffi::php_dom_shim_attr_parent(attr as *mut ffi::xmlAttr) } != n {
        throw_err(vm, &o, DomErr::NotFound);
        return Zval::Null;
    }
    unsafe { ffi::xmlUnlinkNode(attr) };
    if let Some(d) = docref_of(&o) {
        d.bump();
    }
    Zval::Obj(attr_obj)
}

pub fn element_get_attribute_names(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::arr(crate::array::ZArray::new());
    };
    let mut a = unsafe { ffi::php_dom_shim_node_properties(n) } as *mut ffi::xmlAttr;
    let mut out = crate::array::ZArray::new();
    if !follows_spec(&o) {
        let mut ns = unsafe { ffi::php_dom_shim_node_ns_def(n) };
        while !ns.is_null() {
            let mut name = b"xmlns".to_vec();
            if let Some(prefix) = ns_prefix(ns) {
                name.push(b':');
                name.extend_from_slice(&prefix);
            }
            out.push(bstr(&name));
            ns = unsafe { ffi::php_dom_shim_ns_next(ns) };
        }
    }
    while !a.is_null() {
        out.push(bstr(&qualified_name(a.cast(), false)));
        a = unsafe { ffi::php_dom_shim_attr_next(a) };
    }
    Zval::arr(out)
}

pub fn element_get_elements_by_tag_name(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    // `dom_element_get_elements_by_tag_name` only reads `DOM_GET_THIS_INTERN`
    // and uses it as the map's base object, so a Document is a valid `this`
    // (its descendants are every element in the document).
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Null;
    };
    let name = arg_bytes(vm, a, 0);
    if name.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    // `Dom\Element::getElementsByTagName` also returns an HTMLCollection
    nodelist::new_collection_list(vm, &o, n, ListKind::TagName(name, follows_spec(&o)))
}

pub fn element_get_elements_by_tag_name_ns(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Null;
    };
    let ns = Some(arg_opt_bytes(vm, a, 0).unwrap_or_default());
    let local = arg_bytes(vm, a, 1);
    if ns.as_ref().is_some_and(|uri| uri.contains(&0)) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    if local.contains(&0) {
        vm.arg_value_error(2, "must not contain any null bytes");
        return Zval::Null;
    }
    nodelist::new_collection_list(vm, &o, n, ListKind::TagNameNs(ns, local))
}

pub fn element_toggle_attribute(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Bool(false);
    };
    let mut name = arg_bytes(vm, a, 0);
    let force = match arg(a, 1) {
        Zval::Null => None,
        v => Some(crate::vm::ops::truthy(&v)),
    };
    // HTML documents lowercase the name (legacy: element without a namespace,
    // modern: element in the XHTML namespace)
    if node_type(doc_of(&o).cast()) == XML_HTML_DOCUMENT_NODE
        && ((node_ns(n).is_null() && !follows_spec(&o))
            || node_ns_href(n).as_deref() == Some(b"http://www.w3.org/1999/xhtml"))
    {
        name.make_ascii_lowercase();
    }
    if !valid_name(&name) {
        throw_err(vm, &o, DomErr::InvalidCharacter);
        return Zval::Null;
    }
    let attr = find_attribute_or_nsdecl(&o, n, &name);
    if !attr.is_null() {
        if force == Some(true) {
            return Zval::Bool(true);
        }
        let ret = !remove_attribute_or_nsdecl(n, attr);
        if let Some(d) = docref_of(&o) {
            d.bump();
        }
        return Zval::Bool(ret);
    }
    if force == Some(false) {
        return Zval::Bool(false);
    }
    let cname = cstr(&name);
    if follows_spec(&o) {
        unsafe { ffi::xmlSetNsProp(n, std::ptr::null_mut(), cname.as_ptr(), std::ptr::null()) };
    } else if let Some(prefix) = name.strip_prefix(b"xmlns:") {
        let cp = cstr(prefix);
        unsafe { ffi::xmlNewNs(n, c"".as_ptr().cast(), cp.as_ptr()) };
    } else if name == b"xmlns" {
        unsafe { ffi::xmlNewNs(n, c"".as_ptr().cast(), std::ptr::null()) };
    } else {
        unsafe { ffi::xmlSetProp(n, cname.as_ptr(), c"".as_ptr().cast()) };
    }
    if let Some(d) = docref_of(&o) {
        d.bump();
    }
    Zval::Bool(true)
}

fn mark_html_id(owner: &ZObj, attr: ffi::xmlAttrPtr) {
    if !attr.is_null()
        && follows_spec(owner)
        && node_type(doc_of(owner).cast()) == XML_HTML_DOCUMENT_NODE
        && node_ns(attr.cast()).is_null()
        && node_name_bytes(attr.cast()) == b"id"
    {
        unsafe { ffi::php_dom_shim_attr_set_atype(attr, 2) };
    }
}

pub(super) fn mark_attribute_id(owner: &ZObj, attr: ffi::xmlAttrPtr, enabled: bool) {
    let is_id = unsafe { ffi::php_dom_shim_attr_atype(attr) == 2 };
    if enabled != is_id {
        unsafe {
            if !enabled {
                ffi::xmlRemoveID(doc_of(owner), attr);
            }
            ffi::php_dom_shim_attr_set_atype(attr, if enabled { 2 } else { 0 });
        }
    }
    if let Some(doc) = docref_of(owner) {
        doc.bump();
    }
}

fn set_id_impl(vm: &mut Vm, attr_name: &[u8], ns: Option<&[u8]>, enabled: bool) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Null;
    };
    let cname = cstr(attr_name);
    let attr = match ns {
        Some(u) if !(u.is_empty() && follows_spec(&o)) => {
            let href = cstr(u);
            unsafe { ffi::xmlHasNsProp(n, cname.as_ptr(), href.as_ptr()) }
        }
        _ => unsafe { ffi::xmlHasNsProp(n, cname.as_ptr(), std::ptr::null()) },
    };
    if attr.is_null() || node_type(attr.cast()) == XML_ATTRIBUTE_DECL {
        throw_err(vm, &o, DomErr::NotFound);
        return Zval::Null;
    }
    mark_attribute_id(&o, attr, enabled);
    Zval::Null
}

pub fn element_set_id_attribute(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = arg_bytes(vm, a, 0);
    set_id_impl(vm, &name, None, crate::vm::ops::truthy(&arg(a, 1)))
}

pub fn element_set_id_attribute_ns(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let uri = arg_opt_bytes(vm, a, 0);
    let name = arg_bytes(vm, a, 1);
    set_id_impl(
        vm,
        &name,
        uri.as_deref(),
        crate::vm::ops::truthy(&arg(a, 2)),
    )
}

pub fn element_set_id_attribute_node(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Null;
    };
    let Zval::Obj(attr_obj) = arg(a, 0) else {
        return Zval::Null;
    };
    let Some(attr) = node_of(&attr_obj) else {
        return Zval::Null;
    };
    if node_parent(attr) != n {
        throw_err(vm, &o, DomErr::NotFound);
        return Zval::Null;
    }
    mark_attribute_id(&o, attr.cast(), crate::vm::ops::truthy(&arg(a, 1)));
    Zval::Null
}

/// The `where` argument: legacy takes a string, the modern classes an
/// `AdjacentPosition` enum.
fn adjacent_where(vm: &mut Vm, a: &CallArgs) -> Vec<u8> {
    match arg(a, 0) {
        Zval::Obj(o) => crate::builtins::enums::case_name(&o)
            .as_bytes()
            .to_ascii_lowercase(),
        _ => arg_bytes(vm, a, 0).to_ascii_lowercase(),
    }
}

/// `php_dom_adopt_node` (ext/dom/document.c): move `node` into `o`'s document.
fn adopt_adjacent(o: &ZObj, node_obj: Option<&ZObj>, node: *mut ffi::xmlNode) {
    let newdoc = doc_of(o);
    let old = unsafe { ffi::php_dom_shim_node_doc(node) };
    if old == newdoc {
        if !old.is_null() {
            unsafe { ffi::xmlUnlinkNode(node) };
        }
        return;
    }
    match (node_obj.and_then(docref_of), docref_of(o)) {
        (Some(source), Some(target)) => {
            if target.modern.get() {
                adopt_modern_node(node, &source, &target);
            } else {
                unsafe {
                    ffi::xmlDOMWrapAdoptNode(
                        std::ptr::null_mut(),
                        old,
                        node,
                        target.ptr(),
                        std::ptr::null_mut(),
                        0,
                    );
                }
                transfer_docref(node, &source, &target);
            }
            source.bump();
            target.bump();
        }
        // a fresh text node has no wrapper of its own
        (_, Some(target)) => {
            unsafe { ffi::xmlSetTreeDoc(node, target.ptr()) };
            adopt_docref(node, &target);
        }
        _ => {}
    }
}

/// `dom_insert_adjacent` (ext/dom/element.c): adopt and insert `other`
/// relative to `n`. `None` means nothing was inserted.
fn insert_adjacent_at(
    vm: &mut Vm,
    o: &ZObj,
    n: *mut ffi::xmlNode,
    where_: &[u8],
    other: *mut ffi::xmlNode,
    other_obj: Option<&ZObj>,
) -> Option<()> {
    let (parent, before) = match where_ {
        b"beforebegin" | b"afterend" => {
            let parent = node_parent(n);
            if parent.is_null() {
                return None;
            }
            if where_ == b"beforebegin" {
                (parent, n)
            } else {
                (parent, node_next(n))
            }
        }
        b"afterbegin" => (n, node_children(n)),
        b"beforeend" => (n, std::ptr::null_mut()),
        _ => {
            throw_err(vm, o, DomErr::Syntax);
            return None;
        }
    };
    if !pre_insert_valid_ex(vm, o, parent, other, before, false) {
        return None;
    }
    if other != n {
        adopt_adjacent(o, other_obj, other);
    }
    splice_node(o, parent, other, before);
    if let Some(d) = docref_of(o) {
        d.bump();
    }
    Some(())
}

pub fn element_insert_adjacent_element(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Null;
    };
    let Zval::Obj(other_obj) = arg(a, 1) else {
        return Zval::Null;
    };
    let Some(other) = node_of(&other_obj) else {
        return Zval::Null;
    };
    let where_ = adjacent_where(vm, a);
    match insert_adjacent_at(vm, &o, n, &where_, other, Some(&other_obj)) {
        Some(()) => Zval::Obj(other_obj),
        None => Zval::Null,
    }
}

pub fn element_insert_adjacent_text(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Null;
    };
    let where_ = adjacent_where(vm, a);
    let content = arg_bytes(vm, a, 1);
    let c = cstr(&content);
    let node = unsafe { ffi::xmlNewDocTextLen(doc_of(&o), c.as_ptr(), content.len() as c_int) };
    if node.is_null() {
        throw_err(vm, &o, DomErr::InvalidState);
        return Zval::Null;
    }
    if insert_adjacent_at(vm, &o, n, &where_, node, None).is_none() {
        unsafe { ffi::xmlFreeNode(node) };
    }
    Zval::Null
}

pub fn element_insert_adjacent_html(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((owner, node)) = this_element(vm) else {
        return Zval::Null;
    };
    let Zval::Obj(position) = arg(a, 0) else {
        return Zval::Null;
    };
    let parent = node_parent(node);
    let (target, before) = match crate::builtins::enums::case_name(&position).as_bytes() {
        b"BeforeBegin" => (parent, node),
        b"AfterEnd" => (parent, node_next(node)),
        b"AfterBegin" => (node, node_children(node)),
        b"BeforeEnd" => (node, std::ptr::null_mut()),
        _ => return Zval::Null,
    };
    if target.is_null()
        || matches!(
            node_type(target),
            XML_DOCUMENT_NODE | XML_HTML_DOCUMENT_NODE
        )
    {
        throw_err(vm, &owner, DomErr::NoModificationAllowed);
        return Zval::Null;
    }
    let bytes = arg_bytes(vm, a, 1);
    let doc = doc_of(&owner);
    let html = node_type(doc.cast()) == XML_HTML_DOCUMENT_NODE;
    let fragment = if html {
        let context = if node_type(target) != XML_ELEMENT_NODE
            || (node_name_bytes(target) == b"html"
                && node_ns_href(target).as_deref() == Some(b"http://www.w3.org/1999/xhtml"))
        {
            std::ptr::null_mut()
        } else {
            target
        };
        html5::parse_fragment(doc, context, &bytes, false)
    } else {
        super::parse_xml_fragment(doc, target, &bytes)
    };
    let Some(fragment) = fragment else {
        if html {
            throw_err(vm, &owner, DomErr::InvalidState);
        } else {
            throw_err_msg(
                vm,
                &owner,
                DomErr::Syntax,
                "XML fragment is not well-formed",
            );
        }
        return Zval::Null;
    };
    splice_node(&owner, target, fragment, before);
    unsafe { ffi::xmlFreeNode(fragment) };
    if let Some(doc) = docref_of(&owner) {
        doc.bump();
    }
    Zval::Null
}

// ---- DOMAttr ---------------------------------------------------------------------------------

/// `Dom\Node::__construct`: the modern node classes are only created by the
/// document factories.
pub fn modern_node_construct(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    vm.plain_error(format!(
        "Cannot directly construct {}, use document methods instead",
        o.class_name().c_str()
    ));
    Zval::Null
}

pub fn attr_construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = arg_bytes(vm, a, 0);
    let value = arg_bytes(vm, a, 1);
    if !valid_name(&name) {
        throw_dom_err(vm, DomErr::InvalidCharacter, true);
        return Zval::Null;
    }
    let cname = cstr(&name);
    let cval = cstr(&value);
    let attr = unsafe { ffi::xmlNewProp(std::ptr::null_mut(), cname.as_ptr(), cval.as_ptr()) };
    if attr.is_null() {
        throw_dom_err(vm, DomErr::InvalidState, true);
        return Zval::Null;
    }
    install_standalone_node(vm, &o, attr as *mut ffi::xmlNode);
    Zval::Null
}

pub fn attr_is_id(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((_, node)) = this_node_unset_err(vm) else {
        return Zval::Bool(false);
    };
    Zval::Bool(unsafe { ffi::php_dom_shim_attr_atype(node.cast()) } == 2)
}

// ---- character data / text / comment ----------------------------------------------------------

fn this_char_data(vm: &mut Vm) -> Option<(ZObj, *mut ffi::xmlNode)> {
    this_node_unset_err(vm)
}

/// `xmlUTF8Strlen`: character offsets, counting every non-continuation byte.
fn utf8_char_len(s: &[u8]) -> u32 {
    s.iter().filter(|&&c| c & 0xC0 != 0x80).count() as u32
}

/// Byte index of the `chars`-th (0-based) UTF-8 character.
fn utf8_byte_at(s: &[u8], chars: u32) -> usize {
    let mut seen = 0;
    for (i, &c) in s.iter().enumerate() {
        if c & 0xC0 != 0x80 {
            if seen == chars {
                return i;
            }
            seen += 1;
        }
    }
    s.len()
}

/// `dom_convert_number_unsigned`: the modern API wraps negative counts through
/// `unsigned int`, the legacy one raises IndexSize.
fn cd_unsigned(vm: &mut Vm, o: &ZObj, v: i64) -> Option<u32> {
    if v > i32::MAX as i64 {
        throw_err(vm, o, DomErr::IndexSize);
        return None;
    }
    if v < 0 && !follows_spec(o) {
        throw_err(vm, o, DomErr::IndexSize);
        return None;
    }
    Some(v as u32)
}

pub fn cd_append_data(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_char_data(vm) else {
        return Zval::Bool(false);
    };
    let data = arg_bytes(vm, a, 0);
    let c = cstr(&data);
    unsafe { ffi::xmlTextConcat(n, c.as_ptr(), data.len() as c_int) };
    if follows_spec(&o) {
        Zval::Null
    } else {
        Zval::Bool(true)
    }
}

pub fn cd_substring_data(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_char_data(vm) else {
        return Zval::Bool(false);
    };
    let (Some(offset), Some(count)) = (
        cd_unsigned(vm, &o, arg_long(a, 0)),
        cd_unsigned(vm, &o, arg_long(a, 1)),
    ) else {
        return Zval::Bool(false);
    };
    let content = node_content_bytes(n);
    let len = utf8_char_len(&content);
    if offset > len {
        throw_err(vm, &o, DomErr::IndexSize);
        return Zval::Bool(false);
    }
    let count = count.min(len - offset);
    let start = utf8_byte_at(&content, offset);
    let end = utf8_byte_at(&content, offset + count);
    Zval::Str(ZStr::from_slice(&content[start..end]))
}

pub fn cd_insert_data(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_char_data(vm) else {
        return Zval::Bool(false);
    };
    let Some(offset) = cd_unsigned(vm, &o, arg_long(a, 0)) else {
        return Zval::Bool(false);
    };
    let data = arg_bytes(vm, a, 1);
    let mut content = node_content_bytes(n);
    if offset > utf8_char_len(&content) {
        throw_err(vm, &o, DomErr::IndexSize);
        return Zval::Bool(false);
    }
    let at = utf8_byte_at(&content, offset);
    content.splice(at..at, data);
    let c = cstr(&content);
    unsafe { ffi::xmlNodeSetContent(n, c.as_ptr()) };
    if follows_spec(&o) {
        Zval::Null
    } else {
        Zval::Bool(true)
    }
}

pub fn cd_delete_data(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_char_data(vm) else {
        return Zval::Bool(false);
    };
    if arg_long(a, 0) < 0 {
        throw_err(vm, &o, DomErr::IndexSize);
        return Zval::Bool(false);
    }
    let (Some(offset), Some(count)) = (
        cd_unsigned(vm, &o, arg_long(a, 0)),
        cd_unsigned(vm, &o, arg_long(a, 1)),
    ) else {
        return Zval::Bool(false);
    };
    let mut content = node_content_bytes(n);
    let len = utf8_char_len(&content);
    if offset > len {
        throw_err(vm, &o, DomErr::IndexSize);
        return Zval::Bool(false);
    }
    let count = count.min(len - offset);
    let start = utf8_byte_at(&content, offset);
    let end = utf8_byte_at(&content, offset + count);
    content.drain(start..end);
    let c = cstr(&content);
    unsafe { ffi::xmlNodeSetContent(n, c.as_ptr()) };
    if follows_spec(&o) {
        Zval::Null
    } else {
        Zval::Bool(true)
    }
}

pub fn cd_replace_data(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_char_data(vm) else {
        return Zval::Bool(false);
    };
    if arg_long(a, 0) < 0 {
        throw_err(vm, &o, DomErr::IndexSize);
        return Zval::Bool(false);
    }
    let (Some(offset), Some(count)) = (
        cd_unsigned(vm, &o, arg_long(a, 0)),
        cd_unsigned(vm, &o, arg_long(a, 1)),
    ) else {
        return Zval::Bool(false);
    };
    let data = arg_bytes(vm, a, 2);
    let mut content = node_content_bytes(n);
    let len = utf8_char_len(&content);
    if offset > len {
        throw_err(vm, &o, DomErr::IndexSize);
        return Zval::Bool(false);
    }
    let count = count.min(len - offset);
    let start = utf8_byte_at(&content, offset);
    let end = utf8_byte_at(&content, offset + count);
    content.splice(start..end, data);
    let c = cstr(&content);
    unsafe { ffi::xmlNodeSetContent(n, c.as_ptr()) };
    if follows_spec(&o) {
        Zval::Null
    } else {
        Zval::Bool(true)
    }
}

pub fn text_construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    // `DOMText::__construct` takes an optional value; omitting it leaves the
    // node content NULL, which is not the same as an empty string. The declared
    // `= ""` default is pushed into `a`, so count the caller's arguments.
    let data = (vm.frame().num_args > 0).then(|| arg_bytes(vm, a, 0));
    let c = data.as_deref().map(cstr);
    let node = unsafe { ffi::xmlNewText(c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr())) };
    if node.is_null() {
        throw_dom_err(vm, DomErr::InvalidState, true);
        return Zval::Null;
    }
    install_standalone_node(vm, &o, node);
    Zval::Null
}

pub fn comment_construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    // `DOMComment::__construct` takes an optional value (see text_construct).
    let data = (vm.frame().num_args > 0).then(|| arg_bytes(vm, a, 0));
    let c = data.as_deref().map(cstr);
    let node = unsafe { ffi::xmlNewComment(c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr())) };
    if node.is_null() {
        throw_dom_err(vm, DomErr::InvalidState, true);
        return Zval::Null;
    }
    install_standalone_node(vm, &o, node);
    Zval::Null
}

pub fn cdata_construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let data = arg_bytes(vm, a, 0);
    let node =
        unsafe { ffi::xmlNewCDataBlock(std::ptr::null_mut(), data.as_ptr(), data.len() as c_int) };
    if node.is_null() {
        throw_dom_err(vm, DomErr::InvalidState, true);
        return Zval::Null;
    }
    install_standalone_node(vm, &o, node);
    Zval::Null
}

pub fn text_split_text(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Bool(false);
    };
    let offset = arg_long(a, 0);
    if offset < 0 {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Bool(false);
    }
    let content = node_content_bytes(n);
    if offset > i32::MAX as i64 || offset > utf8_char_len(&content) as i64 {
        if follows_spec(&o) {
            throw_dom_err(vm, DomErr::IndexSize, true);
        }
        return Zval::Bool(false);
    }
    let at = utf8_byte_at(&content, offset as u32);
    let (head, tail) = content.split_at(at);
    let ch = cstr(head);
    unsafe { ffi::xmlNodeSetContent(n, ch.as_ptr()) };
    let docp = doc_of(&o);
    let ct = cstr(tail);
    let newnode = unsafe { ffi::xmlNewDocText(docp, ct.as_ptr()) };
    // text.c:143 -- only a node that already has a parent gets the sibling;
    // xmlAddNextSibling on a parentless node frees it, leaving `nnode` dangling
    if !node_parent(n).is_null() {
        // Zend flips the type to element so libxml2's merge does not absorb
        // the new node into the one being split
        unsafe {
            ffi::php_dom_shim_set_node_type(newnode, XML_ELEMENT_NODE);
            ffi::xmlAddNextSibling(n, newnode);
            ffi::php_dom_shim_set_node_type(newnode, XML_TEXT_NODE);
        }
    }
    let Some(d) = docref_of(&o) else {
        return Zval::Bool(false);
    };
    create_object_in(vm, newnode, d)
}

pub fn text_is_whitespace(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((_o, n)) = this_node_unset_err(vm) else {
        return Zval::Bool(false);
    };
    Zval::Bool(unsafe { ffi::xmlIsBlankNode(n) } == 1)
}

// ---- fragment / PI / entity reference ---------------------------------------------------------

pub fn fragment_construct(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let node = unsafe { ffi::xmlNewDocFragment(std::ptr::null_mut()) };
    install_standalone_node(vm, &o, node);
    Zval::Null
}

pub fn fragment_append_xml(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Bool(false);
    };
    if is_read_only(n) {
        throw_err(vm, &o, DomErr::NoModificationAllowed);
        return Zval::Bool(false);
    }
    let data = arg_bytes(vm, a, 0);
    // parse as a fragment: wrap in a container, move the children over
    let mut wrapped = b"<php-rs-fragment>".to_vec();
    wrapped.extend_from_slice(&data);
    wrapped.extend_from_slice(b"</php-rs-fragment>");
    let (parsed, errors) = document::parse(
        vm,
        &DocProps::default(),
        LoadMode::String,
        &wrapped,
        0,
        false,
    );
    let func = vm.current_function_name();
    document::emit_parse_errors(vm, &func, &errors);
    let Some(docp) = parsed else {
        return Zval::Bool(false);
    };
    let target_doc = doc_of(&o);
    let root = unsafe { ffi::xmlDocGetRootElement(docp) };
    if !root.is_null() {
        let mut c = node_children(root);
        while !c.is_null() {
            let next = node_next(c);
            let copied = unsafe {
                if !target_doc.is_null() {
                    ffi::xmlDocCopyNode(c, target_doc, 1)
                } else {
                    ffi::xmlCopyNode(c, 1)
                }
            };
            if !copied.is_null() {
                unsafe { ffi::xmlAddChild(n, copied) };
            }
            c = next;
        }
    }
    unsafe { ffi::xmlFreeDoc(docp) };
    let _ = o;
    Zval::Bool(true)
}

pub fn pi_construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let target = arg_bytes(vm, a, 0);
    let has_data = vm.frames.last().is_some_and(|frame| frame.num_args >= 2);
    let data = has_data.then(|| arg_bytes(vm, a, 1));
    if !valid_name(&target) {
        throw_dom_err(vm, DomErr::InvalidCharacter, true);
        return Zval::Null;
    }
    let t = cstr(&target);
    let d = data.as_deref().map(cstr);
    let node = unsafe {
        ffi::xmlNewPI(
            t.as_ptr(),
            d.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
        )
    };
    if node.is_null() {
        throw_dom_err(vm, DomErr::InvalidState, true);
        return Zval::Null;
    }
    install_standalone_node(vm, &o, node);
    Zval::Null
}

pub fn entity_ref_construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = arg_bytes(vm, a, 0);
    if !valid_name(&name) {
        throw_dom_err(vm, DomErr::InvalidCharacter, true);
        return Zval::Null;
    }
    let n = cstr(&name);
    let node = unsafe { ffi::xmlNewReference(std::ptr::null(), n.as_ptr()) };
    if node.is_null() {
        throw_dom_err(vm, DomErr::InvalidState, true);
        return Zval::Null;
    }
    install_standalone_node(vm, &o, node);
    Zval::Null
}

// ---- lists ------------------------------------------------------------------------------------

fn this_list(vm: &mut Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    nodelist::is_list(&o).then_some(o)
}

pub fn list_item(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_list(vm) else {
        return Zval::Null;
    };
    let index = arg_long(a, 0);
    nodelist::list_item(vm, &o, index)
}

pub fn list_count(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_list(vm) else {
        return Zval::Long(0);
    };
    Zval::Long(nodelist::list_length(vm, &o))
}

pub fn list_get_iterator(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_list(vm) else {
        return Zval::Null;
    };
    let Some(ce) = vm.find_class(b"InternalIterator") else {
        return Zval::Null;
    };
    // `zend_create_internal_iterator_zval`: the C iterator takes its wrapper
    // slot first, then `get_item(0)`, and only then the visible
    // InternalIterator object is allocated. Build it like the other internal
    // iterator producers so the shared create hook does not take a slot too.
    let wrapper = crate::object::IterHandle::take();
    let first = nodelist::iter_first_item(vm, &o);
    if !ce.defaults_ready.get() {
        vm.init_class_defaults(&ce);
    }
    let props = ce.defaults.borrow().clone();
    Zval::Obj(ZObj::new(
        ce,
        props,
        crate::object::Extra::Native(Box::new(nodelist::ListIterData {
            list: Some(o),
            index: 0,
            current: first,
            _wrapper: Some(wrapper),
        })),
    ))
}

pub fn map_get_named_item(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_list(vm) else {
        return Zval::Null;
    };
    let name = arg_bytes(vm, a, 0);
    nodelist::named_item(vm, &o, &name, None)
}

pub fn map_get_named_item_ns(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_list(vm) else {
        return Zval::Null;
    };
    let ns = arg_opt_bytes(vm, a, 0);
    let name = arg_bytes(vm, a, 1);
    nodelist::named_item(vm, &o, &name, ns.as_deref())
}

pub fn iter_construct(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    vm.throw_error("Error", "Cannot manually construct InternalIterator");
    Zval::Null
}

fn this_iter(vm: &mut Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    nodelist::is_list_iter(&o).then_some(o)
}

pub fn iter_current(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_iter(vm) else {
        return Zval::Null;
    };
    nodelist::iter_current(vm, &o)
}

pub fn iter_key(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_iter(vm) else {
        return Zval::Null;
    };
    nodelist::iter_key(&o)
}

pub fn iter_next(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_iter(vm) else {
        return Zval::Null;
    };
    nodelist::iter_next(vm, &o);
    Zval::Null
}

pub fn iter_valid(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_iter(vm) else {
        return Zval::Bool(false);
    };
    Zval::Bool(nodelist::iter_valid(vm, &o))
}

pub fn iter_rewind(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = this_iter(vm) else {
        return Zval::Null;
    };
    nodelist::iter_rewind(vm, &o);
    Zval::Null
}

// ---- XPath ------------------------------------------------------------------------------------

pub fn xpath_construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Zval::Obj(docobj) = arg(a, 0) else {
        return Zval::Null;
    };
    if node_of(&docobj).is_none() {
        return Zval::Null;
    }
    let docref = docref_of(&docobj);
    let register_ns = match arg(a, 1) {
        Zval::Null => true,
        v => crate::vm::ops::truthy(&v),
    };
    super::xpath::init_state(vm, &o, docref, register_ns);
    Zval::Null
}

pub fn xpath_evaluate(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::xpath::evaluate(vm, a, false)
}

pub fn xpath_query(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::xpath::evaluate(vm, a, true)
}

pub fn xpath_register_namespace(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::xpath::register_namespace(vm, a)
}

pub fn xpath_register_php_functions(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::xpath::register_php_functions(vm, a)
}

pub fn xpath_register_php_function_ns(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::xpath::register_php_function_ns(vm, a)
}

pub fn xpath_quote(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let input = arg(a, 0);
    let Some(input) = vm.to_zstr(&input) else {
        return Zval::Null;
    };
    let bytes = input.as_bytes();
    if bytes.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    // Simple quote forms allocate one fallible zend_string up front; the
    // concat form grows through accounted buffers like Zend's smart_str.
    if (!bytes.contains(&b'\'') || !bytes.contains(&b'"'))
        && crate::mem::demand_string(bytes.len().saturating_add(2))
    {
        return Zval::Null;
    }
    match super::xpath::quote(bytes) {
        Some(out) => Zval::Str(crate::zval::ZStr::from_buffer(out)),
        None => Zval::Null,
    }
}

// ---- DOMImplementation ------------------------------------------------------------------------

pub fn impl_has_feature(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let f = arg_bytes(vm, a, 0);
    let v = arg_bytes(vm, a, 1);
    Zval::Bool(has_feature(&f, &v))
}

pub fn impl_create_document_type(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let qname = arg_bytes(vm, a, 0);
    let public_id = arg_bytes(vm, a, 1);
    let system_id = arg_bytes(vm, a, 2);
    if qname.windows(3).any(|w| w == b"%00") {
        let fname = vm.current_function_name();
        vm.docref_warning(&fname, b"URI must not contain percent-encoded NUL bytes");
        return Zval::Bool(false);
    }
    super::xpath::create_document_type(vm, &o, &qname, &public_id, &system_id)
}

pub fn impl_create_document(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let uri = arg_opt_bytes(vm, a, 0);
    let qname = arg_bytes(vm, a, 1);
    let doctype = a.get(2).and_then(|v| match v.deref() {
        Zval::Obj(o) => Some(o),
        _ => None,
    });
    let modern = o.ce().lcname.as_bytes() == b"dom\\implementation";
    super::xpath::create_document(vm, uri.as_deref(), &qname, doctype.as_ref(), modern)
}

/// A fresh `DOMException` with a code, for `throw_dom_err`.
pub fn new_dom_exception(vm: &mut Vm, msg: &str, code: i64) -> Option<ZObj> {
    let ce = vm.find_class(b"DOMException")?;
    let o = vm.instantiate_raw(&ce);
    vm.init_exception_object(&o);
    crate::vm::errors::set_ex_prop(
        &o,
        crate::vm::errors::EX_MESSAGE,
        Zval::Str(ZStr::from(msg)),
    );
    crate::vm::errors::set_ex_prop(&o, crate::vm::errors::EX_CODE, Zval::Long(code));
    Some(o)
}
// ---- modern Dom\XMLDocument / Dom\HTMLDocument ------------------------------------------------

/// `Dom\XMLDocument::createEmpty(string $version = "1.0", string $encoding = "UTF-8")`.
pub fn xml_document_create_empty(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let version = if has_arg(a, 0) {
        arg_bytes(vm, a, 0)
    } else {
        b"1.0".to_vec()
    };
    let encoding = if has_arg(a, 1) {
        arg_bytes(vm, a, 1)
    } else {
        b"UTF-8".to_vec()
    };
    if encoding.contains(&0) {
        vm.arg_value_error(2, "must not contain any null bytes");
        return Zval::Null;
    }
    let handler = unsafe { ffi::xmlFindCharEncodingHandler(cstr(&encoding).as_ptr().cast()) };
    if handler.is_null() {
        vm.arg_value_error(2, "is not a valid document encoding");
        return Zval::Null;
    }
    unsafe { ffi::xmlCharEncCloseFunc(handler) };
    create_modern_document(vm, &version, &encoding, false)
}

pub fn xml_document_create_from_string(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    modern_parse(vm, a, LoadMode::String, false)
}

pub fn xml_document_create_from_file(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    modern_parse(vm, a, LoadMode::File, false)
}

/// `Dom\HTMLDocument::createEmpty(string $encoding = "UTF-8")`.
pub fn html_document_create_empty(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let encoding = if has_arg(a, 0) {
        arg_bytes(vm, a, 0)
    } else {
        b"UTF-8".to_vec()
    };
    // `lxb_encoding_data_by_name`: createEmpty validates the label, unlike
    // createFromString whose encoding argument goes through libxml
    if encoding_rs::Encoding::for_label(&encoding).is_none() {
        vm.arg_value_error(1, "must be a valid document encoding");
        return Zval::Null;
    }
    create_modern_document(vm, b"1.0", &encoding, true)
}

pub fn html_document_create_from_string(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    modern_parse(vm, a, LoadMode::String, true)
}

pub fn html_document_create_from_file(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    modern_parse(vm, a, LoadMode::File, true)
}

fn create_modern_document(vm: &mut Vm, version: &[u8], encoding: &[u8], html: bool) -> Zval {
    let docp = if html {
        let Some(doc) = html5::new_document(encoding) else {
            return Zval::Null;
        };
        doc
    } else {
        let doc = unsafe { ffi::xmlNewDoc(cstr(version).as_ptr()) };
        if doc.is_null() {
            return Zval::Null;
        }
        if !encoding.is_empty() {
            unsafe {
                ffi::php_dom_shim_doc_set_encoding(
                    doc,
                    ffi::php_dom_shim_xml_strdup(cstr(encoding).as_ptr()),
                );
            }
        }
        doc
    };
    let docref = DocRef::new(docp, true);
    let class = if html {
        b"Dom\\HTMLDocument".as_slice()
    } else {
        b"Dom\\XMLDocument".as_slice()
    };
    let Some(ce) = vm.find_class(class) else {
        return Zval::Null;
    };
    let kind = if html {
        ModernKind::HTMLDocument
    } else {
        ModernKind::XMLDocument
    };
    match wrap_node(
        vm,
        docp as *mut ffi::xmlNode,
        docref,
        NodeKind::Modern(kind),
        &ce,
    ) {
        Some(o) => Zval::Obj(o),
        None => Zval::Null,
    }
}

/// The document URL a file load ends up with: `file://` plus the resolved
/// path, with the characters libxml2 escapes in a URI.
fn file_uri(path: &[u8]) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    let real = std::fs::canonicalize(std::ffi::OsStr::from_bytes(path))
        .map(|p| p.as_os_str().as_bytes().to_vec())
        .unwrap_or_else(|_| path.to_vec());
    let mut out = b"file://".to_vec();
    for &b in &real {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            out.push(b);
        } else {
            out.extend_from_slice(format!("%{b:02X}").as_bytes());
        }
    }
    out
}

/// `dom_lexbor_libxml2_bridge_*_error_reporter` through
/// `php_libxml_pretend_ctx_error_ex`: a structured entry when the internal
/// error list is active, otherwise a warning.
fn emit_html_diagnostics(vm: &mut Vm, func: &str, name: &str, diags: Vec<html5::HtmlDiagnostic>) {
    // `php_libxml_internal_error_handler_ex` skips reporting while an
    // exception is pending
    if vm.exception.is_some() || vm.exiting || vm.bailout {
        return;
    }
    for diag in diags {
        let (line, column, code) = (diag.line, diag.column, diag.code);
        let msg = if diag.tree {
            // `dom_lexbor_libxml2_bridge_tree_error_reporter` shows a range
            // only when the token is longer than one character.
            if diag.length > 1 {
                format!(
                    "tree error {code} in {name}, line: {line}, column: {column}-{}",
                    column as usize + diag.length - 1
                )
            } else {
                format!("tree error {code} in {name}, line: {line}, column: {column}")
            }
        } else {
            format!("tokenizer error {code} in {name}, line: {line}, column: {column}")
        };
        libxml::record_parser_error(
            vm,
            libxml::XmlError {
                level: 2,
                code: 1,
                column: column as i64,
                message: msg.clone().into_bytes(),
                file: name.as_bytes().to_vec(),
                line: line as i64,
            },
        );
        if !vm.ext.libxml.internal {
            vm.docref_warning(func, msg.as_bytes());
        }
    }
}

/// `php_libxml_sniff_charset_from_stream` (ext/libxml/mime_sniff.c): walk the
/// wrapper's header lines backwards and parse the `Content-Type` charset.
pub(super) fn sniff_charset(meta: Option<&[(ZStr, Zval)]>) -> Option<Vec<u8>> {
    let (_, headers) = meta?
        .iter()
        .find(|(k, _)| k.as_bytes() == b"wrapper_data")?;
    let Zval::Arr(headers) = headers else {
        return None;
    };
    for line in headers.values().rev() {
        let Zval::Str(line) = &*line else { continue };
        let bytes = line.as_bytes();
        // A line without a colon (the status line) ends the scan.
        let colon = bytes.iter().position(|&c| c == b':')?;
        let space = bytes.iter().position(|&c| c == b' ');
        if space.is_none_or(|space| space < colon) {
            return None;
        }
        if bytes
            .get(..13)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"content-type:"))
        {
            return sniff_mime_charset(&bytes[13..]);
        }
    }
    None
}

fn is_http_whitespace(c: u8) -> bool {
    matches!(c, b'\n' | b'\r' | b'\t' | b' ')
}

fn is_http_token(c: u8) -> bool {
    c == 0x21
        || (0x23..=0x27).contains(&c)
        || matches!(
            c,
            0x2A | 0x2B | 0x2D | 0x2E | 0x5E | 0x5F | 0x60 | 0x7C | 0x7E
        )
        || c.is_ascii_alphanumeric()
}

fn is_quoted_string_token(c: u8) -> bool {
    c == 0x09 || (c >= 0x20 && c != 0x7F)
}

/// `collect_an_http_quoted_string_with_extract_value`: returns the unescaped
/// value and the position past the closing quote (or the end of input).
fn collect_quoted_string(s: &[u8], mut pos: usize) -> (Vec<u8>, usize) {
    let mut value = Vec::new();
    pos += 1;
    loop {
        let start = pos;
        while pos < s.len() && s[pos] != b'"' && s[pos] != b'\\' {
            pos += 1;
        }
        value.extend_from_slice(&s[start..pos]);
        if pos >= s.len() {
            break;
        }
        let quote_or_backslash = s[pos];
        pos += 1;
        if quote_or_backslash == b'\\' {
            if pos >= s.len() {
                value.push(b'\\');
                break;
            }
            value.push(s[pos]);
            pos += 1;
        } else {
            break;
        }
    }
    (value, pos)
}

/// `php_libxml_sniff_charset_from_string`: the charset parameter of a MIME
/// type, or None when the header is malformed or has no valid charset.
fn sniff_mime_charset(s: &[u8]) -> Option<Vec<u8>> {
    let (mut start, mut end) = (0, s.len());
    while start < end && is_http_whitespace(s[start]) {
        start += 1;
    }
    while start < end && is_http_whitespace(s[end - 1]) {
        end -= 1;
    }
    let mime = &s[start..end];
    let type_len = mime.iter().position(|&c| c == b'/').unwrap_or(mime.len());
    if type_len == 0 || !mime[..type_len].iter().all(|&c| is_http_token(c)) {
        return None;
    }
    if type_len >= mime.len() {
        return None;
    }
    let params = &mime[type_len + 1..];
    let subtype_len = params
        .iter()
        .position(|&c| c == b';')
        .unwrap_or(params.len());
    if subtype_len == 0 || !params[..subtype_len].iter().all(|&c| is_http_token(c)) {
        return None;
    }
    let mut pos = subtype_len;
    while pos < params.len() {
        pos += 1;
        while pos < params.len() && is_http_whitespace(params[pos]) {
            pos += 1;
        }
        let name_start = pos;
        while pos < params.len() && params[pos] != b';' && params[pos] != b'=' {
            pos += 1;
        }
        let name = &params[name_start..pos];
        if pos < params.len() {
            if params[pos] == b';' {
                continue;
            }
            pos += 1;
        } else {
            break;
        }
        let value = if pos < params.len() && params[pos] == b'"' {
            let (value, next) = collect_quoted_string(params, pos);
            pos = next;
            while pos < params.len() && params[pos] != b';' {
                pos += 1;
            }
            value
        } else {
            let value_start = pos;
            while pos < params.len() && params[pos] != b';' {
                pos += 1;
            }
            let mut value_end = pos;
            while value_end > value_start && is_http_whitespace(params[value_end - 1]) {
                value_end -= 1;
            }
            if value_end == value_start {
                continue;
            }
            params[value_start..value_end].to_vec()
        };
        if name.eq_ignore_ascii_case(b"charset") && value.iter().all(|&c| is_quoted_string_token(c))
        {
            return Some(value);
        }
    }
    None
}

fn modern_parse(vm: &mut Vm, a: &mut CallArgs, mode: LoadMode, html: bool) -> Zval {
    let source = arg_bytes(vm, a, 0);
    // `Dom\HTMLDocument::createFromFile` has no explicit empty-path check; its
    // stream open reports "Path must not be empty" instead. The "p" path
    // argument still rejects NUL bytes before the method body runs.
    if html && mode == LoadMode::File {
        if source.contains(&0) {
            vm.arg_value_error(1, "must not contain any null bytes");
            return Zval::Null;
        }
        if source.windows(3).any(|part| part == b"%00") {
            vm.arg_value_error(1, "must not contain percent-encoded NUL bytes");
            return Zval::Null;
        }
    }
    if source.is_empty() && !html {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let options = arg_long(a, 1);
    let override_enc = arg_opt_bytes(vm, a, 2);
    if !html {
        if source.len() > i32::MAX as usize {
            vm.arg_value_error(1, "is too long");
            return Zval::Null;
        }
        if mode == LoadMode::File
            && crate::zval::prefix_nul(&source)
                .windows(3)
                .any(|part| part == b"%00")
        {
            vm.arg_value_error(1, "must not contain percent-encoded NUL bytes");
            return Zval::Null;
        }
        const VALID_OPTIONS: i64 = (ffi::XML_PARSE_RECOVER
            | ffi::XML_PARSE_NOENT
            | ffi::XML_PARSE_DTDLOAD
            | ffi::XML_PARSE_DTDATTR
            | ffi::XML_PARSE_DTDVALID
            | ffi::XML_PARSE_NOERROR
            | ffi::XML_PARSE_NOWARNING
            | ffi::XML_PARSE_NOBLANKS
            | ffi::XML_PARSE_XINCLUDE
            | ffi::XML_PARSE_NSCLEAN
            | ffi::XML_PARSE_NOCDATA
            | ffi::XML_PARSE_NONET
            | ffi::XML_PARSE_PEDANTIC
            | ffi::XML_PARSE_COMPACT
            | ffi::XML_PARSE_HUGE
            | ffi::XML_PARSE_BIG_LINES) as i64;
        if options & !VALID_OPTIONS != 0 {
            vm.arg_value_error(
                2,
                concat!(
                    "contains invalid flags (allowed flags: LIBXML_RECOVER, LIBXML_NOENT, ",
                    "LIBXML_DTDLOAD, LIBXML_DTDATTR, LIBXML_DTDVALID, LIBXML_NOERROR, ",
                    "LIBXML_NOWARNING, LIBXML_NOBLANKS, LIBXML_XINCLUDE, LIBXML_NSCLEAN, ",
                    "LIBXML_NOCDATA, LIBXML_NONET, LIBXML_PEDANTIC, LIBXML_COMPACT, ",
                    "LIBXML_PARSEHUGE, LIBXML_BIGLINES)"
                ),
            );
            return Zval::Null;
        }
    }
    let encoding = if html {
        if options & !html5::VALID_OPTIONS != 0 {
            vm.arg_value_error(2, "contains invalid flags (allowed flags: LIBXML_NOERROR, LIBXML_COMPACT, LIBXML_HTML_NOIMPLIED, Dom\\HTML_NO_DEFAULT_NS)");
            return Zval::Null;
        }
        if let Some(label) = &override_enc {
            let Some(encoding) = encoding_rs::Encoding::for_label_no_replacement(label) else {
                vm.arg_value_error(3, "must be a valid document encoding");
                return Zval::Null;
            };
            Some(encoding)
        } else {
            None
        }
    } else {
        None
    };
    let props = DocProps::default();
    let func = vm.current_function_name();
    let mut html_diagnostics: Vec<(String, Vec<html5::HtmlDiagnostic>)> = Vec::new();
    let mut parse_html =
        |bytes: &[u8], name: &str, encoding: Option<&'static encoding_rs::Encoding>| {
            let (doc, diagnostics) = html5::parse(bytes, options, encoding);
            html_diagnostics.push((name.to_string(), diagnostics));
            (doc, document::ParseErrors::default())
        };
    // set from the parsed bytes: only CSS selectors observe quirks mode
    let mut quirks = false;
    let (parsed, errors, malformed) = if mode == LoadMode::File && html {
        // `Dom\HTMLDocument::createFromFile` reads the file through PHP's
        // streams and hands the bytes to the HTML parser; only the XML
        // variant goes through libxml2's file parser
        // (`php_stream_open_wrapper_ex` + the lexbor bridge in
        // html_document.c:1053)
        match super::super::streams::open_for_read_meta(vm, &source, &func) {
            Some((bytes, wrapper_data)) => {
                // `php_libxml_sniff_charset_from_stream`: an HTTP Content-Type
                // charset replaces the implicit determination.
                let encoding = encoding.or_else(|| {
                    sniff_charset(wrapper_data.as_deref().map(|w| &**w))
                        .and_then(|label| encoding_rs::Encoding::for_label_no_replacement(&label))
                });
                quirks = html5::is_quirks(&bytes);
                let name = String::from_utf8_lossy(&source).into_owned();
                let r = parse_html(&bytes, &name, encoding);
                // `mode == DOM_LOAD_FILE && lxml_doc->URL != NULL`: the
                // document's URL becomes the file URI (document.c:199). Only
                // the plain-files wrapper gets a `file://` URL; other streams
                // keep the path they were opened with.
                if let Some(docp) = r.0 {
                    let scheme = super::super::streams::path_scheme(&source);
                    let local = scheme.is_none_or(|s| s.eq_ignore_ascii_case(b"file"));
                    let uri = if local {
                        let path = source
                            .strip_prefix(b"file://")
                            .map(|path| path.strip_prefix(b"localhost").unwrap_or(path))
                            .unwrap_or(&source);
                        file_uri(path)
                    } else {
                        source.clone()
                    };
                    let c = cstr(&uri);
                    unsafe {
                        ffi::php_dom_shim_doc_set_url(
                            docp,
                            ffi::php_dom_shim_xml_strdup(c.as_ptr()),
                        );
                    }
                }
                (r.0, r.1, false)
            }
            None => (None, document::ParseErrors::default(), false),
        }
    } else if html {
        quirks = html5::is_quirks(&source);
        // `application_data.input_name = "Entity"` for DOM_LOAD_STRING
        let (doc, errors) = parse_html(&source, "Entity", encoding);
        (doc, errors, false)
    } else {
        let handler = if let Some(encoding) = &override_enc {
            if encoding.contains(&0) {
                vm.arg_value_error(3, "must not contain any null bytes");
                return Zval::Null;
            }
            let handler =
                unsafe { ffi::xmlFindCharEncodingHandler(cstr(encoding).as_ptr().cast()) };
            if handler.is_null() {
                vm.arg_value_error(3, "must be a valid document encoding");
                return Zval::Null;
            }
            Some(handler)
        } else {
            None
        };
        if mode == LoadMode::File {
            if source.contains(&0) {
                vm.arg_value_error(1, "must not contain any null bytes");
                return Zval::Null;
            }
            document::parse_file_with_encoding(vm, &props, &source, options, handler, false)
        } else {
            let (doc, errors) =
                document::parse_memory(vm, &props, mode, &source, options, false, false, handler);
            let malformed = doc.is_none();
            (doc, errors, malformed)
        }
    };
    document::emit_parse_errors(vm, &func, &errors);
    if options & ffi::XML_PARSE_NOERROR as i64 == 0 {
        for (name, diags) in html_diagnostics.drain(..) {
            emit_html_diagnostics(vm, &func, &name, diags);
        }
    }
    let Some(docp) = parsed else {
        // Fallible lexbor/libxml allocations leave a soft OOM for the FCALL
        // interrupt; do not replace it with InvalidState / open failures.
        if crate::mem::overflow_pending() {
            return Zval::Null;
        }
        if vm.exception.is_none() {
            if malformed {
                // `DOM_DOCUMENT_MALFORMED` in `load_from_helper`
                throw_dom_err_msg(vm, DomErr::Syntax, "XML fragment is not well-formed", true);
            } else if mode == LoadMode::File {
                // `zend_throw_exception_ex(NULL, 0, ...)` in both document.c
                // and xml_document.c: a plain Exception, also for HTML
                let msg = format!("Cannot open file '{}'", String::from_utf8_lossy(&source));
                vm.throw_error("Exception", msg);
            } else {
                throw_dom_err(vm, DomErr::InvalidState, true);
            }
        }
        return Zval::Null;
    };
    if !html && mode == LoadMode::File {
        unsafe {
            let raw_url = ffi::php_dom_shim_doc_url(docp);
            if let Some(mut url) = xmlbytes(raw_url)
                && !url.starts_with(b"file:/")
                && !url.windows(3).any(|part| part == b"://")
            {
                url.splice(..0, b"file://".iter().copied());
                let new_url = ffi::php_dom_shim_xml_strdup(cstr(&url).as_ptr());
                if !new_url.is_null() {
                    ffi::php_dom_shim_doc_set_url(docp, new_url);
                    ffi::php_dom_shim_free(raw_url.cast_mut().cast());
                }
            }
        }
    }
    // an unspecified encoding defaults to UTF-8 for the modern API
    unsafe {
        if ffi::php_dom_shim_doc_encoding(docp).is_null() {
            let enc: &[u8] = match &override_enc {
                Some(e) => e,
                None => b"UTF-8",
            };
            let c = cstr(enc);
            ffi::php_dom_shim_doc_set_encoding(
                docp,
                ffi::php_dom_shim_xml_strdup(c.as_ptr() as *const _),
            );
        }
    }
    if !html {
        expose_namespace_attributes(docp);
    }
    let docref = DocRef::new(docp, true);
    docref.quirks.set(quirks);
    let class = if html {
        b"Dom\\HTMLDocument".as_slice()
    } else {
        b"Dom\\XMLDocument".as_slice()
    };
    let Some(ce) = vm.find_class(class) else {
        return Zval::Null;
    };
    let kind = if html {
        ModernKind::HTMLDocument
    } else {
        ModernKind::XMLDocument
    };
    match wrap_node(
        vm,
        docp as *mut ffi::xmlNode,
        docref,
        NodeKind::Modern(kind),
        &ce,
    ) {
        Some(o) => Zval::Obj(o),
        None => Zval::Null,
    }
}

/// `Dom\Document::importLegacyNode(DOMNode $node, bool $deep = false)`.
pub fn doc_import_legacy_node(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let docp = doc_of(&o);
    if docp.is_null() {
        return Zval::Null;
    }
    let Zval::Obj(src) = arg(a, 0) else {
        return Zval::Null;
    };
    let Some(srcnode) = node_of(&src) else {
        node_unset_err(vm, &src);
        return Zval::Null;
    };
    let deep = crate::vm::ops::truthy(&arg(a, 1));
    // `dom_modern_document_import_node` uses the modern clone even for a
    // legacy source, so its declarations become `xmlns` attributes.
    let cloned = super::copy_modern_node(srcnode, docp, deep);
    if cloned.is_null() {
        return Zval::Null;
    }
    let Some(d) = docref_of(&o) else {
        return Zval::Null;
    };
    create_object_in(vm, cloned, d)
}

/// `Dom\Element::getElementsByClassName(string $classNames)`.
pub fn element_get_elements_by_class_name(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    // same shape as getElementsByTagName: the base object is whatever `this`
    // is, a Document included
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Null;
    };
    let classes = arg_bytes(vm, a, 0);
    let quirks = docref_of(&o).is_some_and(|d| d.quirks.get());
    // the live collection is an HTMLCollection, so it also offers namedItem()
    nodelist::new_collection_list(vm, &o, n, ListKind::ClassName(classes, quirks))
}
// ---- CSS selectors (ParentNode / Element) ---------------------------------------------------

/// `dom_query_selector_common`: run the libxml2-adapted lexbor engine. `mode`
/// is 0 querySelectorAll, 1 querySelector, 2 matches, 3 closest. Throws the
/// DOMException/ValueError php-src would and returns `None` in that case.
fn css_query(
    vm: &mut Vm,
    o: &ZObj,
    root: *mut ffi::xmlNode,
    sel: &[u8],
    mode: i32,
) -> Option<Vec<*mut ffi::xmlNode>> {
    let quirks = docref_of(o).is_some_and(|d| d.quirks.get());
    let mut out = ffi::php_dom_css_nodes {
        nodes: std::ptr::null_mut(),
        count: 0,
        capacity: 0,
    };
    let mut errbuf = vec![0u8; sel.len() + 64];
    let sel_c = cstr(sel);
    let rc = unsafe {
        ffi::php_dom_shim_css_query(
            root,
            sel_c.as_ptr().cast(),
            sel.len(),
            i32::from(quirks),
            mode,
            &mut out,
            errbuf.as_mut_ptr().cast(),
            errbuf.len(),
        )
    };
    let nodes = if out.count == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(out.nodes, out.count) }.to_vec()
    };
    unsafe { ffi::php_dom_shim_css_nodes_free(&mut out) };
    match rc {
        0 => Some(nodes),
        1 => {
            let end = errbuf.iter().position(|&b| b == 0).unwrap_or(errbuf.len());
            let msg = String::from_utf8_lossy(&errbuf[..end]).into_owned();
            throw_dom_err_msg(vm, DomErr::Syntax, &msg, true);
            None
        }
        2 => {
            vm.arg_value_error(1, "contains an unsupported selector");
            None
        }
        _ => {
            throw_dom_err_msg(
                vm,
                DomErr::NotSupported,
                ":blank selector is not implemented because CSSWG has not yet decided its semantics (https://github.com/w3c/csswg-drafts/issues/1967)",
                true,
            );
            None
        }
    }
}

/// `dom_parent_node_query_selector`.
pub fn parent_node_query_selector(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Null;
    };
    let sel = arg_bytes(vm, a, 0);
    let Some(nodes) = css_query(vm, &o, n, &sel, 1) else {
        return Zval::Null;
    };
    let (Some(&found), Some(doc)) = (nodes.first(), docref_of(&o)) else {
        return Zval::Null;
    };
    super::node::create_object_in(vm, found, doc)
}

/// `dom_parent_node_query_selector_all`.
pub fn parent_node_query_selector_all(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Null;
    };
    let sel = arg_bytes(vm, a, 0);
    let Some(nodes) = css_query(vm, &o, n, &sel, 0) else {
        return Zval::Null;
    };
    let Some(doc) = docref_of(&o) else {
        return Zval::Null;
    };
    let objs: Vec<Zval> = nodes
        .iter()
        .map(|&m| super::node::create_object_in(vm, m, doc.clone()))
        .collect();
    nodelist::new_nodeset_list(vm, &doc, objs)
}

/// `dom_element_matches`.
pub fn element_matches(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Null;
    };
    let sel = arg_bytes(vm, a, 0);
    match css_query(vm, &o, n, &sel, 2) {
        Some(nodes) => Zval::Bool(!nodes.is_empty()),
        None => Zval::Null,
    }
}

/// `dom_element_closest`.
pub fn element_closest(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::Null;
    };
    let sel = arg_bytes(vm, a, 0);
    let Some(nodes) = css_query(vm, &o, n, &sel, 3) else {
        return Zval::Null;
    };
    let (Some(&found), Some(doc)) = (nodes.first(), docref_of(&o)) else {
        return Zval::Null;
    };
    super::node::create_object_in(vm, found, doc)
}

// ---- Dom\HTMLCollection / Dom\TokenList / Dom\Implementation --------------------------------

/// `Dom\HTMLCollection::namedItem(string $key)`: the element with that id or
/// name attribute.
pub fn collection_named_item(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_list(vm) else {
        return Zval::Null;
    };
    let key = zstr_bytes(vm, &arg(a, 0));
    named_item_value(vm, &o, &key)
}

/// `dom_html_collection_named_item`: the collection's element with this `id`,
/// or with this `name` when it is in the HTML namespace.
pub fn collection_named_item_value(vm: &mut Vm, o: &ZObj, key: &Zval) -> Zval {
    let key = crate::builtins::dom::zstr_bytes(vm, key);
    named_item_value(vm, o, &key)
}

/// The element for a name, for `isset`/`empty` on a collection dimension.
pub fn collection_named_item_exists(vm: &mut Vm, o: &ZObj, key: &Zval) -> bool {
    !collection_named_item_value(vm, o, key).is_null()
}

fn named_item_value(vm: &mut Vm, o: &ZObj, key: &[u8]) -> Zval {
    // step 1: the empty key never matches
    if key.is_empty() {
        return Zval::Null;
    }
    for item in nodelist::list_items(vm, o) {
        let Zval::Obj(n) = item else { continue };
        let Some(np) = node_of(&n) else { continue };
        if nodelist::element_attribute_no_ns(np, b"id").as_deref() == Some(key) {
            return Zval::Obj(n);
        }
        // the `name` attribute only counts on an element in the HTML namespace
        if unsafe { ffi::php_dom_shim_ns_is_html(np) } != 0
            && nodelist::element_attribute_no_ns(np, b"name").as_deref() == Some(key)
        {
            return Zval::Obj(n);
        }
    }
    Zval::Null
}

fn validate_token(vm: &mut Vm, token: &[u8]) -> bool {
    if token.is_empty() {
        throw_dom_err_msg(
            vm,
            DomErr::Syntax,
            "The empty string is not a valid token",
            true,
        );
        return false;
    }
    if token.iter().copied().any(nodelist::is_class_whitespace) {
        throw_dom_err_msg(
            vm,
            DomErr::InvalidCharacter,
            "The token must not contain any ASCII whitespace",
            true,
        );
        return false;
    }
    true
}

fn token_arg(vm: &mut Vm, args: &CallArgs, index: usize) -> Option<ZStr> {
    let token = vm.to_zstr(&arg(args, index))?;
    if token.as_bytes().contains(&0) {
        vm.arg_value_error(index + 1, "must not contain any null bytes");
        return None;
    }
    Some(token)
}

fn validated_tokens(vm: &mut Vm, args: &CallArgs) -> Option<Vec<ZStr>> {
    let mut tokens = Vec::with_capacity(args.len());
    for (index, value) in args.iter().map(|value| value.deref()).enumerate() {
        let argno = index + 1;
        let Zval::Str(token) = value else {
            let function = vm.current_function_name();
            vm.throw_error(
                "TypeError",
                format!(
                    "{function}(): Argument #{argno} must be of type string, {} given",
                    value.value_name()
                ),
            );
            return None;
        };
        if token.as_bytes().contains(&0) {
            let function = vm.current_function_name();
            vm.value_error(format!(
                "{function}(): Argument #{argno} must not contain any null bytes"
            ));
            return None;
        }
        if !validate_token(vm, token.as_bytes()) {
            return None;
        }
        tokens.push(token);
    }
    Some(tokens)
}

/// `Dom\TokenList::item(int $index)`.
pub fn token_list_item(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    nodelist::list_item(vm, &o, arg_long(a, 0))
}

pub fn token_list_contains(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let Some(token) = token_arg(vm, a, 0) else {
        return Zval::Null;
    };
    Zval::Bool(
        nodelist::with_tokens(&o, |tokens| tokens.position(token.as_bytes()).is_some())
            .unwrap_or(false),
    )
}

pub fn token_list_add(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(want) = validated_tokens(vm, a) else {
        return Zval::Null;
    };
    nodelist::update_tokens(&o, |tokens| {
        for token in want {
            tokens.append(token);
        }
        ((), true)
    });
    Zval::Null
}

pub fn token_list_remove(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(want) = validated_tokens(vm, a) else {
        return Zval::Null;
    };
    nodelist::update_tokens(&o, |tokens| {
        for token in want {
            if let Some(position) = tokens.position(token.as_bytes()) {
                tokens.remove_at(position);
            }
        }
        ((), true)
    });
    Zval::Null
}

pub fn token_list_toggle(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let Some(token) = token_arg(vm, a, 0) else {
        return Zval::Null;
    };
    if !validate_token(vm, token.as_bytes()) {
        return Zval::Null;
    }
    let force = match arg(a, 1) {
        Zval::Null => None,
        value => Some(crate::vm::ops::truthy(&value)),
    };
    let result = nodelist::update_tokens(&o, |tokens| {
        let position = tokens.position(token.as_bytes());
        let present = position.is_some();
        let want = force.unwrap_or(!present);
        if present != want {
            if let Some(index) = position {
                tokens.remove_at(index);
            } else {
                tokens.append(token);
            }
        }
        (want, present != want)
    });
    Zval::Bool(result.unwrap_or(false))
}

pub fn token_list_replace(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Bool(false);
    };
    let Some(old) = token_arg(vm, a, 0) else {
        return Zval::Null;
    };
    let Some(new) = token_arg(vm, a, 1) else {
        return Zval::Null;
    };
    if !validate_token(vm, old.as_bytes()) || !validate_token(vm, new.as_bytes()) {
        return Zval::Null;
    }
    let result = nodelist::update_tokens(&o, |tokens| {
        let Some(position) = tokens.position(old.as_bytes()) else {
            return (false, false);
        };
        tokens.replace_at(position, new);
        (true, true)
    });
    Zval::Bool(result.unwrap_or(false))
}

pub fn token_list_supports(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    if token_arg(vm, a, 0).is_some() {
        vm.throw_error(
            "TypeError",
            "Attribute \"class\" does not define any supported tokens",
        );
    }
    Zval::Null
}

/// `Dom\Implementation::createHTMLDocument(?string $title = null)`.
pub fn impl_create_html_document(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let title = match arg(a, 0) {
        Zval::Null => None,
        v => Some(zstr_bytes(vm, &v)),
    };
    if title.as_ref().is_some_and(|title| title.contains(&0)) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    let source = if title.is_some() {
        b"<!DOCTYPE html><html><head><title></title></head><body></body></html>".as_slice()
    } else {
        b"<!DOCTYPE html><html><head></head><body></body></html>".as_slice()
    };
    let (docp, _) = html5::parse(source, 0, Some(encoding_rs::UTF_8));
    let Some(docp) = docp else {
        throw_dom_err(vm, DomErr::InvalidState, true);
        return Zval::Null;
    };
    if let Some(title) = title.filter(|title| !title.is_empty()) {
        let root = unsafe { ffi::xmlDocGetRootElement(docp) };
        let head = nodelist::find_child_element(root, b"head");
        let element = nodelist::find_child_element(head, b"title");
        let text = i32::try_from(title.len())
            .ok()
            .map_or(std::ptr::null_mut(), |len| unsafe {
                ffi::xmlNewDocTextLen(docp, title.as_ptr(), len)
            });
        if text.is_null() || unsafe { ffi::xmlAddChild(element, text) }.is_null() {
            if !text.is_null() {
                unsafe { ffi::xmlFreeNode(text) };
            }
            unsafe { ffi::xmlFreeDoc(docp) };
            throw_dom_err(vm, DomErr::InvalidState, true);
            return Zval::Null;
        }
    }
    let docref = DocRef::new(docp, true);
    let Some(ce) = vm.find_class(b"Dom\\HTMLDocument") else {
        return Zval::Null;
    };
    match wrap_node(
        vm,
        docp as *mut ffi::xmlNode,
        docref,
        NodeKind::Modern(ModernKind::HTMLDocument),
        &ce,
    ) {
        Some(o) => Zval::Obj(o),
        None => Zval::Null,
    }
}

// ---- Dom\Element / Dom\Attr renaming and namespace enumeration ------------------------------

const XHTML_NS: &[u8] = b"http://www.w3.org/1999/xhtml";
const XMLNS_NS: &[u8] = b"http://www.w3.org/2000/xmlns/";

/// `php_dom_libxml_ns_mapper_get_ns`: a rename only swaps the node's namespace
/// reference and leaves the tree alone; the modern serializer writes the
/// declaration it needs. The entries live on the document's `oldNs` list.
pub(super) fn modern_mapper_ns(
    docp: *mut ffi::xmlDoc,
    href: &[u8],
    prefix: Option<&[u8]>,
) -> *mut ffi::xmlNs {
    let h = cstr(href);
    let p = prefix.map(cstr);
    let pp = p.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
    let mut ns = unsafe { ffi::php_dom_shim_doc_old_ns(docp) };
    while !ns.is_null() {
        let same_prefix = match (ns_prefix(ns), prefix) {
            (None, None) => true,
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
        if same_prefix && ns_href(ns).as_deref() == Some(href) {
            return ns;
        }
        ns = unsafe { ffi::php_dom_shim_ns_next(ns) };
    }
    let mut ns = unsafe { ffi::xmlNewNs(std::ptr::null_mut(), h.as_ptr(), pp) };
    if ns.is_null() {
        // `xmlNewNs` refuses the reserved `xml` prefix
        ns = unsafe { ffi::php_dom_shim_new_detached_ns(h.as_ptr(), pp) };
    }
    if !ns.is_null() {
        unsafe {
            let head = ffi::php_dom_shim_doc_old_ns(docp);
            ffi::php_dom_shim_ns_set_next(ns, head);
            ffi::php_dom_shim_doc_set_old_ns(docp, ns);
        }
    }
    ns
}

/// `Dom\Element::rename` / `Dom\Attr::rename` (`element.c:2146`).
pub fn node_rename(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_node_unset_err(vm) else {
        return Zval::Null;
    };
    let uri = arg_opt_bytes(vm, a, 0);
    let qname = arg_bytes(vm, a, 1);
    let (prefix, local) = match document::validate_and_extract(&qname, uri.as_deref()) {
        Ok(v) => v,
        Err(e) => {
            throw_err(vm, &o, e);
            return Zval::Null;
        }
    };
    let t = node_type(n);
    if t == XML_ATTRIBUTE_NODE {
        // check for a same-named attribute in the same namespace
        let parent = unsafe { ffi::php_dom_shim_attr_parent(n as *mut ffi::xmlAttr) };
        let l = cstr(&local);
        let href = uri.as_deref().filter(|u| !u.is_empty()).map(cstr);
        let h = href
            .as_ref()
            .map_or(std::ptr::null(), |c| c.as_ptr() as *const ffi::xmlChar);
        let existing = if parent.is_null() {
            std::ptr::null_mut()
        } else {
            unsafe { ffi::xmlHasNsProp(parent, l.as_ptr(), h) }
        };
        if !existing.is_null() && existing.cast::<ffi::xmlNode>() != n {
            throw_dom_err_msg(
                vm,
                DomErr::InvalidModification,
                "An attribute with the given name in the given namespace already exists",
                true,
            );
            return Zval::Null;
        }
    } else {
        let is_html = unsafe { ffi::php_dom_shim_ns_is_html(n) } != 0;
        let will_be_html = uri.as_deref() == Some(XHTML_NS);
        if is_html != will_be_html {
            let msg = if is_html {
                "It is not possible to move an element out of the HTML namespace because the HTML namespace is tied to the HTMLElement class"
            } else {
                "It is not possible to move an element into the HTML namespace because the HTML namespace is tied to the HTMLElement class"
            };
            throw_dom_err_msg(vm, DomErr::InvalidModification, msg, true);
            return Zval::Null;
        }
        if is_html && node_name_bytes(n) == b"template" && local != b"template" {
            throw_dom_err_msg(
                vm,
                DomErr::InvalidModification,
                "It is not possible to rename the template element because it hosts a document fragment",
                true,
            );
            return Zval::Null;
        }
    }
    if let Some(d) = docref_of(&o) {
        d.bump();
    }
    let ns = match uri.as_deref().filter(|u| !u.is_empty()) {
        None => std::ptr::null_mut(),
        Some(href) if follows_spec(&o) => modern_mapper_ns(doc_of(&o), href, prefix.as_deref()),
        Some(href) => {
            // an attribute's declaration must live on its owner element
            let scope = if t == XML_ATTRIBUTE_NODE {
                unsafe { ffi::php_dom_shim_attr_parent(n as *mut ffi::xmlAttr) }
            } else {
                n
            };
            document::get_ns(scope, href, prefix.as_deref(), true)
        }
    };
    unsafe {
        // `php_dom_libxml_ns_mapper_get_ns_raw_prefix_string` with an empty
        // namespace yields no namespace at all
        ffi::php_dom_shim_node_set_ns(n, ns);
        let l = cstr(&local);
        ffi::php_dom_shim_rename_local(n, l.as_ptr());
    }
    Zval::Null
}

type NamespaceEntry = (Vec<u8>, Option<Vec<u8>>, Option<Vec<u8>>);

/// (decoded prefix or `None`, namespace URI or `None`, node the entry belongs to)
type NsEntry = (Option<Vec<u8>>, Option<Vec<u8>>, *mut ffi::xmlNode);

/// `dom_element_get_in_scope_namespace_info`: walk the ancestors, taking each
/// element's `xmlns` attributes last-first; the first binding per prefix wins,
/// then the collected order is reversed (with the empty-prefix sentinel
/// dropped when its URI is empty).
fn collect_in_scope_namespaces(nodep: *mut ffi::xmlNode, out: &mut Vec<NsEntry>) {
    let mut entries: Vec<NamespaceEntry> = Vec::new();
    let mut seen: Vec<Vec<u8>> = Vec::new();
    let mut cur = nodep;
    while !cur.is_null() && node_type(cur) == XML_ELEMENT_NODE {
        let mut attrs = Vec::new();
        let mut attr = unsafe { ffi::php_dom_shim_node_properties(cur) };
        while !attr.is_null() {
            if node_ns_href(attr).as_deref() == Some(XMLNS_NS) {
                attrs.push(attr);
            }
            attr = node_next(attr);
        }
        for attr in attrs.into_iter().rev() {
            let local = node_name_bytes(attr);
            let (key, prefix) = if local == b"xmlns" {
                (Vec::new(), None)
            } else {
                (local.clone(), Some(local))
            };
            if seen.contains(&key) {
                continue;
            }
            seen.push(key.clone());
            let href = nodelist::attr_value(attr.cast::<ffi::xmlAttr>()).filter(|h| !h.is_empty());
            entries.push((key, prefix, href));
        }
        cur = unsafe { ffi::php_dom_shim_node_parent(cur) };
    }
    for (key, prefix, href) in entries.into_iter().rev() {
        if key.is_empty() && href.is_none() {
            // "the value of the xmlns attribute for the nearest such element
            // is non-empty"
            continue;
        }
        out.push((prefix, href, nodep));
    }
}

fn namespaces_value(vm: &mut Vm, o: &ZObj, entries: &[NsEntry]) -> Zval {
    let mut result = crate::array::ZArray::new();
    for (prefix, href, nodep) in entries {
        let Some(item) = vm
            .find_class(b"Dom\\NamespaceInfo")
            .and_then(|ce| vm.instantiate(&ce))
        else {
            continue;
        };
        let element = docref_of(o)
            .map(|d| create_object_in(vm, *nodep, d))
            .unwrap_or(Zval::Null);
        write_declared(&item, 0, opt_bstr(prefix.clone()));
        write_declared(&item, 1, opt_bstr(href.clone()));
        write_declared(&item, 2, element);
        result.push(Zval::Obj(item));
    }
    Zval::arr(result)
}

/// `ZVAL_*` straight into a declared property slot.
fn write_declared(o: &ZObj, i: usize, v: Zval) {
    let mut props = o.props.borrow_mut();
    if i < props.len() {
        props[i] = v;
    }
    drop(props);
    let mut flags = o.slot_flags.borrow_mut();
    if i < flags.len() {
        flags[i] = 0;
    }
}

pub fn element_get_in_scope_namespaces(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::arr(crate::array::ZArray::new());
    };
    let mut entries = Vec::new();
    collect_in_scope_namespaces(n, &mut entries);
    namespaces_value(vm, &o, &entries)
}

pub fn element_get_descendant_namespaces(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some((o, n)) = this_element(vm) else {
        return Zval::arr(crate::array::ZArray::new());
    };
    let mut entries = Vec::new();
    collect_in_scope_namespaces(n, &mut entries);
    let mut cur = node_children(n);
    while !cur.is_null() {
        if node_type(cur) == XML_ELEMENT_NODE {
            collect_in_scope_namespaces(cur, &mut entries);
        }
        cur = next_in_tree_order(cur, n);
    }
    namespaces_value(vm, &o, &entries)
}
