//! Walks the AST and collects declarations and references.
//!
//! Local variable bindings and inferred types are deliberately not part of
//! this pass: this data is also all that is retained for closed files.

use php_ast::{
    Arg, ArrayItem, ClassDecl, ClassKind, Closure, EncapsPart, Expr, ExprKind, FuncDecl, HookBody,
    Member, MemberName, Method, Modifiers, Name, Param, PropDecl, Span, Stmt, StmtKind,
    TraitAdaptation, Type, UseKind,
};
use php_lexer::{Token, TokenKind};

use super::resolve::{NsContext, is_builtin_type, name_text};
use super::{
    CallSite, CallTarget, Decl, DeclKind, Heritage, HeritageKind, MemberKind, MemberRef, NameRef,
    ParamInfo, Receiver, RefKind, Scope, ScopeKind, VarAssign, VarOccurrence,
};

pub struct Symbols {
    pub contexts: Vec<NsContext>,
    pub decls: Vec<Decl>,
    pub name_refs: Vec<NameRef>,
    pub member_refs: Vec<MemberRef>,
    pub calls: Vec<CallSite>,
    pub heritage: Vec<Heritage>,
    pub assignments: Vec<VarAssign>,
    pub scopes: Vec<Scope>,
    pub vars: Vec<VarOccurrence>,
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
        scope: 0,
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
    assignments: Vec<VarAssign>,
    scopes: Vec<Scope>,
    vars: Vec<VarOccurrence>,
    scope: usize,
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
        self.vars.push(VarOccurrence {
            name: bytes_str(name),
            span,
            scope: self.scope,
            write,
        });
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
                    self.assign_target(key);
                }
                self.assign_target(value);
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
                    }
                    self.expr(expr);
                }
            }
            StmtKind::Unset(exprs) => self.exprs(exprs),
            StmtKind::Static(vars) => {
                for var in vars {
                    self.declare(&bytes_str(&var.name));
                    self.var(&var.name, var.name_span, true);
                    if let Some(init) = &var.init {
                        self.expr(init);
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
        self.params(&decl.params);

        let saved_function = self.function;
        let saved_class = self.class.take();
        self.function = Some(index);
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
                modifiers,
                ty,
                props,
                ..
            } => {
                if let Some(ty) = ty {
                    self.ty(ty);
                }
                for prop in props {
                    self.declare_property(prop, class, modifiers, ty);
                }
            }
            Member::Consts {
                modifiers,
                ty,
                consts,
                ..
            } => {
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
                            modifier_text(modifiers, "const "),
                            name,
                            ty.as_ref()
                                .map(|ty| format!(": {}", render_type(ty)))
                                .unwrap_or_default()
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
                name,
                value,
                name_span,
                span,
                doc,
                ..
            } => {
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
        self.params(&method.params);

        if let Some(body) = &method.body {
            let saved_function = self.function;
            self.function = Some(index);
            self.stmts(body);
            self.function = saved_function;
        }
        self.pop_scope(saved_scope);
    }

    fn params(&mut self, params: &[Param]) {
        for param in params {
            self.declare(&bytes_str(&param.name));
            self.var(&param.name, param.name_span, true);
            if let Some(ty) = &param.ty {
                self.ty(ty);
            }
            if let Some(default) = &param.default {
                self.expr(default);
            }
            if let Some(hooks) = &param.hooks {
                for hook in hooks {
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
                self.member_access(receiver, member, MemberKind::Property, &expr.span);
            }
            ExprKind::StaticProp(class, name) => {
                self.expr(class);
                self.expr(name);
            }
            ExprKind::ClassConst(class, member) => {
                self.expr(class);
                if member_name(member) != b"class" {
                    self.member_access(class, member, MemberKind::ClassConst, &expr.span);
                }
            }
            ExprKind::Call(callee, args) => {
                if let ExprKind::Name(name) = &callee.kind {
                    self.name_refs.push(NameRef {
                        kind: RefKind::Function,
                        name: name.clone(),
                        ctx: self.ctx as u32,
                    });
                    self.calls.push(CallSite {
                        target: CallTarget::Function(name.clone()),
                        span: name.span,
                        enclosing: self.function,
                        ctx: self.ctx as u32,
                    });
                } else {
                    self.expr(callee);
                }
                self.args(args);
            }
            ExprKind::MethodCall(receiver, member, args)
            | ExprKind::NullsafeMethodCall(receiver, member, args) => {
                self.expr(receiver);
                self.member_access(receiver, member, MemberKind::Method, &expr.span);
                self.args(args);
            }
            ExprKind::StaticCall(class, member, args) => {
                self.expr(class);
                self.member_access(class, member, MemberKind::Method, &expr.span);
                self.args(args);
            }
            ExprKind::New(class, args) => {
                self.expr(class);
                self.constructor_call(class);
                self.args(args);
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
                self.assign_target(left);
                self.expr(right);
                if let (ExprKind::Var(var), Some(class)) = (&left.kind, self.new_class(right)) {
                    self.assignments.push(VarAssign {
                        var: bytes_str(var),
                        class,
                        function: self.function,
                    });
                }
            }
            ExprKind::AssignRef(left, right) => {
                self.assign_target(left);
                self.expr(right);
            }
            ExprKind::AssignOp(_, left, right) => {
                self.assign_target(left);
                self.expr(right);
            }
            ExprKind::AssignCoalesce(left, right)
            | ExprKind::Binary(_, left, right)
            | ExprKind::And(left, right)
            | ExprKind::Or(left, right)
            | ExprKind::Coalesce(left, right)
            | ExprKind::Pipe(left, right) => {
                self.expr(left);
                self.expr(right);
            }
            ExprKind::Unary(_, inner)
            | ExprKind::Cast(_, inner)
            | ExprKind::VoidCast(inner)
            | ExprKind::Silence(inner)
            | ExprKind::Clone(inner)
            | ExprKind::Print(inner)
            | ExprKind::Throw(inner)
            | ExprKind::Empty(inner)
            | ExprKind::Include(_, inner)
            | ExprKind::YieldFrom(inner)
            | ExprKind::Parenthesized(inner) => self.expr(inner),
            ExprKind::PreInc(inner)
            | ExprKind::PreDec(inner)
            | ExprKind::PostInc(inner)
            | ExprKind::PostDec(inner) => {
                self.assign_target(inner);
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
            ExprKind::Isset(exprs) => self.exprs(exprs),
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
            self.var(&capture.name, capture.name_span, false);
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

    /// Records `expr->member` / `Class::member`.
    fn member_access(
        &mut self,
        receiver_expr: &Expr,
        member: &MemberName,
        kind: MemberKind,
        _whole: &Span,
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
                ctx: self.ctx as u32,
            });
        }
    }

    /// Records assignment targets: the variable itself plus `list()` slots.
    fn assign_target(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Var(name) => {
                self.var(name, expr.span, true);
                let name = bytes_str(name);
                self.declare(&name);
            }
            ExprKind::Array(_, items) => {
                for item in items.iter().flatten() {
                    self.assign_target(&item.value);
                }
            }
            ExprKind::Dim(base, index) => {
                self.expr(base);
                if let Some(index) = index {
                    self.expr(index);
                }
            }
            _ => self.expr(expr),
        }
    }

    fn new_class(&self, expr: &Expr) -> Option<String> {
        match &expr.kind {
            ExprKind::New(class, _) => match &class.kind {
                ExprKind::Name(name) => Some(self.contexts[self.ctx].class_name(name)),
                _ => None,
            },
            ExprKind::Parenthesized(inner) => self.new_class(inner),
            _ => None,
        }
    }

    fn constructor_call(&mut self, class_expr: &Expr) {
        let ExprKind::Name(name) = &class_expr.kind else {
            return;
        };
        let class = self.contexts[self.ctx].class_name(name);
        self.calls.push(CallSite {
            target: CallTarget::Constructor { class },
            span: name.span,
            enclosing: self.function,
            ctx: self.ctx as u32,
        });
    }

    fn receiver_of(&self, expr: &Expr) -> Receiver {
        match &expr.kind {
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
            Some(token) if token.text(self.src.as_bytes()) == name => Span {
                start: token.start as u32,
                end: token.end as u32,
            },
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
        Type::Named(name) => name_text(name).to_owned(),
        Type::Nullable(inner) => format!("?{}", render_type(inner)),
        Type::Union(types) => types.iter().map(render_type).collect::<Vec<_>>().join("|"),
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
