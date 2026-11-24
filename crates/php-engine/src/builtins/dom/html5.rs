//! Parse modern HTML with xmloxide. Materialization is the boundary to the
//! current DOM storage, which is still shared with SimpleXML and XSL.

use std::collections::HashMap;
use std::ptr::null_mut;

use encoding_rs::{Encoding, UTF_8};
use xmloxide::{Document, tree::NodeKind};

use super::{XML_HTML_DOCUMENT_NODE, c_int, cstr, ffi};

mod prescan;
pub(super) mod serialize;
pub(super) mod xml;

pub const NO_IMPLIED: i64 = 1 << 13;
pub const NO_DEFAULT_NS: i64 = 1 << 31;
pub const VALID_OPTIONS: i64 =
    NO_IMPLIED | NO_DEFAULT_NS | (ffi::XML_PARSE_NOERROR | ffi::XML_PARSE_COMPACT) as i64;

const XHTML: &str = "http://www.w3.org/1999/xhtml";

/// One parse error as php-src reports it: lexbor's message text with spaces
/// replaced by dashes, and either a tokenizer position or a tree error range.
pub(super) struct HtmlDiagnostic {
    pub code: String,
    pub tree: bool,
    pub line: u32,
    pub column: u32,
    pub length: usize,
}

pub fn parse(
    source: &[u8],
    options: i64,
    encoding: Option<&'static Encoding>,
) -> (Option<ffi::xmlDocPtr>, Vec<HtmlDiagnostic>) {
    let (encoding, source) = match (encoding, Encoding::for_bom(source)) {
        (None, Some((detected, skip))) => (detected, &source[skip..]),
        (Some(encoding), _) => (encoding, source),
        (None, None) => (prescan::encoding(source).unwrap_or(UTF_8), source),
    };
    let (source, _) = encoding.decode_without_bom_handling(source);
    let (diagnostics, source_lines) =
        lexbor_diagnostics(&source, options & NO_IMPLIED != 0, encoding == UTF_8);
    let parse_options = xmloxide::html5::Html5ParseOptions {
        scripting: false,
        fragment_context: None,
    };
    let result = xmloxide::html5::parse_html5_full_with_options(&source, &parse_options);
    let parsed = &result.document;

    let Some(doc) = new_document(encoding.name().as_bytes()) else {
        return (None, diagnostics);
    };
    if materialize(
        doc,
        doc.cast(),
        parsed,
        parsed.root(),
        Some(options & NO_DEFAULT_NS == 0),
    )
    .is_none()
    {
        unsafe { ffi::xmlFreeDoc(doc) };
        return (None, diagnostics);
    }
    assign_source_lines(doc, &source_lines);
    if options & NO_IMPLIED != 0 {
        let explicit = explicit_wrappers(&source);
        let root = unsafe { ffi::xmlDocGetRootElement(doc) };
        if !root.is_null() {
            if !explicit[1] {
                hoist(root, b"head");
            }
            if !explicit[2] {
                hoist(root, b"body");
            }
            if !explicit[0] {
                hoist(doc.cast(), b"html");
            }
        }
    }
    (Some(doc), diagnostics)
}

/// Run lexbor over the decoded source: php-src reports its tokenizer and tree
/// errors directly and takes source lines from its nodes, and xmloxide
/// exposes neither. Returns the diagnostics and the document-order
/// `(lexbor node type, 0-based line)` pairs.
fn lexbor_diagnostics(
    source: &str,
    no_implied: bool,
    utf8_input: bool,
) -> (Vec<HtmlDiagnostic>, Vec<(c_int, usize)>) {
    let (mut errors, mut lines) = (null_mut(), null_mut());
    let (mut error_count, mut line_count) = (0, 0);
    let ok = unsafe {
        ffi::php_dom_shim_html_diagnostics(
            source.as_ptr().cast(),
            source.len(),
            no_implied.into(),
            utf8_input.into(),
            &mut errors,
            &mut error_count,
            &mut lines,
            &mut line_count,
        )
    };
    if ok == 0 {
        return (Vec::new(), Vec::new());
    }
    let diagnostics = if errors.is_null() {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(errors, error_count) }
            .iter()
            .map(|error| HtmlDiagnostic {
                code: unsafe { std::ffi::CStr::from_ptr(error.code) }
                    .to_string_lossy()
                    .replace(' ', "-"),
                tree: error.tree != 0,
                line: error.line as u32,
                column: error.column as u32,
                length: error.length,
            })
            .collect()
    };
    let source_lines = if lines.is_null() {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(lines, line_count) }
            .iter()
            .map(|line| (line.kind, line.line))
            .collect()
    };
    unsafe { ffi::php_dom_shim_html_diagnostics_free(errors, lines) };
    (diagnostics, source_lines)
}

/// `lexbor_libxml2_bridge_convert` copies `node->line` while building the
/// tree. Both trees are in document order, so walk them together and stop at
/// the first shape mismatch instead of assigning wrong numbers.
fn assign_source_lines(doc: ffi::xmlDocPtr, lines: &[(c_int, usize)]) {
    let mut expected = lines.iter();
    let mut stack = Vec::new();
    push_reversed(&mut stack, unsafe {
        ffi::php_dom_shim_node_last(doc.cast())
    });
    while let Some(node) = stack.pop() {
        let kind = super::node_type(node);
        let lexbor_kind = match kind {
            super::XML_DTD_NODE => 10,
            other => other,
        };
        match expected.next() {
            Some(&(line_kind, line)) if line_kind == lexbor_kind => {
                if matches!(
                    kind,
                    super::XML_ELEMENT_NODE | super::XML_TEXT_NODE | super::XML_COMMENT_NODE
                ) {
                    unsafe { ffi::php_dom_shim_node_set_source_line(node, line) };
                }
            }
            _ => return,
        }
        // `php_dom_shim_html_walk` descends into a template's content, which
        // is detached from the libxml2 tree.
        let children = if super::is_html_template(node) {
            let content = super::templated_content(node);
            unsafe { ffi::php_dom_shim_node_last(content) }
        } else {
            unsafe { ffi::php_dom_shim_node_last(node) }
        };
        push_reversed(&mut stack, children);
    }
}

fn push_reversed(stack: &mut Vec<ffi::xmlNodePtr>, mut node: ffi::xmlNodePtr) {
    while !node.is_null() {
        stack.push(node);
        node = unsafe { ffi::php_dom_shim_node_prev(node) };
    }
}

/// The document compat mode, as far as CSS selectors observe it: without a
/// standards doctype the HTML parser puts the document in quirks mode.
pub fn is_quirks(source: &[u8]) -> bool {
    let lower = source.to_ascii_lowercase();
    let Some(pos) = lower.windows(9).position(|w| w == b"<!doctype") else {
        return true;
    };
    let rest = lower[pos + 9..].trim_ascii_start();
    let end = rest
        .iter()
        .position(|&c| c.is_ascii_whitespace() || c == b'>')
        .unwrap_or(rest.len());
    &rest[..end] != b"html"
}

/// Allocate the backing tree with the metadata PHP gives modern HTML documents.
pub(super) fn new_document(encoding: &[u8]) -> Option<ffi::xmlDocPtr> {
    let doc = unsafe { ffi::xmlNewDoc(cstr(b"1.0").as_ptr()) };
    if doc.is_null() {
        return None;
    }
    let encoding = unsafe { ffi::php_dom_shim_xml_strdup(cstr(encoding).as_ptr()) };
    if encoding.is_null() {
        unsafe { ffi::xmlFreeDoc(doc) };
        return None;
    }
    unsafe {
        ffi::php_dom_shim_doc_set_type(doc, XML_HTML_DOCUMENT_NODE);
        ffi::php_dom_shim_doc_set_standalone(doc, 1);
        ffi::php_dom_shim_doc_set_encoding(doc, encoding);
    }
    Some(doc)
}

/// Observe only wrapper tags that can create nodes in the initial insertion
/// modes. Later duplicate tags may merge attributes but do not create wrappers.
fn explicit_wrappers(source: &str) -> [bool; 3] {
    use xmloxide::html5::tokenizer::{State, Token, Tokenizer};

    let mut tokenizer = Tokenizer::new(source);
    let mut explicit = [false; 3];
    let mut phase = 0;
    while phase < 3 {
        match tokenizer.next_token() {
            Token::Eof => break,
            Token::Comment(_) | Token::Doctype { .. } => {}
            Token::Character(ch) if matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0c') => {}
            Token::StartTag { name, .. } => match name.as_str() {
                "html" if phase == 0 => {
                    explicit[0] = true;
                    phase = 1;
                }
                "html" => {}
                "head" if phase <= 1 => {
                    explicit[1] = true;
                    phase = 2;
                }
                "body" => {
                    explicit[2] = true;
                    break;
                }
                "base" | "basefont" | "bgsound" | "link" | "meta" | "noscript" => phase = 2,
                "title" | "style" | "script" | "noframes" => {
                    phase = 2;
                    tokenizer.set_last_start_tag(&name);
                    tokenizer.set_state(match name.as_str() {
                        "title" => State::RcData,
                        "script" => State::ScriptData,
                        _ => State::RawText,
                    });
                    while !matches!(tokenizer.next_token(), Token::EndTag { .. } | Token::Eof) {}
                }
                _ => break,
            },
            Token::EndTag { name } if name == "head" => phase = 2,
            Token::EndTag { name } if !matches!(name.as_str(), "body" | "html" | "br") => {}
            _ => break,
        }
    }
    explicit
}

fn hoist(parent: ffi::xmlNodePtr, name: &[u8]) {
    let mut wrapper = super::node_children(parent);
    while !wrapper.is_null() {
        if super::node_type(wrapper) == super::XML_ELEMENT_NODE
            && super::node_name_bytes(wrapper) == name
        {
            unsafe {
                ffi::xmlUnlinkNode(wrapper);
                while !super::node_children(wrapper).is_null() {
                    let child = super::node_children(wrapper);
                    ffi::xmlUnlinkNode(child);
                    if ffi::xmlAddChild(parent, child).is_null() {
                        ffi::xmlFreeNode(child);
                    }
                }
                ffi::xmlFreeNode(wrapper);
            }
            break;
        }
        wrapper = super::node_next(wrapper);
    }
}

pub(super) fn document_namespace(
    doc: ffi::xmlDocPtr,
    uri: &str,
    prefix: Option<&str>,
) -> ffi::xmlNsPtr {
    let xml = unsafe { ffi::xmlSearchNs(doc, doc.cast(), cstr(b"xml").as_ptr()) };
    if xml.is_null() {
        return xml;
    }
    let mut ns = unsafe { ffi::php_dom_shim_ns_next(xml) };
    while !ns.is_null() {
        if super::ns_prefix(ns).as_deref() == prefix.map(str::as_bytes)
            && super::ns_href(ns).as_deref() == Some(uri.as_bytes())
        {
            return ns;
        }
        ns = unsafe { ffi::php_dom_shim_ns_next(ns) };
    }
    namespace(xml, &mut HashMap::new(), uri, prefix)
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

/// Tokenizer state a fragment-parsing context starts in; `None` keeps the
/// normal tree builder.
fn raw_text_state(name: &str) -> Option<xmloxide::html5::tokenizer::State> {
    use xmloxide::html5::tokenizer::State;
    Some(match name {
        "title" | "textarea" => State::RcData,
        "style" | "xmp" | "iframe" | "noembed" | "noframes" => State::RawText,
        "script" => State::ScriptData,
        "plaintext" => State::Plaintext,
        _ => return None,
    })
}

/// The raw-text fragment's only possible output: one text node.
fn raw_text_fragment(
    doc: ffi::xmlDocPtr,
    state: xmloxide::html5::tokenizer::State,
    source: &str,
) -> Option<ffi::xmlNodePtr> {
    use xmloxide::html5::tokenizer::{Token, Tokenizer};

    let mut tokenizer = Tokenizer::new(source);
    tokenizer.set_state(state);
    let mut text = String::new();
    loop {
        match tokenizer.next_token() {
            Token::Character(ch) => text.push(ch),
            Token::Eof => break,
            _ => {}
        }
    }
    let fragment = unsafe { ffi::xmlNewDocFragment(doc) };
    if fragment.is_null() {
        return None;
    }
    if !text.is_empty() {
        let node = unsafe { ffi::xmlNewDocTextLen(doc, text.as_ptr(), text.len() as c_int) };
        if append(fragment, node).is_none() {
            unsafe { ffi::xmlFreeNode(fragment) };
            return None;
        }
    }
    Some(fragment)
}

pub(super) fn parse_fragment(
    doc: ffi::xmlDocPtr,
    context: ffi::xmlNodePtr,
    bytes: &[u8],
) -> Option<ffi::xmlNodePtr> {
    let uri = super::node_ns_href(context);
    let name = if context.is_null() {
        Vec::new()
    } else {
        super::node_name_bytes(context)
    };
    let name = String::from_utf8_lossy(&name);
    // xmloxide's fragment parser sets the context as the tokenizer's last
    // start tag, so a matching `</textarea>` closes it. lexbor never sets it
    // for a fragment: php-src treats such end tags as text. These contexts
    // tokenize to a single text node, so feed the tokenizer directly.
    if uri.as_deref() == Some(b"http://www.w3.org/1999/xhtml")
        && let Some(state) = raw_text_state(&name)
    {
        return raw_text_fragment(doc, state, &String::from_utf8_lossy(bytes));
    }
    let context = match uri.as_deref() {
        Some(b"http://www.w3.org/2000/svg") => format!("svg {name}"),
        Some(b"http://www.w3.org/1998/Math/MathML") => format!("math {name}"),
        Some(b"http://www.w3.org/1999/xhtml") => name.into_owned(),
        _ => "body".to_owned(),
    };
    let source = String::from_utf8_lossy(bytes);
    let options = xmloxide::html5::Html5ParseOptions {
        scripting: false,
        fragment_context: Some(context),
    };
    let parsed = xmloxide::html5::parse_html5_with_options(&source, &options).ok()?;
    let root = parsed.children(parsed.root()).next()?;
    let fragment = unsafe { ffi::xmlNewDocFragment(doc) };
    if fragment.is_null() {
        return None;
    }
    if materialize(doc, fragment, &parsed, root, Some(true)).is_none() {
        unsafe { ffi::xmlFreeNode(fragment) };
        return None;
    }
    Some(fragment)
}

pub(in crate::builtins) fn decode_xml_source<'a>(
    source: &'a [u8],
    override_encoding: Option<&[u8]>,
    external: bool,
) -> Option<std::borrow::Cow<'a, str>> {
    use std::borrow::Cow;

    if let Some((codec, length)) = Encoding::for_bom(source) {
        if source.starts_with(b"\xff\xfe\0\0") {
            return None; // UTF-32LE shares the UTF-16LE BOM prefix.
        }
        let compatible = |label: &[u8]| {
            label.eq_ignore_ascii_case(codec.name().as_bytes())
                || (codec != UTF_8 && label.eq_ignore_ascii_case(b"UTF-16"))
        };
        if let Some(label) = override_encoding
            && !label.eq_ignore_ascii_case(codec.name().as_bytes())
        {
            return None;
        }
        let decoded =
            codec.decode_without_bom_handling_and_without_replacement(&source[length..])?;
        if override_encoding.is_none()
            && let Some((Some(label), _)) = xml_encoding_declaration(&decoded, external)?
            && !compatible(label)
        {
            return None;
        }
        return Some(decoded);
    }
    // The declaration uses ASCII syntax, even when the document body
    // cannot be interpreted as UTF-8. Parse just that prefix to get its label.
    let label = if let Some(label) = override_encoding {
        label
    } else if source.starts_with(b"<?xml") && source.get(5).is_some_and(u8::is_ascii_whitespace) {
        let end = source.windows(2).position(|bytes| bytes == b"?>")? + 2;
        let declaration = std::str::from_utf8(&source[..end]).ok()?;
        xml_encoding_declaration(declaration, external)?
            .and_then(|(label, _)| label)
            .unwrap_or(b"UTF-8")
    } else {
        b"UTF-8"
    };

    if label.eq_ignore_ascii_case(b"UTF-8") {
        return std::str::from_utf8(source).ok().map(Cow::Borrowed);
    }
    if label.eq_ignore_ascii_case(b"US-ASCII") {
        return std::str::from_utf8(source)
            .ok()
            .filter(|text| text.is_ascii())
            .map(Cow::Borrowed);
    }
    if label.eq_ignore_ascii_case(b"ISO-8859-1") {
        // The WHATWG label maps to Windows-1252, while XML takes the
        // ISO-8859-1 byte values literally.
        return Some(Cow::Owned(source.iter().copied().map(char::from).collect()));
    }
    let codec = if label.eq_ignore_ascii_case(b"Windows-1251") {
        encoding_rs::WINDOWS_1251
    } else if label.eq_ignore_ascii_case(b"Windows-1252") {
        encoding_rs::WINDOWS_1252
    } else {
        return None;
    };
    let decoded = codec.decode_without_bom_handling_and_without_replacement(source)?;
    // encoding_rs maps undefined Windows bytes to C1 controls. libxml's
    // converter can instead reject those bytes and emit diagnostics.
    (!decoded.chars().any(|ch| matches!(ch, '\u{80}'..='\u{9f}'))).then_some(decoded)
}

fn xml_encoding_declaration(text: &str, external: bool) -> Option<Option<(Option<&[u8]>, usize)>> {
    use xmlparser::{Token, Tokenizer};

    if !text.starts_with("<?xml") || !text.as_bytes().get(5).is_some_and(u8::is_ascii_whitespace) {
        return Some(None);
    }
    if external {
        let mut stream = xmlparser::Stream::from(text);
        stream.advance(5);
        stream.skip_spaces();
        if stream.starts_with(b"version") {
            stream.skip_string(b"version").ok()?;
            stream.consume_eq().ok()?;
            let quote = stream.consume_quote().ok()?;
            stream.skip_string(b"1.0").ok()?;
            stream.consume_byte(quote).ok()?;
            if !stream.starts_with_space() {
                return None;
            }
            stream.skip_spaces();
        }
        stream.skip_string(b"encoding").ok()?;
        stream.consume_eq().ok()?;
        let quote = stream.consume_quote().ok()?;
        let start = stream.pos();
        let end = start
            + text.as_bytes()[start..]
                .iter()
                .position(|&byte| byte == quote)?;
        let label = &text.as_bytes()[start..end];
        if !label.first().is_some_and(u8::is_ascii_alphabetic)
            || !label
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(byte))
        {
            return None;
        }
        stream.advance(end - start + 1);
        stream.skip_spaces();
        stream.skip_string(b"?>").ok()?;
        return Some(Some((Some(label), stream.pos())));
    }
    let Token::Declaration { encoding, span, .. } = Tokenizer::from(text).next()?.ok()? else {
        return None;
    };
    Some(Some((
        encoding.map(|label| label.as_str().as_bytes()),
        span.end(),
    )))
}

pub(super) fn materialize_xml_fragment(
    doc: ffi::xmlDocPtr,
    parsed: &Document,
    root: xmloxide::tree::NodeId,
) -> Option<ffi::xmlNodePtr> {
    let fragment = unsafe { ffi::xmlNewDocFragment(doc) };
    if fragment.is_null() {
        return None;
    }
    if materialize(doc, fragment, parsed, root, None).is_none() {
        unsafe { ffi::xmlFreeNode(fragment) };
        return None;
    }
    Some(fragment)
}

fn materialize(
    doc: ffi::xmlDocPtr,
    target: ffi::xmlNodePtr,
    parsed: &Document,
    root: xmloxide::tree::NodeId,
    html_default_namespace: Option<bool>,
) -> Option<()> {
    let xml_namespace = unsafe { ffi::xmlSearchNs(doc, doc.cast(), cstr(b"xml").as_ptr()) };
    if xml_namespace.is_null() {
        return None;
    }
    let mut namespaces = HashMap::new();
    let mut stack = vec![(target, parsed.children(root))];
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
                let uri = uri.as_deref();
                let html = html_default_namespace == Some(true);
                // HTML parsing has no XML namespaces: a colon stays part of
                // the name and the element keeps the HTML namespace. Only the
                // foreign (SVG/MathML) subtrees keep their URI and prefix.
                let foreign = html
                    && matches!(
                        uri,
                        Some("http://www.w3.org/2000/svg")
                            | Some("http://www.w3.org/1998/Math/MathML")
                    );
                let mut full_name = name.clone();
                let mut ns_prefix = prefix.as_deref();
                if html && !foreign {
                    if let Some(prefix) = prefix {
                        full_name = format!("{prefix}:{name}");
                    }
                    ns_prefix = None;
                }
                let ns = match html_default_namespace {
                    Some(true) => Some(if foreign { uri.unwrap_or(XHTML) } else { XHTML }),
                    Some(false) => None,
                    None => uri,
                };
                let ns = ns.map_or(null_mut(), |uri| {
                    namespace(xml_namespace, &mut namespaces, uri, ns_prefix)
                });
                let node = unsafe {
                    ffi::xmlNewDocNode(
                        doc,
                        ns,
                        cstr(full_name.as_bytes()).as_ptr(),
                        std::ptr::null(),
                    )
                };
                let node = append(*parent, node)?;
                for attribute in attributes {
                    let uri = if html_default_namespace.is_none()
                        && (attribute.prefix.as_deref() == Some("xmlns")
                            || (attribute.prefix.is_none() && attribute.name == "xmlns"))
                    {
                        Some("http://www.w3.org/2000/xmlns/")
                    } else {
                        attribute.namespace.as_deref()
                    };
                    let ns = uri.map_or(null_mut(), |uri| {
                        namespace(
                            xml_namespace,
                            &mut namespaces,
                            uri,
                            attribute.prefix.as_deref(),
                        )
                    });
                    let name = cstr(attribute.name.as_bytes());
                    let value = cstr(attribute.value.as_bytes());
                    let attr =
                        unsafe { ffi::xmlNewNsProp(node, ns, name.as_ptr(), value.as_ptr()) };
                    if attr.is_null() {
                        return None;
                    }
                    // `html5_parser.c`: a namespace-less `id` is registered in
                    // the document's ID table; a duplicate keeps the marking.
                    if ns.is_null()
                        && attribute.name == "id"
                        && unsafe { ffi::xmlAddID(std::ptr::null_mut(), doc, value.as_ptr(), attr) }
                            .is_null()
                    {
                        unsafe { ffi::php_dom_shim_attr_set_atype(attr, 2) };
                    }
                }
                // `html5_parser.c`: a template's children go into a detached
                // fragment, not the element. XML fragments keep them direct.
                if html && !foreign && full_name == "template" {
                    let content = super::ensure_templated_content(node);
                    if content.is_null() {
                        return None;
                    }
                    content
                } else {
                    node
                }
            }
            NodeKind::Text { content } => append(*parent, unsafe {
                ffi::xmlNewDocTextLen(doc, content.as_ptr(), content.len().try_into().ok()?)
            })?,
            NodeKind::Comment { content } => append(*parent, unsafe {
                ffi::xmlNewDocComment(doc, cstr(content.as_bytes()).as_ptr())
            })?,
            NodeKind::CData { content } => append(*parent, unsafe {
                ffi::xmlNewCDataBlock(doc, content.as_ptr(), content.len().try_into().ok()?)
            })?,
            NodeKind::ProcessingInstruction { target, data } => {
                let target = cstr(target.as_bytes());
                let data = data.as_ref().map(|data| cstr(data.as_bytes()));
                append(*parent, unsafe {
                    ffi::xmlNewDocPI(
                        doc,
                        target.as_ptr(),
                        data.as_ref().map_or(std::ptr::null(), |data| data.as_ptr()),
                    )
                })?
            }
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
