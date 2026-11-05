//! Best-effort, flow-insensitive type information.
//!
//! This is deliberately not a type checker: it exists to turn a receiver
//! expression into a class name for member completion and navigation. Anything
//! it cannot prove is `None`, which callers treat as "unknown".

use php_ast::Span;

use super::FileAnalysis;
use super::resolve::{NsContext, is_builtin_type, name_text};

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

/// The class of `$var` inside the function at `function`.
pub fn infer_var_class(
    analysis: &FileAnalysis,
    function: Option<usize>,
    var: &str,
) -> Option<String> {
    if let Some(decl) = function.and_then(|index| analysis.decls.get(index)) {
        let ctx = analysis.contexts.get(decl.ctx as usize)?;
        if let Some(param) = decl.params.iter().find(|param| param.name == var) {
            if let Some(class) = param
                .type_text
                .as_deref()
                .and_then(|text| class_from_type_text(text, ctx))
            {
                return Some(class);
            }
        }
    }
    analysis
        .assignments
        .iter()
        .filter(|assign| assign.function == function && assign.var == var)
        .next_back()
        .map(|assign| assign.class.clone())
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
