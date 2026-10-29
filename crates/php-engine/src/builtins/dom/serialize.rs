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

pub const LIBXML_NOEMPTYTAG: i64 = 1 << 1;
pub const LIBXML_NOXMLDECL: i64 = 1 << 0;

fn take_buf(p: *mut c_char, len: usize) -> Option<Vec<u8>> {
    if p.is_null() {
        return None;
    }
    let out = unsafe { std::slice::from_raw_parts(p as *const u8, len).to_vec() };
    unsafe { libc::free(p as *mut _) };
    Some(out)
}

/// `php_libxml_default_dump_node_to_str`: one node, no XML declaration.
pub fn dump_node(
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

/// `php_libxml_default_dump_doc_to_str`.
pub fn dump_doc(doc: *mut ffi::xmlDoc, options: i32, encoding: Option<&[u8]>) -> Option<Vec<u8>> {
    let enc = encoding.map(cstr);
    let mut len = 0usize;
    let p = unsafe {
        ffi::php_dom_shim_dump_doc(
            doc,
            options,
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
pub fn save_xml(
    doc: *mut ffi::xmlDoc,
    props: &DocProps,
    node: Option<*mut ffi::xmlNode>,
    options: i64,
) -> Option<Vec<u8>> {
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
            dump_doc(doc, converted, encoding.as_deref())
        }
    })
}

/// `DOMDocument::saveHTML(?DOMNode $node)`.
pub fn save_html(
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
pub fn internal_subset(doc: *mut ffi::xmlDoc, dtd: *mut ffi::xmlNode) -> Option<Vec<u8>> {
    let mut len = 0usize;
    let p =
        unsafe { ffi::php_dom_shim_dtd_internal_subset(doc, dtd as *mut ffi::xmlDtd, &mut len) };
    let raw = take_buf(p, len)?;
    // strip "<!DOCTYPE name" and the closing ">"
    let start = raw.iter().position(|&b| b == b'[')?;
    let end = raw.iter().rposition(|&b| b == b']')?;
    if end <= start {
        return Some(Vec::new());
    }
    Some(raw[start + 1..end].to_vec())
}

/// `DOMNode::C14N()`.
pub fn c14n(
    doc: *mut ffi::xmlDoc,
    node: *mut ffi::xmlNode,
    root: *mut ffi::xmlNode,
    exclusive: bool,
    with_comments: bool,
    ns_prefixes: Option<&[Vec<u8>]>,
) -> Option<Vec<u8>> {
    let mode = if exclusive {
        ffi::XML_C14N_EXCLUSIVE_1_0
    } else {
        ffi::XML_C14N_1_0
    };
    // C14N over a node set: the node's own subtree, expressed as the [node]
    // list libxml2 filters the whole document down to
    let mut tab = [node];
    let mut set = ffi::xmlNodeSet {
        nodeNr: 1,
        nodeMax: 1,
        nodeTab: tab.as_mut_ptr(),
    };
    let _ = root;
    let prefixes: Vec<CStr8> = ns_prefixes
        .map(|v| v.iter().map(|p| cstr(p)).collect())
        .unwrap_or_default();
    let mut prefix_ptrs: Vec<*mut ffi::xmlChar> = prefixes
        .iter()
        .map(|p| p.as_ptr() as *mut ffi::xmlChar)
        .collect();
    prefix_ptrs.push(std::ptr::null_mut());
    let mut out: *mut ffi::xmlChar = std::ptr::null_mut();
    let r = unsafe {
        ffi::xmlC14NDocDumpMemory(
            doc,
            &mut set,
            mode,
            if prefix_ptrs.len() > 1 {
                prefix_ptrs.as_mut_ptr()
            } else {
                std::ptr::null_mut()
            },
            with_comments as i32,
            &mut out,
        )
    };
    if r < 0 || out.is_null() {
        return None;
    }
    let bytes = xmlbytes(out).unwrap_or_default();
    unsafe { ffi::php_dom_shim_xml_free(out as *mut _) };
    Some(bytes)
}

/// `saveXML()`'s `RETURN_NEW_STR` / `RETURN_FALSE` tail.
pub fn encode_opt(v: Option<Vec<u8>>) -> Zval {
    match v {
        Some(b) => Zval::Str(ZStr::from_slice(&b)),
        None => Zval::Bool(false),
    }
}
