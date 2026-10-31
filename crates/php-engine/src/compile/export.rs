//! AST → source text (`zend_ast_export`), used for `assert()` messages and
//! reflection default values.

use php_ast::{
    Arg, ArrayItem, ArraySyntax, Attribute, BinOp, CastKind, ClassDecl, EncapsPart, Expr,
    ExprKind, HookBody, IncludeKind, MagicConst, Member, MemberName, Method, Modifiers, Name,
    NameKind, Param, PropDecl, PropertyHook, Stmt, StmtKind, Type, UnaryOp,
};

pub fn export_assert(arg: &Arg) -> Vec<u8> {
    let mut s = Vec::from(&b"assert("[..]);
    export_arg(&mut s, arg, 0);
    s.push(b')');
    s
}

pub fn export_expr(e: &Expr) -> String {
    let mut s = Vec::new();
    ex(&mut s, e, 0, 0);
    String::from_utf8_lossy(&s).into_owned()
}

fn push(s: &mut Vec<u8>, t: &str) {
    s.extend_from_slice(t.as_bytes());
}

fn indent(s: &mut Vec<u8>, n: usize) {
    for _ in 0..n {
        push(s, "    ");
    }
}

fn export_str(s: &mut Vec<u8>, b: &[u8]) {
    for &c in b {
        if c == b'\'' || c == b'\\' {
            s.push(b'\\');
        }
        s.push(c);
    }
}

fn export_qstr(s: &mut Vec<u8>, quote: u8, b: &[u8]) {
    for &c in b {
        if c < b' ' {
            match c {
                b'\n' => push(s, "\\n"),
                b'\r' => push(s, "\\r"),
                b'\t' => push(s, "\\t"),
                0x0c => push(s, "\\f"),
                0x0b => push(s, "\\v"),
                0x1b => push(s, "\\e"),
                _ => {
                    push(s, "\\0");
                    s.push(b'0' + c / 8);
                    s.push(b'0' + c % 8);
                }
            }
        } else {
            if c == quote || c == b'$' || c == b'\\' {
                s.push(b'\\');
            }
            s.push(c);
        }
    }
}

fn export_quoted_str(s: &mut Vec<u8>, b: &[u8]) {
    if b.iter().any(|&c| c < b' ') {
        s.push(b'"');
        export_qstr(s, b'"', b);
        s.push(b'"');
    } else {
        s.push(b'\'');
        export_str(s, b);
        s.push(b'\'');
    }
}

fn ns_name(s: &mut Vec<u8>, n: &Name) {
    match n.kind {
        NameKind::FullyQualified => s.push(b'\\'),
        NameKind::Relative => push(s, "namespace\\"),
        NameKind::Unqualified => {}
    }
    s.extend_from_slice(&n.text);
}

fn valid_var_name(b: &[u8]) -> bool {
    if b.is_empty() {
        return false;
    }
    let ok = |c: u8, first: bool| {
        c == b'_' || c >= 127 || c.is_ascii_alphabetic() || (!first && c.is_ascii_digit())
    };
    ok(b[0], true) && b[1..].iter().all(|&c| ok(c, false))
}

fn member(s: &mut Vec<u8>, m: &MemberName, ind: usize) {
    match m {
        MemberName::Ident(n) => {
            if valid_var_name(n) {
                s.extend_from_slice(n);
            } else {
                s.push(b'{');
                s.extend_from_slice(n);
                s.push(b'}');
            }
        }
        MemberName::Expr(e) => {
            if let ExprKind::Var(_) = e.kind {
                ex(s, e, 0, ind);
            } else {
                s.push(b'{');
                ex(s, e, 0, ind);
                s.push(b'}');
            }
        }
    }
}

fn class_ref(s: &mut Vec<u8>, e: &Expr, ind: usize) {
    match &e.kind {
        ExprKind::Name(n) => ns_name(s, n),
        _ => ex(s, e, 0, ind),
    }
}

fn args(s: &mut Vec<u8>, a: &[Arg], ind: usize) {
    for (i, arg) in a.iter().enumerate() {
        if i > 0 {
            push(s, ", ");
        }
        export_arg(s, arg, ind);
    }
}

fn export_arg(s: &mut Vec<u8>, a: &Arg, ind: usize) {
    if let Some(n) = &a.name {
        s.extend_from_slice(n);
        push(s, ": ");
    }
    if a.unpack {
        push(s, "...");
    }
    ex(s, &a.value, 0, ind);
}

fn items(s: &mut Vec<u8>, its: &[Option<ArrayItem>], ind: usize) {
    for (i, it) in its.iter().enumerate() {
        if i > 0 {
            push(s, ", ");
        }
        if let Some(it) = it {
            if it.unpack {
                push(s, "...");
                ex(s, &it.value, 0, ind);
                continue;
            }
            if let Some(k) = &it.key {
                ex(s, k, 80, ind);
                push(s, " => ");
            }
            if it.by_ref {
                s.push(b'&');
            }
            ex(s, &it.value, 80, ind);
        }
    }
}

pub(crate) fn binop_info(op: BinOp) -> (&'static str, i32, i32, i32) {
    match op {
        BinOp::Add => (" + ", 200, 200, 201),
        BinOp::Sub => (" - ", 200, 200, 201),
        BinOp::Mul => (" * ", 210, 210, 211),
        BinOp::Div => (" / ", 210, 210, 211),
        BinOp::Mod => (" % ", 210, 210, 211),
        BinOp::Sl => (" << ", 190, 190, 191),
        BinOp::Sr => (" >> ", 190, 190, 191),
        BinOp::Concat => (" . ", 185, 185, 186),
        BinOp::BitOr => (" | ", 140, 140, 141),
        BinOp::BitAnd => (" & ", 160, 160, 161),
        BinOp::BitXor => (" ^ ", 150, 150, 151),
        BinOp::Identical => (" === ", 170, 171, 171),
        BinOp::NotIdentical => (" !== ", 170, 171, 171),
        BinOp::Equal => (" == ", 170, 171, 171),
        BinOp::NotEqual => (" != ", 170, 171, 171),
        BinOp::Smaller => (" < ", 180, 181, 181),
        BinOp::SmallerOrEqual => (" <= ", 180, 181, 181),
        BinOp::Greater => (" > ", 180, 181, 181),
        BinOp::GreaterOrEqual => (" >= ", 180, 181, 181),
        BinOp::Pow => (" ** ", 250, 251, 250),
        BinOp::BoolXor => (" xor ", 40, 40, 41),
        BinOp::Spaceship => (" <=> ", 180, 181, 181),
    }
}

fn assign_op_str(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => " += ",
        BinOp::Sub => " -= ",
        BinOp::Mul => " *= ",
        BinOp::Div => " /= ",
        BinOp::Mod => " %= ",
        BinOp::Sl => " <<= ",
        BinOp::Sr => " >>= ",
        BinOp::Concat => " .= ",
        BinOp::BitOr => " |= ",
        BinOp::BitAnd => " &= ",
        BinOp::BitXor => " ^= ",
        BinOp::Pow => " **= ",
        _ => " ?= ",
    }
}

fn binary(
    s: &mut Vec<u8>,
    a: &Expr,
    b: &Expr,
    op: &str,
    p: i32,
    pl: i32,
    pr: i32,
    prio: i32,
    ind: usize,
) {
    if prio > p {
        s.push(b'(');
    }
    ex(s, a, pl, ind);
    push(s, op);
    ex(s, b, pr, ind);
    if prio > p {
        s.push(b')');
    }
}

fn prefix(s: &mut Vec<u8>, a: &Expr, op: &str, p: i32, pl: i32, prio: i32, ind: usize) {
    if prio > p {
        s.push(b'(');
    }
    push(s, op);
    ex(s, a, pl, ind);
    if prio > p {
        s.push(b')');
    }
}

fn postfix(s: &mut Vec<u8>, a: &Expr, op: &str, p: i32, pl: i32, prio: i32, ind: usize) {
    if prio > p {
        s.push(b'(');
    }
    ex(s, a, pl, ind);
    push(s, op);
    if prio > p {
        s.push(b')');
    }
}

fn double_str(f: f64) -> String {
    // smart_str_append_double(precision=14, zero_frac)
    let mut r = crate::vm::fmt::format_double_prec(f, 14);
    if f.is_finite()
        && !r.contains('.')
        && !r.contains('E')
        && !r.contains('e')
        && !r.contains('N')
        && !r.contains('I')
    {
        r.push_str(".0");
    }
    r
}

fn export_type(s: &mut Vec<u8>, t: &Type) {
    match t {
        Type::Named(n) => ns_name(s, n),
        Type::Nullable(i) => {
            s.push(b'?');
            export_type(s, i);
        }
        Type::Union(ts) => {
            for (i, x) in ts.iter().enumerate() {
                if i > 0 {
                    s.push(b'|');
                }
                if let Type::Intersection(_) = x {
                    s.push(b'(');
                    export_type(s, x);
                    s.push(b')');
                } else {
                    export_type(s, x);
                }
            }
        }
        Type::Intersection(ts) => {
            for (i, x) in ts.iter().enumerate() {
                if i > 0 {
                    s.push(b'&');
                }
                export_type(s, x);
            }
        }
    }
}

fn params(s: &mut Vec<u8>, ps: &[Param], ind: usize) {
    for (i, p) in ps.iter().enumerate() {
        if i > 0 {
            push(s, ", ");
        }
        // attributes of a parameter, then promotion modifiers
        for a in &p.attrs {
            attr(s, a, ind);
            s.push(b' ');
        }
        visibility(s, &p.modifiers, true);
        if p.modifiers.is_final {
            push(s, "final ");
        }
        if let Some(t) = &p.ty {
            export_type(s, t);
            s.push(b' ');
        }
        if p.by_ref {
            s.push(b'&');
        }
        if p.variadic {
            push(s, "...");
        }
        s.push(b'$');
        s.extend_from_slice(&p.name);
        if let Some(d) = &p.default {
            push(s, " = ");
            ex(s, d, 0, ind);
        }
        if let Some(hs) = &p.hooks {
            hook_list(s, hs, ind);
        }
    }
}

/// `zend_ast_export_visibility`.
fn visibility(s: &mut Vec<u8>, m: &Modifiers, with_set: bool) {
    if m.public {
        push(s, "public ");
    } else if m.protected {
        push(s, "protected ");
    } else if m.private {
        push(s, "private ");
    }
    if with_set {
        if m.private_set {
            push(s, "private(set) ");
        } else if m.protected_set {
            push(s, "protected(set) ");
        } else if m.public_set {
            push(s, "public(set) ");
        }
    }
}

/// `zend_ast_export_attributes` (`newlines` off).
fn attrs_inline(s: &mut Vec<u8>, attrs: &[Attribute], ind: usize) {
    for a in attrs {
        attr(s, a, ind);
        s.push(b' ');
    }
}

fn attr(s: &mut Vec<u8>, a: &Attribute, ind: usize) {
    push(s, "#[");
    ns_name(s, &a.name);
    if !a.args.is_empty() {
        s.push(b'(');
        args(s, &a.args, ind);
        s.push(b')');
    }
    s.push(b']');
}

/// `zend_ast_export_hook_list`.
fn hook_list(s: &mut Vec<u8>, hooks: &[PropertyHook], ind: usize) {
    push(s, " {\n");
    indent(s, ind + 1);
    for (i, h) in hooks.iter().enumerate() {
        visibility(s, &h.modifiers, true);
        if h.modifiers.is_final {
            push(s, "final ");
        }
        s.extend_from_slice(&h.name);
        match &h.body {
            HookBody::None => s.push(b';'),
            HookBody::Short(e) => {
                push(s, " => ");
                ex(s, e, 0, ind + 1);
                s.push(b';');
            }
            HookBody::Block(b) => {
                push(s, " {\n");
                stmts(s, b, ind + 2);
                indent(s, ind + 1);
                s.push(b'}');
            }
        }
        if i + 1 < hooks.len() {
            s.push(b'\n');
            indent(s, ind + 1);
        }
    }
    s.push(b'\n');
    indent(s, ind);
    s.push(b'}');
}

/// `zend_ast_export_class_no_header`: ` extends ... implements ... { members }`.
fn class_no_header(s: &mut Vec<u8>, d: &ClassDecl, ind: usize) {
    if let Some(p) = d.extends.first() {
        push(s, " extends ");
        ns_name(s, p);
    }
    if !d.implements.is_empty() {
        push(s, " implements ");
        for (i, n) in d.implements.iter().enumerate() {
            if i > 0 {
                push(s, ", ");
            }
            ns_name(s, n);
        }
    }
    push(s, " {\n");
    for m in &d.members {
        member_decl(s, m, ind + 1);
    }
    indent(s, ind);
    s.push(b'}');
}

/// `zend_ast_export_stmt` for one class member (indent + trailing `;`/newline).
fn member_decl(s: &mut Vec<u8>, m: &Member, ind: usize) {
    indent(s, ind);
    match m {
        Member::Method(m) => {
            method(s, m, ind);
            // `ZEND_AST_METHOD` ends with "}\n", then export_stmt adds "\n"
            push(s, "\n\n");
            return;
        }
        Member::Properties {
            attrs,
            modifiers,
            ty,
            props,
        } => {
            attrs_inline(s, attrs, ind);
            visibility(s, modifiers, true);
            if modifiers.is_static {
                push(s, "static ");
            }
            if modifiers.readonly {
                push(s, "readonly ");
            }
            if let Some(t) = ty {
                export_type(s, t);
                s.push(b' ');
            }
            for (i, p) in props.iter().enumerate() {
                if i > 0 {
                    push(s, ", ");
                }
                elem(s, p, ind);
            }
            // a property group ends with `;` only when no hook list follows
            if !props.first().is_some_and(|p| p.hooks.is_some()) {
                s.push(b';');
            }
        }
        Member::Consts {
            attrs,
            modifiers,
            ty,
            consts,
        } => {
            attrs_inline(s, attrs, ind);
            // `zend_ast_export_visibility` always prints a class constant's
            // visibility (it defaults to public)
            if modifiers.public || !(modifiers.protected || modifiers.private) {
                push(s, "public ");
            } else {
                visibility(s, modifiers, false);
            }
            push(s, "const ");
            if let Some(t) = ty {
                export_type(s, t);
                s.push(b' ');
            }
            for (i, c) in consts.iter().enumerate() {
                if i > 0 {
                    push(s, ", ");
                }
                s.extend_from_slice(&c.name);
                push(s, " = ");
                ex(s, &c.value, 0, ind);
            }
            s.push(b';');
        }
        Member::UseTrait { traits, .. } => {
            push(s, "use ");
            for (i, t) in traits.iter().enumerate() {
                if i > 0 {
                    push(s, ", ");
                }
                ns_name(s, t);
            }
            s.push(b';');
        }
        Member::EnumCase {
            attrs,
            name,
            value,
            ..
        } => {
            attrs_inline(s, attrs, ind);
            push(s, "case ");
            s.extend_from_slice(name);
            if let Some(v) = value {
                push(s, " = ");
                ex(s, v, 0, ind);
            }
            s.push(b';');
        }
    }
    s.push(b'\n');
}

/// One `zend_ast_export_ex` statement of a class body (`ZEND_AST_METHOD`).
fn method(s: &mut Vec<u8>, m: &Method, ind: usize) {
    attrs_inline(s, &m.attrs, ind);
    visibility(s, &m.modifiers, false);
    if m.modifiers.is_static {
        push(s, "static ");
    }
    if m.modifiers.is_abstract {
        push(s, "abstract ");
    }
    if m.modifiers.is_final {
        push(s, "final ");
    }
    push(s, "function ");
    if m.by_ref {
        s.push(b'&');
    }
    s.extend_from_slice(&m.name);
    s.push(b'(');
    params(s, &m.params, ind);
    s.push(b')');
    if let Some(t) = &m.return_type {
        push(s, ": ");
        export_type(s, t);
    }
    match &m.body {
        Some(b) => {
            push(s, " {\n");
            stmts(s, b, ind + 1);
            indent(s, ind);
            s.push(b'}');
        }
        None => push(s, ";"),
    }
}

/// `ZEND_AST_PROP_ELEM`.
fn elem(s: &mut Vec<u8>, p: &PropDecl, ind: usize) {
    s.push(b'$');
    s.extend_from_slice(&p.name);
    if let Some(d) = &p.default {
        push(s, " = ");
        ex(s, d, 0, ind + 1);
    }
    if let Some(hs) = &p.hooks {
        hook_list(s, hs, ind);
    }
}

fn stmts(s: &mut Vec<u8>, list: &[Stmt], ind: usize) {
    for st in list {
        // a bare `;` builds no AST node
        if matches!(st.kind, StmtKind::Nop) {
            continue;
        }
        stmt(s, st, ind);
    }
}

fn stmt(s: &mut Vec<u8>, st: &Stmt, ind: usize) {
    if let StmtKind::Block(b) = &st.kind {
        stmts(s, b, ind);
        return;
    }
    indent(s, ind);
    let semi = match &st.kind {
        StmtKind::Expr(e) => {
            ex(s, e, 0, ind);
            true
        }
        StmtKind::Echo(es) => {
            push(s, "echo ");
            for (i, e) in es.iter().enumerate() {
                if i > 0 {
                    push(s, ", ");
                }
                ex(s, e, 0, ind);
            }
            true
        }
        StmtKind::Return(e) => {
            push(s, "return");
            if let Some(e) = e {
                s.push(b' ');
                ex(s, e, 0, ind);
            }
            true
        }
        StmtKind::If {
            branches,
            else_body,
        } => {
            for (i, b) in branches.iter().enumerate() {
                if i == 0 {
                    push(s, "if (");
                } else {
                    indent(s, ind);
                    push(s, "} elseif (");
                }
                ex(s, &b.cond, 0, ind);
                push(s, ") {\n");
                stmts(s, &b.body, ind + 1);
            }
            if let Some(e) = else_body {
                indent(s, ind);
                push(s, "} else {\n");
                stmts(s, e, ind + 1);
            }
            indent(s, ind);
            s.push(b'}');
            false
        }
        StmtKind::While(c, b) => {
            push(s, "while (");
            ex(s, c, 0, ind);
            push(s, ") {\n");
            stmts(s, b, ind + 1);
            indent(s, ind);
            s.push(b'}');
            false
        }
        StmtKind::Foreach {
            subject,
            key,
            key_by_ref,
            value,
            by_ref,
            body,
        } => {
            push(s, "foreach (");
            ex(s, subject, 0, ind);
            push(s, " as ");
            if let Some(k) = key {
                if *key_by_ref {
                    s.push(b'&');
                }
                ex(s, k, 0, ind);
                push(s, " => ");
            }
            if *by_ref {
                s.push(b'&');
            }
            ex(s, value, 0, ind);
            push(s, ") {\n");
            stmts(s, body, ind + 1);
            indent(s, ind);
            s.push(b'}');
            false
        }
        StmtKind::Global(vs) => {
            push(s, "global ");
            for (i, v) in vs.iter().enumerate() {
                if i > 0 {
                    push(s, ", ");
                }
                ex(s, v, 0, ind);
            }
            true
        }
        StmtKind::Unset(vs) => {
            push(s, "unset(");
            for (i, v) in vs.iter().enumerate() {
                if i > 0 {
                    push(s, ", ");
                }
                ex(s, v, 0, ind);
            }
            s.push(b')');
            true
        }
        StmtKind::Break(e) | StmtKind::Continue(e) => {
            push(
                s,
                if matches!(st.kind, StmtKind::Break(_)) {
                    "break"
                } else {
                    "continue"
                },
            );
            if let Some(e) = e {
                s.push(b' ');
                ex(s, e, 0, ind);
            }
            true
        }
        _ => {
            push(s, "...");
            true
        }
    };
    if semi {
        s.push(b';');
    }
    s.push(b'\n');
}

fn ex(s: &mut Vec<u8>, e: &Expr, prio: i32, ind: usize) {
    match &e.kind {
        ExprKind::Int(i) => push(s, &i.to_string()),
        ExprKind::Float(f) => push(s, &double_str(*f)),
        ExprKind::Str(b) => export_quoted_str(s, b),
        ExprKind::Encaps(parts) => {
            s.push(b'"');
            encaps(s, b'"', parts, ind);
            s.push(b'"');
        }
        ExprKind::ShellExec(parts) => {
            s.push(b'`');
            encaps(s, b'`', parts, ind);
            s.push(b'`');
        }
        ExprKind::Array(syntax, its) => {
            if *syntax == ArraySyntax::List {
                push(s, "list(");
                items(s, its, ind);
                s.push(b')');
            } else {
                s.push(b'[');
                items(s, its, ind);
                s.push(b']');
            }
        }
        ExprKind::Const(n) | ExprKind::Name(n) => ns_name(s, n),
        ExprKind::Magic(m) => push(
            s,
            match m {
                MagicConst::Line => "__LINE__",
                MagicConst::File => "__FILE__",
                MagicConst::Dir => "__DIR__",
                MagicConst::Trait => "__TRAIT__",
                MagicConst::Method => "__METHOD__",
                MagicConst::Function => "__FUNCTION__",
                MagicConst::Property => "__PROPERTY__",
                MagicConst::Namespace => "__NAMESPACE__",
                MagicConst::Class => "__CLASS__",
            },
        ),
        ExprKind::Var(n) => {
            s.push(b'$');
            if valid_var_name(n) {
                s.extend_from_slice(n);
            } else {
                s.push(b'{');
                export_quoted_str(s, n);
                s.push(b'}');
            }
        }
        ExprKind::VarVar(inner) => {
            s.push(b'$');
            if let ExprKind::Var(_) = inner.kind {
                ex(s, inner, 0, ind);
            } else {
                s.push(b'{');
                ex(s, inner, 0, ind);
                s.push(b'}');
            }
        }
        ExprKind::Dim(a, b) => {
            ex(s, a, 260, ind);
            s.push(b'[');
            if let Some(b) = b {
                ex(s, b, 0, ind);
            }
            s.push(b']');
        }
        ExprKind::Prop(a, m) | ExprKind::NullsafeProp(a, m) => {
            ex(s, a, 0, ind);
            push(
                s,
                if matches!(e.kind, ExprKind::NullsafeProp(..)) {
                    "?->"
                } else {
                    "->"
                },
            );
            member(s, m, ind);
        }
        ExprKind::StaticProp(c, n) => {
            class_ref(s, c, ind);
            push(s, "::$");
            match &n.kind {
                ExprKind::Var(v) => s.extend_from_slice(v),
                _ => {
                    s.push(b'{');
                    ex(s, n, 0, ind);
                    s.push(b'}');
                }
            }
        }
        ExprKind::ClassConst(c, n) => {
            class_ref(s, c, ind);
            push(s, "::");
            match n {
                MemberName::Ident(i) => s.extend_from_slice(i),
                MemberName::Expr(x) => {
                    s.push(b'{');
                    ex(s, x, 0, ind);
                    s.push(b'}');
                }
            }
        }
        ExprKind::Call(c, a) => {
            match &c.kind {
                ExprKind::Name(n) => ns_name(s, n),
                ExprKind::Closure(_) | ExprKind::ArrowFn(_) => {
                    s.push(b'(');
                    ex(s, c, 0, ind);
                    s.push(b')');
                }
                _ => ex(s, c, 0, ind),
            }
            s.push(b'(');
            match a {
                Some(a) => args(s, a, ind),
                None => push(s, "..."),
            }
            s.push(b')');
        }
        ExprKind::MethodCall(o, m, a) | ExprKind::NullsafeMethodCall(o, m, a) => {
            ex(s, o, 0, ind);
            push(
                s,
                if matches!(e.kind, ExprKind::NullsafeMethodCall(..)) {
                    "?->"
                } else {
                    "->"
                },
            );
            member(s, m, ind);
            s.push(b'(');
            match a {
                Some(a) => args(s, a, ind),
                None => push(s, "..."),
            }
            s.push(b')');
        }
        ExprKind::StaticCall(c, m, a) => {
            class_ref(s, c, ind);
            push(s, "::");
            member(s, m, ind);
            s.push(b'(');
            match a {
                Some(a) => args(s, a, ind),
                None => push(s, "..."),
            }
            s.push(b')');
        }
        ExprKind::New(c, a) => {
            push(s, "new ");
            class_ref(s, c, ind);
            s.push(b'(');
            args(s, a, ind);
            s.push(b')');
        }
        ExprKind::NewAnon(decl, a) => {
            push(s, "new class");
            if !a.is_empty() {
                s.push(b'(');
                args(s, a, ind);
                s.push(b')');
            }
            class_no_header(s, decl, ind);
        }
        ExprKind::Assign(a, b) => binary(s, a, b, " = ", 90, 91, 90, prio, ind),
        ExprKind::AssignRef(a, b) => binary(s, a, b, " =& ", 90, 91, 90, prio, ind),
        ExprKind::AssignOp(op, a, b) => binary(s, a, b, assign_op_str(*op), 90, 91, 90, prio, ind),
        ExprKind::AssignCoalesce(a, b) => binary(s, a, b, " ??= ", 90, 91, 90, prio, ind),
        ExprKind::Binary(op, a, b) => {
            let (o, p, pl, pr) = binop_info(*op);
            binary(s, a, b, o, p, pl, pr, prio, ind)
        }
        ExprKind::Unary(op, a) => match op {
            UnaryOp::Plus => prefix(s, a, "+", 240, 241, prio, ind),
            UnaryOp::Minus => prefix(s, a, "-", 240, 241, prio, ind),
            UnaryOp::BoolNot => prefix(s, a, "!", 240, 241, prio, ind),
            UnaryOp::BitNot => prefix(s, a, "~", 240, 241, prio, ind),
        },
        ExprKind::And(a, b) => binary(s, a, b, " && ", 130, 130, 131, prio, ind),
        ExprKind::Or(a, b) => binary(s, a, b, " || ", 120, 120, 121, prio, ind),
        ExprKind::Coalesce(a, b) => binary(s, a, b, " ?? ", 110, 111, 110, prio, ind),
        ExprKind::Pipe(a, b) => binary(s, a, b, " |> ", 183, 183, 184, prio, ind),
        ExprKind::Conditional(c, t, f) => {
            if prio > 100 {
                s.push(b'(');
            }
            ex(s, c, 100, ind);
            match t {
                Some(t) => {
                    push(s, " ? ");
                    ex(s, t, 101, ind);
                    push(s, " : ");
                }
                None => push(s, " ?: "),
            }
            ex(s, f, 101, ind);
            if prio > 100 {
                s.push(b')');
            }
        }
        ExprKind::PreInc(a) => prefix(s, a, "++", 240, 241, prio, ind),
        ExprKind::PreDec(a) => prefix(s, a, "--", 240, 241, prio, ind),
        ExprKind::PostInc(a) => postfix(s, a, "++", 240, 241, prio, ind),
        ExprKind::PostDec(a) => postfix(s, a, "--", 240, 241, prio, ind),
        ExprKind::Cast(k, a) => {
            let op = match k {
                CastKind::Null => "(unset)",
                CastKind::Bool => "(bool)",
                CastKind::Int => "(int)",
                CastKind::Float => "(float)",
                CastKind::String => "(string)",
                CastKind::Array => "(array)",
                CastKind::Object => "(object)",
            };
            prefix(s, a, op, 240, 241, prio, ind)
        }
        ExprKind::VoidCast(a) => prefix(s, a, "(void)", 240, 241, prio, ind),
        ExprKind::Silence(a) => prefix(s, a, "@", 240, 241, prio, ind),
        ExprKind::Instanceof(a, c) => {
            ex(s, a, 0, ind);
            push(s, " instanceof ");
            class_ref(s, c, ind);
        }
        ExprKind::Clone(a) => prefix(s, a, "clone ", 270, 271, prio, ind),
        ExprKind::CloneWith(a) => {
            push(s, "clone(");
            args(s, a, ind);
            s.push(b')');
        }
        ExprKind::Print(a) => prefix(s, a, "print ", 60, 61, prio, ind),
        ExprKind::Exit(a) => {
            push(s, "\\exit(");
            if let Some(a) = a {
                ex(s, a, 0, ind);
            }
            s.push(b')');
        }
        ExprKind::Throw(a) => {
            push(s, "throw ");
            ex(s, a, 0, ind);
        }
        ExprKind::Isset(vs) => {
            push(s, "isset(");
            for (i, v) in vs.iter().enumerate() {
                if i > 0 {
                    push(s, ", ");
                }
                ex(s, v, 0, ind);
            }
            s.push(b')');
        }
        ExprKind::Empty(a) => {
            push(s, "empty(");
            ex(s, a, 0, ind);
            s.push(b')');
        }
        ExprKind::Include(k, a) => {
            push(
                s,
                match k {
                    IncludeKind::Include => "include",
                    IncludeKind::IncludeOnce => "include_once",
                    IncludeKind::Require => "require",
                    IncludeKind::RequireOnce => "require_once",
                    IncludeKind::Eval => "eval",
                },
            );
            s.push(b'(');
            ex(s, a, 0, ind);
            s.push(b')');
        }
        ExprKind::Yield(v, k) => {
            if prio > 70 {
                s.push(b'(');
            }
            push(s, "yield ");
            if let Some(v) = v {
                if let Some(k) = k {
                    ex(s, k, 70, ind);
                    push(s, " => ");
                }
                ex(s, v, 70, ind);
            }
            if prio > 70 {
                s.push(b')');
            }
        }
        ExprKind::YieldFrom(a) => prefix(s, a, "yield from ", 85, 86, prio, ind),
        ExprKind::Match(subj, arms) => {
            push(s, "match (");
            ex(s, subj, 0, ind);
            push(s, ") {\n");
            for arm in arms {
                indent(s, ind + 1);
                match &arm.conds {
                    Some(cs) => {
                        for (i, c) in cs.iter().enumerate() {
                            if i > 0 {
                                push(s, ", ");
                            }
                            ex(s, c, 0, ind + 1);
                        }
                        push(s, " => ");
                    }
                    None => push(s, "default => "),
                }
                ex(s, &arm.body, 0, 0);
                push(s, ",\n");
            }
            indent(s, ind);
            s.push(b'}');
        }
        ExprKind::Closure(c) => {
            if c.is_static {
                push(s, "static ");
            }
            push(s, "function ");
            if c.by_ref {
                s.push(b'&');
            }
            s.push(b'(');
            params(s, &c.params, ind);
            s.push(b')');
            if !c.uses.is_empty() {
                push(s, " use(");
                for (i, u) in c.uses.iter().enumerate() {
                    if i > 0 {
                        push(s, ", ");
                    }
                    if u.by_ref {
                        s.push(b'&');
                    }
                    s.push(b'$');
                    s.extend_from_slice(&u.name);
                }
                s.push(b')');
            }
            if let Some(t) = &c.return_type {
                push(s, ": ");
                export_type(s, t);
            }
            push(s, " {\n");
            stmts(s, &c.body, ind + 1);
            indent(s, ind);
            s.push(b'}');
        }
        ExprKind::ArrowFn(a) => {
            if a.is_static {
                push(s, "static ");
            }
            push(s, "fn");
            if a.by_ref {
                s.push(b'&');
            }
            s.push(b'(');
            params(s, &a.params, ind);
            s.push(b')');
            if let Some(t) = &a.return_type {
                push(s, ": ");
                export_type(s, t);
            }
            push(s, " => ");
            ex(s, &a.body, 0, ind);
        }
        ExprKind::Parenthesized(a) => ex(s, a, prio, ind),
    }
}

fn encaps(s: &mut Vec<u8>, quote: u8, parts: &[EncapsPart], ind: usize) {
    for (i, p) in parts.iter().enumerate() {
        match p {
            EncapsPart::Lit(l) => export_qstr(s, quote, l),
            EncapsPart::Expr(e) | EncapsPart::DollarCurly(e, _) => {
                let next_needs_braces = match parts.get(i + 1) {
                    Some(EncapsPart::Lit(l)) => l.first().is_some_and(|&c| {
                        c == b'[' || c == b'_' || c >= 127 || c.is_ascii_alphanumeric()
                    }),
                    _ => false,
                };
                if matches!(e.kind, ExprKind::Var(_)) && !next_needs_braces {
                    ex(s, e, 0, ind);
                } else {
                    s.push(b'{');
                    ex(s, e, 0, ind);
                    s.push(b'}');
                }
            }
        }
    }
}
