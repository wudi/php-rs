//! PHP 8.5 parser: the `php-lexer` token stream feeds a Zend-derived yacc
//! grammar compiled by lrpar (`src/zend.y`, generated from
//! `Zend/zend_language_parser.y` with actions stripped). The generic parse
//! tree is then converted into a `php_ast` program in `tree.rs`.

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::LazyLock;

use lrlex::{DefaultLexeme, DefaultLexerTypes, LRLexError};
use lrpar::{Lexeme, Lexer, NonStreamingLexer};
use php_lexer::TokenKind as K;

lrpar::lrpar_mod!("zend.y");
lrpar::lrpar_mod!("zend_legacy.y");
include!(concat!(env!("OUT_DIR"), "/token_map.rs"));
include!(concat!(env!("OUT_DIR"), "/rule_map.rs"));
include!(concat!(env!("OUT_DIR"), "/err_table.rs"));

mod legacy_syntax;
pub mod lit;
mod token_roles;
pub(crate) mod tree;
mod versioned_syntax;

pub use token_roles::{FormattingSyntax, TokenRole};
pub use versioned_syntax::{SyntaxChange, VersionedSyntax};

use lit::Num;

/// Numeric literal token text -> expression.
pub(crate) fn build_num(src: &[u8], t: &[u8], line: u32, span: php_ast::Span) -> php_ast::Expr {
    let _ = src;
    let kind = match lit::parse_number(t) {
        Num::Int(v) => php_ast::ExprKind::Int(v),
        Num::Float(v) => php_ast::ExprKind::Float(v),
    };
    php_ast::Expr { kind, line, span }
}

/// `T_NUM_STRING` / `-T_NUM_STRING` array offset inside an interpolated string.
pub(crate) fn build_num_offset(t: &[u8], line: u32, span: php_ast::Span) -> php_ast::Expr {
    let negative = t.first() == Some(&b'-');
    let digits = if negative { &t[1..] } else { t };
    let canonical =
        digits == b"0" || (digits.first() != Some(&b'0') && digits.iter().all(u8::is_ascii_digit));
    if canonical
        && let Ok(v) = std::str::from_utf8(digits).unwrap().parse::<i64>()
        && !(negative && v == 0)
    {
        let v = if negative { -v } else { v };
        return php_ast::Expr {
            kind: php_ast::ExprKind::Int(v),
            line,
            span,
        };
    }
    php_ast::Expr {
        kind: php_ast::ExprKind::Str(t.to_vec()),
        line,
        span,
    }
}

/// A `'...'` / `"..."` constant string token (with optional `b` prefix).
pub(crate) fn build_const_string(
    src: &[u8],
    tok: &[u8],
    line: u32,
    span: php_ast::Span,
) -> php_ast::Expr {
    let _ = src;
    let raw = if matches!(tok.first(), Some(b'b' | b'B')) {
        &tok[1..]
    } else {
        tok
    };
    let body = &raw[1..raw.len() - 1];
    // note: b"..." tokens arrive here only when there is no interpolation
    let value = if raw[0] == b'\'' {
        lit::unescape_single(body)
    } else {
        lit::unescape_double(body, b'"')
    };
    php_ast::Expr {
        kind: php_ast::ExprKind::Str(value),
        line,
        span,
    }
}

/// Collapse a part list: all-literal becomes a plain string.
pub(crate) fn encaps_to_expr(
    parts: Vec<php_ast::EncapsPart>,
    line: u32,
    span: php_ast::Span,
) -> php_ast::Expr {
    if parts
        .iter()
        .all(|p| matches!(p, php_ast::EncapsPart::Lit(_)))
    {
        let mut s = Vec::new();
        for p in parts {
            if let php_ast::EncapsPart::Lit(l) = p {
                s.extend(l);
            }
        }
        return php_ast::Expr {
            kind: php_ast::ExprKind::Str(s),
            line,
            span,
        };
    }
    php_ast::Expr {
        kind: php_ast::ExprKind::Encaps(parts),
        line,
        span,
    }
}

/// Remove `indent` leading whitespace bytes from every line start inside `text`.
fn strip_indent(text: &[u8], indent: usize, at_line_start: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    let mut line_start = at_line_start;
    while i < text.len() {
        if line_start {
            let mut k = 0;
            while k < indent && matches!(text.get(i), Some(b' ' | b'\t')) {
                i += 1;
                k += 1;
            }
            line_start = false;
            continue;
        }
        let b = text[i];
        out.push(b);
        i += 1;
        if b == b'\n' || (b == b'\r' && text.get(i) != Some(&b'\n')) {
            line_start = true;
        }
    }
    out
}

/// Heredoc/nowdoc body: strip the closing label's indentation and the final
/// newline, then decode escapes (heredoc only). `start`/`end` are the
/// `<<<LABEL` and closing-label token texts.
mod zend_err;

pub(crate) fn heredoc_parts(
    start: &[u8],
    _end: &[u8],
    raw: Vec<php_ast::EncapsPart>,
    indent: usize,
    nowdoc: bool,
) -> Vec<php_ast::EncapsPart> {
    let _ = start;
    let n = raw.len();
    let mut at_line_start = true;
    let mut out = Vec::new();
    for (i, p) in raw.into_iter().enumerate() {
        match p {
            php_ast::EncapsPart::Expr(e) => {
                at_line_start = false;
                out.push(php_ast::EncapsPart::Expr(e));
            }
            p @ php_ast::EncapsPart::DollarCurly(..) => {
                at_line_start = false;
                out.push(p);
            }
            php_ast::EncapsPart::Lit(l) => {
                let mut text: &[u8] = &l;
                if i + 1 == n {
                    // the newline before the closing label is not part of the string
                    text = text
                        .strip_suffix(b"\r\n")
                        .or_else(|| text.strip_suffix(b"\n"))
                        .or_else(|| text.strip_suffix(b"\r"))
                        .unwrap_or(text);
                }
                let stripped = strip_indent(text, indent, at_line_start);
                at_line_start = text.last().is_some_and(|b| *b == b'\n' || *b == b'\r');
                out.push(php_ast::EncapsPart::Lit(if nowdoc {
                    stripped
                } else {
                    lit::unescape_double(&stripped, 0)
                }));
            }
        }
    }
    out
}

#[derive(Clone, PartialEq, Debug)]
pub struct ParseError {
    /// 0 means the scanner had no compiled filename (Zend reports the
    /// executing location instead).
    pub line: u32,
    pub message: String,
    /// Byte offset where scanning stopped, and whether it came from a scanner
    /// error (a `T_ERROR` token) rather than the parser giving up. TOKEN_PARSE
    /// needs both to replay Zend's warning order: the scanner reports through
    /// `zend_error` as it reaches each token, and the parser stops at the
    /// first token it cannot shift.
    pub offset: usize,
    pub scanner: bool,
}

/// Bison's parser stack cap (`YYMAXDEPTH` in zend_language_parser.c): the
/// shift that would exceed it aborts the parse with "memory exhausted".
const YYMAXDEPTH: usize = 10000;

type LT = DefaultLexerTypes;
type ParseNode = lrpar::parser::_deprecated_moved_::Node<DefaultLexeme<u32>, u32>;

static TERMINAL_IDS: LazyLock<HashMap<&'static str, u32>> =
    LazyLock::new(|| TOKENS.iter().copied().collect());

/// Grammar terminal name for a lexer token kind (None: dropped before the parser).
fn terminal(k: K) -> Option<Cow<'static, str>> {
    Some(match k {
        K::Whitespace | K::Comment | K::DocComment | K::OpenTag | K::BadCharacter => return None,
        K::CloseTag => ";".into(),
        K::OpenTagWithEcho => "T_ECHO".into(),
        other => other.name(),
    })
}

// The grammar gives tokens different IDs than the scanner. Translate them
// once so the parser can index the table directly for every subsequent token.
static TERMINALS: LazyLock<[Option<u32>; K::TABLE_SIZE]> = LazyLock::new(|| {
    let ids: HashMap<_, _> = TOKENS.iter().copied().collect();
    let mut terminals = [None; K::TABLE_SIZE];
    for &kind in K::NAMED {
        if let Some(name) = terminal(kind) {
            terminals[kind.table_index()] = ids.get(name.as_ref()).copied();
        }
    }
    for &(name, id) in TOKENS {
        let mut chars = name.chars();
        if let Some(c) = chars.next()
            && chars.next().is_none()
            && let Ok(byte) = u8::try_from(c)
        {
            terminals[K::Char(byte).table_index()] = Some(id);
        }
    }
    terminals
});

// The generated parser uses RecoveryKind::None and its tree actions only
// capture lexemes. We build Zend diagnostics from source bytes below, so lrpar
// never needs UTF-8 text or its own newline index.
struct ParserLexer<'a>(&'a [php_lexer::Token]);

impl ParserLexer<'_> {
    fn lexemes(&self) -> impl Iterator<Item = DefaultLexeme<u32>> + '_ {
        let terminals = &*TERMINALS;
        self.0.iter().filter_map(|t| {
            let id = terminals[t.kind.table_index()]?;
            Some(DefaultLexeme::new(id, t.start, t.end - t.start))
        })
    }
}

impl Lexer<LT> for ParserLexer<'_> {
    fn iter(&self) -> Box<dyn Iterator<Item = Result<DefaultLexeme<u32>, LRLexError>> + '_> {
        Box::new(self.lexemes().map(Ok))
    }
}

impl<'input> NonStreamingLexer<'input, LT> for ParserLexer<'_> {
    fn span_str(&self, _: lrpar::Span) -> &'input str {
        unreachable!("the Zend parser uses byte spans")
    }

    fn span_lines_str(&self, _: lrpar::Span) -> &'input str {
        unreachable!("the Zend parser formats its own diagnostics")
    }

    fn line_col(&self, _: lrpar::Span) -> ((usize, usize), (usize, usize)) {
        unreachable!("the Zend parser computes its own line numbers")
    }
}

struct InputDiagnostics {
    lex_errors: Vec<php_lexer::LexError>,
    overflow: Option<(usize, u32)>,
}

/// Validate the token stream before lrpar collects lexemes from it. Record
/// the nesting limit here so diagnostics need no extra pass over the tokens.
fn input_diagnostics(
    src: &[u8],
    tokens: &[php_lexer::Token],
    mut lex_errors: Vec<php_lexer::LexError>,
) -> Result<InputDiagnostics, String> {
    let terminals = &*TERMINALS;
    let mut depth = 0usize;
    let mut overflow = None;
    for t in tokens {
        match t.kind {
            K::BadCharacter => {
                // T_BAD_CHARACTER appears in no rule; Zend names the bad byte.
                lex_errors.push(php_lexer::LexError {
                    line: t.line,
                    message: format!(
                        "syntax error, unexpected character 0x{:02X}",
                        src.get(t.start).copied().unwrap_or(0)
                    ),
                    offset: t.start,
                });
            }
            K::Char(b'[' | b'(' | b'{') => {
                depth += 1;
                if depth > YYMAXDEPTH && overflow.is_none() {
                    overflow = Some((t.start, t.line));
                }
            }
            K::Char(b']' | b')' | b'}') => depth = depth.saturating_sub(1),
            _ => {}
        }
        if terminals[t.kind.table_index()].is_none()
            && let Some(name) = terminal(t.kind)
        {
            return Err(name.into_owned());
        }
    }
    // the first error in source order is the one Zend reports
    lex_errors.sort_by_key(|e| e.offset);
    Ok(InputDiagnostics {
        lex_errors,
        overflow,
    })
}

fn lexeme_span(l: &DefaultLexeme<u32>) -> lrpar::Span {
    l.span()
}

/// A successful parse: the generic tree plus the scanner tokens the parser
/// consumed (used to replay `zend_lex_tstring` feedback).
pub struct ParseTree {
    pub tree: ParseNode,
    pub tokens: Vec<php_lexer::Token>,
}

fn parse_tree(src: &[u8], short_tags: bool) -> Result<ParseTree, ParseError> {
    let (tokens, lex_errors) = php_lexer::tokenize_and_errors(src, short_tags);
    let tree = parse_lexed_tree(src, &tokens, lex_errors)?;
    Ok(ParseTree { tree, tokens })
}

fn parse_lexed_tree(
    src: &[u8],
    tokens: &[php_lexer::Token],
    lex_errors: Vec<php_lexer::LexError>,
) -> Result<ParseNode, ParseError> {
    parse_tree_with_offsets(src, tokens, lex_errors, false)
}

fn parse_tree_with_offsets(
    src: &[u8],
    tokens: &[php_lexer::Token],
    lex_errors: Vec<php_lexer::LexError>,
    allow_legacy_offsets: bool,
) -> Result<ParseNode, ParseError> {
    let InputDiagnostics {
        lex_errors,
        overflow,
    } = input_diagnostics(src, tokens, lex_errors).map_err(|name| ParseError {
        line: 0,
        message: format!("no grammar terminal for {name}"),
        offset: 0,
        scanner: false,
    })?;
    let lexer = ParserLexer(tokens);
    let (mut tree, mut errs) = zend_y::parse(&lexer);
    let mut legacy_offsets = false;
    if allow_legacy_offsets && let Some(lrpar::LexParseError::ParseError(error)) = errs.first() {
        let offset = error.lexeme().span().start();
        if src.get(offset) == Some(&b'{') {
            let (candidate, errors) = zend_legacy_y::parse(&lexer);
            if errors.is_empty()
                || matches!(errors.first(), Some(lrpar::LexParseError::ParseError(error))
                    if error.lexeme().span().start() > offset)
            {
                (tree, errs) = (candidate, errors);
                legacy_offsets = true;
            }
        }
    }
    // a scanner error raised before the token the parser gave up on is the
    // error Zend reports (the scanner's T_ERROR token fails the parse there).
    // A nesting error at end of input is raised while scanning past the last
    // token, so it wins whenever the parser also failed at end of input.
    let parse_fail = match errs.first() {
        None => None,
        Some(lrpar::LexParseError::ParseError(p)) => {
            let l = p.lexeme();
            let tok = l.tok_id();
            let at_eof = l.span().start() >= src.len() || !TOKENS.iter().any(|&(_, id)| id == tok);
            Some((l.span().start(), at_eof))
        }
        Some(lrpar::LexParseError::LexError(_)) => Some((0, false)),
    };
    // A scanner error the scanner only reaches after the parser has already
    // overflowed loses to the overflow.
    let lex_stop = match (parse_fail, overflow) {
        (Some((start, false)), Some((o, _))) => start.min(o),
        (Some((start, false)), None) => start,
        (None, Some((o, _))) | (Some((_, true)), Some((o, _))) => o,
        (None, None) | (Some((_, true)), None) => usize::MAX,
    };
    if let Some(e) = lex_errors.iter().find(|e| e.offset <= lex_stop) {
        return Err(ParseError {
            line: e.line,
            message: e.message.clone(),
            offset: e.offset,
            scanner: true,
        });
    }
    if let Some((start, line)) = overflow
        && parse_fail.is_none_or(|(s, _)| start <= s)
    {
        return Err(ParseError {
            line,
            message: "memory exhausted".into(),
            offset: start,
            scanner: false,
        });
    }
    match errs.first() {
        None => tree.ok_or_else(|| ParseError {
            line: 0,
            message: "empty parse".into(),
            offset: 0,
            scanner: false,
        }),
        Some(e) => {
            let ids = &*TERMINAL_IDS;
            let (start, len, tok) = match e {
                lrpar::LexParseError::ParseError(p) => {
                    let l = p.lexeme();
                    (l.span().start(), l.span().len(), Some(l.tok_id()))
                }
                lrpar::LexParseError::LexError(_) => (0, 0, None),
            };
            let at_eof = start >= src.len() || tok.is_none_or(|t| !ids.values().any(|v| *v == t));
            // Errors at end of file are reported on the last line. Zend reports
            // the scanner's lineno, which has already counted the newlines
            // inside the offending token (a T_START_HEREDOC ends on the next
            // line), so use the token's end.
            let line_at = if at_eof {
                src.len()
            } else {
                (start + len).min(src.len())
            };
            let line = 1 + src[..line_at].iter().filter(|&&b| b == b'\n').count() as u32;
            let name = tok
                .and_then(|t| ids.iter().find(|(_, v)| **v == t).map(|(k, _)| *k))
                .unwrap_or_default();
            let text = if at_eof {
                &[][..]
            } else {
                &src[start..(start + len).min(src.len())]
            };
            // The clause needs the whole token stream bison saw: it replays the
            // parse to the failing state because default reductions move the
            // error to a later state than lrpar reports.
            let mut clause = String::new();
            if !legacy_offsets {
                let stream: Vec<u32> = lexer
                    .lexemes()
                    .map(|l| l.tok_id())
                    .chain(std::iter::once(ERR_EOF))
                    .collect();
                let mut names: Vec<&str> = vec![""; TOKENS.len()];
                for (&k, &v) in ids {
                    names[v as usize] = k;
                }
                clause = zend_err::expecting_clause(&stream, &names);
            }
            // `namespace NAMEspace\xyz` is scanned as a namespace-relative
            // name. Bison reports the only valid namespace-declaration
            // continuation here even though lrpar stops one reduction sooner.
            if clause.is_empty()
                && name == "T_NAME_RELATIVE"
                && text
                    .get(..10)
                    .is_some_and(|p| p.eq_ignore_ascii_case(b"namespace\\"))
            {
                clause = ", expecting \"{\"".into();
            }
            let message = format!(
                "syntax error, unexpected {}{clause}",
                zend_err::unexpected(name, text, at_eof)
            );
            Err(ParseError {
                line,
                message,
                offset: start,
                scanner: false,
            })
        }
    }
}

/// Syntax-check a PHP source file (byte string, `<?php` prolog required).
pub fn check(src: &[u8]) -> Result<(), ParseError> {
    check_with(src, true)
}

/// Like [`check`], with the `short_open_tag` setting chosen by the caller.
pub fn check_with(src: &[u8], short_tags: bool) -> Result<(), ParseError> {
    parse_tree(src, short_tags).map(|_| ())
}

/// One `zend_lex_tstring` retag: the token at byte `start` becomes `T_STRING`.
/// `ON_FEEDBACK` replaces the token whose text is the identifier, searching
/// backwards, so the byte offset identifies it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Feedback {
    pub start: usize,
}

/// Parse `src` and report the `ON_FEEDBACK` retags (`zend_lex_tstring`) the
/// grammar's semantic actions perform. `TOKEN_PARSE` needs them: the parser
/// turns keywords used as identifiers (`X::class`, `const CONTINUE = 1`) into
/// `T_STRING` tokens, and their text is unchanged.
pub fn feedback(src: &[u8], short_tags: bool) -> Result<Vec<Feedback>, ParseError> {
    let p = parse_tree(src, short_tags)?;
    Ok(feedback_walk(&p.tree, src))
}

/// Grammar rules whose semantic action calls `zend_lex_tstring`, and the
/// child that holds the retagged token: `identifier`, `function_name`,
/// `function_call` and the member/property names all retag their own head,
/// while `trait_alias`'s action (`trait_method_reference T_AS
/// reserved_non_modifiers`) retags its third child. The action fires for the
/// semi-reserved keyword that stands in for an identifier, not for a
/// `T_STRING`/`T_NAME_*` head (`function_call`'s `name` alternative is the
/// common case), so the token must also be a keyword `semi_reserved` accepts
/// (`semi_reserved()`).
fn feedback_token(rule: &str) -> Option<usize> {
    Some(match rule {
        "identifier" | "function_name" | "function_call" | "member_name" | "property_name"
        | "class_const_decl" => 0,
        "trait_alias" => 2,
        _ => return None,
    })
}

fn semi_reserved(kind: K) -> bool {
    matches!(
        kind,
        K::Include
            | K::IncludeOnce
            | K::Eval
            | K::Require
            | K::RequireOnce
            | K::LogicalOr
            | K::LogicalXor
            | K::LogicalAnd
            | K::Instanceof
            | K::New
            | K::Clone
            | K::Exit
            | K::If
            | K::Elseif
            | K::Else
            | K::Endif
            | K::Echo
            | K::Do
            | K::While
            | K::Endwhile
            | K::For
            | K::Endfor
            | K::Foreach
            | K::Endforeach
            | K::Declare
            | K::Enddeclare
            | K::As
            | K::Try
            | K::Catch
            | K::Finally
            | K::Throw
            | K::Use
            | K::Insteadof
            | K::Global
            | K::Var
            | K::Unset
            | K::Isset
            | K::Empty
            | K::Continue
            | K::Goto
            | K::Function
            | K::Const
            | K::Return
            | K::Print
            | K::Yield
            | K::List
            | K::Switch
            | K::Endswitch
            | K::Case
            | K::Default
            | K::Break
            | K::Array
            | K::Callable
            | K::Extends
            | K::Implements
            | K::Namespace
            | K::Trait
            | K::Interface
            | K::Class
            | K::ClassC
            | K::TraitC
            | K::FuncC
            | K::MethodC
            | K::Line
            | K::File
            | K::Dir
            | K::NsC
            | K::Fn
            | K::Match
            | K::Enum
            | K::PropertyC
            // semi_reserved's own modifiers (`identifier`) and T_READONLY
            // (`function_name`, `function_call`)
            | K::Static
            | K::Abstract
            | K::Final
            | K::Private
            | K::Protected
            | K::Public
            | K::Readonly
    )
}

fn feedback_walk(
    n: &lrpar::parser::_deprecated_moved_::Node<DefaultLexeme<u32>, u32>,
    src: &[u8],
) -> Vec<Feedback> {
    let mut out = Vec::new();
    walk(n, src, &mut out);
    out
}

fn walk(
    n: &lrpar::parser::_deprecated_moved_::Node<DefaultLexeme<u32>, u32>,
    src: &[u8],
    out: &mut Vec<Feedback>,
) {
    use lrpar::parser::_deprecated_moved_::Node;
    match n {
        Node::Term { .. } => {}
        Node::Nonterm { ridx, nodes } => {
            let name = RULE_NAMES.get(usize::from(*ridx)).copied().unwrap_or("");
            if let Some(i) = feedback_token(name) {
                // the retagged token is the child's first terminal
                let t = nodes.get(i).and_then(first_lexeme);
                if let Some(t) = t
                    && is_semi_reserved_lexeme(src, t)
                {
                    out.push(Feedback {
                        start: t.span().start(),
                    });
                }
            }
            for c in nodes {
                walk(c, src, out);
            }
        }
    }
}

/// The lexer token behind an lrpar lexeme, to tell a keyword apart from an
/// identifier: the grammar maps both to the same terminal (`identifier`).
fn is_semi_reserved_lexeme(src: &[u8], t: &DefaultLexeme<u32>) -> bool {
    let sp = t.span();
    let text = &src[sp.start()..sp.end()];
    // a bare word scanned on its own is not a keyword (the lexer only knows
    // `<?php` context), so scan it behind an open tag and drop that token
    let mut probe = b"<?php ".to_vec();
    probe.extend_from_slice(text);
    let kind = php_lexer::tokenize_with(&probe, true)
        .into_iter()
        .map(|t| t.kind)
        .find(|k| !matches!(k, K::OpenTag | K::Whitespace | K::Comment | K::DocComment))
        .unwrap_or(K::String);
    semi_reserved(kind)
}

fn first_lexeme(
    n: &lrpar::parser::_deprecated_moved_::Node<DefaultLexeme<u32>, u32>,
) -> Option<&DefaultLexeme<u32>> {
    use lrpar::parser::_deprecated_moved_::Node;
    match n {
        Node::Term { lexeme } => Some(lexeme),
        Node::Nonterm { nodes, .. } => nodes.iter().find_map(first_lexeme),
    }
}

/// Parse a PHP source file into an AST.
pub fn parse(src: &[u8]) -> Result<php_ast::Program, ParseError> {
    parse_with(src, true)
}

/// Like [`parse`], with the `short_open_tag` setting chosen by the caller.
pub fn parse_with(src: &[u8], short_tags: bool) -> Result<php_ast::Program, ParseError> {
    let (tokens, errors) = php_lexer::tokenize_and_errors(src, short_tags);
    parse_tokens(src, &tokens, errors)
}

/// Parse the tokens and scanner errors from `tokenize_and_errors` for `src`.
pub fn parse_tokens(
    src: &[u8],
    tokens: &[php_lexer::Token],
    errors: Vec<php_lexer::LexError>,
) -> Result<php_ast::Program, ParseError> {
    let tree = parse_lexed_tree(src, tokens, errors)?;
    build_ast(src, &tree, tokens)
}

/// Parse once and retain the grammar roles and statement boundaries needed for formatting.
pub fn parse_for_formatting(
    src: &[u8],
    short_tags: bool,
) -> Result<(php_ast::Program, FormattingSyntax), ParseError> {
    let (tokens, errors) = php_lexer::tokenize_and_errors(src, short_tags);
    parse_tokens_for_formatting(src, &tokens, errors)
}

/// Like `parse_tokens`, with grammar roles and statement boundaries.
pub fn parse_tokens_for_formatting(
    src: &[u8],
    tokens: &[php_lexer::Token],
    errors: Vec<php_lexer::LexError>,
) -> Result<(php_ast::Program, FormattingSyntax), ParseError> {
    let tree = parse_lexed_tree(src, tokens, errors)?;
    let program = build_ast(src, &tree, tokens)?;
    let syntax = token_roles::formatting_syntax(src, &tree, &program);
    Ok((program, syntax))
}

pub struct EditorParse {
    pub program: php_ast::Program,
    pub formatting: Option<FormattingSyntax>,
    pub versioned_syntax: Vec<VersionedSyntax>,
}

/// Scan editor source, preserving identifier spellings from the selected PHP
/// release. Byte ranges and trivia still refer to the written source.
pub fn tokenize_for_editor(
    src: &[u8],
    short_tags: bool,
    target: Option<(u16, u16)>,
) -> (Vec<php_lexer::Token>, Vec<php_lexer::LexError>) {
    let separate_names = target.is_some_and(|target| target < (8, 0));
    let (mut tokens, errors) = php_lexer::tokenize_for_editor(src, short_tags, separate_names);
    if let Some(target) = target {
        tokens = legacy_syntax::adapt(src, tokens, target);
    }
    (tokens, errors)
}

/// Parse a buffer once, optionally retaining the grammar facts requested by an
/// editor. The target limits reported language features and leaves the tree
/// available for editing operations. Pass the tokens and errors returned by
/// [tokenize_for_editor] for the same target.
pub fn parse_tokens_for_editor(
    src: &[u8],
    tokens: &[php_lexer::Token],
    errors: Vec<php_lexer::LexError>,
    formatting: bool,
    target: Option<(u16, u16)>,
) -> Result<EditorParse, ParseError> {
    let tree = parse_tree_with_offsets(
        src,
        tokens,
        errors,
        target.is_some_and(|release| release < (8, 0)),
    )?;
    let program = build_ast(src, &tree, tokens)?;
    let formatting = formatting.then(|| token_roles::formatting_syntax(src, &tree, &program));
    let versioned_syntax = versioned_syntax::check_syntax(src, tokens, &tree, target);
    Ok(EditorParse {
        program,
        formatting,
        versioned_syntax,
    })
}

fn cast_spelling(text: &[u8]) -> Option<&[u8]> {
    Some(text.strip_prefix(b"(")?.strip_suffix(b")")?.trim_ascii())
}

fn build_ast(
    src: &[u8],
    tree: &ParseNode,
    tokens: &[php_lexer::Token],
) -> Result<php_ast::Program, ParseError> {
    let ctx = tree::Ctx::new(src, tokens);
    if tokens.iter().any(|token| token.kind == K::OpenTagWithEcho)
        && let Some((line, offset)) = tree::invalid_open_echo_identifier(&ctx, tree)
    {
        return Err(ParseError {
            line,
            message: r#"Cannot use "<?=" as an identifier"#.to_string(),
            offset,
            scanner: false,
        });
    }
    Ok(tree::program(&ctx, tree))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_comments_use_the_parsers_short_tag_setting() {
        use php_ast::StmtKind;

        let source = b"<? /** short tag */ ?>\n<?php class Foo {}";
        for short_tags in [false, true] {
            let program = parse_with(source, short_tags).unwrap();
            let StmtKind::Class(class) = &program.last().unwrap().kind else {
                panic!("expected a class declaration");
            };
            assert_eq!(
                class.doc.as_deref(),
                short_tags.then_some(b"/** short tag */".as_slice())
            );
        }
    }

    #[test]
    fn accepts_core_syntax() {
        check(b"<?php echo 1 + 2 * 3;").unwrap();
        check(
            b"<?php
            function fib(int $n): int { return $n < 2 ? $n : fib($n - 1) + fib($n - 2); }
            class P { public function __construct(private int $x) {} }
            $p = new P(1);
            foreach ([1, 2] as $k => $v) { echo $k, $v; }
            ",
        )
        .unwrap();
    }

    #[test]
    fn accepts_php85_syntax() {
        check(b"<?php $f = fn($x) => $x ** 2; echo $a?->b(...); $y = $x ??= 1 + 2;").unwrap();
        check(b"<?php enum S: string { case H = 'h'; } #[Attr] abstract class A extends B implements C {}").unwrap();
        check(b"<?php $s = <<<EOT\nheredoc $x line\nEOT; $n = <<<'EOT'\nnowdoc\nEOT;").unwrap();
        check(b"<?php $q = \"interp {$a[0]} {$b->p} done\"; $t = `cmd $x`;").unwrap();
        check(b"<?php match ($x) { 1 => 'a', default => 'b' }; goto end; end: echo 1;").unwrap();
    }

    #[test]
    fn rejects_broken_syntax() {
        assert!(check(b"<?php echo ;").is_err());
        assert!(check(b"<?php function foo($arg1 string) {}").is_err());
        assert!(check(b"<?php $x = 0o0 2;").is_err());
        assert!(check(b"<?php echo \"$arr['foo']\";").is_err());
    }
}

#[cfg(test)]
mod ast_tests {
    use super::*;
    use php_ast::*;

    #[test]
    fn arithmetic_precedence_into_ast() {
        let prog = parse(b"<?php echo 1 + 2 * 3;").unwrap();
        let StmtKind::Echo(exprs) = &prog[0].kind else {
            panic!("{prog:?}")
        };
        let ExprKind::Binary(BinOp::Add, l, r) = &exprs[0].kind else {
            panic!("{exprs:?}")
        };
        assert!(matches!(l.kind, ExprKind::Int(1)));
        assert!(matches!(r.kind, ExprKind::Binary(BinOp::Mul, _, _)));
    }

    #[test]
    fn function_and_call_into_ast() {
        let prog = parse(b"<?php function f($a, int $b = 2): int { return $a + $b; } f(1, b: 3);")
            .unwrap();
        let StmtKind::Function(f) = &prog[0].kind else {
            panic!("{prog:?}")
        };
        assert_eq!(f.name, b"f");
        assert_eq!(f.params.len(), 2);
        assert!(matches!(
            f.params[1].default.as_ref().unwrap().kind,
            ExprKind::Int(2)
        ));
        let StmtKind::Expr(call) = &prog[1].kind else {
            panic!("{prog:?}")
        };
        let ExprKind::Call(callee, Some(args)) = &call.kind else {
            panic!("{call:?}")
        };
        assert!(matches!(callee.kind, ExprKind::Name(_)));
        assert_eq!(args.len(), 2);
        assert_eq!(args[1].name.as_deref(), Some(&b"b"[..]));
    }

    #[test]
    fn class_members_into_ast() {
        let prog = parse(
            b"<?php class A extends B implements C {
                public int $x = 1;
                const FOO = 'f';
                public function m(?string $s): void { echo $s; }
            }",
        )
        .unwrap();
        let StmtKind::Class(c) = &prog[0].kind else {
            panic!("{prog:?}")
        };
        assert_eq!(c.name.as_deref(), Some(&b"A"[..]));
        assert_eq!(c.extends[0].text, b"B");
        assert_eq!(c.implements[0].text, b"C");
        assert!(matches!(
            &c.members[0],
            Member::Properties { modifiers, props, .. } if modifiers.public && props[0].name == b"x"
        ));
        assert!(matches!(&c.members[1], Member::Consts { consts, .. } if consts[0].name == b"FOO"));
        assert!(matches!(&c.members[2], Member::Method(m) if m.name == b"m"));
    }

    #[test]
    fn strings_and_interpolation() {
        let prog = parse(b"<?php $a = 'it\\'s'; $b = \"v={$a[0]} end\";").unwrap();
        let StmtKind::Expr(a1) = &prog[0].kind else {
            panic!()
        };
        let ExprKind::Assign(_, rhs) = &a1.kind else {
            panic!()
        };
        assert!(matches!(&rhs.kind, ExprKind::Str(s) if s == b"it's"));
        let StmtKind::Expr(a2) = &prog[1].kind else {
            panic!()
        };
        let ExprKind::Assign(_, rhs) = &a2.kind else {
            panic!()
        };
        let ExprKind::Encaps(parts) = &rhs.kind else {
            panic!("{rhs:?}")
        };
        assert!(parts.len() >= 3); // "v=", expr, " end"
    }

    #[test]
    fn control_flow_into_ast() {
        let prog = parse(b"<?php if ($a) { echo 1; } elseif ($b) echo 2; else echo 3;").unwrap();
        let StmtKind::If {
            branches,
            else_body,
        } = &prog[0].kind
        else {
            panic!("{prog:?}")
        };
        assert_eq!(branches.len(), 2);
        assert!(else_body.is_some());
    }
}

#[cfg(test)]
mod probe {
    use super::*;
    use lrpar::parser::_deprecated_moved_::Node;
    use std::collections::HashMap;

    fn dump(src: &[u8]) -> String {
        let names: HashMap<u32, &str> = RULE_NAMES
            .iter()
            .enumerate()
            .map(|(i, n)| (i as u32, *n))
            .collect();
        let t = parse_tree(src, true).unwrap();
        let mut out = String::new();
        fn walk(
            n: &Node<DefaultLexeme<u32>, u32>,
            d: usize,
            names: &HashMap<u32, &str>,
            src: &[u8],
            out: &mut String,
        ) {
            let pad = "  ".repeat(d);
            match n {
                Node::Term { lexeme } => {
                    let sp = crate::lexeme_span(lexeme);
                    out.push_str(&format!(
                        "{pad}T {:?}\n",
                        String::from_utf8_lossy(&src[sp.start()..sp.end()])
                    ));
                }
                Node::Nonterm { ridx, nodes } => {
                    out.push_str(&format!(
                        "{pad}{}\n",
                        names.get(&(*ridx).into()).copied().unwrap_or("?")
                    ));
                    for c in nodes {
                        walk(c, d + 1, names, src, out);
                    }
                }
            }
        }
        walk(&t.tree, 0, &names, src, &mut out);
        out
    }

    #[test]
    fn probe() {
        let src = std::env::var("DUMP_SRC").unwrap_or_else(|_| "<?php echo 1;".into());
        if std::env::var("DUMP_PARSE").is_ok() {
            println!("{:#?}", super::parse(src.as_bytes()));
            return;
        }
        println!("{}", dump(src.as_bytes()));
    }
}
