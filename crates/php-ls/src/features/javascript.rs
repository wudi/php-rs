//! Completion for static JavaScript regions of PHP templates.

use lsp_types::{CompletionItem, CompletionItemKind, CompletionTextEdit, Range, TextEdit};
use php_lexer::TokenKind;

use crate::{analysis::FileAnalysis, document::Document};

pub(super) fn complete(
    document: &Document,
    analysis: &FileAnalysis,
    start: usize,
    offset: usize,
) -> Vec<CompletionItem> {
    let Some(region) = analysis.tokens.iter().find(|token| {
        token.kind == TokenKind::InlineHtml && token.start <= start && offset <= token.end
    }) else {
        return Vec::new();
    };
    let text = &document.text;
    let source = &text[start..offset];
    match context(source.as_bytes()) {
        Context::Code => {}
        Context::String {
            start: quote,
            delimiter,
        } => {
            return dom_items(
                document,
                analysis,
                start..offset,
                region.end,
                quote,
                delimiter,
            );
        }
        Context::Comment => return Vec::new(),
    }
    let is_identifier = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$');
    let length = source
        .bytes()
        .rev()
        .take_while(|byte| is_identifier(*byte))
        .count();
    let prefix = &source[source.len() - length..];
    let before = source[..source.len() - length].trim_end();
    let receiver = before.strip_suffix('.').map(|left| {
        left.rsplit(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$')))
            .next()
            .unwrap_or_default()
    });
    let end = offset
        + text.as_bytes()[offset..region.end]
            .iter()
            .take_while(|byte| is_identifier(**byte))
            .count();
    let range = Range::new(document.position(offset - length), document.position(end));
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
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                        range,
                        new_text: name.to_owned(),
                    })),
                    ..CompletionItem::default()
                })
        })
        .collect()
}

fn dom_items(
    document: &Document,
    analysis: &FileAnalysis,
    script: std::ops::Range<usize>,
    region_end: usize,
    quote: usize,
    delimiter: u8,
) -> Vec<CompletionItem> {
    let offset = script.end;
    let source = &document.text[script];
    let Some(selector) = dom_call(source, quote, delimiter) else {
        return Vec::new();
    };
    let value = &source[quote + 1..];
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
    let range = Range::new(
        document.position(offset - prefix.len()),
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
            label: name.clone(),
            kind: Some(CompletionItemKind::REFERENCE),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                range,
                new_text: name,
            })),
            ..CompletionItem::default()
        })
        .collect()
}

fn dom_call(source: &str, quote: usize, delimiter: u8) -> Option<bool> {
    if delimiter == b'`' {
        return None;
    }
    let Some(call) = source[..quote]
        .trim_end()
        .strip_suffix('(')
        .map(str::trim_end)
    else {
        return None;
    };
    let Some((receiver, selector)) = [
        ("document.getElementById", false),
        ("document.querySelector", true),
        ("document.querySelectorAll", true),
    ]
    .into_iter()
    .find_map(|(method, selector)| call.strip_suffix(method).map(|prefix| (prefix, selector))) else {
        return None;
    };
    if receiver.trim_end().ends_with('.')
        || receiver.ends_with(|ch: char| ch.is_alphanumeric() || matches!(ch, '_' | '$'))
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
    let Some(region) = analysis.tokens.iter().find(|token| {
        token.kind == TokenKind::InlineHtml && token.start <= start && offset < token.end
    }) else {
        return Vec::new();
    };
    let source = &text[start..offset];
    let Context::String {
        start: quote,
        delimiter,
    } = context(source.as_bytes())
    else {
        return Vec::new();
    };
    let Some(selector) = dom_call(source, quote, delimiter) else {
        return Vec::new();
    };
    let value_start = start + quote + 1;
    let suffix = &text.as_bytes()[offset..region.end];
    let Some(end) = suffix.iter().position(|byte| *byte == delimiter) else {
        return Vec::new();
    };
    let value_end = offset + end;
    let value = &text[value_start..value_end];
    if value.contains(['\\', '\r', '\n', '<']) {
        return Vec::new();
    }
    let (marker, name) = if selector {
        if value.contains(['[', ']', '(', ')', '\'', '"']) {
            return Vec::new();
        }
        let identifier = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-');
        let left = text.as_bytes()[value_start..offset]
            .iter()
            .rev()
            .take_while(|byte| identifier(**byte))
            .count();
        let right = text.as_bytes()[offset..value_end]
            .iter()
            .take_while(|byte| identifier(**byte))
            .count();
        let name_start = offset - left;
        if name_start == value_start {
            return Vec::new();
        }
        let marker = text.as_bytes()[name_start - 1];
        if !matches!(marker, b'.' | b'#') {
            return Vec::new();
        }
        (marker, &text[name_start..offset + right])
    } else {
        (b'#', value)
    };
    if name.is_empty() {
        return Vec::new();
    }
    super::links::html_selector_spans(text, analysis, marker)
        .into_iter()
        .filter(|(candidate, _)| candidate == name)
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
