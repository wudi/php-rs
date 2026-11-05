//! Document links for literal `include` / `require` targets.

use std::path::Path;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{DocumentLink, DocumentLinkParams, Range, request as r};
use php_ast::Span;
use php_lexer::TokenKind;
use php_parser::lit;

use crate::analysis::FileAnalysis;
use crate::features::{null, ok, params};
use crate::server::Server;
use crate::uri;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    if request.method != r::DocumentLinkRequest::METHOD {
        return None;
    }
    let Some(input): Option<DocumentLinkParams> = params(request) else {
        return Some(null(request));
    };
    let Some(path) = server.path_for(&input.text_document.uri) else {
        return Some(ok(request, Vec::<DocumentLink>::new()));
    };
    let Some(document) = server.documents.get(&path) else {
        return Some(ok(request, Vec::<DocumentLink>::new()));
    };
    let Some(analysis) = server.analyses.get(&path) else {
        return Some(ok(request, Vec::<DocumentLink>::new()));
    };
    let base = path.parent().unwrap_or(Path::new(""));
    let mut links = Vec::new();
    for (span, value, from_dir) in include_literals(&document.text, analysis) {
        if value.is_empty() || value.contains("://") {
            continue;
        }
        let candidate = Path::new(&value);
        let target = if from_dir {
            // `__DIR__ . '/x.php'`: the suffix is glued to the directory.
            base.join(value.trim_start_matches('/'))
        } else if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            base.join(candidate)
        };
        if !target.exists() {
            continue;
        }
        let Some(target) = uri::from_path(&target) else {
            continue;
        };
        links.push(DocumentLink {
            range: Range::new(
                document.position(span.start as usize),
                document.position(span.end as usize),
            ),
            target: Some(target),
            tooltip: Some(value),
            data: None,
        });
    }
    Some(ok(request, links))
}

/// The literal path and the span of its content (quotes excluded) for every
/// `include`-style statement with a plain string argument. The flag marks a
/// path glued to `__DIR__` by `.`, whose leading `/` is not a root.
fn include_literals(text: &str, analysis: &FileAnalysis) -> Vec<(Span, String, bool)> {
    let mut literals = Vec::new();
    for (index, token) in analysis.tokens.iter().enumerate() {
        if !matches!(
            token.kind,
            TokenKind::Include
                | TokenKind::IncludeOnce
                | TokenKind::Require
                | TokenKind::RequireOnce
        ) {
            continue;
        }
        let mut rest = analysis.tokens[index + 1..]
            .iter()
            .filter(|token| !token.is_trivia());
        let Some(first) = rest.next() else {
            continue;
        };
        let (literal, from_dir) = match first.kind {
            TokenKind::ConstantEncapsedString => (first, false),
            // `__DIR__ . '/x.php'` names the same directory as the file.
            TokenKind::Dir => {
                if rest.next().map(|token| token.kind) != Some(TokenKind::Char(b'.')) {
                    continue;
                }
                let Some(literal) = rest.next() else {
                    continue;
                };
                if literal.kind != TokenKind::ConstantEncapsedString {
                    continue;
                }
                (literal, true)
            }
            _ => continue,
        };
        let Some(raw) = text.get(literal.start..literal.end) else {
            continue;
        };
        let Some(decoded) = decode(raw) else {
            continue;
        };
        literals.push((
            Span {
                start: (literal.start + decoded.content_start) as u32,
                end: (literal.start + decoded.content_end) as u32,
            },
            decoded.value,
            from_dir,
        ));
    }
    literals
}

struct Literal {
    value: String,
    /// content bounds relative to the token text, quotes excluded
    content_start: usize,
    content_end: usize,
}

fn decode(raw: &str) -> Option<Literal> {
    let bytes = raw.as_bytes();
    let quote_offset = if bytes.len() >= 2
        && matches!(bytes[0], b'b' | b'B')
        && matches!(bytes[1], b'\'' | b'"')
    {
        1
    } else {
        0
    };
    let quote = *bytes.get(quote_offset)?;
    if quote != b'\'' && quote != b'"' {
        return None;
    }
    let content_start = quote_offset + 1;
    let content_end = bytes.len().checked_sub(1)?;
    if content_end < content_start || bytes[content_end] != quote {
        return None;
    }
    let inner = &bytes[content_start..content_end];
    // Interpolated strings are not `T_CONSTANT_ENCAPSED_STRING`, but an escaped
    // `$` is still an expression the link cannot resolve.
    if inner.contains(&b'$') {
        return None;
    }
    let value = if quote == b'"' {
        lit::unescape_double(inner, b'"')
    } else {
        lit::unescape_single(inner)
    };
    Some(Literal {
        value: String::from_utf8(value).ok()?,
        content_start,
        content_end,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;

    #[test]
    fn extracts_literal_include_targets() {
        let source = r#"<?php
include 'a.php';
require_once "dir/b.php";
include $dynamic;
require sprintf('%s.php', $name);
include 'https://example.com/x.php';
include_once 'skip$interpolation.php';
require __DIR__ . '/dir/c.php';
require __DIR__ . $suffix;
"#;
        let analysis = analyze(source.as_bytes(), true);
        let literals = include_literals(source, &analysis);
        let values: Vec<&str> = literals
            .iter()
            .map(|(_, value, _)| value.as_str())
            .collect();
        assert_eq!(
            values,
            [
                "a.php",
                "dir/b.php",
                "https://example.com/x.php",
                "/dir/c.php"
            ]
        );
        assert!(literals[3].2, "the __DIR__ path is relative to the file");
        let (span, _, _) = &literals[0];
        assert_eq!(&source[span.start as usize..span.end as usize], "a.php");
        assert_eq!(
            &source[literals[1].0.start as usize..literals[1].0.end as usize],
            "dir/b.php"
        );
    }

    #[test]
    fn decodes_quotes_and_binary_prefix() {
        assert_eq!(decode(r#"'a\'b.php'"#).unwrap().value, "a'b.php");
        assert_eq!(decode(r#""a\\b.php""#).unwrap().value, "a\\b.php");
        assert_eq!(decode(r#"B"a.php""#).unwrap().value, "a.php");
        assert_eq!(decode(r#"b'a.php'"#).unwrap().value, "a.php");
        assert!(decode("not-a-string").is_none());
        assert!(decode(r#""a$b.php""#).is_none());
    }

    #[test]
    fn content_span_excludes_quotes() {
        let source = "<?php include 'a.php';";
        let analysis = analyze(source.as_bytes(), true);
        let literals = include_literals(source, &analysis);
        let (span, _, _) = &literals[0];
        assert_eq!(&source[span.start as usize..span.end as usize], "a.php");
        assert_eq!(source.as_bytes()[span.start as usize - 1], b'\'');
    }
}
