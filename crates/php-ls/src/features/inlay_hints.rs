//! Inlay hints: argument names at call sites and inferred return types.
//!
//! Return types are shown where the type is absent from the source — at the
//! call site, after the argument list — because a written return type on a
//! declaration would make the hint redundant.

use std::path::Path;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{InlayHint, InlayHintKind, InlayHintLabel, InlayHintParams, Range, request as r};
use php_lexer::{Token, TokenKind};

use crate::analysis::builtins;
use crate::analysis::{CallSite, CallTarget, Decl, FileAnalysis, MemberKind};
use crate::document::Document;
use crate::features::util::{self, MemberTarget};
use crate::features::{null, ok, params};
use crate::server::Server;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    if request.method != r::InlayHintRequest::METHOD {
        return None;
    }
    let Some(input): Option<InlayHintParams> = params(request) else {
        return Some(null(request));
    };
    let Some(path) = server.path_for(&input.text_document.uri) else {
        return Some(ok(request, Vec::<InlayHint>::new()));
    };
    let hints = hints(server, &path, input.range);
    Some(ok(request, hints))
}

fn hints(server: &Server, path: &Path, range: Range) -> Vec<InlayHint> {
    let (Some(document), Some(analysis)) = (server.documents.get(path), server.analyses.get(path))
    else {
        return Vec::new();
    };
    let from = document.offset(range.start);
    let to = document.offset(range.end);
    let mut hints = Vec::new();
    for call in &analysis.calls {
        if (call.span.end as usize) < from || (call.span.start as usize) > to {
            continue;
        }
        let Some((open, close)) = matching_parens(&analysis.tokens, call.span.end as usize) else {
            continue;
        };
        let Some(signature) = resolve(server, analysis, call) else {
            continue;
        };
        if server.config.inlay_hints.parameter_names {
            parameter_hints(
                document,
                &analysis.tokens,
                call,
                open,
                close,
                &signature,
                &mut hints,
            );
        }
        if server.config.inlay_hints.return_types {
            if let Some(return_type) = &signature.return_type {
                if !matches!(return_type.as_str(), "void" | "never" | "mixed" | "null") {
                    hints.push(InlayHint {
                        position: document.position(analysis.tokens[close].end),
                        label: InlayHintLabel::String(format!(": {return_type}")),
                        kind: Some(InlayHintKind::TYPE),
                        text_edits: None,
                        tooltip: None,
                        padding_left: Some(true),
                        padding_right: None,
                        data: None,
                    });
                }
            }
        }
    }
    hints.sort_by_key(|hint| (hint.position.line, hint.position.character));
    hints
}

fn parameter_hints(
    document: &Document,
    tokens: &[Token],
    call: &CallSite,
    open: usize,
    close: usize,
    signature: &Signature,
    hints: &mut Vec<InlayHint>,
) {
    let text = &document.text;
    for (index, argument) in split_arguments(tokens, open, close).iter().enumerate() {
        if argument.spread {
            break;
        }
        if argument.named {
            continue;
        }
        let Some(parameter) = signature.params.get(index) else {
            break;
        };
        if parameter.variadic {
            break;
        }
        let written = text[argument.start..argument.end].trim();
        if written == format!("${}", parameter.name) {
            continue;
        }
        hints.push(InlayHint {
            position: document.position(argument.start),
            label: InlayHintLabel::String(format!("{}:", parameter.name)),
            kind: Some(InlayHintKind::PARAMETER),
            text_edits: None,
            tooltip: Some(lsp_types::InlayHintTooltip::String(format!(
                "{}() parameter",
                callee_name(call)
            ))),
            padding_left: None,
            padding_right: Some(true),
            data: None,
        });
    }
}

fn callee_name(call: &CallSite) -> &str {
    match &call.target {
        CallTarget::Function(name) => crate::analysis::resolve::name_text(name),
        CallTarget::Method { name, .. } => name,
        CallTarget::Constructor { class } => class,
    }
}

/// The token indices of the argument list of a call whose callee ends at
/// `after`.
fn matching_parens(tokens: &[Token], after: usize) -> Option<(usize, usize)> {
    let mut cursor = tokens.iter().position(|token| token.start >= after)?;
    while cursor < tokens.len() && tokens[cursor].is_trivia() {
        cursor += 1;
    }
    if tokens.get(cursor)?.kind != TokenKind::Char(b'(') {
        return None;
    }
    let open = cursor;
    let mut depth = 0i32;
    while cursor < tokens.len() {
        match tokens[cursor].kind {
            TokenKind::Char(b'(') => depth += 1,
            TokenKind::Char(b')') => {
                depth -= 1;
                if depth == 0 {
                    return Some((open, cursor));
                }
            }
            _ => {}
        }
        cursor += 1;
    }
    None
}

#[derive(Debug, PartialEq, Eq)]
struct Argument {
    start: usize,
    end: usize,
    /// `name: $value`
    named: bool,
    /// `...$values`
    spread: bool,
}

/// Splits the tokens strictly between the call's parentheses at top-level
/// commas. Trivia is excluded from the argument bounds.
fn split_arguments(tokens: &[Token], open: usize, close: usize) -> Vec<Argument> {
    let mut arguments = Vec::new();
    let mut depth = 0i32;
    let mut start = None;
    let mut end = 0;
    for index in open + 1..close {
        let token = &tokens[index];
        match token.kind {
            TokenKind::Char(b'(') | TokenKind::Char(b'[') | TokenKind::Char(b'{') => depth += 1,
            TokenKind::Char(b')') | TokenKind::Char(b']') | TokenKind::Char(b'}') => depth -= 1,
            TokenKind::Char(b',') if depth == 0 => {
                if let Some(first) = start.take() {
                    arguments.push(argument(tokens, first, end));
                }
                continue;
            }
            _ => {}
        }
        if token.is_trivia() {
            continue;
        }
        if start.is_none() {
            start = Some(index);
        }
        end = index;
    }
    if let Some(first) = start {
        arguments.push(argument(tokens, first, end));
    }
    arguments
}

fn argument(tokens: &[Token], start: usize, end: usize) -> Argument {
    let named = start < end
        && is_name(&tokens[start].kind)
        && tokens[start + 1..=end]
            .iter()
            .find(|token| !token.is_trivia())
            .is_some_and(|token| token.kind == TokenKind::Char(b':'));
    Argument {
        start: tokens[start].start,
        end: tokens[end].end,
        named,
        spread: tokens[start].kind == TokenKind::Ellipsis,
    }
}

fn is_name(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::String
            | TokenKind::NameQualified
            | TokenKind::NameFullyQualified
            | TokenKind::NameRelative
    )
}

#[derive(Debug, PartialEq, Eq)]
struct Parameter {
    name: String,
    variadic: bool,
}

#[derive(Debug)]
struct Signature {
    params: Vec<Parameter>,
    return_type: Option<String>,
}

impl Signature {
    fn from_decl(decl: &Decl) -> Self {
        Self {
            params: decl
                .params
                .iter()
                .map(|param| Parameter {
                    name: param.name.clone(),
                    variadic: param.variadic,
                })
                .collect(),
            return_type: decl.return_type.clone(),
        }
    }
}

fn resolve(server: &Server, analysis: &FileAnalysis, call: &CallSite) -> Option<Signature> {
    match &call.target {
        CallTarget::Function(name) => {
            let context = analysis.contexts.get(call.ctx as usize)?;
            for fqn in context.function_candidates(name) {
                if let Some(location) = server.index.function_decls(&fqn).into_iter().next() {
                    return server.index.decl(&location).map(Signature::from_decl);
                }
                if let Some(function) = builtins::function(&fqn) {
                    return Some(Signature {
                        params: function
                            .params
                            .iter()
                            .map(|param| Parameter {
                                name: param.name.to_owned(),
                                variadic: param.variadic,
                            })
                            .collect(),
                        return_type: function.return_type.map(str::to_owned),
                    });
                }
            }
            None
        }
        CallTarget::Method { receiver, name } => {
            let enclosing = call
                .enclosing
                .and_then(|index| analysis.decls.get(index))
                .and_then(|decl| decl.container.as_deref());
            let class =
                util::receiver_class(server, analysis, receiver, enclosing, call.enclosing)?;
            member_signature(server, &class, name)
        }
        CallTarget::Constructor { class } => member_signature(server, class, "__construct"),
    }
}

fn member_signature(server: &Server, class: &str, name: &str) -> Option<Signature> {
    match util::member_target(server, class, MemberKind::Method, name)? {
        MemberTarget::Project(location) => server.index.decl(&location).map(Signature::from_decl),
        MemberTarget::Builtin(member) => Some(Signature {
            params: detail_params(member.detail),
            return_type: member.return_type.map(str::to_owned),
        }),
    }
}

/// Extracts `$name` parameters from a rendered builtin signature.
fn detail_params(detail: &str) -> Vec<Parameter> {
    let (Some(open), Some(close)) = (detail.find('('), detail.rfind(')')) else {
        return Vec::new();
    };
    if close <= open {
        return Vec::new();
    }
    split_top_level(&detail[open + 1..close])
        .into_iter()
        .filter_map(|part| {
            let dollar = part.find('$')?;
            let name: String = part[dollar + 1..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if name.is_empty() {
                return None;
            }
            Some(Parameter {
                name,
                variadic: part.contains("..."),
            })
        })
        .collect()
}

fn split_top_level(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (index, byte) in text.bytes().enumerate() {
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b',' if depth == 0 => {
                parts.push(&text[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    use lsp_types::Position;

    fn arguments(source: &str) -> Vec<String> {
        let analysis = analyze(source.as_bytes(), true);
        let call = analysis
            .calls
            .iter()
            .find(|call| {
                matches!(&call.target, CallTarget::Function(name)
                    if crate::analysis::resolve::name_text(name) == "f")
            })
            .expect("call to f");
        let (open, close) =
            matching_parens(&analysis.tokens, call.span.end as usize).expect("argument list");
        split_arguments(&analysis.tokens, open, close)
            .into_iter()
            .map(|argument| source[argument.start..argument.end].to_owned())
            .collect()
    }

    #[test]
    fn splits_top_level_arguments() {
        assert_eq!(
            arguments("<?php f($a, [$b, $c], g(1, 2), $d);"),
            ["$a", "[$b, $c]", "g(1, 2)", "$d"]
        );
    }

    #[test]
    fn marks_named_and_spread_arguments() {
        let source = "<?php f(name: $a, ...$rest);";
        let analysis = analyze(source.as_bytes(), true);
        let call = &analysis.calls[0];
        let (open, close) = matching_parens(&analysis.tokens, call.span.end as usize).unwrap();
        let arguments = split_arguments(&analysis.tokens, open, close);
        assert!(arguments[0].named);
        assert!(!arguments[0].spread);
        assert!(!arguments[1].named);
        assert!(arguments[1].spread);
    }

    #[test]
    fn trailing_comma_is_not_an_argument() {
        assert_eq!(arguments("<?php f($a,);"), ["$a"]);
        assert!(arguments("<?php f();").is_empty());
    }

    #[test]
    fn parses_rendered_builtin_signatures() {
        assert_eq!(
            detail_params("public function query(string $query, ?int $mode = null): bool"),
            [
                Parameter {
                    name: "query".to_owned(),
                    variadic: false,
                },
                Parameter {
                    name: "mode".to_owned(),
                    variadic: false,
                },
            ]
        );
        assert_eq!(
            detail_params("public function sprintf(string $format, mixed ...$values): string"),
            [
                Parameter {
                    name: "format".to_owned(),
                    variadic: false,
                },
                Parameter {
                    name: "values".to_owned(),
                    variadic: true,
                },
            ]
        );
    }

    #[test]
    fn hint_position_is_the_argument_start() {
        let source = "<?php f($a);";
        let analysis = analyze(source.as_bytes(), true);
        let call = &analysis.calls[0];
        let (open, close) = matching_parens(&analysis.tokens, call.span.end as usize).unwrap();
        let arguments = split_arguments(&analysis.tokens, open, close);
        assert_eq!(
            document_position(source, arguments[0].start),
            Position::new(0, 8)
        );
    }

    #[test]
    fn emits_parameter_hints_for_project_and_builtin_calls() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = std::path::PathBuf::from("t.php");
        let source = "<?php\nfunction add(int $left, int $right) { return $left; }\nadd(1, 2);\nstrlen(\"x\");\n";
        server.open_document(path.clone(), 1, source.to_owned());

        let hints = hints(
            &server,
            &path,
            Range::new(Position::new(0, 0), Position::new(5, 0)),
        );
        let labels: Vec<&str> = hints
            .iter()
            .filter_map(|hint| match &hint.label {
                InlayHintLabel::String(label) => Some(label.as_str()),
                InlayHintLabel::LabelParts(_) => None,
            })
            .collect();
        assert_eq!(labels, ["left:", "right:", "string:"]);
        assert!(
            hints
                .iter()
                .all(|hint| hint.kind == Some(InlayHintKind::PARAMETER))
        );
    }

    #[test]
    fn skips_redundant_and_named_arguments() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = std::path::PathBuf::from("t.php");
        let source = "<?php\nfunction f(int $value) {}\nfunction g(int $value) { f($value); f(value: 1); f(2); }\n";
        server.open_document(path.clone(), 1, source.to_owned());

        let hints = hints(
            &server,
            &path,
            Range::new(Position::new(0, 0), Position::new(5, 0)),
        );
        let labels: Vec<&str> = hints
            .iter()
            .filter_map(|hint| match &hint.label {
                InlayHintLabel::String(label) => Some(label.as_str()),
                InlayHintLabel::LabelParts(_) => None,
            })
            .collect();
        // `f($value)` and the named `f(value: 1)` are redundant; only `f(2)`.
        assert_eq!(labels, ["value:"]);
    }

    fn document_position(source: &str, offset: usize) -> Position {
        Document::new(std::path::PathBuf::from("t.php"), 1, source.to_owned()).position(offset)
    }
}
