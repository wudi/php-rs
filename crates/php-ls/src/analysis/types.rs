//! Best-effort type information.
//!
//! Resolution here is what turns a receiver expression into a class name for
//! completion and navigation, and what `diagnostics.typeErrors` compares at
//! call sites. Anything it cannot prove is [`TypeRef::Unknown`], which callers
//! never report.

use php_ast::{Span, Type};

use super::FileAnalysis;
use super::resolve::{NsContext, is_builtin_type, name_text};

/// A declared or inferred type, precise enough for compatibility checks.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum TypeRef {
    /// nothing is known; never reported
    #[default]
    Unknown,
    /// a class FQN, case preserved (`Foo`, `\A\B`)
    Class(String),
    /// a builtin type: `int`, `float`, `string`, `bool`, `array`, `iterable`,
    /// `object`, `callable`, `mixed`, `null`, `true`, `false`, `void`, `never`
    Scalar(&'static str),
    Union(Vec<TypeRef>),
    Intersection(Vec<TypeRef>),
}

/// Renders a type for a diagnostic message, using PHP's `?T` shorthand for a
/// nullable and parentheses around an intersection inside a union.
pub fn describe(ty: &TypeRef) -> String {
    match ty {
        TypeRef::Unknown => "mixed".to_owned(),
        TypeRef::Class(class) => class.clone(),
        TypeRef::Scalar(name) => (*name).to_owned(),
        TypeRef::Union(parts) if parts.len() == 2 => {
            let null = TypeRef::Scalar("null");
            let other = if parts[1] == null {
                Some(&parts[0])
            } else if parts[0] == null {
                Some(&parts[1])
            } else {
                None
            };
            // `?(A&B)` is not valid syntax, so an intersection stays a union.
            match other {
                Some(other) if !matches!(other, TypeRef::Intersection(_)) => {
                    return format!("?{}", describe(other));
                }
                _ => {}
            }
            join_union(parts)
        }
        TypeRef::Union(parts) => join_union(parts),
        TypeRef::Intersection(parts) => parts.iter().map(describe).collect::<Vec<_>>().join("&"),
    }
}

fn join_union(parts: &[TypeRef]) -> String {
    parts
        .iter()
        .map(|part| match part {
            TypeRef::Intersection(_) => format!("({})", describe(part)),
            _ => describe(part),
        })
        .collect::<Vec<_>>()
        .join("|")
}

fn scalar_name(lower: &str) -> Option<&'static str> {
    Some(match lower {
        "int" | "integer" => "int",
        "float" | "double" => "float",
        "string" => "string",
        "bool" | "boolean" => "bool",
        "array" => "array",
        "object" => "object",
        "callable" => "callable",
        "iterable" => "iterable",
        "mixed" => "mixed",
        "void" => "void",
        "never" => "never",
        "null" => "null",
        "true" => "true",
        "false" => "false",
        _ => return None,
    })
}

/// A declaration's own type, resolved in the namespace it was written in.
pub fn type_ref_from_ast(
    ty: &Type,
    ctx: &NsContext,
    class: Option<&str>,
    parent: Option<&str>,
) -> TypeRef {
    match ty {
        Type::Named(name) => {
            let text = name_text(name);
            if let Some(scalar) = scalar_name(&text.to_ascii_lowercase()) {
                return TypeRef::Scalar(scalar);
            }
            match text.to_ascii_lowercase().as_str() {
                "self" | "static" => {
                    return class
                        .map(|class| TypeRef::Class(class.to_owned()))
                        .unwrap_or(TypeRef::Unknown);
                }
                "parent" => {
                    return parent
                        .map(|parent| TypeRef::Class(parent.to_owned()))
                        .unwrap_or(TypeRef::Unknown);
                }
                _ => {}
            }
            TypeRef::Class(ctx.class_name(name))
        }
        Type::Nullable(inner) => TypeRef::Union(vec![
            type_ref_from_ast(inner, ctx, class, parent),
            TypeRef::Scalar("null"),
        ]),
        Type::Union(types) => TypeRef::Union(
            types
                .iter()
                .map(|ty| type_ref_from_ast(ty, ctx, class, parent))
                .collect(),
        ),
        Type::Intersection(types) => TypeRef::Intersection(
            types
                .iter()
                .map(|ty| type_ref_from_ast(ty, ctx, class, parent))
                .collect(),
        ),
    }
}

/// Parses a rendered type (`?Foo`, `\Foo`, `A|B`, `(A&B)|C`) with the same
/// namespace rules PHP uses at the declaration site.
pub fn parse_type_text(
    text: &str,
    ctx: &NsContext,
    class: Option<&str>,
    parent: Option<&str>,
) -> TypeRef {
    parse_union(text.trim(), ctx, class, parent)
}

fn parse_union(text: &str, ctx: &NsContext, class: Option<&str>, parent: Option<&str>) -> TypeRef {
    match split_top(text, '|') {
        Some(parts) => TypeRef::Union(
            parts
                .into_iter()
                .map(|part| parse_intersection(part, ctx, class, parent))
                .collect(),
        ),
        None => parse_intersection(text, ctx, class, parent),
    }
}

fn parse_intersection(
    text: &str,
    ctx: &NsContext,
    class: Option<&str>,
    parent: Option<&str>,
) -> TypeRef {
    match split_top(text, '&') {
        Some(parts) => TypeRef::Intersection(
            parts
                .into_iter()
                .map(|part| parse_atom(part, ctx, class, parent))
                .collect(),
        ),
        None => parse_atom(text, ctx, class, parent),
    }
}

fn parse_atom(text: &str, ctx: &NsContext, class: Option<&str>, parent: Option<&str>) -> TypeRef {
    let text = text.trim();
    if let Some(inner) = text.strip_prefix('?') {
        return TypeRef::Union(vec![
            parse_atom(inner, ctx, class, parent),
            TypeRef::Scalar("null"),
        ]);
    }
    if let Some(inner) = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        return parse_intersection(inner, ctx, class, parent);
    }
    let lower = text.to_ascii_lowercase();
    if let Some(scalar) = scalar_name(&lower) {
        return TypeRef::Scalar(scalar);
    }
    match lower.as_str() {
        "self" | "static" => class
            .map(|class| TypeRef::Class(class.to_owned()))
            .unwrap_or(TypeRef::Unknown),
        "parent" => parent
            .map(|parent| TypeRef::Class(parent.to_owned()))
            .unwrap_or(TypeRef::Unknown),
        _ => class_from_type_text(text, ctx)
            .map(TypeRef::Class)
            .unwrap_or(TypeRef::Unknown),
    }
}

/// Splits on `sep` outside parentheses; `None` when there is no separator.
fn split_top(text: &str, sep: char) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (index, ch) in text.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if ch == sep && depth == 0 => {
                parts.push(&text[start..index]);
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        return None;
    }
    parts.push(&text[start..]);
    Some(parts)
}

/// Resolves a written type (`Foo`, `?Foo`, `\Foo`, `namespace\Foo`) to a class
/// FQN. Union, intersection, generic and array types give no single class.
pub fn class_from_type_text(text: &str, ctx: &NsContext) -> Option<String> {
    let text = text.trim();
    let text = text.strip_prefix('?').unwrap_or(text);
    if text.is_empty()
        || text.contains('|')
        || text.contains('&')
        || text.contains('<')
        || text.ends_with("[]")
        || is_builtin_type(text)
    {
        return None;
    }
    let text = text.trim_end_matches('\\');
    let (kind, text) = if let Some(rest) = text.strip_prefix("namespace\\") {
        (php_ast::NameKind::Relative, rest)
    } else if let Some(rest) = text.strip_prefix('\\') {
        (php_ast::NameKind::FullyQualified, rest)
    } else {
        (php_ast::NameKind::Unqualified, text)
    };
    if text.is_empty()
        || !text
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
    {
        return None;
    }
    let name = php_ast::Name {
        kind,
        text: text.as_bytes().to_vec(),
        span: Span::default(),
    };
    Some(ctx.class_name(&name))
}

/// The class a type denotes for member lookup: the class itself, or the first
/// class in a nullable/union type.
pub fn class_of(ty: &TypeRef) -> Option<String> {
    match ty {
        TypeRef::Class(class) => Some(class.clone()),
        TypeRef::Union(parts) | TypeRef::Intersection(parts) => parts.iter().find_map(class_of),
        TypeRef::Unknown | TypeRef::Scalar(_) => None,
    }
}

/// The class of `$var` as visible at `at`: the last assignment written before
/// it, else the declared parameter type. `u32::MAX` asks for "any position".
pub fn infer_var_class_at(
    analysis: &FileAnalysis,
    function: Option<usize>,
    var: &str,
    at: u32,
) -> Option<String> {
    let last = analysis
        .assignments
        .iter()
        .filter(|assign| assign.function == function && assign.var == var && assign.at <= at)
        .next_back();
    if let Some(assign) = last {
        return class_of(&assign.ty);
    }
    let decl = function.and_then(|index| analysis.decls.get(index))?;
    let ctx = analysis.contexts.get(decl.ctx as usize)?;
    let param = decl.params.iter().find(|param| param.name == var)?;
    param
        .type_text
        .as_deref()
        .and_then(|text| class_from_type_text(text, ctx))
}

/// The class of `$var`, flow-insensitively: the last assignment in the file.
pub fn infer_var_class(
    analysis: &FileAnalysis,
    function: Option<usize>,
    var: &str,
) -> Option<String> {
    infer_var_class_at(analysis, function, var, u32::MAX)
}

/// The class denoted by a documented type, e.g. a docblock `@var`.
pub fn doc_class(
    analysis: &FileAnalysis,
    doc: &crate::analysis::docblock::DocBlock,
    var: &str,
) -> Option<String> {
    let ctx = analysis.contexts.first()?;
    let from_param = doc
        .params
        .iter()
        .find(|param| param.name == var)
        .and_then(|param| class_from_type_text(&param.type_text, ctx));
    from_param.or_else(|| {
        doc.var
            .as_deref()
            .and_then(|text| class_from_type_text(text, ctx))
    })
}

/// Resolves `self`, `static`, `parent` and `$this` through the enclosing class.
pub fn receiver_class(
    analysis: &FileAnalysis,
    receiver: &super::Receiver,
    enclosing_class: Option<&str>,
    function: Option<usize>,
) -> Option<String> {
    match receiver {
        super::Receiver::This | super::Receiver::SelfType => enclosing_class.map(str::to_owned),
        super::Receiver::Parent => {
            let child = enclosing_class?.to_lowercase();
            analysis
                .heritage
                .iter()
                .find(|edge| edge.child == child && edge.kind == super::HeritageKind::Extends)
                .map(|edge| edge.parent.clone())
        }
        super::Receiver::Class(class) | super::Receiver::New(class) => Some(class.clone()),
        super::Receiver::Var(var) => infer_var_class(analysis, function, var),
        super::Receiver::Unknown => None,
    }
}

/// Trait/interface/class names for `Foo` written at `ctx`.
pub fn class_text<'a>(analysis: &'a FileAnalysis, name: &php_ast::Name, ctx: u32) -> String {
    analysis
        .contexts
        .get(ctx as usize)
        .map(|context| context.class_name(name))
        .unwrap_or_else(|| name_text(name).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;

    #[test]
    fn type_text_shapes() {
        let ctx = NsContext::new("App".into());
        assert_eq!(
            class_from_type_text("Foo", &ctx).as_deref(),
            Some("App\\Foo")
        );
        assert_eq!(class_from_type_text("?\\Foo", &ctx).as_deref(), Some("Foo"));
        assert_eq!(class_from_type_text("int", &ctx), None);
        assert_eq!(class_from_type_text("Foo|Bar", &ctx), None);
        assert_eq!(class_from_type_text("array<Foo>", &ctx), None);
        assert_eq!(class_from_type_text("Foo[]", &ctx), None);
    }

    #[test]
    fn type_text_parses_unions_intersections_and_self() {
        let ctx = NsContext::new("App".into());
        let null = TypeRef::Scalar("null");
        assert_eq!(
            parse_type_text("?\\Foo", &ctx, None, None),
            TypeRef::Union(vec![TypeRef::Class("Foo".into()), null.clone()])
        );
        assert_eq!(
            parse_type_text("(A&B)|null", &ctx, None, None),
            TypeRef::Union(vec![
                TypeRef::Intersection(vec![
                    TypeRef::Class("App\\A".into()),
                    TypeRef::Class("App\\B".into()),
                ]),
                null,
            ])
        );
        assert_eq!(
            parse_type_text("self", &ctx, Some("App\\Service"), None),
            TypeRef::Class("App\\Service".into())
        );
        assert_eq!(
            parse_type_text("parent", &ctx, Some("App\\Service"), Some("App\\Base")),
            TypeRef::Class("App\\Base".into())
        );
        assert_eq!(
            describe(&parse_type_text("?\\Foo", &ctx, None, None)),
            "?Foo"
        );
        assert_eq!(
            describe(&parse_type_text("(A&B)|null", &ctx, None, None)),
            "(App\\A&App\\B)|null"
        );
    }

    #[test]
    fn qualified_declarations_keep_their_kind() {
        let ctx = NsContext::new("App".into());
        let ast = php_ast::Type::Named(php_ast::Name {
            kind: php_ast::NameKind::FullyQualified,
            text: b"JsonSerializable".to_vec(),
            span: Span::default(),
        });
        assert_eq!(
            type_ref_from_ast(&ast, &ctx, None, None),
            TypeRef::Class("JsonSerializable".into())
        );
        let text = crate::analysis::symbols::render_type(&ast);
        assert_eq!(text, "\\JsonSerializable");
        assert_eq!(
            parse_type_text(&text, &ctx, None, None),
            TypeRef::Class("JsonSerializable".into())
        );
    }

    #[test]
    fn parameters_and_assignments() {
        let analysis = analyze(
            br#"<?php
namespace App;
class Service {}
function make(Service $a, $b) {
    $b = new Service();
    $a->run();
    $b->run();
}
"#,
            true,
        );
        let function = analysis
            .decls
            .iter()
            .position(|decl| decl.name == "make")
            .unwrap();
        assert_eq!(
            infer_var_class(&analysis, Some(function), "a").as_deref(),
            Some("App\\Service")
        );
        assert_eq!(
            infer_var_class(&analysis, Some(function), "b").as_deref(),
            Some("App\\Service")
        );
        assert_eq!(infer_var_class(&analysis, Some(function), "c"), None);
    }
}
