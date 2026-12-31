//! A PHP 8.5 language server.
//!
//! The server speaks LSP over stdio (or an in-memory channel in tests). Syntax
//! comes from `php-lexer` and `php-parser`; there is no separate PHP parser in
//! this crate.

use std::error::Error;

pub mod analysis;
pub mod config;
pub mod document;
pub mod features;
#[cfg(test)]
#[path = "../tests/fixtures/mod.rs"]
mod fixtures;
pub mod php_version;
pub mod protocol;
pub mod server;
pub mod uri;

use lsp_server::Connection;
use lsp_types::{
    CallHierarchyServerCapability, CodeActionKind, CodeActionOptions, CodeActionProviderCapability,
    CompletionOptions, DeclarationCapability, DiagnosticOptions, DiagnosticServerCapabilities,
    DocumentLinkOptions, FoldingRangeProviderCapability, HoverProviderCapability,
    ImplementationProviderCapability, InitializeParams, InitializeResult, OneOf,
    PositionEncodingKind, RenameOptions, SaveOptions, SelectionRangeProviderCapability,
    SemanticTokensFullOptions, SemanticTokensOptions, SemanticTokensServerCapabilities,
    ServerCapabilities, ServerInfo, SignatureHelpOptions, TextDocumentSyncCapability,
    TextDocumentSyncKind, TextDocumentSyncOptions, TextDocumentSyncSaveOptions,
    TypeDefinitionProviderCapability, WorkspaceFoldersServerCapabilities,
    WorkspaceServerCapabilities,
};

use crate::config::Config;
use crate::server::Server;

/// Errors that end the server loop.
pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// Capabilities advertised during `initialize`.
pub fn server_capabilities() -> ServerCapabilities {
    ServerCapabilities {
        position_encoding: Some(PositionEncodingKind::UTF16),
        text_document_sync: Some(TextDocumentSyncCapability::Options(
            TextDocumentSyncOptions {
                open_close: Some(true),
                change: Some(TextDocumentSyncKind::INCREMENTAL),
                save: Some(TextDocumentSyncSaveOptions::SaveOptions(SaveOptions {
                    include_text: Some(false),
                })),
                ..TextDocumentSyncOptions::default()
            },
        )),
        completion_provider: Some(CompletionOptions {
            resolve_provider: Some(true),
            trigger_characters: Some(
                ["$", ">", "\\", ":", "(", ",", "<", ".", "/"]
                    .iter()
                    .map(|value| (*value).to_owned())
                    .collect(),
            ),
            ..CompletionOptions::default()
        }),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        signature_help_provider: Some(SignatureHelpOptions {
            trigger_characters: Some(vec!["(".to_owned(), ",".to_owned()]),
            retrigger_characters: None,
            work_done_progress_options: Default::default(),
        }),
        definition_provider: Some(OneOf::Left(true)),
        declaration_provider: Some(DeclarationCapability::Simple(true)),
        type_definition_provider: Some(TypeDefinitionProviderCapability::Simple(true)),
        implementation_provider: Some(ImplementationProviderCapability::Simple(true)),
        references_provider: Some(OneOf::Left(true)),
        document_highlight_provider: Some(OneOf::Left(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        workspace_symbol_provider: Some(OneOf::Left(true)),
        rename_provider: Some(OneOf::Right(RenameOptions {
            prepare_provider: Some(true),
            work_done_progress_options: Default::default(),
        })),
        document_formatting_provider: Some(OneOf::Left(true)),
        document_range_formatting_provider: Some(OneOf::Left(true)),
        folding_range_provider: Some(FoldingRangeProviderCapability::Simple(true)),
        selection_range_provider: Some(SelectionRangeProviderCapability::Simple(true)),
        semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(
            SemanticTokensOptions {
                work_done_progress_options: Default::default(),
                legend: features::semantic_tokens::legend(),
                range: Some(true),
                full: Some(SemanticTokensFullOptions::Bool(true)),
            },
        )),
        inlay_hint_provider: Some(OneOf::Left(true)),
        document_link_provider: Some(DocumentLinkOptions {
            resolve_provider: Some(false),
            work_done_progress_options: Default::default(),
        }),
        inline_value_provider: Some(OneOf::Left(true)),
        code_lens_provider: Some(lsp_types::CodeLensOptions {
            resolve_provider: Some(true),
        }),
        code_action_provider: Some(CodeActionProviderCapability::Options(CodeActionOptions {
            code_action_kinds: Some(vec![
                CodeActionKind::QUICKFIX,
                CodeActionKind::REFACTOR_REWRITE,
                CodeActionKind::SOURCE_ORGANIZE_IMPORTS,
            ]),
            work_done_progress_options: Default::default(),
            resolve_provider: Some(true),
        })),
        call_hierarchy_provider: Some(CallHierarchyServerCapability::Simple(true)),
        diagnostic_provider: Some(DiagnosticServerCapabilities::Options(DiagnosticOptions {
            identifier: Some("php-analyzer".to_owned()),
            inter_file_dependencies: true,
            workspace_diagnostics: true,
            work_done_progress_options: lsp_types::WorkDoneProgressOptions {
                work_done_progress: Some(true),
            },
        })),
        workspace: Some(WorkspaceServerCapabilities {
            workspace_folders: Some(WorkspaceFoldersServerCapabilities {
                supported: Some(true),
                change_notifications: Some(OneOf::Left(true)),
            }),
            file_operations: None,
        }),
        ..ServerCapabilities::default()
    }
}

/// Runs the initialize handshake and then the message loop.
pub fn run(connection: Connection) -> Result<()> {
    let (id, params) = connection.initialize_start()?;
    // LSP 3.17 uses "diagnostics" here. lsp-types 0.97 only reads "diagnostic".
    let diagnostic_refresh = params
        .pointer("/capabilities/workspace/diagnostics/refreshSupport")
        .and_then(serde_json::Value::as_bool);
    let params: InitializeParams = serde_json::from_value(params)?;

    let mut server = Server::new(connection, Config::default());
    server.enable_background_indexing();
    protocol::apply_initialize(&mut server, &params);
    if let Some(refresh) = diagnostic_refresh {
        server.diagnostic_refresh_support = refresh;
    }

    server
        .connection
        .initialize_finish(id, initialize_result()?)?;

    // initialize_finish consumes the initialized notification.
    protocol::initialized(&mut server);
    server.main_loop()
}

fn initialize_result() -> Result<serde_json::Value> {
    let result = InitializeResult {
        capabilities: server_capabilities(),
        server_info: Some(ServerInfo {
            name: "php-analyzer".to_owned(),
            version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        }),
    };
    let mut result = serde_json::to_value(result)?;
    // lsp-types 0.97 has the type-hierarchy params and requests but no
    // `typeHierarchyProvider` field on `ServerCapabilities`, so add it here.
    if let Some(capabilities) = result
        .get_mut("capabilities")
        .and_then(|value| value.as_object_mut())
    {
        capabilities.insert("typeHierarchyProvider".to_owned(), true.into());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advertises_the_implemented_surface() {
        let capabilities = server_capabilities();
        assert_eq!(
            capabilities.position_encoding,
            Some(PositionEncodingKind::UTF16)
        );
        for present in [
            capabilities.definition_provider.is_some(),
            capabilities.references_provider.is_some(),
            capabilities.rename_provider.is_some(),
            capabilities.hover_provider.is_some(),
            capabilities.completion_provider.is_some(),
            capabilities.signature_help_provider.is_some(),
            capabilities.folding_range_provider.is_some(),
            capabilities.selection_range_provider.is_some(),
            capabilities.semantic_tokens_provider.is_some(),
            capabilities.inlay_hint_provider.is_some(),
            capabilities.document_link_provider.is_some(),
            capabilities.code_action_provider.is_some(),
            capabilities.call_hierarchy_provider.is_some(),
            capabilities.diagnostic_provider.is_some(),
            capabilities.document_symbol_provider.is_some(),
            capabilities.workspace_symbol_provider.is_some(),
            capabilities.implementation_provider.is_some(),
            capabilities.type_definition_provider.is_some(),
            capabilities.document_highlight_provider.is_some(),
        ] {
            assert!(present);
        }
        assert!(matches!(
            capabilities.text_document_sync,
            Some(TextDocumentSyncCapability::Options(_))
        ));
    }

    #[test]
    fn type_hierarchy_is_advertised_in_the_wire_json() {
        let value = initialize_result().unwrap();
        assert_eq!(
            value["capabilities"]["typeHierarchyProvider"],
            serde_json::Value::Bool(true)
        );
        assert_eq!(
            value["capabilities"]["semanticTokensProvider"]["full"],
            serde_json::Value::Bool(true)
        );
        assert_eq!(value["serverInfo"]["name"], "php-analyzer");
    }

    #[test]
    fn semantic_token_legend_indices_are_stable() {
        let legend = features::semantic_tokens::legend();
        assert_eq!(legend.token_types.len(), 17);
        assert_eq!(legend.token_types[0].as_str(), "namespace");
        assert_eq!(
            legend.token_types[features::semantic_tokens::TokenType::Variable.index() as usize]
                .as_str(),
            "variable"
        );
        assert_eq!(legend.token_modifiers.len(), 6);
    }
}
