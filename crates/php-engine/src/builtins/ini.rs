//! `parse_ini_string`/`parse_ini_file`: Zend's INI scanner
//! (`zend_ini_scanner.l`) and value grammar (`zend_ini_parser.y`), with the
//! two ext/standard callbacks that collect the result (`basic_functions.c`).

use super::{arg, has_arg};
use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use crate::array::{Key, ZArray};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// `INI_SCANNER_*` (`zend_ini.h`).
const NORMAL: i64 = 0;
const RAW: i64 = 1;
const TYPED: i64 = 2;

/// Scanner states (`yycINITIAL` and friends).
#[derive(Clone, Copy, PartialEq)]
enum St {
    Initial,
    Value,
    Raw,
    SectionRaw,
    SectionValue,
    Offset,
    DoubleQuotes,
    Varname,
    VarFallback,
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Section,
    Raw(Vec<u8>),
    Constant(Vec<u8>),
    Number(Vec<u8>),
    Str(Vec<u8>),
    Whitespace(Vec<u8>),
    Label(Vec<u8>),
    Offset(Vec<u8>),
    DollarCurly,
    Varname(Vec<u8>),
    Quoted(Vec<u8>),
    Fallback,
    BoolTrue,
    BoolFalse,
    NullNull,
    EndOfLine,
    Eof,
    Char(u8),
}

/// A parser value: the string, plus Zend's `Z_EXTRA` = INI_ZVAL_IS_NUMBER
/// flag (set on a TC_NUMBER token and cleared by any operation that builds a
/// new value, exactly like `Z_EXTRA_P(result) = 0` in the parser actions).
/// BOOL_TRUE/BOOL_FALSE/NULL_NULL keep their type for INI_SCANNER_TYPED.
#[derive(Clone, PartialEq)]
enum K {
    Str,
    Num,
    True,
    False,
    Null,
}

#[derive(Clone)]
struct V {
    s: Vec<u8>,
    kind: K,
}

impl V {
    fn str(s: Vec<u8>) -> V {
        V { s, kind: K::Str }
    }
    fn number(s: Vec<u8>) -> V {
        V { s, kind: K::Num }
    }
}

fn is_tabs_spaces(c: u8) -> bool {
    c == b' ' || c == b'\t'
}

/// `LABEL_CHAR [^=\n\r\t;&|^$~(){}!"[\]\x00]`
fn is_label_char(c: u8) -> bool {
    !matches!(
        c,
        b'=' | b'\n'
            | b'\r'
            | b'\t'
            | b';'
            | b'&'
            | b'|'
            | b'^'
            | b'$'
            | b'~'
            | b'('
            | b')'
            | b'{'
            | b'}'
            | b'!'
            | b'"'
            | b'['
            | b']'
            | 0
    )
}

/// `VALUE_CHARS` (`LITERAL_DOLLAR` = `$` followed by anything but `{`).
/// There is no escape here: `\` is an ordinary member of the class.
fn is_value_char(b: &[u8], i: usize) -> bool {
    let c = b[i];
    if c == b'$' {
        // LITERAL_DOLLAR: `$` is a value char unless it opens `${`
        return b.get(i + 1).is_some_and(|&n| n != b'{' && n != 0);
    }
    if matches!(
        c,
        b'=' | b' '
            | b'\t'
            | b'\n'
            | b'\r'
            | b';'
            | b'&'
            | b'|'
            | b'^'
            | b'~'
            | b'('
            | b')'
            | b'!'
            | b'"'
            | b'\''
            | 0
    ) {
        return false;
    }
    true
}

/// `SECTION_VALUE_CHARS [^$\n\r;"'\]\\]|("\\"{ANY_CHAR})|{LITERAL_DOLLAR}`
fn is_section_value_char(b: &[u8], i: usize) -> bool {
    let c = b[i];
    if c == b'$' {
        return b.get(i + 1).is_some_and(|&n| n != b'{' && n != 0);
    }
    if matches!(c, b'\n' | b'\r' | b';' | b'"' | b'\'' | b']' | b'\\' | 0) {
        return false;
    }
    true
}

/// `FALLBACK_CHARS [^$\n\r;"'}\\]|("\\"{ANY_CHAR})|{LITERAL_DOLLAR}`
fn is_fallback_char(b: &[u8], i: usize) -> bool {
    let c = b[i];
    if c == b'$' {
        return b.get(i + 1).is_some_and(|&n| n != b'{' && n != 0);
    }
    if matches!(c, b'\n' | b'\r' | b';' | b'"' | b'\'' | b'}' | b'\\' | 0) {
        return false;
    }
    true
}

struct Scanner<'a> {
    buf: &'a [u8],
    pos: usize,
    start: usize,
    state: St,
    stack: Vec<St>,
    line: u32,
    mode: i64,
    /// the token just produced, for the parser's token-kind naming
    last: Tok,
}

impl<'a> Scanner<'a> {
    fn new(buf: &'a [u8], mode: i64) -> Scanner<'a> {
        Scanner {
            buf,
            pos: 0,
            start: 0,
            state: St::Initial,
            stack: Vec::new(),
            line: 1,
            mode,
            last: Tok::Eof,
        }
    }

    fn at(&self, i: usize) -> u8 {
        *self.buf.get(i).unwrap_or(&0)
    }

    fn text(&self, from: usize, to: usize) -> Vec<u8> {
        self.buf[from..to].to_vec()
    }

    fn push_state(&mut self, s: St) {
        self.stack.push(self.state);
        self.state = s;
    }

    fn pop_state(&mut self) {
        if let Some(s) = self.stack.pop() {
            self.state = s;
        }
    }

    /// One `ini_lex` call.
    fn next(&mut self) -> Tok {
        let t = self.lex();
        self.last = t.clone();
        t
    }

    fn lex(&mut self) -> Tok {
        // detect EOF
        if self.pos >= self.buf.len() {
            if matches!(self.state, St::Value | St::Raw) {
                self.state = St::Initial;
                return Tok::EndOfLine;
            }
            return Tok::Eof;
        }
        self.start = self.pos;
        // eat a UTF-8 BOM in the first three bytes
        if self.pos == 0 && self.pos + 3 < self.buf.len() && self.buf[..3] == [0xef, 0xbb, 0xbf] {
            self.pos += 3;
            self.start = self.pos;
            if self.pos >= self.buf.len() {
                return Tok::Eof;
            }
        }
        match self.state {
            St::Initial => self.lex_initial(),
            St::Value => self.lex_value(),
            St::Raw => self.lex_raw(),
            St::SectionRaw => self.lex_section_raw(),
            St::SectionValue => self.lex_section_value(),
            St::Offset => self.lex_offset(),
            St::DoubleQuotes => self.lex_double_quotes(),
            St::Varname => self.lex_varname(),
            St::VarFallback => self.lex_var_fallback(),
        }
    }

    fn lex_initial(&mut self) -> Tok {
        let c = self.at(self.pos);
        match c {
            b'[' => {
                self.pos += 1;
                self.state = if self.mode == RAW {
                    St::SectionRaw
                } else {
                    St::SectionValue
                };
                return Tok::Section;
            }
            b'\'' => {
                // a stray single quote outside a value scans as a lone char
                self.pos += 1;
                return Tok::Char(b'\'');
            }
            _ => {}
        }
        // `{TABS_AND_SPACES}*[=]{TABS_AND_SPACES}*` is declared before {LABEL
        let mut eq = self.pos;
        while is_tabs_spaces(self.at(eq)) {
            eq += 1;
        }
        if self.at(eq) == b'=' {
            let mut p = eq + 1;
            while is_tabs_spaces(self.at(p)) {
                p += 1;
            }
            self.pos = p;
            self.state = if self.mode == RAW { St::Raw } else { St::Value };
            return Tok::Char(b'=');
        }
        // a blank line and a comment both match longer than the whitespace
        // run a LABEL could claim, and re2c picks the longest match
        let mut w = self.pos;
        while is_tabs_spaces(self.at(w)) {
            w += 1;
        }
        if self.at(w) == b';' || matches!(self.at(w), b'\r' | b'\n') {
            self.pos = w;
            if self.at(self.pos) == b';' {
                while self.pos < self.buf.len() && !matches!(self.at(self.pos), b'\r' | b'\n') {
                    self.pos += 1;
                }
            }
            if self.pos < self.buf.len() {
                if self.at(self.pos) == b'\r' && self.at(self.pos + 1) == b'\n' {
                    self.pos += 2;
                } else {
                    self.pos += 1;
                }
                self.line += 1;
            }
            return Tok::EndOfLine;
        }
        // `{LABEL}"["{TABS_AND_SPACES}*`
        let lab = self.label_end(self.pos);
        if lab > self.pos && self.at(lab) == b'[' {
            let mut e = lab + 1;
            while is_tabs_spaces(self.at(e)) {
                e += 1;
            }
            // EAT_TRAILING_WHITESPACE_EX('[') also eats the `[`
            let mut t = e;
            while t > self.pos {
                let ch = self.at(t - 1);
                if ch == b'[' || ch == b'\n' || ch == b'\r' || ch == b'\t' || ch == b' ' {
                    t -= 1;
                } else {
                    break;
                }
            }
            // EAT_LEADING_WHITESPACE(), as on the label rule
            let mut s = self.pos;
            while s < t && is_tabs_spaces(self.at(s)) {
                s += 1;
            }
            self.pos = e;
            self.state = St::Offset;
            return Tok::Offset(self.text(s, t));
        }
        // the longest match wins: `one` is a label, `on` is BOOL_TRUE
        match self.bool_end(lab) {
            Some((Some(t), w)) => return self.bool_token(t, w),
            Some((None, _)) => {
                self.pos += 4;
                while is_tabs_spaces(self.at(self.pos)) {
                    self.pos += 1;
                }
                return Tok::NullNull;
            }
            None => {}
        }
        // spaces are LABEL_CHARs and tabs are not, so the label wins only when
        // its run is at least as long as the whitespace run (ties go to the
        // earlier rule, {LABEL})
        if lab > self.pos && lab >= w {
            self.pos = lab;
            // EAT_LEADING_WHITESPACE()
            let mut s = self.start;
            while s < lab && is_tabs_spaces(self.at(s)) {
                s += 1;
            }
            let mut t = lab;
            while t > s && is_tabs_spaces(self.at(t - 1)) {
                t -= 1;
            }
            return Tok::Label(self.text(s, t));
        }
        if is_tabs_spaces(c) {
            // `<INITIAL,ST_RAW>{TABS_AND_SPACES}+ { goto restart; }`
            self.pos = w;
            self.start = w;
            return self.lex_initial();
        }
        // `<*>[^] { return 0; }`: an unmatched byte ends the scan
        if c == 0 {
            self.pos = self.buf.len();
            return Tok::Eof;
        }
        self.pos += 1;
        Tok::Char(c)
    }

    /// End of a `{LABEL}` run at `i`.
    fn label_end(&self, i: usize) -> usize {
        let mut p = i;
        while p < self.buf.len() && is_label_char(self.buf[p]) {
            p += 1;
        }
        p
    }

    /// re2c's `--case-inverted` makes the string literals case-insensitive
    fn bool_word(&self, w: &[u8]) -> bool {
        self.buf[self.pos..]
            .get(..w.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(w))
    }

    /// The BOOL_TRUE/BOOL_FALSE/NULL_NULL rule at the current position, if it
    /// matches at least as much as the LABEL run `lab`. The returned word is
    /// the one the rule consumed.
    fn bool_end(&self, lab: usize) -> Option<(Option<bool>, &'static [u8])> {
        for (w, t) in [
            (&b"true"[..], Some(true)),
            (b"on", Some(true)),
            (b"yes", Some(true)),
            (b"false", Some(false)),
            (b"off", Some(false)),
            (b"no", Some(false)),
            (b"none", Some(false)),
            (b"null", None),
        ] {
            // the rule eats the TABS_AND_SPACES after the word, so a space
            // (a LABEL_CHAR) can make the label run longer without beating it
            let mut e = self.pos + w.len();
            while is_tabs_spaces(self.at(e)) {
                e += 1;
            }
            if self.bool_word(w) && e >= lab {
                return Some((t, w));
            }
        }
        None
    }

    fn bool_token(&mut self, t: bool, w: &[u8]) -> Tok {
        self.pos += w.len();
        while is_tabs_spaces(self.at(self.pos)) {
            self.pos += 1;
        }
        if t { Tok::BoolTrue } else { Tok::BoolFalse }
    }

    fn lex_value(&mut self) -> Tok {
        let c = self.at(self.pos);
        // `{TABS_AND_SPACES}*{NEWLINE}`
        let mut p = self.pos;
        while is_tabs_spaces(self.at(p)) {
            p += 1;
        }
        if matches!(self.at(p), b'\r' | b'\n') {
            let c = self.at(p);
            self.pos = p + if c == b'\r' && self.at(p + 1) == b'\n' {
                2
            } else {
                1
            };
            self.state = St::Initial;
            self.line += 1;
            return Tok::EndOfLine;
        }
        // `{TABS_AND_SPACES}*[;][^\r\n]*{NEWLINE}`
        if self.at(p) == b';' {
            while self.pos < self.buf.len() && !matches!(self.at(self.pos), b'\r' | b'\n') {
                self.pos += 1;
            }
            if self.pos < self.buf.len() {
                let c = self.at(self.pos);
                self.pos += if c == b'\r' && self.at(self.pos + 1) == b'\n' {
                    2
                } else {
                    1
                };
                self.line += 1;
            }
            self.state = St::Initial;
            return Tok::EndOfLine;
        }
        // `{TABS_AND_SPACES}*["]` is declared before the bool/null rules
        if self.at(p) == b'"' {
            self.pos = p + 1;
            self.push_state(St::DoubleQuotes);
            return Tok::Char(b'"');
        }
        // the bool/null rules are shared with INITIAL (ST_VALUE lists them
        // too), but a following constant character keeps it a constant; the
        // rule itself eats the TABS_AND_SPACES after the word
        let lab = self.label_end(p);
        self.pos = p;
        match self.bool_end(lab) {
            Some((Some(t), w)) => return self.bool_token(t, w),
            Some((None, _)) => {
                self.pos += 4;
                while is_tabs_spaces(self.at(self.pos)) {
                    self.pos += 1;
                }
                return Tok::NullNull;
            }
            None => {}
        }
        match c {
            b'\'' => {
                // `"'" {SINGLE_QUOTED_CHARS}+ "'"`: an unterminated quote is
                // not this rule, and no other rule matches it
                let mut e = self.pos + 1;
                while e < self.buf.len() && self.buf[e] != b'\'' {
                    e += 1;
                }
                if e >= self.buf.len() {
                    self.pos += 1;
                    return self.lex_value();
                }
                // the rule does not leave ST_VALUE
                self.pos = e + 1;
                return Tok::Raw(self.text(self.start + 1, e));
            }
            b'$' => {
                if self.at(self.pos + 1) == b'{' {
                    self.pos += 2;
                    self.push_state(St::Varname);
                    return Tok::DollarCurly;
                }
            }
            b'|' | b'&' | b'^' | b'~' | b'!' => {
                self.pos += 1;
                while is_tabs_spaces(self.at(self.pos)) {
                    self.pos += 1;
                }
                return Tok::Char(c);
            }
            b'(' | b')' => {
                self.pos += 1;
                return Tok::Char(c);
            }
            b'=' => {
                // `yyless(0); BEGIN(INITIAL); return END_OF_LINE`
                self.state = St::Initial;
                return Tok::EndOfLine;
            }
            _ => {}
        }
        // the run of TABS_AND_SPACES is its own TC_WHITESPACE rule, so it is
        // returned before the CONSTANT / NUMBER / VALUE_CHARS+ rules that
        // start at `p`
        if p > self.start {
            self.pos = p;
            return Tok::Whitespace(self.text(self.start, p));
        }
        let con = self.constant_end(self.pos);
        let mut run = self.pos;
        while run < self.buf.len() && is_value_char(self.buf, run) {
            run += if self.buf[run] == b'$' { 2 } else { 1 };
        }
        let num = self.number_end(self.pos);
        if num > self.pos && num >= run && num >= con {
            self.pos = num;
            return Tok::Number(self.text(self.start, num));
        }
        if con > self.pos && con >= run {
            self.pos = con;
            return Tok::Constant(self.text(self.start, con));
        }
        if run > self.pos {
            self.pos = run.min(self.buf.len());
            return Tok::Str(self.text(self.start, self.pos));
        }
        // no rule matches: the scan ends
        Tok::Eof
    }

    fn constant_end(&self, i: usize) -> usize {
        if i >= self.buf.len() || !(self.buf[i].is_ascii_alphabetic() || self.buf[i] == b'_') {
            return i;
        }
        let mut p = i + 1;
        while p < self.buf.len() && (self.buf[p].is_ascii_alphanumeric() || self.buf[p] == b'_') {
            p += 1;
        }
        p
    }

    /// `NUMBER [-]?{LNUM}|{DNUM}`
    fn number_end(&self, i: usize) -> usize {
        let mut p = i;
        if self.at(p) == b'-' {
            p += 1;
        }
        let d = p;
        while self.at(p).is_ascii_digit() && p < self.buf.len() {
            p += 1;
        }
        if p > d {
            // [-]LNUM wins when it is longer than or equal to DNUM
            if self.at(p) == b'.' {
                let mut q = p + 1;
                let f = q;
                while self.at(q).is_ascii_digit() && q < self.buf.len() {
                    q += 1;
                }
                if q > f {
                    return q;
                }
            }
            return p;
        }
        // {DNUM} with an empty integer part
        if self.at(p) == b'.' {
            let mut q = p + 1;
            let f = q;
            while self.at(q).is_ascii_digit() && q < self.buf.len() {
                q += 1;
            }
            if q > f {
                return q;
            }
        }
        i
    }

    fn lex_raw(&mut self) -> Tok {
        let c = self.at(self.pos);
        if matches!(c, b'\r' | b'\n') {
            let c = self.at(self.pos);
            self.pos += if c == b'\r' && self.at(self.pos + 1) == b'\n' {
                2
            } else {
                1
            };
            self.state = St::Initial;
            self.line += 1;
            return Tok::EndOfLine;
        }
        if c == b';' {
            while self.pos < self.buf.len() && !matches!(self.at(self.pos), b'\r' | b'\n') {
                self.pos += 1;
            }
            if self.pos < self.buf.len() {
                let c = self.at(self.pos);
                self.pos += if c == b'\r' && self.at(self.pos + 1) == b'\n' {
                    2
                } else {
                    1
                };
                self.line += 1;
            }
            self.state = St::Initial;
            return Tok::EndOfLine;
        }
        // RAW_VALUE_CHARS [^\n\r;\000] with the trailing-comment scan
        let mut e = self.pos;
        let mut sc: Option<usize> = None;
        while e < self.buf.len() {
            match self.buf[e] {
                b'\n' | b'\r' | 0 => break,
                b';' => {
                    if sc.is_none() {
                        sc = Some(e);
                    }
                    e += 1;
                }
                b'"' => {
                    if self.buf[self.pos] == b'"' {
                        sc = None;
                    }
                    e += 1;
                }
                _ => e += 1,
            }
        }
        let mut end = sc.unwrap_or(e);
        while end > self.start && matches!(self.at(end - 1), b'\n' | b'\r' | b'\t' | b' ') {
            end -= 1;
        }
        self.pos = e;
        let mut from = self.start;
        // eat leading whitespace, then one pair of double quotes
        while from < end && is_tabs_spaces(self.buf[from]) {
            from += 1;
        }
        if end > from + 1 && self.buf[from] == b'"' && self.buf[end - 1] == b'"' {
            from += 1;
            end -= 1;
        }
        Tok::Raw(self.text(from, end))
    }

    /// `<ST_SECTION_RAW,ST_SECTION_VALUE>"]"{TABS_AND_SPACES}*{NEWLINE}?`
    fn end_section(&mut self) -> Tok {
        let mut p = self.pos + 1;
        while is_tabs_spaces(self.at(p)) {
            p += 1;
        }
        if matches!(self.at(p), b'\r' | b'\n') {
            let ch = self.at(p);
            p += if ch == b'\r' && self.at(p + 1) == b'\n' {
                2
            } else {
                1
            };
        }
        self.pos = p;
        self.state = St::Initial;
        self.line += 1;
        Tok::Char(b']')
    }

    fn lex_section_raw(&mut self) -> Tok {
        match self.at(self.pos) {
            b']' => return self.end_section(),
            // SECTION_RAW_CHARS excludes newlines and ST_SECTION_RAW has no
            // rule for them, so `<*>[^]` ends the scan
            b'\r' | b'\n' => return Tok::Eof,
            _ => {}
        }
        let mut e = self.pos;
        while e < self.buf.len() && !matches!(self.buf[e], b']' | b'\n' | b'\r') {
            e += 1;
        }
        self.pos = e;
        Tok::Raw(self.text(self.start, e))
    }

    fn lex_section_value(&mut self) -> Tok {
        self.lex_shared(is_section_value_char, true)
    }

    fn lex_offset(&mut self) -> Tok {
        self.lex_shared(is_section_value_char, false)
    }

    fn lex_var_fallback(&mut self) -> Tok {
        // `<ST_VARNAME,ST_VAR_FALLBACK>"}"` pops the state
        if self.at(self.pos) == b'}' {
            self.pos += 1;
            self.pop_state();
            return Tok::Char(b'}');
        }
        self.lex_shared(is_fallback_char, false)
    }

    /// The rules ST_SECTION_VALUE, ST_OFFSET and ST_VAR_FALLBACK share.
    fn lex_shared(&mut self, raw_char: fn(&[u8], usize) -> bool, section: bool) -> Tok {
        let c = self.at(self.pos);
        // `{TABS_AND_SPACES}*"]"` (ST_OFFSET) / `"]"{TABS_AND_SPACES}*{NEWLINE}?`
        if section && c == b']' {
            return self.end_section();
        }
        if !section && c == b']' {
            let mut p = self.pos;
            while is_tabs_spaces(self.at(p)) {
                p += 1;
            }
            if self.at(p) == b']' {
                self.pos = p + 1;
                self.state = St::Initial;
                return Tok::Char(b']');
            }
        }
        if c == b'$' && self.at(self.pos + 1) == b'{' {
            self.pos += 2;
            self.push_state(St::Varname);
            return Tok::DollarCurly;
        }
        if c == b'\'' && !section {
            // ST_OFFSET shares the single-quoted rule with ST_VALUE
            let mut e = self.pos + 1;
            while e < self.buf.len() && self.buf[e] != b'\'' {
                e += 1;
            }
            if e < self.buf.len() {
                self.pos = e + 1;
                return Tok::Raw(self.text(self.start + 1, e));
            }
        }
        if c == b'\'' && section {
            let mut e = self.pos + 1;
            while e < self.buf.len() && self.buf[e] != b'\'' {
                e += 1;
            }
            if e < self.buf.len() {
                self.pos = e + 1;
                return Tok::Raw(self.text(self.start + 1, e));
            }
        }
        if c == b'"' {
            self.pos += 1;
            self.push_state(St::DoubleQuotes);
            return Tok::Char(b'"');
        }
        if is_tabs_spaces(c) {
            let mut p = self.pos;
            while is_tabs_spaces(self.at(p)) {
                p += 1;
            }
            // `{TABS_AND_SPACES}*["]` is the quoted-string rule
            if self.at(p) == b'"' {
                self.pos = p + 1;
                self.push_state(St::DoubleQuotes);
                return Tok::Char(b'"');
            }
            self.pos = p;
            return Tok::Whitespace(self.text(self.start, p));
        }
        let con = self.constant_end(self.pos);
        if con > self.pos {
            self.pos = con;
            return Tok::Constant(self.text(self.start, con));
        }
        let num = self.number_end(self.pos);
        if num > self.pos {
            self.pos = num;
            return Tok::Number(self.text(self.start, num));
        }
        let mut e = self.pos;
        while e < self.buf.len() && raw_char(self.buf, e) {
            // `\` escapes the next char; LITERAL_DOLLAR swallows it
            if self.buf[e] == b'\\' || self.buf[e] == b'$' {
                e += 2;
            } else {
                e += 1;
            }
        }
        if e > self.pos {
            self.pos = e.min(self.buf.len());
            return Tok::Str(self.text(self.start, self.pos));
        }
        if self.state == St::VarFallback {
            // `<*>[^] { return 0; }`: a newline has no fallback-state rule,
            // so an unclosed `${name:-...` ends the scan here.
            self.pos += 1;
            return Tok::Eof;
        }
        // `'` inside a section name has no rule of its own
        self.pos += 1;
        Tok::Char(c)
    }

    fn lex_double_quotes(&mut self) -> Tok {
        let c = self.at(self.pos);
        // `{DOLLAR_CURLY}` is declared before the `[^]` rule
        if c == b'$' && self.at(self.pos + 1) == b'{' {
            self.pos += 2;
            self.push_state(St::Varname);
            return Tok::DollarCurly;
        }
        // `["]{TABS_AND_SPACES}*`
        if c == b'"' {
            let mut p = self.pos + 1;
            while is_tabs_spaces(self.at(p)) {
                p += 1;
            }
            self.pos = p;
            self.pop_state();
            return Tok::Char(b'"');
        }
        // `[^]`: up to the next quote or `${`
        let mut e = self.pos;
        while e < self.buf.len() {
            match self.buf[e] {
                b'"' => break,
                b'$' if self.at(e + 1) == b'{' => break,
                b'\\' => {
                    let esc = self.at(e + 1);
                    // `key="C:\path\"`: the backslash before a line end does
                    // not escape the quote
                    if esc == b'"'
                        && (e + 2 >= self.buf.len() || matches!(self.at(e + 2), b'\n' | b'\r'))
                    {
                        // the scan stops on the quote itself, so the `"` rule
                        // closes the string next
                        e += 1;
                        break;
                    }
                    e += 2;
                }
                _ => e += 1,
            }
        }
        let e = e.min(self.buf.len());
        self.pos = e;
        let raw = self.text(self.start, e);
        // zend_ini_escape_string: only \" \\ \$ lose the backslash
        let mut out = Vec::with_capacity(raw.len());
        let mut i = 0;
        while i < raw.len() {
            if raw[i] == b'\\' {
                i += 1;
                if i >= raw.len() {
                    out.push(b'\\');
                    continue;
                }
                match raw[i] {
                    b'"' | b'\\' | b'$' => out.push(raw[i]),
                    _ => {
                        out.push(b'\\');
                        out.push(raw[i]);
                    }
                }
            } else {
                out.push(raw[i]);
            }
            if raw[i] == b'\n' {
                self.line += 1;
            }
            i += 1;
        }
        Tok::Quoted(out)
    }

    fn lex_varname(&mut self) -> Tok {
        let c = self.at(self.pos);
        // the rule matches one LABEL_CHAR, then checks for `:-` right after it
        if is_label_char(c) && self.at(self.pos + 1) == b':' && self.at(self.pos + 2) == b'-' {
            self.pos += 2;
            self.pop_state();
            self.push_state(St::VarFallback);
            return Tok::Fallback;
        }
        if c == b':' && self.at(self.pos + 1) == b'-' {
            self.pos += 2;
            self.pop_state();
            self.push_state(St::VarFallback);
            return Tok::Fallback;
        }
        if c == b'}' {
            self.pos += 1;
            self.pop_state();
            return Tok::Char(b'}');
        }
        // `<*>[^] { return 0; }`: a character no ST_VARNAME rule matches is
        // the end of the scan, not that character. `\t` after `${ ` is
        // "unexpected end of file", not "unexpected '\t'".
        if !is_label_char(c) {
            self.pos += 1;
            return Tok::Eof;
        }
        // the LABEL_CHAR start, then the scanner's own stop set
        let mut e = self.pos + 1;
        while e < self.buf.len() {
            let ch = self.buf[e];
            let stop = match ch {
                b'=' | b'\n' | b'\r' | b'\t' | b';' | b'&' | b'|' | b'^' | b'$' | b'~' | b'('
                | b')' | b'{' | b'}' | b'!' | b'"' | b'[' | b']' => true,
                b':' => self.at(e + 1) == b'-',
                _ => false,
            };
            if stop {
                break;
            }
            e += 1;
        }
        self.pos = e;
        let mut s = self.start;
        let mut t = e;
        while s < t && is_tabs_spaces(self.buf[s]) {
            s += 1;
        }
        while t > s && is_tabs_spaces(self.buf[t - 1]) {
            t -= 1;
        }
        Tok::Varname(self.text(s, t))
    }
}

/// `zend_ini_get_constant`: a known constant is replaced by its string value;
/// a name with `:` is never one.
fn get_constant(vm: &mut Vm, w: &[u8]) -> V {
    if !w.contains(&b':')
        && let Some(c) = vm.lookup_constant(w, true)
    {
        // zend_ini_get_constant uses zval_get_string_func, not the silent
        // conversion: a long keeps its decimal spelling, never the raw name
        let bytes = vm.to_zstr(&c).map(|s| s.to_vec()).unwrap_or_default();
        return V::str(bytes);
    }
    V::str(w.to_vec())
}

/// `zend_ini_get_var`: configuration directive (`PG(configuration_hash)` /
/// `zend_get_configuration_directive`), then the environment, then the
/// fallback. Unknown `-d` names live only in `vm.cfg`, not the live
/// `vm.ini` table that `ini_get` reads.
fn get_var(vm: &mut Vm, name: &[u8], fallback: Option<V>) -> V {
    if let Some(v) = vm.cfg.get(name).cloned() {
        // zend_ini_get_var copies Z_STRVAL of the configuration zval
        let bytes = match v {
            Zval::Str(s) => s.to_vec(),
            other => vm.to_zstr(&other).map(|s| s.to_vec()).unwrap_or_default(),
        };
        return V::str(bytes);
    }
    if let Some(v) = std::env::var_os(String::from_utf8_lossy(name).as_ref()) {
        use crate::platform::OsStrExt;
        return V::str(v.as_bytes().to_vec());
    }
    match fallback {
        Some(f) => V::str(f.s),
        None => V::str(Vec::new()),
    }
}

/// C `atoi`, which is what `get_int_val` applies to an operand.
pub(crate) fn atoi(s: &[u8]) -> i32 {
    let mut i = 0;
    while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
        i += 1;
    }
    let mut neg = false;
    if let Some(&c) = s.get(i)
        && (c == b'-' || c == b'+')
    {
        neg = c == b'-';
        i += 1;
    }
    let mut v: i32 = 0;
    while i < s.len() && s[i].is_ascii_digit() {
        v = v.wrapping_mul(10).wrapping_add((s[i] - b'0') as i32);
        i += 1;
    }
    if neg { v.wrapping_neg() } else { v }
}

/// The operator kinds `zend_ini_do_op` handles.
fn do_op(op: u8, a: &V, b: Option<&V>, mode: i64) -> V {
    let x = atoi(&a.s);
    let y = b.map(|v| atoi(&v.s)).unwrap_or(0);
    let r = match op {
        b'|' => x | y,
        b'&' => x & y,
        b'^' => x ^ y,
        b'~' => !x,
        b'!' => (x == 0) as i32,
        _ => 0,
    };
    if mode == TYPED {
        V::number(r.to_string().into_bytes())
    } else {
        V::str(r.to_string().into_bytes())
    }
}

/// `convert_to_number` / `normalize_value` for INI_SCANNER_TYPED.
fn normalize(v: V, mode: i64) -> V {
    if mode != TYPED || v.kind != K::Num {
        return v;
    }
    match crate::vm::ops::is_numeric_str(&v.s, true) {
        Some(info) if !info.trailing => V::number(v.s),
        _ => V::str(v.s),
    }
}

enum PE {
    Tok(Tok),
}

/// The INI grammar (`zend_ini_parser.y`) over the token stream, writing the
/// result the way `php_simple_ini_parser_cb`/`php_ini_parser_cb_with_sections`
/// do.
struct Parser<'a, 'b, 'stack> {
    sc: Scanner<'a>,
    vm: &'b mut Vm<'stack>,
    mode: i64,
    /// the current section's key in `root` (`BG(active_ini_file_section)`)
    section_key: Option<Key>,
    /// `process_sections`
    sections: bool,
    /// `php_ini_parser_cb`: PATH/HOST sections divert their entries out of the
    /// global hash. CLI never applies those sections, so the diverted entries
    /// are dropped.
    sapi_sections: bool,
    skip_entries: bool,
    root: ZArray,
    extensions: Option<Vec<Vec<u8>>>,
    peeked: Option<PE>,
}

impl<'a, 'b, 'stack> Parser<'a, 'b, 'stack> {
    fn raw(&mut self) -> Result<Tok, String> {
        Ok(self.sc.next())
    }

    fn peek(&mut self) -> Result<&Tok, String> {
        if self.peeked.is_none() {
            let t = self.raw()?;
            self.peeked = Some(PE::Tok(t));
        }
        match &self.peeked {
            Some(PE::Tok(t)) => Ok(t),
            _ => unreachable!(),
        }
    }

    fn next_tok(&mut self) -> Result<Tok, String> {
        if let Some(PE::Tok(t)) = self.peeked.take() {
            return Ok(t);
        }
        self.raw()
    }

    fn line(&self) -> u32 {
        self.sc.line
    }

    fn err_unexpected(&self, tok: &Tok, expected: &[&str]) -> String {
        let name = tok_name(tok);
        if expected.is_empty() {
            format!("syntax error, unexpected {name}")
        } else {
            format!(
                "syntax error, unexpected {name}, expecting {}",
                expected.join(" or ")
            )
        }
    }

    fn statements(&mut self) -> Result<(), String> {
        loop {
            let t = self.next_tok()?;
            match t {
                Tok::Eof => return Ok(()),
                Tok::EndOfLine => continue,
                Tok::Section => {
                    let name = self.section_string()?;
                    match self.next_tok()? {
                        Tok::Char(b']') => {}
                        other => {
                            let e = self.err_unexpected(&other, &["']'"]);
                            return Err(e);
                        }
                    }
                    self.begin_section(name);
                }
                Tok::Label(l) => match self.next_tok()? {
                    Tok::Char(b'=') => {
                        let v = self.string_or_value()?;
                        self.entry(l, v);
                    }
                    Tok::EndOfLine | Tok::Eof => {
                        // a bare label: nothing to do
                    }
                    other => {
                        let e = self.err_unexpected(&other, &["'='"]);
                        return Err(e);
                    }
                },
                Tok::Offset(name) => {
                    let off = self.option_offset()?;
                    match self.next_tok()? {
                        Tok::Char(b']') => {}
                        other => {
                            let e = self.err_unexpected(&other, &["']'"]);
                            return Err(e);
                        }
                    }
                    match self.next_tok()? {
                        Tok::Char(b'=') => {}
                        other => {
                            let e = self.err_unexpected(&other, &["'='"]);
                            return Err(e);
                        }
                    }
                    let v = self.string_or_value()?;
                    self.pop_entry(name, off, v);
                }
                other => {
                    let e = self.err_unexpected(&other, &[]);
                    return Err(e);
                }
            }
        }
    }

    fn string_or_value(&mut self) -> Result<V, String> {
        match self.peek()? {
            Tok::EndOfLine | Tok::Eof => {
                self.next_tok()?;
                Ok(V::str(Vec::new()))
            }
            Tok::BoolTrue => {
                self.next_tok()?;
                Ok(V {
                    s: b"1".to_vec(),
                    kind: K::True,
                })
            }
            Tok::BoolFalse => {
                self.next_tok()?;
                Ok(V {
                    s: Vec::new(),
                    kind: K::False,
                })
            }
            Tok::NullNull => {
                self.next_tok()?;
                Ok(V {
                    s: Vec::new(),
                    kind: K::Null,
                })
            }
            _ => {
                let v = self.expr(0)?;
                Ok(normalize(v, self.mode))
            }
        }
    }

    fn option_offset(&mut self) -> Result<V, String> {
        match self.peek()? {
            Tok::Char(b']') | Tok::Eof => Ok(V::str(Vec::new())),
            _ => self.var_string_list(false),
        }
    }

    fn section_string(&mut self) -> Result<V, String> {
        match self.peek()? {
            Tok::Char(b']') | Tok::Eof => Ok(V::str(Vec::new())),
            _ => self.var_string_list(true),
        }
    }

    /// `var_string_list` (`section = true` adds the bare TC_STRING rule).
    fn var_string_list(&mut self, section: bool) -> Result<V, String> {
        let mut out = self.var_item(section)?;
        loop {
            match self.peek()? {
                Tok::DollarCurly | Tok::Char(b'"') => {
                    let v = self.var_item(section)?;
                    out.s.extend_from_slice(&v.s);
                    out.kind = K::Str;
                }
                Tok::Constant(_)
                | Tok::Raw(_)
                | Tok::Number(_)
                | Tok::Str(_)
                | Tok::Whitespace(_) => {
                    let v = self.var_item(section)?;
                    out.s.extend_from_slice(&v.s);
                    out.kind = K::Str;
                }
                _ => break,
            }
        }
        Ok(out)
    }

    fn var_item(&mut self, section: bool) -> Result<V, String> {
        let t = self.next_tok()?;
        Ok(match t {
            Tok::DollarCurly => self.cfg_var_ref()?,
            Tok::Char(b'"') => self.encapsed()?,
            // a section name takes `constant_literal`, which keeps TC_CONSTANT
            // verbatim (zend_ini_parser.y:421)
            Tok::Constant(c) if !section => get_constant(self.vm, &c),
            Tok::Constant(c) => V::str(c),
            Tok::Number(n) => V::number(n),
            Tok::Raw(s) | Tok::Str(s) | Tok::Whitespace(s) => V::str(s),
            other => {
                let e = self.err_unexpected(&other, &[]);
                return Err(e);
            }
        })
    }

    /// `'"' encapsed_list '"'`
    fn encapsed(&mut self) -> Result<V, String> {
        let mut out = V::str(Vec::new());
        loop {
            let t = self.next_tok()?;
            match t {
                Tok::Char(b'"') => return Ok(out),
                Tok::Quoted(s) => {
                    out.s.extend_from_slice(&s);
                    out.kind = K::Str;
                }
                Tok::DollarCurly => {
                    let v = self.cfg_var_ref()?;
                    out.s.extend_from_slice(&v.s);
                    out.kind = K::Str;
                }
                other => {
                    let e = self
                        .err_unexpected(&other, &["TC_DOLLAR_CURLY", "TC_QUOTED_STRING", "'\"'"]);
                    return Err(e);
                }
            }
        }
    }

    /// `TC_DOLLAR_CURLY TC_VARNAME ['TC_FALLBACK' fallback] '}'`
    fn cfg_var_ref(&mut self) -> Result<V, String> {
        let name = match self.next_tok()? {
            Tok::Varname(n) => n,
            other => {
                let e = self.err_unexpected(&other, &["TC_VARNAME"]);
                return Err(e);
            }
        };
        let mut fallback = None;
        let mut had_fallback = false;
        if self.peek()? == &Tok::Fallback {
            self.next_tok()?;
            had_fallback = true;
            fallback = Some(self.fallback()?);
        }
        match self.next_tok()? {
            Tok::Char(b'}') => {}
            other => {
                let expected = if had_fallback {
                    &["'}'"][..]
                } else {
                    &["TC_FALLBACK", "'}'"][..]
                };
                let e = self.err_unexpected(&other, expected);
                return Err(e);
            }
        }
        Ok(get_var(self.vm, &name, fallback))
    }

    fn fallback(&mut self) -> Result<V, String> {
        match self.peek()? {
            Tok::Char(b'}') | Tok::Eof => Ok(V::str(Vec::new())),
            _ => self.var_string_list(false),
        }
    }

    /// The `expr` rules: `|`, `&`, `^` share one left-associative level, and
    /// `~`, `!` bind tighter.
    fn expr(&mut self, _min: u8) -> Result<V, String> {
        let mut lhs = self.unary()?;
        while let Tok::Char(c @ (b'|' | b'&' | b'^')) = self.peek()? {
            let op = *c;
            self.next_tok()?;
            let rhs = self.unary()?;
            lhs = do_op(op, &lhs, Some(&rhs), self.mode);
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> Result<V, String> {
        match self.peek()? {
            Tok::Char(c @ (b'~' | b'!')) => {
                let c = *c;
                self.next_tok()?;
                let v = self.unary()?;
                Ok(do_op(c, &v, None, self.mode))
            }
            Tok::Char(b'(') => {
                self.next_tok()?;
                let v = self.expr(0)?;
                match self.next_tok()? {
                    Tok::Char(b')') => Ok(v),
                    other => {
                        let e = self.err_unexpected(&other, &["')'"]);
                        Err(e)
                    }
                }
            }
            _ => self.var_string_list(false),
        }
    }

    // ---- the callbacks ---------------------------------------------------

    /// The array entries land in: the active section, or the result itself.
    fn with_active<R>(&mut self, edit: impl FnOnce(&mut ZArray) -> R) -> R {
        let Some(k) = self.section_key.clone() else {
            return edit(&mut self.root);
        };
        self.root
            .update(&k, |slot| {
                let Zval::Arr(rc) = slot else {
                    unreachable!("invalid ini section")
                };
                let a = ArrayHandle::get_mut(rc).expect("active ini section is shared");
                edit(a)
            })
            .unwrap()
    }

    /// `php_ini_parser_cb_with_sections` (ZEND_INI_PARSER_SECTION). Without
    /// `process_sections` the header is a no-op and its entries stay at the
    /// top level (`php_simple_ini_parser_cb`). The SAPI loader
    /// (`php_ini_parser_cb`) instead diverts a PATH/HOST section with a
    /// non-empty key and leaves `active_ini_hash` there for every later entry.
    fn begin_section(&mut self, name: V) {
        if self.sapi_sections {
            self.note_sapi_section(&name.s);
            return;
        }
        if !self.sections {
            return;
        }
        let k = Key::from_bytes(&name.s);
        self.root.set(k.clone(), Zval::arr(ZArray::new()));
        self.section_key = Some(k);
    }

    /// A PATH/HOST header whose key survives the same trim as `php_ini.c`.
    /// A later non-special header does not restore the global hash.
    fn note_sapi_section(&mut self, name: &[u8]) {
        let Some((prefix, mut key)) = name.split_at_checked(4) else {
            return;
        };
        if !prefix.eq_ignore_ascii_case(b"PATH") && !prefix.eq_ignore_ascii_case(b"HOST") {
            return;
        }
        while key.last().is_some_and(|&c| c == b'/' || c == b'\\') {
            key = &key[..key.len() - 1];
        }
        while key
            .first()
            .is_some_and(|&c| c == b'=' || c == b' ' || c == b'\t')
        {
            key = &key[1..];
        }
        if !key.is_empty() {
            self.skip_entries = true;
        }
    }

    /// `ZEND_INI_PARSER_ENTRY`
    fn entry(&mut self, name: Vec<u8>, v: V) {
        if self.skip_entries {
            return;
        }
        let val = self.zval(v);
        if name.eq_ignore_ascii_case(b"extension")
            && let (Some(extensions), Zval::Str(value)) = (&mut self.extensions, &val)
        {
            extensions.push(value.as_bytes().to_vec());
        }
        self.with_active(|a| a.set(Key::from_bytes(&name), val));
    }

    /// `ZEND_INI_PARSER_POP_ENTRY`
    fn pop_entry(&mut self, name: Vec<u8>, off: V, v: V) {
        if self.skip_entries {
            return;
        }
        let val = self.zval(v);
        let key = if name.len() > 1 && name[0] == b'0' {
            Key::Str(ZStr::from_slice(&name))
        } else {
            Key::from_bytes(&name)
        };
        // the existing value is reused when it is an array, replaced otherwise
        let fresh = self.with_active(|a| {
            a.query(&key, |value| match value {
                Zval::Arr(rc) => (**rc).clone(),
                _ => ZArray::new(),
            })
            .unwrap_or_else(ZArray::new)
        });
        let mut sub = fresh;
        if off.s.is_empty() {
            sub.push(val);
        } else {
            let k = Key::from_bytes(&off.s);
            sub.set(k, val);
        }
        self.with_active(|a| a.set(key, Zval::arr(sub)));
    }

    /// The zval `string_or_value` produced: in INI_SCANNER_TYPED a number
    /// token becomes int/float and the bool/null tokens keep their type;
    /// everything else is a string.
    fn zval(&mut self, v: V) -> Zval {
        if self.mode != TYPED {
            return Zval::Str(ZStr::new(v.s));
        }
        match v.kind {
            K::True => Zval::Bool(true),
            K::False => Zval::Bool(false),
            K::Null => Zval::Null,
            K::Str => Zval::Str(ZStr::new(v.s)),
            K::Num => match crate::vm::ops::is_numeric_str(&v.s, true) {
                Some(info) if !info.trailing => match info.num {
                    crate::vm::ops::Num::Long(l) => Zval::Long(l),
                    crate::vm::ops::Num::Double(d) => Zval::Double(d),
                },
                _ => Zval::Str(ZStr::new(v.s)),
            },
        }
    }
}

/// The names `zend_ini_parser.y` gives its tokens, as `yytname` spells them.
fn tok_name(t: &Tok) -> String {
    match t {
        Tok::Section => "TC_SECTION".into(),
        Tok::Raw(_) => "TC_RAW".into(),
        Tok::Constant(_) => "TC_CONSTANT".into(),
        Tok::Number(_) => "TC_NUMBER".into(),
        Tok::Str(_) => "TC_STRING".into(),
        Tok::Whitespace(_) => "TC_WHITESPACE".into(),
        Tok::Label(_) => "TC_LABEL".into(),
        Tok::Offset(_) => "TC_OFFSET".into(),
        Tok::DollarCurly => "TC_DOLLAR_CURLY".into(),
        Tok::Varname(_) => "TC_VARNAME".into(),
        Tok::Quoted(_) => "TC_QUOTED_STRING".into(),
        Tok::Fallback => "TC_FALLBACK".into(),
        Tok::BoolTrue => "BOOL_TRUE".into(),
        Tok::BoolFalse => "BOOL_FALSE".into(),
        Tok::NullNull => "NULL_NULL".into(),
        Tok::EndOfLine => "END_OF_LINE".into(),
        Tok::Eof => "end of file".into(),
        Tok::Char(c) => format!("'{}'", *c as char),
    }
}

/// `zend_parse_ini_string`/`zend_parse_ini_file`: `None` when the input does
/// not parse (the warning has already been reported).
pub fn parse(
    vm: &mut Vm,
    src: &[u8],
    sections: bool,
    mode: i64,
    filename: Option<&str>,
) -> Option<ZArray> {
    parse_impl(vm, src, sections, mode, filename, false, false).map(|(root, _)| root)
}

/// The main `php.ini` loader (`php_ini_parser_cb`): entries under a PATH or
/// HOST section stay out of the global hash. CLI does not apply those sections.
pub fn parse_sapi(vm: &mut Vm, src: &[u8], filename: Option<&str>) -> Option<ZArray> {
    parse_impl(vm, src, false, NORMAL, filename, false, true).map(|(root, _)| root)
}

/// Startup parser events preserve repeated extension= entries. PHP's public
/// parse_ini_* functions retain their ordinary last-value-wins array behavior.
pub fn parse_startup(
    vm: &mut Vm,
    src: &[u8],
    filename: Option<&str>,
) -> Option<(ZArray, Vec<Vec<u8>>)> {
    parse_impl(vm, src, false, NORMAL, filename, true, true)
}

fn parse_impl(
    vm: &mut Vm,
    src: &[u8],
    sections: bool,
    mode: i64,
    filename: Option<&str>,
    extensions: bool,
    sapi_sections: bool,
) -> Option<(ZArray, Vec<Vec<u8>>)> {
    if !matches!(mode, NORMAL | RAW | TYPED) {
        vm.warn("Invalid scanner mode");
        return None;
    }
    let mut p = Parser {
        sc: Scanner::new(src, mode),
        vm,
        mode,
        section_key: None,
        sections,
        sapi_sections,
        skip_entries: false,
        root: ZArray::new(),
        extensions: extensions.then(Vec::new),
        peeked: None,
    };
    match p.statements() {
        Ok(()) => {
            // the last section's entries stay in BG(active_ini_file_section),
            // which already lives in the result
            Some((p.root, p.extensions.unwrap_or_default()))
        }
        Err(msg) => {
            let line = p.line();
            let file = filename.unwrap_or("Unknown");
            p.vm.warn(format!("{msg} in {file} on line {line}\n"));
            None
        }
    }
}

fn mode_of(_vm: &mut Vm, v: &Zval) -> i64 {
    crate::vm::ops::to_long(v)
}

fn parse_ini_string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let src = vm.zval_to_bytes_silent(&arg(args, 0));
    let sections = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    let mode = if has_arg(args, 2) {
        mode_of(vm, &arg(args, 2))
    } else {
        NORMAL
    };
    match parse(vm, &src, sections, mode, None) {
        Some(a) => Zval::from(a),
        None => Zval::Bool(false),
    }
}

fn parse_ini_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = vm.zval_to_bytes_silent(&arg(args, 0));
    if path.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let sections = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    let mode = if has_arg(args, 2) {
        mode_of(vm, &arg(args, 2))
    } else {
        NORMAL
    };
    // the ini scanner reports errors against the name as passed
    let shown = String::from_utf8_lossy(&super::fs::abs_path(vm, &path)).into_owned();
    // php_fopen_wrapper_for_zend opens with USE_PATH (main.c:1651)
    let path = {
        use crate::platform::OsStrExt;
        vm.resolve_include_path(vm.caller_frame_idx(), &path)
            .map(|p| p.as_os_str().as_bytes().to_vec())
            .unwrap_or(path)
    };
    // zend_stream_fixup opens it like an include: a data:// URL needs
    // allow_url_include (zend_stream.c:137)
    let Some(bytes) = super::streams::open_for_scanning(vm, &path, "parse_ini_file") else {
        return Zval::Bool(false);
    };
    match parse(vm, &bytes, sections, mode, Some(&shown)) {
        Some(a) => Zval::from(a),
        None => Zval::Bool(false),
    }
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    crate::builtins::signatures::Function {
        name: "php_ini_loaded_file",
        module: "standard",
        handler: |vm, _| {
            vm.ini_loaded_file
                .clone()
                .map(Zval::Str)
                .unwrap_or(Zval::Bool(false))
        },
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![],
            return_type: Some(crate::types::TypeDecl::simple(34)),
            flags: 4096,
            required: Some(0),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "php_ini_scanned_files",
        module: "standard",
        handler: |vm, _| {
            vm.ini_scanned_files
                .clone()
                .map(Zval::Str)
                .unwrap_or(Zval::Bool(false))
        },
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![],
            return_type: Some(crate::types::TypeDecl::simple(34)),
            flags: 4096,
            required: Some(0),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("standard", parse_ini_string(
        php_param!(ini_string: string),
        php_param!(process_sections: bool = php_default!(false)),
        php_param!(scanner_mode: int = php_constant_default!(INI_SCANNER_NORMAL))
    ) -> (false|array)),
    php_function!("standard", parse_ini_file(
        php_param!(filename: string),
        php_param!(process_sections: bool = php_default!(false)),
        php_param!(scanner_mode: int = php_constant_default!(INI_SCANNER_NORMAL))
    ) -> (false|array)),
];
