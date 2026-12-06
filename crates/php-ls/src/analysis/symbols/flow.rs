//! Source-positioned type states for conditional branches.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use php_ast::{Arg, BinOp, Expr, ExprKind, IfBranch, MemberName, Span, Stmt, StmtKind, UnaryOp};

use super::{Walker, bytes_str, constant_literal, docblock};
use crate::analysis::types::{
    self, AccessStep, BuiltinGuard, BuiltinPredicate, ConstantLiteral, IssetAccess, TypeGuard,
    TypeRef,
};

#[derive(Clone, Default)]
struct FlowValue {
    ty: TypeRef,
    callback: Option<std::sync::Arc<types::CallbackResult>>,
}

type FlowState = BTreeMap<String, FlowValue>;

#[derive(Clone, Default)]
struct FlowPath {
    state: FlowState,
    facts: FlowFacts,
    reachable: bool,
}

#[derive(Clone, Default)]
pub(super) struct FlowFacts {
    pub(super) member: Option<Arc<ReceiverFact>>,
    pub(super) accesses: Option<Arc<BTreeSet<AccessPath>>>,
}

impl FlowFacts {
    pub(super) fn defines(&self, name: &[u8]) -> bool {
        self.accesses.as_ref().is_some_and(|paths| {
            paths
                .iter()
                .any(|path| path.steps.is_empty() && path.root.as_bytes() == name)
        })
    }

    pub(super) fn defined_names(&self) -> Box<[String]> {
        self.accesses
            .iter()
            .flat_map(|paths| paths.iter())
            .filter(|path| path.steps.is_empty())
            .map(|path| path.root.clone())
            .collect()
    }

    fn join(self, other: Self) -> Self {
        let member = (self.member == other.member)
            .then_some(self.member)
            .flatten();
        let accesses = self.accesses.zip(other.accesses).and_then(|(left, right)| {
            if left == right {
                Some(left)
            } else {
                let common: BTreeSet<_> = left.intersection(&right).cloned().collect();
                (!common.is_empty()).then(|| Arc::new(common))
            }
        });
        Self { member, accesses }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct AccessPath {
    root: String,
    steps: Vec<AccessStep>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ReceiverFact {
    receiver: Arc<str>,
    call: Arc<types::MemberAssertionCall>,
    intervening_getters: smallvec::SmallVec<[String; 2]>,
}

struct Outcomes {
    yes: FlowPath,
    no: FlowPath,
    may_exit: bool,
}

impl Outcomes {
    fn touched(&self) -> BTreeSet<String> {
        self.yes
            .state
            .keys()
            .chain(self.no.state.keys())
            .cloned()
            .collect()
    }
}

impl Walker<'_> {
    pub(super) fn structured_checkpoint(&self) -> (usize, usize, usize) {
        (
            self.assignments.len(),
            self.vars.len(),
            self.return_sites.len(),
        )
    }

    pub(super) fn finish_structured_flow(&mut self, checkpoint: (usize, usize, usize), at: u32) {
        let (assignments, vars, returns) = checkpoint;
        let writes = self.written_variables((assignments, vars));
        self.invalidate_returns(returns, &writes);
        self.forget_writes(writes, at);
    }

    pub(super) fn invalidate_structured_returns(
        &mut self,
        (assignments, vars, returns): (usize, usize, usize),
    ) {
        if returns == self.return_sites.len() {
            return;
        }
        let writes = self.written_variables((assignments, vars));
        self.invalidate_returns(returns, &writes);
    }

    fn invalidate_returns(&mut self, start: usize, writes: &BTreeSet<String>) {
        // The source-order walk is not a loop fixed point or a per-case
        // state. Return values depending on mutable bindings can therefore
        // differ from the type seen on this pass.
        for site in &mut self.return_sites[start..] {
            site.unstable |= site.scope == self.scope
                && self.vars[site.reads.clone()]
                    .iter()
                    .any(|var| var.scope == self.scope && !var.write && writes.contains(&var.name));
        }
    }

    pub(super) fn forget_structured_writes(
        &mut self,
        (assignments, vars, _): (usize, usize, usize),
        at: u32,
    ) {
        let writes = self.written_variables((assignments, vars));
        self.forget_writes(writes, at);
    }

    fn forget_writes(&mut self, writes: BTreeSet<String>, at: u32) {
        for name in writes {
            self.apply_flow(&name, FlowValue::default(), at);
        }
    }

    pub(super) fn try_statement(
        &mut self,
        stmt: &Stmt,
        body: &[Stmt],
        catches: &[php_ast::CatchClause],
        finally: Option<&[Stmt]>,
    ) {
        let entry = stmt.span.start;
        let checkpoint = (self.assignments.len(), self.vars.len());
        if let Some(function) = self.function {
            if !catches.is_empty()
                && let (Some(first), Some(last)) = (body.first(), body.last())
            {
                self.try_handlers.push(super::super::TryHandler {
                    function,
                    span: Span {
                        start: first.span.start,
                        end: last.span.end,
                    },
                    catches: catches
                        .iter()
                        .flat_map(|catch| &catch.types)
                        .map(|ty| self.contexts[self.ctx].class_name(ty))
                        .collect(),
                    suppresses: false,
                });
            }
            if let Some(finally) = finally
                && return_paths(finally, &mut Vec::new()).is_some_and(|paths| !paths.falls_through)
                && let Some(first) = finally.first()
            {
                // Abrupt completion of finally replaces exceptions from both
                // the protected body and the catch handlers.
                self.try_handlers.push(super::super::TryHandler {
                    function,
                    span: Span {
                        start: entry,
                        end: first.span.start,
                    },
                    catches: Box::default(),
                    suppresses: true,
                });
            }
        }
        self.stmts(body);

        let body_paths = return_paths(body, &mut Vec::new());
        let mut written = self.written_variables(checkpoint);
        let mut exits = Vec::new();
        if body_paths.is_none_or(|paths| paths.falls_through) {
            let end = body.last().map_or(entry, |last| last.span.end);
            exits.push(self.flow_writes(checkpoint, end));
        }

        // A catch can start at any throwing expression in the try body.
        // The final state of the try is insufficient for its written bindings.
        let catch_entry: FlowState = written
            .iter()
            .map(|name| (name.clone(), FlowValue::default()))
            .collect();
        for catch in catches {
            self.flow_facts[self.scope] = FlowFacts::default();
            self.restore_branch(&catch_entry, &written, entry, catch.span.start);
            let checkpoint = (self.assignments.len(), self.vars.len());
            self.catch_clause(catch);
            written.extend(self.written_variables(checkpoint));
            if body_paths.is_none_or(|paths| paths.may_throw)
                && return_paths(&catch.body, &mut Vec::new())
                    .is_none_or(|paths| paths.falls_through)
            {
                exits.push(self.flow_writes(checkpoint, catch.span.end));
            }
        }

        let mut finally_writes = FlowState::new();
        if let Some(body) = finally {
            self.flow_facts[self.scope] = FlowFacts::default();
            let at = body.first().map_or(stmt.span.end, |first| first.span.start);
            for name in &written {
                self.apply_flow(name, FlowValue::default(), at);
            }
            let checkpoint = (self.assignments.len(), self.vars.len());
            self.stmts(body);
            let changed = self.written_variables(checkpoint);
            finally_writes = self.flow_writes(checkpoint, stmt.span.end);
            finally_writes.retain(|name, _| changed.contains(name));
            written.extend(changed);
        }

        for name in written {
            let value = finally_writes.get(&name).cloned().unwrap_or_else(|| {
                let before = self.flow_value(&name, entry);
                exits
                    .iter()
                    .map(|exit| exit.get(&name).unwrap_or(&before).clone())
                    .reduce(merge_value)
                    .unwrap_or_default()
            });
            self.apply_flow(&name, value, stmt.span.end);
        }
    }

    fn catch_clause(&mut self, catch: &php_ast::CatchClause) {
        for ty in &catch.types {
            self.class_ref(ty);
        }
        if let Some(var) = &catch.var {
            self.declare(&bytes_str(var));
            self.var(var, catch.name_span, true);
            let ty = catch
                .types
                .iter()
                .map(|ty| TypeRef::Class(self.contexts[self.ctx].class_name(ty)))
                .reduce(super::union)
                .unwrap_or_default();
            self.push_value(var, ty, catch.name_span.start);
        }
        self.stmts(&catch.body);
    }

    pub(super) fn expression_statement(&mut self, expr: &Expr) {
        let checkpoint = self.calls.len();
        self.expr_with_closure_use(expr, true);
        if let Some(receiver) = direct_method_receiver(expr)
            && self.calls.len() > checkpoint
        {
            self.flow_facts[self.scope].member = self.receiver_fact(receiver, None);
        }
    }

    fn flow_entry(&self) -> FlowPath {
        FlowPath {
            state: FlowState::new(),
            facts: self.flow_facts[self.scope].clone(),
            reachable: true,
        }
    }

    pub(super) fn if_statement(
        &mut self,
        stmt: &Stmt,
        branches: &[IfBranch],
        else_body: Option<&[Stmt]>,
    ) {
        let entry = stmt.span.start;
        let checkpoint = (self.assignments.len(), self.vars.len());
        let mut remaining = self.flow_entry();
        let mut exits = Vec::new();
        let mut affected = BTreeSet::new();
        let mut restore = BTreeSet::new();
        let mut all_paths_continue = true;
        let mut remaining_arrays = self
            .tracks_factory_arrays()
            .then(|| std::mem::take(&mut self.factory_arrays));
        let mut joined_arrays = None;

        for branch in branches {
            if let Some(arrays) = &mut remaining_arrays
                && !super::factory_read_only(&branch.cond, 0)
            {
                arrays.clear();
            }
            self.flow_facts[self.scope] = remaining.facts.clone();
            self.restore_branch(&remaining.state, &restore, entry, branch.cond.span.start);
            let condition = self.condition(&branch.cond, remaining, entry);
            restore = condition.touched();
            affected.extend(restore.iter().cloned());
            self.restore_branch(&condition.yes.state, &restore, entry, branch.cond.span.end);
            self.flow_facts[self.scope] = condition.yes.facts.clone();

            let checkpoint = (self.assignments.len(), self.vars.len());
            let terminates = condition.yes.reachable && exits_block(&branch.body);
            self.if_branch_stmts(
                &branch.body,
                remaining_arrays.as_ref(),
                condition.yes.reachable && !terminates,
                &mut joined_arrays,
            );
            let end = branch
                .body
                .last()
                .map_or(branch.cond.span.end, |last| last.span.end);
            let writes = self.flow_writes(checkpoint, end);
            affected.extend(writes.keys().cloned());
            restore.extend(writes.keys().cloned());
            all_paths_continue &= !condition.may_exit;
            if terminates {
                all_paths_continue = false;
            } else if condition.yes.reachable {
                let mut outcome = condition.yes;
                outcome.state.extend(writes);
                outcome.facts = self.flow_facts[self.scope].clone();
                exits.push(outcome);
            }
            remaining = condition.no;
        }

        if let Some(body) = else_body {
            let at = body.first().map_or(stmt.span.end, |first| first.span.start);
            self.restore_branch(&remaining.state, &restore, entry, at);
            self.flow_facts[self.scope] = remaining.facts.clone();
            let checkpoint = (self.assignments.len(), self.vars.len());
            let terminates = remaining.reachable && exits_block(body);
            self.if_branch_stmts(
                body,
                remaining_arrays.as_ref(),
                remaining.reachable && !terminates,
                &mut joined_arrays,
            );
            let writes = self.flow_writes(checkpoint, stmt.span.end);
            affected.extend(writes.keys().cloned());
            remaining.state.extend(writes);
            if terminates {
                all_paths_continue = false;
            } else if remaining.reachable {
                remaining.facts = self.flow_facts[self.scope].clone();
                exits.push(remaining);
            }
        } else if remaining.reachable {
            if let Some(arrays) = remaining_arrays.take() {
                join_factory_arrays(&mut joined_arrays, arrays);
            }
            exits.push(remaining);
        }
        if self.tracks_factory_arrays() {
            self.factory_arrays = joined_arrays.unwrap_or_default();
        }

        self.flow_facts[self.scope] = exits
            .iter()
            .map(|path| path.facts.clone())
            .reduce(FlowFacts::join)
            .unwrap_or_default();
        let written = self.written_variables(checkpoint);
        for name in affected {
            let before = self.flow_value(&name, entry);
            let value = if all_paths_continue && !written.contains(&name) {
                before
            } else {
                exits
                    .iter()
                    .rev()
                    .map(|path| path.state.get(&name).unwrap_or(&before).clone())
                    .reduce(|right, left| merge_value(left, right))
                    .unwrap_or(before)
            };
            self.apply_flow(&name, value, stmt.span.end);
        }
    }

    fn if_branch_stmts(
        &mut self,
        body: &[Stmt],
        incoming: Option<&super::FactoryArrays>,
        continues: bool,
        joined: &mut Option<super::FactoryArrays>,
    ) {
        if let Some(arrays) = incoming {
            self.factory_arrays = arrays.clone();
            self.factory_stmts(body);
            let arrays = std::mem::take(&mut self.factory_arrays);
            if continues {
                join_factory_arrays(joined, arrays);
            }
        } else {
            self.stmts(body);
        }
    }

    pub(super) fn short_circuit_expression(&mut self, expr: &Expr) {
        let checkpoint = (self.assignments.len(), self.vars.len());
        let result = self.condition(expr, self.flow_entry(), expr.span.start);
        self.finish_expression(expr, checkpoint, result.yes, result.no, result.may_exit);
    }

    pub(super) fn isset_expression(&mut self, expr: &Expr, operands: &[Expr]) {
        let checkpoint = (self.assignments.len(), self.vars.len());
        let result = self.isset_condition(operands, self.flow_entry(), expr.span.start);
        self.finish_expression(expr, checkpoint, result.yes, result.no, result.may_exit);
    }

    fn isset_condition(&mut self, operands: &[Expr], mut yes: FlowPath, entry: u32) -> Outcomes {
        let mut no = FlowPath::default();
        let mut may_exit = false;
        let mut earlier_absent_this = false;
        for (position, operand) in operands.iter().enumerate() {
            if position > 0 {
                let touched = yes.state.keys().cloned().collect();
                self.restore_branch(&yes.state, &touched, entry, operand.span.start);
                self.flow_facts[self.scope] = yes.facts.clone();
            }
            let saved = self.protected_this_read;
            let direct = super::bare_this(operand);
            if earlier_absent_this {
                self.protected_this_read = Some(operand.span);
            } else if direct.is_some() {
                self.protected_this_read = direct;
                earlier_absent_this =
                    self.scopes[self.scope].object_binding == super::ObjectBinding::Unbound;
            }
            self.guard += 1;
            may_exit |= self.expression_path(operand, &mut yes);
            self.guard -= 1;
            self.protected_this_read = saved;
            let mut rejected = yes.clone();
            if direct.is_some() {
                Arc::make_mut(yes.facts.accesses.get_or_insert_with(Arc::default)).insert(
                    AccessPath {
                        root: "this".to_owned(),
                        steps: Vec::new(),
                    },
                );
            } else {
                self.guard_presence(operand, &mut yes, &mut rejected);
            }
            no = self.merge_paths(no, rejected, entry);
        }
        Outcomes { yes, no, may_exit }
    }

    pub(super) fn conditional_expression(
        &mut self,
        expr: &Expr,
        cond: &Expr,
        yes: Option<&Expr>,
        no: &Expr,
    ) {
        let checkpoint = (self.assignments.len(), self.vars.len());
        let entry = expr.span.start;
        let outcomes = self.condition(cond, self.flow_entry(), entry);
        let mut touched = outcomes.touched();
        let mut accepted = outcomes.yes;
        let mut rejected = outcomes.no;
        let mut may_exit = outcomes.may_exit;
        if let Some(yes) = yes {
            self.restore_branch(&accepted.state, &touched, entry, yes.span.start);
            self.flow_facts[self.scope] = accepted.facts.clone();
            may_exit |= self.expression_path(yes, &mut accepted);
            touched.extend(accepted.state.keys().cloned());
        }
        self.restore_branch(&rejected.state, &touched, entry, no.span.start);
        self.flow_facts[self.scope] = rejected.facts.clone();
        may_exit |= self.expression_path(no, &mut rejected);
        self.finish_expression(expr, checkpoint, accepted, rejected, may_exit);
    }

    pub(super) fn coalesce_expression(&mut self, expr: &Expr, left: &Expr, right: &Expr) {
        let checkpoint = (self.assignments.len(), self.vars.len());
        self.guard += 1;
        self.expr(left);
        self.guard -= 1;
        let mut accepted = FlowPath {
            state: self.flow_writes(checkpoint, left.span.end),
            facts: self.flow_facts[self.scope].clone(),
            reachable: !expression_exits(left)
                && constant_literal(left) != Some(ConstantLiteral::Null),
        };
        let mut rejected = accepted.clone();
        rejected.reachable = !expression_exits(left)
            && constant_literal(left).is_none_or(|value| value == ConstantLiteral::Null);
        self.guard_presence(left, &mut accepted, &mut rejected);
        let touched = accepted
            .state
            .keys()
            .chain(rejected.state.keys())
            .cloned()
            .collect();
        self.restore_branch(&rejected.state, &touched, expr.span.start, right.span.start);
        self.flow_facts[self.scope] = rejected.facts.clone();
        let may_exit = expression_may_exit(left) | self.expression_path(right, &mut rejected);
        self.finish_expression(expr, checkpoint, accepted, rejected, may_exit);
    }

    fn expression_path(&mut self, expr: &Expr, path: &mut FlowPath) -> bool {
        let checkpoint = (self.assignments.len(), self.vars.len());
        self.expr(expr);
        path.state
            .extend(self.flow_writes(checkpoint, expr.span.end));
        path.facts = self.flow_facts[self.scope].clone();
        let may_exit = path.reachable && expression_may_exit(expr);
        path.reachable &= !expression_exits(expr);
        may_exit
    }

    fn finish_expression(
        &mut self,
        expr: &Expr,
        checkpoint: (usize, usize),
        left: FlowPath,
        right: FlowPath,
        may_exit: bool,
    ) {
        let entry = expr.span.start;
        let written = self.written_variables(checkpoint);
        let merged = self.merge_paths(left, right, entry);
        self.flow_facts[self.scope] = merged.facts;
        for (name, value) in merged.state {
            let value = if may_exit || written.contains(&name) {
                value
            } else {
                self.flow_value(&name, entry)
            };
            self.apply_flow(&name, value, expr.span.end);
        }
    }

    fn condition(&mut self, expr: &Expr, mut path: FlowPath, entry: u32) -> Outcomes {
        match &expr.kind {
            ExprKind::Isset(operands) => self.isset_condition(operands, path, entry),
            ExprKind::Empty(inner) if super::bare_this(inner).is_some() => {
                let mut result =
                    self.isset_condition(std::slice::from_ref(inner.as_ref()), path, entry);
                std::mem::swap(&mut result.yes, &mut result.no);
                result
            }
            ExprKind::Parenthesized(inner) => self.condition(inner, path, entry),
            ExprKind::Unary(UnaryOp::BoolNot, inner) => {
                let mut result = self.condition(inner, path, entry);
                std::mem::swap(&mut result.yes, &mut result.no);
                result
            }
            ExprKind::And(left, right) | ExprKind::Or(left, right) => {
                let is_and = matches!(expr.kind, ExprKind::And(..));
                let first = self.condition(left, path, entry);
                let touched = first.touched();
                let (evaluate, skipped) = if is_and {
                    (first.yes, first.no)
                } else {
                    (first.no, first.yes)
                };
                self.restore_branch(&evaluate.state, &touched, entry, right.span.start);
                self.flow_facts[self.scope] = evaluate.facts.clone();
                let second = self.condition(right, evaluate, entry);
                let (yes, no) = if is_and {
                    (second.yes, self.merge_paths(skipped, second.no, entry))
                } else {
                    (self.merge_paths(skipped, second.yes, entry), second.no)
                };
                Outcomes {
                    yes,
                    no,
                    may_exit: first.may_exit || second.may_exit,
                }
            }
            _ => {
                let checkpoint = self.assignments.len();
                let calls = self.calls.len();
                let may_exit = self.expression_path(expr, &mut path);
                let mut rejected = path.clone();
                if let Some(name) = direct_method_receiver(expr)
                    && self.calls.len() > calls
                {
                    path.facts.member = self.receiver_fact(name, Some(true));
                    rejected.facts.member = self.receiver_fact(name, Some(false));
                }
                if is_direct_call(expr) {
                    for assignment in &self.assignments[checkpoint..] {
                        if assignment.scope == self.scope
                            && assignment.at == expr.span.end
                            && let TypeRef::CallOutput(call, argument, None) = &assignment.ty
                        {
                            for (branch, outcome) in [(&mut path, true), (&mut rejected, false)] {
                                if let Some(value) = branch.state.get_mut(&assignment.var) {
                                    value.ty =
                                        TypeRef::CallOutput(call.clone(), *argument, Some(outcome));
                                }
                            }
                        }
                    }
                }
                if let Some(truthy) = literal_truthiness(expr) {
                    path.reachable &= truthy;
                    rejected.reachable &= !truthy;
                }
                if let Some((name, predicate, positive)) = self.condition_guard(expr) {
                    let value = self.flow_value(&name, expr.span.end);
                    apply_guard(&mut path, &mut rejected, name, value, predicate, positive);
                }
                Outcomes {
                    yes: path,
                    no: rejected,
                    may_exit,
                }
            }
        }
    }

    fn guard_presence(&self, expr: &Expr, yes: &mut FlowPath, no: &mut FlowPath) {
        if let Some(name) = guarded_var(expr) {
            let value = self.flow_value(&name, expr.span.end);
            Arc::make_mut(yes.facts.accesses.get_or_insert_with(Arc::default)).insert(AccessPath {
                root: name.clone(),
                steps: Vec::new(),
            });
            apply_guard(yes, no, name, value, TypeGuard::Null, false);
            return;
        }
        let Some(mut access) = access_path(expr) else {
            return;
        };
        if access.root != "this" {
            let mut value = self.flow_value(&access.root, expr.span.end);
            value.ty = types::narrow(value.ty, TypeGuard::Null, false);
            yes.state.insert(access.root.clone(), value);
        }
        let facts = Arc::make_mut(yes.facts.accesses.get_or_insert_with(Arc::default));
        loop {
            facts.insert(access.clone());
            if access.steps.pop().is_none() {
                break;
            }
        }
    }

    fn written_variables(&self, (assignments, vars): (usize, usize)) -> BTreeSet<String> {
        self.assignments[assignments..]
            .iter()
            .filter(|assign| assign.scope == self.scope && !assign.flow_only)
            .map(|assign| assign.var.clone())
            .chain(
                self.vars[vars..]
                    .iter()
                    .filter(|var| var.scope == self.scope && var.write)
                    .map(|var| var.name.clone()),
            )
            .collect()
    }

    fn merge_paths(&self, left: FlowPath, right: FlowPath, entry: u32) -> FlowPath {
        let names: BTreeSet<_> = left
            .state
            .keys()
            .chain(right.state.keys())
            .cloned()
            .collect();
        let state = names
            .into_iter()
            .map(|name| {
                let value = |path: &FlowPath| {
                    path.state
                        .get(&name)
                        .cloned()
                        .unwrap_or_else(|| self.flow_value(&name, entry))
                };
                let merged = match (left.reachable, right.reachable) {
                    (true, true) => merge_value(value(&left), value(&right)),
                    (true, false) => value(&left),
                    (false, true) => value(&right),
                    (false, false) => self.flow_value(&name, entry),
                };
                (name, merged)
            })
            .collect();
        FlowPath {
            state,
            facts: match (left.reachable, right.reachable) {
                (true, true) => left.facts.join(right.facts),
                (true, false) => left.facts,
                (false, true) => right.facts,
                _ => FlowFacts::default(),
            },
            reachable: left.reachable || right.reachable,
        }
    }

    fn flow_value(&self, name: &str, at: u32) -> FlowValue {
        FlowValue {
            ty: self.var_type(name.as_bytes(), at),
            callback: self.callable_at(name, at),
        }
    }

    fn flow_writes(&self, (assignments, vars): (usize, usize), at: u32) -> FlowState {
        let names: BTreeSet<_> = self.assignments[assignments..]
            .iter()
            .filter(|assign| assign.scope == self.scope && assign.at <= at)
            .map(|assign| assign.var.as_str())
            .chain(
                self.vars[vars..]
                    .iter()
                    .filter(|var| var.scope == self.scope && var.write && var.at <= at)
                    .map(|var| var.name.as_str()),
            )
            .collect();
        names
            .into_iter()
            .map(|name| (name.to_owned(), self.flow_value(name, at)))
            .collect()
    }

    fn restore_branch(
        &mut self,
        state: &FlowState,
        writes: &BTreeSet<String>,
        entry: u32,
        at: u32,
    ) {
        for name in writes {
            let value = state
                .get(name)
                .cloned()
                .unwrap_or_else(|| self.flow_value(name, entry));
            self.apply_flow(name, value, at);
        }
    }

    fn apply_flow(&mut self, name: &str, value: FlowValue, at: u32) {
        // A None entry masks a callable from a different branch.
        self.record_callable(name, at, value.callback);
        self.push_assignment(name.as_bytes(), value.ty, at, true);
    }

    fn condition_guard(&self, cond: &Expr) -> Option<(String, TypeGuard, bool)> {
        match &cond.kind {
            ExprKind::Call(..) => self
                .builtin_guard(cond)
                .map(|(name, guard)| (name, guard, true)),
            ExprKind::Instanceof(value, class) if matches!(class.kind, ExprKind::Name(_)) => {
                let name = guarded_var(value)?;
                let TypeRef::Class(class) = self.static_receiver_type(class) else {
                    return None;
                };
                Some((name, TypeGuard::Instanceof(class), true))
            }
            ExprKind::Binary(op @ (BinOp::Identical | BinOp::NotIdentical), left, right) => {
                let (test, literal) = if let Some(literal) = constant_literal(right) {
                    (left, literal)
                } else {
                    (right, constant_literal(left)?)
                };
                if matches!(literal, ConstantLiteral::True | ConstantLiteral::False) {
                    let (name, guard) = self.builtin_guard(test)?;
                    let positive = (literal == ConstantLiteral::True) == (*op == BinOp::Identical);
                    return Some((name, guard, positive));
                }
                if literal != ConstantLiteral::Null {
                    return None;
                }
                Some((guarded_var(test)?, TypeGuard::Null, *op == BinOp::Identical))
            }
            _ => None,
        }
    }

    fn builtin_guard(&self, test: &Expr) -> Option<(String, TypeGuard)> {
        let ExprKind::Call(callee, Some(args)) = &ungroup(test).kind else {
            return None;
        };
        let ExprKind::Name(name) = &callee.kind else {
            return None;
        };
        let candidates = self.contexts[self.ctx].function_candidates(name);
        let function = candidates.last()?.to_ascii_lowercase();
        use BuiltinPredicate as Predicate;
        let (value, predicate) = match function.as_str() {
            "is_a" | "is_subclass_of" => {
                let [value, target, allow_string] =
                    arguments_by_name(args, [b"object_or_class", b"class", b"allow_string"])?;
                let target = ungroup(target?);
                let (target, exact_target) = match &target.kind {
                    ExprKind::ClassConst(class, MemberName::Ident(member))
                        if member.eq_ignore_ascii_case(b"class")
                            && matches!(class.kind, ExprKind::Name(_)) =>
                    {
                        let TypeRef::Class(target) = self.static_receiver_type(class) else {
                            return None;
                        };
                        (
                            target,
                            !self.slice(class.span).eq_ignore_ascii_case("static"),
                        )
                    }
                    ExprKind::Str(class) => {
                        let name = std::str::from_utf8(class).ok()?.trim_start_matches('\\');
                        (!name.is_empty()).then(|| (name.to_owned(), true))?
                    }
                    _ => return None,
                };
                let subclass_only = function == "is_subclass_of";
                let allow_string = match allow_string {
                    Some(expr) => match constant_literal(expr) {
                        Some(ConstantLiteral::True) => Some(true),
                        Some(ConstantLiteral::False) => Some(false),
                        _ => None,
                    },
                    None => Some(subclass_only),
                };
                (
                    value?,
                    Predicate::Class {
                        target,
                        allow_string,
                        subclass_only,
                        exact_target,
                    },
                )
            }
            "is_callable" => {
                let [value, _] = arguments_by_name(args, [b"value", b"syntax_only"])?;
                (value?, Predicate::Callable)
            }
            _ => {
                let predicate = match function.as_str() {
                    "is_null" => Predicate::Scalar("null"),
                    "is_bool" => Predicate::Scalar("bool"),
                    "is_int" | "is_integer" | "is_long" => Predicate::Scalar("int"),
                    "is_float" | "is_double" => Predicate::Scalar("float"),
                    "is_string" => Predicate::Scalar("string"),
                    "is_array" => Predicate::Scalar("array"),
                    "is_object" => Predicate::Scalar("object"),
                    "is_resource" => Predicate::Scalar("resource"),
                    "is_scalar" => Predicate::ScalarValue,
                    "is_numeric" => Predicate::Numeric,
                    "is_iterable" => Predicate::Iterable,
                    "is_countable" => Predicate::Countable,
                    _ => return None,
                };
                let [value] = arguments_by_name(args, [b"value"])?;
                (value?, predicate)
            }
        };
        let shadow = if candidates.len() > 1 {
            candidates.into_iter().next()
        } else {
            None
        };
        let name = guarded_var(value)?;
        Some((
            name,
            TypeGuard::Builtin(Arc::new(BuiltinGuard { shadow, predicate })),
        ))
    }

    fn receiver_fact(&self, receiver: &[u8], outcome: Option<bool>) -> Option<Arc<ReceiverFact>> {
        let site = self.calls.last()?;
        let super::CallTarget::Method {
            name,
            is_static: false,
            ..
        } = &site.target
        else {
            return None;
        };
        if site.args.iter().any(|arg| arg.unpack) || site.receiver_type == TypeRef::Unknown {
            return None;
        }
        Some(Arc::new(ReceiverFact {
            receiver: bytes_str(receiver).into(),
            call: Arc::new(types::MemberAssertionCall {
                receiver: site.receiver_type.clone(),
                name: name.clone(),
                args: site.return_arguments(),
                outcome,
            }),
            intervening_getters: smallvec::SmallVec::new(),
        }))
    }

    pub(super) fn remember_member_read(
        &mut self,
        expr: &Expr,
        receiver: &Expr,
        member: docblock::AssertedMember,
    ) {
        let Some(fact) = &self.flow_facts[self.scope].member else {
            return;
        };
        if receiver_variable(receiver) != Some(fact.receiver.as_bytes()) {
            return;
        }
        let ty = TypeRef::AssertedMember(Arc::new(types::AssertedMemberValue {
            original: self.infer_value_type(expr),
            call: Arc::clone(&fact.call),
            member,
            intervening_getters: fact.intervening_getters.clone(),
        }));
        self.asserted_reads.insert(expr.span.end, ty);
    }

    pub(super) fn remember_isset_read(&mut self, expr: &Expr, receiver: &Expr) {
        let Some(facts) = &self.flow_facts[self.scope].accesses else {
            return;
        };
        let Some(mut path) = access_path(expr).filter(|path| facts.contains(path)) else {
            return;
        };
        let Some(step) = path.steps.pop() else {
            return;
        };
        let read = self
            .asserted_reads
            .get(&expr.span.end)
            .cloned()
            .unwrap_or_else(|| self.infer_value_type(expr));
        let guard = TypeGuard::IssetAccess(Arc::new(IssetAccess {
            receiver: self.value_type(receiver),
            scope: self.class.as_deref().map(str::to_owned),
            step,
        }));
        self.asserted_reads
            .insert(expr.span.end, types::narrow(read, guard, true));
    }

    pub(super) fn member_call_effect(
        &mut self,
        receiver: &Expr,
        name: Option<&[u8]>,
        zero_args: bool,
    ) {
        let receiver = receiver_variable(receiver);
        if let Some(fact) = &mut self.flow_facts[self.scope].member
            && receiver == Some(fact.receiver.as_bytes())
            && let Some(name) = name.filter(|_| zero_args)
        {
            if !fact
                .intervening_getters
                .iter()
                .any(|getter| getter.as_bytes().eq_ignore_ascii_case(name))
            {
                if fact.intervening_getters.len() == 4 {
                    self.flow_facts[self.scope].member = None;
                } else {
                    Arc::make_mut(fact)
                        .intervening_getters
                        .push(bytes_str(name).to_ascii_lowercase());
                }
            }
        } else {
            self.flow_facts[self.scope].member = None;
        }
    }

    pub(super) fn member_write_effect(&mut self, target: &Expr) {
        // A write through another object can still modify this receiver.
        let facts = &mut self.flow_facts[self.scope];
        let Some(name) = receiver_variable(target)
            .filter(|_| !self.scopes_with_references.contains(&self.scope))
        else {
            *facts = FlowFacts::default();
            return;
        };
        if facts
            .member
            .as_ref()
            .is_some_and(|fact| name == fact.receiver.as_bytes())
        {
            facts.member = None;
        }
        let touches = |path: &AccessPath| {
            path.root.as_bytes() == name || path.steps.iter().any(|step| {
                matches!(step, AccessStep::VariableOffset(key) if key.as_bytes() == name)
            })
        };
        if let Some(accesses) = &mut facts.accesses
            && accesses.iter().any(touches)
        {
            Arc::make_mut(accesses).retain(|path| !touches(path));
            if accesses.is_empty() {
                facts.accesses = None;
            }
        }
    }
}

fn access_path(expr: &Expr) -> Option<AccessPath> {
    fn collect(expr: &Expr, steps: &mut Vec<AccessStep>) -> Option<String> {
        match &ungroup(expr).kind {
            ExprKind::Var(name) => Some(bytes_str(name)),
            ExprKind::Dim(base, Some(key)) => {
                let step = match &ungroup(key).kind {
                    ExprKind::Str(text) => {
                        AccessStep::Offset(std::str::from_utf8(text).ok()?.to_owned())
                    }
                    ExprKind::Var(name) => AccessStep::VariableOffset(bytes_str(name)),
                    _ => match constant_literal(key)? {
                        ConstantLiteral::Integer(value) => AccessStep::Offset(value.to_string()),
                        _ => return None,
                    },
                };
                let root = collect(base, steps)?;
                steps.push(step);
                Some(root)
            }
            ExprKind::Prop(base, MemberName::Ident(name))
            | ExprKind::NullsafeProp(base, MemberName::Ident(name)) => {
                let root = collect(base, steps)?;
                steps.push(AccessStep::Property(bytes_str(name)));
                Some(root)
            }
            _ => None,
        }
    }
    let mut steps = Vec::new();
    let root = collect(expr, &mut steps)?;
    (!steps.is_empty()).then_some(AccessPath { root, steps })
}

fn receiver_variable(expr: &Expr) -> Option<&[u8]> {
    match &expr.kind {
        ExprKind::Var(name) => Some(name),
        ExprKind::Parenthesized(inner) => receiver_variable(inner),
        _ => None,
    }
}

fn direct_method_receiver(expr: &Expr) -> Option<&[u8]> {
    match &expr.kind {
        ExprKind::MethodCall(receiver, MemberName::Ident(_), Some(_)) => {
            receiver_variable(receiver)
        }
        ExprKind::Parenthesized(inner) => direct_method_receiver(inner),
        _ => None,
    }
}

fn ungroup(mut expr: &Expr) -> &Expr {
    while let ExprKind::Parenthesized(inner) = &expr.kind {
        expr = inner;
    }
    expr
}

fn arguments_by_name<'a, const N: usize>(
    args: &'a [Arg],
    names: [&[u8]; N],
) -> Option<[Option<&'a Expr>; N]> {
    let mut sorted = [None; N];
    let mut named = false;
    for (position, arg) in args.iter().enumerate() {
        if arg.unpack {
            return None;
        }
        let slot = if let Some(name) = arg.name.as_deref() {
            named = true;
            names.iter().position(|candidate| *candidate == name)?
        } else if named || position >= N {
            return None;
        } else {
            position
        };
        if sorted[slot].replace(&arg.value).is_some() {
            return None;
        }
    }
    Some(sorted)
}

fn is_direct_call(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Call(callee, Some(_)) => matches!(callee.kind, ExprKind::Name(_)),
        ExprKind::MethodCall(_, MemberName::Ident(_), Some(_))
        | ExprKind::StaticCall(_, MemberName::Ident(_), Some(_)) => true,
        _ => false,
    }
}

fn apply_guard(
    yes: &mut FlowPath,
    no: &mut FlowPath,
    name: String,
    value: FlowValue,
    predicate: TypeGuard,
    positive: bool,
) {
    no.state.insert(
        name.clone(),
        FlowValue {
            ty: types::narrow(value.ty.clone(), predicate.clone(), !positive),
            callback: value.callback.clone(),
        },
    );
    yes.state.insert(
        name,
        FlowValue {
            ty: types::narrow(value.ty, predicate, positive),
            callback: value.callback,
        },
    );
}

pub(super) fn literal_truthiness(expr: &Expr) -> Option<bool> {
    match &expr.kind {
        ExprKind::Str(value) => return Some(!value.is_empty() && value != b"0"),
        ExprKind::Parenthesized(inner) => return literal_truthiness(inner),
        _ => {}
    }
    constant_literal(expr).map(|value| match value {
        ConstantLiteral::Integer(n) => n != 0,
        ConstantLiteral::String(text) => !text.is_empty() && text.as_ref() != "0",
        ConstantLiteral::True => true,
        ConstantLiteral::False | ConstantLiteral::Null => false,
    })
}

fn expression_exits(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Throw(_) | ExprKind::Exit(_) => true,
        ExprKind::Call(..) if exit_arguments(expr).is_some() => true,
        ExprKind::Parenthesized(inner) | ExprKind::Silence(inner) | ExprKind::Unary(_, inner) => {
            expression_exits(inner)
        }
        ExprKind::Conditional(cond, yes, no) => {
            expression_exits(cond)
                || (yes.as_deref().is_some_and(expression_exits) && expression_exits(no))
        }
        ExprKind::And(left, right) => {
            expression_exits(left)
                || (literal_truthiness(left) == Some(true) && expression_exits(right))
        }
        ExprKind::Or(left, right) => {
            expression_exits(left)
                || (literal_truthiness(left) == Some(false) && expression_exits(right))
        }
        ExprKind::Coalesce(left, right) => {
            expression_exits(left)
                || (constant_literal(left) == Some(ConstantLiteral::Null)
                    && expression_exits(right))
        }
        _ => false,
    }
}

fn expression_may_exit(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Throw(_) | ExprKind::Exit(_) => true,
        ExprKind::Call(..) if exit_arguments(expr).is_some() => true,
        ExprKind::Parenthesized(inner) | ExprKind::Silence(inner) | ExprKind::Unary(_, inner) => {
            expression_may_exit(inner)
        }
        ExprKind::Conditional(cond, yes, no) => {
            expression_may_exit(cond)
                || yes.as_deref().is_some_and(expression_may_exit)
                || expression_may_exit(no)
        }
        ExprKind::And(left, right)
        | ExprKind::Or(left, right)
        | ExprKind::Coalesce(left, right) => {
            expression_may_exit(left) || expression_may_exit(right)
        }
        _ => false,
    }
}

fn merge_value(left: FlowValue, right: FlowValue) -> FlowValue {
    FlowValue {
        ty: types::join_flow_types(left.ty, right.ty),
        callback: merge_callables(left.callback, right.callback),
    }
}

fn merge_callables(
    left: Option<Arc<types::CallbackResult>>,
    right: Option<Arc<types::CallbackResult>>,
) -> Option<Arc<types::CallbackResult>> {
    if left == right {
        return left;
    }
    let (left, right) = (left?, right?);
    types::CallbackResult::combine_callable_values([Some(left), Some(right)])
}

fn guarded_var(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::Var(name) if name != b"this" => Some(super::bytes_str(name)),
        ExprKind::Parenthesized(inner) => guarded_var(inner),
        ExprKind::Assign(target, _) if matches!(target.kind, ExprKind::Var(_)) => {
            guarded_var(target)
        }
        _ => None,
    }
}

fn exits_block(body: &[Stmt]) -> bool {
    body.iter().any(|stmt| match &stmt.kind {
        StmtKind::Return(_) | StmtKind::Break(_) | StmtKind::Continue(_) => true,
        StmtKind::Expr(expr) => expression_exits(expr),
        StmtKind::Block(body) => exits_block(body),
        StmtKind::If {
            branches,
            else_body,
        } => {
            else_body.as_deref().is_some_and(exits_block)
                && branches.iter().all(|branch| exits_block(&branch.body))
        }
        _ => false,
    })
}

fn join_factory_arrays(joined: &mut Option<super::FactoryArrays>, path: super::FactoryArrays) {
    if let Some(joined) = joined {
        // Parameter binding depends on the order, names and callable values.
        joined.retain(|name, value| path.get(name) == Some(value));
    } else {
        *joined = Some(path);
    }
}

#[derive(Clone, Copy, Default)]
struct ReturnPaths {
    falls_through: bool,
    may_throw: bool,
    breaks: u64,
    continues: u64,
}

impl ReturnPaths {
    fn add_exits(&mut self, other: Self) {
        self.may_throw |= other.may_throw;
        self.breaks |= other.breaks;
        self.continues |= other.continues;
    }

    fn add_alternative(&mut self, other: Self) {
        self.falls_through |= other.falls_through;
        self.add_exits(other);
    }

    fn leave_structure(&mut self) {
        // Bit zero belongs to the immediate loop or switch.
        self.breaks >>= 1;
        self.continues >>= 1;
    }
}

/// Collects reachable returns and reports whether control can reach the end.
/// A missing result means this block needs a control-flow model we do not have.
pub(super) fn body_return_paths(body: &[Stmt], returns: &mut Vec<u32>) -> Option<bool> {
    let paths = return_paths(body, returns)?;
    (paths.breaks == 0 && paths.continues == 0).then_some(paths.falls_through)
}

pub(super) fn block_may_throw(body: &[Stmt]) -> Option<bool> {
    return_paths(body, &mut Vec::new()).map(|paths| paths.may_throw)
}

fn return_paths(body: &[Stmt], returns: &mut Vec<u32>) -> Option<ReturnPaths> {
    let mut result = ReturnPaths {
        falls_through: true,
        ..ReturnPaths::default()
    };
    for stmt in body {
        let paths = match &stmt.kind {
            StmtKind::Return(value) => {
                if !value.as_ref().is_some_and(expression_exits) {
                    returns.push(stmt.span.start);
                }
                ReturnPaths {
                    falls_through: false,
                    may_throw: value.as_ref().is_some_and(expression_may_throw),
                    ..ReturnPaths::default()
                }
            }
            StmtKind::Expr(expr) => ReturnPaths {
                falls_through: !expression_exits(expr),
                may_throw: expression_may_throw(expr),
                ..ReturnPaths::default()
            },
            StmtKind::Block(body) | StmtKind::Declare(_, Some(body)) => {
                return_paths(body, returns)?
            }
            StmtKind::If {
                branches,
                else_body,
            } => conditional_return_paths(branches, else_body.as_deref(), returns)?,
            StmtKind::Try {
                body,
                catches,
                finally,
            } => try_return_paths(body, catches, finally.as_deref(), returns)?,
            StmtKind::While(cond, body) => {
                pre_test_loop(std::slice::from_ref(cond), &[], body, returns)?
            }
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => {
                let (runs, may_throw) = expression_list_paths(init);
                let mut paths = if runs {
                    pre_test_loop(cond, step, body, returns)?
                } else {
                    ReturnPaths::default()
                };
                paths.may_throw |= may_throw;
                paths
            }
            StmtKind::DoWhile(body, cond) => {
                let mut paths = return_paths(body, returns)?;
                let tests_condition = paths.falls_through || paths.continues & 1 != 0;
                paths.may_throw |= tests_condition && expression_may_throw(cond);
                paths.falls_through = paths.breaks & 1 != 0
                    || (tests_condition
                        && !expression_exits(cond)
                        && literal_truthiness(cond) != Some(true));
                paths.leave_structure();
                paths
            }
            StmtKind::Foreach { subject, body, .. } => {
                let runs = !expression_exits(subject);
                let empty =
                    matches!(&subject.kind, ExprKind::Array(_, entries) if entries.is_empty());
                let mut paths = if runs && !empty {
                    return_paths(body, returns)?
                } else {
                    ReturnPaths::default()
                };
                // Iteration can finish without entering the body, and an
                // iterator can invoke user code as it advances.
                paths.falls_through = runs;
                paths.may_throw |= expression_may_throw(subject) || (runs && !empty);
                paths.leave_structure();
                paths
            }
            StmtKind::Switch(subject, cases) => switch_return_paths(subject, cases, returns)?,
            StmtKind::Break(level) => ReturnPaths {
                breaks: jump_depth(level.as_ref())?,
                ..ReturnPaths::default()
            },
            StmtKind::Continue(level) => ReturnPaths {
                continues: jump_depth(level.as_ref())?,
                ..ReturnPaths::default()
            },
            StmtKind::Goto(_) | StmtKind::Label(_) => return None,
            // Statements with evaluated expressions can call into PHP code,
            // including error handlers. Declarations themselves do not.
            _ => ReturnPaths {
                falls_through: true,
                may_throw: !matches!(stmt.kind, StmtKind::Nop | StmtKind::Function(_)),
                ..ReturnPaths::default()
            },
        };
        result.add_exits(paths);
        if !paths.falls_through {
            result.falls_through = false;
            break;
        }
    }
    Some(result)
}

pub(super) fn jump_depth(level: Option<&Expr>) -> Option<u64> {
    match level {
        None => Some(1),
        Some(expr) => match constant_literal(expr)? {
            ConstantLiteral::Integer(level @ 1..=64) => Some(1u64 << (level - 1)),
            _ => None,
        },
    }
}

fn expression_list_paths(expressions: &[Expr]) -> (bool, bool) {
    let mut may_throw = false;
    for expr in expressions {
        may_throw |= expression_may_throw(expr);
        if expression_exits(expr) {
            return (false, may_throw);
        }
    }
    (true, may_throw)
}

fn pre_test_loop(
    conditions: &[Expr],
    step: &[Expr],
    body: &[Stmt],
    returns: &mut Vec<u32>,
) -> Option<ReturnPaths> {
    let (tests, may_throw) = expression_list_paths(conditions);
    let truth = conditions.last().map_or(Some(true), literal_truthiness);
    if !tests || truth == Some(false) {
        return Some(ReturnPaths {
            falls_through: tests,
            may_throw,
            ..ReturnPaths::default()
        });
    }
    let mut paths = return_paths(body, returns)?;
    if paths.falls_through || paths.continues & 1 != 0 {
        paths.may_throw |= expression_list_paths(step).1;
    }
    paths.may_throw |= may_throw;
    paths.falls_through = truth != Some(true) || paths.breaks & 1 != 0;
    paths.leave_structure();
    Some(paths)
}

fn switch_return_paths(
    subject: &Expr,
    cases: &[php_ast::SwitchCase],
    returns: &mut Vec<u32>,
) -> Option<ReturnPaths> {
    let mut result = ReturnPaths {
        may_throw: expression_may_throw(subject),
        ..ReturnPaths::default()
    };
    if expression_exits(subject) {
        return Some(result);
    }
    let mut default = false;
    let mut last_falls_through = true;
    for case in cases {
        default |= case.cond.is_none();
        result.may_throw |= case.cond.as_ref().is_some_and(expression_may_throw);
        let paths = return_paths(&case.body, returns)?;
        last_falls_through = paths.falls_through;
        result.add_exits(paths);
    }
    // A case can fall into its successor, including a default before other
    // cases. Only the final case can run off the end of the switch.
    result.falls_through =
        !default || last_falls_through || (result.breaks | result.continues) & 1 != 0;
    result.leave_structure();
    Some(result)
}

fn conditional_return_paths(
    branches: &[IfBranch],
    else_body: Option<&[Stmt]>,
    returns: &mut Vec<u32>,
) -> Option<ReturnPaths> {
    let mut result = ReturnPaths::default();
    for branch in branches {
        result.may_throw |= expression_may_throw(&branch.cond);
        if expression_exits(&branch.cond) {
            return Some(result);
        }
        let truth = literal_truthiness(&branch.cond);
        if truth != Some(false) {
            result.add_alternative(return_paths(&branch.body, returns)?);
        }
        if truth == Some(true) {
            return Some(result);
        }
    }
    result.add_alternative(return_paths(else_body.unwrap_or_default(), returns)?);
    Some(result)
}

fn try_return_paths(
    body: &[Stmt],
    catches: &[php_ast::CatchClause],
    finally: Option<&[Stmt]>,
    returns: &mut Vec<u32>,
) -> Option<ReturnPaths> {
    let first = returns.len();
    let mut result = return_paths(body, returns)?;
    if result.may_throw {
        for catch in catches {
            result.add_alternative(return_paths(&catch.body, returns)?);
        }
    }
    if let Some(finally) = finally
        && (result.falls_through
            || result.may_throw
            || (result.breaks | result.continues) != 0
            || returns.len() > first)
    {
        let mut final_returns = Vec::new();
        let paths = return_paths(finally, &mut final_returns)?;
        // PHP rejects break or continue out of a finally block.
        if (paths.breaks | paths.continues) != 0 {
            return None;
        }
        if !paths.falls_through {
            // A finally that always exits replaces every pending return.
            returns.truncate(first);
            result = ReturnPaths::default();
        }
        returns.extend(final_returns);
        result.falls_through &= paths.falls_through;
        result.add_exits(paths);
    }
    Some(result)
}

fn expression_may_throw(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Exit(value) => value.as_deref().is_some_and(expression_may_throw),
        ExprKind::Call(..) if let Some(args) = exit_arguments(expr) => match args {
            [] => false,
            [arg] if !arg.unpack && arg.name.is_none() => {
                !matches!(arg.value.kind, ExprKind::Int(_) | ExprKind::Str(_))
            }
            _ => true,
        },
        ExprKind::Parenthesized(inner) | ExprKind::Silence(inner) => expression_may_throw(inner),
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) => false,
        _ => constant_literal(expr).is_none(),
    }
}

pub(super) fn exit_arguments(expr: &Expr) -> Option<&[Arg]> {
    // The PHP 8.4+ parser represents the exit and die keywords as calls to
    // the fully qualified builtin. A first-class callable has no arguments.
    let ExprKind::Call(callee, Some(args)) = &expr.kind else {
        return None;
    };
    let ExprKind::Name(name) = &callee.kind else {
        return None;
    };
    (name.kind == php_ast::NameKind::FullyQualified
        && (name.text.eq_ignore_ascii_case(b"exit") || name.text.eq_ignore_ascii_case(b"die")))
    .then_some(args.as_slice())
}
