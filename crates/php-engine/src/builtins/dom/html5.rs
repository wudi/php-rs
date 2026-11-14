//! Parse modern HTML with xmloxide. Materialization is the boundary to the
//! current DOM storage, which is still shared with SimpleXML and XSL.

use std::collections::HashMap;
use std::ptr::null_mut;

use encoding_rs::{Encoding, UTF_8};
use xmloxide::{Document, tree::NodeKind};

use super::{XML_HTML_DOCUMENT_NODE, cstr, document::ParseErrors, ffi, libxml};

mod prescan;
pub(super) mod serialize;
pub(super) mod xml;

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
        (None, None) => (prescan::encoding(source).unwrap_or(UTF_8), source),
    };
    let (source, _) = encoding.decode_without_bom_handling(source);
    let parse_options = xmloxide::html5::Html5ParseOptions {
        scripting: false,
        fragment_context: None,
    };
    let parsed = xmloxide::html5::parse_html5_with_options(&source, &parse_options).ok()?;

    let doc = new_document(encoding.name().as_bytes())?;
    if materialize(
        doc,
        doc.cast(),
        &parsed,
        parsed.root(),
        Some(options & NO_DEFAULT_NS == 0),
        false,
        &[],
        None,
        None,
        None,
    )
    .is_none()
    {
        unsafe { ffi::xmlFreeDoc(doc) };
        return None;
    }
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
    Some(doc)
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
    if materialize(
        doc,
        fragment,
        &parsed,
        root,
        Some(true),
        false,
        &[],
        None,
        None,
        None,
    )
    .is_none()
    {
        unsafe { ffi::xmlFreeNode(fragment) };
        return None;
    }
    Some(fragment)
}

/// Parse documents for which xmloxide's tree carries all required metadata.
pub(super) enum XmlDocumentKind<'a> {
    Modern {
        cwd: &'a [u8],
    },
    Legacy {
        base: Option<&'a [u8]>,
        bare: bool,
    },
    File {
        url: &'a [u8],
        modern: bool,
        bare: bool,
    },
}

pub(super) fn parse_xml_document(
    vm: &mut crate::vm::Vm,
    source: &[u8],
    options: i64,
    encoding: Option<&[u8]>,
    kind: XmlDocumentKind<'_>,
) -> Option<(ffi::xmlDocPtr, ParseErrors)> {
    // Unsupported flags and DTD diagnostics use the fallback parser.
    const SUPPORTED: i64 = (ffi::XML_PARSE_NOERROR
        | ffi::XML_PARSE_NOWARNING
        | ffi::XML_PARSE_NONET
        | ffi::XML_PARSE_COMPACT
        | ffi::XML_PARSE_DTDATTR
        | ffi::XML_PARSE_DTDLOAD) as i64;
    if options & !SUPPORTED != 0 {
        return None;
    }
    let complete_attributes = options & i64::from(ffi::XML_PARSE_DTDATTR) != 0;
    let load_dtd = complete_attributes || options & i64::from(ffi::XML_PARSE_DTDLOAD) != 0;
    let text = decode_xml_source(source, encoding, false)?;
    if text.contains('\0') {
        return None;
    }
    // xmlparser cannot tokenize ELEMENT declarations. Blank the subset for
    // source-line tracking after verifying that the DOM bridge can build it.
    let mut line_source = None;
    let mut parser_source = None;
    let mut declarations = Vec::new();
    let mut external = None;
    if text.contains("<!DOCTYPE") {
        use xmlparser::Token;

        for token in xmlparser::Tokenizer::from(text.as_ref()) {
            match token.ok()? {
                Token::DtdStart {
                    span, external_id, ..
                } => {
                    if !xml::xml_chars(span.as_str().as_bytes()) {
                        return None;
                    }
                    let start = span.end();
                    let mut namespace_defaults = Vec::new();
                    let (subset_len, parsed_declarations) =
                        supported_dtd_declarations(&text[start..], &mut namespace_defaults, false)?;
                    if !namespace_defaults.is_empty() {
                        let mut source = text.to_string();
                        for (range, value) in namespace_defaults.into_iter().rev() {
                            source.replace_range(start + range.start..start + range.end, &value);
                        }
                        parser_source = Some(source);
                    }
                    if load_dtd && let Some(id) = external_id {
                        let length_delta = parser_source
                            .as_ref()
                            .map_or(0, |source| source.len() as isize - text.len() as isize);
                        external = Some((
                            id,
                            (start + subset_len).checked_add_signed(length_delta)?,
                            false,
                        ));
                    }
                    declarations = parsed_declarations;
                    if !declarations.is_empty() {
                        let mut source = text.as_bytes().to_vec();
                        for byte in &mut source[start..start + subset_len] {
                            if *byte != b'\n' {
                                *byte = b' ';
                            }
                        }
                        line_source = Some(String::from_utf8(source).ok()?);
                    }
                    break;
                }
                Token::EmptyDtd {
                    span, external_id, ..
                } => {
                    if !xml::xml_chars(span.as_str().as_bytes()) {
                        return None;
                    }
                    if load_dtd && let Some(id) = external_id {
                        external = Some((id, span.end().checked_sub(1)?, true));
                    }
                    break;
                }
                Token::ElementStart { .. } => break,
                _ => {}
            }
        }
    }
    let mut external_text;
    let mut external_reads = 0;
    let mut external_declarations = Vec::new();
    if let Some((id, offset, empty_subset)) = external {
        use xmlparser::ExternalId;
        let system_id = match id {
            ExternalId::System(system) | ExternalId::Public(_, system) => system,
        };
        let base = match kind {
            XmlDocumentKind::File { url, .. } => Some(url),
            _ => None,
        };
        let (subset, path) = read_external_dtd(vm, system_id.as_str(), base)?;
        external_reads = 1;
        external_text = if subset.contains("<![") || subset.contains('%') {
            let mut expander = DtdExpansion {
                vm,
                parameters: HashMap::new(),
                output: String::new(),
                remaining_bytes: 256 * 1024,
                reads: 0,
            };
            expander.expand(&subset, &path, 0)?;
            external_reads += expander.reads;
            expander.output
        } else {
            subset
        };
        // Reuse the same declaration grammar for the external subset. Keep
        // the original DOCTYPE and its source offsets for the PHP-visible tree.
        external_text.push(']');
        let mut namespace_defaults = Vec::new();
        let (len, mut subset) =
            supported_dtd_declarations(&external_text, &mut namespace_defaults, true)?;
        if len + 1 != external_text.len()
            || !external_declarations_are_compatible(&declarations, &mut subset)
        {
            return None;
        }
        let mut input = external_text[..len].to_owned();
        for (range, value) in namespace_defaults.into_iter().rev() {
            input.replace_range(range, &value);
        }
        let source = parser_source.get_or_insert_with(|| text.to_string());
        if empty_subset {
            source.insert_str(offset, &format!(" [\n{input}\n]"));
        } else {
            source.insert_str(offset, &format!("\n{input}\n"));
        }
        external_declarations = subset;
    }
    // xmloxide walks declaration dependencies recursively before parsing
    // document content, where its entity expansion depth limit applies.
    let replacements = declarations
        .iter()
        .chain(&external_declarations)
        .filter_map(|decl| match decl {
            DtdDeclaration::Entity {
                value: DtdEntityValue::Internal { replacement, .. },
                ..
            } => Some(replacement.as_str()),
            _ => None,
        });
    let mut parse_options = xmloxide::parser::ParseOptions::default();
    if replacements.clone().any(|value| value.contains('&')) {
        if replacements
            .clone()
            .filter(|value| value.contains('&'))
            .take(129)
            .count()
            > 128
        {
            return None;
        }
        // Attribute expansion can copy a large literal on each reference.
        let max_value = replacements.map(str::len).max()?.max(1);
        let count = ((4 * 1024 * 1024) / max_value) as u32;
        parse_options.max_entity_expansions = parse_options.max_entity_expansions.min(count);
    }
    // Normalize physical line endings before parsing so comments, CDATA,
    // and processing instructions follow XML 1.0. Keep the original text
    // for line accounting and leave character references untouched.
    let parser_source = parser_source.as_deref().unwrap_or(&text);
    let normalized = parser_source
        .contains('\r')
        .then(|| parser_source.replace("\r\n", "\n").replace('\r', "\n"));
    let mut parsed = xmloxide::parser::parse_str_with_options(
        normalized.as_deref().unwrap_or(parser_source),
        &parse_options,
    )
    .ok()?;
    if !parsed.diagnostics.is_empty()
        || parsed.version.as_deref().is_some_and(|v| v != "1.0")
        || external.is_some() && parsed.standalone == Some(true)
    {
        return None;
    }
    // XML whitespace around the document element is legal, but libxml
    // does not expose it as document children.
    let outer_whitespace: Vec<_> = parsed
        .children(parsed.root())
        .filter(|&node| {
            matches!(&parsed.node(node).kind, NodeKind::Text { content }
            if content.bytes().all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n')))
        })
        .collect();
    for node in outer_whitespace {
        parsed.remove_node(node);
    }
    let has_entities = declarations
        .iter()
        .chain(&external_declarations)
        .any(|decl| matches!(decl, DtdDeclaration::Entity { .. }));
    let has_defaults = declarations
        .iter()
        .chain(&external_declarations)
        .any(|declaration| {
            matches!(declaration, DtdDeclaration::Attribute(attribute)
            if attribute_default_value(&attribute.default).is_some())
        });
    let mut explicit_attributes = HashMap::new();
    let lines = xml_source_lines(
        line_source.as_deref().unwrap_or(&text),
        &parsed,
        has_entities,
        has_defaults.then_some(&mut explicit_attributes),
    )?;
    // libxml reports diagnostics for malformed namespace URIs and relative
    // default namespace URIs, even when a tree can be built.
    if parsed.descendants(parsed.root()).any(|id| {
        let NodeKind::Element { attributes, .. } = &parsed.node(id).kind else {
            return false;
        };
        attributes.iter().any(|attr| {
            if is_namespace_attribute_parts(attr.prefix.as_deref(), &attr.name)
                && explicit_attributes.get(&id).is_some_and(|names| {
                    !names.contains(&(attr.prefix.as_deref().unwrap_or(""), attr.name.as_str()))
                })
            {
                // PHP binds the DTD's lexical default without running the
                // URI checks used for an explicit namespace declaration.
                return false;
            }
            if attr.prefix.as_deref() == Some("xmlns") {
                fluent_uri::UriRef::parse(attr.value.as_str()).is_err()
            } else {
                attr.name == "xmlns"
                    && attr.prefix.is_none()
                    && !attr.value.is_empty()
                    && fluent_uri::Uri::parse(attr.value.as_str()).is_err()
            }
        })
    }) {
        return None;
    }
    let legacy = matches!(
        kind,
        XmlDocumentKind::Legacy { .. } | XmlDocumentKind::File { modern: false, .. }
    );
    let base = match kind {
        XmlDocumentKind::Modern { cwd } => Some(cwd),
        XmlDocumentKind::Legacy { base, .. } => base,
        XmlDocumentKind::File { .. } => None,
    };
    let encoding = encoding
        .or_else(|| parsed.encoding.as_deref().map(str::as_bytes))
        .or_else(|| (!legacy).then_some(b"UTF-8"));
    let doc = unsafe { ffi::xmlNewDoc(cstr(b"1.0").as_ptr()) };
    if doc.is_null() {
        return None;
    }
    unsafe {
        if let Some(base) = base {
            let mut url = base.to_vec();
            if !url.ends_with(b"/") {
                url.push(b'/');
            }
            ffi::php_dom_shim_doc_set_url(doc, ffi::php_dom_shim_xml_strdup(cstr(&url).as_ptr()));
        }
        if let XmlDocumentKind::File { url, .. } = kind {
            ffi::php_dom_shim_doc_set_url(doc, ffi::php_dom_shim_xml_strdup(cstr(url).as_ptr()));
        }
        if let Some(encoding) = encoding {
            ffi::php_dom_shim_doc_set_encoding(
                doc,
                ffi::php_dom_shim_xml_strdup(cstr(encoding).as_ptr()),
            );
        }
        ffi::php_dom_shim_doc_set_standalone(doc, parsed.standalone.map_or(-1, i32::from));
    }
    let mut warnings = Vec::new();
    if materialize(
        doc,
        doc.cast(),
        &parsed,
        parsed.root(),
        None,
        legacy,
        &declarations,
        external.map(|_| external_declarations.as_slice()),
        has_defaults.then_some((&explicit_attributes, complete_attributes)),
        Some(&mut warnings),
    )
    .is_none()
    {
        unsafe { ffi::xmlFreeDoc(doc) };
        return None;
    }
    let mut node = super::node_children(doc.cast());
    for (kind, line) in lines {
        if node.is_null() || super::node_type(node) != kind {
            unsafe { ffi::xmlFreeDoc(doc) };
            return None;
        }
        // xmlDtd shares the node header, but has no xmlNode::line field.
        if kind != super::XML_DTD_NODE {
            unsafe { ffi::php_dom_shim_node_set_line(node, line) };
        }
        node = super::next_in_tree_order(node, doc.cast());
    }
    if !node.is_null() {
        unsafe { ffi::xmlFreeDoc(doc) };
        return None;
    }
    for _ in 0..external_reads {
        crate::resource::burn_resource_id(vm);
    }
    let bare = matches!(
        kind,
        XmlDocumentKind::Legacy { bare: true, .. } | XmlDocumentKind::File { bare: true, .. }
    );
    let mut errors = ParseErrors::default();
    for warning in warnings {
        warning.record(vm, &mut errors, bare, options);
    }
    Some((doc, errors))
}

enum DtdDeclaration<'a> {
    Element {
        name: &'a str,
        model: DtdElementModel<'a>,
    },
    Notation(NotationDecl),
    Attribute(AttributeDecl),
    Entity {
        name: String,
        value: DtdEntityValue,
    },
    Comment(&'a str),
    ProcessingInstruction {
        target: &'a str,
        data: Option<&'a str>,
    },
}

use xmloxide::validation::dtd::{
    AttributeDecl, AttributeDefault, AttributeType, ContentModel, ContentSpec, ContentSpecKind,
    EntityKind, NotationDecl, Occurrence,
};

enum DtdEntityValue {
    Internal {
        original: String,
        replacement: String,
    },
    Parameter(xmloxide::validation::dtd::EntityKind),
    Unparsed {
        public: Option<String>,
        system: String,
        notation: String,
    },
}

enum DtdElementModel<'a> {
    Empty,
    Any,
    Mixed { names: Vec<&'a str>, repeated: bool },
    Children(ContentSpec),
}

fn supported_dtd_declarations<'a>(
    source: &'a str,
    namespace_defaults: &mut Vec<(std::ops::Range<usize>, String)>,
    external: bool,
) -> Option<(usize, Vec<DtdDeclaration<'a>>)> {
    use crate::builtins::xml_names::{name, qname};
    let whitespace = |ch| matches!(ch, ' ' | '\t' | '\r' | '\n');
    let mut rest = source.trim_start_matches(whitespace);
    let mut names = std::collections::HashSet::new();
    let mut declarations = Vec::new();
    let mut notations = std::collections::HashSet::new();
    let mut entities = std::collections::HashSet::new();
    let mut attributes = std::collections::HashSet::new();
    let mut id_elements = std::collections::HashSet::new();
    while !rest.starts_with(']') {
        let (declaration, tail) = if let Some(comment) = rest.strip_prefix("<!--") {
            let (content, tail) = comment.split_once("-->")?;
            if !xml::xml_chars(content.as_bytes())
                || content.contains("--")
                || content.ends_with('-')
            {
                return None;
            }
            (DtdDeclaration::Comment(content), tail)
        } else if let Some(instruction) = rest.strip_prefix("<?") {
            let (content, tail) = instruction.split_once("?>")?;
            if !xml::xml_chars(content.as_bytes()) {
                return None;
            }
            let split = content.find(whitespace).unwrap_or(content.len());
            let (target, data) = content.split_at(split);
            if !name(target.as_bytes()) || target.eq_ignore_ascii_case("xml") {
                return None;
            }
            let data = (!data.is_empty()).then(|| data.trim_start_matches(whitespace));
            (DtdDeclaration::ProcessingInstruction { target, data }, tail)
        } else if rest.starts_with("<!ENTITY") {
            let (declaration, tail) = take_dtd_markup(rest)?;
            let (name, value) = if is_parameter_declaration(declaration) && external {
                let (name, value) = parse_parameter_declaration(declaration)?;
                (name, DtdEntityValue::Parameter(value))
            } else {
                parse_dtd_entity(declaration)?
            };
            if !entities.insert((name.clone(), matches!(value, DtdEntityValue::Parameter(_)))) {
                return None;
            }
            (DtdDeclaration::Entity { name, value }, tail)
        } else if rest.starts_with("<!ATTLIST") {
            let (declaration, tail) = take_dtd_markup(rest)?;
            let syntax = declaration.strip_prefix("<!ATTLIST")?.strip_suffix('>')?;
            if !syntax.starts_with(whitespace) {
                return None;
            }
            // The DTD parser accepts missing space between consecutive
            // attributes and silently discards duplicates. Check the
            // declaration boundaries before using its typed representation.
            let token_end = |text: &str| text.find(whitespace).unwrap_or(text.len());
            let syntax = syntax.trim_start_matches(whitespace);
            let (element, mut fields) = syntax.split_at(token_end(syntax));
            if !qname(element.as_bytes()) {
                return None;
            }
            let mut defaults = Vec::new();
            while !fields.trim_start_matches(whitespace).is_empty() {
                if !fields.starts_with(whitespace) {
                    return None;
                }
                fields = fields.trim_start_matches(whitespace);
                let (attribute, after_name) = fields.split_at(token_end(fields));
                if !qname(attribute.as_bytes())
                    || attribute == "xml:id"
                    || !attributes.insert((element, attribute))
                {
                    return None;
                }
                let mut kind = after_name.trim_start_matches(whitespace);
                if let Some(notation) = kind.strip_prefix("NOTATION") {
                    kind = notation.trim_start_matches(whitespace);
                }
                let end = if kind.starts_with('(') {
                    kind.find(')')? + 1
                } else {
                    token_end(kind)
                };
                let default = &kind[end..];
                if !default.starts_with(whitespace) {
                    return None;
                }
                let default = default.trim_start_matches(whitespace);
                let value = if let Some(fixed) = default.strip_prefix("#FIXED") {
                    if !fixed.starts_with(whitespace) {
                        return None;
                    }
                    fixed.trim_start_matches(whitespace)
                } else {
                    default
                };
                let (literal, tail) = match value.as_bytes().first().copied()? {
                    quote @ (b'\'' | b'"') => {
                        let end = value[1..].find(char::from(quote))? + 2;
                        let offset =
                            source.len() - rest.len() + declaration.len() - value.len() - 1;
                        (
                            Some((&value[1..end - 1], offset + 1..offset + end - 1)),
                            &value[end..],
                        )
                    }
                    _ => {
                        let (keyword, tail) = default.split_at(token_end(default));
                        if !matches!(keyword, "#IMPLIED" | "#REQUIRED") {
                            return None;
                        }
                        (None, tail)
                    }
                };
                defaults.push(literal);
                fields = tail;
            }
            // Parsing this declaration alone has no entity table. The full
            // xmloxide parse still checks references against the entire DTD.
            let isolated = declaration.replace('&', "x");
            let dtd = xmloxide::validation::dtd::parse_dtd(&isolated).ok()?;
            if dtd.declarations.len() != defaults.len() {
                return None;
            }
            for (entry, literal) in dtd.declarations.into_iter().zip(defaults) {
                let xmloxide::validation::dtd::DtdDeclaration::Attlist(mut attribute) = entry
                else {
                    return None;
                };
                let name = attribute.attribute_name.as_str();
                if !matches!(attribute.attribute_type, AttributeType::CData)
                    && (is_namespace_attribute(name) || name.starts_with("xml:"))
                {
                    return None;
                }
                if let Some((default, range)) = literal {
                    if matches!(attribute.attribute_type, AttributeType::Id) {
                        return None;
                    }
                    let normalized = normalize_dtd_attribute(
                        default,
                        matches!(attribute.attribute_type, AttributeType::CData),
                        |entity| {
                            declarations.iter().any(|declaration| {
                                matches!(declaration, DtdDeclaration::Entity {
                                    name, value: DtdEntityValue::Internal { replacement: value, .. }
                                } if name == entity && is_text_entity_replacement(value))
                            })
                        },
                    )?;
                    if is_namespace_attribute(name) && normalized != default {
                        // xmloxide uses the quoted spelling as the binding.
                        // Keep the DTD data separate from this parser input.
                        // These bytes cannot be inserted as a raw literal.
                        if normalized.contains(['\r', '<', '\'', '"']) {
                            return None;
                        }
                        namespace_defaults.push((range, normalized.clone()));
                    }
                    match &mut attribute.default {
                        AttributeDefault::Default(value) | AttributeDefault::Fixed(value) => {
                            *value = normalized;
                        }
                        _ => return None,
                    }
                }
                if matches!(attribute.attribute_type, AttributeType::Id)
                    && !id_elements.insert(element)
                {
                    return None;
                }
                if let AttributeType::Enumeration(values) | AttributeType::Notation(values) =
                    &attribute.attribute_type
                {
                    // libxml's enumeration free and dump recurse through this list.
                    let mut unique = std::collections::HashSet::new();
                    if values.len() > 128
                        || values.iter().any(|value| {
                            !unique.insert(value)
                                || matches!(attribute.attribute_type, AttributeType::Notation(_))
                                    && !crate::builtins::xml_names::name(value.as_bytes())
                        })
                    {
                        return None;
                    }
                }
                declarations.push(DtdDeclaration::Attribute(attribute));
            }
            rest = tail.trim_start_matches(whitespace);
            continue;
        } else if rest.starts_with("<!NOTATION") {
            let (notation, tail) = parse_dtd_notation(rest)?;
            if !notations.insert(notation.name.clone()) {
                return None;
            }
            (DtdDeclaration::Notation(notation), tail)
        } else {
            let (decl, tail) = rest.strip_prefix("<!ELEMENT")?.split_once('>')?;
            if !decl.starts_with(whitespace) || !xml::xml_chars(decl.as_bytes()) {
                return None;
            }
            let decl = decl.trim_matches(whitespace);
            let split = decl.find(whitespace)?;
            let (name, model) = decl.split_at(split);
            if !qname(name.as_bytes()) || !names.insert(name) {
                return None;
            }
            let model = match model.trim_matches(whitespace) {
                "EMPTY" => DtdElementModel::Empty,
                "ANY" => DtdElementModel::Any,
                model
                    if model.strip_prefix('(').is_some_and(|inner| {
                        inner.trim_start_matches(whitespace).starts_with("#PCDATA")
                    }) =>
                {
                    let repeated = model.ends_with('*');
                    let group = model.strip_suffix('*').unwrap_or(model);
                    let group = group.strip_prefix('(')?.strip_suffix(')')?;
                    let mut parts = group.split('|').map(|part| part.trim_matches(whitespace));
                    if parts.next()? != "#PCDATA" {
                        return None;
                    }
                    let names: Vec<_> = parts.take(129).collect();
                    // The libxml bridge uses a right-branching tree.
                    if names.len() > 128
                        || (!names.is_empty() && !repeated)
                        || names.iter().any(|name| !qname(name.as_bytes()))
                    {
                        return None;
                    }
                    DtdElementModel::Mixed { names, repeated }
                }
                _ => {
                    let source = format!("<!ELEMENT {decl}>");
                    let mut dtd = xmloxide::validation::dtd::parse_dtd(&source).ok()?;
                    let ContentModel::Children(spec) = dtd.elements.remove(name)?.content_model
                    else {
                        return None;
                    };
                    DtdElementModel::Children(spec)
                }
            };
            (DtdDeclaration::Element { name, model }, tail)
        };
        declarations.push(declaration);
        rest = tail.trim_start_matches(whitespace);
    }
    Some((source.len() - rest.len(), declarations))
}

fn read_external_dtd(
    vm: &mut crate::vm::Vm,
    system: &str,
    base: Option<&[u8]>,
) -> Option<(String, Vec<u8>)> {
    let (bytes, path) = super::document::read_local_external_dtd(vm, system, base)?;
    let decoded = decode_xml_source(&bytes, None, true)?;
    let declaration = xml_encoding_declaration(&decoded, true)?;
    Some((
        decoded[declaration.map_or(0, |(_, end)| end)..].to_owned(),
        path,
    ))
}

struct DtdExpansion<'a> {
    vm: &'a mut crate::vm::Vm,
    parameters: HashMap<String, (xmloxide::validation::dtd::EntityKind, Vec<u8>)>,
    output: String,
    remaining_bytes: usize,
    reads: usize,
}

impl DtdExpansion<'_> {
    fn charge(&mut self, source: &str, depth: usize) -> Option<()> {
        // Charge every expansion, even if its entire result is ignored.
        self.remaining_bytes = self.remaining_bytes.checked_sub(source.len())?;
        (depth < 32).then_some(())
    }

    fn replacement(&mut self, name: &str, base: &[u8]) -> Option<(String, Vec<u8>)> {
        let (kind, declaration_base) = self.parameters.get(name)?;
        match kind {
            EntityKind::Internal(value) => Some((value.clone(), base.to_vec())),
            EntityKind::External { system_id, .. } => {
                if self.reads == 64 {
                    return None;
                }
                let input = read_external_dtd(self.vm, system_id, Some(declaration_base))?;
                self.reads += 1;
                Some(input)
            }
        }
    }

    fn expand(&mut self, mut source: &str, base: &[u8], depth: usize) -> Option<()> {
        self.charge(source, depth)?;
        const MAX_DEPTH: usize = 128;
        let whitespace = |ch| matches!(ch, ' ' | '\t' | '\r' | '\n');
        let mut included = 0;
        while !source.is_empty() {
            source = source.trim_start_matches(whitespace);
            if source.is_empty() {
                break;
            }
            if source.starts_with('%') {
                let (name, tail) = parameter_reference(source)?;
                let (value, path) = self.replacement(name, base)?;
                self.expand(&value, &path, depth + 1)?;
                source = tail;
            } else if let Some(section) = source.strip_prefix("<![") {
                let section = section.trim_start_matches(whitespace);
                let (include, tail) = if section.starts_with('%') {
                    let (name, tail) = parameter_reference(section)?;
                    let (EntityKind::Internal(keyword), _) = self.parameters.get(name)? else {
                        return None;
                    };
                    let keyword = keyword.trim_matches(whitespace);
                    (
                        match keyword {
                            "INCLUDE" => true,
                            "IGNORE" => false,
                            _ => return None,
                        },
                        tail,
                    )
                } else if let Some(tail) = section.strip_prefix("INCLUDE") {
                    (true, tail)
                } else {
                    (false, section.strip_prefix("IGNORE")?)
                };
                source = tail.trim_start_matches(whitespace).strip_prefix('[')?;
                if include {
                    included += 1;
                    if included > MAX_DEPTH {
                        return None;
                    }
                } else {
                    if included == MAX_DEPTH {
                        return None;
                    }
                    let mut ignored = 1;
                    while ignored != 0 {
                        // In ignored content, delimiters count even inside
                        // apparent comments, declarations, or quoted strings.
                        let index = source
                            .as_bytes()
                            .windows(3)
                            .position(|bytes| matches!(bytes, b"<![" | b"]]>"))?;
                        if !xml::xml_chars(source[..index].as_bytes()) {
                            return None;
                        }
                        if &source[index..index + 3] == "<![" {
                            ignored += 1;
                            if included + ignored > MAX_DEPTH {
                                return None;
                            }
                        } else {
                            ignored -= 1;
                        }
                        source = &source[index + 3..];
                    }
                }
            } else if let Some(tail) = source.strip_prefix("]]>") {
                included = included.checked_sub(1)?;
                source = tail;
            } else {
                let (markup, tail) = if source.starts_with("<!--") {
                    let end = source[4..].find("-->")? + 7;
                    source.split_at(end)
                } else if source.starts_with("<?") {
                    let end = source[2..].find("?>")? + 4;
                    source.split_at(end)
                } else if source.starts_with("<!") {
                    take_dtd_markup(source)?
                } else {
                    return None;
                };
                if is_parameter_declaration(markup) {
                    let (name, value) = parse_parameter_declaration(markup)?;
                    self.parameters
                        .entry(name)
                        .or_insert_with(|| (value, base.to_vec()));
                    self.output.push_str(markup);
                } else if markup.contains('%')
                    && (markup.starts_with("<!ELEMENT") || markup.starts_with("<!ATTLIST"))
                {
                    let mut expanded = String::new();
                    self.expand_markup_fields(
                        &markup[2..markup.len() - 1],
                        base,
                        depth,
                        markup.starts_with("<!ELEMENT"),
                        &mut expanded,
                    )?;
                    self.output.push_str("<!");
                    self.output.push_str(&expanded);
                    self.output.push('>');
                } else {
                    self.output.push_str(markup);
                }
                self.output.push('\n');
                source = tail;
            }
        }
        (included == 0).then_some(())
    }

    fn expand_markup_fields(
        &mut self,
        mut source: &str,
        base: &[u8],
        depth: usize,
        element_model: bool,
        output: &mut String,
    ) -> Option<()> {
        while let Some(index) = source.find(['%', '\'', '"', '<', '>']) {
            output.push_str(&source[..index]);
            source = &source[index..];
            match source.as_bytes()[0] {
                quote @ (b'\'' | b'"') => {
                    let end = source[1..].find(char::from(quote))? + 2;
                    output.push_str(&source[..end]);
                    source = &source[end..];
                }
                b'%' => {
                    let (name, tail) = parameter_reference(source)?;
                    let (value, path) = self.replacement(name, base)?;
                    self.charge(&value, depth + 1)?;
                    // XML includes parameter replacement as tokens padded
                    // by spaces so it cannot join adjacent names.
                    output.push(' ');
                    let start = output.len();
                    self.expand_markup_fields(&value, &path, depth + 1, element_model, output)?;
                    if element_model {
                        let mut groups = 0usize;
                        for byte in output[start..].bytes() {
                            match byte {
                                b'(' => groups += 1,
                                b')' => groups = groups.checked_sub(1)?,
                                _ => {}
                            }
                        }
                        if groups != 0 {
                            return None;
                        }
                    }
                    output.push(' ');
                    source = tail;
                }
                // A fragment cannot open or close a markup declaration.
                _ => return None,
            }
        }
        output.push_str(source);
        Some(())
    }
}

fn parameter_reference(source: &str) -> Option<(&str, &str)> {
    let mut stream = xmlparser::Stream::from(source);
    stream.consume_byte(b'%').ok()?;
    let name = stream.consume_name().ok()?;
    stream.consume_byte(b';').ok()?;
    Some((name.as_str(), &source[stream.pos()..]))
}

fn is_parameter_declaration(source: &str) -> bool {
    source.strip_prefix("<!ENTITY").is_some_and(|tail| {
        tail.trim_start_matches([' ', '\t', '\r', '\n'])
            .starts_with('%')
    })
}

fn parse_parameter_declaration(source: &str) -> Option<(String, EntityKind)> {
    let source = source.replace("\r\n", "\n").replace('\r', "\n");
    let dtd = xmloxide::validation::dtd::parse_dtd(&source).ok()?;
    let (name, entity) = dtd.param_entities.into_iter().next()?;
    if !crate::builtins::xml_names::ncname(name.as_bytes()) {
        return None;
    }
    // Entity-value references need a separate lexical value and replacement.
    if matches!(&entity.kind, EntityKind::Internal(value) if value.contains(['%', '&'])) {
        return None;
    }
    Some((name, entity.kind))
}

fn take_dtd_markup(source: &str) -> Option<(&str, &str)> {
    // Skip quoted identifiers so a literal '>' does not end a declaration.
    let mut quote = None;
    let end = source.bytes().position(|byte| {
        match quote {
            Some(current) if byte == current => quote = None,
            None if matches!(byte, b'\'' | b'"') => quote = Some(byte),
            None if byte == b'>' => return true,
            _ => {}
        }
        false
    })? + 1;
    let declaration = &source[..end];
    if !xml::xml_chars(declaration.as_bytes()) {
        return None;
    }
    Some((declaration, &source[end..]))
}

fn parse_dtd_entity(declaration: &str) -> Option<(String, DtdEntityValue)> {
    use xmloxide::validation::dtd::EntityKind;
    use xmlparser::{EntityDefinition, ExternalId, Token, Tokenizer};

    // Validate the XML grammar with xmloxide and recover the NDATA name,
    // which its DTD representation drops, from the original declaration.
    let declaration = declaration.replace("\r\n", "\n").replace('\r', "\n");
    let dtd = xmloxide::validation::dtd::parse_dtd(&declaration).ok()?;
    let xmloxide::validation::dtd::DtdDeclaration::Entity(entity) =
        dtd.declarations.into_iter().next()?
    else {
        return None;
    };
    if !crate::builtins::xml_names::ncname(entity.name.as_bytes())
        || matches!(entity.name.as_str(), "amp" | "lt" | "gt" | "apos" | "quot")
    {
        return None;
    }
    let value = match entity.kind {
        EntityKind::Internal(original) => {
            let replacement = decode_entity_character_references(&original)?;
            DtdEntityValue::Internal {
                original,
                replacement,
            }
        }
        EntityKind::External {
            system_id,
            public_id,
        } => {
            let wrapped = format!("<!DOCTYPE r [{declaration}]><r/>");
            let Token::EntityDeclaration {
                definition: EntityDefinition::ExternalId(id),
                ..
            } = Tokenizer::from(wrapped.as_str()).nth(1)?.ok()?
            else {
                return None;
            };
            let system = match id {
                ExternalId::System(system) | ExternalId::Public(_, system) => system,
            };
            let tail = &wrapped[system.end() + 1..];
            let whitespace = |ch| matches!(ch, ' ' | '\t' | '\n' | '\r');
            let notation = tail
                .split_once('>')?
                .0
                .trim_matches(whitespace)
                .strip_prefix("NDATA")?
                .trim_start_matches(whitespace);
            if !crate::builtins::xml_names::ncname(notation.as_bytes())
                || fluent_uri::UriRef::parse(system_id.as_str())
                    .ok()?
                    .fragment()
                    .is_some()
            {
                return None;
            }
            DtdEntityValue::Unparsed {
                public: public_id,
                system: system_id,
                notation: notation.into(),
            }
        }
    };
    Some((entity.name, value))
}

fn decode_entity_character_references(value: &str) -> Option<String> {
    use xmlparser::{Reference, Stream};

    if value.contains('%') {
        return None;
    }
    let mut remaining = value;
    let mut replacement = String::with_capacity(value.len());
    while let Some(amp) = remaining.find('&') {
        replacement.push_str(&remaining[..amp]);
        let mut stream = Stream::from(&remaining[amp..]);
        let reference = stream.consume_reference().ok()?;
        let end = amp + stream.pos();
        if remaining[amp..].starts_with("&#") {
            let Reference::Char(ch) = reference else {
                return None;
            };
            // xmlparser substitutes U+FFFD for invalid numeric scalars.
            if ch == '\u{fffd}' {
                return None;
            }
            replacement.push(ch);
        } else {
            replacement.push_str(&remaining[amp..end]);
        }
        remaining = &remaining[end..];
    }
    replacement.push_str(remaining);
    Some(replacement)
}

fn parse_dtd_notation(source: &str) -> Option<(NotationDecl, &str)> {
    let (declaration, tail) = take_dtd_markup(source)?;
    let normalized = declaration.replace("\r\n", "\n").replace('\r', "\n");
    let parsed = xmloxide::validation::dtd::parse_dtd(&normalized).ok()?;
    let mut declarations = parsed.declarations.into_iter();
    let xmloxide::validation::dtd::DtdDeclaration::Notation(notation) = declarations.next()? else {
        return None;
    };
    // xmloxide accepts adjacent PUBLIC and SYSTEM literals. PHP requires
    // whitespace between them.
    if notation.public_id.is_some() && notation.system_id.is_some() {
        let begin = declaration.find(['\'', '"'])?;
        let literal = &declaration[begin + 1..];
        let close = literal.find(char::from(declaration.as_bytes()[begin]))?;
        if !literal[close + 1..].starts_with([' ', '\t', '\r', '\n']) {
            return None;
        }
    }
    Some((notation, tail))
}

fn external_declarations_are_compatible(
    internal: &[DtdDeclaration<'_>],
    external: &mut Vec<DtdDeclaration<'_>>,
) -> bool {
    use std::collections::HashSet;
    let mut names = HashSet::new();
    let mut attributes = HashSet::new();
    let mut ids = HashSet::new();
    for declaration in internal {
        match declaration {
            DtdDeclaration::Element { name, .. } => {
                names.insert((0, *name));
            }
            DtdDeclaration::Entity { name, .. } => {
                names.insert((1, name.as_str()));
            }
            DtdDeclaration::Notation(notation) => {
                names.insert((2, notation.name.as_str()));
            }
            DtdDeclaration::Attribute(attribute) => {
                attributes.insert((&attribute.element_name, &attribute.attribute_name));
                if attribute.attribute_type == AttributeType::Id {
                    ids.insert(&attribute.element_name);
                }
            }
            _ => {}
        }
    }
    external.retain(|declaration| {
        !matches!(declaration, DtdDeclaration::Attribute(attribute)
            if attributes.contains(&(&attribute.element_name, &attribute.attribute_name)))
    });
    external.iter().all(|declaration| match declaration {
        DtdDeclaration::Element { name, .. } => !names.contains(&(0, *name)),
        DtdDeclaration::Entity { name, value } => {
            matches!(value, DtdEntityValue::Parameter(_))
                || (!names.contains(&(1, name.as_str()))
                    && matches!(value, DtdEntityValue::Internal { .. }))
        }
        DtdDeclaration::Notation(notation) => !names.contains(&(2, notation.name.as_str())),
        DtdDeclaration::Attribute(attribute) => {
            attribute.attribute_type != AttributeType::Id || !ids.contains(&attribute.element_name)
        }
        _ => true,
    })
}

fn materialize_dtd_declarations(
    doc: ffi::xmlDocPtr,
    dtd: ffi::xmlDtdPtr,
    declarations: &[DtdDeclaration<'_>],
) -> Option<()> {
    let normalize = |text: &str| cstr(text.replace("\r\n", "\n").replace('\r', "\n").as_bytes());
    for declaration in declarations {
        match declaration {
            DtdDeclaration::Element { name, model } => {
                let name = cstr(name.as_bytes());
                let result = match model {
                    DtdElementModel::Empty | DtdElementModel::Any => unsafe {
                        ffi::php_dom_shim_dtd_add_simple_element(
                            dtd,
                            name.as_ptr(),
                            i32::from(matches!(model, DtdElementModel::Empty)),
                        )
                    },
                    DtdElementModel::Mixed { names, repeated } => {
                        let mut content = ContentSpec {
                            kind: ContentSpecKind::Name("#PCDATA".into()),
                            occurrence: Occurrence::Once,
                        };
                        if !names.is_empty() {
                            let alternatives = std::iter::once(content)
                                .chain(names.iter().map(|name| ContentSpec {
                                    kind: ContentSpecKind::Name((*name).into()),
                                    occurrence: Occurrence::Once,
                                }))
                                .collect();
                            content = ContentSpec {
                                kind: ContentSpecKind::Choice(alternatives),
                                occurrence: Occurrence::Once,
                            };
                        }
                        if *repeated {
                            content.occurrence = Occurrence::ZeroOrMore;
                        }
                        add_dtd_content(dtd, &name, &content, true)?
                    }
                    DtdElementModel::Children(content) => {
                        add_dtd_content(dtd, &name, content, false)?
                    }
                };
                if result == 0 {
                    return None;
                }
            }
            DtdDeclaration::Entity { name, value } => {
                let name = cstr(name.as_bytes());
                let (kind, content, original, public, system) = match value {
                    DtdEntityValue::Internal {
                        original,
                        replacement,
                    } => (
                        ffi::XML_INTERNAL_GENERAL_ENTITY,
                        Some(cstr(replacement.as_bytes())),
                        Some(cstr(original.as_bytes())),
                        None,
                        None,
                    ),
                    DtdEntityValue::Parameter(EntityKind::Internal(value)) => (
                        ffi::XML_INTERNAL_PARAMETER_ENTITY,
                        Some(cstr(value.as_bytes())),
                        None,
                        None,
                        None,
                    ),
                    DtdEntityValue::Parameter(EntityKind::External {
                        system_id,
                        public_id,
                    }) => (
                        ffi::XML_EXTERNAL_PARAMETER_ENTITY,
                        None,
                        None,
                        public_id.as_ref().map(|id| cstr(id.as_bytes())),
                        Some(cstr(system_id.as_bytes())),
                    ),
                    DtdEntityValue::Unparsed {
                        public,
                        system,
                        notation,
                    } => (
                        ffi::XML_EXTERNAL_GENERAL_UNPARSED_ENTITY,
                        Some(cstr(notation.as_bytes())),
                        None,
                        public.as_ref().map(|id| cstr(id.as_bytes())),
                        Some(cstr(system.as_bytes())),
                    ),
                };
                if unsafe {
                    ffi::php_dom_shim_add_dtd_entity(
                        doc,
                        dtd,
                        name.as_ptr(),
                        kind,
                        content
                            .as_ref()
                            .map_or(std::ptr::null(), |value| value.as_ptr()),
                        original
                            .as_ref()
                            .map_or(std::ptr::null(), |value| value.as_ptr()),
                        public.as_ref().map_or(std::ptr::null(), |id| id.as_ptr()),
                        system.as_ref().map_or(std::ptr::null(), |id| id.as_ptr()),
                    )
                } == 0
                {
                    return None;
                }
            }
            DtdDeclaration::Attribute(attribute) => {
                let kind = match &attribute.attribute_type {
                    AttributeType::CData => ffi::XML_ATTRIBUTE_CDATA,
                    AttributeType::Id => ffi::XML_ATTRIBUTE_ID,
                    AttributeType::IdRef => ffi::XML_ATTRIBUTE_IDREF,
                    AttributeType::IdRefs => ffi::XML_ATTRIBUTE_IDREFS,
                    AttributeType::Entity => ffi::XML_ATTRIBUTE_ENTITY,
                    AttributeType::Entities => ffi::XML_ATTRIBUTE_ENTITIES,
                    AttributeType::NmToken => ffi::XML_ATTRIBUTE_NMTOKEN,
                    AttributeType::NmTokens => ffi::XML_ATTRIBUTE_NMTOKENS,
                    AttributeType::Notation(_) => ffi::XML_ATTRIBUTE_NOTATION,
                    AttributeType::Enumeration(_) => ffi::XML_ATTRIBUTE_ENUMERATION,
                };
                let values = match &attribute.attribute_type {
                    AttributeType::Notation(values) | AttributeType::Enumeration(values) => values
                        .iter()
                        .map(|value| cstr(value.as_bytes()))
                        .collect::<Vec<_>>(),
                    _ => Vec::new(),
                };
                let values: Vec<_> = values.iter().map(|value| value.as_ptr()).collect();
                let element = cstr(attribute.element_name.as_bytes());
                let (prefix, name) = attribute.attribute_name.split_once(':').map_or(
                    (None, attribute.attribute_name.as_str()),
                    |(prefix, name)| (Some(cstr(prefix.as_bytes())), name),
                );
                let name = cstr(name.as_bytes());
                let default_kind = match attribute.default {
                    AttributeDefault::Default(_) => ffi::XML_ATTRIBUTE_NONE,
                    AttributeDefault::Fixed(_) => ffi::XML_ATTRIBUTE_FIXED,
                    AttributeDefault::Implied => ffi::XML_ATTRIBUTE_IMPLIED,
                    AttributeDefault::Required => ffi::XML_ATTRIBUTE_REQUIRED,
                };
                let default =
                    attribute_default_value(&attribute.default).map(|value| cstr(value.as_bytes()));
                if default.as_ref().is_some_and(|value| unsafe {
                    ffi::xmlValidateAttributeValue(kind, value.as_ptr()) == 0
                }) {
                    return None;
                }
                if unsafe {
                    ffi::php_dom_shim_dtd_add_attribute(
                        dtd,
                        element.as_ptr(),
                        name.as_ptr(),
                        prefix
                            .as_ref()
                            .map_or(std::ptr::null(), |prefix| prefix.as_ptr()),
                        kind,
                        default_kind,
                        default
                            .as_ref()
                            .map_or(std::ptr::null(), |value| value.as_ptr()),
                        values.as_ptr(),
                        values.len(),
                    )
                } == 0
                {
                    return None;
                }
            }
            DtdDeclaration::Notation(notation) => {
                let name = cstr(notation.name.as_bytes());
                let public = notation.public_id.as_ref().map(|id| cstr(id.as_bytes()));
                let system = notation.system_id.as_ref().map(|id| cstr(id.as_bytes()));
                let node = unsafe {
                    ffi::xmlAddNotationDecl(
                        std::ptr::null_mut(),
                        dtd,
                        name.as_ptr(),
                        public.as_ref().map_or(std::ptr::null(), |id| id.as_ptr()),
                        system.as_ref().map_or(std::ptr::null(), |id| id.as_ptr()),
                    )
                };
                if node.is_null() {
                    return None;
                }
            }
            DtdDeclaration::Comment(content) => {
                append(dtd.cast(), unsafe {
                    ffi::xmlNewDocComment(doc, normalize(content).as_ptr())
                })?;
            }
            DtdDeclaration::ProcessingInstruction { target, data } => {
                let data = data.map(normalize);
                append(dtd.cast(), unsafe {
                    ffi::xmlNewDocPI(
                        doc,
                        cstr(target.as_bytes()).as_ptr(),
                        data.as_ref().map_or(std::ptr::null(), |data| data.as_ptr()),
                    )
                })?;
            }
        }
    }
    Some(())
}

fn add_dtd_content(
    dtd: ffi::xmlDtdPtr,
    name: &super::CStr8,
    spec: &ContentSpec,
    mixed: bool,
) -> Option<i32> {
    let particle = DtdParticle::from_spec(dtd, spec, 0)?;
    let result = unsafe {
        ffi::php_dom_shim_dtd_add_element_content(
            dtd,
            name.as_ptr(),
            i32::from(mixed),
            particle.node,
        )
    };
    if result != 0 {
        std::mem::forget(particle);
    }
    Some(result)
}

/// Owns an unattached libxml content tree until the DTD takes ownership.
struct DtdParticle {
    dtd: ffi::xmlDtdPtr,
    node: *mut ffi::xmlElementContent,
}

impl Drop for DtdParticle {
    fn drop(&mut self) {
        unsafe { ffi::php_dom_shim_dtd_free_particle(self.dtd, self.node) };
    }
}

impl DtdParticle {
    fn from_spec(dtd: ffi::xmlDtdPtr, spec: &ContentSpec, depth: usize) -> Option<Self> {
        use ffi::*;
        if depth > 128 {
            return None;
        }
        let particle = match &spec.kind {
            ContentSpecKind::Name(name) if name == "#PCDATA" => Self::new(
                dtd,
                XML_CONTENT_PCDATA,
                std::ptr::null(),
                None,
                None,
                XML_CONTENT_ONCE,
            )?,
            ContentSpecKind::Name(name) => {
                if !crate::builtins::xml_names::qname(name.as_bytes()) {
                    return None;
                }
                Self::new(
                    dtd,
                    XML_CONTENT_ELEMENT,
                    cstr(name.as_bytes()).as_ptr(),
                    None,
                    None,
                    XML_CONTENT_ONCE,
                )?
            }
            ContentSpecKind::Seq(items) | ContentSpecKind::Choice(items) => {
                let kind = if matches!(spec.kind, ContentSpecKind::Choice(_)) {
                    XML_CONTENT_CHOICE
                } else {
                    XML_CONTENT_SEQUENCE
                };
                if depth + items.len() > 128 {
                    return None;
                }
                let mut reversed = items.iter().enumerate().rev();
                let (last_index, last) = reversed.next()?;
                let last_depth = depth + last_index.max(1);
                let mut right = Self::from_spec(dtd, last, last_depth)?;
                for (index, item) in reversed {
                    let left = Self::from_spec(dtd, item, depth + index + 1)?;
                    right = Self::new(
                        dtd,
                        kind,
                        std::ptr::null(),
                        Some(left),
                        Some(right),
                        XML_CONTENT_ONCE,
                    )?;
                }
                right
            }
        };
        let last_connector = match &spec.kind {
            ContentSpecKind::Seq(items) | ContentSpecKind::Choice(items) => {
                items.len().saturating_sub(2)
            }
            ContentSpecKind::Name(_) => 0,
        };
        particle.apply_occurrence(spec.occurrence, last_connector);
        Some(particle)
    }

    fn apply_occurrence(&self, occurrence: Occurrence, last_connector: usize) {
        use ffi::*;
        // The tree is still privately owned. PHP's parser begins choice
        // normalization at the root for '*' and at the last connector
        // of the current group for '+'.
        let root = unsafe { &mut *self.node };
        root.occurrence = match occurrence {
            Occurrence::Once => return,
            Occurrence::Optional => match root.occurrence {
                XML_CONTENT_MULTIPLE | XML_CONTENT_PLUS => XML_CONTENT_MULTIPLE,
                _ => XML_CONTENT_OPTIONAL,
            },
            Occurrence::ZeroOrMore => XML_CONTENT_MULTIPLE,
            Occurrence::OneOrMore => match root.occurrence {
                XML_CONTENT_MULTIPLE | XML_CONTENT_OPTIONAL => XML_CONTENT_MULTIPLE,
                _ => XML_CONTENT_PLUS,
            },
        };
        if matches!(occurrence, Occurrence::ZeroOrMore | Occurrence::OneOrMore) {
            let mut cursor = self.node;
            if occurrence == Occurrence::OneOrMore {
                for _ in 0..last_connector {
                    cursor = unsafe { (*cursor).right };
                }
            }
            let mut optional_branch = false;
            while let Some(choice) =
                unsafe { cursor.as_ref() }.filter(|node| node.kind == XML_CONTENT_CHOICE)
            {
                for child in [choice.left, choice.right] {
                    let child = unsafe { &mut *child };
                    if matches!(
                        child.occurrence,
                        XML_CONTENT_OPTIONAL | XML_CONTENT_MULTIPLE
                    ) {
                        child.occurrence = XML_CONTENT_ONCE;
                        optional_branch = true;
                    }
                }
                cursor = choice.right;
            }
            if optional_branch {
                unsafe { (*self.node).occurrence = XML_CONTENT_MULTIPLE };
            }
        }
    }

    fn new(
        dtd: ffi::xmlDtdPtr,
        kind: i32,
        name: *const u8,
        left: Option<Self>,
        right: Option<Self>,
        occurrence: i32,
    ) -> Option<Self> {
        let pointer = |child: &Option<Self>| {
            child
                .as_ref()
                .map_or(std::ptr::null_mut(), |child| child.node)
        };
        let node = unsafe {
            ffi::php_dom_shim_dtd_new_particle(
                dtd,
                kind,
                name,
                pointer(&left),
                pointer(&right),
                occurrence,
            )
        };
        if node.is_null() {
            return None;
        }
        std::mem::forget(left);
        std::mem::forget(right);
        Some(Self { dtd, node })
    }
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

type ExplicitAttributes<'a> = HashMap<xmloxide::tree::NodeId, Vec<(&'a str, &'a str)>>;

fn xml_nodes_without_entity_expansion(
    parsed: &Document,
    root: xmloxide::tree::NodeId,
) -> impl Iterator<Item = xmloxide::tree::NodeId> + '_ {
    std::iter::successors(parsed.first_child(root), move |&id| {
        if !matches!(parsed.node(id).kind, NodeKind::EntityRef { .. })
            && let Some(child) = parsed.first_child(id)
        {
            return Some(child);
        }
        let mut node = id;
        while node != root {
            if let Some(sibling) = parsed.next_sibling(node) {
                return Some(sibling);
            }
            node = parsed.parent(node)?;
        }
        None
    })
}

struct EntityNamespaceOverrides<'a> {
    element: Option<EntityNamespaceWarning<'a>>,
    attributes: Vec<&'a str>,
}

#[derive(Clone, Copy)]
struct EntityNamespaceWarning<'a> {
    prefix: Option<&'a str>,
    replacement: &'a str,
    offset: usize,
    line: i64,
    line_start: usize,
}

impl EntityNamespaceWarning<'_> {
    fn record(self, vm: &mut crate::vm::Vm, errors: &mut ParseErrors, bare: bool, options: i64) {
        use crate::zval::prefix_nul;

        let message = match self.prefix {
            Some(prefix) => format!("Namespace prefix {prefix} was not found"),
            None => "Namespace default prefix was not found".to_owned(),
        };
        libxml::record_parser_error(
            vm,
            libxml::XmlError {
                level: 1,
                code: 201, // XML_NS_ERR_UNDEFINED_NAMESPACE
                column: self.replacement[self.line_start..self.offset]
                    .chars()
                    .count() as i64
                    + 1,
                message: format!("{message}\n").into_bytes(),
                line: self.line,
                ..libxml::XmlError::default()
            },
        );
        if vm.ext.libxml.internal || options & i64::from(ffi::XML_PARSE_NOWARNING) != 0 {
            return;
        }
        if !bare {
            errors.entries.push((
                true,
                format!("{message} in Entity, line: {}", self.line).into_bytes(),
            ));
            return;
        }

        // The generic libxml handler prints a window of up to 80 bytes
        // around the parser cursor. The caret preserves tabs as indentation.
        let start = self.line_start.max(self.offset.saturating_sub(80));
        let line = &self.replacement.as_bytes()[start..];
        let line = prefix_nul(line.split(|&byte| byte == b'\n').next().unwrap_or_default());
        let line = &line[..line.len().min(80)];
        let mut caret: Vec<_> = line
            .iter()
            .take((self.offset - start).min(79))
            .map(|&byte| if byte == b'\t' { byte } else { b' ' })
            .collect();
        caret.push(b'^');
        errors.entries.extend([
            (false, format!("namespace warning : {message}").into_bytes()),
            (false, line.to_vec()),
            (false, caret),
        ]);
    }
}

fn collect_entity_element_metadata<'a>(
    parsed: &'a Document,
    reference: xmloxide::tree::NodeId,
    replacement: &'a str,
    mut explicit_attributes: Option<&mut ExplicitAttributes<'a>>,
    namespace_overrides: &mut HashMap<xmloxide::tree::NodeId, EntityNamespaceOverrides<'a>>,
) -> Option<()> {
    use xmlparser::{ElementEnd, Token, Tokenizer};

    // Nested references are checked when their own declarations are populated.
    let mut elements = xml_nodes_without_entity_expansion(parsed, reference)
        .filter(|&id| matches!(parsed.node(id).kind, NodeKind::Element { .. }));
    let mut names = Vec::new();
    let mut line = 1;
    let mut line_start = 0;
    let mut last_offset = 0;
    for token in Tokenizer::from_fragment(replacement, 0..replacement.len()) {
        match token.ok()? {
            Token::Attribute {
                prefix,
                local,
                value,
                ..
            } => {
                let prefix = prefix.as_str();
                let local = local.as_str();
                let value = value.as_str();
                if prefix == "xml" && local == "space" && !matches!(value, "default" | "preserve")
                    || value.contains('&') && prefix == "xml" && local == "id"
                {
                    return None;
                }
                if explicit_attributes.is_some() {
                    names.push((prefix, local));
                }
            }
            Token::ElementEnd {
                end: ElementEnd::Open | ElementEnd::Empty,
                span,
            } => {
                let id = elements.next()?;
                if let Some(attributes) = explicit_attributes.as_deref_mut() {
                    attributes.insert(id, std::mem::take(&mut names));
                }
                let NodeKind::Element {
                    namespace,
                    prefix,
                    attributes,
                    ..
                } = &parsed.node(id).kind
                else {
                    return None;
                };
                if attributes.iter().any(|attribute| {
                    is_namespace_attribute_parts(attribute.prefix.as_deref(), &attribute.name)
                        && (attribute.raw_value.is_some()
                            || !attribute.value.is_empty()
                                && fluent_uri::Uri::parse(attribute.value.as_str()).is_err())
                }) {
                    return None;
                }
                let binding_is_local = |prefix: Option<&str>| {
                    if prefix == Some("xml") {
                        return true;
                    }
                    let mut current = Some(id);
                    while let Some(node) = current.filter(|&node| node != reference) {
                        if let NodeKind::Element { attributes, .. } = &parsed.node(node).kind
                            && attributes.iter().any(|attribute| match prefix {
                                Some(prefix) => {
                                    attribute.prefix.as_deref() == Some("xmlns")
                                        && attribute.name == prefix
                                }
                                None => attribute.prefix.is_none() && attribute.name == "xmlns",
                            })
                        {
                            return true;
                        }
                        current = parsed.parent(node);
                    }
                    false
                };
                let missing_element = namespace.as_deref().is_some_and(|uri| !uri.is_empty())
                    && !binding_is_local(prefix.as_deref());
                let missing_attributes: Vec<_> = attributes
                    .iter()
                    .filter_map(|attribute| {
                        let prefix = attribute.prefix.as_deref()?;
                        (prefix != "xmlns" && !binding_is_local(Some(prefix))).then_some(prefix)
                    })
                    .collect();
                let warning = missing_element.then(|| {
                    for (position, _) in replacement[last_offset..span.start()].match_indices('\n')
                    {
                        line += 1;
                        line_start = last_offset + position + 1;
                    }
                    last_offset = span.start();
                    EntityNamespaceWarning {
                        prefix: prefix.as_deref(),
                        replacement,
                        offset: span.start(),
                        line,
                        line_start,
                    }
                });
                if missing_element || !missing_attributes.is_empty() {
                    namespace_overrides.insert(
                        id,
                        EntityNamespaceOverrides {
                            element: warning,
                            attributes: missing_attributes,
                        },
                    );
                }
            }
            _ => {}
        }
    }
    elements.next().is_none().then_some(())
}

fn xml_source_lines<'a>(
    source: &'a str,
    parsed: &Document,
    has_entities: bool,
    mut explicit_attributes: Option<&mut ExplicitAttributes<'a>>,
) -> Option<Vec<(i32, u16)>> {
    use super::{
        XML_CDATA_SECTION_NODE, XML_COMMENT_NODE, XML_DTD_NODE, XML_ELEMENT_NODE,
        XML_ENTITY_REF_NODE, XML_PI_NODE, XML_TEXT_NODE,
    };
    use xmlparser::{ElementEnd, Token, Tokenizer};

    let mut nodes = xml_nodes_without_entity_expansion(parsed, parsed.root());
    let mut positions = Vec::new();
    let mut lines = Vec::new();
    let mut offset = 0;
    let mut line = 1usize;
    let mut external_subset = false;
    let mut attribute_names = Vec::new();
    for token in Tokenizer::from(source) {
        let token = token.ok()?;
        // libxml records elements, comments and PIs at the end of the
        // token, but CDATA at the start.
        let (kind, position) = match token {
            Token::ElementEnd {
                end: ElementEnd::Open | ElementEnd::Empty,
                span,
            } => (XML_ELEMENT_NODE, span.end()),
            Token::Comment { span, .. } => (XML_COMMENT_NODE, span.end()),
            Token::ProcessingInstruction { span, .. } => (XML_PI_NODE, span.end()),
            Token::Cdata { span, .. } => (XML_CDATA_SECTION_NODE, span.start()),
            Token::EmptyDtd {
                external_id, span, ..
            } => {
                external_subset = external_id.is_some();
                (XML_DTD_NODE, span.end())
            }
            Token::DtdStart { external_id, .. } => {
                external_subset = external_id.is_some();
                continue;
            }
            Token::DtdEnd { span } => (XML_DTD_NODE, span.end()),
            // libxml warns about unsupported xml:space values even without
            // validation. References in the value also affect its diagnostic.
            Token::Attribute {
                prefix,
                local,
                value,
                ..
            } if prefix.as_str() == "xml"
                && local.as_str() == "space"
                && !matches!(value.as_str(), "default" | "preserve") =>
            {
                return None;
            }
            // An external declaration changes how unresolved attribute
            // references are handled. Keep the reference's diagnostics.
            Token::Attribute {
                prefix,
                local,
                value,
                ..
            } if value.as_str().contains('&')
                && (external_subset
                    || has_entities
                        && (prefix.as_str() == "xmlns"
                            || prefix.is_empty() && local.as_str() == "xmlns"
                            || prefix.as_str() == "xml" && local.as_str() == "id")) =>
            {
                return None;
            }
            Token::Attribute { prefix, local, .. } if explicit_attributes.is_some() => {
                attribute_names.push((prefix.as_str(), local.as_str()));
                continue;
            }
            Token::Text { text } => {
                let mut remaining = text.as_str();
                let mut start = text.start();
                let mut text_start = start;
                let mut has_character_reference = false;
                while let Some(amp) = remaining.find('&') {
                    let reference = &remaining[amp + 1..];
                    let end = reference.find(';')?;
                    let name = &reference[..end];
                    if name.starts_with('#')
                        || matches!(name, "amp" | "lt" | "gt" | "apos" | "quot")
                    {
                        has_character_reference = true;
                    } else {
                        let position = start + amp;
                        let chunk = &source[text_start..position];
                        if chunk.contains('\n') && (has_character_reference || chunk.contains('\r'))
                        {
                            return None;
                        }
                        if text_start != position {
                            positions.push((XML_TEXT_NODE, position));
                        }
                        text_start = position + end + 2;
                        positions.push((XML_ENTITY_REF_NODE, text_start));
                        has_character_reference = false;
                    }
                    let consumed = amp + end + 2;
                    start += consumed;
                    remaining = &remaining[consumed..];
                }
                let chunk = &source[text_start..text.end()];
                if chunk.contains('\n') && (has_character_reference || chunk.contains('\r')) {
                    return None;
                }
                if !chunk.is_empty() {
                    positions.push((XML_TEXT_NODE, text.end()));
                }
                (0, 0)
            }
            _ => continue,
        };
        if kind != 0 {
            positions.push((kind, position));
        }
        for (kind, position) in positions.drain(..) {
            let id = nodes.next()?;
            let parsed_kind = match &parsed.node(id).kind {
                NodeKind::Element { .. } => {
                    if let Some(attributes) = explicit_attributes.as_deref_mut() {
                        attributes.insert(id, std::mem::take(&mut attribute_names));
                    }
                    XML_ELEMENT_NODE
                }
                NodeKind::Comment { .. } => XML_COMMENT_NODE,
                NodeKind::ProcessingInstruction { .. } => XML_PI_NODE,
                NodeKind::CData { .. } => XML_CDATA_SECTION_NODE,
                NodeKind::Text { .. } => XML_TEXT_NODE,
                NodeKind::EntityRef {
                    value: Some(value), ..
                } if is_text_entity_replacement(value) || value.contains('<') => {
                    XML_ENTITY_REF_NODE
                }
                NodeKind::DocumentType { .. } => XML_DTD_NODE,
                _ => return None,
            };
            if kind != parsed_kind
                || kind == XML_CDATA_SECTION_NODE
                    && lines
                        .last()
                        .is_some_and(|&(previous, _)| previous == XML_CDATA_SECTION_NODE)
            {
                return None;
            }
            line += source.as_bytes()[offset..position]
                .iter()
                .filter(|&&byte| byte == b'\n')
                .count();
            offset = position;
            // 65535 is libxml's sentinel, not an ordinary stored line.
            if line >= u16::MAX as usize {
                return None;
            }
            lines.push((kind, line as u16));
        }
    }
    nodes.next().is_none().then_some(lines)
}

fn is_text_entity_replacement(value: &str) -> bool {
    !value.contains(['<', '\r']) && !value.contains("]]>")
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
    if materialize(
        doc,
        fragment,
        parsed,
        root,
        None,
        false,
        &[],
        None,
        None,
        None,
    )
    .is_none()
    {
        unsafe { ffi::xmlFreeNode(fragment) };
        return None;
    }
    Some(fragment)
}

fn materialize<'a>(
    doc: ffi::xmlDocPtr,
    target: ffi::xmlNodePtr,
    parsed: &'a Document,
    root: xmloxide::tree::NodeId,
    html_default_namespace: Option<bool>,
    legacy_xml: bool,
    declarations: &[DtdDeclaration<'_>],
    external_declarations: Option<&[DtdDeclaration<'_>]>,
    attribute_defaults: Option<(&ExplicitAttributes<'_>, bool)>,
    mut warnings: Option<&mut Vec<EntityNamespaceWarning<'a>>>,
) -> Option<()> {
    let xml_namespace = if legacy_xml {
        null_mut()
    } else {
        unsafe { ffi::xmlSearchNs(doc, doc.cast(), cstr(b"xml").as_ptr()) }
    };
    if !legacy_xml && xml_namespace.is_null() {
        return None;
    }
    let mut namespaces = HashMap::new();
    let entities: HashMap<_, _> = declarations
        .iter()
        .chain(external_declarations.into_iter().flatten())
        .filter_map(|declaration| match declaration {
            DtdDeclaration::Entity {
                name,
                value:
                    DtdEntityValue::Internal {
                        replacement: value, ..
                    },
            } => Some((name.as_str(), value.as_str())),
            _ => None,
        })
        .collect();
    let mut entity_explicit_attributes = ExplicitAttributes::new();
    let mut entity_namespace_overrides: HashMap<_, EntityNamespaceOverrides<'_>> = HashMap::new();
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
                let entity_namespaces = entity_namespace_overrides.remove(&id);
                let element_warning = entity_namespaces
                    .as_ref()
                    .and_then(|overrides| overrides.element);
                if let Some(warning) = element_warning {
                    warnings.as_deref_mut()?.push(warning);
                }
                let uri = uri.as_deref().filter(|_| element_warning.is_none());
                let explicit = match attribute_defaults {
                    Some((names, _)) => Some(
                        names
                            .get(&id)
                            .or_else(|| entity_explicit_attributes.get(&id))?,
                    ),
                    None => None,
                };
                let is_explicit = |attribute: &xmloxide::Attribute| {
                    explicit.is_none_or(|names| {
                        names
                            .contains(&(attribute.prefix.as_deref().unwrap_or(""), &attribute.name))
                    })
                };
                // PHP puts namespaces before ordinary attributes, with
                // explicit declarations first in each group.
                let order: &[(bool, bool)] = match attribute_defaults {
                    Some((_, true)) => {
                        &[(true, true), (true, false), (false, true), (false, false)]
                    }
                    Some((_, false)) => &[(true, true), (true, false), (false, true)],
                    None => &[(false, true)],
                };
                let attributes = order.iter().flat_map(|&(namespace, explicit_group)| {
                    attributes.iter().filter(move |attribute| {
                        explicit.is_none()
                            || (is_explicit(attribute) == explicit_group
                                && is_namespace_attribute_parts(
                                    attribute.prefix.as_deref(),
                                    &attribute.name,
                                ) == namespace)
                    })
                });
                let attributes = attributes.map(|attribute| {
                    let uri = attribute.namespace.as_deref().filter(|_| {
                        !entity_namespaces.as_ref().is_some_and(|overrides| {
                            attribute
                                .prefix
                                .as_deref()
                                .is_some_and(|prefix| overrides.attributes.contains(&prefix))
                        })
                    });
                    (attribute, !is_explicit(attribute), uri)
                });
                if legacy_xml {
                    let node = materialize_legacy_element(
                        doc,
                        *parent,
                        name,
                        prefix.as_deref(),
                        uri,
                        attributes,
                        &entities,
                    )?;
                    stack.push((node, parsed.children(id)));
                    continue;
                }
                let ns = match html_default_namespace {
                    Some(true) => Some(uri.unwrap_or(XHTML)),
                    Some(false) => None,
                    None => uri,
                };
                let ns = ns.map_or(null_mut(), |uri| {
                    namespace(xml_namespace, &mut namespaces, uri, prefix.as_deref())
                });
                let node = unsafe {
                    ffi::xmlNewDocNode(doc, ns, cstr(name.as_bytes()).as_ptr(), std::ptr::null())
                };
                let node = append(*parent, node)?;
                for (attribute, defaulted, attribute_uri) in attributes {
                    let uri = if html_default_namespace.is_none()
                        && (attribute.prefix.as_deref() == Some("xmlns")
                            || (attribute.prefix.is_none() && attribute.name == "xmlns"))
                    {
                        Some("http://www.w3.org/2000/xmlns/")
                    } else {
                        attribute_uri
                    };
                    let ns = uri.map_or(null_mut(), |uri| {
                        namespace(
                            xml_namespace,
                            &mut namespaces,
                            uri,
                            attribute.prefix.as_deref(),
                        )
                    });
                    materialize_attribute(doc, node, ns, attribute, defaulted, &entities)?;
                }
                node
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
            NodeKind::EntityRef {
                name,
                value: Some(value),
            } => {
                if value.contains('<') {
                    let name = cstr(name.as_bytes());
                    let declaration = unsafe { ffi::php_dom_shim_text_entity(doc, name.as_ptr()) };
                    if declaration.is_null() {
                        return None;
                    }
                    append(*parent, unsafe { ffi::xmlNewReference(doc, name.as_ptr()) })?;
                    // References point to the declaration, which owns the
                    // replacement tree parsed at its first occurrence.
                    if super::node_children(declaration).is_null() {
                        collect_entity_element_metadata(
                            parsed,
                            id,
                            value,
                            attribute_defaults
                                .is_some()
                                .then_some(&mut entity_explicit_attributes),
                            &mut entity_namespace_overrides,
                        )?;
                        stack.push((declaration, parsed.children(id)));
                    }
                } else {
                    append(
                        *parent,
                        materialize_entity_reference(doc, name, &entities, &mut Vec::new())?,
                    )?;
                }
                continue;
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
                materialize_dtd_declarations(doc, dtd, declarations)?;
                if let Some(declarations) = external_declarations {
                    let dtd = unsafe {
                        ffi::xmlNewDtd(
                            doc,
                            name.as_ptr(),
                            public.as_ref().map_or(std::ptr::null(), |id| id.as_ptr()),
                            system.as_ref().map_or(std::ptr::null(), |id| id.as_ptr()),
                        )
                    };
                    if dtd.is_null() {
                        return None;
                    }
                    materialize_dtd_declarations(doc, dtd, declarations)?;
                }
                continue;
            }
            _ => return None,
        };
        stack.push((node, parsed.children(id)));
    }
    Some(())
}

fn materialize_legacy_element<'a>(
    doc: ffi::xmlDocPtr,
    parent: ffi::xmlNodePtr,
    name: &str,
    prefix: Option<&str>,
    uri: Option<&str>,
    attributes: impl Iterator<Item = (&'a xmloxide::Attribute, bool, Option<&'a str>)> + Clone,
    entities: &HashMap<&str, &str>,
) -> Option<ffi::xmlNodePtr> {
    let node = append(parent, unsafe {
        ffi::xmlNewDocNode(doc, null_mut(), cstr(name.as_bytes()).as_ptr(), null_mut())
    })?;
    for (attr, _, _) in attributes.clone() {
        let declared_prefix = match attr.prefix.as_deref() {
            Some("xmlns") => Some(cstr(attr.name.as_bytes())),
            None if attr.name == "xmlns" => None,
            _ => continue,
        };
        let href = cstr(attr.value.as_bytes());
        let prefix = declared_prefix
            .as_ref()
            .map_or(std::ptr::null(), |prefix| prefix.as_ptr());
        if unsafe { ffi::xmlNewNs(node, href.as_ptr(), prefix) }.is_null() {
            return None;
        }
    }
    let resolve = |prefix: Option<&str>, uri: Option<&str>| {
        let Some(uri) = uri.filter(|uri| !uri.is_empty()) else {
            return Some(null_mut());
        };
        let prefix = prefix.map(|prefix| cstr(prefix.as_bytes()));
        let prefix = prefix
            .as_ref()
            .map_or(std::ptr::null(), |prefix| prefix.as_ptr());
        let ns = unsafe { ffi::xmlSearchNs(doc, node, prefix) };
        (super::ns_href(ns).as_deref() == Some(uri.as_bytes())).then_some(ns)
    };
    let ns = resolve(prefix, uri)?;
    unsafe { ffi::php_dom_shim_node_set_ns(node, ns) };
    for (attr, defaulted, uri) in attributes {
        if attr.prefix.as_deref() == Some("xmlns")
            || (attr.prefix.is_none() && attr.name == "xmlns")
        {
            continue;
        }
        let ns = resolve(attr.prefix.as_deref(), uri)?;
        materialize_attribute(doc, node, ns, attr, defaulted, entities)?;
    }
    Some(node)
}

fn materialize_attribute(
    doc: ffi::xmlDocPtr,
    node: ffi::xmlNodePtr,
    ns: ffi::xmlNsPtr,
    attribute: &xmloxide::Attribute,
    defaulted: bool,
    entities: &HashMap<&str, &str>,
) -> Option<()> {
    use xmlparser::{Reference, Stream};

    let name = cstr(attribute.name.as_bytes());
    let mut default = std::ptr::null();
    let kind = if unsafe { ffi::php_dom_shim_doc_int_subset(doc) }.is_null() {
        0
    } else {
        let element = cstr(&super::qualified_name(node, false));
        let prefix = attribute
            .prefix
            .as_ref()
            .map(|prefix| cstr(prefix.as_bytes()));
        unsafe {
            ffi::php_dom_shim_dtd_attribute_type(
                doc,
                element.as_ptr(),
                name.as_ptr(),
                prefix
                    .as_ref()
                    .map_or(std::ptr::null(), |prefix| prefix.as_ptr()),
                &mut default,
            )
        }
    };
    let default = if defaulted
        && !is_namespace_attribute_parts(attribute.prefix.as_deref(), &attribute.name)
    {
        let bytes = super::xmlbytes(default)?;
        Some(String::from_utf8(bytes).ok()?)
    } else {
        None
    };
    let normalized = || {
        attribute
            .value
            .chars()
            .map(normalize_attribute_space)
            .collect::<String>()
    };
    let tokenized_reference = if kind > ffi::XML_ATTRIBUTE_CDATA && default.is_none() {
        attribute.raw_value.as_deref().map(|raw| {
            normalize_dtd_attribute(raw, false, |entity| {
                entities
                    .get(entity)
                    .is_some_and(|value| is_text_entity_replacement(value))
            })
        })
    } else {
        None
    };
    let tokenized_reference = match tokenized_reference {
        Some(value) => Some(value?),
        None => None,
    };
    let stored = default.as_deref().or(tokenized_reference.as_deref());
    let value = if let Some(stored) = stored {
        cstr(stored.as_bytes())
    } else if kind > ffi::XML_ATTRIBUTE_CDATA {
        cstr(collapse_attribute_space(&normalized()).as_bytes())
    } else if kind == ffi::XML_ATTRIBUTE_CDATA && attribute.raw_value.is_none() && !defaulted {
        cstr(normalized().as_bytes())
    } else {
        cstr(attribute.value.as_bytes())
    };
    let is_id = kind == ffi::XML_ATTRIBUTE_ID
        || (attribute.prefix.as_deref() == Some("xml") && attribute.name == "id");
    if is_id && !unsafe { ffi::xmlGetID(doc, value.as_ptr()) }.is_null() {
        // Use the diagnostic parser for duplicate IDs.
        return None;
    }
    let raw = match stored {
        Some(value) => Some(value).filter(|value| value.contains('&')),
        None => attribute
            .raw_value
            .as_deref()
            .filter(|_| !entities.is_empty()),
    };
    if let Some(mut raw) = raw {
        let mut attr: ffi::xmlAttrPtr = null_mut();
        if is_id && tokenized_reference.is_some() {
            // PHP indexes the normalized lexical value before expanding the
            // attribute's reference nodes.
            attr = unsafe { ffi::xmlNewNsProp(node, ns, name.as_ptr(), null_mut()) };
            if attr.is_null()
                || unsafe { ffi::xmlAddID(null_mut(), doc, value.as_ptr(), attr) }.is_null()
            {
                return None;
            }
        }
        let mut text = String::new();
        while let Some(amp) = raw.find('&') {
            extend_attribute_text(&mut text, &raw[..amp], stored.is_some());
            let mut stream = Stream::from(&raw[amp..]);
            match stream.consume_reference().ok()? {
                Reference::Char(ch) => text.push(ch),
                Reference::Entity(entity) => {
                    if attr.is_null() {
                        attr = unsafe { ffi::xmlNewNsProp(node, ns, name.as_ptr(), null_mut()) };
                        if attr.is_null() {
                            return None;
                        }
                    }
                    append_text(doc, attr.cast(), &mut text)?;
                    append(
                        attr.cast(),
                        materialize_entity_reference(doc, entity, entities, &mut Vec::new())?,
                    )?;
                }
            }
            raw = &raw[amp + stream.pos()..];
        }
        if !attr.is_null() {
            extend_attribute_text(&mut text, raw, stored.is_some());
            return append_text(doc, attr.cast(), &mut text);
        }
        if stored.is_some() {
            text.push_str(raw);
            let value = cstr(text.as_bytes());
            let attr = unsafe { ffi::xmlNewNsProp(node, ns, name.as_ptr(), value.as_ptr()) };
            return (!attr.is_null()).then_some(());
        }
    }
    let attr = unsafe { ffi::xmlNewNsProp(node, ns, name.as_ptr(), value.as_ptr()) };
    (!attr.is_null()).then_some(())
}

fn normalize_dtd_attribute(
    value: &str,
    cdata: bool,
    entity_is_plain_text: impl Fn(&str) -> bool,
) -> Option<String> {
    use xmlparser::{Reference, Stream};

    let normalized = value.replace("\r\n", "\n");
    let mut remaining = normalized.as_str();
    let mut output = String::with_capacity(remaining.len());
    while let Some(amp) = remaining.find('&') {
        output.extend(remaining[..amp].chars().map(normalize_attribute_space));
        let mut stream = Stream::from(&remaining[amp..]);
        match stream.consume_reference().ok()? {
            Reference::Char('&') => output.push_str("&#38;"),
            Reference::Char(ch) => {
                // xmlparser substitutes U+FFFD for invalid Unicode scalars.
                if ch == '\u{fffd}' {
                    return None;
                }
                output.push(ch);
            }
            Reference::Entity(entity) => {
                if !entity_is_plain_text(entity) {
                    return None;
                }
                output.push('&');
                output.push_str(entity);
                output.push(';');
            }
        }
        remaining = &remaining[amp + stream.pos()..];
    }
    output.extend(remaining.chars().map(normalize_attribute_space));
    Some(if cdata {
        output
    } else {
        collapse_attribute_space(&output)
    })
}

fn materialize_entity_reference<'a>(
    doc: ffi::xmlDocPtr,
    name: &'a str,
    entities: &HashMap<&str, &'a str>,
    active: &mut Vec<&'a str>,
) -> Option<ffi::xmlNodePtr> {
    use xmlparser::{Reference, Stream};

    let value = *entities.get(name)?;
    if active.len() == 32 || active.contains(&name) || !is_text_entity_replacement(value) {
        return None;
    }
    let cname = cstr(name.as_bytes());
    let declaration = unsafe { ffi::php_dom_shim_text_entity(doc, cname.as_ptr()) };
    if declaration.is_null() {
        return None;
    }
    if !value.is_empty() && super::node_children(declaration).is_null() {
        active.push(name);
        let mut remaining = value;
        let mut text = String::new();
        while let Some(amp) = remaining.find('&') {
            text.push_str(&remaining[..amp]);
            let mut stream = Stream::from(&remaining[amp..]);
            match stream.consume_reference().ok()? {
                Reference::Char(ch) => text.push(ch),
                Reference::Entity(inner) => {
                    // Resolve before linking any reference to this declaration.
                    let reference = materialize_entity_reference(doc, inner, entities, active)?;
                    if append_text(doc, declaration, &mut text).is_none() {
                        unsafe { ffi::xmlFreeNode(reference) };
                        return None;
                    }
                    append(declaration, reference)?;
                }
            }
            remaining = &remaining[amp + stream.pos()..];
        }
        text.push_str(remaining);
        append_text(doc, declaration, &mut text)?;
        active.pop();
    }
    let reference = unsafe { ffi::xmlNewReference(doc, cname.as_ptr()) };
    (!reference.is_null()).then_some(reference)
}

fn extend_attribute_text(text: &mut String, value: &str, normalized: bool) {
    if normalized {
        text.push_str(value);
    } else {
        text.extend(value.chars().map(normalize_attribute_space));
    }
}

fn attribute_default_value(default: &AttributeDefault) -> Option<&str> {
    match default {
        AttributeDefault::Default(value) | AttributeDefault::Fixed(value) => Some(value),
        AttributeDefault::Implied | AttributeDefault::Required => None,
    }
}

fn is_namespace_attribute(name: &str) -> bool {
    name == "xmlns" || name.starts_with("xmlns:")
}

fn is_namespace_attribute_parts(prefix: Option<&str>, name: &str) -> bool {
    prefix == Some("xmlns") || (prefix.is_none() && name == "xmlns")
}

fn collapse_attribute_space(value: &str) -> String {
    value
        .split(' ')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn normalize_attribute_space(ch: char) -> char {
    match ch {
        '\t' | '\n' | '\r' => ' ',
        _ => ch,
    }
}

fn append_text(doc: ffi::xmlDocPtr, parent: ffi::xmlNodePtr, text: &mut String) -> Option<()> {
    if !text.is_empty() {
        append(parent, unsafe {
            ffi::xmlNewDocTextLen(doc, text.as_ptr(), text.len().try_into().ok()?)
        })?;
        text.clear();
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
