//! XML serialization of HTML trees with namespace scoping.

use super::super::*;
use indexmap::IndexMap;
use std::collections::BTreeMap;

fn escape(out: &mut Vec<u8>, bytes: &[u8], attr: bool) {
    for &byte in bytes {
        match byte {
            b'&' => out.extend_from_slice(b"&amp;"),
            b'<' => out.extend_from_slice(b"&lt;"),
            b'>' => out.extend_from_slice(b"&gt;"),
            b'"' if attr => out.extend_from_slice(b"&quot;"),
            b'\t' if attr => out.extend_from_slice(b"&#9;"),
            b'\n' if attr => out.extend_from_slice(b"&#10;"),
            b'\r' => out.extend_from_slice(b"&#13;"),
            _ => out.push(byte),
        }
    }
}

fn entity(out: &mut Vec<u8>, node: ffi::xmlNodePtr) {
    out.push(b'&');
    out.extend_from_slice(&node_name_bytes(node));
    out.push(b';');
}

fn attribute(out: &mut Vec<u8>, node: ffi::xmlNodePtr, name: &[u8], prefix: &[u8]) {
    if !prefix.is_empty() {
        out.extend_from_slice(prefix);
        out.push(b':');
    }
    out.extend_from_slice(name);
    out.extend_from_slice(b"=\"");
    let mut child = node_children(node);
    while !child.is_null() {
        match node_type(child) {
            XML_TEXT_NODE => escape(out, &node::node_content_bytes(child), true),
            XML_ENTITY_REF_NODE => {
                out.push(b'&');
                escape(out, &node_name_bytes(child), true);
                out.push(b';');
            }
            _ => {}
        }
        child = node_next(child);
    }
    out.push(b'"');
}

fn literal(out: &mut Vec<u8>, bytes: &[u8]) -> Option<()> {
    let quote = if !bytes.contains(&b'"') {
        b'"'
    } else if !bytes.contains(&b'\'') {
        b'\''
    } else {
        return None;
    };
    out.push(quote);
    out.extend_from_slice(bytes);
    out.push(quote);
    Some(())
}

const XMLNS: &[u8] = b"http://www.w3.org/2000/xmlns/";
const XML: &[u8] = b"http://www.w3.org/XML/1998/namespace";

type Bindings = Rc<IndexMap<Vec<u8>, Vec<u8>>>;

fn bind(out: &mut Vec<u8>, bindings: &mut Bindings, prefix: &[u8], uri: &[u8]) {
    if bindings.get(prefix).map(Vec::as_slice).unwrap_or_default() == uri {
        return;
    }
    out.extend_from_slice(b" xmlns");
    if !prefix.is_empty() {
        out.push(b':');
        out.extend_from_slice(prefix);
    }
    out.extend_from_slice(b"=\"");
    escape(out, uri, true);
    out.push(b'"');
    let bindings = Rc::make_mut(bindings);
    bindings.shift_remove(prefix);
    bindings.insert(prefix.to_vec(), uri.to_vec());
}

fn attribute_prefix(
    preferred: Vec<u8>,
    uri: &[u8],
    bindings: &Bindings,
    local: &BTreeMap<Vec<u8>, Vec<u8>>,
    next: &mut usize,
) -> Vec<u8> {
    if bindings.get(&preferred).is_some_and(|bound| bound == uri) && !preferred.is_empty() {
        return preferred;
    }
    // PHP prefers the most recently introduced in-scope binding.
    if let Some((prefix, _)) = bindings
        .iter()
        .rev()
        .find(|(prefix, bound)| !prefix.is_empty() && *bound == uri)
    {
        return prefix.clone();
    }
    if !preferred.is_empty() && !local.contains_key(&preferred) {
        return preferred;
    }
    loop {
        let prefix = format!("ns{next}").into_bytes();
        *next += 1;
        if !local.contains_key(&prefix) {
            return prefix;
        }
    }
}

enum Event {
    Node(ffi::xmlNodePtr, bool, Bindings, Option<usize>, bool),
    Close(Vec<u8>, Option<usize>),
}

fn indent(out: &mut Vec<u8>, depth: usize) {
    out.push(b'\n');
    out.resize(out.len() + 2 * depth, b' ');
}

fn can_indent(mut child: ffi::xmlNodePtr) -> bool {
    if child.is_null() {
        return false;
    }
    while !child.is_null() {
        if matches!(
            node_type(child),
            XML_TEXT_NODE | XML_CDATA_SECTION_NODE | XML_ENTITY_REF_NODE
        ) {
            return false;
        }
        child = node_next(child);
    }
    true
}

pub(in crate::builtins::dom) fn save(
    doc: ffi::xmlDocPtr,
    selected: Option<ffi::xmlNodePtr>,
    options: i64,
    format: bool,
) -> Option<Vec<u8>> {
    let encoding = unsafe { xmlbytes(ffi::php_dom_shim_doc_encoding(doc)) }?;
    let output_encoding = if encoding.eq_ignore_ascii_case(b"UTF-8") {
        encoding_rs::UTF_8
    } else if encoding.eq_ignore_ascii_case(b"UTF-16LE") {
        encoding_rs::UTF_16LE
    } else if encoding.eq_ignore_ascii_case(b"UTF-16BE") {
        encoding_rs::UTF_16BE
    } else {
        match encoding.as_slice() {
            b"windows-1250" | b"windows-1251" | b"windows-1252" | b"windows-1253"
            | b"windows-1254" | b"windows-1255" | b"windows-1256" | b"windows-1257"
            | b"windows-1258" | b"ISO-8859-2" | b"ISO-8859-3" | b"ISO-8859-4" | b"ISO-8859-5"
            | b"ISO-8859-6" | b"ISO-8859-7" | b"ISO-8859-8" | b"ISO-8859-10" | b"ISO-8859-13"
            | b"ISO-8859-14" | b"ISO-8859-15" | b"KOI8-R" | b"KOI8-U" | b"IBM866" => {
                encoding_rs::Encoding::for_label(&encoding)?
            }
            _ => return None,
        }
    };
    let root = selected.unwrap_or(doc.cast());
    let document = matches!(node_type(root), XML_HTML_DOCUMENT_NODE | XML_DOCUMENT_NODE);
    let mut out = Vec::new();
    if document && options & serialize::LIBXML_NOXMLDECL == 0 {
        out.extend_from_slice(b"<?xml version=\"");
        out.extend_from_slice(&unsafe { xmlbytes(ffi::php_dom_shim_doc_version(doc)) }?);
        out.extend_from_slice(b"\" encoding=\"");
        out.extend_from_slice(&encoding);
        out.push(b'"');
        match unsafe { ffi::php_dom_shim_doc_standalone(doc) } {
            1 => out.extend_from_slice(b" standalone=\"yes\""),
            0 => out.extend_from_slice(b" standalone=\"no\""),
            _ => {}
        }
        out.extend_from_slice(b"?>\n");
    }
    let mut next_prefix = 1;
    let mut events = vec![Event::Node(
        root,
        false,
        Rc::new(IndexMap::from([(
            b"xml".to_vec(),
            b"http://www.w3.org/XML/1998/namespace".to_vec(),
        )])),
        format.then_some(0),
        false,
    )];
    while let Some(event) = events.pop() {
        let (node, siblings, mut bindings, depth, leading_indent) = match event {
            Event::Close(name, depth) => {
                if let Some(depth) = depth {
                    indent(&mut out, depth);
                }
                out.extend_from_slice(b"</");
                out.extend_from_slice(&name);
                out.push(b'>');
                continue;
            }
            Event::Node(node, siblings, bindings, depth, leading_indent) => {
                (node, siblings, bindings, depth, leading_indent)
            }
        };
        if node.is_null() {
            continue;
        }
        if leading_indent && let Some(depth) = depth {
            indent(&mut out, depth);
        }
        if siblings {
            events.push(Event::Node(
                node_next(node),
                true,
                bindings.clone(),
                depth,
                leading_indent,
            ));
        }
        match node_type(node) {
            XML_HTML_DOCUMENT_NODE | XML_DOCUMENT_NODE | XML_DOCUMENT_FRAG_NODE => {
                events.push(Event::Node(
                    node_children(node),
                    true,
                    bindings,
                    depth,
                    false,
                ));
            }
            XML_ELEMENT_NODE => {
                let original_prefix = node_prefix(node).unwrap_or_default();
                let mut prefix = original_prefix.clone();
                let namespace = node_ns_href(node).unwrap_or_default();
                let html = namespace == b"http://www.w3.org/1999/xhtml";
                let local = node_name_bytes(node);
                if local.contains(&b':') || (namespace.is_empty() && !prefix.is_empty()) {
                    return None;
                }
                // For a prefixed element PHP can reuse an in-scope prefix for
                // the namespace even when the node requests a different one.
                if !prefix.is_empty()
                    && bindings.get(&prefix) != Some(&namespace)
                    && let Some((candidate, _)) = bindings
                        .iter()
                        .rev()
                        .find(|(prefix, bound)| !prefix.is_empty() && **bound == namespace)
                {
                    prefix = candidate.clone();
                }
                let mut name = prefix.clone();
                if !name.is_empty() {
                    name.push(b':');
                }
                name.extend_from_slice(&local);
                out.push(b'<');
                out.extend_from_slice(&name);
                let mut ns = unsafe { ffi::php_dom_shim_node_ns_def(node) };
                let mut local_bindings = BTreeMap::new();
                while !ns.is_null() {
                    let declared_prefix = ns_prefix(ns).unwrap_or_default();
                    let uri = ns_href(ns).unwrap_or_default();
                    if prefix != original_prefix
                        && declared_prefix == original_prefix
                        && uri == namespace
                    {
                        ns = unsafe { ffi::php_dom_shim_ns_next(ns) };
                        continue;
                    }
                    if (declared_prefix == prefix && uri != namespace)
                        || local_bindings
                            .insert(declared_prefix.clone(), uri.clone())
                            .is_some()
                    {
                        return None;
                    }
                    bind(&mut out, &mut bindings, &declared_prefix, &uri);
                    ns = unsafe { ffi::php_dom_shim_ns_next(ns) };
                }
                bind(&mut out, &mut bindings, &prefix, &namespace);
                local_bindings.insert(prefix, namespace);
                let first_attr = unsafe { ffi::php_dom_shim_node_properties(node) };
                let mut attr = first_attr;
                while !attr.is_null() {
                    if node_ns_href(attr).as_deref() == Some(XMLNS) {
                        let declared = node_name_bytes(attr);
                        if node_prefix(attr).as_deref() != Some(b"xmlns") || declared == b"xmlns" {
                            return None;
                        }
                        let child = node_children(attr);
                        if node_type(child) != XML_TEXT_NODE || !node_next(child).is_null() {
                            return None;
                        }
                        let uri = node::node_content_bytes(child);
                        if uri == XML {
                            attr = node_next(attr);
                            continue;
                        }
                        if uri.is_empty()
                            || declared == b"xml"
                            || local_bindings
                                .get(&declared)
                                .is_some_and(|bound| *bound != uri)
                        {
                            return None;
                        }
                        local_bindings.insert(declared.clone(), uri.clone());
                        let scope = Rc::make_mut(&mut bindings);
                        scope.shift_remove(&declared);
                        scope.insert(declared, uri);
                    }
                    attr = node_next(attr);
                }
                attr = first_attr;
                while !attr.is_null() {
                    if node_ns_href(attr).as_deref() == Some(XMLNS) {
                        if node::node_content_bytes(node_children(attr)) != XML {
                            out.push(b' ');
                            attribute(&mut out, attr, &node_name_bytes(attr), b"xmlns");
                        }
                        attr = node_next(attr);
                        continue;
                    }
                    let name = node_name_bytes(attr);
                    if name == b"xmlns" || name.contains(&b':') {
                        return None;
                    }
                    let mut prefix = node_prefix(attr).unwrap_or_default();
                    if let Some(uri) = node_ns_href(attr) {
                        if prefix == b"xmlns"
                            || uri.is_empty()
                            || (prefix == b"xml" && uri != b"http://www.w3.org/XML/1998/namespace")
                        {
                            return None;
                        }
                        prefix = attribute_prefix(
                            prefix,
                            &uri,
                            &bindings,
                            &local_bindings,
                            &mut next_prefix,
                        );
                        bind(&mut out, &mut bindings, &prefix, &uri);
                        local_bindings.insert(prefix.clone(), uri);
                    }
                    out.push(b' ');
                    attribute(&mut out, attr, &name, &prefix);
                    attr = node_next(attr);
                }
                let child = node_children(node);
                if child.is_null() && options & serialize::LIBXML_NOEMPTYTAG == 0 {
                    if !html {
                        out.extend_from_slice(b"/>");
                        continue;
                    }
                    if super::serialize::is_void(node) || local == b"menuitem" {
                        out.extend_from_slice(b" />");
                        continue;
                    }
                }
                out.push(b'>');
                let formatted = depth.filter(|_| can_indent(child));
                events.push(Event::Close(name, formatted));
                events.push(Event::Node(
                    child,
                    true,
                    bindings,
                    formatted.map(|depth| depth + 1),
                    true,
                ));
            }
            XML_ATTRIBUTE_NODE => attribute(
                &mut out,
                node,
                &node_name_bytes(node),
                &node_prefix(node).unwrap_or_default(),
            ),
            XML_TEXT_NODE => escape(&mut out, &node::node_content_bytes(node), false),
            XML_COMMENT_NODE => {
                out.extend_from_slice(b"<!--");
                out.extend_from_slice(&node::node_content_bytes(node));
                out.extend_from_slice(b"-->");
            }
            XML_PI_NODE => {
                out.extend_from_slice(b"<?");
                out.extend_from_slice(&node_name_bytes(node));
                out.push(b' ');
                out.extend_from_slice(&node::node_content_bytes(node));
                out.extend_from_slice(b"?>");
            }
            XML_CDATA_SECTION_NODE => {
                out.extend_from_slice(b"<![CDATA[");
                out.extend_from_slice(&node::node_content_bytes(node));
                out.extend_from_slice(b"]]>");
            }
            XML_ENTITY_REF_NODE => entity(&mut out, node),
            XML_DTD_NODE if node_children(node).is_null() => {
                let dtd = node.cast::<ffi::xmlDtd>();
                let public = unsafe { xmlbytes(ffi::php_dom_shim_dtd_external_id(dtd)) };
                let system = unsafe { xmlbytes(ffi::php_dom_shim_dtd_system_id(dtd)) };
                out.extend_from_slice(b"<!DOCTYPE ");
                out.extend_from_slice(&node_name_bytes(node));
                if let Some(public) = public {
                    out.extend_from_slice(b" PUBLIC ");
                    literal(&mut out, &public)?;
                    out.push(b' ');
                    literal(&mut out, system.as_deref().unwrap_or_default())?;
                } else if let Some(system) = system {
                    out.extend_from_slice(b" SYSTEM ");
                    literal(&mut out, &system)?;
                }
                out.extend_from_slice(b">\n");
            }
            _ => return None,
        }
    }
    if output_encoding == encoding_rs::UTF_8 {
        return Some(out);
    }
    if output_encoding == encoding_rs::UTF_16LE || output_encoding == encoding_rs::UTF_16BE {
        return Some(super::serialize::encode(out, output_encoding));
    }

    let text = std::str::from_utf8(&out).ok()?;
    // The legacy backend can differ on undefined Windows bytes and on the
    // numeric references it emits when a character cannot be represented.
    if text.chars().any(|ch| matches!(ch, '\u{80}'..='\u{9f}')) {
        return None;
    }
    let (encoded, _, had_errors) = output_encoding.encode(text);
    (!had_errors).then(|| encoded.into_owned())
}
