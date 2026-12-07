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

use crate::analysis::callables::{
    ArgumentBindings, FactoryLeaf, ParamSig, Signature, builtin_member_signature,
    callable_signature, declaration_signature, function_signature, project_signature,
    resolved_method, walk_factory_result,
};
use crate::analysis::index::IndexedVariableDiagnostics;
use crate::analysis::resolve::{UnboundVariableReads, first_variable_write, name_text};
use crate::analysis::types::{self, TypeRef};
use crate::analysis::{
    CallArg, CallSite, CallTarget, DeclKind, FileAnalysis, IndexedRecords, MemberKind, MemberRef,
    MemberVisibility, ObjectBinding, Receiver, RefKind, VersionDiagnostic,
};
use crate::features::references;
use crate::features::util::MemberTarget;
use crate::features::{ok, params, util};
use crate::server::Server;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    match request.method.as_str() {
        r::DocumentDiagnosticRequest::METHOD => {
            let params = params::<DocumentDiagnosticParams>(request);
            let items = params
                .as_ref()
                .and_then(|params| server.path_for(&params.text_document.uri))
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
    let version_diagnostics = file
        .version_diagnostics
        .iter()
        .cloned()
        .map(version_diagnostic);
    if !file.syntax_diagnostics.is_empty() {
        return file
            .syntax_diagnostics
            .iter()
            .map(|(range, message)| syntax_diagnostic(*range, message))
            .chain(version_diagnostics)
            .collect();
    }
    if !needs_closed_snapshot(server, file, reuse_indexed_variables) {
        let reference_range = |index, _| file.reference_ranges.get(index);
        let mut diagnostics: Vec<_> = version_diagnostics.collect();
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
        (&server.config).into(),
        server.config.diagnostics.return_types || server.config.diagnostics.unreachable_code,
    )
    .map_or_else(Vec::new, |snapshot| snapshot.diagnostics(server))
}

fn needs_closed_snapshot(
    server: &Server,
    file: &crate::analysis::index::FileIndex,
    reuse_indexed_variables: bool,
) -> bool {
    if !file.syntax_diagnostics.is_empty() {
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
                    || server.index.builtins.class(&fqn).is_some()
                {
                    continue;
                }
                format!("Undefined class {fqn}")
            }
            RefKind::Function => {
                if reference.is_import
                    || context.function_candidates(name).iter().any(|fqn| {
                        server.index.has_named_declaration(RefKind::Function, fqn)
                            || server.index.builtins.function(fqn).is_some()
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
                        || server.index.builtins.constant(fqn).is_some()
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
                source: Some("php-analyzer".to_owned()),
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
        options: crate::analysis::AnalysisOptions,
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
        let analysis = analyze(path, text.as_bytes(), options);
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
        source: Some("php-analyzer".to_owned()),
        message: message.to_owned(),
        ..Diagnostic::default()
    }
}

fn version_diagnostic(finding: VersionDiagnostic) -> Diagnostic {
    Diagnostic {
        range: finding.range,
        severity: Some(if finding.deprecated {
            DiagnosticSeverity::WARNING
        } else {
            DiagnosticSeverity::ERROR
        }),
        code: Some(lsp_types::NumberOrString::String(
            "php-version-syntax".to_owned(),
        )),
        source: Some("php-analyzer".to_owned()),
        message: finding.message,
        tags: finding.deprecated.then(|| vec![DiagnosticTag::DEPRECATED]),
        ..Diagnostic::default()
    }
}

fn unbound_this_diagnostic(range: Range) -> Diagnostic {
    Diagnostic {
        range,
        severity: Some(DiagnosticSeverity::WARNING),
        code: Some(lsp_types::NumberOrString::String("unbound-this".to_owned())),
        source: Some("php-analyzer".to_owned()),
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
        .or_else(|| {
            server
                .index
                .builtins
                .class(declaring)
                .map(|class| class.fqn)
        })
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
    let version_diagnostics = analysis.versioned_syntax.iter().map(|syntax| {
        version_diagnostic(
            analysis.version_diagnostic(range(syntax.span.start, syntax.span.end), syntax),
        )
    });
    if analysis.parse_error.is_some() {
        return analysis
            .syntax_errors()
            .map(|error| {
                let span = error.span(text);
                syntax_diagnostic(range(span.start, span.end), &error.message)
            })
            .chain(version_diagnostics)
            .collect();
    }
    let mut diagnostics: Vec<_> = version_diagnostics.collect();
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
                    source: Some("php-analyzer".to_owned()),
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
                source: Some("php-analyzer".to_owned()),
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
                source: Some("php-analyzer".to_owned()),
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
                                    properties
                                        .iter()
                                        .any(|p| p.param.name.as_str() == reference.name.as_ref())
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
                source: Some("php-analyzer".to_owned()),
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
                source: Some("php-analyzer".to_owned()),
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
                source: Some("php-analyzer".to_owned()),
                message,
                ..Diagnostic::default()
            })
        }));
        for call in &analysis.calls {
            if let CallTarget::Callable(target) = &call.target
                && let Some(resolved) = target.resolve_call_target(&server.index)
                && let types::CallbackResult::Branches(branches) = resolved.as_ref()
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
        let Some(signature) = callable_signature(&server.index, Some(analysis), branch) else {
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
            source: Some("php-analyzer".to_owned()),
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
            source: Some("php-analyzer".to_owned()),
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
                source: Some("php-analyzer".to_owned()),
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
                source: Some("php-analyzer".into()),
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
                source: Some("php-analyzer".to_owned()),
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
                source: Some("php-analyzer".to_owned()),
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
            source: Some("php-analyzer".to_owned()),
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
        && callback.result.is_callable_value()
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
    compare_callback(server, records, expected, target, &mut 256)
}

fn compare_callback(
    server: &Server,
    records: &IndexedRecords,
    expected: &types::CallableContract,
    target: &types::CallbackResult,
    remaining: &mut usize,
) -> Option<String> {
    *remaining = remaining.checked_sub(1)?;
    let resolved = target.resolve_call_target(&server.index)?;
    let target = resolved.as_ref();
    if let types::CallbackResult::Branches(branches) = target {
        let problems: Option<Vec<_>> = branches
            .iter()
            .map(|branch| compare_callback(server, records, expected, branch, remaining))
            .collect();
        return problems.filter(|items| !items.is_empty()).map(|items| {
            if items.iter().all(|item| item == &items[0]) {
                items[0].clone()
            } else {
                "no possible callback satisfies the documented signature".into()
            }
        });
    }
    let actual = callable_signature(&server.index, Some(records), target)?;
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
    let allowed = expected.required();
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
    let index = &server.index;
    let inspect_nested = expected.output.has_signature()
        || expected
            .params
            .iter()
            .any(|param| param.slot.has_signature());
    let doc = actual.doc.as_deref().map(crate::analysis::docblock::parse);
    let owner = actual.class.as_deref();
    let aliases = doc
        .as_ref()
        .and(owner)
        .and_then(|owner| types::ClassTypeAliases::new(index, owner));
    let receiver = doc.as_ref().and_then(|_| match target {
        types::CallbackResult::MethodCallable { receiver, .. } => {
            Some(types::resolve_value(index, receiver))
        }
        _ => owner.map(|class| TypeRef::Class(class.to_owned())),
    });
    let mut bindings = match (&receiver, owner) {
        (Some(receiver), Some(owner)) => types::template_bindings(index, receiver, owner),
        _ => Vec::new(),
    };
    if let Some(doc) = &doc {
        bindings.retain(|(name, _)| !doc.templates.contains(name));
        bindings.extend(
            doc.templates
                .iter()
                .map(|name| (name.clone(), TypeRef::Unknown)),
        );
    }
    let documented_slot = |text| {
        types::callable_doc_slot(
            index,
            text,
            aliases,
            &actual.ctx,
            receiver.as_ref(),
            &bindings,
            owner,
        )
    };
    let documented_contract = match target {
        types::CallbackResult::DocumentedCallable(alias) if inspect_nested => {
            alias.callable_contract(index)
        }
        _ => None,
    };
    for position in 0..expected.params.len().max(actual.params.len()) {
        let Some(input) = expected.parameter(position) else {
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
        let declared = param.ty.as_deref().map(|text| {
            types::parse_type_text(
                text,
                &actual.ctx,
                actual.class.as_deref(),
                actual.parent.as_deref(),
            )
        });
        let annotation = doc
            .as_ref()
            .and_then(|doc| doc.params.iter().find(|entry| entry.name == param.name))
            .map(|entry| documented_slot(&entry.type_text).with_native_closure(declared.as_ref()));
        let documented = annotation.as_ref().filter(|slot| {
            declared.as_ref() != Some(&slot.ty) && slot.refines_native(index, declared.as_ref())
        });
        let documented = documented
            .map(|slot| &slot.ty)
            .or(param.documented_type.as_ref());
        if declared.as_ref().is_some_and(|ty| {
            input.slot.ty.alternatives().iter().any(|input| {
                definitely_incompatible(server, ty, input, false, true)
                    || types::callable_type_coverage_gap(index, input, ty)
            })
        }) || documented
            .is_some_and(|ty| types::callable_contract_type_mismatch(index, &input.slot.ty, ty))
        {
            return Some(format!(
                "callback parameter #{} cannot accept {}",
                position + 1,
                input.slot.describe()
            ));
        }
        if input.slot.has_signature() {
            let slot = annotation.as_ref().filter(|slot| {
                slot.has_signature()
                    && declared
                        .as_ref()
                        .is_none_or(types::CallableSlot::can_refine)
            });
            let receiver = documented_contract
                .as_ref()
                .and_then(|contract| contract.parameter(position))
                .map(|param| &param.slot)
                .or(slot);
            if let Some(receiver) = receiver
                && types::nested_callable_mismatch(index, &input.slot, receiver)
            {
                return Some(format!(
                    "callback parameter #{} cannot accept {} (expects {})",
                    position + 1,
                    input.slot.describe(),
                    receiver.describe()
                ));
            }
        }
    }
    if matches!(
        expected.output.ty,
        TypeRef::Unknown | TypeRef::Scalar("mixed" | "void")
    ) {
        return None;
    }
    let native_output = actual.return_type.as_ref().map(|text| {
        types::parse_type_text(
            text,
            &actual.ctx,
            actual.class.as_deref(),
            actual.parent.as_deref(),
        )
    });
    let annotation = doc.as_ref().and_then(|doc| {
        doc.phpstan_return
            .as_deref()
            .or(doc.psalm_return.as_deref())
            .or(doc.return_type.as_deref())
    });
    let documented =
        annotation.map(|text| documented_slot(text).with_native_closure(native_output.as_ref()));
    if expected.output.has_signature() {
        let refinable = native_output
            .as_ref()
            .is_none_or(types::CallableSlot::can_refine);
        let slot = documented
            .as_ref()
            .filter(|slot| refinable && slot.has_signature());
        let given = documented_contract
            .as_ref()
            .map(|contract| &contract.output)
            .or(slot);
        if let Some(given) = given
            && types::nested_callable_mismatch(index, given, &expected.output)
        {
            return Some(format!(
                "callback returns {}, expected {}",
                given.describe(),
                expected.output.describe()
            ));
        }
        if given.is_none()
            && annotation
                .is_none_or(|text| matches!(text, "callable" | "Closure" | "\\Closure" | "mixed"))
            && refinable
            && let Some((source, offset)) = actual.body
            && let Some(returned) = source.returned_callable(offset)
            && let Some(problem) = inferred_callable_error(
                server,
                &expected.output,
                source,
                offset,
                returned,
                remaining,
            )
        {
            return Some(format!(
                "callback returns an incompatible callable, expected {} ({problem})",
                expected.output.describe()
            ));
        }
    }
    let output = documented
        .filter(|slot| slot.refines_native(index, native_output.as_ref()))
        .map(|slot| slot.ty)
        .or(native_output)
        .unwrap_or_else(|| {
            let args = types::CallArguments {
                values: expected
                    .params
                    .iter()
                    .take(allowed)
                    .map(|param| (None, param.slot.ty.clone()))
                    .collect(),
                ..Default::default()
            };
            types::callable_return(index, target, &args, None)
        });
    types::callable_contract_type_mismatch(index, &output, &expected.output.ty).then(|| {
        format!(
            "callback returns {}, expected {}",
            types::describe(&output),
            expected.output.describe()
        )
    })
}

fn inferred_callable_error(
    server: &Server,
    expected: &types::CallableSlot,
    source: &IndexedRecords,
    offset: u32,
    expression: &types::CallbackResult,
    remaining: &mut usize,
) -> Option<String> {
    use std::ops::ControlFlow;

    let result = walk_factory_result(
        &server.index,
        Some(source),
        offset,
        expression,
        remaining,
        &mut |leaf, remaining| {
            let problem = match leaf {
                FactoryLeaf::Documented(given) => {
                    types::nested_callable_mismatch(&server.index, &given, expected)
                        .then(|| format!("delegated factory returns {}", given.describe()))
                }
                FactoryLeaf::Target {
                    expression, source, ..
                } => {
                    let Some(source) = source else {
                        return ControlFlow::Continue(false);
                    };
                    let ty = match expression {
                        types::CallbackResult::ClosureCallable { .. }
                        | types::CallbackResult::FunctionCallable {
                            first_class: true, ..
                        }
                        | types::CallbackResult::MethodCallable {
                            first_class: true, ..
                        } => TypeRef::Class("Closure".into()),
                        types::CallbackResult::FunctionCallable {
                            first_class: false, ..
                        } => TypeRef::Scalar("string"),
                        _ => TypeRef::Unknown,
                    };
                    let mut first_problem = None;
                    let rejects = expected.rejects_callable(&server.index, &ty, &mut |contract| {
                        if let Some(problem) =
                            compare_callback(server, source, contract, expression, remaining)
                        {
                            first_problem.get_or_insert(problem);
                            true
                        } else {
                            false
                        }
                    });
                    first_problem.filter(|_| rejects)
                }
            };
            problem.map_or(ControlFlow::Continue(true), ControlFlow::Break)
        },
    );
    result.break_value()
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
        CallTarget::Function(name) => function_signature(&server.index, records, name, call.ctx),
        CallTarget::Callable(target) => callable_signature(&server.index, Some(records), target),
        CallTarget::Constructor { class } => constructor_signature(server, class),
        CallTarget::AnonymousConstructor { target, .. } => match target {
            crate::analysis::AnonymousConstructor::Declared(index) => {
                let decl = records.decls.get(*index)?;
                let context = records.contexts.get(decl.ctx as usize)?;
                Some(declaration_signature(&server.index, decl, context))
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
            match resolved_method(&server.index, &ty, name) {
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
        MemberTarget::Project(location) => project_signature(&server.index, &location),
        MemberTarget::Builtin(member) => {
            Some(builtin_member_signature(&server.index, class, member))
        }
    }
}

fn argument_binding_error(
    call: &CallSite,
    signature: Option<&Signature<'_>>,
) -> Option<(php_ast::Span, String)> {
    let mut unpacked = false;
    let mut written_named = false;
    let mut bindings = ArgumentBindings::new(signature);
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
                && fields.iter().all(|field| !field.optional)
            {
                for field in fields {
                    let key = &field.key;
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
    let (omitted, name) = bindings.first_omitted()?;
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
        let Some(target) = target.resolve_call_target(&server.index) else {
            return;
        };
        let branches = match target.as_ref() {
            types::CallbackResult::Branches(branches) => branches,
            single => std::slice::from_ref(single),
        };
        let Some(signatures) = branches
            .iter()
            .map(|branch| callable_signature(&server.index, Some(records), branch))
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
        source: Some("php-analyzer".to_owned()),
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
        if let Some(class) = server.index.builtins.class(&current) {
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
    !server.index.class_decls(class).is_empty() || server.index.builtins.class(class).is_some()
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
    fn callable_contracts_report_known_gaps_in_overlapping_types() {
        let source = r#"<?php
declare(strict_types=1);
namespace Domain;
use Closure;

class Entity {}
class Article extends Entity {}
class Video extends Entity {}
interface Readable {}
interface Detailed extends Readable {}
interface Independent {}
class Combined implements Detailed, Independent {}
/** @template-covariant T */
interface Source {}

/** @param callable(Entity): string $callback */
function on_entity(callable $callback): void {}
/** @param callable(Article): string $callback */
function on_article(callable $callback): void {}
/** @param callable(Readable): string $callback */
function on_readable(callable $callback): void {}
/** @param callable(object): string $callback */
function on_object(callable $callback): void {}
/** @param callable(bool): string $callback */
function on_bool(callable $callback): void {}
/** @param callable(true|false): string $callback */
function on_bool_literals(callable $callback): void {}
/** @param callable(int): string $callback */
function on_int(callable $callback): void {}
/** @param callable(string): string $callback */
function on_text(callable $callback): void {}
/** @param callable(class-string<Entity>): string $callback */
function on_entity_class(callable $callback): void {}
/** @param callable(array<string, Entity>): string $callback */
function on_entity_map(callable $callback): void {}
/** @param callable(array<Entity>): string $callback */
function on_array(callable $callback): void {}
/** @param callable(iterable<string, Entity>): string $callback */
function on_iterable(callable $callback): void {}
/** @param callable(Source<Entity>): string $callback */
function on_source(callable $callback): void {}
/** @param callable(): Article $callback */
function article_factory(callable $callback): void {}
/** @param callable(): true $callback */
function true_factory(callable $callback): void {}
/** @param callable(): (true|false) $callback */
function bool_factory(callable $callback): void {}
/** @param callable(): array<string, Article> $callback */
function articles_factory(callable $callback): void {}
/** @param callable(): iterable $callback */
function iterable_factory(callable $callback): void {}
/** @param callable(callable(Article): Entity): void $consumer */
function provide_article_callback(callable $consumer): void {}
/** @param callable(): callable(Entity): Article $factory */
function provide_factory(callable $factory): void {}
/** @param callable(): Closure(Entity): Entity $factory */
function provide_closure_factory(callable $factory): void {}

function read_entity(Entity $value): string { return $value::class; }
function read_article(Article $value): string { return $value::class; }
function read_article_or_video(Article|Video $value): string { return $value::class; }
function read_detailed(Detailed $value): string { return $value::class; }
function read_independent(Independent $value): string { return $value::class; }
function read_unknown(UnknownEntity $value): string { return $value::class; }
function read_true(true $value): string { return (string) $value; }
function read_bool(bool $value): string { return (string) $value; }
/** @param float $value */
function read_float(float $value): string { return (string) $value; }
/** @param 'draft'|'published' $value */
function read_status(string $value): string { return $value; }
/** @param class-string<Article> $value */
function read_article_class(string $value): string { return $value; }
/** @param class-string<Entity> $value */
function read_entity_class(string $value): string { return $value; }
/** @param array<string, Article> $values */
function read_articles(array $values): string { return (string) count($values); }
/** @param array<string, Entity> $values */
function read_entities(array $values): string { return (string) count($values); }
/** @param array<int, Entity> $values */
function read_integer_keys(array $values): string { return (string) count($values); }
/** @param iterable<string, Entity> $values */
function read_iterable(iterable $values): string { return ''; }
/** @param Source<Article> $input */
function read_article_source(Source $input): string { return $input::class; }
/** @param Source<Entity> $input */
function read_entity_source(Source $input): string { return $input::class; }
function entity(): Entity { return new Entity(); }
/** @return Article */
function entity_documented_as_article(): Entity { return new Article(); }
function article(): Article { return new Article(); }
function arbitrary_bool(): bool { return random_int(0, 1) === 1; }
function always_true(): true { return true; }
/** @return array<string, Entity> */
function entity_map(): array { return ['entity' => new Entity()]; }
/** @return array<string, Article> */
function article_map(): array { return ['article' => new Article()]; }
/** @return \ArrayIterator|int */
function iterable_with_incompatible_doc(): iterable { return new \ArrayIterator(); }
/** @param callable(Entity): Entity $provided */
function needs_entity_callable(callable $provided): void { $provided(new Entity()); }
/** @param callable(Article): Entity $provided */
function needs_article_callable(callable $provided): void { $provided(new Article()); }
function return_entity_callback(Entity $input): Entity { return $input; }
function return_article_callback(Entity $input): Article { return new Article(); }
function inferred_factory(): Closure { return return_entity_callback(...); }
/** @return callable(Entity): Entity */
function annotated_factory(): Closure { return return_entity_callback(...); }
/** @return callable(Entity): Entity */
function legacy_factory(): callable { return 'Domain\\return_entity_callback'; }

/** @phpstan-type ArticleHandler callable(Article): string */
class DirectCalls {
    /** @param ArticleHandler $handler */
    public static function maybe_valid(callable $handler, Entity $value): void {
        $handler($value);
    }
}

function check(): void {
    on_entity(read_article(...)); // cannot accept Domain\Entity
    on_entity(read_article_or_video(...)); // cannot accept Domain\Entity
    on_entity(read_unknown(...));
    on_article(read_entity(...));
    on_readable(read_detailed(...)); // cannot accept Domain\Readable
    on_readable(read_independent(...));
    on_object(read_entity(...)); // cannot accept object
    on_bool(read_true(...)); // cannot accept bool
    on_bool(read_bool(...));
    on_bool_literals(read_bool(...));
    on_int(read_float(...));
    on_text(read_status(...)); // cannot accept string
    on_entity_class(read_article_class(...)); // cannot accept class-string<Domain\Entity>
    on_entity_class(read_entity_class(...));
    on_entity_map(read_articles(...)); // cannot accept array<string, Domain\Entity>
    on_entity_map(read_entities(...));
    on_array(read_integer_keys(...)); // cannot accept array<Domain\Entity>
    on_iterable(read_entities(...)); // cannot accept iterable<string, Domain\Entity>
    on_iterable(read_iterable(...));
    on_source(read_article_source(...)); // cannot accept Domain\Source<Domain\Entity>
    on_source(read_entity_source(...));
    article_factory(entity(...)); // callback returns Domain\Entity, expected Domain\Article
    article_factory(entity_documented_as_article(...));
    article_factory(article(...));
    true_factory(arbitrary_bool(...)); // callback returns bool, expected true
    true_factory(always_true(...));
    bool_factory(arbitrary_bool(...));
    articles_factory(entity_map(...)); // returns array<string, Domain\Entity>, expected array<string, Domain\Article>
    articles_factory(article_map(...));
    iterable_factory(iterable_with_incompatible_doc(...));
    provide_article_callback(needs_entity_callable(...)); // cannot accept callable(Domain\Article)
    provide_article_callback(needs_article_callable(...));
    provide_factory(inferred_factory(...)); // callback returns Domain\Entity, expected Domain\Article
    provide_factory(annotated_factory(...)); // callback returns Closure(Domain\Entity): Domain\Entity
    provide_factory(fn() => return_article_callback(...));
    provide_closure_factory(legacy_factory(...)); // callback returns callable(Domain\Entity): Domain\Entity
    provide_closure_factory(annotated_factory(...));
}
"#;
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/callable-coverage.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let expected: Vec<_> = source
            .lines()
            .enumerate()
            .filter_map(|(line, text)| text.split_once(" // ").map(|(_, message)| (line, message)))
            .collect();
        let mut actual: Vec<_> = diagnostics(&server, &path)
            .into_iter()
            .map(|item| (item.range.start.line as usize, item.message))
            .collect();
        actual.sort_unstable();
        assert_eq!(actual.len(), expected.len(), "{actual:#?}");
        for ((actual_line, message), (line, snippet)) in actual.iter().zip(expected) {
            assert_eq!(*actual_line, line, "{actual:#?}");
            assert!(
                message.contains(snippet),
                "{message:?} should contain {snippet:?}"
            );
        }
    }

    #[test]
    fn callable_contracts_cover_required_shape_fields_and_intersections() {
        let source = r#"<?php
declare(strict_types=1);
namespace Coverage;
use Closure;

interface Readable {}
interface Tagged {}
interface Cached {}
interface Independent {}
class Plain implements Readable {}
class Item implements Readable, Tagged {}
class CachedItem extends Item implements Cached {}
class OtherItem implements Readable, Independent {}
class PrintableItem extends Item {
    public function __toString(): string { return ''; }
}
abstract class AbstractItem implements Independent, Tagged {}

/** @param callable(array{id?: int}): string $callback */
function on_optional(callable $callback): void {}
/** @param callable(array{id: int}): string $callback */
function on_required(callable $callback): void {}
/** @param callable(array{label: string}): string $callback */
function on_missing(callable $callback): void {}
/** @param callable(array{id: int, label: string}): string $callback */
function on_width(callable $callback): void {}
/** @param callable(array{label: string, ...}): string $callback */
function on_open(callable $callback): void {}
/** @param callable(array{child: array{id?: int}}): string $callback */
function on_nested(callable $callback): void {}
/** @param callable(array{0?: string}): string $callback */
function on_numeric(callable $callback): void {}
/** @param callable(array{'id?': int}): string $callback */
function on_quoted(callable $callback): void {}
/** @param callable(array): string $callback */
function on_array(callable $callback): void {}
/** @param callable(array{left?: int, right?: int}): string $callback */
function on_optional_pair(callable $callback): void {}
/** @param callable(array{left: int, right?: int}): string $callback */
function on_required_pair(callable $callback): void {}
/** @param callable(array{id?: string}): string $callback */
function on_optional_text(callable $callback): void {}

/** @param array{id: int} $row */
function read_required(array $row): string { return (string) $row['id']; }
/** @param array{id?: int} $row */
function read_optional(array $row): string { return (string) ($row['id'] ?? 0); }
/** @param array{child: array{id: int}} $row */
function read_nested(array $row): string { return read_required($row['child']); }
/** @param array{string} $row */
function read_numeric(array $row): string { return $row[0]; }
/** @param array{'id?': int} $row */
function read_quoted(array $row): string { return (string) $row['id?']; }
/** @param array{left: int}|array{right: int} $row */
function read_either(array $row): string { return (string) ($row['left'] ?? $row['right']); }
function read_any(array $row): string { return ''; }

/** @param callable(): array{id: int} $callback */
function required_factory(callable $callback): void {}
/** @param callable(): array{id?: int} $callback */
function optional_factory(callable $callback): void {}
/** @param callable(): array<string, array{id: int}> $callback */
function rows_factory(callable $callback): void {}
/** @return array{id?: int} */
function optional_row(): array { return []; }
/** @return array{label: string, ...} */
function open_row(): array { return ['label' => 'open']; }
/** @return array<string, array{id?: int}> */
function optional_rows(): array { return ['first' => []]; }
function id_row() { return ['id' => 5]; }
function extended_row() { return ['id' => 5, 'name' => 'extra']; }
function empty_row() { return []; }

/** @param callable(Readable): string $callback */
function on_readable(callable $callback): void {}
/** @param callable(Readable&Tagged): string $callback */
function on_tagged(callable $callback): void {}
/** @param callable(Readable&Tagged&Cached): string $callback */
function on_cached(callable $callback): void {}
/** @param callable((Readable&Tagged)|OtherItem): string $callback */
function on_tagged_or_other(callable $callback): void {}
/** @param callable(Tagged&Independent): string $callback */
function on_abstract_intersection(callable $callback): void {}
/** @param callable(Readable&Tagged&External): string $callback */
function on_unknown_intersection(callable $callback): void {}
/** @param callable(PrintableItem&Tagged): string $callback */
function on_printable(callable $callback): void {}

function read_item(Readable&Tagged $item): string { return $item::class; }
function read_cached(Readable&Tagged&Cached $item): string { return $item::class; }
function read_entry(Readable $item): string { return $item::class; }
function read_either_item((Readable&Independent)|(Readable&Cached) $item): string { return $item::class; }
function read_any_item((Readable&Tagged)|(Readable&Independent) $item): string { return $item::class; }
function read_independent(Independent $item): string { return $item::class; }
function read_printable(\Stringable $item): string { return (string) $item; }
/** @param Readable&Tagged&External $item */
function read_unknown(Readable $item): string { return $item::class; }

/** @param callable(): (Readable&Tagged) $callback */
function tagged_factory(callable $callback): void {}
/** @param callable(): (Readable&Tagged&Cached) $callback */
function cached_factory(callable $callback): void {}
/** @param callable(): ((Readable&Tagged)|OtherItem) $callback */
function dnf_factory(callable $callback): void {}
function any_item(): Readable { return new Plain(); }
function tagged_item(): Readable&Tagged { return new Item(); }
function cached_item(): Readable&Tagged&Cached { return new CachedItem(); }
function dnf_item(): (Readable&Tagged)|OtherItem { return new OtherItem(); }
function unknown_item(): Readable&Tagged&External { throw new \LogicException(); }

function check(): void {
    on_optional(read_required(...)); // cannot accept array{id?: int}
    on_optional(read_optional(...));
    on_required(read_optional(...));
    on_missing(read_required(...)); // cannot accept array{label: string}
    on_width(read_required(...));
    on_open(read_required(...)); // cannot accept array{label: string, ...}
    on_nested(read_nested(...)); // cannot accept array{child: array{id?: int}}
    on_numeric(read_numeric(...)); // cannot accept array{0?: string}
    on_quoted(read_quoted(...));
    on_quoted(read_required(...)); // cannot accept array{'id?': int}
    on_array(read_required(...)); // cannot accept array
    on_array(read_either(...)); // cannot accept array
    on_optional_pair(read_either(...)); // cannot accept array{left?: int, right?: int}
    on_required_pair(read_either(...));
    on_optional_text(read_optional(...)); // cannot accept array{id?: string}
    on_optional(read_any(...));
    required_factory(optional_row(...)); // callback returns array{id?: int}
    required_factory(open_row(...)); // callback returns array{label: string, ...}
    required_factory(empty_row(...)); // callback returns array{}
    required_factory(id_row(...));
    required_factory(extended_row(...));
    optional_factory(empty_row(...));
    rows_factory(optional_rows(...)); // callback returns array<string, array{id?: int}>
    on_readable(read_item(...)); // cannot accept Coverage\Readable
    on_tagged(read_item(...));
    on_tagged(read_entry(...));
    on_tagged(read_cached(...)); // cannot accept Coverage\Readable&Coverage\Tagged
    on_cached(read_item(...));
    on_tagged(read_either_item(...)); // cannot accept Coverage\Readable&Coverage\Tagged
    on_tagged(read_any_item(...));
    on_tagged_or_other(read_item(...)); // cannot accept
    on_tagged_or_other(read_any_item(...));
    on_abstract_intersection(read_independent(...));
    on_abstract_intersection(read_cached(...));
    on_unknown_intersection(read_entry(...));
    on_tagged(read_unknown(...));
    on_printable(read_printable(...));
    tagged_factory(any_item(...)); // callback returns Coverage\Readable
    tagged_factory(tagged_item(...));
    tagged_factory(cached_item(...));
    cached_factory(tagged_item(...)); // callback returns Coverage\Readable&Coverage\Tagged
    dnf_factory(any_item(...)); // callback returns Coverage\Readable
    dnf_factory(dnf_item(...));
    dnf_factory(unknown_item(...));
}
"#;
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/callable-shape-intersection-coverage.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let expected: Vec<_> = source
            .lines()
            .enumerate()
            .filter_map(|(line, text)| text.split_once(" // ").map(|(_, snippet)| (line, snippet)))
            .collect();
        let mut actual: Vec<_> = diagnostics(&server, &path)
            .into_iter()
            .map(|item| (item.range.start.line as usize, item.message))
            .collect();
        actual.sort_unstable();
        assert_eq!(
            actual.iter().map(|(line, _)| *line).collect::<Vec<_>>(),
            expected.iter().map(|(line, _)| *line).collect::<Vec<_>>(),
            "{actual:#?}"
        );
        for ((_, message), (_, snippet)) in actual.iter().zip(expected) {
            assert!(
                message.contains(snippet),
                "{message:?} should contain {snippet:?}"
            );
        }
    }

    #[test]
    fn diagnostics_compare_nested_callable_signatures_in_both_directions() {
        let source = r#"<?php
/** @param callable(callable(int): string): void $consumer */
function dispatch(callable $consumer): void {}
/** @param callable(int|string): string $inner */
function uses_both(callable $inner): void {}
/** @param callable(int): string $inner */
function uses_int(callable $inner): void {}
/** @param callable(string): string $inner */
function uses_string(callable $inner): void {}
/** @param callable(int=): string $inner */
function omits_arg(callable $inner): void {}
function unknown_contract(callable $inner): void {}

/** @param callable(): callable(int): string $factory */
function register_factory(callable $factory): void {}
/** @return callable(string): string */
function wrong_factory(): Closure { return fn(string $value): string => $value; }
/** @phpstan-return callable(mixed): string */
function right_factory(): Closure { return fn(mixed $value): string => (string) $value; }
/** @return callable(int): (string|int) */
function returns_both(): Closure { return fn(int $value): int => $value; }
/** @return callable(int): string */
function needs_arg(): Closure { return fn(int $value): string => (string) $value; }
/** @param callable(): callable(int=): string $factory */
function register_optional(callable $factory): void {}
/** @return callable(int &$value): string */
function needs_ref(): Closure { return function(int &$value): string { return (string) $value; }; }
/** @param callable(): callable(int...): string $factory */
function register_variadic(callable $factory): void {}
/** @return callable(int, int...): string */
function needs_one(): Closure { return fn(int $first, int ...$rest): string => (string) $first; }
/** @return callable(int...): string */
function accepts_none(): Closure { return fn(int ...$values): string => ''; }

/** @param callable(): ((callable(int): string)|(callable(string): string)) $factory */
function register_either(callable $factory): void {}
/** @return (callable(int): string)|(callable(string): string) */
function either_factory(bool $flag = false): Closure {
    return $flag ? fn(int $value): string => (string) $value : fn(string $value): string => $value;
}

function check(bool $flag): void {
    dispatch(uses_both(...)); // parameter #1 cannot accept
    dispatch(uses_string(...)); // parameter #1 cannot accept
    dispatch(omits_arg(...)); // parameter #1 cannot accept
    dispatch(uses_int(...));
    dispatch(unknown_contract(...));
    dispatch($flag ? uses_string(...) : uses_int(...));

    register_factory(wrong_factory(...)); // returns Closure(string)
    register_factory(right_factory(...));
    register_factory(returns_both(...)); // returns Closure(int): string|int
    register_factory(needs_ref(...)); // returns Closure(&int)
    register_optional(needs_arg(...)); // returns Closure(int)
    register_variadic(needs_one(...)); // returns Closure(int, ...int)
    register_variadic(accepts_none(...));
    register_either(either_factory(...));
    register_factory(either_factory(...)); // returns (Closure(int): string)|(Closure(string): string)
}
"#;
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/nested-callables.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let expected: Vec<_> = source
            .lines()
            .enumerate()
            .filter_map(|(line, text)| text.split_once(" // ").map(|(_, message)| (line, message)))
            .collect();
        let mut actual: Vec<_> = diagnostics(&server, &path)
            .into_iter()
            .map(|item| (item.range.start.line as usize, item.message))
            .collect();
        actual.sort_unstable();
        assert_eq!(actual.len(), expected.len(), "{actual:#?}");
        for ((actual_line, message), (line, snippet)) in actual.iter().zip(expected) {
            assert_eq!(*actual_line, line, "{actual:#?}");
            assert!(
                message.contains(snippet),
                "{message:?} should contain {snippet:?}"
            );
        }
    }

    #[test]
    fn diagnostics_infer_returned_callable_signatures() {
        let source = r#"<?php
namespace App;
use Closure;

/** @param callable(): callable(int): string $factory */
function install(callable $factory): void {}
/** @param callable(): (callable(int): string)|null $factory */
function install_nullable(callable $factory): void {}
/** @param callable(): ((callable(int): string)|(callable(string): string)) $factory */
function install_either(callable $factory): void {}
/** @param callable(): Closure(int): string $factory */
function install_closure(callable $factory): void {}
/** @param callable(): callable(): callable(int): string $factory */
function install_twice(callable $factory): void {}

function label(int $value): string { return (string) $value; }
function repeat(string $value): string { return $value; }
function wrong_fn(): callable { return repeat(...); }
function right_fn() { return label(...); }
function wrong_scalar() { return fn(int $value) => $value; }
function missing_arg() { return function (int $value, string $label): string { return $label; }; }
function reference_arg() { return function (int &$value): string { return (string) $value; }; }
function string_name(): callable { return 'App\\label'; }
function direct_alias(): Closure { $alias = repeat(...); return $alias; }
function branch(bool $flag = false): Closure {
    return $flag ? repeat(...) : label(...);
}
function dead_branch(): Closure {
    if (false) { return repeat(...); }
    return label(...);
}
function with_finally(): Closure {
    try { return repeat(...); } finally { return label(...); }
}
function missing_return(bool $flag = false) {
    if ($flag) { return repeat(...); }
}
function yield_first() {
    yield 'item';
    return repeat(...);
}
function opaque(?callable $cb = null): callable { return $cb ?? label(...); }
function recursive(): callable { return recursive(); }
function aliased_with_reference(): callable {
    $result = repeat(...);
    $alias =& $result;
    $alias = label(...);
    return $result;
}

final class Receivers {
    private static function output(int $value): array { return [$value]; }
    public static function output_factory(): Closure { return self::output(...); }
    public function method_factory(): Closure { return function (string $value): string { return $value; }; }
}
class Overridable {
    public function method_factory(): Closure { return repeat(...); }
}
final class Compatible extends Overridable {
    public function method_factory(): Closure { return label(...); }
}

function check(bool $flag, Overridable $parent, Receivers $fixed): void {
    install(wrong_fn(...)); // callback parameter #1 cannot accept int
    install(right_fn(...));
    install(wrong_scalar(...)); // callback returns int, expected string
    install(missing_arg(...)); // callback requires 2 parameters
    install(reference_arg(...)); // callback parameter #1 requires a reference
    install(string_name(...));
    install_closure(string_name(...)); // documented signature requires a Closure
    install(direct_alias(...)); // callback parameter #1 cannot accept int
    install(branch(...)); // callback parameter #1 cannot accept int
    install_nullable(wrong_fn(...)); // callback parameter #1 cannot accept int
    install_either(branch(...));
    install(dead_branch(...));
    install(with_finally(...));
    install(missing_return(...));
    install(yield_first(...));
    install(opaque(...));
    install(recursive(...));
    install(aliased_with_reference(...));
    install(fn(): Closure => fn(string $value): string => $value); // callback parameter #1 cannot accept int
    install(function (): Closure { return repeat(...); }); // callback parameter #1 cannot accept int
    install(Receivers::output_factory(...)); // callback returns array, expected string
    install($fixed->method_factory(...)); // callback parameter #1 cannot accept int
    install($parent->method_factory(...));
    install($flag ? wrong_fn(...) : right_fn(...));
    install_twice(fn() => fn() => repeat(...)); // callback parameter #1 cannot accept int
}
"#;
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/inferred-callables.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let expected: Vec<_> = source
            .lines()
            .enumerate()
            .filter_map(|(line, text)| text.split_once(" // ").map(|(_, message)| (line, message)))
            .collect();
        let mut actual: Vec<_> = diagnostics(&server, &path)
            .into_iter()
            .map(|item| (item.range.start.line as usize, item.message))
            .collect();
        actual.sort_unstable();
        assert_eq!(actual.len(), expected.len(), "{actual:#?}");
        for ((actual_line, message), (line, snippet)) in actual.iter().zip(expected) {
            assert_eq!(*actual_line, line, "{actual:#?}");
            assert!(
                message.contains(snippet),
                "{message:?} should contain {snippet:?}"
            );
        }
    }

    #[test]
    fn callable_history_respects_capture_scopes_and_enclosing_writes() {
        let source = r#"<?php
declare(strict_types=1);
function wants_string(string $name): string { return $name; }
function check(bool $flag): void {
    $callback = wants_string(...);
    $capture = fn() => $callback(42); // Argument #1 ($name) must be of type string, int given
    $other = function (): void {
        $callback = fn(int $value): int => $value;
        $callback(42);
    };
    $callback = ($callback = wants_string(...)) !== null;
    $callback(42);
    if ($flag) {
        $callback = wants_string(...);
    } else {
        $callback = null;
    }
    $callback(42);
}
"#;
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/callable-history.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let items = diagnostics(&server, &path);
        let (line, message) = source
            .lines()
            .enumerate()
            .find_map(|(line, text)| {
                text.split_once(" // ")
                    .map(|(_, message)| (line as u32, message))
            })
            .unwrap();
        assert_eq!(
            items
                .iter()
                .map(|item| (item.range.start.line, item.message.as_str()))
                .collect::<Vec<_>>(),
            [(line, message)],
        );
    }

    #[test]
    fn diagnostics_follow_factory_arguments_from_static_unpacking() {
        let source = r#"<?php
declare(strict_types=1);
namespace Spread;
use Closure;

/** @param callable(): callable(int): string $factory */
function install(callable $factory): void {}
function bad(string $value): string { return $value; }
function good(int $value): string { return (string) $value; }
function pass(callable $callback): callable { return $callback; }
function select(int $ignored, callable $callback): callable { return $callback; }
function from_factory(callable $factory): callable { return $factory(); }
function make_bad(): Closure { return bad(...); }
function make_good(): Closure { return good(...); }
function positional(): callable { return pass(...[bad(...)]); }
function positional_good(): callable { return pass(...[good(...)]); }
function named(): callable { return select(...['callback' => bad(...), 'ignored' => 1]); }
function named_good(): callable { return select(...['callback' => good(...), 'ignored' => 1]); }
function long_array(): callable { return pass(...array('callback' => bad(...))); }
function numeric_order(): callable { return select(...[5 => 1, -2 => bad(...)]); }
function numeric_string(): callable { return select(...['3' => 0, '2' => bad(...)]); }
function noncanonical_integer(): callable { return pass(...['00' => bad(...)]); }
function positional_and_named(): callable { return select(...[10 => 1, 'callback' => bad(...)]); }
function invalid_order(): callable { return select(...['callback' => bad(...), 0 => 1]); }
function explicit_first(): callable { return select(1, ...[bad(...)]); }
function explicit_named_last(): callable { return select(...[1], callback: bad(...)); }
function duplicate_explicit(): callable { return select(...[1, bad(...)], callback: good(...)); }
function separate_packs(): callable { return select(...[1], ...['callback' => bad(...)]); }
function duplicate_packs(): callable {
    return pass(...['callback' => bad(...)], ...['callback' => good(...)]);
}
function empty_pack(): callable { return pass(...[], callback: bad(...)); }
function keys_overwrite(): callable { return pass(...['callback' => good(...), 'callback' => bad(...)]); }
function keys_overwrite_safe(): callable { return pass(...['callback' => bad(...), 'callback' => good(...)]); }
function numeric_overwrite(): callable { return pass(...[7 => good(...), '7' => bad(...)]); }
function nested_numeric(): callable { return select(...[1, ...[0 => bad(...)] ]); }
function nested_named(): callable { return pass(...['callback' => good(...), ...['callback' => bad(...)]]); }
function nested_named_safe(): callable { return pass(...['callback' => bad(...), ...['callback' => good(...)]]); }
function union_arrays(): callable { return select(...(['callback' => bad(...)] + ['ignored' => 1, 'callback' => good(...)])); }
function union_arrays_safe(): callable { return pass(...(['callback' => good(...)] + ['callback' => bad(...)])); }
function inline_choice(): callable { return pass(...(true ? [bad(...)] : [good(...)])); }
function inline_assignment(): callable { return pass(...($args = ['callback' => bad(...)])); }
function dynamic_choice(bool $flag = false): callable { return pass(...($flag ? [bad(...)] : [good(...)])); }
function dynamic_pack(array $args = []): callable { return pass(...$args); }
function dynamic_nested(array $args = []): callable { return pass(...[...$args, 'callback' => bad(...)]); }
function dynamic_key(string $name = 'callback'): callable { return pass(...[$name => bad(...)]); }
function reference_item(): callable { $cb = bad(...); return pass(...[&$cb]); }
function pass_named(callable $value): callable { return pass(...['callback' => $value]); }
function forwarded(): callable { return pass_named(...[bad(...)]); }
function forwarded_good(): callable { return pass_named(...[good(...)]); }
function invoked_factory(): callable { return from_factory(...['factory' => make_bad(...)]); }
function invoked_factory_good(): callable { return from_factory(...[make_good(...)]); }

final class Host {
    public static function build(callable $callback): callable { return $callback; }
    public function wrap(callable $callback): callable { return self::build(...[$callback]); }
}
function static_method(): callable { return Host::build(...['callback' => bad(...)]); }
function instance_method(): callable { return (new Host())->wrap(...[bad(...)]); }
function closure_factory(): callable {
    $wrap = fn(callable $cb): callable => $cb;
    return $wrap(...['cb' => bad(...)]);
}

function check(): void {
    install(positional(...)); // callback parameter #1 cannot accept int
    install(positional_good(...));
    install(named(...)); // callback parameter #1 cannot accept int
    install(named_good(...));
    install(long_array(...)); // callback parameter #1 cannot accept int
    install(numeric_order(...)); // callback parameter #1 cannot accept int
    install(numeric_string(...)); // callback parameter #1 cannot accept int
    install(noncanonical_integer(...));
    install(positional_and_named(...)); // callback parameter #1 cannot accept int
    install(invalid_order(...));
    install(explicit_first(...)); // callback parameter #1 cannot accept int
    install(explicit_named_last(...)); // callback parameter #1 cannot accept int
    install(duplicate_explicit(...));
    install(separate_packs(...)); // callback parameter #1 cannot accept int
    install(duplicate_packs(...));
    install(empty_pack(...)); // callback parameter #1 cannot accept int
    install(keys_overwrite(...)); // callback parameter #1 cannot accept int
    install(keys_overwrite_safe(...));
    install(numeric_overwrite(...)); // callback parameter #1 cannot accept int
    install(nested_numeric(...)); // callback parameter #1 cannot accept int
    install(nested_named(...)); // callback parameter #1 cannot accept int
    install(nested_named_safe(...));
    install(union_arrays(...)); // callback parameter #1 cannot accept int
    install(union_arrays_safe(...));
    install(inline_choice(...)); // callback parameter #1 cannot accept int
    install(inline_assignment(...)); // callback parameter #1 cannot accept int
    install(dynamic_choice(...));
    install(dynamic_pack(...));
    install(dynamic_nested(...));
    install(dynamic_key(...));
    install(reference_item(...));
    install(forwarded(...)); // callback parameter #1 cannot accept int
    install(forwarded_good(...));
    install(invoked_factory(...)); // callback parameter #1 cannot accept int
    install(invoked_factory_good(...));
    install(static_method(...)); // callback parameter #1 cannot accept int
    install(instance_method(...)); // callback parameter #1 cannot accept int
    install(closure_factory(...)); // callback parameter #1 cannot accept int
}
"#;
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/delegated-unpacking.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let expected: Vec<_> = source
            .lines()
            .enumerate()
            .filter_map(|(line, text)| text.split_once(" // ").map(|(_, snippet)| (line, snippet)))
            .collect();
        let check_start = source
            .lines()
            .position(|line| line == "function check(): void {")
            .unwrap();
        let mut actual: Vec<_> = diagnostics(&server, &path)
            .into_iter()
            .filter(|item| item.range.start.line as usize > check_start)
            .map(|item| (item.range.start.line as usize, item.message))
            .collect();
        actual.sort_unstable();
        assert_eq!(
            actual.iter().map(|(line, _)| *line).collect::<Vec<_>>(),
            expected.iter().map(|(line, _)| *line).collect::<Vec<_>>(),
            "{actual:#?}"
        );
        for ((_, message), (_, snippet)) in actual.iter().zip(expected) {
            assert!(
                message.contains(snippet),
                "{message:?} should contain {snippet:?}"
            );
        }
    }

    #[test]
    fn diagnostics_follow_factory_arguments_from_locals_and_indexed_arrays() {
        let source = r#"<?php
declare(strict_types=1);
namespace Stored;
use Closure;

/** @param callable(): callable(int): string $factory */
function install(callable $factory): void {}
function bad(string $value): string { return $value; }
function good(int $value): string { return (string) $value; }
function pass(callable $callback): callable { return $callback; }
function select(int $ignored, callable $callback): callable { return $callback; }
const BAD = ['callback' => __NAMESPACE__ . '\bad'];
const GOOD = ['callback' => __NAMESPACE__ . '\good'];
const WRAPPED = ['inner' => BAD];
const POSITIONAL = [5 => 0, 1 => 'Stored\bad'];
const STATIC_METHOD = ['callback' => 'Stored\Host::bad'];
const PUBLIC_PAIR = ['callback' => [Host::class, 'bad']];
const PRIVATE_PAIR = ['callback' => [Host::class, 'private_bad']];
const NONSTATIC_PAIR = ['callback' => [Host::class, 'instance_bad']];
const REVERSED_PAIR = ['callback' => [1 => 'bad', 0 => Host::class]];
const EXTRA = ['ignored' => 42];
const INVALID_ORDER = ['callback' => 'Stored\bad', 0 => 0];
const INVALID_NAME = ['nonexistent' => 'Stored\bad'];

function stored_bad(): callable { return pass(...BAD); }
function stored_good(): callable { return pass(...GOOD); }
function stored_offset(): callable { return pass(...WRAPPED['inner']); }
function stored_positional(): callable { return select(...POSITIONAL); }
function stored_union(): callable { return select(...(BAD + EXTRA + GOOD)); }
function stored_spread(): callable { return pass(...[...GOOD, ...BAD]); }
function stored_spread_safe(): callable { return pass(...[...BAD, ...GOOD]); }
function stored_multiple(): callable { return select(...EXTRA, ...BAD); }
function stored_duplicate(): callable { return pass(...BAD, ...GOOD); }
function stored_named_last(): callable { return select(...BAD, ignored: 2); }
function stored_invalid_order(): callable { return select(...INVALID_ORDER); }
function stored_invalid_name(): callable { return pass(...INVALID_NAME); }
function stored_unknown(): callable { return pass(...ABSENT); }
function stored_cycle(): callable { return pass(...Host::CYCLE); }
function stored_method(): callable { return pass(...STATIC_METHOD); }
function stored_pair(): callable { return pass(...PUBLIC_PAIR); }
function stored_private(): callable { return pass(...PRIVATE_PAIR); }
function stored_nonstatic(): callable { return pass(...NONSTATIC_PAIR); }
function stored_reverse(): callable { return pass(...REVERSED_PAIR); }

final class Host {
    private const ARGS = BAD;
    public const CYCLE = self::CYCLE_ALIAS;
    public const CYCLE_ALIAS = self::CYCLE;
    public static function factory(): callable { return pass(...self::ARGS); }
    public static function bad(string $value): string { return $value; }
    private static function private_bad(string $value): string { return $value; }
    public function instance_bad(string $value): string { return $value; }
}
function external_private_const(): callable { return pass(...Host::ARGS); }
function local_bad(): callable { $args = [bad(...)]; return pass(...$args); }
function local_good(): callable { $args = [good(...)]; return pass(...$args); }
function local_alias(): callable {
    $args = [bad(...)];
    $copy = $args;
    $args = [good(...)];
    return pass(...$copy);
}
function local_constant(): callable { $args = BAD; return pass(...($args)); }
function local_result(): callable {
    $args = ['callback' => bad(...)];
    $result = pass(...$args);
    return $result;
}
function locals_multiple(): callable {
    $one = [0];
    $two = [bad(...)];
    return select(...$one, ...$two);
}
function local_factory_parameter(callable $callback): callable {
    $args = ['callback' => $callback];
    return pass(...$args);
}
function local_forwarded(): callable { return local_factory_parameter(bad(...)); }
function local_forwarded_good(): callable { return local_factory_parameter(good(...)); }
function local_dimension_write(): callable { $args = [bad(...)]; $args[0] = good(...); return pass(...$args); }
function replace(array &$args): int { $args = [good(...)]; return 0; }
function local_mutating_call(): callable { $args = [bad(...)]; replace($args); return pass(...$args); }
function local_argument_effect(): callable { $args = [bad(...)]; return select(replace($args), ...$args); }
function local_reference(): callable { $args = [bad(...)]; $alias =& $args; $alias = [good(...)]; return pass(...$args); }
function local_unset(): callable { $args = [bad(...)]; unset($args[0]); return pass(...$args); }
function local_reassigned(): callable { $args = [bad(...)]; $args = [good(...)]; return pass(...$args); }
function local_branch(bool $flag = true): callable {
    $args = [bad(...)];
    if ($flag) { $args = [good(...)]; }
    return pass(...$args);
}

function check(): void {
    install(stored_bad(...)); // callback parameter #1 cannot accept int
    install(stored_good(...));
    install(stored_offset(...)); // callback parameter #1 cannot accept int
    install(stored_positional(...)); // callback parameter #1 cannot accept int
    install(stored_union(...)); // callback parameter #1 cannot accept int
    install(stored_spread(...)); // callback parameter #1 cannot accept int
    install(stored_spread_safe(...));
    install(stored_multiple(...)); // callback parameter #1 cannot accept int
    install(stored_duplicate(...));
    install(stored_named_last(...)); // callback parameter #1 cannot accept int
    install(stored_invalid_order(...));
    install(stored_invalid_name(...));
    install(stored_unknown(...));
    install(stored_cycle(...));
    install(stored_method(...)); // callback parameter #1 cannot accept int
    install(stored_pair(...)); // callback parameter #1 cannot accept int
    install(stored_private(...));
    install(stored_nonstatic(...));
    install(stored_reverse(...)); // callback parameter #1 cannot accept int
    install(Host::factory(...)); // callback parameter #1 cannot accept int
    install(external_private_const(...));
    install(local_bad(...)); // callback parameter #1 cannot accept int
    install(local_good(...));
    install(local_alias(...)); // callback parameter #1 cannot accept int
    install(local_constant(...)); // callback parameter #1 cannot accept int
    install(local_result(...)); // callback parameter #1 cannot accept int
    install(locals_multiple(...)); // callback parameter #1 cannot accept int
    install(local_forwarded(...)); // callback parameter #1 cannot accept int
    install(local_forwarded_good(...));
    install(local_dimension_write(...));
    install(local_mutating_call(...));
    install(local_argument_effect(...));
    install(local_reference(...));
    install(local_unset(...));
    install(local_reassigned(...));
    install(local_branch(...));
}
"#;
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/indexed-delegated-unpacking.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let expected: Vec<_> = source
            .lines()
            .enumerate()
            .filter_map(|(line, text)| text.split_once(" // ").map(|(_, snippet)| (line, snippet)))
            .collect();
        let check_start = source
            .lines()
            .position(|line| line == "function check(): void {")
            .unwrap();
        let mut actual: Vec<_> = diagnostics(&server, &path)
            .into_iter()
            .filter(|item| item.range.start.line as usize > check_start)
            .map(|item| (item.range.start.line as usize, item.message))
            .collect();
        actual.sort_unstable();
        assert_eq!(
            actual.iter().map(|(line, _)| *line).collect::<Vec<_>>(),
            expected.iter().map(|(line, _)| *line).collect::<Vec<_>>(),
            "{actual:#?}"
        );
        for ((_, message), (_, snippet)) in actual.iter().zip(expected) {
            assert!(
                message.contains(snippet),
                "{message:?} should contain {snippet:?}"
            );
        }
    }

    #[test]
    fn diagnostics_keep_factory_unpacks_from_agreeing_paths() {
        let source = r#"<?php
declare(strict_types=1);
namespace Hooks;
function bad(string $id): string { return $id; }
function good(int $id): string { return (string) $id; }
function forward(callable $callback): callable { return $callback; }
function update(array &$pack): bool { $pack = ['callback' => good(...)]; return true; }
/** @param callable(): callable(int): string $factory */
function install(callable $factory): void {}

function agreeing(bool $choice = false): callable {
    if ($choice) { $pack = ['callback' => bad(...)]; }
    else { $pack = ['callback' => bad(...)]; }
    return forward(...$pack);
}
function chain(int $choice = 0): callable {
    if ($choice === 1) { $pack = ['callback' => bad(...)]; }
    elseif ($choice === 2) { $pack = ['callback' => bad(...)]; }
    else { $pack = ['callback' => bad(...)]; }
    return forward(...$pack);
}
function copied(bool $choice = false): callable {
    $defaults = ['callback' => bad(...)];
    if (!$choice) { { $pack = $defaults; } }
    else { $pack = $defaults; }
    return forward(...$pack);
}
function unchanged(bool $choice = false): callable {
    $pack = ['callback' => bad(...)];
    if ($choice) { $unused = ['callback' => good(...)]; }
    return forward(...$pack);
}
function early(bool $choice = false): callable {
    if ($choice) { return good(...); }
    else { $pack = ['callback' => bad(...)]; }
    return forward(...$pack);
}
function literal(): callable {
    $pack = ['callback' => bad(...)];
    if (false) { $pack = ['callback' => good(...)]; }
    return forward(...$pack);
}
function ternary(bool $choice = false): callable {
    $pack = $choice ? ['callback' => bad(...)] : ['callback' => bad(...)];
    return forward(...$pack);
}
function inside_branch(bool $choice = true): callable {
    $pack = ['callback' => bad(...)];
    if ($choice) { return forward(...$pack); }
    return good(...);
}
function impure_condition(): callable {
    $pack = ['callback' => bad(...)];
    if (update($pack)) { $i = 1; }
    return forward(...$pack);
}
function redefining_condition(): callable {
    $pack = ['callback' => good(...)];
    if (update($pack)) { $pack = ['callback' => bad(...)]; }
    else { $pack = ['callback' => bad(...)]; }
    return forward(...$pack);
}
function different(bool $choice = false): callable {
    if ($choice) { $pack = ['callback' => bad(...)]; }
    else { $pack = ['callback' => good(...)]; }
    return forward(...$pack);
}
function optional(bool $choice = false): callable {
    if ($choice) { $pack = ['callback' => bad(...)]; }
    return forward(...$pack);
}
function mutated(bool $choice = false): callable {
    $pack = ['callback' => bad(...)];
    if ($choice) { $pack['callback'] = good(...); }
    return forward(...$pack);
}
function missing_else(bool $choice = false): callable {
    $pack = ['callback' => good(...)];
    if ($choice) { $pack = ['callback' => bad(...)]; }
    return forward(...$pack);
}
function different_ternary(bool $choice = false): callable {
    $pack = $choice ? ['callback' => bad(...)] : ['callback' => good(...)];
    return forward(...$pack);
}
function changed_after(bool $choice = false): callable {
    if ($choice) { $pack = ['callback' => bad(...)]; }
    else { $pack = ['callback' => bad(...)]; }
    update($pack);
    return forward(...$pack);
}
function same_good(bool $choice = false): callable {
    if ($choice) { $pack = ['callback' => good(...)]; }
    else { $pack = ['callback' => good(...)]; }
    return forward(...$pack);
}
function check(): void {
    install(agreeing(...)); // rejects int
    install(chain(...)); // rejects int
    install(copied(...)); // rejects int
    install(unchanged(...)); // rejects int
    install(early(...)); // rejects int
    install(literal(...)); // rejects int
    install(ternary(...)); // rejects int
    install(inside_branch(...)); // rejects int
    install(redefining_condition(...)); // rejects int
    install(impure_condition(...));
    install(different(...));
    install(optional(...));
    install(mutated(...));
    install(missing_else(...));
    install(different_ternary(...));
    install(changed_after(...));
    install(same_good(...));
}
"#;
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/factory-branches.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let expected: Vec<_> = source
            .lines()
            .enumerate()
            .filter_map(|(line, text)| text.ends_with(" // rejects int").then_some(line as u32))
            .collect();
        let mut actual: Vec<_> = diagnostics(&server, &path)
            .into_iter()
            .filter(|item| {
                item.message
                    .contains("callback parameter #1 cannot accept int")
            })
            .map(|item| item.range.start.line)
            .collect();
        actual.sort_unstable();
        assert_eq!(actual, expected);
    }

    #[test]
    fn diagnostics_follow_direct_constant_callback_calls() {
        let source = r#"<?php
declare(strict_types=1);
namespace ConstantCalls;

function needs_int(int $value): string { return (string) $value; }
function needs_text(string $value): string { return $value; }
function accepts_both(int|string $value): string { return (string) $value; }
function reset_handler(&$callback): void { $callback = accepts_both(...); }
function reset_options(&$options): void { $options = [accepts_both(...)]; }
const NUMBER = needs_int(...);
const TEXT = namespace\needs_text(...);
const ANONYMOUS = static function (int $amount): string { return (string) $amount; };
const ALIAS = NUMBER;
const TABLE = ['n' => NUMBER, 't' => TEXT, 'c' => ANONYMOUS, 'layers' => [TEXT]];
const KEY = 'n';
const MERGED = [...TABLE, 't' => NUMBER];
const STRING_CB = __NAMESPACE__ . '\needs_int';
const DUAL = accepts_both(...);

class Target {
    private static function captured(int $value): string { return (string) $value; }
    public const CALLBACK = self::captured(...);
    public static function public_target(string $value): string { return $value; }
    public const STRING_PAIR = [self::class, 'public_target'];
    public const PRIVATE_PAIR = [self::class, 'captured'];
}

function direct(bool $choose): void {
    (NUMBER)('bad'); // must be of type int, string given
    (NUMBER)(5);
    (TEXT)(5); // must be of type string, int given
    (TEXT)('good');
    (ALIAS)('bad'); // must be of type int, string given
    (ANONYMOUS)(amount: 'bad'); // must be of type int, string given
    (ANONYMOUS)(amount: 5);
    (ANONYMOUS)(unexpected: 5); // Unknown named parameter $unexpected
    (ANONYMOUS)(); // Required argument #1 ($amount) is missing
    (TABLE['n'])('bad'); // must be of type int, string given
    (TABLE['c'])('bad'); // must be of type int, string given
    (TABLE['layers'][0])(5); // must be of type string, int given
    (TABLE[KEY])('bad'); // must be of type int, string given
    (MERGED['t'])('bad'); // must be of type int, string given
    (STRING_CB)('bad'); // must be of type int, string given
    (Target::CALLBACK)('bad'); // must be of type int, string given
    (Target::CALLBACK)(5);
    (Target::STRING_PAIR)(5); // must be of type string, int given
    (Target::PRIVATE_PAIR)('bad');
    $handler = NUMBER;
    $handler('bad'); // must be of type int, string given
    $handler(5);
    $copy = $handler;
    $copy('bad'); // must be of type int, string given
    $handler = TEXT;
    $handler(5); // must be of type string, int given
    $options = TABLE;
    $key = 'c';
    $selected = $options[$key];
    $selected('bad'); // must be of type int, string given
    $both = $choose ? NUMBER : TEXT;
    $both([]); // No possible callable target accepts these arguments
    $specific = $choose ? ANONYMOUS : NUMBER;
    $specific('bad'); // No possible callable target accepts these arguments
    $permitted = $choose ? DUAL : NUMBER;
    $permitted('good');
    $gone = TABLE;
    unset($gone['n']);
    ($gone['n'])('bad');
    $updated = NUMBER;
    reset_handler($updated);
    $updated('good');
    $changed = [NUMBER];
    reset_options($changed);
    ($changed[0])('good');
    $replaced = TABLE;
    $replaced['n'] = DUAL;
    ($replaced['n'])('good');
    (TABLE['absent'])('bad');
    (ABSENT)('bad');
}

function reference_escape(): void {
    $escaped = NUMBER;
    $refs = [&$escaped];
    $refs[0] = DUAL;
    $escaped('good');
}
"#;
        let config =
            Config::from_value(&serde_json::json!({"diagnostics": { "typeErrors": true }}));
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, config);
        let path = PathBuf::from("/virtual/direct-constant-callbacks.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let expected: Vec<_> = source
            .lines()
            .enumerate()
            .filter_map(|(line, text)| text.split_once(" // ").map(|(_, snippet)| (line, snippet)))
            .collect();
        let mut actual: Vec<_> = diagnostics(&server, &path)
            .into_iter()
            .map(|item| (item.range.start.line as usize, item.message))
            .collect();
        actual.sort_unstable();
        assert_eq!(
            actual.iter().map(|(line, _)| *line).collect::<Vec<_>>(),
            expected.iter().map(|(line, _)| *line).collect::<Vec<_>>(),
            "{actual:#?}"
        );
        for ((_, message), (_, snippet)) in actual.iter().zip(expected) {
            assert!(
                message.contains(snippet),
                "{message:?} should contain {snippet:?}"
            );
        }
    }

    #[test]
    fn diagnostics_follow_callable_constant_expressions() {
        let source = r#"<?php
declare(strict_types=1);
namespace CallableConstants;
use Closure;
use function strlen as length_bad;

/** @param callable(): callable(int): string $factory */
function install(callable $factory): void {}
/** @param callable(): Closure(int): string $factory */
function install_closure(callable $factory): void {}
function bad(string $value): string { return $value; }
function good(int $value): string { return (string) $value; }
function relay(callable $callback): callable { return $callback; }
function choose(int $ignored, callable $callback): callable { return $callback; }
function invoke(callable $factory): callable { return $factory(); }

const FN_BAD = ['callback' => bad(...)];
const FN_GOOD = ['callback' => namespace\good(...)];
const IMPORTED = ['callback' => length_bad(...)];
const GLOBAL_FALLBACK = ['callback' => strtolower(...)];
const ALIAS = FN_BAD;
const NESTED = ['pack' => FN_BAD];
const INLINE_BAD = ['callback' => static function (string $value): string { return $value; }];
const INLINE_GOOD = ['callback' => static function (int $value): string { return (string) $value; }];
const INLINE_RESULT = ['callback' => static function (int $value): int { return $value; }];
const INLINE_REFERENCE = ['callback' => static function (int &$value): string { return (string) $value; }];
const INLINE_OPTIONAL = ['callback' => static function (int $value, string $suffix = ''): string { return (string) $value . $suffix; }];
const INLINE_REQUIRED = ['callback' => static function (int $value, string $suffix): string { return (string) $value . $suffix; }];
const INLINE_DOC = [
    'callback' =>
        /** @return int */
        static function (int $value) { return $value; }
];
const MAKE = ['factory' => static function (): Closure { return bad(...); }];
const POSITIONAL = [0, \CallableConstants\bad(...)];

class ParentFactory {
    protected static function bad_parent(string $value): string { return $value; }
}
class Bound extends ParentFactory {
    private static function bad_self(string $value): string { return $value; }
    public static function good_self(int $value): string { return (string) $value; }
    public const PRIVATE = ['callback' => self::bad_self(...)];
    public const PROTECTED = ['callback' => parent::bad_parent(...)];
    public const PUBLIC = ['callback' => self::good_self(...)];
    public const ANONYMOUS = [
        'callback' => static function (int $value): string { return self::good_self($value); }
    ];
}
trait Recipe {
    public const TRAIT_OPTIONS = ['callback' => self::apply(...)];
    public const TRAIT_PARENT = ['callback' => parent::bad_parent(...)];
}
class StringHost extends ParentFactory {
    use Recipe;
    private static function apply(string $value): string { return $value; }
}
class IntHost extends ParentFactory {
    use Recipe;
    private static function apply(int $value): string { return (string) $value; }
}
class DerivedHost extends StringHost {
    public static function apply(int $value): string { return (string) $value; }
}
class Unrelated {
    public const INVALID = ['callback' => Bound::bad_self(...)];
}

function named(): callable { return relay(...FN_BAD); }
function good_named(): callable { return relay(...FN_GOOD); }
function imported(): callable { return relay(...IMPORTED); }
function global_fallback(): callable { return relay(...GLOBAL_FALLBACK); }
function alias(): callable { return relay(...ALIAS); }
function offset(): callable { return relay(...NESTED['pack']); }
function copied(): callable { $vars = ALIAS; $copy = $vars; return relay(...$copy); }
function anonymous(): callable { return relay(...INLINE_BAD); }
function compatible(): callable { return relay(...INLINE_GOOD); }
function wrong_result(): callable { return relay(...INLINE_RESULT); }
function wrong_doc_result(): callable { return relay(...INLINE_DOC); }
function by_reference(): callable { return relay(...INLINE_REFERENCE); }
function optional_arg(): callable { return relay(...INLINE_OPTIONAL); }
function required_arg(): callable { return relay(...INLINE_REQUIRED); }
function nested_factory(): callable { return invoke(...MAKE); }
function with_position(): callable { return choose(...POSITIONAL); }
function spread(): callable { return relay(...[...FN_GOOD, ...FN_BAD]); }
function overwritten_good(): callable { return relay(...[...FN_BAD, ...FN_GOOD]); }
function union_left(): callable { return relay(...(FN_BAD + FN_GOOD)); }
function union_control(): callable { return relay(...(FN_GOOD + FN_BAD)); }
function live_override(): callable { return relay(...[...FN_GOOD, 'callback' => bad(...)]); }
function private_method(): callable { return relay(...Bound::PRIVATE); }
function protected_method(): callable { return relay(...Bound::PROTECTED); }
function public_method(): callable { return relay(...Bound::PUBLIC); }
function bound_closure(): callable { return relay(...Bound::ANONYMOUS); }
function trait_string(): callable { return relay(...StringHost::TRAIT_OPTIONS); }
function trait_integer(): callable { return relay(...IntHost::TRAIT_OPTIONS); }
function trait_inherited(): callable { return relay(...DerivedHost::TRAIT_OPTIONS); }
function trait_parent(): callable { return relay(...DerivedHost::TRAIT_PARENT); }
function inaccessible(): callable { return relay(...Unrelated::INVALID); }

function check(): void {
    install(named(...)); // callback parameter #1 cannot accept int
    install(good_named(...));
    install(imported(...)); // callback parameter #1 cannot accept int
    install(global_fallback(...)); // callback parameter #1 cannot accept int
    install(alias(...)); // callback parameter #1 cannot accept int
    install(offset(...)); // callback parameter #1 cannot accept int
    install(copied(...)); // callback parameter #1 cannot accept int
    install(anonymous(...)); // callback parameter #1 cannot accept int
    install(compatible(...));
    install(wrong_result(...)); // callback returns int, expected string
    install(wrong_doc_result(...)); // callback returns int, expected string
    install(by_reference(...)); // callback parameter #1 requires a reference
    install(optional_arg(...));
    install(required_arg(...)); // callback requires 2 parameters
    install(nested_factory(...)); // callback parameter #1 cannot accept int
    install(with_position(...)); // callback parameter #1 cannot accept int
    install(spread(...)); // callback parameter #1 cannot accept int
    install(overwritten_good(...));
    install(union_left(...)); // callback parameter #1 cannot accept int
    install(union_control(...));
    install(live_override(...)); // callback parameter #1 cannot accept int
    install(private_method(...)); // callback parameter #1 cannot accept int
    install(protected_method(...)); // callback parameter #1 cannot accept int
    install(public_method(...));
    install(bound_closure(...));
    install(trait_string(...)); // callback parameter #1 cannot accept int
    install(trait_integer(...));
    install(trait_inherited(...)); // callback parameter #1 cannot accept int
    install(trait_parent(...)); // callback parameter #1 cannot accept int
    install(inaccessible(...));
    install_closure(good_named(...));
    install_closure(anonymous(...)); // callback parameter #1 cannot accept int
    install_closure(private_method(...)); // callback parameter #1 cannot accept int
}
"#;
        let expected: Vec<_> = source
            .lines()
            .enumerate()
            .filter_map(|(line, text)| text.split_once(" // ").map(|(_, snippet)| (line, snippet)))
            .collect();
        let check_start = source
            .lines()
            .position(|line| line == "function check(): void {")
            .unwrap();
        for version in ["8.4", "8.5"] {
            let config = Config::from_value(&serde_json::json!({
                "phpVersion": version,
                "diagnostics": { "typeErrors": true }
            }));
            let (connection, _client) = Connection::memory();
            let mut server = Server::new(connection, config);
            let path = PathBuf::from("/virtual/callable-constant-expressions.php");
            server.open_document(path.clone(), 1, source.to_owned());
            let items = diagnostics(&server, &path);
            for feature in ["Closures", "First-class callables"] {
                let version_message =
                    format!("{feature} in constant expressions (requires PHP 8.5");
                assert_eq!(
                    items
                        .iter()
                        .any(|item| item.message.starts_with(&version_message)),
                    version == "8.4",
                    "{version}: {items:#?}"
                );
            }
            let mut actual: Vec<_> = items
                .into_iter()
                .filter(|item| item.range.start.line as usize > check_start)
                .map(|item| (item.range.start.line as usize, item.message))
                .collect();
            if version == "8.4" {
                assert!(actual.is_empty(), "{actual:#?}");
                continue;
            }
            actual.sort_unstable();
            assert_eq!(
                actual.iter().map(|(line, _)| *line).collect::<Vec<_>>(),
                expected.iter().map(|(line, _)| *line).collect::<Vec<_>>(),
                "{actual:#?}"
            );
            for ((_, message), (_, snippet)) in actual.iter().zip(&expected) {
                assert!(
                    message.contains(snippet),
                    "{message:?} should contain {snippet:?}"
                );
            }
        }
    }

    #[test]
    fn delegated_unpacking_obeys_the_target_php_version() {
        let source = r#"<?php
/** @param callable(): callable(int): string $factory */
function install(callable $factory): void {}
function relay(callable $cb): callable { return $cb; }
function positional(): callable { return relay(...[function(string $x): string { return $x; }]); }
function numeric_spread(): callable { return relay(...[...[function(string $x): string { return $x; }]]); }
function named_unpack(): callable { return relay(...['cb' => function(string $x): string { return $x; }]); }
function named_spread(): callable { return relay(...[...['cb' => function(string $x): string { return $x; }]]); }
function named_after_unpack(): callable { return relay(...[], cb: function(string $x): string { return $x; }); }
install('positional');
install('numeric_spread');
install('named_unpack');
install('named_spread');
install('named_after_unpack');
"#;
        for (version, expected) in [("7.3", 1), ("7.4", 2), ("8.0", 3), ("8.1", 5)] {
            let config = Config::from_value(&serde_json::json!({
                "phpVersion": version,
                "diagnostics": { "typeErrors": true }
            }));
            let (connection, _client) = Connection::memory();
            let mut server = Server::new(connection, config);
            let path = PathBuf::from("/virtual/unpack-version.php");
            server.open_document(path.clone(), 1, source.to_owned());
            let actual: Vec<_> = diagnostics(&server, &path)
                .into_iter()
                .filter(|item| {
                    item.message
                        .contains("callback parameter #1 cannot accept int")
                })
                .map(|item| item.range.start.line)
                .collect();
            assert_eq!(actual, (9..9 + expected).collect::<Vec<_>>(), "{version}");
        }
    }

    #[test]
    fn diagnostics_follow_delegated_factories_and_bound_callable_arguments() {
        let source = r#"<?php
namespace {
    function fallback_factory(): \Closure { return fn(string $arg): string => $arg; }
}
namespace App {
use Closure;

/** @param callable(): callable(int): string $factory */
function install(callable $factory): void {}
/** @param callable(): ((callable(int): string)|(callable(string): string)) $factory */
function install_either(callable $factory): void {}
function bad(): Closure { return fn(string $arg): string => $arg; }
function good(): Closure { return fn(int $arg): string => (string) $arg; }
function delegate(): Closure { return bad(); }
function double_delegate(): Closure { return delegate(); }
function correct(): Closure { return good(); }
function fallback(): Closure { return fallback_factory(); }
function pass(callable $callback): callable { return $callback; }
function reordered(int $ignored, callable $result): callable {
    $local = $result;
    return pass(callback: $local);
}
/** @template T
 * @param T $value
 * @return T
 */
function preserve($value) { return $value; }
function forward_bad(): callable {
    return reordered(result: fn(string $arg): string => $arg, ignored: 0);
}
function forward_good(): callable {
    return reordered(result: fn(int $arg): string => (string) $arg, ignored: 0);
}
function generic_argument(): callable {
    return preserve(fn(string $arg): string => $arg);
}
function run_factory(callable $factory): callable { return $factory(); }
function indirect(): callable { return run_factory(bad(...)); }
function indirect_good(): callable { return run_factory(good(...)); }
function alias_result(): callable { $local = delegate(); return $local; }
function local_factory(): callable { $make = bad(...); return $make(); }
function branched(bool $flag = false): callable {
    if ($flag) { $value = bad(); } else { $value = good(); }
    return $value;
}
function conditional(bool $flag = false): callable { return $flag ? bad() : good(); }
function with_finally(): Closure {
    try { return bad(); } finally { return good(); }
}
/** @return callable(string): string */
function documented(): Closure { return bad(); }
function documented_relay(): Closure { return documented(); }
function recursive_one(): Closure { return recursive_two(); }
function recursive_two(): Closure { return recursive_one(); }
function not_enough(): callable { return pass(); }
function dynamically_unpacked(array $args = []): callable { return pass(...$args); }
class Factory {
    private static function hidden(): Closure { return bad(); }
    public static function factory(): Closure { return self::hidden(); }
    public static function late(): Closure { return static::customize(); }
    public static function customize(): Closure { return bad(); }
    public function virtual_factory(): Closure { return bad(); }
    final public function fixed_factory(): Closure { return bad(); }
}
final class Compatible extends Factory {
    public function virtual_factory(): Closure { return good(); }
    public static function customize(): Closure { return good(); }
}
function exact_receiver(): Closure { return (new Factory())->virtual_factory(); }
function possible_override(?Factory $factory = null): Closure { return ($factory ?? new Compatible())->virtual_factory(); }
function final_receiver(Factory $factory = new Factory()): Closure { return $factory->fixed_factory(); }
function check(bool $flag): void {
    install(delegate(...)); // callback parameter #1 cannot accept int
    install(double_delegate(...)); // callback parameter #1 cannot accept int
    install(correct(...));
    install(fallback(...)); // callback parameter #1 cannot accept int
    install(forward_bad(...)); // callback parameter #1 cannot accept int
    install(forward_good(...));
    install(generic_argument(...)); // callback parameter #1 cannot accept int
    install(indirect(...)); // callback parameter #1 cannot accept int
    install(indirect_good(...));
    install(alias_result(...)); // callback parameter #1 cannot accept int
    install(local_factory(...)); // callback parameter #1 cannot accept int
    install(branched(...)); // callback parameter #1 cannot accept int
    install(conditional(...)); // callback parameter #1 cannot accept int
    install_either(conditional(...));
    install(with_finally(...));
    install(documented_relay(...)); // delegated factory returns Closure(string): string
    install(recursive_one(...));
    install(not_enough(...));
    install(dynamically_unpacked(...));
    install(Factory::factory(...)); // callback parameter #1 cannot accept int
    install(Compatible::late(...));
    install(exact_receiver(...)); // callback parameter #1 cannot accept int
    install(possible_override(...));
    install(final_receiver(...)); // callback parameter #1 cannot accept int
    install(fn(): Closure => bad()); // callback parameter #1 cannot accept int
    install($flag ? delegate(...) : correct(...));
}
}
"#;
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let path = PathBuf::from("/virtual/delegated-callables.php");
        server.open_document(path.clone(), 1, source.to_owned());
        let expected: Vec<_> = source
            .lines()
            .enumerate()
            .filter_map(|(line, text)| text.split_once(" // ").map(|(_, message)| (line, message)))
            .collect();
        let mut actual: Vec<_> = diagnostics(&server, &path)
            .into_iter()
            .map(|item| (item.range.start.line as usize, item.message))
            .collect();
        // The deliberately invalid call is diagnosed independently of its
        // factory's result.
        let binding = source
            .lines()
            .position(|line| line.contains("return pass();"))
            .unwrap();
        assert!(
            actual
                .iter()
                .any(|(line, message)| *line == binding && message.contains("Required argument"))
        );
        actual.retain(|(line, _)| *line != binding);
        actual.sort_unstable();
        assert_eq!(actual.len(), expected.len(), "{actual:#?}");
        for ((actual_line, message), (line, snippet)) in actual.iter().zip(expected) {
            assert_eq!(*actual_line, line, "{actual:#?}");
            assert!(
                message.contains(snippet),
                "{message:?} should contain {snippet:?}"
            );
        }
    }

    #[test]
    fn nested_callable_aliases_use_the_current_provider_scope() {
        let provider = r#"<?php
namespace Values;
class Selected {}
class Replacement {}

namespace Contracts;
use Values\Selected as Item;
/** @phpstan-type Inner callable(int): Item */
class Signatures {}
"#;
        let consumer = r#"<?php
namespace App;
use Contracts\Signatures;
use Values\Replacement;
class Item {}

/**
 * @phpstan-import-type Inner from Signatures
 * @phpstan-type Receiver callable(callable(int): Replacement): void
 */
class Dispatch {
    /** @param callable(Inner): void $consumer */
    public static function run(callable $consumer): void {}

    /** @param callable(int): Replacement $inner */
    public static function consume(callable $inner): void {}

    /** @param Receiver $receiver */
    public static function forward(callable $receiver): void {
        self::run(self::consume(...)); // expected mismatch
        self::run($receiver); // expected mismatch
    }
}
"#;
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.config.diagnostics.type_errors = true;
        let provider_path = PathBuf::from("/virtual/nested-callable-provider.php");
        let consumer_path = PathBuf::from("/virtual/nested-callable-consumer.php");
        server.open_document(provider_path.clone(), 1, provider.to_owned());
        server.open_document(consumer_path.clone(), 1, consumer.to_owned());
        let expected_lines: Vec<_> = consumer
            .lines()
            .enumerate()
            .filter_map(|(line, text)| text.contains("// expected mismatch").then_some(line as u32))
            .collect();
        let mut actual_lines: Vec<_> = diagnostics(&server, &consumer_path)
            .into_iter()
            .map(|item| {
                assert!(
                    item.message
                        .contains("cannot accept callable(int): Values\\Selected"),
                    "{}",
                    item.message
                );
                assert!(
                    item.message
                        .contains("expects callable(int): Values\\Replacement"),
                    "{}",
                    item.message
                );
                item.range.start.line
            })
            .collect();
        actual_lines.sort_unstable();
        assert_eq!(actual_lines, expected_lines);
        server.open_document(
            provider_path,
            2,
            provider.replace("use Values\\Selected", "use Values\\Replacement"),
        );
        assert!(diagnostics(&server, &consumer_path).is_empty());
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
        let path = std::env::temp_dir().join(format!(
            "php-analyzer-indexed-this-{}.php",
            std::process::id()
        ));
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
            "php-analyzer-indexed-variable-{}.php",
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
        let path = std::env::temp_dir().join(format!(
            "php-analyzer-indexed-output-{}.php",
            std::process::id()
        ));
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
            "php-analyzer-explicit-capture-{}.php",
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
        let path = std::env::temp_dir().join(format!(
            "php-analyzer-arrow-captures-{}.php",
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
