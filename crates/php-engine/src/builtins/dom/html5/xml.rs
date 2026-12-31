//! XML serialization of HTML trees with namespace scoping.

use super::super::*;
use indexmap::IndexMap;
use std::collections::BTreeMap;

pub(in crate::builtins::dom) fn escape(out: &mut Vec<u8>, bytes: &[u8], attr: bool) {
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

fn element_model(out: &mut Vec<u8>, declaration: ffi::xmlNodePtr) -> Option<()> {
    if let Some(model) =
        unsafe { xmlbytes(ffi::php_dom_shim_dtd_simple_element_model(declaration)) }
    {
        out.extend_from_slice(&model);
        return Some(());
    }

    let content = unsafe { ffi::php_dom_shim_dtd_element_content(declaration).as_ref() }?;
    out.push(b'(');
    element_particle(out, content, None, 0)?;
    out.push(b')');
    particle_occurrence(out, content.occurrence)
}

fn particle_occurrence(out: &mut Vec<u8>, occurrence: i32) -> Option<()> {
    match occurrence {
        ffi::XML_CONTENT_ONCE => {}
        ffi::XML_CONTENT_OPTIONAL => out.push(b'?'),
        ffi::XML_CONTENT_MULTIPLE => out.push(b'*'),
        ffi::XML_CONTENT_PLUS => out.push(b'+'),
        _ => return None,
    }
    Some(())
}

fn element_particle(
    out: &mut Vec<u8>,
    particle: &ffi::xmlElementContent,
    parent: Option<i32>,
    depth: usize,
) -> Option<()> {
    if depth > 128 {
        return None;
    }
    match particle.kind {
        ffi::XML_CONTENT_PCDATA => out.extend_from_slice(b"#PCDATA"),
        ffi::XML_CONTENT_ELEMENT => {
            if let Some(prefix) = xmlbytes(particle.prefix) {
                out.extend_from_slice(&prefix);
                out.push(b':');
            }
            out.extend_from_slice(&xmlbytes(particle.name)?);
        }
        ffi::XML_CONTENT_SEQUENCE | ffi::XML_CONTENT_CHOICE => {
            let grouped = parent.is_some_and(|kind| {
                kind != particle.kind || particle.occurrence != ffi::XML_CONTENT_ONCE
            });
            if grouped {
                out.push(b'(');
            }
            let left = unsafe { particle.left.as_ref() }?;
            let right = unsafe { particle.right.as_ref() }?;
            element_particle(out, left, Some(particle.kind), depth + 1)?;
            out.extend_from_slice(if particle.kind == ffi::XML_CONTENT_SEQUENCE {
                b" , "
            } else {
                b" | "
            });
            element_particle(out, right, Some(particle.kind), depth + 1)?;
            if grouped {
                out.push(b')');
            }
        }
        _ => return None,
    }
    if parent.is_some() {
        particle_occurrence(out, particle.occurrence)?;
    }
    Some(())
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

fn entity_declaration(out: &mut Vec<u8>, node: ffi::xmlNodePtr) -> Option<()> {
    let entity = node.cast::<ffi::xmlEntity>();
    out.extend_from_slice(b"<!ENTITY ");
    out.extend_from_slice(&node_name_bytes(node));
    match unsafe { ffi::php_dom_shim_entity_etype(entity) } {
        ffi::XML_INTERNAL_GENERAL_ENTITY => {
            out.push(b' ');
            literal(
                out,
                &xmlbytes(unsafe { ffi::php_dom_shim_entity_orig(entity) })?,
            )?;
        }
        ffi::XML_EXTERNAL_GENERAL_UNPARSED_ENTITY => {
            let public = unsafe { xmlbytes(ffi::php_dom_shim_entity_external_id(entity)) };
            if let Some(public) = public {
                out.extend_from_slice(b" PUBLIC ");
                literal(out, &public)?;
                out.push(b' ');
            } else {
                out.extend_from_slice(b" SYSTEM ");
            }
            literal(
                out,
                &xmlbytes(unsafe { ffi::php_dom_shim_entity_system_id(entity) })?,
            )?;
            out.extend_from_slice(b" NDATA ");
            out.extend_from_slice(&xmlbytes(unsafe {
                ffi::php_dom_shim_entity_content(entity)
            })?);
        }
        _ => return None,
    }
    out.extend_from_slice(b">\n");
    Some(())
}

fn notation_table(out: &mut Vec<u8>, table: *mut std::ffi::c_void) -> Option<()> {
    if table.is_null() {
        return Some(());
    }
    // Use the DTD map's existing hash order, as PHP's serializer does.
    unsafe extern "C" fn collect(
        payload: *mut std::ffi::c_void,
        data: *mut std::ffi::c_void,
        _name: *const u8,
    ) {
        unsafe { &mut *data.cast::<Vec<*mut std::ffi::c_void>>() }.push(payload);
    }

    let count = unsafe { ffi::xmlHashSize(table.cast()) }.max(0) as usize;
    let mut entries = Vec::<*mut std::ffi::c_void>::with_capacity(count);
    unsafe {
        ffi::xmlHashScan(
            table.cast(),
            collect,
            std::ptr::from_mut(&mut entries).cast(),
        )
    };
    for entry in entries {
        out.extend_from_slice(b"<!NOTATION ");
        out.extend_from_slice(&xmlbytes(unsafe {
            ffi::php_dom_shim_notation_name(entry)
        })?);
        let public = unsafe { xmlbytes(ffi::php_dom_shim_notation_public_id(entry)) };
        let system = unsafe { xmlbytes(ffi::php_dom_shim_notation_system_id(entry)) };
        if let Some(public) = public {
            out.extend_from_slice(b" PUBLIC ");
            literal(out, &public)?;
            if let Some(system) = system {
                out.push(b' ');
                literal(out, &system)?;
            }
        } else {
            out.extend_from_slice(b" SYSTEM ");
            literal(out, &system?)?;
        }
        out.extend_from_slice(b" >\n");
    }
    Some(())
}

fn within_entity_replacement(mut node: ffi::xmlNodePtr) -> bool {
    while !node.is_null() {
        if node_type(node) == XML_ENTITY_DECL {
            return true;
        }
        node = node_parent(node);
    }
    false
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
    record_binding(bindings, prefix, uri);
}

fn record_binding(bindings: &mut Bindings, prefix: &[u8], uri: &[u8]) {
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
    let encoding = unsafe { xmlbytes(ffi::php_dom_shim_doc_encoding(doc)) };
    let label = encoding.as_deref().unwrap_or(b"UTF-8");
    let generic_utf16 = label.eq_ignore_ascii_case(b"UTF-16");
    let output_encoding = if label.eq_ignore_ascii_case(b"UTF-8") {
        encoding_rs::UTF_8
    } else if generic_utf16 || label.eq_ignore_ascii_case(b"UTF-16LE") {
        encoding_rs::UTF_16LE
    } else if label.eq_ignore_ascii_case(b"UTF-16BE") {
        encoding_rs::UTF_16BE
    } else {
        match label {
            b"windows-1250" | b"windows-1251" | b"windows-1252" | b"windows-1253"
            | b"windows-1254" | b"windows-1255" | b"windows-1256" | b"windows-1257"
            | b"windows-1258" | b"ISO-8859-2" | b"ISO-8859-3" | b"ISO-8859-4" | b"ISO-8859-5"
            | b"ISO-8859-6" | b"ISO-8859-7" | b"ISO-8859-8" | b"ISO-8859-10" | b"ISO-8859-13"
            | b"ISO-8859-14" | b"ISO-8859-15" | b"KOI8-R" | b"KOI8-U" | b"IBM866" => {
                encoding_rs::Encoding::for_label(label)?
            }
            _ => return None,
        }
    };
    let root = selected.unwrap_or(doc.cast());
    let document = matches!(node_type(root), XML_DOCUMENT_NODE | XML_HTML_DOCUMENT_NODE);
    let options = if selected.is_some() {
        options & !serialize::LIBXML_NOXMLDECL
    } else {
        options
    };
    let out = serialize(doc, root, options, format, encoding.as_deref())?;
    if output_encoding == encoding_rs::UTF_8 {
        return Some(out);
    }
    if output_encoding == encoding_rs::UTF_16LE || output_encoding == encoding_rs::UTF_16BE {
        let encoded = super::serialize::encode(out, output_encoding);
        if !generic_utf16 {
            return Some(encoded);
        }
        // PHP's output buffer and save context each emit a BOM. The save
        // context is flushed before the document body, or after a subtree.
        let mut bytes = Vec::with_capacity(encoded.len().saturating_add(4));
        bytes.extend_from_slice(b"\xff\xfe");
        if document || node_type(root) == XML_DTD_NODE {
            bytes.extend_from_slice(b"\xff\xfe");
        }
        bytes.extend_from_slice(&encoded);
        if !document && node_type(root) != XML_DTD_NODE {
            bytes.extend_from_slice(b"\xff\xfe");
        }
        return Some(bytes);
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

pub(in crate::builtins::dom) fn fragment(
    doc: ffi::xmlDocPtr,
    node: ffi::xmlNodePtr,
) -> Option<Vec<u8>> {
    serialize(doc, node, serialize::LIBXML_NOXMLDECL, false, None)
}

pub(super) fn xml_chars(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).is_ok_and(|text| {
        text.chars().all(|ch| {
            matches!(ch as u32, 9 | 10 | 13 | 0x20..=0xd7ff | 0xe000..=0xfffd | 0x10000..=0x10ffff)
        })
    })
}

pub(in crate::builtins::dom) fn fragment_is_well_formed(root: ffi::xmlNodePtr) -> bool {
    use crate::builtins::xml_names::ncname;
    use std::collections::BTreeSet;

    let mut pending = vec![(root, false)];
    while let Some((node, siblings)) = pending.pop() {
        if node.is_null() {
            continue;
        }
        if siblings {
            pending.push((node_next(node), true));
        }
        let valid = match node_type(node) {
            XML_ELEMENT_NODE => {
                if !ncname(&node_name_bytes(node)) || node_prefix(node).as_deref() == Some(b"xmlns")
                {
                    return false;
                }
                let mut names = BTreeSet::new();
                let mut attr = unsafe { ffi::php_dom_shim_node_properties(node) };
                while !attr.is_null() {
                    let name = node_name_bytes(attr);
                    let ns = node_ns_href(attr);
                    if !ncname(&name)
                        || (name == b"xmlns" && ns.is_none())
                        || !names.insert((ns.clone(), name))
                    {
                        return false;
                    }
                    if ns.as_deref() == Some(XMLNS) {
                        let value =
                            super::super::nodelist::attr_value(attr.cast()).unwrap_or_default();
                        if value == XMLNS || (value.is_empty() && node_prefix(attr).is_some()) {
                            return false;
                        }
                    }
                    attr = node_next(attr);
                }
                pending.push((node_children(node), true));
                true
            }
            XML_DOCUMENT_FRAG_NODE => {
                pending.push((node_children(node), true));
                true
            }
            XML_TEXT_NODE => xml_chars(&node::node_content_bytes(node)),
            XML_COMMENT_NODE => {
                let data = node::node_content_bytes(node);
                xml_chars(&data) && !data.ends_with(b"-") && !data.windows(2).any(|s| s == b"--")
            }
            XML_PI_NODE => {
                let name = node_name_bytes(node);
                let data = node::node_content_bytes(node);
                !name.contains(&b':')
                    && !name.eq_ignore_ascii_case(b"xml")
                    && xml_chars(&data)
                    && !data.windows(2).any(|s| s == b"?>")
            }
            _ => true,
        };
        if !valid {
            return false;
        }
    }
    true
}

fn serialize(
    doc: ffi::xmlDocPtr,
    root: ffi::xmlNodePtr,
    options: i64,
    format: bool,
    encoding: Option<&[u8]>,
) -> Option<Vec<u8>> {
    let document = matches!(node_type(root), XML_HTML_DOCUMENT_NODE | XML_DOCUMENT_NODE);
    let mut out = Vec::new();
    if document && options & serialize::LIBXML_NOXMLDECL == 0 {
        out.extend_from_slice(b"<?xml version=\"");
        out.extend_from_slice(&unsafe { xmlbytes(ffi::php_dom_shim_doc_version(doc)) }?);
        out.push(b'"');
        if let Some(encoding) = encoding {
            out.extend_from_slice(b" encoding=\"");
            out.extend_from_slice(encoding);
            out.push(b'"');
        }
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
                let inherited_bindings = bindings.clone();

                // Step 11: when the default namespace in scope is already the
                // element's namespace, its prefix is not used.
                let inherited_default = bindings.get(b"".as_slice()).cloned().unwrap_or_default();
                let original_prefix = node_prefix(node).unwrap_or_default();
                let mut prefix = original_prefix.clone();
                let namespace = node_ns_href(node).unwrap_or_default();
                let inherited_ns_matches = !namespace.is_empty() && inherited_default == namespace;
                if inherited_ns_matches {
                    prefix = if namespace == XML {
                        b"xml".to_vec()
                    } else {
                        Vec::new()
                    };
                }
                let html = namespace == b"http://www.w3.org/1999/xhtml";
                let local = node_name_bytes(node);
                // `saveXML()` serializes without the well-formed flag, so a
                // colon in the local name is emitted as-is; the innerHTML
                // path is checked by `fragment_is_well_formed` beforehand.
                if namespace.is_empty() && !prefix.is_empty() {
                    return None;
                }
                let first_attr = unsafe { ffi::php_dom_shim_node_properties(node) };
                let mut attr = first_attr;
                let mut default_declaration = None;
                let mut default_value = None;
                let mut explicit_element_binding = false;
                // `dom_recording_the_namespace_information`: the element's own
                // declarations constrain which prefixes it may use.
                let mut local_decls = BTreeMap::new();
                while !attr.is_null() {
                    if node_ns_href(attr).as_deref() == Some(XMLNS) {
                        let attr_prefix = node_prefix(attr);
                        let attr_name = node_name_bytes(attr);
                        let child = node_children(attr);
                        if attr_prefix.is_none() && attr_name == b"xmlns" {
                            if default_declaration.is_some()
                                || node_type(child) != XML_TEXT_NODE
                                || !node_next(child).is_null()
                            {
                                return None;
                            }
                            let uri = node::node_content_bytes(child);
                            default_declaration = Some(uri == namespace && uri != XML);
                            default_value = Some(uri);
                        } else if attr_prefix.as_deref() == Some(b"xmlns")
                            && node_type(child) == XML_TEXT_NODE
                            && node_next(child).is_null()
                        {
                            let uri = node::node_content_bytes(child);
                            local_decls.insert(attr_name.to_vec(), uri.clone());
                            if attr_name == prefix && uri == namespace {
                                explicit_element_binding = true;
                            }
                        }
                    }
                    attr = node_next(attr);
                }
                // Local declarations are available when choosing the element prefix.
                let mut ns = unsafe { ffi::php_dom_shim_node_ns_def(node) };
                let mut local_candidate = None;
                while !ns.is_null() {
                    let declared = ns_prefix(ns).unwrap_or_default();
                    if !declared.is_empty() && ns_href(ns).as_ref() == Some(&namespace) {
                        if declared == original_prefix {
                            local_candidate = Some(declared);
                            break;
                        }
                        local_candidate = Some(declared);
                    }
                    ns = unsafe { ffi::php_dom_shim_ns_next(ns) };
                }
                // A default declaration covers the element only when the
                // element itself has no prefix.
                let default_covers_element = prefix.is_empty() && default_declaration == Some(true);
                let mut declared_here = false;
                if !default_covers_element
                    && !explicit_element_binding
                    && bindings
                        .get(prefix.as_slice())
                        .map(Vec::as_slice)
                        .unwrap_or_default()
                        != namespace
                {
                    let candidate = bindings
                        .iter()
                        .rev()
                        .find_map(|(bound_prefix, bound)| {
                            (!bound_prefix.is_empty()
                                && *bound == namespace
                                && local_decls
                                    .get(bound_prefix)
                                    .is_none_or(|declared| *declared == namespace))
                            .then(|| bound_prefix.clone())
                        })
                        .or(local_candidate)
                        // a declaration on this element names the namespace
                        .or_else(|| {
                            local_decls
                                .iter()
                                .find(|(_, declared)| declared.as_slice() == namespace.as_slice())
                                .map(|(declared, _)| declared.clone())
                        });
                    match candidate {
                        Some(candidate) => {
                            if local_decls
                                .get(&candidate)
                                .is_some_and(|declared| *declared == namespace)
                            {
                                explicit_element_binding = true;
                            }
                            prefix = candidate;
                        }
                        // 12.5.1: a declaration on this element owns the prefix
                        None if !prefix.is_empty() && local_decls.contains_key(&prefix) => {
                            declared_here = true;
                            loop {
                                let generated = format!("ns{next_prefix}").into_bytes();
                                next_prefix += 1;
                                if !local_decls.contains_key(&generated) {
                                    prefix = generated;
                                    break;
                                }
                            }
                        }
                        // 12.5.2: the prefix gets declared on this element
                        None => declared_here = true,
                    }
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
                    let inherited = bindings.get(&declared_prefix);
                    let implicit_entity_default = declared_prefix.is_empty()
                        && uri.is_empty()
                        && inherited.is_none_or(Vec::is_empty)
                        && within_entity_replacement(node);
                    if implicit_entity_default
                        || (unsafe { ffi::php_dom_shim_ns_is_implicit(ns) } != 0
                            && inherited == Some(&uri))
                    {
                        ns = unsafe { ffi::php_dom_shim_ns_next(ns) };
                        continue;
                    }
                    if (default_declaration.is_some() && declared_prefix.is_empty())
                        || (prefix != original_prefix
                            && declared_prefix == original_prefix
                            && uri == namespace)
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
                    if declared_prefix.is_empty()
                        && uri.is_empty()
                        && bindings.get(&declared_prefix).is_none_or(Vec::is_empty)
                    {
                        out.extend_from_slice(b" xmlns=\"\"");
                    } else {
                        bind(&mut out, &mut bindings, &declared_prefix, &uri);
                    }
                    ns = unsafe { ffi::php_dom_shim_ns_next(ns) };
                }
                if default_covers_element || explicit_element_binding {
                    record_binding(&mut bindings, &prefix, &namespace);
                } else {
                    bind(&mut out, &mut bindings, &prefix, &namespace);
                }
                // Step 12.5.6: a prefixed element's default declaration is the
                // default namespace inherited by its children.
                if !prefix.is_empty()
                    && let Some(value) = &default_value
                {
                    record_binding(&mut bindings, b"", value);
                }
                // A prefix fetched from an in-scope binding is not a declaration
                // here, so attributes may still rebind it.
                local_bindings.extend(local_decls);
                if declared_here {
                    local_bindings.insert(prefix.clone(), namespace.clone());
                }
                let mut attr = first_attr;
                while !attr.is_null() {
                    if node_ns_href(attr).as_deref() == Some(XMLNS) {
                        let declared = node_name_bytes(attr);
                        if declared == b"xmlns" && node_prefix(attr).is_none() {
                            attr = node_next(attr);
                            continue;
                        }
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
                        record_binding(&mut bindings, &declared, &uri);
                        local_bindings.insert(declared, uri);
                    }
                    attr = node_next(attr);
                }
                let ignore_ns_decl = (inherited_ns_matches && default_value.is_some())
                    || (prefix.is_empty()
                        && default_value
                            .as_deref()
                            .is_some_and(|value| value != namespace.as_slice()));
                attr = first_attr;
                while !attr.is_null() {
                    if node_ns_href(attr).as_deref() == Some(XMLNS) {
                        let prefix = node_prefix(attr).unwrap_or_default();
                        let name = node_name_bytes(attr);
                        let emit = if prefix.is_empty() {
                            let uri = node::node_content_bytes(node_children(attr));
                            default_value.is_some()
                                && uri.as_slice() != XML
                                && !(ignore_ns_decl && uri.as_slice() != namespace.as_slice())
                        } else {
                            let uri = node::node_content_bytes(node_children(attr));
                            uri != XML && inherited_bindings.get(&name) != Some(&uri)
                        };
                        if emit {
                            out.push(b' ');
                            attribute(&mut out, attr, &name, &prefix);
                        }
                        attr = node_next(attr);
                        continue;
                    }
                    let name = node_name_bytes(attr);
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
                // Step 18: a template's children come from its detached
                // content fragment.
                let child = if super::super::is_html_template(node) {
                    super::super::templated_children(node)
                } else {
                    node_children(node)
                };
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
                // `dom_xml_should_format_element` looks at `element->children`,
                // not a template's detached content.
                let formatted = depth.filter(|_| can_indent(node_children(node)));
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
            XML_DTD_NODE => {
                let dtd = node.cast::<ffi::xmlDtd>();
                let mut declaration = node_children(node);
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
                // libxml's DTD dump omits subsets containing only comments
                // and PIs. The legacy internalSubset getter still sees them.
                if unsafe { ffi::php_dom_shim_dtd_has_declaration_tables(dtd) } != 0 {
                    out.extend_from_slice(b" [\n");
                    notation_table(&mut out, unsafe { ffi::php_dom_shim_dtd_notations(dtd) })?;
                    while !declaration.is_null() {
                        match node_type(declaration) {
                            XML_COMMENT_NODE => {
                                out.extend_from_slice(b"<!--");
                                out.extend_from_slice(&node::node_content_bytes(declaration));
                                out.extend_from_slice(b"-->");
                            }
                            XML_PI_NODE => {
                                out.extend_from_slice(b"<?");
                                out.extend_from_slice(&node_name_bytes(declaration));
                                let content = unsafe {
                                    xmlbytes(ffi::php_dom_shim_node_content(declaration))
                                };
                                if let Some(content) = content {
                                    out.push(b' ');
                                    out.extend_from_slice(&content);
                                }
                                out.extend_from_slice(b"?>");
                            }
                            XML_ENTITY_DECL => entity_declaration(&mut out, declaration)?,
                            XML_ATTRIBUTE_DECL => {
                                let mut element = std::ptr::null();
                                let mut prefix = std::ptr::null();
                                let mut default_kind = 0;
                                let mut default = std::ptr::null();
                                let kind = unsafe {
                                    ffi::php_dom_shim_dtd_attribute(
                                        declaration,
                                        &mut element,
                                        &mut prefix,
                                        &mut default_kind,
                                        &mut default,
                                    )
                                };
                                let keyword: &[u8] = match kind {
                                    ffi::XML_ATTRIBUTE_CDATA => b" CDATA",
                                    ffi::XML_ATTRIBUTE_ID => b" ID",
                                    ffi::XML_ATTRIBUTE_IDREF => b" IDREF",
                                    ffi::XML_ATTRIBUTE_IDREFS => b" IDREFS",
                                    ffi::XML_ATTRIBUTE_ENTITY => b" ENTITY",
                                    ffi::XML_ATTRIBUTE_ENTITIES => b" ENTITIES",
                                    ffi::XML_ATTRIBUTE_NMTOKEN => b" NMTOKEN",
                                    ffi::XML_ATTRIBUTE_NMTOKENS => b" NMTOKENS",
                                    ffi::XML_ATTRIBUTE_ENUMERATION => b" (",
                                    ffi::XML_ATTRIBUTE_NOTATION => b" NOTATION (",
                                    _ => return None,
                                };
                                out.extend_from_slice(b"<!ATTLIST ");
                                out.extend_from_slice(&xmlbytes(element)?);
                                out.push(b' ');
                                if let Some(prefix) = xmlbytes(prefix) {
                                    out.extend_from_slice(&prefix);
                                    out.push(b':');
                                }
                                out.extend_from_slice(&node_name_bytes(declaration));
                                out.extend_from_slice(keyword);
                                if matches!(
                                    kind,
                                    ffi::XML_ATTRIBUTE_ENUMERATION | ffi::XML_ATTRIBUTE_NOTATION
                                ) {
                                    let mut entry = unsafe {
                                        ffi::php_dom_shim_dtd_attribute_values(declaration)
                                    };
                                    if entry.is_null() {
                                        return None;
                                    }
                                    loop {
                                        let mut name = std::ptr::null();
                                        entry = unsafe {
                                            ffi::php_dom_shim_dtd_enumeration_next(entry, &mut name)
                                        };
                                        out.extend_from_slice(&xmlbytes(name)?);
                                        if entry.is_null() {
                                            break;
                                        }
                                        out.extend_from_slice(b" | ");
                                    }
                                    out.push(b')');
                                }
                                let qualifier: &[u8] = match default_kind {
                                    ffi::XML_ATTRIBUTE_NONE => b"",
                                    ffi::XML_ATTRIBUTE_FIXED => b" #FIXED",
                                    ffi::XML_ATTRIBUTE_REQUIRED => b" #REQUIRED",
                                    ffi::XML_ATTRIBUTE_IMPLIED => b" #IMPLIED",
                                    _ => return None,
                                };
                                out.extend_from_slice(qualifier);
                                if let Some(default) = xmlbytes(default) {
                                    out.push(b' ');
                                    // libxml 2.15 writes DTD defaults using the same
                                    // character references as XML attributes.
                                    if crate::builtins::xml::libxml_version() >= 21500 {
                                        out.push(b'"');
                                        escape(&mut out, &default, true);
                                        out.push(b'"');
                                    } else if default.contains(&b'"') && default.contains(&b'\'') {
                                        out.push(b'"');
                                        for byte in default {
                                            if byte == b'"' {
                                                out.extend_from_slice(b"&quot;");
                                            } else {
                                                out.push(byte);
                                            }
                                        }
                                        out.push(b'"');
                                    } else {
                                        literal(&mut out, &default)?;
                                    }
                                }
                                out.extend_from_slice(b">\n");
                            }
                            XML_ELEMENT_DECL => {
                                out.extend_from_slice(b"<!ELEMENT ");
                                if let Some(prefix) = unsafe {
                                    xmlbytes(ffi::php_dom_shim_dtd_element_prefix(declaration))
                                } {
                                    out.extend_from_slice(&prefix);
                                    out.push(b':');
                                }
                                out.extend_from_slice(&node_name_bytes(declaration));
                                out.push(b' ');
                                element_model(&mut out, declaration)?;
                                out.extend_from_slice(b">\n");
                            }
                            _ => return None,
                        }
                        declaration = node_next(declaration);
                    }
                    out.push(b']');
                }
                out.extend_from_slice(b">\n");
            }
            _ => return None,
        }
    }
    Some(out)
}
