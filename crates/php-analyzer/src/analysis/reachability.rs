//! Open-buffer control-flow checks whose call targets resolve in the live index.

use php_ast::Span;

use super::index::WorkspaceIndex;
use super::methods::{self, MethodDeclaration, MethodLookup};
use super::types::{self, CallbackResult, ConstantLiteral, TypeRef, declares_never};
use super::{CallSite, CallTarget, FileAnalysis};

#[derive(Clone)]
pub(crate) enum ExitCheck {
    Always,
    Call(Span),
    Any(Vec<Self>),
    All(Vec<Self>),
}

#[derive(Clone)]
pub(crate) struct ExitRegion {
    pub check: ExitCheck,
    pub span: Span,
}

impl ExitCheck {
    pub(super) fn any(mut checks: Vec<Self>) -> Option<Self> {
        match checks.len() {
            0 => None,
            1 => checks.pop(),
            _ => Some(Self::Any(checks)),
        }
    }

    pub(super) fn all(mut checks: Vec<Self>) -> Option<Self> {
        match checks.len() {
            0 => None,
            1 => checks.pop(),
            _ => Some(Self::All(checks)),
        }
    }

    fn exits(&self, call: &impl Fn(Span) -> bool) -> bool {
        match self {
            Self::Always => true,
            Self::Call(span) => call(*span),
            Self::Any(checks) => checks.iter().any(|check| check.exits(call)),
            Self::All(checks) => checks.iter().all(|check| check.exits(call)),
        }
    }
}

pub(crate) fn unreachable(index: &WorkspaceIndex, analysis: &FileAnalysis) -> Vec<Span> {
    let exits = |span| exit_at(index, analysis, span) == Some(true);
    let mut spans: Vec<_> = analysis
        .exit_regions
        .iter()
        .filter_map(|region| region.check.exits(&exits).then_some(region.span))
        .collect();
    spans.sort_unstable_by_key(|span| (span.start, std::cmp::Reverse(span.end)));
    let mut covered = 0;
    spans.retain(|span| {
        let visible = span.end > covered;
        covered = covered.max(span.end);
        visible
    });
    spans
}

/// Unknown callees cannot prove that a path reaches its closing brace.
pub(crate) fn may_stop_before_end(
    index: &WorkspaceIndex,
    analysis: &FileAnalysis,
    stop: &ExitCheck,
) -> bool {
    stop.exits(&|span| exit_at(index, analysis, span) != Some(false))
}

fn exit_at(index: &WorkspaceIndex, analysis: &FileAnalysis, span: Span) -> Option<bool> {
    let position =
        analysis
            .positions
            .calls
            .exact(&analysis.calls, span, |call| call.span, |_| true)?;
    call_exits(index, analysis, &analysis.calls[position])
}

fn call_exits(index: &WorkspaceIndex, analysis: &FileAnalysis, call: &CallSite) -> Option<bool> {
    if call.is_nullsafe || call.continues_nullsafe {
        return None;
    }
    match &call.target {
        CallTarget::Function(name) => function_exits(
            index,
            &analysis.contexts[call.ctx as usize].function_candidates(name),
            call,
        ),
        CallTarget::Method {
            name, is_static, ..
        } => method_exits(index, &call.receiver_type, name, *is_static, call),
        CallTarget::Callable(target) => callable_exits(index, target, call),
        CallTarget::Constructor { class } => (!index.class_decls(class).is_empty()
            || index.builtins.class(class).is_some())
        .then_some(false),
        CallTarget::AnonymousConstructor { .. } => Some(false),
    }
}

fn callable_exits(
    index: &WorkspaceIndex,
    target: &CallbackResult,
    call: &CallSite,
) -> Option<bool> {
    let target = target.resolve_call_target(index)?;
    match target.as_ref() {
        CallbackResult::FunctionCallable { candidates, .. } => {
            function_exits(index, candidates, call)
        }
        CallbackResult::MethodCallable {
            receiver,
            name,
            method_static,
            ..
        } => method_exits(index, receiver, name, *method_static, call),
        CallbackResult::ClosureCallable { signature, .. } => {
            declares_never(signature.return_type.as_deref()).then_some(true)
        }
        CallbackResult::Branches(branches) => {
            let mut exits = (!branches.is_empty()).then_some(true);
            for branch in branches.iter() {
                match callable_exits(index, branch, call) {
                    Some(false) => return Some(false),
                    Some(true) => {}
                    None => exits = None,
                }
            }
            exits
        }
        _ => None,
    }
}

fn function_exits(index: &WorkspaceIndex, candidates: &[String], call: &CallSite) -> Option<bool> {
    for candidate in candidates {
        let declarations = index.function_decls(candidate);
        if let [location] = declarations.as_slice()
            && let Some(decl) = index.decl(location)
        {
            return Some(
                declares_never(decl.return_type.as_deref())
                    || matches_exit_point(index, candidate, call, |i| {
                        decl.params.get(i).map(|p| p.name.as_str())
                    }),
            );
        }
        if !declarations.is_empty() {
            return None;
        }
        if let Some(function) = index.builtins.function(candidate) {
            return Some(
                declares_never(function.return_type)
                    || matches_exit_point(index, candidate, call, |i| {
                        function.params.get(i).map(|p| p.name)
                    }),
            );
        }
    }
    None
}

fn method_exits(
    index: &WorkspaceIndex,
    receiver: &TypeRef,
    name: &str,
    is_static: bool,
    call: &CallSite,
) -> Option<bool> {
    let receiver = types::resolve_value(index, receiver);
    let mut exits = Some(true);
    for alternative in receiver.alternatives() {
        let Some(class) = types::class_of(alternative) else {
            exits = None;
            continue;
        };
        let invoked = format!("{class}::{name}");
        let alternative_exits = match methods::lookup(index, &class, name) {
            MethodLookup::Found(owner, MethodDeclaration::Project(file, ordinal), _) => {
                let decl = &file.decls[ordinal];
                let modifiers = || {
                    decl.detail
                        .split_whitespace()
                        .take_while(|word| *word != "function")
                };
                if modifiers().any(|word| matches!(word, "private" | "protected"))
                    && call
                        .enclosing_class
                        .as_deref()
                        .is_none_or(|scope| !scope.eq_ignore_ascii_case(&owner))
                {
                    exits = None;
                    continue;
                }
                if is_static && !modifiers().any(|modifier| modifier == "static") {
                    exits = None;
                    continue;
                }
                let parameter = |i: usize| decl.params.get(i).map(|p| p.name.as_str());
                Some(
                    declares_never(decl.return_type.as_deref())
                        || matches_exit_point(index, &invoked, call, parameter)
                        || (!invoked.eq_ignore_ascii_case(&decl.fqn)
                            && matches_exit_point(index, &decl.fqn, call, parameter)),
                )
            }
            MethodLookup::Found(owner, MethodDeclaration::Builtin(member), _)
                if !is_static || member.is_static =>
            {
                let declared = format!("{owner}::{}", member.name);
                let parameter = |i: usize| member.params.get(i).map(|p| p.name);
                Some(
                    declares_never(member.return_type)
                        || matches_exit_point(index, &invoked, call, parameter)
                        || (!invoked.eq_ignore_ascii_case(&declared)
                            && matches_exit_point(index, &declared, call, parameter)),
                )
            }
            _ => None,
        };
        match alternative_exits {
            Some(false) => return Some(false),
            Some(true) => {}
            None => exits = None,
        }
    }
    exits
}

fn matches_exit_point<'a>(
    index: &WorkspaceIndex,
    target: &str,
    call: &CallSite,
    parameter: impl Fn(usize) -> Option<&'a str>,
) -> bool {
    index.exit_points(target).any(|rule| {
        rule.arguments
            .iter()
            .enumerate()
            .all(|(position, expected)| {
                let Some(expected) = expected.literal(index) else {
                    return false;
                };
                let Some((written, argument)) = call
                    .args
                    .iter()
                    .take_while(|arg| !arg.unpack)
                    .enumerate()
                    .find(|(i, arg)| {
                        arg.name
                            .as_deref()
                            .map_or(*i == position, |name| parameter(position) == Some(name))
                    })
                else {
                    return false;
                };
                let literal = call
                    .argument_strings
                    .as_ref()
                    .and_then(|strings| strings.at(written))
                    .cloned()
                    .map(ConstantLiteral::String);
                let actual = literal.or_else(|| {
                    Some(match &argument.ty {
                        TypeRef::IntegerArgument(value) => ConstantLiteral::Integer(*value),
                        TypeRef::ClassString(class) => {
                            ConstantLiteral::String(class.as_str().into())
                        }
                        TypeRef::Constant(reference) => reference.literal(index)?,
                        TypeRef::Scalar("true") => ConstantLiteral::True,
                        TypeRef::Scalar("false") => ConstantLiteral::False,
                        TypeRef::Scalar("null") => ConstantLiteral::Null,
                        _ => return None,
                    })
                });
                actual == Some(expected)
            })
    })
}
