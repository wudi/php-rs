//! AST → source text (`zend_ast_export`), used for `assert()` messages and
//! reflection default values.

use php_ast::{
    Arg, ArrayItem, Attribute, BinOp, CastKind, ClassDecl, ClassKind, ConstItem, EncapsPart, Expr,
    ExprKind, FuncDecl, HookBody, IfBranch, IncludeKind, MagicConst, Member, MemberName, Method,
    Modifiers, Name, NameKind, Param, PropertyHook, Stmt, StmtKind, TraitAdaptation, Type, UnaryOp,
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
            // a variable (including `$$` / `${expr}`) already prints its `$`
            if let ExprKind::Var(_) | ExprKind::VarVar(_) = e.kind {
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

/// `zend_ast_export_attributes`: `newlines` prints one attribute per line
/// (class and member declarations), otherwise they share a line.
fn attrs(s: &mut Vec<u8>, list: &[Attribute], ind: usize, newlines: bool) {
    for a in list {
        push(s, "#[");
        ns_name(s, &a.name);
        if !a.args.is_empty() {
            s.push(b'(');
            args(s, &a.args, ind);
            s.push(b')');
        }
        s.push(b']');
        if newlines {
            s.push(b'\n');
            indent(s, ind);
        } else {
            s.push(b' ');
        }
    }
}

/// `ZEND_MODIFIER_TARGET_METHOD` order: visibility, static, abstract, final.
fn method_modifiers(s: &mut Vec<u8>, m: &Modifiers) {
    // a member with no visibility modifier carries ZEND_ACC_PUBLIC
    if m.public || !m.protected && !m.private {
        push(s, "public ");
    } else if m.protected {
        push(s, "protected ");
    } else if m.private {
        push(s, "private ");
    }
    if m.is_static {
        push(s, "static ");
    }
    if m.is_abstract {
        push(s, "abstract ");
    }
    if m.is_final {
        push(s, "final ");
    }
}

/// `zend_ast_export_visibility` for properties and class constants.
fn visibility(s: &mut Vec<u8>, m: &Modifiers, setters: bool) {
    if m.public || !m.protected && !m.private {
        push(s, "public ");
    } else if m.protected {
        push(s, "protected ");
    } else if m.private {
        push(s, "private ");
    }
    if setters {
        if m.private_set {
            push(s, "private(set) ");
        } else if m.protected_set {
            push(s, "protected(set) ");
        } else if m.public_set {
            push(s, "public(set) ");
        }
    }
}

/// `zend_ast_export_hook_list`: a hook prints a visibility only when it is
/// not plain public (`zend_ast_export_visibility` for `ZEND_AST_PROPERTY_HOOK`
/// has no default), then `final`, then the name.
fn hook_list(s: &mut Vec<u8>, hooks: &[PropertyHook], ind: usize) {
    push(s, " {\n");
    indent(s, ind + 1);
    for (i, h) in hooks.iter().enumerate() {
        if h.modifiers.protected {
            push(s, "protected ");
        } else if h.modifiers.private {
            push(s, "private ");
        }
        if h.modifiers.is_final {
            push(s, "final ");
        }
        if h.by_ref {
            s.push(b'&');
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

#[allow(
    clippy::too_many_arguments,
    reason = "Template export needs both operands, destinations and control-flow context"
)]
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
        if !p.attrs.is_empty() {
            attrs(s, &p.attrs, ind, false);
        }
        // promotion modifiers, then the hook list after a promoted default
        if p.modifiers.public || p.modifiers.protected || p.modifiers.private {
            visibility(s, &p.modifiers, true);
        }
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
        if let Some(hooks) = &p.hooks {
            hook_list(s, hooks, ind);
        }
    }
}

fn comma_exprs(s: &mut Vec<u8>, es: &[Expr], ind: usize) {
    for (i, e) in es.iter().enumerate() {
        if i > 0 {
            push(s, ", ");
        }
        ex(s, e, 0, ind);
    }
}

/// `else if` is an else whose body is another if: `} else if (`, not a
/// nested braced if and not `elseif`.
fn write_if(s: &mut Vec<u8>, branches: &[IfBranch], else_body: Option<&Vec<Stmt>>, ind: usize) {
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
        if e.len() == 1
            && let StmtKind::If {
                branches,
                else_body,
            } = &e[0].kind
        {
            push(s, "} else ");
            write_if(s, branches, else_body.as_ref(), ind);
            return;
        }
        push(s, "} else {\n");
        stmts(s, e, ind + 1);
    }
    indent(s, ind);
    s.push(b'}');
}

fn stmts(s: &mut Vec<u8>, list: &[Stmt], ind: usize) {
    for st in list {
        stmt(s, st, ind);
    }
}

fn stmt(s: &mut Vec<u8>, st: &Stmt, ind: usize) {
    if let StmtKind::Block(b) = &st.kind {
        stmts(s, b, ind);
        return;
    }
    // an empty statement is not part of the exported AST
    if let StmtKind::Nop = &st.kind {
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
            write_if(s, branches, else_body.as_ref(), ind);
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
            // each name is its own `global` statement in the AST
            for (i, v) in vs.iter().enumerate() {
                if i > 0 {
                    s.push(b'\n');
                    indent(s, ind);
                }
                push(s, "global ");
                ex(s, v, 0, ind);
                if i + 1 < vs.len() {
                    s.push(b';');
                }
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
        StmtKind::Function(f) => {
            func_decl(s, f, ind);
            false
        }
        StmtKind::Class(c) => {
            // the exporter ends a class node with a newline of its own, so the
            // statement wrapper's newline leaves a blank line (as Zend does)
            class_decl(s, c, ind, false);
            s.push(b'\n');
            false
        }
        StmtKind::Static(vars) => {
            // `static $a, $b = 1;` is a statement list of one static each
            for (i, v) in vars.iter().enumerate() {
                if i > 0 {
                    s.push(b'\n');
                    indent(s, ind);
                }
                push(s, "static $");
                s.extend_from_slice(&v.name);
                if let Some(init) = &v.init {
                    push(s, " = ");
                    ex(s, init, 0, ind);
                }
                if i + 1 < vars.len() {
                    s.push(b';');
                }
            }
            true
        }
        StmtKind::For {
            init,
            cond,
            step,
            body,
        } => {
            push(s, "for (");
            comma_exprs(s, init, ind);
            s.push(b';');
            if !cond.is_empty() {
                s.push(b' ');
                comma_exprs(s, cond, ind);
            }
            s.push(b';');
            if !step.is_empty() {
                s.push(b' ');
                comma_exprs(s, step, ind);
            }
            push(s, ") {\n");
            stmts(s, body, ind + 1);
            indent(s, ind);
            s.push(b'}');
            false
        }
        StmtKind::DoWhile(body, cond) => {
            push(s, "do {\n");
            stmts(s, body, ind + 1);
            indent(s, ind);
            push(s, "} while (");
            ex(s, cond, 0, ind);
            s.push(b')');
            true
        }
        StmtKind::Switch(subject, cases) => {
            push(s, "switch (");
            ex(s, subject, 0, ind);
            push(s, ") {\n");
            for c in cases {
                indent(s, ind + 1);
                if let Some(cond) = &c.cond {
                    push(s, "case ");
                    ex(s, cond, 0, ind);
                    push(s, ":\n");
                } else {
                    push(s, "default:\n");
                }
                stmts(s, &c.body, ind + 2);
            }
            indent(s, ind);
            s.push(b'}');
            false
        }
        StmtKind::Try {
            body,
            catches,
            finally,
        } => {
            push(s, "try {\n");
            stmts(s, body, ind + 1);
            for c in catches {
                indent(s, ind);
                push(s, "} catch (");
                for (i, t) in c.types.iter().enumerate() {
                    if i > 0 {
                        s.push(b'|');
                    }
                    ns_name(s, t);
                }
                if let Some(v) = &c.var {
                    push(s, " $");
                    s.extend_from_slice(v);
                }
                push(s, ") {\n");
                stmts(s, &c.body, ind + 1);
            }
            if let Some(f) = finally {
                indent(s, ind);
                push(s, "} finally {\n");
                stmts(s, f, ind + 1);
            }
            indent(s, ind);
            s.push(b'}');
            false
        }
        StmtKind::Declare(items, body) => {
            push(s, "declare(");
            for (i, c) in items.iter().enumerate() {
                if i > 0 {
                    push(s, ", ");
                }
                s.extend_from_slice(&c.name);
                push(s, " = ");
                ex(s, &c.value, 0, ind);
            }
            s.push(b')');
            if let Some(b) = body {
                push(s, " {\n");
                stmts(s, b, ind + 1);
                indent(s, ind);
                s.push(b'}');
                false
            } else {
                true
            }
        }
        StmtKind::Label(name) => {
            s.extend_from_slice(name);
            s.push(b':');
            false
        }
        StmtKind::Goto(name) => {
            push(s, "goto ");
            s.extend_from_slice(name);
            true
        }
        StmtKind::Const(items_) => {
            const_list(s, items_, ind);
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

/// `ZEND_AST_FUNC_DECL`: attributes on their own lines, then the signature and
/// a body ending in a newline of its own.
fn func_decl(s: &mut Vec<u8>, f: &FuncDecl, ind: usize) {
    attrs(s, &f.attrs, ind, true);
    push(s, "function ");
    if f.by_ref {
        s.push(b'&');
    }
    s.extend_from_slice(&f.name);
    s.push(b'(');
    params(s, &f.params, ind);
    s.push(b')');
    if let Some(t) = &f.return_type {
        push(s, ": ");
        export_type(s, t);
    }
    push(s, " {\n");
    stmts(s, &f.body, ind + 1);
    indent(s, ind);
    s.push(b'}');
    s.push(b'\n');
}

/// `ZEND_AST_METHOD`: like a function, with the modifiers before `function`.
fn method_decl(s: &mut Vec<u8>, m: &Method, ind: usize) {
    attrs(s, &m.attrs, ind, true);
    method_modifiers(s, &m.modifiers);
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
            s.push(b'\n');
        }
        None => push(s, ";\n"),
    }
}

/// `ZEND_AST_CONST_DECL`.
fn const_list(s: &mut Vec<u8>, items_: &[ConstItem], ind: usize) {
    if let Some(first) = items_.first() {
        attrs(s, &first.attrs, ind, true);
    }
    push(s, "const ");
    for (i, c) in items_.iter().enumerate() {
        if i > 0 {
            push(s, ", ");
        }
        s.extend_from_slice(&c.name);
        push(s, " = ");
        ex(s, &c.value, 0, ind);
    }
}

/// `zend_ast_export_class_no_header`.
fn class_decl(s: &mut Vec<u8>, c: &ClassDecl, ind: usize, anon: bool) {
    if !anon {
        attrs(s, &c.attrs, ind, true);
        match c.kind {
            ClassKind::Interface => push(s, "interface "),
            ClassKind::Trait => push(s, "trait "),
            ClassKind::Enum => push(s, "enum "),
            ClassKind::Class => {
                if c.is_abstract {
                    push(s, "abstract ");
                }
                if c.is_final {
                    push(s, "final ");
                }
                if c.readonly {
                    push(s, "readonly ");
                }
                push(s, "class ");
            }
        }
        if let Some(n) = &c.name {
            s.extend_from_slice(n);
        }
    }
    if c.kind == ClassKind::Enum
        && let Some(t) = &c.backing_type
    {
        push(s, ": ");
        export_type(s, t);
    }
    // `zend_ast_export_class_no_header`: an interface's parent list is
    // child[1] and prints after "extends", the same word child[0] uses. A
    // class or enum prints child[1] after "implements".
    if c.kind == ClassKind::Interface {
        if !c.extends.is_empty() {
            push(s, " extends ");
            for (i, n) in c.extends.iter().enumerate() {
                if i > 0 {
                    push(s, ", ");
                }
                ns_name(s, n);
            }
        }
    } else {
        if let Some(e) = c.extends.first() {
            push(s, " extends ");
            ns_name(s, e);
        }
        if !c.implements.is_empty() {
            push(s, " implements ");
            for (i, n) in c.implements.iter().enumerate() {
                if i > 0 {
                    push(s, ", ");
                }
                ns_name(s, n);
            }
        }
    }
    push(s, " {\n");
    for m in &c.members {
        class_member(s, m, ind + 1);
    }
    indent(s, ind);
    s.push(b'}');
}

/// `zend_ast_export_stmt` around each member: indent, the member, then `;`
/// where the member is not a declaration, and a newline.
fn class_member(s: &mut Vec<u8>, m: &Member, ind: usize) {
    indent(s, ind);
    let semi = match m {
        Member::Method(md) => {
            method_decl(s, md, ind);
            false
        }
        Member::Properties {
            attrs: a,
            modifiers,
            ty,
            props,
        } => {
            attrs(s, a, ind, true);
            visibility(s, modifiers, true);
            if modifiers.is_static {
                push(s, "static ");
            }
            if modifiers.is_abstract {
                push(s, "abstract ");
            }
            if modifiers.is_final {
                push(s, "final ");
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
                s.push(b'$');
                s.extend_from_slice(&p.name);
                if let Some(d) = &p.default {
                    push(s, " = ");
                    ex(s, d, 0, ind);
                }
            }
            // a hooked property is one declaration per property, with its
            // hook list in place of the `;`
            if let Some(p) = props.first()
                && let Some(hooks) = &p.hooks
            {
                hook_list(s, hooks, ind);
                false
            } else {
                true
            }
        }
        Member::Consts {
            attrs: a,
            modifiers,
            ty,
            consts,
        } => {
            attrs(s, a, ind, true);
            visibility(s, modifiers, false);
            if modifiers.is_final {
                push(s, "final ");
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
            true
        }
        Member::UseTrait {
            traits,
            adaptations,
            ..
        } => {
            push(s, "use ");
            for (i, t) in traits.iter().enumerate() {
                if i > 0 {
                    push(s, ", ");
                }
                ns_name(s, t);
            }
            if adaptations.is_empty() {
                true
            } else {
                push(s, " {\n");
                for a in adaptations {
                    indent(s, ind + 1);
                    match a {
                        TraitAdaptation::Precedence {
                            trait_name,
                            method,
                            instead_of,
                            ..
                        } => {
                            ns_name(s, trait_name);
                            push(s, "::");
                            s.extend_from_slice(method);
                            push(s, " insteadof ");
                            for (i, n) in instead_of.iter().enumerate() {
                                if i > 0 {
                                    push(s, ", ");
                                }
                                ns_name(s, n);
                            }
                        }
                        TraitAdaptation::Alias {
                            trait_name,
                            method,
                            modifiers,
                            alias,
                            ..
                        } => {
                            if let Some(t) = trait_name {
                                ns_name(s, t);
                                push(s, "::");
                            }
                            s.extend_from_slice(method);
                            if modifiers.public {
                                push(s, " as public");
                            } else if modifiers.protected {
                                push(s, " as protected");
                            } else if modifiers.private {
                                push(s, " as private");
                            } else if alias.is_some() {
                                push(s, " as");
                            }
                            if let Some(n) = alias {
                                s.push(b' ');
                                s.extend_from_slice(n);
                            }
                        }
                    }
                    push(s, ";\n");
                }
                indent(s, ind);
                s.push(b'}');
                false
            }
        }
        Member::EnumCase {
            attrs: a,
            name,
            value,
            ..
        } => {
            attrs(s, a, ind, true);
            push(s, "case ");
            s.extend_from_slice(name);
            if let Some(v) = value {
                push(s, " = ");
                ex(s, v, 0, ind);
            }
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
        ExprKind::Array(_, its) => {
            // `list()` and `[]` are the same array node; both print as `[]`
            s.push(b'[');
            items(s, its, ind);
            s.push(b']');
        }
        ExprKind::Const(n) => {
            // Zend's declaration printer reads the folded RECV_INIT zval, so
            // the case-insensitive constants print canonically lowercase
            let t = &n.text;
            let strip = t.strip_prefix(b"\\").unwrap_or(t);
            if strip.eq_ignore_ascii_case(b"null")
                || strip.eq_ignore_ascii_case(b"true")
                || strip.eq_ignore_ascii_case(b"false")
            {
                s.extend_from_slice(&strip.to_ascii_lowercase());
            } else {
                ns_name(s, n);
            }
        }
        ExprKind::Name(n) => ns_name(s, n),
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
                // `::$` already supplies the dollar of a plain name
                ExprKind::Var(v) => s.extend_from_slice(v),
                // `${expr}` is a variable-variable; print the inner expression
                ExprKind::VarVar(inner) => {
                    s.push(b'{');
                    ex(s, inner, 0, ind);
                    s.push(b'}');
                }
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
            // `zend_ast_export_class_const_name`: a string that is a valid
            // variable name (and not "class") prints bare, so `C::{'foo'}`
            // comes back as `C::foo`. Anything else stays in braces.
            match n {
                MemberName::Ident(i) => s.extend_from_slice(i),
                MemberName::Expr(x) => match &x.kind {
                    ExprKind::Str(b) if valid_var_name(b) && !b.eq_ignore_ascii_case(b"class") => {
                        s.extend_from_slice(b);
                    }
                    _ => {
                        s.push(b'{');
                        ex(s, x, 0, ind);
                        s.push(b'}');
                    }
                },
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
            args(s, a.as_deref().unwrap_or_default(), ind);
            s.push(b')');
        }
        ExprKind::NewAnon(c, a) => {
            push(s, "new ");
            attrs(s, &c.attrs, ind, false);
            if c.readonly {
                push(s, "readonly ");
            }
            push(s, "class");
            if let Some(a) = a.as_deref()
                && !a.is_empty()
            {
                s.push(b'(');
                args(s, a, ind);
                s.push(b')');
            }
            class_decl(s, c, ind, true);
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
                CastKind::NonCanonical(c) => match c {
                    php_ast::CanonCast::Int => "(integer)",
                    php_ast::CanonCast::Float => "(double)",
                    php_ast::CanonCast::String => "(binary)",
                    php_ast::CanonCast::Bool => "(boolean)",
                },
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
        // `zend_ast_export` prints every clone as the `\clone()` function.
        ExprKind::Clone(a) => {
            push(s, "\\clone(");
            ex(s, a, 0, ind);
            s.push(b')');
        }
        ExprKind::CloneWith(a) => {
            push(s, "\\clone(");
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
            attrs(s, &c.attrs, ind, false);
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
            attrs(s, &a.attrs, ind, false);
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
        ExprKind::Parenthesized(a) => {
            // `'(' expr ')'` keeps the inner node. An arrow function records
            // that it was parenthesized (`ZEND_PARENTHESIZED_ARROW_FUNC`) and
            // the export reprints those parentheses; every other expression
            // drops them.
            if matches!(a.kind, ExprKind::ArrowFn(_)) {
                s.push(b'(');
                ex(s, a, 0, ind);
                s.push(b')');
            } else {
                ex(s, a, prio, ind);
            }
        }
    }
}

fn encaps(s: &mut Vec<u8>, quote: u8, parts: &[EncapsPart], ind: usize) {
    for (i, p) in parts.iter().enumerate() {
        match p {
            EncapsPart::Lit(l) => export_qstr(s, quote, l),
            EncapsPart::DollarCurly(e, _) => {
                // `${'---'}` is a variable whose name is a constant string.
                // The exporter prints the bytes bare: `${---}`.
                if let ExprKind::VarVar(inner) = &e.kind
                    && let ExprKind::Str(b) = &inner.kind
                {
                    s.push(b'$');
                    s.push(b'{');
                    s.extend_from_slice(b);
                    s.push(b'}');
                } else {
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
            EncapsPart::Expr(e) => {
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
