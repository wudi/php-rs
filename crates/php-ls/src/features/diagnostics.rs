//! Syntax diagnostics, pushed on document change and pulled by clients that
//! advertise the diagnostic capability.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    Diagnostic, DiagnosticSeverity, DocumentDiagnosticParams, DocumentDiagnosticReport,
    DocumentDiagnosticReportResult, FullDocumentDiagnosticReport,
    RelatedFullDocumentDiagnosticReport, notification as n, request as r,
};

use crate::analysis::builtins;
use crate::analysis::resolve::{NsContext, binding_scope, name_text};
use crate::analysis::types::{self, TypeRef};
use crate::analysis::{CallArg, CallTarget, DeclKind, FileAnalysis, MemberKind, RefKind};
use crate::features::util::MemberTarget;
use crate::features::{ok, params, util};
use crate::server::Server;
use crate::uri;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    match request.method.as_str() {
        r::DocumentDiagnosticRequest::METHOD => {
            let items = params::<DocumentDiagnosticParams>(request)
                .and_then(|params| uri::to_path(&params.text_document.uri))
                .map(|path| diagnostics(server, &path))
                .unwrap_or_default();
            Some(ok(request, report(items)))
        }
        _ => None,
    }
}

fn report(items: Vec<Diagnostic>) -> DocumentDiagnosticReportResult {
    DocumentDiagnosticReportResult::Report(DocumentDiagnosticReport::Full(
        RelatedFullDocumentDiagnosticReport {
            related_documents: None,
            full_document_diagnostic_report: FullDocumentDiagnosticReport {
                result_id: None,
                items,
            },
        },
    ))
}

pub fn publish(server: &Server, path: &Path) {
    let Some(uri) = uri::from_path(path) else {
        return;
    };
    let params = lsp_types::PublishDiagnosticsParams::new(uri, diagnostics(server, path), None);
    server.send_notification::<n::PublishDiagnostics>(params);
}

pub fn diagnostics(server: &Server, path: &Path) -> Vec<Diagnostic> {
    let Some(analysis) = server.analyses.get(path) else {
        return Vec::new();
    };
    let mut diagnostics = Vec::new();
    if let Some(error) = &analysis.parse_error {
        let range = server.range(path, error.offset, error.offset.saturating_add(1));
        diagnostics.push(Diagnostic {
            range,
            severity: Some(DiagnosticSeverity::ERROR),
            source: Some("php-ls".to_owned()),
            message: error.message.clone(),
            ..Diagnostic::default()
        });
        return diagnostics;
    }
    let classes = server.config.diagnostics.undefined_class;
    let functions = server.config.diagnostics.undefined_function;
    let members = server.config.diagnostics.undefined_member;
    let variables = server.config.diagnostics.undefined_variable;
    let properties = server.config.diagnostics.undefined_property;
    let constants = server.config.diagnostics.undefined_constant;
    let class_constants = server.config.diagnostics.undefined_class_constant;
    let type_errors = server.config.diagnostics.type_errors;
    if !(classes
        || functions
        || members
        || variables
        || properties
        || constants
        || class_constants
        || type_errors)
    {
        return diagnostics;
    }
    let text = match server.text(path) {
        Some(text) => text,
        None => return diagnostics,
    };
    if classes {
        for reference in &analysis.name_refs {
            if reference.kind != RefKind::Class {
                continue;
            }
            let written = name_text(&reference.name);
            if matches!(
                written.to_lowercase().as_str(),
                "self" | "static" | "parent"
            ) || reference.name.span.start as usize >= text.len()
            {
                continue;
            }
            if util::class_target(server, analysis, &reference.name, reference.ctx).is_some() {
                continue;
            }
            let context = match analysis.contexts.get(reference.ctx as usize) {
                Some(context) => context,
                None => continue,
            };
            let fqn = context.class_name(&reference.name);
            if builtins::class(&fqn).is_some() {
                continue;
            }
            diagnostics.push(Diagnostic {
                range: server.range(path, reference.name.span.start, reference.name.span.end),
                severity: Some(DiagnosticSeverity::WARNING),
                source: Some("php-ls".to_owned()),
                message: format!("Undefined class {fqn}"),
                ..Diagnostic::default()
            });
        }
    }
    if constants && !defines_constants(analysis) {
        for reference in &analysis.name_refs {
            if reference.kind != RefKind::Const || reference.name.span.start as usize >= text.len()
            {
                continue;
            }
            let written = name_text(&reference.name);
            // `true`, `false` and `null` are constants lexically, but their
            // tokens never reach the name-ref list; guard anyway.
            if matches!(
                written.to_ascii_lowercase().as_str(),
                "true" | "false" | "null"
            ) {
                continue;
            }
            if util::const_target(server, analysis, &reference.name, reference.ctx).is_some() {
                continue;
            }
            let Some(context) = analysis.contexts.get(reference.ctx as usize) else {
                continue;
            };
            if context
                .const_candidates(&reference.name)
                .iter()
                .any(|fqn| builtins::constant(fqn).is_some())
            {
                continue;
            }
            diagnostics.push(Diagnostic {
                range: server.range(path, reference.name.span.start, reference.name.span.end),
                severity: Some(DiagnosticSeverity::WARNING),
                source: Some("php-ls".to_owned()),
                message: format!("Undefined constant {written}"),
                ..Diagnostic::default()
            });
        }
    }
    if functions {
        for call in &analysis.calls {
            let CallTarget::Function(name) = &call.target else {
                continue;
            };
            if call.span.start as usize >= text.len() {
                continue;
            }
            if util::function_target(server, analysis, name, call.ctx).is_some() {
                continue;
            }
            let Some(context) = analysis.contexts.get(call.ctx as usize) else {
                continue;
            };
            // PHP falls back from the current namespace to the global one, so
            // any builtin candidate resolves the call.
            if context
                .function_candidates(name)
                .iter()
                .any(|fqn| builtins::function(fqn).is_some())
            {
                continue;
            }
            diagnostics.push(Diagnostic {
                range: server.range(path, call.span.start, call.span.end),
                severity: Some(DiagnosticSeverity::WARNING),
                source: Some("php-ls".to_owned()),
                message: format!("Undefined function {}", name_text(name)),
                ..Diagnostic::default()
            });
        }
    }
    if members {
        for reference in &analysis.member_refs {
            if reference.kind != MemberKind::Method
                || reference.name.starts_with("__")
                || reference.name.eq_ignore_ascii_case("cases")
                || reference.span.start as usize >= text.len()
            {
                continue;
            }
            let Some(class) = util::receiver_class_at(
                server,
                analysis,
                &reference.receiver,
                reference.enclosing_class.as_deref(),
                reference.enclosing,
                reference.span.start,
            ) else {
                continue;
            };
            // An unknown class is either incomplete indexing or already
            // reported by the class check; a trait's `$this` may be any user.
            if !known_class(server, &class) || is_trait(server, &class) {
                continue;
            }
            // `__call`/`__callStatic` make every name legal.
            if util::member_target(server, &class, MemberKind::Method, "__call").is_some()
                || util::member_target(server, &class, MemberKind::Method, "__callStatic").is_some()
            {
                continue;
            }
            if util::member_target(server, &class, MemberKind::Method, &reference.name).is_some() {
                continue;
            }
            diagnostics.push(Diagnostic {
                range: server.range(path, reference.span.start, reference.span.end),
                severity: Some(DiagnosticSeverity::WARNING),
                source: Some("php-ls".to_owned()),
                message: format!("Undefined method {class}::{}", reference.name),
                ..Diagnostic::default()
            });
        }
    }
    if variables && !has_dynamic_scope(analysis) {
        // A read is defined only by a write written before it, so
        // `echo $x; $x = 1;` still reports while the reverse does not.
        let mut writes: HashMap<(usize, String), Vec<u32>> = HashMap::new();
        for occurrence in &analysis.vars {
            if !occurrence.write {
                continue;
            }
            let scope = binding_scope(&analysis.scopes, occurrence.scope, &occurrence.name);
            writes
                .entry((scope, occurrence.name.clone()))
                .or_default()
                .push(occurrence.at);
        }
        for (scope, name, at) in by_ref_writes(server, analysis) {
            writes.entry((scope, name)).or_default().push(at);
        }
        for occurrence in &analysis.vars {
            if occurrence.write
                || occurrence.guarded
                || is_superglobal(&occurrence.name)
                || occurrence.span.start as usize >= text.len()
            {
                continue;
            }
            let scope = binding_scope(&analysis.scopes, occurrence.scope, &occurrence.name);
            // A capture may run after the outer scope has assigned the name,
            // so its position says nothing about its value.
            if scope != occurrence.scope {
                continue;
            }
            if writes
                .get(&(scope, occurrence.name.clone()))
                .is_some_and(|positions| positions.iter().any(|write| *write <= occurrence.at))
            {
                continue;
            }
            diagnostics.push(Diagnostic {
                range: server.range(path, occurrence.span.start, occurrence.span.end),
                severity: Some(DiagnosticSeverity::WARNING),
                source: Some("php-ls".to_owned()),
                message: format!("Undefined variable ${}", occurrence.name),
                ..Diagnostic::default()
            });
        }
    }
    if properties {
        for reference in &analysis.member_refs {
            if reference.kind != MemberKind::Property
                || reference.name.is_empty()
                || reference.span.start as usize >= text.len()
            {
                continue;
            }
            let Some(class) = util::receiver_class_at(
                server,
                analysis,
                &reference.receiver,
                reference.enclosing_class.as_deref(),
                reference.enclosing,
                reference.span.start,
            ) else {
                continue;
            };
            // stdClass accepts any name; magic accessors make any name legal.
            if !known_class(server, &class)
                || is_trait(server, &class)
                || class.eq_ignore_ascii_case("stdClass")
                || is_a(server, &class, "stdClass")
                || allows_dynamic_properties(server, &class)
                || util::member_target(server, &class, MemberKind::Method, "__get").is_some()
                || util::member_target(server, &class, MemberKind::Method, "__set").is_some()
            {
                continue;
            }
            if util::member_target(server, &class, MemberKind::Property, &reference.name).is_some()
            {
                continue;
            }
            diagnostics.push(Diagnostic {
                range: server.range(path, reference.span.start, reference.span.end),
                severity: Some(DiagnosticSeverity::WARNING),
                source: Some("php-ls".to_owned()),
                message: format!("Undefined property {class}::${}", reference.name),
                ..Diagnostic::default()
            });
        }
    }
    if class_constants {
        for reference in &analysis.member_refs {
            if reference.kind != MemberKind::ClassConst
                || reference.name.is_empty()
                || reference.span.start as usize >= text.len()
            {
                continue;
            }
            // Enums implicitly have `cases()`; it is not in the source.
            if reference.name.eq_ignore_ascii_case("cases") {
                continue;
            }
            let Some(class) = util::receiver_class_at(
                server,
                analysis,
                &reference.receiver,
                reference.enclosing_class.as_deref(),
                reference.enclosing,
                reference.span.start,
            ) else {
                continue;
            };
            // An unknown class is an incomplete index; enum cases share the
            // class-const key, and `cases()` was skipped above.
            if !known_class(server, &class)
                || util::member_target(server, &class, MemberKind::ClassConst, &reference.name)
                    .is_some()
            {
                continue;
            }
            diagnostics.push(Diagnostic {
                range: server.range(path, reference.span.start, reference.span.end),
                severity: Some(DiagnosticSeverity::WARNING),
                source: Some("php-ls".to_owned()),
                message: format!("Undefined class constant {class}::{}", reference.name),
                ..Diagnostic::default()
            });
        }
    }
    if type_errors {
        for call in &analysis.calls {
            if call.args.is_empty() {
                continue;
            }
            let Some(signature) = call_signature(server, analysis, call) else {
                continue;
            };
            for arg in &call.args {
                let Some((position, param)) = param_at(&signature, &call.args, arg) else {
                    continue;
                };
                let Some(ty) = param.ty.as_deref() else {
                    continue;
                };
                let expected = types::parse_type_text(
                    ty,
                    &signature.ctx,
                    signature.class.as_deref(),
                    signature.parent.as_deref(),
                );
                // Unknown on either side means an incomplete index or another
                // autoloader; staying quiet keeps the check usable.
                if expected == TypeRef::Unknown
                    || arg.ty == TypeRef::Unknown
                    || compatible(
                        server,
                        &expected,
                        &arg.ty,
                        !analysis.strict_types,
                        arg.numeric_string,
                    )
                {
                    continue;
                }
                diagnostics.push(Diagnostic {
                    range: server.range(path, arg.span.start, arg.span.end),
                    severity: Some(DiagnosticSeverity::WARNING),
                    source: Some("php-ls".to_owned()),
                    message: format!(
                        "Argument #{position} (${}) must be of type {}, {} given",
                        param.name,
                        types::describe(&expected),
                        types::describe(&arg.ty)
                    ),
                    ..Diagnostic::default()
                });
            }
        }
    }
    diagnostics
}

/// `include`, `eval`, `extract()` and variable variables can define locals the
/// analysis cannot see, so variable checks in such a file would be noise.
/// `define()` can create any constant at runtime, so a file that calls it is
/// not checked for undefined constants. Constants defined in other files are
/// a known blind spot of the same kind.
fn defines_constants(analysis: &FileAnalysis) -> bool {
    analysis.calls.iter().any(|call| {
        matches!(&call.target, CallTarget::Function(name)
            if name_text(name).eq_ignore_ascii_case("define"))
    })
}

fn has_dynamic_scope(analysis: &FileAnalysis) -> bool {
    analysis.tokens.iter().any(|token| {
        matches!(
            token.kind,
            php_lexer::TokenKind::Include
                | php_lexer::TokenKind::IncludeOnce
                | php_lexer::TokenKind::Require
                | php_lexer::TokenKind::RequireOnce
                | php_lexer::TokenKind::Eval
                | php_lexer::TokenKind::Char(b'$')
        )
    }) || analysis.calls.iter().any(|call| {
        matches!(&call.target, CallTarget::Function(name)
            if name_text(name).eq_ignore_ascii_case("extract"))
    })
}

fn is_superglobal(name: &str) -> bool {
    matches!(
        name,
        "this"
            | "GLOBALS"
            | "_SERVER"
            | "_GET"
            | "_POST"
            | "_FILES"
            | "_COOKIE"
            | "_SESSION"
            | "_REQUEST"
            | "_ENV"
            | "http_response_header"
            | "argc"
            | "argv"
    )
}

struct ParamSig {
    name: String,
    ty: Option<String>,
    by_ref: bool,
    variadic: bool,
}

struct Signature {
    params: Vec<ParamSig>,
    /// namespace context the parameter types were written in
    ctx: NsContext,
    /// declaring class, for `self`/`static`
    class: Option<String>,
    /// its parent, for `parent`
    parent: Option<String>,
}

fn call_signature(
    server: &Server,
    analysis: &FileAnalysis,
    call: &crate::analysis::CallSite,
) -> Option<Signature> {
    match &call.target {
        CallTarget::Function(name) => function_signature(server, analysis, name, call.ctx),
        CallTarget::Constructor { class } => constructor_signature(server, class),
        CallTarget::Method { receiver, name } => {
            let class = util::receiver_class_at(
                server,
                analysis,
                receiver,
                call.enclosing_class.as_deref(),
                call.enclosing,
                call.span.start,
            )?;
            member_signature(server, &class, name)
        }
    }
}

fn function_signature(
    server: &Server,
    analysis: &FileAnalysis,
    name: &php_ast::Name,
    ctx: u32,
) -> Option<Signature> {
    if let Some(location) = util::function_target(server, analysis, name, ctx) {
        return project_signature(server, &location);
    }
    let context = analysis.contexts.get(ctx as usize)?;
    let builtin = context
        .function_candidates(name)
        .iter()
        .find_map(|fqn| builtins::function(fqn))?;
    Some(Signature {
        params: builtin.params.iter().map(builtin_param).collect(),
        ctx: NsContext::new(String::new()),
        class: None,
        parent: None,
    })
}

fn constructor_signature(server: &Server, class: &str) -> Option<Signature> {
    member_signature(server, class, "__construct")
}

fn member_signature(server: &Server, class: &str, name: &str) -> Option<Signature> {
    match util::member_target(server, class, MemberKind::Method, name)? {
        MemberTarget::Project(location) => project_signature(server, &location),
        MemberTarget::Builtin(member) => {
            let builtin = builtins::class(class);
            Some(Signature {
                params: member.params.iter().map(builtin_param).collect(),
                ctx: NsContext::new(String::new()),
                class: Some(builtin.map_or_else(|| class.to_owned(), |class| class.fqn.to_owned())),
                parent: server
                    .index
                    .parents(&class.to_lowercase())
                    .into_iter()
                    .next(),
            })
        }
    }
}

fn builtin_param(param: &builtins::BuiltinParam) -> ParamSig {
    ParamSig {
        name: param.name.to_owned(),
        ty: (!param.ty.is_empty()).then(|| param.ty.to_owned()),
        by_ref: param.by_ref,
        variadic: param.variadic,
    }
}

fn project_signature(
    server: &Server,
    location: &crate::analysis::index::DeclLocation,
) -> Option<Signature> {
    let decl = server.index.decl(location)?;
    let file = server.index.file(&location.path)?;
    let ctx = file.contexts.get(decl.ctx as usize)?.clone();
    let class = decl.container.as_deref().map(|container| {
        server
            .index
            .class_decls(container)
            .into_iter()
            .next()
            .and_then(|location| server.index.decl(&location))
            .map(|decl| decl.fqn.clone())
            .unwrap_or_else(|| container.to_owned())
    });
    let parent = class.as_deref().and_then(|class| {
        server
            .index
            .parents(&class.to_lowercase())
            .into_iter()
            .next()
    });
    Some(Signature {
        params: decl
            .params
            .iter()
            .map(|param| ParamSig {
                name: param.name.clone(),
                ty: param.type_text.clone(),
                by_ref: param.by_ref,
                variadic: param.variadic,
            })
            .collect(),
        ctx,
        class,
        parent,
    })
}

/// The declared parameter an argument binds to, with its 1-based position.
fn param_at<'a>(
    signature: &'a Signature,
    args: &[CallArg],
    arg: &CallArg,
) -> Option<(usize, &'a ParamSig)> {
    // `...$args` fills any remaining position; it cannot be checked.
    if arg.unpack {
        return None;
    }
    if let Some(name) = &arg.name {
        // A named argument binds to its declaration, but positional arguments
        // before it have already consumed their slots; PHP rejects an overlap.
        let positional = args[..arg.index as usize]
            .iter()
            .filter(|before| before.name.is_none() && !before.unpack)
            .count();
        return signature
            .params
            .iter()
            .enumerate()
            .find(|(index, param)| *index >= positional && param.name == *name)
            .map(|(index, param)| (index + 1, param));
    }
    let index = arg.index as usize;
    if let Some(param) = signature.params.get(index) {
        return Some((index + 1, param));
    }
    signature
        .params
        .last()
        .filter(|param| param.variadic)
        .map(|param| (signature.params.len(), param))
}

/// Variables a call writes through by-ref parameters, with the position the
/// write takes effect at (`preg_match($re, $s, $matches)` defines `$matches`).
fn by_ref_writes(server: &Server, analysis: &FileAnalysis) -> Vec<(usize, String, u32)> {
    let mut vars = Vec::new();
    for call in &analysis.calls {
        if call.args.is_empty() {
            continue;
        }
        let Some(signature) = call_signature(server, analysis, call) else {
            continue;
        };
        for arg in &call.args {
            let Some(var) = &arg.var else {
                continue;
            };
            if param_at(&signature, &call.args, arg).is_some_and(|(_, param)| param.by_ref) {
                let scope = binding_scope(&analysis.scopes, call.scope, var);
                vars.push((scope, var.clone(), arg.span.start));
            }
        }
    }
    vars
}

/// `$child` is `$parent` or extends/implements it, through project heritage
/// edges and the builtin table.
fn is_a(server: &Server, child: &str, parent: &str) -> bool {
    let parent = parent.to_lowercase();
    let mut queue = vec![child.to_lowercase()];
    let mut seen = HashSet::new();
    while let Some(current) = queue.pop() {
        if current == parent {
            return true;
        }
        if !seen.insert(current.clone()) {
            continue;
        }
        queue.extend(server.index.parents(&current));
        if let Some(class) = builtins::class(&current) {
            queue.extend(
                class
                    .extends
                    .iter()
                    .chain(class.implements.iter())
                    .map(|name| (*name).to_owned()),
            );
        }
    }
    false
}

fn known_class(server: &Server, class: &str) -> bool {
    !server.index.class_decls(class).is_empty() || builtins::class(class).is_some()
}

/// Whether a value of type `given` satisfies `expected`. `coercive` is the
/// call site's `declare(strict_types=1)` state; a numeric string literal is
/// accepted where PHP would convert it to a number.
fn compatible(
    server: &Server,
    expected: &TypeRef,
    given: &TypeRef,
    coercive: bool,
    numeric_string: bool,
) -> bool {
    if let TypeRef::Union(parts) = given {
        return parts
            .iter()
            .all(|part| compatible(server, expected, part, coercive, numeric_string));
    }
    match expected {
        TypeRef::Unknown => true,
        TypeRef::Union(parts) => parts
            .iter()
            .any(|part| compatible(server, part, given, coercive, numeric_string)),
        TypeRef::Intersection(parts) => parts
            .iter()
            .all(|part| compatible(server, part, given, coercive, numeric_string)),
        TypeRef::Scalar(name) => compatible_scalar(server, name, given, coercive, numeric_string),
        TypeRef::Class(class) => compatible_class(server, class, given),
    }
}

fn compatible_scalar(
    server: &Server,
    expected: &str,
    given: &TypeRef,
    coercive: bool,
    numeric_string: bool,
) -> bool {
    let TypeRef::Scalar(given_name) = given else {
        return match (expected, given) {
            ("iterable", TypeRef::Class(class)) => is_a(server, class, "Traversable"),
            // An unknown object may implement the expected interface; an
            // unknown scalar never satisfies a class type.
            ("object", TypeRef::Class(_)) => true,
            ("callable", TypeRef::Class(_)) => true,
            (_, TypeRef::Class(_)) => false,
            (_, _) => true,
        };
    };
    let exact = match expected {
        "mixed" | "void" | "never" | "callable" => true,
        "int" => *given_name == "int",
        "float" => matches!(*given_name, "int" | "float"),
        "string" => *given_name == "string",
        "bool" => matches!(*given_name, "bool" | "true" | "false"),
        "true" => *given_name == "true",
        "false" => *given_name == "false",
        "array" => *given_name == "array",
        "iterable" => matches!(*given_name, "array" | "iterable"),
        "object" => *given_name == "object",
        "null" => *given_name == "null",
        _ => *given_name == expected,
    };
    if exact || !coercive {
        return exact;
    }
    // Coercive PHP converts between the scalar families. `null`, arrays and
    // objects never convert; a non-numeric string only reaches string/bool.
    let numeric = matches!(*given_name, "int" | "float" | "bool" | "true" | "false")
        || (*given_name == "string" && numeric_string);
    match expected {
        "int" | "float" => numeric,
        "string" => matches!(
            *given_name,
            "int" | "float" | "bool" | "true" | "false" | "string"
        ),
        "bool" => matches!(
            *given_name,
            "int" | "float" | "bool" | "true" | "false" | "string"
        ),
        _ => false,
    }
}

fn compatible_class(server: &Server, expected: &str, given: &TypeRef) -> bool {
    match given {
        TypeRef::Class(given) => {
            // Unknown declarations mean an incomplete index or another
            // autoloader; traits and enums can satisfy interfaces but their
            // implicit ones are not in the source, so stay quiet.
            !known_class(server, expected)
                || !known_class(server, given)
                || is_trait(server, given)
                || is_enum(server, given)
                || is_a(server, given, expected)
        }
        TypeRef::Scalar("object" | "mixed" | "callable") => true,
        _ => false,
    }
}

fn is_trait(server: &Server, class: &str) -> bool {
    is_decl_kind(server, class, DeclKind::Trait)
}

fn is_enum(server: &Server, class: &str) -> bool {
    is_decl_kind(server, class, DeclKind::Enum)
}

fn is_decl_kind(server: &Server, class: &str, kind: DeclKind) -> bool {
    server.index.class_decls(class).into_iter().any(|location| {
        server
            .index
            .decl(&location)
            .is_some_and(|decl| decl.kind == kind)
    })
}

fn allows_dynamic_properties(server: &Server, class: &str) -> bool {
    let class = class.to_lowercase();
    server
        .index
        .class_decls(&class)
        .into_iter()
        .any(|location| {
            server
                .index
                .file(&location.path)
                .is_some_and(|file| file.dynamic_classes.contains(&class))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use lsp_server::Connection;
    use std::path::PathBuf;

    #[test]
    fn reports_calls_to_undefined_functions() {
        let source =
            "<?php\nnamespace App;\nfunction known() {}\nknown();\nstrlen('x');\nmissing();\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_function = true;
        let path = PathBuf::from("/virtual/diagnostics.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(messages, ["Undefined function missing"]);
    }

    #[test]
    fn reports_undefined_methods() {
        let source = "<?php\nclass Service { public function run() {} public function go() { $this->run(); $this->missing(); } }\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_member = true;
        let path = PathBuf::from("/virtual/methods.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(messages, ["Undefined method Service::missing"]);
    }

    #[test]
    fn reports_undefined_classes_in_attributes_and_their_arguments() {
        let source = "<?php\nnamespace App;\nuse Attribute;\n#[Attribute]\nclass Route {}\n#[Undefined]\n#[Route('/x', options: ['c' => Missing::class])]\nclass Controller {\n    public function handle(#[Undefined] string $x): string { return $x; }\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_class = true;
        let path = PathBuf::from("/virtual/attributes.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Undefined class App\\Undefined",
                "Undefined class App\\Missing",
                "Undefined class App\\Undefined",
            ]
        );
    }

    #[test]
    fn reports_undefined_constants_and_skips_resolved_ones() {
        let source = "<?php\nnamespace App;\nconst KNOWN = 1;\nfunction f() {\n    echo KNOWN;\n    echo PHP_EOL;\n    echo \\MISSING;\n    echo MISSING_LOCAL;\n    echo true;\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_constant = true;
        let path = PathBuf::from("/virtual/constants.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Undefined constant MISSING",
                "Undefined constant MISSING_LOCAL",
            ]
        );
    }

    #[test]
    fn constant_diagnostics_skip_files_that_call_define() {
        let source = "<?php\ndefine('DYNAMIC', 1);\necho MISSING;\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_constant = true;
        let path = PathBuf::from("/virtual/define.php");
        server.open_document(path.clone(), 1, source.to_owned());

        assert!(diagnostics(&server, &path).is_empty());
    }

    #[test]
    fn enum_cases_method_is_never_undefined() {
        let source = "<?php\nenum Status: string { case Active = 'a'; }\necho Status::cases();\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_member = true;
        let path = PathBuf::from("/virtual/enum_cases.php");
        server.open_document(path.clone(), 1, source.to_owned());

        assert!(diagnostics(&server, &path).is_empty());
    }

    #[test]
    fn reports_undefined_variables() {
        let source = "<?php\nfunction f($given) {\n    echo $given;\n    echo $missing;\n    echo $_GET['x'];\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_variable = true;
        let path = PathBuf::from("/virtual/variables.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(messages, ["Undefined variable $missing"]);
    }

    #[test]
    fn compound_assignments_read_before_they_write() {
        let source = "<?php\nfunction f() {\n    $a = 1;\n    $a .= 'x';\n    $a++;\n    $b .= 'x';\n    ++$c;\n    $d ??= 1;\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_variable = true;
        let path = PathBuf::from("/virtual/compound_assign.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(messages, ["Undefined variable $b", "Undefined variable $c"]);
    }

    #[test]
    fn closure_captures_define_their_locals() {
        let source = "<?php\nfunction f() {\n    $x = 1;\n    $g = function () use ($x, &$y) {\n        echo $x, $y;\n        $x = 2;\n        echo $free;\n    };\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_variable = true;
        let path = PathBuf::from("/virtual/captures.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(messages, ["Undefined variable $free"]);
    }

    #[test]
    fn global_declarations_define_their_names() {
        let source = "<?php\nfunction f() {\n    global $g;\n    echo $g;\n    echo $missing;\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_variable = true;
        let path = PathBuf::from("/virtual/globals.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(messages, ["Undefined variable $missing"]);
    }

    #[test]
    fn variable_diagnostics_skip_guarded_reads_and_output_params() {
        let source = "<?php\nfunction f($s) {\n    if (isset($opt)) {}\n    if (empty($also)) {}\n    unset($gone);\n    $x = $coalesce ?? 1;\n    $arr['k'] = 1;\n    preg_match('/x/', $s, $m);\n    echo $m[0];\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_variable = true;
        let path = PathBuf::from("/virtual/guarded.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert!(messages.is_empty(), "{messages:?}");
    }

    #[test]
    fn variable_diagnostics_skip_files_with_dynamic_scope() {
        for source in [
            "<?php\nfunction f() {\n    include 'setup.php';\n    echo $from_include;\n}\n",
            "<?php\nextract($_GET);\necho $from_extract;\n",
            "<?php\n$name = 'x';\necho $$name;\n",
        ] {
            let (connection, _client) = Connection::memory();
            let mut server = Server::new(connection, Config::default());
            server.config.diagnostics.undefined_variable = true;
            let path = PathBuf::from("/virtual/dynamic.php");
            server.open_document(path.clone(), 1, source.to_owned());

            assert!(diagnostics(&server, &path).is_empty(), "{source}");
        }
    }

    #[test]
    fn reports_undefined_properties() {
        let source = "<?php\nclass Service {\n    public string $name;\n    public function __construct(private int $id) {}\n    public function go() {\n        $this->name;\n        $this->id;\n        $this->missing;\n    }\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_property = true;
        let path = PathBuf::from("/virtual/properties.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(messages, ["Undefined property Service::$missing"]);
    }

    #[test]
    fn reports_undefined_static_properties_with_real_ranges() {
        let source = "<?php\nclass Service { public static string $exists = 'x'; }\nclass Child extends Service {\n    public function go(): void {\n        echo self::$exists;\n        echo static::$missing;\n    }\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_property = true;
        let path = PathBuf::from("/virtual/static_properties.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(messages, ["Undefined property Child::$missing"]);
        assert_eq!(items[0].range.start.line, 5);
    }

    #[test]
    fn reports_undefined_class_constants_and_resolves_inherited_ones() {
        let source = "<?php\nclass Base { const OK = 1; }\nclass Service extends Base { const SELF_OK = 2; }\nfunction f(Service $s) {\n    echo Service::OK;\n    echo Service::SELF_OK;\n    echo \\PDO::ATTR_TIMEOUT;\n    echo Service::MISSING;\n    echo \\Unknown::MISSING;\n}\nenum Status: string { case A = 'a'; }\necho Status::cases();\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_class_constant = true;
        let path = PathBuf::from("/virtual/class_constants.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(messages, ["Undefined class constant Service::MISSING"]);
    }

    #[test]
    fn property_diagnostics_skip_magic_and_dynamic_classes() {
        let source = "<?php\nclass Magic {\n    public function __get($name) {}\n    public function __set($name, $value) {}\n    public function go() { $this->anything; }\n}\n#[AllowDynamicProperties]\nclass Bag { public function go() { $this->anything; } }\nclass Plain extends stdClass { public function go() { $this->anything; } }\nclass Strict { public function go() { $this->nope; } }\n$o = new stdClass;\necho $o->alsoAnything;\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_property = true;
        let path = PathBuf::from("/virtual/dynamic_properties.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(messages, ["Undefined property Strict::$nope"]);
    }

    #[test]
    fn reports_argument_type_mismatches() {
        let source = "<?php\nclass Base {}\nclass Child extends Base {}\nclass Other {}\nfunction wants(Base $b) {}\nfunction run(Child $c, Other $o) {\n    wants($c);\n    wants($o);\n    wants(new Child);\n    wants(new Other);\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/types.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Argument #1 ($b) must be of type Base, Other given",
                "Argument #1 ($b) must be of type Base, Other given",
            ]
        );
    }

    #[test]
    fn match_and_callable_returns_drive_argument_checks() {
        let source = "<?php\ndeclare(strict_types=1);\nfunction takesString(string $x): void {}\nfunction takesInt(int $x): void {}\n$f = function (): int { return 1; };\ntakesString($f());\n$g = fn (): string => 'x';\ntakesInt($g());\n/** @return float */\n$h = function () { return 1.5; };\ntakesInt($h());\ntakesString((function (): int { return 1; })());\n$m = match (true) { default => 42 };\ntakesString($m);\n$later = fn (): string => 'a';\ntakesInt($later());\n$later = fn (): int => 1;\ntakesString($later());\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/callable_returns.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Argument #1 ($x) must be of type string, int given",
                "Argument #1 ($x) must be of type int, string given",
                "Argument #1 ($x) must be of type int, float given",
                "Argument #1 ($x) must be of type string, int given",
                "Argument #1 ($x) must be of type string, int given",
                "Argument #1 ($x) must be of type int, string given",
                "Argument #1 ($x) must be of type string, int given",
            ]
        );
    }

    #[test]
    fn docblock_types_refine_returns_parameters_and_local_assignments() {
        let source = "<?php\nclass Base { public function base(): void {} }\nclass Other { public function other(): void {} }\nfunction takesBase(Base $x): void {}\n/** @return Base */\nfunction makeBase() { return new Base(); }\n/** @param Other $o */\nfunction useOther($o): void { takesBase($o); $o->base(); }\nfunction f(): void {\n    $a = makeBase();\n    $a->other();\n    /** @var Other $b */\n    $b = makeBase();\n    $b->base();\n    takesBase($b);\n    $stale = $b;\n    $stale->base();\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        server.config.diagnostics.undefined_member = true;
        let path = PathBuf::from("/virtual/docblock_types.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Undefined method Other::base",
                "Undefined method Base::other",
                "Undefined method Other::base",
                "Undefined method Other::base",
                "Argument #1 ($x) must be of type Base, Other given",
                "Argument #1 ($x) must be of type Base, Other given",
            ]
        );
    }

    #[test]
    fn coercive_and_strict_types_follow_the_call_site() {
        let sources = [
            (
                "<?php\nfunction i(int $x): void {}\nfunction s(string $x): void {}\nfunction b(bool $x): void {}\ni('5');\ni('abc');\ni(1.5);\ni(true);\ni(null);\ni([1]);\ns(5);\ns(1.5);\ns(true);\ns(null);\nb(5);\nb('abc');\nb(null);\n",
                vec![
                    "Argument #1 ($x) must be of type int, string given",
                    "Argument #1 ($x) must be of type int, null given",
                    "Argument #1 ($x) must be of type int, array given",
                    "Argument #1 ($x) must be of type string, null given",
                    "Argument #1 ($x) must be of type bool, null given",
                ],
            ),
            (
                "<?php\ndeclare(strict_types=1);\nfunction i(int $x): void {}\nfunction s(string $x): void {}\nfunction f(float $x): void {}\ni('5');\ni(1.5);\ni(true);\ns(5);\ns(1.5);\nf(1);\n",
                vec![
                    "Argument #1 ($x) must be of type int, string given",
                    "Argument #1 ($x) must be of type int, float given",
                    "Argument #1 ($x) must be of type int, true given",
                    "Argument #1 ($x) must be of type string, int given",
                    "Argument #1 ($x) must be of type string, float given",
                ],
            ),
        ];
        for (source, expected) in sources {
            let (connection, _client) = Connection::memory();
            let mut server = Server::new(connection, Config::default());
            server.config.diagnostics.type_errors = true;
            let path = PathBuf::from("/virtual/coercion.php");
            server.open_document(path.clone(), 1, source.to_owned());

            let items = diagnostics(&server, &path);
            let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
            assert_eq!(messages, expected, "{source}");
        }
    }

    #[test]
    fn numeric_string_literals_follow_php_conversion_rules() {
        let source = "<?php\nfunction i(int $x): void {}\nfunction f(float $x): void {}\ni('5');\nf(' 5.5 ');\ni('+5');\nf('1e2');\ni('0x1A');\nf('1_000');\ni('INF');\nf('NaN');\ni('');\nf('5abc');\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/numeric_strings.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Argument #1 ($x) must be of type int, string given",
                "Argument #1 ($x) must be of type float, string given",
                "Argument #1 ($x) must be of type int, string given",
                "Argument #1 ($x) must be of type float, string given",
                "Argument #1 ($x) must be of type int, string given",
                "Argument #1 ($x) must be of type float, string given",
            ]
        );
    }

    #[test]
    fn named_arguments_bind_by_name_with_real_positions() {
        let source = "<?php\ndeclare(strict_types=1);\nfunction f(int $a, string $b): void {}\nf(a: 'x', b: 1);\nf(1, b: 'ok');\nf(1, a: 1);\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/named_args.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Argument #1 ($a) must be of type int, string given",
                "Argument #2 ($b) must be of type string, int given",
            ]
        );
    }

    #[test]
    fn builtin_return_types_drive_argument_checks() {
        let source = "<?php\ndeclare(strict_types=1);\nnamespace App;\nfunction i(int $x): void {}\nfunction s(string $x): void {}\nfunction run() {\n    $a = \\strlen('x');\n    i($a);\n    s($a);\n    $b = \\strtoupper('x');\n    s($b);\n    i($b);\n    $c = \\var_dump(1);\n    i($c);\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/builtin_returns.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Argument #1 ($x) must be of type string, int given",
                "Argument #1 ($x) must be of type int, string given",
            ]
        );
    }

    #[test]
    fn same_file_return_types_drive_receiver_and_argument_checks() {
        let source = "<?php\nnamespace App;\nclass Base { public function base(): void {} }\nclass Other {}\nfunction makeBase(): Base { return new Base(); }\nfunction makeOther(): Other { return new Other(); }\nfunction takes(Base $x): void {}\nfunction run() {\n    $a = makeBase();\n    takes($a);\n    $a->base();\n    $a->other();\n    $b = makeOther();\n    takes($b);\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        server.config.diagnostics.undefined_member = true;
        let path = PathBuf::from("/virtual/return_types.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Undefined method App\\Base::other",
                "Argument #1 ($x) must be of type App\\Base, App\\Other given",
            ]
        );
    }

    #[test]
    fn method_return_types_drive_receiver_and_argument_checks() {
        let source = "<?php\ndeclare(strict_types=1);\nclass Factory {\n    public function makeInt(): int { return 1; }\n    public static function makeString(): string { return 'x'; }\n    public function makeSelf(): Factory { return $this; }\n}\nclass Base { public function number(): int { return 1; } public function selfType(): self { return $this; } }\nclass Child extends Base {}\nfunction takesInt(int $x): void {}\nfunction takesString(string $x): void {}\nfunction f(Factory $factory, Child $child): void {\n    $a = $factory->makeInt();\n    takesString($a);\n    $b = Factory::makeString();\n    takesInt($b);\n    $c = $factory->makeSelf();\n    $c->makeInt();\n    $c->missing();\n    $d = (new Factory())->makeInt();\n    takesString($d);\n    $e = $child->number();\n    takesString($e);\n    takesString($child->selfType());\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        server.config.diagnostics.undefined_member = true;
        let path = PathBuf::from("/virtual/method_returns.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Undefined method Factory::missing",
                "Argument #1 ($x) must be of type string, int given",
                "Argument #1 ($x) must be of type int, string given",
                "Argument #1 ($x) must be of type string, int given",
                "Argument #1 ($x) must be of type string, int given",
                "Argument #1 ($x) must be of type string, Child given",
            ]
        );
    }

    #[test]
    fn typed_property_reads_drive_argument_checks() {
        let source = "<?php\ndeclare(strict_types=1);\nclass Base { public int $baseInt; public self $same; public static string $tag; }\nclass Child extends Base { public string $childStr; }\nfunction takesInt(int $x): void {}\nfunction takesString(string $x): void {}\nfunction takesBase(Base $x): void {}\nfunction takesChild(Child $x): void {}\nfunction f(Child $c): void {\n    takesInt($c->baseInt);\n    takesString($c->childStr);\n    takesInt($c->childStr);\n    $n = $c->baseInt;\n    takesString($n);\n    takesBase($c->same);\n    takesChild($c->same);\n    takesString(Base::$tag);\n    takesInt(Base::$tag);\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/property_types.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Argument #1 ($x) must be of type int, string given",
                "Argument #1 ($x) must be of type string, int given",
                "Argument #1 ($x) must be of type Child, Base given",
                "Argument #1 ($x) must be of type int, string given",
            ]
        );
    }

    #[test]
    fn builtin_method_return_types_drive_argument_checks() {
        let source = "<?php\nfunction takesString(string $x): void {}\nfunction takesInt(int $x): void {}\nfunction f(DateTime $d): void {\n    $a = $d->format('Y');\n    takesString($a);\n    takesInt($a);\n    $b = $d->modify('+1 day');\n    takesString($b);\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/builtin_method_returns.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Argument #1 ($x) must be of type int, string given",
                "Argument #1 ($x) must be of type string, DateTime given",
            ]
        );
    }

    #[test]
    fn arithmetic_results_follow_their_operand_types() {
        let source = "<?php\ndeclare(strict_types=1);\nfunction i(int $x): void {}\nfunction f(float $x): void {}\nfunction run() {\n    $a = 1 + 2;\n    i($a);\n    $b = 1 / 2;\n    f($b);\n    $c = 2 ** 3;\n    i($c);\n    $d = -1;\n    i($d);\n    $e = 1.5 + 1;\n    f($e);\n    i(1.5);\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/arithmetic.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            ["Argument #1 ($x) must be of type int, float given"]
        );
    }

    #[test]
    fn reports_scalar_union_nullable_and_intersection_mismatches() {
        let sources = [
            (
                "<?php\ndeclare(strict_types=1);\nclass Base {}\nfunction f(int|string $a) {}\nfunction g(?Base $b) {}\nfunction run() {\n    f(1);\n    f('x');\n    f(true);\n    g(new Base);\n    g(null);\n    g('x');\n}\n",
                vec![
                    "Argument #1 ($a) must be of type int|string, true given",
                    "Argument #1 ($b) must be of type ?Base, string given",
                ],
            ),
            (
                "<?php\ninterface A {}\ninterface B {}\nclass AB implements A, B {}\nclass OnlyA implements A {}\nfunction f(A&B $x) {}\nf(new AB);\nf(new OnlyA);\n",
                vec!["Argument #1 ($x) must be of type A&B, OnlyA given"],
            ),
        ];
        for (source, expected) in sources {
            let (connection, _client) = Connection::memory();
            let mut server = Server::new(connection, Config::default());
            server.config.diagnostics.type_errors = true;
            let path = PathBuf::from("/virtual/type_shapes.php");
            server.open_document(path.clone(), 1, source.to_owned());

            let items = diagnostics(&server, &path);
            let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
            assert_eq!(messages, expected, "{source}");
        }
    }

    #[test]
    fn qualified_parameter_types_resolve_from_the_global_namespace() {
        let source = "<?php\nnamespace App;\nclass Other {}\nclass Good implements \\JsonSerializable {\n    public function jsonSerialize(): mixed { return null; }\n}\nfunction wants(\\JsonSerializable $j) {}\nfunction run(Good $good, Other $other) {\n    wants($good);\n    wants($other);\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/qualified.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            ["Argument #1 ($j) must be of type JsonSerializable, App\\Other given"]
        );
    }

    #[test]
    fn reports_method_constructor_and_builtin_argument_mismatches() {
        let source = "<?php\ndeclare(strict_types=1);\nclass Service {\n    public function __construct(string $name) {}\n    public function run(int $n) {}\n}\n$s = new Service('ok');\n$s->run('x');\nnew Service(5);\n$d = new DateTime();\n$d->format(123);\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/method_types.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Argument #1 ($n) must be of type int, string given",
                "Argument #1 ($name) must be of type string, int given",
                "Argument #1 ($format) must be of type string, int given",
            ]
        );
    }

    #[test]
    fn method_checks_use_the_receiver_type_assigned_before_the_call() {
        let source = "<?php\nclass A { public function run(int $n) {} }\nclass B { public function run(string $s) {} }\nfunction ok() {\n    $x = new A;\n    $x->run(1);\n    $x = new B;\n    $x->run('s');\n}\nfunction bad() {\n    $x = new A;\n    $x->run('s');\n    $x = new B;\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/receiver_order.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            ["Argument #1 ($n) must be of type int, string given"]
        );
    }

    #[test]
    fn variable_diagnostics_follow_assignment_order() {
        let source = "<?php\nfunction before() { echo $x; $x = 1; }\nfunction after() { $x = 1; echo $x; }\nfunction self_ref() { $x = $x + 1; }\nfunction branch(bool $c) { if ($c) { $y = 1; } echo $y; }\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_variable = true;
        let path = PathBuf::from("/virtual/order.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(messages, ["Undefined variable $x", "Undefined variable $x"]);
    }

    #[test]
    fn method_diagnostics_skip_magic_and_trait_receivers() {
        let source = "<?php\nclass Magic { public function __call($name, $args) {} public function go() { $this->anything(); } }\ntrait Helper { public function a() { $this->b(); } }\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_member = true;
        let path = PathBuf::from("/virtual/magic.php");
        server.open_document(path.clone(), 1, source.to_owned());

        assert!(diagnostics(&server, &path).is_empty());
    }
}
