//! Completion and DOM navigation in JavaScript regions of PHP templates.

use lsp_types::{CompletionItem, CompletionItemKind, CompletionTextEdit, Range, TextEdit};

use crate::{analysis::FileAnalysis, document::Document};

use super::links::{EmbeddedPrefix, embedded_prefix};

pub(super) fn complete(
    document: &Document,
    analysis: &FileAnalysis,
    start: usize,
    offset: usize,
) -> Vec<CompletionItem> {
    let text = &document.text;
    let Some(source) = embedded_prefix(text, analysis, start..offset) else {
        return Vec::new();
    };
    match context(source.text.as_bytes()) {
        Context::Code => {}
        Context::String {
            start: quote,
            delimiter,
        } => {
            return dom_items(document, analysis, &source, quote, delimiter);
        }
        Context::Comment => return Vec::new(),
    }
    let is_identifier = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$');
    let length = source
        .text
        .bytes()
        .rev()
        .take_while(|byte| is_identifier(*byte))
        .count();
    let (left, prefix) = source.text.split_at(source.text.len() - length);
    if left.ends_with('\0') {
        return Vec::new();
    }
    let before = left.trim_end();
    let receiver = before.strip_suffix('.').map(|left| {
        let name = left
            .rsplit(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$')))
            .next()
            .unwrap_or_default();
        if left[..left.len() - name.len()].ends_with('\0') {
            ""
        } else {
            name
        }
    });
    let end = offset
        + text.as_bytes()[offset..source.fragment.end]
            .iter()
            .take_while(|byte| is_identifier(**byte))
            .count();
    if end == source.fragment.end && end < text.len() {
        return Vec::new();
    }
    let fixed = source.fixed_len(prefix);
    let range = Range::new(
        document.position(offset - (length - fixed)),
        document.position(end),
    );
    let candidates: &[(&[&str], CompletionItemKind)] = match receiver {
        Some("document") => &[(DOCUMENT, CompletionItemKind::METHOD)],
        Some("console") => &[(CONSOLE, CompletionItemKind::METHOD)],
        Some("window") => &[(GLOBALS, CompletionItemKind::VARIABLE)],
        Some(_) => &[],
        None => &[
            (KEYWORDS, CompletionItemKind::KEYWORD),
            (GLOBALS, CompletionItemKind::VARIABLE),
        ],
    };
    candidates
        .iter()
        .flat_map(|(names, kind)| {
            names
                .iter()
                .copied()
                .filter(|name| name.starts_with(prefix))
                .map(move |name| CompletionItem {
                    label: name.to_owned(),
                    kind: Some(*kind),
                    filter_text: (fixed != 0).then(|| name[fixed..].to_owned()),
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                        range,
                        new_text: name[fixed..].to_owned(),
                    })),
                    ..CompletionItem::default()
                })
        })
        .collect()
}

fn dom_items(
    document: &Document,
    analysis: &FileAnalysis,
    source: &EmbeddedPrefix<'_>,
    quote: usize,
    delimiter: u8,
) -> Vec<CompletionItem> {
    let Some(selector) = dom_call(&source.text, quote, delimiter) else {
        return Vec::new();
    };
    let value = &source.text[quote + 1..];
    if value.contains('\0') {
        return Vec::new();
    }
    let identifier = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-');
    let (marker, prefix) = if selector {
        let length = value
            .bytes()
            .rev()
            .take_while(|byte| identifier(*byte))
            .count();
        let (before, prefix) = value.split_at(value.len() - length);
        let Some(marker @ (b'.' | b'#')) = before.as_bytes().last().copied() else {
            return Vec::new();
        };
        if before.contains(['[', ']', '\\']) {
            return Vec::new();
        }
        (marker, prefix)
    } else {
        (b'#', value)
    };
    let offset = source.offset;
    let region_end = source.fragment.end;
    let suffix = &document.text.as_bytes()[offset..region_end];
    let length = suffix
        .iter()
        .take_while(|byte| **byte != delimiter && !matches!(**byte, b'\\' | b'\r' | b'\n' | b'<'))
        .count();
    if length == suffix.len() && region_end != document.text.len()
        || suffix
            .get(length)
            .is_some_and(|byte| *byte != delimiter && *byte != b'<')
    {
        return Vec::new();
    }
    let fixed = source.fixed_len(prefix);
    let range = Range::new(
        document.position(offset - (prefix.len() - fixed)),
        document.position(
            offset
                + if selector {
                    suffix[..length]
                        .iter()
                        .take_while(|byte| identifier(**byte))
                        .count()
                } else {
                    length
                },
        ),
    );
    super::links::html_selectors(&document.text, analysis, marker)
        .into_iter()
        .filter(|name| name.starts_with(prefix))
        .map(|name| CompletionItem {
            label: name.to_owned(),
            kind: Some(CompletionItemKind::REFERENCE),
            filter_text: (fixed != 0).then(|| name[fixed..].to_owned()),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                range,
                new_text: name[fixed..].to_owned(),
            })),
            ..CompletionItem::default()
        })
        .collect()
}

fn dom_call(source: &str, quote: usize, delimiter: u8) -> Option<bool> {
    if delimiter == b'`' {
        return None;
    }
    let call = source[..quote]
        .trim_end()
        .strip_suffix('(')
        .map(str::trim_end)?;
    let (receiver, selector) = [
        ("document.getElementById", false),
        ("document.querySelector", true),
        ("document.querySelectorAll", true),
    ]
    .into_iter()
    .find_map(|(method, selector)| call.strip_suffix(method).map(|prefix| (prefix, selector)))?;
    if receiver.trim_end().ends_with('.')
        || receiver.ends_with(|ch: char| ch.is_alphanumeric() || matches!(ch, '_' | '$' | '\0'))
    {
        return None;
    }
    Some(selector)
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
    let Context::String {
        start: quote,
        delimiter,
    } = context(source.text.as_bytes())
    else {
        return Vec::new();
    };
    let Some(selector) = dom_call(&source.text, quote, delimiter) else {
        return Vec::new();
    };
    let Some((right, ending)) = source.selector_suffix(text, analysis, |byte| {
        byte == delimiter || matches!(byte, b'\\' | b'\r' | b'\n' | b'<')
    }) else {
        return Vec::new();
    };
    if ending != delimiter {
        return Vec::new();
    }
    let right = right.as_ref();
    let left = &source.text[quote + 1..];
    let invalid = |part: &str| part.contains(['\0', '\\', '\r', '\n', '<']);
    if invalid(left) || invalid(right) {
        return Vec::new();
    }
    let (marker, prefix, suffix) = if selector {
        let complex = |part: &str| part.contains(['[', ']', '(', ')', '\'', '"']);
        if complex(left) || complex(right) {
            return Vec::new();
        }
        let identifier = |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-');
        let len = left.chars().rev().take_while(|ch| identifier(*ch)).count();
        let (before, prefix) = left.split_at(left.len() - len);
        let Some(marker @ (b'.' | b'#')) = before.as_bytes().last().copied() else {
            return Vec::new();
        };
        let end = right.find(|ch| !identifier(ch)).unwrap_or(right.len());
        (marker, prefix, &right[..end])
    } else {
        (b'#', left, right)
    };
    if prefix.is_empty() && suffix.is_empty() {
        return Vec::new();
    }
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

enum Context {
    Code,
    String { start: usize, delimiter: u8 },
    Comment,
}

fn context(source: &[u8]) -> Context {
    let mut bytes = source.iter().copied().enumerate().peekable();
    let mut quote = None;
    while let Some((index, byte)) = bytes.next() {
        if let Some((_, delimiter)) = quote {
            if byte == b'\\' {
                bytes.next();
            } else if byte == delimiter {
                quote = None;
            }
            continue;
        }
        match byte {
            b'\'' | b'"' | b'`' => quote = Some((index, byte)),
            b'/' if bytes.next_if(|(_, next)| *next == b'/').is_some() => {
                if !bytes
                    .by_ref()
                    .any(|(_, byte)| matches!(byte, b'\n' | b'\r'))
                {
                    return Context::Comment;
                }
            }
            b'/' if bytes.next_if(|(_, next)| *next == b'*').is_some() => loop {
                match bytes.next() {
                    Some((_, b'*')) if bytes.next_if(|(_, next)| *next == b'/').is_some() => break,
                    Some(_) => {}
                    None => return Context::Comment,
                }
            },
            _ => {}
        }
    }
    match quote {
        Some((start, delimiter)) => Context::String { start, delimiter },
        None => Context::Code,
    }
}

const KEYWORDS: &[&str] = &[
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "export",
    "extends",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "let",
    "new",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "yield",
];

const GLOBALS: &[&str] = &[
    "AbortController",
    "Array",
    "Date",
    "Error",
    "Event",
    "JSON",
    "Map",
    "Math",
    "Number",
    "Object",
    "Promise",
    "RegExp",
    "Set",
    "String",
    "URL",
    "URLSearchParams",
    "clearInterval",
    "clearTimeout",
    "console",
    "document",
    "fetch",
    "globalThis",
    "history",
    "localStorage",
    "location",
    "navigator",
    "queueMicrotask",
    "requestAnimationFrame",
    "sessionStorage",
    "setInterval",
    "setTimeout",
    "structuredClone",
    "window",
];

const DOCUMENT: &[&str] = &[
    "addEventListener",
    "createDocumentFragment",
    "createElement",
    "createTextNode",
    "dispatchEvent",
    "getElementById",
    "getElementsByClassName",
    "getElementsByTagName",
    "querySelector",
    "querySelectorAll",
    "removeEventListener",
];

const CONSOLE: &[&str] = &[
    "assert", "debug", "dir", "error", "group", "groupEnd", "info", "log", "table", "time",
    "timeEnd", "trace", "warn",
];
