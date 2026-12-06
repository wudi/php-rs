//! `textDocument/completion` and `completionItem/resolve`.
//!
//! Completion is token driven: the token before the typed word selects the
//! context (members, a class name, variables or the general symbol pool).

use std::collections::HashSet;
use std::path::Path;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionItemTag, CompletionList, CompletionParams,
    CompletionTextEdit, Documentation, Position, Range, TextEdit, request as r,
};
use php_ast::{Name, Span};
use php_lexer::{Token, TokenKind as K};

use crate::analysis::methods::{self, MethodDeclaration, MethodLookup};
use crate::analysis::resolve;
use crate::analysis::types;
use crate::analysis::{
    CallSite, CallTarget, Decl, DeclKind, FileAnalysis, MemberKind, MemberVisibility, RefKind,
    ScopeKind, TraitMethodRule,
};
use crate::analysis::{builtins, deprecation};
use crate::document::Document;
use crate::features::hover::{self, enclosing_class_index, enclosing_function_index};
use crate::features::signature::{argument_segments, call_signatures, innermost_open_paren};
use crate::features::util;
use crate::features::{null, ok, params};
use crate::server::Server;

/// Names without the leading `$`.
pub(crate) const SUPERGLOBALS: &[&str] = &[
    "GLOBALS",
    "_SERVER",
    "_GET",
    "_POST",
    "_FILES",
    "_COOKIE",
    "_SESSION",
    "_REQUEST",
    "_ENV",
    "argv",
    "argc",
    "http_response_header",
];

const MAX_ITEMS: usize = 5000;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    match request.method.as_str() {
        r::Completion::METHOD => {
            let Some(request_params) = params::<CompletionParams>(request) else {
                return Some(null(request));
            };
            let Some(path) =
                server.path_for(&request_params.text_document_position.text_document.uri)
            else {
                return Some(null(request));
            };
            match completions(
                server,
                &path,
                request_params.text_document_position.position,
            ) {
                Some(items) => Some(ok(
                    request,
                    CompletionList {
                        is_incomplete: false,
                        items,
                    },
                )),
                None => Some(null(request)),
            }
        }
        // Attach the manual link only for the item the client selects.
        r::ResolveCompletionItem::METHOD => {
            let Some(mut item) = params::<CompletionItem>(request) else {
                return Some(null(request));
            };
            resolve_manual(&mut item);
            Some(ok(request, item))
        }
        _ => None,
    }
}

fn completions(server: &Server, path: &Path, position: Position) -> Option<Vec<CompletionItem>> {
    let analysis = server.analyses.get(path)?;
    let document = server.documents.get(path)?;
    let text = document.text.as_str();
    let offset = document.offset(position);
    if util::tokens_at(&analysis.tokens, offset, offset == text.len())
        .any(|token| token.kind == K::InlineHtml)
    {
        use super::links::HtmlCompletion;
        let Some(context) = super::links::html_completion(text, analysis, offset) else {
            return Some(Vec::new());
        };
        let (start, names, seen, kind) = match context {
            HtmlCompletion::Script(start) => {
                return Some(super::javascript::complete(
                    document, analysis, start, offset,
                ));
            }
            HtmlCompletion::Style(start) => {
                return Some(super::css::complete(
                    document, analysis, start, offset, false,
                ));
            }
            HtmlCompletion::Value {
                start,
                tag,
                attribute,
                quote,
            } => {
                if attribute == "style" {
                    return Some(super::css::complete(
                        document, analysis, start, offset, true,
                    ));
                }
                let token = util::tokens_at(&analysis.tokens, offset, true)
                    .find(|token| token.kind == K::InlineHtml)?;
                let suffix = &text.as_bytes()[offset..token.end];
                let end = offset
                    + suffix
                        .iter()
                        .take_while(|byte| {
                            quote.map_or(!byte.is_ascii_whitespace() && **byte != b'>', |quote| {
                                **byte != quote
                            })
                        })
                        .count();
                // A value continuing into PHP is dynamic even when its prefix
                // up to the cursor is static.
                if end == token.end && end < text.len() {
                    return Some(Vec::new());
                }
                let prefix = text[start..offset].to_ascii_lowercase();
                let range = replacement(document, start, end);
                return Some(
                    html_attribute_values(&tag, &attribute)
                        .iter()
                        .copied()
                        .filter(|value| value.starts_with(&prefix))
                        .map(|value| {
                            item(
                                value.to_owned(),
                                CompletionItemKind::VALUE,
                                None,
                                None,
                                value.to_owned(),
                                range,
                            )
                        })
                        .collect(),
                );
            }
            HtmlCompletion::CloseTag { start, names } => {
                let prefix = text[start..offset].to_ascii_lowercase();
                let end = offset
                    + text.as_bytes()[offset..]
                        .iter()
                        .take_while(|byte| byte.is_ascii_alphanumeric() || **byte == b'-')
                        .count();
                let range = replacement(document, start, end);
                return Some(
                    names
                        .into_iter()
                        .filter(|name| name.starts_with(&prefix))
                        .map(|name| {
                            item(
                                name.clone(),
                                CompletionItemKind::KEYWORD,
                                None,
                                None,
                                name,
                                range,
                            )
                        })
                        .collect(),
                );
            }
            HtmlCompletion::Tag(start) => (
                start,
                HTML_TAGS.to_vec(),
                Vec::new(),
                CompletionItemKind::KEYWORD,
            ),
            HtmlCompletion::Attribute { start, tag, seen } => {
                let mut names = HTML_GLOBAL_ATTRIBUTES.to_vec();
                names.extend_from_slice(html_attributes(&tag));
                (start, names, seen, CompletionItemKind::PROPERTY)
            }
        };
        let prefix = text[start..offset].to_ascii_lowercase();
        let end = offset
            + text.as_bytes()[offset..]
                .iter()
                .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(**byte, b'-' | b':'))
                .count();
        let range = replacement(document, start, end);
        return Some(
            names
                .into_iter()
                .filter(|tag| tag.starts_with(&prefix) && !seen.iter().any(|key| key == tag))
                .map(|tag| item(tag.to_owned(), kind, None, None, tag.to_owned(), range))
                .collect(),
        );
    }
    let expected = server
        .index
        .has_expected_return_values()
        .then(|| expected_return_items(server, document, analysis, offset))
        .flatten()
        .or_else(|| {
            server
                .index
                .has_expected_arguments()
                .then(|| expected_argument_items(server, document, analysis, offset))
                .flatten()
        });
    if let Some((items, true)) = expected {
        return Some(items);
    }
    let prefix = util::word_prefix(text, offset);
    let word_start = offset - prefix.len();

    let previous = previous_token_index(&analysis.tokens, word_start);
    let cursor_variable = util::tokens_at(&analysis.tokens, offset, true)
        .find(|token| !token.is_trivia())
        .filter(|token| token.kind == K::Variable && offset > token.start)
        .or_else(|| {
            previous
                .map(|index| &analysis.tokens[index])
                .filter(|token| token.kind == K::Char(b'$'))
        });
    let normalized = prefix.to_lowercase();
    let scope = || {
        class_context(analysis, offset)
            .map(|index| analysis.decls[index].fqn.to_lowercase())
            .or_else(|| {
                analysis
                    .decls
                    .is_empty()
                    .then(|| util::token_class(&analysis.tokens, text, offset))
                    .flatten()
                    .map(|class| class.to_lowercase())
            })
    };
    if let Some(token) = cursor_variable {
        let static_operator = previous_token_index(&analysis.tokens, token.start)
            .filter(|&index| analysis.tokens[index].kind == K::PaamayimNekudotayim);
        if let Some(operator) = static_operator {
            let replace = replacement(document, token.start, token.end.max(offset));
            let class = static_receiver(server, analysis, text, operator, offset);
            let scope = scope();
            return Some(class.map_or_else(Vec::new, |class| {
                let mut items = member_items(
                    server,
                    &types::TypeRef::Class(class.clone()),
                    scope.as_deref(),
                    MemberAccess::STATIC,
                    &normalized,
                    replace,
                );
                items.extend(token_member_items(
                    analysis,
                    text,
                    &class,
                    scope.as_deref(),
                    MemberAccess::STATIC,
                    &normalized,
                    replace,
                ));
                items.retain(|item| item.kind == Some(CompletionItemKind::PROPERTY));
                dollar_static_properties(&mut items);
                items
            }));
        }
        let replace = replacement(document, token.start, offset);
        return Some(variable_items(analysis, offset, prefix, replace));
    }

    let replace = replacement(document, word_start, offset);
    let previous_kind = previous.map(|index| analysis.tokens[index].kind);
    let argument_open = match previous_kind {
        Some(K::Char(b'(')) => previous,
        Some(K::Char(b',')) => innermost_open_paren(&analysis.tokens, offset),
        _ => None,
    };
    let mode = match previous_kind {
        Some(K::ObjectOperator) | Some(K::NullsafeObjectOperator) => Mode::Member,
        Some(K::PaamayimNekudotayim) => Mode::StaticMember,
        Some(K::New) | Some(K::Extends) | Some(K::Implements) | Some(K::Instanceof)
        | Some(K::Attribute) | Some(K::Public) | Some(K::Private) | Some(K::Protected)
        | Some(K::Readonly) | Some(K::Var) | Some(K::Char(b':')) | Some(K::Char(b'?'))
        | Some(K::Char(b'|')) | Some(K::Char(b'&')) => Mode::Class,
        Some(K::Use) => Mode::Use,
        Some(K::Char(b',')) | Some(K::Char(b'(')) => {
            if argument_open.is_some_and(|open| is_parameter_paren(&analysis.tokens, open)) {
                Mode::Class
            } else {
                Mode::General
            }
        }
        _ => Mode::General,
    };
    if matches!(mode, Mode::Class | Mode::Use)
        && let Some(items) = legacy_qualified_classes(server, document, analysis, offset, mode)
    {
        return Some(items);
    }

    let mut items = match mode {
        Mode::Member => {
            let receiver =
                previous.and_then(|index| object_receiver(server, analysis, text, index, offset));
            match receiver {
                Some(receiver) => {
                    let mut items = Vec::new();
                    let scope = scope();
                    for part in receiver.alternatives() {
                        items.extend(member_items(
                            server,
                            part,
                            scope.as_deref(),
                            MemberAccess::OBJECT,
                            &normalized,
                            replace,
                        ));
                        if let Some(class) = types::class_of(part) {
                            items.extend(token_member_items(
                                analysis,
                                text,
                                &class,
                                scope.as_deref(),
                                MemberAccess::OBJECT,
                                &normalized,
                                replace,
                            ));
                        }
                    }
                    if matches!(receiver, types::TypeRef::Union(_)) {
                        let mut seen = HashSet::new();
                        items.retain(|item| {
                            let kind = if item.kind == Some(CompletionItemKind::METHOD) {
                                MemberKind::Method
                            } else {
                                MemberKind::Property
                            };
                            seen.insert(member_key(kind, &item.label))
                        });
                    }
                    items
                }
                None => Vec::new(),
            }
        }
        Mode::StaticMember => {
            let class =
                previous.and_then(|index| static_receiver(server, analysis, text, index, offset));
            match class {
                Some(class) => {
                    let scope = scope();
                    let access = MemberAccess {
                        static_context: true,
                        allows_instance: object_class(analysis, offset).is_some_and(|bound| {
                            util::compatible_object(&server.index, &bound.fqn, &class)
                        }),
                    };
                    let mut items = member_items(
                        server,
                        &types::TypeRef::Class(class.clone()),
                        scope.as_deref(),
                        access,
                        &normalized,
                        replace,
                    );
                    items.extend(token_member_items(
                        analysis,
                        text,
                        &class,
                        scope.as_deref(),
                        access,
                        &normalized,
                        replace,
                    ));
                    dollar_static_properties(&mut items);
                    items
                }
                None => Vec::new(),
            }
        }
        Mode::Class => {
            let imports = Imports::new(analysis, text, offset);
            class_items(
                server,
                document,
                Some(&imports),
                &normalized,
                false,
                replace,
            )
        }
        Mode::Use => class_items(server, document, None, &normalized, true, replace),
        Mode::General => {
            let (mut items, names_only) = argument_open
                .zip(previous)
                .and_then(|(open, boundary)| {
                    named_argument_items(
                        server, document, analysis, open, boundary, word_start, offset,
                    )
                })
                .unwrap_or_default();
            if !names_only {
                let limit = MAX_ITEMS.saturating_sub(items.len());
                items.extend(general_items(
                    server,
                    analysis,
                    offset,
                    &normalized,
                    replace,
                    limit,
                ));
            }
            items
        }
    };
    if let Some((mut expected, false)) = expected {
        let seen: HashSet<_> = expected.iter().map(|item| item.label.as_str()).collect();
        items.retain(|item| !seen.contains(item.label.as_str()));
        expected.append(&mut items);
        items = expected;
    }
    items.truncate(MAX_ITEMS);
    Some(items)
}

fn legacy_qualified_classes(
    server: &Server,
    document: &Document,
    analysis: &FileAnalysis,
    offset: usize,
    mode: Mode,
) -> Option<Vec<CompletionItem>> {
    let text = &document.text;
    let token = util::tokens_at(&analysis.tokens, offset, true)
        .find(|token| util::is_name_token(token.kind))?;
    let written = token.text(text.as_bytes());
    if !php_lexer::qualified_name_has_trivia(written) {
        return None;
    }
    let segment = php_lexer::qualified_name_parts(written)
        .filter(|part| !part.is_trivia())
        .last()?;
    let start = token.start + segment.start;
    if offset < start {
        return None;
    }
    let prefix = &text[token.start..offset];
    let resolved = if mode == Mode::Use {
        util::written_name(prefix)
            .trim_start_matches('\\')
            .to_owned()
    } else {
        analysis
            .contexts
            .get(context_at(analysis, offset))?
            .class_name(&util::name_of(prefix))
    };
    let (qualifier, _) = resolved.rsplit_once('\\')?;
    let qualifier_len = qualifier.len() + 1;
    let filter = resolved.to_lowercase();
    let mut items = class_items(
        server,
        document,
        None,
        &filter,
        mode == Mode::Use,
        replacement(document, start, token.end),
    );
    items.retain_mut(|item| {
        if !item.label.to_lowercase().starts_with(&filter) {
            return false;
        }
        let Some(suffix) = item.label.get(qualifier_len..) else {
            return false;
        };
        let suffix = suffix.to_owned();
        item.insert_text = Some(suffix.clone());
        if let Some(CompletionTextEdit::Edit(edit)) = &mut item.text_edit {
            edit.new_text = suffix;
        }
        true
    });
    Some(items)
}

/// Resolve the call on either side of a comparison. Token boundaries allow
/// the value being edited to be incomplete, including an open string.
fn expected_return_items(
    server: &Server,
    document: &Document,
    analysis: &FileAnalysis,
    offset: usize,
) -> Option<(Vec<CompletionItem>, bool)> {
    let tokens = &analysis.tokens;
    let text = &document.text;
    if util::tokens_at(tokens, offset, false)
        .any(|token| token.start < offset && matches!(token.kind, K::Comment | K::DocComment))
    {
        return None;
    }
    let before = tokens.partition_point(|token| token.start < offset);
    let after = tokens.partition_point(|token| token.end <= offset);
    let belongs_to_value = |token: &Token| {
        token.is_trivia()
            || argument_value_token(token.kind)
            || matches!(
                token.kind,
                K::ConstantEncapsedString | K::EncapsedAndWhitespace | K::Char(b'"')
            )
    };
    let operators = [
        (
            tokens[..before]
                .iter()
                .rposition(|token| !belongs_to_value(token)),
            true,
        ),
        (
            tokens[after..]
                .iter()
                .position(|token| !belongs_to_value(token))
                .map(|index| index + after),
            false,
        ),
    ];
    for (operator, value_on_right) in operators {
        let Some(operator) = operator else { continue };
        if !comparison_operator(tokens[operator].kind) {
            continue;
        }
        let call = comparison_operand(tokens, operator, !value_on_right);
        let Some(open) = comparison_call_open(tokens, &call) else {
            continue;
        };
        let value = comparison_operand(tokens, operator, value_on_right);
        let value_tokens: Vec<_> = value.iter().map(|&index| &tokens[index]).collect();
        let start = if value_on_right {
            tokens[operator].end
        } else {
            0
        };
        if !value_on_right && offset > tokens[operator].start {
            continue;
        }
        let Some((prefix, quote, range)) =
            argument_value_edit(document, start, &value_tokens, offset)
        else {
            continue;
        };
        let Some(signatures) = call_signatures(server, analysis, text, open) else {
            continue;
        };
        let values = signatures
            .iter()
            .flat_map(|signature| &signature.metadata_targets)
            .flat_map(|target| server.index.expected_return_values(target));
        if let Some(items) = expected_value_items(values, prefix, quote, range) {
            return Some(items);
        }
    }
    None
}

fn comparison_operator(kind: K) -> bool {
    matches!(
        kind,
        K::IsEqual
            | K::IsNotEqual
            | K::IsIdentical
            | K::IsNotIdentical
            | K::IsSmallerOrEqual
            | K::IsGreaterOrEqual
            | K::Spaceship
            | K::Char(b'<' | b'>')
    )
}

fn comparison_operand(tokens: &[Token], operator: usize, right: bool) -> Vec<usize> {
    let mut indices = Vec::new();
    let mut depth = 0usize;
    let range = if right {
        operator + 1..tokens.len()
    } else {
        0..operator
    };
    for step in 0..range.len() {
        let index = if right {
            range.start + step
        } else {
            range.end - 1 - step
        };
        let token = &tokens[index];
        if token.is_trivia() {
            continue;
        }
        let opens = matches!(token.kind, K::Char(b'(' | b'[' | b'{'));
        let closes = matches!(token.kind, K::Char(b')' | b']' | b'}'));
        let (opens, closes) = if right {
            (opens, closes)
        } else {
            (closes, opens)
        };
        if depth == 0
            && (closes
                || comparison_operator(token.kind)
                || matches!(
                    token.kind,
                    K::Char(b';' | b',' | b'=' | b'?' | b':' | b'|' | b'^' | b'}')
                        | K::BooleanOr
                        | K::BooleanAnd
                        | K::LogicalOr
                        | K::LogicalAnd
                        | K::LogicalXor
                        | K::Coalesce
                        | K::DoubleArrow
                        | K::Return
                        | K::Echo
                        | K::OpenTag
                        | K::OpenTagWithEcho
                        | K::CloseTag
                ))
        {
            break;
        }
        if opens {
            depth += 1;
        } else if closes {
            depth -= 1;
        }
        indices.push(index);
    }
    if !right {
        indices.reverse();
    }
    indices
}

fn comparison_call_open(tokens: &[Token], mut operand: &[usize]) -> Option<usize> {
    loop {
        let [first, .., last] = operand else {
            return None;
        };
        if tokens[*last].kind != K::Char(b')') {
            return None;
        }
        let open = util::matching_open_paren(tokens, *last)?;
        if open == *first {
            operand = &operand[1..operand.len() - 1];
            continue;
        }
        if is_first_class_call(tokens, open, *last) {
            return None;
        }
        let callee = operand.binary_search(&open).ok()?.checked_sub(1)?;
        if !util::is_name_token(tokens[operand[callee]].kind)
            && tokens[operand[callee]].kind != K::Variable
        {
            return None;
        }
        if callee > 0
            && !matches!(
                tokens[operand[callee - 1]].kind,
                K::ObjectOperator | K::NullsafeObjectOperator | K::PaamayimNekudotayim
            )
        {
            return None;
        }
        // Only a primary expression or a member chain can precede the
        // callee. Arithmetic, casts and unary expressions change the result.
        let mut depth = 0usize;
        for &index in &operand[..callee] {
            let kind = tokens[index].kind;
            match kind {
                K::Char(b'(' | b'[' | b'{') => depth += 1,
                K::Char(b')' | b']' | b'}') => depth = depth.checked_sub(1)?,
                _ if depth > 0 || util::is_name_token(kind) => {}
                K::Variable
                | K::ObjectOperator
                | K::NullsafeObjectOperator
                | K::PaamayimNekudotayim => {}
                _ => return None,
            }
        }
        return (depth == 0).then_some(open);
    }
}

/// Locate a direct argument value before the general completion modes can
/// interpret its named-argument colon or class-constant separator.
fn expected_argument_items(
    server: &Server,
    document: &Document,
    analysis: &FileAnalysis,
    offset: usize,
) -> Option<(Vec<CompletionItem>, bool)> {
    let text = &document.text;
    let tokens = &analysis.tokens;
    if util::tokens_at(tokens, offset, false)
        .any(|token| token.start < offset && matches!(token.kind, K::Comment | K::DocComment))
    {
        return None;
    }
    let open = innermost_open_paren(tokens, offset)?;
    if is_parameter_paren(tokens, open) {
        return None;
    }
    let segments = argument_segments(tokens, open);
    let position = segments
        .iter()
        .rposition(|(boundary, _)| tokens[*boundary].end <= offset)?;
    let (boundary, segment) = segments[position];
    let mut start = tokens[boundary].end;
    let significant: Vec<_> = segment
        .iter()
        .filter(|token| !token.is_trivia() && token.start < text.len())
        .collect();
    let (named, significant) = match significant.as_slice() {
        [name, colon, value @ ..]
            if util::is_name_token(name.kind) && colon.kind == K::Char(b':') =>
        {
            start = colon.end;
            (Some(util::token_text(name, text)), value)
        }
        values => (None, values),
    };
    if offset < start
        || (named.is_none()
            && segments[..position].iter().any(|(_, segment)| {
                let mut words = segment.iter().filter(|token| !token.is_trivia());
                words.next().is_some_and(|first| first.kind == K::Ellipsis)
                    || words.next().is_some_and(|word| word.kind == K::Char(b':'))
            }))
    {
        return None;
    }

    // For a flags expression only the operand at the cursor is replaced.
    let operand = significant
        .iter()
        .rposition(|token| token.kind == K::Char(b'|') && token.end <= offset)
        .map_or(0, |index| index + 1);
    if operand > 0 {
        if !significant[..operand]
            .iter()
            .all(|token| argument_value_token(token.kind) || token.kind == K::Char(b'|'))
        {
            return None;
        }
        start = significant[operand - 1].end;
    }
    let operand_end = significant[operand..]
        .iter()
        .position(|token| token.kind == K::Char(b'|'))
        .map_or(significant.len(), |index| operand + index);
    let (prefix, quote, range) =
        argument_value_edit(document, start, &significant[operand..operand_end], offset)?;

    let signatures = call_signatures(server, analysis, text, open)?;
    let values = signatures.iter().flat_map(|signature| {
        let parameter = match named {
            Some(name) => signature.names.iter().position(|label| label == name),
            None => (position < signature.names.len()).then_some(position),
        };
        parameter.into_iter().flat_map(|parameter| {
            signature
                .metadata_targets
                .iter()
                .flat_map(move |target| server.index.expected_arguments(target, parameter))
        })
    });
    expected_value_items(values, prefix, quote, range)
}

fn expected_value_items<'a>(
    values: impl Iterator<Item = &'a crate::analysis::metadata::ArgumentValue>,
    prefix: &str,
    quote: Option<char>,
    range: Range,
) -> Option<(Vec<CompletionItem>, bool)> {
    use crate::analysis::metadata::ArgumentValue;
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    for value in values {
        let (label, insert, kind, filter) = match value {
            ArgumentValue::String(value) => {
                let insert = quote_argument(value, quote.unwrap_or('\''));
                let label = quote_argument(value, '\'');
                let body = &insert[1..insert.len() - 1];
                if !body.starts_with(prefix) {
                    continue;
                }
                let filter = if quote.is_some() {
                    insert.clone()
                } else {
                    body.to_owned()
                };
                (label, insert, CompletionItemKind::VALUE, filter)
            }
            ArgumentValue::Expression(value) if quote.is_none() => {
                let Some(filter) = expected_expression_filter(value, prefix) else {
                    continue;
                };
                (
                    value.clone(),
                    value.clone(),
                    CompletionItemKind::CONSTANT,
                    filter.to_owned(),
                )
            }
            _ => continue,
        };
        if !seen.insert(label.clone()) {
            continue;
        }
        let mut completion = item(
            label,
            kind,
            Some("Workspace metadata".to_owned()),
            None,
            insert,
            range,
        );
        completion.sort_text = Some(format!("00{:04}", items.len()));
        completion.filter_text = Some(filter);
        items.push(completion);
        if items.len() == MAX_ITEMS {
            break;
        }
    }
    (!items.is_empty()).then_some((items, quote.is_some()))
}

fn argument_value_token(kind: K) -> bool {
    util::is_name_token(kind)
        || matches!(
            kind,
            K::PaamayimNekudotayim | K::LNumber | K::Char(b'\\' | b'-')
        )
}

fn argument_value_edit<'a>(
    document: &'a Document,
    start: usize,
    tokens: &[&Token],
    offset: usize,
) -> Option<(&'a str, Option<char>, Range)> {
    let text = &document.text;
    if offset >= start && tokens.is_empty() {
        return Some(("", None, replacement(document, offset, offset)));
    }
    let first = tokens.first()?;
    let last = tokens.last()?;
    if offset < first.start {
        return None;
    }
    if let Some(quote) = text[first.start..]
        .chars()
        .next()
        .filter(|c| matches!(c, '\'' | '"'))
    {
        let closed = first.kind == K::ConstantEncapsedString;
        let plain = closed && tokens.len() == 1
            || !closed
                && tokens
                    .iter()
                    .all(|token| matches!(token.kind, K::EncapsedAndWhitespace | K::Char(b'"')));
        let content_end = if closed { first.end - 1 } else { last.end };
        if !plain || !(first.start + 1..=content_end).contains(&offset) {
            return None;
        }
        let end = if closed { first.end } else { offset };
        return Some((
            &text[first.start + 1..offset],
            Some(quote),
            replacement(document, first.start, end),
        ));
    }
    let expression = text.get(first.start..last.end)?;
    if offset > last.end
        || !tokens.iter().all(|token| argument_value_token(token.kind))
        || !expression
            .bytes()
            .all(|byte| identifier_byte(byte) || matches!(byte, b'\\' | b':' | b'-'))
    {
        return None;
    }
    Some((
        &text[first.start..offset],
        None,
        replacement(document, first.start, last.end),
    ))
}

fn expected_expression_filter<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    let qualified = if prefix.starts_with('\\') {
        value
    } else {
        value.trim_start_matches('\\')
    };
    let short = value.rsplit('\\').next();
    let member = value.rsplit_once("::").map(|(_, member)| member);
    let prefix = prefix.to_ascii_lowercase();
    [Some(qualified), short, member]
        .into_iter()
        .flatten()
        .find(|candidate| candidate.to_ascii_lowercase().starts_with(&prefix))
}

fn quote_argument(value: &str, quote: char) -> String {
    let mut result = String::with_capacity(value.len() + 2);
    result.push(quote);
    for ch in value.chars() {
        if ch == quote || ch == '\\' || (quote == '"' && ch == '$') {
            result.push('\\');
        }
        result.push(ch);
    }
    result.push(quote);
    result
}

/// Resolves labels only at the start of a direct argument. Other positions
/// are ordinary expression completion, including array items and call chains.
fn named_argument_items(
    server: &Server,
    document: &Document,
    analysis: &FileAnalysis,
    open: usize,
    boundary: usize,
    word_start: usize,
    offset: usize,
) -> Option<(Vec<CompletionItem>, bool)> {
    let text = &document.text;
    let prefix = &text[word_start..offset];
    if !prefix.bytes().all(identifier_byte) {
        return None;
    }
    let tokens = &analysis.tokens;
    let mut used_names = HashSet::new();
    let mut positional = 0;
    let mut named_before = false;
    let mut edit = None;
    for (start, segment) in argument_segments(tokens, open) {
        let mut words = segment.iter().filter(|token| !token.is_trivia());
        let first = words.next();
        let second = words.next();
        let named = second.is_some_and(|token| token.kind == K::Char(b':'));
        if start == boundary {
            match first {
                Some(token)
                    if token.start == word_start
                        && offset <= token.end
                        && token
                            .text(text.as_bytes())
                            .iter()
                            .copied()
                            .all(identifier_byte)
                        && (second.is_none() || named) =>
                {
                    edit = Some((token.end, named));
                }
                None if prefix.is_empty() => edit = Some((offset, false)),
                _ => return None,
            }
        } else if let Some(first) = first {
            if named {
                used_names.insert(util::token_text(first, text));
                named_before |= start < boundary;
            } else if start > boundary || first.kind == K::Ellipsis {
                // A later positional argument would make a new label invalid.
                // Unpacking can occupy both positional and named slots.
                return None;
            } else {
                positional += 1;
            }
        }
    }
    let (edit_end, already_has_colon) = edit?;
    let signatures = call_signatures(server, analysis, text, open)?;
    let range = replacement(document, word_start, edit_end);
    let prefix = prefix.to_ascii_lowercase();
    let mut suggested = HashSet::new();
    let items = signatures
        .into_iter()
        .flat_map(|signature| {
            signature
                .names
                .into_iter()
                .zip(signature.parameters)
                .skip(positional)
        })
        .enumerate()
        .filter(|(_, (name, _))| {
            !used_names.contains(name.as_str())
                && (name.to_ascii_lowercase().starts_with(&prefix)
                    || util::initials_match(&prefix, name))
                && suggested.insert(name.clone())
        })
        .map(|(index, (name, (detail, doc)))| {
            let insert = if already_has_colon {
                name.clone()
            } else {
                format!("{name}: ")
            };
            let mut completion = item(
                format!("{name}:"),
                CompletionItemKind::FIELD,
                Some(detail),
                doc,
                insert,
                range,
            );
            completion.sort_text = Some(format!("0{index:04}"));
            completion
        })
        .collect();
    Some((items, named_before || already_has_colon))
}

fn identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Member,
    StaticMember,
    Class,
    Use,
    General,
}

#[derive(Clone, Copy)]
struct MemberAccess {
    static_context: bool,
    allows_instance: bool,
}

impl MemberAccess {
    const OBJECT: Self = Self {
        static_context: false,
        allows_instance: true,
    };
    const STATIC: Self = Self {
        static_context: true,
        allows_instance: false,
    };

    fn allows_method(self, is_static: bool) -> bool {
        is_static || self.allows_instance
    }
}

fn replacement(document: &crate::document::Document, start: usize, end: usize) -> Range {
    Range::new(document.position(start), document.position(end))
}

fn previous_token_index(tokens: &[Token], before: usize) -> Option<usize> {
    let end = tokens.partition_point(|token| token.end <= before);
    tokens[..end].iter().rposition(|token| !token.is_trivia())
}

pub(super) fn is_parameter_paren(tokens: &[Token], open: usize) -> bool {
    let Some(previous) = previous_token_index(tokens, tokens[open].start) else {
        return false;
    };
    if matches!(tokens[previous].kind, K::Function | K::Fn) {
        return true;
    }
    let Some(head) = previous_token_index(tokens, tokens[previous].start) else {
        return false;
    };
    let is_reference = |kind| {
        matches!(
            kind,
            K::AmpersandFollowedByVarOrVararg | K::AmpersandNotFollowedByVarOrVararg
        )
    };
    let head = if is_reference(tokens[head].kind) {
        previous_token_index(tokens, tokens[head].start)
    } else {
        Some(head)
    };
    head.is_some_and(|head| matches!(tokens[head].kind, K::Function | K::Fn))
}

fn with_manual(mut item: CompletionItem, kind: &str, symbol: &str) -> CompletionItem {
    item.data = Some(serde_json::json!({"phpManual": kind, "symbol": symbol}));
    item
}

fn resolve_manual(item: &mut CompletionItem) {
    let Some(data) = &item.data else {
        return;
    };
    let Some(symbol) = data["symbol"].as_str() else {
        return;
    };
    let url = match data["phpManual"].as_str() {
        Some("class") => hover::manual_page("class.", symbol),
        Some("function") => hover::manual_page("function.", symbol),
        Some("lookup") => hover::manual_lookup(symbol),
        _ => return,
    };
    let mut value = match item.documentation.take() {
        Some(Documentation::String(text)) => text,
        Some(Documentation::MarkupContent(content)) => content.value,
        None => String::new(),
    };
    if !value.is_empty() {
        value.push_str("\n\n");
    }
    value.push_str(&format!("[PHP manual]({url})"));
    item.documentation = Some(Documentation::MarkupContent(lsp_types::MarkupContent {
        kind: lsp_types::MarkupKind::Markdown,
        value,
    }));
    item.data = None;
}

fn item(
    label: String,
    kind: CompletionItemKind,
    detail: Option<String>,
    documentation: Option<String>,
    insert: String,
    replace: Range,
) -> CompletionItem {
    CompletionItem {
        label,
        kind: Some(kind),
        detail,
        documentation: documentation.map(Documentation::String),
        insert_text: Some(insert.clone()),
        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
            range: replace,
            new_text: insert,
        })),
        ..CompletionItem::default()
    }
}

fn deprecated_item(
    mut item: CompletionItem,
    notice: Option<deprecation::Notice<'_>>,
) -> CompletionItem {
    if let Some(notice) = notice {
        item.tags = Some(vec![CompletionItemTag::DEPRECATED]);
        if item.documentation.is_none() {
            let mut text = "Deprecated".to_owned();
            if let Some(since) = notice.since {
                text.push_str(" since ");
                text.push_str(since);
            }
            if let Some(message) = notice.message {
                text.push_str(". ");
                text.push_str(message);
            }
            item.documentation = Some(Documentation::String(text));
        }
    }
    item
}

fn variable_items(
    analysis: &FileAnalysis,
    offset: usize,
    prefix: &str,
    replace: Range,
) -> Vec<CompletionItem> {
    let visible = resolve::visible_vars(&analysis.scopes, util::scope_of(analysis, offset));
    let mut names: Vec<&str> = visible.iter().map(String::as_str).collect();
    names.extend(SUPERGLOBALS);
    let has_this = object_class(analysis, offset).is_some();
    let prefix = prefix.to_lowercase();
    let mut items: Vec<CompletionItem> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for name in names {
        let label = format!("${name}");
        if (name == "this" && !has_this)
            || !seen.insert(label.clone())
            || !name.to_lowercase().starts_with(&prefix)
        {
            continue;
        }
        items.push(item(
            label.clone(),
            CompletionItemKind::VARIABLE,
            None,
            None,
            label,
            replace,
        ));
    }
    if has_this && "this".starts_with(&prefix) && seen.insert("$this".to_owned()) {
        items.push(item(
            "$this".to_owned(),
            CompletionItemKind::VARIABLE,
            None,
            None,
            "$this".to_owned(),
            replace,
        ));
    }
    items
}

fn general_items(
    server: &Server,
    analysis: &FileAnalysis,
    offset: usize,
    prefix: &str,
    replace: Range,
    limit: usize,
) -> Vec<CompletionItem> {
    let mut items: Vec<CompletionItem> = Vec::new();
    let mut seen_variables = HashSet::new();

    let scope = util::scope_of(analysis, offset);
    if scope != 0 {
        for name in resolve::visible_vars(&analysis.scopes, scope) {
            if items.len() == limit {
                return items;
            }
            if !seen_variables.insert(name.to_lowercase()) || !matches_prefix(prefix, &name, &name)
            {
                continue;
            }
            let label = format!("${name}");
            items.push(item(
                label.clone(),
                CompletionItemKind::VARIABLE,
                None,
                None,
                label,
                replace,
            ));
        }
        for name in SUPERGLOBALS {
            if items.len() == limit {
                return items;
            }
            if !seen_variables.insert(name.to_lowercase()) || !matches_prefix(prefix, name, name) {
                continue;
            }
            let label = format!("${name}");
            items.push(item(
                label.clone(),
                CompletionItemKind::VARIABLE,
                None,
                None,
                label,
                replace,
            ));
        }
    }

    for keyword in KEYWORDS {
        if items.len() == limit {
            return items;
        }
        if !matches_prefix(prefix, keyword, keyword) {
            continue;
        }
        items.push(item(
            (*keyword).to_owned(),
            CompletionItemKind::KEYWORD,
            Some("keyword".to_owned()),
            None,
            (*keyword).to_owned(),
            replace,
        ));
    }

    for (file, ordinal, decl) in server
        .index
        .matching_workspace_symbols(|decl| workspace_symbol_match(prefix, decl))
        .take(limit - items.len())
    {
        let (kind, detail) = match decl.kind {
            DeclKind::Function => (CompletionItemKind::FUNCTION, decl.detail.as_ref()),
            DeclKind::Constant => (CompletionItemKind::CONSTANT, decl.detail.as_ref()),
            kind if kind.is_class_like() => (class_kind(kind), decl.fqn.as_str()),
            _ => continue,
        };
        items.push(deprecated_item(
            item(
                decl.name.clone(),
                kind,
                Some(detail.to_owned()),
                decl.doc.as_deref().map(str::to_owned),
                decl.name.clone(),
                replace,
            ),
            file.deprecation(ordinal),
        ));
    }
    // Classes go before the large function/constant tables so the item cap
    // never cuts them off.
    for class in server.index.builtins.classes() {
        if items.len() == limit {
            return items;
        }
        if !matches_prefix(prefix, class.name, class.fqn)
            || server
                .index
                .has_named_declaration(RefKind::Class, class.fqn)
        {
            continue;
        }
        items.push(deprecated_item(
            with_manual(
                item(
                    class.name.to_owned(),
                    builtin_class_kind(class.kind),
                    Some(class.fqn.to_owned()),
                    None,
                    class.name.to_owned(),
                    replace,
                ),
                "class",
                class.fqn,
            ),
            deprecation::builtin(class.deprecated, None),
        ));
    }
    for function in server.index.builtins.functions() {
        if items.len() == limit {
            return items;
        }
        if !matches_prefix(prefix, function.name, function.fqn)
            || server
                .index
                .has_named_declaration(RefKind::Function, function.fqn)
        {
            continue;
        }
        items.push(deprecated_item(
            with_manual(
                item(
                    function.name.to_owned(),
                    CompletionItemKind::FUNCTION,
                    Some(hover::builtin_function_detail(function)),
                    function.doc.map(str::to_owned),
                    function.name.to_owned(),
                    replace,
                ),
                "function",
                function.fqn,
            ),
            deprecation::builtin(function.deprecated, function.doc),
        ));
    }
    for constant in server.index.builtins.constants() {
        if items.len() == limit {
            return items;
        }
        if !matches_prefix(prefix, constant.name, constant.fqn)
            || server
                .index
                .has_named_declaration(RefKind::Const, constant.fqn)
        {
            continue;
        }
        items.push(deprecated_item(
            with_manual(
                item(
                    constant.name.to_owned(),
                    CompletionItemKind::CONSTANT,
                    Some(constant.detail.to_owned()),
                    constant.doc.map(str::to_owned),
                    constant.name.to_owned(),
                    replace,
                ),
                "lookup",
                constant.fqn,
            ),
            deprecation::builtin(constant.deprecated, constant.doc),
        ));
    }
    items
}

/// Import state at the completion site, used to keep an inserted short class
/// name resolvable.
struct Imports {
    namespace: String,
    /// `(lowercase alias, FQN)` from the file's top-level `use` statements.
    aliases: Vec<(String, String)>,
    /// Byte offset where a new `use` statement can be inserted.
    anchor: Option<usize>,
}

enum ClassInsertion {
    /// The short name already resolves here.
    Short,
    /// Insert the short name plus a `use` statement.
    Imported,
    /// Another class owns the short name; use the fully qualified form.
    Qualified,
}

impl Imports {
    fn new(analysis: &FileAnalysis, text: &str, offset: usize) -> Self {
        Self {
            namespace: util::token_context(&analysis.tokens, text, offset).namespace,
            aliases: super::code_actions::import_aliases(analysis, text, offset),
            anchor: super::code_actions::import_anchor(analysis, offset),
        }
    }

    fn insertion(&self, fqn: &str) -> ClassInsertion {
        let short = resolve::split_last(fqn).1;
        let class_namespace = fqn.rsplit_once('\\').map_or("", |(namespace, _)| namespace);
        // An import shadows the namespace rule, so consult aliases first.
        match self
            .aliases
            .iter()
            .find(|(alias, _)| alias.eq_ignore_ascii_case(short))
        {
            Some((_, imported)) if imported.eq_ignore_ascii_case(fqn) => ClassInsertion::Short,
            Some(_) => ClassInsertion::Qualified,
            None if class_namespace.eq_ignore_ascii_case(&self.namespace) => ClassInsertion::Short,
            None if self.anchor.is_some() => ClassInsertion::Imported,
            None => ClassInsertion::Qualified,
        }
    }
}

#[allow(clippy::too_many_arguments)] // a completion item needs every field
fn class_item(
    document: &Document,
    imports: Option<&Imports>,
    name: &str,
    fqn: &str,
    kind: CompletionItemKind,
    documentation: Option<String>,
    replace: Range,
    qualified: bool,
    namespaces: bool,
) -> CompletionItem {
    let (label, insert, additional_edits) = if namespaces {
        (fqn.to_owned(), fqn.to_owned(), None)
    } else if qualified {
        (fqn.to_owned(), format!("\\{fqn}"), None)
    } else {
        match imports.map(|imports| imports.insertion(fqn)) {
            Some(ClassInsertion::Imported) => {
                let edit = imports.and_then(|imports| imports.anchor).map(|anchor| {
                    vec![TextEdit {
                        range: Range::new(document.position(anchor), document.position(anchor)),
                        new_text: format!("\nuse {fqn};"),
                    }]
                });
                (name.to_owned(), name.to_owned(), edit)
            }
            Some(ClassInsertion::Qualified) => (fqn.to_owned(), format!("\\{fqn}"), None),
            Some(ClassInsertion::Short) | None => (name.to_owned(), name.to_owned(), None),
        }
    };
    let mut entry = item(
        label,
        kind,
        Some(fqn.to_owned()),
        documentation,
        insert,
        replace,
    );
    entry.additional_text_edits = additional_edits;
    entry
}

fn class_items(
    server: &Server,
    document: &Document,
    imports: Option<&Imports>,
    prefix: &str,
    namespaces: bool,
    replace: Range,
) -> Vec<CompletionItem> {
    let mut items: Vec<CompletionItem> = Vec::new();
    let qualified = prefix.contains('\\');
    for (file, ordinal, decl) in server
        .index
        .matching_workspace_symbols(|decl| {
            decl.kind
                .is_class_like()
                .then(|| workspace_symbol_match(prefix, decl))
                .flatten()
        })
        .take(MAX_ITEMS)
    {
        items.push(deprecated_item(
            class_item(
                document,
                imports,
                &decl.name,
                &decl.fqn,
                class_kind(decl.kind),
                decl.doc.as_deref().map(str::to_owned),
                replace,
                qualified,
                namespaces,
            ),
            file.deprecation(ordinal),
        ));
    }
    for class in server.index.builtins.classes() {
        if items.len() == MAX_ITEMS {
            return items;
        }
        if !matches_prefix(prefix, class.name, class.fqn)
            || server
                .index
                .has_named_declaration(RefKind::Class, class.fqn)
        {
            continue;
        }
        items.push(deprecated_item(
            with_manual(
                class_item(
                    document,
                    imports,
                    class.name,
                    class.fqn,
                    builtin_class_kind(class.kind),
                    None,
                    replace,
                    qualified,
                    namespaces,
                ),
                "class",
                class.fqn,
            ),
            deprecation::builtin(class.deprecated, None),
        ));
    }
    if namespaces && items.len() < MAX_ITEMS {
        let mut prefixes = HashSet::new();
        for file in server.index.files() {
            for (_, decl) in file
                .workspace_symbols()
                .filter(|(_, decl)| decl.kind.is_class_like())
            {
                collect_namespaces(&decl.fqn, &mut prefixes);
            }
        }
        for class in server.index.builtins.classes() {
            collect_namespaces(class.fqn, &mut prefixes);
        }
        let mut sorted: Vec<&str> = prefixes.into_iter().collect();
        sorted.sort();
        for namespace in sorted {
            if items.len() == MAX_ITEMS {
                break;
            }
            if namespace.is_empty() || !matches_prefix(prefix, namespace, namespace) {
                continue;
            }
            items.push(item(
                namespace.to_owned(),
                CompletionItemKind::MODULE,
                Some("namespace".to_owned()),
                None,
                namespace.to_owned(),
                replace,
            ));
        }
    }
    items
}

fn collect_namespaces<'a>(fqn: &'a str, prefixes: &mut HashSet<&'a str>) {
    let mut text = fqn;
    while let Some(index) = text.rfind('\\') {
        text = &text[..index];
        prefixes.insert(text);
    }
}

fn class_kind(kind: DeclKind) -> CompletionItemKind {
    match kind {
        DeclKind::Interface | DeclKind::Trait => CompletionItemKind::INTERFACE,
        DeclKind::Enum => CompletionItemKind::ENUM,
        _ => CompletionItemKind::CLASS,
    }
}

fn builtin_class_kind(kind: &str) -> CompletionItemKind {
    match kind {
        "interface" | "trait" => CompletionItemKind::INTERFACE,
        "enum" => CompletionItemKind::ENUM,
        _ => CompletionItemKind::CLASS,
    }
}

fn callable_scope(analysis: &FileAnalysis, offset: usize) -> Option<usize> {
    // Scopes are added before walking their contents. A containing child is
    // therefore later than its parent, even in a repaired buffer.
    analysis
        .scopes
        .iter()
        .rposition(|scope| util::contains(scope.span, offset))
}

fn class_context(analysis: &FileAnalysis, offset: usize) -> Option<usize> {
    let class = enclosing_class_index(analysis, offset)?;
    let mut scope = callable_scope(analysis, offset);
    while let Some(index) = scope {
        let current = &analysis.scopes[index];
        if current.span.start < analysis.decls[class].span.start {
            break;
        }
        match current.kind {
            ScopeKind::Function => return None,
            ScopeKind::Method | ScopeKind::PropertyHook => break,
            _ => scope = current.parent,
        }
    }
    Some(class)
}

fn object_class(analysis: &FileAnalysis, offset: usize) -> Option<&Decl> {
    let scope = &analysis.scopes[callable_scope(analysis, offset)?];
    let class = &analysis.decls[enclosing_class_index(analysis, offset)?];
    (scope.object_binding.has_this() && scope.span.start >= class.span.start).then_some(class)
}

/// `$receiver->` / `$receiver?->` receiver type.
pub(super) fn object_receiver(
    server: &Server,
    analysis: &FileAnalysis,
    text: &str,
    op_index: usize,
    offset: usize,
) -> Option<types::TypeRef> {
    let receiver = previous_token_index(&analysis.tokens, analysis.tokens[op_index].start)?;
    let token = analysis.tokens[receiver];
    if token.kind == K::Variable && token.text(text.as_bytes()) == b"$this" {
        return object_class(analysis, offset)
            .map(|class| types::TypeRef::Class(class.fqn.clone()));
    }
    let known = (|| {
        if let Ok(position) = analysis
            .asserted_reads
            .binary_search_by_key(&(token.end as u32), |(end, _)| *end)
            && let ty = types::resolve_value(&server.index, &analysis.asserted_reads[position].1)
            && ty != types::TypeRef::Unknown
        {
            return Some(ty);
        }
        if let Some(property) = util::member_ref_at(analysis, token.start)
            && let Some(access) = util::property_access(analysis, property)
        {
            return util::property_read_type(server, property, access);
        }
        match token.kind {
            K::Variable => {
                let name = std::str::from_utf8(token.text(text.as_bytes())).ok()?;
                let name = name.trim_start_matches('$');
                if let Some(var) = util::var_at(analysis, token.start + 1)
                    && let Some(ty) = util::variable_type(server, analysis, var)
                {
                    return Some(ty);
                }
                types::infer_var_type_at(
                    Some(&server.index),
                    analysis,
                    enclosing_function_index(analysis, offset),
                    name,
                    offset as u32,
                )
            }
            K::Char(b')') => call_result_type(server, analysis, receiver),
            _ => None,
        }
    })();
    // An incomplete document has no symbols; recover the receiver from tokens.
    known
        .filter(|ty| types::class_of(ty).is_some())
        .or_else(|| {
            let tokens = &analysis.tokens;
            let member_start = util::next_significant(tokens, op_index + 1)
                .and_then(|index| tokens.get(index))
                .map_or(offset, |token| token.start.min(offset));
            let member = util::member_ref_at(analysis, member_start)?;
            if member.span.start as usize != member_start {
                return None;
            }
            let ty = super::references::receiver_type(
                server,
                &member.receiver,
                member.enclosing_class.as_deref(),
            )?;
            types::class_of(&ty)
                .is_some_and(|class| {
                    token.kind == K::Char(b')') || crate::analysis::is_anonymous_class(&class)
                })
                .then_some(ty)
        })
        .or_else(|| {
            util::token_receiver(&analysis.tokens, text, op_index).map(types::TypeRef::Class)
        })
}

/// Class written before `::` (`Foo`, `self`, `static` or `parent`).
pub(super) fn static_receiver(
    server: &Server,
    analysis: &FileAnalysis,
    text: &str,
    op_index: usize,
    offset: usize,
) -> Option<String> {
    let receiver = previous_token_index(&analysis.tokens, analysis.tokens[op_index].start)?;
    let token = analysis.tokens[receiver];
    let written = std::str::from_utf8(token.text(text.as_bytes())).ok()?;
    if written == "$this" {
        return object_class(analysis, offset).map(|class| class.fqn.clone());
    }
    let known = match written.to_ascii_lowercase().as_str() {
        "self" | "static" if !analysis.decls.is_empty() => {
            return class_context(analysis, offset).map(|index| analysis.decls[index].fqn.clone());
        }
        "self" | "static" => return util::token_static_receiver(&analysis.tokens, text, op_index),
        "parent" => {
            let index = class_context(analysis, offset)?;
            return server
                .index
                .class_parent(&analysis.decls[index].fqn.to_lowercase());
        }
        _ => match token.kind {
            K::String | K::NameQualified | K::NameFullyQualified | K::NameRelative => {
                let name = name_from_token(written, &token);
                analysis
                    .contexts
                    .get(context_at(analysis, offset))
                    .map(|ctx| ctx.class_name(&name))
            }
            K::Variable => util::var_at(analysis, token.start + 1)
                .and_then(|var| util::variable_type(server, analysis, var))
                .and_then(|ty| types::class_of(&types::dynamic_class(ty))),
            _ => None,
        },
    };
    known.or_else(|| util::token_static_receiver(&analysis.tokens, text, op_index))
}

fn is_first_class_call(tokens: &[Token], open: usize, close: usize) -> bool {
    let mut arguments = tokens[open + 1..close]
        .iter()
        .filter(|token| !token.is_trivia());
    arguments
        .next()
        .is_some_and(|token| token.kind == K::Ellipsis)
        && arguments.next().is_none()
}

/// Return type of a completed call ending at the `)` at `close_index`.
fn call_result_type(
    server: &Server,
    analysis: &FileAnalysis,
    close_index: usize,
) -> Option<types::TypeRef> {
    let open = util::matching_open_paren(&analysis.tokens, close_index)?;
    if is_first_class_call(&analysis.tokens, open, close_index) {
        return None;
    }
    let call = util::call_before_arguments(analysis, open)?;
    call_return_type(server, analysis, call)
}

/// Members of a class declared in an incomplete document, straight from tokens.
/// A parsed document already has them in the index.
fn token_member_items(
    analysis: &FileAnalysis,
    text: &str,
    class: &str,
    scope: Option<&str>,
    access: MemberAccess,
    prefix: &str,
    replace: Range,
) -> Vec<CompletionItem> {
    if !analysis.decls.is_empty() {
        return Vec::new();
    }
    let static_context = access.static_context;
    let mut seen: HashSet<(u8, String)> = HashSet::new();
    let class = class.to_lowercase();
    util::token_members(&analysis.tokens, text, &class)
        .into_iter()
        .filter_map(|member| {
            let kind = member_decl_kind(member.kind, static_context)?;
            let name = member.name;
            if (kind == MemberKind::Property && member.is_static != static_context)
                || (kind == MemberKind::Method && !access.allows_method(member.is_static))
                || (member.visibility != MemberVisibility::Public && scope != Some(class.as_str()))
            {
                return None;
            }
            if !seen.insert(member_key(kind, &name)) || !matches_prefix(prefix, &name, &name) {
                return None;
            }
            Some(item(
                name.clone(),
                completion_kind(kind),
                None,
                None,
                name,
                replace,
            ))
        })
        .collect()
}

pub(super) fn call_return_type(
    server: &Server,
    analysis: &FileAnalysis,
    call: &CallSite,
) -> Option<types::TypeRef> {
    let (return_type, ctx) = match &call.target {
        CallTarget::Callable(target) => {
            let args = call.return_arguments();
            let closure_arguments = (args.has_unpack && target.has_closure_target())
                .then(|| call.closure_return_arguments());
            return Some(types::callable_return(
                &server.index,
                target,
                &args,
                closure_arguments.as_ref(),
            ));
        }

        CallTarget::Function(name) => {
            let context = analysis.contexts.get(call.ctx as usize)?;
            return Some(types::function_return(
                &server.index,
                &context.function_candidates(name),
                &call.return_arguments(),
            ));
        }
        CallTarget::Method { receiver, name, .. } => {
            let result = types::chained_method_return(
                &server.index,
                &call.receiver_type,
                name,
                &call.return_arguments(),
                call.is_nullsafe,
                call.continues_nullsafe,
            );
            if result != types::TypeRef::Unknown
                || matches!(
                    types::resolve_value(&server.index, &call.receiver_type),
                    types::TypeRef::Union(_)
                )
            {
                return Some(result);
            }
            let enclosing_class = util::exact_member_ref(analysis, call.span)
                .and_then(|reference| reference.enclosing_class.as_deref());
            let class = util::receiver_class(server, receiver, enclosing_class)?;
            match util::member_target(server, &class, MemberKind::Method, name)? {
                util::MemberTarget::Project(location) => {
                    let decl = server.index.decl(&location)?;
                    let file = server.index.file_for(&location)?;
                    let context = file.contexts.get(decl.ctx as usize)?;
                    return Some(types::parse_type_text(
                        decl.return_type.as_deref()?,
                        context,
                        Some(&class),
                        server
                            .index
                            .parents(&class.to_lowercase())
                            .first()
                            .map(String::as_str),
                    ));
                }
                util::MemberTarget::Builtin(member) => (member.return_type?.to_owned(), call.ctx),
            }
        }
        CallTarget::Constructor { class } => return Some(types::TypeRef::Class(class.clone())),
        CallTarget::AnonymousConstructor { .. } => return None,
    };
    let context = analysis.contexts.get(ctx as usize)?;
    types::class_from_type_text(&return_type, context).map(types::TypeRef::Class)
}

fn name_from_token(written: &str, token: &Token) -> Name {
    let mut name = util::name_of(written);
    name.span = Span {
        start: token.start as u32,
        end: token.end as u32,
    };
    name
}

/// Namespace context of the nearest declaration or reference before `offset`.
fn context_at(analysis: &FileAnalysis, offset: usize) -> usize {
    let mut best: Option<(usize, usize)> = None;
    for decl in &analysis.decls {
        let start = decl.span.start as usize;
        if start <= offset && best.is_none_or(|(best, _)| start >= best) {
            best = Some((start, decl.ctx as usize));
        }
    }
    for reference in &analysis.name_refs {
        let start = reference.name.span.start as usize;
        if start <= offset && best.is_none_or(|(best, _)| start >= best) {
            best = Some((start, reference.ctx as usize));
        }
    }
    best.map(|(_, ctx)| ctx).unwrap_or(0)
}

fn member_items(
    server: &Server,
    receiver: &types::TypeRef,
    scope: Option<&str>,
    access: MemberAccess,
    prefix: &str,
    replace: Range,
) -> Vec<CompletionItem> {
    let static_context = access.static_context;
    let hierarchy = types::member_sources(&server.index, receiver);
    let mut items: Vec<CompletionItem> = Vec::new();
    let mut seen: HashSet<(u8, String)> = HashSet::new();
    let mut inaccessible = Vec::new();
    for (owner, _) in &hierarchy {
        for rule in server.index.trait_method_rules(owner) {
            let name = match rule {
                TraitMethodRule::Alias(alias) => &alias.name,
                TraitMethodRule::Precedence { method, .. }
                | TraitMethodRule::Visibility { method, .. } => method,
            };
            if !matches_prefix(prefix, name, name)
                || !seen.insert(member_key(MemberKind::Method, name))
            {
                continue;
            }
            // Reserve the name even when composition is incomplete or
            // conflicting, so the raw list cannot suggest an excluded method.
            match types::method_from_sources(&server.index, &hierarchy, name).0 {
                MethodLookup::Found(source, MethodDeclaration::Project(file, ordinal), binding) => {
                    let decl = &file.decls[ordinal];
                    let (declared_visibility, is_static) = member_modifiers(&decl.detail);
                    if !access.allows_method(is_static) {
                        continue;
                    }
                    let visibility = binding.visibility.unwrap_or(declared_visibility);
                    let source = binding.composed_in.as_deref().unwrap_or(&source);
                    if !member_visible(server, visibility, source, receiver, scope) {
                        continue;
                    }
                    let label = if name.eq_ignore_ascii_case(&decl.name) {
                        &decl.name
                    } else {
                        name
                    };
                    if !matches_prefix(prefix, label, label) {
                        continue;
                    }
                    items.push(deprecated_item(
                        item(
                            label.clone(),
                            CompletionItemKind::METHOD,
                            Some(methods::method_detail(decl, label, binding.visibility)),
                            decl.doc.as_deref().map(str::to_owned),
                            label.clone(),
                            replace,
                        ),
                        file.deprecation(ordinal),
                    ));
                }
                MethodLookup::Found(source, MethodDeclaration::Builtin(member), binding)
                    if access.allows_method(member.is_static)
                        && matches_prefix(prefix, member.name, member.name)
                        && member_visible(
                            server,
                            binding
                                .visibility
                                .unwrap_or_else(|| member_modifiers(member.detail).0),
                            binding.composed_in.as_deref().unwrap_or(&source),
                            receiver,
                            scope,
                        ) =>
                {
                    items.push(deprecated_item(
                        item(
                            member.name.to_owned(),
                            CompletionItemKind::METHOD,
                            Some(member.detail.to_owned()),
                            member.doc.map(str::to_owned),
                            member.name.to_owned(),
                            replace,
                        ),
                        deprecation::builtin(member.deprecated, member.doc),
                    ));
                }
                _ => {}
            }
        }
    }
    for (current, receiver) in &hierarchy {
        for (path, ordinal, decl) in server.index.declared_member_entries(current) {
            let Some(kind) = member_decl_kind(decl.kind, static_context) else {
                continue;
            };
            if matches_prefix(prefix, &decl.name, &decl.name) {
                let (visibility, is_static) = member_modifiers(&decl.detail);
                if kind == MemberKind::Method && !access.allows_method(is_static) {
                    // A real declaration still shadows a PHPDoc method of the same name.
                    seen.insert(member_key(kind, &decl.name));
                    continue;
                }
                if kind == MemberKind::Property && is_static != static_context {
                    continue;
                }
                let key = member_key(kind, &decl.name);
                if !member_visible(server, visibility, current, receiver, scope) {
                    inaccessible.push(key);
                    continue;
                }
                if !seen.insert(key) {
                    continue;
                }
                items.push(deprecated_item(
                    item(
                        decl.name.clone(),
                        completion_kind(kind),
                        Some(decl.detail.to_string()),
                        decl.doc.as_deref().map(str::to_owned),
                        decl.name.clone(),
                        replace,
                    ),
                    server
                        .index
                        .file(path)
                        .and_then(|file| file.deprecation(ordinal)),
                ));
            }
        }
        if let Some(builtin) = server.index.builtins.class(current) {
            for member in builtin.members {
                let Some(kind) = builtin_member_kind(member.kind, static_context) else {
                    continue;
                };
                if matches_prefix(prefix, member.name, member.name) {
                    let (visibility, is_static) = member_modifiers(member.detail);
                    if kind == MemberKind::Method && !access.allows_method(member.is_static) {
                        seen.insert(member_key(kind, member.name));
                        continue;
                    }
                    if kind == MemberKind::Property && is_static != static_context {
                        continue;
                    }
                    let key = member_key(kind, member.name);
                    if !member_visible(server, visibility, current, receiver, scope) {
                        inaccessible.push(key);
                        continue;
                    }
                    if !seen.insert(key) {
                        continue;
                    }
                    items.push(deprecated_item(
                        with_manual(
                            item(
                                member.name.to_owned(),
                                completion_kind(kind),
                                Some(member.detail.to_owned()),
                                member.doc.map(str::to_owned),
                                member.name.to_owned(),
                                replace,
                            ),
                            "lookup",
                            &format!(
                                "{}::{}{}",
                                builtin.fqn,
                                if member.kind == builtins::MemberKind::Property {
                                    "$"
                                } else {
                                    ""
                                },
                                member.name
                            ),
                        ),
                        deprecation::builtin(member.deprecated, member.doc),
                    ));
                }
            }
        }
    }
    seen.extend(inaccessible);
    for (owner, receiver) in &hierarchy {
        let Some((_, _, _, methods)) = server.index.documented_methods(owner) else {
            continue;
        };
        let mut bindings = None;
        for entry in methods {
            let method = &entry.method;
            let callable = if static_context {
                access.allows_method(method.is_static)
            } else {
                !method.is_static
            };
            if callable
                && matches_prefix(prefix, &method.name, &method.name)
                && seen.insert(member_key(MemberKind::Method, &method.name))
            {
                let bindings = bindings.get_or_insert_with(|| {
                    types::template_bindings(&server.index, receiver, owner)
                });
                let method = types::render_documented_method(method, bindings);
                items.push(item(
                    method.name.clone(),
                    CompletionItemKind::METHOD,
                    Some(method.detail.clone()),
                    (!method.description.is_empty()).then(|| method.description.clone()),
                    method.name.clone(),
                    replace,
                ));
            }
        }
    }
    if !static_context {
        for (owner, _) in &hierarchy {
            let Some((_, _, _, properties)) = server.index.documented_properties(owner) else {
                continue;
            };
            for property in properties {
                let property = &property.param;
                if seen.insert(member_key(MemberKind::Property, &property.name))
                    && matches_prefix(prefix, &property.name, &property.name)
                {
                    items.push(item(
                        property.name.clone(),
                        CompletionItemKind::PROPERTY,
                        Some(format!("{} ${}", property.type_text, property.name)),
                        (!property.description.is_empty()).then(|| property.description.clone()),
                        property.name.clone(),
                        replace,
                    ));
                }
            }
        }
    }
    items
}

fn member_modifiers(detail: &str) -> (MemberVisibility, bool) {
    let mut visibility = MemberVisibility::Public;
    let mut is_static = false;
    for word in detail.split_whitespace() {
        match word {
            "private" => visibility = MemberVisibility::Private,
            "protected" => visibility = MemberVisibility::Protected,
            "static" => is_static = true,
            "public" | "final" | "abstract" | "readonly" | "var" => {}
            _ => break,
        }
    }
    (visibility, is_static)
}

fn member_visible(
    server: &Server,
    visibility: MemberVisibility,
    owner: &str,
    receiver: &types::TypeRef,
    scope: Option<&str>,
) -> bool {
    if visibility == MemberVisibility::Public {
        return true;
    }
    let Some(scope) = scope else { return false };
    if owner == scope {
        return true;
    }
    let index = &server.index;
    let trait_owner = index
        .class_entries(owner)
        .any(|(file, ordinal)| file.decls[ordinal].kind == DeclKind::Trait)
        .then(|| {
            let class = types::class_of(receiver)?.to_lowercase();
            let ancestors = index.ancestors(&class);
            std::iter::once(class).chain(ancestors).find(|candidate| {
                let mut pending = index.traits(candidate);
                let mut seen = HashSet::new();
                while let Some(trait_name) = pending.pop() {
                    if trait_name == owner {
                        return true;
                    }
                    if seen.insert(trait_name.clone()) {
                        pending.extend(index.traits(&trait_name));
                    }
                }
                false
            })
        })
        .flatten();
    let owner = trait_owner.as_deref().unwrap_or(owner);
    scope == owner
        || visibility == MemberVisibility::Protected
            && (index.ancestors(scope).iter().any(|parent| parent == owner)
                || index.ancestors(owner).iter().any(|parent| parent == scope))
}

/// A static property is written with `$`; constants and methods keep their
/// bare names. Completion after `Class::$` replaces the `$` as well.
fn dollar_static_properties(items: &mut [CompletionItem]) {
    for item in items {
        if item.kind != Some(CompletionItemKind::PROPERTY) {
            continue;
        }
        if let Some(insert) = &item.insert_text {
            item.insert_text = Some(format!("${insert}"));
        }
        if let Some(CompletionTextEdit::Edit(edit)) = &mut item.text_edit {
            edit.new_text = format!("${}", edit.new_text);
        }
    }
}

fn member_decl_kind(kind: DeclKind, static_context: bool) -> Option<MemberKind> {
    match kind {
        DeclKind::Method => Some(MemberKind::Method),
        DeclKind::Property => Some(MemberKind::Property),
        DeclKind::ClassConst | DeclKind::EnumCase if static_context => Some(MemberKind::ClassConst),
        _ => None,
    }
}

fn builtin_member_kind(kind: builtins::MemberKind, static_context: bool) -> Option<MemberKind> {
    match kind {
        builtins::MemberKind::Method => Some(MemberKind::Method),
        builtins::MemberKind::Property => Some(MemberKind::Property),
        builtins::MemberKind::Const if static_context => Some(MemberKind::ClassConst),
        builtins::MemberKind::EnumCase if static_context => Some(MemberKind::ClassConst),
        _ => None,
    }
}

fn completion_kind(kind: MemberKind) -> CompletionItemKind {
    match kind {
        MemberKind::Method => CompletionItemKind::METHOD,
        MemberKind::Property => CompletionItemKind::PROPERTY,
        MemberKind::ClassConst => CompletionItemKind::CONSTANT,
    }
}

fn member_key(kind: MemberKind, name: &str) -> (u8, String) {
    match kind {
        MemberKind::Method => (0, name.to_lowercase()),
        MemberKind::Property => (1, name.to_owned()),
        MemberKind::ClassConst => (2, name.to_owned()),
    }
}

/// A match on the normalized FQN applies to every declaration with its key.
fn workspace_symbol_match(prefix: &str, decl: &Decl) -> Option<bool> {
    let prefix = prefix.trim_start_matches('\\');
    let fqn = decl.fqn.trim_start_matches('\\');
    if prefix.is_empty() || contains_folded(fqn, prefix) {
        return Some(false);
    }
    let label = decl.name.trim_start_matches(['$', '\\']);
    ((label != fqn && contains_folded(label, prefix)) || util::initials_match(prefix, label))
        .then_some(true)
}

/// Case-insensitive substring match over the short name and the FQN, plus
/// camel/underscore initials (`gFB` matches `getFooBar`).
fn matches_prefix(prefix: &str, label: &str, fqn: &str) -> bool {
    let prefix = prefix.trim_start_matches('\\');
    if prefix.is_empty() {
        return true;
    }
    let trimmed = label.trim_start_matches(['$', '\\']);
    contains_folded(trimmed, prefix)
        || (fqn != trimmed && contains_folded(fqn.trim_start_matches('\\'), prefix))
        || util::initials_match(prefix, trimmed)
}

fn contains_folded(text: &str, prefix: &str) -> bool {
    if !text.is_ascii() {
        return text.to_lowercase().contains(prefix);
    }
    if !prefix.is_ascii() {
        return false;
    }
    if let Some((&first, tail)) = prefix.as_bytes().split_first() {
        return text.as_bytes().windows(prefix.len()).any(|window| {
            window[0].to_ascii_lowercase() == first && window[1..].eq_ignore_ascii_case(tail)
        });
    }
    true
}

const KEYWORDS: &[&str] = &[
    "abstract",
    "and",
    "array",
    "as",
    "break",
    "callable",
    "case",
    "catch",
    "class",
    "clone",
    "const",
    "continue",
    "declare",
    "default",
    "do",
    "echo",
    "else",
    "elseif",
    "empty",
    "enddeclare",
    "endfor",
    "endforeach",
    "endif",
    "endswitch",
    "endwhile",
    "enum",
    "extends",
    "false",
    "final",
    "finally",
    "fn",
    "for",
    "foreach",
    "function",
    "global",
    "goto",
    "if",
    "implements",
    "include",
    "include_once",
    "instanceof",
    "insteadof",
    "interface",
    "isset",
    "list",
    "match",
    "namespace",
    "new",
    "null",
    "or",
    "print",
    "private",
    "protected",
    "public",
    "readonly",
    "require",
    "require_once",
    "return",
    "static",
    "switch",
    "throw",
    "trait",
    "true",
    "try",
    "unset",
    "use",
    "var",
    "while",
    "xor",
    "yield",
];

fn html_attribute_values(tag: &str, attribute: &str) -> &'static [&'static str] {
    match (tag, attribute) {
        ("form", "method") => &["get", "post", "dialog"],
        ("form", "enctype") => &[
            "application/x-www-form-urlencoded",
            "multipart/form-data",
            "text/plain",
        ],
        ("img" | "iframe", "loading") => &["eager", "lazy"],
        ("img", "decoding") => &["async", "auto", "sync"],
        ("a" | "area" | "form", "target") => &["_blank", "_parent", "_self", "_top"],
        ("input", "type") => &[
            "button",
            "checkbox",
            "color",
            "date",
            "datetime-local",
            "email",
            "file",
            "hidden",
            "image",
            "month",
            "number",
            "password",
            "radio",
            "range",
            "reset",
            "search",
            "submit",
            "tel",
            "text",
            "time",
            "url",
            "week",
        ],
        ("button", "type") => &["button", "reset", "submit"],
        ("script", "type") => &["module", "importmap", "speculationrules", "text/javascript"],
        ("audio" | "video", "preload") => &["none", "metadata", "auto"],
        (_, "dir") => &["auto", "ltr", "rtl"],
        (_, "draggable" | "spellcheck") => &["false", "true"],
        (_, "contenteditable") => &["false", "plaintext-only", "true"],
        (_, "translate") => &["no", "yes"],
        (_, "autocapitalize") => &["none", "off", "sentences", "on", "words", "characters"],
        _ => &[],
    }
}

const HTML_GLOBAL_ATTRIBUTES: &[&str] = &[
    "accesskey",
    "autocapitalize",
    "class",
    "contenteditable",
    "dir",
    "draggable",
    "hidden",
    "id",
    "inert",
    "lang",
    "role",
    "slot",
    "spellcheck",
    "style",
    "tabindex",
    "title",
    "translate",
];

fn html_attributes(tag: &str) -> &'static [&'static str] {
    match tag {
        "a" | "area" => &[
            "href",
            "target",
            "rel",
            "download",
            "hreflang",
            "referrerpolicy",
        ],
        "img" => &[
            "src", "srcset", "sizes", "alt", "width", "height", "loading", "decoding",
        ],
        "link" => &[
            "href",
            "rel",
            "media",
            "type",
            "sizes",
            "as",
            "crossorigin",
            "integrity",
        ],
        "script" => &[
            "src",
            "type",
            "async",
            "defer",
            "crossorigin",
            "integrity",
            "nomodule",
            "nonce",
        ],
        "form" => &[
            "action",
            "method",
            "enctype",
            "autocomplete",
            "name",
            "novalidate",
            "target",
        ],
        "input" => &[
            "type",
            "name",
            "value",
            "placeholder",
            "checked",
            "disabled",
            "readonly",
            "required",
            "min",
            "max",
            "step",
            "pattern",
            "autocomplete",
            "form",
        ],
        "button" => &["type", "name", "value", "disabled", "form", "formaction"],
        "textarea" => &[
            "name",
            "rows",
            "cols",
            "placeholder",
            "disabled",
            "readonly",
            "required",
            "maxlength",
            "wrap",
        ],
        "select" => &[
            "name",
            "multiple",
            "size",
            "required",
            "disabled",
            "autocomplete",
        ],
        "option" => &["value", "label", "selected", "disabled"],
        "label" => &["for"],
        "iframe" => &[
            "src", "srcdoc", "name", "width", "height", "loading", "sandbox", "allow",
        ],
        "video" | "audio" => &["src", "controls", "autoplay", "loop", "muted", "preload"],
        "source" => &["src", "srcset", "sizes", "type", "media"],
        "meta" => &["charset", "name", "content", "http-equiv"],
        _ => &[],
    }
}

const HTML_TAGS: &[&str] = &[
    "a",
    "abbr",
    "address",
    "area",
    "article",
    "aside",
    "audio",
    "b",
    "base",
    "bdi",
    "bdo",
    "blockquote",
    "body",
    "br",
    "button",
    "canvas",
    "caption",
    "cite",
    "code",
    "col",
    "colgroup",
    "data",
    "datalist",
    "dd",
    "del",
    "details",
    "dfn",
    "dialog",
    "div",
    "dl",
    "dt",
    "em",
    "embed",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hgroup",
    "hr",
    "html",
    "i",
    "iframe",
    "img",
    "input",
    "ins",
    "kbd",
    "label",
    "legend",
    "li",
    "link",
    "main",
    "map",
    "mark",
    "menu",
    "meta",
    "meter",
    "nav",
    "noscript",
    "object",
    "ol",
    "optgroup",
    "option",
    "output",
    "p",
    "picture",
    "pre",
    "progress",
    "q",
    "rp",
    "rt",
    "ruby",
    "s",
    "samp",
    "script",
    "search",
    "section",
    "select",
    "slot",
    "small",
    "source",
    "span",
    "strong",
    "style",
    "sub",
    "summary",
    "sup",
    "table",
    "tbody",
    "td",
    "template",
    "textarea",
    "tfoot",
    "th",
    "thead",
    "time",
    "title",
    "tr",
    "track",
    "u",
    "ul",
    "var",
    "video",
    "wbr",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::document::Document;
    use lsp_server::Connection;
    use std::path::PathBuf;

    fn test_server(text: &str) -> Server {
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.open_document(PathBuf::from("/virtual/completion.php"), 1, text.to_owned());
        server
    }

    fn complete(server: &Server, text: &str, needle: &str, extra: usize) -> Vec<CompletionItem> {
        let path = PathBuf::from("/virtual/completion.php");
        let document = Document::new(path.clone(), 1, text.to_owned());
        let offset = text.find(needle).unwrap() + needle.len() + extra;
        completions(server, &path, document.position(offset)).unwrap_or_default()
    }

    fn labels(items: &[CompletionItem]) -> Vec<&str> {
        items.iter().map(|item| item.label.as_str()).collect()
    }

    #[test]
    fn completes_callable_result_branches_with_named_and_unpacked_arguments() {
        let text = r"<?php
class LeftResult { function leftLabel(): string {} }
class RightResult { function rightLabel(): string {} }
class Factory {
    public static function build(mixed ...$arguments): RightResult { return new RightResult(); }
}
function unresolved() {}
function run(bool $flag) {
    $selected = $flag ? fn($item) => $item : Factory::build(...);
    $assigned = $selected(...['item' => new LeftResult()]);
    $assigned->leftL;
    $assigned->rightL;
    ($selected(item: new LeftResult()))->leftL;
    $mixed = $flag ? Factory::build(...) : unresolved(...);
    $result = $mixed();
    $result->rightL;
}";
        let server = test_server(text);
        for (needle, member) in [
            ("$assigned->leftL", "leftLabel"),
            ("$assigned->rightL", "rightLabel"),
            ("new LeftResult()))->leftL", "leftLabel"),
        ] {
            assert!(
                labels(&complete(&server, text, needle, 0)).contains(&member),
                "{needle}"
            );
        }
        assert!(!labels(&complete(&server, text, "$result->rightL", 0)).contains(&"rightLabel"));
    }

    #[test]
    fn completes_callable_results_only_from_branches_that_return() {
        let text = r"<?php
class Ready { function readyLabel(): string {} }
class Factory {
    public static function fail(): never { throw new \LogicException(); }
}
function fail(): never { throw new \RuntimeException(); }
function ready(): Ready { return new Ready(); }
function unresolved() {}
function run(bool $flag) {
    $function = $flag ? fail(...) : ready(...);
    $fromFunction = $function();
    $fromFunction->readyL;
    $method = $flag ? Factory::fail(...) : ready(...);
    $fromMethod = $method();
    $fromMethod->readyL;
    $closure = $flag ? fn(): never => throw new \Exception() : ready(...);
    $fromClosure = $closure();
    $fromClosure->readyL;
    $unknown = $flag ? unresolved(...) : ready(...);
    $fromUnknown = $unknown();
    $fromUnknown->readyL;
}";
        let server = test_server(text);
        for needle in [
            "$fromFunction->readyL",
            "$fromMethod->readyL",
            "$fromClosure->readyL",
        ] {
            assert!(
                labels(&complete(&server, text, needle, 0)).contains(&"readyLabel"),
                "{needle}"
            );
        }
        assert!(
            !labels(&complete(&server, text, "$fromUnknown->readyL", 0)).contains(&"readyLabel")
        );
    }

    #[test]
    fn completes_documented_methods_on_matching_receivers_and_infers_their_returns() {
        let text = r"<?php
namespace App;
class Result { function label(): string {} }
/**
 * @template T
 * @method static Result make(string $value) Make a result.
 * @method T fetch()
 * @method int actual()
 */
class Factory { function actual(): Result {} }
class Child extends Factory {}
Child::make;
Child::make(val);
Child::make('a')->la;
$make = Child::make(...);
$made = $make('b');
$made->la;
Child::fetch;
/** @param Factory<Result> $factory */
function probe(Factory $factory) {
    $factory->fetch;
    $factory->make;
    $factory->fetch()->la;
    $factory->actual()->la;
}
";
        let server = test_server(text);
        assert!(labels(&complete(&server, text, "Child::ma", 0)).contains(&"make"));
        let items = complete(&server, text, "Child::make(val", 0);
        assert!(labels(&items).contains(&"value:"));
        assert!(!labels(&complete(&server, text, "Child::fe", 0)).contains(&"fetch"));
        assert!(!labels(&complete(&server, text, "$factory->ma", 0)).contains(&"make"));
        assert!(labels(&complete(&server, text, "$factory->fe", 0)).contains(&"fetch"));
        for call in ["make('a')->la", "$made->la", "fetch()->la", "actual()->la"] {
            assert!(
                labels(&complete(&server, text, call, 0)).contains(&"label"),
                "{call}"
            );
        }
    }

    #[test]
    fn offers_available_argument_labels_and_updates_existing_names() {
        let text = "<?php
function send($first, $second, $third, $heading) {}
send(1, se);
send(third: 3, he, second: 2);
send(third: 4, hea_typo: 1);
send(sa, 2);
send([1, se]);
send(...$args, se);
";
        let server = test_server(text);
        let items = complete(&server, text, "send(1, se", 0);
        assert_eq!(items[0].label, "second:");
        assert_eq!(items[0].insert_text.as_deref(), Some("second: "));
        assert_eq!(items[0].detail.as_deref(), Some("$second"));

        let items = complete(&server, text, "send(third: 3, he", 0);
        assert_eq!(labels(&items), ["heading:"]);
        // A typed prefix inside the old label replaces the whole label, up to the colon.
        let items = complete(&server, text, "send(third: 4, hea_typo", 0);
        assert!(items.is_empty());
        let items = complete(&server, text, "send(third: 4, hea", 0);

        assert_eq!(labels(&items), ["heading:"]);
        let Some(CompletionTextEdit::Edit(edit)) = &items[0].text_edit else {
            panic!("expected a text edit");
        };
        assert_eq!(edit.new_text, "heading");
        assert_eq!(edit.range.end.character - edit.range.start.character, 8);

        for needle in ["send(sa", "send([1, se", "send(...$args, se"] {
            assert!(
                complete(&server, text, needle, 0)
                    .iter()
                    .all(|item| !item.label.ends_with(':'))
            );
        }
    }

    #[test]
    fn prefers_documented_api_over_ignored_duplicate_functions() {
        let source = "<?php register_event(pr";
        let mut server = test_server(source);
        server.open_document(
            "/virtual/noop.php".into(),
            1,
            "<?php /** @ignore */ function register_event() {}".into(),
        );
        server.open_document(
            "/virtual/events.php".into(),
            1,
            "<?php function register_event(int $priority = 10) {}".into(),
        );
        assert!(labels(&complete(&server, source, "register_event(pr", 0)).contains(&"priority:"));
    }

    #[test]
    fn completes_inherited_static_and_attribute_constructor_labels() {
        let text = r"<?php
namespace App;
#[\Attribute]
class Route { function __construct(string $pathName) {} }
class Base { public static function build(string $address) {} }
class Child extends Base {}
#[Unused, Route(pa)]
function entry() {}
Child::build(ad);";
        let server = test_server(text);
        assert!(labels(&complete(&server, text, "Route(pa", 0)).contains(&"pathName:"));
        assert!(labels(&complete(&server, text, "Child::build(ad", 0)).contains(&"address:"));
        let (connection, _client) = Connection::memory();
        let mut incomplete = Server::new(connection, Config::default());
        incomplete.open_document("/virtual/library.php".into(), 1, text.into());
        let source = r"<?php \App\Child::build(ad";
        incomplete.open_document("/virtual/completion.php".into(), 1, source.into());
        assert!(labels(&complete(&incomplete, source, "build(ad", 0)).contains(&"address:"));
    }

    #[test]
    fn completes_members_of_cross_file_static_property_values() {
        let text = r"<?php
namespace App;
use Lib\Child;
$class = Child::class;
$class::$current->label();
Child::$current->label();
";
        let mut server = test_server(text);
        server.open_document(
            "/virtual/library.php".into(),
            1,
            r"<?php
namespace Lib;
class Item { public function label(): string {} }
/** @template T */
class Base {
    /** @var T */
    public static object $current;
    public Item $instance;
}
/** @extends Base<Item> */
class Child extends Base {}
"
            .into(),
        );
        for needle in ["$class::$current->", "Child::$current->"] {
            let items = complete(&server, text, needle, 0);
            assert!(labels(&items).contains(&"label"), "{needle}");
        }
    }

    #[test]
    fn completes_template_mixin_members_on_variables_calls_and_properties() {
        let text = r"<?php
class User { public function displayName(): string {} }
/**
 * @template Item
 * @mixin Item
 */
class Proxy { public function active(): bool {} }
/** @return Proxy<User> */
function createProxy() { return new Proxy(); }
/** @property-read Proxy<User> $users */
class Registry {}
/** @param Proxy<User> $proxy */
function inspect(Proxy $proxy, Registry $registry) {
    $proxy->displayName();
    createProxy()->displayName();
    $registry->users->displayName();
    $copy = $proxy;
    $copy?->displayName();
}
";
        let server = test_server(text);
        for needle in ["$proxy->", "createProxy()->", "->users->", "$copy?->"] {
            let items = complete(&server, text, needle, 0);
            assert!(
                labels(&items).contains(&"displayName"),
                "{needle}: {items:?}"
            );
            assert!(labels(&items).contains(&"active"), "{needle}: {items:?}");
        }
    }

    #[test]
    fn completes_inherited_documented_readable_properties() {
        let text = r"<?php
/**
 * @property-read string $item
 * @property-write string $hidden
 */
class Base {}
class Child extends Base {}
function show(Child $child) { $child->item; Child::$item; }
";
        let server = test_server(text);
        assert_eq!(labels(&complete(&server, text, "$child->", 0)), ["item"]);
        assert!(!labels(&complete(&server, text, "Child::$", 0)).contains(&"item"));
    }

    #[test]
    fn resolves_builtin_manual_without_changing_the_completion_edit() {
        let text = "<?php strlen('x');";
        let mut server = test_server(text);
        let items = complete(&server, text, "strl", 0);
        let item = items.iter().find(|item| item.label == "strlen").unwrap();
        let request = lsp_server::Request::new(1.into(), "completionItem/resolve".into(), item);
        let response = handle(&mut server, &request).unwrap();
        let resolved: CompletionItem =
            serde_json::from_value(response.response_result.unwrap()).unwrap();
        assert_eq!(resolved.text_edit, item.text_edit);
        let Some(Documentation::MarkupContent(doc)) = resolved.documentation else {
            panic!("missing manual")
        };
        assert!(
            doc.value
                .contains("[PHP manual](https://www.php.net/manual/en/function.strlen.php)")
        );
    }

    #[test]
    fn completes_dom_selectors_without_replacing_surrounding_selector_text() {
        let source = r#"<main id="content" class="card-grid"></main>
<script>document.querySelector('.wrapper > .caprev.active');
document.querySelectorAll("main#co");
document.querySelector('[data-value=.ca');
</script>"#;
        let server = test_server(source);
        let items = complete(&server, source, ".wrapper > .ca", 0);
        assert_eq!(labels(&items), ["card-grid"]);
        let Some(lsp_types::CompletionTextEdit::Edit(edit)) = &items[0].text_edit else {
            panic!("missing edit")
        };
        let doc = Document::new("/example.php".into(), 1, source.into());
        assert_eq!(
            &source[doc.offset(edit.range.start)..doc.offset(edit.range.end)],
            "caprev"
        );
        assert_eq!(
            labels(&complete(&server, source, "main#co", 0)),
            ["content"]
        );
        assert!(complete(&server, source, "[data-value=.ca", 0).is_empty());
    }

    #[test]
    fn completes_static_html_ids_in_javascript_calls() {
        let source = r#"<div id="main"></div><div id="<?= $dynamic ?>"></div>
<script>document.getElementById('maold'); // document.getElementById('ma
const s = "document.getElementById('ma";</script>"#;
        let server = test_server(source);
        let items = complete(&server, source, "getElementById('ma", 0);
        assert_eq!(labels(&items), ["main"]);
        let Some(lsp_types::CompletionTextEdit::Edit(edit)) = &items[0].text_edit else {
            panic!("missing edit")
        };
        let doc = Document::new("/example.php".into(), 1, source.into());
        assert_eq!(
            &source[doc.offset(edit.range.start)..doc.offset(edit.range.end)],
            "maold"
        );
        assert!(complete(&server, source, "// document.getElementById('ma", 0).is_empty());
        assert!(
            complete(
                &server,
                source,
                r#"const s = "document.getElementById('ma"#,
                0
            )
            .is_empty()
        );
    }

    #[test]
    fn completes_javascript_only_in_static_script_code() {
        let source = r#"<?php echo 1; ?><script type="module">document.querySel</script><script>const x = fet</script>"#;
        let server = test_server(source);
        assert!(
            labels(&complete(&server, source, "document.querySel", 0)).contains(&"querySelector")
        );
        assert!(labels(&complete(&server, source, "x = fet", 0)).contains(&"fetch"));
        for source in [
            "<script>// fet",
            "<script>/* fet",
            "<script>const value = 'fet",
            "<script type='application/json'>fet",
            "<script type='<?= $type ?>'>fet",
            "<script>// <?= $value ?> fet",
            "<script><?= $prefix ?>fet",
            "<script><?= $prefix ?>document.querySel",
        ] {
            let server = test_server(source);
            assert!(complete(&server, source, source, 0).is_empty(), "{source}");
        }
        let source = "<script>const x = fetold<?= $suffix ?>";
        assert!(complete(&test_server(source), source, "fet", 0).is_empty());
    }

    #[test]
    fn completes_css_selectors_from_static_template_attributes() {
        let source = r#"<style>.ca {} @media screen { #ma {} }</style>
<!-- <div class="caption"> -->
<div class="card card_title <?= $suffix ?>"></div>
<div class="card card-grid" id="main"></div><?php echo 1; ?>"#;
        let server = test_server(source);
        assert_eq!(
            labels(&complete(&server, source, ".ca", 0)),
            [".card", ".card-grid", ".card_title"]
        );
        assert_eq!(labels(&complete(&server, source, "#ma", 0)), ["#main"]);
    }

    #[test]
    fn completes_css_in_style_blocks_and_attributes() {
        let source = r#"<style>.card { dis }</style><div style="display: gr"></div>"#;
        let server = test_server(source);
        assert!(labels(&complete(&server, source, ".card { dis", 0)).contains(&"display"));
        assert!(labels(&complete(&server, source, "display: gr", 0)).contains(&"grid"));
        for source in [
            "<style>/* .card { dis",
            "<style>.card { content: 'dis",
            "<style>.card { display: <?= $display ?>gr",
            "<style type='<?= $type ?>'>.card { dis",
            "<script>let a = 'dis",
        ] {
            let server = test_server(source);
            assert!(complete(&server, source, source, 0).is_empty(), "{source}");
        }
    }

    #[test]
    fn embedded_completion_uses_written_fragments_around_php() {
        let source = r#"<main id="panel" class="card <?= $extra ?> item-<?= $id ?>"></main>
<style>
.card { wid-old: 1px; color: <?= $color ?? '}); /*' ?>; dis-old: grid; }
.ca-old {}
</style>
<div style="color: <?= $color ?>; display: gr-old"></div>
<script>
window.fetOld; const value = <?= $value ?? "')/*" ?>;
document.querySelOld('');
document.querySelector('.caOld');
document.getElementById('paOld');
document.querySelector('.<?= $selector ?>ca');
</script>"#;
        let server = test_server(source);
        let doc = Document::new("/example.php".into(), 1, source.into());
        for (needle, expected, replaced) in [
            (".card { wid", "width", "wid-old"),
            ("; dis", "display", "dis-old"),
            ("}\n.ca", ".card", "ca-old"),
            ("display: gr", "grid", "gr-old"),
            ("window.fet", "fetch", "fetOld"),
            ("document.querySel", "querySelector", "querySelOld"),
            ("querySelector('.ca", "card", "caOld"),
            ("getElementById('pa", "panel", "paOld"),
        ] {
            let results = complete(&server, source, needle, 0);
            let item = results
                .iter()
                .find(|item| item.label == expected)
                .unwrap_or_else(|| panic!("{needle}: {results:?}"));
            let Some(lsp_types::CompletionTextEdit::Edit(edit)) = &item.text_edit else {
                panic!("missing edit for {needle}");
            };
            let start = doc.offset(edit.range.start);
            let end = doc.offset(edit.range.end);
            assert_eq!(&source[start..end], replaced, "{needle}");
            assert!(!edit.new_text.contains("<?"));
        }
        assert!(complete(&server, source, "?>ca", 0).is_empty());
    }

    #[test]
    fn embedded_completion_preserves_known_echo_prefixes() {
        let text = r#"<main id="panel" class="card">🚀</main>
<style>.<?= 'c' ?>a-old { display: <?= 'gr' ?>i-old; }</style>
<div style="display: <?= ("g" . "r") ?>i-inline"></div>
<script>
const banner = '🚀'; <?= 'document' ?>.querySelOld('');
document.<?= 'query' ?>SelOld('');
document.getElementById('<?= 'pa' ?>nOld');
document.querySelector('.c<?= 'a' ?>rOld');
document.getElementById('pa<?= $unknown ?>nOld');
document.querySelector('.<?= 'ca' ?>r"#;
        let text = text.replace('\n', "\r\n");
        let server = test_server(&text);
        let doc = Document::new("/example.php".into(), 1, text.clone());
        for (needle, label, replaced, replacement) in [
            ("?>a", ".card", "a-old", "ard"),
            ("'gr' ?>i", "grid", "i-old", "id"),
            ("\"r\") ?>i", "grid", "i-inline", "id"),
            (
                "?>.querySel",
                "querySelector",
                "querySelOld",
                "querySelector",
            ),
            ("?>Sel", "querySelector", "SelOld", "Selector"),
            ("'pa' ?>n", "panel", "nOld", "nel"),
            ("'a' ?>r", "card", "rOld", "rd"),
            ("'ca' ?>r", "card", "r", "rd"),
        ] {
            let items = complete(&server, &text, needle, 0);
            let Some(lsp_types::CompletionTextEdit::Edit(edit)) = items
                .iter()
                .find(|item| item.label == label)
                .and_then(|item| item.text_edit.as_ref())
            else {
                panic!("{needle}: {items:?}");
            };
            assert_eq!(
                &text[doc.offset(edit.range.start)..doc.offset(edit.range.end)],
                replaced,
                "{needle}"
            );
            assert_eq!(edit.new_text, replacement, "{needle}");
        }
        assert!(complete(&server, &text, "$unknown ?>n", 0).is_empty());
    }

    #[test]
    fn completes_enumerated_html_values_without_replacing_quotes() {
        let text = r#"<form method="pold"><img loading=la><input type="ch<?= $suffix ?>">"#;
        let server = test_server(text);
        for (needle, value, replaced) in [
            (r#"method="p"#, "post", "pold"),
            ("loading=la", "lazy", "la"),
        ] {
            let items = complete(&server, text, needle, 0);
            let item = items.iter().find(|item| item.label == value).unwrap();
            let Some(lsp_types::CompletionTextEdit::Edit(edit)) = &item.text_edit else {
                panic!("missing edit")
            };
            let doc = Document::new("/example.php".into(), 1, text.into());
            assert_eq!(
                &text[doc.offset(edit.range.start)..doc.offset(edit.range.end)],
                replaced
            );
        }
        assert!(complete(&server, text, r#"type="c"#, 0).is_empty());
    }

    #[test]
    fn html_attributes_follow_the_active_tag() {
        for (source, wanted, excluded) in [
            ("<img ALT='text' ", "src", "alt"),
            ("<img alt=\"<?= $value ?>\" lo", "loading", "method"),
            ("<form me", "method", "media"),
        ] {
            let server = test_server(source);
            let items = complete(&server, source, source, 0);
            assert!(labels(&items).contains(&wanted), "{source}");
            assert!(!labels(&items).contains(&excluded), "{source}");
        }
        for source in ["<img src=\"lo", "<img src=lo", "<!-- <img lo"] {
            let server = test_server(source);
            assert!(complete(&server, source, source, 0).is_empty(), "{source}");
        }
    }

    #[test]
    fn closing_tags_observe_optional_end_tags_and_nested_boundaries() {
        for (text, expected) in [
            ("<ul><li><span>one<li>two</", &["li", "ul"][..]),
            ("<p>text<hr></", &[][..]),
            (
                "<table><tbody><tr><td>one<th>two</",
                &["th", "tr", "tbody", "table"][..],
            ),
            ("<ul><li><ul><li>x</li></ul></", &["li", "ul"][..]),
            (
                "<select><optgroup><option>x<optgroup></",
                &["optgroup", "select"][..],
            ),
        ] {
            let server = test_server(text);
            assert_eq!(
                labels(&complete(&server, text, text, 0)),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn closing_html_tags_follow_open_elements_across_php() {
        let text = "<section><p>done</p><img><div><?= $value ?></";
        let server = test_server(text);
        assert_eq!(
            labels(&complete(&server, text, text, 0)),
            ["div", "section"]
        );
        let text = "<div><script>fetch('x');</scr";
        let server = test_server(text);
        assert_eq!(labels(&complete(&server, text, text, 0)), ["script"]);
        let text = "<div><script>fetch('x');</script></";
        let server = test_server(text);
        assert_eq!(labels(&complete(&server, text, text, 0)), ["div"]);
    }

    #[test]
    fn html_tag_completion_respects_template_context() {
        for (source, expected) in [
            ("<?php echo 1; ?><di", true),
            ("<DIV><DI", true),
            ("<!-- <di", false),
            ("<script>const x = '<di", false),
            ("<div data-value='<di", false),
            ("<textarea><di", false),
        ] {
            let server = test_server(source);
            assert_eq!(
                labels(&complete(&server, source, source, 0)).contains(&"div"),
                expected,
                "{source}"
            );
        }
    }

    #[test]
    fn template_return_binds_nested_generic_arguments() {
        let source = r"<?php
$items = \Lib\load();
$result = \Lib\first(values: $items);
$result[0]->run();
";
        let mut server = test_server(source);
        let library = PathBuf::from("/virtual/nested-template.php");
        server.open_document(
            library.clone(),
            1,
            r"<?php namespace Lib;
class Item { public function run(): void {} }
/** @return list<list<Item>> */
function load(): array { return []; }
/**
 * @template T
 * @param list<list<T>> $values
 * @return list<T>
 */
function first(array $values): array { return $values[0]; }
"
            .into(),
        );
        let path = std::path::Path::new("/virtual/completion.php");
        let target =
            crate::features::references::target_at(&server, path, source.rfind("run()").unwrap())
                .unwrap();
        assert_eq!(
            crate::features::references::declaration_hits(&server, &target)[0].path,
            library
        );
    }

    #[test]
    fn template_bound_checks_project_inheritance() {
        let source = r"<?php
$yes = \Lib\make(\Lib\Child::class);
$yes->child();
$no = \Lib\make(\Lib\Other::class);
$no->other();
";
        let mut server = test_server(source);
        server.open_document(
            PathBuf::from("/virtual/bounds.php"),
            1,
            r"<?php namespace Lib;
interface Contract {}
class Child implements Contract { function child() {} }
class Other { function other() {} }
/**
 * @template T of Contract
 * @param class-string<T> $type
 * @return T
 */
function make(string $type): Contract { return new $type(); }
"
            .into(),
        );
        assert!(labels(&complete(&server, source, "$yes->", 0)).contains(&"child"));
        assert!(!labels(&complete(&server, source, "$no->", 0)).contains(&"other"));
    }

    #[test]
    fn class_string_factory_infers_the_named_argument_class() {
        let source = r"<?php
namespace App;
use Lib\Item as Model;
$object = \Lib\make(type: Model::class);
$object->run();
\Lib\make(Model::class)->run();
";
        let mut server = test_server(source);
        let library = PathBuf::from("/virtual/template-factory.php");
        server.open_document(
            library.clone(),
            1,
            r"<?php namespace Lib;
class Item { public function run(): void {} }
/**
 * @template T of object
 * @param class-string<T> $type
 * @return T
 */
function make(string $type): object { return new $type(); }
"
            .into(),
        );
        assert!(labels(&complete(&server, source, "$object->", 0)).contains(&"run"));
        assert!(labels(&complete(&server, source, "make(Model::class)->", 0)).contains(&"run"));
        let path = std::path::Path::new("/virtual/completion.php");
        let target =
            crate::features::references::target_at(&server, path, source.rfind("run()").unwrap())
                .unwrap();
        assert_eq!(
            crate::features::references::declaration_hits(&server, &target)[0].path,
            library
        );
    }

    #[test]
    fn array_shape_reads_select_the_literal_field_across_files() {
        let source = r"<?php
$data = \Lib\load();
$user = $data['account:id']['user'];
$user->run();
$data['account:id']['user']->run();
";
        let mut server = test_server(source);
        let library = PathBuf::from("/virtual/shape-library.php");
        server.open_document(
            library.clone(),
            1,
            r#"<?php namespace Lib;
class User { public function run(): void {} }
/** @return array{'account:id': array{user?: User}, count: int} */
function load(): array { return []; }
"#
            .into(),
        );
        assert!(labels(&complete(&server, source, "$user->", 0)).contains(&"run"));
        let path = std::path::Path::new("/virtual/completion.php");
        let target =
            crate::features::references::target_at(&server, path, source.rfind("run()").unwrap())
                .unwrap();
        assert_eq!(
            crate::features::references::declaration_hits(&server, &target)[0].path,
            library
        );
    }

    #[test]
    fn foreach_value_uses_cross_file_iterable_return() {
        let source = r"<?php foreach (\Lib\load() as $key => $item) { $item->run(); }";
        let mut server = test_server(source);
        server.open_document(
            PathBuf::from("/virtual/iterable.php"),
            1,
            r"<?php namespace Lib;
class Item { public function run(): void {} }
/** @return iterable<string, Item> */
function load(): iterable { return []; }
"
            .into(),
        );
        assert!(labels(&complete(&server, source, "$item->", 0)).contains(&"run"));
        let analysis = &server.analyses[std::path::Path::new("/virtual/completion.php")];
        let key = analysis
            .assignments
            .iter()
            .find(|assign| assign.var == "key")
            .unwrap();
        assert_eq!(
            types::resolve_value(&server.index, &key.ty),
            types::TypeRef::Scalar("string")
        );
    }

    #[test]
    fn generic_array_reads_resolve_across_files() {
        let source = r"<?php
namespace App;
$items = \Lib\load();
$item = $items['key'][0];
$item->run();
$items['key'][0]->run();
";
        let mut server = test_server(source);
        let library = PathBuf::from("/virtual/array-library.php");
        server.open_document(
            library.clone(),
            1,
            r"<?php namespace Lib;
class Item { public function run(): void {} }
/** @return array<string, list<Item>> */
function load(): array { return []; }
"
            .into(),
        );
        let items = complete(&server, source, "$item->", 0);
        assert!(labels(&items).contains(&"run"));
        let path = std::path::Path::new("/virtual/completion.php");
        let target =
            crate::features::references::target_at(&server, path, source.rfind("run()").unwrap())
                .unwrap();
        let hits = crate::features::references::declaration_hits(&server, &target);
        assert_eq!(hits[0].path, library);
    }

    #[test]
    fn mixin_members_complete_and_navigate_across_files() {
        let source = r"<?php
namespace App;
use Lib\Delegate as Backend;
/** @mixin Backend */
class Service { public function own(): void {} }
$service = new Service();
$service->run();
$service->own();
";
        let mut server = test_server(source);
        let delegate = PathBuf::from("/virtual/delegate.php");
        server.open_document(
            delegate.clone(),
            1,
            r"<?php namespace Lib;
            /** @mixin \App\Service */
            class Delegate extends Base {}
            class Base {
                public function run(): void {}
                public function own(): void {}
            }"
            .into(),
        );
        let items = complete(&server, source, "$service->", 0);
        assert_eq!(
            labels(&items)
                .iter()
                .filter(|label| **label == "own")
                .count(),
            1
        );
        assert!(labels(&items).contains(&"run"));
        let path = std::path::Path::new("/virtual/completion.php");
        for (call, expected) in [("run()", delegate.as_path()), ("own();", path)] {
            let offset = source.rfind(call).unwrap();
            let target = crate::features::references::target_at(&server, path, offset).unwrap();
            let hits = crate::features::references::declaration_hits(&server, &target);
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].path, expected);
        }
    }

    #[test]
    fn callback_results_keep_the_implicit_object_binding() {
        let text = r"<?php
/**
 * @template T
 * @param callable():T $callback
 * @return T
 */
function transform(callable $callback) { return $callback(); }
class Payload { function label(): string { return 'ok'; } }
class Owner {
    function payload(): Payload { return new Payload(); }
    function execute(): void {
        transform(fn () => $this->payload())->label();
        transform(function () { return $this->payload(); })->label();
        transform(static fn () => $this->payload())->label();
        transform(static fn () => transform(fn () => $this->payload()))->label();
    }
}
";
        let server = test_server(text);
        for needle in [
            "transform(fn () => $this->payload())->la",
            "transform(function () { return $this->payload(); })->la",
        ] {
            assert!(
                labels(&complete(&server, text, needle, 0)).contains(&"label"),
                "{needle}"
            );
        }
        assert!(
            complete(
                &server,
                text,
                "transform(static fn () => $this->payload())->la",
                0
            )
            .is_empty()
        );
        assert!(
            complete(
                &server,
                text,
                "transform(static fn () => transform(fn () => $this->payload()))->la",
                0
            )
            .is_empty()
        );
    }

    #[test]
    fn finally_replaces_pending_callback_returns_only_on_paths_that_exit() {
        let text = r"<?php
class First { function firstOnly(): void {} }
class Last { function lastOnly(): void {} }
function example(bool $branch): void {
    $overridden = function () {
        try { return new First(); }
        finally { return new Last(); }
    };
    $partial = function () use ($branch) {
        try { return new First(); }
        finally { if ($branch) { return new Last(); } }
    };
    $thrown = function () {
        try { return new First(); }
        finally { throw new RuntimeException(); }
    };
    $uncertain = function ($item) {
        try { $item = new Last(); }
        finally { return $item; }
    };
    $overridden()->firstOnly();
    $partial()->firstOnly();
    $thrown()->firstOnly();
    $uncertain(new First())->firstOnly();
}
";
        let server = test_server(text);
        for (needle, first, last) in [
            ("$overridden()->", false, true),
            ("$partial()->", true, true),
            ("$thrown()->", false, false),
            ("$uncertain(new First())->", false, false),
        ] {
            let items = complete(&server, text, needle, 0);
            let labels = labels(&items);
            assert_eq!(labels.contains(&"firstOnly"), first, "{needle}");
            assert_eq!(labels.contains(&"lastOnly"), last, "{needle}");
        }
    }

    #[test]
    fn callback_loops_keep_only_reachable_types_and_widen_repeated_writes() {
        let text = r"<?php
class First { function firstOnly(): void {} }
class Last { function lastOnly(): void {} }
function overwrite(&$item): int { $item = new Last(); return 0; }
function example(bool $run, bool $done): void {
    $dead = function ($item) {
        for (; false;) { echo 'unreachable'; }
        return $item;
    };
    $repeated = function ($item) use ($run, $done) {
        while ($run) {
            if ($done) { return $item; }
            $item = new Last();
        }
        return $item;
    };
    $forever = function () {
        try { while (true) {} }
        finally { return new Last(); }
    };
    $sideEffect = function ($item) {
        do { $ignored = overwrite($item); } while (false);
        return $item;
    };
    $sideEffect(new First())->firstOnly();
    $dead(new First())->firstOnly();
    $repeated(new First())->firstOnly();
    $forever()->lastOnly();
}
";
        let server = test_server(text);
        assert!(labels(&complete(&server, text, "$dead(new First())->", 0)).contains(&"firstOnly"));
        assert!(complete(&server, text, "$repeated(new First())->", 0).is_empty());
        assert!(complete(&server, text, "$forever()->", 0).is_empty());
        assert!(complete(&server, text, "$sideEffect(new First())->", 0).is_empty());
    }

    #[test]
    fn callback_foreach_keeps_the_empty_path_and_refuses_reference_bindings() {
        let text = r"<?php
class First { function firstOnly(): void {} }
class Last { function lastOnly(): void {} }
$sometimes = function ($items) {
    $entry = new First();
    foreach ($items as $entry) {}
    return $entry;
};
$byReference = function ($items) {
    foreach ($items as &$entry) { $entry = new Last(); }
    return $items[0];
};
$sometimes([new Last()])->firstOnly();
$byReference([new First()])->firstOnly();
";
        let server = test_server(text);
        let items = complete(&server, text, "$sometimes([new Last()])->", 0);
        let labels = labels(&items);
        assert!(labels.contains(&"firstOnly"));
        assert!(labels.contains(&"lastOnly"));
        assert!(complete(&server, text, "$byReference([new First()])->", 0).is_empty());
    }

    #[test]
    fn callback_switch_follows_entry_fallthrough_and_jump_paths() {
        let text = r"<?php
class First { function firstOnly(): void {} }
class Last { function lastOnly(): void {} }
function demo(bool $flag): void {
    $fallback = function ($first, $last) {
        switch (2) {
            case 1: return $last;
            default: $value = $first;
            case 3: break;
        }
        return $value;
    };
    $known = function ($first, $last) {
        switch (true) {
            default: return $last;
            case 0: return $last;
            case 'yes': return $first;
        }
    };
    $maybe = function ($first, $last) use ($flag) {
        $value = $first;
        switch ($flag) {
            case true:
                $value = $last;
                continue;
        }
        return $value;
    };
    $join = function ($first, $last) use ($flag) {
        $value = $first;
        switch (true) {
            case $flag: $value = $last;
            case true: return $value;
        }
    };
    $nested = function ($first, $last) {
        do {
            try {
                switch (1) { case 1: continue 2; }
                return $last;
            } finally {
                $value = $first;
            }
        } while (false);
        return $value;
    };
    $fallback(new First(), new Last())->firstOnly();
    $known(new First(), new Last())->firstOnly();
    $maybe(new First(), new Last())->firstOnly();
    $join(new First(), new Last())->firstOnly();
    $nested(new First(), new Last())->firstOnly();
}
";
        let server = test_server(text);
        for name in ["fallback", "known", "nested"] {
            let items = complete(
                &server,
                text,
                &format!("${name}(new First(), new Last())->"),
                0,
            );
            let actual = labels(&items);
            assert!(actual.contains(&"firstOnly"), "{name}: {actual:?}");
            assert!(!actual.contains(&"lastOnly"), "{name}: {actual:?}");
        }
        for name in ["maybe", "join"] {
            let items = complete(
                &server,
                text,
                &format!("${name}(new First(), new Last())->"),
                0,
            );
            let actual = labels(&items);
            assert!(
                actual.contains(&"firstOnly") && actual.contains(&"lastOnly"),
                "{name}: {actual:?}"
            );
        }
    }

    #[test]
    fn callback_loop_jumps_join_only_the_paths_that_reach_the_exit() {
        let text = r"<?php
class First { function firstOnly(): void {} }
class Last { function lastOnly(): void {} }
function demo(bool $flag): void {
    $split = function () use ($flag) {
        do {
            if ($flag) {
                $value = new First();
                continue;
            }
            $value = new Last();
            break;
        } while (false);
        return $value;
    };
    $cancelled = function () {
        do {
            try { break; }
            finally { throw new RuntimeException(); }
        } while (false);
        return new Last();
    };
    $split()->firstOnly();
    $cancelled()->lastOnly();
}
";
        let server = test_server(text);
        let items = complete(&server, text, "$split()->", 0);
        let labels = labels(&items);
        assert!(labels.contains(&"firstOnly"));
        assert!(labels.contains(&"lastOnly"));
        assert!(complete(&server, text, "$cancelled()->", 0).is_empty());
    }

    #[test]
    fn callback_foreach_recomputes_a_key_written_by_the_previous_binding() {
        let text = r"<?php
class First { function firstOnly(): void {} }
class Last { function lastOnly(): void {} }
$select = function ($first, $last) {
    $key = 'one';
    $row = ['one' => $first, 'two' => $last, 'next' => 'two'];
    foreach ([$row, $row] as [$key => $item, 'next' => $key]) {}
    return $item;
};
$select(new First(), new Last())->firstOnly();
";
        let server = test_server(text);
        let items = complete(&server, text, "$select(new First(), new Last())->", 0);
        assert!(!labels(&items).contains(&"firstOnly"));
    }

    #[test]
    fn closure_returns_freeze_value_captures_at_creation() {
        let text = r"<?php
final class First {
    function firstOnly(): void {}
}
final class Second {
    function secondOnly(): void {}
}
class Factory {
    function create(): First { return new First(); }
    function callbacks(): void {
        $local = new First();
        $arrow = fn () => $local;
        $closure = function () use ($local) { return $local; };
        $reference = function () use (&$local) { return $local; };
        $own = fn () => $this->create();
        $static = static fn () => $this->create();
        $local = new Second();
        $arrow()->firstOnly();
        $closure()->firstOnly();
        $own()->firstOnly();
        $reference()->secondOnly();
        $static()->firstOnly();
        $shadow = fn ($local) => $local;
        $shadow(new Second())->secondOnly();
    }
}
";
        let server = test_server(text);
        for needle in ["$arrow()->first", "$closure()->first", "$own()->first"] {
            assert!(
                labels(&complete(&server, text, needle, 0)).contains(&"firstOnly"),
                "{needle}"
            );
            assert!(!labels(&complete(&server, text, needle, 0)).contains(&"secondOnly"));
        }
        for needle in ["$reference()->second", "$static()->first"] {
            assert!(complete(&server, text, needle, 0).is_empty(), "{needle}");
        }
        assert!(
            labels(&complete(&server, text, "$shadow(new Second())->second", 0))
                .contains(&"secondOnly")
        );
    }

    #[test]
    fn closure_returns_follow_arguments_into_completion_and_definition() {
        let text = r"<?php
final class Result {
    public function readable(): int { return 1; }
}
final class Factory {
    public function make(): Result { return new Result(); }
}
$select = fn ($ignored, $value) => $value;
$alias = $select;
$assigned = $alias(value: new Result(), ignored: null);
$assigned->readable();
$alias(value: new Result(), ignored: null)->readable();
$alias(...['value' => new Result(), 'ignored' => null])->readable();
(fn ($value) => $value)(new Result())->readable();
$defaults = function ($value = new Result()) { return $value; };
$defaults()->readable();
$variadic = fn (...$values) => $values['wanted'];
$variadic(wanted: new Result())->readable();
$factory = fn ($value) => $value->make();
$factory(new Factory())->readable();
$failed = $alias(ignored: null);
$failed->readable();
";
        let server = test_server(text);
        let path = Path::new("/virtual/completion.php");
        let document = &server.documents[path];
        let expected = text.find("function readable").unwrap() + "function ".len();
        for needle in [
            "$assigned->readable",
            "$alias(value: new Result(), ignored: null)->readable",
            "$alias(...['value' => new Result(), 'ignored' => null])->readable",
            "(new Result())->readable",
            "$defaults()->readable",
            "$variadic(wanted: new Result())->readable",
            "$factory(new Factory())->readable",
        ] {
            let offset = text.find(needle).unwrap() + needle.len() - "readable".len();
            let items = completions(&server, path, document.position(offset + 4)).unwrap();
            assert!(
                labels(&items).contains(&"readable"),
                "{needle}: {:?}",
                labels(&items)
            );
            let target = crate::features::references::target_at(&server, path, offset).unwrap();
            let hits = crate::features::references::declaration_hits(&server, &target);
            assert_eq!(hits.len(), 1, "{needle}");
            assert_eq!(hits[0].span.start as usize, expected, "{needle}");
        }
        assert!(!labels(&complete(&server, text, "$failed->read", 0)).contains(&"readable"));
    }

    #[test]
    fn member_completion_walks_parents_and_traits() {
        let text = "<?php\nclass Base { public function base(): void {} }\ntrait T { public function fromTrait(): void {} }\nclass Child extends Base { use T; public function own(): void {} }\n$c = new Child();\n$c->own();\n";
        let server = test_server(text);
        let items = complete(&server, text, "$c->", 0);
        let labels = labels(&items);
        assert!(labels.contains(&"own"), "{labels:?}");
        assert!(labels.contains(&"base"), "{labels:?}");
        assert!(labels.contains(&"fromTrait"), "{labels:?}");
        assert_eq!(labels.iter().filter(|label| **label == "base").count(), 1);
    }

    #[test]
    fn member_completion_while_the_file_is_incomplete() {
        // Completion still has the receiver and class when the operator dangles.
        let text = "<?php\nclass T { public function run(): void {} public string $name; }\n$t = new T();\n$t->";
        let server = test_server(text);
        let items = complete(&server, text, "$t->", 0);
        let labels = labels(&items);
        assert!(labels.contains(&"run"), "{labels:?}");
        assert!(labels.contains(&"name"), "{labels:?}");
    }

    #[test]
    fn member_completion_respects_class_and_trait_visibility() {
        let text = r"<?php
trait Useful {
    private function pickTraitPrivate(): void {}
    public function pickOriginal(): void {}
}
class Base {
    use Useful { pickOriginal as private pickPrivateAlias; }
    private function pickPrivate(): void {}
    protected function pickProtected(): void {}
    public function pickPublic(): void {}
    function testBase(): void { $this->pickBase; }
}
class Child extends Base {
    function testChild(): void { $this->pickChild; }
}
$outside = new Child();
$outside->pickOutside;
";
        let server = test_server(text);
        let query = |name: &str| {
            let path = Path::new("/virtual/completion.php");
            let document = &server.documents[path];
            let offset = text.find(name).unwrap() + "->pick".len();
            let items = completions(&server, path, document.position(offset)).unwrap();
            items
                .into_iter()
                .map(|item| item.label)
                .collect::<HashSet<_>>()
        };
        assert_eq!(
            query("->pickBase"),
            [
                "pickOriginal",
                "pickPrivateAlias",
                "pickPrivate",
                "pickProtected",
                "pickPublic",
                "pickTraitPrivate"
            ]
            .map(str::to_owned)
            .into(),
        );
        assert_eq!(
            query("->pickChild"),
            ["pickOriginal", "pickProtected", "pickPublic"]
                .map(str::to_owned)
                .into(),
        );
        assert_eq!(
            query("->pickOutside"),
            ["pickOriginal", "pickPublic"].map(str::to_owned).into(),
        );
    }

    #[test]
    fn trait_visibility_changes_completion_and_preserves_navigation() {
        let text = r"<?php
trait Source {
    public function pickHidden(): void {}
    private function pickOpened(): void {}
    public function pickProtected(): void {}
}
trait Layer {
    use Source {
        pickHidden as private;
        pickOpened as public;
        pickProtected as protected;
        pickProtected as pickPublicCopy;
    }
}
class Owner {
    use Layer { pickProtected as pickProtectedCopy; }
    function own(): void { $this->pickHidden(); }
}
class Child extends Owner {
    function child(): void { $this->pickOpened(); }
}
class Replaces {
    use Source { pickHidden as private; }
    public function pickHidden(): void {}
}
$outside = new Child();
$outside->pickOpened();
$replacement = new Replaces();
$replacement->pickHidden();
";
        let server = test_server(text);
        let expect = |needle, names: &[&str]| {
            let items = complete(&server, text, needle, 0);
            let mut actual = labels(&items);
            actual.sort_unstable();
            assert_eq!(actual, names);
            items
        };
        let owner = expect(
            "$this->pick",
            &[
                "pickHidden",
                "pickOpened",
                "pickProtected",
                "pickProtectedCopy",
                "pickPublicCopy",
            ],
        );
        for (name, visibility) in [
            ("pickHidden", "private"),
            ("pickProtectedCopy", "protected"),
        ] {
            let item = owner.iter().find(|item| item.label == name).unwrap();
            assert_eq!(
                item.detail.as_deref(),
                Some(format!("{visibility} function {name}(): void").as_str())
            );
        }
        let child_offset = text.find("function child").unwrap();
        let path = Path::new("/virtual/completion.php");
        let child_member = child_offset + text[child_offset..].find("->pickOpened").unwrap();
        let child = completions(
            &server,
            path,
            server.documents[path].position(child_member + "->pick".len()),
        )
        .unwrap();
        let mut child_labels = labels(&child);
        child_labels.sort_unstable();
        assert_eq!(
            child_labels,
            [
                "pickOpened",
                "pickProtected",
                "pickProtectedCopy",
                "pickPublicCopy"
            ]
        );
        expect("$outside->pick", &["pickOpened", "pickPublicCopy"]);
        expect("$replacement->pickH", &["pickHidden"]);
        let definition = text.find("function pickHidden").unwrap() + "function ".len();
        for clause in [
            "pickHidden as private",
            "use Source { pickHidden as private",
        ] {
            let offset = text.find(clause).unwrap() + clause.find("pickHidden").unwrap();
            for target in [
                crate::features::references::target_at(&server, path, offset),
                crate::features::references::reference_target_at(&server, path, offset),
            ] {
                let target = target.unwrap();
                let hits = crate::features::references::declaration_hits(&server, &target);
                assert_eq!(hits.len(), 1);
                assert_eq!(hits[0].span.start as usize, definition);
            }
        }
    }

    #[test]
    fn static_property_completion_replaces_a_typed_dollar_and_suffix() {
        let text = r"<?php
class Store {
    public static string $value;
    public string $variant;
    public static function validate(): void {}
}
Store::$vSuffix;
";
        let server = test_server(text);
        let items = complete(&server, text, "Store::$v", 0);
        assert_eq!(labels(&items), ["value"]);
        let Some(CompletionTextEdit::Edit(edit)) = &items[0].text_edit else {
            panic!("expected a property replacement");
        };
        let document = Document::new("/virtual/completion.php".into(), 1, text.to_owned());
        assert_eq!(
            &text[document.offset(edit.range.start)..document.offset(edit.range.end)],
            "$vSuffix",
        );
        assert_eq!(edit.new_text, "$value");

        let broken = "<?php class Store { private string $hidden; public static string $name; public string $value; } Store::$";
        let server = test_server(broken);
        assert_eq!(labels(&complete(&server, broken, "Store::$", 0)), ["name"]);
    }

    #[test]
    fn static_operator_completion_tracks_the_compatible_object_binding() {
        let text = r"<?php
class Base {
    function probeInstance(): string { return 'instance'; }
    static function probeStatic(): string { return 'shared'; }
    public string $value { get => self::probeInstance(); }
    function active(): void {
        self::probeInstance(); // self
        Base::probeInstance(); // explicit
        $this::probeInstance(); // current object
        (fn() => self::probeInstance())();
        (static fn() => self::probeStatic())();
        (function() { self::probeInstance(); })();
        (static function() { self::probeStatic(); })();
        Child::probeStatic(); // descendant
        $target = Base::class;
        $target::probeInstance(); // class-string
        function nested(): void { Base::probeStatic(); }
    }
    static function inactive(): void {
        self::probeStatic(); // static method
        $this->probeInstance(); // unbound
    }
}
class Child extends Base {
    function child(): void { parent::probeInstance(); }
}
Base::probeStatic(); // global class
$value = new Base();
$value::probeStatic(); // global variable
$value->probeInstance();
";
        let server = test_server(text);
        let path = Path::new("/virtual/completion.php");
        let document = &server.documents[path];
        let instance_and_static = ["probeInstance", "probeStatic"];
        let static_only = ["probeStatic"];
        let check = |needle: &str, expected: &[&str]| {
            let start = text.find(needle).unwrap();
            let offset = start + needle.find("probe").unwrap() + "probe".len();
            let items = completions(&server, path, document.position(offset)).unwrap();
            let mut labels = labels(&items);
            labels.sort_unstable();
            assert_eq!(labels, expected, "{needle}");
        };
        for needle in [
            "get => self::probeInstance",
            "self::probeInstance(); // self",
            "Base::probeInstance(); // explicit",
            "$this::probeInstance",
            "fn() => self::probeInstance",
            "function() { self::probeInstance",
            "$target::probeInstance",
            "parent::probeInstance",
            "$value->probeInstance",
        ] {
            check(needle, &instance_and_static);
        }
        for needle in [
            "static fn() => self::probeStatic",
            "static function() { self::probeStatic",
            "Child::probeStatic",
            "function nested(): void { Base::probeStatic",
            "self::probeStatic(); // static method",
            "Base::probeStatic(); // global",
            "$value::probeStatic",
        ] {
            check(needle, &static_only);
        }
        check("$this->probeInstance(); // unbound", &[]);

        let broken = "<?php class A { function run() {} static function share() {} function active() { self::";
        let server = test_server(broken);
        let items = complete(&server, broken, "self::", 0);
        assert!(labels(&items).contains(&"run"));
        assert!(labels(&items).contains(&"share"));
    }

    #[test]
    fn static_member_completion_while_the_file_is_incomplete() {
        let text = "<?php\nclass T { public const KIND = 't'; public static function make(): void {} }\nT::";
        let server = test_server(text);
        let items = complete(&server, text, "T::", 0);
        let labels = labels(&items);
        assert!(labels.contains(&"KIND"), "{labels:?}");
        assert!(labels.contains(&"make"), "{labels:?}");
    }

    #[test]
    fn member_completion_filters_by_typed_prefix() {
        let text = "<?php\nclass A { public function run(): void {} public function other(): void {} }\n$a = new A();\n$a->run();\n";
        let server = test_server(text);
        let items = complete(&server, text, "$a->ru", 0);
        assert_eq!(labels(&items), ["run"]);
    }

    #[test]
    fn builtin_member_completion() {
        let text = "<?php\n$e = new Exception('x');\n$e->getMessage();\n";
        let server = test_server(text);
        let items = complete(&server, text, "$e->", 0);
        let labels = labels(&items);
        assert!(labels.contains(&"getMessage"), "{labels:?}");
    }

    #[test]
    fn variable_completion_after_dollar() {
        let text = "<?php\nfunction f() {\n    $alpha = 1;\n    $beta = 2;\n}\n";
        let server = test_server(text);
        let items = complete(&server, text, "$bet", 0);
        let labels = labels(&items);
        assert!(labels.contains(&"$beta"), "{labels:?}");
        assert!(!labels.contains(&"$alpha"), "{labels:?}");
    }

    #[test]
    fn general_completion_has_keywords_functions_and_classes() {
        let text = "<?php\nfunction localThing(): void {}\n";
        let server = test_server(text);
        let items = complete(&server, text, "}\n", 0);
        let labels = labels(&items);
        assert!(labels.contains(&"class"), "{labels:?}");
        assert!(labels.contains(&"Closure"), "{labels:?}");
        assert!(labels.contains(&"localThing"), "{labels:?}");
    }

    #[test]
    fn selective_completion_preserves_duplicate_spelling_and_builtin_precedence() {
        let source = "<?php
class GetFoobar {}
class GetFooBar {}
function getFoobar() {}
function getFooBar() {}
class datetimeimmutable {}
const FOO = 1;
const foo = 2;
new gfb();
gfb();
new dti();
foo();
";
        let server = test_server(source);
        assert!(!labels(&complete(&server, source, "new gfb", 0)).contains(&"GetFooBar"));
        assert!(!labels(&complete(&server, source, "\ngfb", 0)).contains(&"getFooBar"));
        assert!(!labels(&complete(&server, source, "new dti", 0)).contains(&"DateTimeImmutable"));
        let items = complete(&server, source, "\nfoo", 0);
        assert!(labels(&items).contains(&"FOO"));
        assert!(labels(&items).contains(&"foo"));

        let reversed = source
            .replace(
                "class GetFoobar {}\nclass GetFooBar {}",
                "class GetFooBar {}\nclass GetFoobar {}",
            )
            .replace(
                "function getFoobar() {}\nfunction getFooBar()",
                "function getFooBar() {}\nfunction getFoobar()",
            );
        let server = test_server(&reversed);
        assert!(labels(&complete(&server, &reversed, "new gfb", 0)).contains(&"GetFooBar"));
        assert!(labels(&complete(&server, &reversed, "\ngfb", 0)).contains(&"getFooBar"));
    }

    #[test]
    fn type_completion_after_new() {
        let text = "<?php\nclass Widget {}\n$w = new Widget();\n";
        let server = test_server(text);
        let items = complete(&server, text, "new Wid", 0);
        let labels = labels(&items);
        assert!(labels.contains(&"Widget"), "{labels:?}");
    }

    #[test]
    fn static_property_completion_adds_the_dollar() {
        let text = "<?php\nclass Service { public static string $exists = 'x'; public const VALUE = 1; public static function ok(): void {} }\necho Service::$";
        let server = test_server(text);
        let items = complete(&server, text, "Service::$", 0);
        let property = items
            .iter()
            .find(|item| item.label == "exists")
            .unwrap_or_else(|| panic!("static property completion: {:?}", labels(&items)));
        assert_eq!(inserted(property), "$exists");
        assert_eq!(labels(&items), ["exists"]);
        let items = complete(&server, text, "Service::", 0);
        let method = items.iter().find(|item| item.label == "ok").unwrap();
        assert_eq!(inserted(method), "ok");
    }

    #[test]
    fn resolve_returns_item_unchanged() {
        let item = item(
            "foo".to_owned(),
            CompletionItemKind::FUNCTION,
            Some("function foo()".to_owned()),
            None,
            "foo".to_owned(),
            Range::new(Position::new(0, 0), Position::new(0, 3)),
        );
        let value = serde_json::to_value(&item).unwrap();
        let parsed: CompletionItem = serde_json::from_value(value).unwrap();
        assert_eq!(parsed.label, "foo");
        assert_eq!(parsed.detail.as_deref(), Some("function foo()"));
    }

    #[test]
    fn prefix_matching() {
        assert!(matches_prefix("", "anything", "x\\anything"));
        assert!(matches_prefix("run", "run", "App\\run"));
        assert!(matches_prefix("app\\us", "User", "App\\User"));
        assert!(!matches_prefix("zzz", "User", "App\\User"));
        // camel/underscore initials
        assert!(matches_prefix("gfb", "getFooBar", "X\\getFooBar"));
        assert!(matches_prefix(
            "uc",
            "UserController",
            "App\\UserController"
        ));
        assert!(matches_prefix("gfb", "get_foo_bar", "X\\get_foo_bar"));
        assert!(!matches_prefix("gbz", "getFooBar", "X\\getFooBar"));
        assert!(matches_prefix("kernel", "Kernel", "Bench\\Kernel"));
        assert!(matches_prefix("δοκιμή", "Δοκιμή", "Bench\\Δοκιμή"));
        assert!(!matches_prefix("δοκιμή", "Km", "Bench\\Km"));
    }

    fn inserted(item: &CompletionItem) -> &str {
        match item.text_edit.as_ref() {
            Some(CompletionTextEdit::Edit(edit)) => &edit.new_text,
            _ => item.insert_text.as_deref().unwrap_or_default(),
        }
    }

    #[test]
    fn class_completion_imports_from_another_namespace() {
        let text =
            "<?php\nnamespace Vendor { class Service {} }\nnamespace App {\n    $x = new Ser;\n}\n";
        let server = test_server(text);
        let items = complete(&server, text, "new Ser", 0);
        let item = items
            .iter()
            .find(|item| item.label == "Service")
            .expect("Service completion");
        assert_eq!(inserted(item), "Service");
        let edits = item.additional_text_edits.as_ref().expect("import edit");
        assert_eq!(edits[0].new_text, "\nuse Vendor\\Service;");
        // Inserted inside the `namespace App {` block, not the first namespace.
        assert_eq!(edits[0].range.start.line, 2);
        assert!(edits[0].range.start == edits[0].range.end);
    }

    #[test]
    fn class_completion_imports_a_global_class_inside_a_namespace() {
        let text = "<?php\nnamespace App {\n    $x = new Exc;\n}\n";
        let server = test_server(text);
        let items = complete(&server, text, "new Exc", 0);
        let item = items
            .iter()
            .find(|item| item.label == "Exception" && item.detail.as_deref() == Some("Exception"))
            .expect("Exception completion");
        let edits = item.additional_text_edits.as_ref().expect("import edit");
        assert_eq!(edits[0].new_text, "\nuse Exception;");
    }

    #[test]
    fn class_completion_keeps_same_namespace_names_short() {
        let text = "<?php\nnamespace App {\n    class Service {}\n    $x = new Ser;\n}\n";
        let server = test_server(text);
        let items = complete(&server, text, "new Ser", 0);
        let item = items
            .iter()
            .find(|item| item.label == "Service")
            .expect("Service completion");
        assert_eq!(inserted(item), "Service");
        assert!(item.additional_text_edits.is_none());
    }

    #[test]
    fn class_completion_qualifies_when_the_short_name_is_taken() {
        let text = "<?php\nnamespace Vendor { class Service {} }\nnamespace App {\n    use Other\\Service;\n    $x = new Ser;\n}\n";
        let server = test_server(text);
        let items = complete(&server, text, "new Ser", 0);
        let item = items
            .iter()
            .find(|item| item.label == "Vendor\\Service")
            .expect("qualified completion");
        assert_eq!(inserted(item), "\\Vendor\\Service");
        assert!(item.additional_text_edits.is_none());
    }

    #[test]
    fn class_completion_respects_an_existing_import() {
        let text = "<?php\nnamespace Vendor { class Service {} }\nnamespace App {\n    use Vendor\\Service;\n    $x = new Ser;\n}\n";
        let server = test_server(text);
        let items = complete(&server, text, "new Ser", 0);
        let item = items
            .iter()
            .find(|item| item.label == "Service")
            .expect("Service completion");
        assert_eq!(inserted(item), "Service");
        assert!(item.additional_text_edits.is_none());
    }

    #[test]
    fn namespace_prefixes_are_derived() {
        let mut prefixes = HashSet::new();
        collect_namespaces("App\\Service\\Client", &mut prefixes);
        assert!(prefixes.contains("App"));
        assert!(prefixes.contains("App\\Service"));
        assert!(!prefixes.contains("App\\Service\\Client"));
    }

    #[test]
    fn cross_file_factory_returns_resolve_in_the_declaration_namespace() {
        let source = r"<?php
namespace App;
use function Library\make;
$x = make();
$x->save();
make()->save();
";
        let factory = PathBuf::from("/virtual/factory.php");
        let mut server = test_server(source);
        assert!(complete(&server, source, "$x->", 0).is_empty());
        server.open_document(
            factory.clone(),
            1,
            r"<?php
namespace Library;
use Models\Profile as Result;
/** @return Result */
function make() {}
namespace Models;
class Profile { public function save(): void {} }
class Other { public function archive(): void {} }
"
            .to_owned(),
        );
        for needle in ["$x->", "\nmake()->"] {
            let items = complete(&server, source, needle, 0);
            assert!(labels(&items).contains(&"save"), "{items:?}");
        }
        server.open_document(
            factory,
            2,
            r"<?php
namespace Library;
use Models\Other as Result;
/** @return \Models\Profile */
function make(): Result {}
namespace Models;
class Profile { public function save(): void {} }
class Other { public function archive(): void {} }
"
            .to_owned(),
        );
        let items = complete(&server, source, "$x->", 0);
        assert_eq!(labels(&items), ["archive"]);
    }

    #[test]
    fn call_result_receiver() {
        let text = "<?php\nclass Profile { public function save(): void {} }\nclass User { public function profile(): Profile {} }\n$user = new User();\n$user->profile()->save();\n";
        let server = test_server(text);
        let items = complete(&server, text, "$user->profile()->", 0);
        assert!(labels(&items).contains(&"save"), "{:?}", labels(&items));
    }

    #[test]
    fn import_insertion_respects_namespace_and_aliases() {
        let analyze = |source: &str| crate::analysis::analyze(source.as_bytes(), true);

        // A class in the cursor's own namespace needs no import.
        let source = "<?php\nnamespace App;\nnew Service();\n";
        let analysis = analyze(source);
        let offset = source.find("new Service").unwrap() + 4;
        assert!(matches!(
            Imports::new(&analysis, source, offset).insertion("App\\Service"),
            ClassInsertion::Short
        ));

        // An import in the same section shadows the namespace rule.
        let source = "<?php\nnamespace App;\nuse Other\\Service;\nnew Service();\n";
        let analysis = analyze(source);
        let offset = source.find("new Service").unwrap() + 4;
        assert!(matches!(
            Imports::new(&analysis, source, offset).insertion("App\\Service"),
            ClassInsertion::Qualified
        ));

        // An import from a sibling namespace section does not.
        let source = "<?php\nnamespace A;\nuse Other\\Service;\nnamespace B;\nnew Service();\n";
        let analysis = analyze(source);
        let offset = source.find("new Service").unwrap() + 4;
        assert!(matches!(
            Imports::new(&analysis, source, offset).insertion("Vendor\\Service"),
            ClassInsertion::Imported
        ));
    }

    #[test]
    fn new_receiver() {
        let text =
            "<?php\nclass Fresh { public function touch(): void {} }\nnew Fresh()->touch();\n";
        let server = test_server(text);
        let items = complete(&server, text, "new Fresh()->", 0);
        assert!(labels(&items).contains(&"touch"), "{:?}", labels(&items));
    }
}
