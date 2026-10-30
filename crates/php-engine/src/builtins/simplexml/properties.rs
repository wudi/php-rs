//! The SimpleXML property/dimension machinery: `sxe_prop_dim_read`,
//! `sxe_prop_dim_write`, `sxe_prop_dim_exists`, `sxe_prop_dim_delete`,
//! `sxe_get_prop_hash` and the cast/compare/clone handlers
//! (`ext/simplexml/simplexml.c`).
//!
//! `access_mode` is the C `sxe_access_mode`: property access reads the element
//! set (`SXE_ACCESS_ELEMENTS`), `$e[...]` reads the attribute list
//! (`SXE_ACCESS_ATTRIBS`).

use std::rc::Rc;

use super::zstr_bytes;
use super::*;
use crate::builtins::dom::{self, ffi};
use crate::zval::{ZStr, Zval};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AccessMode {
    Elements,
    Attribs,
}

/// The `type` argument of `sxe_prop_dim_read` (`BP_VAR_*`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ReadMode {
    /// `BP_VAR_R`
    R,
    /// `BP_VAR_IS` (isset/empty)
    Is,
    /// `BP_VAR_W`
    W,
    /// `BP_VAR_RW`
    Rw,
}

fn is_long(v: &Zval) -> bool {
    matches!(v.deref(), Zval::Long(_))
}

/// `php_error_docref(NULL, E_WARNING, ...)`: names the running function.
fn docref_warn(vm: &mut Vm, msg: String) {
    let who = crate::builtins::serialize::active_function_name(vm);
    vm.warn(format!("{who}(): {msg}"));
}

fn node_name_eq(node: *const ffi::xmlNode, name: &[u8]) -> bool {
    dom::node_name_bytes(node) == name
}

fn attr_next(a: *mut ffi::xmlNode) -> *mut ffi::xmlNode {
    unsafe { ffi::php_dom_shim_attr_next(a as *mut ffi::xmlAttr) as *mut ffi::xmlNode }
}

fn attr_children(a: *mut ffi::xmlNode) -> *mut ffi::xmlNode {
    unsafe { ffi::php_dom_shim_attr_children(a as *const ffi::xmlAttr) }
}

fn node_props(node: *mut ffi::xmlNode) -> *mut ffi::xmlNode {
    unsafe { ffi::php_dom_shim_node_properties(node) }
}

/// `sxe_get_element_by_offset`.
pub fn get_element_by_offset(
    o: &ZObj,
    offset: i64,
    mut node: *mut ffi::xmlNode,
) -> (*mut ffi::xmlNode, i64) {
    let it = with(o, |d| d.iter_type.get()).unwrap_or(IterType::None);
    let mut nodendx: i64 = 0;
    if it == IterType::None {
        if offset == 0 {
            return (node, 0);
        }
        return (std::ptr::null_mut(), 0);
    }
    let name = iter_name(o);
    let (ns, is_prefix) = iter_ns(o);
    while !node.is_null() && (offset < 0 || nodendx <= offset) {
        if dom::node_type(node) == dom::XML_ELEMENT_NODE
            && match_ns(node, ns.as_deref(), is_prefix)
            && (it == IterType::Child
                || (it == IterType::Element
                    && name.as_deref().is_some_and(|n| node_name_eq(node, n))))
        {
            if nodendx == offset {
                break;
            }
            nodendx += 1;
        }
        node = dom::node_next(node);
    }
    (node, nodendx)
}

/// `sxe_find_element_by_name`.
fn find_element_by_name(o: &ZObj, mut node: *mut ffi::xmlNode, name: &[u8]) -> *mut ffi::xmlNode {
    let (ns, is_prefix) = iter_ns(o);
    while !node.is_null() {
        if dom::node_type(node) == dom::XML_ELEMENT_NODE
            && match_ns(node, ns.as_deref(), is_prefix)
            && node_name_eq(node, name)
        {
            return node;
        }
        node = dom::node_next(node);
    }
    std::ptr::null_mut()
}

/// `sxe_get_element_by_name`: `(the node the search starts from, found)`.
fn get_element_by_name(
    vm: &mut Vm,
    o: &ZObj,
    node: *mut ffi::xmlNode,
    name: &[u8],
) -> (*mut ffi::xmlNode, bool) {
    let it = with(o, |d| d.iter_type.get()).unwrap_or(IterType::None);
    let mut orgnode = node;
    let mut node = node;
    if it != IterType::AttrList {
        let org = it;
        if it == IterType::None {
            with(o, |d| d.iter_type.set(IterType::Child));
        }
        node = first_node(vm, o, node);
        with(o, |d| d.iter_type.set(org));
    }
    if it == IterType::Element {
        let n = iter_name(o);
        orgnode = match n.as_deref() {
            Some(nm) => find_element_by_name(o, node, nm),
            None => std::ptr::null_mut(),
        };
        if orgnode.is_null() {
            return (std::ptr::null_mut(), false);
        }
        node = dom::node_children(orgnode);
    }
    let (ns, is_prefix) = iter_ns(o);
    while !node.is_null() {
        if dom::node_type(node) == dom::XML_ELEMENT_NODE
            && match_ns(node, ns.as_deref(), is_prefix)
            && node_name_eq(node, name)
        {
            return (orgnode, true);
        }
        node = dom::node_next(node);
    }
    (std::ptr::null_mut(), false)
}

/// `sxe_prop_dim_read`.
pub fn prop_dim_read(
    vm: &mut Vm,
    o: &ZObj,
    member: Option<&Zval>,
    access_mode: AccessMode,
    mode: ReadMode,
) -> Zval {
    let mut access_mode = access_mode;
    let mut name: Option<Vec<u8>> = None;
    let mut long_member: Option<i64> = None;
    let mut member_owned: Option<Zval> = None;

    match member {
        None => {
            if with(o, |d| d.iter_type.get()) == Some(IterType::AttrList) {
                vm.plain_error("Cannot create unnamed attribute");
                return Zval::Undef;
            }
            access_mode = AccessMode::Elements;
        }
        Some(m) => {
            let m = m.deref();
            if let Zval::Long(l) = m {
                if with(o, |d| d.iter_type.get()) != Some(IterType::AttrList) {
                    access_mode = AccessMode::Elements;
                }
                long_member = Some(l);
            } else {
                let bytes = match &m {
                    Zval::Str(s) => s.as_bytes().to_vec(),
                    other => match vm.to_zstr(other) {
                        Some(s) => s.as_bytes().to_vec(),
                        None => return Zval::Undef,
                    },
                };
                name = Some(bytes.clone());
                member_owned = Some(bstr(&bytes));
            }
        }
    }
    let member = member_owned.or_else(|| member.cloned());

    let mut node = match get_node(vm, o) {
        Some(n) => n,
        None => return Zval::Undef,
    };
    let it = with(o, |d| d.iter_type.get()).unwrap_or(IterType::None);
    let mut attr: *mut ffi::xmlNode = std::ptr::null_mut();
    let mut test = false;

    if it == IterType::AttrList {
        access_mode = AccessMode::Attribs;
        node = first_node(vm, o, node);
        attr = node;
        test = iter_name(o).is_some();
    } else if it != IterType::Child {
        node = first_node(vm, o, node);
        attr = if node.is_null() {
            std::ptr::null_mut()
        } else {
            node_props(node)
        };
        test = false;
        if member.is_none() && !node.is_null() {
            let parent = dom::node_parent(node);
            if !parent.is_null() && dom::node_type(parent) == dom::XML_DOCUMENT_NODE {
                vm.plain_error("Cannot create unnamed attribute");
                return Zval::Undef;
            }
        }
    }

    if node.is_null() {
        return Zval::Null;
    }
    let (ns, is_prefix) = iter_ns(o);
    let filter = iter_name(o);

    if access_mode == AccessMode::Attribs {
        let matches = |a: *mut ffi::xmlNode| -> bool {
            let nm_ok = !test || filter.as_deref().is_some_and(|f| node_name_eq(a, f));
            nm_ok && match_ns(a, ns.as_deref(), is_prefix)
        };
        if let Some(off) = long_member {
            let mut nodendx = 0i64;
            while !attr.is_null() && nodendx <= off {
                if matches(attr) {
                    if nodendx == off {
                        return node_as_view(
                            vm,
                            o,
                            attr,
                            IterType::None,
                            None,
                            ns.as_deref(),
                            is_prefix,
                        );
                    }
                    nodendx += 1;
                }
                attr = attr_next(attr);
            }
        } else if let Some(n) = name.as_deref() {
            while !attr.is_null() {
                if matches(attr) && node_name_eq(attr, n) {
                    return node_as_view(
                        vm,
                        o,
                        attr,
                        IterType::None,
                        None,
                        ns.as_deref(),
                        is_prefix,
                    );
                }
                attr = attr_next(attr);
            }
        }
        return Zval::Null;
    }

    // SXE_ACCESS_ELEMENTS
    if member.is_none() {
        // `$sxe[]` on an element/child iterator: no specific member, so the
        // C sets `node = NULL` and (for a write) appends a sibling of the
        // iterated element named after it
        if it == IterType::None {
            return node_as_view(vm, o, node, IterType::None, None, ns.as_deref(), is_prefix);
        }
        if mode == ReadMode::W || mode == ReadMode::Rw {
            let mynode = node;
            let parent = dom::node_parent(mynode);
            let cname = cstr(&dom::node_name_bytes(mynode));
            let nsptr = dom::node_ns(mynode);
            let created =
                unsafe { ffi::xmlNewTextChild(parent, nsptr, cname.as_ptr(), std::ptr::null()) };
            return node_as_view(
                vm,
                o,
                created,
                IterType::None,
                None,
                ns.as_deref(),
                is_prefix,
            );
        }
        return Zval::Null;
    }
    if let Some(off) = long_member {
        let mynode = node;
        let mut cnt = 0i64;
        let mut appendable = true;
        let mut target = node;
        if it == IterType::Child {
            target = first_node(vm, o, node);
        }
        if it == IterType::None {
            if off != 0 {
                target = std::ptr::null_mut();
                appendable = false;
            }
        } else {
            let (t, c) = get_element_by_offset(o, off, target);
            target = t;
            cnt = c;
        }
        if !target.is_null() {
            return node_as_view(
                vm,
                o,
                target,
                IterType::None,
                None,
                ns.as_deref(),
                is_prefix,
            );
        }
        if mode == ReadMode::W || mode == ReadMode::Rw {
            if off < 0 || cnt < off {
                let nm = dom::node_name_bytes(mynode);
                docref_warn(
                    vm,
                    format!(
                        "Cannot add element {} number {off} when only {cnt} such elements exist",
                        String::from_utf8_lossy(&nm)
                    ),
                );
            }
            if appendable && off >= 0 {
                let parent = dom::node_parent(mynode);
                let cname = cstr(&dom::node_name_bytes(mynode));
                let nsptr = dom::node_ns(mynode);
                let created = unsafe {
                    ffi::xmlNewTextChild(parent, nsptr, cname.as_ptr(), std::ptr::null())
                };
                return node_as_view(
                    vm,
                    o,
                    created,
                    IterType::None,
                    None,
                    ns.as_deref(),
                    is_prefix,
                );
            }
        }
        return Zval::Null;
    }

    // a name
    let n = name.clone().unwrap_or_default();
    if mode == ReadMode::Is && find_element_by_name(o, dom::node_children(node), &n).is_null() {
        return Zval::Null;
    }
    node_as_view(
        vm,
        o,
        node,
        IterType::Element,
        Some(&n),
        ns.as_deref(),
        is_prefix,
    )
}

/// `php_trim(member, NULL, 0, 3)`: both sides, the default mask.
fn trim_bytes(b: &[u8]) -> Vec<u8> {
    let mask: &[u8] = b" \t\n\r\0\x0B";
    let mut a = 0;
    let mut e = b.len();
    while a < e && mask.contains(&b[a]) {
        a += 1;
    }
    while e > a && mask.contains(&b[e - 1]) {
        e -= 1;
    }
    b[a..e].to_vec()
}

/// `sxe_prop_dim_write`. `value == None` is the `get_property_ptr_ptr` path:
/// the element/attribute is created and there is no value to store. Returns
/// the node the C code hands back through `pnewnode`, `None` on error.
pub fn prop_dim_write(
    vm: &mut Vm,
    o: &ZObj,
    member: Option<&Zval>,
    value: Option<&Zval>,
    access_mode: AccessMode,
) -> Option<*mut ffi::xmlNode> {
    let mut access_mode = access_mode;
    let mut member = member.cloned();

    match &member {
        None => {
            if with(o, |d| d.iter_type.get()) == Some(IterType::AttrList) {
                vm.plain_error("Cannot append to an attribute list");
                return None;
            }
            access_mode = AccessMode::Elements;
        }
        Some(m) => {
            let m = m.deref();
            if !is_long(&m) {
                let bytes = match &m {
                    Zval::Str(s) => s.as_bytes().to_vec(),
                    other => match vm.to_zstr(other) {
                        Some(s) => s.as_bytes().to_vec(),
                        None => return None,
                    },
                };
                // `php_trim(member, NULL, 0, 3)` over the converted member
                let trimmed = trim_bytes(&bytes);
                if trimmed.is_empty() {
                    let what = if access_mode == AccessMode::Attribs {
                        "attribute"
                    } else {
                        "element"
                    };
                    vm.value_error(format!("Cannot create {what} with an empty name"));
                    return None;
                }
                member = Some(bstr(&trimmed));
            }
        }
    }
    let member_long = member
        .as_ref()
        .filter(|m| is_long(m))
        .map(|m| match m.deref() {
            Zval::Long(l) => l,
            _ => 0,
        });
    let member_name: Option<Vec<u8>> = member
        .as_ref()
        .filter(|m| !is_long(m))
        .map(|m| zstr_bytes(vm, m));

    let it = with(o, |d| d.iter_type.get()).unwrap_or(IterType::None);
    // A numeric dimension always addresses the element list, whatever the
    // access mode the call site passed (Zend's `long_dim` label).
    if member_long.is_some() && it != IterType::AttrList {
        access_mode = AccessMode::Elements;
    }
    // GET_NODE throws when the object was never initialised, but the C keeps
    // going with node == NULL: the value's type check still runs and its
    // TypeError becomes the previous exception (gh12929).
    let mut node = node_of(o);
    if node.is_null() {
        get_node(vm, o);
    }
    let mut attr: *mut ffi::xmlNode = std::ptr::null_mut();
    let mut test = false;

    if it == IterType::AttrList {
        access_mode = AccessMode::Attribs;
        attr = first_node(vm, o, node);
        test = iter_name(o).is_some();
    } else if it != IterType::Child {
        let mynode = node;
        node = first_node(vm, o, node);
        attr = if node.is_null() {
            std::ptr::null_mut()
        } else {
            node_props(node)
        };
        test = false;
        if member.is_none() && !node.is_null() {
            let parent = dom::node_parent(node);
            if !parent.is_null() && dom::node_type(parent) == dom::XML_DOCUMENT_NODE {
                vm.value_error("Cannot append to an attribute list");
                return None;
            }
        }
        if access_mode == AccessMode::Attribs && node.is_null() && it == IterType::Element {
            let nm = iter_name(o).unwrap_or_default();
            let c = cstr(&nm);
            let nsptr = dom::node_ns(mynode);
            node = unsafe { ffi::xmlNewTextChild(mynode, nsptr, c.as_ptr(), std::ptr::null()) };
            attr = node_props(node);
        }
    }

    let mynode = node;

    // the value as a string, or a TypeError for a complex type
    let mut value_str: Option<Vec<u8>> = None;
    if let Some(v) = value {
        match v.deref() {
            Zval::Long(_) | Zval::Bool(_) | Zval::Double(_) | Zval::Null | Zval::Str(_) => {
                match vm.to_zstr(&v.deref()) {
                    Some(s) => value_str = Some(s.as_bytes().to_vec()),
                    None => return None,
                }
            }
            Zval::Obj(vo) if vo.ce().lcname.as_bytes() == b"simplexmlelement" => {
                match cast_string(vm, &vo) {
                    Some(s) => value_str = Some(s),
                    None => return None,
                }
            }
            other => {
                let what = if access_mode == AccessMode::Attribs {
                    "attributes"
                } else {
                    "properties"
                };
                vm.type_error(format!(
                    "It's not possible to assign a complex type to {what}, {} given",
                    other.value_name()
                ));
                return None;
            }
        }
    }

    if node.is_null() {
        return Some(std::ptr::null_mut());
    }
    if let Some(dr) = docref_of(o) {
        dr.bump();
    }
    let (ns, is_prefix) = iter_ns(o);
    let filter = iter_name(o);

    if access_mode == AccessMode::Attribs {
        let matches = |a: *mut ffi::xmlNode| -> bool {
            let nm_ok = !test || filter.as_deref().is_some_and(|f| node_name_eq(a, f));
            nm_ok && match_ns(a, ns.as_deref(), is_prefix)
        };
        if let Some(off) = member_long {
            let mut nodendx = 0i64;
            while !attr.is_null() && nodendx <= off {
                if matches(attr) {
                    if nodendx == off {
                        if let Some(vs) = &value_str {
                            set_attr_value(attr, vs);
                        }
                        return Some(attr);
                    }
                    nodendx += 1;
                }
                attr = attr_next(attr);
            }
            docref_warn(
                vm,
                format!(
                    "Cannot change attribute number {off} when only {nodendx} attributes exist"
                ),
            );
            return Some(std::ptr::null_mut());
        }
        let n = match member_name.as_deref() {
            Some(n) => n,
            None => return Some(std::ptr::null_mut()),
        };
        while !attr.is_null() {
            if matches(attr) && node_name_eq(attr, n) {
                if let Some(vs) = &value_str {
                    set_attr_value(attr, vs);
                }
                return Some(attr);
            }
            attr = attr_next(attr);
        }
        let cname = cstr(n);
        let cv = value_str.as_deref().map(cstr);
        let created = unsafe {
            ffi::xmlNewProp(
                node,
                cname.as_ptr(),
                cv.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            )
        };
        return Some(created.cast());
    }

    // SXE_ACCESS_ELEMENTS
    let is_attr_node = dom::node_type(node) == dom::XML_ATTRIBUTE_NODE;
    match (member_long, &member_name) {
        (None, None) => {
            if is_attr_node {
                vm.plain_error("Cannot create duplicate attribute");
                return None;
            }
            if it == IterType::None {
                if let Some(vs) = &value_str {
                    change_node_zval(node, vs);
                }
                Some(node)
            } else {
                // a child of an iterated element: append a sibling named
                // after it (`xmlNewTextChild(mynode->parent, ...)`)
                let created = new_text_child(
                    mynode,
                    dom::node_parent(mynode),
                    dom::node_ns(mynode),
                    &dom::node_name_bytes(mynode),
                    value_str.as_deref(),
                );
                Some(created)
            }
        }
        (Some(off), _) => {
            if is_attr_node {
                vm.plain_error("Cannot create duplicate attribute");
                return None;
            }
            if it == IterType::None {
                if off != 0 {
                    let nm = dom::node_name_bytes(mynode);
                    docref_warn(
                        vm,
                        format!(
                            "Cannot add element {} number {off} when only 0 such elements exist",
                            String::from_utf8_lossy(&nm)
                        ),
                    );
                    return None;
                }
                if let Some(vs) = &value_str {
                    change_node_zval(node, vs);
                }
                return Some(node);
            }
            let (target, cnt) = get_element_by_offset(o, off, node);
            if !target.is_null() {
                if let Some(vs) = &value_str {
                    change_node_zval(target, vs);
                }
                return Some(target);
            }
            if off < 0 || cnt < off {
                let nm = dom::node_name_bytes(mynode);
                docref_warn(
                    vm,
                    format!(
                        "Cannot add element {} number {off} when only {cnt} such elements exist",
                        String::from_utf8_lossy(&nm)
                    ),
                );
            }
            if off < 0 {
                return None;
            }
            let created = new_text_child(
                mynode,
                dom::node_parent(mynode),
                dom::node_ns(mynode),
                &dom::node_name_bytes(mynode),
                value_str.as_deref(),
            );
            Some(created)
        }
        (None, Some(n)) => {
            // count the matching children
            let mut child = dom::node_children(node);
            let mut counter = 0;
            let mut newnode: *mut ffi::xmlNode = std::ptr::null_mut();
            while !child.is_null() {
                let next = dom::node_next(child);
                if dom::node_type(child) != dom::XML_TEXT_NODE
                    && node_name_eq(child, n)
                    && match_ns(child, ns.as_deref(), is_prefix)
                {
                    newnode = child;
                    counter += 1;
                }
                child = next;
            }
            if counter == 1 {
                if let Some(vs) = &value_str {
                    clear_children(newnode);
                    change_node_zval(newnode, vs);
                }
                Some(newnode)
            } else if counter > 1 {
                docref_warn(
                    vm,
                    "Cannot assign to an array of nodes (duplicate subnodes or attr detected)"
                        .into(),
                );
                None
            } else {
                // `xmlNewTextChild(mynode, NULL, name, value)`: mynode is the
                // resolved element, whatever the iterator type
                let created = new_text_child(
                    mynode,
                    mynode,
                    std::ptr::null_mut(),
                    n,
                    value_str.as_deref(),
                );
                Some(created)
            }
        }
    }
}

/// `xmlNewTextChild(parent, ns, name, value)`; `anchor` keeps the C code's
/// NULL-parent fallback readable at the call sites.
fn new_text_child(
    _anchor: *mut ffi::xmlNode,
    parent: *mut ffi::xmlNode,
    ns: *mut ffi::xmlNs,
    name: &[u8],
    value: Option<&[u8]>,
) -> *mut ffi::xmlNode {
    let cname = cstr(name);
    let cv = value.map(cstr);
    unsafe {
        ffi::xmlNewTextChild(
            parent,
            ns,
            cname.as_ptr(),
            cv.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
        )
    }
}

fn clear_children(node: *mut ffi::xmlNode) {
    loop {
        let c = dom::node_children(node);
        if c.is_null() {
            break;
        }
        unsafe {
            ffi::xmlUnlinkNode(c);
            ffi::xmlFreeNode(c);
        }
    }
}

fn set_attr_value(attr: *mut ffi::xmlNode, value: &[u8]) {
    clear_children(attr);
    change_node_zval(attr, value);
}

// `change_node_zval` needs libxml2's encoder; the dom layer links it already.
unsafe extern "C" {
    fn xmlEncodeEntitiesReentrant(doc: *mut ffi::xmlDoc, input: *const u8) -> *mut u8;
    // libxml2 exports `xmlFree` as a function pointer, not a function.
    static xmlFree: Option<unsafe extern "C" fn(*mut std::ffi::c_void)>;
}

fn change_node_zval(node: *mut ffi::xmlNode, value: &[u8]) {
    // `xmlNodeSetContent` re-parses entities, so the value needs the same
    // escaping Zend applies through `xmlEncodeEntitiesReentrant`.
    let c = cstr(value);
    let buffer =
        unsafe { xmlEncodeEntitiesReentrant(ffi::php_dom_shim_node_doc(node), c.as_ptr()) };
    if !buffer.is_null() {
        unsafe {
            ffi::xmlNodeSetContent(node, buffer);
            if let Some(free) = xmlFree {
                free(buffer.cast());
            }
        }
    }
}

/// `sxe_prop_dim_exists`.
pub fn prop_dim_exists(
    vm: &mut Vm,
    o: &ZObj,
    member: &Zval,
    check_empty: bool,
    access_mode: AccessMode,
) -> bool {
    let mut access_mode = access_mode;
    let m = member.deref();
    let m = match &m {
        Zval::Str(_) | Zval::Long(_) => m,
        other => match vm.to_zstr(other) {
            Some(s) => Zval::Str(s),
            None => return false,
        },
    };
    let mut node = match get_node(vm, o) {
        Some(n) => n,
        None => return false,
    };
    let it = with(o, |d| d.iter_type.get()).unwrap_or(IterType::None);
    let (ns, is_prefix) = iter_ns(o);
    if is_long(&m) && it != IterType::AttrList {
        access_mode = AccessMode::Elements;
        if it == IterType::Child {
            node = first_node(vm, o, node);
        }
    }
    let mut attr: *mut ffi::xmlNode = std::ptr::null_mut();
    let mut test = false;
    if it == IterType::AttrList {
        access_mode = AccessMode::Attribs;
        node = first_node(vm, o, node);
        attr = node;
        test = iter_name(o).is_some();
    } else if it != IterType::Child {
        node = first_node(vm, o, node);
        attr = if node.is_null() {
            std::ptr::null_mut()
        } else {
            node_props(node)
        };
        test = false;
    }
    if node.is_null() {
        return false;
    }
    let mut exists = false;
    if access_mode == AccessMode::Attribs {
        let filter = iter_name(o);
        let matches = |a: *mut ffi::xmlNode| -> bool {
            let nm_ok = !test || filter.as_deref().is_some_and(|f| node_name_eq(a, f));
            nm_ok && match_ns(a, ns.as_deref(), is_prefix)
        };
        if let Zval::Long(off) = &m {
            let mut nodendx = 0i64;
            while !attr.is_null() && nodendx <= *off {
                if matches(attr) {
                    if nodendx == *off {
                        exists = true;
                        break;
                    }
                    nodendx += 1;
                }
                attr = attr_next(attr);
            }
        } else if let Zval::Str(n) = &m {
            while !attr.is_null() {
                if matches(attr) && node_name_eq(attr, n.as_bytes()) {
                    exists = true;
                    break;
                }
                attr = attr_next(attr);
            }
        }
        if exists && check_empty {
            let c = attr_children(attr);
            let content = if c.is_null() {
                Vec::new()
            } else {
                unsafe { dom::xmlbytes(ffi::php_dom_shim_node_content(c)) }.unwrap_or_default()
            };
            if content.is_empty() || content == b"0" {
                exists = false;
            }
        }
    } else {
        if let Zval::Long(off) = &m {
            if it == IterType::Child {
                node = first_node(vm, o, node);
            }
            let (t, _) = get_element_by_offset(o, *off, node);
            node = t;
        } else if let Zval::Str(n) = &m {
            node = find_element_by_name(o, dom::node_children(node), n.as_bytes());
        }
        if !node.is_null() {
            exists = true;
            if check_empty {
                let c = dom::node_children(node);
                let empty = if c.is_null() {
                    true
                } else if dom::node_type(c) == dom::XML_TEXT_NODE && dom::node_next(c).is_null() {
                    let content = unsafe { dom::xmlbytes(ffi::php_dom_shim_node_content(c)) }
                        .unwrap_or_default();
                    content.is_empty() || content == b"0"
                } else {
                    false
                };
                if empty {
                    exists = false;
                }
            }
        }
    }
    exists
}

/// `sxe_prop_dim_delete`.
pub fn prop_dim_delete(vm: &mut Vm, o: &ZObj, member: &Zval, access_mode: AccessMode) {
    let mut access_mode = access_mode;
    let m = member.deref();
    let m = match &m {
        Zval::Str(_) | Zval::Long(_) => m,
        other => match vm.to_zstr(other) {
            Some(s) => Zval::Str(s),
            None => return,
        },
    };
    let mut node = match get_node(vm, o) {
        Some(n) => n,
        None => return,
    };
    let it = with(o, |d| d.iter_type.get()).unwrap_or(IterType::None);
    let (ns, is_prefix) = iter_ns(o);
    if is_long(&m) && it != IterType::AttrList {
        access_mode = AccessMode::Elements;
        if it == IterType::Child {
            node = first_node(vm, o, node);
        }
    }
    let mut attr: *mut ffi::xmlNode = std::ptr::null_mut();
    let mut test = false;
    if it == IterType::AttrList {
        access_mode = AccessMode::Attribs;
        node = first_node(vm, o, node);
        attr = node;
        test = iter_name(o).is_some();
    } else if it != IterType::Child {
        node = first_node(vm, o, node);
        attr = if node.is_null() {
            std::ptr::null_mut()
        } else {
            node_props(node)
        };
        test = false;
    }
    if node.is_null() {
        return;
    }
    if let Some(dr) = docref_of(o) {
        dr.bump();
    }
    let filter = iter_name(o);
    if access_mode == AccessMode::Attribs {
        let matches = |a: *mut ffi::xmlNode| -> bool {
            let nm_ok = !test || filter.as_deref().is_some_and(|f| node_name_eq(a, f));
            nm_ok && match_ns(a, ns.as_deref(), is_prefix)
        };
        if let Zval::Long(off) = &m {
            let mut nodendx = 0i64;
            while !attr.is_null() && nodendx <= *off {
                if matches(attr) {
                    if nodendx == *off {
                        unlink_node(attr);
                        break;
                    }
                    nodendx += 1;
                }
                attr = attr_next(attr);
            }
        } else if let Zval::Str(n) = &m {
            while !attr.is_null() {
                let next = attr_next(attr);
                if matches(attr) && node_name_eq(attr, n.as_bytes()) {
                    unlink_node(attr);
                    break;
                }
                attr = next;
            }
        }
    } else if let Zval::Long(off) = &m {
        if it == IterType::Child {
            node = first_node(vm, o, node);
        }
        let (t, _) = get_element_by_offset(o, *off, node);
        if !t.is_null() {
            unlink_node(t);
        }
    } else if let Zval::Str(n) = &m {
        let mut cur = dom::node_children(node);
        while !cur.is_null() {
            let next = dom::node_next(cur);
            if dom::node_type(cur) != dom::XML_TEXT_NODE
                && node_name_eq(cur, n.as_bytes())
                && match_ns(cur, ns.as_deref(), is_prefix)
            {
                unlink_node(cur);
            }
            cur = next;
        }
    }
}

/// `sxe_unlink_node`.
///
/// shortcut: a detached subtree is not freed until its document dies (the dom
/// layer owns storage per `DocRef`); upgrade if a long-running process deletes
/// large subtrees.
fn unlink_node(node: *mut ffi::xmlNode) {
    unsafe { ffi::xmlUnlinkNode(node) };
}

// ---- property tables ------------------------------------------------------------------------

/// `get_base_node_value`: a string for a text-only node, else a view.
fn base_node_value(o: &ZObj, vm: &mut Vm, node: *mut ffi::xmlNode) -> Zval {
    let c = dom::node_children(node);
    if !c.is_null()
        && dom::node_type(c) == dom::XML_TEXT_NODE
        && unsafe { ffi::xmlIsBlankNode(c) } == 0
    {
        return Zval::Str(ZStr::from_slice(&node_list_string(doc_of(o), c)));
    }
    let (ns, is_prefix) = iter_ns(o);
    node_as_view(vm, o, node, IterType::None, None, ns.as_deref(), is_prefix)
}

/// `sxe_properties_add`.
fn properties_add(arr: &mut crate::array::ZArray, key: &[u8], value: Zval) {
    let k = crate::array::Key::from_bytes(key);
    match arr.get(&k) {
        None => {
            arr.set(k, value);
        }
        Some(cur) => {
            let cur = cur.clone();
            match cur {
                Zval::Arr(rc) => {
                    let mut m = rc;
                    Rc::make_mut(&mut m).push(value);
                    arr.set(k, Zval::Arr(m));
                }
                other => {
                    let a = crate::array::ZArray::from_list(vec![other, value]);
                    arr.set(k, Zval::arr(a));
                }
            }
        }
    }
}

/// `sxe_get_prop_hash`. `None` is the reference's `GET_NODE` failure: every
/// caller except `__debugInfo` and the internal debug view reads the node
/// before calling, so only those two report "not properly initialized".
pub fn prop_hash(vm: &mut Vm, o: &ZObj, is_debug: bool) -> Option<crate::array::ZArray> {
    // `sxe->properties`: the reference keeps one table per object and
    // `zend_hash_clean`s it at the start of every non-debug build, so the
    // views it held are released then, not when the object dies. Allocate it
    // on the first call and reuse it after that. `__debugInfo` gets its own.
    let cached = !is_debug && with(o, |d| d.properties.borrow().is_some()).unwrap_or(false);
    let mut rv = crate::array::ZArray::new();
    let Some(mut node) = with(o, |d| d.node.get()) else {
        return Some(rv);
    };
    if node.is_null() {
        return Some(rv);
    }
    let it = with(o, |d| d.iter_type.get()).unwrap_or(IterType::None);
    let (ns, is_prefix) = iter_ns(o);
    let filter = iter_name(o);
    let doc = doc_of(o);

    if is_debug || it != IterType::Child {
        if it == IterType::Element {
            node = first_node(vm, o, node);
        }
        if !node.is_null() && dom::node_type(node) != dom::XML_ENTITY_DECL {
            let mut attr = node_props(node);
            let test = filter.is_some() && it == IterType::AttrList;
            let mut zattr = crate::array::ZArray::new();
            let mut have_attr = false;
            while !attr.is_null() {
                if (!test || filter.as_deref().is_some_and(|f| node_name_eq(attr, f)))
                    && match_ns(attr, ns.as_deref(), is_prefix)
                {
                    let content = attr_children(attr);
                    let s = node_list_string(doc, content);
                    if !have_attr {
                        have_attr = true;
                        properties_add(&mut rv, b"@attributes", Zval::arr(zattr.clone()));
                    }
                    let name = dom::node_name_bytes(attr);
                    zattr.set(
                        crate::array::Key::from_bytes(&name),
                        Zval::Str(ZStr::from_slice(&s)),
                    );
                    // `ZEND_HAS_OOM()`: the allocator tripped the limit, and
                    // the walk below would keep building the table to the end
                    if crate::mem::overflow_pending() {
                        return Some(crate::array::ZArray::new());
                    }
                }
                attr = attr_next(attr);
            }
            if have_attr {
                rv.set(
                    crate::array::Key::from_bytes(b"@attributes"),
                    Zval::arr(zattr),
                );
            }
        }
    }

    let mut node = first_node(
        vm,
        o,
        with(o, |d| d.node.get()).unwrap_or(std::ptr::null_mut()),
    );
    if node.is_null() || it == IterType::AttrList {
        return Some(rv);
    }
    let mut use_iter = false;
    if dom::node_type(node) == dom::XML_ATTRIBUTE_NODE {
        let c = dom::node_children(node);
        let s = node_list_string(doc, c);
        rv.push(Zval::Str(ZStr::from_slice(&s)));
        return Some(rv);
    }
    if it != IterType::Child {
        let single = it == IterType::None
            || dom::node_children(node).is_null()
            || dom::node_parent(node).is_null()
            || dom::node_next(node).is_null()
            || !dom::node_next(dom::node_children(node)).is_null()
            || !dom::node_children(dom::node_children(node)).is_null()
            || dom::node_last(dom::node_parent(node)) == dom::node_children(dom::node_parent(node));
        if single {
            node = dom::node_children(node);
        } else {
            node = reset_iter_no_clear(vm, o, false);
            use_iter = true;
        }
    }

    while !node.is_null() {
        let blank = unsafe { ffi::xmlIsBlankNode(node) } != 0;
        let skip_text = !dom::node_children(node).is_null()
            || !dom::node_prev(node).is_null()
            || !dom::node_next(node).is_null()
            || blank;
        if skip_text {
            if dom::node_type(node) == dom::XML_TEXT_NODE {
                node = next_in_hash(o, node, use_iter);
                continue;
            }
        } else if dom::node_type(node) == dom::XML_TEXT_NODE {
            let content =
                unsafe { dom::xmlbytes(ffi::php_dom_shim_node_content(node)) }.unwrap_or_default();
            if !content.is_empty() {
                let s = node_list_string(doc, node);
                rv.push(Zval::Str(ZStr::from_slice(&s)));
                if crate::mem::overflow_pending() {
                    return Some(crate::array::ZArray::new());
                }
            }
            node = next_in_hash(o, node, use_iter);
            continue;
        }
        if dom::node_type(node) == dom::XML_ELEMENT_NODE
            && !match_ns(node, ns.as_deref(), is_prefix)
        {
            node = next_in_hash(o, node, use_iter);
            continue;
        }
        let name = dom::node_name_bytes(node);
        if name.is_empty() {
            node = next_in_hash(o, node, use_iter);
            continue;
        }
        let value = base_node_value(o, vm, node);
        if use_iter {
            rv.push(value);
        } else {
            properties_add(&mut rv, &name, value);
        }
        if dom::node_type(node) == dom::XML_ENTITY_DECL {
            break;
        }
        node = next_in_hash(o, node, use_iter);
        if crate::mem::overflow_pending() {
            // `ZEND_HAS_OOM()`: return an empty table rather than the partial
            // one, the reference's `oom:` label cleans `rv` first
            return Some(crate::array::ZArray::new());
        }
    }
    if cached {
        let old = with(o, |d| d.properties.borrow_mut().take());
        drop(old);
    }
    if !is_debug {
        with(o, |d| *d.properties.borrow_mut() = Some(rv.clone()));
    }
    Some(rv)
}

fn next_in_hash(o: &ZObj, node: *mut ffi::xmlNode, use_iter: bool) -> *mut ffi::xmlNode {
    if use_iter {
        iter_fetch(o, dom::node_next(node), false)
    } else {
        dom::node_next(node)
    }
}

/// `sxe_prop_is_empty`: the `_IS_BOOL` cast and `empty()`.
pub fn prop_is_empty(o: &ZObj) -> bool {
    let mut node = match with(o, |d| d.node.get()) {
        Some(n) if !n.is_null() => n,
        _ => return true,
    };
    let it = with(o, |d| d.iter_type.get()).unwrap_or(IterType::None);
    let (ns, is_prefix) = iter_ns(o);
    if it == IterType::Element {
        node = first_node_novm(o, node);
    }
    if !node.is_null() && dom::node_type(node) != dom::XML_ENTITY_DECL {
        let mut attr = node_props(node);
        let filter = iter_name(o);
        let test = filter.is_some() && it == IterType::AttrList;
        while !attr.is_null() {
            if (!test || filter.as_deref().is_some_and(|f| node_name_eq(attr, f)))
                && match_ns(attr, ns.as_deref(), is_prefix)
            {
                return false;
            }
            attr = attr_next(attr);
        }
    }
    let mut node = first_node_novm(o, with(o, |d| d.node.get()).unwrap_or(std::ptr::null_mut()));
    let mut is_empty = true;
    if !node.is_null() && it != IterType::AttrList {
        if dom::node_type(node) == dom::XML_ATTRIBUTE_NODE {
            return false;
        } else if it != IterType::Child {
            let parent = dom::node_parent(node);
            let single = it == IterType::None
                || dom::node_children(node).is_null()
                || parent.is_null()
                || !dom::node_next(dom::node_children(node)).is_null()
                || !dom::node_children(dom::node_children(node)).is_null()
                || dom::node_children(parent) == dom::node_last(parent);
            node = if single {
                dom::node_children(node)
            } else {
                reset_iter_no_clear_novm(o)
            };
        }
        while !node.is_null() {
            let skip = !dom::node_children(node).is_null()
                || !dom::node_prev(node).is_null()
                || !dom::node_next(node).is_null();
            if skip {
                if dom::node_type(node) == dom::XML_TEXT_NODE {
                    node = iter_step_novm(o, node);
                    continue;
                }
            } else if dom::node_type(node) == dom::XML_TEXT_NODE {
                let content = unsafe { dom::xmlbytes(ffi::php_dom_shim_node_content(node)) }
                    .unwrap_or_default();
                if !content.is_empty() {
                    is_empty = false;
                    break;
                }
                node = iter_step_novm(o, node);
                continue;
            }
            if dom::node_type(node) == dom::XML_ELEMENT_NODE
                && !match_ns(node, ns.as_deref(), is_prefix)
            {
                node = iter_step_novm(o, node);
                continue;
            }
            if dom::node_name_bytes(node).is_empty() {
                node = iter_step_novm(o, node);
                continue;
            }
            is_empty = false;
            break;
        }
    }
    is_empty
}

// The `_novm` walkers: `sxe_prop_is_empty` and the `_IS_BOOL` cast run
// without a VM (the object handler has none), and none of these paths
// allocate.

fn first_node_novm(o: &ZObj, node: *mut ffi::xmlNode) -> *mut ffi::xmlNode {
    let it = with(o, |d| d.iter_type.get()).unwrap_or(IterType::None);
    if it == IterType::None {
        return node;
    }
    reset_iter_no_clear_novm(o)
}

fn reset_iter_no_clear_novm(o: &ZObj) -> *mut ffi::xmlNode {
    let node = node_of(o);
    if node.is_null() {
        return std::ptr::null_mut();
    }
    let it = with(o, |d| d.iter_type.get()).unwrap_or(IterType::None);
    let start = if it == IterType::AttrList {
        if dom::node_type(node) == dom::XML_ATTRIBUTE_NODE {
            node
        } else {
            node_props(node)
        }
    } else {
        dom::node_children(node)
    };
    iter_fetch(o, start, false)
}

fn iter_step_novm(o: &ZObj, node: *mut ffi::xmlNode) -> *mut ffi::xmlNode {
    iter_fetch(o, dom::node_next(node), false)
}

// ---- casts ------------------------------------------------------------------------------------

/// `sxe_object_cast_ex(IS_STRING)`.
pub fn cast_string(vm: &mut Vm, o: &ZObj) -> Option<Vec<u8>> {
    let _ = vm;
    let mut node = with(o, |d| d.node.get()).unwrap_or(std::ptr::null_mut());
    let it = with(o, |d| d.iter_type.get()).unwrap_or(IterType::None);
    if it != IterType::None {
        node = first_node_novm(o, std::ptr::null_mut());
        if node.is_null() {
            return Some(Vec::new());
        }
        let c = dom::node_children(node);
        if c.is_null() {
            return Some(Vec::new());
        }
        return Some(node_list_string(doc_of(o), c));
    }
    if node.is_null() {
        let d = doc_of(o);
        if !d.is_null() {
            node = unsafe { ffi::xmlDocGetRootElement(d) };
        }
    }
    if node.is_null() {
        return Some(Vec::new());
    }
    let c = dom::node_children(node);
    if !c.is_null() {
        return Some(node_list_string(doc_of(o), c));
    }
    let t = dom::node_type(node);
    if t == dom::XML_COMMENT_NODE || t == dom::XML_PI_NODE {
        return Some(
            unsafe { dom::xmlbytes(ffi::php_dom_shim_node_content(node)) }.unwrap_or_default(),
        );
    }
    Some(Vec::new())
}

// ---- the engine hooks ------------------------------------------------------------------------

/// `sxe_property_read`.
pub fn read_property(vm: &mut Vm, o: &ZObj, name: &ZStr, is: bool) -> Option<Zval> {
    if !is_sxe(o) {
        return None;
    }
    let mode = if is { ReadMode::Is } else { ReadMode::R };
    let m = Zval::Str(name.clone());
    Some(prop_dim_read(vm, o, Some(&m), AccessMode::Elements, mode))
}

/// `sxe_property_get_adr` / `get_property_ptr_ptr`: a W/RW fetch creates the
/// element and hands back a temporary (there is no addressable slot).
pub(crate) fn property_location(
    vm: &mut Vm,
    o: &ZObj,
    name: &ZStr,
    mode: crate::vm::paths::FetchMode,
) -> Option<crate::vm::paths::Loc> {
    use crate::vm::paths::{FetchMode, Loc};
    if !is_sxe(o) {
        return None;
    }
    // `GET_NODE`: an uninitialized object reports through the error zval
    if get_node(vm, o).is_none() {
        return Some(Loc::Err);
    }
    match mode {
        // `ZEND_FETCH_OBJ_UNSET` on an intermediate segment: only the final
        // unset goes through `sxe_property_delete`, so read without creating.
        FetchMode::Unset => {
            let v = prop_dim_read(
                vm,
                o,
                Some(&Zval::Str(name.clone())),
                AccessMode::Elements,
                ReadMode::R,
            );
            Some(if vm.exception.is_some() {
                Loc::Err
            } else {
                Loc::Temp(v)
            })
        }
        m => {
            let node = node_of(o);
            let (_, found) = get_element_by_name(vm, o, node, name.as_bytes());
            if found {
                // get_property_ptr_ptr returns NULL; the engine falls back to
                // read_property and writes through that temporary.
                let rmode = if m == FetchMode::Rw || m == FetchMode::RwQuiet {
                    ReadMode::Rw
                } else {
                    ReadMode::W
                };
                let v = prop_dim_read(
                    vm,
                    o,
                    Some(&Zval::Str(name.clone())),
                    AccessMode::Elements,
                    rmode,
                );
                return Some(if vm.exception.is_some() {
                    Loc::Err
                } else {
                    Loc::Temp(v)
                });
            }
            // `sxe_property_get_adr`: writing the missing element (with a NULL
            // value) makes it exist, and that node becomes the temporary.
            let mz = Zval::Str(name.clone());
            let (ns, is_prefix) = iter_ns(o);
            let created = match prop_dim_write(vm, o, Some(&mz), None, AccessMode::Elements) {
                Some(n) => n,
                None => return Some(Loc::Err),
            };
            let v = if created.is_null() {
                let ce = o.ce().clone();
                let no = vm.instantiate_raw(&ce);
                with(&no, |d| {
                    d.node.set(std::ptr::null_mut());
                    *d.doc.borrow_mut() = docref_of(o);
                });
                Zval::Obj(no)
            } else {
                node_as_view(
                    vm,
                    o,
                    created,
                    IterType::None,
                    None,
                    ns.as_deref(),
                    is_prefix,
                )
            };
            Some(Loc::Temp(v))
        }
    }
}

/// `sxe_property_write`. Returns the assigned value (or nothing on failure).
pub fn write_property(vm: &mut Vm, o: &ZObj, name: &ZStr, v: &Zval) -> Option<Option<Zval>> {
    if !is_sxe(o) {
        return None;
    }
    let m = Zval::Str(name.clone());
    let ok = prop_dim_write(vm, o, Some(&m), Some(v), AccessMode::Elements).is_some();
    Some(if ok && vm.exception.is_none() {
        Some(v.clone())
    } else {
        None
    })
}

/// `sxe_property_exists` (isset/empty).
pub fn has_property(vm: &mut Vm, o: &ZObj, name: &ZStr, check_empty: bool) -> Option<bool> {
    if !is_sxe(o) {
        return None;
    }
    let m = Zval::Str(name.clone());
    Some(prop_dim_exists(
        vm,
        o,
        &m,
        check_empty,
        AccessMode::Elements,
    ))
}

pub fn unset_property(vm: &mut Vm, o: &ZObj, name: &ZStr) -> bool {
    if !is_sxe(o) {
        return false;
    }
    prop_dim_delete(vm, o, &Zval::Str(name.clone()), AccessMode::Elements);
    true
}

// ---- dimensions ------------------------------------------------------------------------------

pub fn dim_read(vm: &mut Vm, o: &ZObj, d: &Zval, is: bool) -> Option<Zval> {
    if !is_sxe(o) {
        return None;
    }
    let mode = if is { ReadMode::Is } else { ReadMode::R };
    Some(prop_dim_read(vm, o, Some(d), AccessMode::Attribs, mode))
}

pub fn dim_write_fetch(
    vm: &mut Vm,
    o: &ZObj,
    d: Option<&Zval>,
    mode: crate::vm::paths::FetchMode,
) -> Option<Zval> {
    use crate::vm::paths::FetchMode;
    if !is_sxe(o) {
        return None;
    }
    let rmode = match mode {
        FetchMode::Rw | FetchMode::RwQuiet => ReadMode::Rw,
        _ => ReadMode::W,
    };
    let v = prop_dim_read(vm, o, d, AccessMode::Attribs, rmode);
    if vm.exception.is_some() {
        return Some(Zval::Undef);
    }
    if mode != FetchMode::RwQuiet && !matches!(v, Zval::Obj(_)) {
        vm.notice("Indirect modification of overloaded element of SimpleXMLElement has no effect");
        return Some(Zval::Null);
    }
    Some(v)
}

pub fn dim_write(vm: &mut Vm, o: &ZObj, d: Option<&Zval>, v: &Zval) -> bool {
    if !is_sxe(o) {
        return false;
    }
    prop_dim_write(vm, o, d, Some(v), AccessMode::Attribs);
    true
}

pub fn dim_isset(vm: &mut Vm, o: &ZObj, d: &Zval, empty: bool) -> Option<bool> {
    if !is_sxe(o) {
        return None;
    }
    let e = prop_dim_exists(vm, o, d, empty, AccessMode::Attribs);
    Some(if empty { !e } else { e })
}

pub fn dim_unset(vm: &mut Vm, o: &ZObj, d: &Zval) -> bool {
    if !is_sxe(o) {
        return false;
    }
    prop_dim_delete(vm, o, d, AccessMode::Attribs);
    true
}

// ---- object handlers -------------------------------------------------------------------------

pub fn debug_props(vm: &mut Vm, o: &ZObj) -> Option<crate::array::ZArray> {
    if !is_sxe(o) {
        return None;
    }
    prop_hash(vm, o, true)
}

/// `sxe_get_properties`: reached only after the node was read (`GET_NODE`
/// already reported), so a null node yields an empty table.
pub fn properties_for(vm: &mut Vm, o: &ZObj) -> Option<crate::array::ZArray> {
    if !is_sxe(o) {
        return None;
    }
    Some(prop_hash(vm, o, false).unwrap_or_default())
}

/// `sxe_object_cast_ex` for the numeric/bool casts.
pub fn cast_number(vm: &mut Vm, o: &ZObj, want: crate::builtins::classes::NumWant) -> Option<Zval> {
    use crate::builtins::classes::NumWant;
    if !is_sxe(o) {
        return None;
    }
    if want == NumWant::Bool {
        let n = first_node_novm(o, std::ptr::null_mut());
        if !n.is_null() {
            return Some(Zval::Bool(true));
        }
        return Some(Zval::Bool(!prop_is_empty(o)));
    }
    let s = cast_string(vm, o).unwrap_or_default();
    Some(match want {
        NumWant::Long => Zval::Long(crate::vm::ops::to_long(&Zval::Str(ZStr::from_slice(&s)))),
        NumWant::Double => {
            Zval::Double(crate::vm::ops::to_double(&Zval::Str(ZStr::from_slice(&s))))
        }
        NumWant::Number => match crate::vm::ops::is_numeric_str(&s, true) {
            Some(info) => match info.num {
                crate::vm::ops::Num::Long(l) => Zval::Long(l),
                crate::vm::ops::Num::Double(d) => Zval::Double(d),
            },
            None => Zval::Long(0),
        },
        NumWant::Bool => Zval::Bool(!s.is_empty()),
    })
}

/// The `_IS_BOOL` cast without a VM (`object_bool_cast`).
pub fn cast_bool(o: &ZObj) -> bool {
    let n = first_node_novm(o, std::ptr::null_mut());
    if !n.is_null() {
        return true;
    }
    !prop_is_empty(o)
}

/// `sxe_objects_compare`.
pub fn compare(a: &ZObj, b: &ZObj) -> Option<i32> {
    if !is_sxe(a) || !is_sxe(b) {
        return None;
    }
    let na = with(a, |d| d.node.get()).unwrap_or(std::ptr::null_mut());
    let nb = with(b, |d| d.node.get()).unwrap_or(std::ptr::null_mut());
    if !na.is_null() && !nb.is_null() {
        return Some(if na == nb { 0 } else { 1 });
    }
    if na.is_null() && nb.is_null() {
        let da = doc_of(a);
        let db = doc_of(b);
        if !da.is_null() && da == db {
            return Some(0);
        }
    }
    Some(1)
}

/// `sxe_object_clone`.
pub fn clone_data(o: &ZObj) -> Option<crate::object::Extra> {
    if !is_sxe(o) {
        return None;
    }
    let nodep = with(o, |d| d.node.get()).unwrap_or(std::ptr::null_mut());
    let doc = docref_of(o)?;
    let parent = dom::node_parent(nodep);
    let is_root_element = !nodep.is_null()
        && !parent.is_null()
        && matches!(
            dom::node_type(parent),
            dom::XML_DOCUMENT_NODE | dom::XML_HTML_DOCUMENT_NODE
        );
    let data = SxeData::new();
    let (docref, newnode) = if is_root_element {
        let copied = unsafe { ffi::xmlCopyDoc(doc.ptr(), 1) };
        if copied.is_null() {
            return None;
        }
        let nd = DocRef::new(copied, doc.modern.get());
        let root = unsafe { ffi::xmlDocGetRootElement(copied) };
        (nd, root)
    } else {
        let copy = unsafe { ffi::xmlDocCopyNode(nodep, doc.ptr(), 1) };
        (doc.clone(), copy)
    };
    data.iter_type
        .set(with(o, |d| d.iter_type.get()).unwrap_or(IterType::None));
    data.iter_isprefix
        .set(with(o, |d| d.iter_isprefix.get()).unwrap_or(false));
    *data.iter_name.borrow_mut() = iter_name(o);
    *data.iter_nsprefix.borrow_mut() = with(o, |d| d.iter_nsprefix.borrow().clone()).flatten();
    data.node.set(newnode);
    *data.doc.borrow_mut() = Some(docref);
    Some(crate::object::Extra::Native(Box::new(data)))
}
