//! Compiling source and include/require/eval (`include_or_eval`).

use super::{E, Frame, Vm, fflags};
use crate::builtins::{mb_tables, mbstring};
use crate::byte_buffer::ByteBuffer;
use crate::func::{Func, FuncBody, FuncRef};
use crate::opcode::{Op, OpArray, OpArrayRef, Opcode, Operand};
use crate::zval::{ZStr, Zval};

/// One `declare(encoding=...)` directive: its line, whether the value is a
/// literal, and the value as PHP's `zval_get_string` renders it (a float
/// uses `precision`; a constant stays its own name).
struct EncodingDecl {
    line: u32,
    literal: bool,
    text: Vec<u8>,
}

fn utf8() -> &'static mb_tables::Info {
    mbstring::lookup(b"UTF-8").unwrap()
}

fn path_mtime_ns(path: &std::path::Path) -> Option<u64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    let dur = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(dur.as_nanos() as u64)
}

type EncodedSource = (Vec<u8>, &'static mb_tables::Info, &'static mb_tables::Info);

/// Second include/require diagnostic after "Failed to open stream".
#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the original include operand and failure diagnostic context"
)]
fn include_failed_opening(
    vm: &mut Vm,
    kind: u32,
    fname_str: &str,
    arg: &[u8],
    f: ZStr,
    l: u32,
    fi: usize,
    op: &Op,
) {
    if kind >= 3 {
        let mut m = b"Failed opening required '".to_vec();
        m.extend_from_slice(arg);
        m.extend_from_slice(b"' (include_path='");
        m.extend_from_slice(&vm.include_path.clone());
        m.extend_from_slice(b"')");
        vm.throw_error_bytes("Error", &m);
    } else {
        let mut m = b"Failed opening '".to_vec();
        m.extend_from_slice(arg);
        m.extend_from_slice(b"' for inclusion (include_path='");
        m.extend_from_slice(&vm.include_path.clone());
        m.extend_from_slice(b"')");
        let origin = format!("{fname_str}()");
        vm.docref_error_at(E::WARNING, &origin, &m, f, l);
        vm.set(fi, op.result, Zval::Bool(false));
    }
}

/// Plain-files include/require: `php_check_open_basedir` on the path the
/// opener sees, then `EPERM` ("Operation not permitted"), then the failed-
/// opening diagnostic that quotes the original argument.
#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the original include operand and failure diagnostic context"
)]
fn deny_include_basedir(
    vm: &mut Vm,
    kind: u32,
    fname_str: &str,
    arg: &[u8],
    check_path: &[u8],
    stream_path: &[u8],
    fi: usize,
    op: &Op,
) -> bool {
    if !crate::builtins::fs::check_open_basedir_named(vm, check_path, fname_str) {
        return false;
    }
    if vm.exception.is_some() {
        return true;
    }
    let origin = format!("{fname_str}({})", String::from_utf8_lossy(stream_path));
    let (f, l) = vm.current_location();
    vm.docref_error_at(
        E::WARNING,
        &origin,
        b"Failed to open stream: Operation not permitted",
        f.clone(),
        l,
    );
    if vm.exception.is_some() {
        return true;
    }
    include_failed_opening(vm, kind, fname_str, arg, f, l, fi, op);
    true
}

/// `multibyte_detect_unicode`: a BOM decides the script encoding (and is
/// skipped); failing that, a NUL before `__HALT_COMPILER();` makes the byte
/// layout pick UTF-16 or UTF-32.
fn detect_unicode_source(src: &[u8]) -> Option<(usize, &'static mb_tables::Info)> {
    if src.len() < 4 {
        return None;
    }
    const BOMS: &[(&[u8], &str)] = &[
        (b"\x00\x00\xfe\xff", "UTF-32BE"),
        (b"\xff\xfe\x00\x00", "UTF-32LE"),
        (b"\xfe\xff", "UTF-16BE"),
        (b"\xff\xfe", "UTF-16LE"),
        (b"\xef\xbb\xbf", "UTF-8"),
    ];
    for (bom, name) in BOMS {
        if src.starts_with(bom) {
            return Some((bom.len(), mbstring::lookup(name.as_bytes()).unwrap()));
        }
    }
    let pos1 = src.iter().position(|&b| b == 0)?;
    if halt_compiler_before(src, pos1) {
        return None;
    }
    Some((0, detect_utf_encoding(src)))
}

/// The `__HALT_COMPILER();` loop of `multibyte_detect_unicode`: a NUL
/// after it belongs to the data section, not to the script's byte layout.
fn halt_compiler_before(src: &[u8], pos1: usize) -> bool {
    const NAME: &[u8] = b"_HALT_COMPILER";
    let mut pos2 = 0usize;
    while pos1.saturating_sub(pos2) >= NAME.len() + 4 {
        let Some(off) = src[pos2..pos1].iter().position(|&b| b == b'_') else {
            return false;
        };
        pos2 += off + 1;
        if pos1 - pos2 >= NAME.len() && src[pos2..pos2 + NAME.len()].eq_ignore_ascii_case(NAME) {
            pos2 += NAME.len();
            let skip = |mut p: usize| {
                while p < src.len() && matches!(src[p], b' ' | b'\t' | b'\r' | b'\n') {
                    p += 1;
                }
                p
            };
            pos2 = skip(pos2);
            if src.get(pos2) == Some(&b'(') {
                pos2 = skip(pos2 + 1);
                if src.get(pos2) == Some(&b')') {
                    pos2 = skip(pos2 + 1);
                    if src.get(pos2) == Some(&b';') {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// `multibyte_detect_utf_encoding`: no BOM, so guess UTF-16 or UTF-32
/// and its byte order from where the NUL bytes fall in each code unit.
fn detect_utf_encoding(src: &[u8]) -> &'static mb_tables::Info {
    let mut offset = 0usize;
    let mut wchar_size = 2usize;
    while offset < src.len() && src.len() - offset > 2 {
        let Some(p) = src[offset..src.len() - 2].iter().position(|&b| b == 0) else {
            break;
        };
        let p = offset + p;
        if src[p + 1] == 0 && src[p + 2] == 0 {
            wchar_size = 4;
            break;
        }
        offset = p + 4;
    }
    let mut le = false;
    let mut offset = 0usize;
    while src.len() >= offset + wchar_size {
        let first = src[offset];
        let last = src[offset + wchar_size - 1];
        if first == 0 && last != 0 {
            break;
        } else if first != 0 && last == 0 {
            le = true;
            break;
        }
        offset += wchar_size;
    }
    let name = match (wchar_size, le) {
        (2, false) => "UTF-16BE",
        (2, true) => "UTF-16LE",
        (_, false) => "UTF-32BE",
        (_, true) => "UTF-32LE",
    };
    mbstring::lookup(name.as_bytes()).unwrap()
}

/// Fast case-insensitive ASCII substring search.
#[inline]
fn contains_ascii_ci(haystack: &[u8], needle_lower: &[u8]) -> bool {
    let Some((&last, prefix)) = needle_lower.split_last() else {
        return true;
    };
    let Some(ends) = haystack.get(prefix.len()..) else {
        return false;
    };
    // An ending byte's offset in this slice is its match's start in the source.
    memchr::memchr2_iter(last, last.to_ascii_uppercase(), ends)
        .any(|start| haystack[start..start + needle_lower.len()].eq_ignore_ascii_case(needle_lower))
}

pub(crate) fn has_encoding_declare(src: &[u8], short_tags: bool) -> bool {
    // The second parse is only worth it when both `declare` and `encoding`
    // appear in the source at all. Checking `encoding` first avoids lexing
    // every `declare(strict_types=1)` file.
    if !contains_ascii_ci(src, b"encoding") || !contains_ascii_ci(src, b"declare") {
        return false;
    }
    // Documentation or variables mentioning "declare"/"encoding" are common in
    // large libraries. Only a real `declare(... encoding = ...)` can carry an
    // encoding directive; avoid a second full parse otherwise.
    let toks = php_lexer::tokenize_with(src, short_tags);
    let mut i = 0;
    while i < toks.len() {
        if toks[i].kind == php_lexer::TokenKind::Declare {
            i += 1;
            while i < toks.len() && toks[i].is_trivia() {
                i += 1;
            }
            if toks.get(i).map(|t| t.kind) == Some(php_lexer::TokenKind::Char(b'(')) {
                i += 1;
                let mut depth = 1usize;
                while i < toks.len() && depth > 0 {
                    match toks[i].kind {
                        php_lexer::TokenKind::Char(b'(') => depth += 1,
                        php_lexer::TokenKind::Char(b')') => depth -= 1,
                        _ if depth == 1 && toks[i].text(src).eq_ignore_ascii_case(b"encoding") => {
                            return true;
                        }
                        _ => {}
                    }
                    i += 1;
                }
            }
        } else {
            i += 1;
        }
    }
    false
}

/// Collect every `declare(encoding=...)` in source order. Each one reports
/// its own warning before the compile stage runs.
fn encoding_decls(
    src: &[u8],
    precision: i32,
    short_tags: bool,
    cached: Option<&crate::compiled_cache::Entry>,
) -> Vec<EncodingDecl> {
    if !cached.map_or_else(
        || has_encoding_declare(src, short_tags),
        crate::compiled_cache::Entry::has_encoding_declare,
    ) {
        return Vec::new();
    }
    let Ok(prog) = php_parser::parse_with(src, true) else {
        // the source may be flex-incompatible (Shift_JIS with a `0x5c`
        // trail byte); the directive itself is still tokenizable
        return encoding_decls_from_tokens(src, short_tags);
    };
    let mut out = Vec::new();
    collect_encoding_decls(&prog, precision, &mut out);
    out
}

/// Fallback for `encoding_decls` when the raw source cannot be parsed.
fn encoding_decls_from_tokens(src: &[u8], short_tags: bool) -> Vec<EncodingDecl> {
    use php_lexer::TokenKind;
    let toks: Vec<_> = php_lexer::tokenize_with(src, short_tags)
        .into_iter()
        .filter(|t| !t.is_trivia())
        .collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < toks.len() {
        if toks[i].kind != TokenKind::Declare {
            i += 1;
            continue;
        }
        i += 1;
        if toks.get(i).map(|t| t.kind) != Some(TokenKind::Char(b'(')) {
            continue;
        }
        i += 1;
        while i + 2 < toks.len() {
            let name = toks[i].text(src);
            if name.eq_ignore_ascii_case(b"encoding")
                && toks[i + 1].kind == TokenKind::Char(b'=')
                && toks[i + 2].kind == TokenKind::ConstantEncapsedString
            {
                let lit = toks[i + 2].text(src);
                let inner = lit.get(1..lit.len().saturating_sub(1)).unwrap_or(b"");
                let text = if lit.first() == Some(&b'\'') {
                    php_parser::lit::unescape_single(inner)
                } else {
                    php_parser::lit::unescape_double(inner, b'"')
                };
                out.push(EncodingDecl {
                    line: toks[i + 2].line,
                    literal: true,
                    text,
                });
                i += 3;
                continue;
            }
            if toks[i].kind == TokenKind::Char(b')') {
                i += 1;
                break;
            }
            i += 1;
        }
    }
    out
}

fn collect_encoding_decls(stmts: &[php_ast::Stmt], precision: i32, out: &mut Vec<EncodingDecl>) {
    use php_ast::{HookBody, Member, StmtKind};
    for s in stmts {
        // the directive fires in the grammar action, so nested declarations
        // (in a function/method body) are seen too; shortcut: closures and
        // anonymous classes inside expressions are not entered
        let body = match &s.kind {
            StmtKind::Declare(items, body) => {
                collect_encoding_items(items, precision, out);
                body.as_ref()
            }
            StmtKind::Function(f) => {
                collect_encoding_decls(&f.body, precision, out);
                continue;
            }
            StmtKind::Class(c) => {
                for m in &c.members {
                    match m {
                        Member::Method(m) => {
                            if let Some(b) = &m.body {
                                collect_encoding_decls(b, precision, out);
                            }
                        }
                        Member::Properties { props, .. } => {
                            for h in props.iter().flat_map(|p| p.hooks.iter().flatten()) {
                                if let HookBody::Block(b) = &h.body {
                                    collect_encoding_decls(b, precision, out);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                continue;
            }
            StmtKind::Block(b) => Some(b),
            StmtKind::If {
                branches,
                else_body,
            } => {
                for br in branches {
                    collect_encoding_decls(&br.body, precision, out);
                }
                else_body.as_ref()
            }
            StmtKind::While(_, b) | StmtKind::DoWhile(b, _) => Some(b),
            StmtKind::For { body, .. } | StmtKind::Foreach { body, .. } => Some(body),
            StmtKind::Switch(_, cases) => {
                for c in cases {
                    collect_encoding_decls(&c.body, precision, out);
                }
                None
            }
            StmtKind::Try {
                body,
                catches,
                finally,
            } => {
                collect_encoding_decls(body, precision, out);
                for c in catches {
                    collect_encoding_decls(&c.body, precision, out);
                }
                finally.as_ref()
            }
            StmtKind::Namespace { body, .. } => body.as_ref(),
            _ => continue,
        };
        if let Some(b) = body {
            collect_encoding_decls(b, precision, out);
        }
    }
}

/// The `encoding` items of one `declare(...)` statement.
fn collect_encoding_items(
    items: &[php_ast::ConstItem],
    precision: i32,
    out: &mut Vec<EncodingDecl>,
) {
    for it in items {
        if !it.name.eq_ignore_ascii_case(b"encoding") {
            continue;
        }
        let value = &it.value;
        // `AST_ZVAL` only: an array/object/class-constant is rejected
        let (literal, text): (bool, Vec<u8>) = match &value.kind {
            php_ast::ExprKind::Int(v) => (true, v.to_string().into_bytes()),
            php_ast::ExprKind::Float(f) => (
                true,
                super::fmt::format_double_prec(*f, precision).into_bytes(),
            ),
            php_ast::ExprKind::Str(v) => (true, v.clone()),
            // `null` / `true` / `false` are literals in PHP's AST
            php_ast::ExprKind::Const(n) if n.text.eq_ignore_ascii_case(b"null") => {
                (true, Vec::new())
            }
            php_ast::ExprKind::Const(n) if n.text.eq_ignore_ascii_case(b"true") => {
                (true, b"1".to_vec())
            }
            php_ast::ExprKind::Const(n) if n.text.eq_ignore_ascii_case(b"false") => {
                (true, Vec::new())
            }
            _ => (false, Vec::new()),
        };
        out.push(EncodingDecl {
            line: it.value.line,
            literal,
            text,
        });
    }
}

/// Apply the scanner's output filter to every string the scanner copies out
/// of the source: literal text, names and inline HTML. `copy_value`
/// converts a token's text, so escapes are decoded after the conversion.
fn filter_program(
    prog: &php_ast::Program,
    from: &'static mb_tables::Info,
    to: &'static mb_tables::Info,
) -> php_ast::Program {
    use php_ast::*;
    let c = |b: &Bytes| -> Bytes { mbstring::convert_script(from, to, b) };
    // walk every expression, converting the leaf strings and names
    fn walk_expr(e: &mut Expr, c: &dyn Fn(&Bytes) -> Bytes) {
        use ExprKind::*;
        match &mut e.kind {
            Str(s) => *s = c(s),
            Encaps(parts) | ShellExec(parts) => walk_parts(parts, c),
            Array(_, items) => {
                for it in items.iter_mut().flatten() {
                    if let Some(k) = &mut it.key {
                        walk_expr(k, c);
                    }
                    walk_expr(&mut it.value, c);
                }
            }
            Const(n) | Name(n) => n.text = c(&n.text),
            Var(n) => *n = c(n),
            VarVar(x)
            | Clone(x)
            | Print(x)
            | Throw(x)
            | Empty(x)
            | Unary(_, x)
            | Cast(_, x)
            | VoidCast(x)
            | Silence(x)
            | PreInc(x)
            | PreDec(x)
            | PostInc(x)
            | PostDec(x)
            | YieldFrom(x) => walk_expr(x, c),
            Dim(a, b) => {
                walk_expr(a, c);
                if let Some(b) = b {
                    walk_expr(b, c);
                }
            }
            Prop(a, m) | NullsafeProp(a, m) => {
                walk_expr(a, c);
                walk_member(m, c);
            }
            StaticProp(a, b)
            | Binary(_, a, b)
            | Assign(a, b)
            | AssignRef(a, b)
            | AssignOp(_, a, b)
            | AssignCoalesce(a, b)
            | And(a, b)
            | Or(a, b)
            | Coalesce(a, b)
            | Pipe(a, b)
            | Instanceof(a, b) => {
                walk_expr(a, c);
                walk_expr(b, c);
            }
            ClassConst(a, m)
            | MethodCall(a, m, _)
            | NullsafeMethodCall(a, m, _)
            | StaticCall(a, m, _) => {
                walk_expr(a, c);
                walk_member(m, c);
                if let ClassConst(..) = e.kind {
                } else if let MethodCall(_, _, Some(args))
                | NullsafeMethodCall(_, _, Some(args))
                | StaticCall(_, _, Some(args)) = &mut e.kind
                {
                    walk_args(args, c);
                }
            }
            Call(f, args) => {
                walk_expr(f, c);
                if let Some(args) = args {
                    walk_args(args, c);
                }
            }
            New(k, args) => {
                walk_expr(k, c);
                if let Some(args) = args {
                    walk_args(args, c);
                }
            }
            NewAnon(decl, args) => {
                walk_class(decl, c);
                if let Some(args) = args {
                    walk_args(args, c);
                }
            }
            Conditional(a, b, d) => {
                walk_expr(a, c);
                if let Some(b) = b {
                    walk_expr(b, c);
                }
                walk_expr(d, c);
            }
            Isset(es) => es.iter_mut().for_each(|x| walk_expr(x, c)),
            Include(_, x) | Exit(Some(x)) => walk_expr(x, c),
            Exit(None) | Magic(_) | Int(_) | Float(_) => {}
            Yield(k, v) => {
                if let Some(k) = k {
                    walk_expr(k, c);
                }
                if let Some(v) = v {
                    walk_expr(v, c);
                }
            }
            Match(s, arms) => {
                walk_expr(s, c);
                for a in arms {
                    if let Some(cs) = &mut a.conds {
                        cs.iter_mut().for_each(|x| walk_expr(x, c));
                    }
                    walk_expr(&mut a.body, c);
                }
            }
            Closure(cl) => {
                walk_params(&mut cl.params, c);
                walk_stmts(&mut cl.body, c);
            }
            ArrowFn(f) => {
                walk_params(&mut f.params, c);
                walk_expr(&mut f.body, c);
            }
            Parenthesized(x) => walk_expr(x, c),
            CloneWith(args) => walk_args(args, c),
        }
    }
    fn walk_parts(parts: &mut Vec<EncapsPart>, c: &dyn Fn(&Bytes) -> Bytes) {
        for p in parts {
            match p {
                EncapsPart::Lit(l) => *l = c(l),
                EncapsPart::Expr(e) | EncapsPart::DollarCurly(e, _) => walk_expr(e, c),
            }
        }
    }
    fn walk_args(args: &mut Vec<Arg>, c: &dyn Fn(&Bytes) -> Bytes) {
        for a in args {
            walk_expr(&mut a.value, c);
        }
    }
    fn walk_member(m: &mut MemberName, c: &dyn Fn(&Bytes) -> Bytes) {
        match m {
            MemberName::Ident(n) => *n = c(n),
            MemberName::Expr(e) => walk_expr(e, c),
        }
    }
    fn walk_params(ps: &mut [Param], c: &dyn Fn(&Bytes) -> Bytes) {
        for p in ps {
            p.name = c(&p.name);
            walk_type(&mut p.ty, c);
            if let Some(d) = &mut p.default {
                walk_expr(d, c);
            }
        }
    }
    fn walk_type(t: &mut Option<Type>, c: &dyn Fn(&Bytes) -> Bytes) {
        fn rec(t: &mut Type, c: &dyn Fn(&Bytes) -> Bytes) {
            match t {
                Type::Named(n) => n.text = c(&n.text),
                Type::Nullable(x) => rec(x, c),
                Type::Union(xs) | Type::Intersection(xs) => xs.iter_mut().for_each(|x| rec(x, c)),
            }
        }
        if let Some(t) = t {
            rec(t, c);
        }
    }
    fn walk_class(d: &mut ClassDecl, c: &dyn Fn(&Bytes) -> Bytes) {
        if let Some(n) = &mut d.name {
            *n = c(n);
        }
        for n in d.extends.iter_mut().chain(d.implements.iter_mut()) {
            n.text = c(&n.text);
        }
        walk_type(&mut d.backing_type, c);
        for m in &mut d.members {
            match m {
                Member::Properties { ty, props, .. } => {
                    walk_type(ty, c);
                    for p in props {
                        p.name = c(&p.name);
                        if let Some(d) = &mut p.default {
                            walk_expr(d, c);
                        }
                    }
                }
                Member::Consts { ty, consts, .. } => {
                    walk_type(ty, c);
                    for k in consts {
                        k.name = c(&k.name);
                        walk_expr(&mut k.value, c);
                    }
                }
                Member::Method(m) => {
                    m.name = c(&m.name);
                    walk_params(&mut m.params, c);
                    walk_type(&mut m.return_type, c);
                    if let Some(b) = &mut m.body {
                        walk_stmts(b, c);
                    }
                }
                Member::EnumCase { name, value, .. } => {
                    *name = c(name);
                    if let Some(v) = value {
                        walk_expr(v, c);
                    }
                }
                Member::UseTrait { .. } => {}
            }
        }
    }
    fn walk_stmts(ss: &mut [Stmt], c: &dyn Fn(&Bytes) -> Bytes) {
        for s in ss {
            walk_stmt(s, c);
        }
    }
    fn walk_stmt(s: &mut Stmt, c: &dyn Fn(&Bytes) -> Bytes) {
        use StmtKind::*;
        match &mut s.kind {
            InlineHtml(h) => *h = c(h),
            Expr(e) => walk_expr(e, c),
            Echo(es) => es.iter_mut().for_each(|x| walk_expr(x, c)),
            Block(b) => walk_stmts(b, c),
            If {
                branches,
                else_body,
            } => {
                for b in branches {
                    walk_expr(&mut b.cond, c);
                    walk_stmts(&mut b.body, c);
                }
                if let Some(b) = else_body {
                    walk_stmts(b, c);
                }
            }
            While(cond, body) => {
                walk_expr(cond, c);
                walk_stmts(body, c);
            }
            DoWhile(body, cond) => {
                walk_stmts(body, c);
                walk_expr(cond, c);
            }
            For {
                init,
                cond,
                step,
                body,
            } => {
                init.iter_mut().for_each(|x| walk_expr(x, c));
                cond.iter_mut().for_each(|x| walk_expr(x, c));
                step.iter_mut().for_each(|x| walk_expr(x, c));
                walk_stmts(body, c);
            }
            Foreach {
                subject,
                key,
                value,
                body,
                ..
            } => {
                walk_expr(subject, c);
                if let Some(k) = key {
                    walk_expr(k, c);
                }
                walk_expr(value, c);
                walk_stmts(body, c);
            }
            Switch(subject, cases) => {
                walk_expr(subject, c);
                for k in cases {
                    if let Some(k) = &mut k.cond {
                        walk_expr(k, c);
                    }
                    walk_stmts(&mut k.body, c);
                }
            }
            Break(x) | Continue(x) | Return(x) => {
                if let Some(x) = x {
                    walk_expr(x, c);
                }
            }
            Global(vs) | Unset(vs) => vs.iter_mut().for_each(|x| walk_expr(x, c)),
            Static(vs) => {
                for v in vs {
                    v.name = c(&v.name);
                    if let Some(i) = &mut v.init {
                        walk_expr(i, c);
                    }
                }
            }
            Try {
                body,
                catches,
                finally,
            } => {
                walk_stmts(body, c);
                for k in catches {
                    for t in &mut k.types {
                        t.text = c(&t.text);
                    }
                    if let Some(v) = &mut k.var {
                        *v = c(v);
                    }
                    walk_stmts(&mut k.body, c);
                }
                if let Some(f) = finally {
                    walk_stmts(f, c);
                }
            }
            Declare(items, body) => {
                for i in items {
                    i.name = c(&i.name);
                    walk_expr(&mut i.value, c);
                }
                if let Some(b) = body {
                    walk_stmts(b, c);
                }
            }
            Goto(l) | Label(l) => *l = c(l),
            Function(f) => {
                f.name = c(&f.name);
                walk_params(&mut f.params, c);
                walk_type(&mut f.return_type, c);
                walk_stmts(&mut f.body, c);
            }
            Class(d) => walk_class(d, c),
            Const(items) => {
                for i in items {
                    i.name = c(&i.name);
                    walk_expr(&mut i.value, c);
                }
            }
            Namespace { name, body } => {
                if let Some(n) = name {
                    n.text = c(&n.text);
                }
                if let Some(b) = body {
                    walk_stmts(b, c);
                }
            }
            Use(items) => {
                for i in items {
                    i.name.text = c(&i.name.text);
                    if let Some(a) = &mut i.alias {
                        *a = c(a);
                    }
                }
            }
            HaltCompiler(_) | Nop => {}
        }
    }
    let mut p = prog.clone();
    walk_stmts(&mut p, &c);
    p
}

pub enum CompileFail {
    /// parse error (message, line); line 0 has no location
    Parse(String, u32),
    /// compile error already reported (fatal)
    Fatal,
    /// `CompileError` already thrown (catchable)
    Thrown,
}

/// `scheme://`: PHP's `isalnum|+|-|.` run, at least two characters, then "://".
fn has_proto(s: &[u8]) -> bool {
    let mut p = 0;
    while p < s.len() && (s[p].is_ascii_alphanumeric() || matches!(s[p], b'+' | b'-' | b'.')) {
        p += 1;
    }
    p > 1 && s.get(p) == Some(&b':') && s.get(p + 1) == Some(&b'/') && s.get(p + 2) == Some(&b'/')
}

/// Split an include_path on ':' while skipping a `scheme://` prefix, the way
/// `php_resolve_path` scans one entry at a time (fopen_wrappers.c:550).
fn split_include_path(path: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < path.len() {
        // skip the scheme prefix so its ':' is not a separator
        let mut p = i;
        while p < path.len()
            && (path[p].is_ascii_alphanumeric() || matches!(path[p], b'+' | b'-' | b'.'))
        {
            p += 1;
        }
        if p > i + 1
            && path.get(p) == Some(&b':')
            && path.get(p + 1) == Some(&b'/')
            && path.get(p + 2) == Some(&b'/')
        {
            i = p + 3;
            continue;
        }
        if path[i] == b':' {
            out.push(&path[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    out.push(&path[start..]);
    out
}

impl Vm<'_> {
    /// Parse + compile `src`; declares hoisted functions/classes. Errors
    /// are reported as fatal errors (or returned for eval).
    pub fn compile_source(
        &mut self,
        src: &[u8],
        filename: &[u8],
        is_eval: bool,
    ) -> Option<OpArrayRef> {
        match self.compile_source_ex(src, filename, is_eval) {
            Ok(oa) => Some(oa),
            Err(CompileFail::Parse(msg, line)) => {
                // The parser throws a ParseError, so a parse failure in
                // include/require is catchable
                let o = self.new_exception(b"ParseError", msg.as_bytes(), 0);
                // line 0: the scanner raised it with CG(compiled_filename)
                // cleared (`save_lexical_state`), so PHP takes the
                // exception's location from the executing frame instead.
                let (file, line) = if line == 0 {
                    if self.frames.iter().any(|f| f.is_user()) || self.main_finished {
                        self.executed_location()
                    } else {
                        (ZStr::from("[no active file]"), 0)
                    }
                } else {
                    (ZStr::from_slice(filename), line)
                };
                super::errors::set_ex_prop(&o, super::errors::EX_FILE, Zval::Str(file));
                super::errors::set_ex_prop(&o, super::errors::EX_LINE, Zval::Long(line as i64));
                self.throw(o);
                None
            }
            Err(CompileFail::Fatal | CompileFail::Thrown) => None,
        }
    }

    /// `multibyte_set_filter`: the source to lex (converted when the
    /// script encoding is flex-incompatible) and the output filter to apply
    /// to every token text (script -> internal). `declare(encoding=...)`
    /// overrides the configured script encoding and triggers a re-scan.
    fn script_encoding(
        &mut self,
        src: &[u8],
        filename: &[u8],
        short_tags: bool,
        cached: Option<&crate::compiled_cache::Entry>,
    ) -> Result<Option<EncodedSource>, CompileFail> {
        let ini_on = |vm: &Vm, k: &[u8]| {
            vm.ini.get(k).is_some_and(|v| {
                !matches!(v.as_bytes(), b"" | b"0") && !v.as_bytes().eq_ignore_ascii_case(b"off")
            })
        };
        let on = ini_on(self, b"zend.multibyte");
        // Unicode detection defaults to on (1) and is usually absent from
        // the applied ini map
        let detect = self
            .ini
            .get(b"zend.detect_unicode".as_slice())
            .is_none_or(|v| {
                !matches!(v.as_bytes(), b"" | b"0") && !v.as_bytes().eq_ignore_ascii_case(b"off")
            });
        // `multibyte_find_script_encoding`: BOM/wchar detection is prior
        // to the script encoding setting, and its BOM is not source text
        let mut src = src;
        let mut detected = None;
        if on
            && detect
            && let Some((skip, e)) = detect_unicode_source(src)
        {
            src = &src[skip..];
            detected = Some(e);
        }
        // a raw parse needs a source the lexer can scan; a UTF-16/32 file has
        // to be converted first
        let scan_src = match detected {
            Some(e) if mbstring::gl_unsafe(e) => {
                std::borrow::Cow::Owned(mbstring::convert_script(e, utf8(), src))
            }
            _ => std::borrow::Cow::Borrowed(src),
        };
        // BOM removal and conversion can change the bytes being scanned.
        let cached = if on { None } else { cached };
        let decls = encoding_decls(&scan_src, self.precision, short_tags, cached);
        // `handle_encoding_declaration` runs per directive while parsing,
        // in source order: each gets its warning, and the first non-literal one
        // throws a CompileError (whatever CG(multibyte) says)
        let mut script = None;
        for d in &decls {
            if !d.literal {
                let fname = ZStr::from_slice(filename);
                let o = self.new_exception(b"CompileError", b"Encoding must be a literal", 0);
                super::errors::set_ex_prop(&o, super::errors::EX_FILE, Zval::Str(fname));
                super::errors::set_ex_prop(
                    &o,
                    super::errors::EX_LINE,
                    Zval::Long(d.line.max(1) as i64),
                );
                self.throw(o);
                return Err(CompileFail::Thrown);
            }
            if !on {
                self.error_at(
                    E::COMPILE_WARNING,
                    "declare(encoding=...) ignored because Zend multibyte feature is turned off by settings",
                    ZStr::from_slice(filename),
                    d.line,
                );
                continue;
            }
            // an unsupported name leaves the previous encoding in place
            if let Some(e) = mbstring::lookup(&d.text) {
                script = Some(e);
            } else {
                self.error_at(
                    E::COMPILE_WARNING,
                    &format!(
                        "Unsupported encoding [{}]",
                        String::from_utf8_lossy(&d.text)
                    ),
                    ZStr::from_slice(filename),
                    d.line,
                );
            }
        }
        if !on {
            return Ok(None);
        }
        let script = script.or(detected).or_else(|| {
            self.ini
                .get(b"zend.script_encoding".as_slice())
                .map(|v| v.as_bytes().to_vec())
                .filter(|v| !v.is_empty())
                .and_then(|n| mbstring::lookup(&n))
        });
        let Some(script) = script else {
            return Ok(None);
        };
        let internal = mbstring::current(self);
        // flex cannot scan a GL-unsafe encoding in place: lex the UTF-8 form
        let (lex_from, lex_src) = if mbstring::gl_unsafe(script) {
            (utf8(), mbstring::convert_script(script, utf8(), src))
        } else {
            (script, src.to_vec())
        };
        // same encoding and flex-compatible: nothing to convert
        if script.name == internal.name && !mbstring::gl_unsafe(script) {
            return Ok(None);
        }
        let to = if script.name == internal.name {
            script
        } else {
            internal
        };
        Ok(Some((lex_src, lex_from, to)))
    }

    /// Bind all hoisted functions and classes of a compiled file into the VM.
    /// Returns `false` if binding bailed out or threw an exception.
    fn bind_compiled_declarations(
        &mut self,
        cf: &crate::compile::CompiledFile,
        is_eval: bool,
    ) -> bool {
        #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
        self.coverage_file(cf, is_eval);
        #[cfg(not(any(feature = "ext-pcov", feature = "ext-xdebug")))]
        let _ = is_eval;
        if self.in_preload {
            crate::builtins::opcache::collect_preload_anons(self, cf);
        }
        for f in &cf.functions {
            self.declare_function(f.clone());
            if self.bailout {
                return false;
            }
        }
        for c in &cf.classes {
            self.declare_class_ref(c, true);
            if self.bailout || self.exception.is_some() {
                return false;
            }
        }
        true
    }

    /// Execute an already-instantiated cached `CompiledFile` for an `include`/
    /// `require` opcode (shared across FPM fast cache and OPcache hits).
    fn exec_cached_include(
        &mut self,
        fi: usize,
        op: &Op,
        kind: u32,
        report: ZStr,
        cf: crate::compile::CompiledFile,
        exec_mode: crate::compiled_cache::ExecMode,
    ) {
        if (kind == 2 || kind == 4) && self.included.contains(&report) {
            self.set(fi, op.result, Zval::Bool(true));
            return;
        }
        if !self.included.contains(&report) {
            self.included.insert(report.clone());
            self.included_order.push(report.clone());
        }
        if !self.bind_compiled_declarations(&cf, false) {
            return;
        }
        if let Some(off) = cf.main.halt_offset {
            self.halt_offsets.insert(report, off);
        }
        let r = match exec_mode {
            crate::compiled_cache::ExecMode::PureHoisted => {
                Some(cf.main.constant_return().cloned().unwrap_or(Zval::Long(1)))
            }
            crate::compiled_cache::ExecMode::DeclOnly => {
                self.exec_decl_only(&cf.main);
                if self.exception.is_some() || self.exiting || self.bailout {
                    None
                } else {
                    Some(cf.main.constant_return().cloned().unwrap_or(Zval::Long(1)))
                }
            }
            crate::compiled_cache::ExecMode::NeedsFrame => {
                self.exec_compiled_include(fi, cf.main, false)
            }
        };
        match r {
            Some(val) => self.set(fi, op.result, val),
            None if self.exception.is_none() && !self.bailout => {
                self.set(fi, op.result, Zval::Bool(false));
            }
            None => {}
        }
    }

    pub fn compile_source_ex(
        &mut self,
        src: &[u8],
        filename: &[u8],
        is_eval: bool,
    ) -> Result<OpArrayRef, CompileFail> {
        // CG(skip_shebang) is set once by the CLI for the whole request, so
        // every file compiled in it skips a leading shebang -- an included
        // script too (Bug #77561). `-r` scans from AFTER_OPEN_TAG instead.
        // `strip_shebang` rewrites `#!…` as `<?php ?>`, which is longer than
        // the shebang text. `__COMPILER_HALT_OFFSET__` is a position in the
        // original file (`get_scanned_file_offset`), so subtract that.
        let raw_len = src.len();
        let src = if is_eval {
            std::borrow::Cow::Borrowed(src)
        } else {
            super::strip_shebang(src)
        };
        let short_tags = self.ini.get(b"short_open_tag".as_slice()).is_none_or(|v| {
            !matches!(v.as_bytes(), b"" | b"0") && !v.as_bytes().eq_ignore_ascii_case(b"off")
        });
        let is_plain_file = !is_eval
            && !filename.is_empty()
            && filename != b"Command line code"
            && filename != b"Standard input code"
            && filename != b"-"
            && crate::builtins::streams::path_scheme(filename).is_none();
        // Match exact scanned bytes and short-tag mode once. Keep file-cache
        // priority and defer all request-dependent checks until after warnings.
        let use_opcache = self.ext.opcache.enabled && is_plain_file;
        let entry = if self.cache_source && !is_eval && !use_opcache {
            crate::compiled_cache::lookup(filename, &src, short_tags)
        } else {
            None
        };
        let mb = self.script_encoding(&src, filename, short_tags, entry.as_deref())?;
        let lex_src = mb.as_ref().map_or(src.as_ref(), |(s, _, _)| s.as_slice());
        let opcache_active = use_opcache && mb.is_none();
        let opcache_mtime = if opcache_active {
            std::fs::metadata(String::from_utf8_lossy(filename).as_ref())
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
        } else {
            None
        };
        let mut opcache_entry: Option<std::sync::Arc<crate::compiled_cache::CompiledEntry>> = None;
        let r = if opcache_active
            && let Some(fc_entry) =
                crate::builtins::opcache::read_file_cache(self, filename, opcache_mtime)
            && let Some(cf) = {
                let env = super::Env { vm: self };
                let allocations = crate::mem::infallible();
                let inst = fc_entry.instantiate_for(&env);
                drop(allocations);
                inst
            } {
            opcache_entry = Some(fc_entry);
            Ok((cf, Vec::new()))
        } else if opcache_active && self.cache_source && !is_eval {
            let env = super::Env { vm: self };
            let allocations = crate::mem::infallible();
            let cached = crate::compiled_cache::lookup_cached(&env, filename, lex_src, short_tags);
            drop(allocations);
            if let Some(cf) = cached {
                Ok((cf, Vec::new()))
            } else {
                let parse = crate::mem::pause();
                let parsed = crate::source_cache::parse(lex_src, short_tags);
                let prog = match parsed {
                    Ok(p) => p,
                    Err(e) => {
                        return Err(CompileFail::Parse(
                            crate::builtins::parse_error::message(&e, lex_src),
                            e.line,
                        ));
                    }
                };
                drop(parse);
                let need_opcache_entry = self
                    .ini
                    .get(b"opcache.file_cache".as_slice())
                    .is_some_and(|v| !v.is_empty())
                    || !self.ini_on(b"opcache.validate_timestamps");
                let env = super::Env { vm: self };
                let allocations = crate::mem::infallible();
                let res = crate::compiled_cache::compile_for_opcache(
                    &env,
                    &prog,
                    filename,
                    lex_src,
                    short_tags,
                    need_opcache_entry,
                );
                drop(allocations);
                res.map(|(cf, w, entry)| {
                    opcache_entry = entry;
                    (cf, w)
                })
            }
        } else if opcache_active {
            let parse = crate::mem::pause();
            let parsed = php_parser::parse_with(lex_src, short_tags);
            let prog = match parsed {
                Ok(p) => p,
                Err(e) => {
                    return Err(CompileFail::Parse(
                        crate::builtins::parse_error::message(&e, lex_src),
                        e.line,
                    ));
                }
            };
            drop(parse);
            let env = super::Env { vm: self };
            let allocations = crate::mem::infallible();
            let res = crate::compiled_cache::compile_for_index(
                &env, &prog, filename, lex_src, short_tags,
            );
            drop(allocations);
            res.map(|(cf, w, entry)| {
                opcache_entry = entry;
                (cf, w)
            })
        } else if self.cache_source && !is_eval && mb.is_none() {
            let env = super::Env { vm: self };
            let allocations = crate::mem::infallible();
            let cached = entry.and_then(|e| e.instantiate_cached(&env));
            drop(allocations);
            if let Some(cf) = cached {
                Ok((cf, Vec::new()))
            } else {
                // PHP frees each statement's AST as it compiles, so the tree never
                // reaches `memory_limit`; this engine keeps the whole tree until the
                // op array is built, so those bytes are not charged (see `mem::pause`).
                let parse = crate::mem::pause();
                let parsed = crate::source_cache::parse(lex_src, short_tags);
                let prog = match parsed {
                    Ok(p) => p,
                    Err(e) => {
                        return Err(CompileFail::Parse(
                            crate::builtins::parse_error::message(&e, lex_src),
                            e.line,
                        ));
                    }
                };
                drop(parse);
                let env = super::Env { vm: self };
                let allocations = crate::mem::infallible();
                let res =
                    crate::compiled_cache::compile(&env, &prog, filename, lex_src, short_tags);
                drop(allocations);
                res
            }
        } else {
            let parse = crate::mem::pause();
            let parsed = if self.cache_source && !is_eval {
                crate::source_cache::parse(lex_src, short_tags)
            } else {
                php_parser::parse_with(lex_src, short_tags).map(std::sync::Arc::new)
            };
            let prog = match parsed {
                Ok(p) => p,
                Err(e) => {
                    return Err(CompileFail::Parse(
                        crate::builtins::parse_error::message(&e, lex_src),
                        e.line,
                    ));
                }
            };
            let prog = match &mb {
                Some((_, from, to)) => std::sync::Arc::new(filter_program(&prog, from, to)),
                None => prog,
            };
            drop(parse);
            let env = super::Env { vm: self };
            let allocations = crate::mem::infallible();
            let res = crate::compile::compile(&env, &prog, filename, lex_src, is_eval, short_tags);
            drop(allocations);
            res
        };
        self.memory_overflow();
        // an auto_globals_jit superglobal first named here is created now
        if !self.frames.is_empty() {
            self.create_jit_globals();
        }
        match r {
            Err(e) => {
                if e.parse {
                    return Err(CompileFail::Parse(e.msg, e.line));
                }
                let fname = ZStr::from_slice(filename);
                // PHP raises compile warnings before the fatal error without
                // invoking the user error handler when compilation fails.
                let bailed = self.with_bypass_error_handler(|vm| {
                    for (level, msg, line) in e.warnings {
                        vm.error_at(level, &msg, fname.clone(), line);
                        if vm.bailout {
                            return true;
                        }
                    }
                    false
                });
                if bailed {
                    return Err(CompileFail::Fatal);
                }
                if e.throw {
                    // `throw_exception(ce_compile_error)`: with a
                    // frame it is catchable (eval/include), without one
                    // `php_execute_script_ex` reports it as a fatal error
                    let o = self.new_exception(b"CompileError", e.msg.as_bytes(), 0);
                    super::errors::set_ex_prop(&o, super::errors::EX_FILE, Zval::Str(fname));
                    super::errors::set_ex_prop(
                        &o,
                        super::errors::EX_LINE,
                        Zval::Long(e.line as i64),
                    );
                    self.throw(o);
                    return Err(CompileFail::Thrown);
                }
                self.error_at(E::COMPILE_ERROR, &e.msg, fname, e.line);
                Err(CompileFail::Fatal)
            }
            Ok((cf, warnings)) => {
                let fname = ZStr::from_slice(filename);
                if opcache_active {
                    let canon = std::fs::canonicalize(String::from_utf8_lossy(filename).as_ref())
                        .ok()
                        .map(|p| p.into_os_string().into_encoded_bytes());
                    let canon_slice = canon.as_deref().unwrap_or(filename);
                    crate::builtins::opcache::record_cached_script(
                        self,
                        filename,
                        canon_slice,
                        opcache_mtime.unwrap_or(0),
                        (raw_len as u64).saturating_mul(8).max(4096),
                        opcache_entry,
                    );
                }
                let failed = self.with_recorded_errors(|vm| {
                    for (level, msg, line) in warnings {
                        vm.error_at(level, &msg, fname.clone(), line);
                        if vm.bailout {
                            return true;
                        }
                    }
                    !vm.bind_compiled_declarations(&cf, is_eval)
                });
                if failed || self.bailout || self.exception.is_some() {
                    return Err(CompileFail::Fatal);
                }
                if let Some(off) = cf.main.halt_offset {
                    let delta = src.len() as isize - raw_len as isize;
                    let off = (off as isize - delta) as usize;
                    self.halt_offsets.insert(fname, off);
                }
                Ok(cf.main)
            }
        }
    }

    /// `php_resolve_path`: include_path entries are probed with
    /// `php_stream_stat_path_ex`, so a user wrapper's `url_stat` runs for a
    /// `scheme://` entry and its exception aborts the search.
    ///
    /// Like `tsrm_realpath_str`, a hit may be a directory or other non-regular
    /// node: `STREAM_OPEN_FOR_INCLUDE` opens it and only then rejects
    /// `!S_ISREG` (plain_wrapper.c:1225).
    pub(crate) fn resolve_include_path(
        &mut self,
        fi: usize,
        path: &[u8],
    ) -> Option<std::path::PathBuf> {
        use crate::platform::{OsStrExt, OsStringExt};
        let realpath_buf = |vm: &mut Vm, p: &std::path::Path| -> Option<std::path::PathBuf> {
            let path = p.as_os_str().as_bytes();
            let bytes = if vm.fpm_fast_cache {
                crate::builtins::fs::tsrm_realpath_cached(path)?
            } else {
                crate::builtins::fs::request_realpath(vm, path)?
            };
            Some(std::path::PathBuf::from(std::ffi::OsString::from_vec(
                bytes,
            )))
        };
        let p = std::ffi::OsStr::from_bytes(path);
        let pb = std::path::Path::new(p);
        if has_proto(path) && !path.starts_with(b"file://") {
            // a wrapper URL is used as-is when its own stat succeeds
            return if self.url_stat_ok(path, fi) {
                Some(std::path::PathBuf::from(p))
            } else {
                None
            };
        }
        if pb.is_absolute() {
            return realpath_buf(self, pb);
        }
        if let Some(url) = crate::builtins::phar::stream::relative_include_path(self, path) {
            return Some(std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&url)));
        }
        let cwd = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&self.cwd));
        if path.starts_with(b"./") || path.starts_with(b"../") {
            return realpath_buf(self, &cwd.join(pb));
        }
        // include_path, then the calling script's directory. The separator is
        // the first ':' *after* a scheme prefix, so "scheme://host:scheme://x"
        // splits into wrapper URLs, not into pieces of a scheme
        let include_path = self.include_path.clone();
        for dir in split_include_path(&include_path) {
            if dir.is_empty() {
                continue;
            }
            if has_proto(dir) {
                let mut full = dir.to_vec();
                if !full.ends_with(b"/") {
                    full.push(b'/');
                }
                full.extend_from_slice(path);
                if self.url_stat_ok(&full, fi) {
                    return Some(std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&full)));
                }
                if self.exception.is_some() {
                    return None;
                }
                continue;
            }
            let d = std::path::Path::new(std::ffi::OsStr::from_bytes(dir));
            let base = if d.is_absolute() {
                d.to_path_buf()
            } else {
                cwd.join(d)
            };
            // first include_path entry that realpaths wins, including dirs
            if let Some(resolved) = realpath_buf(self, &base.join(pb)) {
                return Some(resolved);
            }
        }
        let caller = self
            .frames
            .get(fi)
            .and_then(|f| f.oa.as_ref())
            .map(|oa| oa.filename.clone());
        if let Some(caller) = caller {
            if caller
                .get(..7)
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case(b"phar://"))
            {
                if let Some(slash) = caller.iter().rposition(|&byte| byte == b'/') {
                    let mut target = caller[..=slash].to_vec();
                    target.extend_from_slice(path);
                    if self.url_stat_ok(&target, fi) {
                        return Some(std::path::PathBuf::from(std::ffi::OsStr::from_bytes(
                            &target,
                        )));
                    }
                    if self.exception.is_some() {
                        return None;
                    }
                }
            } else if let Some(dir) =
                std::path::Path::new(std::ffi::OsStr::from_bytes(&caller)).parent()
                && let Some(resolved) = realpath_buf(self, &dir.join(pb))
            {
                return Some(resolved);
            }
        }
        realpath_buf(self, &cwd.join(pb))
    }

    /// `php_stream_stat_path_ex(url, STREAM_URL_STAT_QUIET, ...) != FAILURE`:
    /// a user wrapper's `url_stat` decides, the plain-files wrapper stats the
    /// path, and anything else cannot be stated.
    fn url_stat_ok(&mut self, url: &[u8], _fi: usize) -> bool {
        use crate::platform::OsStrExt;
        let Some(class) = crate::builtins::streams::user_wrapper_class(self, url) else {
            if url.len() >= 6
                && url[..6].eq_ignore_ascii_case(b"prx://")
                && let Some(bundle) = &self.prx_bundle
            {
                return bundle.stat_buf(url).is_some();
            }
            if url.len() >= 7 && url[..7].eq_ignore_ascii_case(b"phar://") {
                return crate::builtins::phar::stream::stat_url(self, url).is_some();
            }
            if crate::builtins::streams::path_scheme(url).is_some_and(|s| s != b"file") {
                return false;
            }
            let c = std::path::Path::new(std::ffi::OsStr::from_bytes(url));
            return std::fs::metadata(c).is_ok();
        };
        let ctx = None;
        let Some(mut us) = crate::builtins::userstream::new_wrapper(self, &class, &ctx) else {
            return false;
        };
        us.url_stat(self, url, 2).is_some()
    }

    pub(crate) fn op_include_or_eval(&mut self, fi: usize, op: &Op) {
        use crate::builtins::streams::StreamContents;

        let v = self.rd(fi, op.op1);
        let Some(arg) = self.to_zstr(&v) else { return };
        let kind = op.ext;
        if kind == 5 && self.sandbox.is_some() && !crate::sandbox::check_eval(self) {
            return;
        }
        // `VM_ENTER` for an eval checks the OOM interrupt before the
        // eval'd code runs, with its call frame on the stack for the trace
        if kind == 5 && self.delayed_oom.is_some() {
            let mut f = Frame::new(self.dummy_func(), None);
            f.flags = fflags::NESTED | fflags::EVAL;
            f.call_line = self.frames[fi].line();
            self.frames.push(f);
            self.handle_delayed_oom();
            self.frames.pop();
            return;
        }
        let (src, fname, is_eval) = if kind == 5 {
            let (file, _) = self.current_location();
            let line = self.frames[fi].line();
            let name = format!("{}({}) : eval()'d code", file.to_string_lossy(), line);
            let mut s = ByteBuffer::from_slice(b"<?php ");
            s.extend_from_slice(&arg);
            (StreamContents::Owned(s), ZStr::from(name), true)
        } else {
            let fname_str = match kind {
                1 => "include",
                2 => "include_once",
                3 => "require",
                _ => "require_once",
            };
            if arg.contains(&0) {
                self.value_error(format!(
                    "{fname_str}(): Argument #1 ($filename) must not contain any null bytes"
                ));
                return;
            }
            // a wrapper URL is opened through the wrapper directly: its own
            // opener logs the diagnostics, and include_path only searches
            // plain paths (php_resolve_path stats a URL first, then falls
            // through to the wrapper)
            let wrapper_url = crate::builtins::streams::path_scheme(&arg)
                .is_some_and(|s| !s.eq_ignore_ascii_case(b"file"));
            // file:// is a plain path once the scheme is stripped. php_resolve_path
            // realpaths that path; a miss leaves the original URL for the
            // "Failed to open stream" caption and checks the stripped path.
            let lookup: &[u8] = if !wrapper_url
                && arg.len() > 7
                && arg[..7].eq_ignore_ascii_case(b"file://")
                && arg[7..].starts_with(b"/")
            {
                &arg[7..]
            } else {
                &arg
            };
            let resolved = if wrapper_url {
                Some(std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&arg)))
            } else {
                self.resolve_include_path(fi, lookup)
            };
            // `php_stream_display_wrapper_errors` reports nothing when the
            // lookup already threw (a wrapper's url_stat, say): the exception
            // is what the caller sees
            if self.exception.is_some() {
                return;
            }
            let path = match resolved {
                Some(p) => p,
                None => {
                    // When `opcache.validate_timestamps=0`, a cached script can
                    // still be included even after the file is deleted from disk
                    // until `opcache_invalidate()` removes it.
                    if !wrapper_url
                        && let Some((canon_path, entry)) =
                            crate::builtins::opcache::lookup_cached_entry_no_validate(self, lookup)
                        && let Some(cf) = {
                            let env = super::Env { vm: self };
                            let allocations = crate::mem::infallible();
                            let inst = entry.instantiate_for(&env);
                            drop(allocations);
                            inst
                        }
                    {
                        let report = ZStr::from_slice(&canon_path);
                        let mode = entry.exec_mode();
                        self.exec_cached_include(fi, op, kind, report, cf, mode);
                        return;
                    }
                    // resolve failed, so the opener still has the original
                    // path. open_basedir runs before the ENOENT open
                    // (plain_wrapper.c:1265).
                    if !wrapper_url
                        && deny_include_basedir(self, kind, fname_str, &arg, lookup, &arg, fi, op)
                    {
                        return;
                    }
                    // miss: php_stream_display_wrapper_errors with the
                    // original argument and ENOENT (nothing was opened)
                    let origin = format!("{fname_str}({})", String::from_utf8_lossy(&arg));
                    let (f, l) = self.current_location();
                    let why: &[u8] = b"Failed to open stream: No such file or directory";
                    self.docref_error_at(E::WARNING, &origin, why, f.clone(), l);
                    if self.exception.is_some() {
                        return;
                    }
                    include_failed_opening(self, kind, fname_str, &arg, f, l, fi, op);
                    return;
                }
            };
            // a wrapper URL names itself; only a plain path has a realpath
            // (`resolve_include_path` already ran `tsrm_realpath` for plain paths).
            use crate::platform::OsStrExt;
            let path_bytes = path.as_os_str().as_bytes();
            let is_url = crate::builtins::streams::path_scheme(path_bytes)
                .is_some_and(|s| !s.eq_ignore_ascii_case(b"file"));
            let canon_z = ZStr::from_slice(path_bytes);
            // include_once checks EG(included_files) before the opener, so a
            // file already run stays true even if basedir was tightened.
            if (kind == 2 || kind == 4) && self.included.contains(&canon_z) {
                self.set(fi, op.result, Zval::Bool(true));
                return;
            }
            // The stream opener checks the resolved path (streams.c rewrites
            // `path` to php_resolve_path's result before plain_wrapper).
            if !is_url
                && deny_include_basedir(self, kind, fname_str, &arg, path_bytes, path_bytes, fi, op)
            {
                return;
            }
            // Fast FPM worker cache: validate file stat (with 2s revalidate window
            // matching PHP's default opcache.revalidate_freq) + compile dependencies
            // without opening, reading, scanning, or thawing the file.
            let mut fpm_miss = None;
            if self.fpm_fast_cache
                && self.cache_source
                && !is_url
                && !self.ini_on(b"zend.multibyte")
            {
                let short_tags = self.ini.get(b"short_open_tag".as_slice()).is_none_or(|v| {
                    !matches!(v.as_bytes(), b"" | b"0")
                        && !v.as_bytes().eq_ignore_ascii_case(b"off")
                });
                let hit = {
                    let env = super::Env { vm: self };
                    let allocations = crate::mem::infallible();
                    let res = crate::compiled_cache::lookup_worker_fast(
                        &env,
                        canon_z.as_bytes(),
                        &path,
                        short_tags,
                    );
                    drop(allocations);
                    res
                };
                if let Some((cf, exec_mode)) = hit {
                    crate::resource::burn_resource_id(self);
                    if !self.frames.is_empty() {
                        self.create_jit_globals();
                    }
                    self.exec_cached_include(fi, op, kind, canon_z, cf, exec_mode);
                    return;
                }
                // Capture this before opening the file. The included program
                // itself can invalidate the path before we store its template.
                fpm_miss = Some((short_tags, crate::builtins::fs::fast_path_epoch()));
            }
            let mut fpm_stat = None;
            let mut had_embedded_stub = false;
            let src = match if is_url {
                // through the wrapper: phar:// hands back the entry. The
                // include flags reach the wrapper, so a URL user wrapper
                // needs allow_url_include (streams.c:2161)
                crate::builtins::streams::open_for_read_include(self, path_bytes, fname_str)
            } else {
                let (file, metadata) = match crate::include_stat::open(&path) {
                    Ok(opened) => opened,
                    Err(why) => {
                        let shown = String::from_utf8_lossy(path_bytes);
                        let origin = format!("{fname_str}({shown})");
                        let (f, l) = self.current_location();
                        let mut msg = b"Failed to open stream: ".to_vec();
                        msg.extend_from_slice(why.as_bytes());
                        self.docref_error_at(E::WARNING, &origin, &msg, f.clone(), l);
                        if self.exception.is_some() {
                            return;
                        }
                        include_failed_opening(self, kind, fname_str, &arg, f, l, fi, op);
                        return;
                    }
                };
                // The *_once opener receives the resolved name after the
                // included-files check. Plain include opens the original name.
                if matches!(kind, 2 | 4) && path_bytes != lookup && !self.fpm_fast_cache {
                    crate::builtins::fs::cache_opened_script(self, path_bytes);
                }
                if let Some((short_tags, path_epoch)) = fpm_miss {
                    fpm_stat = crate::compiled_cache::StatKey::from_metadata(&metadata)
                        .map(|stat| (stat, short_tags, path_epoch));
                }
                ByteBuffer::read_open_file(file, Some(metadata.len()))
                    .ok()
                    .map(|bytes| {
                        // stream_open registers a stream the include then
                        // drops: its id stays spent (list.c:36)
                        crate::resource::burn_resource_id(self);
                        let stub = crate::builtins::phar::stream::embedded_stub(
                            self,
                            canon_z.as_bytes(),
                            &bytes,
                        );
                        if stub.is_some() {
                            had_embedded_stub = true;
                        }
                        StreamContents::Owned(stub.map(ByteBuffer::from).unwrap_or(bytes))
                    })
            } {
                Some(s) => s,
                None => {
                    if self.exception.is_none() {
                        // message_dispatcher ZMSG_FAILED_INCLUDE_FOPEN
                        // after stream_open fails (execute.c:5346)
                        let (f, l) = self.current_location();
                        let origin = format!("{fname_str}()");
                        let mut m = b"Failed opening '".to_vec();
                        m.extend_from_slice(&arg);
                        m.extend_from_slice(b"' for inclusion (include_path='");
                        m.extend_from_slice(&self.include_path.clone());
                        m.extend_from_slice(b"')");
                        self.docref_error_at(E::WARNING, &origin, &m, f, l);
                    }
                    self.set(fi, op.result, Zval::Bool(false));
                    return;
                }
            };
            // stream.c:249 — a stub include of `phar://archive` reports the
            // plain archive path as `__FILE__` / mapPhar's executed name.
            let report = if is_url {
                crate::builtins::phar::stream::include_opened_path(self, path_bytes)
                    .map(|p| ZStr::from_slice(&p))
                    .unwrap_or_else(|| canon_z.clone())
            } else {
                canon_z.clone()
            };
            if !self.included.contains(&report) {
                self.included.insert(report.clone());
                self.included_order.push(report.clone());
            }
            if let Some((stat, short_tags, path_epoch)) = fpm_stat
                && !had_embedded_stub
                && !src.as_ref().starts_with(b"#!")
                && encoding_decls(src.as_ref(), self.precision, short_tags, None).is_empty()
            {
                let Some(r) = self.exec_include(fi, src.as_ref(), &report, false) else {
                    if self.exception.is_none() && !self.bailout {
                        self.set(fi, op.result, Zval::Bool(false));
                    }
                    return;
                };
                let env = super::Env { vm: self };
                crate::compiled_cache::store_worker_from_cache(
                    &env,
                    canon_z.as_bytes(),
                    stat,
                    path_epoch,
                    short_tags,
                    src.as_ref(),
                );
                self.set(fi, op.result, r);
                return;
            }
            // expand_filepath: the reported name is the realpath of the found file
            if !is_url && lookup != path_bytes {
                crate::builtins::opcache::record_alias(self, lookup, path_bytes);
            }
            (src, report, false)
        };
        let Some(r) = self.exec_include(fi, src.as_ref(), &fname, is_eval) else {
            if self.exception.is_none() && !self.bailout {
                self.set(fi, op.result, Zval::Bool(false));
            }
            return;
        };
        self.set(fi, op.result, r);
    }

    /// `spl_autoload`: open `path` through include_path and run it in the
    /// caller's variable scope. True once `lc` names a declared class.
    pub(crate) fn autoload_file(&mut self, fi: usize, path: &[u8], lc: &[u8]) -> bool {
        // spl_autoload opens with USE_PATH and without REPORT_ERRORS, so a
        // basedir miss warns once and does not add "Failed to open stream".
        let Some(p) = self.resolve_include_path(fi, path) else {
            let _ = crate::builtins::fs::check_open_basedir(self, path);
            return false;
        };
        use crate::platform::OsStrExt;
        if crate::builtins::fs::check_open_basedir(self, p.as_os_str().as_bytes()) {
            return false;
        }
        let canon = std::fs::canonicalize(&p).unwrap_or(p);
        let canon_z = ZStr::from_slice(canon.as_os_str().as_bytes());
        if self.included.contains(&canon_z) {
            return self.find_class_noload(lc).is_some();
        }
        let Ok(src) = ByteBuffer::read_file(&canon) else {
            return false;
        };
        crate::resource::burn_resource_id(self);
        self.included.insert(canon_z.clone());
        self.included_order.push(canon_z.clone());
        let _ = self.exec_include(fi, &src, &canon_z, false);
        self.exception.is_none() && self.find_class_noload(lc).is_some()
    }

    /// Load a file referenced by the native binary symbol index without
    /// going through `spl_autoload`, `resolve_include_path`, or `canonicalize`.
    pub(crate) fn load_indexed_file(
        &mut self,
        index: &std::sync::Arc<crate::symbol_index::SymbolIndex>,
        file_id: u32,
    ) {
        let idx = file_id as usize;
        if idx >= self.index_file_state.len() {
            self.index_file_state.resize(index.file_count(), 0);
        }
        if self.index_file_state[idx] != 0 {
            return;
        }
        self.index_file_state[idx] = 1;

        let path_bytes = index.file_abs_path(file_id);
        let fname = ZStr::from_slice(path_bytes);
        if self.included.contains(&fname) {
            self.index_file_state[idx] = 2;
            return;
        }

        let saved_loc = self.const_expr_loc.take();
        let short_tags = self.ini.get(b"short_open_tag".as_slice()).is_none_or(|v| {
            !matches!(v.as_bytes(), b"" | b"0") && !v.as_bytes().eq_ignore_ascii_case(b"off")
        });

        #[cfg(unix)]
        let path_os = {
            use crate::platform::OsStrExt;
            std::path::Path::new(std::ffi::OsStr::from_bytes(path_bytes))
        };
        #[cfg(not(unix))]
        let path_owned = std::path::PathBuf::from(String::from_utf8_lossy(path_bytes).into_owned());
        #[cfg(not(unix))]
        let path_os = path_owned.as_path();

        // Lock-free warm / AOT precompiled path: reuse the in-memory OnceLock
        // or lazily decode the AOT bytecode blob straight from the mmap'd index.
        let mtime_ok =
            !index.verify_mtime() || path_mtime_ns(path_os) == Some(index.file_mtime_ns(file_id));
        let warm = if mtime_ok {
            index
                .load_or_decode_template(file_id)
                .filter(|entry| entry.short_tags() == short_tags)
                .and_then(|entry| {
                    let env = super::Env { vm: self };
                    let allocations = crate::mem::infallible();
                    let cf = entry.instantiate_for(&env);
                    drop(allocations);
                    cf.map(|cf| (cf, entry.exec_mode()))
                })
        } else {
            None
        };

        let (cf, exec_mode, raw_len, src_len) = if let Some((cf, mode)) = warm {
            self.memory_overflow();
            if !self.frames.is_empty() {
                self.create_jit_globals();
            }
            self.included.insert(fname.clone());
            self.included_order.push(fname.clone());
            (cf, mode, 0usize, 0usize)
        } else {
            let raw_src = if path_bytes.len() >= 6
                && path_bytes[..6].eq_ignore_ascii_case(b"prx://")
                && let Some(bundle) = &self.prx_bundle
            {
                bundle.lookup_asset(path_bytes).map(ByteBuffer::from_slice)
            } else {
                ByteBuffer::read_file(path_os).ok()
            };
            let Some(raw_src) = raw_src else {
                self.index_file_state[idx] = 3;
                self.const_expr_loc = saved_loc;
                return;
            };
            self.included.insert(fname.clone());
            self.included_order.push(fname.clone());

            let raw_len = raw_src.len();
            let src = super::strip_shebang(&raw_src);
            let mb = match self.script_encoding(&src, path_bytes, short_tags, None) {
                Ok(m) => m,
                Err(CompileFail::Parse(msg, line)) => {
                    self.throw_parse_error(path_bytes, msg, line);
                    self.index_file_state[idx] = 3;
                    self.const_expr_loc = saved_loc;
                    return;
                }
                Err(CompileFail::Fatal | CompileFail::Thrown) => {
                    self.index_file_state[idx] = 3;
                    self.const_expr_loc = saved_loc;
                    return;
                }
            };
            let lex_src = mb.as_ref().map_or(src.as_ref(), |(s, _, _)| s.as_slice());
            let parse = crate::mem::pause();
            let parsed = php_parser::parse_with(lex_src, short_tags);
            let prog = match parsed {
                Ok(p) => p,
                Err(e) => {
                    let msg = crate::builtins::parse_error::message(&e, lex_src);
                    drop(parse);
                    self.throw_parse_error(path_bytes, msg, e.line);
                    self.index_file_state[idx] = 3;
                    self.const_expr_loc = saved_loc;
                    return;
                }
            };
            let prog = match &mb {
                Some((_, from, to)) => filter_program(&prog, from, to),
                None => prog,
            };
            drop(parse);

            let env = super::Env { vm: self };
            let allocations = crate::mem::infallible();
            let compiled = if mb.is_none() {
                crate::compiled_cache::compile_for_index(
                    &env, &prog, path_bytes, lex_src, short_tags,
                )
            } else {
                crate::compile::compile(&env, &prog, path_bytes, lex_src, false, short_tags)
                    .map(|(f, w)| (f, w, None))
            };
            drop(allocations);
            self.memory_overflow();
            if !self.frames.is_empty() {
                self.create_jit_globals();
            }

            let (cf, warnings, maybe_entry) = match compiled {
                Ok(v) => v,
                Err(e) => {
                    self.handle_compile_error(e, path_bytes);
                    self.index_file_state[idx] = 3;
                    self.const_expr_loc = saved_loc;
                    return;
                }
            };

            let mode = maybe_entry.as_ref().map_or_else(
                || crate::compiled_cache::classify_exec_mode(&cf.main),
                |e| e.exec_mode(),
            );
            if let Some(entry) = maybe_entry
                && mtime_ok
                && (src.len() == raw_len || cf.main.halt_offset.is_none())
            {
                index.cache_template(file_id, entry);
            }
            for (level, msg, line) in warnings {
                self.error_at(level, &msg, fname.clone(), line);
                if self.bailout {
                    self.index_file_state[idx] = 3;
                    self.const_expr_loc = saved_loc;
                    return;
                }
            }
            (cf, mode, raw_len, src.len())
        };

        #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
        self.coverage_file(&cf, false);
        for f in cf.functions {
            self.declare_function(f);
            if self.bailout {
                self.index_file_state[idx] = 3;
                self.const_expr_loc = saved_loc;
                return;
            }
        }
        for c in cf.classes {
            self.declare_class(&c, true);
            if self.bailout || self.exception.is_some() {
                self.index_file_state[idx] = 3;
                self.const_expr_loc = saved_loc;
                return;
            }
        }
        if let Some(off) = cf.main.halt_offset {
            let delta = src_len as isize - raw_len as isize;
            let off = (off as isize - delta) as usize;
            self.halt_offsets.insert(fname, off);
        }

        #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
        let exec_mode = if !self.can_skip_dispatch_for_coverage() {
            crate::compiled_cache::ExecMode::NeedsFrame
        } else {
            exec_mode
        };
        match exec_mode {
            crate::compiled_cache::ExecMode::PureHoisted => {}
            crate::compiled_cache::ExecMode::DeclOnly => self.exec_decl_only(&cf.main),
            crate::compiled_cache::ExecMode::NeedsFrame => self.exec_isolated_file(cf.main),
        }

        self.const_expr_loc = saved_loc;
        self.index_file_state[idx] = if self.exception.is_some() || self.bailout {
            3
        } else {
            2
        };
    }

    fn throw_parse_error(&mut self, filename: &[u8], msg: String, line: u32) {
        let o = self.new_exception(b"ParseError", msg.as_bytes(), 0);
        let (file, line) = if line == 0 {
            if self.frames.iter().any(|f| f.is_user()) || self.main_finished {
                self.executed_location()
            } else {
                (ZStr::from("[no active file]"), 0)
            }
        } else {
            (ZStr::from_slice(filename), line)
        };
        super::errors::set_ex_prop(&o, super::errors::EX_FILE, Zval::Str(file));
        super::errors::set_ex_prop(&o, super::errors::EX_LINE, Zval::Long(line as i64));
        self.throw(o);
    }

    fn handle_compile_error(&mut self, e: crate::compile::CompileError, filename: &[u8]) {
        if e.parse {
            self.throw_parse_error(filename, e.msg, e.line);
            return;
        }
        let fname = ZStr::from_slice(filename);
        for (level, msg, line) in e.warnings {
            self.error_at(level, &msg, fname.clone(), line);
            if self.bailout {
                return;
            }
        }
        if e.throw {
            let o = self.new_exception(b"CompileError", e.msg.as_bytes(), 0);
            super::errors::set_ex_prop(&o, super::errors::EX_FILE, Zval::Str(fname));
            super::errors::set_ex_prop(&o, super::errors::EX_LINE, Zval::Long(e.line as i64));
            self.throw(o);
            return;
        }
        self.error_at(E::COMPILE_ERROR, &e.msg, fname, e.line);
    }

    /// Execute a file whose top-level `main` only declares classes, functions,
    /// or constants — zero PHP stack frame allocated.
    fn exec_decl_only(&mut self, oa: &OpArrayRef) {
        for op in &oa.ops {
            match op.code {
                Opcode::DeclareClass => {
                    let decl = oa.classes[op.ext as usize].clone();
                    self.declare_class_ref(&decl, false);
                }
                Opcode::DeclareFunction => {
                    let f = oa.funcs[op.ext as usize].clone();
                    self.declare_function(f);
                }
                Opcode::DeclareConst => {
                    let Operand::Const(ci) = op.op1 else {
                        continue;
                    };
                    let Zval::Str(name) = oa.literals[ci as usize].clone() else {
                        continue;
                    };
                    let e = oa.cexprs[op.ext as usize].clone();
                    let attrs = oa
                        .const_attrs
                        .get(op.jmp as usize)
                        .cloned()
                        .unwrap_or_default();
                    let prev_loc = self.const_expr_loc.replace((oa.filename.clone(), op.line));
                    let val = self.eval_const_expr(&e, None, None);
                    self.const_expr_loc = prev_loc;
                    let Some(v) = val else {
                        return;
                    };
                    let prev_loc = self.const_expr_loc.replace((oa.filename.clone(), op.line));
                    if !self.define_constant_ex(name.clone(), v, false, attrs) {
                        self.warn(format!(
                            "Constant {} already defined, this will be an error in PHP 9",
                            name.to_string_lossy()
                        ));
                    }
                    self.const_expr_loc = prev_loc;
                }
                Opcode::Return => break,
                _ => {}
            }
            if self.exception.is_some() || self.bailout || self.exiting {
                return;
            }
        }
    }

    /// Execute an indexed file with top-level statements in an isolated frame
    /// (without attaching/ref-wrapping the caller's local variables).
    pub(crate) fn exec_isolated_file(&mut self, oa: OpArrayRef) {
        let main = FuncRef::new(Func {
            name: ZStr::empty(),
            scope: None,
            flags: 0,
            params: Vec::new(),
            required: 0,
            ret_type: None,
            body: FuncBody::User(oa.clone()),
            attrs: Vec::new(),
            doc: None,
            line_start: 0,
            line_end: 0,
            trait_scope: None,
            hook: None,
            statics: Default::default(),
        });
        let mut f = Frame::new(main, Some(oa.clone()));
        f.flags = fflags::NESTED | fflags::INCLUDE;
        let has_auto = !oa.auto_globals.is_empty() && !self.frames.is_empty();
        if has_auto {
            for &slot_idx in &oa.auto_globals {
                let i = slot_idx as usize;
                if let Some(name) = oa.vars.get(i) {
                    let r = self.var_update(0, name.as_bytes(), |entry| match entry {
                        Zval::Ref(r) => r.clone(),
                        v => {
                            let r = crate::zval::ZRef::new(std::mem::take(v));
                            *v = Zval::Ref(r.clone());
                            r
                        }
                    });
                    f.slots[i] = Zval::Ref(r);
                }
            }
        }
        let base = self.frames.len();
        self.frames.push(f);
        self.execute(base);
        let _ = std::mem::take(&mut self.nested_ret);
        if has_auto {
            self.unref_frame_vars(0);
        }
    }

    pub(crate) fn exec_include(
        &mut self,
        fi: usize,
        src: &[u8],
        fname: &ZStr,
        is_eval: bool,
    ) -> Option<Zval> {
        let oa = self.compile_source(src, fname, is_eval)?;
        self.exec_compiled_include(fi, oa, is_eval)
    }

    fn exec_compiled_include(&mut self, fi: usize, oa: OpArrayRef, is_eval: bool) -> Option<Zval> {
        // run the included code sharing the includer's variables
        let main = FuncRef::new(Func {
            name: ZStr::empty(),
            scope: self.frames[fi].func.scope,
            flags: 0,
            params: Vec::new(),
            required: 0,
            ret_type: None,
            body: FuncBody::User(oa.clone()),
            attrs: Vec::new(),
            doc: None,
            line_start: 0,
            line_end: 0,
            trait_scope: None,
            hook: None,
            statics: Default::default(),
        });
        let mut f = Frame::new(main, Some(oa.clone()));
        f.scope = self.frames[fi].scope.clone();
        f.called_scope = self.frames[fi].called_scope.clone();
        f.this = self.frames[fi].this.clone();
        f.flags = fflags::NESTED
            | fflags::ATTACHED
            | if is_eval {
                fflags::EVAL
            } else {
                fflags::INCLUDE
            };
        f.slots = self.attach_slots(fi, &oa);
        let base = self.frames.len();
        self.frames.push(f);
        self.execute(base);
        if self.exception.is_some() || self.exiting || self.bailout {
            return None;
        }
        let r = std::mem::take(&mut self.nested_ret);
        // unwrap references whose only holder is the includer again
        self.unref_frame_vars(fi);
        self.detach_undef(fi, &oa);
        Some(r)
    }

    /// Turn variables that became references only because of an include
    /// back into plain values.
    fn unref_frame_vars(&mut self, fi: usize) {
        for v in self.frames[fi].slots.iter_mut() {
            if let Zval::Ref(r) = v
                && r.refcount() == 1
                && !r.has_sources()
            {
                let inner = r.get();
                *v = inner;
            }
        }
    }

    /// `attach_symbol_table`: the CVs of an include/eval frame alias the
    /// caller's variables. PHP copies each value into the frame's CV slot and
    /// points the symbol table entry at that slot (INDIRECT); a shared
    /// reference cell is the equivalent, but the cell must keep UNDEF so that
    /// reading an undefined variable still warns.
    fn attach_slots(&mut self, caller: usize, oa: &OpArray) -> crate::value_buffer::ValueBuffer {
        let mut slots = crate::value_buffer::ValueBuffer::undef(oa.num_slots as usize);
        for (i, name) in oa.vars.iter().enumerate() {
            if name.as_bytes() == b"this" {
                continue;
            }
            let owner = if oa.auto_globals.contains(&(i as u32)) {
                0
            } else {
                caller
            };
            let r = self.var_update(owner, name.as_bytes(), |entry| match entry {
                Zval::Ref(reference) => reference.clone(),
                value => {
                    let reference = crate::zval::ZRef::new(std::mem::take(value));
                    *value = Zval::Ref(reference.clone());
                    reference
                }
            });
            slots[i] = Zval::Ref(r);
        }
        slots
    }

    /// `detach_symbol_table`: a variable still UNDEF when the nested frame
    /// ends leaves no symbol table entry behind (`hash_del`).
    fn detach_undef(&mut self, caller: usize, oa: &OpArray) {
        for (i, name) in oa.vars.iter().enumerate() {
            if name.as_bytes() == b"this" {
                continue;
            }
            let start = if oa.auto_globals.contains(&(i as u32)) {
                0
            } else {
                caller
            };
            let (owner, slot) = self.var_owner(start, name.as_bytes());
            // a caller CV: unref_frame_vars() unwraps it
            if slot.is_some() {
                continue;
            }
            let Some(sym) = self.frames[owner].sym_mut() else {
                continue;
            };
            let undef = sym
                .query_str(name.as_bytes(), |value| match value {
                    Zval::Undef => true,
                    Zval::Ref(r) => r.get().is_undef(),
                    _ => false,
                })
                .unwrap_or(false);
            if undef {
                sym.remove(&crate::array::Key::Str(name.clone()));
            }
        }
    }

    /// `-a`'s request startup: everything `php -a` does before the first
    /// prompt, plus the persistent scope the snippets run in
    /// (`readline_shell_run` passes a NULL scope to `eval_stringl`, i.e.
    /// the global symbol table).
    pub fn repl_start(&mut self) -> bool {
        self.main_finished = false;
        self.main_file = ZStr::from("Standard input code");
        if !self.start_request() {
            return false;
        }
        let startup_usage = crate::mem::snapshot_usage();
        let oa = self
            .compile_source(b"<?php\n", b"Standard input code", false)
            .expect("the empty shell scope compiles");
        let globals = self.frame_symbols(0);
        self.frames.clear();
        let main = FuncRef::new(Func {
            name: ZStr::empty(),
            scope: None,
            flags: 0,
            params: Vec::new(),
            required: 0,
            ret_type: None,
            body: FuncBody::User(oa.clone()),
            attrs: Vec::new(),
            doc: None,
            line_start: 0,
            line_end: 0,
            trait_scope: None,
            hook: None,
            statics: Default::default(),
        });
        let mut f = Frame::new(main, Some(oa));
        f.flags = fflags::MAIN | fflags::NESTED | fflags::SHELL;
        self.frames.push(f);
        self.attach_symbols(globals);
        self.create_jit_globals();
        self.mark_sym_watermark();
        crate::mem::calibrate_preserving(startup_usage);
        self.sapi_shell = true;
        true
    }

    /// One shell snippet: `eval_stringl(code, ..., "php shell code")`.
    /// A compile failure leaves a ParseError in `self.exception`, exactly as
    /// the C function returns FAILURE with `EG(exception)` set.
    pub fn repl_eval(&mut self, code: &[u8]) {
        self.repl_eval_named(code, b"php shell code");
    }

    /// `eval_stringl(code, ..., filename)`: `cli.prompt`'s backtick code
    /// evaluates as "php prompt code", the shell's snippets as "php shell
    /// code".
    pub fn repl_eval_named(&mut self, code: &[u8], filename: &[u8]) {
        let mut src = b"<?php ".to_vec();
        src.extend_from_slice(code);
        let Some(oa) = self.compile_source(&src, filename, true) else {
            return;
        };
        let main = FuncRef::new(Func {
            name: ZStr::empty(),
            scope: None,
            flags: 0,
            params: Vec::new(),
            required: 0,
            ret_type: None,
            body: FuncBody::User(oa.clone()),
            attrs: Vec::new(),
            doc: None,
            line_start: 0,
            line_end: 0,
            trait_scope: None,
            hook: None,
            statics: Default::default(),
        });
        let mut f = Frame::new(main, Some(oa.clone()));
        f.flags = fflags::NESTED | fflags::EVAL | fflags::ATTACHED;
        // a NULL scope shares the global symbol table: every CV of the
        // snippet is the same variable the previous snippets used
        f.slots = self.attach_slots(0, &oa);
        let base = self.frames.len();
        self.frames.push(f);
        self.execute(base);
        // the snippet frame is gone; its variables must not stay references
        // in the shell scope (PHP's symbol table holds plain values)
        if let Some(sym) = self.frames[0].sym_mut() {
            for position in 0..sym.used() {
                let old = sym.update_entry_at(position, |_, v| {
                    if let Zval::Ref(r) = v
                        && r.refcount() == 1
                        && !r.has_sources()
                    {
                        let value = r.get();
                        return Some(std::mem::replace(v, value));
                    }
                    None
                });
                drop(old);
            }
        }
        self.detach_undef(0, &oa);
    }
}
