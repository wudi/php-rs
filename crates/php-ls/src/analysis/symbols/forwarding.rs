use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::ControlFlow,
    sync::Arc,
};

use php_ast::{Arg, BinOp, CatchClause, Expr, ExprKind, Span, Stmt, StmtKind, UnaryOp};
use smallvec::SmallVec;

use crate::analysis::index::{
    ArrayWrapperCall, ArrayWrapperTarget, FactoryInvocation, Forwarding, ForwardingBuiltin,
    NamedCall, NamedCallTarget, NamedLabel, SharedArraySafety, named_callable_targets,
};
use crate::analysis::{CallTarget, NamedUnpack, constant_values, types};

use super::{
    Walker, accesses_local_symbols, bytes_str, constant_literal, flow, literal_unpack_fields,
    unpack_argument_name, unwrapped_expression,
};

const MAX_FORWARDING_HOPS: usize = 16;
const MAX_INDEXED_PATHS: usize = 16;
const MAX_SHARED_FLOW_DEPTH: usize = 32;
const MAX_SHARED_CALL_EDGES: usize = 4096;
const MAX_SHARED_FLOW_STEPS: usize = 8192;

#[derive(Clone)]
enum Supplied<'a> {
    Argument {
        value: &'a Expr,
        name: Option<String>,
        label: Option<(Span, Option<Box<str>>)>,
    },
    Unpack(Option<&'a Expr>),
}

type Arguments<'a> = SmallVec<[Supplied<'a>; 4]>;

struct Projection {
    calls: Vec<NamedCall>,
    factory: Option<(u32, FactoryInvocation)>,
    literal_budget: usize,
    remaining_paths: usize,
}

#[derive(Default)]
pub(super) struct ForwardedCalls {
    pub(super) calls: Box<[NamedCall]>,
    pub(super) factory: Option<(u32, FactoryInvocation)>,
}

struct SharedArray {
    labels: Box<[NamedLabel]>,
    inert: bool,
    calls: Vec<(u32, bool)>,
    targets: Vec<NamedCallTarget>,
    forwarders: Vec<Forwarding>,
}

struct SharedFlow<'ast> {
    arrays: Vec<SharedArray>,
    origins: HashMap<u32, usize>,
    consumers: HashSet<(usize, u32)>,
    // None means this local can be assigned more than one written array.
    local_origins: HashMap<&'ast str, Option<usize>>,
    guarded_calls: HashSet<u32>,
    safety: Vec<SharedConsumer<'ast>>,
    loops: Vec<SharedLoopExits<'ast>>,
    regions: Vec<SharedRegion<'ast>>,
    finally_depths: Vec<usize>,
    written_locals: HashSet<&'ast str>,
    remaining_edges: usize,
    remaining_steps: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SharedExit {
    Return,
    Throw,
    Break(usize),
    Continue(usize),
}

struct SharedRegion<'ast> {
    loop_depth: usize,
    exits: BTreeMap<SharedExit, SharedBindings<'ast>>,
}

impl<'ast> SharedFlow<'ast> {
    fn begin_region(&mut self) {
        self.regions.push(SharedRegion {
            loop_depth: self.loops.len(),
            exits: BTreeMap::new(),
        });
    }

    fn end_region(&mut self) -> BTreeMap<SharedExit, SharedBindings<'ast>> {
        self.regions.pop().expect("current exception region").exits
    }

    fn exit(&mut self, exit: SharedExit, bindings: SharedBindings<'ast>) {
        let target = match exit {
            SharedExit::Break(target) | SharedExit::Continue(target) => Some(target),
            SharedExit::Return | SharedExit::Throw => None,
        };
        if let Some(region) = self.regions.last_mut()
            && target.is_none_or(|target| target < region.loop_depth)
        {
            join_shared_exit(&mut region.exits, exit, bindings);
        } else if let Some(target) = target {
            let loop_ = &mut self.loops[target];
            let leaving = if matches!(exit, SharedExit::Break(_)) {
                &mut loop_.breaks
            } else {
                &mut loop_.continues
            };
            join_shared_bindings(leaving, bindings);
        }
    }

    fn may_throw(&mut self, bindings: &SharedBindings<'ast>) {
        if !self.regions.is_empty() {
            self.exit(SharedExit::Throw, bindings.clone());
        }
    }

    fn write_may_throw(&self, name: &str, bindings: &SharedBindings<'ast>) -> bool {
        if self.regions.is_empty() {
            return false;
        }
        match bindings.get(name) {
            Some(SharedValue::Array(origins)) => {
                origins.iter().any(|&origin| !self.arrays[origin].inert)
                    || self.safety.iter().any(|call| call.local == name)
            }
            Some(SharedValue::Independent) => true,
            None => self.written_locals.contains(name),
        }
    }
}

fn join_shared_exit<'ast>(
    exits: &mut BTreeMap<SharedExit, SharedBindings<'ast>>,
    exit: SharedExit,
    bindings: SharedBindings<'ast>,
) {
    match exits.entry(exit) {
        std::collections::btree_map::Entry::Occupied(mut previous) => {
            merge_shared_bindings(previous.get_mut(), &bindings);
        }
        std::collections::btree_map::Entry::Vacant(entry) => {
            entry.insert(bindings);
        }
    }
}

struct SharedConsumer<'ast> {
    local: &'ast str,
    wrapper: Option<ArrayWrapperCall>,
    native: Vec<Forwarding>,
}

#[derive(Default)]
struct SharedLoopExits<'ast> {
    breaks: Option<SharedBindings<'ast>>,
    continues: Option<SharedBindings<'ast>>,
}

enum SharedLoopTest<'ast> {
    Before(&'ast [Expr]),
    After(&'ast Expr),
    Foreach(SmallVec<[&'ast str; 2]>),
}

struct SharedLoop<'ast> {
    test: SharedLoopTest<'ast>,
    body: &'ast [Stmt],
    step: &'ast [Expr],
}

#[derive(Default)]
pub(super) struct SharedForwarding {
    pub(super) forwarded: Vec<NamedCall>,
    pub(super) project_wrapper: bool,
}

type ArrayOrigins = SmallVec<[usize; 1]>;

#[derive(Clone, PartialEq, Eq)]
enum SharedValue {
    Array(ArrayOrigins),
    Independent,
}

type SharedBindings<'ast> = HashMap<&'ast str, SharedValue>;

fn join_shared_bindings<'ast>(
    joined: &mut Option<SharedBindings<'ast>>,
    next: SharedBindings<'ast>,
) {
    if let Some(joined) = joined {
        merge_shared_bindings(joined, &next);
    } else {
        *joined = Some(next);
    }
}

fn merge_shared_bindings(joined: &mut SharedBindings<'_>, next: &SharedBindings<'_>) {
    joined.retain(|name, value| {
        let Some(other) = next.get(name) else {
            return false;
        };
        match (value, other) {
            (SharedValue::Array(origins), SharedValue::Array(other)) => {
                if origins != other {
                    origins.extend_from_slice(other);
                    origins.sort_unstable();
                    origins.dedup();
                }
                true
            }
            (SharedValue::Independent, SharedValue::Independent) => true,
            _ => false,
        }
    });
}

fn shared_control_value(
    expression: &Expr,
    parameters: &[String],
    bindings: &SharedBindings<'_>,
    budget: &mut usize,
) -> bool {
    let Some(remaining) = budget.checked_sub(1) else {
        return false;
    };
    *budget = remaining;
    let expression = unwrapped_expression(expression);
    match &expression.kind {
        // Parameters cannot be assigned a tracked array by this analysis.
        // Reading an array local here could expose its key spelling.
        ExprKind::Var(name) => {
            parameters
                .iter()
                .any(|parameter| parameter.as_bytes() == name)
                || shared_local(expression).is_some_and(|name| {
                    matches!(bindings.get(name), Some(SharedValue::Independent))
                })
        }
        ExprKind::PreInc(value)
        | ExprKind::PreDec(value)
        | ExprKind::PostInc(value)
        | ExprKind::PostDec(value) => shared_local(value)
            .is_some_and(|name| matches!(bindings.get(name), Some(SharedValue::Independent))),
        ExprKind::Unary(UnaryOp::BoolNot | UnaryOp::Plus | UnaryOp::Minus, value) => {
            shared_control_value(value, parameters, bindings, budget)
        }
        ExprKind::And(left, right)
        | ExprKind::Or(left, right)
        | ExprKind::Binary(
            BinOp::Identical
            | BinOp::NotIdentical
            | BinOp::Equal
            | BinOp::NotEqual
            | BinOp::Smaller
            | BinOp::SmallerOrEqual
            | BinOp::Greater
            | BinOp::GreaterOrEqual
            | BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Mod,
            left,
            right,
        ) => {
            shared_control_value(left, parameters, bindings, budget)
                && shared_control_value(right, parameters, bindings, budget)
        }
        ExprKind::Str(_) | ExprKind::Float(_) => true,
        _ => constant_literal(expression).is_some(),
    }
}

fn shared_local(expression: &Expr) -> Option<&str> {
    let ExprKind::Var(name) = &unwrapped_expression(expression).kind else {
        return None;
    };
    std::str::from_utf8(name).ok()
}

fn shared_array_value(
    expression: &Expr,
    parameters: &[String],
    bindings: &SharedBindings<'_>,
    budget: &mut usize,
) -> bool {
    let Some(remaining) = budget.checked_sub(1) else {
        return false;
    };
    *budget = remaining;
    let expression = unwrapped_expression(expression);
    match &expression.kind {
        ExprKind::Str(_) | ExprKind::Float(_) => true,
        ExprKind::Array(_, items) => items.iter().flatten().all(|item| {
            !item.by_ref
                && item
                    .key
                    .as_ref()
                    .is_none_or(|key| shared_array_value(key, parameters, bindings, budget))
                && shared_array_value(&item.value, parameters, bindings, budget)
        }),
        _ => shared_control_value(expression, parameters, bindings, budget),
    }
}

fn inert_shared_literal(expression: &Expr, budget: &mut usize) -> bool {
    let Some(remaining) = budget.checked_sub(1) else {
        return false;
    };
    *budget = remaining;
    let expression = unwrapped_expression(expression);
    match &expression.kind {
        ExprKind::Array(_, items) => items.iter().flatten().all(|item| {
            !item.unpack
                && !item.by_ref
                && item.key.as_ref().is_none_or(|key| {
                    let key = unwrapped_expression(key);
                    matches!(key.kind, ExprKind::Str(_)) || constant_literal(key).is_some()
                })
                && inert_shared_literal(&item.value, budget)
        }),
        ExprKind::Str(_) | ExprKind::Float(_) => true,
        _ => constant_literal(expression).is_some(),
    }
}

fn shared_expression_may_throw(expression: &Expr) -> bool {
    fn cannot_throw(expression: &Expr, budget: &mut usize) -> bool {
        let Some(remaining) = budget.checked_sub(1) else {
            return false;
        };
        *budget = remaining;
        let expression = unwrapped_expression(expression);
        match &expression.kind {
            ExprKind::Var(_) => true,
            ExprKind::Binary(BinOp::Identical | BinOp::NotIdentical, left, right) => {
                cannot_throw(left, budget) && cannot_throw(right, budget)
            }
            _ => inert_shared_literal(expression, budget),
        }
    }
    !cannot_throw(expression, &mut 128)
}

fn bound_slot(arguments: &[Supplied<'_>], slot: usize, parameter: &str) -> Option<usize> {
    let mut positional = Some(0);
    let mut selected = None;
    for (position, argument) in arguments.iter().enumerate() {
        let binds = match argument {
            Supplied::Unpack(_) => {
                positional = None;
                false
            }
            Supplied::Argument {
                name: Some(name), ..
            } => name == parameter,
            Supplied::Argument { name: None, .. } => {
                let binds = positional == Some(slot);
                positional = positional.map(|position| position + 1);
                binds
            }
        };
        if binds && selected.replace(position).is_some() {
            return None;
        }
    }
    selected
}

fn argument_value<'a>(arguments: &[Supplied<'a>], position: Option<usize>) -> Option<&'a Expr> {
    match arguments.get(position?)? {
        Supplied::Argument { value, .. } => Some(value),
        Supplied::Unpack(_) => None,
    }
}

fn forwarding_function(target: &types::CallbackResult) -> Option<Forwarding> {
    let types::CallbackResult::FunctionCallable { candidates, .. } = target else {
        return None;
    };
    Some(Forwarding::named(
        candidates
            .iter()
            .find_map(|name| ForwardingBuiltin::from_name(name))?,
        candidates.clone().into_boxed_slice(),
    ))
}

fn uncertain_forwarding(hops: &[Forwarding]) -> NamedCall {
    NamedCall {
        targets: Box::new([NamedCallTarget::Unknown]),
        labels: Box::default(),
        unpacks: Box::new([NamedUnpack::Unknown]),
        forwarded_by: hops.into(),
    }
}

fn needs_index(target: &types::CallbackResult) -> bool {
    if target.needs_call_resolution() {
        return true;
    }
    let mut can_forward = false;
    target.visit_call_targets(&mut |branch| {
        can_forward |= match branch {
            types::CallbackResult::FunctionCallable { candidates, .. } => candidates
                .iter()
                .any(|name| ForwardingBuiltin::from_name(name).is_some()),
            types::CallbackResult::MethodCallable {
                name,
                receiver,
                method_static: false,
                ..
            } => {
                name.eq_ignore_ascii_case("__invoke")
                    && receiver.alternatives().iter().any(|part| {
                        types::class_of(part)
                            .is_some_and(|class| class.eq_ignore_ascii_case("Closure"))
                    })
            }
            _ => false,
        };
    });
    can_forward
}

pub(super) fn may_capture_forwarder(target: &types::CallbackResult) -> bool {
    let mut result = false;
    target.visit_call_targets(&mut |branch| {
        if let types::CallbackResult::FunctionCallable {
            first_class: true,
            candidates,
        } = branch
        {
            result |= candidates
                .iter()
                .any(|candidate| ForwardingBuiltin::from_name(candidate).is_some());
        }
    });
    result
}

impl Walker<'_> {
    pub(super) fn array_wrapper_body(
        &self,
        index: usize,
        body: &[Stmt],
    ) -> Option<(Span, Box<str>, ArrayWrapperTarget)> {
        let decl = &self.decls[index];
        let [parameter] = decl.params.as_ref() else {
            return None;
        };
        if self.catalog.version().minor() < (8, 0)
            || decl.kind != crate::analysis::DeclKind::Function
            || parameter.type_text.as_deref() != Some("array")
            || parameter.default.is_some()
            || parameter.variadic
            || parameter.by_ref
        {
            return None;
        }
        let mut body = body
            .iter()
            .filter(|stmt| !matches!(stmt.kind, StmtKind::Nop));
        let terminal = body.next_back()?;
        let mut aliases = SmallVec::<[&str; 2]>::new();
        aliases.push(parameter.name.as_str());
        for stmt in body {
            let StmtKind::Expr(expression) = &stmt.kind else {
                return None;
            };
            let ExprKind::Assign(left, right) = &unwrapped_expression(expression).kind else {
                return None;
            };
            let (ExprKind::Var(name), ExprKind::Var(source)) = (
                &unwrapped_expression(left).kind,
                &unwrapped_expression(right).kind,
            ) else {
                return None;
            };
            let (name, source) = (
                std::str::from_utf8(name).ok()?,
                std::str::from_utf8(source).ok()?,
            );
            if !aliases.contains(&source)
                || aliases.contains(&name)
                || crate::analysis::resolve::is_superglobal(name)
            {
                return None;
            }
            aliases.push(name);
        }
        let expression = match &terminal.kind {
            StmtKind::Return(Some(expression)) | StmtKind::Expr(expression) => {
                unwrapped_expression(expression)
            }
            _ => return None,
        };
        let ExprKind::Call(callee, Some(args)) = &expression.kind else {
            return None;
        };
        let ExprKind::Name(name) = &callee.kind else {
            return None;
        };
        let parameter = || parameter.name.as_str().into();
        if let [arg] = args.as_slice()
            && !arg.unpack
            && let ExprKind::Var(source) = &unwrapped_expression(&arg.value).kind
            && aliases.contains(&std::str::from_utf8(source).ok()?)
        {
            return Some((
                name.span,
                parameter(),
                ArrayWrapperTarget::Function {
                    argument_name: arg
                        .name
                        .as_deref()
                        .map(bytes_str)
                        .map(String::into_boxed_str),
                },
            ));
        }
        // Do not replace a projection that records named arguments of
        // another forwarding hop or an explicit helper parameter.
        if args.iter().any(|argument| argument.name.is_some()) {
            return None;
        }
        let (source, target, mut hops) = self.shared_forwarding_use(expression)?;
        if !aliases.contains(&source) || hops.len() != 1 {
            return None;
        }
        let types::CallbackResult::FunctionCallable { candidates, .. } = target.as_ref() else {
            return None;
        };
        let [target] = candidates.as_slice() else {
            return None;
        };
        Some((
            name.span,
            parameter(),
            ArrayWrapperTarget::Native {
                function: target.as_str().into(),
                forwarding: hops.pop()?,
            },
        ))
    }

    pub(super) fn shared_forwarding_calls(
        &self,
        body: &[Stmt],
    ) -> Option<HashMap<u32, SharedForwarding>> {
        if self.catalog.version().minor() < (8, 0)
            || (body.len() < 2
                && body.first().is_none_or(|stmt| {
                    !matches!(
                        stmt.kind,
                        StmtKind::If { .. }
                            | StmtKind::Block(_)
                            | StmtKind::While(..)
                            | StmtKind::DoWhile(..)
                            | StmtKind::For { .. }
                            | StmtKind::Foreach { .. }
                            | StmtKind::Try { .. }
                    )
                }))
        {
            return None;
        }
        let mut flow = SharedFlow {
            arrays: Vec::new(),
            origins: HashMap::new(),
            consumers: HashSet::new(),
            local_origins: HashMap::new(),
            guarded_calls: HashSet::new(),
            safety: Vec::new(),
            loops: Vec::new(),
            regions: Vec::new(),
            finally_depths: Vec::new(),
            written_locals: HashSet::new(),
            remaining_edges: MAX_SHARED_CALL_EDGES,
            remaining_steps: MAX_SHARED_FLOW_STEPS,
        };
        let _ = self.walk_shared_body(body, HashMap::new(), &mut flow, 0)?;
        // An ordinary call can retain a local by reference. If the slot
        // later receives another literal, the earlier call must also be
        // proven safe before editing the new array's keys.
        let mut safety = SharedArraySafety::default();
        for consumer in flow.safety {
            if flow.local_origins.get(consumer.local) != Some(&None) {
                continue;
            }
            safety.wrappers.extend(consumer.wrapper);
            safety.native.extend(consumer.native);
        }
        let safety =
            (!safety.wrappers.is_empty() || !safety.native.is_empty()).then(|| Arc::new(safety));
        let mut calls = HashMap::<u32, SharedForwarding>::new();
        for mut array in flow.arrays {
            let Some(&(first, _)) = array.calls.first() else {
                continue;
            };
            // A joined call can consume keys from several source arrays.
            // Keep each source's consumers and with them its binding checks.
            if let Some(safety) = &safety {
                array
                    .targets
                    .push(NamedCallTarget::SharedArraySafety(Arc::clone(safety)));
            }
            calls.entry(first).or_default().forwarded.push(NamedCall {
                targets: array.targets.into_boxed_slice(),
                labels: array.labels,
                unpacks: Box::default(),
                forwarded_by: array.forwarders.into_boxed_slice(),
            });
            for (start, project_wrapper) in array.calls {
                calls.entry(start).or_default().project_wrapper = project_wrapper;
            }
        }
        (!calls.is_empty()).then_some(calls)
    }

    fn walk_shared_body<'ast>(
        &self,
        body: &'ast [Stmt],
        mut bindings: SharedBindings<'ast>,
        flow: &mut SharedFlow<'ast>,
        depth: usize,
    ) -> Option<ControlFlow<(), SharedBindings<'ast>>> {
        if depth >= MAX_SHARED_FLOW_DEPTH {
            return None;
        }
        let parameters = &self.scopes[self.scope].declared;
        for stmt in body {
            flow.remaining_steps = flow.remaining_steps.checked_sub(1)?;
            let loop_ = match &stmt.kind {
                StmtKind::Nop => continue,
                StmtKind::Block(block) => {
                    let ControlFlow::Continue(after) =
                        self.walk_shared_body(block, bindings, flow, depth + 1)?
                    else {
                        return Some(ControlFlow::Break(()));
                    };
                    bindings = after;
                    continue;
                }
                StmtKind::If {
                    branches,
                    else_body,
                } => {
                    let mut joined = None;
                    for branch in branches {
                        if !shared_control_value(&branch.cond, parameters, &bindings, &mut 128) {
                            return None;
                        }
                        if !flow.regions.is_empty() && shared_expression_may_throw(&branch.cond) {
                            flow.may_throw(&bindings);
                        }
                        if let ControlFlow::Continue(after) =
                            self.walk_shared_body(&branch.body, bindings.clone(), flow, depth + 1)?
                        {
                            join_shared_bindings(&mut joined, after);
                        }
                    }
                    let otherwise = if let Some(otherwise) = else_body {
                        self.walk_shared_body(otherwise, bindings, flow, depth + 1)?
                    } else {
                        ControlFlow::Continue(bindings)
                    };
                    if let ControlFlow::Continue(after) = otherwise {
                        join_shared_bindings(&mut joined, after);
                    }
                    let Some(after) = joined else {
                        return Some(ControlFlow::Break(()));
                    };
                    bindings = after;
                    continue;
                }
                StmtKind::While(condition, body) => SharedLoop {
                    test: SharedLoopTest::Before(std::slice::from_ref(condition)),
                    body,
                    step: &[],
                },
                StmtKind::DoWhile(body, condition) => SharedLoop {
                    test: SharedLoopTest::After(condition),
                    body,
                    step: &[],
                },
                StmtKind::For {
                    init,
                    cond,
                    step,
                    body,
                } => {
                    for expression in init {
                        self.walk_shared_expression(expression, &mut bindings, flow)?;
                    }
                    SharedLoop {
                        test: SharedLoopTest::Before(cond),
                        body,
                        step,
                    }
                }
                StmtKind::Foreach {
                    subject,
                    key,
                    key_by_ref: false,
                    value,
                    by_ref: false,
                    body,
                } => {
                    if !shared_array_value(subject, parameters, &bindings, &mut 128) {
                        return None;
                    }
                    if !flow.regions.is_empty() && shared_expression_may_throw(subject) {
                        flow.may_throw(&bindings);
                    }
                    let mut locals = SmallVec::new();
                    for expression in key.iter().chain(std::iter::once(value)) {
                        locals.push(self.shared_writable_local(expression)?);
                    }
                    SharedLoop {
                        test: SharedLoopTest::Foreach(locals),
                        body,
                        step: &[],
                    }
                }
                StmtKind::Try {
                    body,
                    catches,
                    finally,
                } => {
                    let Some(after) = self.walk_shared_try(
                        body,
                        catches,
                        finally.as_deref(),
                        bindings,
                        flow,
                        depth + 1,
                    )?
                    else {
                        return Some(ControlFlow::Break(()));
                    };
                    bindings = after;
                    continue;
                }
                StmtKind::Break(level) | StmtKind::Continue(level) => {
                    let level = flow::jump_depth(level.as_ref())?.trailing_zeros() as usize + 1;
                    let target = flow.loops.len().checked_sub(level)?;
                    if flow
                        .finally_depths
                        .last()
                        .is_some_and(|depth| target < *depth)
                    {
                        return None;
                    }
                    let exit = if matches!(stmt.kind, StmtKind::Break(_)) {
                        SharedExit::Break(target)
                    } else {
                        SharedExit::Continue(target)
                    };
                    // Unwinding an iterator can invoke a destructor.
                    flow.may_throw(&bindings);
                    flow.exit(exit, bindings);
                    return Some(ControlFlow::Break(()));
                }
                StmtKind::Return(None) => {
                    flow.may_throw(&bindings);
                    flow.exit(SharedExit::Return, bindings);
                    return Some(ControlFlow::Break(()));
                }
                StmtKind::Expr(expression) | StmtKind::Return(Some(expression))
                    if let ExprKind::Throw(value) = &unwrapped_expression(expression).kind =>
                {
                    let independent = shared_control_value(value, parameters, &bindings, &mut 128);
                    let literal_constructor = matches!(
                        &unwrapped_expression(value).kind,
                        ExprKind::New(class, args)
                            if matches!(class.kind, ExprKind::Name(_))
                                && args.as_deref().unwrap_or_default().iter().all(|arg|
                                    !arg.unpack && inert_shared_literal(&arg.value, &mut 128))
                    );
                    if !independent && !literal_constructor {
                        return None;
                    }
                    flow.exit(SharedExit::Throw, bindings);
                    return Some(ControlFlow::Break(()));
                }
                StmtKind::Expr(expression) => {
                    self.walk_shared_expression(expression, &mut bindings, flow)?;
                    continue;
                }
                StmtKind::Return(Some(expression)) => {
                    if matches!(unwrapped_expression(expression).kind, ExprKind::Call(..)) {
                        self.walk_shared_expression(expression, &mut bindings, flow)?;
                    } else if !shared_control_value(expression, parameters, &bindings, &mut 128) {
                        return None;
                    }
                    // PHP may reject a value against the return contract.
                    flow.may_throw(&bindings);
                    flow.exit(SharedExit::Return, bindings);
                    return Some(ControlFlow::Break(()));
                }
                _ => return None,
            };
            let Some(after) = self.walk_shared_loop(loop_, bindings, flow, depth + 1)? else {
                return Some(ControlFlow::Break(()));
            };
            bindings = after;
        }
        Some(ControlFlow::Continue(bindings))
    }

    fn walk_shared_try<'ast>(
        &self,
        body: &'ast [Stmt],
        catches: &'ast [CatchClause],
        finally: Option<&'ast [Stmt]>,
        bindings: SharedBindings<'ast>,
        flow: &mut SharedFlow<'ast>,
        depth: usize,
    ) -> Option<Option<SharedBindings<'ast>>> {
        flow.begin_region();
        let mut normal = match self.walk_shared_body(body, bindings, flow, depth)? {
            ControlFlow::Continue(after) => Some(after),
            ControlFlow::Break(()) => None,
        };
        let mut exits = flow.end_region();
        if !catches.is_empty()
            && let Some(thrown) = exits.remove(&SharedExit::Throw)
        {
            flow.begin_region();
            let mut exhaustive = false;
            for catch in catches {
                let mut entry = thrown.clone();
                if let Some(var) = &catch.var {
                    let name = std::str::from_utf8(var).ok()?;
                    if !self.shared_local_is_writable(name) {
                        return None;
                    }
                    let may_throw = flow.write_may_throw(name, &entry);
                    if may_throw {
                        flow.may_throw(&entry);
                    }
                    flow.written_locals.insert(name);
                    entry.insert(name, SharedValue::Independent);
                    if may_throw {
                        flow.may_throw(&entry);
                    }
                } else {
                    // A catch without a binding immediately releases the
                    // exception object, whose destructor can throw.
                    flow.may_throw(&entry);
                }
                if let ControlFlow::Continue(after) =
                    self.walk_shared_body(&catch.body, entry, flow, depth)?
                {
                    join_shared_bindings(&mut normal, after);
                }
                if catch.types.iter().any(|name| {
                    self.contexts[self.ctx]
                        .class_name(name)
                        .eq_ignore_ascii_case("Throwable")
                }) {
                    exhaustive = true;
                    break;
                }
            }
            if !exhaustive {
                flow.exit(SharedExit::Throw, thrown);
            }
            for (exit, bindings) in flow.end_region() {
                join_shared_exit(&mut exits, exit, bindings);
            }
        }
        if let Some(finally) = finally {
            flow.finally_depths.push(flow.loops.len());
            if let Some(entry) = normal.take()
                && let ControlFlow::Continue(after) =
                    self.walk_shared_body(finally, entry, flow, depth)?
            {
                normal = Some(after);
            }
            // A new exit in finally replaces the pending exit. A normal
            // completion preserves it with the writes made by finally.
            for (exit, entry) in exits {
                if let ControlFlow::Continue(after) =
                    self.walk_shared_body(finally, entry, flow, depth)?
                {
                    flow.exit(exit, after);
                }
            }
            flow.finally_depths.pop();
        } else {
            for (exit, entry) in exits {
                flow.exit(exit, entry);
            }
        }
        Some(normal)
    }

    fn walk_shared_loop<'ast>(
        &self,
        loop_: SharedLoop<'ast>,
        mut header: SharedBindings<'ast>,
        flow: &mut SharedFlow<'ast>,
        depth: usize,
    ) -> Option<Option<SharedBindings<'ast>>> {
        let truth = match loop_.test {
            SharedLoopTest::Before(conditions) => {
                conditions.last().map_or(Some(true), |condition| {
                    flow::literal_truthiness(unwrapped_expression(condition))
                })
            }
            SharedLoopTest::After(condition) => {
                flow::literal_truthiness(unwrapped_expression(condition))
            }
            SharedLoopTest::Foreach(_) => None,
        };
        let parameters = &self.scopes[self.scope].declared;
        let mut leaving = None;
        flow.loops.push(SharedLoopExits::default());
        loop {
            if let SharedLoopTest::Before(conditions) = loop_.test {
                for condition in conditions {
                    if !shared_control_value(condition, parameters, &header, &mut 128) {
                        return None;
                    }
                    if !flow.regions.is_empty() && shared_expression_may_throw(condition) {
                        flow.may_throw(&header);
                    }
                }
                if truth == Some(false) {
                    break;
                }
            }
            let mut entry = header.clone();
            if let SharedLoopTest::Foreach(locals) = &loop_.test {
                flow.may_throw(&entry);
                for &name in locals {
                    flow.written_locals.insert(name);
                    entry.insert(name, SharedValue::Independent);
                }
                flow.may_throw(&entry);
            }
            let mut back = match self.walk_shared_body(loop_.body, entry, flow, depth)? {
                ControlFlow::Continue(after) => Some(after),
                ControlFlow::Break(()) => None,
            };
            if let Some(continued) = flow
                .loops
                .last_mut()
                .expect("current loop")
                .continues
                .take()
            {
                join_shared_bindings(&mut back, continued);
            }
            let Some(mut back) = back else { break };
            for expression in loop_.step {
                self.walk_shared_expression(expression, &mut back, flow)?;
            }
            if let SharedLoopTest::After(condition) = loop_.test {
                if !shared_control_value(condition, parameters, &back, &mut 128) {
                    return None;
                }
                if !flow.regions.is_empty() && shared_expression_may_throw(condition) {
                    flow.may_throw(&back);
                }
                if truth != Some(true) {
                    join_shared_bindings(&mut leaving, back.clone());
                }
            }
            if truth == Some(false) {
                break;
            }
            // Join the initial and repeated visits to the header. Array
            // origins only grow and bindings can only drop out at a join.
            let mut joined = Some(header.clone());
            join_shared_bindings(&mut joined, back);
            let next = joined.expect("loop header");
            if next == header {
                break;
            }
            header = next;
        }
        if !matches!(loop_.test, SharedLoopTest::After(_)) && truth != Some(true) {
            join_shared_bindings(&mut leaving, header);
        }
        if let Some(broken) = flow.loops.pop().expect("current loop").breaks {
            join_shared_bindings(&mut leaving, broken);
        }
        Some(leaving)
    }

    fn shared_writable_local<'ast>(&self, expression: &'ast Expr) -> Option<&'ast str> {
        let name = shared_local(expression)?;
        self.shared_local_is_writable(name).then_some(name)
    }

    fn shared_local_is_writable(&self, name: &str) -> bool {
        !self.scopes[self.scope]
            .declared
            .iter()
            .any(|local| local == name)
            && !crate::analysis::resolve::is_superglobal(name)
    }

    fn walk_shared_expression<'ast>(
        &self,
        expression: &'ast Expr,
        bindings: &mut SharedBindings<'ast>,
        flow: &mut SharedFlow<'ast>,
    ) -> Option<()> {
        flow.remaining_steps = flow.remaining_steps.checked_sub(1)?;
        let parameters = &self.scopes[self.scope].declared;
        let expression = unwrapped_expression(expression);
        // Array locals may be copied or passed as a complete argument
        // array. Control expressions only access independent values.
        match &expression.kind {
            ExprKind::Assign(left, right) => {
                let name = self.shared_writable_local(left)?;
                let right = unwrapped_expression(right);
                let cleanup_may_throw = flow.write_may_throw(name, bindings);
                if !flow.regions.is_empty()
                    && (cleanup_may_throw || shared_expression_may_throw(right))
                {
                    flow.may_throw(bindings);
                }
                let value =
                    if let Some(value) = shared_local(right).and_then(|name| bindings.get(name)) {
                        value.clone()
                    } else if matches!(right.kind, ExprKind::Array(..)) {
                        if !shared_array_value(right, parameters, bindings, &mut 128) {
                            return None;
                        }
                        let origin = if let Some(&origin) = flow.origins.get(&right.span.start) {
                            origin
                        } else {
                            let NamedUnpack::Literal(mut labels) = self.named_unpack(right)? else {
                                return None;
                            };
                            for label in &mut labels {
                                label.shared = true;
                            }
                            let origin = flow.arrays.len();
                            flow.origins.insert(right.span.start, origin);
                            flow.arrays.push(SharedArray {
                                labels,
                                inert: inert_shared_literal(right, &mut 128),
                                calls: Vec::new(),
                                targets: Vec::new(),
                                forwarders: Vec::new(),
                            });
                            origin
                        };
                        SharedValue::Array(SmallVec::from_buf([origin]))
                    } else if shared_control_value(right, parameters, bindings, &mut 128) {
                        SharedValue::Independent
                    } else {
                        return None;
                    };
                if let SharedValue::Array(origins) = &value {
                    let origin = match origins.as_slice() {
                        [origin] => Some(*origin),
                        _ => None,
                    };
                    let previous = flow.local_origins.entry(name).or_insert(origin);
                    if *previous != origin {
                        *previous = None;
                    }
                }
                flow.written_locals.insert(name);
                bindings.insert(name, value);
                if cleanup_may_throw {
                    flow.may_throw(bindings);
                }
            }
            ExprKind::Call(callee, Some(args)) => {
                let (source, targets, hops, project_wrapper) =
                    if let Some((source, target, hops)) = self.shared_forwarding_use(expression) {
                        (
                            source,
                            named_callable_targets(&target, self.class.as_ref(), None),
                            hops,
                            false,
                        )
                    } else {
                        let (source, target) = self.shared_project_wrapper(callee, args)?;
                        (source, SmallVec::from_buf([target]), Vec::new(), true)
                    };
                let SharedValue::Array(origins) = bindings.get(source)? else {
                    return None;
                };
                flow.may_throw(bindings);
                flow.remaining_steps = flow.remaining_steps.checked_sub(origins.len())?;
                if flow.guarded_calls.insert(expression.span.start) {
                    let wrapper = match targets.as_slice() {
                        [NamedCallTarget::ArrayWrapper(call)] => Some(call.clone()),
                        _ => None,
                    };
                    flow.safety.push(SharedConsumer {
                        local: source,
                        wrapper,
                        native: hops.clone(),
                    });
                }
                for &origin in origins {
                    if (!flow.loops.is_empty() || !flow.finally_depths.is_empty())
                        && !flow.consumers.insert((origin, expression.span.start))
                    {
                        continue;
                    }
                    flow.remaining_edges = flow.remaining_edges.checked_sub(1)?;
                    let array = &mut flow.arrays[origin];
                    array.calls.push((expression.span.start, project_wrapper));
                    array.targets.extend(targets.iter().cloned());
                    array.forwarders.extend(hops.iter().cloned());
                }
            }
            _ if shared_control_value(expression, parameters, bindings, &mut 128) => {
                if !flow.regions.is_empty() && shared_expression_may_throw(expression) {
                    flow.may_throw(bindings);
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn shared_project_wrapper<'ast>(
        &self,
        callee: &Expr,
        args: &'ast [Arg],
    ) -> Option<(&'ast str, NamedCallTarget)> {
        let ExprKind::Name(name) = &callee.kind else {
            return None;
        };
        let [argument] = args else { return None };
        let ExprKind::Var(source) = &unwrapped_expression(&argument.value).kind else {
            return None;
        };
        let candidates = self.contexts[self.ctx].function_candidates(name);
        // These builtins may expose or overwrite other locals, even if
        // they receive a different array from the one being forwarded.
        if argument.unpack || candidates.iter().any(|name| accesses_local_symbols(name)) {
            return None;
        }
        Some((
            std::str::from_utf8(source).ok()?,
            NamedCallTarget::ArrayWrapper(ArrayWrapperCall {
                candidates: candidates.into_boxed_slice(),
                argument_name: argument
                    .name
                    .as_deref()
                    .map(bytes_str)
                    .map(String::into_boxed_str),
            }),
        ))
    }

    fn shared_forwarding_use<'ast>(
        &self,
        expression: &'ast Expr,
    ) -> Option<(&'ast str, Arc<types::CallbackResult>, Vec<Forwarding>)> {
        let ExprKind::Call(callee, Some(args)) = &expression.kind else {
            return None;
        };
        let ExprKind::Name(name) = &unwrapped_expression(callee).kind else {
            return None;
        };
        let first = self.contexts[self.ctx].forwarding_candidates(name)?;
        let mut hops = vec![first];
        let mut supplied = Arguments::new();
        for arg in args {
            if arg.unpack {
                return None;
            }
            supplied.push(Supplied::Argument {
                value: &arg.value,
                name: arg.name.as_deref().map(bytes_str),
                label: None,
            });
        }
        while hops.len() <= MAX_FORWARDING_HOPS {
            let callback_slot = bound_slot(&supplied, 0, "callback")?;
            let callback = unwrapped_expression(argument_value(&supplied, Some(callback_slot))?);
            // Literal callable spellings cannot inspect or capture locals
            // during argument evaluation.
            let ExprKind::Str(_) = callback.kind else {
                return None;
            };
            let target = self.call_target(callback)?;
            match hops.last()?.builtin {
                ForwardingBuiltin::CallUserFunc => {
                    supplied.remove(callback_slot);
                    hops.push(forwarding_function(&target)?);
                }
                ForwardingBuiltin::CallUserFuncArray => {
                    if supplied.len() != 2
                        || forwarding_function(&target).is_some()
                        || matches!(target.as_ref(),
                            types::CallbackResult::FunctionCallable { candidates, .. }
                                if candidates.iter().any(|name| accesses_local_symbols(name)))
                    {
                        // A symbol-table builtin can observe or overwrite
                        // another array without an explicit variable use.
                        return None;
                    }
                    let array = argument_value(&supplied, bound_slot(&supplied, 1, "args"))?;
                    let ExprKind::Var(name) = &unwrapped_expression(array).kind else {
                        return None;
                    };
                    return Some((std::str::from_utf8(name).ok()?, target, hops));
                }
            }
        }
        None
    }

    pub(super) fn forwarded_named_calls(
        &self,
        target: &CallTarget,
        args: &[Arg],
        first_argument_call: Option<usize>,
    ) -> ForwardedCalls {
        if self.catalog.version().minor() < (8, 0) || args.is_empty() {
            return ForwardedCalls::default();
        }
        if let [argument] = args
            && !argument.unpack
            && !first_argument_call.is_some_and(|start| {
                self.factory_reference(&argument.value, &self.calls[start..])
                    .is_some()
            })
        {
            return ForwardedCalls::default();
        }
        let first = match target {
            CallTarget::Function(name) => self.contexts[self.ctx].forwarding_candidates(name),
            CallTarget::Callable(target) => forwarding_function(target),
            _ => return ForwardedCalls::default(),
        };
        let indexed = match target {
            CallTarget::Callable(target) if first.is_none() && needs_index(target) => Some(target),
            _ => None,
        };
        if first.is_none() && indexed.is_none() {
            return ForwardedCalls::default();
        }

        let mut projection = Projection {
            calls: Vec::new(),
            factory: None,
            literal_budget: 128,
            remaining_paths: MAX_INDEXED_PATHS,
        };
        let mut supplied = Arguments::new();
        for arg in args {
            if arg.unpack {
                self.expand_forwarding_arguments(
                    &arg.value,
                    &mut projection.literal_budget,
                    &mut supplied,
                );
                continue;
            }
            let name = arg.name.as_deref().map(bytes_str);
            let label = name.as_ref().map(|name| {
                (
                    Span {
                        start: arg.span.start,
                        end: arg.span.start + name.len() as u32,
                    },
                    None,
                )
            });
            supplied.push(Supplied::Argument {
                name,
                value: &arg.value,
                label,
            });
        }

        if let Some(first) = first {
            self.project_forwarding(supplied, vec![first], &mut projection, first_argument_call);
        } else if let Some(target) = indexed {
            self.project_indexed(target, &supplied, &[], &mut projection);
        }
        ForwardedCalls {
            calls: projection.calls.into_boxed_slice(),
            factory: projection.factory,
        }
    }

    fn project_forwarding(
        &self,
        mut supplied: Arguments<'_>,
        mut hops: Vec<Forwarding>,
        projection: &mut Projection,
        mut first_argument_call: Option<usize>,
    ) {
        loop {
            if hops.len() > MAX_FORWARDING_HOPS {
                projection.calls.push(uncertain_forwarding(&hops));
                break;
            }
            let builtin = hops
                .last()
                .expect("forwarding has a starting function")
                .builtin;
            if supplied
                .iter()
                .any(|arg| matches!(arg, Supplied::Unpack(_)))
            {
                // An unpack can change which PHP parameter receives the callback.
                first_argument_call = None;
            }
            let callback_slot = bound_slot(&supplied, 0, "callback");
            let callback = argument_value(&supplied, callback_slot);
            let target = callback.and_then(|callback| self.call_target(callback));
            match builtin {
                ForwardingBuiltin::CallUserFunc => {
                    if let Some(position) = callback_slot {
                        supplied.remove(position);
                    }
                }
                ForwardingBuiltin::CallUserFuncArray => {
                    let array = argument_value(&supplied, bound_slot(&supplied, 1, "args"));
                    if supplied.len() != 2 || array.is_none() {
                        first_argument_call = None;
                    }
                    let missing_expansion = supplied
                        .iter()
                        .any(|arg| matches!(arg, Supplied::Unpack(_)));
                    supplied.clear();
                    if let Some(array) = array {
                        self.expand_forwarding_arguments(
                            array,
                            &mut projection.literal_budget,
                            &mut supplied,
                        );
                    } else if missing_expansion {
                        supplied.push(Supplied::Unpack(None));
                    }
                }
            }
            let next = target.as_deref().and_then(forwarding_function);
            let labels = self.forwarded_labels(&supplied);
            let mut unpacks = self.forwarded_unpacks(&supplied);
            if let (Some(callback), Some(start)) = (callback, first_argument_call)
                && let Some(reference) = self.factory_reference(callback, &self.calls[start..])
            {
                projection.factory = Some((
                    reference,
                    FactoryInvocation {
                        labels: labels.clone().into_boxed_slice(),
                        opaque_unpack: !unpacks.is_empty(),
                        forwarded_by: hops.clone().into_boxed_slice(),
                    },
                ));
            }
            if supplied.is_empty() {
                break;
            }
            let may_contain_argument_array = supplied.len() >= 2
                || supplied
                    .iter()
                    .any(|arg| matches!(arg, Supplied::Unpack(_)));
            let unknown_callback = target.is_none() && hops.len() > 1;
            if unknown_callback && may_contain_argument_array {
                // An opaque input to a known chain can conceal another
                // forwarder and a named array even at positional slots.
                unpacks.push(NamedUnpack::Unknown);
            }
            if !labels.is_empty() || !unpacks.is_empty() {
                let value = (!unknown_callback)
                    .then(|| callback.and_then(|callback| self.indirect_callee(callback)))
                    .flatten();
                let targets = match &target {
                    Some(target) => {
                        named_callable_targets(target, self.class.as_ref(), value.as_deref())
                    }
                    None => SmallVec::from_buf([
                        value.map_or(NamedCallTarget::Unknown, NamedCallTarget::IndirectValue)
                    ]),
                };
                // Retain the immediate call as well. A workspace function
                // can shadow a builtin reached by a first-class capture.
                projection.calls.push(NamedCall {
                    targets: targets.into_vec().into_boxed_slice(),
                    labels: labels.into_boxed_slice(),
                    unpacks: unpacks.into_boxed_slice(),
                    forwarded_by: hops.clone().into_boxed_slice(),
                });
            }
            let Some(next) = next else {
                if let Some(target) = target.filter(|target| needs_index(target)) {
                    self.project_indexed(&target, &supplied, &hops, projection);
                }
                break;
            };
            hops.push(next);
        }
    }

    fn project_indexed(
        &self,
        target: &Arc<types::CallbackResult>,
        supplied: &Arguments<'_>,
        hops: &[Forwarding],
        projection: &mut Projection,
    ) {
        let start = projection.calls.len();
        // Only the branch selected by the live index can supply edits or navigation.
        for builtin in ForwardingBuiltin::ALL {
            let mut chain = hops.to_vec();
            chain.push(Forwarding::indexed(builtin, target));
            if projection.remaining_paths == 0 {
                projection.calls.push(uncertain_forwarding(&chain));
            } else {
                projection.remaining_paths -= 1;
                // Branches proposed from indexed types cannot prove the
                // origin of an evaluated factory expression in this file.
                self.project_forwarding(supplied.clone(), chain, projection, None);
            }
        }

        // An unpack-only root has no known parameter slots. The ordinary
        // indirect-call check handles unresolved targets here, while the
        // projections above still cover a positively identified native helper.
        if hops.is_empty()
            && supplied
                .iter()
                .all(|arg| matches!(arg, Supplied::Unpack(_)))
        {
            return;
        }

        // If the binding is ambiguous, the proposed paths cannot establish a
        // target. Retain their possible keys so rename can reject relevant edits.
        let mut unpacks = Vec::new();
        let mut keys = Vec::new();
        'calls: for call in &projection.calls[start..] {
            keys.extend(call.labels.iter().map(|label| label.name.clone()));
            for unpack in &call.unpacks {
                match unpack {
                    NamedUnpack::Unknown | NamedUnpack::WrapperParameter(_) => {
                        unpacks = vec![NamedUnpack::Unknown];
                        keys.clear();
                        break 'calls;
                    }
                    NamedUnpack::Keys(names) => keys.extend_from_slice(names),
                    NamedUnpack::Literal(labels) => {
                        keys.extend(labels.iter().map(|label| label.name.clone()));
                    }
                    NamedUnpack::Constant(value) => {
                        unpacks.push(NamedUnpack::Constant(Arc::clone(value)));
                    }
                }
            }
        }
        if !keys.is_empty() {
            keys.sort_unstable();
            keys.dedup();
            unpacks.push(NamedUnpack::Keys(keys.into_boxed_slice()));
        }
        if !unpacks.is_empty() {
            projection.calls.push(NamedCall {
                targets: Box::new([NamedCallTarget::DeferredForwarder(Arc::clone(target))]),
                labels: Box::default(),
                unpacks: unpacks.into_boxed_slice(),
                forwarded_by: hops.into(),
            });
        }
    }

    fn expand_forwarding_arguments<'a>(
        &self,
        array: &'a Expr,
        budget: &mut usize,
        arguments: &mut Arguments<'a>,
    ) {
        let php = self.catalog.version().minor();
        let Some(fields) = literal_unpack_fields(array, php, budget) else {
            arguments.push(Supplied::Unpack(Some(array)));
            return;
        };
        let editable = self.forwarded_array_labels(array);
        arguments.extend(fields.into_iter().filter_map(|(key, value)| {
            let label = editable.as_ref().and_then(|labels| {
                labels
                    .iter()
                    .find(|label| label.name == key)
                    .map(|label| (label.span, label.raw.clone()))
            });
            Some(Supplied::Argument {
                name: unpack_argument_name(key, php)?,
                value,
                label,
            })
        }));
    }

    fn forwarded_labels(&self, arguments: &[Supplied<'_>]) -> Vec<NamedLabel> {
        arguments
            .iter()
            .filter_map(|argument| {
                let Supplied::Argument {
                    name: Some(name),
                    label: Some((span, raw)),
                    ..
                } = argument
                else {
                    return None;
                };
                Some(NamedLabel {
                    name: name.clone(),
                    span: *span,
                    repeated: false,
                    shared: false,
                    raw: raw.clone(),
                })
            })
            .collect()
    }

    fn forwarded_unpacks(&self, arguments: &[Supplied<'_>]) -> Vec<NamedUnpack> {
        let mut unpacks = Vec::new();
        let mut names = Vec::new();
        for argument in arguments {
            match argument {
                Supplied::Unpack(Some(array)) => unpacks.extend(self.named_unpack(array)),
                Supplied::Unpack(None) => unpacks.push(NamedUnpack::Unknown),
                Supplied::Argument {
                    name: Some(name),
                    label: None,
                    ..
                } => names.push(name.clone()),
                Supplied::Argument { .. } => {}
            }
        }
        if !names.is_empty() {
            unpacks.push(NamedUnpack::Keys(names.into_boxed_slice()));
        }
        unpacks
    }

    fn forwarded_array_labels(&self, array: &Expr) -> Option<Vec<NamedLabel>> {
        let ExprKind::Array(_, items) = &unwrapped_expression(array).kind else {
            return None;
        };
        let mut labels = Vec::<NamedLabel>::new();
        for item in items {
            let item = item.as_ref().filter(|item| !item.unpack)?;
            let Some(key) = item.key.as_ref().map(unwrapped_expression) else {
                if !labels.is_empty() {
                    return None;
                }
                continue;
            };
            if let ExprKind::Str(value) = &key.kind {
                let name = std::str::from_utf8(value).ok()?;
                if constant_values::integer_key(name).is_some() {
                    if !labels.is_empty() {
                        return None;
                    }
                    continue;
                }
                if labels.iter().any(|label| label.name == name) {
                    return None;
                }
                labels.push(self.quoted_argument_label(key.span, name)?);
            } else if !labels.is_empty()
                || !matches!(
                    super::constant_literal(key),
                    Some(
                        types::ConstantLiteral::Integer(_)
                            | types::ConstantLiteral::True
                            | types::ConstantLiteral::False
                    )
                )
            {
                return None;
            }
        }
        Some(labels)
    }

    pub(super) fn quoted_argument_label(&self, span: Span, name: &str) -> Option<NamedLabel> {
        let text = self.slice(span);
        let [quote, .., last] = text.as_bytes() else {
            return None;
        };
        if !matches!(quote, b'\'' | b'"') || quote != last {
            return None;
        }
        let written = &text[1..text.len() - 1];
        Some(NamedLabel {
            name: name.to_owned(),
            span: Span {
                start: span.start + 1,
                end: span.end - 1,
            },
            repeated: false,
            shared: false,
            raw: (written != name).then(|| written.into()),
        })
    }
}
