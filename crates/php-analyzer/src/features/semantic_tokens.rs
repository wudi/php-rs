//! Semantic token legend.
//!
//! The indices in [`TokenType`] and [`Modifier`] are the wire encoding: an
//! encoded token names a type and a bit set of modifiers by index, so these
//! lists must never be reordered.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    Range, SemanticToken, SemanticTokenModifier, SemanticTokenType, SemanticTokens,
    SemanticTokensLegend, SemanticTokensParams, SemanticTokensRangeParams,
    SemanticTokensRangeResult, SemanticTokensResult, request as r,
};
use php_lexer::{Token, TokenKind};

use crate::analysis::resolve::name_text;
use crate::analysis::{CallTarget, DeclKind, FileAnalysis, MemberKind, RefKind};
use crate::document::LineIndex;
use crate::features::util::{self, MemberTarget};
use crate::features::{null, ok, params};
use crate::server::Server;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TokenType {
    Namespace,
    Type,
    Class,
    Interface,
    Enum,
    EnumMember,
    Function,
    Method,
    Property,
    Variable,
    Parameter,
    Keyword,
    Comment,
    String,
    Number,
    Operator,
    Decorator,
}

impl TokenType {
    pub const ALL: [TokenType; 17] = [
        TokenType::Namespace,
        TokenType::Type,
        TokenType::Class,
        TokenType::Interface,
        TokenType::Enum,
        TokenType::EnumMember,
        TokenType::Function,
        TokenType::Method,
        TokenType::Property,
        TokenType::Variable,
        TokenType::Parameter,
        TokenType::Keyword,
        TokenType::Comment,
        TokenType::String,
        TokenType::Number,
        TokenType::Operator,
        TokenType::Decorator,
    ];

    pub const fn index(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Modifier {
    Declaration,
    Definition,
    Static,
    Readonly,
    Deprecated,
    DefaultLibrary,
}

impl Modifier {
    pub const ALL: [Modifier; 6] = [
        Modifier::Declaration,
        Modifier::Definition,
        Modifier::Static,
        Modifier::Readonly,
        Modifier::Deprecated,
        Modifier::DefaultLibrary,
    ];

    pub const fn bit(self) -> u32 {
        1 << (self as u32)
    }
}

#[derive(Clone, Copy, Default)]
pub struct Modifiers(pub u32);

impl Modifiers {
    pub const fn new() -> Self {
        Self(0)
    }

    pub const fn with(mut self, modifier: Modifier) -> Self {
        self.0 |= modifier.bit();
        self
    }
}

pub fn legend() -> SemanticTokensLegend {
    let types = TokenType::ALL
        .iter()
        .map(|token_type| SemanticTokenType::new(token_name(*token_type)))
        .collect();
    let modifiers = Modifier::ALL
        .iter()
        .map(|modifier| SemanticTokenModifier::new(modifier_name(*modifier)))
        .collect();
    SemanticTokensLegend {
        token_types: types,
        token_modifiers: modifiers,
    }
}

fn token_name(token_type: TokenType) -> &'static str {
    match token_type {
        TokenType::Namespace => "namespace",
        TokenType::Type => "type",
        TokenType::Class => "class",
        TokenType::Interface => "interface",
        TokenType::Enum => "enum",
        TokenType::EnumMember => "enumMember",
        TokenType::Function => "function",
        TokenType::Method => "method",
        TokenType::Property => "property",
        TokenType::Variable => "variable",
        TokenType::Parameter => "parameter",
        TokenType::Keyword => "keyword",
        TokenType::Comment => "comment",
        TokenType::String => "string",
        TokenType::Number => "number",
        TokenType::Operator => "operator",
        TokenType::Decorator => "decorator",
    }
}

fn modifier_name(modifier: Modifier) -> &'static str {
    match modifier {
        Modifier::Declaration => "declaration",
        Modifier::Definition => "definition",
        Modifier::Static => "static",
        Modifier::Readonly => "readonly",
        Modifier::Deprecated => "deprecated",
        Modifier::DefaultLibrary => "defaultLibrary",
    }
}

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    if request.method == r::SemanticTokensFullRequest::METHOD {
        let Some(input): Option<SemanticTokensParams> = params(request) else {
            return Some(null(request));
        };
        let Some(path) = server.path_for(&input.text_document.uri) else {
            return Some(ok(request, SemanticTokens::default()));
        };
        let result = tokens(server, &path, None);
        return Some(ok(request, SemanticTokensResult::Tokens(result)));
    }
    if request.method == r::SemanticTokensRangeRequest::METHOD {
        let Some(input): Option<SemanticTokensRangeParams> = params(request) else {
            return Some(null(request));
        };
        let Some(path) = server.path_for(&input.text_document.uri) else {
            return Some(ok(request, SemanticTokens::default()));
        };
        let result = tokens(server, &path, Some(input.range));
        return Some(ok(request, SemanticTokensRangeResult::Tokens(result)));
    }
    None
}

/// One classified piece of source, before delta encoding.
#[derive(Clone, Copy, Debug)]
pub struct RawToken {
    start: usize,
    end: usize,
    line: u32,
    character: u32,
    length: u32,
    token_type: u32,
    modifiers: u32,
}

fn tokens(server: &Server, path: &Path, range: Option<Range>) -> SemanticTokens {
    let (Some(document), Some(analysis)) = (server.documents.get(path), server.analyses.get(path))
    else {
        return SemanticTokens::default();
    };
    let text = &document.text;
    let lines = LineIndex::new(text);
    let (from, to) = match range {
        Some(range) => (document.offset(range.start), document.offset(range.end)),
        None => (0, text.len()),
    };

    let raw = server.semantic_raw(path, document.version, || {
        raw_tokens(server, analysis, text, &lines)
    });
    let mut raw: Vec<RawToken> = raw
        .into_iter()
        .filter(|entry| entry.end > from && entry.start < to)
        .collect();
    raw.sort_by_key(|entry| (entry.line, entry.character, entry.start));
    SemanticTokens {
        result_id: None,
        data: encode(raw),
    }
}

/// Classifies the whole document; the result is cached in the server.
fn raw_tokens(
    server: &Server,
    analysis: &FileAnalysis,
    text: &str,
    lines: &LineIndex,
) -> Vec<RawToken> {
    let parameters = parameter_spans(&analysis.tokens);
    let map = token_map(server, analysis, &parameters);
    let mut raw = Vec::new();
    for token in &analysis.tokens {
        if util::is_name_token(token.kind)
            && php_lexer::qualified_name_has_trivia(token.text(text.as_bytes()))
        {
            let style = map
                .get(&token.start)
                .map(|&(_, ty, modifiers)| (ty, modifiers));
            for part in php_lexer::qualified_name_parts(token.text(text.as_bytes())) {
                let style = match part.kind {
                    TokenKind::Whitespace => continue,
                    TokenKind::Comment | TokenKind::DocComment => Some((TokenType::Comment, 0)),
                    _ => style,
                };
                if let Some((ty, modifiers)) = style {
                    push_span(
                        &mut raw,
                        lines,
                        text,
                        token.start + part.start,
                        token.start + part.end,
                        ty,
                        modifiers,
                    );
                }
            }
            continue;
        }
        let (token_type, modifiers, end) = match map.get(&token.start) {
            Some(&(end, token_type, modifiers)) => (token_type, modifiers, end),
            None => match classify(&token.kind) {
                Some(token_type) => {
                    let modifiers = if parameters.contains(&token.start) {
                        Modifiers::new().with(Modifier::Declaration).0
                    } else {
                        0
                    };
                    (token_type, modifiers, token.end)
                }
                None => continue,
            },
        };
        if end > token.start {
            push_span(
                &mut raw,
                lines,
                text,
                token.start,
                end,
                token_type,
                modifiers,
            );
        }
    }
    raw
}

/// Delta-encodes sorted entries from the start of the document.
fn encode(raw: Vec<RawToken>) -> Vec<SemanticToken> {
    let mut data = Vec::with_capacity(raw.len());
    let (mut previous_line, mut previous_character) = (0, 0);
    for entry in raw {
        let delta_line = entry.line - previous_line;
        let delta_start = if delta_line == 0 {
            entry.character - previous_character
        } else {
            entry.character
        };
        data.push(SemanticToken {
            delta_line,
            delta_start,
            length: entry.length,
            token_type: entry.token_type,
            token_modifiers_bitset: entry.modifiers,
        });
        previous_line = entry.line;
        previous_character = entry.character;
    }
    data
}

/// Splits `[start, end)` at line breaks, so a multi-line comment or string
/// becomes one token per line.
fn push_span(
    raw: &mut Vec<RawToken>,
    lines: &LineIndex,
    text: &str,
    start: usize,
    end: usize,
    token_type: TokenType,
    modifiers: u32,
) {
    let end = end.min(text.len());
    let mut offset = start.min(end);
    while offset < end {
        let segment_end = text[offset..end]
            .find('\n')
            .map_or(end, |index| offset + index);
        let mut content_end = segment_end;
        if content_end > offset && text.as_bytes().get(content_end - 1) == Some(&b'\r') {
            content_end -= 1;
        }
        if content_end > offset {
            let position = lines.position(text, offset);
            let length = text[offset..content_end]
                .chars()
                .map(|c| c.len_utf16() as u32)
                .sum();
            raw.push(RawToken {
                start: offset,
                end: content_end,
                line: position.line,
                character: position.character,
                length,
                token_type: token_type.index(),
                modifiers,
            });
        }
        offset = segment_end + 1;
    }
}

/// Start offsets of `$name` tokens inside a function-like parameter list.
fn parameter_spans(tokens: &[Token]) -> HashSet<usize> {
    let mut spans = HashSet::new();
    for (index, token) in tokens.iter().enumerate() {
        if !matches!(token.kind, TokenKind::Function | TokenKind::Fn) {
            continue;
        }
        let mut cursor = index + 1;
        while cursor < tokens.len() {
            match tokens[cursor].kind {
                TokenKind::Whitespace | TokenKind::Comment | TokenKind::DocComment => {
                    cursor += 1;
                }
                // `function &name(` and `fn &(`: skip the by-ref marker and name.
                TokenKind::Char(b'&')
                | TokenKind::AmpersandFollowedByVarOrVararg
                | TokenKind::AmpersandNotFollowedByVarOrVararg
                | TokenKind::String
                | TokenKind::NameQualified
                | TokenKind::NameFullyQualified
                | TokenKind::NameRelative => cursor += 1,
                TokenKind::Char(b'(') => break,
                // `use function Foo\bar;` and anything unexpected.
                _ => {
                    cursor = tokens.len();
                    break;
                }
            }
        }
        if cursor >= tokens.len() {
            continue;
        }
        let mut depth = 0i32;
        while cursor < tokens.len() {
            match tokens[cursor].kind {
                TokenKind::Char(b'(') | TokenKind::Char(b'[') | TokenKind::Char(b'{') => {
                    depth += 1;
                }
                TokenKind::Char(b')') | TokenKind::Char(b']') | TokenKind::Char(b'}') => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                TokenKind::Variable if depth == 1 => {
                    spans.insert(tokens[cursor].start);
                }
                _ => {}
            }
            cursor += 1;
        }
    }
    spans
}

fn token_map(
    server: &Server,
    analysis: &FileAnalysis,
    parameters: &HashSet<usize>,
) -> HashMap<usize, (usize, TokenType, u32)> {
    let mut map = HashMap::new();
    for decl in &analysis.decls {
        if decl.kind.is_class_like() && crate::analysis::is_anonymous_class(&decl.fqn) {
            continue;
        }
        let token_type = match decl.kind {
            DeclKind::Function => TokenType::Function,
            DeclKind::Method => TokenType::Method,
            DeclKind::Class | DeclKind::Trait => TokenType::Class,
            DeclKind::Interface => TokenType::Interface,
            DeclKind::Enum => TokenType::Enum,
            DeclKind::Property => TokenType::Property,
            DeclKind::EnumCase => TokenType::EnumMember,
            // The fixed legend has no constant token type; `property` is the
            // conventional fallback (as in other PHP language servers).
            DeclKind::ClassConst | DeclKind::Constant => TokenType::Property,
        };
        let modifiers = Modifiers::new().with(Modifier::Declaration).0;
        map.insert(
            decl.name_span.start as usize,
            (decl.name_span.end as usize, token_type, modifiers),
        );
    }
    for reference in &analysis.name_refs {
        let (token_type, modifiers) = match reference.kind {
            RefKind::Class => (class_reference_type(server, analysis, reference), 0),
            RefKind::Function => (TokenType::Function, 0),
            RefKind::Const => {
                let text = name_text(&reference.name);
                if matches!(
                    text.to_ascii_lowercase().as_str(),
                    "true" | "false" | "null"
                ) {
                    (
                        TokenType::Keyword,
                        Modifiers::new().with(Modifier::DefaultLibrary).0,
                    )
                } else {
                    // No constant token type in the legend; see the note above.
                    (TokenType::Property, 0)
                }
            }
        };
        map.insert(
            reference.name.span.start as usize,
            (reference.name.span.end as usize, token_type, modifiers),
        );
    }
    for reference in &analysis.member_refs {
        let token_type = match reference.kind {
            MemberKind::Method => TokenType::Method,
            MemberKind::Property => TokenType::Property,
            MemberKind::ClassConst => match util::member_target_for_ref(server, reference) {
                Some(MemberTarget::Project(location))
                    if matches!(
                        server.index.decl(&location).map(|decl| decl.kind),
                        Some(DeclKind::EnumCase)
                    ) =>
                {
                    TokenType::EnumMember
                }
                _ => TokenType::Property,
            },
        };
        map.insert(
            reference.span.start as usize,
            (reference.span.end as usize, token_type, 0),
        );
    }
    for call in &analysis.calls {
        let token_type = match &call.target {
            CallTarget::Function(_) => TokenType::Function,
            CallTarget::Callable(_) => continue,
            CallTarget::Method { .. } => TokenType::Method,
            CallTarget::Constructor { .. } => TokenType::Class,
            CallTarget::AnonymousConstructor { .. } => continue,
        };
        map.insert(
            call.span.start as usize,
            (call.span.end as usize, token_type, 0),
        );
    }
    for variable in &analysis.vars {
        let is_parameter = parameters.contains(&(variable.span.start as usize));
        let (token_type, modifiers) = if is_parameter {
            (
                TokenType::Parameter,
                Modifiers::new().with(Modifier::Declaration).0,
            )
        } else {
            (TokenType::Variable, 0)
        };
        map.insert(
            variable.span.start as usize,
            (variable.span.end as usize, token_type, modifiers),
        );
    }
    map
}

fn class_reference_type(
    server: &Server,
    analysis: &FileAnalysis,
    reference: &crate::analysis::NameRef,
) -> TokenType {
    if let Some(location) = util::class_target(server, analysis, &reference.name, reference.ctx) {
        return match server.index.decl(&location).map(|decl| decl.kind) {
            Some(DeclKind::Interface) => TokenType::Interface,
            Some(DeclKind::Enum) => TokenType::Enum,
            _ => TokenType::Class,
        };
    }
    let Some(context) = analysis.contexts.get(reference.ctx as usize) else {
        return TokenType::Class;
    };
    let fqn = context.class_name(&reference.name);
    match server.index.builtins.class(&fqn).map(|class| class.kind) {
        Some("interface") => TokenType::Interface,
        Some("enum") => TokenType::Enum,
        _ => TokenType::Class,
    }
}

/// Type for a token the analysis did not classify.
fn classify(kind: &TokenKind) -> Option<TokenType> {
    match kind {
        TokenKind::Comment | TokenKind::DocComment => Some(TokenType::Comment),
        TokenKind::Variable | TokenKind::StringVarname => Some(TokenType::Variable),
        TokenKind::ConstantEncapsedString
        | TokenKind::EncapsedAndWhitespace
        | TokenKind::StartHeredoc
        | TokenKind::EndHeredoc => Some(TokenType::String),
        TokenKind::LNumber | TokenKind::DNumber | TokenKind::NumString => Some(TokenType::Number),
        TokenKind::Attribute => Some(TokenType::Decorator),
        TokenKind::Whitespace
        | TokenKind::InlineHtml
        | TokenKind::BadCharacter
        | TokenKind::OpenTag
        | TokenKind::OpenTagWithEcho
        | TokenKind::CloseTag
        | TokenKind::String
        | TokenKind::NameQualified
        | TokenKind::NameFullyQualified
        | TokenKind::NameRelative => None,
        other if is_keyword(other) => Some(TokenType::Keyword),
        _ => Some(TokenType::Operator),
    }
}

fn is_keyword(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Include
            | TokenKind::IncludeOnce
            | TokenKind::Eval
            | TokenKind::Require
            | TokenKind::RequireOnce
            | TokenKind::LogicalOr
            | TokenKind::LogicalXor
            | TokenKind::LogicalAnd
            | TokenKind::Print
            | TokenKind::Yield
            | TokenKind::YieldFrom
            | TokenKind::Instanceof
            | TokenKind::New
            | TokenKind::Clone
            | TokenKind::Exit
            | TokenKind::If
            | TokenKind::Elseif
            | TokenKind::Else
            | TokenKind::Endif
            | TokenKind::Echo
            | TokenKind::Do
            | TokenKind::While
            | TokenKind::Endwhile
            | TokenKind::For
            | TokenKind::Endfor
            | TokenKind::Foreach
            | TokenKind::Endforeach
            | TokenKind::Declare
            | TokenKind::Enddeclare
            | TokenKind::As
            | TokenKind::Switch
            | TokenKind::Endswitch
            | TokenKind::Case
            | TokenKind::Default
            | TokenKind::Match
            | TokenKind::Break
            | TokenKind::Continue
            | TokenKind::Goto
            | TokenKind::Function
            | TokenKind::Fn
            | TokenKind::Const
            | TokenKind::Return
            | TokenKind::Try
            | TokenKind::Catch
            | TokenKind::Finally
            | TokenKind::Throw
            | TokenKind::Use
            | TokenKind::Insteadof
            | TokenKind::Global
            | TokenKind::Static
            | TokenKind::Abstract
            | TokenKind::Final
            | TokenKind::Private
            | TokenKind::Protected
            | TokenKind::Public
            | TokenKind::PrivateSet
            | TokenKind::ProtectedSet
            | TokenKind::PublicSet
            | TokenKind::Readonly
            | TokenKind::Var
            | TokenKind::Unset
            | TokenKind::Isset
            | TokenKind::Empty
            | TokenKind::HaltCompiler
            | TokenKind::Class
            | TokenKind::Trait
            | TokenKind::Interface
            | TokenKind::Enum
            | TokenKind::Extends
            | TokenKind::Implements
            | TokenKind::Namespace
            | TokenKind::List
            | TokenKind::Array
            | TokenKind::Callable
            | TokenKind::Line
            | TokenKind::File
            | TokenKind::Dir
            | TokenKind::ClassC
            | TokenKind::TraitC
            | TokenKind::MethodC
            | TokenKind::FuncC
            | TokenKind::PropertyC
            | TokenKind::NsC
            | TokenKind::IntCast
            | TokenKind::DoubleCast
            | TokenKind::StringCast
            | TokenKind::ArrayCast
            | TokenKind::ObjectCast
            | TokenKind::BoolCast
            | TokenKind::UnsetCast
            | TokenKind::VoidCast
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;

    fn raw(start: usize, end: usize, line: u32, character: u32, length: u32) -> RawToken {
        RawToken {
            start,
            end,
            line,
            character,
            length,
            token_type: TokenType::Variable.index(),
            modifiers: 0,
        }
    }

    fn wire(tokens: &[SemanticToken]) -> Vec<u32> {
        let mut data = Vec::new();
        for token in tokens {
            data.extend_from_slice(&[
                token.delta_line,
                token.delta_start,
                token.length,
                token.token_type,
                token.token_modifiers_bitset,
            ]);
        }
        data
    }

    #[test]
    fn the_raw_stream_is_cached_until_the_version_or_index_changes() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = crate::server::Server::new(connection, crate::config::Config::default());
        let path = std::path::PathBuf::from("cache.php");
        server.open_document(path.clone(), 1, "<?php\nclass Cached {}\n".to_owned());

        let first = server.semantic_raw(&path, 1, || {
            let analysis = server.analyses.get(&path).unwrap();
            let text = server.documents.get(&path).unwrap().text.clone();
            let lines = LineIndex::new(&text);
            raw_tokens(&server, analysis, &text, &lines)
        });
        assert!(!first.is_empty());
        let cached = server.semantic_raw(&path, 1, || panic!("served from cache"));
        assert_eq!(first.len(), cached.len());

        server.index.remove(&path);
        let rebuilt = server.semantic_raw(&path, 1, Vec::new);
        assert!(rebuilt.is_empty(), "an index change invalidates the cache");
    }

    #[test]
    fn delta_encoding_of_a_known_stream() {
        // `$a = 1;` at line 0, `foo()` at line 2.
        let stream = vec![raw(0, 2, 0, 0, 2), raw(5, 6, 0, 5, 1), raw(9, 12, 2, 0, 3)];
        assert_eq!(
            wire(&encode(stream)),
            vec![0, 0, 2, 9, 0, 0, 5, 1, 9, 0, 2, 0, 3, 9, 0]
        );
    }

    #[test]
    fn multi_line_span_is_split_per_line() {
        let text = "abc\ndef\n";
        let lines = LineIndex::new(text);
        let mut raw = Vec::new();
        push_span(&mut raw, &lines, text, 0, 7, TokenType::Comment, 0);
        assert_eq!(raw.len(), 2);
        assert_eq!((raw[0].line, raw[0].character, raw[0].length), (0, 0, 3));
        assert_eq!((raw[1].line, raw[1].character, raw[1].length), (1, 0, 3));
    }

    #[test]
    fn utf16_lengths_are_used() {
        let text = "é😀x";
        let lines = LineIndex::new(text);
        let mut raw = Vec::new();
        push_span(&mut raw, &lines, text, 0, text.len(), TokenType::String, 0);
        assert_eq!(raw.len(), 1);
        assert_eq!(raw[0].length, 4);
    }

    #[test]
    fn parameters_are_detected_in_declarations_and_closures() {
        let src = b"<?php function f($a, int $b = 1) {} $g = fn($c) => $c;";
        let analysis = analyze(src, true);
        let spans = parameter_spans(&analysis.tokens);
        let text = std::str::from_utf8(src).unwrap();
        let names: Vec<&str> = analysis
            .vars
            .iter()
            .filter(|var| spans.contains(&(var.span.start as usize)))
            .map(|var| &text[var.span.start as usize..var.span.end as usize])
            .collect();
        assert_eq!(names, ["$a", "$b", "$c"]);
    }

    #[test]
    fn analysis_names_map_to_semantic_types() {
        let src = b"<?php function f(int $x): int { return $x; } f(1);";
        let analysis = analyze(src, true);
        let parameters = parameter_spans(&analysis.tokens);
        let map = token_map(
            &Server::new(lsp_server::Connection::memory().0, Default::default()),
            &analysis,
            &parameters,
        );
        let function = analysis.decls.iter().find(|decl| decl.name == "f").unwrap();
        assert_eq!(
            map[&(function.name_span.start as usize)].1,
            TokenType::Function
        );
        assert!(map.values().any(|(_, kind, modifiers)| {
            *kind == TokenType::Parameter && *modifiers == Modifier::Declaration.bit()
        }));
    }

    #[test]
    fn full_document_encoding_is_ordered_and_covers_parameters() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = std::path::PathBuf::from("t.php");
        let source = "<?php\nfunction f(int $a): int { return $a; }\nf(1);\n";
        server.open_document(path.clone(), 1, source.to_owned());

        let result = tokens(&server, &path, None);
        let mut line = 0u32;
        let mut character = 0u32;
        let mut starts = Vec::new();
        for token in &result.data {
            line += token.delta_line;
            character = if token.delta_line == 0 {
                character + token.delta_start
            } else {
                token.delta_start
            };
            starts.push((line, character));
            assert!(token.length > 0);
        }
        assert!(starts.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(
            result
                .data
                .iter()
                .any(|token| token.token_type == TokenType::Parameter.index())
        );
        assert!(
            result
                .data
                .iter()
                .any(|token| token.token_type == TokenType::Function.index())
        );
    }
}
