//! AST walking helpers: generator detection and arrow-fn implicit binds.

use php_ast::{
    ArrayItem, EncapsPart, Expr, ExprKind, HookBody, Member, MemberName, Stmt, StmtKind,
};

/// Visit `e` and its sub-expressions in source order. `f` returns false to
/// skip an expression's children. Closure/arrow/class bodies are not entered
/// (callers handle them via `f`).
pub fn visit_expr<'a>(e: &'a Expr, f: &mut dyn FnMut(&'a Expr) -> bool) {
    if !f(e) {
        return;
    }
    let mut v = |x: &'a Expr| visit_expr(x, f);
    match &e.kind {
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Str(_)
        | ExprKind::Const(_)
        | ExprKind::Magic(_)
        | ExprKind::Var(_)
        | ExprKind::Name(_) => {}
        ExprKind::Encaps(parts) | ExprKind::ShellExec(parts) => {
            for p in parts {
                if let EncapsPart::Expr(x) | EncapsPart::DollarCurly(x, _) = p {
                    v(x);
                }
            }
        }
        ExprKind::Array(_, items) => visit_items(items, &mut v),
        ExprKind::VarVar(a)
        | ExprKind::Unary(_, a)
        | ExprKind::PreInc(a)
        | ExprKind::PreDec(a)
        | ExprKind::PostInc(a)
        | ExprKind::PostDec(a)
        | ExprKind::Cast(_, a)
        | ExprKind::VoidCast(a)
        | ExprKind::Silence(a)
        | ExprKind::Clone(a)
        | ExprKind::Print(a)
        | ExprKind::Throw(a)
        | ExprKind::Empty(a)
        | ExprKind::Include(_, a)
        | ExprKind::YieldFrom(a)
        | ExprKind::Parenthesized(a) => v(a),
        ExprKind::Dim(a, b) => {
            v(a);
            if let Some(b) = b {
                v(b);
            }
        }
        ExprKind::Prop(a, m) | ExprKind::NullsafeProp(a, m) | ExprKind::ClassConst(a, m) => {
            v(a);
            if let MemberName::Expr(x) = m {
                v(x);
            }
        }
        ExprKind::StaticProp(a, b) => {
            v(a);
            v(b);
        }
        ExprKind::Call(c, args) => {
            v(c);
            if let Some(args) = args {
                for a in args {
                    v(&a.value);
                }
            }
        }
        ExprKind::MethodCall(o, m, args)
        | ExprKind::NullsafeMethodCall(o, m, args)
        | ExprKind::StaticCall(o, m, args) => {
            v(o);
            if let MemberName::Expr(x) = m {
                v(x);
            }
            if let Some(args) = args {
                for a in args {
                    v(&a.value);
                }
            }
        }
        ExprKind::New(c, args) => {
            v(c);
            for a in args.iter().flatten() {
                v(&a.value);
            }
        }
        ExprKind::NewAnon(_, args) => {
            for a in args.iter().flatten() {
                v(&a.value);
            }
        }
        ExprKind::CloneWith(args) => {
            for a in args {
                v(&a.value);
            }
        }
        ExprKind::Assign(a, b)
        | ExprKind::AssignRef(a, b)
        | ExprKind::AssignOp(_, a, b)
        | ExprKind::AssignCoalesce(a, b)
        | ExprKind::Binary(_, a, b)
        | ExprKind::And(a, b)
        | ExprKind::Or(a, b)
        | ExprKind::Coalesce(a, b)
        | ExprKind::Pipe(a, b)
        | ExprKind::Instanceof(a, b) => {
            v(a);
            v(b);
        }
        ExprKind::Conditional(a, b, c) => {
            v(a);
            if let Some(b) = b {
                v(b);
            }
            v(c);
        }
        ExprKind::Exit(a) => {
            if let Some(a) = a {
                v(a);
            }
        }
        ExprKind::Isset(xs) => {
            for x in xs {
                v(x);
            }
        }
        ExprKind::Yield(a, b) => {
            if let Some(b) = b {
                v(b);
            }
            if let Some(a) = a {
                v(a);
            }
        }
        ExprKind::Match(s, arms) => {
            v(s);
            for arm in arms {
                if let Some(c) = &arm.conds {
                    for x in c {
                        v(x);
                    }
                }
                v(&arm.body);
            }
        }
        ExprKind::Closure(_) | ExprKind::ArrowFn(_) => {}
    }
}

fn visit_items<'a>(items: &'a [Option<ArrayItem>], v: &mut dyn FnMut(&'a Expr)) {
    for it in items.iter().flatten() {
        if let Some(k) = &it.key {
            v(k);
        }
        v(&it.value);
    }
}

/// Visit every expression in a statement list (not entering nested
/// function/class declarations).
pub fn visit_stmts<'a>(stmts: &'a [Stmt], f: &mut dyn FnMut(&'a Expr) -> bool) {
    for s in stmts {
        visit_stmt(s, f);
    }
}

pub fn visit_stmt<'a>(s: &'a Stmt, f: &mut dyn FnMut(&'a Expr) -> bool) {
    match &s.kind {
        StmtKind::Expr(e) => visit_expr(e, f),
        StmtKind::Echo(es) | StmtKind::Global(es) | StmtKind::Unset(es) => {
            for e in es {
                visit_expr(e, f);
            }
        }
        StmtKind::Block(b) => visit_stmts(b, f),
        StmtKind::If {
            branches,
            else_body,
        } => {
            for b in branches {
                visit_expr(&b.cond, f);
                visit_stmts(&b.body, f);
            }
            if let Some(e) = else_body {
                visit_stmts(e, f);
            }
        }
        StmtKind::While(c, b) => {
            visit_expr(c, f);
            visit_stmts(b, f);
        }
        StmtKind::DoWhile(b, c) => {
            visit_stmts(b, f);
            visit_expr(c, f);
        }
        StmtKind::For {
            init,
            cond,
            step,
            body,
        } => {
            for e in init.iter().chain(cond).chain(step) {
                visit_expr(e, f);
            }
            visit_stmts(body, f);
        }
        StmtKind::Foreach {
            subject,
            key,
            value,
            body,
            ..
        } => {
            visit_expr(subject, f);
            if let Some(k) = key {
                visit_expr(k, f);
            }
            visit_expr(value, f);
            visit_stmts(body, f);
        }
        StmtKind::Switch(subj, cases) => {
            visit_expr(subj, f);
            for c in cases {
                if let Some(cond) = &c.cond {
                    visit_expr(cond, f);
                }
                visit_stmts(&c.body, f);
            }
        }
        StmtKind::Break(e) | StmtKind::Continue(e) | StmtKind::Return(e) => {
            if let Some(e) = e {
                visit_expr(e, f);
            }
        }
        StmtKind::Static(vars) => {
            for v in vars {
                if let Some(i) = &v.init {
                    visit_expr(i, f);
                }
            }
        }
        StmtKind::Try {
            body,
            catches,
            finally,
        } => {
            visit_stmts(body, f);
            for c in catches {
                visit_stmts(&c.body, f);
            }
            if let Some(fin) = finally {
                visit_stmts(fin, f);
            }
        }
        StmtKind::Declare(_, Some(b)) => visit_stmts(b, f),
        StmtKind::Namespace { body: Some(b), .. } => visit_stmts(b, f),
        _ => {}
    }
}

/// Does a function body contain `yield` (outside nested functions)?
pub fn contains_yield(body: &[Stmt]) -> bool {
    let mut found = false;
    visit_stmts(body, &mut |e| {
        if matches!(e.kind, ExprKind::Yield(..) | ExprKind::YieldFrom(..)) {
            found = true;
        }
        !found
    });
    found
}

pub fn expr_contains_yield(e: &Expr) -> bool {
    let mut found = false;
    visit_expr(e, &mut |x| {
        if matches!(x.kind, ExprKind::Yield(..) | ExprKind::YieldFrom(..)) {
            found = true;
        }
        !found
    });
    found
}

const AUTO_GLOBALS: &[&[u8]] = &[
    b"GLOBALS",
    b"_GET",
    b"_POST",
    b"_COOKIE",
    b"_SERVER",
    b"_ENV",
    b"_REQUEST",
    b"_FILES",
    b"_SESSION",
];

pub fn is_auto_global(name: &[u8]) -> bool {
    AUTO_GLOBALS.contains(&name)
}

/// Variables an arrow function body uses (`find_implicit_binds_recursively`).
pub fn arrow_fn_uses(body: &Expr, out: &mut Vec<Vec<u8>>) {
    visit_expr(body, &mut |e| match &e.kind {
        ExprKind::Var(n) => {
            if !is_auto_global(n) && n != b"this" && !out.contains(n) {
                out.push(n.clone());
            }
            false
        }
        ExprKind::Closure(c) => {
            for u in &c.uses {
                if !out.contains(&u.name) {
                    out.push(u.name.clone());
                }
            }
            false
        }
        ExprKind::ArrowFn(a) => {
            arrow_fn_uses(&a.body, out);
            false
        }
        ExprKind::NewAnon(..) => false,
        _ => true,
    });
}

/// Does the class body use hooks referencing a property? (unused helper kept
/// for symmetry with Zend's AST queries)
pub fn _hook_body_stmts(m: &Member) -> Option<&[Stmt]> {
    if let Member::Properties { props, .. } = m {
        for p in props {
            if let Some(hooks) = &p.hooks {
                for h in hooks {
                    if let HookBody::Block(b) = &h.body {
                        return Some(b);
                    }
                }
            }
        }
    }
    None
}
