//! PHP 8.5 lexer, modelled on `Zend/zend_language_scanner.l`.
//!
//! The lexer behaves like PHP's `token_get_all`: every byte of the input ends
//! up in exactly one token (whitespace and comments included) and tokens are
//! byte spans, so string values are decoded by the parser, not here.

#![forbid(unsafe_code)]

use std::borrow::Cow;

mod token;

pub use token::{Token, TokenKind};

use TokenKind as T;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Initial,
    InScripting,
    DoubleQuotes,
    Backquote,
    Heredoc,
    Nowdoc,
    EndHeredoc,
    LookingForProperty,
    VarOffset,
    LookingForVarname,
}

struct HeredocLabel {
    label: Vec<u8>,
    indentation: usize,
    /// the closing label indented with spaces (not tabs)
    uses_spaces: bool,
    /// first byte of the body (just past the opening line's newline)
    body_start: usize,
    nowdoc: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LexError {
    pub line: u32,
    pub message: String,
    /// byte offset of the token being scanned when the error was raised
    pub offset: usize,
}

pub struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
    line: u32,
    state: State,
    stack: Vec<State>,
    /// `(opening char, line)` for `report_bad_nesting` (zend_language_scanner.l:1253)
    nest: Vec<(u8, u32)>,
    at_eof_checked: bool,
    heredocs: Vec<HeredocLabel>,
    short_tags: bool,
    separate_names: bool,
    allow_removed_casts: bool,
    pub errors: Vec<LexError>,
    /// `E_COMPILE_WARNING`s raised while decoding string escapes. Kept apart
    /// from `errors` because those abort the parse (`T_ERROR`).
    warnings: Vec<LexError>,
}

fn is_label_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

fn is_label_char(b: u8) -> bool {
    is_label_start(b) || b.is_ascii_digit()
}

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\n' | b'\r' | b'\t')
}

/// Fold a possible keyword into caller-provided storage. Longer labels
/// cannot be keywords and do not need to be copied.
fn lowercase_into<'a>(word: &[u8], buffer: &'a mut [u8]) -> Option<&'a [u8]> {
    let lower = buffer.get_mut(..word.len())?;
    for (dst, src) in lower.iter_mut().zip(word) {
        *dst = src.to_ascii_lowercase();
    }
    Some(lower)
}

/// Tokenize `src` the way `PhpToken::tokenize` does, including the
/// `__halt_compiler` handling that turns the trailing data into inline HTML.
pub fn tokenize(src: &[u8]) -> Vec<Token> {
    tokenize_with(src, false)
}

/// Like [`tokenize`], with the `short_open_tag` setting chosen by the caller.
pub fn tokenize_with(src: &[u8], short_tags: bool) -> Vec<Token> {
    scan(src, short_tags).0
}

/// Octal-overflow warnings from the same scan the parser uses
/// (`zend_scan_escape_string`). Heredoc scan-ahead is not a second pass here,
/// so each escape is reported once.
pub fn string_compile_warnings(src: &[u8], short_tags: bool) -> Vec<(u32, String)> {
    // An overflowing sequence needs three octal digits and a value above
    // \377. Run the full scanner only if those bytes occur in the source.
    if !src
        .windows(4)
        .any(|w| matches!(w, [b'\\', b'4'..=b'7', b'0'..=b'7', b'0'..=b'7']))
    {
        return Vec::new();
    }
    scan(src, short_tags)
        .2
        .into_iter()
        .map(|e| (e.line, e.message))
        .collect()
}

/// [`tokenize_with`] plus the scanner errors. The parser reports the first
/// error raised no later than the token it failed on (`T_ERROR` in Zend).
pub fn tokenize_and_errors(src: &[u8], short_tags: bool) -> (Vec<Token>, Vec<LexError>) {
    let (tokens, errors, _) = scan(src, short_tags);
    (tokens, errors)
}

/// Preserve removed casts for editor analysis. When scanning PHP 7 names,
/// return individual identifiers and namespace separators for the editor to
/// join after adapting keywords.
pub fn tokenize_for_editor(
    src: &[u8],
    short_tags: bool,
    separate_names: bool,
) -> (Vec<Token>, Vec<LexError>) {
    let mut lexer = Lexer::new(src).with_short_tags(short_tags);
    lexer.separate_names = separate_names;
    lexer.allow_removed_casts = true;
    let (tokens, errors, _) = scan_tokens(lexer);
    (tokens, errors)
}

/// The original tokens inside the byte range of a written qualified name.
/// Positions are relative to the start of that name.
pub fn qualified_name_parts(src: &[u8]) -> impl Iterator<Item = Token> + '_ {
    let mut lexer = Lexer::new(src);
    lexer.state = State::InScripting;
    lexer.separate_names = true;
    std::iter::from_fn(move || lexer.next_token())
}

/// Whether a qualified-name span can contain trivia between its components.
pub fn qualified_name_has_trivia(src: &[u8]) -> bool {
    src.iter()
        .any(|&byte| is_ws(byte) || matches!(byte, b'/' | b'#'))
}

/// Reconstruct the PHP name from its written components.
pub fn qualified_name_text(src: &[u8]) -> Cow<'_, [u8]> {
    if !qualified_name_has_trivia(src) {
        return Cow::Borrowed(src);
    }
    Cow::Owned(
        qualified_name_parts(src)
            .filter(|token| !token.is_trivia())
            .flat_map(|token| token.text(src).iter().copied())
            .collect(),
    )
}

fn scan(src: &[u8], short_tags: bool) -> (Vec<Token>, Vec<LexError>, Vec<LexError>) {
    scan_tokens(Lexer::new(src).with_short_tags(short_tags))
}

fn scan_tokens(mut lexer: Lexer<'_>) -> (Vec<Token>, Vec<LexError>, Vec<LexError>) {
    let src = lexer.src;
    let mut tokens = Vec::new();
    let mut need_tokens: Option<u8> = None;
    // `zend_stop_lexing` runs only when `__HALT_COMPILER()` reduces as a
    // top_statement (file scope or a braced namespace). Inside a block the
    // rest of the file is still PHP, so the inner-statement error can fire.
    // `true` = the open brace is a namespace body.
    let mut braces: Vec<bool> = Vec::new();
    let mut pending_ns = false;
    let mut stopped = false;
    while let Some(tok) = lexer.next_token() {
        match tok.kind {
            T::Namespace => pending_ns = true,
            T::NsSeparator if lexer.separate_names && pending_ns => {
                // The separator inside a declaration also occurs after a
                // label. Keep that namespace pending until its delimiter.
                if tokens
                    .iter()
                    .rev()
                    .find(|token: &&Token| !token.is_trivia())
                    .is_some_and(|token| token.kind == T::Namespace)
                {
                    pending_ns = false;
                }
            }
            T::Char(b';') if pending_ns => pending_ns = false,
            T::Char(b'{') => {
                braces.push(pending_ns);
                pending_ns = false;
            }
            T::Char(b'}') => {
                braces.pop();
            }
            _ => {}
        }
        tokens.push(tok);
        match need_tokens {
            Some(n) => {
                if !matches!(
                    tok.kind,
                    T::Whitespace | T::OpenTag | T::Comment | T::DocComment
                ) {
                    if n == 1 {
                        if tok.end < src.len() {
                            tokens.push(Token {
                                kind: T::InlineHtml,
                                start: tok.end,
                                end: src.len(),
                                line: lexer.line,
                            });
                        }
                        stopped = true;
                        break;
                    }
                    need_tokens = Some(n - 1);
                }
            }
            // empty stack is file scope; a namespace frame is still a top_statement
            None if tok.kind == T::HaltCompiler && braces.last().copied().unwrap_or(true) => {
                need_tokens = Some(3);
            }
            None => {}
        }
    }
    // stopping early skips the end-of-input nesting check (`check_nesting_at_end`)
    if stopped {
        lexer.check_nesting_at_end();
    }
    (tokens, lexer.errors, lexer.warnings)
}

impl<'a> Lexer<'a> {
    pub fn new(src: &'a [u8]) -> Self {
        Lexer {
            src,
            pos: 0,
            line: 1,
            state: State::Initial,
            stack: Vec::new(),
            nest: Vec::new(),
            at_eof_checked: false,
            heredocs: Vec::new(),
            short_tags: false,
            separate_names: false,
            allow_removed_casts: false,
            errors: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// Enable `<?` as an open tag (the `short_open_tag` INI setting).
    pub fn with_short_tags(mut self, on: bool) -> Self {
        self.short_tags = on;
        self
    }

    fn at(&self, i: usize) -> u8 {
        self.src.get(i).copied().unwrap_or(0)
    }

    fn starts_with(&self, i: usize, s: &[u8]) -> bool {
        self.src.get(i..).is_some_and(|r| r.starts_with(s))
    }

    fn starts_with_ci(&self, i: usize, s: &[u8]) -> bool {
        self.src
            .get(i..i + s.len())
            .is_some_and(|r| r.eq_ignore_ascii_case(s))
    }

    fn error(&mut self, message: &str) {
        self.errors.push(LexError {
            line: self.line,
            message: message.to_string(),
            offset: self.pos,
        });
    }

    /// `report_bad_nesting` (zend_language_scanner.l:1253): `closing` is 0 at
    /// end of file.
    fn bad_nesting(&mut self, opening: u8, opening_line: u32, closing: u8) {
        let mut m = format!("Unclosed '{opening_char}'", opening_char = opening as char);
        if opening_line != self.line {
            m.push_str(&format!(" on line {opening_line}"));
        }
        if closing != 0 {
            m.push_str(&format!(" does not match '{}'", closing as char));
        }
        self.error(&m);
    }

    /// `enter_nesting`: only `(`, `[`, `{` and the `#[` attribute push.
    fn enter_nesting(&mut self, opening: u8) {
        self.nest.push((opening, self.line));
    }

    /// `exit_nesting`: an empty stack is "Unmatched", a mismatched top is a
    /// nesting error; both make the token the parse fails on.
    fn exit_nesting(&mut self, closing: u8) -> bool {
        let Some(&(opening, line)) = self.nest.last() else {
            let msg = format!("Unmatched '{}'", closing as char);
            self.error(&msg);
            return false;
        };
        let matches = matches!(
            (opening, closing),
            (b'{', b'}') | (b'[', b']') | (b'(', b')')
        );
        if !matches {
            self.bad_nesting(opening, line, closing);
            return false;
        }
        self.nest.pop();
        true
    }

    /// `check_nesting_at_end`.
    fn check_nesting_at_end(&mut self) {
        if let Some(&(opening, line)) = self.nest.last() {
            self.bad_nesting(opening, line, 0);
        }
    }

    fn push_state(&mut self, s: State) {
        self.stack.push(self.state);
        self.state = s;
    }

    fn pop_state(&mut self) {
        if let Some(s) = self.stack.pop() {
            self.state = s;
        }
    }

    /// Advance the line counter over `src[start..end]` (`\n`, `\r\n` and lone `\r`).
    fn count_lines(&mut self, start: usize, end: usize) {
        let text = &self.src[start..end];
        for (i, &b) in text.iter().enumerate() {
            if b == b'\n' || (b == b'\r' && text.get(i + 1) != Some(&b'\n')) {
                self.line += 1;
            }
        }
    }

    pub fn next_token(&mut self) -> Option<Token> {
        if self.pos >= self.src.len() {
            // Zend's end token runs check_nesting_at_end (zend_language_scanner.l:1351)
            if !self.at_eof_checked {
                self.at_eof_checked = true;
                self.check_nesting_at_end();
            }
            return None;
        }
        let start = self.pos;
        let line = self.line;
        let (kind, end) = loop {
            let r = match self.state {
                State::Initial => self.lex_initial(start),
                State::InScripting => self.lex_scripting(start),
                State::DoubleQuotes => self.lex_quoted(start, b'"'),
                State::Backquote => self.lex_quoted(start, b'`'),
                State::Heredoc => self.lex_heredoc(start),
                State::Nowdoc => self.lex_nowdoc(start),
                State::EndHeredoc => self.lex_end_heredoc(start),
                State::LookingForProperty => self.lex_property(start),
                State::VarOffset => self.lex_var_offset(start),
                State::LookingForVarname => self.lex_varname(start),
            };
            if let Some(r) = r {
                break r;
            }
        };
        self.count_lines(start, end);
        self.pos = end;
        Some(Token {
            kind,
            start,
            end,
            line,
        })
    }

    // ---- ST_INITIAL -------------------------------------------------------

    fn lex_initial(&mut self, start: usize) -> Option<(TokenKind, usize)> {
        let s = self.src;
        if self.starts_with(start, b"<?=") {
            self.state = State::InScripting;
            return Some((T::OpenTagWithEcho, start + 3));
        }
        if self.starts_with_ci(start, b"<?php") {
            let c = self.at(start + 5);
            if start + 5 < s.len() && matches!(c, b' ' | b'\t' | b'\n' | b'\r') {
                let len = if c == b'\r' && self.at(start + 6) == b'\n' {
                    7
                } else {
                    6
                };
                self.state = State::InScripting;
                return Some((T::OpenTag, start + len));
            }
            if start + 5 == s.len() {
                self.state = State::InScripting;
                return Some((T::OpenTag, start + 5));
            }
            if self.short_tags {
                self.state = State::InScripting;
                return Some((T::OpenTag, start + 2));
            }
        } else if self.short_tags && self.starts_with(start, b"<?") {
            self.state = State::InScripting;
            return Some((T::OpenTag, start + 2));
        }
        // inline HTML up to the next open tag
        let mut cur = start + 1;
        loop {
            match s.get(cur..).and_then(|r| r.iter().position(|&b| b == b'<')) {
                Some(off) => cur += off + 1,
                None => {
                    cur = s.len();
                    break;
                }
            }
            if cur >= s.len() {
                break;
            }
            if s[cur] == b'?' {
                let php = self.starts_with_ci(cur + 1, b"php")
                    && (cur + 4 == s.len() || is_ws(s[cur + 4]) && s[cur + 4] != b'\0');
                if self.short_tags || self.at(cur + 1) == b'=' || php {
                    cur -= 1;
                    break;
                }
            }
        }
        Some((T::InlineHtml, cur))
    }

    // ---- ST_IN_SCRIPTING --------------------------------------------------

    fn scan_label(&self, mut p: usize) -> usize {
        while p < self.src.len() && is_label_char(self.src[p]) {
            p += 1;
        }
        p
    }

    /// `[0-9]+(_[0-9]+)*`-style run for the digit class `ok`; returns `p` if empty.
    fn scan_digits(&self, p: usize, ok: fn(u8) -> bool) -> usize {
        let mut q = p;
        if !ok(self.at(q)) {
            return p;
        }
        loop {
            while ok(self.at(q)) {
                q += 1;
            }
            if self.at(q) == b'_' && ok(self.at(q + 1)) {
                q += 1;
            } else {
                return q;
            }
        }
    }

    /// Skip whitespace and *terminated* comments, as `WHITESPACE_OR_COMMENTS` does.
    fn skip_ws_comments(&self, mut p: usize) -> usize {
        loop {
            let c = self.at(p);
            if is_ws(c) && p < self.src.len() {
                p += 1;
            } else if self.starts_with(p, b"/*") {
                match self.src[p + 2..].windows(2).position(|w| w == b"*/") {
                    Some(i) => p += 2 + i + 2,
                    None => return p,
                }
            } else if self.starts_with(p, b"//") || (c == b'#' && self.at(p + 1) != b'[') {
                match self.src[p..].iter().position(|&b| b == b'\n' || b == b'\r') {
                    Some(i) => p += i + 1,
                    None => return p,
                }
            } else {
                return p;
            }
        }
    }

    fn lex_scripting(&mut self, start: usize) -> Option<(TokenKind, usize)> {
        let c = self.src[start];
        let c1 = self.at(start + 1);
        let c2 = self.at(start + 2);
        let ok = |k: TokenKind, len: usize| Some((k, start + len));
        match c {
            b' ' | b'\t' | b'\n' | b'\r' => {
                let mut p = start;
                while p < self.src.len() && is_ws(self.src[p]) {
                    p += 1;
                }
                Some((T::Whitespace, p))
            }
            b'#' if c1 == b'[' => {
                // zend_language_scanner.l:1422: `#[` enters a nesting level
                self.enter_nesting(b'[');
                ok(T::Attribute, 2)
            }
            b'#' => Some(self.line_comment(start)),
            b'/' if c1 == b'/' => Some(self.line_comment(start)),
            b'/' if c1 == b'*' => Some(self.block_comment(start)),
            b'/' if c1 == b'=' => ok(T::DivEqual, 2),
            b'0'..=b'9' => Some(self.number(start)),
            b'.' if c1.is_ascii_digit() => Some(self.number(start)),
            b'.' if c1 == b'.' && c2 == b'.' => ok(T::Ellipsis, 3),
            b'.' if c1 == b'=' => ok(T::ConcatEqual, 2),
            b'$' if is_label_start(c1) => Some((T::Variable, self.scan_label(start + 1))),
            b'\\' => Some(self.name(start)),
            b'\'' => Some(self.single_quoted(start, 0)),
            b'"' => Some(self.double_quoted(start, 0)),
            b'`' => {
                self.state = State::Backquote;
                ok(T::Char(b'`'), 1)
            }
            b'b' | b'B' if c1 == b'\'' => Some(self.single_quoted(start, 1)),
            b'b' | b'B' if c1 == b'"' => Some(self.double_quoted(start, 1)),
            b'b' | b'B' if self.starts_with(start + 1, b"<<<") => self
                .heredoc_start(start, 1)
                .map(Some)
                .unwrap_or_else(|| Some(self.label_or_keyword(start))),
            _ if is_label_start(c) => Some(self.label_or_keyword(start)),
            b'<' if c1 == b'<' && c2 == b'<' => match self.heredoc_start(start, 0) {
                Some(r) => Some(r),
                None => ok(T::Sl, 2),
            },
            b'<' if c1 == b'<' && c2 == b'=' => ok(T::SlEqual, 3),
            b'<' if c1 == b'<' => ok(T::Sl, 2),
            b'<' if c1 == b'=' && c2 == b'>' => ok(T::Spaceship, 3),
            b'<' if c1 == b'=' => ok(T::IsSmallerOrEqual, 2),
            b'<' if c1 == b'>' => ok(T::IsNotEqual, 2),
            b'>' if c1 == b'>' && c2 == b'=' => ok(T::SrEqual, 3),
            b'>' if c1 == b'>' => ok(T::Sr, 2),
            b'>' if c1 == b'=' => ok(T::IsGreaterOrEqual, 2),
            b'=' if c1 == b'=' && c2 == b'=' => ok(T::IsIdentical, 3),
            b'=' if c1 == b'=' => ok(T::IsEqual, 2),
            b'=' if c1 == b'>' => ok(T::DoubleArrow, 2),
            b'!' if c1 == b'=' && c2 == b'=' => ok(T::IsNotIdentical, 3),
            b'!' if c1 == b'=' => ok(T::IsNotEqual, 2),
            b'+' if c1 == b'+' => ok(T::Inc, 2),
            b'+' if c1 == b'=' => ok(T::PlusEqual, 2),
            b'-' if c1 == b'-' => ok(T::Dec, 2),
            b'-' if c1 == b'=' => ok(T::MinusEqual, 2),
            b'-' if c1 == b'>' => {
                self.push_state(State::LookingForProperty);
                ok(T::ObjectOperator, 2)
            }
            b'*' if c1 == b'*' && c2 == b'=' => ok(T::PowEqual, 3),
            b'*' if c1 == b'*' => ok(T::Pow, 2),
            b'*' if c1 == b'=' => ok(T::MulEqual, 2),
            b'%' if c1 == b'=' => ok(T::ModEqual, 2),
            b'^' if c1 == b'=' => ok(T::XorEqual, 2),
            b'|' if c1 == b'=' => ok(T::OrEqual, 2),
            b'|' if c1 == b'>' => ok(T::Pipe, 2),
            b'|' if c1 == b'|' => ok(T::BooleanOr, 2),
            b'&' if c1 == b'&' => ok(T::BooleanAnd, 2),
            b'&' if c1 == b'=' => ok(T::AndEqual, 2),
            b'&' => {
                let p = self.skip_optional_ws_comments(start + 1);
                if self.at(p) == b'$' || self.starts_with(p, b"...") {
                    ok(T::AmpersandFollowedByVarOrVararg, 1)
                } else {
                    ok(T::AmpersandNotFollowedByVarOrVararg, 1)
                }
            }
            b':' if c1 == b':' => ok(T::PaamayimNekudotayim, 2),
            b'?' if c1 == b'-' && c2 == b'>' => {
                self.push_state(State::LookingForProperty);
                ok(T::NullsafeObjectOperator, 3)
            }
            b'?' if c1 == b'?' && c2 == b'=' => ok(T::CoalesceEqual, 3),
            b'?' if c1 == b'?' => ok(T::Coalesce, 2),
            b'?' if c1 == b'>' => {
                self.state = State::Initial;
                let len = match c2 {
                    b'\n' => 3,
                    b'\r' if self.at(start + 3) == b'\n' => 4,
                    b'\r' => 3,
                    _ => 2,
                };
                ok(T::CloseTag, len)
            }
            b'(' => match self.cast(start) {
                Some(r) => Some(r),
                None => {
                    self.enter_nesting(b'(');
                    ok(T::Char(b'('), 1)
                }
            },
            b'{' => {
                self.push_state(State::InScripting);
                self.enter_nesting(b'{');
                ok(T::Char(b'{'), 1)
            }
            b'}' => {
                if !self.stack.is_empty() {
                    self.pop_state();
                }
                self.exit_nesting(b'}');
                ok(T::Char(b'}'), 1)
            }
            b'[' => {
                self.enter_nesting(b'[');
                ok(T::Char(b'['), 1)
            }
            b']' | b')' => {
                self.exit_nesting(c);
                ok(T::Char(c), 1)
            }
            b';' | b':' | b',' | b'.' | b'|' | b'^' | b'+' | b'-' | b'/' | b'*' | b'=' | b'%'
            | b'!' | b'~' | b'$' | b'<' | b'>' | b'?' | b'@' => ok(T::Char(c), 1),
            _ => ok(T::BadCharacter, 1),
        }
    }

    fn skip_optional_ws_comments(&self, p: usize) -> usize {
        self.skip_ws_comments(p)
    }

    fn line_comment(&self, start: usize) -> (TokenKind, usize) {
        let mut p = start + if self.at(start) == b'#' { 1 } else { 2 };
        while p < self.src.len() {
            match self.src[p] {
                b'\r' | b'\n' => break,
                b'?' if self.at(p + 1) == b'>' => break,
                _ => p += 1,
            }
        }
        (T::Comment, p)
    }

    fn block_comment(&mut self, start: usize) -> (TokenKind, usize) {
        let doc =
            self.at(start + 2) == b'*' && is_ws(self.at(start + 3)) && start + 3 < self.src.len();
        let mut p = start + if doc { 4 } else { 2 };
        loop {
            if p >= self.src.len() {
                let line = self.line;
                self.error(&format!("Unterminated comment starting line {line}"));
                break;
            }
            if self.src[p] == b'*' && self.at(p + 1) == b'/' {
                p += 2;
                break;
            }
            p += 1;
        }
        (if doc { T::DocComment } else { T::Comment }, p)
    }

    fn number(&mut self, start: usize) -> (TokenKind, usize) {
        let c1 = self.at(start + 1).to_ascii_lowercase();
        if self.at(start) == b'0' {
            let prefixed = match c1 {
                b'x' => Some((16, (|b: u8| b.is_ascii_hexdigit()) as fn(u8) -> bool)),
                b'b' => Some((2, (|b: u8| b == b'0' || b == b'1') as fn(u8) -> bool)),
                b'o' => Some((8, (|b: u8| (b'0'..=b'7').contains(&b)) as fn(u8) -> bool)),
                _ => None,
            };
            if let Some((radix, ok)) = prefixed {
                let end = self.scan_digits(start + 2, ok);
                if end > start + 2 {
                    let digits = &self.src[start + 2..end];
                    return (Self::int_kind(digits, radix), end);
                }
            }
        }
        let is_digit: fn(u8) -> bool = |b| b.is_ascii_digit();
        let int_end = self.scan_digits(start, is_digit);
        let mut end = int_end;
        let mut float = false;
        if self.at(end) == b'.' {
            let frac = self.scan_digits(end + 1, is_digit);
            // "1." is a float, but ".e3" / "." without digits is not a number
            if int_end > start || frac > end + 1 {
                end = if frac > end + 1 { frac } else { end + 1 };
                float = true;
            }
        }
        if matches!(self.at(end), b'e' | b'E') {
            let mut q = end + 1;
            if matches!(self.at(q), b'+' | b'-') {
                q += 1;
            }
            let e = self.scan_digits(q, is_digit);
            if e > q {
                end = e;
                float = true;
            }
        }
        if float {
            return (T::DNumber, end);
        }
        let mut digits = &self.src[start..end];
        if digits[0] == b'0' {
            if let Some(i) = digits.iter().position(|&b| b == b'8' || b == b'9') {
                digits = &digits[..i];
                self.error("Invalid numeric literal");
            }
            return (Self::int_kind(digits, 8), end);
        }
        (Self::int_kind(digits, 10), end)
    }

    /// Classify already-validated digits without allocating a normalized literal.
    fn int_kind(digits: &[u8], radix: i64) -> TokenKind {
        let mut value = 0i64;
        for &byte in digits {
            let digit = match byte {
                b'0'..=b'9' => byte - b'0',
                b'_' => continue,
                _ => byte.to_ascii_lowercase() - b'a' + 10,
            };
            let Some(next) = value
                .checked_mul(radix)
                .and_then(|n| n.checked_add(i64::from(digit)))
            else {
                return T::DNumber;
            };
            value = next;
        }
        T::LNumber
    }

    fn name(&mut self, start: usize) -> (TokenKind, usize) {
        // leading backslash
        if !self.separate_names && is_label_start(self.at(start + 1)) {
            let mut p = self.scan_label(start + 1);
            while self.at(p) == b'\\' && is_label_start(self.at(p + 1)) {
                p = self.scan_label(p + 1);
            }
            (T::NameFullyQualified, p)
        } else {
            (T::NsSeparator, start + 1)
        }
    }

    fn label_or_keyword(&mut self, start: usize) -> (TokenKind, usize) {
        let end = self.scan_label(start);
        let word = &self.src[start..end];
        // qualified names: Foo\Bar and namespace\Foo
        if !self.separate_names && self.at(end) == b'\\' && is_label_start(self.at(end + 1)) {
            let mut p = end;
            while self.at(p) == b'\\' && is_label_start(self.at(p + 1)) {
                p = self.scan_label(p + 1);
            }
            let kind = if word.eq_ignore_ascii_case(b"namespace") {
                T::NameRelative
            } else {
                T::NameQualified
            };
            return (kind, p);
        }
        let mut buffer = [0; b"__halt_compiler".len()];
        let Some(lower) = lowercase_into(word, &mut buffer) else {
            return (T::String, end);
        };
        match lower {
            b"yield" => {
                let p = self.skip_ws_comments(end);
                if p > end && self.starts_with_ci(p, b"from") && !is_label_char(self.at(p + 4)) {
                    return (T::YieldFrom, p + 4);
                }
                return (T::Yield, end);
            }
            b"enum" => {
                let p = self.skip_ws_comments(end);
                if p > end {
                    if self.starts_with_ci(p, b"extends") || self.starts_with_ci(p, b"implements") {
                        return (T::String, end);
                    }
                    if is_label_start(self.at(p)) {
                        return (T::Enum, end);
                    }
                }
                return (T::String, end);
            }
            b"public" | b"protected" | b"private" if self.starts_with_ci(end, b"(set)") => {
                let kind = match lower {
                    b"public" => T::PublicSet,
                    b"protected" => T::ProtectedSet,
                    _ => T::PrivateSet,
                };
                return (kind, end + 5);
            }
            _ => {}
        }
        (keyword(lower).unwrap_or(T::String), end)
    }

    fn cast(&mut self, start: usize) -> Option<(TokenKind, usize)> {
        let mut p = start + 1;
        while matches!(self.at(p), b' ' | b'\t') {
            p += 1;
        }
        let w = p;
        while self.at(p).is_ascii_alphabetic() {
            p += 1;
        }
        let end = p;
        while matches!(self.at(p), b' ' | b'\t') {
            p += 1;
        }
        if self.at(p) != b')' {
            return None;
        }
        let mut buffer = [0; b"integer".len()];
        let word = lowercase_into(&self.src[w..end], &mut buffer)?;
        let kind = match word {
            b"int" | b"integer" => T::IntCast,
            b"float" | b"double" | b"real" => T::DoubleCast,
            b"string" | b"binary" => T::StringCast,
            b"array" => T::ArrayCast,
            b"object" => T::ObjectCast,
            b"bool" | b"boolean" => T::BoolCast,
            b"unset" => T::UnsetCast,
            b"void" => T::VoidCast,
            _ => return None,
        };
        if word == b"real" && !self.allow_removed_casts {
            // zend_language_scanner.l: PARSER_MODE raises a ParseError and
            // returns T_ERROR; the error list is only read by the parser and
            // by token_get_all(TOKEN_PARSE), which is the same condition
            self.errors.push(LexError {
                line: self.line,
                message: "The (real) cast has been removed, use (float) instead".to_string(),
                offset: start,
            });
        }
        Some((kind, p + 1))
    }

    // ---- strings ----------------------------------------------------------

    fn single_quoted(&mut self, start: usize, prefix: usize) -> (TokenKind, usize) {
        let mut p = start + prefix + 1;
        while p < self.src.len() {
            match self.src[p] {
                b'\'' => return (T::ConstantEncapsedString, p + 1),
                b'\\' => p += 2,
                _ => p += 1,
            }
        }
        (T::EncapsedAndWhitespace, self.src.len())
    }

    fn double_quoted(&mut self, start: usize, prefix: usize) -> (TokenKind, usize) {
        let mut p = start + prefix + 1;
        while p < self.src.len() {
            match self.src[p] {
                b'"' => {
                    self.check_unicode_escapes(start + prefix + 1, p);
                    self.check_octal_overflow(start + prefix + 1, p);
                    return (T::ConstantEncapsedString, p + 1);
                }
                b'$' if is_label_start(self.at(p + 1)) || self.at(p + 1) == b'{' => break,
                b'{' if self.at(p + 1) == b'$' => break,
                b'\\' => p += 2,
                _ => p += 1,
            }
        }
        self.state = State::DoubleQuotes;
        (T::Char(b'"'), start + prefix + 1)
    }

    /// `\u{...}` validation, done once per string chunk because the escape
    /// decoder in the parser has no error channel. Zend raised the error after
    /// the whole chunk was scanned (`zend_scan_escape_string`).
    fn check_unicode_escapes(&mut self, start: usize, end: usize) {
        let text = &self.src[start..end.min(self.src.len())];
        let mut i = 0;
        while i < text.len() {
            if text[i] != b'\\' {
                i += 1;
                continue;
            }
            if text.get(i + 1) != Some(&b'u') {
                i += 2;
                continue;
            }
            if text.get(i + 2) != Some(&b'{') {
                i += 2;
                continue;
            }
            let body = i + 3;
            let mut j = body;
            while j < text.len() && text[j] != b'}' {
                j += 1;
            }
            let message =
                if j < text.len() && j > body && text[body..j].iter().all(u8::is_ascii_hexdigit) {
                    let hex = std::str::from_utf8(&text[body..j]).unwrap_or("");
                    match u64::from_str_radix(hex, 16) {
                        Ok(cp) if cp <= 0x10FFFF => None,
                        _ => Some("Invalid UTF-8 codepoint escape sequence: Codepoint too large"),
                    }
                } else {
                    Some("Invalid UTF-8 codepoint escape sequence")
                };
            if let Some(message) = message {
                let line = self.line + text[..i].iter().filter(|&&b| b == b'\n').count() as u32;
                self.errors.push(LexError {
                    line,
                    message: message.to_string(),
                    offset: self.pos,
                });
                return;
            }
            i = j + 1;
        }
    }

    /// Three octal digits above `\377` (`zend_scan_escape_string`). `self.line`
    /// is still the chunk's first line; newlines inside the chunk count here.
    fn check_octal_overflow(&mut self, start: usize, end: usize) {
        let text = &self.src[start..end.min(self.src.len())];
        let mut i = 0;
        while i < text.len() {
            if text[i] != b'\\' || i + 1 >= text.len() {
                i += 1;
                continue;
            }
            let n = text[i + 1];
            if !matches!(n, b'0'..=b'7') {
                i += 2;
                continue;
            }
            let mut digits = [n, 0, 0];
            let mut k = 1;
            let mut j = i + 2;
            while k < 3 && j < text.len() && matches!(text[j], b'0'..=b'7') {
                digits[k] = text[j];
                k += 1;
                j += 1;
            }
            if k == 3 && digits[0] > b'3' {
                let mut line = self.line;
                let mut p = 0;
                while p < i {
                    if text[p] == b'\n' || (text[p] == b'\r' && text.get(p + 1) != Some(&b'\n')) {
                        line += 1;
                    }
                    p += 1;
                }
                let seq = std::str::from_utf8(&digits).unwrap_or("000");
                self.warnings.push(LexError {
                    line,
                    message: format!(
                        "Octal escape sequence overflow \\{seq} is greater than \\377"
                    ),
                    offset: start + i,
                });
            }
            i = j;
        }
    }

    /// `$var`, `${`, `{$` inside a double-quoted/backquoted/heredoc body.
    fn interpolation(&mut self, start: usize) -> Option<(TokenKind, usize)> {
        let c = self.src[start];
        if c == b'$' && is_label_start(self.at(start + 1)) {
            let end = self.scan_label(start + 1);
            if (self.starts_with(end, b"->") && is_label_start(self.at(end + 2)))
                || (self.starts_with(end, b"?->") && is_label_start(self.at(end + 3)))
            {
                self.push_state(State::LookingForProperty);
            } else if self.at(end) == b'[' {
                self.push_state(State::VarOffset);
            }
            return Some((T::Variable, end));
        }
        if c == b'$' && self.at(start + 1) == b'{' {
            self.push_state(State::LookingForVarname);
            self.enter_nesting(b'{');
            return Some((T::DollarOpenCurlyBraces, start + 2));
        }
        if c == b'{' && self.at(start + 1) == b'$' {
            self.push_state(State::InScripting);
            self.enter_nesting(b'{');
            return Some((T::CurlyOpen, start + 1));
        }
        None
    }

    fn lex_quoted(&mut self, start: usize, quote: u8) -> Option<(TokenKind, usize)> {
        if let Some(r) = self.interpolation(start) {
            return Some(r);
        }
        if self.src[start] == quote {
            self.state = State::InScripting;
            return Some((T::Char(quote), start + 1));
        }
        let mut p = start;
        if self.src[p] == b'\\' && p + 1 < self.src.len() {
            p += 1;
        }
        p += 1;
        while p < self.src.len() {
            let b = self.src[p];
            if b == quote
                || (b == b'$' && (is_label_start(self.at(p + 1)) || self.at(p + 1) == b'{'))
                || (b == b'{' && self.at(p + 1) == b'$')
            {
                break;
            }
            p += if b == b'\\' { 2 } else { 1 };
        }
        if quote == b'"' || quote == b'`' {
            self.check_unicode_escapes(start, p);
            self.check_octal_overflow(start, p);
        }
        Some((T::EncapsedAndWhitespace, p.min(self.src.len())))
    }

    // ---- heredoc / nowdoc -------------------------------------------------

    /// Parse `<<<LABEL`, `<<<'LABEL'` or `<<<"LABEL"` plus newline at `start`.
    fn heredoc_start(&mut self, start: usize, prefix: usize) -> Option<(TokenKind, usize)> {
        let mut p = start + prefix + 3;
        while matches!(self.at(p), b' ' | b'\t') {
            p += 1;
        }
        let quote = match self.at(p) {
            q @ (b'\'' | b'"') => {
                p += 1;
                Some(q)
            }
            _ => None,
        };
        if !is_label_start(self.at(p)) {
            return None;
        }
        let label_start = p;
        p = self.scan_label(p);
        let label = self.src[label_start..p].to_vec();
        if let Some(q) = quote {
            if self.at(p) != q {
                return None;
            }
            p += 1;
        }
        p += match self.at(p) {
            b'\n' => 1,
            b'\r' if self.at(p + 1) == b'\n' => 2,
            b'\r' => 1,
            _ => return None,
        };
        let nowdoc = quote == Some(b'\'');
        self.state = if nowdoc {
            State::Nowdoc
        } else {
            State::Heredoc
        };
        let mut label = HeredocLabel {
            label,
            indentation: 0,
            uses_spaces: true,
            body_start: p,
            nowdoc,
        };

        // closing label directly on the first body line?
        let mut q = p;
        let (mut spaces, mut tabs) = (false, false);
        while matches!(self.at(q), b' ' | b'\t') && q < self.src.len() {
            if self.src[q] == b'\t' {
                tabs = true
            } else {
                spaces = true
            }
            q += 1;
        }
        if q < self.src.len()
            && label.label.len() < self.src.len() - q
            && self.starts_with(q, &label.label)
            && !is_label_char(self.at(q + label.label.len()))
        {
            if spaces && tabs {
                // the closing label sits on the line after the opening one
                self.line += 1;
                self.error("Invalid indentation - tabs and spaces cannot be mixed");
            }
            label.indentation = q - p;
            label.uses_spaces = !tabs;
            self.state = State::EndHeredoc;
        }
        self.heredocs.push(label);
        Some((T::StartHeredoc, p))
    }

    /// If the closing label follows the newline that ended at `p`, return the
    /// indentation width.
    fn heredoc_end_at(&mut self, p: usize) -> Option<(usize, bool)> {
        let label = &self.heredocs.last()?.label;
        let mut q = p;
        let (mut spaces, mut tabs) = (false, false);
        while q < self.src.len() && matches!(self.src[q], b' ' | b'\t') {
            if self.src[q] == b'\t' {
                tabs = true
            } else {
                spaces = true
            }
            q += 1;
        }
        if q >= self.src.len() || !is_label_start(self.src[q]) {
            return None;
        }
        if !(label.len() < self.src.len() - q && self.src[q..].starts_with(label)) {
            return None;
        }
        if is_label_char(self.at(q + label.len())) {
            return None;
        }
        if spaces && tabs {
            // scanning has already reached the body's first line, which is the
            // line Zend's lineno holds when it reports this
            self.error("Invalid indentation - tabs and spaces cannot be mixed");
        }
        Some((q - p, tabs))
    }

    /// `strip_multiline_string_indentation`: every body line must reach the
    /// closing label's indentation without passing the end of its line, and
    /// may not mix tabs with the label's own indent character. One pass over
    /// the whole body, so an interpolated variable cannot skip a line.
    fn check_body_indentation(
        &mut self,
        body: usize,
        end: usize,
        indent: usize,
        uses_spaces: bool,
        nowdoc: bool,
    ) {
        // zend_language_scanner.l:2801: a heredoc whose first body byte starts
        // an interpolation rejects an indented closing label from the
        // scan-ahead, which runs after `zend_save_lexical_state` cleared
        // CG(compiled_filename): Zend reports it with no active file, line 0.
        let scan_ahead = !nowdoc
            && match self.at(body) {
                b'$' => is_label_start(self.at(body + 1)) || self.at(body + 1) == b'{',
                b'{' => self.at(body + 1) == b'$',
                _ => false,
            };
        // `self.line` is the line the body chunk starts on, which is not
        // necessarily the body's first line when the scan resumed mid-body
        let body_line = self.body_start_line(body, end);
        let mut q = body;
        let mut line = 0u32;
        while q < end {
            let mut r = q;
            for _ in 0..indent {
                if r >= end || matches!(self.at(r), b'\r' | b'\n') {
                    break;
                }
                match self.at(r) {
                    b' ' | b'\t' => {
                        if uses_spaces && self.at(r) == b'\t' || !uses_spaces && self.at(r) == b' '
                        {
                            self.line = body_line + line;
                            self.error("Invalid indentation - tabs and spaces cannot be mixed");
                            return;
                        }
                        r += 1;
                    }
                    _ => {
                        self.line = if scan_ahead { 0 } else { body_line + line };
                        self.error(&format!(
                            "Invalid body indentation level (expecting an indentation level of at least {indent})"
                        ));
                        return;
                    }
                }
            }
            while r < end && !matches!(self.at(r), b'\r' | b'\n') {
                r += 1;
            }
            if r < end && self.at(r) == b'\r' && self.at(r + 1) == b'\n' {
                r += 2;
            } else if r < end {
                r += 1;
            }
            q = r;
            line += 1;
        }
    }

    /// Line number of the body's first byte.
    fn body_start_line(&self, body: usize, end: usize) -> u32 {
        let _ = end;
        (1..=body)
            .filter(|&i| {
                let b = self.src[i - 1];
                b == b'\n' || (b == b'\r' && self.src.get(i) != Some(&b'\n'))
            })
            .count() as u32
            + 1
    }

    /// Scan a heredoc/nowdoc body chunk. The returned span includes the newline
    /// before the closing label, as PHP's tokenizer does.
    fn lex_doc_body(&mut self, start: usize, interpolate: bool) -> Option<(TokenKind, usize)> {
        if interpolate && let Some(r) = self.interpolation(start) {
            return Some(r);
        }
        let mut p = start;
        while p < self.src.len() {
            let b = self.src[p];
            p += 1;
            match b {
                b'\r' | b'\n' => {
                    if b == b'\r' && self.at(p) == b'\n' {
                        p += 1;
                    }
                    if let Some((indent, tabs)) = self.heredoc_end_at(p) {
                        let label = self.heredocs.last_mut().unwrap();
                        label.indentation = indent;
                        label.uses_spaces = !tabs;
                        self.state = State::EndHeredoc;
                        if interpolate {
                            self.check_unicode_escapes(start, p);
                            self.check_octal_overflow(start, p);
                        }
                        return Some((T::EncapsedAndWhitespace, p));
                    }
                }
                b'$' if interpolate && (is_label_start(self.at(p)) || self.at(p) == b'{') => {
                    p -= 1;
                    break;
                }
                b'{' if interpolate && self.at(p) == b'$' => {
                    p -= 1;
                    break;
                }
                b'\\'
                    if interpolate
                        && p < self.src.len()
                        && self.src[p] != b'\n'
                        && self.src[p] != b'\r' =>
                {
                    p += 1;
                }
                _ => {}
            }
        }
        let end = p.max(start + 1).min(self.src.len());
        if interpolate {
            self.check_unicode_escapes(start, end);
            self.check_octal_overflow(start, end);
        }
        Some((T::EncapsedAndWhitespace, end))
    }

    fn lex_heredoc(&mut self, start: usize) -> Option<(TokenKind, usize)> {
        self.lex_doc_body(start, true)
    }

    fn lex_nowdoc(&mut self, start: usize) -> Option<(TokenKind, usize)> {
        self.lex_doc_body(start, false)
    }

    fn lex_end_heredoc(&mut self, start: usize) -> Option<(TokenKind, usize)> {
        let h = self.heredocs.pop()?;
        if h.indentation > 0 {
            self.check_body_indentation(
                h.body_start,
                start,
                h.indentation,
                h.uses_spaces,
                h.nowdoc,
            );
        }
        self.state = State::InScripting;
        Some((
            T::EndHeredoc,
            (start + h.indentation + h.label.len()).min(self.src.len()),
        ))
    }

    // ---- small states -----------------------------------------------------

    fn lex_property(&mut self, start: usize) -> Option<(TokenKind, usize)> {
        let c = self.src[start];
        let c1 = self.at(start + 1);
        if is_ws(c) {
            let mut p = start;
            while p < self.src.len() && is_ws(self.src[p]) {
                p += 1;
            }
            return Some((T::Whitespace, p));
        }
        if c == b'-' && c1 == b'>' {
            return Some((T::ObjectOperator, start + 2));
        }
        if c == b'?' && c1 == b'-' && self.at(start + 2) == b'>' {
            return Some((T::NullsafeObjectOperator, start + 3));
        }
        if is_label_start(c) {
            self.pop_state();
            return Some((T::String, self.scan_label(start)));
        }
        if c == b'#' || (c == b'/' && c1 == b'/') {
            return Some(self.line_comment(start));
        }
        if c == b'/' && c1 == b'*' {
            return Some(self.block_comment(start));
        }
        self.pop_state();
        None
    }

    fn lex_var_offset(&mut self, start: usize) -> Option<(TokenKind, usize)> {
        let c = self.src[start];
        match c {
            b'$' if is_label_start(self.at(start + 1)) => {
                Some((T::Variable, self.scan_label(start + 1)))
            }
            b']' => {
                self.pop_state();
                Some((T::Char(b']'), start + 1))
            }
            b'0'..=b'9' => {
                let (kind, end) = self.number(start);
                // only integer-looking text is an offset; floats stop at the digits
                if matches!(kind, T::DNumber)
                    && self.src[start..end]
                        .iter()
                        .any(|b| matches!(b, b'.' | b'e' | b'E'))
                    && !self.src[start..end].starts_with(b"0x")
                {
                    let e = self.scan_digits(start, |b| b.is_ascii_digit());
                    return Some((T::NumString, e));
                }
                Some((T::NumString, end))
            }
            _ if is_label_start(c) => Some((T::String, self.scan_label(start))),
            b' ' | b'\n' | b'\r' | b'\t' | b'\\' | b'\'' | b'#' => {
                self.pop_state();
                Some((T::EncapsedAndWhitespace, start))
            }
            b';' | b':' | b',' | b'.' | b'|' | b'^' | b'&' | b'+' | b'-' | b'/' | b'*' | b'='
            | b'%' | b'!' | b'~' | b'$' | b'<' | b'>' | b'?' | b'@' | b'[' | b'(' | b')' | b'{'
            | b'}' | b'"' | b'`' => Some((T::Char(c), start + 1)),
            _ => Some((T::BadCharacter, start + 1)),
        }
    }

    fn lex_varname(&mut self, start: usize) -> Option<(TokenKind, usize)> {
        if is_label_start(self.src[start]) {
            let end = self.scan_label(start);
            if matches!(self.at(end), b'[' | b'}') {
                self.pop_state();
                self.push_state(State::InScripting);
                return Some((T::StringVarname, end));
            }
        }
        self.pop_state();
        self.push_state(State::InScripting);
        None
    }
}

impl Iterator for Lexer<'_> {
    type Item = Token;
    fn next(&mut self) -> Option<Token> {
        self.next_token()
    }
}

/// Keyword lookup; `word` must already be ASCII-lowercased (keywords are
/// case-insensitive in PHP).
fn keyword(word: &[u8]) -> Option<TokenKind> {
    Some(match word {
        b"exit" | b"die" => T::Exit,
        b"fn" => T::Fn,
        b"function" => T::Function,
        b"const" => T::Const,
        b"return" => T::Return,
        b"try" => T::Try,
        b"catch" => T::Catch,
        b"finally" => T::Finally,
        b"throw" => T::Throw,
        b"if" => T::If,
        b"elseif" => T::Elseif,
        b"endif" => T::Endif,
        b"else" => T::Else,
        b"while" => T::While,
        b"endwhile" => T::Endwhile,
        b"do" => T::Do,
        b"for" => T::For,
        b"endfor" => T::Endfor,
        b"foreach" => T::Foreach,
        b"endforeach" => T::Endforeach,
        b"declare" => T::Declare,
        b"enddeclare" => T::Enddeclare,
        b"instanceof" => T::Instanceof,
        b"as" => T::As,
        b"switch" => T::Switch,
        b"match" => T::Match,
        b"endswitch" => T::Endswitch,
        b"case" => T::Case,
        b"default" => T::Default,
        b"break" => T::Break,
        b"continue" => T::Continue,
        b"goto" => T::Goto,
        b"echo" => T::Echo,
        b"print" => T::Print,
        b"class" => T::Class,
        b"interface" => T::Interface,
        b"trait" => T::Trait,
        b"extends" => T::Extends,
        b"implements" => T::Implements,
        b"new" => T::New,
        b"clone" => T::Clone,
        b"var" => T::Var,
        b"eval" => T::Eval,
        b"include" => T::Include,
        b"include_once" => T::IncludeOnce,
        b"require" => T::Require,
        b"require_once" => T::RequireOnce,
        b"namespace" => T::Namespace,
        b"use" => T::Use,
        b"insteadof" => T::Insteadof,
        b"global" => T::Global,
        b"isset" => T::Isset,
        b"empty" => T::Empty,
        b"__halt_compiler" => T::HaltCompiler,
        b"static" => T::Static,
        b"abstract" => T::Abstract,
        b"final" => T::Final,
        b"private" => T::Private,
        b"protected" => T::Protected,
        b"public" => T::Public,
        b"readonly" => T::Readonly,
        b"unset" => T::Unset,
        b"list" => T::List,
        b"array" => T::Array,
        b"callable" => T::Callable,
        b"or" => T::LogicalOr,
        b"and" => T::LogicalAnd,
        b"xor" => T::LogicalXor,
        b"__class__" => T::ClassC,
        b"__trait__" => T::TraitC,
        b"__function__" => T::FuncC,
        b"__property__" => T::PropertyC,
        b"__method__" => T::MethodC,
        b"__line__" => T::Line,
        b"__file__" => T::File,
        b"__dir__" => T::Dir,
        b"__namespace__" => T::NsC,
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
