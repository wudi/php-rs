//! Syntax diagnostics, pushed on document change and pulled by clients that
//! advertise the diagnostic capability.

mod deprecation;
mod phpdoc;
pub(crate) mod workspace;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use crate::document::LineIndex;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    Diagnostic, DiagnosticSeverity, DiagnosticTag, DocumentDiagnosticParams,
    DocumentDiagnosticReport, DocumentDiagnosticReportResult, FullDocumentDiagnosticReport, Range,
    RelatedFullDocumentDiagnosticReport, RelatedUnchangedDocumentDiagnosticReport,
    UnchangedDocumentDiagnosticReport, request as r,
};

use crate::analysis::builtins;
use crate::analysis::index::IndexedVariableDiagnostics;
use crate::analysis::resolve::{NsContext, UnboundVariableReads, first_variable_write, name_text};
use crate::analysis::types::{self, TypeRef};
use crate::analysis::{
    CallArg, CallSite, CallTarget, DeclKind, FileAnalysis, IndexedRecords, MemberKind, MemberRef,
    MemberVisibility, ObjectBinding, Receiver, RefKind,
};
use crate::features::references;
use crate::features::util::MemberTarget;
use crate::features::{ok, params, util};
use crate::server::Server;
use crate::uri;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    match request.method.as_str() {
        r::DocumentDiagnosticRequest::METHOD => {
            let params = params::<DocumentDiagnosticParams>(request);
            let items = params
                .as_ref()
                .and_then(|params| uri::to_path(&params.text_document.uri))
                .map(|path| document_diagnostics(server, &path))
                .unwrap_or_default();
            let previous = params.and_then(|params| params.previous_result_id);
            Some(ok(request, report(items, previous.as_deref())))
        }
        r::WorkspaceDiagnosticRequest::METHOD => Some(workspace::handle(server, request)),
        _ => None,
    }
}

fn report(items: Vec<Diagnostic>, previous: Option<&str>) -> DocumentDiagnosticReportResult {
    let result_id = workspace::result_id(&items);
    if previous == Some(&result_id) {
        return DocumentDiagnosticReportResult::Report(DocumentDiagnosticReport::Unchanged(
            RelatedUnchangedDocumentDiagnosticReport {
                related_documents: None,
                unchanged_document_diagnostic_report: UnchangedDocumentDiagnosticReport {
                    result_id,
                },
            },
        ));
    }
    DocumentDiagnosticReportResult::Report(DocumentDiagnosticReport::Full(
        RelatedFullDocumentDiagnosticReport {
            related_documents: None,
            full_document_diagnostic_report: FullDocumentDiagnosticReport {
                result_id: Some(result_id),
                items,
            },
        },
    ))
}

pub fn diagnostics(server: &Server, path: &Path) -> Vec<Diagnostic> {
    let Some(analysis) = server.analyses.get(path) else {
        return Vec::new();
    };
    let Some(document) = server.documents.get(path) else {
        return Vec::new();
    };
    snapshot_diagnostics(server, analysis, &document.text, &document.lines)
}

fn document_diagnostics(server: &Server, path: &Path) -> Vec<Diagnostic> {
    diagnostics_for_document(server, path, false)
}

fn diagnostics_for_document(
    server: &Server,
    path: &Path,
    reuse_indexed_variables: bool,
) -> Vec<Diagnostic> {
    if server.documents.contains_key(path) {
        return diagnostics(server, path);
    }
    let Some(file) = server.index.file(path) else {
        return Vec::new();
    };
    if let Some((range, message)) = file.syntax_diagnostic.as_deref() {
        return vec![syntax_diagnostic(*range, message)];
    }
    if !needs_closed_snapshot(server, file, reuse_indexed_variables) {
        let reference_range = |index, _| file.reference_ranges.get(index);
        let mut diagnostics = Vec::new();
        if server.config.diagnostics.undefined_class {
            undefined_names(
                server,
                file,
                RefKind::Class,
                &reference_range,
                &mut diagnostics,
            );
        }
        if server.config.diagnostics.undefined_function {
            undefined_names(
                server,
                file,
                RefKind::Function,
                &reference_range,
                &mut diagnostics,
            );
        }
        if server.config.diagnostics.undefined_variable
            && let IndexedVariableDiagnostics::Ready(facts) = &file.variable_diagnostics
        {
            diagnostics.extend(
                facts
                    .unbound_this
                    .iter()
                    .copied()
                    .map(unbound_this_diagnostic),
            );
            let mut writes = HashMap::new();
            for site in &facts.calls {
                let args = site
                    .outputs
                    .iter()
                    .map(|&(index, scope)| (&site.call.args[index], scope));
                add_by_ref_writes(server, file, &site.call, args, &mut writes);
            }
            diagnostics.extend(facts.reads.iter().filter_map(|read| {
                variable_warning(&writes, &read.sites, &read.name, || read.range)
            }));
        }
        return diagnostics;
    }
    ClosedSnapshot::read(
        path,
        server.config.max_file_size,
        server.config.short_open_tag,
        server.config.diagnostics.return_types || server.config.diagnostics.unreachable_code,
    )
    .map_or_else(Vec::new, |snapshot| snapshot.diagnostics(server))
}

fn needs_closed_snapshot(
    server: &Server,
    file: &crate::analysis::index::FileIndex,
    reuse_indexed_variables: bool,
) -> bool {
    if file.syntax_diagnostic.is_some() {
        return false;
    }
    let settings = &server.config.diagnostics;
    let mut other = settings.clone();
    other.undefined_class = false;
    other.undefined_function = false;
    if reuse_indexed_variables
        && !matches!(
            file.variable_diagnostics,
            IndexedVariableDiagnostics::Unavailable
        )
    {
        other.undefined_variable = false;
    }
    other.any_enabled()
        || ((settings.undefined_class || settings.undefined_function)
            && !file.name_refs.is_empty()
            && file.reference_ranges.get(0).is_none())
}

fn undefined_names(
    server: &Server,
    records: &IndexedRecords,
    kind: RefKind,
    reference_range: &impl Fn(usize, php_ast::Span) -> Option<Range>,
    out: &mut Vec<Diagnostic>,
) {
    for (index, reference) in records.name_refs.iter().enumerate() {
        if reference.kind != kind {
            continue;
        }
        let name = &reference.name;
        let Some(context) = records.contexts.get(reference.ctx as usize) else {
            continue;
        };
        let written = name_text(name);
        let message = match kind {
            RefKind::Class => {
                if matches!(
                    written.to_ascii_lowercase().as_str(),
                    "self" | "static" | "parent"
                ) {
                    continue;
                }
                let fqn = context.class_name(name);
                if server.index.class_entries(&fqn).next().is_some()
                    || builtins::class(&fqn).is_some()
                {
                    continue;
                }
                format!("Undefined class {fqn}")
            }
            RefKind::Function => {
                if reference.is_import
                    || context.function_candidates(name).iter().any(|fqn| {
                        server.index.has_named_declaration(RefKind::Function, fqn)
                            || builtins::function(fqn).is_some()
                    })
                {
                    continue;
                }
                format!("Undefined function {written}")
            }
            RefKind::Const => {
                if matches!(
                    written.to_ascii_lowercase().as_str(),
                    "true" | "false" | "null"
                ) || context.const_candidates(name).iter().any(|fqn| {
                    server.index.has_named_declaration(RefKind::Const, fqn)
                        || builtins::constant(fqn).is_some()
                }) {
                    continue;
                }
                format!("Undefined constant {written}")
            }
        };
        if let Some(range) = reference_range(index, name.span) {
            out.push(Diagnostic {
                range,
                severity: Some(DiagnosticSeverity::WARNING),
                source: Some("php-ls".to_owned()),
                message,
                ..Diagnostic::default()
            });
        }
    }
}

struct ClosedSnapshot {
    text: String,
    lines: LineIndex,
    analysis: FileAnalysis,
}

impl ClosedSnapshot {
    fn read(
        path: &Path,
        max_file_size: u64,
        short_open_tag: bool,
        body_diagnostics: bool,
    ) -> Option<Self> {
        use std::io::Read;
        let file = std::fs::File::open(path).ok()?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() || metadata.len() > max_file_size {
            return None;
        }
        let mut text = String::new();
        file.take(max_file_size.saturating_add(1))
            .read_to_string(&mut text)
            .ok()?;
        if text.len() as u64 > max_file_size {
            return None;
        }
        let lines = LineIndex::new(&text);
        let analyze = if body_diagnostics {
            crate::analysis::analyze_diagnostics_at
        } else {
            crate::analysis::analyze_at
        };
        let analysis = analyze(path, text.as_bytes(), short_open_tag);
        Some(Self {
            text,
            lines,
            analysis,
        })
    }

    fn diagnostics(&self, server: &Server) -> Vec<Diagnostic> {
        snapshot_diagnostics(server, &self.analysis, &self.text, &self.lines)
    }
}
fn syntax_diagnostic(range: Range, message: &str) -> Diagnostic {
    Diagnostic {
        range,
        severity: Some(DiagnosticSeverity::ERROR),
        source: Some("php-ls".to_owned()),
        message: message.to_owned(),
        ..Diagnostic::default()
    }
}

fn unbound_this_diagnostic(range: Range) -> Diagnostic {
    Diagnostic {
        range,
        severity: Some(DiagnosticSeverity::WARNING),
        code: Some(lsp_types::NumberOrString::String("unbound-this".to_owned())),
        source: Some("php-ls".to_owned()),
        message: "Using $this when not in object context".to_owned(),
        ..Diagnostic::default()
    }
}

fn invalid_static_call(
    server: &Server,
    analysis: &FileAnalysis,
    reference: &MemberRef,
) -> Option<String> {
    use crate::analysis::methods::{self, MethodLookup};

    if reference.kind != MemberKind::Method
        || !reference.is_static
        || reference.name.is_empty()
        || matches!(reference.receiver, Receiver::This)
        || matches!(reference.object_binding, ObjectBinding::Rebindable { .. })
    {
        return None;
    }
    let target = references::method_receiver_for_ref(server, reference)?;
    let class = types::class_of(&target)?;
    let enclosing = reference.enclosing_class.as_deref();
    let index = &server.index;
    if reference.object_binding == ObjectBinding::Bound {
        let bound = enclosing?;
        // An instance method can execute on a subclass of its lexical owner.
        // Retain that possibility when the explicit target is a subclass.
        if matches!(reference.receiver, Receiver::Value(_))
            || is_trait(server, bound)
            || util::compatible_object(index, bound, &class)
            || util::compatible_object(index, &class, bound)
            || !class_chain_known(server, bound)
            || !class_chain_known(server, &class)
        {
            return None;
        }
    }
    let MethodLookup::Found(owner, method, binding) =
        methods::lookup(index, &class, &reference.name)
    else {
        return None;
    };
    if method.is_static() || methods::abstract_method(&method) {
        return None;
    }
    // If visibility blocks the method, PHP may dispatch to a magic handler.
    // An inferred or late-bound receiver can also replace a private method.
    let declaring = binding.composed_in.as_deref().unwrap_or(&owner);
    match binding.visibility.unwrap_or_else(|| method.visibility()) {
        MemberVisibility::Public => {}
        MemberVisibility::Protected
            if enclosing.is_some_and(|scope| {
                util::compatible_object(index, scope, declaring)
                    || util::compatible_object(index, declaring, scope)
            }) => {}
        MemberVisibility::Private
            if fixed_static_receiver(analysis, reference)
                && enclosing.is_some_and(|scope| scope.eq_ignore_ascii_case(declaring)) => {}
        _ => return None,
    }
    let class_name = index
        .class_entries(declaring)
        .next()
        .map(|(file, ordinal)| file.decls[ordinal].fqn.as_str())
        .or_else(|| builtins::class(declaring).map(|class| class.fqn))
        .unwrap_or(&class);
    let name = binding
        .alias
        .map_or_else(|| method.name(), |alias| alias.name.as_str());
    Some(format!(
        "Non-static method {}::{name}() cannot be called statically",
        crate::analysis::display_type_name(class_name),
    ))
}

fn fixed_static_receiver(analysis: &FileAnalysis, reference: &MemberRef) -> bool {
    match reference.receiver {
        Receiver::Class(_) | Receiver::Parent | Receiver::New(_) => true,
        Receiver::SelfType => {
            let end = analysis
                .tokens
                .partition_point(|token| token.end <= reference.span.start as usize);
            analysis.tokens[..end]
                .iter()
                .rev()
                .filter(|token| !token.is_trivia())
                .nth(1)
                .is_some_and(|token| token.kind != php_lexer::TokenKind::Static)
        }
        _ => false,
    }
}

fn class_chain_known(server: &Server, class: &str) -> bool {
    let index = &server.index;
    let mut class = index.canonical_class(class).to_lowercase();
    let mut seen = HashSet::new();
    loop {
        if !known_class(server, &class) || !seen.insert(class.clone()) {
            return false;
        }
        let Some(parent) = index.class_parent(&class) else {
            return true;
        };
        class = parent;
    }
}

fn snapshot_diagnostics(
    server: &Server,
    analysis: &FileAnalysis,
    text: &str,
    lines: &LineIndex,
) -> Vec<Diagnostic> {
    let range = |start: u32, end: u32| {
        Range::new(
            lines.position(text, start as usize),
            lines.position(text, end as usize),
        )
    };
    let mut diagnostics = Vec::new();
    if let Some(error) = &analysis.parse_error {
        diagnostics.push(syntax_diagnostic(
            range(error.offset, error.offset.saturating_add(1)),
            &error.message,
        ));
        return diagnostics;
    }
    if server.config.diagnostics.unreachable_code && !analysis.exit_regions.is_empty() {
        diagnostics.extend(
            crate::analysis::reachability::unreachable(&server.index, analysis)
                .into_iter()
                .map(|span| Diagnostic {
                    range: range(span.start, span.end),
                    severity: Some(DiagnosticSeverity::HINT),
                    code: Some(lsp_types::NumberOrString::String(
                        "unreachable-code".to_owned(),
                    )),
                    source: Some("php-ls".to_owned()),
                    message: "Unreachable code".to_owned(),
                    tags: Some(vec![DiagnosticTag::UNNECESSARY]),
                    ..Diagnostic::default()
                }),
        );
    }
    if server.config.diagnostics.return_types {
        diagnostics.extend(analysis.return_checks.iter().filter_map(|check| {
            let (code, message) = return_type_error(server, analysis, check)?;
            Some(Diagnostic {
                range: range(check.span.start, check.span.end),
                severity: Some(DiagnosticSeverity::WARNING),
                code: Some(lsp_types::NumberOrString::String(code.to_owned())),
                source: Some("php-ls".to_owned()),
                message,
                ..Diagnostic::default()
            })
        }));
    }
    if server.config.diagnostics.phpdoc_types {
        phpdoc::check(server, text, &range, analysis, &mut diagnostics);
    }
    if server.config.diagnostics.deprecated_symbols {
        deprecation::check(server, &range, analysis, &mut diagnostics);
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
    let reference_range = |_: usize, span: php_ast::Span| {
        ((span.start as usize) < text.len()).then(|| range(span.start, span.end))
    };
    if classes {
        undefined_names(
            server,
            analysis,
            RefKind::Class,
            &reference_range,
            &mut diagnostics,
        );
    }
    if constants && !defines_constants(analysis) {
        undefined_names(
            server,
            analysis,
            RefKind::Const,
            &reference_range,
            &mut diagnostics,
        );
    }
    if functions {
        undefined_names(
            server,
            analysis,
            RefKind::Function,
            &reference_range,
            &mut diagnostics,
        );
    }
    if members {
        for reference in &analysis.member_refs {
            if reference.kind != MemberKind::Method
                || reference.name.is_empty()
                || reference.name.starts_with("__")
                || reference.name.eq_ignore_ascii_case("cases")
                || reference.span.start as usize >= text.len()
            {
                continue;
            }
            let Some(receiver) = references::method_receiver_for_ref(server, reference) else {
                continue;
            };
            let Some(class) = types::class_of(&receiver) else {
                continue;
            };
            // An unknown class is either incomplete indexing or already
            // reported by the class check; a trait's `$this` may be any user.
            if !known_class(server, &class) || is_trait(server, &class) {
                continue;
            }
            let sources = types::member_sources(&server.index, &receiver);
            if !matches!(
                types::method_from_sources(&server.index, &sources, &reference.name).0,
                crate::analysis::methods::MethodLookup::Missing
            ) || sources.iter().any(|(owner, _)| {
                server
                    .index
                    .documented_methods(owner)
                    .is_some_and(|(_, _, _, methods)| {
                        let is_static = util::method_is_static(analysis, reference);
                        methods.iter().any(|entry| {
                            entry.method.is_static == is_static
                                && entry.method.name.eq_ignore_ascii_case(&reference.name)
                        })
                    })
                    || ["__call", "__callStatic"].into_iter().any(|name| {
                        util::member_target_in(server, owner, MemberKind::Method, name).is_some()
                    })
            }) {
                continue;
            }
            diagnostics.push(Diagnostic {
                range: range(reference.span.start, reference.span.end),
                severity: Some(DiagnosticSeverity::WARNING),
                source: Some("php-ls".to_owned()),
                message: format!(
                    "Undefined method {}::{}",
                    crate::analysis::display_type_name(&class),
                    reference.name
                ),
                ..Diagnostic::default()
            });
        }
    }
    if variables {
        diagnostics.extend(
            analysis
                .vars
                .iter()
                .filter(|occurrence| occurrence.unbound_this)
                .map(|occurrence| {
                    unbound_this_diagnostic(range(occurrence.span.start, occurrence.span.end))
                }),
        );
        let unbound = UnboundVariableReads::new(analysis, text.len());
        if !unbound.reads.is_empty() {
            let mut writes = HashMap::new();
            for call in &analysis.calls {
                let args = unbound
                    .possible_outputs(call)
                    .map(|(_, arg, scope)| (arg, scope));
                add_by_ref_writes(server, analysis, call, args, &mut writes);
            }
            diagnostics.extend(unbound.reads.iter().filter_map(|read| {
                let occurrence = read.occurrence;
                variable_warning(&writes, &read.sites, &occurrence.name, || {
                    range(occurrence.span.start, occurrence.span.end)
                })
            }));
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
            let Some(receiver) = references::receiver_type(
                server,
                &reference.receiver,
                reference.enclosing_class.as_deref(),
            ) else {
                continue;
            };
            let Some(class) = types::class_of(&receiver) else {
                continue;
            };
            // stdClass accepts any name; magic accessors make any name legal.
            if !known_class(server, &class)
                || is_trait(server, &class)
                || class.eq_ignore_ascii_case("stdClass")
                || is_a(server, &class, "stdClass")
                || allows_dynamic_properties(server, &class)
            {
                continue;
            }
            let instance = util::is_named_instance_property(reference, text);
            if types::member_sources(&server.index, &receiver)
                .iter()
                .any(|(owner, _)| {
                    util::member_target_in(server, owner, MemberKind::Property, &reference.name)
                        .is_some()
                        || (instance
                            && server.index.documented_properties(owner).is_some_and(
                                |(_, _, _, properties)| {
                                    properties.iter().any(|p| p.param.name == reference.name)
                                },
                            ))
                        || ["__get", "__set"].into_iter().any(|name| {
                            util::member_target_in(server, owner, MemberKind::Method, name)
                                .is_some()
                        })
                })
            {
                continue;
            }
            diagnostics.push(Diagnostic {
                range: range(reference.span.start, reference.span.end),
                severity: Some(DiagnosticSeverity::WARNING),
                source: Some("php-ls".to_owned()),
                message: format!(
                    "Undefined property {}::${}",
                    crate::analysis::display_type_name(&class),
                    reference.name
                ),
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
            let Some(receiver) = references::receiver_type(
                server,
                &reference.receiver,
                reference.enclosing_class.as_deref(),
            ) else {
                continue;
            };
            let Some(class) = types::class_of(&receiver) else {
                continue;
            };
            // An unknown class is an incomplete index; enum cases share the
            // class-const key, and `cases()` was skipped above.
            if !known_class(server, &class)
                || types::member_sources(&server.index, &receiver)
                    .iter()
                    .any(|(owner, _)| {
                        util::member_target_in(
                            server,
                            owner,
                            MemberKind::ClassConst,
                            &reference.name,
                        )
                        .is_some()
                    })
            {
                continue;
            }
            diagnostics.push(Diagnostic {
                range: range(reference.span.start, reference.span.end),
                severity: Some(DiagnosticSeverity::WARNING),
                source: Some("php-ls".to_owned()),
                message: format!(
                    "Undefined class constant {}::{}",
                    crate::analysis::display_type_name(&class),
                    reference.name
                ),
                ..Diagnostic::default()
            });
        }
    }
    if type_errors {
        diagnostics.extend(analysis.member_refs.iter().filter_map(|reference| {
            let message = invalid_static_call(server, analysis, reference)?;
            Some(Diagnostic {
                range: range(reference.span.start, reference.span.end),
                severity: Some(DiagnosticSeverity::WARNING),
                code: Some(lsp_types::NumberOrString::String(
                    "invalid-static-call".to_owned(),
                )),
                source: Some("php-ls".to_owned()),
                message,
                ..Diagnostic::default()
            })
        }));
        for call in &analysis.calls {
            if let CallTarget::Callable(target) = &call.target
                && let types::CallbackResult::Branches(branches) = target.as_ref()
            {
                check_callable_branches(server, analysis, call, branches, &range, &mut diagnostics);
            } else {
                let signature = call_signature(server, analysis, call);
                check_call_arguments(
                    server,
                    analysis,
                    call,
                    signature.as_ref(),
                    false,
                    &range,
                    &mut diagnostics,
                );
            }
        }
    }
    diagnostics
}

fn check_callable_branches(
    server: &Server,
    analysis: &FileAnalysis,
    call: &CallSite,
    branches: &[types::CallbackResult],
    range: &impl Fn(u32, u32) -> Range,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut common = Vec::new();
    let mut branch_diagnostics = Vec::new();
    for (index, branch) in branches.iter().enumerate() {
        let Some(signature) = callable_signature(server, analysis, branch) else {
            // Binding rules such as duplicate written names can still be
            // checked without a signature.
            check_call_arguments(server, analysis, call, None, true, range, diagnostics);
            return;
        };
        check_call_arguments(
            server,
            analysis,
            call,
            Some(&signature),
            true,
            range,
            &mut branch_diagnostics,
        );
        if branch_diagnostics.is_empty() {
            return;
        }
        if index == 0 {
            std::mem::swap(&mut common, &mut branch_diagnostics);
        } else {
            common.retain(|item| branch_diagnostics.contains(item));
            branch_diagnostics.clear();
        }
    }
    if common.is_empty() {
        diagnostics.push(Diagnostic {
            range: range(call.span.start, call.span.end),
            severity: Some(DiagnosticSeverity::WARNING),
            code: Some(lsp_types::NumberOrString::String(
                "callable-arguments".to_owned(),
            )),
            source: Some("php-ls".to_owned()),
            message: "No possible callable target accepts these arguments".to_owned(),
            ..Diagnostic::default()
        });
    } else {
        diagnostics.extend(common);
    }
}

fn check_call_arguments(
    server: &Server,
    analysis: &FileAnalysis,
    call: &CallSite,
    signature: Option<&Signature<'_>>,
    definite: bool,
    range: &impl Fn(u32, u32) -> Range,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let strict_types = analysis.strict_types;
    // An omitted name in a PHPDoc signature gives no evidence of how
    // a written name binds to that slot.
    let signature = signature.filter(|signature| {
        !signature.params.iter().any(|param| param.name.is_empty())
            || !call.args.iter().any(|arg| arg.name.is_some() || arg.unpack)
    });
    if let Some((span, message)) = argument_binding_error(call, signature) {
        diagnostics.push(Diagnostic {
            range: range(span.start, span.end),
            severity: Some(DiagnosticSeverity::WARNING),
            code: Some(lsp_types::NumberOrString::String(
                "argument-binding".to_owned(),
            )),
            source: Some("php-ls".to_owned()),
            message,
            ..Diagnostic::default()
        });
        return;
    }
    let Some(signature) = signature.filter(|_| !call.args.is_empty()) else {
        return;
    };
    let aliases = signature
        .doc
        .as_ref()
        .and(signature.declaration)
        .and_then(|decl| decl.container.as_deref())
        .and_then(|owner| types::ClassTypeAliases::new(&server.index, owner));
    let phpdoc = signature
        .doc
        .as_deref()
        .filter(|doc| {
            doc.contains("@template")
                || doc.contains('<')
                || doc.contains("[]")
                || doc.contains("callable(")
                || doc.contains("Closure(")
                || types::has_doc_projection(doc)
                || aliases.is_some()
        })
        .map(crate::analysis::docblock::parse);
    let dependent = phpdoc.as_ref().map_or_else(Vec::new, |doc| {
        dependent_call_arguments(server, call, signature, doc)
    });
    for arg in &call.args {
        let Some((position, param)) = param_at(signature, &call.args, arg) else {
            continue;
        };
        if let Some((_, expected, actual)) = dependent
            .iter()
            .find(|(index, _, _)| *index == arg.index as usize)
            && dependent_types_disjoint(server, expected, actual)
        {
            diagnostics.push(Diagnostic {
                range: range(arg.span.start, arg.span.end),
                severity: Some(DiagnosticSeverity::WARNING),
                code: Some(lsp_types::NumberOrString::String(
                    "phpdoc-dependent-argument".to_owned(),
                )),
                source: Some("php-ls".to_owned()),
                message: format!(
                    "Argument #{position} (${}) expects {}, {} given",
                    param.name,
                    describe_dependent_type(expected),
                    describe_dependent_type(actual),
                ),
                ..Diagnostic::default()
            });
            continue;
        }
        let given = types::resolve_value(&server.index, &arg.ty);
        if let Some(doc) = &phpdoc
            && let Some(problem) = callback_contract_error(
                server,
                analysis,
                call,
                arg,
                signature,
                aliases,
                (doc, &param.name),
                &given,
            )
        {
            diagnostics.push(Diagnostic {
                range: range(arg.span.start, arg.span.end),
                severity: Some(DiagnosticSeverity::WARNING),
                code: Some(lsp_types::NumberOrString::String(
                    "phpdoc-callable-argument".into(),
                )),
                source: Some("php-ls".into()),
                message: format!("Argument #{position} (${}): {problem}", param.name),
                ..Diagnostic::default()
            });
            continue;
        }
        if let Some(doc) = &phpdoc
            && !doc.template_bounds.is_empty()
            && let Some((template, bound, actual)) = types::argument_bound_violation(
                &server.index,
                doc,
                &signature.ctx,
                &param.name,
                &given,
            )
            && (!definite
                || !matches!(actual, TypeRef::Union(_))
                || dependent_types_disjoint(server, &bound, &actual))
        {
            diagnostics.push(Diagnostic {
                range: range(arg.span.start, arg.span.end),
                severity: Some(DiagnosticSeverity::WARNING),
                source: Some("php-ls".to_owned()),
                message: format!(
                    "Argument #{position} (${}) binds {template} to {}, outside its bound {}",
                    param.name,
                    types::describe(&actual),
                    types::describe(&bound),
                ),
                ..Diagnostic::default()
            });
            continue;
        }
        if let Some(doc) = &phpdoc
            && let Some(expected) = types::generic_argument_violation(
                &server.index,
                doc,
                &signature.ctx,
                aliases.as_ref(),
                &param.name,
                &given,
            )
        {
            diagnostics.push(Diagnostic {
                range: range(arg.span.start, arg.span.end),
                severity: Some(DiagnosticSeverity::WARNING),
                source: Some("php-ls".to_owned()),
                message: format!(
                    "Argument #{position} (${}) expects {}, {} given",
                    param.name,
                    types::describe(&expected),
                    types::describe(&given),
                ),
                ..Diagnostic::default()
            });
            continue;
        }
        let expected = match &param.documented_type {
            Some(ty) => ty.clone(),
            None => {
                let Some(ty) = param.ty.as_deref() else {
                    continue;
                };
                types::parse_type_text(
                    ty,
                    &signature.ctx,
                    signature.class.as_deref(),
                    signature.parent.as_deref(),
                )
            }
        };
        // Unknown on either side means an incomplete index or another
        // autoloader; staying quiet keeps the check usable.
        if expected == TypeRef::Unknown || given == TypeRef::Unknown {
            continue;
        }
        let mismatch = if param.documented_type.is_some() {
            types::documented_callable_argument_mismatch(&server.index, &arg.ty, &expected)
        } else if definite {
            // A string without a known literal value might be numeric.
            let numeric_string = match &arg.ty {
                TypeRef::StringLiteral(value) => crate::analysis::symbols::is_numeric_string(value),
                _ => true,
            };
            definitely_incompatible(server, &expected, &given, !strict_types, numeric_string)
        } else {
            !compatible(server, &expected, &given, !strict_types, arg.numeric_string)
        };
        if !mismatch {
            continue;
        }
        let name = if param.name.is_empty() {
            String::new()
        } else {
            format!(" (${})", param.name)
        };
        diagnostics.push(Diagnostic {
            range: range(arg.span.start, arg.span.end),
            severity: Some(DiagnosticSeverity::WARNING),
            source: Some("php-ls".to_owned()),
            message: format!(
                "Argument #{position}{name} must be of type {}, {} given",
                types::describe(&expected),
                if matches!(given, TypeRef::ArrayShape(..)) {
                    "array".to_owned()
                } else {
                    types::describe(&given)
                }
            ),
            ..Diagnostic::default()
        });
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "The diagnostic shares call-site and type-resolution context with its caller"
)]
fn callback_contract_error(
    server: &Server,
    records: &IndexedRecords,
    call: &CallSite,
    arg: &CallArg,
    signature: &Signature<'_>,
    aliases: Option<types::ClassTypeAliases<'_>>,
    (doc, name): (&crate::analysis::docblock::DocBlock, &str),
    given: &TypeRef,
) -> Option<String> {
    let annotation = doc.params.iter().find(|entry| entry.name == name)?;
    if aliases.is_none() && !annotation.type_text.contains('(') {
        return None;
    }
    let target = if let Some(callback) = call
        .callback_returns
        .iter()
        .find(|item| item.position == arg.index as usize)
        && callback.result.is_call_target()
    {
        Cow::Borrowed(callback.result.as_ref())
    } else if let TypeRef::LocalDocAlias(alias) = &arg.ty {
        Cow::Owned(types::CallbackResult::DocumentedCallable(Arc::clone(alias)))
    } else if matches!(given, TypeRef::Class(_) | TypeRef::Generic(..))
        && types::class_of(given).is_some_and(|class| !class.eq_ignore_ascii_case("Closure"))
    {
        Cow::Owned(types::CallbackResult::MethodCallable {
            receiver: given.clone(),
            name: "__invoke".into(),
            method_static: false,
            first_class: false,
            method_scope: None,
            late_static: false,
        })
    } else {
        return None;
    };
    let index = &server.index;
    let owner = signature
        .declaration
        .and_then(|decl| decl.container.as_deref());
    let receiver = (call.receiver_type != TypeRef::Unknown)
        .then(|| types::resolve_value(index, &call.receiver_type));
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
    let expected = types::documented_callable_contract(
        index,
        &annotation.type_text,
        aliases,
        &signature.ctx,
        receiver.as_ref(),
        &bindings,
        owner,
    )?;
    known_callback_error(server, records, &expected, &target)
}

fn known_callback_error(
    server: &Server,
    records: &IndexedRecords,
    expected: &types::CallableContract,
    target: &types::CallbackResult,
) -> Option<String> {
    if let types::CallbackResult::Branches(branches) = target {
        let problems: Option<Vec<_>> = branches
            .iter()
            .map(|branch| known_callback_error(server, records, expected, branch))
            .collect();
        return problems.filter(|items| !items.is_empty()).map(|items| {
            if items.iter().all(|item| item == &items[0]) {
                items[0].clone()
            } else {
                "no possible callback satisfies the documented signature".into()
            }
        });
    }
    let actual = callable_signature(server, records, target)?;
    if expected.closure_only
        && matches!(
            target,
            types::CallbackResult::FunctionCallable {
                first_class: false,
                ..
            } | types::CallbackResult::MethodCallable {
                first_class: false,
                ..
            }
        )
    {
        return Some("the documented signature requires a Closure".into());
    }
    let allowed = expected
        .params
        .iter()
        .rposition(|param| !param.optional && !param.variadic)
        .map_or(0, |position| position + 1);
    let needs = actual
        .params
        .iter()
        .rposition(|param| !param.has_default && !param.variadic)
        .map_or(0, |position| position + 1);
    if needs > allowed {
        return Some(format!(
            "callback requires {needs} parameters but the signature permits {allowed}"
        ));
    }
    let expected_rest = expected.params.last().filter(|param| param.variadic);
    let actual_rest = actual.params.last().filter(|param| param.variadic);
    if actual.builtin
        && actual_rest.is_none()
        && (expected_rest.is_some() || expected.params.len() > actual.params.len())
    {
        return Some("callback cannot accept all arguments permitted by the signature".into());
    }
    for position in 0..expected.params.len().max(actual.params.len()) {
        let Some(input) = expected.params.get(position).or(expected_rest) else {
            break;
        };
        let Some(param) = actual.params.get(position).or(actual_rest) else {
            break;
        };
        if param.by_ref && !input.by_ref {
            return Some(format!(
                "callback parameter #{} requires a reference",
                position + 1
            ));
        }
        let ty = param.documented_type.clone().or_else(|| {
            param.ty.as_deref().map(|text| {
                types::parse_type_text(
                    text,
                    &actual.ctx,
                    actual.class.as_deref(),
                    actual.parent.as_deref(),
                )
            })
        });
        if let Some(ty) = ty
            && input
                .ty
                .alternatives()
                .iter()
                .any(|input| definitely_incompatible(server, &ty, input, false, true))
        {
            return Some(format!(
                "callback parameter #{} cannot accept {}",
                position + 1,
                types::describe(&input.ty)
            ));
        }
    }
    if matches!(
        expected.output,
        TypeRef::Unknown | TypeRef::Scalar("mixed" | "void")
    ) {
        return None;
    }
    let index = &server.index;
    let output = if let Some(text) = &actual.return_type {
        types::parse_type_text(
            text,
            &actual.ctx,
            actual.class.as_deref(),
            actual.parent.as_deref(),
        )
    } else {
        let args = types::CallArguments {
            values: expected
                .params
                .iter()
                .take(allowed)
                .map(|param| (None, param.ty.clone()))
                .collect(),
            ..Default::default()
        };
        types::callable_return(index, target, &args, None)
    };
    output
        .alternatives()
        .iter()
        .any(|ty| types::documented_callable_argument_mismatch(index, ty, &expected.output))
        .then(|| {
            format!(
                "callback returns {}, expected {}",
                types::describe(&output),
                types::describe(&expected.output)
            )
        })
}

/// `define()` can create any constant at runtime, so a file that calls it is
/// not checked for undefined constants. Constants defined in other files are
/// a known blind spot of the same kind.
fn defines_constants(analysis: &FileAnalysis) -> bool {
    analysis.calls.iter().any(|call| {
        matches!(&call.target, CallTarget::Function(name)
            if name_text(name).eq_ignore_ascii_case("define"))
    })
}

struct ParamSig {
    name: String,
    ty: Option<String>,
    documented_type: Option<TypeRef>,
    by_ref: bool,
    variadic: bool,
    has_default: bool,
}

struct Signature<'a> {
    builtin: bool,
    declaration: Option<&'a crate::analysis::Decl>,
    doc: Option<String>,
    params: Vec<ParamSig>,
    return_type: Option<String>,
    /// namespace context the parameter types were written in
    ctx: NsContext,
    /// declaring class, for `self`/`static`
    class: Option<String>,
    /// its parent, for `parent`
    parent: Option<String>,
}

fn dependent_call_arguments(
    server: &Server,
    call: &crate::analysis::CallSite,
    signature: &Signature<'_>,
    doc: &crate::analysis::docblock::DocBlock,
) -> Vec<(usize, TypeRef, TypeRef)> {
    let Some(decl) = signature.declaration else {
        return Vec::new();
    };
    if !doc
        .params
        .iter()
        .any(|param| types::has_doc_projection(&param.type_text))
        && !doc
            .template_bounds
            .iter()
            .any(|(_, bound)| types::has_doc_projection(bound))
    {
        return Vec::new();
    }
    // An unpack or duplicate binding makes the related arguments ambiguous.
    let mut slots = HashSet::new();
    if !call.args.iter().all(|arg| {
        param_at(signature, &call.args, arg)
            .is_some_and(|(position, param)| !param.variadic && slots.insert(position))
    }) {
        return Vec::new();
    }
    let receiver = if matches!(&call.target, CallTarget::Method { .. }) {
        let ty = types::resolve_value(&server.index, &call.receiver_type);
        let mut branches = ty
            .alternatives()
            .iter()
            .filter(|ty| **ty != TypeRef::Scalar("null"));
        match (branches.next(), branches.next()) {
            (Some(ty), None) if types::class_of(ty).is_some() => Some(ty.clone()),
            _ => return Vec::new(),
        }
    } else {
        None
    };
    types::dependent_argument_types(
        &server.index,
        decl,
        doc,
        &signature.ctx,
        receiver.as_ref(),
        &call.return_arguments(),
    )
}

fn dependent_types_disjoint(server: &Server, expected: &TypeRef, actual: &TypeRef) -> bool {
    match (expected, actual) {
        (TypeRef::Union(parts), _) => parts
            .iter()
            .all(|part| dependent_types_disjoint(server, part, actual)),
        (_, TypeRef::Union(parts)) => parts
            .iter()
            .all(|part| dependent_types_disjoint(server, expected, part)),
        (expected, actual)
            if expected.literal_scalar().is_some() && actual.literal_scalar().is_some() =>
        {
            expected != actual
        }
        (TypeRef::ClassString(expected), TypeRef::ClassString(actual)) => expected != actual,
        _ => {
            types::known(&server.index, expected)
                && types::known(&server.index, actual)
                && definitely_incompatible(server, expected, actual, false, false)
        }
    }
}

fn describe_dependent_type(ty: &TypeRef) -> String {
    match ty {
        TypeRef::StringLiteral(value) => format!("{value:?}"),
        TypeRef::IntegerArgument(value) => value.to_string(),
        TypeRef::Union(parts) => parts
            .iter()
            .map(describe_dependent_type)
            .collect::<Vec<_>>()
            .join("|"),
        ty => types::describe(ty),
    }
}

fn call_signature<'a>(
    server: &'a Server,
    records: &'a IndexedRecords,
    call: &CallSite,
) -> Option<Signature<'a>> {
    match &call.target {
        CallTarget::Function(name) => function_signature(server, records, name, call.ctx),
        CallTarget::Callable(target) => callable_signature(server, records, target),
        CallTarget::Constructor { class } => constructor_signature(server, class),
        CallTarget::AnonymousConstructor { target, .. } => match target {
            crate::analysis::AnonymousConstructor::Declared(index) => {
                let decl = records.decls.get(*index)?;
                let context = records.contexts.get(decl.ctx as usize)?;
                Some(declaration_signature(server, decl, context))
            }
            crate::analysis::AnonymousConstructor::Inherited { .. }
            | crate::analysis::AnonymousConstructor::Composed(_) => {
                let (owner, member) = util::anonymous_constructor_target(server, target)?;
                signature_for_member(server, &owner, member)
            }
        },
        CallTarget::Method { receiver, name, .. } => {
            let ty = types::resolve_value(&server.index, &call.receiver_type);
            use crate::analysis::methods::MethodLookup;
            match resolved_method(server, &ty, name) {
                MethodLookup::Found(owner, target, _) => {
                    return signature_for_member(
                        server,
                        &owner,
                        util::method_member_target(target),
                    );
                }
                MethodLookup::Conflict => return None,
                MethodLookup::Missing => {}
            }
            let class = util::receiver_class(server, receiver, call.enclosing_class.as_deref())?;
            member_signature(server, &class, name)
        }
    }
}

fn resolved_method<'a>(
    server: &'a Server,
    receiver: &TypeRef,
    name: &str,
) -> crate::analysis::methods::MethodLookup<'a> {
    use crate::analysis::methods::MethodLookup;
    let mut targets = receiver.alternatives().iter().filter_map(types::class_of);
    if let Some(first) = targets.next()
        && targets.any(|other| !other.eq_ignore_ascii_case(&first))
    {
        return MethodLookup::Conflict;
    }
    let sources = types::member_sources(&server.index, receiver);
    types::method_from_sources(&server.index, &sources, name).0
}

fn callable_signature<'a>(
    server: &'a Server,
    records: &'a IndexedRecords,
    target: &types::CallbackResult,
) -> Option<Signature<'a>> {
    use crate::analysis::methods::MethodLookup;
    match target {
        types::CallbackResult::FunctionCallable { candidates, .. } => {
            signature_for_function_candidates(server, candidates)
        }
        types::CallbackResult::MethodCallable {
            receiver,
            name,
            method_static,
            first_class,
            ..
        } => {
            let receiver = types::resolve_value(&server.index, receiver);
            let MethodLookup::Found(owner, target, _) = resolved_method(server, &receiver, name)
            else {
                return None;
            };
            if *method_static && !*first_class && !target.is_static() {
                return None;
            }
            signature_for_member(server, &owner, util::method_member_target(target))
        }
        types::CallbackResult::ClosureCallable { signature, .. } => Some(Signature {
            builtin: false,
            declaration: None,
            doc: signature.doc.clone(),
            params: signature.params.iter().map(project_param).collect(),
            return_type: signature.return_type.clone(),
            ctx: records.contexts.get(signature.ctx as usize)?.clone(),
            class: signature.class.clone(),
            parent: signature
                .class
                .as_deref()
                .and_then(|class| server.index.class_parent(class)),
        }),
        types::CallbackResult::DocumentedCallable(alias) => Some(Signature {
            builtin: false,
            declaration: None,
            doc: None,
            return_type: None,
            params: alias
                .callable_parameters(&server.index)?
                .into_iter()
                .map(|param| ParamSig {
                    name: param.name,
                    ty: None,
                    documented_type: Some(param.ty),
                    by_ref: param.by_ref,
                    variadic: param.variadic,
                    has_default: param.optional,
                })
                .collect(),
            ctx: NsContext::default(),
            class: None,
            parent: None,
        }),
        _ => None,
    }
}

fn function_signature<'a>(
    server: &'a Server,
    records: &IndexedRecords,
    name: &php_ast::Name,
    ctx: u32,
) -> Option<Signature<'a>> {
    let context = records.contexts.get(ctx as usize)?;
    signature_for_function_candidates(server, &context.function_candidates(name))
}

fn signature_for_function_candidates<'a>(
    server: &'a Server,
    candidates: &[String],
) -> Option<Signature<'a>> {
    for fqn in candidates {
        let locations = server.index.function_decls(fqn);
        if !locations.is_empty() {
            return match locations.as_slice() {
                [location] => project_signature(server, location),
                _ => None,
            };
        }
    }
    let builtin = candidates.iter().find_map(|fqn| builtins::function(fqn))?;
    Some(Signature {
        builtin: true,
        declaration: None,
        doc: None,
        params: builtin.params.iter().map(builtin_param).collect(),
        return_type: builtin.return_type.map(str::to_owned),
        ctx: NsContext::new(String::new()),
        class: None,
        parent: None,
    })
}

fn constructor_signature<'a>(server: &'a Server, class: &str) -> Option<Signature<'a>> {
    if let Some((owner, target)) = util::constructor_target(server, class) {
        signature_for_member(server, &owner, target)
    } else {
        member_signature(server, class, "__construct")
    }
}

fn member_signature<'a>(server: &'a Server, class: &str, name: &str) -> Option<Signature<'a>> {
    signature_for_member(
        server,
        class,
        util::member_target(server, class, MemberKind::Method, name)?,
    )
}

fn signature_for_member<'a>(
    server: &'a Server,
    class: &str,
    target: MemberTarget,
) -> Option<Signature<'a>> {
    match target {
        MemberTarget::Project(location) => project_signature(server, &location),
        MemberTarget::Builtin(member) => {
            let builtin = builtins::class(class);
            Some(Signature {
                builtin: true,
                declaration: None,
                doc: None,
                params: member.params.iter().map(builtin_param).collect(),
                return_type: member.return_type.map(str::to_owned),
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

fn project_signature<'a>(
    server: &'a Server,
    location: &crate::analysis::index::DeclLocation,
) -> Option<Signature<'a>> {
    let decl = server.index.decl(location)?;
    let file = server.index.file(&location.path)?;
    let ctx = file.contexts.get(decl.ctx as usize)?;
    Some(declaration_signature(server, decl, ctx))
}

fn declaration_signature<'a>(
    server: &Server,
    decl: &'a crate::analysis::Decl,
    ctx: &NsContext,
) -> Signature<'a> {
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
    Signature {
        builtin: false,
        declaration: Some(decl),
        doc: decl.doc.clone(),
        params: decl.params.iter().map(project_param).collect(),
        return_type: decl.return_type.clone(),
        ctx: ctx.clone(),
        class,
        parent,
    }
}

struct ArgumentBindings<'a> {
    params: &'a [ParamSig],
    supplied: smallvec::SmallVec<[bool; 8]>,
    names: HashSet<&'a str>,
    positional: usize,
    variadic: bool,
    has_signature: bool,
    is_builtin: bool,
    unknown_unpack: bool,
}

impl<'a> ArgumentBindings<'a> {
    fn bind(&mut self, name: Option<&'a str>) -> Result<(), String> {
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
                } else if self.is_builtin && !self.variadic {
                    return Err(format!(
                        "Too many arguments, expected at most {}",
                        self.params.len()
                    ));
                }
                self.positional += 1;
            }
        }
        Ok(())
    }
}

fn argument_binding_error(
    call: &CallSite,
    signature: Option<&Signature<'_>>,
) -> Option<(php_ast::Span, String)> {
    let mut unpacked = false;
    let mut written_named = false;
    let params = signature.map_or(&[][..], |signature| &signature.params);
    let mut bindings = ArgumentBindings {
        params,
        supplied: smallvec::SmallVec::from_elem(false, params.len()),
        names: HashSet::new(),
        positional: 0,
        variadic: params.last().is_some_and(|param| param.variadic),
        has_signature: signature.is_some(),
        is_builtin: signature.is_some_and(|signature| signature.builtin),
        unknown_unpack: false,
    };
    for arg in &call.args {
        if arg.unpack {
            if written_named {
                return Some((
                    arg.span,
                    "Cannot use argument unpacking after named arguments".into(),
                ));
            }
            unpacked = true;
            if arg.literal_unpack
                && let TypeRef::ArrayShape(fields, false) = &arg.ty
            {
                for (key, _) in fields {
                    let integer = key
                        .parse::<i64>()
                        .is_ok_and(|value| value.to_string() == *key);
                    if let Err(message) = bindings.bind((!integer).then_some(key.as_str())) {
                        return Some((arg.span, message));
                    }
                }
            } else {
                bindings.unknown_unpack = true;
            }
            continue;
        }
        if arg.name.is_some() {
            written_named = true;
        } else if unpacked && !written_named {
            return Some((
                arg.span,
                "Cannot use positional argument after argument unpacking".into(),
            ));
        }
        if let Err(message) = bindings.bind(arg.name.as_deref()) {
            return Some((arg.span, message));
        }
    }
    if bindings.unknown_unpack {
        return None;
    }
    // A default before the last required parameter is effectively required.
    let required = params
        .iter()
        .rposition(|param| !param.has_default && !param.variadic)?
        + 1;
    let omitted = bindings.supplied[..required]
        .iter()
        .position(|present| !present)?;
    let name = &params[omitted].name;
    let name = if name.is_empty() {
        String::new()
    } else {
        format!(" (${name})")
    };
    Some((
        call.span,
        format!("Required argument #{}{name} is missing", omitted + 1),
    ))
}

/// The declared parameter an argument binds to, with its 1-based position.
fn param_at<'a>(
    signature: &'a Signature<'_>,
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
        if let Some((index, param)) = signature
            .params
            .iter()
            .enumerate()
            .find(|(_, param)| param.name == *name)
        {
            return (index >= positional || param.variadic).then_some((index + 1, param));
        }
        return signature
            .params
            .last()
            .filter(|param| param.variadic)
            .map(|param| (signature.params.len(), param));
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

/// Resolve calls only when a by-ref write could suppress an undefined read.
fn add_by_ref_writes<'a>(
    server: &Server,
    records: &IndexedRecords,
    call: &'a CallSite,
    args: impl Iterator<Item = (&'a CallArg, usize)>,
    writes: &mut HashMap<(usize, &'a str), u32>,
) {
    let mut args = args.peekable();
    if args.peek().is_none() {
        return;
    }
    let signatures = if let CallTarget::Callable(target) = &call.target {
        let branches = match target.as_ref() {
            types::CallbackResult::Branches(branches) => branches,
            single => std::slice::from_ref(single),
        };
        let Some(signatures) = branches
            .iter()
            .map(|branch| callable_signature(server, records, branch))
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        signatures
    } else {
        call_signature(server, records, call).into_iter().collect()
    };
    if signatures.is_empty() {
        return;
    }
    for (arg, scope) in args {
        if signatures.iter().all(|signature| {
            param_at(signature, &call.args, arg).is_some_and(|(_, param)| param.by_ref)
        }) {
            let name = arg.var.as_deref().expect("output argument has a variable");
            first_variable_write(writes, (scope, name), arg.span.start);
        }
    }
}

fn variable_warning(
    writes: &HashMap<(usize, &str), u32>,
    sites: &[(usize, u32)],
    name: &str,
    range: impl FnOnce() -> Range,
) -> Option<Diagnostic> {
    if sites
        .iter()
        .any(|&(scope, at)| writes.get(&(scope, name)).is_some_and(|write| *write <= at))
    {
        return None;
    }
    Some(Diagnostic {
        range: range(),
        severity: Some(DiagnosticSeverity::WARNING),
        source: Some("php-ls".to_owned()),
        message: format!("Undefined variable ${name}"),
        ..Diagnostic::default()
    })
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

fn return_type_error(
    server: &Server,
    analysis: &FileAnalysis,
    check: &crate::analysis::ReturnCheck,
) -> Option<(&'static str, String)> {
    use crate::analysis::ReturnCheckKind;
    const NATIVE: &str = "return-type";
    let native = check.contract.native.as_ref();
    let (value, numeric_string, arrow) = match &check.kind {
        ReturnCheckKind::Explicit {
            value,
            numeric_string,
            arrow,
        } => (value, numeric_string, arrow),
        ReturnCheckKind::Implicit { stop } => {
            if stop.as_ref().is_some_and(|stop| {
                crate::analysis::reachability::may_stop_before_end(&server.index, analysis, stop)
            }) {
                return None;
            }
            let expected = native?;
            return Some((
                NATIVE,
                if *expected == TypeRef::Scalar("never") {
                    "A never-returning callable may reach its end".to_owned()
                } else {
                    format!(
                        "The callable may reach its end without returning a value of type {}",
                        types::describe(expected)
                    )
                },
            ));
        }
    };
    let given = value
        .as_ref()
        .map(|value| types::resolved_return_value(&server.index, value));
    if let Some(expected) = native
        && let Some(message) = native_return_type_error(
            server,
            expected,
            given.as_ref(),
            *arrow,
            !analysis.strict_types,
            numeric_string.unwrap_or(true),
        )
    {
        return Some((NATIVE, message));
    }
    let expected = check.contract.documented.as_ref()?;
    let resolved = if matches!(expected, TypeRef::LocalDocAlias(..)) {
        types::resolve_value(&server.index, expected)
    } else {
        types::resolve_doc_type(&server.index, expected.clone())
    };
    let expected = &resolved;
    let given = given.as_ref()?;
    types::documented_return_mismatch(&server.index, value.as_ref()?, given, expected, native).then(
        || {
            (
                "phpdoc-return-type",
                format!(
                    "Return value expects {}, {} returned",
                    describe_dependent_type(expected),
                    describe_dependent_type(given),
                ),
            )
        },
    )
}

fn native_return_type_error(
    server: &Server,
    expected: &TypeRef,
    given: Option<&TypeRef>,
    arrow: bool,
    coercive: bool,
    numeric_string: bool,
) -> Option<String> {
    if *expected == TypeRef::Scalar("void") {
        return given
            .is_some()
            .then(|| "A void callable must not return a value".to_owned());
    }
    if *expected == TypeRef::Scalar("never") && !arrow {
        return Some("A never-returning callable must not return".to_owned());
    }
    let Some(given) = given else {
        return Some("A callable with a declared return type must return a value".to_owned());
    };
    definitely_incompatible(server, expected, given, coercive, numeric_string).then(|| {
        format!(
            "Return value must be of type {}, {} returned",
            types::describe(expected),
            if matches!(given, TypeRef::ArrayShape(..)) {
                "array".to_owned()
            } else {
                types::describe(given)
            },
        )
    })
}

/// Prove disjointness under the file's coercion rules. A possible overlap
/// between the types keeps the check conservative.
fn definitely_incompatible(
    server: &Server,
    expected: &TypeRef,
    given: &TypeRef,
    coercive: bool,
    numeric_string: bool,
) -> bool {
    let compare = |expected, given| {
        definitely_incompatible(server, expected, given, coercive, numeric_string)
    };
    match (expected, given) {
        (_, TypeRef::Unknown | TypeRef::Scalar("mixed" | "never") | TypeRef::Intersection(_)) => {
            false
        }
        (_, TypeRef::Union(parts)) => parts.iter().all(|part| compare(expected, part)),
        (TypeRef::Union(parts), _) => parts.iter().all(|part| compare(part, given)),
        (TypeRef::Intersection(parts), _) => parts.iter().any(|part| compare(part, given)),
        (_, TypeRef::Generic(base, _)) => compare(expected, base),
        (TypeRef::Scalar("never"), _) => true,
        (TypeRef::Scalar("true" | "false"), TypeRef::Scalar("bool")) => false,
        (TypeRef::Scalar("iterable"), TypeRef::Scalar("object")) => false,
        (TypeRef::Scalar("array" | "object") | TypeRef::Class(_), TypeRef::Scalar("iterable")) => {
            false
        }
        (TypeRef::Scalar("string"), TypeRef::Class(_) | TypeRef::Scalar("object")) if coercive => {
            false
        }
        (TypeRef::Class(expected), TypeRef::Class(given))
            if is_decl_kind(server, expected, DeclKind::Interface)
                || is_decl_kind(server, given, DeclKind::Interface)
                || is_a(server, expected, given) =>
        {
            false
        }
        _ => !compatible(server, expected, given, coercive, numeric_string),
    }
}

/// Whether a value of type `given` satisfies `expected`. Coercion is
/// governed by the relevant file's `strict_types` setting.
fn compatible(
    server: &Server,
    expected: &TypeRef,
    given: &TypeRef,
    coercive: bool,
    numeric_string: bool,
) -> bool {
    if *expected == TypeRef::Scalar("mixed") {
        return true;
    }
    if let Some(name) = given.literal_scalar() {
        return compatible(
            server,
            expected,
            &TypeRef::Scalar(name),
            coercive,
            numeric_string,
        );
    }
    if matches!(given, TypeRef::ClassString(_)) {
        return compatible(
            server,
            expected,
            &TypeRef::Scalar("string"),
            coercive,
            numeric_string,
        );
    }
    if matches!(given, TypeRef::ArrayShape(..)) {
        return compatible(
            server,
            expected,
            &TypeRef::Scalar("array"),
            coercive,
            numeric_string,
        );
    }
    if let TypeRef::Generic(base, _) = given {
        return compatible(server, expected, base, coercive, numeric_string);
    }
    if let TypeRef::Union(parts) = given {
        return parts
            .iter()
            .all(|part| compatible(server, expected, part, coercive, numeric_string));
    }
    match expected {
        TypeRef::IntegerArgument(_) => compatible(
            server,
            &TypeRef::Scalar("int"),
            given,
            coercive,
            numeric_string,
        ),
        TypeRef::StringLiteral(_) => compatible(
            server,
            &TypeRef::Scalar("string"),
            given,
            coercive,
            numeric_string,
        ),
        TypeRef::Unknown
        | TypeRef::Constant(..)
        | TypeRef::FunctionReturn(..)
        | TypeRef::MethodReturn(..)
        | TypeRef::CallableReturn(..)
        | TypeRef::NullsafeChain(..)
        | TypeRef::Narrowed(..)
        | TypeRef::PropertyRead(..)
        | TypeRef::ArrayElement(..)
        | TypeRef::KeyOf(..)
        | TypeRef::ValueOf(..)
        | TypeRef::OffsetType(..)
        | TypeRef::Iteration(..)
        | TypeRef::CallbackParameter(..)
        | TypeRef::LocalDocAlias(..)
        | TypeRef::CallOutput(..)
        | TypeRef::AssertedMember(..)
        | TypeRef::DynamicClass(..) => true,
        TypeRef::ClassString(_) => compatible(
            server,
            &TypeRef::Scalar("string"),
            given,
            coercive,
            numeric_string,
        ),
        TypeRef::ArrayShape(..) => compatible(
            server,
            &TypeRef::Scalar("array"),
            given,
            coercive,
            numeric_string,
        ),
        TypeRef::Generic(base, _) => compatible(server, base, given, coercive, numeric_string),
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
        "mixed" | "void" | "never" => true,
        "callable" => matches!(
            *given_name,
            "string" | "array" | "object" | "iterable" | "mixed" | "callable"
        ),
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
    fn maps_templates_through_implemented_interfaces() {
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.config.diagnostics.type_errors = true;
        let path = std::path::PathBuf::from("/interface-variance.php");
        server.open_document(
            path.clone(),
            1,
            r"<?php
class Animal {}
class Dog extends Animal {}
class Rock {}
/** @template-covariant T */
interface Source {}
/**
 * @template U
 * @extends Source<U>
 */
interface Child extends Source {}
/** @implements Child<Dog> */
class Good implements Child {}
/** @implements Child<Rock> */
class Bad implements Child {}
/** @param Source<Animal> $value */
function read(Source $value) {}
read(new Good());
read(new Bad());
"
            .into(),
        );
        let items = diagnostics(&server, &path);
        assert_eq!(items.len(), 1, "{items:?}");
        assert!(
            items[0]
                .message
                .contains("expects Source<Animal>, Bad given")
        );
    }

    #[test]
    fn checks_nested_variance_through_generic_parents() {
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.config.diagnostics.type_errors = true;
        let path = std::path::PathBuf::from("/nested-variance.php");
        server.open_document(
            path.clone(),
            1,
            r"<?php
class Animal {}
class Dog extends Animal {}
class Rock {}
/** @template-covariant T */
class Source {}
/**
 * @template U
 * @extends Source<U>
 */
class Child extends Source {}
/** @extends Child<Source<Dog>> */
class Good extends Child {}
/** @extends Child<Source<Rock>> */
class Bad extends Child {}
/** @param Source<Source<Animal>> $value */
function read(Source $value) {}
read(new Good());
read(new Bad());
"
            .into(),
        );
        let items = diagnostics(&server, &path);
        assert_eq!(items.len(), 1, "{items:?}");
        assert!(
            items[0]
                .message
                .contains("expects Source<Source<Animal>>, Bad given")
        );
    }

    #[test]
    fn checks_declared_generic_variance_at_calls() {
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.config.diagnostics.type_errors = true;
        let path = std::path::PathBuf::from("/variance.php");
        server.open_document(
            path.clone(),
            1,
            r"<?php
class Animal {}
class Dog extends Animal {}
/** @template-covariant T */
class Producer {}
/** @template-contravariant T */
class Consumer {}
/** @template T */
class Boxed {}
/** @param Producer<Animal> $value */
function produce(Producer $value) {}
/** @param Consumer<Dog> $value */
function consume(Consumer $value) {}
/** @param Boxed<Animal> $value */
function boxAnimal(Boxed $value) {}
/**
 * @param Producer<Dog> $producer
 * @param Consumer<Animal> $consumer
 * @param Boxed<Dog> $box
 */
function calls(Producer $producer, Consumer $consumer, Boxed $box) {
    produce($producer);
    consume($consumer);
    boxAnimal($box);
}
"
            .into(),
        );
        let items = diagnostics(&server, &path);
        assert_eq!(items.len(), 1, "{items:?}");
        assert!(
            items[0]
                .message
                .contains("expects Boxed<Animal>, Boxed<Dog> given")
        );
    }

    #[test]
    fn reports_nested_container_conflicts_without_guessing_unknown_slots() {
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.config.diagnostics.type_errors = true;
        let path = std::path::PathBuf::from("/container-contract.php");
        server.open_document(
            path.clone(),
            1,
            r"<?php
class Animal {}
class Dog extends Animal {}
class Rock {}
/** @template-covariant T */
class Producer {}
/** @param Producer<array<Animal>> $value */
function consume(Producer $value): void {}
/** @param array<callable> $values */
function handlers(array $values): void {}
/**
 * @param Producer<array<Dog>> $dogs
 * @param Producer<array<Rock>> $rocks
 * @param Producer<array<mixed>> $unknown
 * @param array<string> $names
 */
function test(Producer $dogs, Producer $rocks, Producer $unknown, array $names): void {
    consume($dogs);
    consume($rocks);
    consume($unknown);
    handlers($names);
}
"
            .into(),
        );
        let items = diagnostics(&server, &path);
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(
            items[0].message,
            "Argument #1 ($value) expects Producer<array<Animal>>, Producer<array<Rock>> given"
        );
    }

    #[test]
    fn reports_template_bounds_on_inherited_methods_and_constructors() {
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.config.diagnostics.type_errors = true;
        server.open_document(
            "/factory.php".into(),
            1,
            r"<?php namespace Lib;
interface Contract {}
class Bad {}
class Factory {
    /**
     * @template T of Contract
     * @param class-string<T> $type
     */
    public function __construct(string $type) {}
    /**
     * @template T of Contract
     * @param class-string<T> $type
     */
    public static function make(string $type) {}
}
class Child extends Factory {}
"
            .into(),
        );
        let path = std::path::PathBuf::from("/caller.php");
        server.open_document(
            path.clone(),
            1,
            r"<?php
new \Lib\Child(type: \Lib\Bad::class);
\Lib\Child::make(\Lib\Bad::class);
"
            .into(),
        );
        let items = diagnostics(&server, &path);
        assert_eq!(items.len(), 2, "{items:?}");
        assert!(
            items
                .iter()
                .all(|item| item.message.contains("outside its bound Lib\\Contract")),
            "{items:?}"
        );
    }

    #[test]
    fn reports_template_bounds_only_for_known_incompatible_types() {
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.config.diagnostics.type_errors = true;
        server.open_document(
            "/contracts.php".into(),
            1,
            r"<?php namespace Lib;
interface Contract {}
class Good implements Contract {}
class Bad {}
/**
 * @template T of Contract
 * @param class-string<T> $type
 */
function accept(string $type) {}
"
            .into(),
        );
        let path = std::path::PathBuf::from("/caller.php");
        server.open_document(
            path.clone(),
            1,
            r"<?php
\Lib\accept(\Lib\Good::class);
\Lib\accept(type: \Lib\Bad::class);
\Lib\accept(\Lib\Unknown::class);
"
            .into(),
        );
        let items = diagnostics(&server, &path);
        assert_eq!(items.len(), 1, "{items:?}");
        assert!(
            items[0]
                .message
                .contains("binds T to Lib\\Bad, outside its bound Lib\\Contract")
        );
        assert_eq!(items[0].range.start.line, 2);
    }

    #[test]
    fn reports_calls_to_undefined_functions() {
        let source = "<?php\nnamespace App;\nuse function Elsewhere\\unused;\nfunction known() {}\nknown();\nstrlen('x');\nmissing();\nstrlen(...);\nmissingCallable(...);\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_function = true;
        let path = PathBuf::from("/virtual/diagnostics.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Undefined function missing",
                "Undefined function missingCallable"
            ]
        );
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
    fn callable_diagnostics_follow_closures_first_class_methods_and_reassignments() {
        let source = r#"<?php
declare(strict_types=1);
final class Writer {
    public static function seed(&$value): void { $value = 1; }
    public function read(string $name): string { return $name; }
}
function check(bool $flag): void {
    $closure = function (int $number, string $label = 'ok'): int { return $number; };
    $alias = $closure;
    $alias(); // Required argument #1 ($number) is missing
    $alias(number: 'bad'); // Argument #1 ($number) must be of type int, string given
    $alias(number: 1, missing: 'x'); // Unknown named parameter $missing
    $alias(1, 'ok', 2);
    (fn (int $number): int => $number)(); // Required argument #1 ($number) is missing
    $writer = new Writer();
    $read = $writer->read(...);
    $read(4); // Argument #1 ($name) must be of type string, int given
    $seed = Writer::seed(...);
    $seed($output);
    echo $output;
    $assign = static function (&$value): void { $value = 1; };
    $assign($other);
    echo $other;
    $alias = $flag ? $closure : $assign;
    $alias(); // No possible callable target accepts these arguments
}
"#;
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        server.config.diagnostics.undefined_variable = true;
        let path = PathBuf::from("/virtual/callable-signatures.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let mut actual: Vec<_> = diagnostics(&server, &path)
            .into_iter()
            .map(|item| (item.range.start.line as usize, item.message))
            .collect();
        actual.sort_unstable();
        let expected: Vec<_> = source
            .lines()
            .enumerate()
            .filter_map(|(line, text)| {
                text.split_once(" // ")
                    .map(|(_, message)| (line, message.to_owned()))
            })
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn callable_branch_diagnostics_require_every_target_to_reject_the_call() {
        let strict = r#"<?php
declare(strict_types=1);
function read_number(int $value): void {}
function read_pair(int $left, string $right): void {}
function read_callable(callable $value): void {}
final class Reader {
    public function __invoke(string $left, int $right): void {}
}
function check(bool $flag, int|string $either, $unknown): void {
    $shared = $flag ? read_number(...) : fn (int $value) => $value;
    $shared(); // Required argument #1 ($value) is missing
    $shared([]); // Argument #1 ($value) must be of type int, array given
    $shared(unknown: 3); // Unknown named parameter $unknown
    $shared(...['bad' => 1]); // Unknown named parameter $bad
    $shared(...[]); // Required argument #1 ($value) is missing
    $shared(value: 1, value: 2); // Named parameter $value overwrites previous argument
    $shared($either);
    $shared(...$unknown);
    $shared(1, 2);

    $callbacks = $flag ? read_callable(...) : fn (callable $value) => $value;
    $callbacks(3); // Argument #1 ($value) must be of type callable, int given
    $callbacks('read_number');
    $callbacks(read_number(...));
    $callbacks(new Reader());

    $split = $flag ? read_pair(...) : new Reader();
    $split(1, 2); // No possible callable target accepts these arguments
    $split(left: 1, bad: 2); // Unknown named parameter $bad
    $split(1, 'ok');
    $split('ok', 1);
    $split($either, $either);

    $named = match ($flag) {
        true => read_number(...),
        false => fn (string $label) => $label,
    };
    $named(value: []); // No possible callable target accepts these arguments
    $named(value: 1);
    $named(label: 'ok');
    $named(...$unknown);

    if ($flag) {
        $joined = read_number(...);
    } else {
        $joined = fn (string $label) => $label;
    }
    $joined([]); // No possible callable target accepts these arguments
    $joined($unknown);
    $partial = $flag ? read_number(...) : external_target(...);
    $partial([]);
}
"#;
        let weak = r#"<?php
function read_int(int $value): void {}
function check(string $possibly_numeric, bool $flag): void {
    $call = $flag ? read_int(...) : fn (int $value) => $value;
    $call($possibly_numeric);
    $call('42');
    $call('invalid'); // Argument #1 ($value) must be of type int, string given
    $numeric = '42';
    $call($numeric);
    $nonnumeric = 'invalid';
    $call($nonnumeric); // Argument #1 ($value) must be of type int, string given
}
"#;
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        for (path, source) in [
            ("/virtual/callable-branches-strict.php", strict),
            ("/virtual/callable-branches-weak.php", weak),
        ] {
            let path = PathBuf::from(path);
            server.open_document(path.clone(), 1, source.to_owned());
            let mut actual: Vec<_> = diagnostics(&server, &path)
                .into_iter()
                .map(|item| (item.range.start.line as usize, item.message))
                .collect();
            actual.sort_unstable();
            let expected: Vec<_> = source
                .lines()
                .enumerate()
                .filter_map(|(line, text)| {
                    text.split_once(" // ")
                        .map(|(_, message)| (line, message.to_owned()))
                })
                .collect();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn diagnoses_argument_binding_without_rejecting_valid_php_calls() {
        let source = r#"<?php
function pair(int $first, int $second = 2): void {}
function required(int $optional = 1, int $last): void {}
function gather(int ...$items): int { return count($items); }
final class Entry {
    function __construct(int $id) {}
    static function read(int $key): void {}
}
pair(); // Required argument #1 ($first) is missing
pair(second: 3); // Required argument #1 ($first) is missing
pair(1, first: 2); // Named parameter $first overwrites previous argument
pair(first: 1, first: 2); // Named parameter $first overwrites previous argument
pair(first: 1, unknown: 3); // Unknown named parameter $unknown
required(last: 2); // Required argument #1 ($optional) is missing
new Entry(); // Required argument #1 ($id) is missing
Entry::read(); // Required argument #1 ($key) is missing
$callable = pair(...);
$callable(); // Required argument #1 ($first) is missing
strlen("x", 1); // Too many arguments, expected at most 1
strlen(); // Required argument #1 ($string) is missing
gather(extra: []); // Argument #1 ($items) must be of type int, array given
pair(1, 2, 3);
pair(first: 3);
pair(...$unknown);
pair(...[1], second: 3);
pair(...[]); // Required argument #1 ($first) is missing
pair(...['first' => 1], first: 2); // Named parameter $first overwrites previous argument
pair(...['bad' => 1]); // Unknown named parameter $bad
gather(1, items: 2, extra: 3);
"#;
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/argument-binding.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let mut actual: Vec<_> = diagnostics(&server, &path)
            .into_iter()
            .map(|item| (item.range.start.line as usize, item.message))
            .collect();
        actual.sort_unstable();
        let expected: Vec<_> = source
            .lines()
            .enumerate()
            .filter_map(|(line, text)| {
                text.split_once(" // ")
                    .map(|(_, message)| (line, message.to_owned()))
            })
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn diagnoses_definite_static_calls_and_unbound_this_with_php_guards() {
        let source = r"<?php
final class Owner {
    public function member(): void {}
    public function allowed(): void { self::member(); }
    public static function invalid(): void {
        self::member(); // invalid
        $callable = self::member(...); // invalid
        $this->member(); // invalid
        $value = $this ?? null; // invalid
        isset($this->value); // invalid
        @$this->value; // invalid
        isset(($this));
        empty($this);
        @$this;
        isset($this, $this->value);
        if (isset($this)) { $this->member(); }
        $later = function () { $this->member(); self::member(); };
        $static = static fn() => self::member(); // invalid
    }
}
class Other {
    public function call(): void { Owner::member(); } // invalid
}
Owner::member(); // invalid
";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_variable = true;
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/static-object-binding.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let mut actual: Vec<_> = diagnostics(&server, &path)
            .into_iter()
            .map(|item| (item.range.start.line as usize, item.message))
            .collect();
        actual.sort_unstable();
        let mut expected = Vec::new();
        for (line, text) in source
            .lines()
            .enumerate()
            .filter(|(_, text)| text.ends_with("// invalid"))
        {
            let message = if text.contains("$this") {
                "Using $this when not in object context"
            } else {
                "Non-static method Owner::member() cannot be called statically"
            };
            expected.push((line, message.to_owned()));
        }
        assert_eq!(actual, expected);
    }

    #[test]
    fn indexed_variable_diagnostics_preserve_unbound_this() {
        let path =
            std::env::temp_dir().join(format!("php-ls-indexed-this-{}.php", std::process::id()));
        std::fs::write(
            &path,
            "<?php echo $this->templateValue; class Owner { static function check() { isset($this); echo $this; } }",
        )
        .unwrap();
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_variable = true;
        server.index_from_disk(&path);
        assert!(!needs_closed_snapshot(
            &server,
            server.index.file(&path).unwrap(),
            true
        ));
        let indexed = diagnostics_for_document(&server, &path, true);
        assert_eq!(indexed.len(), 1);
        assert_eq!(indexed[0].message, "Using $this when not in object context");
        assert_eq!(indexed, document_diagnostics(&server, &path));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn workspace_variable_fast_path_requires_evidence_from_indexing() {
        let path = std::env::temp_dir().join(format!(
            "php-ls-indexed-variable-{}.php",
            std::process::id()
        ));
        std::fs::write(&path, "<?php $x = 1; echo $x;").unwrap();
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.index_from_disk(&path);
        server.config.diagnostics.undefined_variable = true;
        assert!(needs_closed_snapshot(
            &server,
            server.index.file(&path).unwrap(),
            true
        ));

        server.index_from_disk(&path);
        assert!(!needs_closed_snapshot(
            &server,
            server.index.file(&path).unwrap(),
            true
        ));
        assert!(diagnostics_for_document(&server, &path, true).is_empty());

        std::fs::write(&path, "<?php echo $missing;").unwrap();
        assert_eq!(
            document_diagnostics(&server, &path)[0].message,
            "Undefined variable $missing"
        );
        server.index_from_disk(&path);
        assert!(!needs_closed_snapshot(
            &server,
            server.index.file(&path).unwrap(),
            true
        ));
        assert_eq!(
            diagnostics_for_document(&server, &path, true)[0].message,
            "Undefined variable $missing"
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn indexed_variable_diagnostics_resolve_output_signatures_live() {
        let path =
            std::env::temp_dir().join(format!("php-ls-indexed-output-{}.php", std::process::id()));
        let provider = path.with_extension("provider.php");
        std::fs::write(
            &path,
            "<?php echo '🎛'; initialize($value); echo $value; $read = fn () => $value;",
        )
        .unwrap();
        std::fs::write(&provider, "<?php function initialize(&$value) {}").unwrap();
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_variable = true;
        server.index_from_disk(&path);
        server.index_from_disk(&provider);

        assert!(!needs_closed_snapshot(
            &server,
            server.index.file(&path).unwrap(),
            true
        ));
        assert!(diagnostics_for_document(&server, &path, true).is_empty());
        std::fs::write(&provider, "<?php function initialize($value) {}").unwrap();
        server.index_from_disk(&provider);
        let indexed = diagnostics_for_document(&server, &path, true);
        assert_eq!(indexed.len(), 3);
        assert_eq!(indexed, document_diagnostics(&server, &path));

        server.config.diagnostics.return_types = true;
        assert!(needs_closed_snapshot(
            &server,
            server.index.file(&path).unwrap(),
            true
        ));
        assert_eq!(indexed, diagnostics_for_document(&server, &path, true));
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(provider).unwrap();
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
    fn explicit_value_captures_read_the_outer_variable_at_creation() {
        let source = r"<?php
function check($given) {
    $before = function () use ($late) { return $late; };
    $late = 1;
    $after = function () use ($late, $given) { return $late + $given; };
    $fallback = (function () use ($coalescedMissing) {}) ?? null;
    $silent = @(function () use ($silentMissing) {});
    $reference = function () use (&$referenceLocal) {};
    echo $referenceLocal;
    $nested = fn () => function () use ($nestedLate) { return $nestedLate; };
    $nestedLate = 2;
    $deferred = @(fn () => function () use ($deferredMissing) {});
    preg_match('/x/', 'x', $output);
    $verified = function () use ($output) { return $output; };
    if (isset($maybe)) {
        $guarded = function () use ($maybe) { return $maybe; };
    }
}";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_variable = true;
        let path = std::env::temp_dir().join(format!(
            "php-ls-explicit-capture-{}.php",
            std::process::id()
        ));
        std::fs::write(&path, source).unwrap();
        server.open_document(path.clone(), 1, source.to_owned());
        let items = diagnostics(&server, &path);
        let messages: Vec<_> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Undefined variable $late",
                "Undefined variable $coalescedMissing",
                "Undefined variable $nestedLate",
                "Undefined variable $deferredMissing",
            ]
        );
        for item in &items {
            let line = source.lines().nth(item.range.start.line as usize).unwrap();
            let at = item.range.start.character as usize;
            assert!(line[..at].ends_with("use ("));
        }
        server.close_document(&path);
        assert_eq!(diagnostics_for_document(&server, &path, true), items);
        std::fs::remove_file(path).unwrap();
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
        let source = "<?php\nfunction f($s) {\n    if (isset($opt, $input['k'])) { echo $opt, $input['k']; }\n    if (empty($also)) {}\n    unset($gone);\n    $x = $coalesce ?? 1;\n    $arr['k'] = 1;\n    echo $m[0];\n    preg_match('/x/', $s, $m);\n    echo $m[0];\n}\n";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_variable = true;
        let path = PathBuf::from("/virtual/guarded.php");
        server.open_document(path.clone(), 1, source.to_owned());

        let items = diagnostics(&server, &path);
        let messages: Vec<&str> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(messages, ["Undefined variable $m"]);
        assert_eq!(items[0].range.start.line, 7);
    }

    #[test]
    fn variable_diagnostics_skip_only_the_dynamic_scope() {
        for source in [
            "<?php\nfunction f() {\n    include 'setup.php';\n    echo $from_include;\n}\n",
            "<?php\nextract($_GET);\necho $from_extract;\n",
            "<?php\n$name = 'x';\necho $$name;\n",
            "<?php\nfunction f() {\n    eval('');\n    echo $from_eval;\n}\n",
            "<?php\nnamespace Demo;\nuse function extract as importLocals;\nfunction f() {\n    importLocals($_GET);\n    echo $from_extract;\n}\n",
        ] {
            let (connection, _client) = Connection::memory();
            let mut server = Server::new(connection, Config::default());
            server.config.diagnostics.undefined_variable = true;
            let path = PathBuf::from("/virtual/dynamic.php");
            server.open_document(
                path.clone(),
                1,
                format!("{source}\nfunction isolated() {{ echo $missing; }}"),
            );

            let items = diagnostics(&server, &path);
            let messages: Vec<_> = items.iter().map(|item| item.message.as_str()).collect();
            assert_eq!(messages, ["Undefined variable $missing"], "{source}");
        }
    }

    #[test]
    fn nested_dynamic_scopes_and_function_imports_keep_other_reads_visible() {
        let source = r"<?php
namespace Demo;
use function Vendor\extract;
function inspect($path) {
    $load = static function () use ($path) {
        require_once $path;
        echo $from_require;
    };
    $load();
    extract([]);
    echo $parent_missing;
}
function global_extract() {
    \ExTrAcT($_GET);
    echo $from_extract;
}
";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_variable = true;
        let path = PathBuf::from("/virtual/dynamic_nested.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let items = diagnostics(&server, &path);
        let messages: Vec<_> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(messages, ["Undefined variable $parent_missing"]);
    }

    #[test]
    fn variable_diagnostics_recognize_dimension_writes_and_captures() {
        let source = r"<?php
function check() {
    echo $captured;
    $closure = static function () use (&$captured) { $captured = 1; };
    echo $captured;
    $array['outer']['inner'] = 1;
    echo $array['outer']['inner'];
    $key = 'capture';
    $arrow = static fn () => ($key = (string) $key);
}";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_variable = true;
        let path = PathBuf::from("/virtual/variable_writes.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let items = diagnostics(&server, &path);
        let messages: Vec<_> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(messages, ["Undefined variable $captured"]);
        assert_eq!(items[0].range.start.line, 2);
    }

    #[test]
    fn arrow_diagnostics_check_implicit_captures_at_creation() {
        let source = r"<?php
function check($parameter) {
    $direct = fn () => $late;
    $nested = fn () => fn () => $nestedLate;
    $safe = fn () => $guardedLate ?? 'fallback';
    $late = $nestedLate = $guardedLate = 1;
    $ready = fn () => fn () => $parameter + $late;
    $beforeOutput = fn () => $output;
    preg_match('/x/', 'x', $output);
    $afterOutput = fn () => $output[0];
    $local = fn () => preg_match('/x/', 'x', $matches) ? $matches[0] : '';
    echo $matches;
    $closure = function () use ($notImported) {};
    $afterClosure = fn () => $notImported;
}
function dynamic() {
    require 'locals.php';
    return fn () => fn () => $imported;
}
function guarded() {
    if (isset($maybe)) {
        return fn () => fn () => $maybe;
    }
}";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_variable = true;
        let path =
            std::env::temp_dir().join(format!("php-ls-arrow-captures-{}.php", std::process::id()));
        std::fs::write(&path, source).unwrap();
        server.open_document(path.clone(), 1, source.to_owned());
        let items = diagnostics(&server, &path);
        let messages: Vec<_> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Undefined variable $late",
                "Undefined variable $nestedLate",
                "Undefined variable $output",
                "Undefined variable $matches",
                "Undefined variable $notImported",
                "Undefined variable $notImported",
            ]
        );
        server.close_document(&path);
        assert!(!needs_closed_snapshot(
            &server,
            server.index.file(&path).unwrap(),
            true
        ));
        assert_eq!(diagnostics_for_document(&server, &path, true), items);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn dynamic_function_arguments_require_a_write_from_every_possible_callee() {
        let source = r"<?php
function check($all, $subject) {
    $match = $all ? 'preg_match_all' : 'preg_match';
    $match('/x/', $subject, $matches);
    echo $matches;
    $maybe = $all ? 'preg_match' : 'str_replace';
    $maybe('/x/', $subject, $value);
    echo $value;
}";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_variable = true;
        let path = PathBuf::from("/virtual/dynamic_outputs.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let items = diagnostics(&server, &path);
        let messages: Vec<_> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            ["Undefined variable $value", "Undefined variable $value"]
        );
    }

    #[test]
    fn generic_mixin_diagnostics_resolve_methods_properties_and_arguments() {
        let source = r"<?php
declare(strict_types=1);
/** @property-read string $label */
class Item {
    public function run(string $name): void {}
}
/**
 * @template T
 * @mixin T
 */
class Proxy {}
/** @param Proxy<Item> $proxy */
function inspect(Proxy $proxy) {
    echo $proxy->label;
    echo $proxy->missing;
    $proxy->run('valid');
    $proxy->run(42);
    $proxy->typo();
}
";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_member = true;
        server.config.diagnostics.undefined_property = true;
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/proxy_diagnostics.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let items = diagnostics(&server, &path);
        let messages: Vec<_> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Undefined method Proxy::typo",
                "Undefined property Proxy::$missing",
                "Argument #1 ($name) must be of type string, int given",
            ]
        );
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
    fn documented_properties_suppress_instance_diagnostics() {
        let source = r"<?php
/** @property-read string $label */
class Base {}
class Child extends Base {}
function show(Child $child) { $child->label; Child::$label; }
";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.undefined_property = true;
        let path = PathBuf::from("/virtual/documented_properties.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let items = diagnostics(&server, &path);
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0].message, "Undefined property Child::$label");
        assert_eq!(items[0].range.start.character, 52);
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
                "Named parameter $a overwrites previous argument",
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
    fn cross_file_return_types_drive_argument_checks() {
        let source = r"<?php
namespace App;
class Expected {}
function takes(Expected $x): void {}
$x = \Lib\make();
takes($x);
takes(\Lib\make(...));
";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/caller.php");
        server.open_document(path.clone(), 1, source.to_owned());
        assert!(diagnostics(&server, &path).is_empty());
        server.open_document(
            PathBuf::from("/virtual/factory.php"),
            1,
            r"<?php namespace Lib; class Actual {} function make(): Actual {}".to_owned(),
        );
        let items = diagnostics(&server, &path);
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(
            items[0].message,
            "Argument #1 ($x) must be of type App\\Expected, Lib\\Actual given"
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
    fn checks_types_for_anonymous_constructor_arguments() {
        let source = r"<?php
declare(strict_types=1);
class Base { public function __construct(int $base) {} }
new class(label: 42) { public function __construct(string $label) {} };
new class('oops') extends Base {};
";
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/anonymous-types.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let items = diagnostics(&server, &path);
        let messages: Vec<_> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Argument #1 ($label) must be of type string, int given",
                "Argument #1 ($base) must be of type int, string given",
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
