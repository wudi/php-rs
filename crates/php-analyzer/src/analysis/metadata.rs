//! Static contracts from workspace metadata files.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use php_ast::{Arg, Expr, ExprKind, MemberName, Stmt, StmtKind};

use super::index::WorkspaceIndex;
use super::resolve::{NsContext, name_text};
use super::types::{ConstantLiteral, ConstantReference};

pub(crate) fn is_metadata_file(path: &Path) -> bool {
    path.components()
        .any(|part| part.as_os_str() == ".phpstorm.meta.php")
}

#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq)]
pub(crate) struct ReturnOverride {
    pub target: String,
    pub position: usize,
    pub rule: ReturnRule,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq)]
pub(crate) enum ReturnRule {
    Type,
    ElementType,
    Map(ReturnMap),
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReturnMap {
    literals: BTreeMap<String, String>,
    constants: BTreeMap<ConstantReference, String>,
}

impl ReturnMap {
    pub(super) fn pattern(&self, index: &WorkspaceIndex, argument: Option<&str>) -> Option<&str> {
        let fallback = self.literals.get("").map(String::as_str);
        let Some(argument) = argument else {
            return fallback.filter(|_| self.literals.len() == 1 && self.constants.is_empty());
        };
        let mut selected = self
            .literals
            .get(argument)
            .map(String::as_str)
            .filter(|_| !argument.is_empty());
        for (reference, pattern) in &self.constants {
            let value = reference.literal(index)?;
            if value.map_key().as_ref() != argument {
                continue;
            }
            if selected.is_some_and(|previous| previous != pattern) {
                return None;
            }
            selected = Some(pattern);
        }
        selected.or(fallback)
    }
}

fn symbolic_key(expr: &Expr, context: &NsContext) -> Option<ConstantReference> {
    match &expr.kind {
        ExprKind::Const(name) => Some(ConstantReference::Global(context.const_candidates(name))),
        ExprKind::ClassConst(class, MemberName::Ident(member)) => {
            let ExprKind::Name(class) = &class.kind else {
                return None;
            };
            Some(ConstantReference::Class {
                class: context.class_name(class),
                name: std::str::from_utf8(member).ok()?.to_owned(),
                scope: None,
            })
        }
        ExprKind::Parenthesized(expr) => symbolic_key(expr, context),
        _ => None,
    }
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
pub(crate) struct Metadata {
    pub return_overrides: Vec<ReturnOverride>,
    pub expected_arguments: Vec<ExpectedArguments>,
    pub expected_return_values: Vec<ExpectedReturnValues>,
    pub exit_points: Vec<ExitPoint>,
    pub argument_sets: Vec<ArgumentSet>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct ExpectedArguments {
    pub target: String,
    pub position: usize,
    pub values: Vec<ArgumentValue>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct ExpectedReturnValues {
    pub target: String,
    pub values: Vec<ArgumentValue>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct ExitPoint {
    pub target: String,
    pub arguments: Vec<ExitArgument>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum ExitArgument {
    Literal(ConstantLiteral),
    Constant(ConstantReference),
}

impl ExitArgument {
    pub(super) fn literal(&self, index: &WorkspaceIndex) -> Option<ConstantLiteral> {
        match self {
            Self::Literal(value) => Some(value.clone()),
            Self::Constant(reference) => reference.literal(index),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct ArgumentSet {
    pub name: Arc<str>,
    pub values: Vec<ArgumentValue>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum ArgumentValue {
    String(Arc<str>),
    Expression(String),
    Set(Arc<str>),
}

#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq)]
pub(crate) struct ArgumentString(
    usize,
    #[serde(with = "super::index::disk_cache::shared_arc")] Arc<str>,
);

#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq)]
pub(crate) enum LiteralArguments {
    Single(ArgumentString),
    Multiple(Box<[ArgumentString]>),
}

impl LiteralArguments {
    pub(super) fn at(&self, position: usize) -> Option<&Arc<str>> {
        let values = match self {
            Self::Single(value) => std::slice::from_ref(value),
            Self::Multiple(values) => values,
        };
        values
            .iter()
            .find(|value| value.0 == position)
            .map(|value| &value.1)
    }
}

pub(crate) type ArgumentStrings = Option<Arc<LiteralArguments>>;

pub(crate) fn argument_strings(
    strings: impl Iterator<Item = (usize, Arc<str>)>,
) -> ArgumentStrings {
    let mut strings = strings.map(|(position, value)| ArgumentString(position, value));
    let first = strings.next()?;
    let values = match strings.next() {
        Some(second) => {
            LiteralArguments::Multiple([first, second].into_iter().chain(strings).collect())
        }
        None => LiteralArguments::Single(first),
    };
    Some(Arc::new(values))
}

pub(crate) fn literal_string(expr: &Expr) -> Option<Arc<str>> {
    literal_text(expr).map(Into::into)
}

pub(super) fn literal_text(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Str(value) if value.len() <= 1024 => std::str::from_utf8(value).ok(),
        ExprKind::Parenthesized(expr) => literal_text(expr),
        _ => None,
    }
}

pub(super) fn collect(program: &[Stmt]) -> Metadata {
    let mut metadata = Metadata::default();
    let mut active = false;
    let mut context = NsContext::new("PHPSTORM_META".to_owned());
    for stmt in program {
        match &stmt.kind {
            StmtKind::Namespace { name, body } => {
                active = name
                    .as_ref()
                    .is_some_and(|name| name_text(name).eq_ignore_ascii_case("PHPSTORM_META"));
                context = NsContext::new("PHPSTORM_META".to_owned());
                if active && let Some(body) = body {
                    for stmt in body {
                        directive(stmt, &mut context, &mut metadata);
                    }
                    active = false;
                }
            }
            _ if active => directive(stmt, &mut context, &mut metadata),
            _ => {}
        }
    }
    metadata
}

fn directive(stmt: &Stmt, context: &mut NsContext, metadata: &mut Metadata) {
    match &stmt.kind {
        StmtKind::Use(items) => {
            for item in items {
                let alias = item
                    .alias
                    .as_deref()
                    .and_then(|name| std::str::from_utf8(name).ok());
                context.add_import(item.kind, name_text(&item.name).to_owned(), alias);
            }
        }
        StmtKind::Expr(expr) => {
            let Some((name, args)) = named_call(expr) else {
                return;
            };
            match name.to_ascii_lowercase().as_str() {
                "override" => metadata
                    .return_overrides
                    .extend(return_override(args, context)),
                "expectedarguments" => metadata
                    .expected_arguments
                    .extend(expected_arguments(args, context)),
                "expectedreturnvalues" => metadata
                    .expected_return_values
                    .extend(expected_return_values(args, context)),
                "exitpoint" => metadata.exit_points.extend(exit_point(args, context)),
                "registerargumentsset" => {
                    metadata.argument_sets.extend(argument_set(args, context))
                }
                _ => {}
            }
        }
        _ => {}
    }
}

fn positional(args: &[Arg]) -> bool {
    args.iter().all(|arg| arg.name.is_none() && !arg.unpack)
}

fn named_call(expr: &Expr) -> Option<(&str, &[Arg])> {
    let ExprKind::Call(callee, Some(args)) = &expr.kind else {
        return None;
    };
    let ExprKind::Name(name) = &callee.kind else {
        return None;
    };
    positional(args).then_some((name_text(name), args.as_slice()))
}

fn argument_index(expr: &Expr) -> Option<usize> {
    let ExprKind::Int(index) = expr.kind else {
        return None;
    };
    usize::try_from(index).ok()
}

fn class_constant(expr: &Expr, context: &NsContext) -> Option<String> {
    let ExprKind::ClassConst(class, MemberName::Ident(member)) = &expr.kind else {
        return None;
    };
    let ExprKind::Name(class) = &class.kind else {
        return None;
    };
    member
        .eq_ignore_ascii_case(b"class")
        .then(|| context.class_name(class))
}

fn directive_target<'a>(subject: &'a Expr, context: &NsContext) -> Option<(String, &'a [Arg])> {
    let (target, args) = match &subject.kind {
        ExprKind::Call(callee, Some(args)) => {
            let ExprKind::Name(name) = &callee.kind else {
                return None;
            };
            (context.function_candidates(name).pop()?, args)
        }
        ExprKind::StaticCall(class, MemberName::Ident(method), Some(args)) => {
            let ExprKind::Name(class) = &class.kind else {
                return None;
            };
            (
                format!(
                    "{}::{}",
                    context.class_name(class),
                    std::str::from_utf8(method).ok()?
                ),
                args,
            )
        }
        _ => return None,
    };
    positional(args).then(|| (target.to_lowercase(), args.as_slice()))
}

fn exit_point(args: &[Arg], context: &NsContext) -> Option<ExitPoint> {
    let [subject] = args else { return None };
    let (target, arguments) = directive_target(&subject.value, context)?;
    let arguments = arguments
        .iter()
        .map(|arg| {
            let expr = &arg.value;
            let literal = literal_string(expr)
                .map(ConstantLiteral::String)
                .or_else(|| {
                    class_constant(expr, context).map(|name| ConstantLiteral::String(name.into()))
                })
                .or_else(|| super::symbols::constant_literal(expr));
            literal
                .map(ExitArgument::Literal)
                .or_else(|| symbolic_key(expr, context).map(ExitArgument::Constant))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(ExitPoint { target, arguments })
}

fn expected_arguments(args: &[Arg], context: &NsContext) -> Option<ExpectedArguments> {
    let [subject, position, values @ ..] = args else {
        return None;
    };
    let (target, _) = directive_target(&subject.value, context)?;
    let position = argument_index(&position.value)?;
    let values = argument_values(values, context, true);
    (!values.is_empty()).then_some(ExpectedArguments {
        target,
        position,
        values,
    })
}

fn expected_return_values(args: &[Arg], context: &NsContext) -> Option<ExpectedReturnValues> {
    let [subject, values @ ..] = args else {
        return None;
    };
    let (target, _) = directive_target(&subject.value, context)?;
    let values = argument_values(values, context, true);
    (!values.is_empty()).then_some(ExpectedReturnValues { target, values })
}

fn argument_set(args: &[Arg], context: &NsContext) -> Option<ArgumentSet> {
    let [name, values @ ..] = args else {
        return None;
    };
    let name = literal_string(&name.value)?;
    let values = argument_values(values, context, false);
    (!values.is_empty()).then_some(ArgumentSet { name, values })
}

fn argument_values(args: &[Arg], context: &NsContext, allow_sets: bool) -> Vec<ArgumentValue> {
    let mut values = Vec::new();
    // The directive uses | to list flags. Keep each operand as a separate suggestion.
    let mut pending: Vec<&Expr> = args.iter().rev().map(|arg| &arg.value).collect();
    while let Some(expr) = pending.pop() {
        match &expr.kind {
            ExprKind::Binary(php_ast::BinOp::BitOr, left, right) => {
                pending.extend([right.as_ref(), left.as_ref()]);
                continue;
            }
            ExprKind::Parenthesized(inner) => {
                pending.push(inner);
                continue;
            }
            _ => {}
        }
        if allow_sets
            && let Some((name, [argument])) = named_call(expr)
            && name.eq_ignore_ascii_case("argumentsSet")
            && let Some(set) = literal_string(&argument.value)
        {
            values.push(ArgumentValue::Set(set));
        } else if let Some(value) = literal_string(expr) {
            values.push(ArgumentValue::String(value));
        } else if let Some(value) = argument_expression(expr, context) {
            values.push(ArgumentValue::Expression(value));
        }
    }
    values
}

fn argument_expression(expr: &Expr, context: &NsContext) -> Option<String> {
    if let ExprKind::Int(number) = expr.kind {
        return Some(number.to_string());
    }
    if let ExprKind::Unary(php_ast::UnaryOp::Minus, inner) = &expr.kind
        && let ExprKind::Int(number) = inner.kind
    {
        return Some(format!("-{number}"));
    }
    match symbolic_key(expr, context)? {
        ConstantReference::Global(mut names) => {
            let name = names.pop()?;
            let lower = name.to_ascii_lowercase();
            Some(if matches!(lower.as_str(), "true" | "false" | "null") {
                lower
            } else {
                format!("\\{name}")
            })
        }
        ConstantReference::Class { class, name, .. } => Some(format!("\\{class}::{name}")),
    }
}

fn return_override(args: &[Arg], context: &NsContext) -> Option<ReturnOverride> {
    let [subject, directive] = args else {
        return None;
    };
    let (target, args) = directive_target(&subject.value, context)?;
    if args.len() > 1 {
        return None;
    }
    let (kind, [value]) = named_call(&directive.value)? else {
        return None;
    };
    let (position, rule) = match kind.to_ascii_lowercase().as_str() {
        "type" => (argument_index(&value.value)?, ReturnRule::Type),
        "elementtype" => (argument_index(&value.value)?, ReturnRule::ElementType),
        "map" => {
            let ExprKind::Array(_, items) = &value.value.kind else {
                return None;
            };
            let mut map = ReturnMap::default();
            for item in items {
                let item = item.as_ref()?;
                if item.by_ref || item.unpack {
                    return None;
                }
                let key = item.key.as_ref()?;
                let literal = match key.kind {
                    ExprKind::Int(value) => Some(value.to_string()),
                    _ => literal_string(key)
                        .map(|value| value.to_string())
                        .or_else(|| class_constant(key, context)),
                };
                let value = literal_string(&item.value)
                    .map(|value| value.to_string())
                    .or_else(|| {
                        class_constant(&item.value, context).map(|name| format!("\\{name}"))
                    })?;
                let previous = match literal {
                    Some(key) => map.literals.insert(key, value),
                    None => map.constants.insert(symbolic_key(key, context)?, value),
                };
                if previous.is_some() {
                    return None;
                }
            }
            let position = match args.first() {
                Some(arg) => argument_index(&arg.value)?,
                None => 0,
            };
            (position, ReturnRule::Map(map))
        }
        _ => return None,
    };
    Some(ReturnOverride {
        target,
        position,
        rule,
    })
}
