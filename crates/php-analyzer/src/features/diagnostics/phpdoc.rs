//! Checks declaration annotations against their native PHP types.

use std::collections::{HashMap, HashSet};

use lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString, Range};
use php_ast::Span;
use php_lexer::{Token, TokenKind};

use crate::analysis::docblock::{self, DocBlock, NativeAnnotationKind};
use crate::analysis::resolve::NsContext;
use crate::analysis::types::{self, TypeRef};
use crate::analysis::{Decl, DeclKind, FileAnalysis, symbols};
use crate::server::Server;

pub(super) fn check(
    server: &Server,
    text: &str,
    range: &impl Fn(u32, u32) -> Range,
    analysis: &FileAnalysis,
    out: &mut Vec<Diagnostic>,
) {
    let mut class_docs = HashMap::new();
    let mut emitted = HashSet::new();
    for decl in analysis.decls.iter().filter(|decl| {
        decl.doc.is_some()
            && (decl.type_text.is_some()
                || decl.return_type.is_some()
                || decl.params.iter().any(|param| param.type_text.is_some()))
    }) {
        let Some(ctx) = analysis.contexts.get(decl.ctx as usize) else {
            continue;
        };
        let Some(cleaned) = decl.doc.as_deref() else {
            continue;
        };
        let token = doc_token(analysis, decl, text, cleaned);
        let raw = token.map_or(cleaned, |token| &text[token.start..token.end]);
        let doc = docblock::parse(cleaned);
        let class = decl.container.as_deref();
        let class_doc = if let Some(class) = class {
            class_docs
                .entry(class)
                .or_insert_with(|| {
                    analysis
                        .decls
                        .iter()
                        .find(|decl| {
                            decl.kind.is_class_like() && decl.fqn.eq_ignore_ascii_case(class)
                        })
                        .and_then(|decl| decl.doc.as_deref())
                        .map(docblock::parse)
                })
                .as_ref()
        } else {
            None
        };
        let parent = class.and_then(|class| server.index.class_parent(class));
        let context = DocContext {
            ctx,
            class,
            parent: parent.as_deref(),
            local: &doc,
            owner: class_doc,
        };
        for annotation in docblock::native_annotations(raw) {
            let (native, variadic, implicit_null) = match annotation.kind {
                NativeAnnotationKind::Param(ref name) => {
                    let Some(param) = decl.params.iter().find(|param| &param.name == name) else {
                        continue;
                    };
                    (
                        param.type_text.as_deref(),
                        param.variadic,
                        param
                            .default
                            .as_deref()
                            .is_some_and(|value| value.eq_ignore_ascii_case("null")),
                    )
                }
                NativeAnnotationKind::Return => (decl.return_type.as_deref(), false, false),
                NativeAnnotationKind::Var(ref name)
                    if decl.kind == DeclKind::Property
                        && name.as_deref().is_none_or(|name| name == decl.name) =>
                {
                    (decl.type_text.as_deref(), false, false)
                }
                _ => continue,
            };
            let Some(native) = native else { continue };
            let expected = types::parse_type_text(native, ctx, class, parent.as_deref());
            let expected =
                if implicit_null && !expected.alternatives().contains(&TypeRef::Scalar("null")) {
                    TypeRef::Union(vec![expected, TypeRef::Scalar("null")])
                } else {
                    expected
                };
            if !annotation_conflicts(server, &context, annotation.ty, &expected, variadic) {
                continue;
            }
            let span = token.map_or(decl.name_span, |token| {
                let start = token.start + annotation.offset;
                Span {
                    start: start as u32,
                    end: (start + annotation.ty.len()) as u32,
                }
            });
            let message = format!(
                "{} type {} is incompatible with native type {}",
                annotation.tag,
                annotation.ty,
                types::describe(&expected),
            );
            if emitted.insert((span.start, span.end, message.clone())) {
                out.push(Diagnostic {
                    range: range(span.start, span.end),
                    severity: Some(DiagnosticSeverity::WARNING),
                    code: Some(NumberOrString::String("phpdoc-type".to_owned())),
                    source: Some("php-analyzer".to_owned()),
                    message,
                    ..Diagnostic::default()
                });
            }
        }
    }
}

fn doc_token<'a>(
    analysis: &'a FileAnalysis,
    decl: &Decl,
    text: &str,
    cleaned: &str,
) -> Option<&'a Token> {
    let end = analysis
        .tokens
        .partition_point(|token| token.end <= decl.name_span.start as usize);
    analysis.tokens[..end]
        .iter()
        .rev()
        .take_while(|token| {
            !matches!(
                token.kind,
                TokenKind::Char(b';' | b'{' | b'}' | b'=')
                    | TokenKind::OpenTag
                    | TokenKind::CloseTag
            )
        })
        .find(|token| {
            token.kind == TokenKind::DocComment
                && symbols::clean_doc(Some(token.text(text.as_bytes()))).as_deref() == Some(cleaned)
        })
}

struct DocContext<'a> {
    ctx: &'a NsContext,
    class: Option<&'a str>,
    parent: Option<&'a str>,
    local: &'a DocBlock,
    owner: Option<&'a DocBlock>,
}

impl DocContext<'_> {
    fn binding(&self, name: &str) -> Option<Option<&str>> {
        [Some(self.local), self.owner]
            .into_iter()
            .flatten()
            .find_map(|doc| {
                doc.templates
                    .iter()
                    .any(|template| template == name)
                    .then(|| {
                        doc.template_bounds
                            .iter()
                            .find(|(template, _)| template == name)
                            .map(|(_, bound)| bound.as_str())
                    })
            })
    }

    fn value_type(&self, written: &str) -> TypeRef {
        let written = written.trim();
        if let Some(parts) = types::split_top(written, '|') {
            return TypeRef::Union(
                parts
                    .into_iter()
                    .map(|part| self.value_type(part))
                    .collect(),
            );
        }
        if let Some(parts) = types::split_top(written, '&') {
            return TypeRef::Intersection(
                parts
                    .into_iter()
                    .map(|part| self.value_type(part))
                    .collect(),
            );
        }
        if let Some(inner) = written
            .strip_prefix('(')
            .and_then(|text| text.strip_suffix(')'))
        {
            return self.value_type(inner);
        }
        if let Some(inner) = written.strip_prefix('?') {
            return TypeRef::Union(vec![TypeRef::Scalar("null"), self.value_type(inner)]);
        }
        if self.binding(written).is_some() || written.contains(" is ") {
            return TypeRef::Unknown;
        }

        let base = written.split_once('<').map_or(written, |(base, _)| base);
        match base {
            "positive-int" | "negative-int" | "non-negative-int" | "non-positive-int"
            | "non-zero-int" | "int" => TypeRef::Scalar("int"),
            "class-string" | "interface-string" | "trait-string" | "enum-string"
            | "literal-string" | "non-empty-string" | "non-falsy-string" | "numeric-string"
            | "lowercase-string" | "uppercase-string" => TypeRef::Scalar("string"),
            "list" | "non-empty-list" | "non-empty-array" | "callable-array" => {
                if written == base {
                    TypeRef::Scalar("array")
                } else {
                    types::parse_type_text(written, self.ctx, self.class, self.parent)
                }
            }
            "scalar" | "empty-scalar" | "non-empty-scalar" => TypeRef::Union(vec![
                TypeRef::Scalar("int"),
                TypeRef::Scalar("float"),
                TypeRef::Scalar("string"),
                TypeRef::Scalar("bool"),
            ]),
            "$this" => self
                .class
                .map_or(TypeRef::Unknown, |class| TypeRef::Class(class.to_owned())),
            _ if written.starts_with("callable(") || written.starts_with("pure-callable(") => {
                TypeRef::Scalar("callable")
            }
            _ if written.starts_with("Closure(") || written.starts_with("\\Closure(") => {
                types::parse_type_text(
                    written.split_once('(').unwrap().0,
                    self.ctx,
                    self.class,
                    self.parent,
                )
            }
            _ if written.parse::<i64>().is_ok() => TypeRef::Scalar("int"),
            _ if written.as_bytes().first().is_some_and(|byte| {
                byte.is_ascii_digit() || matches!(*byte, b'-' | b'+' | b'.')
            }) && written.parse::<f64>().is_ok() =>
            {
                TypeRef::Scalar("float")
            }
            _ if matches!(written.as_bytes(), [b'\'', .., b'\''] | [b'"', .., b'"']) => {
                TypeRef::Scalar("string")
            }
            _ => types::parse_type_text(written, self.ctx, self.class, self.parent),
        }
    }
}

fn annotation_conflicts(
    server: &Server,
    context: &DocContext<'_>,
    written: &str,
    native: &TypeRef,
    variadic: bool,
) -> bool {
    let written = written.trim();
    if let Some((_, _, _, yes, no)) = types::conditional_parts(written) {
        return annotation_conflicts(server, context, yes, native, variadic)
            && annotation_conflicts(server, context, no, native, variadic);
    }
    if let Some(parts) = types::split_top(written, '|') {
        return parts
            .into_iter()
            .any(|part| annotation_conflicts(server, context, part, native, variadic));
    }
    if let Some(inner) = written
        .strip_prefix('(')
        .and_then(|text| text.strip_suffix(')'))
    {
        return annotation_conflicts(server, context, inner, native, variadic);
    }
    if let Some(bound) = context.binding(written) {
        // A bound can be further restricted by the native declaration. Only
        // disjoint bounds contradict it.
        return bound.is_some_and(|bound| {
            let value = context.value_type(bound);
            known(server, &value)
                && super::definitely_incompatible(server, native, &value, false, false)
        });
    }
    let doc = context.value_type(written);
    if variadic
        && let TypeRef::Generic(base, args) = &doc
        && **base == TypeRef::Scalar("array")
        && let Some(item) = args.last()
        && !conflicts(server, item, native)
    {
        return false;
    }
    conflicts(server, &doc, native)
}

fn known(server: &Server, ty: &TypeRef) -> bool {
    match ty {
        TypeRef::Unknown => false,
        TypeRef::Class(class) => super::known_class(server, class),
        TypeRef::Generic(base, _) => known(server, base),
        TypeRef::Union(parts) | TypeRef::Intersection(parts) => {
            parts.iter().all(|part| known(server, part))
        }
        _ => true,
    }
}

fn conflicts(server: &Server, doc: &TypeRef, native: &TypeRef) -> bool {
    match (doc, native) {
        (_, TypeRef::Unknown | TypeRef::Scalar("mixed"))
        | (TypeRef::Unknown | TypeRef::Scalar("never"), _) => false,
        (TypeRef::Union(parts), _) => parts.iter().any(|part| conflicts(server, part, native)),
        (_, TypeRef::Union(parts)) => parts.iter().all(|part| conflicts(server, doc, part)),
        (_, TypeRef::Intersection(parts)) => parts.iter().any(|part| conflicts(server, doc, part)),
        (TypeRef::Intersection(parts), _) => {
            parts.iter().all(|part| conflicts(server, part, native))
        }
        (TypeRef::Generic(base, _), _) => conflicts(server, base, native),
        (TypeRef::Class(class), _) if !super::known_class(server, class) => false,
        (TypeRef::Class(class), TypeRef::Class(native)) => {
            super::known_class(server, native)
                && !super::is_trait(server, class)
                && !super::is_enum(server, class)
                && !types::class_is_a(&server.index, class, native)
                && server
                    .index
                    .ancestors(&class.to_lowercase())
                    .iter()
                    .all(|ancestor| super::known_class(server, ancestor))
        }
        (_, TypeRef::Scalar("void")) => *doc != TypeRef::Scalar("void"),
        (TypeRef::Scalar("mixed" | "void"), _) | (_, TypeRef::Scalar("never")) => true,
        (TypeRef::Scalar("object" | "iterable"), TypeRef::Class(_)) => true,
        _ => !super::compatible(server, native, doc, false, false),
    }
}
