//! XML/HTML serialisation for ext/dom.
//!
//! `DOMDocument::saveXML()` and friends go through libxml2's own dumper, which
//! is what makes `formatOutput`, `LIBXML_NOEMPTYTAG` and the encoding
//! round-trip match byte for byte.
//!
//! shortcut: the modern `Dom\` classes use the same libxml2 dumper, not
//! `xml_serializer.c`'s spec algorithm (namespace fixup and the treatment of
//! comments differ in corner cases); upgrade when a `Dom\` serialisation test
//! disagrees.

use std::os::raw::c_char;

use super::CStr8;
use super::*;
use crate::zval::Zval;

pub const LIBXML_NOEMPTYTAG: i64 = 1 << 2;
pub const LIBXML_NOXMLDECL: i64 = 1 << 1;

/// Check the modern serializer's stack budget before passing the tree to
/// libxml, whose dumper has no PHP stack-limit callback.
pub(super) fn check_xml_stack(vm: &mut crate::vm::Vm, node: *mut ffi::xmlNode) -> bool {
    if vm.stack_limit == 0 {
        return true;
    }
    if vm.stack_overflowed() {
        vm.plain_error("Maximum call stack size reached. Infinite recursion?");
        return false;
    }
    if matches!(
        node_type(node),
        XML_ELEMENT_NODE | XML_DOCUMENT_NODE | XML_HTML_DOCUMENT_NODE | XML_DOCUMENT_FRAG_NODE
    ) {
        let mut child = node_children(node);
        while !child.is_null() {
            if !check_xml_stack(vm, child) {
                return false;
            }
            child = node_next(child);
        }
    }
    true
}

fn take_buf(p: *mut c_char, len: usize) -> Option<Vec<u8>> {
    if p.is_null() {
        return None;
    }
    let out = unsafe { std::slice::from_raw_parts(p as *const u8, len).to_vec() };
    unsafe { libc::free(p as *mut _) };
    Some(out)
}

/// `php_libxml_default_dump_node_to_str`: one node, no XML declaration.
pub(crate) fn dump_node(
    doc: *mut ffi::xmlDoc,
    node: *mut ffi::xmlNode,
    format: bool,
    encoding: Option<&[u8]>,
) -> Option<Vec<u8>> {
    let enc = encoding.map(cstr);
    let mut len = 0usize;
    let p = unsafe {
        ffi::php_dom_shim_dump_node(
            doc,
            node,
            format as i32,
            enc.as_ref().map_or(std::ptr::null(), |c| {
                c.as_ptr() as *const std::os::raw::c_char
            }),
            &mut len,
        )
    };
    take_buf(p, len)
}

/// `php_new_dom_dump_node_to_str_ex`: the modern document handlers' serializer,
/// which has no XML stack walk of its own.
pub fn dump_modern(doc: *mut ffi::xmlDoc, node: Option<*mut ffi::xmlNode>) -> Option<Vec<u8>> {
    html5::xml::save(doc, node, 0, false)
}

/// `php_libxml_default_dump_doc_to_str`.
pub(crate) fn dump_doc(
    doc: *mut ffi::xmlDoc,
    options: i32,
    modern: bool,
    encoding: Option<&[u8]>,
) -> Option<Vec<u8>> {
    let enc = encoding.map(cstr);
    let mut len = 0usize;
    let p = unsafe {
        ffi::php_dom_shim_dump_doc(
            doc,
            options,
            i32::from(modern),
            enc.as_ref().map_or(std::ptr::null(), |c| {
                c.as_ptr() as *const std::os::raw::c_char
            }),
            &mut len,
        )
    };
    take_buf(p, len)
}

/// Run `f` with `xmlSaveNoEmptyTags` set the way `dom_document_save_xml` does.
pub fn with_no_empty_tags<T>(no_empty: bool, f: impl FnOnce() -> T) -> T {
    let old = unsafe { ffi::php_dom_shim_get_save_no_empty_tags() };
    unsafe { ffi::php_dom_shim_set_save_no_empty_tags(no_empty as i32) };
    let r = f();
    unsafe { ffi::php_dom_shim_set_save_no_empty_tags(old) };
    r
}

/// `dom_document_save_xml`: `saveXML(?DOMNode $node, int $options)`.
pub(crate) fn save_xml(
    vm: &mut crate::vm::Vm,
    doc: *mut ffi::xmlDoc,
    props: &DocProps,
    node: Option<*mut ffi::xmlNode>,
    options: i64,
    modern: bool,
) -> Option<Vec<u8>> {
    if modern && !check_xml_stack(vm, node.unwrap_or(doc.cast())) {
        return None;
    }
    if modern && let Some(output) = html5::xml::save(doc, node, options, props.formatoutput) {
        return Some(output);
    }
    let encoding = unsafe { xmlbytes(ffi::php_dom_shim_doc_encoding(doc)) };
    let no_empty = options & LIBXML_NOEMPTYTAG != 0;
    with_no_empty_tags(no_empty, || match node {
        Some(n) => {
            let format = props.formatoutput;
            dump_node(doc, n, format, encoding.as_deref())
        }
        None => {
            let mut converted = ffi::XML_SAVE_AS_XML;
            if options & LIBXML_NOXMLDECL != 0 {
                converted |= ffi::XML_SAVE_NO_DECL;
            }
            if props.formatoutput {
                converted |= ffi::XML_SAVE_FORMAT;
            }
            dump_doc(doc, converted, modern, encoding.as_deref())
        }
    })
}

/// `DOMDocument::saveHTML(?DOMNode $node)`.
pub(crate) fn save_html(
    doc: *mut ffi::xmlDoc,
    props: &DocProps,
    node: Option<*mut ffi::xmlNode>,
) -> Option<Vec<u8>> {
    let mut len = 0usize;
    let p = unsafe {
        ffi::php_dom_shim_save_html(
            doc,
            node.unwrap_or(std::ptr::null_mut()),
            props.formatoutput as i32,
            &mut len,
        )
    };
    take_buf(p, len)
}

/// The DTD's `[ ... ]` internal subset, for `DOMDocumentType::$internalSubset`.
pub(crate) fn internal_subset(doc: *mut ffi::xmlDoc, dtd: *mut ffi::xmlNode) -> Option<Vec<u8>> {
    let mut len = 0usize;
    let p =
        unsafe { ffi::php_dom_shim_dtd_internal_subset(doc, dtd as *mut ffi::xmlDtd, &mut len) };
    take_buf(p, len)
}

/// Canonicalize the document, a subtree, or an XPath-selected node set.
pub(crate) fn c14n(
    doc: *mut ffi::xmlDoc,
    subtree: *mut ffi::xmlNode,
    nodes: *mut ffi::xmlNodeSet,
    exclusive: bool,
    with_comments: bool,
    ns_prefixes: &[CStr8],
) -> Option<Vec<u8>> {
    let mode = if exclusive {
        ffi::XML_C14N_EXCLUSIVE_1_0
    } else {
        ffi::XML_C14N_1_0
    };
    let mut prefixes: Vec<_> = ns_prefixes
        .iter()
        .map(|p| p.as_ptr() as *mut ffi::xmlChar)
        .collect();
    prefixes.push(std::ptr::null_mut());
    let mut len = 0;
    let result = unsafe {
        ffi::php_dom_shim_c14n(
            doc,
            subtree,
            nodes,
            mode,
            prefixes.as_mut_ptr(),
            i32::from(with_comments),
            &mut len,
        )
    };
    take_buf(result, len)
}

/// `saveXML()`'s `RETURN_NEW_STR` / `RETURN_FALSE` tail.
pub fn encode_opt(v: Option<Vec<u8>>) -> Zval {
    match v {
        Some(b) => Zval::Str(ZStr::from_slice(&b)),
        None => Zval::Bool(false),
    }
}
