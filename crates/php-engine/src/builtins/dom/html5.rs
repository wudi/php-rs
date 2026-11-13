//! Parse modern HTML with xmloxide. Materialization is the boundary to the
//! current DOM storage, which is still shared with SimpleXML and XSL.

use std::collections::HashMap;
use std::ptr::null_mut;

use encoding_rs::{Encoding, UTF_8};
use xmloxide::{Document, tree::NodeKind};

use super::{XML_HTML_DOCUMENT_NODE, cstr, ffi};

pub const NO_IMPLIED: i64 = 1 << 13;
pub const NO_DEFAULT_NS: i64 = 1 << 31;
pub const VALID_OPTIONS: i64 =
    NO_IMPLIED | NO_DEFAULT_NS | (ffi::XML_PARSE_NOERROR | ffi::XML_PARSE_COMPACT) as i64;

const XHTML: &str = "http://www.w3.org/1999/xhtml";

pub fn parse(
    source: &[u8],
    options: i64,
    encoding: Option<&'static Encoding>,
) -> Option<ffi::xmlDocPtr> {
    let (encoding, source) = match (encoding, Encoding::for_bom(source)) {
        (None, Some((detected, skip))) => (detected, &source[skip..]),
        (Some(encoding), _) => (encoding, source),
        (None, None) => (UTF_8, source),
    };
    let (source, _) = encoding.decode_without_bom_handling(source);
    let parse_options = xmloxide::html5::Html5ParseOptions {
        scripting: false,
        fragment_context: None,
    };
    let parsed = xmloxide::html5::parse_html5_with_options(&source, &parse_options).ok()?;

    let doc = unsafe { ffi::xmlNewDoc(cstr(b"1.0").as_ptr()) };
    if doc.is_null() {
        return None;
    }
    let encoding = cstr(encoding.name().as_bytes());
    unsafe {
        ffi::php_dom_shim_doc_set_type(doc, XML_HTML_DOCUMENT_NODE);
        ffi::php_dom_shim_doc_set_encoding(doc, ffi::php_dom_shim_xml_strdup(encoding.as_ptr()));
    }
    if materialize(doc, &parsed, options & NO_DEFAULT_NS == 0).is_none() {
        unsafe { ffi::xmlFreeDoc(doc) };
        return None;
    }
    Some(doc)
}

fn namespace<'a>(
    xml_namespace: ffi::xmlNsPtr,
    cache: &mut HashMap<(&'a str, Option<&'a str>), ffi::xmlNsPtr>,
    uri: &'a str,
    prefix: Option<&'a str>,
) -> ffi::xmlNsPtr {
    *cache.entry((uri, prefix)).or_insert_with(|| {
        let href = cstr(uri.as_bytes());
        let prefix = prefix.map(|prefix| cstr(prefix.as_bytes()));
        let prefix = prefix.as_ref().map_or(std::ptr::null(), |p| p.as_ptr());
        unsafe {
            if uri == "http://www.w3.org/XML/1998/namespace" {
                return xml_namespace;
            }
            let ns = ffi::xmlNewNs(null_mut(), href.as_ptr(), prefix);
            if !ns.is_null() {
                // libxml reserves the first oldNs entry for the xml prefix.
                ffi::php_dom_shim_ns_set_next(ns, ffi::php_dom_shim_ns_next(xml_namespace));
                ffi::php_dom_shim_ns_set_next(xml_namespace, ns);
            }
            ns
        }
    })
}

fn materialize(doc: ffi::xmlDocPtr, parsed: &Document, default_namespace: bool) -> Option<()> {
    let xml_namespace = unsafe { ffi::xmlSearchNs(doc, doc.cast(), cstr(b"xml").as_ptr()) };
    if xml_namespace.is_null() {
        return None;
    }
    let mut namespaces = HashMap::new();
    let mut stack = vec![(doc.cast(), parsed.children(parsed.root()))];
    while let Some((parent, children)) = stack.last_mut() {
        let Some(id) = children.next() else {
            stack.pop();
            continue;
        };
        let node = match &parsed.node(id).kind {
            NodeKind::Element {
                name,
                prefix,
                namespace: uri,
                attributes,
            } => {
                let ns = default_namespace.then(|| uri.as_deref().unwrap_or(XHTML));
                let ns = ns.map_or(null_mut(), |uri| {
                    namespace(xml_namespace, &mut namespaces, uri, prefix.as_deref())
                });
                let node = unsafe {
                    ffi::xmlNewDocNode(doc, ns, cstr(name.as_bytes()).as_ptr(), std::ptr::null())
                };
                let node = append(*parent, node)?;
                for attribute in attributes {
                    let name = cstr(attribute.name.as_bytes());
                    let value = cstr(attribute.value.as_bytes());
                    let ns = attribute.namespace.as_deref().map_or(null_mut(), |uri| {
                        namespace(
                            xml_namespace,
                            &mut namespaces,
                            uri,
                            attribute.prefix.as_deref(),
                        )
                    });
                    let attr =
                        unsafe { ffi::xmlNewNsProp(node, ns, name.as_ptr(), value.as_ptr()) };
                    if attr.is_null() {
                        return None;
                    }
                }
                node
            }
            NodeKind::Text { content } => append(*parent, unsafe {
                ffi::xmlNewDocTextLen(doc, content.as_ptr(), content.len().try_into().ok()?)
            })?,
            NodeKind::Comment { content } => append(*parent, unsafe {
                ffi::xmlNewDocComment(doc, cstr(content.as_bytes()).as_ptr())
            })?,
            NodeKind::DocumentType {
                name,
                public_id,
                system_id,
                ..
            } => {
                let name = cstr(name.as_bytes());
                let public = public_id.as_ref().map(|id| cstr(id.as_bytes()));
                let system = system_id.as_ref().map(|id| cstr(id.as_bytes()));
                let dtd = unsafe {
                    ffi::xmlCreateIntSubset(
                        doc,
                        name.as_ptr(),
                        public.as_ref().map_or(std::ptr::null(), |id| id.as_ptr()),
                        system.as_ref().map_or(std::ptr::null(), |id| id.as_ptr()),
                    )
                };
                if dtd.is_null() {
                    return None;
                }
                // libxml inserts the subset itself. Reattach it at its actual
                // position relative to document comments.
                unsafe {
                    ffi::xmlUnlinkNode(dtd.cast());
                    if ffi::xmlAddChild(*parent, dtd.cast()).is_null() {
                        ffi::xmlFreeDtd(dtd);
                        return None;
                    }
                    ffi::php_dom_shim_doc_set_int_subset(doc, dtd);
                }
                continue;
            }
            _ => return None,
        };
        stack.push((node, parsed.children(id)));
    }
    Some(())
}

fn append(parent: ffi::xmlNodePtr, node: ffi::xmlNodePtr) -> Option<ffi::xmlNodePtr> {
    if node.is_null() {
        return None;
    }
    let inserted = unsafe { ffi::xmlAddChild(parent, node) };
    if inserted.is_null() {
        unsafe { ffi::xmlFreeNode(node) };
        return None;
    }
    Some(inserted)
}
