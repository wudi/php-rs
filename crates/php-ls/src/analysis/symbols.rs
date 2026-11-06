//! Walks the AST and collects declarations, references and local value types.

use php_ast::{
    Arg, ArrayItem, Attribute, BinOp, ClassDecl, ClassKind, Closure, EncapsPart, Expr, ExprKind,
    FuncDecl, HookBody, Member, MemberName, Method, Modifiers, Name, Param, PropDecl, Span, Stmt,
    StmtKind, TraitAdaptation, Type, UseKind,
};
use php_lexer::{Token, TokenKind};

use super::builtins;
use super::docblock;
use super::resolve::{NsContext, binding_scope, is_builtin_type, name_text};
use super::types::{self, TypeRef, type_ref_from_ast};
use super::{
    CallArg, CallSite, CallTarget, Decl, DeclKind, Heritage, HeritageKind, MemberKind, MemberRef,
    NameRef, ParamInfo, Receiver, RefKind, Scope, ScopeKind, ValueAssign, VarOccurrence,
};

pub struct Symbols {
    pub contexts: Vec<NsContext>,
    pub decls: Vec<Decl>,
    pub name_refs: Vec<NameRef>,
    pub member_refs: Vec<MemberRef>,
    pub calls: Vec<CallSite>,
    pub heritage: Vec<Heritage>,
    pub assignments: Vec<ValueAssign>,
    pub scopes: Vec<Scope>,
    pub vars: Vec<VarOccurrence>,
    pub dynamic_classes: Vec<String>,
    pub strict_types: bool,
    pub callable_returns: Vec<ValueAssign>,
}

pub fn build(src: &str, program: &[Stmt], tokens: &[Token]) -> Symbols {
    let mut walker = Walker {
        src,
        tokens,
        lines: line_starts(src),
        ctx: 0,
        contexts: vec![NsContext::new(String::new())],
        decls: Vec::new(),
        name_refs: Vec::new(),
        member_refs: Vec::new(),
        calls: Vec::new(),
        heritage: Vec::new(),
        assignments: Vec::new(),
        scopes: vec![Scope {
            parent: None,
            kind: ScopeKind::File,
            captures: Vec::new(),
            implicit_parent: false,
            declared: Vec::new(),
        }],
        vars: Vec::new(),
        dynamic_classes: Vec::new(),
        strict_types: false,
        callable_returns: Vec::new(),
        scope: 0,
        guard: 0,
        class: None,
        function: None,
    };
    walker.file(program);
    Symbols {
        contexts: walker.contexts,
        decls: walker.decls,
        name_refs: walker.name_refs,
        member_refs: walker.member_refs,
        calls: walker.calls,
        heritage: walker.heritage,
        assignments: walker.assignments,
        scopes: walker.scopes,
        vars: walker.vars,
        dynamic_classes: walker.dynamic_classes,
        strict_types: walker.strict_types,
        callable_returns: walker.callable_returns,
    }
}

struct Walker<'a> {
    src: &'a str,
    tokens: &'a [Token],
    lines: Vec<u32>,
    ctx: usize,
    contexts: Vec<NsContext>,
    decls: Vec<Decl>,
    name_refs: Vec<NameRef>,
    member_refs: Vec<MemberRef>,
    calls: Vec<CallSite>,
    heritage: Vec<Heritage>,
    assignments: Vec<ValueAssign>,
    scopes: Vec<Scope>,
    vars: Vec<VarOccurrence>,
    dynamic_classes: Vec<String>,
    strict_types: bool,
    callable_returns: Vec<ValueAssign>,
    scope: usize,
    /// non-zero while visiting a construct that tolerates undefined variables
    guard: u32,
    /// current class FQN, case preserved
    class: Option<String>,
    /// index into `decls` of the enclosing function-like
    function: Option<usize>,
}

impl Walker<'_> {
    fn push_scope(&mut self, kind: ScopeKind, implicit_parent: bool, captures: Vec<String>) {
        self.scopes.push(Scope {
            parent: Some(self.scope),
            kind,
            captures,
            implicit_parent,
            declared: Vec::new(),
        });
        self.scope = self.scopes.len() - 1;
    }

    fn pop_scope(&mut self, saved: usize) {
        self.scope = saved;
    }

    fn declare(&mut self, name: &str) {
        let declared = &mut self.scopes[self.scope].declared;
        if !declared.iter().any(|existing| existing == name) {
            declared.push(name.to_owned());
        }
    }

    fn var(&mut self, name: &[u8], span: Span, write: bool) {
        self.var_at(name, span, write, span.start);
    }

    /// Records an occurrence; a write takes effect at `at`, the end of the
    /// expression that produces the value, so an earlier read is still a read.
    fn var_at(&mut self, name: &[u8], span: Span, write: bool, at: u32) {
        self.vars.push(VarOccurrence {
            name: bytes_str(name),
            span,
            scope: self.scope,
            write,
            guarded: self.guard > 0,
            at,
        });
    }

    fn push_value(&mut self, var: &[u8], ty: TypeRef, at: u32) {
        if ty == TypeRef::Unknown {
            return;
        }
        self.assignments.push(ValueAssign {
            var: bytes_str(var),
            ty,
            function: self.function,
            scope: self.scope,
            at,
        });
    }

    /// An untyped parameter's `@param` type from the enclosing declaration.
    fn doc_param_type(&self, name: &str) -> Option<TypeRef> {
        let decl = self.decls.get(self.function?)?;
        let doc = decl.doc.as_deref()?;
        let param = docblock::parse(doc)
            .params
            .into_iter()
            .find(|param| param.name == name)?;
        self.doc_type(&param.type_text, self.contexts.get(decl.ctx as usize)?)
    }

    /// A docblock type parsed in the namespace where it was written.
    /// Unresolvable text gives `None`, so the inferred type is kept instead.
    fn doc_type(&self, text: &str, ctx: &NsContext) -> Option<TypeRef> {
        // A void/never return is not a value, so it must not become an
        // argument type (the same rule as a declared return type).
        if matches!(text.trim().to_ascii_lowercase().as_str(), "void" | "never") {
            return None;
        }
        let ty = types::parse_type_text(text, ctx, None, None);
        (!matches!(ty, TypeRef::Unknown)).then_some(ty)
    }

    /// The declared (or documented) return type of a closure/arrow function
    /// expression. The closure itself is not this type; only calling it is.
    fn closure_return_type(&self, expr: &Expr) -> Option<TypeRef> {
        let (ty, doc) = match &expr.kind {
            ExprKind::Closure(closure) => (&closure.return_type, closure.doc.as_deref()),
            ExprKind::ArrowFn(arrow) => (&arrow.return_type, arrow.doc.as_deref()),
            _ => return None,
        };
        if let Some(ty) = ty {
            let rendered = render_type(ty);
            let ret = call_return_type(&rendered, &self.contexts[self.ctx], None, None);
            return (ret != TypeRef::Unknown).then_some(ret);
        }
        let doc = clean_doc(doc)?;
        let text = docblock::parse(&doc).return_type?;
        self.doc_type(&text, &self.contexts[self.ctx])
    }

    /// The `/** ... */` immediately before `at`, with only whitespace between
    /// it and the expression. A stale docblock must not type a later assign.
    fn doc_before(&self, at: u32) -> Option<String> {
        let doc = self
            .tokens
            .iter()
            .rev()
            .find(|token| token.end as u32 <= at && token.kind == TokenKind::DocComment)?;
        // Only whitespace may separate the docblock from the expression.
        if self.tokens.iter().any(|token| {
            token.start >= doc.end
                && (token.start as u32) < at
                && token.kind != TokenKind::Whitespace
                && token.kind != TokenKind::OpenTag
        }) {
            return None;
        }
        clean_doc(Some(doc.text(self.src.as_bytes())))
    }

    /// The class an unqualified `self`/`static`/`parent` type refers to.
    fn self_class(&self) -> Option<&str> {
        self.class.as_deref()
    }

    fn parent_class(&self) -> Option<String> {
        let child = self.class.as_deref()?.to_lowercase();
        self.heritage
            .iter()
            .find(|edge| edge.child == child && edge.kind == HeritageKind::Extends)
            .map(|edge| edge.parent.clone())
    }

    fn param_type(&self, ty: &Type) -> TypeRef {
        let context = &self.contexts[self.ctx];
        let parent = self.parent_class();
        type_ref_from_ast(ty, context, self.self_class(), parent.as_deref())
    }

    fn file(&mut self, stmts: &[Stmt]) {
        let mut namespace_ctx = 0;
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Namespace { name, body: None } => {
                    namespace_ctx = self.push_context(namespace_name(name.as_ref()));
                    self.ctx = namespace_ctx;
                }
                StmtKind::Namespace {
                    name,
                    body: Some(body),
                } => {
                    let saved = self.ctx;
                    self.ctx = self.push_context(namespace_name(name.as_ref()));
                    self.prescan_uses(body);
                    self.stmts(body);
                    self.ctx = saved;
                }
                _ => {
                    self.ctx = namespace_ctx;
                    self.stmt(stmt);
                }
            }
        }
    }

    fn push_context(&mut self, namespace: String) -> usize {
        self.contexts.push(NsContext::new(namespace));
        self.contexts.len() - 1
    }

    fn prescan_uses(&mut self, stmts: &[Stmt]) {
        for stmt in stmts {
            if let StmtKind::Use(items) = &stmt.kind {
                for item in items {
                    let fqn = name_text(&item.name).trim_start_matches('\\').to_owned();
                    let alias = item.alias.as_ref().map(|a| bytes_str(a));
                    self.contexts[self.ctx].add_import(item.kind, fqn, alias.as_deref());
                }
            }
        }
    }

    fn qualify(&self, name: &str) -> String {
        let ns = &self.contexts[self.ctx].namespace;
        if ns.is_empty() {
            name.to_owned()
        } else {
            format!("{ns}\\{name}")
        }
    }

    fn line(&self, offset: u32) -> u32 {
        match self.lines.binary_search(&offset) {
            Ok(index) => index as u32 + 1,
            Err(index) => index as u32,
        }
    }

    fn slice(&self, span: Span) -> String {
        if span.start == 0 && span.end == 0 {
            return String::new();
        }
        self.src
            .get(span.start as usize..span.end as usize)
            .unwrap_or("")
            .to_owned()
    }

    // ---- statements ----

    fn stmts(&mut self, stmts: &[Stmt]) {
        for stmt in stmts {
            self.stmt(stmt);
        }
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Expr(expr) => self.expr(expr),
            StmtKind::Echo(exprs) => self.exprs(exprs),
            StmtKind::InlineHtml(_) | StmtKind::Nop => {}
            StmtKind::Block(body) => self.stmts(body),
            StmtKind::If {
                branches,
                else_body,
            } => {
                for branch in branches {
                    self.expr(&branch.cond);
                    self.stmts(&branch.body);
                }
                if let Some(body) = else_body {
                    self.stmts(body);
                }
            }
            StmtKind::While(cond, body) => {
                self.expr(cond);
                self.stmts(body);
            }
            StmtKind::DoWhile(body, cond) => {
                self.stmts(body);
                self.expr(cond);
            }
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => {
                self.exprs(init);
                self.exprs(cond);
                self.exprs(step);
                self.stmts(body);
            }
            StmtKind::Foreach {
                subject,
                key,
                value,
                body,
                ..
            } => {
                self.expr(subject);
                if let Some(key) = key {
                    self.assign_target(key, key.span.end);
                }
                self.assign_target(value, value.span.end);
                self.stmts(body);
            }
            StmtKind::Switch(subject, cases) => {
                self.expr(subject);
                for case in cases {
                    if let Some(cond) = &case.cond {
                        self.expr(cond);
                    }
                    self.stmts(&case.body);
                }
            }
            StmtKind::Break(expr) | StmtKind::Continue(expr) | StmtKind::Return(expr) => {
                if let Some(expr) = expr {
                    self.expr(expr);
                }
            }
            StmtKind::Global(exprs) => {
                for expr in exprs {
                    if let ExprKind::Var(name) = &expr.kind {
                        self.declare(&bytes_str(name));
                        // `global $g` binds the name to the file-scope global,
                        // so it is defined from this statement onward. Use the
                        // name token: the statement's own read precedes its end.
                        self.var_at(name, expr.span, true, expr.span.start);
                    }
                    self.expr(expr);
                }
            }
            StmtKind::Unset(exprs) => {
                self.guard += 1;
                self.exprs(exprs);
                self.guard -= 1;
            }
            StmtKind::Static(vars) => {
                for var in vars {
                    self.declare(&bytes_str(&var.name));
                    self.var(&var.name, var.name_span, true);
                    if let Some(init) = &var.init {
                        self.expr(init);
                        let ty = self.value_type(init);
                        self.push_value(&var.name, ty, var.span.end);
                    }
                }
            }
            StmtKind::Try {
                body,
                catches,
                finally,
            } => {
                self.stmts(body);
                for catch in catches {
                    for ty in &catch.types {
                        self.class_ref(ty);
                    }
                    if let Some(var) = &catch.var {
                        self.declare(&bytes_str(var));
                        self.var(var, catch.name_span, true);
                        let caught = catch
                            .types
                            .iter()
                            .map(|ty| TypeRef::Class(self.contexts[self.ctx].class_name(ty)))
                            .collect::<Vec<_>>();
                        let ty = if caught.len() == 1 {
                            caught.into_iter().next().unwrap_or_default()
                        } else {
                            TypeRef::Union(caught)
                        };
                        self.push_value(var, ty, catch.name_span.start);
                    }
                    self.stmts(&catch.body);
                }
                if let Some(body) = finally {
                    self.stmts(body);
                }
            }
            StmtKind::Declare(consts, body) => {
                for constant in consts {
                    self.expr(&constant.value);
                    // PHP applies strict_types at each call site; block mode
                    // is a compile error and must not change the checks.
                    if body.is_none()
                        && constant
                            .name
                            .as_slice()
                            .eq_ignore_ascii_case(b"strict_types")
                        && matches!(constant.value.kind, ExprKind::Int(1))
                    {
                        self.strict_types = true;
                    }
                }
                if let Some(body) = body {
                    self.stmts(body);
                }
            }
            StmtKind::Goto(_) | StmtKind::Label(_) | StmtKind::HaltCompiler(_) => {}
            StmtKind::Function(decl) => self.declare_function(decl),
            StmtKind::Class(decl) => self.declare_class(decl),
            StmtKind::Const(items) => {
                for item in items {
                    self.attrs(&item.attrs);
                    self.expr(&item.value);
                    let name = bytes_str(&item.name);
                    self.decls.push(Decl {
                        kind: DeclKind::Constant,
                        fqn: self.qualify(&name),
                        name: name.clone(),
                        container: None,
                        name_span: item.name_span,
                        span: item.span,
                        line: self.line(item.name_span.start),
                        detail: format!("const {name} = {}", self.slice(item.value.span)),
                        doc: None,
                        params: Vec::new(),
                        return_type: None,
                        type_text: None,
                        ctx: self.ctx as u32,
                    });
                }
            }
            StmtKind::Namespace { body, .. } => {
                if let Some(body) = body {
                    self.stmts(body);
                }
            }
            StmtKind::Use(items) => {
                for item in items {
                    // Walk order matters only in that every reference is
                    // resolved after its imports have been registered.
                    let fqn = name_text(&item.name).trim_start_matches('\\').to_owned();
                    let alias = item.alias.as_ref().map(|a| bytes_str(a));
                    self.contexts[self.ctx].add_import(item.kind, fqn, alias.as_deref());

                    let kind = match item.kind {
                        UseKind::Class => RefKind::Class,
                        UseKind::Function => RefKind::Function,
                        UseKind::Const => RefKind::Const,
                    };
                    let fqn = name_text(&item.name).trim_start_matches('\\').to_owned();
                    self.name_refs.push(NameRef {
                        kind,
                        name: Name {
                            kind: php_ast::NameKind::FullyQualified,
                            text: fqn.into_bytes(),
                            span: item.name_span,
                        },
                        ctx: self.ctx as u32,
                    });
                }
            }
        }
    }

    fn exprs(&mut self, exprs: &[Expr]) {
        for expr in exprs {
            self.expr(expr);
        }
    }

    // ---- declarations ----

    fn declare_function(&mut self, decl: &FuncDecl) {
        self.attrs(&decl.attrs);
        let name = bytes_str(&decl.name);
        let fqn = self.qualify(&name);
        let index = self.push_function_decl(
            DeclKind::Function,
            &name,
            fqn,
            None,
            decl.name_span,
            decl.span,
            &decl.params,
            &decl.return_type,
            decl.doc.as_deref(),
            String::new(),
        );
        if let Some(ty) = &decl.return_type {
            self.ty(ty);
        }
        let saved_scope = self.scope;
        self.push_scope(ScopeKind::Function, false, Vec::new());

        let saved_function = self.function;
        let saved_class = self.class.take();
        self.function = Some(index);
        self.params(&decl.params);
        self.stmts(&decl.body);
        self.function = saved_function;
        self.class = saved_class;
        self.pop_scope(saved_scope);
    }

    #[allow(clippy::too_many_arguments)] // mirrors the declaration fields one to one
    fn push_function_decl(
        &mut self,
        kind: DeclKind,
        name: &str,
        fqn: String,
        container: Option<String>,
        name_span: Span,
        span: Span,
        params: &[Param],
        return_type: &Option<Type>,
        doc: Option<&[u8]>,
        modifiers: String,
    ) -> usize {
        let rendered_params = self.render_params(params);
        let ret = return_type
            .as_ref()
            .map(|ty| format!(": {}", render_type(ty)))
            .unwrap_or_default();
        let index = self.decls.len();
        self.decls.push(Decl {
            kind,
            name: name.to_owned(),
            fqn,
            container,
            name_span,
            span,
            line: self.line(name_span.start),
            detail: format!("{modifiers}function {name}{rendered_params}{ret}"),
            doc: clean_doc(doc),
            params: params.iter().map(|param| self.param_info(param)).collect(),
            return_type: return_type.as_ref().map(render_type),
            type_text: None,
            ctx: self.ctx as u32,
        });
        index
    }

    fn declare_class(&mut self, decl: &ClassDecl) {
        self.attrs(&decl.attrs);
        let Some(name_bytes) = &decl.name else {
            // Anonymous class: analyse the members, but there is nothing to name.
            let saved_class = self.class.take();
            for member in &decl.members {
                self.member(member, None);
            }
            self.class = saved_class;
            return;
        };
        let name = bytes_str(name_bytes);
        let fqn = self.contexts[self.ctx].class_name(&Name {
            kind: php_ast::NameKind::Unqualified,
            text: name_bytes.clone(),
            span: decl.name_span,
        });
        let kind = match decl.kind {
            ClassKind::Class => DeclKind::Class,
            ClassKind::Interface => DeclKind::Interface,
            ClassKind::Trait => DeclKind::Trait,
            ClassKind::Enum => DeclKind::Enum,
        };

        let mut header = match decl.kind {
            ClassKind::Class => "class",
            ClassKind::Interface => "interface",
            ClassKind::Trait => "trait",
            ClassKind::Enum => "enum",
        }
        .to_owned();
        if decl.is_abstract {
            header = format!("abstract {header}");
        }
        if decl.is_final {
            header = format!("final {header}");
        }
        if decl.readonly {
            header = format!("readonly {header}");
        }
        if !decl.extends.is_empty() {
            let names: Vec<&str> = decl.extends.iter().map(name_text).collect();
            header.push_str(&format!(" extends {}", names.join(", ")));
        }
        if !decl.implements.is_empty() {
            let names: Vec<&str> = decl.implements.iter().map(name_text).collect();
            header.push_str(&format!(" implements {}", names.join(", ")));
        }

        let container = fqn.to_lowercase();
        if decl.attrs.iter().any(|attr| {
            name_text(&attr.name)
                .trim_start_matches('\\')
                .eq_ignore_ascii_case("AllowDynamicProperties")
        }) {
            self.dynamic_classes.push(container.clone());
        }
        self.decls.push(Decl {
            kind,
            name,
            fqn: fqn.clone(),
            container: None,
            name_span: decl.name_span,
            span: decl.span,
            line: decl.line,
            detail: header,
            doc: clean_doc(decl.doc.as_deref()),
            params: Vec::new(),
            return_type: None,
            type_text: decl.backing_type.as_ref().map(render_type),
            ctx: self.ctx as u32,
        });

        for parent in &decl.extends {
            let resolved = self.contexts[self.ctx].class_name(parent);
            self.heritage.push(Heritage {
                child: container.clone(),
                parent: resolved.to_lowercase(),
                kind: HeritageKind::Extends,
            });
            self.class_ref(parent);
        }
        for parent in &decl.implements {
            let resolved = self.contexts[self.ctx].class_name(parent);
            self.heritage.push(Heritage {
                child: container.clone(),
                parent: resolved.to_lowercase(),
                kind: HeritageKind::Implements,
            });
            self.class_ref(parent);
        }

        let saved_class = self.class.replace(fqn.clone());
        for member in &decl.members {
            self.member(member, Some(&fqn));
        }
        self.class = saved_class;
    }

    fn member(&mut self, member: &Member, class: Option<&str>) {
        match member {
            Member::Properties {
                attrs,
                modifiers,
                ty,
                props,
            } => {
                self.attrs(attrs);
                if let Some(ty) = ty {
                    self.ty(ty);
                }
                for prop in props {
                    self.declare_property(prop, class, modifiers, ty);
                }
            }
            Member::Consts {
                attrs,
                modifiers,
                ty,
                consts,
            } => {
                self.attrs(attrs);
                if let Some(ty) = ty {
                    self.ty(ty);
                }
                for constant in consts {
                    self.expr(&constant.value);
                    let Some(class) = class else { break };
                    let name = bytes_str(&constant.name);
                    self.decls.push(Decl {
                        kind: DeclKind::ClassConst,
                        fqn: member_fqn(class, &name),
                        name: name.clone(),
                        container: Some(class.to_lowercase()),
                        name_span: constant.name_span,
                        span: constant.span,
                        line: self.line(constant.name_span.start),
                        detail: format!(
                            "{}const {}{}",
                            modifier_text(modifiers, ""),
                            ty.as_ref()
                                .map(|ty| format!("{} ", render_type(ty)))
                                .unwrap_or_default(),
                            name,
                        ),
                        doc: clean_doc(constant.doc.as_deref()),
                        params: Vec::new(),
                        return_type: None,
                        type_text: ty.as_ref().map(render_type),
                        ctx: self.ctx as u32,
                    });
                }
            }
            Member::Method(method) => self.declare_method(method, class),
            Member::UseTrait {
                traits,
                adaptations,
                ..
            } => {
                for name in traits {
                    let resolved = self.contexts[self.ctx].class_name(name);
                    if let Some(class) = class {
                        self.heritage.push(Heritage {
                            child: class.to_lowercase(),
                            parent: resolved.to_lowercase(),
                            kind: HeritageKind::UsesTrait,
                        });
                    }
                    self.class_ref(name);
                }
                for adaptation in adaptations {
                    self.adaptation(adaptation);
                }
            }
            Member::EnumCase {
                attrs,
                name,
                value,
                name_span,
                span,
                doc,
                ..
            } => {
                self.attrs(attrs);
                if let Some(value) = value {
                    self.expr(value);
                }
                if let Some(class) = class {
                    let name = bytes_str(name);
                    self.decls.push(Decl {
                        kind: DeclKind::EnumCase,
                        fqn: member_fqn(class, &name),
                        name: name.clone(),
                        container: Some(class.to_lowercase()),
                        name_span: *name_span,
                        span: *span,
                        line: self.line(name_span.start),
                        detail: format!("case {name}"),
                        doc: clean_doc(doc.as_deref()),
                        params: Vec::new(),
                        return_type: None,
                        type_text: None,
                        ctx: self.ctx as u32,
                    });
                }
            }
        }
    }

    fn declare_property(
        &mut self,
        prop: &PropDecl,
        class: Option<&str>,
        modifiers: &Modifiers,
        ty: &Option<Type>,
    ) {
        if let Some(default) = &prop.default {
            self.expr(default);
        }
        if let Some(hooks) = &prop.hooks {
            for hook in hooks {
                self.attrs(&hook.attrs);
                for param in hook.params.iter().flatten() {
                    self.params(std::slice::from_ref(param));
                }
                match &hook.body {
                    HookBody::None => {}
                    HookBody::Block(body) => self.stmts(body),
                    HookBody::Short(expr) => self.expr(expr),
                }
            }
        }
        let Some(class) = class else { return };
        let name = bytes_str(&prop.name);
        let type_text = ty.as_ref().map(render_type);
        self.decls.push(Decl {
            kind: DeclKind::Property,
            fqn: member_fqn(class, &name),
            name: name.clone(),
            container: Some(class.to_lowercase()),
            name_span: prop.name_span,
            span: prop.span,
            line: prop.line,
            detail: format!(
                "{}{}${name}",
                modifier_text(modifiers, ""),
                type_text
                    .as_ref()
                    .map(|ty| format!("{ty} "))
                    .unwrap_or_default()
            ),
            doc: clean_doc(prop.doc.as_deref()),
            params: Vec::new(),
            return_type: None,
            type_text,
            ctx: self.ctx as u32,
        });
    }

    fn declare_method(&mut self, method: &Method, class: Option<&str>) {
        self.attrs(&method.attrs);
        let name = bytes_str(&method.name);
        let (kind, fqn, container) = match class {
            Some(class) => (
                DeclKind::Method,
                member_fqn(class, &name.to_lowercase()),
                Some(class.to_lowercase()),
            ),
            None => (DeclKind::Function, name.clone(), None),
        };
        let modifiers = modifier_text(&method.modifiers, "");
        if name.eq_ignore_ascii_case("__construct") {
            if let Some(class) = class {
                self.declare_promoted(&method.params, class);
            }
        }
        let index = self.push_function_decl(
            kind,
            &name,
            fqn,
            container,
            method.name_span,
            method.span,
            &method.params,
            &method.return_type,
            method.doc.as_deref(),
            modifiers,
        );
        if let Some(ty) = &method.return_type {
            self.ty(ty);
        }
        let saved_scope = self.scope;
        self.push_scope(ScopeKind::Method, false, Vec::new());

        let saved_function = self.function;
        self.function = Some(index);
        self.params(&method.params);
        if let Some(body) = &method.body {
            self.stmts(body);
        }
        self.function = saved_function;
        self.pop_scope(saved_scope);
    }

    /// A promoted constructor parameter is also a property; without a
    /// declaration here `$this->name` in the constructor looks undefined.
    fn declare_promoted(&mut self, params: &[Param], class: &str) {
        for param in params {
            let modifiers = &param.modifiers;
            if !(modifiers.public
                || modifiers.protected
                || modifiers.private
                || modifiers.public_set
                || modifiers.protected_set
                || modifiers.private_set
                || modifiers.readonly)
            {
                continue;
            }
            let name = bytes_str(&param.name);
            let type_text = param.ty.as_ref().map(render_type);
            self.decls.push(Decl {
                kind: DeclKind::Property,
                fqn: member_fqn(class, &name),
                name: name.clone(),
                container: Some(class.to_lowercase()),
                name_span: param.name_span,
                span: param.span,
                line: param.line,
                detail: format!(
                    "{}{}${name}",
                    modifier_text(modifiers, ""),
                    type_text
                        .as_ref()
                        .map(|ty| format!("{ty} "))
                        .unwrap_or_default()
                ),
                doc: clean_doc(param.doc.as_deref()),
                params: Vec::new(),
                return_type: None,
                type_text,
                ctx: self.ctx as u32,
            });
        }
    }

    fn params(&mut self, params: &[Param]) {
        for param in params {
            self.attrs(&param.attrs);
            self.declare(&bytes_str(&param.name));
            self.var(&param.name, param.name_span, true);
            if let Some(ty) = &param.ty {
                self.ty(ty);
                let ty = self.param_type(ty);
                self.push_value(&param.name, ty, param.name_span.start);
            } else if let Some(ty) = self.doc_param_type(&bytes_str(&param.name)) {
                self.push_value(&param.name, ty, param.name_span.start);
            }
            if let Some(default) = &param.default {
                self.expr(default);
            }
            if let Some(hooks) = &param.hooks {
                for hook in hooks {
                    self.attrs(&hook.attrs);
                    for param in hook.params.iter().flatten() {
                        self.params(std::slice::from_ref(param));
                    }
                    match &hook.body {
                        HookBody::None => {}
                        HookBody::Block(body) => self.stmts(body),
                        HookBody::Short(expr) => self.expr(expr),
                    }
                }
            }
        }
    }

    fn param_info(&self, param: &Param) -> ParamInfo {
        ParamInfo {
            name: bytes_str(&param.name),
            type_text: param.ty.as_ref().map(render_type),
            default: param.default.as_ref().map(|expr| self.slice(expr.span)),
            by_ref: param.by_ref,
            variadic: param.variadic,
        }
    }

    fn render_params(&self, params: &[Param]) -> String {
        let parts: Vec<String> = params
            .iter()
            .map(|param| {
                let info = self.param_info(param);
                let mut text = String::new();
                if let Some(ty) = &info.type_text {
                    text.push_str(ty);
                    text.push(' ');
                }
                if info.by_ref {
                    text.push('&');
                }
                if info.variadic {
                    text.push_str("...");
                }
                text.push('$');
                text.push_str(&info.name);
                if let Some(default) = &info.default {
                    text.push_str(" = ");
                    text.push_str(default);
                }
                text
            })
            .collect();
        format!("({})", parts.join(", "))
    }

    fn adaptation(&mut self, adaptation: &TraitAdaptation) {
        match adaptation {
            TraitAdaptation::Precedence {
                trait_name,
                method,
                instead_of,
                name_span,
                ..
            } => {
                self.class_ref(trait_name);
                let receiver = self.class_receiver(trait_name);
                self.member_refs.push(MemberRef {
                    kind: MemberKind::Method,
                    name: bytes_str(method),
                    span: *name_span,
                    receiver,
                    enclosing_class: self.class.clone(),
                    enclosing: self.function,
                    ctx: self.ctx as u32,
                });
                for name in instead_of {
                    self.class_ref(name);
                }
            }
            TraitAdaptation::Alias {
                trait_name,
                method,
                name_span,
                ..
            } => {
                let receiver = match trait_name {
                    Some(name) => {
                        self.class_ref(name);
                        self.class_receiver(name)
                    }
                    None => self
                        .class
                        .as_ref()
                        .map(|class| Receiver::Class(class.clone()))
                        .unwrap_or(Receiver::Unknown),
                };
                self.member_refs.push(MemberRef {
                    kind: MemberKind::Method,
                    name: bytes_str(method),
                    span: *name_span,
                    receiver,
                    enclosing_class: self.class.clone(),
                    enclosing: self.function,
                    ctx: self.ctx as u32,
                });
            }
        }
    }

    // ---- expressions ----

    fn expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Magic(_) => {}
            ExprKind::Var(name) => self.var(name, expr.span, false),
            ExprKind::Encaps(parts) | ExprKind::ShellExec(parts) => {
                for part in parts {
                    match part {
                        EncapsPart::Lit(_) => {}
                        EncapsPart::Expr(expr) | EncapsPart::DollarCurly(expr, _) => {
                            self.expr(expr);
                        }
                    }
                }
            }
            ExprKind::Array(_, items) => {
                for item in items.iter().flatten() {
                    self.array_item(item);
                }
            }
            ExprKind::Const(name) => {
                self.name_refs.push(NameRef {
                    kind: RefKind::Const,
                    name: name.clone(),
                    ctx: self.ctx as u32,
                });
            }
            ExprKind::VarVar(inner) => self.expr(inner),
            ExprKind::Dim(base, index) => {
                self.expr(base);
                if let Some(index) = index {
                    self.expr(index);
                }
            }
            ExprKind::Prop(receiver, member) | ExprKind::NullsafeProp(receiver, member) => {
                self.expr(receiver);
                self.member_access(receiver, member, MemberKind::Property, &None);
            }
            ExprKind::StaticProp(class, name) => {
                // `Foo::$bar` is a property fetch, not a variable read. Zend
                // parses the `$bar` as a simple variable expression; record it
                // as a member reference so navigation and diagnostics see it.
                self.expr(class);
                if let ExprKind::Var(var) = &name.kind {
                    let member = MemberName::Ident(var.clone());
                    self.member_access(class, &member, MemberKind::Property, &None);
                } else {
                    self.expr(name);
                }
            }
            ExprKind::ClassConst(class, member) => {
                self.expr(class);
                if member_name(member) != b"class" {
                    self.member_access(class, member, MemberKind::ClassConst, &None);
                }
            }
            ExprKind::Call(callee, args) => {
                if let ExprKind::Name(name) = &callee.kind {
                    // Arguments first: their assignment targets must be
                    // visible to the argument types recorded below.
                    self.args(args);
                    self.name_refs.push(NameRef {
                        kind: RefKind::Function,
                        name: name.clone(),
                        ctx: self.ctx as u32,
                    });
                    let call_args = self.call_args(args);
                    self.calls.push(CallSite {
                        target: CallTarget::Function(name.clone()),
                        span: name.span,
                        enclosing: self.function,
                        scope: self.scope,
                        args: call_args,
                        enclosing_class: self.class.clone(),
                        ctx: self.ctx as u32,
                    });
                } else {
                    self.expr(callee);
                    self.args(args);
                }
            }
            ExprKind::MethodCall(receiver, member, args)
            | ExprKind::NullsafeMethodCall(receiver, member, args) => {
                self.expr(receiver);
                self.args(args);
                self.member_access(receiver, member, MemberKind::Method, args);
            }
            ExprKind::StaticCall(class, member, args) => {
                self.expr(class);
                self.args(args);
                self.member_access(class, member, MemberKind::Method, args);
            }
            ExprKind::New(class, args) => {
                self.expr(class);
                self.args(args);
                self.constructor_call(class, args);
            }
            ExprKind::NewAnon(decl, args) => {
                self.args(args);
                let saved_class = self.class.take();
                for member in &decl.members {
                    self.member(member, None);
                }
                self.class = saved_class;
            }
            ExprKind::Name(name) => self.class_ref(name),
            ExprKind::Assign(left, right) => {
                // The value exists only once the right side has been
                // evaluated, so `$x = $x + 1` still reads an undefined `$x`.
                self.assign_target(left, right.span.end);
                self.expr(right);
                if let ExprKind::Var(var) = &left.kind {
                    // A preceding `/** @var T */` refines the inferred type.
                    let documented = self.doc_before(left.span.start).and_then(|doc| {
                        let text = docblock::parse(&doc).var?;
                        self.doc_type(&text, &self.contexts[self.ctx])
                    });
                    let ty = documented.unwrap_or_else(|| self.value_type(right));
                    self.push_value(var, ty, right.span.end);
                    if let Some(ret) = self.closure_return_type(right) {
                        self.callable_returns.push(ValueAssign {
                            var: bytes_str(var),
                            ty: ret,
                            function: self.function,
                            scope: self.scope,
                            at: right.span.end,
                        });
                    }
                }
            }
            ExprKind::AssignRef(left, right) => {
                self.assign_target(left, right.span.end);
                // `$x = &$y` creates an undefined `$y`.
                self.guard += 1;
                self.expr(right);
                self.guard -= 1;
            }
            ExprKind::AssignOp(op, left, right) => {
                // `$x .= y` reads `$x` before the write takes effect.
                self.expr(left);
                self.assign_target(left, right.span.end);
                self.expr(right);
                if let ExprKind::Var(var) = &left.kind {
                    let ty = match op {
                        BinOp::Concat => TypeRef::Scalar("string"),
                        _ => TypeRef::Union(vec![TypeRef::Scalar("int"), TypeRef::Scalar("float")]),
                    };
                    self.push_value(var, ty, right.span.end);
                }
            }
            ExprKind::AssignCoalesce(left, right) => {
                let previous = match &left.kind {
                    ExprKind::Var(var) => self.var_type(var, left.span.start),
                    _ => TypeRef::Unknown,
                };
                // `??=` defines the target and, like `??`, tolerates an
                // undefined read on the left.
                self.guard += 1;
                self.assign_target(left, right.span.end);
                self.guard -= 1;
                self.expr(right);
                if let ExprKind::Var(var) = &left.kind {
                    let ty = union(previous, self.value_type(right));
                    self.push_value(var, ty, right.span.end);
                }
            }
            ExprKind::Coalesce(left, right) => {
                self.guard += 1;
                self.expr(left);
                self.guard -= 1;
                self.expr(right);
            }
            ExprKind::Binary(_, left, right)
            | ExprKind::And(left, right)
            | ExprKind::Or(left, right)
            | ExprKind::Pipe(left, right) => {
                self.expr(left);
                self.expr(right);
            }
            ExprKind::Unary(_, inner)
            | ExprKind::Cast(_, inner)
            | ExprKind::VoidCast(inner)
            | ExprKind::Clone(inner)
            | ExprKind::Print(inner)
            | ExprKind::Throw(inner)
            | ExprKind::Include(_, inner)
            | ExprKind::YieldFrom(inner)
            | ExprKind::Parenthesized(inner) => self.expr(inner),
            ExprKind::Silence(inner) | ExprKind::Empty(inner) => {
                self.guard += 1;
                self.expr(inner);
                self.guard -= 1;
            }
            ExprKind::PreInc(inner)
            | ExprKind::PreDec(inner)
            | ExprKind::PostInc(inner)
            | ExprKind::PostDec(inner) => {
                // `$x++` reads the old value before writing the new one.
                self.expr(inner);
                self.assign_target(inner, expr.span.end);
            }
            ExprKind::Conditional(cond, then, els) => {
                self.expr(cond);
                if let Some(then) = then {
                    self.expr(then);
                }
                self.expr(els);
            }
            ExprKind::Instanceof(value, class) => {
                self.expr(value);
                self.expr(class);
            }
            ExprKind::CloneWith(args) => {
                for arg in args {
                    self.expr(&arg.value);
                }
            }
            ExprKind::Exit(value) => {
                if let Some(value) = value {
                    self.expr(value);
                }
            }
            ExprKind::Isset(exprs) => {
                self.guard += 1;
                self.exprs(exprs);
                self.guard -= 1;
            }
            ExprKind::Yield(key, value) => {
                if let Some(key) = key {
                    self.expr(key);
                }
                if let Some(value) = value {
                    self.expr(value);
                }
            }
            ExprKind::Match(subject, arms) => {
                self.expr(subject);
                for arm in arms {
                    if let Some(conds) = &arm.conds {
                        self.exprs(conds);
                    }
                    self.expr(&arm.body);
                }
            }
            ExprKind::Closure(closure) => self.closure(closure),
            ExprKind::ArrowFn(arrow) => {
                self.attrs(&arrow.attrs);
                if let Some(ty) = &arrow.return_type {
                    self.ty(ty);
                }
                let saved_scope = self.scope;
                self.push_scope(ScopeKind::ArrowFn, true, Vec::new());
                self.params(&arrow.params);
                self.expr(&arrow.body);
                self.pop_scope(saved_scope);
            }
        }
    }

    fn closure(&mut self, closure: &Closure) {
        self.attrs(&closure.attrs);
        let saved_scope = self.scope;
        let captures = closure
            .uses
            .iter()
            .map(|capture| bytes_str(&capture.name))
            .collect();
        self.push_scope(ScopeKind::Closure, false, captures);
        if let Some(ty) = &closure.return_type {
            self.ty(ty);
        }
        for capture in &closure.uses {
            // The capture occurrence belongs to the closure scope so
            // `binding_scope` resolves it to the captured outer variable.
            // It also defines the closure-local: `use ($x)` initializes that
            // binding when the closure is created, so a read inside the body
            // never needs an outer assignment to be considered defined.
            self.var_at(
                &capture.name,
                capture.name_span,
                true,
                capture.name_span.start,
            );
        }
        self.params(&closure.params);
        let saved_function = self.function;
        self.function = None;
        self.stmts(&closure.body);
        self.function = saved_function;
        self.pop_scope(saved_scope);
    }

    fn array_item(&mut self, item: &ArrayItem) {
        if let Some(key) = &item.key {
            self.expr(key);
        }
        self.expr(&item.value);
    }

    fn args(&mut self, args: &Option<Vec<Arg>>) {
        for arg in args.iter().flatten() {
            self.expr(&arg.value);
        }
    }

    /// The arguments a call-site check can use: plain variables (which a
    /// by-ref parameter may define) and `new Foo` classes.
    fn call_args(&self, args: &Option<Vec<Arg>>) -> Vec<CallArg> {
        args.iter()
            .flatten()
            .enumerate()
            .map(|(index, arg)| CallArg {
                index: index as u32,
                name: arg.name.as_deref().map(bytes_str),
                span: arg.span,
                unpack: arg.unpack,
                var: match &arg.value.kind {
                    ExprKind::Var(name) => Some(bytes_str(name)),
                    _ => None,
                },
                ty: self.value_type(&arg.value),
                numeric_string: numeric_string_literal(&arg.value),
            })
            .collect()
    }

    /// Records `expr->member` / `Class::member`.
    fn member_access(
        &mut self,
        receiver_expr: &Expr,
        member: &MemberName,
        kind: MemberKind,
        args: &Option<Vec<Arg>>,
    ) {
        let name = bytes_str(member_name(member));
        let span = match member {
            MemberName::Ident(_) => self.member_span(receiver_expr.span.end, member_name(member)),
            MemberName::Expr(expr) => expr.span,
        };
        if let MemberName::Expr(expr) = member {
            self.expr(expr);
        }
        self.member_refs.push(MemberRef {
            kind,
            name: name.clone(),
            span,
            receiver: self.receiver_of(receiver_expr),
            enclosing_class: self.class.clone(),
            enclosing: self.function,
            ctx: self.ctx as u32,
        });
        if kind == MemberKind::Method {
            self.calls.push(CallSite {
                target: CallTarget::Method {
                    receiver: self.receiver_of(receiver_expr),
                    name,
                },
                span,
                enclosing: self.function,
                scope: self.scope,
                args: self.call_args(args),
                enclosing_class: self.class.clone(),
                ctx: self.ctx as u32,
            });
        }
    }

    /// Records assignment targets: the variable itself plus `list()` slots.
    /// `at` is where the written value becomes visible.
    fn assign_target(&mut self, expr: &Expr, at: u32) {
        match &expr.kind {
            ExprKind::Var(name) => {
                self.var_at(name, expr.span, true, at);
                let name = bytes_str(name);
                self.declare(&name);
            }
            ExprKind::Array(_, items) => {
                for item in items.iter().flatten() {
                    self.assign_target(&item.value, at);
                }
            }
            ExprKind::Dim(base, index) => {
                // Assigning to a dimension creates an undefined base array.
                self.guard += 1;
                self.expr(base);
                self.guard -= 1;
                if let Some(index) = index {
                    self.expr(index);
                }
            }
            _ => self.expr(expr),
        }
    }

    /// The type an expression is known to produce. Unknown is never reported,
    /// so anything this cannot prove stays `Unknown`.
    fn value_type(&self, expr: &Expr) -> TypeRef {
        let scalar = |name| TypeRef::Scalar(name);
        match &expr.kind {
            ExprKind::Int(_) => scalar("int"),
            ExprKind::Float(_) => scalar("float"),
            ExprKind::Str(_) | ExprKind::Encaps(_) | ExprKind::ShellExec(_) => scalar("string"),
            ExprKind::Magic(php_ast::MagicConst::Line) => scalar("int"),
            ExprKind::Magic(_) => scalar("string"),
            ExprKind::Array(..) => scalar("array"),
            ExprKind::Const(name) => match name_text(name).to_ascii_lowercase().as_str() {
                "true" => scalar("true"),
                "false" => scalar("false"),
                "null" => scalar("null"),
                _ => TypeRef::Unknown,
            },
            ExprKind::New(class, _) => match &class.kind {
                ExprKind::Name(name) => TypeRef::Class(self.contexts[self.ctx].class_name(name)),
                _ => TypeRef::Unknown,
            },
            // A declared return type in the same file is enough for member
            // lookup and argument checks. Calls into other files stay Unknown.
            ExprKind::Call(callee, _) => match &callee.kind {
                ExprKind::Name(name) => {
                    let candidates = self.contexts[self.ctx].function_candidates(name);
                    self.decls
                        .iter()
                        .find(|decl| {
                            decl.kind == DeclKind::Function
                                && candidates
                                    .iter()
                                    .any(|fqn| fqn.eq_ignore_ascii_case(&decl.fqn))
                        })
                        .and_then(|decl| {
                            let ctx = self.contexts.get(decl.ctx as usize)?;
                            if let Some(text) = decl.return_type.as_deref() {
                                return Some(call_return_type(text, ctx, None, None));
                            }
                            let text = docblock::parse(decl.doc.as_deref()?).return_type?;
                            self.doc_type(&text, ctx)
                        })
                        .or_else(|| {
                            let ctx = &self.contexts[self.ctx];
                            ctx.function_candidates(name)
                                .iter()
                                .find_map(|fqn| builtins::function(fqn))
                                .and_then(|function| function.return_type)
                                .map(|text| call_return_type(text, ctx, None, None))
                        })
                        .unwrap_or(TypeRef::Unknown)
                }
                ExprKind::Var(name) => self.callable_return_at(name, expr.span.start),
                ExprKind::Parenthesized(inner) | ExprKind::Silence(inner) => {
                    self.closure_return_type(inner).unwrap_or(TypeRef::Unknown)
                }
                _ => self.closure_return_type(callee).unwrap_or(TypeRef::Unknown),
            },
            ExprKind::MethodCall(receiver, member, _)
            | ExprKind::NullsafeMethodCall(receiver, member, _)
            | ExprKind::StaticCall(receiver, member, _) => {
                self.member_return_type(receiver, member, expr.span.start)
            }
            ExprKind::Prop(receiver, member) | ExprKind::NullsafeProp(receiver, member) => {
                self.member_value_type(receiver, member, expr.span.start)
            }
            ExprKind::StaticProp(receiver, name) => {
                let member = match &name.kind {
                    ExprKind::Var(ident) => MemberName::Ident(ident.clone()),
                    _ => return TypeRef::Unknown,
                };
                self.member_value_type(receiver, &member, expr.span.start)
            }
            ExprKind::Parenthesized(inner) | ExprKind::Silence(inner) | ExprKind::Clone(inner) => {
                self.value_type(inner)
            }
            ExprKind::Cast(kind, _) => scalar(match kind {
                php_ast::CastKind::Int => "int",
                php_ast::CastKind::Float => "float",
                php_ast::CastKind::String => "string",
                php_ast::CastKind::Array => "array",
                php_ast::CastKind::Object => "object",
                php_ast::CastKind::Bool => "bool",
                php_ast::CastKind::Null => "null",
                php_ast::CastKind::NonCanonical(canon) => match canon {
                    php_ast::CanonCast::Int => "int",
                    php_ast::CanonCast::Float => "float",
                    php_ast::CanonCast::String => "string",
                    php_ast::CanonCast::Bool => "bool",
                },
            }),
            ExprKind::Binary(op, left, right) => match op {
                BinOp::Concat => scalar("string"),
                BinOp::Mod
                | BinOp::Sl
                | BinOp::Sr
                | BinOp::BitAnd
                | BinOp::BitOr
                | BinOp::BitXor => scalar("int"),
                BinOp::Identical
                | BinOp::NotIdentical
                | BinOp::Equal
                | BinOp::NotEqual
                | BinOp::Smaller
                | BinOp::SmallerOrEqual
                | BinOp::Greater
                | BinOp::GreaterOrEqual
                | BinOp::Spaceship
                | BinOp::BoolXor => scalar("bool"),
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Pow => {
                    let left = self.value_type(left);
                    let right = self.value_type(right);
                    // PHP keeps int arithmetic on int operands; division may
                    // still produce a float when it does not divide evenly.
                    let ints = |ty: &TypeRef| matches!(ty, TypeRef::Scalar("int"));
                    match (ints(&left), ints(&right)) {
                        (true, true) if !matches!(op, BinOp::Div) => scalar("int"),
                        (true, true) => union(scalar("int"), scalar("float")),
                        _ if matches!(left, TypeRef::Scalar("float"))
                            || matches!(right, TypeRef::Scalar("float")) =>
                        {
                            scalar("float")
                        }
                        _ => union(scalar("int"), scalar("float")),
                    }
                }
            },
            ExprKind::Unary(op, inner) => match op {
                php_ast::UnaryOp::BoolNot => scalar("bool"),
                php_ast::UnaryOp::BitNot => scalar("int"),
                php_ast::UnaryOp::Plus | php_ast::UnaryOp::Minus => {
                    let ty = self.value_type(inner);
                    if matches!(ty, TypeRef::Scalar("int")) {
                        scalar("int")
                    } else if matches!(ty, TypeRef::Scalar("float")) {
                        scalar("float")
                    } else {
                        union(scalar("int"), scalar("float"))
                    }
                }
            },
            ExprKind::And(..) | ExprKind::Or(..) | ExprKind::Instanceof(..) => scalar("bool"),
            ExprKind::Isset(_) | ExprKind::Empty(_) => scalar("bool"),
            ExprKind::Print(_) => scalar("int"),
            ExprKind::Coalesce(left, right) => union(self.value_type(left), self.value_type(right)),
            ExprKind::Match(_, arms) => arms
                .iter()
                .map(|arm| self.value_type(&arm.body))
                .reduce(union)
                .unwrap_or(TypeRef::Unknown),
            ExprKind::Conditional(cond, then, els) => union(
                match then {
                    Some(then) => self.value_type(then),
                    None => self.value_type(cond),
                },
                self.value_type(els),
            ),
            ExprKind::Assign(_, right) => self.value_type(right),
            ExprKind::AssignOp(op, _, right) => match op {
                BinOp::Concat => scalar("string"),
                _ => union(
                    self.value_type(right),
                    union(scalar("int"), scalar("float")),
                ),
            },
            ExprKind::AssignCoalesce(left, right) => {
                union(self.value_type(left), self.value_type(right))
            }
            ExprKind::Var(name) => self.var_type(name, expr.span.start),
            _ => TypeRef::Unknown,
        }
    }

    /// The return type of the closure bound to `$name` before `at`.
    fn callable_return_at(&self, name: &[u8], at: u32) -> TypeRef {
        let name = bytes_str(name);
        let binding = binding_scope(&self.scopes, self.scope, &name);
        self.callable_returns
            .iter()
            .filter(|assign| {
                assign.var == name
                    && assign.at <= at
                    && binding_scope(&self.scopes, assign.scope, &name) == binding
            })
            .next_back()
            .map(|assign| assign.ty.clone())
            .unwrap_or(TypeRef::Unknown)
    }

    /// The type of `$name` as visible at `at`: the last assignment written
    /// before it in the variable's binding scope.
    fn var_type(&self, name: &[u8], at: u32) -> TypeRef {
        let name = bytes_str(name);
        let binding = binding_scope(&self.scopes, self.scope, &name);
        let mut best: Option<&ValueAssign> = None;
        for assign in &self.assignments {
            if assign.var != name
                || assign.at > at
                || binding_scope(&self.scopes, assign.scope, &name) != binding
            {
                continue;
            }
            if best.is_none_or(|best| assign.at >= best.at) {
                best = Some(assign);
            }
        }
        best.map(|assign| assign.ty.clone())
            .unwrap_or(TypeRef::Unknown)
    }

    fn constructor_call(&mut self, class_expr: &Expr, args: &Option<Vec<Arg>>) {
        let ExprKind::Name(name) = &class_expr.kind else {
            return;
        };
        let class = self.contexts[self.ctx].class_name(name);
        let call_args = self.call_args(args);
        self.calls.push(CallSite {
            target: CallTarget::Constructor { class },
            span: name.span,
            enclosing: self.function,
            scope: self.scope,
            args: call_args,
            enclosing_class: self.class.clone(),
            ctx: self.ctx as u32,
        });
    }

    /// Resolves a method call's declared return type. The receiver's class is
    /// inferred from assignments written before the call, so a chain like
    /// `$x = make(); $x->run();` sees the type written first.
    fn member_return_type(&self, receiver: &Expr, member: &MemberName, at: u32) -> TypeRef {
        let name = bytes_str(member_name(member));
        let Some(class) = self.local_receiver_class(&self.receiver_of(receiver), at) else {
            return TypeRef::Unknown;
        };
        let parent = self.parent_of(&class);
        for container in self.class_and_ancestors(&class) {
            if let Some(decl) = self.decls.iter().find(|decl| {
                decl.kind == DeclKind::Method
                    && decl.name.eq_ignore_ascii_case(&name)
                    && decl
                        .container
                        .as_deref()
                        .is_some_and(|owner| owner.eq_ignore_ascii_case(&container))
            }) {
                let Some(text) = decl.return_type.as_deref() else {
                    return TypeRef::Unknown;
                };
                let Some(ctx) = self.contexts.get(decl.ctx as usize) else {
                    return TypeRef::Unknown;
                };
                // `self`/`static` in the declaration means the runtime
                // receiver, including a subclass that inherits the method.
                return call_return_type(text, ctx, Some(&class), parent.as_deref());
            }
            if let Some(text) = builtins::class(&container)
                .and_then(|builtin| builtins::member(builtin, builtins::MemberKind::Method, &name))
                .and_then(|member| member.return_type)
            {
                return call_return_type(text, &self.contexts[0], Some(&class), parent.as_deref());
            }
        }
        TypeRef::Unknown
    }

    /// A typed property read carries the declared type at its declaration site.
    /// Promoted properties are ordinary property declarations here too.
    fn member_value_type(&self, receiver: &Expr, member: &MemberName, at: u32) -> TypeRef {
        let name = bytes_str(member_name(member));
        let Some(class) = self.local_receiver_class(&self.receiver_of(receiver), at) else {
            return TypeRef::Unknown;
        };
        for container in self.class_and_ancestors(&class) {
            let Some(decl) = self.decls.iter().find(|decl| {
                decl.kind == DeclKind::Property
                    && decl.name == name
                    && decl
                        .container
                        .as_deref()
                        .is_some_and(|owner| owner.eq_ignore_ascii_case(&container))
            }) else {
                continue;
            };
            let Some(text) = decl.type_text.as_deref() else {
                return TypeRef::Unknown;
            };
            let Some(ctx) = self.contexts.get(decl.ctx as usize) else {
                return TypeRef::Unknown;
            };
            // A property's `self` binds to the declaring class, unlike a
            // `static` return type, which binds to the runtime receiver.
            let owner = self
                .decls
                .iter()
                .find(|class| {
                    class.kind.is_class_like() && class.fqn.eq_ignore_ascii_case(&container)
                })
                .map(|class| class.fqn.as_str())
                .unwrap_or(&container);
            return types::parse_type_text(
                text,
                ctx,
                Some(owner),
                self.parent_of(owner).as_deref(),
            );
        }
        TypeRef::Unknown
    }

    /// The receiver's class and its nearest ancestors, as lowercase FQNs.
    fn class_and_ancestors(&self, class: &str) -> Vec<String> {
        let mut result = vec![class.to_lowercase()];
        let mut index = 0;
        while index < result.len() {
            let current = result[index].clone();
            for edge in &self.heritage {
                if edge.child.eq_ignore_ascii_case(&current) && !result.contains(&edge.parent) {
                    result.push(edge.parent.clone());
                }
            }
            if let Some(builtin) = builtins::class(&current) {
                for parent in builtin.extends.iter().chain(builtin.implements.iter()) {
                    let parent = (*parent).to_owned();
                    if !result.contains(&parent) {
                        result.push(parent);
                    }
                }
            }
            index += 1;
        }
        result
    }

    /// `self`/`static`/`parent` in a return type refer to the receiver's class,
    /// not the class of the file that happens to declare the method.
    fn local_receiver_class(&self, receiver: &Receiver, at: u32) -> Option<String> {
        match receiver {
            Receiver::This | Receiver::SelfType => self.class.clone(),
            Receiver::Parent => self.parent_of(self.class.as_deref()?),
            Receiver::Class(class) | Receiver::New(class) => Some(class.clone()),
            Receiver::Var(var) => types::class_of(&self.var_type(var.as_bytes(), at)),
            Receiver::Unknown => None,
        }
    }

    fn parent_of(&self, class: &str) -> Option<String> {
        let child = class.to_lowercase();
        self.heritage
            .iter()
            .find(|edge| edge.child == child && edge.kind == HeritageKind::Extends)
            .map(|edge| edge.parent.clone())
            .or_else(|| {
                builtins::class(class)
                    .and_then(|builtin| builtin.extends.first().map(|parent| (*parent).to_owned()))
            })
    }

    fn receiver_of(&self, expr: &Expr) -> Receiver {
        match &expr.kind {
            ExprKind::Parenthesized(inner) | ExprKind::Silence(inner) | ExprKind::Clone(inner) => {
                self.receiver_of(inner)
            }
            ExprKind::MethodCall(receiver, member, _)
            | ExprKind::NullsafeMethodCall(receiver, member, _)
            | ExprKind::StaticCall(receiver, member, _) => {
                let ty = self.member_return_type(receiver, member, expr.span.start);
                types::class_of(&ty)
                    .map(Receiver::Class)
                    .unwrap_or(Receiver::Unknown)
            }
            ExprKind::Var(name) if name == b"this" => Receiver::This,
            ExprKind::Name(name) => match name_text(name).to_lowercase().as_str() {
                "self" | "static" => Receiver::SelfType,
                "parent" => Receiver::Parent,
                _ => Receiver::Class(self.contexts[self.ctx].class_name(name)),
            },
            ExprKind::New(class, _) => match &class.kind {
                ExprKind::Name(name) => Receiver::New(self.contexts[self.ctx].class_name(name)),
                _ => Receiver::Unknown,
            },
            ExprKind::Var(name) => Receiver::Var(bytes_str(name)),
            _ => Receiver::Unknown,
        }
    }

    fn class_receiver(&self, name: &Name) -> Receiver {
        match name_text(name).to_lowercase().as_str() {
            "self" | "static" => Receiver::SelfType,
            "parent" => Receiver::Parent,
            _ => Receiver::Class(self.contexts[self.ctx].class_name(name)),
        }
    }

    fn class_ref(&mut self, name: &Name) {
        self.name_refs.push(NameRef {
            kind: RefKind::Class,
            name: name.clone(),
            ctx: self.ctx as u32,
        });
    }

    /// Attribute names resolve like class names; their arguments are constant
    /// expressions, so the usual expression walk covers class constants and
    /// nested attribute argument lists.
    fn attrs(&mut self, attrs: &[Attribute]) {
        for attr in attrs {
            self.class_ref(&attr.name);
            for arg in &attr.args {
                self.expr(&arg.value);
            }
        }
    }

    fn ty(&mut self, ty: &Type) {
        match ty {
            Type::Named(name) => {
                if !is_builtin_type(name_text(name)) {
                    self.class_ref(name);
                }
            }
            Type::Nullable(inner) => self.ty(inner),
            Type::Union(types) | Type::Intersection(types) => {
                for ty in types {
                    self.ty(ty);
                }
            }
        }
    }

    /// Finds the written member identifier token after the receiver.
    fn member_span(&self, after: u32, name: &[u8]) -> Span {
        let mut tokens = self
            .tokens
            .iter()
            .filter(|token| token.start >= after as usize && !token.is_trivia());
        match tokens.next().map(|token| token.kind) {
            Some(
                TokenKind::ObjectOperator
                | TokenKind::NullsafeObjectOperator
                | TokenKind::PaamayimNekudotayim,
            ) => {}
            _ => return Span::default(),
        }
        match tokens.next() {
            Some(token) => {
                // `Foo::$bar` writes the property with its `$`, unlike `->bar`.
                let written = token.text(self.src.as_bytes());
                let written = written.strip_prefix(b"$").unwrap_or(written);
                if written == name {
                    return Span {
                        start: token.start as u32,
                        end: token.end as u32,
                    };
                }
                Span::default()
            }
            _ => Span::default(),
        }
    }
}

fn namespace_name(name: Option<&Name>) -> String {
    name.map(|name| name_text(name).to_owned())
        .unwrap_or_default()
}

fn bytes_str(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// PHP's `is_numeric_string` for a literal: leading/trailing whitespace and
/// an optional sign are allowed, but `INF`, `NaN`, hex, underscores and
/// non-numeric trailing text are not. Rust's float parser accepts the first
/// two, so check the leading digit/sign/dot explicitly.
fn numeric_string_literal(expr: &Expr) -> bool {
    let ExprKind::Str(bytes) = &expr.kind else {
        return false;
    };
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let text = text.trim_matches(|c: char| c.is_ascii_whitespace());
    let body = text.strip_prefix(['+', '-']).unwrap_or(text);
    let starts_numeric = body
        .as_bytes()
        .first()
        .is_some_and(|first| first.is_ascii_digit() || *first == b'.');
    starts_numeric && text.parse::<f64>().is_ok()
}

/// A `void`/`never` return produces no value; using that result is an error,
/// but not an argument-type mismatch. Other types parse in the context where
/// the return type was written (`ctx` is global for builtins); `class`/`parent`
/// resolve `self`/`static`/`parent` in a method's return type.
fn call_return_type(
    text: &str,
    ctx: &NsContext,
    class: Option<&str>,
    parent: Option<&str>,
) -> TypeRef {
    if matches!(text.to_ascii_lowercase().as_str(), "void" | "never") {
        return TypeRef::Unknown;
    }
    types::parse_type_text(text, ctx, class, parent)
}

/// Joins two known types; an unknown side keeps the whole union unknown so a
/// partial inference never reports.
fn union(left: TypeRef, right: TypeRef) -> TypeRef {
    let mut parts = Vec::new();
    for ty in [left, right] {
        match ty {
            TypeRef::Unknown => return TypeRef::Unknown,
            TypeRef::Union(more) => parts.extend(more),
            other => parts.push(other),
        }
    }
    let mut unique = Vec::new();
    for part in parts {
        if !unique.contains(&part) {
            unique.push(part);
        }
    }
    match unique.len() {
        0 => TypeRef::Unknown,
        1 => unique.pop().unwrap_or_default(),
        _ => TypeRef::Union(unique),
    }
}

fn member_name(member: &MemberName) -> &[u8] {
    match member {
        MemberName::Ident(name) => name,
        MemberName::Expr(_) => b"",
    }
}

fn member_fqn(class: &str, name: &str) -> String {
    format!("{}::{name}", class.to_lowercase())
}

pub fn render_type(ty: &Type) -> String {
    match ty {
        // The kind decides resolution, so `\Foo` and `namespace\Foo` must keep
        // their prefix or the rendered text resolves to a different class.
        Type::Named(name) => match name.kind {
            php_ast::NameKind::FullyQualified => format!("\\{}", name_text(name)),
            php_ast::NameKind::Relative => format!("namespace\\{}", name_text(name)),
            php_ast::NameKind::Unqualified => name_text(name).to_owned(),
        },
        Type::Nullable(inner) => format!("?{}", render_type(inner)),
        Type::Union(types) => types
            .iter()
            .map(|ty| match ty {
                Type::Intersection(_) => format!("({})", render_type(ty)),
                _ => render_type(ty),
            })
            .collect::<Vec<_>>()
            .join("|"),
        Type::Intersection(types) => types.iter().map(render_type).collect::<Vec<_>>().join("&"),
    }
}

fn modifier_text(modifiers: &Modifiers, prefix: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if modifiers.is_final {
        parts.push("final");
    }
    if modifiers.is_abstract {
        parts.push("abstract");
    }
    if modifiers.public {
        parts.push("public");
    }
    if modifiers.protected {
        parts.push("protected");
    }
    if modifiers.private {
        parts.push("private");
    }
    if modifiers.is_static {
        parts.push("static");
    }
    if modifiers.readonly {
        parts.push("readonly");
    }
    let mut text = parts.join(" ");
    if !text.is_empty() {
        text.push(' ');
    }
    text.push_str(prefix);
    text
}

fn clean_doc(doc: Option<&[u8]>) -> Option<String> {
    let doc = doc?;
    let text = String::from_utf8_lossy(doc);
    let text = text
        .trim()
        .trim_start_matches("/**")
        .trim_end_matches("*/")
        .trim_end_matches('/')
        .trim_end_matches('/');
    let mut lines = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let line = line.strip_prefix('*').unwrap_or(line).trim();
        // `/** @generate-class-entries */` is parser metadata, not docs.
        if line.starts_with("@generate") {
            continue;
        }
        lines.push(line);
    }
    let cleaned = lines.join("\n").trim().to_owned();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn line_starts(src: &str) -> Vec<u32> {
    let mut starts = vec![0];
    for (i, byte) in src.bytes().enumerate() {
        if byte == b'\n' {
            starts.push((i + 1) as u32);
        }
    }
    starts
}
