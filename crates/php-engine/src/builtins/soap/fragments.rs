use std::collections::HashSet;
use xmloxide::{
    Document, serial,
    tree::{Attribute, NodeId, NodeKind},
};

const XMLNS: &str = "http://www.w3.org/2000/xmlns/";
pub(super) const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";

fn declaration(attr: &Attribute) -> Option<&str> {
    if attr.prefix.as_deref() == Some("xmlns") {
        Some(&attr.name)
    } else if attr.prefix.is_none() && attr.name == "xmlns" {
        Some("")
    } else {
        None
    }
}

fn required_namespaces(
    doc: &Document,
    id: NodeId,
    declared: &mut HashSet<String>,
    inherited: &mut Vec<(String, String)>,
) {
    let NodeKind::Element {
        attributes,
        prefix,
        namespace,
        ..
    } = &doc.node(id).kind
    else {
        return;
    };
    let local: Vec<_> = attributes
        .iter()
        .filter_map(declaration)
        .filter(|prefix| declared.insert((*prefix).to_owned()))
        .collect();
    for (prefix, namespace) in
        std::iter::once((prefix.as_deref().unwrap_or(""), namespace.as_deref())).chain(
            attributes.iter().filter_map(|attr| {
                (declaration(attr).is_none())
                    .then_some((attr.prefix.as_deref()?, attr.namespace.as_deref()))
            }),
        )
    {
        if let Some(namespace) = namespace.filter(|uri| !uri.is_empty())
            && prefix != "xml"
            && !declared.contains(prefix)
            && !inherited.iter().any(|(existing, _)| existing == prefix)
        {
            inherited.push((prefix.to_owned(), namespace.to_owned()));
        }
    }
    for child in doc.children(id) {
        required_namespaces(doc, child, declared, inherited);
    }
    for prefix in local {
        declared.remove(prefix);
    }
}

fn copy_subtree(src: &Document, node: NodeId, dst: &mut Document, kind: NodeKind) -> NodeId {
    let id = dst.create_node(kind);
    let elements_only = src
        .children(node)
        .any(|child| matches!(src.node(child).kind, NodeKind::Element { .. }))
        && src.children(node).all(|child| match &src.node(child).kind {
            NodeKind::Text { content } => content.trim().is_empty(),
            NodeKind::CData { .. } | NodeKind::EntityRef { .. } => false,
            _ => true,
        });
    for child in src.children(node) {
        if elements_only
            && matches!(&src.node(child).kind, NodeKind::Text { content } if content.trim().is_empty())
        {
            continue;
        }
        let child = copy_subtree(src, child, dst, src.node(child).kind.clone());
        dst.append_child(id, child);
    }
    id
}

pub(super) fn fragment(src: &Document, node: NodeId) -> String {
    render(src, node, src.node(node).kind.clone())
}

/// php_encoding.c to_zval_any / xmlNodeDump: serialize the node without
/// synthesizing xmlns declarations from in-scope ancestors (bug30106).
pub(super) fn node_dump(src: &Document, node: NodeId) -> String {
    let mut doc = Document::new();
    doc.encoding = Some("UTF-8".to_owned());
    let root = copy_subtree(src, node, &mut doc, src.node(node).kind.clone());
    doc.append_child(doc.root(), root);
    let text = serial::serialize(&doc);
    text.split_once('\n')
        .map_or(text.as_str(), |(_, body)| body.trim_end_matches('\n'))
        .to_owned()
}

fn render(src: &Document, node: NodeId, mut kind: NodeKind) -> String {
    let mut inherited = Vec::new();
    required_namespaces(src, node, &mut HashSet::new(), &mut inherited);
    let mut doc = Document::new();
    doc.encoding = Some("UTF-8".to_owned());
    if let NodeKind::Element { attributes, .. } = &mut kind {
        let (mut declarations, rest): (Vec<_>, Vec<_>) = std::mem::take(attributes)
            .into_iter()
            .partition(|attr| declaration(attr).is_some());
        declarations.extend(inherited.into_iter().map(|(prefix, uri)| Attribute {
            name: if prefix.is_empty() {
                "xmlns".to_owned()
            } else {
                prefix.clone()
            },
            value: uri,
            prefix: (!prefix.is_empty()).then(|| "xmlns".to_owned()),
            namespace: Some(XMLNS.to_owned()),
            raw_value: None,
        }));
        declarations.extend(rest);
        *attributes = declarations;
    }
    let root = copy_subtree(src, node, &mut doc, kind);
    doc.append_child(doc.root(), root);
    let text = serial::serialize(&doc);
    text.split_once('\n')
        .map_or(text.as_str(), |(_, body)| body.trim_end_matches('\n'))
        .to_owned()
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct CallbackXml {
    pub kind: String,
    pub name: String,
    pub xsi_prefix: Option<String>,
    pub attributes: String,
    pub content: Option<String>,
}

impl CallbackXml {
    pub(super) fn parse(kind: &str, bytes: &[u8]) -> Self {
        let fallback = Self {
            kind: kind.to_owned(),
            name: "BOGUS".into(),
            xsi_prefix: None,
            attributes: String::new(),
            content: None,
        };
        let Ok(doc) = super::codec::parse_callback_xml(bytes) else {
            return fallback;
        };
        let Some(root) = doc.root_element() else {
            return fallback;
        };
        let mut root_kind = doc.node(root).kind.clone();
        let NodeKind::Element {
            name,
            prefix,
            attributes,
            ..
        } = &mut root_kind
        else {
            return fallback;
        };
        let name = prefix
            .as_ref()
            .map_or_else(|| name.clone(), |prefix| format!("{prefix}:{name}"));
        let xsi_prefix = attributes.iter().find_map(|attr| {
            (attr.value == XSI)
                .then(|| declaration(attr))
                .flatten()
                .filter(|prefix| !prefix.is_empty())
                .map(str::to_owned)
        });
        attributes.retain(|attr| !(attr.namespace.as_deref() == Some(XSI) && attr.name == "type"));
        let xml = render(&doc, root, root_kind);
        let mut quote = false;
        let Some(end) = xml.bytes().position(|byte| {
            if byte == b'"' {
                quote = !quote;
            }
            byte == b'>' && !quote
        }) else {
            return fallback;
        };
        let opening = &xml[1 + name.len()..end];
        let (attributes, content) = match opening.strip_suffix('/') {
            Some(attributes) => (attributes.to_owned(), None),
            None => {
                let Some(close) = xml.rfind("</") else {
                    return fallback;
                };
                (opening.to_owned(), Some(xml[end + 1..close].to_owned()))
            }
        };
        Self {
            kind: kind.to_owned(),
            name,
            xsi_prefix,
            attributes,
            content,
        }
    }
}
