//! Spans are byte ranges into the source. These tests assert the invariants
//! the editor tooling relies on: every span is on lexer token boundaries,
//! every child span is inside its parent, and a name/variable span slices to
//! the token as written.

use php_ast::*;
use php_lexer::tokenize_with;

struct Checker<'a> {
    src: &'a [u8],
    bounds: Vec<u32>,
    names: usize,
    errors: Vec<String>,
}

impl<'a> Checker<'a> {
    fn new(src: &'a [u8]) -> Self {
        let mut bounds = vec![0];
        for t in tokenize_with(src, false) {
            bounds.push(t.start as u32);
            bounds.push(t.end as u32);
        }
        bounds.sort_unstable();
        bounds.dedup();
        Self {
            src,
            bounds,
            names: 0,
            errors: Vec::new(),
        }
    }

    fn slice(&self, s: Span) -> &'a [u8] {
        &self.src[s.start as usize..s.end as usize]
    }

    fn fail(&mut self, msg: impl Into<String>) {
        self.errors.push(msg.into());
    }

    fn note(&mut self, s: Span, parent: Option<Span>, what: &str) {
        if s == Span::default() {
            self.fail(format!("{what}: default span"));
            return;
        }
        if !self.bounds.binary_search(&s.start).is_ok() {
            self.fail(format!("{what}: start {} is not a token boundary", s.start));
        }
        if !self.bounds.binary_search(&s.end).is_ok() {
            self.fail(format!("{what}: end {} is not a token boundary", s.end));
        }
        if s.start > s.end {
            self.fail(format!("{what}: inverted span {s:?}"));
        }
        if let Some(p) = parent
            && p != Span::default()
            && (s.start < p.start || s.end > p.end)
        {
            self.fail(format!(
                "{what}: span {s:?} not inside parent {p:?} ({:?})",
                String::from_utf8_lossy(self.slice(p))
            ));
        }
    }

    fn name(&mut self, n: &Name, parent: Option<Span>) {
        self.names += 1;
        self.note(n.span, parent, "name");
        if n.span == Span::default() {
            return;
        }
        let got = self.slice(n.span);
        let written = match n.kind {
            NameKind::Unqualified => n.text.clone(),
            NameKind::FullyQualified => [b"\\".as_slice(), &n.text].concat(),
            NameKind::Relative => [b"namespace\\".as_slice(), &n.text].concat(),
        };
        let segment = n.text.rsplit(|b| *b == b'\\').next().unwrap_or(&n.text);
        if got != written.as_slice() && got != segment {
            self.fail(format!(
                "name {:?}: span {:?} slices to {:?}",
                String::from_utf8_lossy(&n.text),
                n.span,
                String::from_utf8_lossy(got)
            ));
        }
    }

    fn ty(&mut self, t: &Type, parent: Option<Span>) {
        match t {
            Type::Named(n) => self.name(n, parent),
            Type::Nullable(inner) => self.ty(inner, parent),
            Type::Union(parts) | Type::Intersection(parts) => {
                for p in parts {
                    self.ty(p, parent);
                }
            }
        }
    }

    fn attr(&mut self, a: &Attribute, parent: Option<Span>) {
        self.note(a.span, parent, "attribute");
        self.name(&a.name, Some(a.span));
        for arg in &a.args {
            self.arg(arg, Some(a.span));
        }
    }

    fn arg(&mut self, a: &Arg, parent: Option<Span>) {
        self.note(a.span, parent, "arg");
        self.expr(&a.value, Some(a.span));
    }

    fn param(&mut self, p: &Param, parent: Option<Span>) {
        self.note(p.span, parent, "param");
        self.note(p.name_span, Some(p.span), "param name_span");
        if p.name_span != Span::default()
            && self.slice(p.name_span) != [b"$".as_slice(), &p.name].concat()
        {
            self.fail(format!(
                "param $<{}>: name_span slices to {:?}",
                String::from_utf8_lossy(&p.name),
                String::from_utf8_lossy(self.slice(p.name_span))
            ));
        }
        for a in &p.attrs {
            self.attr(a, Some(p.span));
        }
        if let Some(t) = &p.ty {
            self.ty(t, Some(p.span));
        }
        if let Some(d) = &p.default {
            self.expr(d, Some(p.span));
        }
        if let Some(hooks) = &p.hooks {
            for h in hooks {
                self.hook(h, Some(p.span));
            }
        }
    }

    fn hook(&mut self, h: &PropertyHook, parent: Option<Span>) {
        self.note(h.span, parent, "hook");
        self.note(h.name_span, Some(h.span), "hook name_span");
        if self.slice(h.name_span) != h.name.as_slice() {
            self.fail(format!(
                "hook {:?}: name_span slices to {:?}",
                String::from_utf8_lossy(&h.name),
                String::from_utf8_lossy(self.slice(h.name_span))
            ));
        }
        for a in &h.attrs {
            self.attr(a, Some(h.span));
        }
        if let Some(params) = &h.params {
            for p in params {
                self.param(p, Some(h.span));
            }
        }
        match &h.body {
            HookBody::None => {}
            HookBody::Block(b) => self.stmts(b, Some(h.span)),
            HookBody::Short(e) => self.expr(e, Some(h.span)),
        }
    }

    fn closure(&mut self, c: &Closure, parent: Option<Span>) {
        for a in &c.attrs {
            self.attr(a, parent);
        }
        for p in &c.params {
            self.param(p, parent);
        }
        for u in &c.uses {
            self.note(u.span, parent, "closure use");
            self.note(u.name_span, Some(u.span), "closure use name_span");
            if u.name_span != Span::default()
                && self.slice(u.name_span) != [b"$".as_slice(), &u.name].concat()
            {
                self.fail(format!(
                    "closure use $<{}>: name_span slices to {:?}",
                    String::from_utf8_lossy(&u.name),
                    String::from_utf8_lossy(self.slice(u.name_span))
                ));
            }
        }
        if let Some(t) = &c.return_type {
            self.ty(t, parent);
        }
        self.stmts(&c.body, parent);
    }

    fn arrow(&mut self, a: &ArrowFn, parent: Option<Span>) {
        for at in &a.attrs {
            self.attr(at, parent);
        }
        for p in &a.params {
            self.param(p, parent);
        }
        if let Some(t) = &a.return_type {
            self.ty(t, parent);
        }
        self.expr(&a.body, parent);
    }

    fn expr(&mut self, e: &Expr, parent: Option<Span>) {
        self.note(e.span, parent, "expr");
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Magic(_) => {}
            ExprKind::Encaps(parts) | ExprKind::ShellExec(parts) => {
                for p in parts {
                    match p {
                        EncapsPart::Lit(_) => {}
                        EncapsPart::Expr(x) | EncapsPart::DollarCurly(x, _) => {
                            self.expr(x, Some(e.span))
                        }
                    }
                }
            }
            ExprKind::Array(_, items) => {
                for it in items.iter().flatten() {
                    if let Some(k) = &it.key {
                        self.expr(k, Some(e.span));
                    }
                    self.expr(&it.value, Some(e.span));
                }
            }
            ExprKind::Const(n) => self.name(n, Some(e.span)),
            ExprKind::Var(name) => {
                let got = self.slice(e.span);
                let want = [b"$".as_slice(), name].concat();
                if got != want.as_slice() && got != name.as_slice() {
                    self.fail(format!(
                        "var $<{}>: span slices to {:?}",
                        String::from_utf8_lossy(name),
                        String::from_utf8_lossy(got)
                    ));
                }
            }
            ExprKind::VarVar(x) => self.expr(x, Some(e.span)),
            ExprKind::Dim(b, i) => {
                self.expr(b, Some(e.span));
                if let Some(i) = i {
                    self.expr(i, Some(e.span));
                }
            }
            ExprKind::Prop(b, m) | ExprKind::NullsafeProp(b, m) | ExprKind::ClassConst(b, m) => {
                self.expr(b, Some(e.span));
                if let MemberName::Expr(x) = m {
                    self.expr(x, Some(e.span));
                }
            }
            ExprKind::StaticProp(b, p) => {
                self.expr(b, Some(e.span));
                self.expr(p, Some(e.span));
            }
            ExprKind::Call(c, args)
            | ExprKind::New(c, args)
            | ExprKind::MethodCall(c, MemberName::Expr(_), args)
            | ExprKind::NullsafeMethodCall(c, MemberName::Expr(_), args)
            | ExprKind::StaticCall(c, MemberName::Expr(_), args) => {
                self.expr(c, Some(e.span));
                if let ExprKind::MethodCall(_, MemberName::Expr(m), _)
                | ExprKind::NullsafeMethodCall(_, MemberName::Expr(m), _)
                | ExprKind::StaticCall(_, MemberName::Expr(m), _) = &e.kind
                {
                    self.expr(m, Some(e.span));
                }
                if let Some(args) = args {
                    for a in args {
                        self.arg(a, Some(e.span));
                    }
                }
            }
            ExprKind::MethodCall(c, MemberName::Ident(_), args)
            | ExprKind::NullsafeMethodCall(c, MemberName::Ident(_), args)
            | ExprKind::StaticCall(c, MemberName::Ident(_), args) => {
                self.expr(c, Some(e.span));
                if let Some(args) = args {
                    for a in args {
                        self.arg(a, Some(e.span));
                    }
                }
            }
            ExprKind::NewAnon(class, args) => {
                self.class(class, e.span);
                if let Some(args) = args {
                    for a in args {
                        self.arg(a, Some(e.span));
                    }
                }
            }
            ExprKind::Name(n) => self.name(n, Some(e.span)),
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
                self.expr(a, Some(e.span));
                self.expr(b, Some(e.span));
            }
            ExprKind::Unary(_, a)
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
            | ExprKind::Parenthesized(a) => self.expr(a, Some(e.span)),
            ExprKind::Conditional(c, m, o) => {
                self.expr(c, Some(e.span));
                if let Some(m) = m {
                    self.expr(m, Some(e.span));
                }
                self.expr(o, Some(e.span));
            }
            ExprKind::Exit(v) => {
                if let Some(v) = v {
                    self.expr(v, Some(e.span));
                }
            }
            ExprKind::Isset(list) => {
                for x in list {
                    self.expr(x, Some(e.span));
                }
            }
            ExprKind::Yield(k, v) => {
                if let Some(k) = k {
                    self.expr(k, Some(e.span));
                }
                if let Some(v) = v {
                    self.expr(v, Some(e.span));
                }
            }
            ExprKind::Match(subject, arms) => {
                self.expr(subject, Some(e.span));
                for arm in arms {
                    if let Some(conds) = &arm.conds {
                        for c in conds {
                            self.expr(c, Some(e.span));
                        }
                    }
                    self.expr(&arm.body, Some(e.span));
                }
            }
            ExprKind::Closure(c) => self.closure(c, Some(e.span)),
            ExprKind::ArrowFn(a) => self.arrow(a, Some(e.span)),
            ExprKind::CloneWith(args) => {
                for a in args {
                    self.arg(a, Some(e.span));
                }
            }
        }
    }

    fn stmts(&mut self, ss: &[Stmt], parent: Option<Span>) {
        for s in ss {
            self.stmt(s, parent);
        }
    }

    fn stmt(&mut self, s: &Stmt, parent: Option<Span>) {
        if matches!(s.kind, StmtKind::Nop) && s.span == Span::default() {
            // the empty production has no source range
            return;
        }
        self.note(s.span, parent, "stmt");
        match &s.kind {
            StmtKind::Expr(e) => self.expr(e, Some(s.span)),
            StmtKind::Echo(es) | StmtKind::Unset(es) | StmtKind::Global(es) => {
                for e in es {
                    self.expr(e, Some(s.span));
                }
            }
            StmtKind::InlineHtml(_) | StmtKind::Goto(_) | StmtKind::Label(_) => {}
            StmtKind::Block(b) => self.stmts(b, Some(s.span)),
            StmtKind::If {
                branches,
                else_body,
            } => {
                for b in branches {
                    self.expr(&b.cond, Some(s.span));
                    self.stmts(&b.body, Some(s.span));
                }
                if let Some(b) = else_body {
                    self.stmts(b, Some(s.span));
                }
            }
            StmtKind::While(c, b) => {
                self.expr(c, Some(s.span));
                self.stmts(b, Some(s.span));
            }
            StmtKind::DoWhile(b, c) => {
                self.stmts(b, Some(s.span));
                self.expr(c, Some(s.span));
            }
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => {
                for e in init.iter().chain(cond).chain(step) {
                    self.expr(e, Some(s.span));
                }
                self.stmts(body, Some(s.span));
            }
            StmtKind::Foreach {
                subject,
                key,
                value,
                body,
                ..
            } => {
                self.expr(subject, Some(s.span));
                if let Some(k) = key {
                    self.expr(k, Some(s.span));
                }
                self.expr(value, Some(s.span));
                self.stmts(body, Some(s.span));
            }
            StmtKind::Switch(subject, cases) => {
                self.expr(subject, Some(s.span));
                for c in cases {
                    if let Some(cond) = &c.cond {
                        self.expr(cond, Some(s.span));
                    }
                    self.stmts(&c.body, Some(s.span));
                }
            }
            StmtKind::Break(v) | StmtKind::Continue(v) | StmtKind::Return(v) => {
                if let Some(v) = v {
                    self.expr(v, Some(s.span));
                }
            }
            StmtKind::Static(vars) => {
                for v in vars {
                    self.note(v.span, Some(s.span), "static var");
                    self.note(v.name_span, Some(v.span), "static var name_span");
                    if self.slice(v.name_span) != [b"$".as_slice(), &v.name].concat() {
                        self.fail(format!(
                            "static $<{}>: name_span slices to {:?}",
                            String::from_utf8_lossy(&v.name),
                            String::from_utf8_lossy(self.slice(v.name_span))
                        ));
                    }
                    if let Some(init) = &v.init {
                        self.expr(init, Some(v.span));
                    }
                }
            }
            StmtKind::Try {
                body,
                catches,
                finally,
            } => {
                self.stmts(body, Some(s.span));
                for c in catches {
                    self.note(c.span, Some(s.span), "catch");
                    for t in &c.types {
                        self.name(t, Some(c.span));
                    }
                    if c.name_span != Span::default() {
                        self.note(c.name_span, Some(c.span), "catch var name_span");
                        if let Some(v) = &c.var {
                            if self.slice(c.name_span) != [b"$".as_slice(), v].concat() {
                                self.fail("catch var name_span mismatch");
                            }
                        }
                    }
                    self.stmts(&c.body, Some(c.span));
                }
                if let Some(f) = finally {
                    self.stmts(f, Some(s.span));
                }
            }
            StmtKind::Declare(items, body) => {
                for it in items {
                    self.note(it.span, Some(s.span), "declare item");
                    self.note(it.name_span, Some(it.span), "declare item name_span");
                    self.expr(&it.value, Some(it.span));
                }
                if let Some(b) = body {
                    self.stmts(b, Some(s.span));
                }
            }
            StmtKind::Function(f) => {
                self.note(f.span, Some(s.span), "function");
                self.note(f.name_span, Some(f.span), "function name_span");
                if self.slice(f.name_span) != f.name.as_slice() {
                    self.fail("function name_span mismatch");
                }
                for a in &f.attrs {
                    self.attr(a, Some(f.span));
                }
                for p in &f.params {
                    self.param(p, Some(f.span));
                }
                if let Some(t) = &f.return_type {
                    self.ty(t, Some(f.span));
                }
                self.stmts(&f.body, Some(f.span));
            }
            StmtKind::Class(c) => self.class(c, s.span),
            StmtKind::Const(items) => {
                for it in items {
                    self.note(it.span, Some(s.span), "const item");
                    self.note(it.name_span, Some(it.span), "const item name_span");
                    if self.slice(it.name_span) != it.name.as_slice() {
                        self.fail("const name_span mismatch");
                    }
                    for a in &it.attrs {
                        self.attr(a, Some(it.span));
                    }
                    self.expr(&it.value, Some(it.span));
                }
            }
            StmtKind::Namespace { name, body } => {
                if let Some(n) = name {
                    self.name(n, Some(s.span));
                }
                if let Some(b) = body {
                    self.stmts(b, Some(s.span));
                }
            }
            StmtKind::Use(items) => {
                for it in items {
                    self.note(it.span, Some(s.span), "use item");
                    self.note(it.name_span, Some(it.span), "use item name_span");
                    // a group use name carries the prefix in `text` but spans
                    // only the written item
                    self.name(&it.name, Some(it.span));
                    if it.name.span != it.name_span {
                        self.fail("use item name.span != name_span");
                    }
                }
            }
            StmtKind::HaltCompiler(_) | StmtKind::Nop => {}
        }
    }

    fn class(&mut self, c: &ClassDecl, parent: Span) {
        self.note(c.span, Some(parent), "class");
        if let Some(name) = &c.name {
            self.note(c.name_span, Some(c.span), "class name_span");
            if self.slice(c.name_span) != name.as_slice() {
                self.fail("class name_span mismatch");
            }
        }
        for a in &c.attrs {
            self.attr(a, Some(c.span));
        }
        for t in c.extends.iter().chain(&c.implements) {
            self.name(t, Some(c.span));
        }
        if let Some(t) = &c.backing_type {
            self.ty(t, Some(c.span));
        }
        for m in &c.members {
            self.member(m, c.span);
        }
    }

    fn member(&mut self, m: &Member, parent: Span) {
        match m {
            Member::Properties {
                attrs, ty, props, ..
            } => {
                for a in attrs {
                    self.attr(a, Some(parent));
                }
                if let Some(t) = ty {
                    self.ty(t, Some(parent));
                }
                for p in props {
                    self.note(p.span, Some(parent), "property");
                    self.note(p.name_span, Some(p.span), "property name_span");
                    if self.slice(p.name_span) != [b"$".as_slice(), &p.name].concat() {
                        self.fail("property name_span mismatch");
                    }
                    if let Some(d) = &p.default {
                        self.expr(d, Some(p.span));
                    }
                    if let Some(hooks) = &p.hooks {
                        for h in hooks {
                            self.hook(h, Some(p.span));
                        }
                    }
                }
            }
            Member::Consts {
                attrs, ty, consts, ..
            } => {
                for a in attrs {
                    self.attr(a, Some(parent));
                }
                if let Some(t) = ty {
                    self.ty(t, Some(parent));
                }
                for k in consts {
                    self.note(k.span, Some(parent), "class const");
                    self.note(k.name_span, Some(k.span), "class const name_span");
                    if self.slice(k.name_span) != k.name.as_slice() {
                        self.fail("class const name_span mismatch");
                    }
                    self.expr(&k.value, Some(k.span));
                }
            }
            Member::Method(m) => {
                self.note(m.span, Some(parent), "method");
                self.note(m.name_span, Some(m.span), "method name_span");
                if self.slice(m.name_span) != m.name.as_slice() {
                    self.fail("method name_span mismatch");
                }
                for a in &m.attrs {
                    self.attr(a, Some(m.span));
                }
                for p in &m.params {
                    self.param(p, Some(m.span));
                }
                if let Some(t) = &m.return_type {
                    self.ty(t, Some(m.span));
                }
                if let Some(b) = &m.body {
                    self.stmts(b, Some(m.span));
                }
            }
            Member::UseTrait {
                traits,
                adaptations,
                ..
            } => {
                for t in traits {
                    self.name(t, Some(parent));
                }
                for a in adaptations {
                    match a {
                        TraitAdaptation::Precedence {
                            trait_name,
                            method,
                            instead_of,
                            name_span,
                            span,
                        } => {
                            self.note(*span, Some(parent), "trait precedence");
                            self.name(trait_name, Some(*span));
                            for t in instead_of {
                                self.name(t, Some(*span));
                            }
                            self.note(*name_span, Some(*span), "trait method name_span");
                            if self.slice(*name_span) != method.as_slice() {
                                self.fail("trait method name_span mismatch");
                            }
                        }
                        TraitAdaptation::Alias {
                            trait_name,
                            method,
                            alias,
                            name_span,
                            span,
                            ..
                        } => {
                            self.note(*span, Some(parent), "trait alias");
                            if let Some(t) = trait_name {
                                self.name(t, Some(*span));
                            }
                            self.note(*name_span, Some(*span), "trait method name_span");
                            if self.slice(*name_span) != method.as_slice() {
                                self.fail("trait method name_span mismatch");
                            }
                            let _ = alias;
                        }
                    }
                }
            }
            Member::EnumCase {
                attrs,
                name,
                value,
                name_span,
                span,
                ..
            } => {
                self.note(*span, Some(parent), "enum case");
                self.note(*name_span, Some(*span), "enum case name_span");
                if self.slice(*name_span) != name.as_slice() {
                    self.fail("enum case name_span mismatch");
                }
                for a in attrs {
                    self.attr(a, Some(*span));
                }
                if let Some(v) = value {
                    self.expr(v, Some(*span));
                }
            }
        }
    }
}

fn check(src: &str) -> Checker<'_> {
    let bytes = src.as_bytes();
    let program = match php_parser::parse(bytes) {
        Ok(p) => p,
        Err(e) => panic!("parse failed for {src:?}: {e:?}"),
    };
    let mut c = Checker::new(bytes);
    for s in &program {
        c.stmt(s, None);
    }
    assert!(c.names > 0, "no names checked in {src:?}");
    assert!(
        c.errors.is_empty(),
        "span errors in {src:?}:\n{}",
        c.errors.join("\n")
    );
    c
}

const FIXTURES: &[&str] = &[
    r#"<?php
namespace App\Sub;
use Foo\Bar;
use function Foo\f as g;
use const Foo\C;
use Foo\{Bar, Baz as Qux};
const TOP = 1;
function f(int $x, ?string $y = null, &$z = 2): ?array { echo $x, $y; return null; }
#[Attr(1, name: new \Foo\Bar)]
final class C extends \Base implements namespace\I {
    use T, U { T::m insteadof U; U::m as protected n; }
    public int $p = 1;
    const K = 2;
    public function m(): static { return $this; }
}
"#,
    r#"<?php
declare(strict_types=1) {
    declare(ticks=1);
    [$a, [$b, $c]] = $x;
    list($d, 'k' => $e) = $y;
    $o = new \Foo\Bar(1);
    $p = new $cls;
    $q = new class(1) extends B { public $v = 2; };
    $h = <<<EOT
abc $x {$y->z} ${w}
EOT;
    $n = <<<'EOT'
raw $x
EOT;
    $a ??= 1;
    $a += 2;
    $m = match($x) { 1, 2 => $a, default => $b };
    $c = static fn(int $x): int => $x + 1;
    $d = #[CloAttr] function() use (&$a): void { echo $a; };
    (void) $x;
    for ($i = 0; $i < 2; (void) $i) { continue; }
    foreach ($xs as $k => &$v) { break 1; }
    try { throw new E(); } catch (\A | B $e) { echo $e; } finally { }
    while ($x) { $x--; }
    do { $x++; } while ($x < 3);
    if ($x) { echo 1; } elseif ($y) { echo 2; } else { echo 3; }
    switch ($x) { case 1: break; default: break; }
    goto done;
    done:
    global $g;
    static $sv = 1, $sw;
    unset($a);
    echo "hi $x", 'there';
    $f = $obj->$prop + Foo::BAR + C::class + $arr[0] + $obj?->m() + S::$sp;
}
"#,
    r#"<?php
enum E: int {
    case A = 1;
    #[CaseAttr]
    case B;
    const X = 1;
    public function m(): self { return $this; }
}
interface I { public function i(int ...$rest): void; }
trait T2 { abstract public function a(); }
"#,
    r#"<?php
class Hooks {
    #[PA]
    public string $name {
        get => $this->name;
        set { $this->name = $value; }
    }
    public int $plain { get; set; }
    #[MA]
    public function hm(): void {}
    #[CA]
    const HC = 1;
}
"#,
    r#"<?php
$c = function (array $a = [1, 2]): void { echo $a[0]; };
$d = static function &() use ($x, &$y) {};
$x = include __DIR__ . '/f.php';
$x = require 'f.php';
$x = eval('return 1;');
$x = print 'a';
$x = isset($a, $b['c']);
$x = empty($a);
$y = yield 1 => 2;
$y = yield from gen();
$z = (int) $a + (string) $b;
$t = $a ? $b : $c ?: $d;
$u = $a instanceof Foo && $b || !$c;
$v = ~$a;
$w = clone $obj;
$k = clone($obj, ['a' => 1]);
exit(1);
exit;
"#,
    r#"<?php
namespace N { ; }
#[PA] function g(#[A] int $x) {}
if ($a): echo 1; elseif ($b): echo 2; else: echo 3; endif;
while ($a): break; endwhile;
for (;;): break; endfor;
foreach ($a as $b): break; endforeach;
switch ($a): case 1: break; endswitch;
declare(ticks=1): enddeclare;
$f = strlen(...);
$m = $obj->m(...);
$s = C::m(...);
$c = clone(...);
$q = $o->{$x};
$r = $o->$p;
$t = `ls $dir`;
$u = "a $arr[0] $obj->p $obj->m() ${x} {$y[1]}";
$v = [1, 'k' => &$a, ...$rest];
[, $x] = $y;
$w = new #[AnonAttr] class { public $z = 1; };
"#,
];

#[test]
fn fixture_spans_are_token_aligned_and_nested() {
    for src in FIXTURES {
        check(src);
    }
}

fn expr_of(src: &str) -> Expr {
    let program = php_parser::parse(src.as_bytes()).expect("parse");
    match program.into_iter().next().expect("stmt").kind {
        StmtKind::Expr(e) => e,
        other => panic!("expected expression statement, got {other:?}"),
    }
}

fn slice(src: &str, s: Span) -> String {
    String::from_utf8_lossy(&src.as_bytes()[s.start as usize..s.end as usize]).into_owned()
}

#[test]
fn names_slice_to_written_token() {
    for (src, want) in [
        ("<?php new \\Foo\\Bar;", "\\Foo\\Bar"),
        ("<?php new namespace\\Foo;", "namespace\\Foo"),
        ("<?php new Foo;", "Foo"),
        ("<?php \\Foo\\Bar::baz();", "\\Foo\\Bar"),
        ("<?php namespace\\Foo::baz();", "namespace\\Foo"),
        ("<?php Foo;", "Foo"),
    ] {
        let e = expr_of(src);
        if let ExprKind::Const(n) = &e.kind {
            assert_eq!(slice(src, n.span), want, "{src}");
            assert_eq!(slice(src, e.span), want, "{src}");
            continue;
        }
        let callee = match &e.kind {
            ExprKind::New(c, _) | ExprKind::Call(c, _) => c,
            ExprKind::StaticCall(c, MemberName::Ident(_), _) => c,
            other => panic!("unexpected {other:?}"),
        };
        let n = match &callee.kind {
            ExprKind::Name(n) => n,
            ExprKind::ClassConst(inner, _) => match &inner.kind {
                ExprKind::Name(n) => n,
                other => panic!("unexpected {other:?}"),
            },
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(slice(src, n.span), want, "{src}");
        assert_eq!(slice(src, callee.span), want, "{src}");
    }
}

#[test]
fn use_items_slice_to_written_text() {
    let src = "<?php use A\\B\\C as D; use function A\\f; use A\\{B, C as D};";
    let program = php_parser::parse(src.as_bytes()).unwrap();
    let items: Vec<&UseItem> = program
        .iter()
        .flat_map(|s| match &s.kind {
            StmtKind::Use(items) => items.iter().collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect();
    let got: Vec<&str> = items
        .iter()
        .map(|i| &src[i.name_span.start as usize..i.name_span.end as usize])
        .collect();
    assert_eq!(got, ["A\\B\\C", "A\\f", "B", "C"]);
    // the group's written span excludes the prefix
    assert_eq!(items[2].name.text, b"A\\B".to_vec());
    assert_eq!(items[3].name.text, b"A\\C".to_vec());
}

#[test]
fn variables_slice_with_dollar() {
    let src = "<?php class C { function m() { echo $this, $x; } }";
    let program = php_parser::parse(src.as_bytes()).unwrap();
    let body = match &program[0].kind {
        StmtKind::Class(c) => match &c.members[0] {
            Member::Method(m) => m.body.as_ref().unwrap(),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    };
    let echos = match &body[0].kind {
        StmtKind::Echo(es) => es,
        other => panic!("{other:?}"),
    };
    assert_eq!(slice(src, echos[0].span), "$this");
    assert_eq!(slice(src, echos[1].span), "$x");
}

#[test]
fn attribute_spans_widen_the_declaration() {
    let src = "<?php #[Attr] function f() {} #[A] #[B(1)] class C {}";
    let program = php_parser::parse(src.as_bytes()).unwrap();
    match &program[0].kind {
        StmtKind::Function(f) => {
            assert_eq!(
                &src[f.span.start as usize..f.span.start as usize + 7],
                "#[Attr]"
            );
            assert_eq!(slice(src, f.name_span), "f");
        }
        other => panic!("{other:?}"),
    }
    match &program[1].kind {
        StmtKind::Class(c) => {
            assert_eq!(&src[c.span.start as usize..c.span.start as usize + 2], "#[");
            assert_eq!(slice(src, c.name_span), "C");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn member_attributes_widen_the_member_span() {
    let src = "<?php class C { #[MA] public function m() {} #[PA] public int $p = 1; #[CA] const K = 2; }";
    let program = php_parser::parse(src.as_bytes()).unwrap();
    let StmtKind::Class(c) = &program[0].kind else {
        panic!("{:?}", program[0].kind);
    };
    let starts: Vec<String> = c
        .members
        .iter()
        .map(|m| {
            let s = match m {
                Member::Method(m) => m.span,
                Member::Properties { props, .. } => props[0].span,
                Member::Consts { consts, .. } => consts[0].span,
                other => panic!("{other:?}"),
            };
            let text = &src.as_bytes()[s.start as usize..s.end as usize];
            text.iter().take(2).map(|b| *b as char).collect()
        })
        .collect();
    assert_eq!(starts, ["#[", "#[", "#["]);
}

#[test]
fn declare_body_keeps_the_declare_span() {
    let src = "<?php declare(strict_types=1) { echo 1; }";
    let program = php_parser::parse(src.as_bytes()).unwrap();
    let s = &program[0];
    assert!(slice(src, s.span).starts_with("declare(strict_types=1) {"));
    assert!(slice(src, s.span).ends_with('}'));
    let StmtKind::Declare(items, Some(body)) = &s.kind else {
        panic!("unexpected {:?}", s.kind);
    };
    assert_eq!(slice(src, items[0].span), "strict_types=1");
    assert_eq!(slice(src, items[0].name_span), "strict_types");
    assert_eq!(slice(src, body[0].span), "echo 1;");
}

#[test]
fn list_targets_and_void_casts() {
    let src = "<?php [$a, [$b]] = $x; (void) $y;";
    let program = php_parser::parse(src.as_bytes()).unwrap();
    let StmtKind::Expr(assign) = &program[0].kind else {
        panic!("{:?}", program[0].kind);
    };
    let ExprKind::Assign(lhs, rhs) = &assign.kind else {
        panic!("{:?}", assign.kind);
    };
    assert_eq!(slice(src, lhs.span), "[$a, [$b]]");
    assert_eq!(slice(src, rhs.span), "$x");
    assert_eq!(slice(src, program[0].span), "[$a, [$b]] = $x;");
    // the statement span of a void cast excludes its semicolon
    let StmtKind::Expr(void) = &program[1].kind else {
        panic!("{:?}", program[1].kind);
    };
    assert_eq!(slice(src, void.span), "(void) $y");
    assert_eq!(slice(src, program[1].span), "(void) $y");
}

#[test]
fn expression_spans_cover_the_whole_construct() {
    for (src, want) in [
        ("<?php $h = <<<EOT\nabc\nEOT;\n", None),
        (
            "<?php $x = match($a) { default => 1 };",
            Some("match($a) { default => 1 }"),
        ),
        ("<?php $x = $a ??= 1;", Some("$a ??= 1")),
        (
            "<?php $f = static fn($x) => $x;",
            Some("static fn($x) => $x"),
        ),
        ("<?php $o = new Foo(1);", Some("new Foo(1)")),
        (
            "<?php $c = clone($o, ['a' => 1]);",
            Some("clone($o, ['a' => 1])"),
        ),
    ] {
        let program = php_parser::parse(src.as_bytes()).unwrap();
        let StmtKind::Expr(assign) = &program[0].kind else {
            panic!("{src}");
        };
        let ExprKind::Assign(_, rhs) = &assign.kind else {
            panic!("{src}");
        };
        if let Some(want) = want {
            assert_eq!(slice(src, rhs.span), want, "{src}");
        } else {
            assert!(slice(src, rhs.span).starts_with("<<<EOT"), "{src}");
            assert!(slice(src, rhs.span).ends_with("EOT"), "{src}");
        }
    }
}
