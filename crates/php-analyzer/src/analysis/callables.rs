//! Signature data shared by callable contract checks and factory evaluation.

use std::{borrow::Cow, cell::Cell, collections::HashSet, ops::ControlFlow, sync::Arc};

use super::{
    DeclKind, IndexedRecords, MemberVisibility, builtins,
    index::{DeclLocation, FileIndex, WorkspaceIndex},
    methods::{self, MethodLookup},
    resolve::NsContext,
    types::{self, CallbackResult, FactoryInvocation, TypeRef},
};

pub(crate) struct ParamSig {
    pub(crate) name: String,
    pub(crate) ty: Option<String>,
    pub(crate) documented_type: Option<TypeRef>,
    pub(crate) by_ref: bool,
    pub(crate) variadic: bool,
    pub(crate) has_default: bool,
}

pub(crate) struct Signature<'a> {
    pub(crate) builtin: bool,
    pub(crate) declaration: Option<&'a crate::analysis::Decl>,
    pub(crate) body: Option<(&'a IndexedRecords, u32)>,
    file: Option<&'a FileIndex>,
    pub(crate) doc: Option<String>,
    pub(crate) params: Vec<ParamSig>,
    pub(crate) return_type: Option<String>,
    /// namespace context the parameter types were written in
    pub(crate) ctx: NsContext,
    /// declaring class, for `self`/`static`
    pub(crate) class: Option<String>,
    /// its parent, for `parent`
    pub(crate) parent: Option<String>,
}

pub(crate) fn resolved_method<'a>(
    index: &'a WorkspaceIndex,
    receiver: &TypeRef,
    name: &str,
) -> crate::analysis::methods::MethodLookup<'a> {
    let mut targets = receiver.alternatives().iter().filter_map(types::class_of);
    if let Some(first) = targets.next()
        && targets.any(|other| !other.eq_ignore_ascii_case(&first))
    {
        return MethodLookup::Conflict;
    }
    let sources = types::member_sources(index, receiver);
    types::method_from_sources(index, &sources, name).0
}

pub(crate) fn callable_signature<'a>(
    index: &'a WorkspaceIndex,
    records: Option<&'a IndexedRecords>,
    target: &types::CallbackResult,
) -> Option<Signature<'a>> {
    resolve_callable_signature(index, records, target, false)
}

fn resolve_callable_signature<'a>(
    index: &'a WorkspaceIndex,
    records: Option<&'a IndexedRecords>,
    target: &types::CallbackResult,
    verify_disk: bool,
) -> Option<Signature<'a>> {
    let target = if verify_disk {
        target.resolve_current_call_target(index)?
    } else {
        target.resolve_call_target(index)?
    };
    match target.as_ref() {
        types::CallbackResult::FunctionCallable { candidates, .. } => {
            signature_for_function_candidates(index, candidates)
        }
        types::CallbackResult::MethodCallable { .. } => {
            method_callable_signature(index, &target, None)
        }
        types::CallbackResult::ClosureCallable { signature, .. } => {
            let file = match &signature.source {
                Some(path) => Some(index.file(path)?),
                None => None,
            };
            let source = file.map(|file| &**file).or(records)?;
            Some(Signature {
                builtin: false,
                declaration: None,
                body: Some((source, signature.start)),
                file,
                doc: signature.doc.clone(),
                params: signature.params.iter().map(project_param).collect(),
                return_type: signature.return_type.clone(),
                ctx: source.contexts.get(signature.ctx as usize)?.clone(),
                class: signature.class.clone(),
                parent: signature
                    .class
                    .as_deref()
                    .and_then(|class| index.class_parent(class)),
            })
        }
        types::CallbackResult::DocumentedCallable(alias) => {
            Some(documented_signature(&alias.callable_parameters(index)?))
        }
        types::CallbackResult::ResolvedCallable(contract) => {
            Some(documented_signature(&contract.params))
        }
        _ => None,
    }
}

fn documented_signature(params: &[types::CallableDocParam]) -> Signature<'static> {
    Signature {
        builtin: false,
        declaration: None,
        body: None,
        file: None,
        doc: None,
        return_type: None,
        params: params
            .iter()
            .map(|param| ParamSig {
                name: param.name.clone(),
                ty: None,
                documented_type: Some(param.slot.ty.clone()),
                by_ref: param.by_ref,
                variadic: param.variadic,
                has_default: param.optional,
            })
            .collect(),
        ctx: NsContext::default(),
        class: None,
        parent: None,
    }
}

fn method_callable_signature<'a>(
    index: &'a WorkspaceIndex,
    callable: &types::CallbackResult,
    exact_invocation_receiver: Option<bool>,
) -> Option<Signature<'a>> {
    let types::CallbackResult::MethodCallable {
        receiver,
        name,
        method_static,
        first_class,
        late_static,
        method_scope,
    } = callable
    else {
        return None;
    };
    let receiver = types::resolve_value(index, receiver);
    let class = types::class_of(&receiver);
    let lookup = if exact_invocation_receiver.is_some() {
        let class = class.as_deref()?;
        if receiver.alternatives().len() != 1
            || index.class_decls(class).iter().any(|location| {
                index
                    .decl(location)
                    .is_some_and(|decl| decl.kind == DeclKind::Trait)
            })
        {
            return None;
        }
        methods::lookup(index, class, name)
    } else {
        resolved_method(index, &receiver, name)
    };
    let MethodLookup::Found(owner, target, binding) = lookup else {
        return None;
    };
    if *method_static && !*first_class && !target.is_static() {
        return None;
    }
    let fixed = !late_static
        && (*method_static
            || exact_invocation_receiver == Some(true)
            || target.is_final()
            || class
                .as_deref()
                .and_then(|class| match index.class_decls(class).as_slice() {
                    [location] => index.decl(location),
                    _ => None,
                })
                .is_some_and(|decl| {
                    decl.detail
                        .split_whitespace()
                        .take_while(|word| *word != "class")
                        .any(|word| word == "final")
                }));
    if exact_invocation_receiver.is_some()
        && (!fixed
            || methods::abstract_method(&target)
            || !can_access_method(
                index,
                binding.visibility.unwrap_or_else(|| target.visibility()),
                binding.composed_in.as_deref().unwrap_or(&owner),
                method_scope.as_deref(),
            ))
    {
        return None;
    }
    let mut signature = match target {
        methods::MethodDeclaration::Project(file, ordinal) => {
            signature_for_declaration(index, file, ordinal)?
        }
        methods::MethodDeclaration::Builtin(member) => {
            builtin_member_signature(index, &owner, member)
        }
    };
    if !fixed {
        signature.body = None;
    }
    Some(signature)
}

fn can_access_method(
    index: &WorkspaceIndex,
    visibility: MemberVisibility,
    owner: &str,
    scope: Option<&str>,
) -> bool {
    match visibility {
        MemberVisibility::Public => true,
        MemberVisibility::Protected => scope.is_some_and(|scope| {
            compatible_object(index, scope, owner) || compatible_object(index, owner, scope)
        }),
        MemberVisibility::Private => scope.is_some_and(|scope| scope.eq_ignore_ascii_case(owner)),
    }
}

pub(super) fn invokable_target(receiver: &TypeRef) -> Option<CallbackResult> {
    let class = types::class_of(receiver)?;
    (!class.eq_ignore_ascii_case("Closure")).then(|| CallbackResult::MethodCallable {
        receiver: receiver.clone(),
        name: "__invoke".to_owned(),
        method_static: false,
        first_class: false,
        method_scope: None,
        late_static: false,
    })
}

fn capture_callable<'a>(
    index: &WorkspaceIndex,
    expression: &'a CallbackResult,
    scope: Option<&Arc<str>>,
    verify_disk: bool,
) -> Option<Cow<'a, CallbackResult>> {
    match expression {
        CallbackResult::FunctionCallable {
            candidates,
            first_class: false,
        } => Some(Cow::Owned(CallbackResult::FunctionCallable {
            candidates: candidates.clone(),
            first_class: true,
        })),
        CallbackResult::MethodCallable {
            receiver,
            name,
            method_static,
            first_class: false,
            late_static: false,
            ..
        } => {
            let receiver = types::resolve_value(index, receiver);
            if receiver.alternatives().len() != 1 {
                return None;
            }
            let class = types::class_of(&receiver)?;
            let MethodLookup::Found(owner, method, binding) = methods::lookup(index, &class, name)
            else {
                return None;
            };
            if (*method_static && (!method.is_static() || methods::abstract_method(&method)))
                || (verify_disk
                    && matches!(&method, methods::MethodDeclaration::Project(file, _) if !file.is_current()))
                || !can_access_method(
                    index,
                    binding.visibility.unwrap_or_else(|| method.visibility()),
                    binding.composed_in.as_deref().unwrap_or(&owner),
                    scope.map(AsRef::as_ref),
                )
            {
                return None;
            }
            Some(Cow::Owned(CallbackResult::MethodCallable {
                receiver,
                name: name.clone(),
                method_static: *method_static,
                first_class: true,
                method_scope: scope.cloned(),
                late_static: false,
            }))
        }
        CallbackResult::ClosureCallable { .. }
        | CallbackResult::FunctionCallable {
            first_class: true, ..
        }
        | CallbackResult::MethodCallable {
            first_class: true, ..
        } => Some(Cow::Borrowed(expression)),
        _ => None,
    }
}

pub(crate) fn function_signature<'a>(
    index: &'a WorkspaceIndex,
    records: &IndexedRecords,
    name: &php_ast::Name,
    ctx: u32,
) -> Option<Signature<'a>> {
    let context = records.contexts.get(ctx as usize)?;
    signature_for_function_candidates(index, &context.function_candidates(name))
}

fn signature_for_function_candidates<'a>(
    index: &'a WorkspaceIndex,
    candidates: &[String],
) -> Option<Signature<'a>> {
    for fqn in candidates {
        let locations = index.function_decls(fqn);
        if !locations.is_empty() {
            return match locations.as_slice() {
                [location] => project_signature(index, location),
                _ => None,
            };
        }
    }
    let builtin = candidates
        .iter()
        .find_map(|fqn| index.builtins.function(fqn))?;
    Some(Signature {
        builtin: true,
        declaration: None,
        body: None,
        file: None,
        doc: None,
        params: builtin.params.iter().map(builtin_param).collect(),
        return_type: builtin.return_type.map(str::to_owned),
        ctx: NsContext::new(String::new()),
        class: None,
        parent: None,
    })
}

pub(crate) fn builtin_member_signature<'a>(
    index: &'a WorkspaceIndex,
    class: &str,
    member: &builtins::BuiltinMember,
) -> Signature<'a> {
    let builtin = index.builtins.class(class);
    Signature {
        builtin: true,
        declaration: None,
        body: None,
        file: None,
        doc: None,
        params: member.params.iter().map(builtin_param).collect(),
        return_type: member.return_type.map(str::to_owned),
        ctx: NsContext::new(String::new()),
        class: Some(builtin.map_or_else(|| class.to_owned(), |class| class.fqn.to_owned())),
        parent: index.parents(&class.to_lowercase()).into_iter().next(),
    }
}

fn builtin_param(param: &builtins::BuiltinParam) -> ParamSig {
    ParamSig {
        name: param.name.to_owned(),
        ty: (!param.ty.is_empty()).then(|| param.ty.to_owned()),
        documented_type: None,
        by_ref: param.by_ref,
        variadic: param.variadic,
        has_default: param.default.is_some(),
    }
}

fn project_param(param: &crate::analysis::ParamInfo) -> ParamSig {
    ParamSig {
        name: param.name.clone(),
        ty: param.type_text.clone(),
        documented_type: None,
        by_ref: param.by_ref,
        variadic: param.variadic,
        has_default: param.default.is_some(),
    }
}

pub(crate) fn project_signature<'a>(
    index: &'a WorkspaceIndex,
    location: &DeclLocation,
) -> Option<Signature<'a>> {
    signature_for_declaration(index, index.file(&location.path)?, location.index)
}

fn signature_for_declaration<'a>(
    index: &WorkspaceIndex,
    file: &'a FileIndex,
    ordinal: usize,
) -> Option<Signature<'a>> {
    let decl = file.decls.get(ordinal)?;
    let ctx = file.contexts.get(decl.ctx as usize)?;
    let mut signature = declaration_signature(index, decl, ctx);
    signature.body = Some((file, decl.span.start));
    signature.file = Some(file);
    Some(signature)
}

pub(crate) fn declaration_signature<'a>(
    index: &WorkspaceIndex,
    decl: &'a crate::analysis::Decl,
    ctx: &NsContext,
) -> Signature<'a> {
    let class = decl.container.as_deref().map(|container| {
        index
            .class_decls(container)
            .into_iter()
            .next()
            .and_then(|location| index.decl(&location))
            .map(|decl| decl.fqn.clone())
            .unwrap_or_else(|| container.to_owned())
    });
    let parent = class
        .as_deref()
        .and_then(|class| index.parents(&class.to_lowercase()).into_iter().next());
    Signature {
        builtin: false,
        declaration: Some(decl),
        body: None,
        file: None,
        doc: decl.doc.as_deref().map(str::to_owned),
        params: decl.params.iter().map(project_param).collect(),
        return_type: decl.return_type.as_deref().map(str::to_owned),
        ctx: ctx.clone(),
        class,
        parent,
    }
}

pub(crate) struct ArgumentBindings<'a> {
    params: &'a [ParamSig],
    supplied: smallvec::SmallVec<[bool; 8]>,
    names: HashSet<&'a str>,
    positional: usize,
    variadic: bool,
    has_signature: bool,
    is_builtin: bool,
    pub(crate) unknown_unpack: bool,
    unknown_named: bool,
}

impl<'a> ArgumentBindings<'a> {
    pub(crate) fn new(signature: Option<&'a Signature<'_>>) -> Self {
        let params = signature.map_or(&[][..], |signature| &signature.params);
        Self {
            params,
            supplied: smallvec::SmallVec::from_elem(false, params.len()),
            names: HashSet::new(),
            positional: 0,
            variadic: params.last().is_some_and(|param| param.variadic),
            has_signature: signature.is_some(),
            is_builtin: signature.is_some_and(|signature| signature.builtin),
            unknown_unpack: false,
            unknown_named: false,
        }
    }

    pub(crate) fn bind(&mut self, name: Option<&'a str>) -> Result<Option<usize>, String> {
        let mut bound = None;
        if let Some(name) = name {
            if !self.names.insert(name) {
                return Err(format!(
                    "Named parameter ${name} overwrites previous argument"
                ));
            }
            if let Some(index) = self.params.iter().position(|param| param.name == name) {
                if self.supplied[index] && !self.params[index].variadic {
                    return Err(format!(
                        "Named parameter ${name} overwrites previous argument"
                    ));
                }
                self.supplied[index] = true;
                bound = Some(index);
            } else if self.params.iter().any(|param| param.name.is_empty()) {
                // A PHPDoc signature can specify a parameter type without
                // giving its runtime name.
                self.unknown_named = true;
            } else if self.has_signature && !self.variadic {
                return Err(format!("Unknown named parameter ${name}"));
            }
        } else {
            if !self.names.is_empty() {
                return Err("Cannot use positional argument after named argument".into());
            }
            if !self.unknown_unpack {
                if let Some(slot) = self.supplied.get_mut(self.positional) {
                    *slot = true;
                    bound = Some(self.positional);
                } else if self.is_builtin && !self.variadic {
                    return Err(format!(
                        "Too many arguments, expected at most {}",
                        self.params.len()
                    ));
                }
                self.positional += 1;
            }
        }
        Ok(bound)
    }

    pub(crate) fn first_omitted(&self) -> Option<(usize, &str)> {
        if self.unknown_named {
            return None;
        }
        // A default before the last required parameter is effectively required.
        let required = self
            .params
            .iter()
            .rposition(|param| !param.has_default && !param.variadic)?
            + 1;
        self.supplied[..required]
            .iter()
            .position(|present| !present)
            .map(|position| (position, self.params[position].name.as_str()))
    }
}

pub(crate) fn compatible_object(index: &WorkspaceIndex, bound: &str, target: &str) -> bool {
    let bound = index.canonical_class(bound).to_ascii_lowercase();
    let target = index.canonical_class(target);
    if bound.eq_ignore_ascii_case(target) {
        return true;
    }
    let mut parent = index.class_parent(&bound);
    let mut seen = HashSet::new();
    while let Some(class) = parent {
        if class.eq_ignore_ascii_case(target) {
            return true;
        }
        if !seen.insert(class.clone()) {
            break;
        }
        parent = index.class_parent(&class);
    }
    false
}

struct FactoryScope<'a> {
    source: Option<&'a IndexedRecords>,
    offset: u32,
    arguments: &'a [Option<FactoryValue<'a>>],
    caller: Option<&'a Self>,
}

#[derive(Clone, Copy)]
struct FactoryValue<'a> {
    expression: &'a types::CallbackResult,
    scope: &'a FactoryScope<'a>,
}

impl<'a> FactoryValue<'a> {
    fn argument(self, body: u32, position: usize) -> Option<Self> {
        if body != self.scope.offset {
            return None;
        }
        self.scope.arguments.get(position).copied().flatten()
    }
}

pub(crate) enum FactoryLeaf<'a> {
    Target {
        expression: &'a CallbackResult,
        source: Option<&'a IndexedRecords>,
        /// Conversion to a closure can retain a name written in a string or array.
        literal_name: bool,
    },
    Documented(types::CallableSlot),
}

thread_local! {
    static FACTORY_RESOLUTION_DEPTH: Cell<usize> = const { Cell::new(0) };
}

struct FactoryResolutionFrame;

impl Drop for FactoryResolutionFrame {
    fn drop(&mut self) {
        FACTORY_RESOLUTION_DEPTH.with(|depth| depth.set(depth.get() - 1));
    }
}

/// The continuation value records whether every path was resolved. Contract
/// checking can still use proven failures on individual paths.
pub(crate) fn walk_factory_result<T>(
    index: &WorkspaceIndex,
    source: Option<&IndexedRecords>,
    offset: u32,
    expression: &CallbackResult,
    remaining: &mut usize,
    visit: &mut impl FnMut(FactoryLeaf<'_>, &mut usize) -> ControlFlow<T, bool>,
) -> ControlFlow<T, bool> {
    walk_factory(
        index,
        source,
        offset,
        expression,
        remaining,
        FactoryLookup::default(),
        visit,
    )
}

#[derive(Clone, Copy, Default)]
struct FactoryLookup {
    verify_disk: bool,
    invoke: bool,
}

fn walk_factory<T>(
    index: &WorkspaceIndex,
    source: Option<&IndexedRecords>,
    offset: u32,
    expression: &CallbackResult,
    remaining: &mut usize,
    lookup: FactoryLookup,
    visit: &mut FactoryVisitor<'_, T>,
) -> ControlFlow<T, bool> {
    // Resolving a method receiver can resolve deferred values that enter a
    // different factory walk. Bound re-entry as well as each walk's work.
    let Some(_frame) = FACTORY_RESOLUTION_DEPTH.with(|depth| {
        let current = depth.get();
        (current < 32).then(|| {
            depth.set(current + 1);
            FactoryResolutionFrame
        })
    }) else {
        return ControlFlow::Continue(false);
    };
    FactoryWalker {
        index,
        remaining,
        visit,
        converting_to_closure: false,
        lookup,
    }
    .value(FactoryValue {
        expression,
        scope: &FactoryScope {
            source,
            offset,
            arguments: &[],
            caller: None,
        },
    })
}

pub(super) fn resolve_factory_result(
    index: &WorkspaceIndex,
    expression: &CallbackResult,
    verify_disk: bool,
) -> Option<CallbackResult> {
    let mut targets = Vec::new();
    let result = walk_factory::<()>(
        index,
        None,
        0,
        expression,
        &mut 256,
        FactoryLookup {
            verify_disk,
            invoke: true,
        },
        &mut |leaf, _| {
            let target = match leaf {
                FactoryLeaf::Target { expression, .. } if expression.is_call_target() => {
                    expression.clone()
                }
                FactoryLeaf::Documented(slot) => {
                    let Some(contract) = slot.into_contract() else {
                        return ControlFlow::Continue(false);
                    };
                    CallbackResult::ResolvedCallable(Arc::new(contract))
                }
                _ => return ControlFlow::Continue(false),
            };
            targets.push(Some(Arc::new(target)));
            ControlFlow::Continue(true)
        },
    );
    match result {
        ControlFlow::Continue(true) => {
            CallbackResult::combine_callable_values(targets).map(Arc::unwrap_or_clone)
        }
        _ => None,
    }
}

/// Literal spellings require an explicit source edit for a symbol rename,
/// even if the callable has subsequently been converted to a Closure.
pub(crate) fn literal_name_targets(
    index: &WorkspaceIndex,
    expression: &CallbackResult,
) -> Vec<CallbackResult> {
    let mut literals = Vec::new();
    let _ = walk_factory_result::<()>(index, None, 0, expression, &mut 256, &mut |leaf, _| {
        if let FactoryLeaf::Target {
            expression,
            literal_name: true,
            ..
        } = leaf
        {
            literals.push(expression.clone());
        }
        ControlFlow::Continue(true)
    });
    literals
}

type FactoryVisitor<'a, T> = dyn FnMut(FactoryLeaf<'_>, &mut usize) -> ControlFlow<T, bool> + 'a;

struct FactoryWalker<'a, T> {
    index: &'a WorkspaceIndex,
    remaining: &'a mut usize,
    visit: &'a mut FactoryVisitor<'a, T>,
    converting_to_closure: bool,
    lookup: FactoryLookup,
}

impl<T> FactoryWalker<'_, T> {
    fn value(&mut self, value: FactoryValue<'_>) -> ControlFlow<T, bool> {
        let Some(next) = self.remaining.checked_sub(1) else {
            return ControlFlow::Continue(false);
        };
        *self.remaining = next;
        let Some(resolved) = value
            .expression
            .resolve_constant_target_with_disk_check(self.index, self.lookup.verify_disk)
        else {
            return ControlFlow::Continue(false);
        };
        let value = FactoryValue {
            expression: &resolved,
            ..value
        };
        match value.expression {
            CallbackResult::Branches(branches) => {
                let mut complete = !branches.is_empty();
                for expression in branches.iter() {
                    complete &= self.value(FactoryValue {
                        expression,
                        ..value
                    })?;
                }
                ControlFlow::Continue(complete)
            }
            CallbackResult::FactoryParameter { body, position } => {
                match value.argument(*body, *position) {
                    Some(argument) => self.value(argument),
                    None => ControlFlow::Continue(false),
                }
            }
            CallbackResult::FactoryCall(call) => self.call(
                FactoryValue {
                    expression: &call.target,
                    ..value
                },
                call,
                value.scope,
            ),
            CallbackResult::CallableCapture { target, scope } => self.convert_to_closure(
                FactoryValue {
                    expression: target,
                    ..value
                },
                scope.as_ref(),
            ),
            CallbackResult::InvokableAfterCall(receiver) => {
                let mut targets = Vec::new();
                for part in receiver.alternatives() {
                    let Some(receiver) =
                        types::receiver_after_calls(self.index, part, self.lookup.verify_disk)
                    else {
                        return ControlFlow::Continue(false);
                    };
                    for receiver in receiver.alternatives() {
                        targets.push(invokable_target(receiver).map(Arc::new));
                    }
                }
                let Some(target) = CallbackResult::combine_callable_values(targets) else {
                    return ControlFlow::Continue(false);
                };
                self.value(FactoryValue {
                    expression: &target,
                    ..value
                })
            }
            CallbackResult::ClosureInvokePair(closure)
                if self.converting_to_closure || self.lookup.invoke =>
            {
                self.invoke_closure_pair(FactoryValue {
                    expression: closure,
                    ..value
                })
            }
            CallbackResult::ClosureInvokePair(_) => (self.visit)(
                FactoryLeaf::Target {
                    expression: &CallbackResult::MethodCallable {
                        receiver: TypeRef::Class("Closure".into()),
                        name: "__invoke".into(),
                        method_static: false,
                        first_class: false,
                        method_scope: None,
                        late_static: false,
                    },
                    source: value.scope.source,
                    literal_name: false,
                },
                self.remaining,
            ),
            expression => {
                if self.lookup.verify_disk
                    && let CallbackResult::ClosureCallable { signature, .. } = expression
                    && let Some(path) = &signature.source
                    && !self.index.file(path).is_some_and(FileIndex::is_current)
                {
                    return ControlFlow::Continue(false);
                }
                (self.visit)(
                    FactoryLeaf::Target {
                        expression,
                        source: value.scope.source,
                        literal_name: expression.has_literal_callable_name(),
                    },
                    self.remaining,
                )
            }
        }
    }

    fn invoke_closure_pair(&mut self, closure: FactoryValue<'_>) -> ControlFlow<T, bool> {
        // The receiver must itself be a Closure. A factory that returns a
        // callable array cannot be used as the receiver of another pair.
        let visit = &mut *self.visit;
        FactoryWalker {
            index: self.index,
            remaining: &mut *self.remaining,
            lookup: FactoryLookup {
                invoke: false,
                ..self.lookup
            },
            converting_to_closure: false,
            visit: &mut |leaf, remaining| match &leaf {
                FactoryLeaf::Target { expression, .. }
                    if expression.is_first_class_callable()
                        || matches!(expression, CallbackResult::ClosureCallable { .. }) =>
                {
                    visit(leaf, remaining)
                }
                _ => ControlFlow::Continue(false),
            },
        }
        .value(closure)
    }

    fn call(
        &mut self,
        target: FactoryValue<'_>,
        call: &FactoryInvocation,
        caller: &FactoryScope<'_>,
    ) -> ControlFlow<T, bool> {
        let Some(next) = self.remaining.checked_sub(1) else {
            return ControlFlow::Continue(false);
        };
        *self.remaining = next;
        let Some(resolved) = target
            .expression
            .resolve_constant_target_with_disk_check(self.index, self.lookup.verify_disk)
        else {
            return ControlFlow::Continue(false);
        };
        let target = FactoryValue {
            expression: &resolved,
            ..target
        };
        match target.expression {
            CallbackResult::FactoryParameter { body, position } => {
                match target.argument(*body, *position) {
                    Some(argument) => self.call(argument, call, caller),
                    None => ControlFlow::Continue(false),
                }
            }
            CallbackResult::Branches(branches) => {
                let mut complete = !branches.is_empty();
                for expression in branches.iter() {
                    complete &= self.call(
                        FactoryValue {
                            expression,
                            ..target
                        },
                        call,
                        caller,
                    )?;
                }
                ControlFlow::Continue(complete)
            }
            _ => self
                .invoke(target, call, caller)
                .unwrap_or(ControlFlow::Continue(false)),
        }
    }

    fn invoke(
        &mut self,
        target: FactoryValue<'_>,
        call: &FactoryInvocation,
        caller: &FactoryScope<'_>,
    ) -> Option<ControlFlow<T, bool>> {
        let index = self.index;
        let signature = match target.expression {
            CallbackResult::MethodCallable { .. } => {
                method_callable_signature(index, target.expression, Some(call.exact_receiver))
            }
            _ => resolve_callable_signature(
                index,
                target.scope.source,
                target.expression,
                self.lookup.verify_disk,
            ),
        }?;
        if self.lookup.verify_disk && signature.file.is_some_and(|file| !file.is_current()) {
            return None;
        }
        let mut bindings = ArgumentBindings::new(Some(&signature));
        let mut arguments = vec![None; signature.params.len()];
        let supplied = call.resolved_arguments(index, self.lookup.verify_disk)?;
        for arg in supplied.iter() {
            let types::FactoryArgument::Value { name, callable } = arg else {
                return None;
            };
            if let Some(position) = bindings.bind(name.as_deref()).ok()?
                && !signature.params[position].variadic
            {
                arguments[position] = callable.as_deref().map(|expression| FactoryValue {
                    expression,
                    scope: caller,
                });
            }
        }
        if bindings.first_omitted().is_some() {
            return None;
        }
        if signature.builtin
            && signature
                .class
                .as_deref()
                .is_some_and(|class| class.eq_ignore_ascii_case("Closure"))
            && let CallbackResult::MethodCallable {
                name,
                method_static: true,
                ..
            } = target.expression
            && name.eq_ignore_ascii_case("fromCallable")
        {
            return Some(self.convert_to_closure(
                arguments.first().copied().flatten()?,
                call.invocation_scope.as_ref(),
            ));
        }
        let native = signature.return_type.as_deref().map(|native| {
            types::parse_type_text(
                native,
                &signature.ctx,
                signature.class.as_deref(),
                signature.parent.as_deref(),
            )
        });
        if native
            .as_ref()
            .is_some_and(|ty| !types::CallableSlot::can_refine(ty))
        {
            let target = invokable_target(native.as_ref()?)?;
            return Some((self.visit)(
                FactoryLeaf::Target {
                    expression: &target,
                    source: caller.source,
                    literal_name: false,
                },
                self.remaining,
            ));
        }
        if let CallbackResult::DocumentedCallable(alias) = target.expression {
            let contract = alias.callable_contract(index)?;
            return Some((self.visit)(
                FactoryLeaf::Documented(contract.output),
                self.remaining,
            ));
        }
        if let Some(doc) = signature
            .doc
            .as_deref()
            .map(crate::analysis::docblock::parse)
            && let Some(text) = doc
                .phpstan_return
                .as_deref()
                .or(doc.psalm_return.as_deref())
                .or(doc.return_type.as_deref())
            && !matches!(text, "callable" | "Closure" | "\\Closure" | "mixed")
        {
            let owner = signature.class.as_deref();
            let aliases = owner.and_then(|owner| types::ClassTypeAliases::new(index, owner));
            let receiver = match target.expression {
                CallbackResult::MethodCallable { receiver, .. } => {
                    Some(types::resolve_value(index, receiver))
                }
                _ => owner.map(|class| TypeRef::Class(class.into())),
            };
            let mut bindings = match (&receiver, owner) {
                (Some(receiver), Some(owner)) => types::template_bindings(index, receiver, owner),
                _ => Vec::new(),
            };
            bindings.retain(|(name, _)| !doc.templates.contains(name));
            bindings.extend(
                doc.templates
                    .iter()
                    .map(|name| (name.clone(), TypeRef::Unknown)),
            );
            if let Some(given) = types::documented_callable_slot(
                index,
                text,
                aliases,
                &signature.ctx,
                receiver.as_ref(),
                &bindings,
                owner,
            ) {
                let given = given.with_native_closure(native.as_ref());
                return Some((self.visit)(FactoryLeaf::Documented(given), self.remaining));
            }
        }
        let (source, offset) = signature.body?;
        if std::iter::successors(Some(caller), |scope| scope.caller).any(|scope| {
            scope
                .source
                .is_some_and(|active| std::ptr::eq(source, active))
                && offset == scope.offset
        }) {
            return None;
        }
        Some(self.value(FactoryValue {
            expression: source.returned_callable(offset)?,
            scope: &FactoryScope {
                source: Some(source),
                offset,
                arguments: &arguments,
                caller: Some(caller),
            },
        }))
    }

    fn convert_to_closure(
        &mut self,
        argument: FactoryValue<'_>,
        scope: Option<&Arc<str>>,
    ) -> ControlFlow<T, bool> {
        let index = self.index;
        let visit = &mut *self.visit;
        let verify_disk = self.lookup.verify_disk;
        FactoryWalker {
            index,
            remaining: &mut *self.remaining,
            converting_to_closure: true,
            lookup: self.lookup,
            visit: &mut |leaf, remaining| match leaf {
                FactoryLeaf::Target {
                    expression: CallbackResult::DocumentedCallable(alias),
                    ..
                } => match alias.callable_contract(index) {
                    Some(contract) => visit(
                        FactoryLeaf::Documented(types::CallableSlot::closure_contract(contract)),
                        remaining,
                    ),
                    None => ControlFlow::Continue(false),
                },
                FactoryLeaf::Target {
                    expression,
                    source,
                    literal_name,
                } => match capture_callable(index, expression, scope, verify_disk) {
                    Some(target) => visit(
                        FactoryLeaf::Target {
                            expression: &target,
                            source,
                            literal_name,
                        },
                        remaining,
                    ),
                    None => ControlFlow::Continue(false),
                },
                FactoryLeaf::Documented(slot) => visit(
                    FactoryLeaf::Documented(
                        slot.with_native_closure(Some(&TypeRef::Class("Closure".into()))),
                    ),
                    remaining,
                ),
            },
        }
        .value(argument)
    }
}
