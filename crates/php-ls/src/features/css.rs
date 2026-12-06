//! Declaration completion for embedded CSS in PHP templates.

use lsp_types::{CompletionItem, CompletionItemKind, CompletionTextEdit, Range, TextEdit};

use crate::{analysis::FileAnalysis, document::Document};

use super::links::{EmbeddedPrefix, embedded_prefix};

pub(super) fn complete(
    document: &Document,
    analysis: &FileAnalysis,
    start: usize,
    offset: usize,
    inline: bool,
) -> Vec<CompletionItem> {
    let text = &document.text;
    let Some(source) = embedded_prefix(text, analysis, start..offset) else {
        return Vec::new();
    };
    let Some((depth, tail)) = declaration_tail(&source.text, inline) else {
        return Vec::new();
    };
    if !inline && let Some(items) = selector_items(document, analysis, &source, tail, depth) {
        return items;
    }
    if depth == 0 {
        return Vec::new();
    }
    let Some((name, prefix)) = declaration(tail) else {
        return Vec::new();
    };
    let end = offset
        + text.as_bytes()[offset..source.fragment.end]
            .iter()
            .take_while(|byte| byte.is_ascii_alphanumeric() || **byte == b'-')
            .count();
    if end == source.fragment.end && end < text.len() {
        return Vec::new();
    }
    let fixed = source.fixed_len(prefix);
    let range = Range::new(
        document.position(offset - (prefix.len() - fixed)),
        document.position(end),
    );
    let (names, kind) = match name {
        Some(name) => (values(name), CompletionItemKind::VALUE),
        None => (PROPERTIES, CompletionItemKind::PROPERTY),
    };
    let prefix = prefix.to_ascii_lowercase();
    names
        .iter()
        .copied()
        .filter(|name| name.starts_with(&prefix))
        .map(|name| CompletionItem {
            label: name.to_owned(),
            kind: Some(kind),
            filter_text: (fixed != 0).then(|| name[fixed..].to_owned()),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                range,
                new_text: name[fixed..].to_owned(),
            })),
            ..CompletionItem::default()
        })
        .collect()
}

fn declaration_tail(text: &str, inline: bool) -> Option<(usize, &str)> {
    let mut depth = usize::from(inline);
    let mut parentheses = 0usize;
    let mut start = 0;
    let mut quote = None;
    let mut bytes = text.bytes().enumerate().peekable();
    while let Some((index, byte)) = bytes.next() {
        if let Some(delimiter) = quote {
            if byte == b'\\' {
                bytes.next();
            } else if byte == delimiter {
                quote = None;
            }
            continue;
        }
        match byte {
            b'/' if bytes.peek().is_some_and(|(_, byte)| *byte == b'*') => {
                bytes.next();
                loop {
                    let (_, next) = bytes.next()?;
                    if next == b'*' && bytes.peek().is_some_and(|(_, byte)| *byte == b'/') {
                        bytes.next();
                        break;
                    }
                }
            }
            b'\'' | b'"' => quote = Some(byte),
            b'(' => parentheses += 1,
            b')' => parentheses = parentheses.saturating_sub(1),
            b'{' if parentheses == 0 => {
                depth += 1;
                start = index + 1;
            }
            b'}' if parentheses == 0 => {
                depth = depth.saturating_sub(1);
                start = index + 1;
            }
            b';' if parentheses == 0 => start = index + 1,
            _ => {}
        }
    }
    if quote.is_some() || parentheses != 0 {
        return None;
    }
    // A declaration or selector crossing PHP can contain generated text.
    // A new written rule or declaration starts a fresh tail.
    let tail = &text[start..];
    (!tail.contains('\0')).then(|| (depth, tail.trim_start()))
}

fn declaration(tail: &str) -> Option<(Option<&str>, &str)> {
    let (name, prefix) = match tail.split_once(':') {
        Some((name, value)) => (Some(name.trim()), value.trim_start()),
        None => (None, tail),
    };
    prefix
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        .then_some((name, prefix))
}

fn selector_items(
    document: &Document,
    analysis: &FileAnalysis,
    source: &EmbeddedPrefix<'_>,
    tail: &str,
    depth: usize,
) -> Option<Vec<CompletionItem>> {
    let offset = source.offset;
    let region_end = source.fragment.end;
    let (marker, prefix) = selector_at(tail, depth)?;
    let end = offset + selector_len(&document.text[offset..region_end]);
    if end == region_end && end < document.text.len() {
        return Some(Vec::new());
    }
    let fixed = source.fixed_len(prefix);
    let range = Range::new(
        document.position(offset - (prefix.len() - fixed)),
        document.position(end),
    );
    Some(
        super::links::html_selectors(&document.text, analysis, marker)
            .into_iter()
            .filter(|name| name.starts_with(prefix))
            .map(|name| CompletionItem {
                label: format!("{}{name}", marker as char),
                kind: Some(CompletionItemKind::REFERENCE),
                filter_text: Some(name[fixed..].to_owned()),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                    range,
                    new_text: name[fixed..].to_owned(),
                })),
                ..CompletionItem::default()
            })
            .collect(),
    )
}

fn selector_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
}

fn selector_len(suffix: &str) -> usize {
    suffix
        .bytes()
        .take_while(|byte| selector_char(*byte))
        .count()
}

fn selector_at(tail: &str, depth: usize) -> Option<(u8, &str)> {
    let length = tail
        .bytes()
        .rev()
        .take_while(|byte| selector_char(*byte))
        .count();
    let prefix = &tail[tail.len() - length..];
    let before = &tail[..tail.len() - length];
    let marker = *before.as_bytes().last()?;
    if !matches!(marker, b'.' | b'#')
        || tail.starts_with('@')
        || before.contains('[')
        || depth > 0 && before.contains(':')
    {
        return None;
    }
    Some((marker, prefix))
}

pub(super) fn definition(
    document: &Document,
    analysis: &FileAnalysis,
    start: usize,
    offset: usize,
) -> Vec<Range> {
    let text = &document.text;
    let Some(source) = embedded_prefix(text, analysis, start..offset) else {
        return Vec::new();
    };
    let Some((depth, tail)) = declaration_tail(&source.text, false) else {
        return Vec::new();
    };
    let Some((marker, prefix)) = selector_at(tail, depth) else {
        return Vec::new();
    };
    // A selector definition requires a rule prelude. Do not interpret a
    // declaration's hex color as an ID or a decimal as a class.
    let Some((rest, b'{')) = source.selector_suffix(text, analysis, |byte| {
        matches!(byte, b'{' | b'}' | b';' | b'<')
    }) else {
        return Vec::new();
    };
    let suffix = &rest[..selector_len(&rest)];
    super::links::html_selector_spans(text, analysis, marker)
        .iter()
        .filter(|(candidate, _)| candidate.strip_prefix(prefix) == Some(suffix))
        .map(|(_, span)| {
            Range::new(
                document.position(span.start as usize),
                document.position(span.end as usize),
            )
        })
        .collect()
}

fn values(name: &str) -> &'static [&'static str] {
    match name.to_ascii_lowercase().as_str() {
        "display" => &[
            "block",
            "contents",
            "flex",
            "grid",
            "inline",
            "inline-block",
            "inline-flex",
            "inline-grid",
            "none",
            "table",
        ],
        "position" => &["absolute", "fixed", "relative", "static", "sticky"],
        "overflow" | "overflow-x" | "overflow-y" => {
            &["auto", "clip", "hidden", "scroll", "visible"]
        }
        "visibility" => &["collapse", "hidden", "visible"],
        "flex-direction" => &["column", "column-reverse", "row", "row-reverse"],
        "flex-wrap" => &["nowrap", "wrap", "wrap-reverse"],
        "box-sizing" => &["border-box", "content-box"],
        "text-align" => &["center", "end", "justify", "left", "right", "start"],
        _ => &[],
    }
}

const PROPERTIES: &[&str] = &[
    "align-content",
    "align-items",
    "align-self",
    "animation",
    "appearance",
    "aspect-ratio",
    "background",
    "background-color",
    "background-image",
    "border",
    "border-color",
    "border-radius",
    "box-shadow",
    "box-sizing",
    "color",
    "content",
    "cursor",
    "display",
    "filter",
    "flex",
    "flex-basis",
    "flex-direction",
    "flex-grow",
    "flex-shrink",
    "flex-wrap",
    "font",
    "font-family",
    "font-size",
    "font-weight",
    "gap",
    "grid",
    "grid-area",
    "grid-template-columns",
    "height",
    "inset",
    "justify-content",
    "left",
    "line-height",
    "margin",
    "max-height",
    "max-width",
    "min-height",
    "min-width",
    "object-fit",
    "opacity",
    "outline",
    "overflow",
    "overflow-x",
    "overflow-y",
    "padding",
    "position",
    "right",
    "text-align",
    "text-decoration",
    "top",
    "transform",
    "transition",
    "visibility",
    "white-space",
    "width",
    "z-index",
];
