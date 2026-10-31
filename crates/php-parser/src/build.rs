//! Helpers the grammar actions call to build AST nodes.

use php_ast::*;
use php_lexer::TokenKind as K;

use crate::lit::{self, Num};
use crate::tok::Tok;

pub fn expr(kind: ExprKind, line: u32) -> Expr {
    Expr { kind, line }
}

pub fn boxed(e: Expr) -> Box<Expr> {
    Box::new(e)
}

pub fn text(src: &[u8], t: &Tok) -> Bytes {
    src[t.start..t.end].to_vec()
}

/// `$name` token text without the `$`.
pub fn var_name(src: &[u8], t: &Tok) -> Bytes {
    src[t.start + 1..t.end].to_vec()
}

pub fn name_from(src: &[u8], t: &Tok, kind: NameKind) -> Name {
    let skip = match kind {
        NameKind::Unqualified => 0,
        NameKind::FullyQualified => 1,
        NameKind::Relative => "namespace\\".len(),
    };
    Name { kind, text: src[t.start + skip..t.end].to_vec() }
}

pub fn number(src: &[u8], t: &Tok) -> Expr {
    let kind = match lit::parse_number(&src[t.start..t.end]) {
        Num::Int(v) => ExprKind::Int(v),
        Num::Float(v) => ExprKind::Float(v),
    };
    expr(kind, t.line)
}

/// A `'...'` or `"..."` constant string token (with optional `b` prefix).
pub fn const_string(src: &[u8], t: &Tok) -> Expr {
    let raw = &src[t.start..t.end];
    let raw = if matches!(raw[0], b'b' | b'B') { &raw[1..] } else { raw };
    let body = &raw[1..raw.len() - 1];
    let value = if raw[0] == b'\'' { lit::unescape_single(body) } else { lit::unescape_double(body, b'"') };
    expr(ExprKind::Str(value), t.line)
}

/// Literal chunk of an interpolated string or heredoc body.
pub fn encaps_lit(src: &[u8], t: &Tok, quote: u8) -> EncapsPart {
    EncapsPart::Lit(lit::unescape_double(&src[t.start..t.end], quote))
}

pub fn magic(t: K) -> MagicConst {
    match t {
        K::Line => MagicConst::Line,
        K::File => MagicConst::File,
        K::Dir => MagicConst::Dir,
        K::ClassC => MagicConst::Class,
        K::TraitC => MagicConst::Trait,
        K::MethodC => MagicConst::Method,
        K::FuncC => MagicConst::Function,
        K::PropertyC => MagicConst::Property,
        _ => MagicConst::Namespace,
    }
}

pub fn modifier(m: &mut Modifiers, k: K) -> Result<(), &'static str> {
    let slot = match k {
        K::Public => &mut m.public,
        K::Protected => &mut m.protected,
        K::Private => &mut m.private,
        K::PublicSet => &mut m.public_set,
        K::ProtectedSet => &mut m.protected_set,
        K::PrivateSet => &mut m.private_set,
        K::Static => &mut m.is_static,
        K::Abstract => &mut m.is_abstract,
        K::Final => &mut m.is_final,
        _ => &mut m.readonly,
    };
    if *slot {
        return Err("Multiple modifiers of the same kind are not allowed");
    }
    *slot = true;
    Ok(())
}

pub type LalrError = lalrpop_util::ParseError<usize, Tok, crate::ParseError>;

pub fn user_err(line: u32, message: &str) -> LalrError {
    lalrpop_util::ParseError::User { error: crate::ParseError { line, message: message.to_string(), offset: 0, scanner: false } }
}

/// Attach arguments to a callee, turning member accesses into method calls.
pub fn make_call(callee: Expr, args: Option<Vec<Arg>>) -> Expr {
    let line = callee.line;
    let kind = match callee.kind {
        ExprKind::Prop(o, m) => ExprKind::MethodCall(o, m, args),
        ExprKind::NullsafeProp(o, m) => ExprKind::NullsafeMethodCall(o, m, args),
        ExprKind::ClassConst(c, m) => ExprKind::StaticCall(c, m, args),
        ExprKind::StaticProp(c, n) => ExprKind::StaticCall(c, MemberName::Expr(n), args),
        ExprKind::Const(n) => ExprKind::Call(Box::new(Expr { kind: ExprKind::Name(n), line }), args),
        other => ExprKind::Call(Box::new(Expr { kind: other, line }), args),
    };
    Expr { kind, line }
}

/// `Foo` used as the class part of `Foo::x`.
pub fn class_ref(e: Expr) -> Expr {
    match e.kind {
        ExprKind::Const(n) => Expr { kind: ExprKind::Name(n), line: e.line },
        _ => e,
    }
}

/// Lexer token kind of a parser token (for punctuation-free keyword tokens).
pub fn tok_kind(t: &Tok) -> K {
    match t.kind {
        crate::tok::Tk::T(k) => k,
        _ => K::BadCharacter,
    }
}

/// One piece of an interpolated string before decoding.
pub enum RawPart {
    Chunk(Tok),
    Expr(Expr),
}

/// Decode a `"..."` / backtick body: escapes in literal chunks, expressions kept.
pub fn quoted_parts(src: &[u8], raw: Vec<RawPart>, quote: u8) -> Vec<EncapsPart> {
    raw.into_iter()
        .map(|p| match p {
            RawPart::Chunk(t) => encaps_lit(src, &t, quote),
            RawPart::Expr(e) => EncapsPart::Expr(e),
        })
        .collect()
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
/// `<<<LABEL` and closing-label tokens.
pub fn heredoc_parts(src: &[u8], start: &Tok, raw: Vec<RawPart>, end: &Tok) -> Vec<EncapsPart> {
    let nowdoc = src[start.start..start.end].contains(&b'\'');
    let indent = src[end.start..end.end].iter().take_while(|b| matches!(b, b' ' | b'\t')).count();
    let n = raw.len();
    let mut at_line_start = true;
    let mut out = Vec::new();
    for (i, p) in raw.into_iter().enumerate() {
        match p {
            RawPart::Expr(e) => {
                at_line_start = false;
                out.push(EncapsPart::Expr(e));
            }
            RawPart::Chunk(t) => {
                let mut text = &src[t.start..t.end];
                if i + 1 == n {
                    // the newline before the closing label is not part of the string
                    text = text.strip_suffix(b"\r\n").or_else(|| text.strip_suffix(b"\n")).or_else(|| text.strip_suffix(b"\r")).unwrap_or(text);
                }
                let stripped = strip_indent(text, indent, at_line_start);
                at_line_start = text.last().is_some_and(|b| *b == b'\n' || *b == b'\r');
                out.push(EncapsPart::Lit(if nowdoc { stripped } else { lit::unescape_double(&stripped, 0) }));
            }
        }
    }
    out
}

/// Collapse a part list: all-literal becomes a plain string.
pub fn encaps_expr(parts: Vec<EncapsPart>, line: u32) -> Expr {
    if parts.iter().all(|p| matches!(p, EncapsPart::Lit(_))) {
        let mut s = Vec::new();
        for p in parts {
            if let EncapsPart::Lit(l) = p {
                s.extend(l);
            }
        }
        return expr(ExprKind::Str(s), line);
    }
    expr(ExprKind::Encaps(parts), line)
}

/// `T_NUM_STRING` array offset inside a string: integer-like becomes an int key.
pub fn num_offset(src: &[u8], t: &Tok, negative: bool) -> Expr {
    let digits = &src[t.start..t.end];
    let canonical = digits == b"0" || (digits[0] != b'0' && digits.iter().all(u8::is_ascii_digit));
    let text = std::str::from_utf8(digits).unwrap_or("");
    if canonical {
        let signed = if negative { format!("-{text}") } else { text.to_string() };
        if let (Ok(v), false) = (signed.parse::<i64>(), negative && text == "0") {
            return expr(ExprKind::Int(v), t.line);
        }
    }
    let mut s = Vec::new();
    if negative {
        s.push(b'-');
    }
    s.extend_from_slice(digits);
    expr(ExprKind::Str(s), t.line)
}

pub fn with_attrs(mut m: Member, attrs: Option<Vec<Attribute>>) -> Member {
    let a = attrs.unwrap_or_default();
    match &mut m {
        Member::Properties { attrs, .. } | Member::Consts { attrs, .. } | Member::EnumCase { attrs, .. } => *attrs = a,
        Member::Method(f) => f.attrs = a,
        Member::UseTrait { .. } => {}
    }
    m
}

/// A statement used as a body: `{ ... }` is flattened, `;` is empty.
pub fn body_of(s: Stmt) -> Vec<Stmt> {
    match s.kind {
        StmtKind::Block(v) => v,
        StmtKind::Nop => vec![],
        _ => vec![s],
    }
}

/// Right-hand side of `::`.
pub enum StaticMember {
    Const(MemberName),
    Prop(Expr),
}

/// Attach leading `#[...]` groups to a declaration statement.
pub fn attach_attrs(attrs: Vec<Attribute>, mut s: Stmt) -> Stmt {
    match &mut s.kind {
        StmtKind::Function(f) => f.attrs = attrs,
        StmtKind::Class(c) => c.attrs = attrs,
        _ => {}
    }
    s
}

pub type RawUse = (Option<UseKind>, Name, Option<Bytes>);

pub fn apply_use_kind(items: Vec<RawUse>, kind: Option<UseKind>) -> Vec<UseItem> {
    items
        .into_iter()
        .map(|(k, name, alias)| UseItem { kind: k.or(kind).unwrap_or(UseKind::Class), name, alias })
        .collect()
}

pub fn group_use(prefix: Name, kind: Option<UseKind>, items: Vec<RawUse>) -> Vec<UseItem> {
    apply_use_kind(items, kind)
        .into_iter()
        .map(|mut u| {
            let mut text = prefix.text.clone();
            text.push(b'\\');
            text.extend(u.name.text);
            u.name = Name { kind: prefix.kind, text };
            u
        })
        .collect()
}

pub type IfTail = (Vec<IfBranch>, Option<Vec<Stmt>>);

pub fn if_stmt(line: u32, cond: Expr, body: Stmt, tail: IfTail) -> Stmt {
    let mut branches = vec![IfBranch { cond, body: body_of(body) }];
    branches.extend(tail.0);
    Stmt { kind: StmtKind::If { branches, else_body: tail.1 }, line }
}

pub fn alt_if_stmt(line: u32, cond: Expr, body: Vec<Stmt>, tail: IfTail) -> Stmt {
    let mut branches = vec![IfBranch { cond, body }];
    branches.extend(tail.0);
    Stmt { kind: StmtKind::If { branches, else_body: tail.1 }, line }
}

pub fn prepend_branch(cond: Expr, body: Stmt, mut tail: IfTail) -> IfTail {
    tail.0.insert(0, IfBranch { cond, body: body_of(body) });
    tail
}

/// `declare(...);` has no body; `declare(...) stmt` / `{ ... }` has one.
pub fn declare_body(s: Stmt) -> Option<Vec<Stmt>> {
    match s.kind {
        StmtKind::Nop => None,
        StmtKind::Block(v) => Some(v),
        _ => Some(vec![s]),
    }
}
