//! Walks the AST and collects declarations, references and local value types.

mod flow;
mod forwarding;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use php_ast::{
    Arg, ArrayItem, Attribute, BinOp, ClassDecl, ClassKind, Closure, EncapsPart, Expr, ExprKind,
    FuncDecl, HookBody, Member, MemberName, Method, Modifiers, Name, Param, PropDecl, Span, Stmt,
    StmtKind, SwitchCase, TraitAdaptation, Type, UseKind,
};
use php_lexer::{Token, TokenKind};
use smallvec::SmallVec;

use super::builtins;
use super::constant_values::{
    self, LiteralArrayKeys, Value as ConstantValue, unpack_argument_name,
};
use super::docblock;
use super::metadata;
use super::reachability::{ExitCheck, ExitRegion};
use super::resolve::{NsContext, binding_scope, is_builtin_type, name_text};
use super::types::{self, PropertyAccess, TypeRef, type_ref_from_ast};
use super::{
    CallArg, CallForm, CallSite, CallTarget, Decl, DeclKind, DocumentedMembers, DocumentedMethod,
    DocumentedProperty, Heritage, HeritageKind, MemberCallForm, MemberCallSyntax, MemberKind,
    MemberRef, NameRef, NamedUnpack, ObjectBinding, ParamInfo, Receiver, RefKind, ReferenceText,
    Scope, ScopeKind, ValueAssign, VarOccurrence, VariableOrigin,
};
use crate::php_version::Minor;

pub struct Symbols {
    pub contexts: Vec<NsContext>,
    pub decls: Vec<Decl>,
    pub name_refs: Vec<NameRef>,
    pub member_refs: Vec<MemberRef>,
    pub calls: Vec<CallSite>,
    pub(crate) exit_regions: Vec<ExitRegion>,
    pub(crate) return_checks: Vec<super::ReturnCheck>,
    pub(crate) asserted_reads: Box<[(u32, TypeRef)]>,
    pub(crate) hooked_properties: Box<[usize]>,
    pub heritage: Vec<Heritage>,
    pub(crate) class_aliases: Vec<super::ClassAlias>,
    pub assignments: Vec<ValueAssign>,
    pub scopes: Vec<Scope>,
    pub vars: Vec<VarOccurrence>,
    pub dynamic_classes: Vec<String>,
    pub(crate) documented_members: Vec<(usize, DocumentedMembers)>,
    pub(crate) trait_method_rules: HashMap<String, Vec<super::TraitMethodRule>>,
    pub(crate) deprecations: Vec<(usize, super::deprecation::Deprecation)>,
    pub(crate) literal_constants: Vec<(usize, types::ConstantLiteral)>,
    pub(crate) constant_values: Vec<(usize, ConstantValue)>,
    pub(crate) defined_constants: Vec<super::DefinedConstant>,
    pub strict_types: bool,
    pub(crate) doc_returns: Vec<(usize, types::TypeRef)>,
    pub(crate) parameter_doc_spans: Vec<(Span, Span)>,
    pub(crate) closure_renames: Vec<super::ClosureRename>,
    pub(crate) throw_sites: Vec<super::ThrowSite>,
    pub(crate) try_handlers: Vec<super::TryHandler>,
    pub body_returns: Box<[(usize, types::TypeRef)]>,
    pub(crate) callable_body_returns: Box<[types::CallableBodyReturn]>,
    pub(crate) array_wrappers: Box<[(u32, super::index::ArrayWrapper)]>,
    pub(crate) array_call_inputs: Box<[(u32, super::index::ArrayCallInput)]>,
    pub(crate) callable_string_hashes: Box<[u64]>,
    pub(crate) opaque_array_invocation: bool,
    pub(crate) factories: super::index::FactoryRecords,
}

// Conditions are evaluated without applying writes to callback locals.
fn callback_condition(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Var(_) | ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) => true,
        ExprKind::Const(_) => constant_literal(expr).is_some(),
        ExprKind::Parenthesized(expr) | ExprKind::Unary(_, expr) => callback_condition(expr),
        ExprKind::Binary(_, left, right)
        | ExprKind::And(left, right)
        | ExprKind::Or(left, right)
        | ExprKind::Coalesce(left, right) => callback_condition(left) && callback_condition(right),
        ExprKind::Conditional(condition, then, otherwise) => {
            callback_condition(condition)
                && then.as_deref().is_none_or(callback_condition)
                && callback_condition(otherwise)
        }
        ExprKind::Match(subject, arms) => {
            callback_condition(subject)
                && arms.iter().all(|arm| {
                    arm.conds
                        .as_ref()
                        .is_none_or(|conditions| conditions.iter().all(callback_condition))
                        && callback_condition(&arm.body)
                })
        }
        _ => false,
    }
}

fn callback_loop_value(expr: &Expr) -> bool {
    callback_condition(expr)
        || match &expr.kind {
            ExprKind::New(class, args) => {
                matches!(class.kind, ExprKind::Name(_)) && args.as_ref().is_none_or(Vec::is_empty)
            }
            ExprKind::Array(_, items) => callback_loop_array(items),
            _ => false,
        }
}

fn callback_loop_array(items: &[Option<ArrayItem>]) -> bool {
    items.iter().all(|item| {
        item.as_ref().is_some_and(|item| {
            !item.unpack
                && !item.by_ref
                && callback_loop_value(&item.value)
                && item
                    .key
                    .as_ref()
                    .is_none_or(|key| pattern_key(Some(key), 0).is_some())
        })
    })
}

// Concrete types with no narrower representation can stay on the local
// inference path. Other calls may acquire a return rule from the index.
fn eager_call_result(ty: &TypeRef, args: &[Arg]) -> bool {
    *ty != TypeRef::Unknown
        && (args.is_empty()
            || matches!(
                ty,
                TypeRef::Scalar("int" | "float" | "true" | "false" | "null" | "resource")
            ))
}

pub fn build(
    src: &str,
    program: &[Stmt],
    tokens: &[Token],
    path: Option<&std::path::Path>,
    catalog: builtins::Catalog,
    collect_body_diagnostics: bool,
    collect_parameter_doc_spans: bool,
) -> Symbols {
    // A variable spread uses the same token sequence as a variadic
    // declaration. Both are cheap to recognize before walking bodies.
    let track_factory_arrays = src.contains("...")
        && tokens
            .iter()
            .filter(|token| !token.is_trivia())
            .map(|token| token.kind)
            .scan(false, |ellipsis, kind| {
                let spread =
                    *ellipsis && matches!(kind, TokenKind::Variable | TokenKind::Char(b'('));
                *ellipsis = kind == TokenKind::Ellipsis;
                Some(spread)
            })
            .any(std::convert::identity);
    let mut walker = Walker {
        catalog,
        path,
        closure_source: OnceCell::new(),
        src,
        tokens,
        lines: line_starts(src),
        ctx: 0,
        contexts: vec![NsContext::new(String::new())],
        decls: Vec::new(),
        member_containers: RefCell::new(HashMap::new()),
        shared_strings: RefCell::default(),
        name_refs: Vec::new(),
        member_refs: Vec::new(),
        calls: Vec::new(),
        exit_regions: Vec::new(),
        return_contract: None,
        return_checks: Vec::new(),
        generator_scopes: HashSet::new(),
        collect_body_diagnostics,
        collect_parameter_doc_spans,
        has_labels: false,
        heritage: Vec::new(),
        class_aliases: Vec::new(),
        assignments: Vec::new(),
        assignments_in_position_order: true,
        output_function_names: HashSet::new(),
        scopes: vec![Scope {
            parent: None,
            kind: ScopeKind::File,
            span: Span::default(),
            captures: Vec::new(),
            implicit_parent: false,
            object_binding: ObjectBinding::Unbound,
            dynamic_locals: false,
            guarded_captures: Box::default(),
            declared: Vec::new(),
        }],
        vars: Vec::new(),
        dynamic_classes: Vec::new(),
        documented_members: Vec::new(),
        trait_method_rules: HashMap::new(),
        deprecations: Vec::new(),
        literal_constants: Vec::new(),
        constant_values: Vec::new(),
        defined_constants: Vec::new(),
        strict_types: false,
        callable_returns: HashMap::new(),
        track_factory_arrays,
        factory_arrays: HashMap::new(),
        factory_local_call: None,
        callable_updates: 0,
        last_write_at: 0,
        value_cache: RefCell::default(),
        flow_facts: vec![flow::FlowFacts::default()],
        scopes_with_references: HashSet::new(),
        scopes_with_untracked_call_writes: HashSet::new(),
        native_string_parameters: HashSet::new(),
        asserted_reads: HashMap::new(),
        hooked_properties: Vec::new(),
        binding_changes: 0,
        doc_returns: Vec::new(),
        parameter_doc_spans: Vec::new(),
        closure_renames: Vec::new(),
        escaped_closures: HashSet::new(),
        retained_closure_reads: HashSet::new(),
        return_sites: Vec::new(),
        body_returns: Vec::new(),
        callable_body_returns: Vec::new(),
        array_wrappers: Vec::new(),
        array_call_inputs: Vec::new(),
        callable_string_hashes: HashSet::new(),
        opaque_array_invocation: false,
        closure_factories: Vec::new(),
        factory_invocations: Vec::new(),
        factory_includes: BTreeSet::new(),
        indirect_factory_invocation: false,
        generators: HashSet::new(),
        throw_sites: Vec::new(),
        try_handlers: Vec::new(),
        scope: 0,
        guard: 0,
        silenced_scope: None,
        protected_this_read: None,
        class: None,
        doc_alias_class: None,
        function: None,
    };
    walker.file(program);
    walker.finish_closure_renames();
    walker.throw_sites.sort_by_key(|site| site.function);
    walker.try_handlers.sort_by_key(|handler| handler.function);
    walker
        .body_returns
        .sort_unstable_by_key(|(index, _)| *index);
    walker
        .callable_body_returns
        .sort_unstable_by_key(|body| body.start);
    walker
        .array_wrappers
        .sort_unstable_by_key(|(ordinal, _)| *ordinal);
    walker
        .array_call_inputs
        .sort_unstable_by_key(|(reference, _)| *reference);
    let mut callable_string_hashes: Vec<_> = walker.callable_string_hashes.into_iter().collect();
    callable_string_hashes.sort_unstable();
    let mut asserted_reads: Vec<_> = walker.asserted_reads.into_iter().collect();
    walker
        .closure_factories
        .sort_unstable_by_key(|entry| entry.0);
    walker
        .factory_invocations
        .sort_unstable_by_key(|entry| entry.0);
    asserted_reads.sort_unstable_by_key(|(end, _)| *end);
    Symbols {
        contexts: walker.contexts,
        decls: walker.decls,
        name_refs: walker.name_refs,
        member_refs: walker.member_refs,
        calls: walker.calls,
        return_checks: walker
            .return_checks
            .into_iter()
            .filter_map(|(scope, check)| {
                (!walker.generator_scopes.contains(&scope)).then_some(check)
            })
            .collect(),
        exit_regions: if walker.has_labels {
            Vec::new()
        } else {
            walker.exit_regions
        },
        asserted_reads: asserted_reads.into_boxed_slice(),
        hooked_properties: walker.hooked_properties.into_boxed_slice(),
        heritage: walker.heritage,
        class_aliases: walker.class_aliases,
        assignments: walker.assignments,
        scopes: walker.scopes,
        vars: walker.vars,
        dynamic_classes: walker.dynamic_classes,
        documented_members: walker.documented_members,
        trait_method_rules: walker.trait_method_rules,
        deprecations: walker.deprecations,
        literal_constants: walker.literal_constants,
        constant_values: walker.constant_values,
        defined_constants: walker.defined_constants,
        strict_types: walker.strict_types,
        doc_returns: walker.doc_returns,
        parameter_doc_spans: walker.parameter_doc_spans,
        closure_renames: walker.closure_renames,
        throw_sites: walker.throw_sites,
        try_handlers: walker.try_handlers,
        body_returns: walker.body_returns.into_boxed_slice(),
        callable_body_returns: walker.callable_body_returns.into_boxed_slice(),
        array_wrappers: walker.array_wrappers.into_boxed_slice(),
        array_call_inputs: walker.array_call_inputs.into_boxed_slice(),
        callable_string_hashes: callable_string_hashes.into_boxed_slice(),
        opaque_array_invocation: walker.opaque_array_invocation,
        factories: super::index::FactoryRecords {
            declarations: walker.closure_factories.into_boxed_slice(),
            calls: walker.factory_invocations.into_boxed_slice(),
            includes: walker.factory_includes.into_iter().collect(),
            indirect: walker.indirect_factory_invocation,
        },
    }
}

struct CallableAssign {
    scope: usize,
    at: u32,
    writes_from: usize,
    calls_from: usize,
    callback: Option<Arc<types::CallbackResult>>,
}

type FactoryArrays = HashMap<String, Arc<[types::FactoryArgument]>>;

#[derive(Default)]
struct ValueCache {
    state: [usize; 8],
    values: HashMap<*const Expr, TypeRef>,
}

struct ReturnSite {
    start: u32,
    scope: usize,
    doc: Option<usize>,
    callable: Option<Arc<types::CallbackResult>>,
    reads: std::ops::Range<usize>,
    unstable: bool,
}

type CallbackLocals<'a> = Vec<(&'a [u8], types::CallbackResult)>;

fn pattern_key(key: Option<&Expr>, offset: usize) -> Option<String> {
    match key {
        None => Some(offset.to_string()),
        Some(Expr {
            kind: ExprKind::Str(key),
            ..
        }) => std::str::from_utf8(key).ok().map(str::to_owned),
        Some(Expr {
            kind: ExprKind::Parenthesized(key),
            ..
        }) => pattern_key(Some(key), offset),
        Some(key) => Some(constant_literal(key)?.map_key().into_owned()),
    }
}

fn pattern_has_dynamic_key(target: &Expr) -> bool {
    let ExprKind::Array(_, slots) = &target.kind else {
        return false;
    };
    slots.iter().flatten().any(|slot| {
        (slot.key.is_some() && pattern_key(slot.key.as_ref(), 0).is_none())
            || pattern_has_dynamic_key(&slot.value)
    })
}

fn pattern_keys_are_safe(target: &Expr) -> bool {
    let ExprKind::Array(_, slots) = &target.kind else {
        return matches!(target.kind, ExprKind::Var(_));
    };
    slots.iter().flatten().all(|slot| {
        !slot.by_ref
            && !slot.unpack
            && slot.key.as_ref().is_none_or(callback_condition)
            && pattern_keys_are_safe(&slot.value)
    })
}

struct CallbackJump<'a> {
    depth: u8,
    is_break: bool,
    locals: CallbackLocals<'a>,
}

#[derive(Default)]
struct CallbackLoopPaths<'a> {
    exits: Vec<CallbackLocals<'a>>,
    next: Vec<CallbackLocals<'a>>,
}

struct CallbackBody<'a, 'ast> {
    params: &'ast [Param],
    replays: &'a Cell<u8>,
    jumps: &'a RefCell<Vec<CallbackJump<'ast>>>,
    jump_depth: u8,
    in_loop: bool,
    // PHP rejects jumps that leave a finally block.
    jump_floor: u8,
}

struct Walker<'a> {
    catalog: builtins::Catalog,
    path: Option<&'a std::path::Path>,
    closure_source: OnceCell<Arc<std::path::PathBuf>>,
    src: &'a str,
    tokens: &'a [Token],
    lines: Vec<u32>,
    ctx: usize,
    contexts: Vec<NsContext>,
    decls: Vec<Decl>,
    member_containers: RefCell<HashMap<String, Arc<str>>>,
    shared_strings: RefCell<hashbrown::HashSet<Arc<str>>>,
    name_refs: Vec<NameRef>,
    member_refs: Vec<MemberRef>,
    calls: Vec<CallSite>,
    exit_regions: Vec<ExitRegion>,
    return_contract: Option<Arc<super::ReturnContract>>,
    return_checks: Vec<(usize, super::ReturnCheck)>,
    generator_scopes: HashSet<usize>,
    collect_body_diagnostics: bool,
    collect_parameter_doc_spans: bool,
    has_labels: bool,
    heritage: Vec<Heritage>,
    class_aliases: Vec<super::ClassAlias>,
    assignments: Vec<ValueAssign>,
    assignments_in_position_order: bool,
    output_function_names: HashSet<Arc<[String]>>,
    scopes: Vec<Scope>,
    vars: Vec<VarOccurrence>,
    dynamic_classes: Vec<String>,
    documented_members: Vec<(usize, DocumentedMembers)>,
    trait_method_rules: HashMap<String, Vec<super::TraitMethodRule>>,
    deprecations: Vec<(usize, super::deprecation::Deprecation)>,
    literal_constants: Vec<(usize, types::ConstantLiteral)>,
    constant_values: Vec<(usize, ConstantValue)>,
    defined_constants: Vec<super::DefinedConstant>,
    strict_types: bool,
    callable_returns: HashMap<String, SmallVec<[CallableAssign; 1]>>,
    track_factory_arrays: bool,
    factory_arrays: FactoryArrays,
    factory_local_call: Option<(usize, Span)>,
    callable_updates: usize,
    last_write_at: u32,
    value_cache: RefCell<ValueCache>,
    flow_facts: Vec<flow::FlowFacts>,
    scopes_with_references: HashSet<usize>,
    scopes_with_untracked_call_writes: HashSet<usize>,
    native_string_parameters: HashSet<u32>,
    asserted_reads: HashMap<u32, TypeRef>,
    hooked_properties: Vec<usize>,
    binding_changes: usize,
    doc_returns: Vec<(usize, TypeRef)>,
    parameter_doc_spans: Vec<(Span, Span)>,
    closure_renames: Vec<super::ClosureRename>,
    escaped_closures: HashSet<u32>,
    retained_closure_reads: HashSet<u32>,
    return_sites: Vec<ReturnSite>,
    body_returns: Vec<(usize, TypeRef)>,
    callable_body_returns: Vec<types::CallableBodyReturn>,
    array_wrappers: Vec<(u32, super::index::ArrayWrapper)>,
    array_call_inputs: Vec<(u32, super::index::ArrayCallInput)>,
    callable_string_hashes: HashSet<u64>,
    opaque_array_invocation: bool,
    closure_factories: Vec<(u32, u32)>,
    factory_invocations: Vec<(u32, super::index::FactoryInvocation)>,
    factory_includes: BTreeSet<PathBuf>,
    indirect_factory_invocation: bool,
    generators: HashSet<usize>,
    throw_sites: Vec<super::ThrowSite>,
    try_handlers: Vec<super::TryHandler>,
    scope: usize,
    /// non-zero while visiting a construct that tolerates undefined variables
    guard: u32,
    silenced_scope: Option<usize>,
    protected_this_read: Option<Span>,
    /// current class FQN, case preserved
    class: Option<Arc<str>>,
    /// declaration of the current class when it defines or imports aliases
    doc_alias_class: Option<usize>,
    /// index into `decls` of the enclosing function-like
    function: Option<usize>,
}

impl Walker<'_> {
    fn push_scope(
        &mut self,
        kind: ScopeKind,
        span: Span,
        implicit_parent: bool,
        object_binding: ObjectBinding,
        captures: Vec<String>,
    ) {
        self.scopes.push(Scope {
            parent: Some(self.scope),
            kind,
            span,
            captures,
            implicit_parent,
            object_binding,
            dynamic_locals: false,
            guarded_captures: Box::default(),
            declared: Vec::new(),
        });
        self.scope = self.scopes.len() - 1;
        self.flow_facts.push(flow::FlowFacts::default());
    }

    fn pop_scope(&mut self, saved: usize) {
        self.scope = saved;
    }

    fn declare(&mut self, name: &str) {
        let declared = &mut self.scopes[self.scope].declared;
        if !declared.iter().any(|existing| existing == name) {
            declared.push(name.to_owned());
            self.binding_changes += 1;
        }
    }

    fn var(&mut self, name: &[u8], span: Span, write: bool) {
        self.var_at(name, span, write, span.start);
    }

    /// Records an occurrence; a write takes effect at `at`, the end of the
    /// expression that produces the value, so an earlier read is still a read.
    fn var_at(&mut self, name: &[u8], span: Span, write: bool, at: u32) {
        if write {
            self.binding_changes += 1;
            self.last_write_at = self.last_write_at.max(at);
        }
        self.vars.push(VarOccurrence {
            name: bytes_str(name),
            span,
            scope: self.scope,
            write,
            origin: VariableOrigin::Ordinary,
            guarded: self.guard > 0 || self.flow_facts[self.scope].defines(name),
            unbound_this: name == b"this"
                && !write
                // An included file can use the calling method's `$this`.
                && self.scopes[self.scope].kind != ScopeKind::File
                && self.scopes[self.scope].object_binding == ObjectBinding::Unbound
                && !self.flow_facts[self.scope].defines(name)
                && !self.protected_this_read.is_some_and(|protected| {
                    protected.start <= span.start && span.end <= protected.end
                }),
            at,
        });
    }

    fn push_value(&mut self, var: &[u8], ty: TypeRef, at: u32) {
        self.push_assignment(var, ty, at, false);
    }

    fn push_assignment(&mut self, var: &[u8], ty: TypeRef, at: u32, flow_only: bool) {
        self.assignments_in_position_order &=
            self.assignments.last().is_none_or(|last| last.at <= at);
        self.assignments.push(ValueAssign {
            var: bytes_str(var),
            ty,
            flow_only,
            function: self.function,
            scope: self.scope,
            at,
        });
    }

    /// The parameter type as seen within its enclosing body.
    fn doc_param_type(
        &self,
        name: &str,
        native: Option<&TypeRef>,
        variadic: bool,
    ) -> Option<TypeRef> {
        let decl = self.decls.get(self.function?)?;
        let doc = decl.doc.as_deref()?;
        let param = docblock::parse(doc)
            .params
            .into_iter()
            .find(|param| param.name == name)?;
        if let Some(owner) = self.doc_alias_owner(&param.type_text) {
            return Some(TypeRef::LocalDocAlias(Arc::new(types::LocalDocAlias {
                owner,
                text: param.type_text,
                source: types::LocalDocSource::Parameter {
                    native: native.cloned().unwrap_or_default(),
                    variadic,
                },
            })));
        }
        let documented = self.doc_type(&param.type_text, self.contexts.get(decl.ctx as usize)?)?;
        let ty = types::refine_with_generic(native.cloned(), Some(documented));
        Some(if variadic {
            types::variadic_array(ty)
        } else {
            ty
        })
    }

    fn doc_alias_owner(&self, text: &str) -> Option<Arc<str>> {
        let decl = self.decls.get(self.doc_alias_class?)?;
        docblock::mentions_type_alias(decl.doc.as_deref()?, text)
            .then(|| Arc::clone(self.class.as_ref().expect("class alias scope")))
    }

    /// A docblock type parsed in the namespace where it was written.
    /// Unresolvable text gives `None`, so the inferred type is kept instead.
    fn doc_type(&self, text: &str, ctx: &NsContext) -> Option<TypeRef> {
        // A void/never return is not a value, so it must not become an
        // argument type (the same rule as a declared return type).
        if matches!(text.trim().to_ascii_lowercase().as_str(), "void" | "never") {
            return None;
        }
        let ty = if types::has_doc_projection(text) {
            types::substitute(text, ctx, None, &[])
        } else {
            types::parse_type_text(text, ctx, None, None)
        };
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
        let before = self
            .tokens
            .partition_point(|token| token.start < at as usize);
        let doc = self.tokens[..before]
            .iter()
            .rev()
            .find(|token| !matches!(token.kind, TokenKind::Whitespace | TokenKind::OpenTag))?;
        (doc.kind == TokenKind::DocComment && doc.end <= at as usize)
            .then(|| clean_doc(Some(doc.text(self.src.as_bytes()))))
            .flatten()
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
        let mut reachable = true;
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Namespace { name, body: None } => {
                    namespace_ctx = self.push_context(name.as_ref());
                    self.ctx = namespace_ctx;
                }
                StmtKind::Namespace {
                    name,
                    body: Some(body),
                } => {
                    let saved = self.ctx;
                    self.ctx = self.push_context(name.as_ref());
                    self.prescan_uses(body);
                    for stmt in body {
                        self.file_statement(stmt, &mut reachable);
                    }
                    self.record_exit_regions(body);
                    self.ctx = saved;
                }
                _ => {
                    self.ctx = namespace_ctx;
                    self.file_statement(stmt, &mut reachable);
                }
            }
        }
        self.record_exit_regions(stmts);
    }

    fn file_statement(&mut self, stmt: &Stmt, reachable: &mut bool) {
        if *reachable && let StmtKind::Expr(expr) = &stmt.kind {
            self.class_alias(expr);
            self.define_constant(expr);
        }
        if matches!(stmt.kind, StmtKind::Return(_) | StmtKind::Goto(_)) {
            *reachable = false;
        }
        self.stmt(stmt);
    }

    fn define_constant(&mut self, expr: &Expr) {
        let ExprKind::Call(callee, Some(args)) = &expr.kind else {
            return;
        };
        let ExprKind::Name(name) = &callee.kind else {
            return;
        };
        if !matches!(args.len(), 2 | 3) || args.iter().any(|arg| arg.unpack) {
            return;
        }
        let context = &self.contexts[self.ctx];
        if !name_text(name).eq_ignore_ascii_case("define")
            && !context.has_import(UseKind::Function, name_text(name))
        {
            return;
        }
        let candidates = context.function_candidates(name);
        let Some((builtin, preceding)) = candidates.split_last() else {
            return;
        };
        if !builtin.eq_ignore_ascii_case("define") {
            return;
        }

        let mut values = [None; 3];
        for (position, arg) in args.iter().enumerate() {
            let slot = match arg.name.as_deref() {
                Some(b"constant_name") => 0,
                Some(b"value") => 1,
                Some(b"case_insensitive") => 2,
                None => position,
                _ => return,
            };
            if values[slot].replace(&arg.value).is_some() {
                return;
            }
        }
        let [Some(name), Some(value), case_insensitive] = values else {
            return;
        };
        if case_insensitive
            .is_some_and(|arg| constant_literal(arg) != Some(types::ConstantLiteral::False))
        {
            return;
        }
        let Some(name) = metadata::literal_string(name) else {
            return;
        };
        let Some(name) = literal_symbol_name(&name).filter(|literal| *literal == name.as_ref())
        else {
            return;
        };
        self.defined_constants.push(super::DefinedConstant {
            name: name.to_owned(),
            shadow: preceding.first().cloned(),
            value: indexed_constant_literal(value),
        });
    }

    fn class_alias(&mut self, expr: &Expr) {
        use php_ast::NameKind;
        let ExprKind::Call(callee, Some(args)) = &expr.kind else {
            return;
        };
        let ExprKind::Name(name) = &callee.kind else {
            return;
        };
        let context = &self.contexts[self.ctx];
        // Avoid allocating candidates for ordinary calls.
        if !name_text(name).eq_ignore_ascii_case("class_alias")
            && !context.has_import(UseKind::Function, name_text(name))
        {
            return;
        }
        let candidates = context.function_candidates(name);
        let Some((builtin, preceding)) = candidates.split_last() else {
            return;
        };
        if !builtin.eq_ignore_ascii_case("class_alias") {
            return;
        }
        let mut values = [None; 3];
        for (position, arg) in args.iter().enumerate() {
            let slot = match arg.name.as_deref() {
                Some(b"class") => 0,
                Some(b"alias") => 1,
                Some(b"autoload") => 2,
                None => position,
                _ => return,
            };
            let Some(value) = values.get_mut(slot) else {
                return;
            };
            if arg.unpack || value.replace(&arg.value).is_some() {
                return;
            }
        }
        let [Some(source), Some(alias), autoload] = values else {
            return;
        };
        if autoload.is_some_and(|arg| constant_literal(arg) != Some(types::ConstantLiteral::True)) {
            return;
        }
        let class_constant = |expr: &Expr| {
            let ExprKind::ClassConst(class, MemberName::Ident(member)) = &expr.kind else {
                return None;
            };
            let ExprKind::Name(name) = &class.kind else {
                return None;
            };
            member
                .eq_ignore_ascii_case(b"class")
                .then(|| context.class_name(name))
        };
        let alias = match &alias.kind {
            ExprKind::Str(value) => std::str::from_utf8(value).ok().map(str::to_owned),
            _ => class_constant(alias),
        };
        let Some(alias) = alias.as_deref().and_then(literal_symbol_name) else {
            return;
        };
        let alias = alias.to_lowercase();
        if matches!(
            alias.as_str(),
            "bool"
                | "false"
                | "float"
                | "int"
                | "null"
                | "string"
                | "true"
                | "void"
                | "never"
                | "iterable"
                | "object"
                | "mixed"
                | "array"
                | "callable"
        ) {
            return;
        }
        let target = match &source.kind {
            ExprKind::Str(value) => {
                if !preceding.is_empty() {
                    return;
                }
                let Some(target) = std::str::from_utf8(value)
                    .ok()
                    .and_then(literal_symbol_name)
                else {
                    return;
                };
                // A reference to the final identifier lets class rename
                // preserve the literal's quoting and namespace separators.
                let written = self.slice(source.span);
                let mut bytes = written.bytes();
                let Some(quote @ (b'\'' | b'"')) = bytes.next() else {
                    return;
                };
                if bytes.next_back() != Some(quote) {
                    return;
                }
                let (_, suffix) = super::resolve::split_last(target);
                if !written[..written.len() - 1].ends_with(suffix) {
                    return;
                }
                let end = source.span.end - 1;
                self.name_refs.push(NameRef {
                    kind: RefKind::Class,
                    is_import: false,
                    call_form: CallForm::ClassString,
                    name: Name {
                        text: self.reference_text(target.as_bytes()),
                        kind: NameKind::FullyQualified,
                        span: Span {
                            start: end - suffix.len() as u32,
                            end,
                        },
                    },
                    ctx: self.ctx as u32,
                });
                target.to_owned()
            }
            _ => {
                let Some(target) = class_constant(source) else {
                    return;
                };
                target
            }
        };
        self.class_aliases.push(super::ClassAlias {
            name: alias,
            target,
            shadow: preceding.first().cloned(),
        });
    }

    fn push_context(&mut self, name: Option<&Name>) -> usize {
        let mut context = NsContext::new(namespace_name(name));
        context.declaration = name.map(|name| name.span);
        self.contexts.push(context);
        self.contexts.len() - 1
    }

    fn prescan_uses(&mut self, stmts: &[Stmt]) {
        for stmt in stmts {
            if let StmtKind::Use(items) = &stmt.kind {
                for item in items {
                    let fqn = name_text(&item.name).trim_start_matches('\\').to_owned();
                    let alias = item.alias.as_ref().map(|a| bytes_str(a));
                    self.contexts[self.ctx].add_import(item.kind, fqn, alias.as_deref());
                    self.binding_changes += 1;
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

    fn source_position(&self, offset: u32) -> lsp_types::Position {
        let line = self.line(offset).saturating_sub(1);
        let column = self.src[self.lines[line as usize] as usize..offset as usize]
            .encode_utf16()
            .count() as u32;
        lsp_types::Position::new(line, column)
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

    fn tracks_factory_arrays(&self) -> bool {
        self.track_factory_arrays && self.scope != 0
    }

    fn stmts(&mut self, stmts: &[Stmt]) {
        if self.tracks_factory_arrays() {
            let saved = std::mem::take(&mut self.factory_arrays);
            let previous_call = self.factory_local_call.take();
            self.factory_stmts(stmts);
            self.factory_arrays = saved;
            self.factory_local_call = previous_call;
        } else {
            for stmt in stmts {
                self.stmt(stmt);
            }
            self.record_exit_regions(stmts);
        }
    }

    fn factory_stmts(&mut self, stmts: &[Stmt]) {
        for stmt in stmts {
            self.walk_factory_statement(stmt);
        }
        self.record_exit_regions(stmts);
    }

    fn walk_factory_statement(&mut self, stmt: &Stmt) {
        // Loops and statements that can call user code discard the array facts.
        // If-statements join the surviving facts at their continuation.
        match &stmt.kind {
            StmtKind::Nop | StmtKind::If { .. } => {}
            StmtKind::Block(body) => {
                self.factory_stmts(body);
                return;
            }
            StmtKind::Expr(expr)
                if let ExprKind::Assign(left, right) = &unwrapped_expression(expr).kind
                    && let ExprKind::Var(name) = &left.kind =>
            {
                if !self.factory_arrays.is_empty() {
                    self.factory_local_call =
                        local_factory_call(right).map(|span| (self.scope, span));
                }
                self.stmt(stmt);
                self.factory_local_call = None;
                let value = self.factory_array_assignment(right, &mut 128);
                if factory_read_only(right, 0) {
                    self.factory_arrays
                        .remove(String::from_utf8_lossy(name).as_ref());
                } else {
                    self.factory_arrays.clear();
                }
                if let Some(value) = value {
                    self.factory_arrays.insert(bytes_str(name), value);
                }
                return;
            }
            StmtKind::Return(Some(expr)) | StmtKind::Expr(expr) => {
                if !self.factory_arrays.is_empty() {
                    self.factory_local_call =
                        local_factory_call(expr).map(|span| (self.scope, span));
                }
                self.stmt(stmt);
                self.factory_local_call = None;
                self.factory_arrays.clear();
                return;
            }
            _ => self.factory_arrays.clear(),
        }
        self.stmt(stmt);
    }

    fn factory_array_assignment(
        &self,
        expr: &Expr,
        budget: &mut usize,
    ) -> Option<Arc<[types::FactoryArgument]>> {
        let expr = unwrapped_expression(expr);
        if let ExprKind::Var(name) = &expr.kind {
            return self
                .factory_arrays
                .get(String::from_utf8_lossy(name).as_ref())
                .cloned();
        }
        if let ExprKind::Conditional(condition, yes, no) = &expr.kind {
            *budget = budget.checked_sub(1)?;
            if let Some(truthy) = flow::literal_truthiness(condition) {
                let selected = if truthy {
                    yes.as_deref().unwrap_or(condition)
                } else {
                    no
                };
                return self.factory_array_assignment(selected, budget);
            }
            if factory_read_only(condition, 0) {
                let yes = self.factory_array_assignment(yes.as_deref()?, budget)?;
                let no = self.factory_array_assignment(no, budget)?;
                return (yes == no).then_some(yes);
            }
            return None;
        }
        let target = self.catalog.version().minor();
        if let Some(fields) = literal_unpack_fields(expr, target, budget) {
            return fields
                .into_iter()
                .map(|(key, value)| {
                    Some(types::FactoryArgument::Value {
                        name: unpack_argument_name(key, target)?,
                        callable: self.factory_argument_callable(value),
                    })
                })
                .collect();
        }
        let expression = self.constant_expression(expr, budget, false)?;
        matches!(
            expression,
            ConstantValue::Reference(_)
                | ConstantValue::Array(_)
                | ConstantValue::Offset(_)
                | ConstantValue::Binary(constant_values::Operation::Add, _)
        )
        .then(|| Arc::from([types::FactoryArgument::Unpack(Arc::new(expression))]))
    }

    fn record_exit_regions(&mut self, body: &[Stmt]) {
        if !self.collect_body_diagnostics || self.has_labels {
            return;
        }
        let mut unreachable: Option<Span> = None;
        for stmt in body.iter().rev() {
            if let Some(span) = unreachable
                && let Some(check) = self.statement_exit_check(stmt, None)
            {
                self.exit_regions.push(ExitRegion { check, span });
            }
            // Standalone declarations may already be installed even though
            // execution cannot reach their textual location.
            if !matches!(
                stmt.kind,
                StmtKind::Function(_)
                    | StmtKind::Class(_)
                    | StmtKind::Use(_)
                    | StmtKind::Namespace { .. }
            ) {
                let end = unreachable.map_or(stmt.span.end, |span| span.end);
                unreachable = Some(Span {
                    start: stmt.span.start,
                    end,
                });
            }
        }
    }

    fn block_exit_check(&self, body: &[Stmt], fallback: Option<&[&CallSite]>) -> Option<ExitCheck> {
        let mut checks = Vec::new();
        for stmt in body {
            if let Some(check) = self.statement_exit_check(stmt, fallback) {
                if matches!(check, ExitCheck::Always) {
                    return Some(check);
                }
                checks.push(check);
            }
        }
        ExitCheck::any(checks)
    }

    fn return_contract(
        &self,
        native: Option<&Type>,
        doc: Option<&str>,
    ) -> Option<Arc<super::ReturnContract>> {
        if !self.collect_body_diagnostics {
            return None;
        }
        let native = native.map(|ty| self.param_type(ty));
        let documented = doc
            .filter(|doc| self.doc_alias_class.is_some() || doc.contains('<') || doc.contains("[]"))
            .and_then(|doc| {
                let doc = docblock::parse(doc);
                let (_, text) = doc.return_annotations().next()?;
                if let Some(owner) = self.doc_alias_owner(text) {
                    return Some(TypeRef::LocalDocAlias(Arc::new(types::LocalDocAlias {
                        owner,
                        text: text.to_owned(),
                        source: types::LocalDocSource::Return {
                            templates: doc.templates.clone(),
                        },
                    })));
                }
                types::documented_generic_return(
                    text,
                    &doc,
                    &self.contexts[self.ctx],
                    self.self_class(),
                    self.parent_class().as_deref(),
                )
            });
        (native.is_some() || documented.is_some())
            .then(|| Arc::new(super::ReturnContract { native, documented }))
    }

    fn return_value(&self, mut expr: &Expr, check_documented: bool) -> super::ReturnValue {
        if check_documented {
            while let ExprKind::Parenthesized(inner) | ExprKind::Silence(inner) = &expr.kind {
                expr = inner;
            }
            if let ExprKind::Array(_, items) = &expr.kind
                // Other key expressions can undergo runtime coercion.
                && items.iter().flatten().all(|item| item.key.as_ref().is_none_or(|key| {
                    matches!(key.kind, ExprKind::Int(_) | ExprKind::Str(_))
                }))
                && let Some(fields) = array_fields(items, |item| self.return_value(item, true))
            {
                return super::ReturnValue::LiteralArray(fields.into_boxed_slice());
            }
        }
        super::ReturnValue::Inferred(self.value_type(expr))
    }

    fn inline_return_contract(
        &self,
        native: Option<&Type>,
        doc: Option<&[u8]>,
    ) -> Option<Arc<super::ReturnContract>> {
        if !self.collect_body_diagnostics {
            return None;
        }
        self.return_contract(native, clean_doc(doc).as_deref())
    }

    fn record_return_check(&mut self, span: Span, expr: Option<&Expr>, arrow: bool) {
        let Some(contract) = self.return_contract.clone() else {
            return;
        };
        let value = expr.map(|expr| self.return_value(expr, contract.documented.is_some()));
        let numeric_string = expr.and_then(|expr| {
            let mut expression = expr;
            while let ExprKind::Parenthesized(inner) | ExprKind::Silence(inner) = &expression.kind {
                expression = inner;
            }
            matches!(expression.kind, ExprKind::Str(_)).then(|| numeric_string_literal(expression))
        });
        self.return_checks.push((
            self.scope,
            super::ReturnCheck {
                span: expr.map_or(span, |expr| expr.span),
                contract,
                kind: super::ReturnCheckKind::Explicit {
                    value,
                    numeric_string,
                    arrow,
                },
            },
        ));
    }

    fn record_missing_return(&mut self, body: &[Stmt], first_call: usize) {
        let Some(contract) = self.return_contract.clone() else {
            return;
        };
        if !contract
            .native
            .as_ref()
            .is_some_and(|expected| !matches!(expected, TypeRef::Unknown | TypeRef::Scalar("void")))
            || self.generator_scopes.contains(&self.scope)
            || flow::body_return_paths(body, &mut Vec::new()) != Some(true)
        {
            return;
        }
        let end = self.scopes[self.scope].span.end;
        let index = self
            .tokens
            .partition_point(|token| token.end <= end as usize);
        let Some(close) = self.tokens[..index]
            .iter()
            .rfind(|token| !token.is_trivia())
        else {
            return;
        };
        if close.kind != TokenKind::Char(b'}') || close.end != end as usize {
            return;
        }
        let mut calls: Vec<_> = self.calls[first_call..]
            .iter()
            .filter(|call| call.scope == self.scope)
            .collect();
        calls.sort_unstable_by_key(|call| call.span.start);
        let stop = self.block_exit_check(body, Some(&calls));
        if matches!(stop, Some(ExitCheck::Always)) {
            return;
        }
        self.return_checks.push((
            self.scope,
            super::ReturnCheck {
                span: Span {
                    start: close.start as u32,
                    end,
                },
                contract,
                kind: super::ReturnCheckKind::Implicit { stop },
            },
        ));
    }

    // The existing flow model accounts for loop and exception paths without
    // the index. In a construct whose live effects we cannot model, withhold
    // an end-of-body diagnostic if a call might prevent reaching that end.
    fn possible_exit_calls(&self, span: Span, calls: Option<&[&CallSite]>) -> Option<ExitCheck> {
        let calls = calls?;
        let start = calls.partition_point(|call| call.span.start < span.start);
        ExitCheck::any(
            calls[start..]
                .iter()
                .take_while(|call| call.span.start < span.end)
                .filter(|call| call.span.end <= span.end)
                .map(|call| ExitCheck::Call(call.span))
                .collect(),
        )
    }

    fn statement_exit_check(
        &self,
        stmt: &Stmt,
        fallback: Option<&[&CallSite]>,
    ) -> Option<ExitCheck> {
        match &stmt.kind {
            StmtKind::Return(_) | StmtKind::Break(_) | StmtKind::Continue(_) => {
                Some(ExitCheck::Always)
            }
            StmtKind::Expr(expr) => self.expression_exit_check(expr, fallback),
            StmtKind::Echo(values) => ExitCheck::any(
                values
                    .iter()
                    .filter_map(|expr| self.expression_exit_check(expr, fallback))
                    .collect(),
            ),
            StmtKind::Block(body) | StmtKind::Declare(_, Some(body)) => {
                self.block_exit_check(body, fallback)
            }
            StmtKind::If {
                branches,
                else_body,
            } => {
                let mut otherwise = else_body
                    .as_deref()
                    .and_then(|body| self.block_exit_check(body, fallback));
                for branch in branches.iter().rev() {
                    let taken = self.block_exit_check(&branch.body, fallback);
                    let arms = match flow::literal_truthiness(&branch.cond) {
                        Some(true) => taken,
                        Some(false) => otherwise,
                        None => match (taken, otherwise) {
                            (Some(yes), Some(no)) => ExitCheck::all(vec![yes, no]),
                            _ => None,
                        },
                    };
                    otherwise = ExitCheck::any(
                        [self.expression_exit_check(&branch.cond, fallback), arms]
                            .into_iter()
                            .flatten()
                            .collect(),
                    );
                }
                otherwise
            }
            // Inner loop and exception-handler blocks are checked separately.
            // Their exits need more context to describe a successor outside.
            _ => self.possible_exit_calls(stmt.span, fallback),
        }
    }

    fn expression_exit_check(
        &self,
        expr: &Expr,
        fallback: Option<&[&CallSite]>,
    ) -> Option<ExitCheck> {
        let (span, receiver, arguments) = match &expr.kind {
            ExprKind::Throw(_) | ExprKind::Exit(_) => return Some(ExitCheck::Always),
            ExprKind::Call(..) if flow::exit_arguments(expr).is_some() => {
                return Some(ExitCheck::Always);
            }
            ExprKind::Call(callee, Some(args)) => (callee.span, callee, args),
            ExprKind::MethodCall(receiver, MemberName::Ident(name), Some(args))
            | ExprKind::StaticCall(receiver, MemberName::Ident(name), Some(args)) => {
                (self.member_span(receiver.span.end, name), receiver, args)
            }
            ExprKind::Parenthesized(inner)
            | ExprKind::Silence(inner)
            | ExprKind::Unary(_, inner)
            | ExprKind::Assign(_, inner) => return self.expression_exit_check(inner, fallback),
            ExprKind::And(left, right) | ExprKind::Or(left, right) => {
                let evaluate_right =
                    flow::literal_truthiness(left) == Some(matches!(expr.kind, ExprKind::And(..)));
                let right = evaluate_right
                    .then(|| self.expression_exit_check(right, fallback))
                    .flatten();
                return ExitCheck::any(
                    [self.expression_exit_check(left, fallback), right]
                        .into_iter()
                        .flatten()
                        .collect(),
                );
            }
            ExprKind::Coalesce(left, right) => {
                let right = (constant_literal(left) == Some(types::ConstantLiteral::Null))
                    .then(|| self.expression_exit_check(right, fallback))
                    .flatten();
                return ExitCheck::any(
                    [self.expression_exit_check(left, fallback), right]
                        .into_iter()
                        .flatten()
                        .collect(),
                );
            }
            ExprKind::Conditional(cond, yes, no) => {
                let arms = match flow::literal_truthiness(cond) {
                    Some(true) => yes
                        .as_deref()
                        .and_then(|yes| self.expression_exit_check(yes, fallback)),
                    Some(false) => self.expression_exit_check(no, fallback),
                    None => yes.as_deref().and_then(|yes| {
                        ExitCheck::all(vec![
                            self.expression_exit_check(yes, fallback)?,
                            self.expression_exit_check(no, fallback)?,
                        ])
                    }),
                };
                return ExitCheck::any(
                    [self.expression_exit_check(cond, fallback), arms]
                        .into_iter()
                        .flatten()
                        .collect(),
                );
            }
            ExprKind::Name(_)
            | ExprKind::Var(_)
            | ExprKind::Const(_)
            | ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_) => return None,
            _ => return self.possible_exit_calls(expr.span, fallback),
        };
        let call = (span.start < span.end).then_some(ExitCheck::Call(span));
        let receiver_exit = self.expression_exit_check(receiver, fallback);
        if continues_nullsafe_chain(receiver, &self.value_type(receiver)) {
            return ExitCheck::any([receiver_exit, call].into_iter().flatten().collect());
        }
        ExitCheck::any(
            [receiver_exit, call]
                .into_iter()
                .flatten()
                .chain(
                    arguments
                        .iter()
                        .filter_map(|arg| self.expression_exit_check(&arg.value, fallback)),
                )
                .collect(),
        )
    }

    fn stmt(&mut self, stmt: &Stmt) {
        self.has_labels |= matches!(stmt.kind, StmtKind::Goto(_) | StmtKind::Label(_));
        let repeats = matches!(
            stmt.kind,
            StmtKind::For { .. }
                | StmtKind::Foreach { .. }
                | StmtKind::While(..)
                | StmtKind::DoWhile(..)
        );
        if repeats || matches!(stmt.kind, StmtKind::Label(_)) {
            // A later write can reach an earlier call over a back edge.
            self.scopes_with_untracked_call_writes.insert(self.scope);
        }
        let branching = repeats
            || matches!(
                stmt.kind,
                StmtKind::Switch(..) | StmtKind::Try { .. } | StmtKind::Label(_)
            );
        if branching {
            self.flow_facts[self.scope] = flow::FlowFacts::default();
        }
        match &stmt.kind {
            StmtKind::Expr(expr) => self.expression_statement(expr),
            StmtKind::Echo(exprs) => self.exprs(exprs),
            StmtKind::InlineHtml(_) | StmtKind::Nop => {}
            StmtKind::Block(body) => self.stmts(body),
            StmtKind::If {
                branches,
                else_body,
            } => {
                self.if_statement(stmt, branches, else_body.as_deref());
            }
            StmtKind::While(cond, body) => {
                let checkpoint = self.structured_checkpoint();
                self.expr(cond);
                self.stmts(body);
                self.finish_structured_flow(checkpoint, stmt.span.end);
            }
            StmtKind::DoWhile(body, cond) => {
                let checkpoint = self.structured_checkpoint();
                self.stmts(body);
                self.expr(cond);
                self.finish_structured_flow(checkpoint, stmt.span.end);
            }
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => {
                self.exprs(init);
                let checkpoint = self.structured_checkpoint();
                self.exprs(cond);
                self.exprs(step);
                self.stmts(body);
                self.finish_structured_flow(checkpoint, stmt.span.end);
            }
            StmtKind::Foreach {
                subject,
                key,
                value,
                body,
                by_ref,
                ..
            } => {
                if *by_ref {
                    self.scopes_with_references.insert(self.scope);
                }
                self.expr(subject);
                let checkpoint = self.structured_checkpoint();
                let iterable = self.value_type(subject);
                if let Some(key) = key {
                    self.record_assignment_target(key, key.span.end);
                }
                let at = value.span.end;
                self.record_assignment_target(value, at);
                let key_type = key
                    .as_ref()
                    .map(|_| types::iteration_type(iterable.clone(), true));
                self.bind_pattern(value, types::iteration_type(iterable, false), at);
                // FETCH binds the value before the key, even when both
                // targets write the same local.
                if let (Some(key), Some(key_type)) = (key, key_type) {
                    self.bind_pattern(key, key_type, at);
                }
                let body_start = self.structured_checkpoint();
                self.stmts(body);
                // Iteration variables get a fresh type each iteration.
                // They matter for the continuation, but only writes in the
                // body can make a return of the current element unstable.
                self.invalidate_structured_returns(body_start);
                self.forget_structured_writes(checkpoint, stmt.span.end);
            }
            StmtKind::Switch(subject, cases) => {
                self.expr(subject);
                let checkpoint = self.structured_checkpoint();
                for case in cases {
                    self.flow_facts[self.scope] = flow::FlowFacts::default();
                    if let Some(cond) = &case.cond {
                        self.expr(cond);
                    }
                    self.stmts(&case.body);
                }
                self.finish_structured_flow(checkpoint, stmt.span.end);
            }
            StmtKind::Return(expr) => {
                let start = self.vars.len();
                if let Some(expr) = expr {
                    self.expr(expr);
                }
                self.record_return_check(stmt.span, expr.as_ref(), false);
                if self.function.is_some() || self.scopes[self.scope].kind == ScopeKind::Closure {
                    let doc = self.function.map(|function| {
                        let ty = expr
                            .as_ref()
                            .map_or(TypeRef::Scalar("void"), |expr| self.value_type(expr));
                        let index = self.doc_returns.len();
                        self.doc_returns.push((function, ty));
                        index
                    });
                    let callable = expr.as_ref().and_then(|expr| self.returned_callable(expr));
                    self.return_sites.push(ReturnSite {
                        start: stmt.span.start,
                        scope: self.scope,
                        doc,
                        callable,
                        reads: start..self.vars.len(),
                        unstable: false,
                    });
                }
            }
            StmtKind::Break(expr) | StmtKind::Continue(expr) => {
                if let Some(expr) = expr {
                    self.expr(expr);
                }
            }
            StmtKind::Global(exprs) => {
                self.scopes_with_references.insert(self.scope);
                for expr in exprs {
                    if let ExprKind::Var(name) = &expr.kind {
                        self.declare(&bytes_str(name));
                        // `global $g` binds the name to the file-scope global,
                        // so it is defined from this statement onward. Use the
                        // name token: the statement's own read precedes its end.
                        self.var_at(name, expr.span, true, expr.span.start);
                        self.vars.last_mut().expect("recorded global import").origin =
                            VariableOrigin::ExternalName;
                        self.push_value(name, TypeRef::Unknown, expr.span.start);
                    }
                    self.expr(expr);
                }
            }
            StmtKind::Unset(exprs) => {
                self.guard += 1;
                for expr in exprs {
                    let saved = self.protected_this_read;
                    if let Some(span) = bare_this(expr) {
                        // Unsetting the variable itself is a compile-time error.
                        self.protected_this_read = Some(span);
                    }
                    self.expr(expr);
                    self.protected_this_read = saved;
                }
                for expr in exprs {
                    if let ExprKind::Var(name) = &expr.kind {
                        self.push_value(name, TypeRef::Unknown, expr.span.end);
                        let name = String::from_utf8_lossy(name);
                        if self.callable_at(&name, expr.span.start).is_some() {
                            self.record_callable(&name, expr.span.end, None);
                        }
                    } else {
                        let mut base = unwrapped_expression(expr);
                        while let ExprKind::Dim(inner, _) = &base.kind {
                            base = unwrapped_expression(inner);
                        }
                        if let ExprKind::Var(name) = &base.kind {
                            let name = String::from_utf8_lossy(name);
                            if self
                                .callable_at(&name, expr.span.start)
                                .is_some_and(|target| target.may_be_callable_array())
                            {
                                self.record_callable(&name, expr.span.end, None);
                            }
                        }
                    }
                }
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
                self.try_statement(stmt, body, catches, finally.as_deref());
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
                    self.record_constant(&item.value);
                    self.record_deprecation(self.decls.len(), &item.attrs);
                    self.decls.push(Decl {
                        kind: DeclKind::Constant,
                        fqn: self.qualify(&name),
                        name: name.clone(),
                        container: None,
                        name_span: item.name_span,
                        span: item.span,
                        line: self.line(item.name_span.start),
                        detail: format!("const {name} = {}", self.slice(item.value.span)).into(),
                        doc: None,
                        params: Box::default(),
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
                    let fqn = name_text(&item.name).trim_start_matches('\\');
                    let alias = item.alias.as_ref().map(|a| bytes_str(a));
                    self.contexts[self.ctx].add_import(item.kind, fqn.to_owned(), alias.as_deref());
                    self.binding_changes += 1;

                    let kind = match item.kind {
                        UseKind::Class => RefKind::Class,
                        UseKind::Function => RefKind::Function,
                        UseKind::Const => RefKind::Const,
                    };
                    self.name_refs.push(NameRef {
                        kind,
                        is_import: true,
                        call_form: CallForm::Other,
                        name: Name {
                            kind: php_ast::NameKind::FullyQualified,
                            text: self.reference_text(fqn.as_bytes()),
                            span: item.name_span,
                        },
                        ctx: self.ctx as u32,
                    });
                }
            }
        }
        if branching || matches!(stmt.kind, StmtKind::Unset(_) | StmtKind::Global(_)) {
            self.flow_facts[self.scope] = flow::FlowFacts::default();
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
        if self.collect_parameter_doc_spans
            && let Some(doc_span) = decl.doc_span
        {
            self.parameter_doc_spans.push((decl.name_span, doc_span));
        }
        self.record_deprecation(index, &decl.attrs);
        if let Some(ty) = &decl.return_type {
            self.ty(ty);
        }
        let saved_scope = self.scope;
        self.push_scope(
            ScopeKind::Function,
            decl.span,
            false,
            ObjectBinding::Unbound,
            Vec::new(),
        );

        let saved_function = self.function;
        let saved_class = self.class.take();
        let saved_alias_class = self.doc_alias_class.take();
        self.function = Some(index);
        self.params(&decl.params);
        let mut statements = decl
            .body
            .iter()
            .filter(|stmt| !matches!(stmt.kind, StmtKind::Nop));
        if !decl.by_ref
            && let Some(Stmt {
                kind: StmtKind::Return(Some(value)),
                ..
            }) = statements.next()
            && statements.next().is_none()
        {
            let value = unwrapped_expression(value);
            if matches!(value.kind, ExprKind::Closure(_) | ExprKind::ArrowFn(_)) {
                self.closure_factories
                    .push((value.span.start, index as u32));
            }
        }
        self.function_body(index, &decl.body, decl.return_type.as_ref());
        self.function = saved_function;
        self.class = saved_class;
        self.doc_alias_class = saved_alias_class;
        self.pop_scope(saved_scope);
    }

    fn function_body(&mut self, index: usize, body: &[Stmt], native: Option<&Type>) {
        let first_return = self.return_sites.len();
        let contract = self.return_contract(native, self.decls[index].doc.as_deref());
        let saved = std::mem::replace(&mut self.return_contract, contract);
        let first_call = self.calls.len();
        let shared_forwarding = self.shared_forwarding_calls(body);
        let array_wrapper = self.array_wrapper_body(index, body);
        self.stmts(body);
        if let Some((span, parameter, target)) = array_wrapper
            && let Some(call) = self.calls[first_call..]
                .iter_mut()
                .find(|call| call.span == span && call.enclosing == Some(index))
            && let Some(reference) = call.reference
        {
            if let super::index::ArrayWrapperTarget::Native {
                function,
                forwarding,
            } = &target
            {
                call.forwarded = Box::new([super::index::NamedCall {
                    targets: Box::new([super::index::NamedCallTarget::Function(Box::new([
                        function.to_string(),
                    ]))]),
                    labels: Box::default(),
                    unpacks: Box::new([NamedUnpack::WrapperParameter(index as u32)]),
                    forwarded_by: Box::new([forwarding.clone()]),
                }]);
            } else {
                self.array_call_inputs.push((
                    reference.get() - 1,
                    super::index::ArrayCallInput::Wrapper(index as u32),
                ));
            }
            self.array_wrappers.push((
                index as u32,
                super::index::ArrayWrapper {
                    parameter,
                    reference: reference.get() - 1,
                    target,
                },
            ));
        }
        if let Some(mut shared) = shared_forwarding {
            let calls = &mut self.calls[first_call..];
            if calls
                .iter()
                .filter(|call| shared.contains_key(&call.span.start))
                .count()
                == shared.len()
            {
                for call in calls {
                    if let Some(projected) = shared.remove(&call.span.start) {
                        call.forwarded = projected.forwarded.into_boxed_slice();
                        if projected.project_wrapper
                            && let Some(reference) = call.reference
                            && let [arg] = call.args.as_slice()
                        {
                            self.array_call_inputs.push((
                                reference.get() - 1,
                                super::index::ArrayCallInput::Shared(
                                    arg.name.as_deref().map(Box::from),
                                ),
                            ));
                        }
                    }
                }
            }
        }
        self.record_missing_return(body, first_call);
        self.return_contract = saved;
        let decl = &self.decls[index];
        let start = decl.span.start;
        let returns = &self.return_sites[first_return..];
        if self.generators.contains(&index) {
            return;
        }
        let infer_value = decl.return_type.is_none()
            && returns
                .iter()
                .any(|site| site.scope == self.scope && site.doc.is_some())
            && !decl
                .doc
                .as_deref()
                .is_some_and(|doc| docblock::parse(doc).return_annotations().next().is_some());
        let infer_callable =
            self.has_callable_return(first_return) && self.callable_body_possible(native);
        if !infer_value && !infer_callable {
            return;
        }
        let mut reachable = Vec::new();
        let Some(falls_through) = flow::body_return_paths(body, &mut reachable) else {
            return;
        };
        reachable.sort_unstable();
        if infer_callable && !falls_through {
            self.record_callable_body(start, first_return, &reachable);
        }
        if !infer_value {
            return;
        }
        let returns = &self.return_sites[first_return..];
        let mut summary = falls_through.then_some(TypeRef::Scalar("null"));
        for site in returns {
            let Some(doc) = site.doc else {
                continue;
            };
            let (owner, ty) = &self.doc_returns[doc];
            if *owner != index || reachable.binary_search(&site.start).is_err() {
                continue;
            }
            let ty = match (site.unstable, ty) {
                (true, _) => TypeRef::Unknown,
                (_, TypeRef::Scalar("void")) => TypeRef::Scalar("null"),
                (_, ty) => ty.clone(),
            };
            summary = Some(match summary {
                Some(previous) => union(previous, ty),
                None => ty,
            });
        }
        if let Some(ty) = summary
            && !matches!(ty, TypeRef::Unknown | TypeRef::Scalar("never" | "null"))
        {
            self.body_returns.push((index, ty));
        }
    }

    fn has_callable_return(&self, first_return: usize) -> bool {
        !self.generator_scopes.contains(&self.scope)
            && !self.scopes[self.scope].dynamic_locals
            && !self.scopes_with_references.contains(&self.scope)
            && self.return_sites[first_return..]
                .iter()
                .any(|site| site.scope == self.scope && !site.unstable && site.callable.is_some())
    }

    fn callable_body_possible(&self, native: Option<&Type>) -> bool {
        native.is_none_or(|native| types::CallableSlot::can_refine(&self.param_type(native)))
    }

    fn record_callable_body(&mut self, start: u32, first_return: usize, reachable: &[u32]) {
        let targets = self.return_sites[first_return..]
            .iter()
            .filter(|site| site.scope == self.scope && reachable.binary_search(&site.start).is_ok())
            .map(|site| {
                if site.unstable {
                    None
                } else {
                    site.callable.clone()
                }
            });
        if let Some(target) = types::CallbackResult::combine_callable_values(targets) {
            self.callable_body_returns
                .push(types::CallableBodyReturn { start, target });
        }
    }

    fn returned_callable(&self, expr: &Expr) -> Option<Arc<types::CallbackResult>> {
        use types::{CallbackResult, FactoryInvocation};
        let mut expr = expr;
        while let ExprKind::Parenthesized(inner) | ExprKind::Silence(inner) = &expr.kind {
            expr = inner;
        }
        if matches!(
            &expr.kind,
            ExprKind::Call(_, Some(_))
                | ExprKind::MethodCall(_, _, Some(_))
                | ExprKind::StaticCall(_, _, Some(_))
        ) && self.value_type(expr).alternatives().iter().all(|ty| {
            matches!(
                ty,
                TypeRef::IntegerArgument(_)
                    | TypeRef::Scalar(
                        "int"
                            | "float"
                            | "bool"
                            | "true"
                            | "false"
                            | "null"
                            | "void"
                            | "never"
                            | "resource"
                    )
            )
        }) {
            return None;
        }
        let (target, args, exact_receiver) = match &expr.kind {
            ExprKind::Call(callee, Some(args)) => {
                let target = if let ExprKind::Name(name) = &callee.kind {
                    Arc::new(CallbackResult::FunctionCallable {
                        candidates: self.contexts[self.ctx].function_candidates(name),
                        first_class: false,
                    })
                } else {
                    let target = self.returned_callable(callee)?;
                    if !target.is_call_target()
                        && !matches!(
                            target.as_ref(),
                            CallbackResult::FactoryParameter { .. } | CallbackResult::Branches(_)
                        )
                    {
                        return None;
                    }
                    target
                };
                (target, args, false)
            }
            ExprKind::MethodCall(receiver, MemberName::Ident(name), Some(args))
            | ExprKind::StaticCall(receiver, MemberName::Ident(name), Some(args)) => {
                let method_static = matches!(expr.kind, ExprKind::StaticCall(..));
                let mut receiver = receiver.as_ref();
                while let ExprKind::Parenthesized(inner) | ExprKind::Silence(inner) = &receiver.kind
                {
                    receiver = inner;
                }
                if method_static
                    && (!matches!(receiver.kind, ExprKind::Name(_))
                        || late_static_receiver(receiver))
                {
                    return None;
                }
                let receiver_type = if method_static {
                    self.static_receiver_type(receiver)
                } else {
                    self.value_type(receiver)
                };
                if matches!(receiver_type, TypeRef::Unknown | TypeRef::NullsafeChain(_)) {
                    return None;
                }
                let target = Arc::new(CallbackResult::MethodCallable {
                    receiver: receiver_type,
                    name: bytes_str(name),
                    method_static,
                    first_class: false,
                    method_scope: self.class.clone(),
                    late_static: false,
                });
                let exact_receiver = method_static
                    || matches!(
                        &receiver.kind, ExprKind::New(class, _) if matches!(class.kind, ExprKind::Name(_)) && !late_static_receiver(class)
                    );
                (target, args, exact_receiver)
            }
            ExprKind::Var(name) => {
                return self.callable_at(&String::from_utf8_lossy(name), expr.span.start);
            }
            _ => {
                return self
                    .callback_value_for(expr, true)
                    .filter(|value| value.is_callable_value());
            }
        };
        let local = self.factory_local_call == Some((self.scope, expr.span));
        let arguments = self.factory_arguments(args, local)?;
        Some(Arc::new(CallbackResult::FactoryCall(FactoryInvocation {
            target,
            arguments: (!arguments.is_empty()).then(|| arguments.into()),
            invocation_scope: self.class.clone(),
            exact_receiver,
        })))
    }

    fn factory_arguments(
        &self,
        args: &[Arg],
        mut local: bool,
    ) -> Option<Vec<types::FactoryArgument>> {
        let mut arguments = Vec::with_capacity(args.len());
        let mut written_named = false;
        let mut unpacked = false;
        let target = self.catalog.version().minor();
        let mut budget = 128;
        for arg in args {
            if arg.unpack {
                if written_named || target < (5, 6) {
                    return None;
                }
                unpacked = true;
                if let Some(fields) = literal_unpack_fields(&arg.value, target, &mut budget) {
                    for (key, value) in fields {
                        arguments.push(types::FactoryArgument::Value {
                            name: unpack_argument_name(key, target)?,
                            callable: self.factory_argument_callable(value),
                        });
                    }
                } else if local && let ExprKind::Var(name) = &unwrapped_expression(&arg.value).kind
                {
                    let fields = self
                        .factory_arrays
                        .get(String::from_utf8_lossy(name).as_ref())?;
                    budget = budget.checked_sub(fields.len())?;
                    arguments.extend(fields.iter().cloned());
                } else {
                    let expression = self.constant_expression(&arg.value, &mut budget, false)?;
                    arguments.push(types::FactoryArgument::Unpack(Arc::new(expression)));
                }
            } else {
                if unpacked && (arg.name.is_none() || target < (8, 1)) {
                    return None;
                }
                written_named |= arg.name.is_some();
                arguments.push(types::FactoryArgument::Value {
                    name: arg.name.as_deref().map(bytes_str),
                    callable: self.factory_argument_callable(&arg.value),
                });
            }
            local &= factory_read_only(&arg.value, 0);
        }
        Some(arguments)
    }

    fn factory_argument_callable(&self, expr: &Expr) -> Option<Arc<types::CallbackResult>> {
        use types::CallbackResult;
        let expr = unwrapped_expression(expr);
        self.returned_callable(expr).or_else(|| {
            if !matches!(
                expr.kind,
                ExprKind::Var(_) | ExprKind::New(..) | ExprKind::NewAnon(..)
            ) {
                return None;
            }
            let receiver = self.value_type(expr);
            types::CallbackResult::combine_callable_values(receiver.alternatives().iter().map(
                |alternative| {
                    match alternative {
                        TypeRef::LocalDocAlias(alias) => {
                            Some(CallbackResult::DocumentedCallable(Arc::clone(alias)))
                        }
                        TypeRef::StringLiteral(name) => literal_named_callable(name),
                        _ => super::callables::invokable_target(alternative),
                    }
                    .map(Arc::new)
                },
            ))
        })
    }

    fn member_container(&self, class: &str) -> Arc<str> {
        let mut containers = self.member_containers.borrow_mut();
        if let Some(container) = containers.get(class) {
            return Arc::clone(container);
        }
        let container = super::index_strings::intern(&class.to_lowercase());
        containers.insert(class.to_owned(), Arc::clone(&container));
        container
    }

    #[allow(clippy::too_many_arguments)] // mirrors the declaration fields one to one
    fn push_function_decl(
        &mut self,
        kind: DeclKind,
        name: &str,
        fqn: String,
        container: Option<&str>,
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
            container: container.map(|class| self.member_container(class)),
            name_span,
            span,
            line: self.line(name_span.start),
            detail: format!("{modifiers}function {name}{rendered_params}{ret}").into(),
            doc: clean_doc(doc).map(String::into_boxed_str),
            params: params.iter().map(|param| self.param_info(param)).collect(),
            return_type: return_type
                .as_ref()
                .map(render_type)
                .map(String::into_boxed_str),
            type_text: None,
            ctx: self.ctx as u32,
        });
        index
    }

    fn declare_class(&mut self, decl: &ClassDecl) {
        self.attrs(&decl.attrs);
        let Some(name_bytes) = &decl.name else {
            self.anonymous_members(decl);
            return;
        };
        let name = bytes_str(name_bytes);
        let fqn = self.contexts[self.ctx].class_name(&Name {
            kind: php_ast::NameKind::Unqualified,
            text: name_bytes.clone(),
            span: decl.name_span,
        });
        self.declare_class_body(decl, name, fqn, decl.name_span);
    }

    fn declare_class_body(
        &mut self,
        decl: &ClassDecl,
        name: String,
        fqn: String,
        name_span: Span,
    ) -> Option<usize> {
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
        if let Some(doc) = decl
            .doc
            .as_deref()
            .and_then(|doc| std::str::from_utf8(doc).ok())
            && (doc.contains("@property") || doc.contains("@method"))
            && let Some(token) = self.tokens[..self
                .tokens
                .partition_point(|token| token.start < name_span.start as usize)]
                .iter()
                .rev()
                .find(|token| {
                    token.kind == TokenKind::DocComment
                        && token.text(self.src.as_bytes()) == doc.as_bytes()
                })
        {
            let position = |offset: usize| {
                let line = self.line(offset as u32) - 1;
                let column = self.src[self.lines[line as usize] as usize..offset]
                    .encode_utf16()
                    .count() as u32;
                lsp_types::Position::new(line, column)
            };
            let properties: Vec<_> = docblock::readable_properties(doc)
                .map(|(param, offset)| {
                    let start = token.start + offset;
                    let end = start + 1 + param.name.len();
                    DocumentedProperty {
                        param,
                        range: lsp_types::Range::new(position(start), position(end)),
                    }
                })
                .collect();
            let methods: Vec<_> = docblock::methods(doc)
                .map(|(method, offset)| {
                    let start = token.start + offset;
                    let end = start + method.name.len();
                    DocumentedMethod {
                        method,
                        range: lsp_types::Range::new(position(start), position(end)),
                    }
                })
                .collect();
            if !properties.is_empty() || !methods.is_empty() {
                self.documented_members.push((
                    self.decls.len(),
                    DocumentedMembers {
                        properties,
                        methods,
                    },
                ));
            }
        }
        if kind == DeclKind::Trait {
            self.record_deprecation(self.decls.len(), &decl.attrs);
        }
        self.decls.push(Decl {
            kind,
            name,
            fqn: fqn.clone(),
            container: None,
            name_span,
            span: decl.span,
            line: decl.line,
            detail: header.into(),
            doc: clean_doc(decl.doc.as_deref()).map(String::into_boxed_str),
            params: Box::default(),
            return_type: None,
            type_text: decl
                .backing_type
                .as_ref()
                .map(render_type)
                .map(String::into_boxed_str),
            ctx: self.ctx as u32,
        });

        for parent in &decl.extends {
            let resolved = self.contexts[self.ctx].class_name(parent);
            self.heritage.push(Heritage {
                child: container.clone(),
                parent: resolved.to_lowercase(),
                kind: HeritageKind::Extends,
                type_text: None,
            });
            self.class_ref(parent);
        }
        for parent in &decl.implements {
            let resolved = self.contexts[self.ctx].class_name(parent);
            self.heritage.push(Heritage {
                child: container.clone(),
                parent: resolved.to_lowercase(),
                kind: HeritageKind::Implements,
                type_text: None,
            });
            self.class_ref(parent);
        }

        let saved_class = self.class.replace(Arc::from(fqn.as_str()));
        let class_index = self.decls.len() - 1;
        let alias_class = self.decls[class_index]
            .doc
            .as_deref()
            .filter(|doc| docblock::has_type_aliases(doc))
            .map(|_| class_index);
        let saved_alias_class = std::mem::replace(&mut self.doc_alias_class, alias_class);
        let constructor = self.class_members(decl, Some(&fqn));
        self.class = saved_class;
        self.doc_alias_class = saved_alias_class;
        constructor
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
                    self.record_constant(&constant.value);
                    self.record_deprecation(self.decls.len(), attrs);
                    self.decls.push(Decl {
                        kind: DeclKind::ClassConst,
                        fqn: member_fqn(class, &name),
                        name: name.clone(),
                        container: Some(self.member_container(class)),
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
                        )
                        .into(),
                        doc: clean_doc(constant.doc.as_deref()).map(String::into_boxed_str),
                        params: Box::default(),
                        return_type: None,
                        type_text: ty.as_ref().map(render_type).map(String::into_boxed_str),
                        ctx: self.ctx as u32,
                    });
                }
            }
            Member::Method(method) => {
                self.declare_method(method, class);
            }
            Member::UseTrait {
                traits,
                adaptations,
                ..
            } => {
                let annotations = traits
                    .first()
                    .and_then(|first| {
                        let before = self
                            .tokens
                            .partition_point(|token| token.end <= first.span.start as usize);
                        let keyword = self.tokens[..before]
                            .iter()
                            .rev()
                            .find(|token| !token.is_trivia())?;
                        self.doc_before(keyword.start as u32)
                    })
                    .map(|doc| docblock::parse(&doc).uses)
                    .unwrap_or_default();
                for name in traits {
                    let resolved = self.contexts[self.ctx].class_name(name);
                    if let Some(class) = class {
                        self.heritage.push(Heritage {
                            child: class.to_lowercase(),
                            parent: resolved.to_lowercase(),
                            kind: HeritageKind::UsesTrait,
                            type_text: annotations
                                .iter()
                                .find(|text| {
                                    types::class_of(&types::parse_type_text(
                                        text,
                                        &self.contexts[self.ctx],
                                        None,
                                        None,
                                    ))
                                    .is_some_and(|name| name.eq_ignore_ascii_case(&resolved))
                                })
                                .cloned(),
                        });
                    }
                    self.class_ref(name);
                }
                for adaptation in adaptations {
                    if let Some(class) = class {
                        self.record_trait_method_rule(class, adaptation);
                    }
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
                    if let Some(value) = value.as_ref().and_then(indexed_constant_literal) {
                        self.literal_constants.push((self.decls.len(), value));
                    }
                    self.record_deprecation(self.decls.len(), attrs);
                    self.decls.push(Decl {
                        kind: DeclKind::EnumCase,
                        fqn: member_fqn(class, &name),
                        name: name.clone(),
                        container: Some(self.member_container(class)),
                        name_span: *name_span,
                        span: *span,
                        line: self.line(name_span.start),
                        detail: format!("case {name}").into(),
                        doc: clean_doc(doc.as_deref()).map(String::into_boxed_str),
                        params: Box::default(),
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
            self.property_hooks(hooks);
        }
        let Some(class) = class else { return };
        let name = bytes_str(&prop.name);
        let type_text = ty.as_ref().map(render_type);
        if prop.hooks.is_some() {
            self.hooked_properties.push(self.decls.len());
        }
        self.decls.push(Decl {
            kind: DeclKind::Property,
            fqn: member_fqn(class, &name),
            name: name.clone(),
            container: Some(self.member_container(class)),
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
            )
            .into(),
            doc: clean_doc(prop.doc.as_deref()).map(String::into_boxed_str),
            params: Box::default(),
            return_type: None,
            type_text: type_text.map(String::into_boxed_str),
            ctx: self.ctx as u32,
        });
    }

    fn declare_method(&mut self, method: &Method, class: Option<&str>) -> usize {
        self.attrs(&method.attrs);
        let name = bytes_str(&method.name);
        let fqn = match class {
            Some(class) => member_fqn(class, &name.to_lowercase()),
            None => name.clone(),
        };
        let mut modifiers = modifier_text(&method.modifiers, "");
        if method.body.is_none() && !method.modifiers.is_abstract {
            modifiers.insert_str(0, "abstract ");
        }
        if name.eq_ignore_ascii_case("__construct")
            && let Some(class) = class
        {
            self.declare_promoted(&method.params, class);
        }
        let index = self.push_function_decl(
            DeclKind::Method,
            &name,
            fqn,
            class,
            method.name_span,
            method.span,
            &method.params,
            &method.return_type,
            method.doc.as_deref(),
            modifiers,
        );
        if self.collect_parameter_doc_spans
            && let Some(doc_span) = method.doc_span
        {
            self.parameter_doc_spans.push((method.name_span, doc_span));
        }
        self.record_deprecation(index, &method.attrs);
        if method.by_ref {
            self.decls[index].detail = self.decls[index]
                .detail
                .replacen("function ", "function &", 1)
                .into();
        }
        if let Some(ty) = &method.return_type {
            self.ty(ty);
        }
        let saved_scope = self.scope;
        self.push_scope(
            ScopeKind::Method,
            method.span,
            false,
            if method.modifiers.is_static {
                ObjectBinding::Unbound
            } else {
                ObjectBinding::Bound
            },
            Vec::new(),
        );

        let saved_function = self.function;
        self.function = Some(index);
        self.params(&method.params);
        if let Some(body) = &method.body {
            self.function_body(index, body, method.return_type.as_ref());
        }
        self.function = saved_function;
        self.pop_scope(saved_scope);
        index
    }

    fn anonymous_class_id(&self, decl: &ClassDecl) -> Option<String> {
        use std::fmt::Write;
        // Hex preserves case-sensitive paths and non-UTF-8 path bytes through
        // the same lowercase keys used for ordinary classes.
        let path = self.path?.as_os_str().as_encoded_bytes();
        let mut id =
            String::with_capacity(super::ANONYMOUS_CLASS_PREFIX.len() + path.len() * 2 + 11);
        id.push_str(super::ANONYMOUS_CLASS_PREFIX);
        for byte in path {
            write!(id, "{byte:02x}").expect("write to String");
        }
        write!(id, ":{}", decl.span.start).expect("write to String");
        Some(id)
    }

    fn anonymous_members(&mut self, decl: &ClassDecl) -> Option<usize> {
        if let Some(id) = self.anonymous_class_id(decl)
            && let Some(span) = self.anonymous_class_keyword(decl)
        {
            return self.declare_class_body(decl, "anonymous class".into(), id, span);
        }
        for name in decl.extends.iter().chain(&decl.implements) {
            self.class_ref(name);
        }
        let saved_class = self.class.take();
        let saved_alias_class = self.doc_alias_class.take();
        let constructor = self.class_members(decl, None);
        self.class = saved_class;
        self.doc_alias_class = saved_alias_class;
        constructor
    }

    fn class_members(&mut self, decl: &ClassDecl, class: Option<&str>) -> Option<usize> {
        let mut constructor = None;
        for member in &decl.members {
            match member {
                Member::Method(method) if method.name.eq_ignore_ascii_case(b"__construct") => {
                    constructor = Some(self.declare_method(method, class));
                }
                _ => self.member(member, class),
            }
        }
        constructor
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
                || modifiers.readonly
                || param.hooks.is_some())
            {
                continue;
            }
            let name = bytes_str(&param.name);
            let type_text = param.ty.as_ref().map(render_type);
            if param.hooks.is_some() {
                self.hooked_properties.push(self.decls.len());
            }
            self.decls.push(Decl {
                kind: DeclKind::Property,
                fqn: member_fqn(class, &name),
                name: name.clone(),
                container: Some(self.member_container(class)),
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
                )
                .into(),
                doc: clean_doc(param.doc.as_deref()).map(String::into_boxed_str),
                params: Box::default(),
                return_type: None,
                type_text: type_text.map(String::into_boxed_str),
                ctx: self.ctx as u32,
            });
        }
    }

    fn params(&mut self, params: &[Param]) {
        self.callback_params(params, None);
    }

    fn callback_params(
        &mut self,
        params: &[Param],
        context: Option<(usize, &Arc<types::CallbackCall>)>,
    ) {
        for (parameter, param) in params.iter().enumerate() {
            if param.by_ref {
                self.scopes_with_references.insert(self.scope);
            }
            self.attrs(&param.attrs);
            self.declare(&bytes_str(&param.name));
            self.var(&param.name, param.name_span, true);
            self.vars.last_mut().expect("recorded parameter").origin = VariableOrigin::ExternalName;
            let body_type = |ty| {
                if param.variadic {
                    types::variadic_array(ty)
                } else {
                    ty
                }
            };
            let native = param.ty.as_ref().map(|ty| {
                self.ty(ty);
                self.param_type(ty)
            });
            if !param.variadic && !param.by_ref && native == Some(TypeRef::Scalar("string")) {
                self.native_string_parameters.insert(param.name_span.start);
            }
            let scope = &self.scopes[self.scope];
            if !param.variadic
                && !param.by_ref
                && scope.kind != ScopeKind::PropertyHook
                && native.as_ref().is_none_or(types::CallableSlot::can_refine)
            {
                let callback = types::CallbackResult::FactoryParameter {
                    body: scope.span.start,
                    position: parameter,
                };
                self.record_callable(
                    &String::from_utf8_lossy(&param.name),
                    param.name_span.start,
                    Some(Arc::new(callback)),
                );
            }
            if let Some(ty) =
                self.doc_param_type(&bytes_str(&param.name), native.as_ref(), param.variadic)
            {
                self.push_value(&param.name, ty, param.name_span.start);
            } else if let Some(ty) = native {
                self.push_value(&param.name, body_type(ty), param.name_span.start);
            } else if let Some((argument, call)) = context {
                let ty = TypeRef::CallbackParameter(Arc::new(types::CallbackParameter {
                    call: Arc::clone(call),
                    argument,
                    parameter,
                    variadic: param.variadic,
                    span: param.name_span,
                }));
                self.push_value(&param.name, ty, param.name_span.start);
            } else if param.variadic {
                self.push_value(&param.name, TypeRef::Scalar("array"), param.name_span.start);
            }
            if let Some(default) = &param.default {
                self.expr(default);
            }
            if let Some(hooks) = &param.hooks {
                self.property_hooks(hooks);
            }
        }
    }

    fn property_hooks(&mut self, hooks: &[php_ast::PropertyHook]) {
        let saved_contract = self.return_contract.take();
        let saved_scope = self.scope;
        for hook in hooks {
            self.attrs(&hook.attrs);
            self.push_scope(
                ScopeKind::PropertyHook,
                hook.span,
                false,
                ObjectBinding::Bound,
                Vec::new(),
            );
            if let Some(params) = &hook.params {
                self.params(params);
            }
            match &hook.body {
                HookBody::None => {}
                HookBody::Block(body) => self.stmts(body),
                HookBody::Short(expr) => self.expr(expr),
            }
            self.pop_scope(saved_scope);
        }
        self.return_contract = saved_contract;
    }

    fn param_info(&self, param: &Param) -> ParamInfo {
        ParamInfo {
            name_range: (param.name_span.end > param.name_span.start).then(|| {
                lsp_types::Range::new(
                    self.source_position(param.name_span.start),
                    self.source_position(param.name_span.end),
                )
            }),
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
                let mut text = String::new();
                if let Some(ty) = &param.ty {
                    text.push_str(&render_type(ty));
                    text.push(' ');
                }
                if param.by_ref {
                    text.push('&');
                }
                if param.variadic {
                    text.push_str("...");
                }
                text.push('$');
                text.push_str(&bytes_str(&param.name));
                if let Some(default) = &param.default {
                    text.push_str(" = ");
                    text.push_str(&self.slice(default.span));
                }
                text
            })
            .collect();
        format!("({})", parts.join(", "))
    }

    fn record_trait_method_rule(&mut self, class: &str, adaptation: &TraitAdaptation) {
        use super::MemberVisibility;
        use super::TraitMethodRule;
        let class_name = |name: &Name| self.contexts[self.ctx].class_name(name).to_lowercase();
        let visibility = |modifiers: &Modifiers| {
            if modifiers.private {
                Some(MemberVisibility::Private)
            } else if modifiers.protected {
                Some(MemberVisibility::Protected)
            } else if modifiers.public {
                Some(MemberVisibility::Public)
            } else {
                None
            }
        };
        let rule = match adaptation {
            TraitAdaptation::Precedence {
                trait_name,
                method,
                instead_of,
                ..
            } => TraitMethodRule::Precedence {
                source: class_name(trait_name),
                method: bytes_str(method),
                excluded: instead_of.iter().map(class_name).collect(),
            },
            TraitAdaptation::Alias {
                trait_name,
                method,
                alias: Some(alias),
                alias_span: Some(alias_span),
                name_span,
                modifiers,
                ..
            } => TraitMethodRule::Alias(super::TraitAlias {
                owner: class.to_lowercase(),
                source: trait_name.as_ref().map(class_name),
                method: bytes_str(method).to_lowercase(),
                method_span: *name_span,
                name: bytes_str(alias),
                span: *alias_span,
                visibility: visibility(modifiers),
            }),
            TraitAdaptation::Alias {
                trait_name,
                method,
                modifiers,
                alias: None,
                name_span,
                ..
            } => {
                let Some(visibility) = visibility(modifiers) else {
                    return;
                };
                TraitMethodRule::Visibility {
                    source: trait_name.as_ref().map(class_name),
                    method: bytes_str(method).to_lowercase(),
                    method_span: *name_span,
                    visibility,
                }
            }
            TraitAdaptation::Alias { .. } => return,
        };
        self.trait_method_rules
            .entry(class.to_lowercase())
            .or_default()
            .push(rule);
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
                    call_syntax: MemberCallSyntax::default(),
                    kind: MemberKind::Method,
                    is_static: false,
                    object_binding: ObjectBinding::Unbound,
                    name: self.shared_string(&String::from_utf8_lossy(method)),
                    span: *name_span,
                    receiver,
                    enclosing_class: self.class.clone(),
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
                        .map(|class| Receiver::Class(Arc::clone(class)))
                        .unwrap_or(Receiver::Unknown),
                };
                self.member_refs.push(MemberRef {
                    call_syntax: MemberCallSyntax::default(),
                    kind: MemberKind::Method,
                    is_static: false,
                    object_binding: ObjectBinding::Unbound,
                    name: self.shared_string(&String::from_utf8_lossy(method)),
                    span: *name_span,
                    receiver,
                    enclosing_class: self.class.clone(),
                    ctx: self.ctx as u32,
                });
            }
        }
    }

    // ---- expressions ----

    fn visit_tolerated_read(&mut self, expr: &Expr) {
        let saved = self.protected_this_read;
        if let Some(span) = bare_this(expr) {
            self.protected_this_read = Some(span);
        }
        self.guard += 1;
        self.expr(expr);
        self.guard -= 1;
        self.protected_this_read = saved;
    }

    fn expr(&mut self, expr: &Expr) {
        self.expr_with_closure_use(expr, false);
    }

    fn expr_with_closure_use(&mut self, expr: &Expr, retained: bool) {
        if self.collect_parameter_doc_spans {
            match &expr.kind {
                ExprKind::Closure(_) | ExprKind::ArrowFn(_) if !retained => {
                    self.escaped_closures.insert(expr.span.start);
                }
                ExprKind::Var(_) if retained => {
                    self.retained_closure_reads.insert(expr.span.start);
                }
                _ => {}
            }
        }
        if matches!(expr.kind, ExprKind::Yield(..) | ExprKind::YieldFrom(..))
            && self.scopes[self.scope].kind != ScopeKind::ArrowFn
            && let Some(function) = self.function
        {
            self.generators.insert(function);
        }
        if matches!(expr.kind, ExprKind::Yield(..) | ExprKind::YieldFrom(..)) {
            self.generator_scopes.insert(self.scope);
        }
        match &expr.kind {
            ExprKind::Str(text) => {
                if let Some(name) = std::str::from_utf8(text).ok().and_then(literal_symbol_name) {
                    self.callable_string_hashes.insert(callable_name_hash(name));
                }
            }
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Magic(_) => {}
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
                    is_import: false,
                    call_form: CallForm::Other,
                    name: self.reference_name(name),
                    ctx: self.ctx as u32,
                });
            }
            ExprKind::VarVar(inner) => {
                // A dynamically named variable can be written through a
                // reference argument as well as an assignment target.
                self.scopes[self.scope].dynamic_locals = true;
                self.expr(inner);
            }
            ExprKind::Dim(base, index) => {
                self.expr(base);
                if let Some(index) = index {
                    self.expr(index);
                    self.remember_isset_read(expr, base);
                }
            }
            ExprKind::Prop(receiver, member) | ExprKind::NullsafeProp(receiver, member) => {
                self.expr(receiver);
                let access = if matches!(expr.kind, ExprKind::NullsafeProp(..)) {
                    PropertyAccess::Nullsafe
                } else {
                    PropertyAccess::Instance
                };
                if self.flow_facts[self.scope].member.is_some()
                    && access == PropertyAccess::Instance
                    && let MemberName::Ident(name) = member
                {
                    self.remember_member_read(
                        expr,
                        receiver,
                        docblock::AssertedMember::Property(bytes_str(name)),
                    );
                }
                self.remember_isset_read(expr, receiver);
                let ty = self.value_type(receiver);
                self.record_member_access(
                    receiver,
                    member,
                    MemberKind::Property,
                    &None,
                    ty,
                    access,
                );
            }
            ExprKind::StaticProp(class, name) => {
                // `Foo::$bar` is a property fetch, not a variable read. Zend
                // parses the `$bar` as a simple variable expression; record it
                // as a member reference so navigation and diagnostics see it.
                self.expr(class);
                if let ExprKind::Var(var) = &name.kind {
                    let member = MemberName::Ident(var.clone());
                    let ty = self.static_receiver_type(class);
                    self.record_member_access(
                        class,
                        &member,
                        MemberKind::Property,
                        &None,
                        ty,
                        PropertyAccess::Static,
                    );
                } else {
                    self.expr(name);
                }
            }
            ExprKind::ClassConst(class, member) => {
                self.expr(class);
                if member_name(member) != b"class" {
                    let ty = self.static_receiver_type(class);
                    self.record_member_access(
                        class,
                        member,
                        MemberKind::ClassConst,
                        &None,
                        ty,
                        PropertyAccess::Static,
                    );
                }
            }
            ExprKind::Call(callee, args) => {
                if let ExprKind::Name(name) = &callee.kind {
                    // Arguments first: their assignment targets must be
                    // visible to the argument types recorded below.
                    let first_argument_call = self.calls.len();
                    self.args_with_context(args, false, |walker| {
                        let candidates = walker.contexts[walker.ctx].function_candidates(name);
                        types::CallbackCallee::Function {
                            candidates: candidates.into(),
                        }
                    });
                    self.name_refs.push(NameRef {
                        kind: RefKind::Function,
                        is_import: false,
                        call_form: match args {
                            Some(args) if args.is_empty() => CallForm::Empty,
                            Some(_) => CallForm::Arguments,
                            None => CallForm::Other,
                        },
                        name: self.reference_name(name),
                        ctx: self.ctx as u32,
                    });
                    if args.is_some() {
                        let context = &self.contexts[self.ctx];
                        if context.may_call_global_function(name, "extract")
                            || context.may_call_global_function(name, "parse_str")
                            || has_untracked_call_arguments(args)
                        {
                            self.scopes_with_untracked_call_writes.insert(self.scope);
                        }
                        self.record_function_call(
                            CallTarget::Function(name.clone()),
                            name.span,
                            args,
                            std::num::NonZeroU32::new(self.name_refs.len() as u32),
                            None,
                            first_argument_call,
                        );
                        self.record_call_outputs(expr.span.end);
                    }
                } else {
                    self.expr_with_closure_use(callee, args.is_some());
                    let factory = args
                        .as_ref()
                        .and_then(|_| self.immediate_factory_reference(callee));
                    // The callable is evaluated before its arguments, which
                    // may themselves reassign the same local variable.
                    let target = args.as_ref().and_then(|_| self.call_target(callee));
                    if let Some(args) = args {
                        let may_pass_array = args
                            .iter()
                            .any(|arg| arg.unpack || may_carry_array(&arg.value));
                        if (may_pass_array
                            || (factory.is_none() && !self.indirect_factory_invocation))
                            && !target
                                .as_deref()
                                .is_some_and(|target| self.record_callable_use(target))
                        {
                            self.opaque_array_invocation |= may_pass_array;
                            self.indirect_factory_invocation |= factory.is_none();
                        }
                    }
                    let has_named_arguments = args
                        .iter()
                        .flatten()
                        .any(|arg| arg.name.is_some() || arg.unpack);
                    let indirect_callee = has_named_arguments
                        .then(|| self.indirect_callee(callee))
                        .flatten();
                    let first_argument_call = self.calls.len();
                    self.args(args);
                    self.record_untracked_call_writes(args);
                    let before = self.calls.len();
                    if let Some(target) = target.or_else(|| {
                        has_named_arguments
                            .then(|| Arc::new(types::CallbackResult::Type(TypeRef::Unknown)))
                    }) {
                        self.record_function_call(
                            CallTarget::Callable(target),
                            callee.span,
                            args,
                            None,
                            indirect_callee,
                            first_argument_call,
                        );
                    }
                    if let Some(reference) = factory {
                        let invocation = self
                            .calls
                            .get(before)
                            .map_or_else(Default::default, Into::into);
                        self.factory_invocations.push((reference, invocation));
                    }
                }
            }
            ExprKind::MethodCall(receiver, member, args)
            | ExprKind::NullsafeMethodCall(receiver, member, args) => {
                self.expr(receiver);
                self.method_args(receiver, member, args, false);
                let access = if matches!(expr.kind, ExprKind::NullsafeMethodCall(..)) {
                    PropertyAccess::Nullsafe
                } else {
                    PropertyAccess::Instance
                };
                let receiver_type = self.value_type(receiver);
                if access == PropertyAccess::Nullsafe
                    || !matches!(member, MemberName::Ident(_))
                    || receiver_type == TypeRef::Unknown
                    || has_untracked_call_arguments(args)
                {
                    self.record_untracked_call_writes(args);
                }
                self.record_member_access(
                    receiver,
                    member,
                    MemberKind::Method,
                    args,
                    receiver_type,
                    access,
                );
                if args.is_some() && access == PropertyAccess::Instance {
                    self.record_call_outputs(expr.span.end);
                }
                if self.flow_facts[self.scope].member.is_some()
                    && let Some(args) = args
                {
                    let name = match member {
                        MemberName::Ident(name) if access == PropertyAccess::Instance => {
                            Some(name.as_slice())
                        }
                        _ => None,
                    };
                    if let Some(name) = name.filter(|_| args.is_empty()) {
                        self.remember_member_read(
                            expr,
                            receiver,
                            docblock::AssertedMember::Getter(bytes_str(name).to_ascii_lowercase()),
                        );
                    }
                    self.member_call_effect(receiver, name, args.is_empty());
                }
                if args.is_some() {
                    self.flow_facts[self.scope].accesses = None;
                }
            }
            ExprKind::StaticCall(class, member, args) => {
                self.expr(class);
                self.method_args(class, member, args, true);
                let receiver_type = self.static_receiver_type(class);
                if !matches!(member, MemberName::Ident(_))
                    || receiver_type == TypeRef::Unknown
                    || has_untracked_call_arguments(args)
                {
                    self.record_untracked_call_writes(args);
                }
                self.record_member_access(
                    class,
                    member,
                    MemberKind::Method,
                    args,
                    receiver_type,
                    PropertyAccess::Static,
                );
                if args.is_some() {
                    self.record_call_outputs(expr.span.end);
                }
            }
            ExprKind::New(class, args) => {
                self.expr(class);
                self.args(args);
                self.record_untracked_call_writes(args);
                self.constructor_call(class, args);
            }
            ExprKind::NewAnon(decl, args) => {
                self.attrs(&decl.attrs);
                self.args(args);
                self.record_untracked_call_writes(args);
                let constructor = self.anonymous_members(decl);
                self.anonymous_constructor_call(expr.span.start, decl, args, constructor);
            }
            ExprKind::Name(name) => self.class_ref(name),
            ExprKind::Assign(left, right) => {
                // The value exists only once the right side has been
                // evaluated, so `$x = $x + 1` still reads an undefined `$x`.
                self.record_assignment_target(left, right.span.end);
                self.expr_with_closure_use(
                    right,
                    retained && matches!(left.kind, ExprKind::Var(_)),
                );
                if let ExprKind::Var(var) = &left.kind {
                    // A preceding `/** @var T */` refines the inferred type.
                    let documented = self.doc_before(left.span.start).and_then(|doc| {
                        let text = docblock::parse(&doc).var?;
                        if let Some(owner) = self.doc_alias_owner(&text) {
                            return Some(TypeRef::LocalDocAlias(Arc::new(types::LocalDocAlias {
                                owner,
                                text,
                                source: types::LocalDocSource::Assignment(self.value_type(right)),
                            })));
                        }
                        self.doc_type(&text, &self.contexts[self.ctx])
                    });
                    let ty = documented.unwrap_or_else(|| self.value_type(right));
                    self.push_value(var, ty, right.span.end);
                    if let Some(callback) = self.assigned_callable(right) {
                        self.record_callable(
                            &String::from_utf8_lossy(var),
                            right.span.end,
                            Some(callback),
                        );
                    }
                } else if matches!(left.kind, ExprKind::Array(..)) {
                    self.bind_pattern(left, self.value_type(right), right.span.end);
                }
            }
            ExprKind::AssignRef(left, right) => {
                self.scopes_with_references.insert(self.scope);
                self.assign_target(left, right.span.end);
                // `$x = &$y` creates an undefined `$y`.
                self.guard += 1;
                self.expr(right);
                self.guard -= 1;
                if let ExprKind::Var(var) = &left.kind {
                    self.push_value(var, TypeRef::Unknown, right.span.end);
                }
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
            ExprKind::Coalesce(left, right) => self.coalesce_expression(expr, left, right),
            ExprKind::And(..) | ExprKind::Or(..) => self.short_circuit_expression(expr),
            ExprKind::Binary(_, left, right) | ExprKind::Pipe(left, right) => {
                self.expr(left);
                self.expr(right);
            }
            ExprKind::Unary(_, inner)
            | ExprKind::Cast(_, inner)
            | ExprKind::VoidCast(inner)
            | ExprKind::Clone(inner)
            | ExprKind::Print(inner)
            | ExprKind::YieldFrom(inner) => self.expr(inner),
            ExprKind::Parenthesized(inner) => self.expr_with_closure_use(inner, retained),
            ExprKind::Include(kind, inner) => {
                // Include, require and eval execute with the caller's locals.
                self.scopes[self.scope].dynamic_locals = true;
                if *kind != php_ast::IncludeKind::Eval
                    && let Some(path) = self
                        .path
                        .and_then(|source| static_include_path(inner, source, 0))
                    && path.is_absolute()
                {
                    self.factory_includes.insert(path);
                } else {
                    self.indirect_factory_invocation = true;
                }
                self.expr(inner);
            }
            ExprKind::Throw(inner) => {
                self.expr(inner);
                if let Some(function) = self.function {
                    let ty = self.value_type(inner);
                    self.throw_sites.push(super::ThrowSite {
                        function,
                        offset: expr.span.start,
                        ty,
                    });
                }
            }
            ExprKind::Silence(inner) => {
                let saved = self.silenced_scope.replace(self.scope);
                self.visit_tolerated_read(inner);
                self.silenced_scope = saved;
            }
            ExprKind::Empty(inner) => self.visit_tolerated_read(inner),
            ExprKind::PreInc(inner)
            | ExprKind::PreDec(inner)
            | ExprKind::PostInc(inner)
            | ExprKind::PostDec(inner) => {
                // `$x++` reads the old value before writing the new one.
                self.expr(inner);
                self.assign_target(inner, expr.span.end);
                if let ExprKind::Var(var) = &inner.kind {
                    self.push_value(var, TypeRef::Unknown, expr.span.end);
                }
            }
            ExprKind::Conditional(cond, then, els) => {
                self.conditional_expression(expr, cond, then.as_deref(), els);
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
            ExprKind::Isset(exprs) => self.isset_expression(expr, exprs),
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
                    self.flow_facts[self.scope] = flow::FlowFacts::default();
                    if let Some(conds) = &arm.conds {
                        self.exprs(conds);
                    }
                    self.expr(&arm.body);
                }
            }
            ExprKind::Closure(closure) => self.closure(closure, expr.span, None),
            ExprKind::ArrowFn(arrow) => self.arrow(arrow, expr.span, None),
        }
        let facts = &self.flow_facts[self.scope];
        if facts.member.is_some() || facts.accesses.is_some() {
            match &expr.kind {
                ExprKind::Assign(target, _)
                | ExprKind::AssignOp(_, target, _)
                | ExprKind::AssignCoalesce(target, _)
                | ExprKind::PreInc(target)
                | ExprKind::PreDec(target)
                | ExprKind::PostInc(target)
                | ExprKind::PostDec(target) => {
                    self.member_write_effect(target);
                }
                ExprKind::Call(_, Some(_))
                | ExprKind::StaticCall(_, _, Some(_))
                | ExprKind::New(..)
                | ExprKind::NewAnon(..)
                | ExprKind::AssignRef(..)
                | ExprKind::Pipe(..)
                | ExprKind::Include(..)
                | ExprKind::Clone(..)
                | ExprKind::CloneWith(..)
                | ExprKind::Yield(..)
                | ExprKind::YieldFrom(..)
                | ExprKind::Match(..) => self.flow_facts[self.scope] = flow::FlowFacts::default(),
                _ => {}
            }
        }
    }

    fn arrow(
        &mut self,
        arrow: &php_ast::ArrowFn,
        span: Span,
        context: Option<(usize, &Arc<types::CallbackCall>)>,
    ) {
        self.attrs(&arrow.attrs);
        if let Some(ty) = &arrow.return_type {
            self.ty(ty);
        }
        let saved_scope = self.scope;
        self.push_scope(
            ScopeKind::ArrowFn,
            span,
            true,
            self.scopes[saved_scope]
                .object_binding
                .for_closure(arrow.is_static),
            Vec::new(),
        );
        self.scopes[self.scope].guarded_captures = self.flow_facts[saved_scope].defined_names();
        self.record_closure_rename(&arrow.params, arrow.doc_span);
        let saved_function = self.function.take();
        self.callback_params(&arrow.params, context);
        self.function = saved_function;
        let contract =
            self.inline_return_contract(arrow.return_type.as_ref(), arrow.doc.as_deref());
        let saved = std::mem::replace(&mut self.return_contract, contract);
        self.expr(&arrow.body);
        if !self.generator_scopes.contains(&self.scope)
            && !self.scopes[self.scope].dynamic_locals
            && !self.scopes_with_references.contains(&self.scope)
            && self.callable_body_possible(arrow.return_type.as_ref())
            && let Some(target) = self.returned_callable(&arrow.body)
        {
            self.callable_body_returns.push(types::CallableBodyReturn {
                start: span.start,
                target,
            });
        }
        self.record_return_check(arrow.body.span, Some(&arrow.body), true);
        self.return_contract = saved;
        self.pop_scope(saved_scope);
    }

    fn record_closure_rename(&mut self, params: &[Param], doc_span: Option<Span>) {
        if !self.collect_parameter_doc_spans || params.is_empty() {
            return;
        }
        self.closure_renames.push(super::ClosureRename {
            scope: self.scope,
            params: params
                .iter()
                .map(|param| (param.name_span, param.variadic))
                .collect(),
            doc_span,
            escapes: false,
        });
    }

    fn finish_closure_renames(&mut self) {
        if self.closure_renames.is_empty() {
            return;
        }
        #[derive(Default)]
        struct Alias {
            closures: HashSet<u32>,
            writes: HashSet<u32>,
            unsafe_use: bool,
        }
        let mut aliases = HashMap::<(usize, &str), Alias>::new();
        let mut names = HashSet::new();
        for (name, assignments) in &self.callable_returns {
            for assignment in assignments {
                let Some(callback) = &assignment.callback else {
                    continue;
                };
                let mut closures = HashSet::new();
                let mut alternatives = false;
                callback.visit_call_targets(&mut |branch| {
                    if let types::CallbackResult::ClosureCallable { signature, .. } = branch {
                        closures.insert(signature.start);
                    } else {
                        alternatives = true;
                    }
                });
                if closures.is_empty() {
                    continue;
                }
                let scope = binding_scope(&self.scopes, assignment.scope, name);
                let alias = aliases.entry((scope, name)).or_default();
                alias.closures.extend(closures);
                alias.writes.insert(assignment.at);
                alias.unsafe_use |= alternatives
                    || scope == 0
                    || scope != assignment.scope
                    || self.scopes[scope].dynamic_locals
                    || self.scopes_with_references.contains(&scope);
                names.insert(name.as_str());
            }
        }
        for var in &self.vars {
            if !names.contains(var.name.as_str()) {
                continue;
            }
            let scope = binding_scope(&self.scopes, var.scope, &var.name);
            if let Some(alias) = aliases.get_mut(&(scope, var.name.as_str())) {
                let retained = if var.write {
                    alias.writes.contains(&var.at) && var.origin == VariableOrigin::Ordinary
                } else {
                    self.retained_closure_reads.contains(&var.span.start)
                };
                alias.unsafe_use |= scope != var.scope || !retained;
            }
        }
        let dynamic_scopes: HashSet<_> = if aliases.is_empty() {
            HashSet::new()
        } else {
            self.calls
                .iter()
                .filter_map(|call| {
                    let CallTarget::Function(name) = &call.target else {
                        return None;
                    };
                    self.contexts
                        .get(call.ctx as usize)?
                        .function_candidates(name)
                        .iter()
                        .any(|name| accesses_local_symbols(name))
                        .then_some(call.scope)
                })
                .collect()
        };
        for ((scope, _), alias) in aliases {
            if alias.unsafe_use || alias.closures.len() != 1 || dynamic_scopes.contains(&scope) {
                self.escaped_closures.extend(alias.closures);
            }
        }
        for closure in &mut self.closure_renames {
            closure.escapes = self
                .escaped_closures
                .contains(&self.scopes[closure.scope].span.start);
        }
    }

    fn closure(
        &mut self,
        closure: &Closure,
        span: Span,
        context: Option<(usize, &Arc<types::CallbackCall>)>,
    ) {
        self.attrs(&closure.attrs);
        let saved_scope = self.scope;
        for capture in closure.uses.iter().filter(|capture| capture.by_ref) {
            // Creating a by-reference capture also initializes its outer binding.
            self.var_at(&capture.name, capture.name_span, true, span.end);
        }
        let captures = closure
            .uses
            .iter()
            .map(|capture| bytes_str(&capture.name))
            .collect();
        self.push_scope(
            ScopeKind::Closure,
            span,
            false,
            self.scopes[saved_scope]
                .object_binding
                .for_closure(closure.is_static),
            captures,
        );
        self.record_closure_rename(&closure.params, closure.doc_span);
        if let Some(ty) = &closure.return_type {
            self.ty(ty);
        }
        for capture in &closure.uses {
            if capture.by_ref {
                self.scopes_with_references
                    .extend([self.scope, saved_scope]);
            }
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
            if !capture.by_ref {
                let occurrence = self.vars.last_mut().expect("recorded closure capture");
                occurrence.origin = VariableOrigin::ValueCapture;
                // Coalescing a closure value does not silence evaluation of
                // its use-list. An explicit @ or an outer guard can.
                occurrence.guarded = self.silenced_scope == Some(saved_scope)
                    || self.flow_facts[saved_scope].defines(&capture.name);
            }
        }
        let saved_function = self.function.take();
        self.callback_params(&closure.params, context);
        let contract =
            self.inline_return_contract(closure.return_type.as_ref(), closure.doc.as_deref());
        let saved = std::mem::replace(&mut self.return_contract, contract);
        let first_call = self.calls.len();
        let first_return = self.return_sites.len();
        self.stmts(&closure.body);
        self.record_missing_return(&closure.body, first_call);
        if self.has_callable_return(first_return)
            && self.callable_body_possible(closure.return_type.as_ref())
        {
            let mut reachable = Vec::new();
            if flow::body_return_paths(&closure.body, &mut reachable) == Some(false) {
                reachable.sort_unstable();
                self.record_callable_body(span.start, first_return, &reachable);
            }
        }
        self.return_contract = saved;
        self.function = saved_function;
        self.pop_scope(saved_scope);
    }

    fn array_item(&mut self, item: &ArrayItem) {
        if item.by_ref {
            self.scopes_with_references.insert(self.scope);
        }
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

    fn record_untracked_call_writes(&mut self, args: &Option<Vec<Arg>>) {
        if args.iter().flatten().any(|arg| {
            arg.unpack || matches!(unwrapped_expression(&arg.value).kind, ExprKind::Var(_))
        }) {
            self.scopes_with_untracked_call_writes.insert(self.scope);
        }
    }

    fn indirect_callee(&self, callee: &Expr) -> Option<Box<types::IndirectCallee>> {
        use types::IndirectCallee;

        match &unwrapped_expression(callee).kind {
            ExprKind::Var(name) => {
                let name = String::from_utf8_lossy(name);
                let binding = binding_scope(&self.scopes, self.scope, &name);
                let mut scope = self.scope;
                loop {
                    if scope == 0
                        || self.scopes[scope].dynamic_locals
                        || self.scopes_with_references.contains(&scope)
                        || self.scopes_with_untracked_call_writes.contains(&scope)
                    {
                        return None;
                    }
                    if scope == binding {
                        break;
                    }
                    scope = self.scopes[scope].parent?;
                }
                let value = self.value_type(callee);
                if self
                    .vars
                    .iter()
                    .rev()
                    .find(|var| {
                        var.write
                            && var.at <= callee.span.start
                            && var.name == name
                            && binding_scope(&self.scopes, var.scope, &name) == binding
                    })
                    .is_some_and(|write| self.native_string_parameters.contains(&write.span.start))
                {
                    return Some(Box::new(IndirectCallee::NativeStringParameter(value)));
                }
                matches!(value, TypeRef::FunctionReturn(_) | TypeRef::CallOutput(..))
                    .then(|| Box::new(IndirectCallee::InferredValue(value)))
            }
            ExprKind::Call(name, Some(_)) if let ExprKind::Name(name) = &name.kind => {
                let candidates = self.contexts[self.ctx].function_candidates(name);
                Some(Box::new(IndirectCallee::DirectFunction(
                    candidates.into_boxed_slice(),
                )))
            }
            _ => None,
        }
    }

    fn method_args(
        &mut self,
        receiver: &Expr,
        member: &MemberName,
        args: &Option<Vec<Arg>>,
        method_static: bool,
    ) {
        let MemberName::Ident(name) = member else {
            self.args(args);
            return;
        };
        self.args_with_context(args, method_static, |walker| {
            let receiver = if method_static {
                walker.static_receiver_type(receiver)
            } else {
                walker.value_type(receiver)
            };
            types::CallbackCallee::Method {
                receiver,
                name: bytes_str(name),
            }
        });
    }

    fn args_with_context(
        &mut self,
        args: &Option<Vec<Arg>>,
        method_static: bool,
        callee: impl FnOnce(&Self) -> types::CallbackCallee,
    ) {
        let Some(args) = args else { return };
        let mut callee = Some(callee);
        let mut call = None;
        for (position, arg) in args.iter().enumerate() {
            if arg.unpack {
                callee = None;
                call = None;
            }
            let expr = &arg.value;
            let params = match &expr.kind {
                ExprKind::Closure(closure) => closure.params.as_slice(),
                ExprKind::ArrowFn(arrow) => arrow.params.as_slice(),
                _ => &[],
            };
            if !params.iter().any(|param| param.ty.is_none()) {
                self.expr(expr);
                continue;
            }
            if let Some(callee) = callee.take() {
                // Capture the enclosing argument types before entering the
                // callback. Its result models its own parameters symbolically.
                call = Some(Arc::new(types::CallbackCall {
                    callee: callee(self),
                    args: self.deferred_arguments(args, method_static),
                }));
            }
            let context = call.as_ref().map(|call| (position, call));
            if self.collect_parameter_doc_spans {
                self.escaped_closures.insert(expr.span.start);
            }
            match &expr.kind {
                ExprKind::Closure(closure) => self.closure(closure, expr.span, context),
                ExprKind::ArrowFn(arrow) => self.arrow(arrow, expr.span, context),
                _ => unreachable!("callback has parameters"),
            }
        }
    }

    fn callback_returns(&self, args: &[Arg]) -> Vec<types::CallbackReturn> {
        args.iter()
            .take_while(|arg| !arg.unpack)
            .enumerate()
            .filter_map(|(position, arg)| {
                let result = self.callback_value(&arg.value)?;
                Some(types::CallbackReturn { position, result })
            })
            .collect()
    }

    fn callback_value(&self, expr: &Expr) -> Option<Arc<types::CallbackResult>> {
        self.callback_value_for(expr, false)
    }

    fn constant_callback(&self, expr: &Expr) -> Option<Arc<types::CallbackResult>> {
        use types::{CallbackResult, ConstantCallback};

        let value = match &expr.kind {
            ExprKind::Const(_) | ExprKind::ClassConst(..) => {
                let expression = self.constant_expression(expr, &mut 16, false)?;
                if !matches!(expression, ConstantValue::Reference(_)) {
                    return None;
                }
                expression
            }
            ExprKind::Dim(base, Some(key)) => {
                let target = self.callback_value(base)?;
                let CallbackResult::ConstantCallable(ConstantCallback(base)) = target.as_ref()
                else {
                    return None;
                };
                let key = self.constant_expression(key, &mut 16, false).or_else(|| {
                    let key = self.value_type(key);
                    constant_values::literal(key.clone())?;
                    Some(ConstantValue::Known(key))
                })?;
                ConstantValue::Offset(Box::new([base.as_ref().clone(), key]))
            }
            _ => return None,
        };
        Some(Arc::new(CallbackResult::ConstantCallable(
            ConstantCallback(Arc::new(value)),
        )))
    }

    fn assigned_callable(&self, expr: &Expr) -> Option<Arc<types::CallbackResult>> {
        let mut expr = expr;
        while let ExprKind::Parenthesized(inner) | ExprKind::Silence(inner) = &expr.kind {
            expr = inner;
        }
        match expr.kind {
            ExprKind::Var(_)
            | ExprKind::Call(_, Some(_))
            | ExprKind::MethodCall(_, _, Some(_))
            | ExprKind::StaticCall(_, _, Some(_)) => self.returned_callable(expr),
            ExprKind::Conditional(..) | ExprKind::Match(..) => self
                .callback_value(expr)
                .or_else(|| self.returned_callable(expr)),
            _ => self.callback_value(expr),
        }
    }

    fn callback_value_for(
        &self,
        expr: &Expr,
        from_return: bool,
    ) -> Option<Arc<types::CallbackResult>> {
        let mut expr = expr;
        while let ExprKind::Parenthesized(inner) | ExprKind::Silence(inner) = &expr.kind {
            expr = inner;
        }
        let resolve = |branch| {
            if from_return {
                self.returned_callable(branch)
                    .or_else(|| self.call_target(branch))
            } else {
                self.call_target(branch)
            }
        };
        match &expr.kind {
            ExprKind::Conditional(condition, then, otherwise) => {
                let then = then.as_deref().unwrap_or(condition);
                if let Some(outcome) = flow::literal_truthiness(condition) {
                    return resolve(if outcome { then } else { otherwise });
                }
                return types::CallbackResult::combine_callable_values(
                    [then, otherwise].into_iter().map(resolve),
                );
            }
            ExprKind::Match(subject, arms) => {
                if let Some(subject) = constant_literal(subject)
                    && arms.iter().all(|arm| {
                        arm.conds.as_ref().is_none_or(|conds| {
                            conds
                                .iter()
                                .all(|condition| constant_literal(condition).is_some())
                        })
                    })
                {
                    let selected = arms
                        .iter()
                        .find(|arm| {
                            arm.conds.as_ref().is_some_and(|conds| {
                                conds.iter().any(|condition| {
                                    constant_literal(condition).as_ref() == Some(&subject)
                                })
                            })
                        })
                        .or_else(|| arms.iter().find(|arm| arm.conds.is_none()))?;
                    return resolve(&selected.body);
                }
                return types::CallbackResult::combine_callable_values(
                    arms.iter().map(|arm| resolve(&arm.body)),
                );
            }
            _ => {}
        }
        let (params, return_type, doc, arrow) = match &expr.kind {
            ExprKind::Array(_, items)
                if let Some((receiver, method)) = callable_array_items(items)
                    && matches!(&unwrapped_expression(method).kind, ExprKind::Str(method)
                        if method.eq_ignore_ascii_case(b"__invoke"))
                    && let Some(closure) = self.known_closure_value(receiver) =>
            {
                return Some(Arc::new(types::CallbackResult::ClosureInvokePair(closure)));
            }
            ExprKind::StaticCall(_, MemberName::Ident(name), Some(_))
                if name.eq_ignore_ascii_case(b"fromCallable") =>
            {
                return self.returned_callable(expr);
            }
            ExprKind::Closure(closure) => {
                (&closure.params, &closure.return_type, &closure.doc, false)
            }
            ExprKind::ArrowFn(arrow) => (&arrow.params, &arrow.return_type, &arrow.doc, true),
            ExprKind::Const(_) | ExprKind::ClassConst(..) | ExprKind::Dim(..) => {
                return self.constant_callback(expr);
            }
            _ => return self.callback_value_in(expr, &[], &[]),
        };
        let result = self.direct_closure_result(expr, params);
        Some(Arc::new(types::CallbackResult::ClosureCallable {
            signature: Arc::new(types::ClosureSignature {
                start: expr.span.start,
                params: params.iter().map(|param| self.param_info(param)).collect(),
                ctx: self.ctx as u32,
                class: self.class.as_deref().map(str::to_owned),
                doc: clean_doc(doc.as_deref()),
                return_type: return_type.as_ref().map(render_type),
                arrow,
                source: self.path.map(|path| {
                    Arc::clone(
                        self.closure_source
                            .get_or_init(|| Arc::new(path.to_owned())),
                    )
                }),
                defaults: params
                    .iter()
                    .enumerate()
                    .filter_map(|(index, param)| {
                        Some((index, self.value_type(param.default.as_ref()?)))
                    })
                    .collect(),
            }),
            result,
        }))
    }

    fn known_closure_value(&self, receiver: &Expr) -> Option<Arc<types::CallbackResult>> {
        use types::CallbackResult;

        let receiver = unwrapped_expression(receiver);
        if matches!(receiver.kind, ExprKind::Array(..)) {
            return None;
        }
        let value = self.returned_callable(receiver)?;
        let mut all_closures = true;
        value.visit_call_targets(&mut |branch| {
            all_closures &= branch.is_first_class_callable()
                || matches!(branch, CallbackResult::ClosureCallable { .. });
        });
        (all_closures
            || types::class_of(&self.value_type(receiver))
                .is_some_and(|class| class.eq_ignore_ascii_case("Closure")))
        .then_some(value)
    }

    fn direct_closure_result(
        &self,
        expr: &Expr,
        params: &[Param],
    ) -> Option<Arc<types::CallbackResult>> {
        use types::CallbackResult;
        if let Some(ty) = self.closure_return_type(expr) {
            return Some(Arc::new(CallbackResult::Type(ty)));
        }
        let mut captured: Vec<(&[u8], CallbackResult)> = Vec::new();
        let mut seen = HashSet::new();
        let is_static = match &expr.kind {
            ExprKind::ArrowFn(arrow) => {
                // Limit capture discovery to the expression's tokens so a
                // closure near EOF does not rescan every variable in the file.
                let start = self
                    .tokens
                    .partition_point(|token| token.start < arrow.body.span.start as usize);
                for token in self.tokens[start..]
                    .iter()
                    .take_while(|token| token.end <= arrow.body.span.end as usize)
                    .filter(|token| token.kind == TokenKind::Variable)
                {
                    let name = token.text(self.src.as_bytes()).strip_prefix(b"$")?;
                    if seen.insert(name) && !params.iter().any(|param| param.name == name) {
                        captured.push((
                            name,
                            CallbackResult::Type(self.var_type(name, expr.span.start)),
                        ));
                    }
                }
                arrow.is_static
            }
            ExprKind::Closure(closure) => {
                for capture in closure.uses.iter().filter(|capture| !capture.by_ref) {
                    captured.push((
                        &capture.name,
                        CallbackResult::Type(self.var_type(&capture.name, expr.span.start)),
                    ));
                }
                closure.is_static
            }
            _ => return None,
        };
        if !is_static
            && self.scopes[self.scope].object_binding.has_this()
            && let Some(class) = &self.class
        {
            captured.retain(|(name, _)| *name != b"this");
            captured.push((
                b"this",
                CallbackResult::Type(TypeRef::Class(class.to_string())),
            ));
        }
        let result = match &expr.kind {
            ExprKind::ArrowFn(arrow) => self.callback_expression(&arrow.body, params, &captured)?,
            ExprKind::Closure(closure) => {
                let returns = self.callback_returns_in(closure, &mut captured)?;
                // A plain Type bypasses argument binding for declared returns.
                // Keep that distinction when the type came from the body.
                match returns.as_slice() {
                    [result] if !matches!(result, CallbackResult::Type(_)) => {
                        returns.into_iter().next()?
                    }
                    _ => CallbackResult::Branches(returns.into()),
                }
            }
            _ => return None,
        };
        Some(Arc::new(result))
    }

    fn call_target(&self, callee: &Expr) -> Option<Arc<types::CallbackResult>> {
        use types::CallbackResult;

        let expression = unwrapped_expression(callee);
        let callback = match &expression.kind {
            ExprKind::Var(name) => self.callable_at(
                String::from_utf8_lossy(name).as_ref(),
                expression.span.start,
            ),
            _ => self.callback_value(callee),
        };
        if callback
            .as_ref()
            .is_some_and(|target| target.is_call_target())
        {
            return callback;
        }
        // Resolve literal names and object receivers at the call, before
        // evaluating its arguments. Whether an object actually defines
        // __invoke is checked against the workspace by the consumers.
        let ty = self.value_type(callee);
        let targets = ty
            .alternatives()
            .iter()
            .map(|alternative| {
                if let TypeRef::LocalDocAlias(alias) = alternative {
                    return Some(CallbackResult::DocumentedCallable(Arc::clone(alias)));
                }
                if let TypeRef::StringLiteral(name) = alternative {
                    return literal_named_callable(name);
                }
                super::callables::invokable_target(alternative)
            })
            .collect::<Option<Vec<_>>>();
        let Some(mut targets) = targets else {
            let candidate = callback.or_else(|| match &expression.kind {
                ExprKind::Call(inner, Some(_))
                    if matches!(
                        unwrapped_expression(inner).kind,
                        ExprKind::Name(_) | ExprKind::Var(_)
                    ) =>
                {
                    self.returned_callable(expression)
                }
                ExprKind::MethodCall(_, _, Some(_)) | ExprKind::StaticCall(_, _, Some(_)) => {
                    self.returned_callable(expression)
                }
                _ => None,
            });
            return candidate
                .filter(|target| target.contains_deferred_result())
                .or_else(|| {
                    ty.alternatives()
                        .iter()
                        .any(types::has_object_before_call)
                        .then(|| Arc::new(CallbackResult::InvokableAfterCall(Arc::new(ty))))
                });
        };
        let target = if targets.len() == 1 {
            targets.pop()?
        } else {
            CallbackResult::Branches(targets.into())
        };
        Some(Arc::new(target))
    }

    fn callback_value_in(
        &self,
        expr: &Expr,
        outer_params: &[Param],
        outer_locals: &[(&[u8], types::CallbackResult)],
    ) -> Option<Arc<types::CallbackResult>> {
        use types::CallbackResult;
        let capture = |name| {
            self.callback_variable(name, outer_params, outer_locals)
                .map(|value| (name, CallbackResult::Captured(Arc::new(value))))
        };
        let capture_this = |is_static| {
            if is_static {
                return None;
            }
            capture(b"this".as_slice()).or_else(|| {
                let binding = self
                    .scopes
                    .iter()
                    .rev()
                    .find(|scope| {
                        scope.span.start <= expr.span.start && expr.span.start < scope.span.end
                    })
                    .map_or(self.scopes[self.scope].object_binding, |scope| {
                        scope.object_binding
                    });
                if !binding.has_this() {
                    return None;
                }
                Some((
                    b"this".as_slice(),
                    CallbackResult::Type(TypeRef::Class(self.class.as_deref()?.to_owned())),
                ))
            })
        };
        let result = if let Some(ty) = self.closure_return_type(expr) {
            CallbackResult::Type(ty)
        } else {
            match &expr.kind {
                ExprKind::ArrowFn(arrow) => {
                    let mut seen = HashSet::new();
                    let mut captures: Vec<_> = outer_params
                        .iter()
                        .map(|param| param.name.as_slice())
                        .chain(outer_locals.iter().map(|(name, _)| *name))
                        .filter(|name| {
                            seen.insert(*name)
                                && *name != b"this"
                                && !arrow.params.iter().any(|param| param.name == *name)
                        })
                        .filter_map(capture)
                        .collect();
                    captures.extend(capture_this(arrow.is_static));
                    self.callback_expression(&arrow.body, &arrow.params, &captures)?
                }
                ExprKind::Closure(closure) => {
                    let mut captures = closure
                        .uses
                        .iter()
                        .filter(|capture| !capture.by_ref)
                        .filter_map(|used| capture(used.name.as_slice()))
                        .collect::<Vec<_>>();
                    captures.extend(capture_this(closure.is_static));
                    let returns = self.callback_returns_in(closure, &mut captures)?;
                    match returns.len() {
                        1 => returns.into_iter().next()?,
                        _ => CallbackResult::Branches(returns.into()),
                    }
                }
                ExprKind::Call(callee, None) => match &callee.kind {
                    ExprKind::Name(name) => CallbackResult::FunctionCallable {
                        candidates: self.contexts[self.ctx].function_candidates(name),
                        first_class: true,
                    },
                    _ => CallbackResult::CallableCapture {
                        target: self.call_target(callee)?,
                        scope: self.class.clone(),
                    },
                },
                ExprKind::MethodCall(receiver, MemberName::Ident(name), None) => {
                    if !(outer_params.is_empty() && outer_locals.is_empty())
                        && let Some(receiver) =
                            self.callback_expression(receiver, outer_params, outer_locals)
                    {
                        CallbackResult::CapturedMethodCallable {
                            receiver: Box::new(receiver),
                            name: bytes_str(name),
                        }
                    } else {
                        CallbackResult::MethodCallable {
                            receiver: self.value_type(receiver),
                            name: bytes_str(name),
                            method_static: false,
                            first_class: true,
                            method_scope: self.class.clone(),
                            late_static: false,
                        }
                    }
                }
                ExprKind::StaticCall(receiver, MemberName::Ident(name), None) => {
                    CallbackResult::MethodCallable {
                        receiver: self.static_receiver_type(receiver),
                        name: bytes_str(name),
                        method_static: true,
                        first_class: true,
                        method_scope: self.class.clone(),
                        late_static: late_static_receiver(receiver),
                    }
                }
                ExprKind::Str(bytes) => literal_named_callable(std::str::from_utf8(bytes).ok()?)?,
                ExprKind::Array(_, items) => {
                    let (receiver, method) = callable_array_items(items)?;
                    let ExprKind::Str(method) = &method.kind else {
                        return None;
                    };
                    let method = std::str::from_utf8(method).ok()?;
                    if !literal_identifier(method) {
                        return None;
                    }
                    let (receiver, is_static) = match &receiver.kind {
                        ExprKind::Str(class) => {
                            let class = literal_symbol_name(std::str::from_utf8(class).ok()?)?;
                            (TypeRef::Class(class.to_owned()), true)
                        }
                        _ => {
                            let is_static =
                                matches!(self.value_type(receiver), TypeRef::ClassString(_));
                            (self.static_receiver_type(receiver), is_static)
                        }
                    };
                    CallbackResult::MethodCallable {
                        receiver,
                        name: method.to_owned(),
                        method_static: is_static,
                        first_class: false,
                        method_scope: None,
                        late_static: false,
                    }
                }
                ExprKind::Var(name) => {
                    return self
                        .callable_at(&String::from_utf8_lossy(name), expr.span.start)
                        .filter(|value| {
                            value.is_call_target() || matches!(value.as_ref(),
                                CallbackResult::FactoryCall(call) if call.has_closure_conversion_target())
                        });
                }
                ExprKind::Parenthesized(inner) => {
                    return self.callback_value_in(inner, outer_params, outer_locals);
                }
                _ => return None,
            }
        };
        Some(Arc::new(result))
    }

    fn callback_returns_in<'a>(
        &self,
        closure: &'a Closure,
        locals: &mut Vec<(&'a [u8], types::CallbackResult)>,
    ) -> Option<Vec<types::CallbackResult>> {
        use types::CallbackResult;
        let mut results = Vec::new();
        let context = CallbackBody {
            params: &closure.params,
            replays: &Cell::new(16),
            jumps: &RefCell::new(Vec::new()),
            jump_depth: 0,
            in_loop: false,
            jump_floor: 0,
        };
        if self.callback_block(&closure.body, &context, locals, &mut results, None)? {
            results.push(CallbackResult::Type(TypeRef::Scalar("null")));
        }
        // A surviving unknown return dominates the union. While walking the
        // body we must keep it, since finally can discard pending returns.
        if results
            .iter()
            .any(|result| matches!(result, CallbackResult::Type(TypeRef::Unknown)))
        {
            return None;
        }
        Some(results)
    }

    /// Collects returns in source order and joins locals from branches that
    /// can reach the next statement.
    fn bind_callback_pattern<'a>(
        &self,
        target: &'a Expr,
        source: types::CallbackResult,
        params: &[Param],
        locals: &mut CallbackLocals<'a>,
        mut writes: Option<&mut BTreeSet<&'a [u8]>>,
    ) -> Option<()> {
        use types::{ArrayKey, CallbackResult};
        match &target.kind {
            ExprKind::Var(name) => {
                locals.push((name, source));
                if let Some(writes) = writes {
                    writes.insert(name);
                }
            }
            ExprKind::Array(_, slots) => {
                let source = Arc::new(source);
                for (offset, slot) in slots.iter().enumerate() {
                    let Some(slot) = slot else { continue };
                    if slot.by_ref || slot.unpack {
                        return None;
                    }
                    let key = if let Some(key) = pattern_key(slot.key.as_ref(), offset) {
                        ArrayKey::Literal(key)
                    } else {
                        let expr = slot.key.as_ref()?;
                        if !callback_condition(expr) {
                            return None;
                        }
                        array_key(expr, &mut |expr| {
                            self.callback_expression(expr, params, locals)
                                .unwrap_or(CallbackResult::Type(TypeRef::Unknown))
                        })
                    };
                    self.bind_callback_pattern(
                        &slot.value,
                        CallbackResult::Element(Arc::clone(&source), key),
                        params,
                        locals,
                        writes.as_deref_mut(),
                    )?;
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn callback_block<'a>(
        &self,
        body: &'a [Stmt],
        context: &CallbackBody<'_, 'a>,
        locals: &mut Vec<(&'a [u8], types::CallbackResult)>,
        results: &mut Vec<types::CallbackResult>,
        mut writes: Option<&mut BTreeSet<&'a [u8]>>,
    ) -> Option<bool> {
        use types::CallbackResult;
        for stmt in body {
            match &stmt.kind {
                StmtKind::Nop => {}
                StmtKind::Break(level) | StmtKind::Continue(level) => {
                    let depth = flow::jump_depth(level.as_ref())?.trailing_zeros() as u8 + 1;
                    if depth > context.jump_depth - context.jump_floor {
                        return None;
                    }
                    context.jumps.borrow_mut().push(CallbackJump {
                        depth,
                        is_break: matches!(stmt.kind, StmtKind::Break(_)),
                        locals: locals.clone(),
                    });
                    return Some(false);
                }

                StmtKind::Return(expr) => {
                    let result = match expr {
                        Some(expr) if matches!(expr.kind, ExprKind::Throw(_)) => {
                            return Some(false);
                        }
                        Some(expr) => self
                            .callback_expression(expr, context.params, locals)
                            .unwrap_or(CallbackResult::Type(TypeRef::Unknown)),
                        None => CallbackResult::Type(TypeRef::Scalar("null")),
                    };
                    results.push(result);
                    return Some(false);
                }
                StmtKind::Expr(expr) => match &expr.kind {
                    ExprKind::Throw(_) => return Some(false),
                    ExprKind::Assign(target, value) => {
                        if matches!(value.kind, ExprKind::Throw(_)) {
                            return Some(false);
                        }
                        if context.in_loop && !callback_loop_value(value) {
                            return None;
                        }
                        let result = self.callback_expression(value, context.params, locals)?;
                        self.bind_callback_pattern(
                            target,
                            result,
                            context.params,
                            locals,
                            writes.as_deref_mut(),
                        )?;
                    }
                    _ => return None,
                },
                StmtKind::Block(body) => {
                    if !self.callback_block(
                        body,
                        context,
                        locals,
                        results,
                        writes.as_deref_mut(),
                    )? {
                        return Some(false);
                    }
                }
                StmtKind::If {
                    branches,
                    else_body,
                } => {
                    let before = locals.len();
                    let mut paths = Vec::new();
                    let mut more = true;
                    for branch in branches {
                        if context.in_loop && !callback_condition(&branch.cond) {
                            return None;
                        }
                        let truth = flow::literal_truthiness(&branch.cond);
                        if truth != Some(false)
                            && self.callback_block(
                                &branch.body,
                                context,
                                locals,
                                results,
                                writes.as_deref_mut(),
                            )?
                        {
                            paths.push(locals[before..].to_vec());
                        }
                        locals.truncate(before);
                        if truth == Some(true) {
                            more = false;
                            break;
                        }
                    }
                    if more {
                        if self.callback_block(
                            else_body.as_deref().unwrap_or_default(),
                            context,
                            locals,
                            results,
                            writes.as_deref_mut(),
                        )? {
                            paths.push(locals[before..].to_vec());
                        }
                        locals.truncate(before);
                    }
                    if paths.is_empty() {
                        return Some(false);
                    }
                    self.join_callback_paths(context.params, locals, paths);
                }
                StmtKind::Switch(subject, cases) => {
                    if !self.callback_switch(
                        subject,
                        cases,
                        context,
                        locals,
                        results,
                        writes.as_deref_mut(),
                    )? {
                        return Some(false);
                    }
                }
                StmtKind::While(..) | StmtKind::DoWhile(..) | StmtKind::For { .. } => {
                    if !self.callback_loop(stmt, context, locals, results, writes.as_deref_mut())? {
                        return Some(false);
                    }
                }
                StmtKind::Foreach { .. } => {
                    if !self.callback_foreach(
                        stmt,
                        context,
                        locals,
                        results,
                        writes.as_deref_mut(),
                    )? {
                        return Some(false);
                    }
                }
                StmtKind::Try {
                    body,
                    catches,
                    finally,
                } => {
                    if !self.callback_try(
                        body,
                        catches,
                        finally.as_deref(),
                        context,
                        locals,
                        results,
                        writes.as_deref_mut(),
                    )? {
                        return Some(false);
                    }
                }
                _ => return None,
            }
        }
        Some(true)
    }

    fn callback_switch<'a>(
        &self,
        subject: &Expr,
        cases: &'a [SwitchCase],
        context: &CallbackBody<'_, 'a>,
        locals: &mut CallbackLocals<'a>,
        results: &mut Vec<types::CallbackResult>,
        mut writes: Option<&mut BTreeSet<&'a [u8]>>,
    ) -> Option<bool> {
        if !callback_condition(subject) {
            return None;
        }
        let subject = constant_literal(subject);
        let mut unmatched = true;
        let mut default = None;
        let mut entries = vec![false; cases.len()];
        for (index, case) in cases.iter().enumerate() {
            let Some(condition) = &case.cond else {
                default = Some(index);
                continue;
            };
            if !unmatched {
                continue;
            }
            if !callback_condition(condition) {
                return None;
            }
            use types::ConstantLiteral as Literal;
            let matches = match (&subject, constant_literal(condition)) {
                (Some(Literal::True | Literal::False), _) => flow::literal_truthiness(condition)
                    .map(|truth| truth == matches!(subject, Some(Literal::True))),
                (Some(Literal::Integer(left)), Some(Literal::Integer(right))) => {
                    Some(*left == right)
                }
                _ => None,
            };
            entries[index] = matches != Some(false);
            unmatched = matches != Some(true);
        }
        if let Some(index) = default {
            entries[index] = unmatched;
        }

        let switch_context = CallbackBody {
            jump_depth: context.jump_depth.checked_add(1)?,
            ..*context
        };
        let entry = locals.len();
        let checkpoint = context.jumps.borrow().len();
        let mut falls_through = false;
        for (case, direct) in cases.iter().zip(entries) {
            if !direct && !falls_through {
                continue;
            }
            if direct && falls_through && locals.len() > entry {
                // A case can receive the untouched entry state or the writes
                // from a preceding case. Bound repeated joins like loop replays.
                context.replays.set(context.replays.get().checked_sub(1)?);
                let previous = locals.split_off(entry);
                self.join_callback_paths(context.params, locals, vec![Vec::new(), previous]);
            }
            falls_through = self.callback_block(
                &case.body,
                &switch_context,
                locals,
                results,
                writes.as_deref_mut(),
            )?;
            if !falls_through {
                locals.truncate(entry);
            }
        }
        let mut paths = Self::callback_jumps(context, checkpoint, entry);
        // PHP treats continue targeting a switch like break. A multi-level
        // continue targeting a loop is forwarded by callback_jumps.
        paths.exits.append(&mut paths.next);
        if falls_through {
            paths.exits.push(locals.split_off(entry));
        }
        if unmatched && default.is_none() {
            paths.exits.push(Vec::new());
        }
        let continues = !paths.exits.is_empty();
        self.join_callback_paths(context.params, locals, paths.exits);
        Some(continues)
    }

    fn callback_loop_iteration<'a>(
        &self,
        body: &'a [Stmt],
        context: &CallbackBody<'_, 'a>,
        entry: usize,
        locals: &mut CallbackLocals<'a>,
        results: &mut Vec<types::CallbackResult>,
        writes: Option<&mut BTreeSet<&'a [u8]>>,
    ) -> Option<CallbackLoopPaths<'a>> {
        let checkpoint = context.jumps.borrow().len();
        let next = if self.callback_block(body, context, locals, results, writes)? {
            Some(locals.split_off(entry))
        } else {
            locals.truncate(entry);
            None
        };
        let mut paths = Self::callback_jumps(context, checkpoint, entry);
        if let Some(next) = next {
            paths.next.insert(0, next);
        }
        Some(paths)
    }

    fn callback_jumps<'ast>(
        context: &CallbackBody<'_, 'ast>,
        checkpoint: usize,
        entry: usize,
    ) -> CallbackLoopPaths<'ast> {
        let mut paths = CallbackLoopPaths::default();
        let mut jumps = context.jumps.borrow_mut();
        for mut jump in jumps.split_off(checkpoint) {
            if jump.depth > 1 {
                jump.depth -= 1;
                jumps.push(jump);
            } else if jump.is_break {
                paths.exits.push(jump.locals.split_off(entry));
            } else {
                paths.next.push(jump.locals.split_off(entry));
            }
        }
        paths
    }

    fn callback_loop<'a>(
        &self,
        stmt: &'a Stmt,
        context: &CallbackBody<'_, 'a>,
        locals: &mut Vec<(&'a [u8], types::CallbackResult)>,
        results: &mut Vec<types::CallbackResult>,
        mut outer_writes: Option<&mut BTreeSet<&'a [u8]>>,
    ) -> Option<bool> {
        let (body, conditions, step, post_test) = match &stmt.kind {
            StmtKind::While(cond, body) => (body, std::slice::from_ref(cond), &[][..], false),
            StmtKind::DoWhile(body, cond) => (body, std::slice::from_ref(cond), &[][..], true),
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => {
                for expr in init {
                    self.callback_loop_assignment(
                        expr,
                        context.params,
                        locals,
                        outer_writes.as_deref_mut(),
                    )?;
                }
                (body, cond.as_slice(), step.as_slice(), false)
            }
            _ => unreachable!("expected a conditional loop"),
        };
        if !post_test && !conditions.iter().all(callback_condition) {
            return None;
        }
        let truth = conditions
            .last()
            .map_or(Some(true), flow::literal_truthiness);
        if !post_test && truth == Some(false) {
            return Some(true);
        }

        let entry = locals.len();
        let mut writes = BTreeSet::new();
        let loop_context = CallbackBody {
            jump_depth: context.jump_depth.checked_add(1)?,
            in_loop: true,
            ..*context
        };
        let mut paths = self.callback_loop_iteration(
            body,
            &loop_context,
            entry,
            locals,
            results,
            Some(&mut writes),
        )?;
        if !post_test && truth != Some(true) {
            paths.exits.push(Vec::new());
        }
        if !paths.next.is_empty() {
            if post_test && !conditions.iter().all(callback_condition) {
                return None;
            }
            if truth == Some(false) {
                // Every continue in do/while(false) exits after the test.
                paths.exits.extend(paths.next);
            } else {
                self.join_callback_paths(context.params, locals, paths.next);
                for expr in step {
                    self.callback_loop_assignment(expr, context.params, locals, Some(&mut writes))?;
                }
                locals.truncate(entry);
                if !writes.is_empty() {
                    // Back edges may arrive with any version of a modified binding.
                    context.replays.set(context.replays.get().checked_sub(1)?);
                    locals.extend(
                        writes
                            .iter()
                            .map(|&name| (name, types::CallbackResult::Type(TypeRef::Unknown))),
                    );
                }
                if truth != Some(true) {
                    paths.exits.push(locals[entry..].to_vec());
                }
                if !writes.is_empty() {
                    let replay = self.callback_loop_iteration(
                        body,
                        &loop_context,
                        entry,
                        locals,
                        results,
                        None,
                    )?;
                    paths.exits.extend(replay.exits);
                }
            }
        }
        if let Some(outer) = outer_writes {
            outer.extend(writes);
        }
        let falls_through = !paths.exits.is_empty();
        self.join_callback_paths(context.params, locals, paths.exits);
        Some(falls_through)
    }

    fn callback_foreach<'a>(
        &self,
        stmt: &'a Stmt,
        context: &CallbackBody<'_, 'a>,
        locals: &mut Vec<(&'a [u8], types::CallbackResult)>,
        results: &mut Vec<types::CallbackResult>,
        outer_writes: Option<&mut BTreeSet<&'a [u8]>>,
    ) -> Option<bool> {
        use types::CallbackResult;
        let StmtKind::Foreach {
            subject,
            key,
            key_by_ref,
            value,
            by_ref,
            body,
        } = &stmt.kind
        else {
            unreachable!("expected foreach");
        };
        // An empty literal never evaluates the binding targets or body.
        let literal_count = match &subject.kind {
            ExprKind::Array(_, items) if items.is_empty() => return Some(true),
            ExprKind::Array(_, items) if callback_loop_array(items) => Some(items.len()),
            ExprKind::Var(_) => None,
            _ => return None,
        };
        if *by_ref || *key_by_ref {
            return None;
        }
        let key = match key {
            Some(Expr {
                kind: ExprKind::Var(name),
                ..
            }) => Some(name.as_slice()),
            Some(_) => return None,
            None => None,
        };
        let subject = Arc::new(self.callback_expression(subject, context.params, locals)?);
        let bind = |locals: &mut CallbackLocals<'a>| {
            self.bind_callback_pattern(
                value,
                CallbackResult::Iteration(Arc::clone(&subject), false),
                context.params,
                locals,
                None,
            )?;
            if let Some(key) = key {
                locals.push((key, CallbackResult::Iteration(Arc::clone(&subject), true)));
            }
            Some(())
        };

        let entry = locals.len();
        bind(locals)?;
        let bound: smallvec::SmallVec<[&[u8]; 2]> =
            locals[entry..].iter().map(|(name, _)| *name).collect();
        let loop_context = CallbackBody {
            jump_depth: context.jump_depth.checked_add(1)?,
            in_loop: true,
            ..*context
        };
        let mut writes = BTreeSet::new();
        let mut paths = self.callback_loop_iteration(
            body,
            &loop_context,
            entry,
            locals,
            results,
            Some(&mut writes),
        )?;
        let dynamic = pattern_has_dynamic_key(value);
        let carried = |name: &&[u8]| dynamic || !bound.contains(name);
        // A dynamic slot may read a target that will only be rebound later.
        if dynamic {
            writes.extend(bound.iter().copied());
        }
        if !paths.next.is_empty() && literal_count != Some(1) && writes.iter().any(carried) {
            // The iterator was evaluated once. A new iteration replaces key
            // and value, while other locals can carry writes from the body.
            context.replays.set(context.replays.get().checked_sub(1)?);
            locals.extend(
                writes
                    .iter()
                    .copied()
                    .filter(carried)
                    .map(|name| (name, CallbackResult::Type(TypeRef::Unknown))),
            );
            bind(locals)?;
            let replay =
                self.callback_loop_iteration(body, &loop_context, entry, locals, results, None)?;
            paths.exits.extend(replay.exits);
            paths.next.extend(replay.next);
        }

        if let Some(outer_writes) = outer_writes {
            outer_writes.extend(writes);
            outer_writes.extend(bound);
        }
        paths.exits.extend(paths.next);
        if literal_count.is_none() {
            paths.exits.push(Vec::new());
        }
        let falls_through = !paths.exits.is_empty();
        self.join_callback_paths(context.params, locals, paths.exits);
        Some(falls_through)
    }

    fn callback_loop_assignment<'a>(
        &self,
        expr: &'a Expr,
        params: &[Param],
        locals: &mut Vec<(&'a [u8], types::CallbackResult)>,
        writes: Option<&mut BTreeSet<&'a [u8]>>,
    ) -> Option<()> {
        use types::CallbackResult;
        let (target, result) = match &expr.kind {
            ExprKind::Assign(target, value) if callback_loop_value(value) => {
                (target, self.callback_expression(value, params, locals)?)
            }
            ExprKind::PreInc(target)
            | ExprKind::PostInc(target)
            | ExprKind::PreDec(target)
            | ExprKind::PostDec(target) => (target, CallbackResult::Type(TypeRef::Unknown)),
            _ if callback_condition(expr) => return Some(()),
            _ => return None,
        };
        let ExprKind::Var(name) = &target.kind else {
            return None;
        };
        locals.push((name, result));
        if let Some(writes) = writes {
            writes.insert(name);
        }
        Some(())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Keep the try clauses and the shared callback analysis state explicit"
    )]
    fn callback_try<'a>(
        &self,
        body: &'a [Stmt],
        catches: &'a [php_ast::CatchClause],
        finally: Option<&'a [Stmt]>,
        context: &CallbackBody<'_, 'a>,
        locals: &mut Vec<(&'a [u8], types::CallbackResult)>,
        results: &mut Vec<types::CallbackResult>,
        outer_writes: Option<&mut BTreeSet<&'a [u8]>>,
    ) -> Option<bool> {
        use types::CallbackResult;
        let entry = locals.len();
        let pending = results.len();
        let pending_jumps = context.jumps.borrow().len();

        let mut try_writes = BTreeSet::new();
        let mut paths = Vec::new();
        if self.callback_block(body, context, locals, results, Some(&mut try_writes))? {
            paths.push(locals[entry..].to_vec());
        }
        locals.truncate(entry);

        let mut catch_writes = BTreeSet::new();
        if !catches.is_empty() && flow::block_may_throw(body)? {
            for catch in catches {
                // Throws can occur before or after a write in the protected body.
                for &name in &try_writes {
                    locals.push((name, CallbackResult::Type(TypeRef::Unknown)));
                }
                if let Some(var) = &catch.var {
                    let ty = catch
                        .types
                        .iter()
                        .map(|name| TypeRef::Class(self.contexts[self.ctx].class_name(name)))
                        .reduce(union)
                        .unwrap_or_default();
                    locals.push((var.as_slice(), CallbackResult::Type(ty)));
                    catch_writes.insert(var.as_slice());
                }
                if self.callback_block(
                    &catch.body,
                    context,
                    locals,
                    results,
                    Some(&mut catch_writes),
                )? {
                    paths.push(locals[entry..].to_vec());
                }
                locals.truncate(entry);
            }
        }

        try_writes.extend(catch_writes);
        let mut falls_through = !paths.is_empty();
        if let Some(finally) = finally.filter(|_| {
            falls_through
                || results.len() > pending
                || context.jumps.borrow().len() > pending_jumps
                || flow::block_may_throw(body) != Some(false)
        }) {
            // Finally also runs on paths with pending returns and exceptions.
            // Its entry cannot use locals joined from continuing paths alone.
            for &name in &try_writes {
                locals.push((name, CallbackResult::Type(TypeRef::Unknown)));
            }
            let final_entry = locals.len();
            let mut final_returns = Vec::new();
            let mut final_writes = BTreeSet::new();
            let final_context = CallbackBody {
                jump_floor: context.jump_depth,
                ..*context
            };
            let final_continues = self.callback_block(
                finally,
                &final_context,
                locals,
                &mut final_returns,
                Some(&mut final_writes),
            )?;
            if !final_continues {
                results.truncate(pending);
                falls_through = false;
            }
            results.extend(final_returns);
            let final_locals = locals.split_off(final_entry);
            locals.truncate(entry);
            {
                let mut jumps = context.jumps.borrow_mut();
                if final_continues {
                    for jump in &mut jumps[pending_jumps..] {
                        jump.locals.extend(final_locals.iter().cloned());
                    }
                } else {
                    jumps.truncate(pending_jumps);
                }
            }
            if falls_through {
                self.join_callback_paths(context.params, locals, paths);
                locals.extend(final_locals);
            }
            try_writes.extend(final_writes);
        } else if falls_through {
            self.join_callback_paths(context.params, locals, paths);
        }
        if let Some(outer_writes) = outer_writes {
            outer_writes.extend(try_writes);
        }
        Some(falls_through)
    }

    fn join_callback_paths<'a>(
        &self,
        params: &[Param],
        locals: &mut Vec<(&'a [u8], types::CallbackResult)>,
        mut paths: Vec<Vec<(&'a [u8], types::CallbackResult)>>,
    ) {
        use types::CallbackResult;
        if paths.len() == 1 {
            locals.append(&mut paths[0]);
            return;
        }
        let before = locals.len();
        let mut changed = Vec::new();
        for (name, _) in paths.iter().flatten() {
            if !changed.contains(name) {
                changed.push(*name);
            }
        }
        for name in changed {
            let prior = self
                .callback_variable(name, params, &locals[..before])
                .unwrap_or(CallbackResult::Type(TypeRef::Unknown));
            let alternatives = paths
                .iter()
                .map(|path| {
                    path.iter()
                        .rfind(|(local, _)| *local == name)
                        .map_or_else(|| prior.clone(), |(_, value)| value.clone())
                })
                .collect();
            locals.push((name, CallbackResult::Branches(alternatives)));
        }
    }

    fn callback_variable(
        &self,
        name: &[u8],
        params: &[Param],
        locals: &[(&[u8], types::CallbackResult)],
    ) -> Option<types::CallbackResult> {
        use types::CallbackResult;
        if let Some((_, result)) = locals.iter().rfind(|(local, _)| *local == name) {
            return Some(result.clone());
        }
        let index = params.iter().position(|param| param.name == name)?;
        if params[index].variadic {
            return Some(CallbackResult::Rest(index));
        }
        let native = params[index]
            .ty
            .as_ref()
            .map(|ty| Box::new(self.param_type(ty)));
        Some(CallbackResult::Parameter(index, native))
    }

    fn callback_expression(
        &self,
        expr: &Expr,
        params: &[Param],
        locals: &[(&[u8], types::CallbackResult)],
    ) -> Option<types::CallbackResult> {
        use types::CallbackResult;
        match &expr.kind {
            ExprKind::Var(name) => self
                .callback_variable(name, params, locals)
                .map(CallbackResult::materialize_chain),
            ExprKind::Call(callee, Some(args)) => {
                let ExprKind::Name(name) = &callee.kind else {
                    return None;
                };
                Some(CallbackResult::Function(
                    self.contexts[self.ctx].function_candidates(name),
                    self.callback_arguments(args, params, locals),
                ))
            }
            ExprKind::MethodCall(receiver, MemberName::Ident(name), Some(args)) => {
                let receiver = self.callback_expression(receiver, params, locals)?;
                Some(CallbackResult::Method(
                    Box::new(receiver),
                    bytes_str(name),
                    self.callback_arguments(args, params, locals),
                ))
            }
            ExprKind::NullsafeMethodCall(receiver, MemberName::Ident(name), Some(args)) => {
                Some(CallbackResult::NullsafeMethod(
                    Box::new(self.callback_expression(receiver, params, locals)?),
                    bytes_str(name),
                    self.callback_arguments(args, params, locals),
                ))
            }
            ExprKind::Prop(receiver, MemberName::Ident(name))
            | ExprKind::NullsafeProp(receiver, MemberName::Ident(name)) => {
                Some(CallbackResult::Property(
                    Box::new(self.callback_expression(receiver, params, locals)?),
                    bytes_str(name),
                    if matches!(expr.kind, ExprKind::NullsafeProp(..)) {
                        PropertyAccess::Nullsafe
                    } else {
                        PropertyAccess::Instance
                    },
                ))
            }
            ExprKind::StaticProp(receiver, name) => {
                let ExprKind::Var(name) = &name.kind else {
                    return None;
                };
                Some(CallbackResult::Property(
                    Box::new(CallbackResult::Type(self.static_receiver_type(receiver))),
                    bytes_str(name),
                    PropertyAccess::Static,
                ))
            }
            ExprKind::Coalesce(left, right) => Some(CallbackResult::Coalesce(
                Box::new(self.callback_expression(left, params, locals)?),
                Box::new(
                    self.callback_expression(right, params, locals)
                        .unwrap_or(CallbackResult::Type(TypeRef::Unknown)),
                ),
            )),
            ExprKind::StaticCall(receiver, MemberName::Ident(name), Some(args))
                if matches!(receiver.kind, ExprKind::Name(_)) =>
            {
                Some(CallbackResult::Method(
                    Box::new(CallbackResult::Type(self.static_receiver_type(receiver))),
                    bytes_str(name),
                    types::CallbackArguments {
                        method_static: true,
                        ..self.callback_arguments(args, params, locals)
                    },
                ))
            }
            ExprKind::New(class, _) if !matches!(class.kind, ExprKind::Name(_)) => {
                Some(CallbackResult::Instantiate(Box::new(
                    self.callback_expression(class, params, locals)?,
                )))
            }
            ExprKind::Parenthesized(inner) => self.callback_expression(inner, params, locals),
            ExprKind::Silence(inner) | ExprKind::Clone(inner) => self
                .callback_expression(inner, params, locals)
                .map(CallbackResult::materialize_chain),
            ExprKind::Dim(base, Some(key)) => {
                let key = array_key(key, &mut |expr| {
                    self.callback_expression(expr, params, locals)
                        .unwrap_or(CallbackResult::Type(TypeRef::Unknown))
                });
                Some(CallbackResult::Element(
                    Arc::new(self.callback_expression(base, params, locals)?),
                    key,
                ))
            }
            ExprKind::Conditional(condition, then, otherwise) => Some(CallbackResult::Branches(
                vec![
                    self.callback_expression(then.as_deref().unwrap_or(condition), params, locals)?,
                    self.callback_expression(otherwise, params, locals)?,
                ]
                .into(),
            )),
            ExprKind::Match(_, arms) => Some(CallbackResult::Branches(
                arms.iter()
                    .map(|arm| self.callback_expression(&arm.body, params, locals))
                    .collect::<Option<_>>()?,
            )),
            ExprKind::Array(_, items) => Some(
                array_fields(items, |expr| {
                    self.callback_expression(expr, params, locals)
                        .unwrap_or(CallbackResult::Type(TypeRef::Unknown))
                })
                .map_or(
                    CallbackResult::Type(TypeRef::Scalar("array")),
                    CallbackResult::Array,
                ),
            ),
            ExprKind::Throw(_) => Some(CallbackResult::Type(TypeRef::Scalar("never"))),
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Encaps(_)
            | ExprKind::New(..)
            | ExprKind::Const(_)
            | ExprKind::ClassConst(..)
            | ExprKind::Cast(..)
            | ExprKind::Binary(BinOp::Concat, ..) => {
                Some(CallbackResult::Type(self.value_type(expr)))
            }
            _ => None,
        }
    }

    fn callback_arguments(
        &self,
        args: &[Arg],
        params: &[Param],
        locals: &[(&[u8], types::CallbackResult)],
    ) -> types::CallbackArguments {
        let unpack = args.iter().position(|arg| arg.unpack);
        let prefix = &args[..unpack.unwrap_or(args.len())];
        types::CallbackArguments {
            values: prefix
                .iter()
                .map(|arg| {
                    let value = self
                        .callback_expression(&arg.value, params, locals)
                        .unwrap_or(types::CallbackResult::Type(TypeRef::Unknown));
                    (arg.name.as_deref().map(bytes_str), value)
                })
                .collect(),
            callbacks: prefix
                .iter()
                .enumerate()
                .filter_map(|(position, arg)| {
                    let result = self.callback_value_in(&arg.value, params, locals)?;
                    Some(types::CallbackReturn { position, result })
                })
                .collect(),
            strings: self.call_strings(args),
            has_unpack: unpack.is_some(),
            method_static: false,
        }
    }

    fn shared_string(&self, text: &str) -> Arc<str> {
        Arc::clone(
            self.shared_strings
                .borrow_mut()
                .get_or_insert_with(text, super::index_strings::intern),
        )
    }

    fn call_strings(&self, args: &[Arg]) -> metadata::ArgumentStrings {
        metadata::argument_strings(
            args.iter()
                .take_while(|arg| !arg.unpack)
                .enumerate()
                .filter_map(|(position, arg)| {
                    let text = metadata::literal_text(&arg.value)?;
                    Some((position, self.shared_string(text)))
                }),
        )
    }

    fn call_args(&self, args: &[Arg]) -> Vec<CallArg> {
        args.iter()
            .enumerate()
            .map(|(index, arg)| CallArg {
                index: index as u32,
                name: arg.name.as_deref().map(bytes_str),
                span: arg.span,
                unpack: arg.unpack,
                literal_unpack: arg.unpack && matches!(arg.value.kind, ExprKind::Array(..)),
                named_unpack: if arg.unpack {
                    self.named_unpack(&arg.value)
                } else {
                    None
                },
                var: match &arg.value.kind {
                    ExprKind::Var(name) => Some(bytes_str(name)),
                    _ => None,
                },
                ty: self.value_type(&arg.value),
                numeric_string: numeric_string_literal(&arg.value),
            })
            .collect()
    }

    fn named_unpack(&self, operand: &Expr) -> Option<NamedUnpack> {
        let operand = unwrapped_expression(operand);
        if let ExprKind::Call(callee, Some(args)) = &operand.kind
            && args.is_empty()
            && let ExprKind::Name(name) = &callee.kind
            && name.kind == php_ast::NameKind::FullyQualified
            && name.text.eq_ignore_ascii_case(b"func_get_args")
        {
            // This native function packs values even when the original call
            // supplied them by name.
            return None;
        }
        if let Some(fields) =
            literal_unpack_fields(operand, self.catalog.version().minor(), &mut 128)
        {
            let named_order = fields
                .iter()
                .skip_while(|(key, _)| constant_values::integer_key(key).is_some())
                .all(|(key, _)| constant_values::integer_key(key).is_none());
            let keys: Box<[_]> = fields
                .into_iter()
                .map(|(key, _)| key)
                .filter(|key| constant_values::integer_key(key).is_none())
                .collect();
            if !keys.is_empty() && named_order && self.catalog.version().minor() >= (8, 0) {
                let mut labels = Vec::new();
                if self
                    .collect_unpack_labels(operand, &mut labels, &mut 128)
                    .is_some()
                    && labels
                        .iter()
                        .filter(|label| !label.repeated)
                        .map(|label| &label.name)
                        .eq(keys.iter())
                {
                    return Some(NamedUnpack::Literal(labels.into_boxed_slice()));
                }
            }
            return (!keys.is_empty()).then_some(NamedUnpack::Keys(keys));
        }
        Some(
            self.constant_expression(operand, &mut 128, false)
                .map_or(NamedUnpack::Unknown, |expression| {
                    NamedUnpack::Constant(Arc::new(expression))
                }),
        )
    }

    fn collect_unpack_labels(
        &self,
        operand: &Expr,
        labels: &mut Vec<super::index::NamedLabel>,
        budget: &mut usize,
    ) -> Option<()> {
        let ExprKind::Array(_, items) = &unwrapped_expression(operand).kind else {
            // Editing a shared array (including one assigned inside the
            // unpack expression) can affect more than this invocation.
            return None;
        };
        *budget = budget.checked_sub(items.len() + 1)?;
        for item in items {
            let item = item.as_ref()?;
            if item.unpack {
                self.collect_unpack_labels(&item.value, labels, budget)?;
            } else if let Some(key) = item.key.as_ref().map(unwrapped_expression)
                && let ExprKind::Str(bytes) = &key.kind
            {
                let name = std::str::from_utf8(bytes).ok()?;
                if constant_values::integer_key(name).is_some() {
                    continue;
                }
                // Renaming just the winning key would expose an overwritten
                // key as another named argument.
                let mut label = self.quoted_argument_label(key.span, name)?;
                label.repeated = labels.iter().any(|label| label.name == name);
                labels.push(label);
            }
        }
        Some(())
    }

    /// Preserve the incoming argument until the live index can confirm that
    /// a parameter has an output or assertion contract.
    fn record_call_outputs(&mut self, at: u32) {
        let call = self.calls.last().expect("the call site was just recorded");
        if !call.args.iter().any(|arg| arg.var.is_some()) || call.args.iter().any(|arg| arg.unpack)
        {
            return;
        }
        let callee = match &call.target {
            CallTarget::Function(name) => {
                let candidates = self.contexts[call.ctx as usize].function_candidates(name);
                if let [candidate] = candidates.as_slice()
                    && (self
                        .catalog
                        .function(candidate)
                        .is_some_and(|function| !function.params.iter().any(|param| param.by_ref))
                        || self.decls.iter().any(|decl| {
                            decl.kind == DeclKind::Function
                                && decl.fqn.eq_ignore_ascii_case(candidate)
                                && !decl.params.iter().any(|param| param.by_ref)
                                && !decl
                                    .doc
                                    .as_deref()
                                    .is_some_and(super::docblock::has_call_effects)
                        }))
                {
                    return;
                }
                let candidates =
                    if let Some(shared) = self.output_function_names.get(candidates.as_slice()) {
                        Arc::clone(shared)
                    } else {
                        let shared: Arc<[String]> = candidates.into();
                        self.output_function_names.insert(Arc::clone(&shared));
                        shared
                    };
                types::CallbackCallee::Function { candidates }
            }
            CallTarget::Method { name, .. }
                if !name.is_empty() && call.receiver_type != TypeRef::Unknown =>
            {
                types::CallbackCallee::Method {
                    receiver: call.receiver_type.clone(),
                    name: name.clone(),
                }
            }
            _ => return,
        };
        let variables: smallvec::SmallVec<[_; 1]> = call
            .args
            .iter()
            .enumerate()
            .filter_map(|(position, argument)| {
                let name = argument.var.as_ref()?;
                (call
                    .args
                    .iter()
                    .filter(|arg| arg.var.as_ref() == Some(name))
                    .count()
                    == 1)
                    .then(|| (position, name.clone()))
            })
            .collect();
        if variables.is_empty() {
            return;
        }
        let call = Arc::new(types::CallOutput::new(callee, call));
        for (argument, name) in variables {
            let output = TypeRef::CallOutput(Arc::clone(&call), argument, None);
            self.push_value(name.as_bytes(), output, at);
        }
    }

    fn immediate_factory_reference(&self, callee: &Expr) -> Option<u32> {
        self.factory_reference(callee, self.calls.last().map_or(&[], std::slice::from_ref))
    }

    fn factory_reference(&self, callee: &Expr, calls: &[CallSite]) -> Option<u32> {
        let ExprKind::Call(name, Some(_)) = &unwrapped_expression(callee).kind else {
            return None;
        };
        let ExprKind::Name(name) = &name.kind else {
            return None;
        };
        let call = calls.iter().rev().find(|call| {
            call.span == name.span && matches!(call.target, CallTarget::Function(_))
        })?;
        Some(call.reference?.get() - 1)
    }

    fn record_function_call(
        &mut self,
        target: CallTarget,
        span: Span,
        args: &Option<Vec<Arg>>,
        reference: Option<std::num::NonZeroU32>,
        indirect_callee: Option<Box<types::IndirectCallee>>,
        first_argument_call: usize,
    ) {
        let written_args = args.as_deref().unwrap_or_default();
        let forwarded =
            self.forwarded_named_calls(&target, written_args, Some(first_argument_call));
        if let CallTarget::Function(name) = &target {
            if let (Some(reference), [argument]) = (reference, written_args)
                && !argument.unpack
                && matches!(
                    unwrapped_expression(&argument.value).kind,
                    ExprKind::Array(..)
                )
            {
                self.array_call_inputs.push((
                    reference.get() - 1,
                    super::index::ArrayCallInput::Literal(super::index::ArrayArgument {
                        name: argument
                            .name
                            .as_deref()
                            .map(bytes_str)
                            .map(String::into_boxed_str),
                        keys: self.named_unpack(&argument.value),
                    }),
                ));
            }
            let may_pass_array =
                written_args.len() >= 2 || written_args.iter().any(|argument| argument.unpack);
            if (!self.opaque_array_invocation && may_pass_array
                || !self.indirect_factory_invocation && !written_args.is_empty())
                && self.has_unknown_builtin_callback(name, written_args)
            {
                self.opaque_array_invocation |= may_pass_array;
                self.indirect_factory_invocation |= forwarded.factory.is_none();
            }
        }
        self.factory_invocations.extend(forwarded.factory);
        self.calls.push(CallSite {
            reference,
            continues_nullsafe: false,
            target,
            span,
            enclosing: self.function,
            scope: self.scope,
            args: self.call_args(args.as_deref().unwrap_or_default()),
            argument_strings: self.call_strings(args.as_deref().unwrap_or_default()),
            receiver_type: TypeRef::Unknown,
            indirect_callee,
            forwarded: forwarded.calls,
            is_nullsafe: false,
            callback_returns: args
                .as_deref()
                .map_or_else(Vec::new, |args| self.callback_returns(args)),
            enclosing_class: self.class.clone(),
            ctx: self.ctx as u32,
        });
    }

    fn record_callable_use(&mut self, target: &types::CallbackResult) -> bool {
        use types::CallbackResult;
        let mut known = true;
        target.visit_call_targets(&mut |branch| match branch {
            CallbackResult::FunctionCallable { candidates, .. } => self
                .callable_string_hashes
                .extend(candidates.iter().map(|name| callable_name_hash(name))),
            CallbackResult::MethodCallable { name, .. } => {
                self.indirect_factory_invocation |= reflection_invocation(name);
            }
            CallbackResult::ClosureCallable { .. } => {}
            _ => known = false,
        });
        known
    }

    fn has_unknown_builtin_callback(&mut self, name: &Name, arguments: &[Arg]) -> bool {
        let Some(builtin) = self.contexts[self.ctx].possible_builtin_function(name, self.catalog)
        else {
            return false;
        };
        if builtin
            .name
            .eq_ignore_ascii_case("preg_replace_callback_array")
        {
            return true;
        }
        for (slot, parameter) in builtin.params.iter().enumerate() {
            if !parameter
                .ty
                .split(|c: char| !c.is_ascii_alphabetic())
                .any(|ty| ty == "callable")
            {
                continue;
            }
            // Builtins such as array_map can invoke a wrapper without
            // any syntactic reference to the function they select.
            let callback = arguments
                .iter()
                .find(|argument| argument.name.as_deref() == Some(parameter.name.as_bytes()))
                .or_else(|| {
                    arguments
                        .get(slot)
                        .filter(|argument| argument.name.is_none())
                });
            if arguments.iter().any(|argument| argument.unpack)
                || callback.is_some_and(|callback| {
                    !matches!(
                        constant_literal(&callback.value),
                        Some(types::ConstantLiteral::Null)
                    ) && !self
                        .call_target(&callback.value)
                        .as_deref()
                        .is_some_and(|target| self.record_callable_use(target))
                })
            {
                return true;
            }
        }
        false
    }

    fn record_member_access(
        &mut self,
        receiver_expr: &Expr,
        member: &MemberName,
        kind: MemberKind,
        args: &Option<Vec<Arg>>,
        receiver_type: TypeRef,
        access: PropertyAccess,
    ) {
        let is_static = access == PropertyAccess::Static;
        let continues_nullsafe = continues_nullsafe_chain(receiver_expr, &receiver_type);
        let (name, span) = match member {
            MemberName::Ident(name) => (
                String::from_utf8_lossy(name),
                self.member_span(receiver_expr.span.end, name),
            ),
            MemberName::Expr(expr) => {
                let mut name = "";
                let mut span = expr.span;
                if kind == MemberKind::Property
                    && !is_static
                    && let ExprKind::Str(value) = &expr.kind
                    && let Ok(value) = std::str::from_utf8(value)
                    && literal_identifier(value)
                {
                    let raw = self.slice(span);
                    if raw.starts_with(['\'', '"'])
                        && raw.as_bytes().first() == raw.as_bytes().last()
                        && raw.get(1..raw.len().saturating_sub(1)) == Some(value)
                    {
                        name = value;
                        span.start += 1;
                        span.end -= 1;
                    }
                }
                (std::borrow::Cow::Borrowed(name), span)
            }
        };
        if let MemberName::Expr(expr) = member {
            self.expr(expr);
        }
        let receiver =
            if kind == MemberKind::Property && is_static && receiver_type != TypeRef::Unknown {
                Receiver::value(receiver_type.clone())
            } else {
                let known = (matches!(kind, MemberKind::Method | MemberKind::Property)
                    || is_static)
                    .then_some(&receiver_type);
                self.receiver_of(receiver_expr, known)
            };
        let call_form = match args {
            Some(args) if kind == MemberKind::Method && args.is_empty() => {
                if access == PropertyAccess::Nullsafe {
                    MemberCallForm::Nullsafe
                } else {
                    MemberCallForm::Ordinary
                }
            }
            Some(_) if kind == MemberKind::Method => MemberCallForm::Arguments,
            _ => MemberCallForm::No,
        };
        self.member_refs.push(MemberRef {
            call_syntax: MemberCallSyntax::new(call_form, continues_nullsafe)
                .with_late_static(is_static && late_static_receiver(receiver_expr)),
            kind,
            is_static,
            object_binding: if is_static
                && kind == MemberKind::Method
                && self.scopes[self.scope].object_binding == ObjectBinding::Unbound
                && self.flow_facts[self.scope].defines(b"this")
            {
                ObjectBinding::Bound
            } else {
                self.scopes[self.scope].object_binding
            },
            name: self.shared_string(&name),
            span,
            receiver: receiver.clone(),
            enclosing_class: self.class.clone(),
            ctx: self.ctx as u32,
        });
        if kind == MemberKind::Method && args.is_some() {
            let reflection = reflection_invocation(&name);
            let indirect_method =
                !is_static && (reflection || name.eq_ignore_ascii_case("__invoke"));
            // ReflectionFunction::invoke can also run through parent::invoke
            // in a subclass with a bound instance.
            self.indirect_factory_invocation |= name.is_empty() || indirect_method || reflection;
            let target = if !is_static
                && name.eq_ignore_ascii_case("__invoke")
                && let Some(closure) = self.known_closure_value(receiver_expr)
            {
                CallTarget::Callable(Arc::new(types::CallbackResult::ClosureInvokePair(closure)))
            } else {
                CallTarget::Method {
                    receiver,
                    name: name.into_owned(),
                    is_static,
                }
            };
            if !self.opaque_array_invocation
                && indirect_method
                && args
                    .iter()
                    .flatten()
                    .any(|arg| arg.unpack || may_carry_array(&arg.value))
                && !matches!(&target, CallTarget::Callable(target) if self.record_callable_use(target))
            {
                // Reflection and callable objects may invoke a function
                // without an ordinary function reference at the call site.
                self.opaque_array_invocation = true;
            }
            let forwarded = self
                .forwarded_named_calls(&target, args.as_deref().unwrap_or_default(), None)
                .calls;
            self.calls.push(CallSite {
                reference: std::num::NonZeroU32::new(self.member_refs.len() as u32),
                continues_nullsafe,
                target,
                span,
                enclosing: self.function,
                scope: self.scope,
                args: self.call_args(args.as_deref().unwrap_or_default()),
                argument_strings: self.call_strings(args.as_deref().unwrap_or_default()),
                receiver_type,
                indirect_callee: None,
                forwarded,
                is_nullsafe: access == PropertyAccess::Nullsafe,
                callback_returns: args
                    .as_deref()
                    .map_or_else(Vec::new, |args| self.callback_returns(args)),
                enclosing_class: self.class.clone(),
                ctx: self.ctx as u32,
            });
        }
    }

    fn assign_target(&mut self, expr: &Expr, at: u32) {
        self.record_assignment_target(expr, at);
        if matches!(expr.kind, ExprKind::Array(..)) {
            self.bind_pattern(expr, TypeRef::Unknown, at);
        }
    }

    /// Bind slots in runtime order, including keys that read earlier slots.
    /// Holes still consume their positional index.
    fn bind_pattern(&mut self, expr: &Expr, source: TypeRef, at: u32) {
        self.bind_pattern_slots(expr, source, at, pattern_keys_are_safe(expr));
    }

    fn bind_pattern_slots(&mut self, expr: &Expr, source: TypeRef, at: u32, dynamic: bool) {
        match &expr.kind {
            ExprKind::Var(name) => self.push_value(name, source, at),
            ExprKind::Array(_, items) => {
                for (offset, slot) in items.iter().enumerate() {
                    let Some(slot) = slot else { continue };
                    let ty = if slot.unpack {
                        TypeRef::Unknown
                    } else if let Some(key) = pattern_key(slot.key.as_ref(), offset) {
                        types::array_element(source.clone(), Some(key))
                    } else if let Some(expr) = slot.key.as_ref().filter(|_| dynamic) {
                        let key = array_key(expr, &mut |expr| match &expr.kind {
                            ExprKind::Var(name) => self.var_type(name, at),
                            _ => TypeRef::Unknown,
                        });
                        types::array_offset(source.clone(), key)
                    } else {
                        TypeRef::Unknown
                    };
                    self.bind_pattern_slots(&slot.value, ty, at, dynamic);
                }
            }
            _ => {}
        }
    }

    /// Records assignment targets: the variable itself plus `list()` slots.
    /// `at` is where the written value becomes visible.
    fn record_assignment_target(&mut self, expr: &Expr, at: u32) {
        match &expr.kind {
            ExprKind::Var(name) => {
                self.var_at(name, expr.span, true, at);
                let name = bytes_str(name);
                self.declare(&name);
            }
            ExprKind::Array(_, items) => {
                for item in items.iter().flatten() {
                    if let Some(key) = &item.key {
                        self.expr(key);
                    }
                    self.record_assignment_target(&item.value, at);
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
                let mut root = base.as_ref();
                while let ExprKind::Dim(base, _) | ExprKind::Parenthesized(base) = &root.kind {
                    root = base;
                }
                if matches!(root.kind, ExprKind::Var(_)) {
                    self.record_assignment_target(root, at);
                }
            }
            _ => self.expr(expr),
        }
    }

    /// The type an expression is known to produce. Unknown is never reported,
    /// so anything this cannot prove stays `Unknown`.
    fn value_type(&self, expr: &Expr) -> TypeRef {
        if !matches!(
            expr.kind,
            ExprKind::Call(..)
                | ExprKind::MethodCall(..)
                | ExprKind::StaticCall(..)
                | ExprKind::NullsafeMethodCall(..)
                | ExprKind::Dim(..)
                | ExprKind::Prop(..)
                | ExprKind::NullsafeProp(..)
                | ExprKind::StaticProp(..)
        ) {
            return self.infer_value_type(expr);
        }
        let state = [
            self.scope,
            self.ctx,
            self.decls.len(),
            self.heritage.len(),
            self.assignments.len(),
            self.callable_updates,
            self.binding_changes,
            self.asserted_reads.len(),
        ];
        // AST nodes are stable during one file walk. Cache only the current
        // flow state, so a local write or a new declaration cannot leave stale
        // parameter or receiver types behind.
        let key = std::ptr::from_ref(expr);
        {
            let mut cache = self.value_cache.borrow_mut();
            if cache.state != state {
                cache.state = state;
                cache.values.clear();
            }
            if let Some(ty) = cache.values.get(&key) {
                return ty.clone();
            }
        }
        let ty = self
            .asserted_reads
            .get(&expr.span.end)
            .cloned()
            .unwrap_or_else(|| self.infer_value_type(expr));
        self.value_cache.borrow_mut().values.insert(key, ty.clone());
        ty
    }

    fn infer_value_type(&self, expr: &Expr) -> TypeRef {
        let scalar = |name| TypeRef::Scalar(name);
        match &expr.kind {
            ExprKind::Int(value) => TypeRef::IntegerArgument(*value),
            ExprKind::Float(_) => scalar("float"),
            ExprKind::Str(_) => metadata::literal_text(expr).map_or_else(
                || scalar("string"),
                |text| TypeRef::StringLiteral(self.shared_string(text)),
            ),
            ExprKind::Encaps(_) | ExprKind::ShellExec(_) => scalar("string"),
            ExprKind::Magic(php_ast::MagicConst::Line) => scalar("int"),
            ExprKind::Magic(_) => scalar("string"),
            ExprKind::Dim(base, Some(index)) => {
                let key = array_key(index, &mut |expr| self.value_type(expr));
                let receiver = self.value_type(base);
                if continues_nullsafe_chain(base, &receiver) {
                    return TypeRef::NullsafeChain(Arc::new(types::NullsafeChain {
                        receiver,
                        continues: true,
                        operation: types::ChainOperation::Element(key),
                    }));
                }
                types::array_offset(receiver, key)
            }
            ExprKind::Array(_, items) => array_fields(items, |item| self.value_type(item))
                .map_or_else(
                    || scalar("array"),
                    |fields| {
                        TypeRef::ArrayShape(
                            fields
                                .into_iter()
                                .map(|(key, ty)| types::ArrayShapeField::required(key, ty))
                                .collect(),
                            false,
                        )
                    },
                ),
            ExprKind::Const(name) => match name_text(name).to_ascii_lowercase().as_str() {
                "true" => scalar("true"),
                "false" => scalar("false"),
                "null" => scalar("null"),
                _ => TypeRef::Constant(Arc::new(types::ConstantReference::Global(
                    self.contexts[self.ctx].const_candidates(name),
                ))),
            },
            ExprKind::ClassConst(class, member)
                if member_name(member).eq_ignore_ascii_case(b"class") =>
            {
                self.local_receiver_class(&self.receiver_of(class, None))
                    .map_or(TypeRef::Unknown, TypeRef::ClassString)
            }
            ExprKind::ClassConst(class, MemberName::Ident(member)) => {
                let ExprKind::Name(class) = &class.kind else {
                    return TypeRef::Unknown;
                };
                if name_text(class).eq_ignore_ascii_case("static") {
                    return TypeRef::Unknown;
                }
                self.local_receiver_class(&self.class_receiver(class))
                    .map_or(TypeRef::Unknown, |class| {
                        TypeRef::Constant(Arc::new(types::ConstantReference::Class {
                            class,
                            name: bytes_str(member),
                            scope: self.class.as_deref().map(str::to_owned),
                        }))
                    })
            }
            ExprKind::New(class, _) => self.static_receiver_type(class),
            ExprKind::NewAnon(decl, _) => self
                .anonymous_class_id(decl)
                .map_or(TypeRef::Unknown, TypeRef::Class),
            ExprKind::ArrowFn(_) | ExprKind::Closure(_) => TypeRef::Class("Closure".to_owned()),
            ExprKind::Call(_, None)
            | ExprKind::MethodCall(_, _, None)
            | ExprKind::StaticCall(_, _, None) => TypeRef::Unknown,
            // Keep locally known returns available during the walk. Other
            // calls are resolved against the current workspace at query time.
            ExprKind::Call(callee, Some(args)) => match &callee.kind {
                ExprKind::Name(name) => self.function_value_type(name, args),
                _ => self
                    .callback_value(callee)
                    .or_else(|| self.call_target(callee))
                    .map_or(TypeRef::Unknown, |callback| match callback.as_ref() {
                        types::CallbackResult::FunctionCallable { candidates, .. } => {
                            TypeRef::FunctionReturn(Arc::new(types::FunctionResult {
                                candidates: candidates.clone(),
                                args: self.deferred_arguments(args, false),
                            }))
                        }
                        types::CallbackResult::MethodCallable {
                            receiver,
                            name,
                            method_static,
                            ..
                        } => TypeRef::MethodReturn(Arc::new(types::MethodResult {
                            receiver: receiver.clone(),
                            name: name.clone(),
                            args: self.deferred_arguments(args, *method_static),
                        })),
                        types::CallbackResult::Type(ty) => ty.clone(),
                        types::CallbackResult::ClosureCallable {
                            result: Some(result),
                            ..
                        } => {
                            if let types::CallbackResult::Type(ty) = result.as_ref() {
                                ty.clone()
                            } else {
                                TypeRef::CallableReturn(Arc::new(types::CallableCall {
                                    target: callback,
                                    arguments: self.closure_arguments(args),
                                    closure_arguments: None,
                                }))
                            }
                        }
                        types::CallbackResult::Branches(_)
                        | types::CallbackResult::FactoryCall(_)
                        | types::CallbackResult::ClosureInvokePair(_)
                        | types::CallbackResult::CallableCapture { .. }
                        | types::CallbackResult::InvokableAfterCall(_)
                        | types::CallbackResult::ConstantCallable(_)
                        | types::CallbackResult::DocumentedCallable(_) => {
                            let arguments = self.deferred_arguments(args, false);
                            let closure_arguments = (arguments.has_unpack
                                && callback.has_closure_target())
                            .then(|| self.closure_arguments(args));
                            TypeRef::CallableReturn(Arc::new(types::CallableCall {
                                target: callback,
                                arguments,
                                closure_arguments,
                            }))
                        }
                        _ => TypeRef::Unknown,
                    }),
            },
            ExprKind::MethodCall(receiver, MemberName::Ident(name), Some(args))
            | ExprKind::NullsafeMethodCall(receiver, MemberName::Ident(name), Some(args))
            | ExprKind::StaticCall(receiver, MemberName::Ident(name), Some(args)) => {
                let method_static = matches!(&expr.kind, ExprKind::StaticCall(..));
                let receiver_type = if method_static {
                    self.static_receiver_type(receiver)
                } else {
                    self.value_type(receiver)
                };
                let is_nullsafe = matches!(expr.kind, ExprKind::NullsafeMethodCall(..));
                let continues = continues_nullsafe_chain(receiver, &receiver_type);
                if is_nullsafe || continues {
                    return TypeRef::NullsafeChain(Arc::new(types::NullsafeChain {
                        receiver: receiver_type,
                        continues,
                        operation: types::ChainOperation::Method(
                            bytes_str(name),
                            self.deferred_arguments(args, method_static),
                            is_nullsafe,
                        ),
                    }));
                }
                let local = match &receiver_type {
                    TypeRef::Class(class) => self.member_return_type(class, name),
                    TypeRef::Intersection(_) => types::class_of(&receiver_type)
                        .map_or(TypeRef::Unknown, |class| {
                            self.member_return_type(&class, name)
                        }),
                    // Each branch of a union uses its own method declaration.
                    _ => TypeRef::Unknown,
                };
                if !eager_call_result(&local, args)
                    && matches!(
                        receiver_type,
                        TypeRef::Class(_)
                            | TypeRef::Generic(..)
                            | TypeRef::Union(..)
                            | TypeRef::FunctionReturn(..)
                            | TypeRef::MethodReturn(..)
                            | TypeRef::CallableReturn(..)
                            | TypeRef::PropertyRead(..)
                            | TypeRef::NullsafeChain(..)
                            | TypeRef::ArrayElement(..)
                            | TypeRef::Iteration(..)
                            | TypeRef::Narrowed(..)
                            | TypeRef::CallbackParameter(..)
                            | TypeRef::LocalDocAlias(..)
                            | TypeRef::CallOutput(..)
                            | TypeRef::AssertedMember(..)
                            | TypeRef::DynamicClass(..)
                    )
                {
                    TypeRef::MethodReturn(Arc::new(types::MethodResult {
                        receiver: receiver_type,
                        name: bytes_str(name),
                        args: self.deferred_arguments(args, method_static),
                    }))
                } else {
                    local
                }
            }
            ExprKind::Prop(receiver, MemberName::Ident(name))
            | ExprKind::NullsafeProp(receiver, MemberName::Ident(name)) => {
                let access = if matches!(expr.kind, ExprKind::NullsafeProp(..)) {
                    PropertyAccess::Nullsafe
                } else {
                    PropertyAccess::Instance
                };
                let ty = self.value_type(receiver);
                let continues = continues_nullsafe_chain(receiver, &ty);
                if access == PropertyAccess::Nullsafe || continues {
                    return TypeRef::NullsafeChain(Arc::new(types::NullsafeChain {
                        receiver: ty,
                        continues,
                        operation: types::ChainOperation::Property(bytes_str(name), access),
                    }));
                }
                self.property_read(ty, name, access)
            }
            ExprKind::StaticProp(receiver, name) => {
                let ExprKind::Var(name) = &name.kind else {
                    return TypeRef::Unknown;
                };
                self.property_read(
                    self.static_receiver_type(receiver),
                    name,
                    PropertyAccess::Static,
                )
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
                BinOp::Mod | BinOp::Sl | BinOp::Sr | BinOp::Spaceship => scalar("int"),
                BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                    let left = self.value_type(left);
                    let right = self.value_type(right);
                    match (&left, &right) {
                        (TypeRef::Scalar("int") | TypeRef::IntegerArgument(_), _)
                        | (_, TypeRef::Scalar("int") | TypeRef::IntegerArgument(_)) => {
                            scalar("int")
                        }
                        _ if types::string_type(&left) && types::string_type(&right) => {
                            scalar("string")
                        }
                        _ => union(scalar("int"), scalar("string")),
                    }
                }
                BinOp::Identical
                | BinOp::NotIdentical
                | BinOp::Equal
                | BinOp::NotEqual
                | BinOp::Smaller
                | BinOp::SmallerOrEqual
                | BinOp::Greater
                | BinOp::GreaterOrEqual
                | BinOp::BoolXor => scalar("bool"),
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Pow => {
                    let left = self.value_type(left);
                    let right = self.value_type(right);
                    if matches!(op, BinOp::Add)
                        && accepts_array_operand(&left)
                        && accepts_array_operand(&right)
                    {
                        return if is_array_value(&left) && is_array_value(&right) {
                            scalar("array")
                        } else {
                            union(scalar("array"), union(scalar("int"), scalar("float")))
                        };
                    }
                    // PHP keeps int arithmetic on int operands; division may
                    // still produce a float when it does not divide evenly.
                    let ints = |ty: &TypeRef| {
                        matches!(ty, TypeRef::Scalar("int") | TypeRef::IntegerArgument(_))
                    };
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
                php_ast::UnaryOp::BitNot => {
                    let ty = self.value_type(inner);
                    if types::string_type(&ty) {
                        scalar("string")
                    } else if matches!(
                        ty,
                        TypeRef::Scalar("int" | "float") | TypeRef::IntegerArgument(_)
                    ) {
                        scalar("int")
                    } else {
                        union(scalar("int"), scalar("string"))
                    }
                }
                php_ast::UnaryOp::Plus | php_ast::UnaryOp::Minus => {
                    if let Some(types::ConstantLiteral::Integer(value)) = constant_literal(expr) {
                        return TypeRef::IntegerArgument(value);
                    }
                    let ty = self.value_type(inner);
                    if matches!(ty, TypeRef::Scalar("int") | TypeRef::IntegerArgument(_)) {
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
            ExprKind::Throw(_) | ExprKind::Exit(_) => scalar("never"),
            ExprKind::Coalesce(left, right) => match constant_literal(left) {
                Some(types::ConstantLiteral::Null) => self.value_type(right),
                Some(_) => self.value_type(left),
                None => types::join_expression_types(
                    types::narrow(self.value_type(left), types::TypeGuard::Null, false),
                    self.value_type(right),
                ),
            },
            ExprKind::Match(_, arms) => arms
                .iter()
                .map(|arm| self.value_type(&arm.body))
                .reduce(union)
                .unwrap_or(TypeRef::Unknown),
            ExprKind::Conditional(cond, then, els) => {
                let on_true = || {
                    then.as_deref().map_or_else(
                        || types::narrow(self.value_type(cond), types::TypeGuard::Null, false),
                        |then| self.value_type(then),
                    )
                };
                match flow::literal_truthiness(cond) {
                    Some(true) => on_true(),
                    Some(false) => self.value_type(els),
                    None => types::join_expression_types(on_true(), self.value_type(els)),
                }
            }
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
            ExprKind::Var(name) if name == b"this" => self
                .class
                .as_deref()
                .map_or(TypeRef::Unknown, |class| TypeRef::Class(class.to_owned())),
            ExprKind::Var(name) => self.var_type(name, expr.span.start),
            _ => TypeRef::Unknown,
        }
    }

    fn closure_arguments(&self, args: &[Arg]) -> Arc<types::CallArguments> {
        Arc::new(types::CallArguments::for_closure(args.iter().map(|arg| {
            (
                arg.name.as_deref().map(bytes_str),
                self.value_type(&arg.value),
                arg.unpack,
                matches!(arg.value.kind, ExprKind::Array(..)),
            )
        })))
    }

    fn deferred_arguments(&self, args: &[Arg], method_static: bool) -> Arc<types::CallArguments> {
        if args.is_empty() {
            static INSTANCE: OnceLock<Arc<types::CallArguments>> = OnceLock::new();
            static STATIC: OnceLock<Arc<types::CallArguments>> = OnceLock::new();
            let shared = if method_static { &STATIC } else { &INSTANCE };
            return Arc::clone(shared.get_or_init(|| {
                Arc::new(types::CallArguments {
                    method_static,
                    ..types::CallArguments::default()
                })
            }));
        }
        let unpack = args.iter().position(|arg| arg.unpack);
        Arc::new(types::CallArguments {
            values: args[..unpack.unwrap_or(args.len())]
                .iter()
                .map(|arg| {
                    (
                        arg.name.as_deref().map(bytes_str),
                        self.value_type(&arg.value),
                    )
                })
                .collect(),
            callbacks: self.callback_returns(args),
            strings: self.call_strings(args),
            has_unpack: unpack.is_some(),
            method_static,
        })
    }

    fn function_value_type(&self, name: &Name, args: &[Arg]) -> TypeRef {
        let candidates = self.contexts[self.ctx].function_candidates(name);
        if let Some(candidate) = candidates.first() {
            if let Some(decl) = self.decls.iter().find(|decl| {
                decl.kind == DeclKind::Function && decl.fqn.eq_ignore_ascii_case(candidate)
            }) {
                if !decl
                    .doc
                    .as_deref()
                    .is_some_and(docblock::return_depends_on_call)
                {
                    let declared =
                        types::declared_function_return(decl, &self.contexts[decl.ctx as usize]);
                    if eager_call_result(&declared, args) {
                        return declared;
                    }
                }
            } else if let Some(function) = self.catalog.function(candidate) {
                let declared = function.return_type.map_or(TypeRef::Unknown, |text| {
                    call_return_type(text, &NsContext::new(String::new()), None, None)
                });
                if eager_call_result(&declared, args) {
                    return declared;
                }
            }
        }
        TypeRef::FunctionReturn(Arc::new(types::FunctionResult {
            candidates,
            args: self.deferred_arguments(args, false),
        }))
    }

    fn record_callable(
        &mut self,
        name: &str,
        at: u32,
        callback: Option<Arc<types::CallbackResult>>,
    ) {
        // The walker can record a write at the end of an enclosing
        // assignment before it visits and records the inner assignment.
        let writes_from = if self.last_write_at <= at {
            self.vars.len()
        } else {
            0
        };
        let assignment = CallableAssign {
            scope: self.scope,
            at,
            writes_from,
            calls_from: self.calls.len(),
            callback,
        };
        if let Some(history) = self.callable_returns.get_mut(name) {
            history.push(assignment);
        } else if assignment.callback.is_some() {
            self.callable_returns
                .insert(name.to_owned(), SmallVec::from_buf([assignment]));
        } else {
            return;
        }
        self.callable_updates += 1;
    }

    /// The callable captured by the last local assignment, provided no
    /// subsequent write replaced its value before this read.
    fn callable_at(&self, name: &str, at: u32) -> Option<Arc<types::CallbackResult>> {
        let history = self.callable_returns.get(name)?;
        let binding = binding_scope(&self.scopes, self.scope, name);
        let assignment = history.iter().rev().find(|assign| {
            assign.at <= at && binding_scope(&self.scopes, assign.scope, name) == binding
        })?;
        let callback = assignment.callback.as_ref()?;
        let overwritten = self.vars[assignment.writes_from..].iter().rev().any(|var| {
            var.write
                && var.at > assignment.at
                && var.at <= at
                && var.name == name
                && binding_scope(&self.scopes, var.scope, name) == binding
        });
        let verify_identity =
            callback.needs_call_resolution() || forwarding::may_capture_forwarder(callback);
        if overwritten || (verify_identity && self.callback_may_have_changed(assignment, name, at))
        {
            let mut was_pair = false;
            callback.visit_call_targets(&mut |branch| {
                was_pair |= matches!(branch, types::CallbackResult::ClosureInvokePair(_));
            });
            // A write can retarget an array callable without changing its shape.
            // Keep the unresolved pair in forwarded-argument safety checks.
            return was_pair.then(|| {
                Arc::new(types::CallbackResult::ClosureInvokePair(Arc::new(
                    types::CallbackResult::Type(TypeRef::Unknown),
                )))
            });
        }
        Some(Arc::clone(callback))
    }

    fn callback_may_have_changed(&self, assignment: &CallableAssign, name: &str, at: u32) -> bool {
        if self.scopes[self.scope].dynamic_locals
            || self.scopes_with_references.contains(&self.scope)
        {
            return true;
        }
        let reads: SmallVec<[Span; 4]> = self.vars[assignment.writes_from..]
            .iter()
            .filter(|var| {
                !var.write && var.span.start < at && var.scope == self.scope && var.name == name
            })
            .map(|var| var.span)
            .collect();
        let parse_str_can_write = self.catalog.version().minor() < (8, 0);
        self.calls[assignment.calls_from..]
            .iter()
            .filter(|call| call.scope == self.scope && call.span.start < at)
            .any(|call| {
                if let CallTarget::Function(function) = &call.target {
                    let context = &self.contexts[call.ctx as usize];
                    if context.may_call_global_function(function, "extract")
                        || (parse_str_can_write
                            && context.may_call_global_function(function, "parse_str"))
                    {
                        return true;
                    }
                }
                // A call can bind an argument by reference, including a
                // dimension of a local array.
                !reads.is_empty()
                    && call.args.iter().any(|arg| {
                        arg.span.start < at
                            && reads.iter().any(|span| {
                                arg.span.start <= span.start && span.end <= arg.span.end
                            })
                    })
            })
    }

    /// The type of `$name` as visible at `at`: the last assignment written
    /// before it in the variable's binding scope.
    fn var_type(&self, name: &[u8], at: u32) -> TypeRef {
        let name = String::from_utf8_lossy(name);
        let binding = binding_scope(&self.scopes, self.scope, &name);
        let visible = |assign: &&ValueAssign| {
            assign.var == name.as_ref()
                && assign.at <= at
                && binding_scope(&self.scopes, assign.scope, &name) == binding
        };
        let assignment = if self.assignments_in_position_order {
            let end = self.assignments.partition_point(|assign| assign.at <= at);
            self.assignments[..end].iter().rev().find(visible)
        } else {
            // A few constructs record writes out of source order. Keep the
            // most recent source position and break ties by insertion order.
            self.assignments
                .iter()
                .filter(visible)
                .max_by_key(|assign| assign.at)
        };
        assignment
            .map(|assign| assign.ty.clone())
            .unwrap_or_default()
    }

    fn constructor_call(&mut self, class_expr: &Expr, args: &Option<Vec<Arg>>) {
        let args = args.as_deref().unwrap_or_default();
        let span = if let ExprKind::Name(name) = &class_expr.kind {
            name.span
        } else {
            class_expr.span
        };
        let receiver = self.static_receiver_type(class_expr);
        let class = match &receiver {
            TypeRef::Class(_) | TypeRef::Generic(..) => types::class_of(&receiver),
            _ => None,
        };
        // Keep unresolved named calls discoverable for parameter renames.
        // Ordinary dynamic construction still has no indexed call target.
        let class = if let Some(class) = class {
            class
        } else if args.iter().any(|arg| arg.name.is_some() || arg.unpack) {
            String::new()
        } else {
            return;
        };
        self.record_constructor(CallTarget::Constructor { class }, span, args);
    }

    fn anonymous_constructor_call(
        &mut self,
        new_at: u32,
        decl: &ClassDecl,
        args: &Option<Vec<Arg>>,
        constructor: Option<usize>,
    ) {
        let target = if let Some(index) = constructor {
            super::AnonymousConstructor::Declared(index)
        } else if let Some(class) = self.anonymous_class_id(decl) {
            super::AnonymousConstructor::Composed(class)
        } else {
            let context = &self.contexts[self.ctx];
            let parent = decl.extends.first().map(|name| context.class_name(name));
            let traits: Vec<_> = decl
                .members
                .iter()
                .filter_map(|member| match member {
                    Member::UseTrait { traits, .. } => Some(traits),
                    _ => None,
                })
                .flatten()
                .map(|name| context.class_name(name))
                .collect();
            if parent.is_none() && traits.is_empty() {
                return;
            }
            super::AnonymousConstructor::Inherited { parent, traits }
        };
        let Some(span) = self.anonymous_class_keyword(decl) else {
            return;
        };
        self.record_constructor(
            CallTarget::AnonymousConstructor { target, new_at },
            span,
            args.as_deref().unwrap_or_default(),
        );
    }

    fn anonymous_class_keyword(&self, decl: &ClassDecl) -> Option<Span> {
        let after_attributes = decl
            .attrs
            .last()
            .map_or(decl.span.start, |attr| attr.span.end);
        let tokens = &self.tokens[self
            .tokens
            .partition_point(|token| token.end <= after_attributes as usize)..];
        let class_token = tokens
            .iter()
            .take_while(|token| token.start < decl.span.end as usize)
            .find(|token| token.kind == TokenKind::Class)?;
        Some(Span {
            start: class_token.start as u32,
            end: class_token.end as u32,
        })
    }

    fn record_constructor(&mut self, target: CallTarget, span: Span, args: &[Arg]) {
        let call_args = self.call_args(args);
        self.calls.push(CallSite {
            reference: None,
            continues_nullsafe: false,
            target,
            span,
            enclosing: self.function,
            scope: self.scope,
            args: call_args,
            argument_strings: None,
            receiver_type: TypeRef::Unknown,
            indirect_callee: None,
            forwarded: Box::default(),
            is_nullsafe: false,
            callback_returns: self.callback_returns(args),
            enclosing_class: self.class.clone(),
            ctx: self.ctx as u32,
        });
    }

    /// Resolves locally available native returns without walking the receiver
    /// expression again. Generic signatures are evaluated against the index.
    fn member_return_type(&self, class: &str, name: &[u8]) -> TypeRef {
        let name = bytes_str(name);
        let parent = self.parent_of(class);
        for container in self.class_and_ancestors(class) {
            if let Some(decl) = self.decls.iter().find(|decl| {
                decl.kind == DeclKind::Method
                    && decl.name.eq_ignore_ascii_case(&name)
                    && decl
                        .container
                        .as_deref()
                        .is_some_and(|owner| owner.eq_ignore_ascii_case(&container))
            }) {
                if decl
                    .doc
                    .as_deref()
                    .is_some_and(docblock::return_depends_on_call)
                    || self.decls.iter().any(|owner| {
                        owner.kind.is_class_like()
                            && owner.fqn.eq_ignore_ascii_case(&container)
                            && (owner.kind == DeclKind::Interface
                                || (decl
                                    .doc
                                    .as_deref()
                                    .is_some_and(|doc| doc.contains("@return"))
                                    && owner
                                        .doc
                                        .as_deref()
                                        .is_some_and(docblock::has_type_aliases)))
                    })
                {
                    return TypeRef::Unknown;
                }
                // Inherited annotations may refine the local native type
                // once the ancestors are available in the live index.
                if self
                    .heritage
                    .iter()
                    .any(|edge| edge.child.eq_ignore_ascii_case(class))
                {
                    return TypeRef::Unknown;
                }
                let Some(text) = decl.return_type.as_deref() else {
                    return TypeRef::Unknown;
                };
                let Some(ctx) = self.contexts.get(decl.ctx as usize) else {
                    return TypeRef::Unknown;
                };
                // `self`/`static` in the declaration means the runtime
                // receiver, including a subclass that inherits the method.
                return call_return_type(text, ctx, Some(class), parent.as_deref());
            }
            if let Some(text) = self
                .catalog
                .class(&container)
                .and_then(|builtin| builtins::member(builtin, builtins::MemberKind::Method, &name))
                .and_then(|member| member.return_type)
            {
                return call_return_type(text, &self.contexts[0], Some(class), parent.as_deref());
            }
        }
        TypeRef::Unknown
    }

    fn property_read(&self, receiver: TypeRef, name: &[u8], access: PropertyAccess) -> TypeRef {
        if receiver == TypeRef::Unknown {
            return receiver;
        }
        let name = bytes_str(name);
        if access != PropertyAccess::Nullsafe
            && let TypeRef::Class(class) = &receiver
        {
            let local = self.member_value_type(class, &name, access);
            if local != TypeRef::Unknown {
                return local;
            }
        }
        TypeRef::PropertyRead(Arc::new(types::PropertyResult {
            receiver,
            name,
            access,
        }))
    }

    /// Uses a native property declaration already encountered by the walker.
    fn member_value_type(&self, class: &str, name: &str, access: PropertyAccess) -> TypeRef {
        for container in self.class_and_ancestors(class) {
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
            if !access.matches(decl) || decl.doc.as_deref().is_some_and(|doc| doc.contains("@var"))
            {
                return TypeRef::Unknown;
            }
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
            if let Some(builtin) = self.catalog.class(&current) {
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
    fn local_receiver_class(&self, receiver: &Receiver) -> Option<String> {
        match receiver {
            Receiver::This | Receiver::SelfType => self.class.as_deref().map(str::to_owned),
            Receiver::Parent => self.parent_of(self.class.as_deref()?),
            Receiver::Class(class) | Receiver::New(class) => Some(class.to_string()),
            Receiver::Value(ty) => types::class_of(&ty.as_type()),
            Receiver::Unknown => None,
        }
    }

    fn static_receiver_type(&self, expr: &Expr) -> TypeRef {
        if let ExprKind::Name(name) = &expr.kind {
            return self
                .local_receiver_class(&self.class_receiver(name))
                .map_or(TypeRef::Unknown, TypeRef::Class);
        }
        types::dynamic_class(self.value_type(expr))
    }

    fn parent_of(&self, class: &str) -> Option<String> {
        let child = class.to_lowercase();
        self.heritage
            .iter()
            .find(|edge| edge.child == child && edge.kind == HeritageKind::Extends)
            .map(|edge| edge.parent.clone())
            .or_else(|| {
                self.catalog
                    .class(class)
                    .and_then(|builtin| builtin.extends.first().map(|parent| (*parent).to_owned()))
            })
    }

    fn receiver_of(&self, expr: &Expr, known: Option<&TypeRef>) -> Receiver {
        match &expr.kind {
            ExprKind::Parenthesized(inner) | ExprKind::Silence(inner) | ExprKind::Clone(inner) => {
                self.receiver_of(inner, known.filter(|ty| **ty != TypeRef::Unknown))
            }
            ExprKind::Var(name) if name == b"this" => Receiver::This,
            ExprKind::Var(_)
            | ExprKind::Call(..)
            | ExprKind::MethodCall(..)
            | ExprKind::NullsafeMethodCall(..)
            | ExprKind::StaticCall(..)
            | ExprKind::Dim(..)
            | ExprKind::Prop(..)
            | ExprKind::NullsafeProp(..)
            | ExprKind::StaticProp(..) => {
                match known.cloned().unwrap_or_else(|| self.value_type(expr)) {
                    TypeRef::Class(class) => Receiver::Class(self.shared_string(&class)),
                    TypeRef::Unknown | TypeRef::Scalar(_) => Receiver::Unknown,
                    ty => Receiver::value(ty),
                }
            }
            ExprKind::Name(name) => self.class_receiver(name),
            ExprKind::New(class, _) => match &class.kind {
                ExprKind::Name(name) => self
                    .local_receiver_class(&self.class_receiver(name))
                    .map_or(Receiver::Unknown, |name| {
                        Receiver::New(self.shared_string(&name))
                    }),
                _ => {
                    let ty = known
                        .cloned()
                        .unwrap_or_else(|| self.static_receiver_type(class));
                    if ty == TypeRef::Unknown {
                        Receiver::Unknown
                    } else {
                        Receiver::value(ty)
                    }
                }
            },
            ExprKind::NewAnon(decl, _) => self
                .anonymous_class_id(decl)
                .map_or(Receiver::Unknown, |name| {
                    Receiver::New(self.shared_string(&name))
                }),
            _ => Receiver::Unknown,
        }
    }

    fn class_receiver(&self, name: &Name) -> Receiver {
        match name_text(name).to_lowercase().as_str() {
            "self" | "static" => Receiver::SelfType,
            "parent" => Receiver::Parent,
            _ => Receiver::Class(self.shared_string(&self.contexts[self.ctx].class_name(name))),
        }
    }

    fn class_ref(&mut self, name: &Name) {
        self.name_refs.push(NameRef {
            kind: RefKind::Class,
            is_import: false,
            call_form: CallForm::Other,
            name: self.reference_name(name),
            ctx: self.ctx as u32,
        });
    }

    fn reference_name(&self, name: &Name) -> Name<ReferenceText> {
        Name {
            kind: name.kind,
            text: self.reference_text(&name.text),
            span: name.span,
        }
    }

    fn reference_text(&self, bytes: &[u8]) -> ReferenceText {
        ReferenceText::new(bytes, |text| self.shared_string(text))
    }

    fn record_constant(&mut self, expression: &Expr) {
        let ordinal = self.decls.len();
        if let Some(literal) = indexed_constant_literal(expression) {
            self.literal_constants.push((ordinal, literal));
        } else if let Some(value) = self.constant_expression(expression, &mut 256, true) {
            self.constant_values.push((ordinal, value));
        }
    }

    fn constant_expression(
        &self,
        expression: &Expr,
        budget: &mut usize,
        declaration: bool,
    ) -> Option<ConstantValue> {
        indexed_constant_expression(expression, budget, 0, &|leaf| {
            if matches!(
                leaf.kind,
                ExprKind::Call(_, None) | ExprKind::StaticCall(_, _, None) | ExprKind::Closure(_)
            ) {
                return self.indexed_callable(leaf, declaration);
            }
            Some(match self.constant_leaf_type(leaf) {
                TypeRef::Constant(reference) => ConstantValue::Reference((*reference).clone()),
                ty => ConstantValue::Known(ty),
            })
        })
        .filter(|value| *value != ConstantValue::Known(TypeRef::Unknown))
    }

    fn in_trait(&self) -> bool {
        self.class.as_deref().is_some_and(|class| {
            self.decls
                .iter()
                .rev()
                .any(|decl| decl.kind == DeclKind::Trait && decl.fqn == class)
        })
    }

    fn constant_leaf_type(&self, leaf: &Expr) -> TypeRef {
        if matches!(leaf.kind, ExprKind::Magic(php_ast::MagicConst::Namespace)) {
            return TypeRef::StringLiteral(Arc::from(self.contexts[self.ctx].namespace.as_str()));
        }
        if let ExprKind::ClassConst(class, member) = &leaf.kind {
            let ExprKind::Name(name) = &class.kind else {
                return TypeRef::Unknown;
            };
            let name = name_text(name).to_ascii_lowercase();
            if name == "static" || matches!(name.as_str(), "self" | "parent") && self.in_trait() {
                return TypeRef::Unknown;
            }
            // Heritage stores case-folded names. Keep the class
            // bound without inventing the case-sensitive string.
            if name == "parent"
                && member_name(member).eq_ignore_ascii_case(b"class")
                && let TypeRef::ClassString(class) = self.infer_value_type(leaf)
            {
                return TypeRef::Generic(
                    Box::new(TypeRef::Class("class-string".to_owned())),
                    vec![TypeRef::Class(class)],
                );
            }
        }
        self.infer_value_type(leaf)
    }

    fn indexed_callable(&self, leaf: &Expr, declaration: bool) -> Option<ConstantValue> {
        use constant_values::{IndexedCallable, TraitReceiver};

        let target = self.catalog.version().minor();
        if declaration && target < (8, 5) {
            return None;
        }
        let trait_receiver = match &leaf.kind {
            ExprKind::Closure(closure) if closure.is_static && closure.uses.is_empty() => {
                if self.in_trait() {
                    return Some(ConstantValue::Known(TypeRef::Class("Closure".into())));
                }
                None
            }
            ExprKind::Call(callee, None)
                if target >= (8, 1) && matches!(callee.kind, ExprKind::Name(_)) =>
            {
                None
            }
            ExprKind::StaticCall(receiver, MemberName::Ident(_), None) if target >= (8, 1) => {
                let ExprKind::Name(name) = &receiver.kind else {
                    return None;
                };
                let name = name_text(name).to_ascii_lowercase();
                if name == "static" {
                    return None;
                }
                self.in_trait().then_some(match name.as_str() {
                    "self" => TraitReceiver::SelfType,
                    "parent" => TraitReceiver::Parent,
                    _ => TraitReceiver::Named,
                })
            }
            _ => return None,
        };
        Some(ConstantValue::Callable(Arc::new(IndexedCallable {
            source: Arc::new(self.path?.to_owned()),
            expression: self.callback_value(leaf)?,
            trait_receiver,
        })))
    }

    fn record_deprecation(&mut self, ordinal: usize, attrs: &[Attribute]) {
        let Some(attribute) = attrs.iter().find(|attribute| {
            self.contexts[self.ctx]
                .class_name(&attribute.name)
                .eq_ignore_ascii_case("Deprecated")
        }) else {
            return;
        };
        let argument = |index: usize, label: &[u8]| {
            attribute
                .args
                .iter()
                .enumerate()
                .find(|(position, arg)| {
                    !arg.unpack
                        && arg
                            .name
                            .as_deref()
                            .map_or(*position == index, |name| name == label)
                })
                .and_then(|(_, arg)| metadata::literal_string(&arg.value))
                .map(|text| text.as_ref().into())
        };
        self.deprecations.push((
            ordinal,
            super::deprecation::Deprecation {
                message: argument(0, b"message"),
                since: argument(1, b"since"),
            },
        ));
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
            if attr.args.iter().any(|arg| arg.name.is_some() || arg.unpack) {
                let class = self.contexts[self.ctx].class_name(&attr.name);
                self.record_constructor(
                    CallTarget::Constructor { class },
                    attr.name.span,
                    &attr.args,
                );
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
        let start = self
            .tokens
            .partition_point(|token| token.start < after as usize);
        let mut tokens = self.tokens[start..]
            .iter()
            .filter(|token| !token.is_trivia());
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

fn unwrapped_expression(mut expr: &Expr) -> &Expr {
    while let ExprKind::Parenthesized(inner) | ExprKind::Silence(inner) = &expr.kind {
        expr = inner;
    }
    expr
}

fn reflection_invocation(name: &str) -> bool {
    name.eq_ignore_ascii_case("invoke") || name.eq_ignore_ascii_case("invokeArgs")
}

fn static_include_path(expr: &Expr, source: &Path, depth: u8) -> Option<PathBuf> {
    if depth == 32 {
        return None;
    }
    match &unwrapped_expression(expr).kind {
        ExprKind::Str(bytes) => {
            let path = std::str::from_utf8(bytes).ok()?;
            (!path.contains('\0') && !path.contains("://")).then(|| PathBuf::from(path))
        }
        ExprKind::Magic(php_ast::MagicConst::Dir) => Some(source.parent()?.to_owned()),
        ExprKind::Magic(php_ast::MagicConst::File) => Some(source.to_owned()),
        ExprKind::Binary(BinOp::Concat, left, right) => {
            let mut path = static_include_path(left, source, depth + 1)?.into_os_string();
            path.push(static_include_path(right, source, depth + 1)?);
            Some(path.into())
        }
        _ => None,
    }
}

fn has_untracked_call_arguments(args: &Option<Vec<Arg>>) -> bool {
    let args = args.as_deref().unwrap_or_default();
    args.iter().enumerate().any(|(position, arg)| {
        if arg.unpack {
            return true;
        }
        let ExprKind::Var(name) = &unwrapped_expression(&arg.value).kind else {
            return false;
        };
        // CallOutput covers plain, uniquely supplied variables.
        !matches!(arg.value.kind, ExprKind::Var(_))
            || args[..position]
                .iter()
                .any(|earlier| matches!(&earlier.value.kind, ExprKind::Var(other) if other == name))
    })
}

fn direct_factory_call(expr: &Expr) -> Option<Span> {
    let expr = unwrapped_expression(expr);
    let callee = match &expr.kind {
        ExprKind::Call(callee, Some(_))
        | ExprKind::MethodCall(callee, MemberName::Ident(_), Some(_))
        | ExprKind::StaticCall(callee, MemberName::Ident(_), Some(_)) => callee,
        _ => return None,
    };
    matches!(
        unwrapped_expression(callee).kind,
        ExprKind::Name(_) | ExprKind::Var(_)
    )
    .then_some(expr.span)
}

fn local_factory_call(mut expr: &Expr) -> Option<Span> {
    let mut selected = None;
    loop {
        expr = unwrapped_expression(expr);
        selected = direct_factory_call(expr).or(selected);
        // Only carry the incoming array to the first evaluated call. Later
        // links in the chain may see a write made by that call or its arguments.
        expr = match &expr.kind {
            ExprKind::Call(receiver, Some(_))
            | ExprKind::MethodCall(receiver, _, Some(_))
            | ExprKind::NullsafeMethodCall(receiver, _, Some(_))
            | ExprKind::StaticCall(receiver, _, Some(_))
            | ExprKind::Prop(receiver, _)
            | ExprKind::NullsafeProp(receiver, _)
            | ExprKind::Dim(receiver, _) => receiver,
            _ => return selected,
        };
    }
}

fn factory_read_only(expr: &Expr, depth: usize) -> bool {
    if depth >= 16 {
        return false;
    }
    let expr = unwrapped_expression(expr);
    match &expr.kind {
        ExprKind::Var(_) | ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) => true,
        ExprKind::Unary(php_ast::UnaryOp::BoolNot, value) => factory_read_only(value, depth + 1),
        ExprKind::And(left, right)
        | ExprKind::Or(left, right)
        | ExprKind::Binary(BinOp::Identical | BinOp::NotIdentical, left, right) => {
            factory_read_only(left, depth + 1) && factory_read_only(right, depth + 1)
        }
        ExprKind::Conditional(condition, yes, no) => {
            factory_read_only(condition, depth + 1)
                && yes
                    .as_deref()
                    .is_none_or(|yes| factory_read_only(yes, depth + 1))
                && factory_read_only(no, depth + 1)
        }
        ExprKind::Call(callee, None) => matches!(callee.kind, ExprKind::Name(_)),
        ExprKind::Array(_, items) if items.len() <= 64 => items.iter().all(|item| {
            item.as_ref().is_some_and(|item| {
                !item.by_ref
                    && (!item.unpack || matches!(item.value.kind, ExprKind::Array(..)))
                    && item
                        .key
                        .as_ref()
                        .is_none_or(|key| factory_read_only(key, depth + 1))
                    && factory_read_only(&item.value, depth + 1)
            })
        }),
        _ => constant_literal(expr).is_some(),
    }
}

fn bytes_str(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub(crate) fn accesses_local_symbols(name: &str) -> bool {
    ["compact", "extract", "get_defined_vars"]
        .iter()
        .any(|builtin| name.eq_ignore_ascii_case(builtin))
}

pub(crate) fn callable_name_hash(name: &str) -> u64 {
    use std::borrow::Cow;
    let name = name.trim_start_matches('\\');
    let name = if name.bytes().any(|byte| byte.is_ascii_uppercase()) {
        Cow::Owned(name.to_ascii_lowercase())
    } else {
        Cow::Borrowed(name)
    };
    xxhash_rust::xxh3::xxh3_64(name.as_bytes())
}

fn may_carry_array(expression: &Expr) -> bool {
    let expression = unwrapped_expression(expression);
    !matches!(expression.kind, ExprKind::Str(_) | ExprKind::Float(_))
        && constant_literal(expression).is_none()
}

fn is_array_value(ty: &TypeRef) -> bool {
    match ty {
        TypeRef::Scalar("array") | TypeRef::ArrayShape(..) => true,
        TypeRef::Generic(base, _) => is_array_value(base),
        _ => false,
    }
}

fn accepts_array_operand(ty: &TypeRef) -> bool {
    match ty {
        TypeRef::Union(parts) => parts.iter().any(accepts_array_operand),
        TypeRef::Scalar("iterable" | "mixed") | TypeRef::Unknown => true,
        TypeRef::IntegerArgument(_) | TypeRef::StringLiteral(_) => false,
        TypeRef::Scalar(_) | TypeRef::Class(_) | TypeRef::ClassString(_) => is_array_value(ty),
        _ => true, // The live index may resolve this expression to an array.
    }
}

fn indexed_constant_literal(expr: &Expr) -> Option<types::ConstantLiteral> {
    metadata::literal_string(expr)
        .map(types::ConstantLiteral::String)
        .or_else(|| constant_literal(expr))
}

fn indexed_constant_expression(
    expression: &Expr,
    remaining: &mut usize,
    depth: usize,
    leaf: &impl Fn(&Expr) -> Option<ConstantValue>,
) -> Option<ConstantValue> {
    use constant_values::{Entry, Operation, Value};
    if depth >= 16 {
        return None;
    }
    *remaining = remaining.checked_sub(1)?;
    if let Some(literal) = indexed_constant_literal(expression) {
        return Some(Value::Known(literal.into_type()));
    }
    let mut project =
        |expression| indexed_constant_expression(expression, remaining, depth + 1, leaf);
    Some(match &expression.kind {
        ExprKind::Array(_, items) => {
            let entries = items
                .iter()
                .map(|item| {
                    let item = item.as_ref()?;
                    if item.by_ref {
                        return None;
                    }
                    let value = project(&item.value)?;
                    if item.unpack {
                        return Some(Entry::Spread(value));
                    }
                    let key = match &item.key {
                        Some(Expr {
                            kind: ExprKind::Float(value),
                            ..
                        }) if *value >= i64::MIN as f64 && *value < -(i64::MIN as f64) => {
                            Some(Value::Known(TypeRef::IntegerArgument(*value as i64)))
                        }
                        Some(key) => Some(project(key)?),
                        None => None,
                    };
                    Some(Entry::Element { key, value })
                })
                .collect::<Option<Box<[_]>>>()?;
            Value::Array(entries)
        }
        ExprKind::Dim(base, Some(key)) => Value::Offset(Box::new([project(base)?, project(key)?])),
        ExprKind::Binary(operation, left, right) => {
            let op = match operation {
                BinOp::Add => Operation::Add,
                BinOp::Sub => Operation::Subtract,
                BinOp::Mul => Operation::Multiply,
                BinOp::Mod => Operation::Modulo,
                BinOp::Concat => Operation::Concatenate,
                _ => return Some(Value::Known(TypeRef::Unknown)),
            };
            Value::Binary(op, Box::new([project(left)?, project(right)?]))
        }
        ExprKind::Parenthesized(inner) => return project(inner),
        ExprKind::Unary(operator @ (php_ast::UnaryOp::Plus | php_ast::UnaryOp::Minus), inner) => {
            Value::IntegerSign(
                Box::new(project(inner)?),
                *operator == php_ast::UnaryOp::Minus,
            )
        }
        ExprKind::Const(_)
        | ExprKind::ClassConst(..)
        | ExprKind::Magic(php_ast::MagicConst::Namespace)
        | ExprKind::Call(_, None)
        | ExprKind::StaticCall(_, _, None)
        | ExprKind::Closure(_) => return leaf(expression),
        ExprKind::Float(_) => Value::Known(TypeRef::Scalar("float")),
        _ => Value::Known(TypeRef::Unknown),
    })
}

fn array_key<T>(expr: &Expr, value: &mut impl FnMut(&Expr) -> T) -> types::ArrayKey<T> {
    use types::ArrayKey;
    if let Some(literal) = constant_literal(expr) {
        return ArrayKey::Literal(literal.map_key().into_owned());
    }
    match &expr.kind {
        ExprKind::Str(bytes) => std::str::from_utf8(bytes)
            .map_or(ArrayKey::Unknown, |key| ArrayKey::Literal(key.to_owned())),
        ExprKind::Parenthesized(inner) => array_key(inner, value),
        ExprKind::Conditional(condition, then, otherwise) => ArrayKey::Choices(
            [
                array_key(then.as_deref().unwrap_or(condition), value),
                array_key(otherwise, value),
            ]
            .into(),
        ),
        ExprKind::Match(_, arms) => {
            ArrayKey::Choices(arms.iter().map(|arm| array_key(&arm.body, value)).collect())
        }
        _ => ArrayKey::Value(Box::new(value(expr))),
    }
}

pub(super) fn constant_literal(expr: &Expr) -> Option<types::ConstantLiteral> {
    use types::ConstantLiteral;
    match &expr.kind {
        ExprKind::Int(value) => Some(ConstantLiteral::Integer(*value)),
        ExprKind::Const(name) => match name_text(name).to_ascii_lowercase().as_str() {
            "true" => Some(ConstantLiteral::True),
            "false" => Some(ConstantLiteral::False),
            "null" => Some(ConstantLiteral::Null),
            _ => None,
        },
        ExprKind::Parenthesized(inner) => constant_literal(inner),
        ExprKind::Unary(php_ast::UnaryOp::Minus, inner) => match constant_literal(inner)? {
            ConstantLiteral::Integer(value) => value.checked_neg().map(ConstantLiteral::Integer),
            _ => None,
        },
        ExprKind::Unary(php_ast::UnaryOp::Plus, inner) => match constant_literal(inner)? {
            value @ ConstantLiteral::Integer(_) => Some(value),
            _ => None,
        },
        _ => None,
    }
}

/// PHP's `is_numeric_string` for a literal: leading/trailing whitespace and
/// an optional sign are allowed, but `INF`, `NaN`, hex, underscores and
/// non-numeric trailing text are not. Rust's float parser accepts the first
/// two, so check the leading digit/sign/dot explicitly.
fn numeric_string_literal(expr: &Expr) -> bool {
    let ExprKind::Str(bytes) = &expr.kind else {
        return false;
    };
    std::str::from_utf8(bytes).is_ok_and(is_numeric_string)
}

pub(crate) fn is_numeric_string(text: &str) -> bool {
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

// Strings used as callables carry runtime names, without namespace imports
// or the current namespace's fallback rules.
pub(super) fn literal_named_callable(name: &str) -> Option<types::CallbackResult> {
    if let Some((class, method)) = name.split_once("::") {
        return literal_static_callable(class, method);
    }
    Some(types::CallbackResult::FunctionCallable {
        candidates: vec![literal_symbol_name(name)?.to_owned()],
        first_class: false,
    })
}

pub(super) fn literal_static_callable(class: &str, method: &str) -> Option<types::CallbackResult> {
    Some(types::CallbackResult::MethodCallable {
        receiver: TypeRef::Class(literal_symbol_name(class)?.to_owned()),
        name: literal_identifier(method).then(|| method.to_owned())?,
        method_static: true,
        first_class: false,
        method_scope: None,
        late_static: false,
    })
}

fn literal_symbol_name(name: &str) -> Option<&str> {
    let name = name.strip_prefix('\\').unwrap_or(name);
    if matches!(
        name.to_ascii_lowercase().as_str(),
        "self" | "parent" | "static"
    ) {
        return None;
    }
    name.split('\\').all(literal_identifier).then_some(name)
}

fn literal_identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    let start = |byte: u8| byte == b'_' || byte.is_ascii_alphabetic() || byte >= 0x80;
    bytes.next().is_some_and(start) && bytes.all(|byte| start(byte) || byte.is_ascii_digit())
}

fn callable_array_items(items: &[Option<ArrayItem>]) -> Option<(&Expr, &Expr)> {
    let [Some(left), Some(right)] = items else {
        return None;
    };
    let key = |item: &ArrayItem, implicit| {
        if item.by_ref || item.unpack {
            return None;
        }
        match item.key.as_ref().map(|key| &key.kind) {
            None => Some(implicit),
            Some(ExprKind::Int(value)) => Some(*value),
            Some(ExprKind::Str(value)) if value == b"0" => Some(0),
            Some(ExprKind::Str(value)) if value == b"1" => Some(1),
            _ => None,
        }
    };
    let left_key = key(left, 0)?;
    let next_key = left_key.checked_add(1)?.max(1);
    match (left_key, key(right, next_key)?) {
        (0, 1) => Some((&left.value, &right.value)),
        (1, 0) => Some((&right.value, &left.value)),
        _ => None,
    }
}

fn array_fields<T>(
    items: &[Option<ArrayItem>],
    value_type: impl Fn(&Expr) -> T,
) -> Option<Vec<(String, T)>> {
    // Large fixture and configuration arrays only need their outer type.
    if items.len() > 64 {
        return None;
    }
    let mut largest: Option<i64> = None;
    let mut fields = Vec::with_capacity(items.len());
    for item in items {
        let item = item.as_ref()?;
        if item.unpack || item.by_ref {
            return None;
        }
        let key = match &item.key {
            None => largest
                .map_or(Some(0), |key| key.checked_add(1))?
                .to_string(),
            Some(Expr {
                kind: ExprKind::Str(key),
                ..
            }) => std::str::from_utf8(key).ok()?.to_owned(),
            Some(key) => constant_literal(key)?.map_key().into_owned(),
        };
        if let Ok(index) = key.parse::<i64>()
            && index.to_string() == key
        {
            largest = Some(largest.map_or(index, |previous| previous.max(index)));
        }
        if fields.iter().any(|(existing, _)| existing == &key) {
            return None;
        }
        fields.push((key, value_type(&item.value)));
    }
    Some(fields)
}

/// Evaluate the key layout of a fixed unpack operand while preserving each
/// surviving value expression for callable inference in its original scope.
fn literal_unpack_fields<'a>(
    expr: &'a Expr,
    target: Minor,
    budget: &mut usize,
) -> Option<Vec<(String, &'a Expr)>> {
    *budget = budget.checked_sub(1)?;
    let items = match &expr.kind {
        ExprKind::Array(_, items) => items,
        ExprKind::Parenthesized(inner) | ExprKind::Silence(inner) => {
            return literal_unpack_fields(inner, target, budget);
        }
        ExprKind::Assign(left, right) if matches!(left.kind, ExprKind::Var(_)) => {
            return literal_unpack_fields(right, target, budget);
        }
        ExprKind::Conditional(condition, yes, no) => {
            let chosen = if flow::literal_truthiness(condition)? {
                yes.as_deref().unwrap_or(condition)
            } else {
                no
            };
            return literal_unpack_fields(chosen, target, budget);
        }
        ExprKind::Binary(BinOp::Add, left, right) => {
            let mut fields = literal_unpack_fields(left, target, budget)?;
            for (key, value) in literal_unpack_fields(right, target, budget)? {
                if !fields.iter().any(|(existing, _)| existing == &key) {
                    fields.push((key, value));
                }
            }
            return Some(fields);
        }
        _ => return None,
    };
    *budget = budget.checked_sub(items.len())?;
    let mut fields = Vec::with_capacity(items.len());
    let mut keys = LiteralArrayKeys::new(target);
    for item in items {
        let item = item.as_ref()?;
        if item.by_ref {
            return None;
        }
        if item.unpack {
            if target < (7, 4) {
                return None;
            }
            let spread = literal_unpack_fields(&item.value, target, budget)?;
            *budget = budget.checked_sub(spread.len())?;
            for (key, value) in spread {
                set_unpack_field(&mut fields, keys.spread(key)?, value);
            }
        } else {
            let key = match &item.key {
                None => None,
                Some(key) => {
                    let mut key = key;
                    while let ExprKind::Parenthesized(inner) | ExprKind::Silence(inner) = &key.kind
                    {
                        key = inner;
                    }
                    Some(match &key.kind {
                        ExprKind::Str(bytes) => std::str::from_utf8(bytes).ok()?.to_owned(),
                        _ => constant_literal(key)?.map_key().into_owned(),
                    })
                }
            };
            set_unpack_field(&mut fields, keys.element(key)?, &item.value);
        }
    }
    Some(fields)
}

fn set_unpack_field<'a>(fields: &mut Vec<(String, &'a Expr)>, key: String, value: &'a Expr) {
    if let Some((_, existing)) = fields.iter_mut().find(|(existing, _)| existing == &key) {
        *existing = value;
    } else {
        fields.push((key, value));
    }
}

/// Joins two known types; an unknown side keeps the whole union unknown so a
/// partial inference never reports.
pub(super) fn union(left: TypeRef, right: TypeRef) -> TypeRef {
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

fn late_static_receiver(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Name(name) => name_text(name).eq_ignore_ascii_case("static"),
        ExprKind::Parenthesized(inner) => late_static_receiver(inner),
        _ => false,
    }
}

fn continues_nullsafe_chain(expr: &Expr, ty: &TypeRef) -> bool {
    if !matches!(ty, TypeRef::NullsafeChain(..)) {
        return false;
    }
    let mut expr = expr;
    while let ExprKind::Parenthesized(inner) = &expr.kind {
        expr = inner;
    }
    matches!(
        expr.kind,
        ExprKind::Prop(..)
            | ExprKind::NullsafeProp(..)
            | ExprKind::MethodCall(..)
            | ExprKind::NullsafeMethodCall(..)
            | ExprKind::StaticCall(..)
            | ExprKind::StaticProp(..)
            | ExprKind::Dim(..)
    )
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

fn bare_this(mut expr: &Expr) -> Option<Span> {
    while let ExprKind::Parenthesized(inner) = &expr.kind {
        expr = inner;
    }
    matches!(&expr.kind, ExprKind::Var(name) if name == b"this").then_some(expr.span)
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

pub(crate) fn clean_doc(doc: Option<&[u8]>) -> Option<String> {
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
