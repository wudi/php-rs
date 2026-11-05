//! Syntax diagnostics, pushed on document change and pulled by clients that
//! advertise the diagnostic capability.

use std::path::Path;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    Diagnostic, DiagnosticSeverity, DocumentDiagnosticParams, DocumentDiagnosticReport,
    DocumentDiagnosticReportResult, FullDocumentDiagnosticReport,
    RelatedFullDocumentDiagnosticReport, notification as n, request as r,
};

use crate::analysis::builtins;
use crate::analysis::resolve::name_text;
use crate::analysis::{CallTarget, RefKind};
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
    if !classes && !functions {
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
    diagnostics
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
}
