//! HTML fragment serialization over the current DOM tree.

use super::super::*;
use encoding_rs::{EncoderResult, Encoding, UTF_8, UTF_16BE, UTF_16LE};

const HTML: &[u8] = b"http://www.w3.org/1999/xhtml";
const SVG: &[u8] = b"http://www.w3.org/2000/svg";
const MATH: &[u8] = b"http://www.w3.org/1998/Math/MathML";

fn html_element(node: *mut ffi::xmlNode) -> bool {
    node_type(node) == XML_ELEMENT_NODE && node_ns_href(node).as_deref() == Some(HTML)
}

fn escape(out: &mut Vec<u8>, input: &[u8], attribute: bool) {
    let mut input = input;
    while let Some((&byte, tail)) = input.split_first() {
        input = tail;
        match byte {
            b'&' => out.extend_from_slice(b"&amp;"),
            b'<' if !attribute => out.extend_from_slice(b"&lt;"),
            b'>' if !attribute => out.extend_from_slice(b"&gt;"),
            b'"' if attribute => out.extend_from_slice(b"&quot;"),
            0xc2 if input.first() == Some(&0xa0) => {
                out.extend_from_slice(b"&nbsp;");
                input = &input[1..];
            }
            _ => out.push(byte),
        }
    }
}

fn name(out: &mut Vec<u8>, node: *mut ffi::xmlNode, attribute: bool) {
    let local = node_name_bytes(node);
    let uri = node_ns_href(node);
    let prefix = match (attribute, uri.as_deref()) {
        (false, Some(HTML | SVG | MATH)) => None,
        (true, Some(b"http://www.w3.org/XML/1998/namespace")) => Some(b"xml".to_vec()),
        (true, Some(b"http://www.w3.org/2000/xmlns/")) if local != b"xmlns" => {
            Some(b"xmlns".to_vec())
        }
        (true, Some(b"http://www.w3.org/2000/xmlns/")) => None,
        (true, Some(b"http://www.w3.org/1999/xlink")) => Some(b"xlink".to_vec()),
        _ => node_prefix(node),
    };
    if let Some(prefix) = prefix {
        out.extend_from_slice(&prefix);
        out.push(b':');
    }
    out.extend_from_slice(&local);
}

fn element_start(out: &mut Vec<u8>, node: *mut ffi::xmlNode) {
    out.push(b'<');
    name(out, node, false);
    let mut attr = unsafe { ffi::php_dom_shim_node_properties(node) }.cast::<ffi::xmlAttr>();
    while !attr.is_null() {
        out.push(b' ');
        name(out, attr.cast(), true);
        out.extend_from_slice(b"=\"");
        let mut child = node_children(attr.cast());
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
        attr = unsafe { ffi::php_dom_shim_attr_next(attr) };
    }
    out.push(b'>');
}

pub(super) fn encode(bytes: Vec<u8>, encoding: &'static Encoding) -> Vec<u8> {
    let text = String::from_utf8_lossy(&bytes);
    if encoding == UTF_8 {
        return match text {
            std::borrow::Cow::Borrowed(_) => bytes,
            std::borrow::Cow::Owned(text) => text.into_bytes(),
        };
    }
    if encoding == UTF_16LE || encoding == UTF_16BE {
        return text
            .encode_utf16()
            .flat_map(|unit| {
                if encoding == UTF_16LE {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                }
            })
            .collect();
    }
    let mut encoder = encoding.new_encoder();
    let mut text = text.as_ref();
    let mut out = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let (result, read, written) =
            encoder.encode_from_utf8_without_replacement(text, &mut buffer, true);
        out.extend_from_slice(&buffer[..written]);
        text = &text[read..];
        match result {
            EncoderResult::InputEmpty => return out,
            EncoderResult::OutputFull => {}
            EncoderResult::Unmappable(_) => out.push(b'?'),
        }
    }
}

pub(super) fn is_void(node: ffi::xmlNodePtr) -> bool {
    html_element(node)
        && matches!(
            node_name_bytes(node).as_slice(),
            b"area"
                | b"base"
                | b"br"
                | b"col"
                | b"embed"
                | b"hr"
                | b"img"
                | b"input"
                | b"link"
                | b"meta"
                | b"source"
                | b"track"
                | b"wbr"
                | b"basefont"
                | b"bgsound"
                | b"frame"
                | b"keygen"
                | b"param"
        )
}

pub(in crate::builtins::dom) fn fragment(root: ffi::xmlNodePtr, children_only: bool) -> Vec<u8> {
    let mut out = Vec::new();
    if children_only && is_void(root) {
        return out;
    }
    let first = if children_only {
        node_children(root)
    } else {
        root
    };
    let mut stack = vec![(first, false, children_only)];
    while let Some((node, close, siblings)) = stack.pop() {
        if node.is_null() {
            continue;
        }
        if close {
            out.extend_from_slice(b"</");
            name(&mut out, node, false);
            out.push(b'>');
            continue;
        }
        if siblings {
            stack.push((node_next(node), false, true));
        }
        match node_type(node) {
            XML_DOCUMENT_NODE | XML_HTML_DOCUMENT_NODE | XML_DOCUMENT_FRAG_NODE => {
                stack.push((node_children(node), false, true));
            }
            XML_ELEMENT_NODE => {
                element_start(&mut out, node);
                if !is_void(node) {
                    stack.push((node, true, false));
                    stack.push((node_children(node), false, true));
                }
            }
            XML_TEXT_NODE | XML_CDATA_SECTION_NODE => {
                let parent = node_parent(node);
                let content = node::node_content_bytes(node);
                if html_element(parent)
                    && matches!(
                        node_name_bytes(parent).as_slice(),
                        b"style"
                            | b"script"
                            | b"xmp"
                            | b"iframe"
                            | b"noembed"
                            | b"noframes"
                            | b"plaintext"
                    )
                {
                    out.extend_from_slice(&content);
                } else {
                    escape(&mut out, &content, false);
                }
            }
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
                out.push(b'>');
            }
            XML_DTD_NODE => {
                out.extend_from_slice(b"<!DOCTYPE ");
                out.extend_from_slice(&node_name_bytes(node));
                out.push(b'>');
            }
            XML_ENTITY_REF_NODE => {
                out.push(b'&');
                out.extend_from_slice(&node_name_bytes(node));
                out.push(b';');
            }
            _ => {}
        }
    }
    out
}

pub(crate) fn save(doc: ffi::xmlDocPtr, root: ffi::xmlNodePtr) -> Vec<u8> {
    let label = unsafe { xmlbytes(ffi::php_dom_shim_doc_encoding(doc)) };
    let encoding = label
        .as_deref()
        .and_then(Encoding::for_label_no_replacement)
        .unwrap_or(UTF_8);
    encode(fragment(root, false), encoding)
}
