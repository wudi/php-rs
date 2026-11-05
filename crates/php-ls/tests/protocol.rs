use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId};
use lsp_types::notification::Notification as _;
use lsp_types::{InitializeResult, PositionEncodingKind};
use serde_json::json;

fn request(id: i32, method: &str) -> Message {
    Message::Request(Request {
        id: RequestId::from(id),
        method: method.to_owned(),
        params: json!({ "capabilities": {} }),
    })
}

fn notification(method: &str) -> Message {
    Message::Notification(Notification {
        method: method.to_owned(),
        params: json!({}),
    })
}

fn recv_response(conn: &Connection) -> lsp_server::Response {
    match conn.receiver.recv().expect("server channel closed") {
        Message::Response(response) => response,
        other => panic!("expected response, got {other:?}"),
    }
}

/// Starts the server on a memory connection and completes the handshake,
/// returning the client side and the server thread.
fn start_server() -> (Connection, std::thread::JoinHandle<php_ls::Result<()>>) {
    let (server, client) = Connection::memory();
    let handle = std::thread::spawn(move || php_ls::run(server));

    client.sender.send(request(1, "initialize")).unwrap();
    client.sender.send(notification("initialized")).unwrap();

    let response = recv_response(&client);
    assert_eq!(response.id, RequestId::from(1));
    let result: InitializeResult =
        serde_json::from_value(response.response_result.unwrap()).unwrap();
    assert_eq!(
        result.capabilities.position_encoding,
        Some(PositionEncodingKind::UTF16)
    );
    assert_eq!(result.server_info.unwrap().name, "php-ls");

    (client, handle)
}

#[test]
fn initialize_and_clean_shutdown() {
    let (client, handle) = start_server();

    client.sender.send(request(2, "shutdown")).unwrap();
    let response = recv_response(&client);
    assert_eq!(response.id, RequestId::from(2));
    assert!(response.response_result.is_ok());

    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn exit_without_shutdown_is_an_error() {
    let (client, handle) = start_server();
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_err());
}

/// Every fixture file must parse with the workspace front end.
#[test]
fn fixture_project_parses() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/project");
    let mut checked = 0;
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|extension| extension == "php") {
                let source = std::fs::read(&path).unwrap();
                let analysis = php_ls::analysis::analyze(&source, true);
                assert!(
                    analysis.parse_error.is_none(),
                    "{}: {:?}",
                    path.display(),
                    analysis.parse_error
                );
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 9);
}

#[test]
fn fixture_project_indexes_across_files() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/project");
    let config = php_ls::config::Config::default();
    let mut index = php_ls::analysis::index::WorkspaceIndex::with_root(root, &config);
    while index.pending_count() > 0 {
        index.index_batch(std::time::Duration::from_millis(100), &config);
    }

    let service = index.class_decls("app\\service");
    assert_eq!(service.len(), 1);
    let class = index.decl(&service[0]).expect("service declaration");
    assert_eq!(class.name, "Service");
    let controller = index.class_decls("app\\controller\\usercontroller");
    assert_eq!(controller.len(), 1);
    // `vendor/` is indexed as a declarations-only dependency root.
    assert_eq!(index.class_decls("acme\\acme").len(), 1);
    // Vendor functions are indexed as declarations too.
    assert_eq!(index.function_decls("acme\\acme_ping").len(), 1);
    // Trait use and implements are recorded as heritage edges.
    assert!(
        index
            .traits("app\\service")
            .contains(&"app\\support\\helper".to_owned())
    );
    assert!(
        index
            .parents("app\\model\\user")
            .contains(&"app\\model\\base".to_owned())
    );
}

fn did_open(path: &std::path::Path, text: &str) -> Message {
    let params = lsp_types::DidOpenTextDocumentParams {
        text_document: lsp_types::TextDocumentItem {
            uri: php_ls::uri::from_path(path).unwrap(),
            language_id: "php".to_owned(),
            version: 1,
            text: text.to_owned(),
        },
    };
    Message::Notification(Notification {
        method: lsp_types::notification::DidOpenTextDocument::METHOD.to_owned(),
        params: serde_json::to_value(params).unwrap(),
    })
}

fn temp_file(name: &str, text: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("php-ls-proto-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn push_diagnostics_follow_an_open_document() {
    let (server, client) = Connection::memory();
    let handle = std::thread::spawn(move || php_ls::run(server));

    client.sender.send(request(1, "initialize")).unwrap();
    let _ = recv_response(&client);
    client.sender.send(notification("initialized")).unwrap();

    let path = temp_file("broken.php", "<?php function f( {");
    client
        .sender
        .send(did_open(&path, "<?php function f( {"))
        .unwrap();

    let expected = php_ls::uri::from_path(&path).unwrap();
    loop {
        match client
            .receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("no diagnostics before timeout")
        {
            Message::Notification(notification)
                if notification.method == lsp_types::notification::PublishDiagnostics::METHOD =>
            {
                let params: lsp_types::PublishDiagnosticsParams =
                    serde_json::from_value(notification.params).unwrap();
                assert_eq!(params.uri, expected);
                assert_eq!(params.diagnostics.len(), 1);
                assert_eq!(
                    params.diagnostics[0].severity,
                    Some(lsp_types::DiagnosticSeverity::ERROR)
                );
                break;
            }
            _ => continue,
        }
    }

    client.sender.send(request(2, "shutdown")).unwrap();
    let _ = recv_response(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn pull_diagnostics_return_parser_errors() {
    let (server, client) = Connection::memory();
    let handle = std::thread::spawn(move || php_ls::run(server));

    let initialize = Message::Request(Request {
        id: RequestId::from(1),
        method: "initialize".to_owned(),
        params: json!({
            "capabilities": {
                "textDocument": { "diagnostic": { "dynamicRegistration": false } }
            }
        }),
    });
    client.sender.send(initialize).unwrap();
    let _ = recv_response(&client);
    client.sender.send(notification("initialized")).unwrap();

    let path = temp_file("broken2.php", "<?php class {");
    client
        .sender
        .send(did_open(&path, "<?php class {"))
        .unwrap();

    let params = lsp_types::DocumentDiagnosticParams {
        text_document: lsp_types::TextDocumentIdentifier {
            uri: php_ls::uri::from_path(&path).unwrap(),
        },
        identifier: None,
        previous_result_id: None,
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    };
    client
        .sender
        .send(Message::Request(Request {
            id: RequestId::from(2),
            method: "textDocument/diagnostic".to_owned(),
            params: serde_json::to_value(params).unwrap(),
        }))
        .unwrap();
    let response = recv_response(&client);
    let report: lsp_types::DocumentDiagnosticReportResult =
        serde_json::from_value(response.response_result.unwrap()).unwrap();
    let items = match report {
        lsp_types::DocumentDiagnosticReportResult::Report(
            lsp_types::DocumentDiagnosticReport::Full(full),
        ) => full.full_document_diagnostic_report.items,
        other => panic!("unexpected report: {other:?}"),
    };
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0].severity,
        Some(lsp_types::DiagnosticSeverity::ERROR)
    );

    client.sender.send(request(3, "shutdown")).unwrap();
    let _ = recv_response(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

/// Reads until a response arrives, dropping server notifications (diagnostics).
fn recv_result(client: &Connection) -> serde_json::Value {
    loop {
        match client
            .receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("server channel closed")
        {
            Message::Response(response) => return response.response_result.unwrap(),
            _ => continue,
        }
    }
}

#[test]
fn untitled_documents_are_analyzed() {
    let (client, handle) = start_server();
    let text = "<?php\nclass Draft {}\n";
    client
        .sender
        .send(Message::Notification(Notification {
            method: "textDocument/didOpen".to_owned(),
            params: json!({
                "textDocument": {
                    "uri": "untitled:Untitled-1",
                    "languageId": "php",
                    "version": 1,
                    "text": text
                }
            }),
        }))
        .unwrap();
    client
        .sender
        .send(Message::Request(Request {
            id: RequestId::from(2),
            method: "textDocument/documentSymbol".to_owned(),
            params: json!({ "textDocument": { "uri": "untitled:Untitled-1" } }),
        }))
        .unwrap();
    let symbols = recv_result(&client);
    assert_eq!(symbols[0]["name"], "Draft", "{symbols}");

    client.sender.send(request(3, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

/// Typing `$t->` leaves the file unparsable; the answer must still come from
/// the token stream rather than the (empty) analysis.
#[test]
fn completion_and_signature_help_while_a_file_is_incomplete() {
    let (client, handle) = start_server();
    let uri = |path: &std::path::Path| php_ls::uri::from_path(path).unwrap();

    let text =
        "<?php\nclass T { public function run(string $a, int $b): void {} }\n$t = new T();\n$t->";
    let path = temp_file("incomplete.php", text);
    client.sender.send(did_open(&path, text)).unwrap();
    client
        .sender
        .send(Message::Request(Request {
            id: RequestId::from(2),
            method: "textDocument/completion".to_owned(),
            params: json!({
                "textDocument": { "uri": uri(&path) },
                "position": { "line": 3, "character": 5 }
            }),
        }))
        .unwrap();
    let result = recv_result(&client);
    assert!(
        result["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "run"),
        "{result}"
    );

    let text = "<?php\nclass T { public function run(string $a, int $b): void {} }\n$t = new T();\n$t->run('x',";
    client.sender.send(did_open(&path, text)).unwrap();
    client
        .sender
        .send(Message::Request(Request {
            id: RequestId::from(3),
            method: "textDocument/signatureHelp".to_owned(),
            params: json!({
                "textDocument": { "uri": uri(&path) },
                "position": { "line": 3, "character": 12 }
            }),
        }))
        .unwrap();
    let result = recv_result(&client);
    assert!(
        result["signatures"][0]["label"]
            .as_str()
            .unwrap_or_default()
            .contains("run(string $a, int $b)"),
        "{result}"
    );
    assert_eq!(result["activeParameter"], 1);

    client.sender.send(request(4, "shutdown")).unwrap();
    let _ = recv_response(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn unknown_request_is_rejected() {
    let (client, handle) = start_server();

    client.sender.send(request(3, "textDocument/nope")).unwrap();
    let response = recv_response(&client);
    assert_eq!(response.id, RequestId::from(3));
    assert_eq!(
        response.response_result.unwrap_err().code,
        ErrorCode::MethodNotFound as i32
    );

    client.sender.send(request(4, "shutdown")).unwrap();
    let _ = recv_response(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}
