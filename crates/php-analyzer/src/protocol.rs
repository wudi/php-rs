//! Request and notification dispatch.

use lsp_server::{Request, Response};
use lsp_types::notification::Notification as _;
use lsp_types::request::Request as _;
use lsp_types::{
    DidChangeTextDocumentParams, DidChangeWatchedFilesParams, DidChangeWorkspaceFoldersParams,
    DidCloseTextDocumentParams, DidOpenTextDocumentParams, DidSaveTextDocumentParams,
    FileChangeType, InitializeParams, notification as n, request as r,
};

use crate::analysis::index::is_php_file;
use crate::features;
use crate::server::{Server, method_not_found};
use crate::uri;

type Handler = fn(&mut Server, &Request) -> Option<Response>;

const HANDLERS: &[Handler] = &[
    features::diagnostics::handle,
    features::symbols::handle,
    features::definition::handle,
    features::references::handle,
    features::rename::handle,
    features::hover::handle,
    features::completion::handle,
    features::signature::handle,
    features::folding::handle,
    features::formatting::handle,
    features::selection::handle,
    features::semantic_tokens::handle,
    features::inlay_hints::handle,
    features::inline_values::handle,
    features::links::handle,
    features::code_actions::handle,
    features::code_lens::handle,
    features::hierarchy::handle,
];

pub fn handle_request(server: &mut Server, request: Request) -> Response {
    server.begin_request(&request.id);
    for handler in HANDLERS {
        if let Some(response) = handler(server, &request) {
            server.end_request();
            return response;
        }
    }
    server.end_request();
    method_not_found(request)
}

pub fn handle_notification(server: &mut Server, notification: lsp_server::Notification) {
    match notification.method.as_str() {
        n::DidOpenTextDocument::METHOD => {
            let Some(params) = parse::<DidOpenTextDocumentParams>(&notification) else {
                return;
            };
            let Some(path) = server.open_client_document(
                params.text_document.uri,
                params.text_document.version,
                params.text_document.text,
            ) else {
                return;
            };
            if !server.pull_diagnostics {
                server.publish_diagnostics(&path);
            }
        }
        n::DidChangeTextDocument::METHOD => {
            let Some(params) = parse::<DidChangeTextDocumentParams>(&notification) else {
                return;
            };
            let Some(path) = server.opened_client_path(&params.text_document.uri) else {
                return;
            };
            let Some(document) = server.documents.get_mut(&path) else {
                return;
            };
            if params.text_document.version < document.version {
                return;
            }
            document.version = params.text_document.version;
            document.apply(&params.content_changes);
            server.analyze_path(&path);
            if !server.pull_diagnostics {
                server.publish_diagnostics(&path);
            }
        }
        n::DidCloseTextDocument::METHOD => {
            let Some(params) = parse::<DidCloseTextDocumentParams>(&notification) else {
                return;
            };
            let Some(path) = server.opened_client_path(&params.text_document.uri) else {
                return;
            };
            let uri = (!server.pull_diagnostics)
                .then(|| server.uri_for(&path).unwrap_or(params.text_document.uri));
            server.close_document(&path);
            if let Some(uri) = uri {
                server.clear_diagnostics(uri);
            }
        }
        n::DidSaveTextDocument::METHOD => {
            let Some(params) = parse::<DidSaveTextDocumentParams>(&notification) else {
                return;
            };
            let Some(path) = server.opened_client_path(&params.text_document.uri) else {
                return;
            };
            server.analyze_path(&path);
            if !server.pull_diagnostics {
                server.publish_diagnostics(&path);
            }
        }
        n::DidChangeConfiguration::METHOD => {
            #[derive(serde::Deserialize)]
            struct Params {
                settings: serde_json::Value,
            }
            if let Some(params) = parse::<Params>(&notification) {
                let config = crate::config::Config::from_value(&params.settings);
                let rescan = index_settings_changed(&server.config, &config);
                let refresh_diagnostics = server.config.diagnostics != config.diagnostics
                    || server.config.php_version != config.php_version;
                server.config = config;
                if refresh_diagnostics {
                    server.queue_diagnostic_refresh();
                }
                if rescan {
                    let roots = server.roots.clone();
                    server.set_roots(roots);
                }
            }
        }
        n::DidChangeWatchedFiles::METHOD => {
            let Some(params) = parse::<DidChangeWatchedFilesParams>(&notification) else {
                return;
            };
            for change in params.changes {
                let Some(path) = uri::to_path(&change.uri) else {
                    continue;
                };
                let path = server.workspace_path(path);
                if change.typ == FileChangeType::DELETED {
                    if is_php_file(&path, &server.config.extensions)
                        && !server.documents.contains_key(&path)
                    {
                        server.refresh_watched_file(&path, true);
                    }
                } else {
                    index_path(server, &path);
                }
            }
        }
        n::Initialized::METHOD => initialized(server),
        n::DidChangeWorkspaceFolders::METHOD => {
            let Some(params) = parse::<DidChangeWorkspaceFoldersParams>(&notification) else {
                return;
            };
            let mut roots = server.roots.clone();
            for folder in &params.event.added {
                if let Some(path) = uri::to_path(&folder.uri)
                    && !roots.contains(&path)
                {
                    roots.push(path);
                }
            }
            for path in params
                .event
                .removed
                .iter()
                .filter_map(|folder| uri::to_path(&folder.uri))
            {
                roots.retain(|root| root != &path);
            }
            if roots != server.roots {
                server.set_roots(roots);
            }
        }
        // `$/cancelRequest` and `$/setTrace` need no work.
        _ => {}
    }
}

fn parse<T: serde::de::DeserializeOwned>(notification: &lsp_server::Notification) -> Option<T> {
    serde_json::from_value(notification.params.clone()).ok()
}

/// Settings that change which files are indexed or how they are analysed; a
/// change to any of them requires a rescan.
fn index_settings_changed(old: &crate::config::Config, new: &crate::config::Config) -> bool {
    old.index_vendor != new.index_vendor
        || old.exclude != new.exclude
        || old.extensions != new.extensions
        || old.max_index_files != new.max_index_files
        || old.max_file_size != new.max_file_size
        || old.short_open_tag != new.short_open_tag
        || old.php_version != new.php_version
}

/// Re-indexes a closed PHP file after a disk change.
pub fn index_path(server: &mut Server, path: &std::path::Path) {
    if !is_php_file(path, &server.config.extensions) || server.documents.contains_key(path) {
        return;
    }
    server.refresh_watched_file(path, false);
}

/// Root and client capability flags from `initialize`.
#[allow(deprecated)] // `rootUri` is the only root older clients send.
pub fn apply_initialize(server: &mut Server, params: &InitializeParams) {
    if let Some(options) = &params.initialization_options {
        server.config = crate::config::Config::from_value(options);
        server.index.builtins = crate::analysis::builtins::Catalog::new(server.config.php_version);
        server.storage_path = options
            .get("storagePath")
            .and_then(serde_json::Value::as_str)
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute());
    }
    server.rename_file_support = params
        .capabilities
        .workspace
        .as_ref()
        .and_then(|workspace| workspace.workspace_edit.as_ref())
        .is_some_and(|edit| {
            // Some clients advertise rename operations without repeating
            // the implicit support for documentChanges that carries them.
            edit.document_changes != Some(false)
                && edit
                    .resource_operations
                    .as_ref()
                    .is_some_and(|ops| ops.contains(&lsp_types::ResourceOperationKind::Rename))
        });
    server.pull_diagnostics = params
        .capabilities
        .text_document
        .as_ref()
        .and_then(|document| document.diagnostic.as_ref())
        .is_some();
    server.diagnostic_refresh_support = params
        .capabilities
        .workspace
        .as_ref()
        .and_then(|workspace| workspace.diagnostic.as_ref())
        .is_some_and(|diagnostic| diagnostic.refresh_support == Some(true));
    server.diagnostic_version_support = params
        .capabilities
        .text_document
        .as_ref()
        .and_then(|document| document.publish_diagnostics.as_ref())
        .is_some_and(|diagnostics| diagnostics.version_support == Some(true));
    server.work_done_progress = params
        .capabilities
        .window
        .as_ref()
        .and_then(|window| window.work_done_progress.as_ref())
        .is_some_and(|value| value == &true);
    server.watcher_dynamic_registration = params
        .capabilities
        .workspace
        .as_ref()
        .and_then(|workspace| workspace.did_change_watched_files.as_ref())
        .and_then(|watched| watched.dynamic_registration)
        .is_some_and(|value| value);
    let mut roots: Vec<std::path::PathBuf> = params
        .workspace_folders
        .iter()
        .flatten()
        .filter_map(|folder| uri::to_path(&folder.uri))
        .collect();
    if roots.is_empty() {
        roots.extend(params.root_uri.as_ref().and_then(uri::to_path));
    }
    if !roots.is_empty() {
        server.set_roots(roots);
    }
}

// Keep the method constants referenced so a typo in a handler's string
// comparison is caught at compile time where possible.
#[allow(dead_code)]
fn method_constants() -> (&'static str, &'static str) {
    (
        r::DocumentDiagnosticRequest::METHOD,
        r::SemanticTokensFullRequest::METHOD,
    )
}

pub(crate) fn initialized(server: &mut Server) {
    if !server.initialized {
        server.initialized = true;
        server.register_watchers();
        server.announce_indexing();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn advertised_rename_operations_can_imply_document_changes() {
        let (server, _) = lsp_server::Connection::memory();
        let mut server = Server::new(server, Config::default());
        for (workspace_edit, expected) in [
            (serde_json::json!({"resourceOperations": ["rename"]}), true),
            (
                serde_json::json!({"documentChanges": false, "resourceOperations": ["rename"]}),
                false,
            ),
            (serde_json::json!({"documentChanges": true}), false),
        ] {
            let params = serde_json::from_value(serde_json::json!({
                "capabilities": {"workspace": {"workspaceEdit": workspace_edit}}
            }))
            .unwrap();
            apply_initialize(&mut server, &params);
            assert_eq!(server.rename_file_support, expected);
        }
    }

    #[test]
    fn detects_index_affecting_settings() {
        let base = Config::default();
        let mut changed = base.clone();
        assert!(!index_settings_changed(&base, &changed));
        changed.max_index_files = 5;
        assert!(index_settings_changed(&base, &changed));

        let mut display_only = base.clone();
        display_only.diagnostics.undefined_class = true;
        display_only.inlay_hints.return_types = true;
        assert!(!index_settings_changed(&base, &display_only));
    }
}
