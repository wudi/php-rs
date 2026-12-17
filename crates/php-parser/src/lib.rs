//! The PHP 8.5 parser feeds the `php-lexer` token stream to the yacc grammar
//! in `src/grammar.y`, derived from the upstream PHP grammar with its
//! semantic actions removed. `tree.rs` converts the generic parse tree into
//! a `php_ast` program.

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::LazyLock;

use lrlex::DefaultLexeme;
use lrpar::Lexeme;
use php_lexer::TokenKind as K;

include!(concat!(env!("OUT_DIR"), "/token_map.rs"));
include!(concat!(env!("OUT_DIR"), "/rule_map.rs"));
include!(concat!(env!("OUT_DIR"), "/err_table.rs"));

mod cst;
mod grammar;
mod legacy_syntax;
pub mod lit;
mod parse_error;
mod token_roles;
pub(crate) mod tree;
mod versioned_syntax;

pub use token_roles::{FormattingSyntax, TokenRole};
pub use versioned_syntax::{SyntaxChange, VersionedSyntax};

use cst::{Cst, Node as ParseNode};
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
    /// 0 means the scanner had no compiled filename (PHP reports the
    /// executing location instead).
    pub line: u32,
    pub message: String,
    /// Byte offset where scanning stopped, and whether it came from a scanner
    /// error (a `T_ERROR` token) rather than the parser giving up. TOKEN_PARSE
    /// needs both to replay PHP's warning order: the scanner reports through
    /// `error` as it reaches each token, and the parser stops at the
    /// first token it cannot shift.
    pub offset: usize,
    pub scanner: bool,
}

/// Bison's parser stack cap (`YYMAXDEPTH` in language_parser.c): the
/// shift that would exceed it aborts the parse with "memory exhausted".
const YYMAXDEPTH: usize = 10000;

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
#[derive(Clone, Copy, Default)]
struct Terminal {
    id: Option<u32>,
    depth_delta: isize,
}

static TERMINALS: LazyLock<[Terminal; K::TABLE_SIZE]> = LazyLock::new(|| {
    let ids = &*TERMINAL_IDS;
    let mut terminals = [Terminal::default(); K::TABLE_SIZE];
    for &kind in K::NAMED {
        if let Some(name) = terminal(kind) {
            terminals[kind.table_index()].id = ids.get(name.as_ref()).copied();
        }
    }
    for &(name, id) in TOKENS {
        let mut chars = name.chars();
        if let Some(c) = chars.next()
            && chars.next().is_none()
            && let Ok(byte) = u8::try_from(c)
        {
            terminals[K::Char(byte).table_index()].id = Some(id);
        }
    }
    for byte in b"[({" {
        terminals[K::Char(*byte).table_index()].depth_delta = 1;
    }
    for byte in b"])}" {
        terminals[K::Char(*byte).table_index()].depth_delta = -1;
    }
    terminals
});

fn grammar_tokens(tokens: &[php_lexer::Token]) -> impl Iterator<Item = (usize, u32)> + '_ {
    let terminals = &*TERMINALS;
    tokens
        .iter()
        .enumerate()
        .filter_map(|(i, t)| Some((i, terminals[t.kind.table_index()].id?)))
}

#[derive(Default)]
struct InputDiagnostics {
    depth: usize,
    overflow: Option<(usize, u32)>,
    missing: Option<Cow<'static, str>>,
}

impl InputDiagnostics {
    /// Record nesting and scanner diagnostics while fetching LR lookahead.
    fn tokens<'a>(
        &'a mut self,
        src: &'a [u8],
        tokens: &'a [php_lexer::Token],
        lex_errors: &'a mut Vec<php_lexer::LexError>,
    ) -> impl Iterator<Item = (usize, u32)> + 'a {
        let terminals = &*TERMINALS;
        tokens.iter().enumerate().filter_map(move |(i, t)| {
            let entry = terminals[t.kind.table_index()];
            self.depth = self.depth.saturating_add_signed(entry.depth_delta);
            if self.depth > YYMAXDEPTH && self.overflow.is_none() {
                self.overflow = Some((t.start, t.line));
            }
            if let Some(id) = entry.id {
                return Some((i, id));
            }
            if t.kind == K::BadCharacter {
                // T_BAD_CHARACTER appears in no rule; PHP names the bad byte.
                lex_errors.push(php_lexer::LexError {
                    line: t.line,
                    message: format!(
                        "syntax error, unexpected character 0x{:02X}",
                        src.get(t.start).copied().unwrap_or(0)
                    ),
                    offset: t.start,
                });
            } else if self.missing.is_none() {
                self.missing = terminal(t.kind);
            }
            None
        })
    }
}

/// Owned generic tree and scanner tokens.
pub struct ParseTree {
    pub tree: lrpar::parser::_deprecated_moved_::Node<DefaultLexeme<u32>, u32>,
    pub tokens: Vec<php_lexer::Token>,
}

fn parse_lexed_tree<'a>(
    src: &[u8],
    tokens: &'a [php_lexer::Token],
    lex_errors: Vec<php_lexer::LexError>,
) -> Result<Cst<'a>, ParseError> {
    parse_tree_with_offsets(src, tokens, lex_errors, false)
}

fn parse_tree_with_offsets<'a>(
    src: &[u8],
    tokens: &'a [php_lexer::Token],
    lex_errors: Vec<php_lexer::LexError>,
    allow_legacy_offsets: bool,
) -> Result<Cst<'a>, ParseError> {
    parse_grammar::<cst::Builder>(src, tokens, lex_errors, allow_legacy_offsets)
}

fn parse_grammar<'a, B: grammar::BuildTree<'a>>(
    src: &[u8],
    tokens: &'a [php_lexer::Token],
    mut lex_errors: Vec<php_lexer::LexError>,
    allow_legacy_offsets: bool,
) -> Result<B::Output, ParseError> {
    let mut diagnostics = InputDiagnostics::default();
    let mut input = diagnostics.tokens(src, tokens, &mut lex_errors);
    let mut result = grammar::MODERN.parse::<B>(tokens, &mut input);
    // An early error may be followed by a successful legacy parse. Validate
    // the remaining tokens once, without duplicating errors on replay.
    input.for_each(drop);
    if let Some(name) = diagnostics.missing {
        return Err(ParseError {
            line: 0,
            message: format!("no grammar terminal for {name}"),
            offset: 0,
            scanner: false,
        });
    }
    let overflow = diagnostics.overflow;
    lex_errors.sort_by_key(|e| e.offset);
    let mut legacy_offsets = false;
    if allow_legacy_offsets
        && let Err(error) = &result
        && let offset = error.span().start()
        && src.get(offset) == Some(&b'{')
    {
        let candidate = grammar::LEGACY.parse::<B>(tokens, grammar_tokens(tokens));
        if candidate
            .as_ref()
            .err()
            .is_none_or(|e| e.span().start() > offset)
        {
            result = candidate;
            legacy_offsets = true;
        }
    }
    // a scanner error raised before the token the parser gave up on is the
    // error PHP reports (the scanner's T_ERROR token fails the parse there).
    // A nesting error at end of input is raised while scanning past the last
    // token, so it wins whenever the parser also failed at end of input.
    let parse_fail = result.as_ref().err().map(|l| {
        let tok = l.tok_id();
        let at_eof = l.span().start() >= src.len() || !TOKENS.iter().any(|&(_, id)| id == tok);
        (l.span().start(), at_eof)
    });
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
    match result {
        Ok(tree) => Ok(tree),
        Err(lexeme) => {
            let ids = &*TERMINAL_IDS;
            let (start, len, tok) = (lexeme.span().start(), lexeme.span().len(), lexeme.tok_id());
            let at_eof = start >= src.len() || !ids.values().any(|&id| id == tok);
            // Errors at end of file are reported on the last line. PHP reports
            // the scanner's lineno, which has already counted the newlines
            // inside the offending token (a T_START_HEREDOC ends on the next
            // line), so use the token's end.
            let line_at = if at_eof {
                src.len()
            } else {
                (start + len).min(src.len())
            };
            let line = 1 + src[..line_at].iter().filter(|&&b| b == b'\n').count() as u32;
            let name = ids
                .iter()
                .find_map(|(&name, &id)| (id == tok).then_some(name))
                .unwrap_or_default();
            let text = if at_eof {
                &[][..]
            } else {
                &src[start..(start + len).min(src.len())]
            };
            // The clause needs the whole token stream bison saw: it replays the
            // parse to the failing state because default reductions move the
            // error to a later state than strict parsing reports.
            let mut clause = String::new();
            if !legacy_offsets {
                let stream: Vec<u32> = grammar_tokens(tokens)
                    .map(|(_, id)| id)
                    .chain(std::iter::once(ERR_EOF))
                    .collect();
                let mut names: Vec<&str> = vec![""; TOKENS.len()];
                for (&k, &v) in ids {
                    names[v as usize] = k;
                }
                clause = parse_error::expecting_clause(&stream, &names);
            }
            // `namespace NAMEspace\xyz` is scanned as a namespace-relative
            // name. Bison reports the only valid namespace-declaration
            // continuation here even though the exact table stops sooner.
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
                parse_error::unexpected(name, text, at_eof)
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
    let (tokens, errors) = php_lexer::tokenize_and_errors(src, short_tags);
    parse_grammar::<grammar::Check>(src, &tokens, errors, false)
}

/// One `lex_tstring` retag: the token at byte `start` becomes `T_STRING`.
/// `ON_FEEDBACK` replaces the token whose text is the identifier, searching
/// backwards, so the byte offset identifies it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Feedback {
    pub start: usize,
}

/// Parse `src` and report the `ON_FEEDBACK` retags (`lex_tstring`) the
/// grammar's semantic actions perform. `TOKEN_PARSE` needs them: the parser
/// turns keywords used as identifiers (`X::class`, `const CONTINUE = 1`) into
/// `T_STRING` tokens, and their text is unchanged.
pub fn feedback(src: &[u8], short_tags: bool) -> Result<Vec<Feedback>, ParseError> {
    let (tokens, errors) = php_lexer::tokenize_and_errors(src, short_tags);
    let tree = parse_lexed_tree(src, &tokens, errors)?;
    Ok(feedback_walk(&tree, src))
}

/// Grammar rules whose semantic action calls `lex_tstring`, and the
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

fn feedback_walk(tree: &Cst<'_>, src: &[u8]) -> Vec<Feedback> {
    let mut out = Vec::new();
    let mut pending = vec![tree.root()];
    while let Some(node) = pending.pop() {
        let ParseNode::Nonterm { ridx, .. } = node else {
            continue;
        };
        let children = tree.children(node);
        let name = RULE_NAMES.get(usize::from(*ridx)).copied().unwrap_or("");
        if let Some(i) = feedback_token(name)
            && let Some(t) = children.get(i).and_then(|child| tree.first(child))
            && is_semi_reserved_text(t.text(src))
        {
            out.push(Feedback { start: t.start });
        }
        pending.extend(children.iter().rev());
    }
    out
}

/// Recognize a semi-reserved keyword used in an identifier production.
fn is_semi_reserved_text(text: &[u8]) -> bool {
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
    tree: &Cst<'_>,
    tokens: &[php_lexer::Token],
) -> Result<php_ast::Program, ParseError> {
    let ctx = tree::Ctx::new(src, tokens, tree);
    if ctx.has_open_echo
        && let Some((line, offset)) = tree::invalid_open_echo_identifier(&ctx, tree.root())
    {
        return Err(ParseError {
            line,
            message: r#"Cannot use "<?=" as an identifier"#.to_string(),
            offset,
            scanner: false,
        });
    }
    Ok(tree::program(&ctx, tree.root()))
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

    #[test]
    fn legacy_replay_preserves_errors_after_the_first_brace() {
        let src = b"<?php $x{0};\n\x7f echo 1;";
        let (tokens, errors) = php_lexer::tokenize_and_errors(src, true);
        let error = parse_tree_with_offsets(src, &tokens, errors, true)
            .err()
            .unwrap();
        assert!(error.scanner);
        assert_eq!(error.offset, b"<?php $x{0};\n".len());
        assert_eq!(error.line, 2);
        assert_eq!(error.message, "syntax error, unexpected character 0x7F");
    }

    #[test]
    fn nesting_overflow_preserves_the_first_failing_offset() {
        let prefix = "<?php echo ";
        let nested = "(".repeat(YYMAXDEPTH + 1);
        let error = check(format!("{prefix}{nested}\x7f").as_bytes()).unwrap_err();
        assert_eq!(error.message, "memory exhausted");
        assert_eq!(error.offset, prefix.len() + YYMAXDEPTH);
        assert!(!error.scanner);

        let error = check(format!("{prefix}; {nested}\x7f").as_bytes()).unwrap_err();
        assert_eq!(error.offset, prefix.len());
        assert!(!error.scanner);
    }

    #[test]
    fn adjacent_attributes_preserve_the_outer_doc_comment() {
        let src = b"<?php /** outer */ #[A([1, 2])] #[B(/** inner */ 3)] class C {}";
        let program = parse(src).unwrap();
        let php_ast::StmtKind::Class(class) = &program[0].kind else {
            panic!("expected a class declaration");
        };
        assert_eq!(class.doc.as_deref(), Some(b"/** outer */".as_slice()));
    }

    #[test]
    fn syntax_check_reports_the_same_error_as_tree_parsing() {
        let inputs: &[&[u8]] = &[
            b"",
            b"<? echo 1; ?> before <?= 2 ?>",
            b"<?php __halt_compiler(); '\x00",
            b"<?php function f($x string) {}\n\x00",
            b"<?php function f( /* trailing trivia */",
            b"<?php echo \x00;",
            b"<?php echo <<<EOT\ntext\nEOT +",
        ];
        for src in inputs {
            for short_tags in [false, true] {
                let (tokens, errors) = php_lexer::tokenize_and_errors(src, short_tags);
                assert_eq!(
                    check_with(src, short_tags),
                    parse_lexed_tree(src, &tokens, errors).map(|_| ())
                );
            }
        }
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
    use std::collections::HashMap;

    fn dump(src: &[u8]) -> String {
        let names: HashMap<u32, &str> = RULE_NAMES
            .iter()
            .enumerate()
            .map(|(i, n)| (i as u32, *n))
            .collect();
        let (tokens, errors) = php_lexer::tokenize_and_errors(src, true);
        let t = parse_lexed_tree(src, &tokens, errors).unwrap();
        let mut out = String::new();
        fn walk(
            tree: &Cst<'_>,
            n: &ParseNode,
            d: usize,
            names: &HashMap<u32, &str>,
            src: &[u8],
            out: &mut String,
        ) {
            let pad = "  ".repeat(d);
            match n {
                ParseNode::Term { token } => {
                    out.push_str(&format!(
                        "{pad}T {:?}\n",
                        String::from_utf8_lossy(tree.token(*token).text(src))
                    ));
                }
                ParseNode::Nonterm { ridx, .. } => {
                    out.push_str(&format!(
                        "{pad}{}\n",
                        names.get(&(*ridx).into()).copied().unwrap_or("?")
                    ));
                    for c in tree.children(n) {
                        walk(tree, c, d + 1, names, src, out);
                    }
                }
            }
        }
        walk(&t, t.root(), 0, &names, src, &mut out);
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
