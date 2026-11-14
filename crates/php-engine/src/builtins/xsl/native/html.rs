//! HTML output for Xee's unqualified XSLT result trees.

use super::{Encoding, Output, ResultTree, encode_xml};
use std::fmt::Write;
use xot::{Node, Xot};

pub(super) fn serialize(
    result: &mut ResultTree,
    output: &Output,
    line_attribute: Option<&str>,
) -> Option<Vec<u8>> {
    let charset = output.encoding.as_ref().map_or("UTF-8", |(label, _)| label);
    set_meta_encoding(&mut result.tree, &result.roots, charset)?;
    let mut html = String::new();
    for &root in &result.roots {
        write_node(
            &result.tree,
            root,
            &mut html,
            output.html_indent.unwrap_or(true),
            line_attribute,
            false,
        )?;
    }
    if !html.is_empty() {
        html.push('\n');
    }
    Some(
        match output.encoding.as_ref().map(|(_, encoding)| encoding) {
            Some(Encoding::Latin1) => encode_xml(&html, 255),
            Some(Encoding::Ascii) => encode_xml(&html, 127),
            _ => html.into_bytes(),
        },
    )
}

fn set_meta_encoding(tree: &mut Xot, roots: &[Node], charset: &str) -> Option<()> {
    let is = |tree: &Xot, node, expected: &str| {
        element_name(tree, node).is_some_and(|name| name.eq_ignore_ascii_case(expected))
    };
    let first = roots.iter().copied().find(|&node| {
        ["html", "head", "meta"]
            .iter()
            .any(|name| is(tree, node, name))
    });
    let (head, nodes) = match first {
        Some(node) if is(tree, node, "html") => {
            let Some(candidate) = tree
                .children(node)
                .find(|&child| is(tree, child, "head") || is(tree, child, "meta"))
            else {
                return Some(());
            };
            if is(tree, candidate, "head") {
                (
                    Some(candidate),
                    tree.children(candidate).collect::<Vec<_>>(),
                )
            } else {
                (
                    Some(node),
                    std::iter::successors(Some(candidate), |&n| tree.next_sibling(n)).collect(),
                )
            }
        }
        Some(node) if is(tree, node, "head") => (Some(node), tree.children(node).collect()),
        Some(node) => (
            None,
            roots.iter().copied().skip_while(|&n| n != node).collect(),
        ),
        None => return Some(()),
    };
    let content = format!("text/html; charset={charset}");
    for node in nodes
        .into_iter()
        .filter(|&node| is(tree, node, "meta"))
        .collect::<Vec<_>>()
    {
        let attributes = tree.attributes(node);
        let mut found_content = None;
        let mut http_equiv = false;
        for (name, value) in attributes.iter() {
            let (local, namespace) = tree.name_ns_str(name);
            if namespace.is_empty()
                && local.eq_ignore_ascii_case("http-equiv")
                && value.eq_ignore_ascii_case("Content-Type")
            {
                http_equiv = true;
            }
            if namespace.is_empty() && local.eq_ignore_ascii_case("content") {
                found_content = Some((name, value));
            }
        }
        if let (true, Some((name, previous))) = (http_equiv, found_content) {
            if !previous
                .to_ascii_lowercase()
                .contains(&charset.to_ascii_lowercase())
            {
                // The reference writes the canonical lower-case attribute name.
                let canonical = tree.add_name("content");
                tree.set_attribute(node, canonical, content);
            }
            let _ = name;
            return Some(());
        }
    }
    if let Some(head) = head {
        let meta = tree.add_name("meta");
        let http_equiv = tree.add_name("http-equiv");
        let content_name = tree.add_name("content");
        let node = tree.new_element(meta);
        tree.set_attribute(node, http_equiv, "Content-Type");
        tree.set_attribute(node, content_name, content);
        tree.prepend(head, node).ok()?;
    }
    Some(())
}

fn element_name(tree: &Xot, node: Node) -> Option<&str> {
    let (name, namespace) = tree.name_ns_str(tree.element(node)?.name());
    namespace.is_empty().then_some(name)
}

fn write_node(
    tree: &Xot,
    node: Node,
    html: &mut String,
    indent: bool,
    line_attribute: Option<&str>,
    raw: bool,
) -> Option<()> {
    if let Some(text) = tree.text_str(node) {
        if raw {
            html.push_str(text);
        } else {
            escape(html, text, false);
        }
        return Some(());
    }
    let name = element_name(tree, node)?;
    let lower = name.to_ascii_lowercase();
    let block = indent && is_block(&lower);
    html.push('<');
    html.push_str(name);
    for (attribute, value) in tree.attributes(node).iter() {
        let (attribute, namespace) = tree.name_ns_str(attribute);
        if !namespace.is_empty() {
            return None;
        }
        if Some(attribute) == line_attribute {
            continue;
        }
        html.push(' ');
        html.push_str(attribute);
        let attribute_lower = attribute.to_ascii_lowercase();
        if matches!(
            attribute_lower.as_str(),
            "checked"
                | "compact"
                | "declare"
                | "defer"
                | "disabled"
                | "ismap"
                | "multiple"
                | "nohref"
                | "noresize"
                | "noshade"
                | "nowrap"
                | "readonly"
                | "selected"
        ) {
            continue;
        }
        write_attribute(
            html,
            value,
            matches!(attribute_lower.as_str(), "href" | "action" | "src")
                || attribute_lower == "name" && lower == "a",
        );
    }
    html.push('>');
    if !matches!(
        lower.as_str(),
        "area"
            | "base"
            | "basefont"
            | "br"
            | "col"
            | "frame"
            | "hr"
            | "img"
            | "input"
            | "isindex"
            | "link"
            | "meta"
            | "param"
    ) {
        if let Some(first) = tree.first_child(node) {
            let last = tree.last_child(node)?;
            let multiline = block && first != last && !name.starts_with('p');
            if multiline && tree.text_str(first).is_none() {
                html.push('\n');
            }
            let raw = matches!(lower.as_str(), "script" | "style");
            for child in tree.children(node) {
                write_node(tree, child, html, indent, line_attribute, raw)?;
            }
            if multiline && tree.text_str(last).is_none() {
                html.push('\n');
            }
            let _ = write!(html, "</{name}>");
        } else if lower != "li" {
            let _ = write!(html, "</{name}>");
        }
    }
    if block
        && tree
            .next_sibling(node)
            .is_some_and(|next| tree.text_str(next).is_none())
        && !tree
            .parent(node)
            .and_then(|parent| element_name(tree, parent))
            .is_some_and(|parent| parent.starts_with('p'))
    {
        html.push('\n');
    }
    Some(())
}

fn write_attribute(html: &mut String, value: &str, uri: bool) {
    let mut escaped = String::new();
    escape(&mut escaped, value, true);
    if uri {
        let escaped = escaped.trim_start_matches([' ', '\t', '\r', '\n']);
        html.push_str("=\"");
        for byte in escaped.bytes() {
            if byte.is_ascii_alphanumeric() || b"-_.!~*'()@/:=?;#%&,+<>".contains(&byte) {
                html.push(char::from(byte));
            } else {
                let _ = write!(html, "%{byte:02X}");
            }
        }
        html.push('"');
    } else if escaped.contains('"') && !escaped.contains('\'') {
        let _ = write!(html, "='{escaped}'");
    } else {
        let _ = write!(html, "=\"{}\"", escaped.replace('"', "&quot;"));
    }
}

fn escape(html: &mut String, value: &str, attribute: bool) {
    for (offset, ch) in value.char_indices() {
        match ch {
            '&' if !attribute || !value[offset + 1..].starts_with('{') => html.push_str("&amp;"),
            '<' => html.push_str("&lt;"),
            '>' => html.push_str("&gt;"),
            _ => html.push(ch),
        }
    }
}

// HTML 4 element classification used by the legacy HTML output method.
fn is_block(name: &str) -> bool {
    matches!(
        name,
        "address"
            | "area"
            | "base"
            | "blockquote"
            | "body"
            | "caption"
            | "center"
            | "col"
            | "colgroup"
            | "dd"
            | "dir"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "form"
            | "frame"
            | "frameset"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "hr"
            | "html"
            | "isindex"
            | "legend"
            | "li"
            | "link"
            | "menu"
            | "meta"
            | "noframes"
            | "noscript"
            | "ol"
            | "optgroup"
            | "option"
            | "p"
            | "param"
            | "pre"
            | "style"
            | "table"
            | "tbody"
            | "td"
            | "tfoot"
            | "th"
            | "thead"
            | "title"
            | "tr"
            | "ul"
    )
}
