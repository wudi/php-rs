//! HTML fragment serialization over the current DOM tree.

use super::super::*;
use encoding_rs::{EncoderResult, Encoding, UTF_8, UTF_16BE, UTF_16LE};

const HTML: &[u8] = b"http://www.w3.org/1999/xhtml";
const SVG: &[u8] = b"http://www.w3.org/2000/svg";
const MATH: &[u8] = b"http://www.w3.org/1998/Math/MathML";

fn html_element(node: *mut ffi::xmlNode) -> bool {
    node_type(node) == XML_ELEMENT_NODE && node_ns_href(node).as_deref() == Some(HTML)
}

/// A serialization destination. Each `write` is one `write_string[_len]` call
/// in php-src's HTML serializer, so it maps to one stream write.
pub(in crate::builtins::dom) trait Sink {
    fn write(&mut self, bytes: &[u8]);
}

impl Sink for Vec<u8> {
    fn write(&mut self, bytes: &[u8]) {
        self.extend_from_slice(bytes);
    }
}

fn escape<S: Sink>(out: &mut S, input: &[u8], attribute: bool) {
    let mut last = 0;
    let mut i = 0;
    while i < input.len() {
        let replacement: &[u8] = match input[i] {
            b'&' => b"&amp;",
            b'<' if !attribute => b"&lt;",
            b'>' if !attribute => b"&gt;",
            b'"' if attribute => b"&quot;",
            0xc2 if input.get(i + 1) == Some(&0xa0) => b"&nbsp;",
            _ => {
                i += 1;
                continue;
            }
        };
        out.write(&input[last..i]);
        out.write(replacement);
        i += if input[i] == 0xc2 { 2 } else { 1 };
        last = i;
    }
    out.write(&input[last..]);
}

fn name<S: Sink>(out: &mut S, node: *mut ffi::xmlNode, attribute: bool) {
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
        out.write(&prefix);
        out.write(b":");
    }
    out.write(&local);
}

fn element_start<S: Sink>(out: &mut S, node: *mut ffi::xmlNode) {
    out.write(b"<");
    name(out, node, false);
    let mut attr = unsafe { ffi::php_dom_shim_node_properties(node) }.cast::<ffi::xmlAttr>();
    while !attr.is_null() {
        out.write(b" ");
        name(out, attr.cast(), true);
        out.write(b"=\"");
        let mut child = node_children(attr.cast());
        while !child.is_null() {
            match node_type(child) {
                XML_TEXT_NODE => escape(out, &node::node_content_bytes(child), true),
                XML_ENTITY_REF_NODE => {
                    out.write(b"&");
                    escape(out, &node_name_bytes(child), true);
                    out.write(b";");
                }
                _ => {}
            }
            child = node_next(child);
        }
        out.write(b"\"");
        attr = unsafe { ffi::php_dom_shim_attr_next(attr) };
    }
    out.write(b">");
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
    write_fragment(&mut out, root, children_only);
    out
}

fn write_fragment<S: Sink>(out: &mut S, root: ffi::xmlNodePtr, children_only: bool) {
    if children_only && is_void(root) {
        return;
    }
    let first = if children_only {
        // `dom_html5_serialize` step 3 falls back to direct children when no
        // content fragment exists yet.
        if is_html_template(root) {
            let content = templated_content(root);
            if content.is_null() {
                node_children(root)
            } else {
                node_children(content)
            }
        } else {
            node_children(root)
        }
    } else {
        root
    };
    let mut stack = vec![(first, false, children_only)];
    while let Some((node, close, siblings)) = stack.pop() {
        if node.is_null() {
            continue;
        }
        if close {
            out.write(b"</");
            name(out, node, false);
            out.write(b">");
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
                element_start(out, node);
                if !is_void(node) {
                    if is_html_template(node) {
                        // `dom_html5_serialize_node`: the retrieved fragment
                        // replaces the element's children, so a template with
                        // no fragment closes without looking at them.
                        let children = templated_children(node);
                        if children.is_null() {
                            out.write(b"</");
                            name(out, node, false);
                            out.write(b">");
                        } else {
                            stack.push((node, true, false));
                            stack.push((children, false, true));
                        }
                    } else {
                        stack.push((node, true, false));
                        stack.push((node_children(node), false, true));
                    }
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
                    out.write(&content);
                } else {
                    escape(out, &content, false);
                }
            }
            XML_COMMENT_NODE => {
                out.write(b"<!--");
                out.write(&node::node_content_bytes(node));
                out.write(b"-->");
            }
            XML_PI_NODE => {
                out.write(b"<?");
                out.write(&node_name_bytes(node));
                out.write(b" ");
                out.write(&node::node_content_bytes(node));
                out.write(b">");
            }
            XML_DTD_NODE => {
                out.write(b"<!DOCTYPE ");
                out.write(&node_name_bytes(node));
                out.write(b">");
            }
            XML_ENTITY_REF_NODE => {
                out.write(b"&");
                out.write(&node_name_bytes(node));
                out.write(b";");
            }
            _ => {}
        }
    }
}

pub(crate) fn save(doc: ffi::xmlDocPtr, root: ffi::xmlNodePtr) -> Vec<u8> {
    let label = unsafe { xmlbytes(ffi::php_dom_shim_doc_encoding(doc)) };
    let encoding = label
        .as_deref()
        .and_then(Encoding::for_label_no_replacement)
        .unwrap_or(UTF_8);
    encode(fragment(root, false), encoding)
}

/// `dom_common_save` writing to a PHP stream: php-src writes each serializer
/// piece separately, so a failing stream aborts at that piece. Returns the
/// number of bytes written, or None after a failed write.
pub(crate) fn save_to_stream(
    vm: &mut crate::vm::Vm,
    doc: ffi::xmlDocPtr,
    root: ffi::xmlNodePtr,
    stream: &mut crate::resource::Stream,
) -> Option<usize> {
    let label = unsafe { xmlbytes(ffi::php_dom_shim_doc_encoding(doc)) };
    let encoding = label
        .as_deref()
        .and_then(Encoding::for_label_no_replacement)
        .unwrap_or(UTF_8);
    if encoding != UTF_8 {
        // shortcut: only UTF-8 output streams piecewise; other encodings take
        // a buffered single write, upgrade if a wrapper observes chunking
        return stream.write(&save(doc, root), vm);
    }
    struct StreamSink<'a, 'stack> {
        vm: &'a mut crate::vm::Vm<'stack>,
        stream: &'a mut crate::resource::Stream,
        written: usize,
        failed: bool,
    }
    impl Sink for StreamSink<'_, '_> {
        fn write(&mut self, bytes: &[u8]) {
            // the UTF-8 fast path drops empty pieces and stops at the first
            // failed write
            if self.failed || bytes.is_empty() {
                return;
            }
            match self.stream.write(bytes, self.vm) {
                Some(n) => self.written += n,
                None => self.failed = true,
            }
        }
    }
    let mut sink = StreamSink {
        vm,
        stream,
        written: 0,
        failed: false,
    };
    write_fragment(&mut sink, root, false);
    (!sink.failed).then_some(sink.written)
}
