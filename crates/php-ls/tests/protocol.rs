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

#[test]
fn restart_reuses_unchanged_files_and_discovers_replacements_and_deletions() {
    let workspace = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let uri = php_ls::uri::from_path(root).unwrap();
    std::fs::write(root.join("Stable.php"), "<?php class Stable {}").unwrap();
    std::fs::write(root.join("Changed.php"), "<?php class Before {}").unwrap();
    std::fs::write(root.join("Removed.php"), "<?php class Removed {}").unwrap();

    let scan = |expected_hits, names: &[(&str, bool)]| {
        let (server, client) = Connection::memory();
        let handle = std::thread::spawn(move || php_ls::run(server));
        let initialize = Request::new(
            1.into(),
            "initialize".into(),
            json!({
                "capabilities": {},
                "rootUri": uri,
                "initializationOptions": {"storagePath": storage.path()},
            }),
        );
        client.sender.send(initialize.into()).unwrap();
        client.sender.send(notification("initialized")).unwrap();
        assert!(recv_response(&client).response_result.is_ok());
        let mut cached = None;
        loop {
            let msg = client
                .receiver
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("index progress");
            if let Message::Notification(notification) = msg
                && let Some(message) = notification.params["message"].as_str()
            {
                if message.starts_with("php-ls: indexing complete") {
                    break;
                }
                if let Some(hits) = message
                    .strip_prefix("php-ls: reused ")
                    .and_then(|tail| tail.strip_suffix(" cached files"))
                {
                    cached = Some(hits.parse::<usize>().unwrap());
                }
            }
        }
        assert_eq!(cached, Some(expected_hits));
        for (name, expected) in names {
            let symbols = Request::new(2.into(), "workspace/symbol".into(), json!({"query": name}));
            client.sender.send(symbols.into()).unwrap();
            let response = recv_response(&client).response_result.unwrap();
            let found = response
                .as_array()
                .into_iter()
                .flatten()
                .any(|symbol| symbol["name"] == *name);
            assert_eq!(found, *expected, "{name}: {response}");
        }
        client.sender.send(request(3, "shutdown")).unwrap();
        assert!(recv_response(&client).response_result.is_ok());
        client.sender.send(notification("exit")).unwrap();
        assert!(handle.join().unwrap().is_ok());
    };

    scan(0, &[("Stable", true), ("Before", true), ("Removed", true)]);
    std::fs::write(root.join("Changed.php"), "<?php class After_ {}").unwrap();
    std::fs::remove_file(root.join("Removed.php")).unwrap();
    std::fs::write(root.join("Added.php"), "<?php class Added {}").unwrap();
    scan(
        1,
        &[
            ("Stable", true),
            ("After_", true),
            ("Added", true),
            ("Before", false),
            ("Removed", false),
        ],
    );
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
    response_after_notifications(client)
        .response_result
        .unwrap()
}

fn response_after_notifications(client: &Connection) -> lsp_server::Response {
    loop {
        match client
            .receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("server channel closed")
        {
            Message::Response(response) => return response,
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

#[test]
fn union_method_requests_use_each_viable_receiver() {
    let (client, handle) = start_server();
    let text = r"<?php
class A { public function run(int $count): void {} }
/** @method void run(string $word) */
class B { public function onlyB(string $text): void {} }
function runEither(A|B|null $item): void {
    $item?->run(word: 'hello');
    $item?->onlyB('other');
}
";
    let path = temp_file("union-methods.php", text);
    let uri = php_ls::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_ls::document::LineIndex::new(text);
    let query = |id, method: &str, needle, within| {
        let position = lines.position(text, text.find(needle).unwrap() + within);
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(id),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": position}),
            )))
            .unwrap();
        recv_result(&client)
    };

    let members = query(2, "completion", "$item?->run", "$item?->".len());
    let labels: Vec<_> = members["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["label"].as_str())
        .collect();
    assert_eq!(labels.iter().filter(|label| **label == "run").count(), 1);
    assert!(labels.contains(&"onlyB"), "{members}");

    let signatures = query(3, "signatureHelp", "word: 'hello'", "word: ".len());
    assert_eq!(signatures["signatures"].as_array().unwrap().len(), 2);
    assert_eq!(signatures["activeSignature"], 1);
    assert_eq!(
        signatures["signatures"][1]["parameters"][0]["label"],
        "string $word"
    );
    let arguments = query(4, "completion", "word: 'hello'", 0);
    let labels: Vec<_> = arguments["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["label"].as_str())
        .collect();
    assert!(
        labels.contains(&"count:") && labels.contains(&"word:"),
        "{arguments}"
    );

    let locations = query(5, "definition", "$item?->run", "$item?->".len());
    let starts: Vec<_> = locations
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["range"]["start"]["line"].as_u64())
        .collect();
    assert_eq!(starts, [1, 2], "{locations}");
    assert!(query(6, "prepareRename", "$item?->run", "$item?->".len()).is_null());

    let second_only = query(7, "signatureHelp", "'other'", 0);
    assert_eq!(second_only["signatures"].as_array().unwrap().len(), 1);
    assert_eq!(
        second_only["signatures"][0]["parameters"][0]["label"],
        "string $text"
    );

    client.sender.send(request(8, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn composed_trait_methods_share_navigation_signatures_and_return_types() {
    let (client, handle) = start_server();
    let library = r"<?php
class FirstResult {}
class SecondResult {}
class ParentResult {}
trait First { public function build(int $first): FirstResult { return new FirstResult(); } }
trait Second { public function build(string $second): SecondResult { return new SecondResult(); } }
trait CombinedBuilders {
    use First, Second { Second::build insteadof First; First::build as alternate; }
}
class ParentService { public function build(string $parent): object { return new ParentResult(); } }
";
    let consumer = r"<?php
class Service extends ParentService {
    use CombinedBuilders { alternate as fallback; alternate as manualBuild; }
}
$service = new Service();
$primary = $service->build('second');
$alias = $service->fallback(1);
echo get_class($primary), PHP_EOL;
echo get_class($alias), PHP_EOL;
";
    let library_path = temp_file("trait-method-library.php", library);
    let consumer_path = temp_file("trait-method-consumer.php", consumer);
    let partial_library = library
        .lines()
        .filter(|line| !line.starts_with("trait Second "))
        .collect::<Vec<_>>()
        .join("\n");
    client
        .sender
        .send(did_open(&library_path, &partial_library))
        .unwrap();
    client
        .sender
        .send(did_open(&consumer_path, consumer))
        .unwrap();
    let library_uri = php_ls::uri::from_path(&library_path).unwrap();
    let consumer_uri = php_ls::uri::from_path(&consumer_path).unwrap();
    let positions = php_ls::document::LineIndex::new(consumer);
    let definitions = php_ls::document::LineIndex::new(library);
    let query = |id, method: &str, needle, within| {
        let position = positions.position(consumer, consumer.find(needle).unwrap() + within);
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(id),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": consumer_uri}, "position": position}),
            )))
            .unwrap();
        recv_result(&client)
    };
    assert!(query(10, "definition", "->build(", 2).is_null());
    let partial_completion = query(11, "completion", "->build(", 2);
    assert!(
        !partial_completion["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "build")
    );
    client
        .sender
        .send(Message::Notification(Notification::new(
            "textDocument/didChange".to_owned(),
            json!({
                "textDocument": {"uri": library_uri, "version": 2},
                "contentChanges": [{"text": library}],
            }),
        )))
        .unwrap();
    for (id, method, marker, within, expected) in [
        (2, "definition", "->build(", 2, "build(string"),
        (3, "definition", "->fallback(", 2, "build(int"),
        (
            4,
            "typeDefinition",
            "get_class($primary",
            11,
            "SecondResult {}",
        ),
        (
            5,
            "typeDefinition",
            "get_class($alias",
            11,
            "FirstResult {}",
        ),
    ] {
        let hit = query(id, method, marker, within);
        let expected = definitions.position(library, library.find(expected).unwrap());
        assert_eq!(hit["uri"], library_uri.as_str(), "{hit}");
        assert_eq!(hit["range"]["start"], json!(expected), "{hit}");
    }
    let signature = query(6, "signatureHelp", "->fallback(", "->fallback(".len());
    assert_eq!(
        signature["signatures"][0]["parameters"][0]["label"],
        "int $first"
    );
    assert!(
        signature["signatures"][0]["label"]
            .as_str()
            .is_some_and(|label| label.contains("function fallback("))
    );
    let signature = query(7, "signatureHelp", "->build(", "->build(".len());
    assert_eq!(
        signature["signatures"][0]["parameters"][0]["label"],
        "string $second"
    );
    assert_eq!(
        query(8, "prepareRename", "->fallback(", 2)["placeholder"],
        "fallback",
    );
    assert_eq!(
        query(13, "prepareRename", "as fallback;", 3)["placeholder"],
        "fallback",
    );
    let alias_position = positions.position(consumer, consumer.find("->fallback(").unwrap() + 2);
    client.sender.send(Message::Request(Request::new(
        RequestId::from(14),
        "textDocument/references".to_owned(),
        json!({"textDocument": {"uri": consumer_uri}, "position": alias_position, "context": {"includeDeclaration": true}}),
    ))).unwrap();
    let references = recv_result(&client);
    let hits = references.as_array().unwrap();
    assert_eq!(hits.len(), 2, "{references}");
    assert!(hits.iter().all(|hit| hit["uri"] == consumer_uri.as_str()));

    let rename = |id, needle, within, name: &str| {
        let position = positions.position(consumer, consumer.find(needle).unwrap() + within);
        client.sender.send(Message::Request(Request::new(
            RequestId::from(id),
            "textDocument/rename".to_owned(),
            json!({"textDocument": {"uri": consumer_uri}, "position": position, "newName": name}),
        ))).unwrap();
        response_after_notifications(&client).response_result
    };
    let renamed = rename(15, "->fallback(", 2, "replacement").unwrap();
    let changes = renamed["changes"].as_object().unwrap();
    assert_eq!(changes.len(), 1);
    let edits = changes[consumer_uri.as_str()].as_array().unwrap();
    assert_eq!(edits.len(), 2, "{renamed}");
    assert!(edits.iter().all(|edit| edit["newText"] == "replacement"));
    assert!(rename(16, "->fallback(", 2, "manualBuild").is_err());

    let forwarded = rename(17, "alternate as fallback", 1, "forwarded").unwrap();
    let changes = forwarded["changes"].as_object().unwrap();
    assert_eq!(changes.len(), 2, "{forwarded}");
    assert_eq!(changes[library_uri.as_str()].as_array().unwrap().len(), 1);
    assert_eq!(changes[consumer_uri.as_str()].as_array().unwrap().len(), 2);
    let completion = query(12, "completion", "->build(", 2);
    let items = completion["items"].as_array().unwrap();
    for (label, parameter) in [
        ("build", "$second"),
        ("fallback", "$first"),
        ("manualBuild", "$first"),
    ] {
        let item = items
            .iter()
            .find(|item| item["label"] == label)
            .unwrap_or_else(|| panic!("{label} missing: {completion}"));
        assert!(
            item["detail"]
                .as_str()
                .is_some_and(|detail| detail.contains(parameter)),
            "{item}"
        );
        assert_eq!(item["textEdit"]["newText"], label);
    }

    client.sender.send(request(9, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
    std::fs::remove_file(library_path).unwrap();
    std::fs::remove_file(consumer_path).unwrap();
}

#[test]
fn generic_documented_method_signatures_agree_across_editor_features() {
    let library = r#"<?php
namespace Data;
class User {}
class Missing {}
/**
 * @template T
 * @method array{T?: callable(T $T): T, exact: \T, literal: 'T'} transform(callable(T): T $map, T &$record, string $label = 'T', T ...$rest) Transform a record.
 * @method T[] values()
 * @method T conflict(T $x)
 */
class Factory {
    public function conflict(int $x): bool { return true; }
    public function __call(string $name, array $arguments): mixed {}
}
"#;
    let text = r"<?php
/** @mixin \Data\Factory<\Data\User> */
class Proxy {}
/** @extends \Data\Factory<\Data\User|\Data\Missing> */
class Either extends \Data\Factory {}
function inspect(Proxy $proxy, Either $either, \Data\User $record) {
    $proxy->transform(record: $record, map: fn ($value) => $value);
    $proxy->conflict(1);
    $either->values();
}
";
    let library_path = temp_file("generic-method-library.php", library);
    let path = temp_file("generic-method-consumer.php", text);
    let uri = php_ls::uri::from_path(&path).unwrap();
    let library_uri = php_ls::uri::from_path(&library_path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_ls::server::Server::new(connection, Default::default());
    server.index_from_disk(&library_path);
    server.open_document(path.clone(), 1, text.into());
    let lines = php_ls::document::LineIndex::new(text);
    let mut query = |method: &str, needle, within| {
        let position = lines.position(text, text.find(needle).unwrap() + within);
        php_ls::protocol::handle_request(
            &mut server,
            Request::new(
                1i32.into(),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": position}),
            ),
        )
        .response_result
        .unwrap()
    };
    let help = query("signatureHelp", "record: $record", "record: ".len());
    assert_eq!(help["activeParameter"], 1);
    let signature = &help["signatures"][0];
    let expected = r"function transform(callable(Data\User): Data\User $map, Data\User &$record, string $label = 'T', Data\User ...$rest): array{T?: callable(Data\User $T): Data\User, exact: \T, literal: 'T'}";
    assert_eq!(signature["label"], expected);
    assert_eq!(signature["parameters"][1]["label"], r"Data\User &$record");
    assert_eq!(signature["parameters"][2]["label"], "string $label = 'T'");
    let hover = query("hover", "->transform", 2);
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains(expected),
        "{hover}"
    );
    let completion = query("completion", "->transform", 5);
    let method = completion["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["label"] == "transform")
        .unwrap();
    assert_eq!(method["detail"], expected);
    let definition = query("definition", "->transform", 2);
    assert_eq!(definition["uri"], library_uri.as_str());
    assert_eq!(definition["range"]["start"]["line"], 6);
    let native = query("signatureHelp", "->conflict(1", "->conflict(".len());
    assert_eq!(native["signatures"][0]["parameters"][0]["label"], "int $x");
    let union = query("hover", "->values", 2);
    assert!(
        union["contents"]["value"]
            .as_str()
            .unwrap()
            .contains(r"(Data\User|Data\Missing)[]"),
        "{union}"
    );
    std::fs::remove_file(library_path).unwrap();
    std::fs::remove_file(path).unwrap();
}

#[test]
fn phpstorm_metadata_refines_calls_and_follows_index_updates() {
    let library = r"<?php
namespace Data;
class Record {
    public function label(): string { return ''; }
}
class Other {}
function select(array $values): mixed {}
function documented(string $key): Record|Other {}
";
    let metadata = r"<?php
namespace PHPSTORM_META {
    use Data\Factory as Builder;
    use Data\Record;
    override(\Data\convert(), type(1));
    override(\Data\select(), elementType(0));
    override(Builder::build(1), map(['entry' => Record::class, '' => '@']));
    override(Builder::__call(), map(['record' => Record::class]));
    override(\Data\documented(), map(['entry' => \stdClass::class]));
}
";
    let text = r"<?php
namespace Data;
class Factory {
    public function build(string $context, string $key): object {}
    public function __call(string $name, array $arguments): mixed {}
}
function convert(mixed $ignored, mixed $input): mixed {}
$typed = convert(input: new Record(), ignored: null);
$selected = select([new Record(), new Record()]);
$mapped = (new Factory())->build(key: 'entry', context: 'x');
$pattern = (new Factory())->build('x', Record::class);
$magic = (new Factory())->record();
$heterogeneous = select([new Record(), new Other()]);
$incompatible = documented('entry');
$dynamic = (new Factory())->build('x', getenv('KEY'));
echo $typed, $selected, $mapped, $pattern, $magic, $heterogeneous, $incompatible, $dynamic;
(new Factory())->build('x', 'entry')->lab;
";
    let library_path = temp_file("metadata-library.php", library);
    let path = temp_file("metadata-consumer.php", text);
    let directory = path.with_file_name(".phpstorm.meta.php");
    std::fs::create_dir_all(&directory).unwrap();
    let metadata_path = directory.join("metadata-contracts.php");
    std::fs::write(&metadata_path, metadata).unwrap();
    let uri = php_ls::uri::from_path(&path).unwrap();
    let library_uri = php_ls::uri::from_path(&library_path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_ls::server::Server::new(connection, Default::default());
    server.index_from_disk(&library_path);
    server.index_from_disk(&metadata_path);
    server.open_document(path.clone(), 1, text.into());
    let lines = php_ls::document::LineIndex::new(text);
    let query = |server: &mut php_ls::server::Server, method: &str, offset| {
        php_ls::protocol::handle_request(
            server,
            Request::new(
                1i32.into(),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": lines.position(text, offset)}),
            ),
        )
        .response_result
        .unwrap()
    };
    for variable in ["$typed", "$selected", "$mapped", "$pattern", "$magic"] {
        let result = query(
            &mut server,
            "typeDefinition",
            text.rfind(variable).unwrap() + 1,
        );
        assert_eq!(result["uri"], library_uri.as_str(), "{variable}: {result}");
        assert_eq!(result["range"]["start"]["line"], 2, "{variable}: {result}");
    }
    let result = query(
        &mut server,
        "typeDefinition",
        text.rfind("$heterogeneous").unwrap() + 1,
    );
    assert!(result.is_null(), "{result}");
    let result = query(
        &mut server,
        "typeDefinition",
        text.rfind("$incompatible").unwrap() + 1,
    );
    assert_eq!(result.as_array().unwrap().len(), 2, "{result}");
    let dynamic = query(
        &mut server,
        "typeDefinition",
        text.rfind("$dynamic").unwrap() + 1,
    );
    assert!(dynamic.is_null(), "{dynamic}");
    let completion = query(
        &mut server,
        "completion",
        text.rfind("->lab").unwrap() + "->lab".len(),
    );
    assert!(
        completion["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "label"),
        "{completion}"
    );

    let mapped = text.rfind("$mapped").unwrap() + 1;
    let conflict_path = directory.join("conflicting.php");
    std::fs::write(
        &conflict_path,
        r"<?php namespace PHPSTORM_META;
        override(\Data\Factory::build(1), map(['entry' => \Data\Other::class]));",
    )
    .unwrap();
    server.index_from_disk(&conflict_path);
    assert!(query(&mut server, "typeDefinition", mapped).is_null());
    std::fs::remove_file(&conflict_path).unwrap();
    server.index_from_disk(&conflict_path);
    let restored = query(&mut server, "typeDefinition", mapped);
    assert_eq!(restored["range"]["start"]["line"], 2, "{restored}");

    server.open_document(
        metadata_path.clone(),
        1,
        metadata.replace(
            "'entry' => Record::class",
            "'entry' => \\Data\\Other::class",
        ),
    );
    let changed = query(&mut server, "typeDefinition", mapped);
    assert_eq!(changed["range"]["start"]["line"], 5, "{changed}");
    std::fs::remove_file(&metadata_path).unwrap();
    server.close_document(&metadata_path);
    assert!(query(&mut server, "typeDefinition", mapped).is_null());

    std::fs::remove_dir(directory).unwrap();
    std::fs::remove_file(library_path).unwrap();
    std::fs::remove_file(path).unwrap();
}

#[test]
fn metadata_maps_follow_constant_values_and_live_definitions() {
    let library = r"<?php
namespace Data;
use function define as declareKey;
class First {}
class Second {}
const LOCAL_KEY = 'local';
declareKey(value: 'runtime', constant_name: 'GLOBAL_KEY');
class Keys {
    public const IMPORTED = 'inherited';
    private const SECRET = 'secret';
}
class ChildKeys extends Keys {}
function build(string $key): mixed {}
function hidden(string $key): mixed {}
function ambiguous(string $key): mixed {}
";
    let metadata = r"<?php
namespace PHPSTORM_META;
use Data\Keys as BaseKeys;
use const Data\LOCAL_KEY as Imported;
override(\Data\build(), map([
    \GLOBAL_KEY => \Data\First::class,
    Imported => \Data\First::class,
    BaseKeys::IMPORTED => \Data\Second::class,
]));
override(\Data\hidden(), map([BaseKeys::SECRET => \Data\First::class]));
override(\Data\ambiguous(), map([Imported => \Data\First::class, 'local' => \Data\Second::class]));
";
    let text = r"<?php
namespace Data;
use const Data\LOCAL_KEY as Current;
$fromDefine = build(GLOBAL_KEY);
$fromConst = build(key: Current);
$fromClass = build(ChildKeys::IMPORTED);
$fromValue = build('runtime');
$fromPrivate = hidden('secret');
$fromConflict = ambiguous(Current);
echo $fromDefine, $fromConst, $fromClass, $fromValue, $fromPrivate, $fromConflict;
";
    let library_path = temp_file("metadata-constant-library.php", library);
    let path = temp_file("metadata-constant-consumer.php", text);
    let directory = path.with_file_name("metadata-constant-rules");
    std::fs::create_dir_all(&directory).unwrap();
    let metadata_path = directory.join(".phpstorm.meta.php");
    std::fs::write(&metadata_path, metadata).unwrap();
    let uri = php_ls::uri::from_path(&path).unwrap();
    let library_uri = php_ls::uri::from_path(&library_path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_ls::server::Server::new(connection, Default::default());
    server.index_from_disk(&library_path);
    server.index_from_disk(&metadata_path);
    server.open_document(path.clone(), 1, text.into());
    let lines = php_ls::document::LineIndex::new(text);
    let query = |server: &mut php_ls::server::Server, variable: &str| {
        let position = lines.position(text, text.rfind(variable).unwrap() + 1);
        php_ls::protocol::handle_request(
            server,
            Request::new(
                1i32.into(),
                "textDocument/typeDefinition".into(),
                json!({"textDocument": {"uri": uri}, "position": position}),
            ),
        )
        .response_result
        .unwrap()
    };

    for (variable, line) in [
        ("$fromDefine", 3),
        ("$fromConst", 3),
        ("$fromClass", 4),
        ("$fromValue", 3),
    ] {
        let result = query(&mut server, variable);
        assert_eq!(result["uri"], library_uri.as_str(), "{variable}: {result}");
        assert_eq!(
            result["range"]["start"]["line"], line,
            "{variable}: {result}"
        );
    }
    for variable in ["$fromPrivate", "$fromConflict"] {
        assert!(query(&mut server, variable).is_null(), "{variable}");
    }

    server.open_document(
        library_path.clone(),
        1,
        library.replace("'runtime'", "'updated'"),
    );
    assert!(query(&mut server, "$fromValue").is_null());
    assert_eq!(
        query(&mut server, "$fromDefine")["range"]["start"]["line"],
        3
    );
    server.close_document(&library_path);
    assert_eq!(
        query(&mut server, "$fromValue")["range"]["start"]["line"],
        3
    );

    std::fs::remove_file(metadata_path).unwrap();
    std::fs::remove_dir(directory).unwrap();
    std::fs::remove_file(library_path).unwrap();
    std::fs::remove_file(path).unwrap();
}

#[test]
fn phpstorm_expected_arguments_complete_direct_values_and_live_sets() {
    let library = r"<?php
namespace Data;
class Flags {
    public const READ = 1;
    public const WRITE = 2;
}
class Options {
    public function set(string $mode, int $flags) {}
}
class Child extends Options {}
function load(string $path, string $mode) {}
";
    let rules = r"<?php
namespace PHPSTORM_META;
use Data\Flags;
use Data\Options;
expectedArguments(\Data\load(), 1, argumentsSet('modes'), 'backup');
expectedArguments(Options::set(), 0, argumentsSet('modes'));
expectedArguments(Options::set(), 1, Flags::READ | Flags::WRITE);
";
    let registered = r"<?php
namespace PHPSTORM_META {
    registerArgumentsSet('modes', 'atomic', 'append', 'read-only');
}
";
    let text = r#"<?php
namespace Client;
use function Data\load as openFile;
use Data\Child;
use Data\Flags;
function inspect(Child $options) {
    openFile('path', 'atXX');
    openFile(mode: "apXX", path: 'path');
    openFile('paXX', 'append');
    openFile('path', ['apXX']);
    $options->set('read-only', Flags::READ | Flags::WRXX);
    $options->set(mode: );
}
openFile('path', 'ato"#;
    let library_path = temp_file("expected-arguments-library.php", library);
    let path = temp_file("expected-arguments-consumer.php", text);
    let directory = path
        .with_file_name("expected-arguments")
        .join(".phpstorm.meta.php");
    std::fs::create_dir_all(&directory).unwrap();
    let rules_path = directory.join("rules.php");
    let sets_path = directory.join("sets.php");
    std::fs::write(&rules_path, rules).unwrap();
    std::fs::write(&sets_path, registered).unwrap();
    let uri = php_ls::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_ls::server::Server::new(connection, Default::default());
    for file in [&library_path, &rules_path, &sets_path] {
        server.index_from_disk(file);
    }
    server.open_document(path.clone(), 1, text.into());
    let lines = php_ls::document::LineIndex::new(text);
    let query = |server: &mut php_ls::server::Server, marker: &str| {
        let offset = text.find(marker).unwrap() + marker.len();
        let position = lines.position(text, offset);
        php_ls::protocol::handle_request(
            server,
            Request::new(
                1i32.into(),
                "textDocument/completion".into(),
                json!({"textDocument": {"uri": uri}, "position": position}),
            ),
        )
        .response_result
        .unwrap()["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["detail"] == "PhpStorm metadata")
            .cloned()
            .collect::<Vec<_>>()
    };

    for (marker, original, replacement) in [
        ("'at", "'atXX'", "'atomic'"),
        ("mode: \"ap", "\"apXX\"", "\"append\""),
        ("Flags::WR", "Flags::WRXX", r"\Data\Flags::WRITE"),
        ("'ato", "'ato", "'atomic'"),
    ] {
        let items = query(&mut server, marker);
        assert_eq!(items.len(), 1, "{marker}: {items:?}");
        let edit = &items[0]["textEdit"];
        let start = text.find(original).unwrap();
        assert_eq!(edit["range"]["start"], json!(lines.position(text, start)));
        assert_eq!(
            edit["range"]["end"],
            json!(lines.position(text, start + original.len()))
        );
        assert_eq!(edit["newText"], replacement);
    }
    assert!(query(&mut server, "'pa").is_empty());
    assert!(query(&mut server, "['ap").is_empty());

    let items = query(&mut server, "$options->set(mode: ");
    assert!(items.iter().any(|item| item["label"] == "'read-only'"));
    server.open_document(
        sets_path.clone(),
        1,
        registered.replace("read-only", "read-write"),
    );
    let items = query(&mut server, "$options->set(mode: ");
    assert!(items.iter().any(|item| item["label"] == "'read-write'"));
    assert!(!items.iter().any(|item| item["label"] == "'read-only'"));
    std::fs::remove_file(&sets_path).unwrap();
    server.close_document(&sets_path);
    assert!(query(&mut server, "$options->set(mode: ").is_empty());

    std::fs::remove_file(rules_path).unwrap();
    std::fs::remove_dir(&directory).unwrap();
    std::fs::remove_dir(directory.parent().unwrap()).unwrap();
    std::fs::remove_file(library_path).unwrap();
    std::fs::remove_file(path).unwrap();
}

#[test]
fn phpstorm_expected_return_values_complete_both_comparison_operands() {
    let library = r"<?php
namespace Data;
class Codes {
    public const ACCEPTED = 200;
    public const REJECTED = 403;
}
class Request {
    public function status(): int {}
}
class ChildRequest extends Request {}
function phase(): string {}
";
    let rules = r"<?php
namespace PHPSTORM_META;
use Data\Codes;
use Data\Request;
registerArgumentsSet('phases', 'started', 'stopped');
expectedReturnValues(\Data\phase(), argumentsSet('phases'));
expectedReturnValues(Request::status(), Codes::ACCEPTED, Codes::REJECTED);
";
    let text = r#"<?php
namespace Client;
use function Data\phase as currentPhase;
use Data\ChildRequest;
use Data\Codes;
function inspect(ChildRequest $request) {
    $ok = ($request->status()) === Codes::ACCXX;
    $ended = "stopXX" !== currentPhase();
    $compound = 1 + $request->status() === Codes::ACCUNKNOWN;
    $callable = currentPhase(...) === 'stoUNKNOWN';
    $unknown = unrelated() === 'startUNKNOWN';
    $comparison = ($request->status() >= Codes::REJXX) && $ended;
}
currentPhase() === 'sta"#;
    let library_path = temp_file("expected-returns-library.php", library);
    let path = temp_file("expected-returns-consumer.php", text);
    let directory = path.with_file_name("expected-returns");
    std::fs::create_dir_all(&directory).unwrap();
    let rules_path = directory.join(".phpstorm.meta.php");
    std::fs::write(&rules_path, rules).unwrap();
    let uri = php_ls::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_ls::server::Server::new(connection, Default::default());
    server.index_from_disk(&library_path);
    server.index_from_disk(&rules_path);
    server.open_document(path.clone(), 1, text.into());
    let lines = php_ls::document::LineIndex::new(text);
    let query = |server: &mut php_ls::server::Server, marker: &str| {
        let offset = text.find(marker).unwrap() + marker.len();
        let position = lines.position(text, offset);
        php_ls::protocol::handle_request(
            server,
            Request::new(
                1i32.into(),
                "textDocument/completion".into(),
                json!({"textDocument": {"uri": uri}, "position": position}),
            ),
        )
        .response_result
        .unwrap()["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["detail"] == "PhpStorm metadata")
            .cloned()
            .collect::<Vec<_>>()
    };

    for (marker, original, replacement) in [
        ("Codes::ACC", "Codes::ACCXX", r"\Data\Codes::ACCEPTED"),
        ("\"stop", "\"stopXX\"", "\"stopped\""),
        ("Codes::REJ", "Codes::REJXX", r"\Data\Codes::REJECTED"),
        ("currentPhase() === 'sta", "'sta", "'started'"),
    ] {
        let items = query(&mut server, marker);
        assert_eq!(items.len(), 1, "{marker}: {items:?}");
        let edit = &items[0]["textEdit"];
        let marker_start = text.find(marker).unwrap();
        let start = marker_start + text[marker_start..].find(original).unwrap();
        assert_eq!(&text[start..start + original.len()], original);
        assert_eq!(edit["range"]["start"], json!(lines.position(text, start)));
        assert_eq!(
            edit["range"]["end"],
            json!(lines.position(text, start + original.len()))
        );
        assert_eq!(edit["newText"], replacement);
    }
    for marker in [
        "+ $request->status() === Codes::ACC",
        "currentPhase(...) === 'sto",
        "unrelated() === 'start",
    ] {
        assert!(query(&mut server, marker).is_empty(), "{marker}");
    }

    server.open_document(
        rules_path.clone(),
        1,
        rules.replace("'started'", "'standby'"),
    );
    let items = query(&mut server, "currentPhase() === 'sta");
    assert_eq!(items[0]["textEdit"]["newText"], "'standby'");
    std::fs::remove_file(&rules_path).unwrap();
    server.close_document(&rules_path);
    assert!(query(&mut server, "currentPhase() === 'sta").is_empty());
    std::fs::remove_dir(directory).unwrap();
    std::fs::remove_file(library_path).unwrap();
    std::fs::remove_file(path).unwrap();
}

#[test]
fn phpstorm_exit_points_mark_only_proven_unreachable_code() {
    let library = r"<?php
namespace Data;
class Reason { public const FATAL = 'fatal'; }
class Handler { public function finish(string $context, string $reason): void {} }
class ChildHandler extends Handler {}
function finish(string $reason): void {}
function stop(): void {}
function throws(): never { throw new \Exception(); }
";
    let rules = r"<?php
namespace PHPSTORM_META;
use Data\Reason;
exitPoint(\Data\finish(Reason::FATAL));
exitPoint(\Data\Handler::finish('job', Reason::FATAL));
exitPoint(\Data\stop());
";
    let text = r"<?php
namespace App;
use function Data\finish as finishJob;
use Data\{ChildHandler, Reason};
function matched() {
    finishJob(reason: Reason::FATAL);
    echo 'after matched function';
}
function mismatched($reason) {
    finishJob('ok');
    finishJob($reason);
    echo 'after mismatched function';
}
function method(ChildHandler $handler) {
    $handler->finish(reason: 'fatal', context: 'job');
    echo 'after matched method';
}
function maybe(?ChildHandler $handler, bool $flag) {
    if ($flag) { \Data\stop(); }
    $flag && \Data\stop();
    $handler?->finish('job', 'fatal');
    echo 'after optional exits';
}
function branches(bool $flag) {
    if ($flag) { \Data\stop(); } else { \Data\throws(); }
    echo 'after both exits';
}
function insideLoop(bool $flag) {
    while ($flag) {
        \Data\stop();
        echo 'inside loop';
    }
    echo 'outside loop';
}
function knownCallable() {
    $stop = \Data\stop(...);
    $stop();
    echo 'after invoking callable';
}
function nativeNever() {
    \Data\throws();
    echo 'after native never';
}
function conditionalNever(bool $flag) {
    $stop = $flag ? \Data\throws(...) : fn (): never => throw new \Exception();
    $stop();
    echo 'after conditional never';
}
function conditionalReturn(bool $flag) {
    $stop = $flag ? \Data\throws(...) : fn (): int => 1;
    $stop();
    echo 'after conditional return';
}
";
    let library_path = temp_file("exit-point-library.php", library);
    let path = temp_file("exit-point-consumer.php", text);
    let directory = path.with_file_name("exit-point-rules");
    std::fs::create_dir_all(&directory).unwrap();
    let rules_path = directory.join(".phpstorm.meta.php");
    std::fs::write(&rules_path, rules).unwrap();
    let uri = php_ls::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut config = php_ls::config::Config::default();
    config.diagnostics.unreachable_code = true;
    let mut server = php_ls::server::Server::new(connection, config);
    server.index_from_disk(&library_path);
    server.index_from_disk(&rules_path);
    server.open_document(path.clone(), 1, text.into());
    let lines = php_ls::document::LineIndex::new(text);
    let query = |server: &mut php_ls::server::Server| {
        let result = php_ls::protocol::handle_request(
            server,
            Request::new(
                1i32.into(),
                "textDocument/diagnostic".into(),
                json!({"textDocument": {"uri": uri}}),
            ),
        )
        .response_result
        .unwrap();
        result["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| {
                assert_eq!(item["code"], "unreachable-code");
                assert_eq!(item["tags"], json!([1]));
                item["range"]["start"].clone()
            })
            .collect::<Vec<_>>()
    };
    let expected = |markers: &[&str]| {
        markers
            .iter()
            .map(|marker| json!(lines.position(text, text.find(marker).unwrap())))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        query(&mut server),
        expected(&[
            "echo 'after matched function'",
            "echo 'after matched method'",
            "echo 'after both exits'",
            "echo 'inside loop'",
            "echo 'after invoking callable'",
            "echo 'after native never'",
            "echo 'after conditional never'",
        ])
    );

    server.open_document(
        rules_path.clone(),
        1,
        rules.replace("Reason::FATAL", "'other'"),
    );
    assert_eq!(
        query(&mut server),
        expected(&[
            "echo 'after both exits'",
            "echo 'inside loop'",
            "echo 'after invoking callable'",
            "echo 'after native never'",
            "echo 'after conditional never'",
        ])
    );
    std::fs::remove_file(&rules_path).unwrap();
    server.close_document(&rules_path);
    assert_eq!(
        query(&mut server),
        expected(&[
            "echo 'after native never'",
            "echo 'after conditional never'"
        ])
    );

    std::fs::remove_dir(directory).unwrap();
    std::fs::remove_file(library_path).unwrap();
    std::fs::remove_file(path).unwrap();
}

#[test]
fn native_return_diagnostics_prove_disjoint_types_and_keep_php_coercion() {
    let library = r"<?php
namespace Data;
class Payload {}
class Other {}
/**
 * @template T
 * @param T $value
 * @return T
 */
function identity(mixed $value): mixed { return $value; }
function other(): Other { return new Other(); }
";
    let strict = r"<?php
declare(strict_types=1);
namespace App;
use Data\Payload;
function badCall(): Payload { return \Data\other(); }
function validGeneric(): Payload { return \Data\identity(new Payload()); }
function badString(): int { return '007'; }
function badUnion(bool $flag): int { return $flag ? [] : null; }
function uncertainUnion(bool $flag): int { return $flag ? [] : 7; }
function nullable(): ?Payload { return null; }
function missing(): mixed { return /* missing */; }
function voidValue(): void { return 91; }
function prohibited(): never { return throw new \Exception('explicit never'); }
function generator(): \Generator { yield 1; return 'generator result'; }
function order(int $a, int $b): int { return $a <=> $b; }
function arrays(array $a, array $b): array { return $a + $b; }
function strings(string $a, string $b): string { return $a ^ $b; }
class Example {
    function own(): self { return new Payload(/* method */); }
}
$closure = function (): Payload { return 'closure result'; };
$arrow = fn (): int => 'arrow result';
$arrowNever = fn (): never => throw new \Exception('arrow never');
$nested = function (): int { $inner = function () { return []; }; return 8; };
";
    let weak = r"<?php
function numeric(): int { return '123'; }
function decimal(string $value): float { return $value; }
function invalid(): int { return ('not numeric'); }
function asText(object $value): string { return $value; }
";
    let library_path = temp_file("return-diagnostics-library.php", library);
    let strict_path = temp_file("return-diagnostics-strict.php", strict);
    let weak_path = temp_file("return-diagnostics-weak.php", weak);
    let (connection, _client) = Connection::memory();
    let (mut server, strict_uri) = (
        php_ls::server::Server::new(connection, Default::default()),
        php_ls::uri::from_path(&strict_path).unwrap(),
    );
    server.index_from_disk(&library_path);
    server.open_document(strict_path.clone(), 1, strict.into());
    server.open_document(weak_path.clone(), 1, weak.into());
    let query = |server: &mut php_ls::server::Server, uri: &lsp_types::Uri| {
        php_ls::protocol::handle_request(
            server,
            Request::new(
                1i32.into(),
                "textDocument/diagnostic".into(),
                json!({"textDocument": {"uri": uri}}),
            ),
        )
        .response_result
        .unwrap()["items"]
            .as_array()
            .unwrap()
            .clone()
    };
    assert!(query(&mut server, &strict_uri).is_empty());
    server.config.diagnostics.return_types = true;
    let assert_sites = |items: Vec<serde_json::Value>, source: &str, expressions: &[&str]| {
        let lines = php_ls::document::LineIndex::new(source);
        let expected: Vec<_> = expressions
            .iter()
            .map(|expression| {
                let start = source.find(expression).unwrap();
                json!(lsp_types::Range::new(
                    lines.position(source, start),
                    lines.position(source, start + expression.len()),
                ))
            })
            .collect();
        let actual: Vec<_> = items
            .iter()
            .map(|item| {
                assert_eq!(item["code"], "return-type");
                item["range"].clone()
            })
            .collect();
        assert_eq!(actual, expected, "{items:?}");
    };
    assert_sites(
        query(&mut server, &strict_uri),
        strict,
        &[
            r"\Data\other()",
            "'007'",
            "$flag ? [] : null",
            "return /* missing */;",
            "91",
            r"throw new \Exception('explicit never')",
            "new Payload(/* method */)",
            "'closure result'",
            "'arrow result'",
        ],
    );
    let weak_uri = php_ls::uri::from_path(&weak_path).unwrap();
    assert_sites(query(&mut server, &weak_uri), weak, &["('not numeric')"]);

    for path in [library_path, strict_path, weak_path] {
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn implicit_return_diagnostics_follow_control_flow_and_live_exit_contracts() {
    let library = r"<?php
namespace Data;
function stop(): never { throw new \Exception(); }
function finish(string $reason): void {}
function consume(mixed $value): void {}
";
    let rules = r"<?php
namespace PHPSTORM_META;
exitPoint(\Data\finish('fatal'));
";
    let text = r"<?php
namespace App;
use function Data\{stop, finish, consume};
function emptyNullable(): ?int { /* nullable */ }
function emptyMixed(): mixed { /* mixed */ }
function emptyNever(): never { /* never */ }
function voidOkay(): void { /* void */ }
function branch(bool $flag): int { if ($flag) { return 1; } /* branch */ }
function full(bool $flag): int { if ($flag) { return 1; } else { return 2; } /* full */ }
function neverCall(): int { stop(); /* native never */ }
function metadataCall(): int { finish(reason: 'fatal'); /* metadata */ }
function otherCall(): int { finish('normal'); /* non-matching */ }
function unknownCall(): int { external(); /* unknown */ }
function nestedCall(): int { consume(stop()); /* argument */ }
function infinite(): int { while (true) {} /* infinite */ }
function loopBreak(bool $flag): int { while (true) { if ($flag) break; } /* break */ }
function noDefault(int $x): int { switch ($x) { case 1: return 1; } /* switch */ }
function exhaustive(int $x): int { switch ($x) { case 1: return 1; default: return 2; } /* default */ }
function caught(): int { try { throw new \Exception(); } catch (\Exception $e) {} /* catch */ }
function finalReturn(): int { try {} finally { return 1; } /* finally returns */ }
function finalStop(): int { try {} finally { stop(); } /* finally stops */ }
function generator(): \Generator { yield 1; /* generator */ }
$closure = function (): int { /* closure */ };
class Box { public function value(): int { /* method */ } }
";
    let library_path = temp_file("implicit-returns-library.php", library);
    let path = temp_file("implicit-returns-consumer.php", text);
    let directory = path.with_file_name("implicit-returns-rules");
    std::fs::create_dir_all(&directory).unwrap();
    let rules_path = directory.join(".phpstorm.meta.php");
    std::fs::write(&rules_path, rules).unwrap();
    let uri = php_ls::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut config = php_ls::config::Config::default();
    config.diagnostics.return_types = true;
    let mut server = php_ls::server::Server::new(connection, config);
    server.index_from_disk(&library_path);
    server.index_from_disk(&rules_path);
    server.open_document(path.clone(), 1, text.into());
    let lines = php_ls::document::LineIndex::new(text);
    let query = |server: &mut php_ls::server::Server| {
        let response = php_ls::protocol::handle_request(
            server,
            Request::new(
                1i32.into(),
                "textDocument/diagnostic".into(),
                json!({"textDocument": {"uri": uri}}),
            ),
        )
        .response_result
        .unwrap();
        response["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| {
                assert_eq!(item["code"], "return-type");
                assert!(item["message"].as_str().unwrap().contains("may reach"));
                item["range"].clone()
            })
            .collect::<Vec<_>>()
    };
    let range = |marker: &str| {
        let at = text.find(marker).unwrap() + marker.len() - 1;
        json!(lsp_types::Range::new(
            lines.position(text, at),
            lines.position(text, at + 1)
        ))
    };
    let expected = [
        "/* nullable */ }",
        "/* mixed */ }",
        "/* never */ }",
        "/* branch */ }",
        "/* non-matching */ }",
        "/* break */ }",
        "/* switch */ }",
        "/* catch */ }",
        "/* closure */ }",
        "/* method */ }",
    ];
    let mut wanted: Vec<_> = expected.iter().map(|marker| range(marker)).collect();
    assert_eq!(query(&mut server), wanted);

    std::fs::remove_file(&rules_path).unwrap();
    server.index_from_disk(&rules_path);
    wanted.insert(4, range("/* metadata */ }"));
    assert_eq!(query(&mut server), wanted);
    std::fs::remove_dir(directory).unwrap();
    std::fs::remove_file(library_path).unwrap();
    std::fs::remove_file(path).unwrap();
}

#[test]
fn phpdoc_type_diagnostics_distinguish_conflicts_from_refinements() {
    let library = r"<?php
namespace Library;
class Record {}
class DetailedRecord extends Record {}
class Other {}
interface Marker {}
";
    let text = r#"<?php
namespace Project;
use Library\{Record, DetailedRecord, Marker, Other};

/**
 * @param string $size
 * @param int|string $identifier
 * @phpstan-return list<Record>
 */
#[\Deprecated]
function incompatible(int $size, int $identifier): Record {}
/** @param positive-int $size */
function refined(int $size): void {}
/** @param int|null $size */
function implicitNullable(int $size = null): void {}
/** @param list<DetailedRecord> $records */
function collect(Record ...$records): void {}
/** @return DetailedRecord */
function derived(): Record {}
/** @return Other */
function wrongClass(): Record {}
/** @psalm-return 'some label' */
function wrongLiteral(): int {}
/** @return ProjectAlias */
function unresolved(): Record {}
/** @return callable(int): string */
function callback(): callable {}
/** @return ($flag is true ? Record : Other) */
function conditional(bool $flag): Record {}
/** @return ($flag is true ? string : int) */
function impossibleConditional(bool $flag): Record {}
/** @template T of Record */
class Box {
    /** @var string $count */
    public int $count;
    /** @var array{entry: DetailedRecord} */
    public array $shape;
    /** @return T */
    function validTemplate(): Record {}
    /** @return T impossible */
    function badTemplate(): int {}
    /** @template T of int
     *  @param T $value
     */
    function shadowTemplate(int $value): void {}
}
class Child extends Record implements Marker {
    /** @return parent */
    function getParent(): Record {}
    /** @return $this */
    function fluent(): self {}
}
"#;
    let library_path = temp_file("phpdoc-diagnostics-library.php", library);
    let path = temp_file("phpdoc-diagnostics-consumer.php", text);
    let uri = php_ls::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_ls::server::Server::new(connection, Default::default());
    server.index_from_disk(&library_path);
    server.open_document(path.clone(), 1, text.into());
    let query = |server: &mut php_ls::server::Server| {
        php_ls::protocol::handle_request(
            server,
            Request::new(
                1i32.into(),
                "textDocument/diagnostic".into(),
                json!({"textDocument": {"uri": uri}}),
            ),
        )
        .response_result
        .unwrap()["items"]
            .as_array()
            .unwrap()
            .clone()
    };
    assert!(query(&mut server).is_empty());
    server.config.diagnostics.phpdoc_types = true;
    let lines = php_ls::document::LineIndex::new(text);
    let expected = [
        ("@param string $size", "@param ", "string"),
        ("@param int|string $identifier", "@param ", "int|string"),
        (
            "@phpstan-return list<Record>",
            "@phpstan-return ",
            "list<Record>",
        ),
        ("@return Other", "@return ", "Other"),
        (
            "@psalm-return 'some label'",
            "@psalm-return ",
            "'some label'",
        ),
        (
            "@return ($flag is true ? string : int)",
            "@return ",
            "($flag is true ? string : int)",
        ),
        ("@var string $count", "@var ", "string"),
        ("@return T impossible", "@return ", "T"),
    ];
    let items = query(&mut server);
    assert_eq!(items.len(), expected.len(), "{items:?}");
    for (item, (marker, prefix, ty)) in items.iter().zip(expected) {
        let start = text.find(marker).unwrap() + prefix.len();
        assert_eq!(item["code"], "phpdoc-type");
        assert_eq!(
            item["range"],
            json!(lsp_types::Range::new(
                lines.position(text, start),
                lines.position(text, start + ty.len()),
            )),
            "{marker}: {item}"
        );
    }

    server.open_document(
        library_path.clone(),
        1,
        library.replace("class Other {}", "class Other extends Record {}"),
    );
    let items = query(&mut server);
    assert_eq!(items.len(), expected.len() - 1, "{items:?}");

    std::fs::remove_file(library_path).unwrap();
    std::fs::remove_file(path).unwrap();
}

#[test]
fn workspace_diagnostics_yield_to_queued_requests_and_can_be_cancelled() {
    use std::time::Duration;

    let root = std::env::temp_dir().join(format!(
        "php-ls-workspace-diagnostic-queue-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("broken.php");
    std::fs::write(&path, "<?php function broken( {").unwrap();
    for number in 0..65 {
        std::fs::write(root.join(format!("clean{number:02}.php")), "<?php\n").unwrap();
    }
    let uri = |path: &std::path::Path| php_ls::uri::from_path(path).unwrap();
    let (server, client) = Connection::memory();
    let send = |id: i32, method: &str, params| {
        client
            .sender
            .send(Request::new(id.into(), method.to_owned(), params).into())
            .unwrap();
    };
    send(
        1,
        "initialize",
        json!({
            "capabilities": {"textDocument": {"diagnostic": {}}},
            "workspaceFolders": [{"uri": uri(&root), "name": "diagnostics"}],
            "initializationOptions": {"diagnostics": {"undefinedVariable": true}},
        }),
    );
    client.sender.send(notification("initialized")).unwrap();
    send(2, "workspace/diagnostic", json!({"previousResultIds": []}));
    send(3, "workspace/symbol", json!({"query": "broken"}));
    client
        .sender
        .send(Notification::new("$/cancelRequest".into(), json!({"id": 2})).into())
        .unwrap();
    let handle = std::thread::spawn(move || php_ls::run(server));
    let next_response = || loop {
        let message = client
            .receiver
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
        if let Message::Response(response) = message {
            break response;
        }
    };
    let initialized = next_response().response_result.unwrap();
    assert_eq!(
        initialized["capabilities"]["diagnosticProvider"]["workspaceDiagnostics"],
        true
    );
    let symbol = next_response();
    assert_eq!(symbol.id, RequestId::from(3));
    assert!(symbol.response_result.is_ok());
    let cancelled = next_response();
    assert_eq!(cancelled.id, RequestId::from(2));
    assert_eq!(
        cancelled.response_result.unwrap_err().code,
        ErrorCode::RequestCanceled as i32
    );
    send(
        4,
        "workspace/diagnostic",
        json!({"previousResultIds": [], "partialResultToken": "diagnostics"}),
    );
    let mut reports = Vec::new();
    loop {
        match client
            .receiver
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
        {
            Message::Notification(notification)
                if notification.params["token"] == "diagnostics" =>
            {
                reports.extend(
                    notification.params["value"]["items"]
                        .as_array()
                        .unwrap()
                        .clone(),
                );
            }
            Message::Response(response) => {
                assert_eq!(response.id, RequestId::from(4));
                reports.extend(
                    response.response_result.unwrap()["items"]
                        .as_array()
                        .unwrap()
                        .clone(),
                );
                break;
            }
            _ => {}
        }
    }
    assert_eq!(reports.len(), 66);
    assert_eq!(
        reports
            .iter()
            .filter_map(|report| report["uri"].as_str())
            .collect::<std::collections::HashSet<_>>()
            .len(),
        66
    );
    let broken = reports
        .iter()
        .find(|report| report["uri"] == uri(&path).as_str())
        .unwrap();
    assert_eq!(broken["items"][0]["severity"], 1);
    send(5, "shutdown", json!(null));
    assert!(next_response().response_result.is_ok());
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn workspace_diagnostics_cover_closed_files_and_track_previous_results() {
    let root = std::env::temp_dir().join(format!(
        "php-ls-workspace-diagnostics-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(root.join("vendor")).unwrap();
    let closed = root.join("closed.php");
    let broken = root.join("broken.php");
    let edited = root.join("edited.php");
    let vendor = root.join("vendor/dependency.php");
    let source = "<?php /* 😀 */ new Missing(); missing_function(); strlen('');";
    let paths = [
        (&closed, source),
        (&broken, "<?php function broken( {"),
        (&edited, "<?php new DiskOnly();"),
        (&vendor, "<?php function invalid( {"),
    ];
    let (connection, client) = Connection::memory();
    let mut server = php_ls::server::Server::new(connection, Default::default());
    for (path, text) in paths {
        std::fs::write(path, text).unwrap();
        server.index_from_disk(path);
    }
    server.open_document(edited.clone(), 7, "<?php class Buffer {}".into());
    // Cross the partial-result chunk limit with clean indexed files.
    for number in 0..65 {
        let path = root.join(format!("clean{number:02}.php"));
        std::fs::write(&path, "<?php\n").unwrap();
        server.index_from_disk(&path);
    }
    let uri = |path: &std::path::Path| php_ls::uri::from_path(path).unwrap();
    let query = |server: &mut php_ls::server::Server, params| {
        php_ls::protocol::handle_request(
            server,
            Request::new(1i32.into(), "workspace/diagnostic".into(), params),
        )
        .response_result
        .unwrap()
    };
    let first = query(
        &mut server,
        json!({
            "previousResultIds": [], "partialResultToken": "partial", "workDoneToken": "work",
        }),
    );
    let mut reports = first["items"].as_array().unwrap().clone();
    let mut progress = Vec::new();
    while let Ok(Message::Notification(notification)) = client.receiver.try_recv() {
        if notification.params["token"] == "partial" {
            reports.extend(
                notification.params["value"]["items"]
                    .as_array()
                    .unwrap()
                    .clone(),
            );
        } else {
            progress.push(
                notification.params["value"]["kind"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            );
        }
    }
    assert_eq!(reports.len(), 68);
    assert_eq!(progress, ["begin", "end"]);
    let find = |items: &[serde_json::Value], target: &std::path::Path| {
        items
            .iter()
            .find(|item| item["uri"] == uri(target).as_str())
            .unwrap()
            .clone()
    };
    assert!(
        reports
            .iter()
            .all(|item| item["uri"] != uri(&vendor).as_str())
    );
    assert_eq!(find(&reports, &broken)["items"][0]["severity"], 1);
    assert!(find(&reports, &broken)["version"].is_null());
    assert_eq!(find(&reports, &edited)["version"], 7);
    assert_eq!(find(&reports, &edited)["items"], json!([]));
    assert_eq!(find(&reports, &closed)["items"], json!([]));
    let ids = |items: &[serde_json::Value]| {
        items
            .iter()
            .map(|item| json!({"uri": item["uri"], "value": item["resultId"]}))
            .collect::<Vec<_>>()
    };

    server.config.diagnostics.undefined_class = true;
    server.config.diagnostics.undefined_function = true;
    let second = query(&mut server, json!({"previousResultIds": ids(&reports)}));
    let items = second["items"].as_array().unwrap();
    let missing = find(items, &closed);
    assert_eq!(missing["kind"], "full");
    assert_eq!(missing["items"][0]["range"]["start"]["character"], 19);
    assert_eq!(
        missing["items"][1]["message"],
        "Undefined function missing_function"
    );
    assert_eq!(find(items, &broken)["kind"], "unchanged");
    assert_eq!(find(items, &edited)["kind"], "unchanged");

    // Compare the compact index path with a check that requires a full parse.
    server.config.diagnostics.undefined_variable = true;
    let reparsed = query(&mut server, json!({"previousResultIds": ids(items)}));
    assert_eq!(
        find(reparsed["items"].as_array().unwrap(), &closed)["kind"],
        "unchanged"
    );
    server.config.diagnostics.undefined_variable = false;

    let document = php_ls::protocol::handle_request(
        &mut server,
        Request::new(
            2i32.into(),
            "textDocument/diagnostic".into(),
            json!({
                "textDocument": {"uri": uri(&closed)}, "previousResultId": missing["resultId"],
            }),
        ),
    )
    .response_result
    .unwrap();
    assert_eq!(document["kind"], "unchanged");
    let provider = root.join("provider.php");
    std::fs::write(
        &provider,
        "<?php class Missing {} function missing_function() {}",
    )
    .unwrap();
    server.index_from_disk(&provider);
    let third = query(&mut server, json!({"previousResultIds": ids(items)}));
    let clean = find(third["items"].as_array().unwrap(), &closed);
    assert_eq!(clean["kind"], "full");
    assert_eq!(clean["items"], json!([]));

    std::fs::remove_file(&broken).unwrap();
    php_ls::protocol::handle_notification(
        &mut server,
        Notification::new(
            "workspace/didChangeWatchedFiles".into(),
            json!({"changes": [{"uri": uri(&broken), "type": 3}]}),
        ),
    );
    let fourth = query(
        &mut server,
        json!({"previousResultIds": ids(third["items"].as_array().unwrap())}),
    );
    let removed = find(fourth["items"].as_array().unwrap(), &broken);
    assert_eq!(removed["kind"], "full");
    assert_eq!(removed["items"], json!([]));
    assert!(removed["resultId"].is_null());

    client
        .sender
        .send(Notification::new("$/cancelRequest".into(), json!({"id": 5})).into())
        .unwrap();
    let cancelled = php_ls::protocol::handle_request(
        &mut server,
        Request::new(
            5i32.into(),
            "workspace/diagnostic".into(),
            json!({"previousResultIds": []}),
        ),
    );
    assert_eq!(
        cancelled.response_result.unwrap_err().code,
        ErrorCode::RequestCanceled as i32
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn closed_document_and_workspace_reports_check_documented_returns() {
    let root = tempfile::tempdir().unwrap();
    let provider = root.path().join("schema.php");
    let schema = "<?php\n/** @phpstan-type Items array<int> */\nclass ReturnSchema {}\n";
    std::fs::write(&provider, schema).unwrap();
    let path = root.path().join("returns.php");
    std::fs::write(
        &path,
        "<?php\n/** @phpstan-import-type Items from ReturnSchema */\nclass Consumer {\n    /** @return Items */\n    function values(): array {\n        return ['bad'];\n    }\n}\n",
    )
    .unwrap();
    let uri = php_ls::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_ls::server::Server::new(connection, Default::default());
    server.index_from_disk(&provider);
    server.index_from_disk(&path);

    let request = |server: &mut php_ls::server::Server, method: &str, params| {
        php_ls::protocol::handle_request(server, Request::new(1.into(), method.into(), params))
            .response_result
            .unwrap()
    };
    let document = |server: &mut php_ls::server::Server| {
        request(
            server,
            "textDocument/diagnostic",
            json!({"textDocument": {"uri": uri}}),
        )
    };
    assert_eq!(document(&mut server)["items"], json!([]));

    server.config.diagnostics.return_types = true;
    let items = document(&mut server)["items"].clone();
    assert_eq!(items.as_array().unwrap().len(), 1, "{items}");
    assert_eq!(items[0]["code"], "phpdoc-return-type");
    assert_eq!(
        items[0]["range"],
        json!({
            "start": {"line": 5, "character": 15},
            "end": {"line": 5, "character": 22},
        })
    );
    let workspace = request(
        &mut server,
        "workspace/diagnostic",
        json!({"previousResultIds": []}),
    );
    let report = workspace["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["uri"] == uri.as_str())
        .expect("closed file report");
    assert_eq!(report["items"], items);

    std::fs::write(&provider, schema.replace("array<int>", "array<string>")).unwrap();
    server.index_from_disk(&provider);
    assert_eq!(document(&mut server)["items"], json!([]));
    let workspace = request(
        &mut server,
        "workspace/diagnostic",
        json!({"previousResultIds": []}),
    );
    let report = workspace["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["uri"] == uri.as_str())
        .expect("updated closed file report");
    assert_eq!(report["items"], json!([]));
}

#[test]
fn dependent_phpdoc_arguments_report_only_proven_key_and_value_conflicts() {
    let library = r#"<?php
namespace Contract;
class Alpha {}
class Beta {}
/**
 * @template T of array
 * @template K of key-of<T>
 * @param T $values
 * @param K $key
 * @param T[K] $value
 */
function put(array $values, string $key, mixed $value): void {}
/** @param array{only: Alpha}['only'] $value */
function direct(mixed $value): void {}
/** @return array{left: Alpha, ...} */
function openValues(): array { return ['left' => new Alpha()]; }
/** @template T of array */
class Store {
    /**
     * @template K of key-of<T>
     * @param K $key
     * @param T[K] $value
     */
    function put(mixed $value, string $key = 'left'): void {}
}
/** @extends Store<array{left: Alpha, right: Beta}> */
class FixedStore extends Store {}
"#;
    let source = r#"<?php
namespace Client;
use Contract\{Alpha, Beta, FixedStore};
use function Contract\{put, direct, openValues};
function inspect(string $unknown, bool $flag): void {
    $row = ['left' => new Alpha(), 'right' => new Beta()];
    put(values: $row, key: 'absent', value: new Beta());
    put(value: new Beta(), key: 'left', values: $row);
    put($row, 'left', new Alpha());
    put($row, $flag ? 'left' : 'right', new Beta());
    put($row, $flag ? 'left' : 'missing', new Alpha());
    put($row, $unknown, new Beta());
    put(openValues(), 'unlisted', new Beta());
    $store = new FixedStore();
    $store->put(value: new Beta());
    $store->put(new Alpha(), 'nonexistent');
    direct(new Beta());
    direct(new Alpha());
}
"#;
    let provider = temp_file("dependent-diagnostics-provider.php", library);
    let path = temp_file("dependent-diagnostics-consumer.php", source);
    let uri = php_ls::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_ls::server::Server::new(connection, Default::default());
    server.index_from_disk(&provider);
    server.open_document(path.clone(), 1, source.into());
    let report = |server: &mut php_ls::server::Server| {
        php_ls::protocol::handle_request(
            server,
            Request::new(
                1i32.into(),
                "textDocument/diagnostic".into(),
                json!({"textDocument": {"uri": uri}}),
            ),
        )
        .response_result
        .unwrap()
    };
    assert_eq!(report(&mut server)["items"], json!([]));
    server.config.diagnostics.type_errors = true;
    let result = report(&mut server);
    let items = result["items"].as_array().unwrap();
    let expected = [
        (
            "key: 'absent'",
            "key: 'absent'",
            "expects \"left\"|\"right\", \"absent\" given",
        ),
        (
            "put(value: new Beta(), key",
            "value: new Beta()",
            "expects Contract\\Alpha, Contract\\Beta given",
        ),
        (
            "$store->put(value: new Beta()",
            "value: new Beta()",
            "expects Contract\\Alpha, Contract\\Beta given",
        ),
        (
            "'nonexistent'",
            "'nonexistent'",
            "expects \"left\"|\"right\", \"nonexistent\" given",
        ),
        (
            "direct(new Beta()",
            "new Beta()",
            "expects Contract\\Alpha, Contract\\Beta given",
        ),
    ];
    assert_eq!(items.len(), expected.len(), "{items:?}");
    let lines = php_ls::document::LineIndex::new(source);
    for (marker, argument, message) in expected {
        let offset = source.find(marker).unwrap() + marker.find(argument).unwrap();
        let range = json!(lsp_types::Range::new(
            lines.position(source, offset),
            lines.position(source, offset + argument.len()),
        ));
        let item = items
            .iter()
            .find(|item| item["range"] == range)
            .unwrap_or_else(|| panic!("Missing {marker}: {items:?}"));
        assert_eq!(item["code"], "phpdoc-dependent-argument", "{item}");
        assert!(
            item["message"].as_str().unwrap().contains(message),
            "{item}"
        );
    }
    std::fs::remove_file(provider).unwrap();
    std::fs::remove_file(path).unwrap();
}

#[test]
fn dependent_phpdoc_keys_specialize_generic_calls() {
    let library = r#"<?php
namespace Dependent;
class Alpha { function alpha(): void {} }
class Beta { function beta(): void {} }
/**
 * @template T of array<array-key, mixed>
 * @template K of key-of<T>
 * @param T $values
 * @param K $key
 * @return T[K]
 */
function field(array $values, int|string $key = -2): mixed { return $values[$key]; }
/** @return key-of<array{left: Alpha, -2: Beta}> */
function select(): int|string { return 'left'; }
/** @return array<string, Alpha>['left'] */
function homogeneous(): mixed { return new Alpha(); }
/** @return array<string, Alpha>[5] */
function outsideDomain(): mixed { return null; }
/** @template T of array */
class Reader {
    /**
     * @template K of key-of<T>
     * @param K $key
     * @return T[K]['value']|null
     */
    function read(string $key): ?object { return null; }
}
/** @extends Reader<array{entry: array{value: Beta}}> */
class FixedReader extends Reader {}
"#;
    let source = r#"<?php
namespace Client;
use Dependent\{Alpha, Beta, FixedReader};
use function Dependent\{field, select, homogeneous, outsideDomain};
$values = ['left' => new Alpha(), -2 => new Beta()];
$literal = field($values, -2);
$literal->beta();
$default = field($values);
$default->beta();
$union = field(values: $values, key: select());
$union;
$nested = (new FixedReader())->read('entry');
$nested?->beta();
$generic = homogeneous();
$generic->alpha();
$invalid = field($values, 'absent');
$invalid;
$invalidDomain = outsideDomain();
$invalidDomain;
"#;
    let provider = temp_file("dependent-phpdoc-provider.php", library);
    let path = temp_file("dependent-phpdoc-consumer.php", source);
    let provider_uri = php_ls::uri::from_path(&provider).unwrap();
    let uri = php_ls::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_ls::server::Server::new(connection, Default::default());
    server.index_from_disk(&provider);
    server.open_document(path.clone(), 1, source.into());
    let lines = php_ls::document::LineIndex::new(source);
    let mut query = |method: &str, marker: &str, within: usize| {
        let offset = source.find(marker).unwrap() + within;
        php_ls::protocol::handle_request(
            &mut server,
            Request::new(
                1i32.into(),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": lines.position(source, offset)}),
            ),
        )
        .response_result
        .unwrap()
    };
    for (marker, offset, expected_line) in [
        ("$literal->beta()", "$literal->b".len(), 3),
        ("$default->beta()", "$default->b".len(), 3),
        ("$nested?->beta()", "$nested?->b".len(), 3),
        ("$generic->alpha()", "$generic->a".len(), 2),
    ] {
        let result = query("definition", marker, offset);
        assert_eq!(result["uri"], provider_uri.as_str(), "{marker}: {result}");
        assert_eq!(
            result["range"]["start"]["line"], expected_line,
            "{marker}: {result}"
        );
    }
    let union = query("typeDefinition", "$union;", 2);
    let mut union_lines = union
        .as_array()
        .unwrap()
        .iter()
        .map(|target| target["range"]["start"]["line"].as_u64().unwrap())
        .collect::<Vec<_>>();
    union_lines.sort_unstable();
    assert_eq!(union_lines, [2, 3], "{union}");
    assert!(query("typeDefinition", "$invalid;", 2).is_null());
    assert!(query("typeDefinition", "$invalidDomain;", 2).is_null());
    std::fs::remove_file(provider).unwrap();
    std::fs::remove_file(path).unwrap();
}

#[test]
fn literal_keys_survive_bindings_phpdoc_and_callbacks() {
    let library = r#"<?php
namespace Lookup;
class Primary { public function primary(): void {} }
class Secondary {}
class Other {}
/**
 * @template T
 * @param callable(array{'it\'s': Primary, -2: Secondary, '08': Other}, 'it\'s'|-2): T $read
 * @return T
 */
function select(callable $read) { return $read([], -2); }
"#;
    let source = r#"<?php
namespace Client;
use function Lookup\select;
/**
 * @param array{'it\'s': \Lookup\Primary, -2: \Lookup\Secondary, '08': \Lookup\Other} $row
 * @param 'it\'s'|-2 $documentedKey
 */
function inspect(array $row, string|int $documentedKey, bool $flag): void {
    $key = 'it\'s';
    $alias = $key;
    $local = $row[$alias];
    $local->primary();
    if ($flag) {
        $key = -2;
    }
    $joined = $row[$key];
    $joined;
    $documented = $row[$documentedKey];
    $documented;
    $callback = select(fn($row, $key) => $row[$key]);
    $callback;
    $numericString = '08';
    $leadingZero = $row[$numericString];
    $leadingZero;
    $key = (string) $flag;
    $unknown = $row[$key];
    $unknown;
}
"#;
    let provider = temp_file("literal-keys-provider.php", library);
    let path = temp_file("literal-keys-consumer.php", source);
    let uri = php_ls::uri::from_path(&path).unwrap();
    let provider_uri = php_ls::uri::from_path(&provider).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_ls::server::Server::new(connection, Default::default());
    server.index_from_disk(&provider);
    server.open_document(path.clone(), 1, source.into());
    let lines = php_ls::document::LineIndex::new(source);
    let mut query = |method: &str, marker: &str, within: usize| {
        let offset = source.find(marker).unwrap() + within;
        php_ls::protocol::handle_request(
            &mut server,
            Request::new(
                1i32.into(),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": lines.position(source, offset)}),
            ),
        )
        .response_result
        .unwrap()
    };
    let definition = query("definition", "$local->primary()", "$local->p".len());
    assert_eq!(definition["uri"], provider_uri.as_str(), "{definition}");
    assert_eq!(definition["range"]["start"]["line"], 2, "{definition}");
    for (marker, expected) in [
        ("$joined;", &[2, 3][..]),
        ("$documented;", &[2, 3][..]),
        ("$callback;", &[2, 3][..]),
        ("$leadingZero;", &[4][..]),
    ] {
        let result = query("typeDefinition", marker, 2);
        let targets = result
            .as_array()
            .map_or(std::slice::from_ref(&result), Vec::as_slice);
        let mut line_numbers = targets
            .iter()
            .map(|target| {
                assert_eq!(target["uri"], provider_uri.as_str(), "{marker}: {result}");
                target["range"]["start"]["line"].as_u64().unwrap()
            })
            .collect::<Vec<_>>();
        line_numbers.sort_unstable();
        assert_eq!(line_numbers, expected, "{marker}: {result}");
    }
    assert!(query("typeDefinition", "$unknown;", 2).is_null());
    std::fs::remove_file(provider).unwrap();
    std::fs::remove_file(path).unwrap();
}

#[test]
fn computed_array_shape_keys_drive_navigation_and_callback_returns() {
    let library = r#"<?php
namespace Shapes;
const ACTIVE = 'active';
class Field {
    public function finish(): void {}
}
class Other {
    public function alternate(): void {}
}
class Keys { public const PRIMARY = 'active'; }
class Holder {
    /** @return array{active: Field, backup: Other} */
    public function row(): array { return []; }
}
/**
 * @template T
 * @param callable(array{0: Field, 1: Field}, bool): T $callback
 * @return T
 */
function transform(callable $callback) { return $callback([], true); }
"#;
    let source = r#"<?php
namespace Client;
use const Shapes\ACTIVE as CHOSEN;
use Shapes\Keys;
use Shapes\Holder;
use function Shapes\transform;
function inspect(?Holder $holder, bool $primary): void {
    $key = CHOSEN;
    $fromConstant = $holder?->row()[$key];
    $fromConstant?->finish();
    $fromChoice = $holder?->row()[$primary ? Keys::PRIMARY : 'active'];
    $fromChoice?->finish();
    $fromMatch = $holder?->row()[match ($primary) { true => 'backup', false => 'active' }];
    $fromMatch;
    $missing = $holder?->row()[$primary ? 'active' : 'missing'];
    $missing;
    $mapped = transform(fn($row, $flag) => $row[$flag]);
    $mapped->finish();
}
"#;
    let provider = temp_file("shape-key-provider.php", library);
    let path = temp_file("shape-key-consumer.php", source);
    let uri = php_ls::uri::from_path(&path).unwrap();
    let provider_uri = php_ls::uri::from_path(&provider).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_ls::server::Server::new(connection, Default::default());
    server.index_from_disk(&provider);
    server.open_document(path.clone(), 1, source.into());
    let lines = php_ls::document::LineIndex::new(source);
    let query = |server: &mut php_ls::server::Server, method: &str, marker: &str, within| {
        let offset = source.find(marker).unwrap() + within;
        php_ls::protocol::handle_request(
            server,
            Request::new(
                1i32.into(),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": lines.position(source, offset)}),
            ),
        )
        .response_result
        .unwrap()
    };
    for (marker, prefix) in [
        ("$fromConstant?->finish", "$fromConstant?->"),
        ("$fromChoice?->finish", "$fromChoice?->"),
        ("$mapped->finish", "$mapped->"),
    ] {
        let result = query(&mut server, "definition", marker, prefix.len() + 1);
        assert_eq!(result["uri"], provider_uri.as_str(), "{marker}: {result}");
        assert_eq!(result["range"]["start"]["line"], 4, "{marker}: {result}");
    }
    let completion = query(
        &mut server,
        "completion",
        "$mapped->finish",
        "$mapped->fi".len(),
    );
    assert!(
        completion["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "finish")
    );
    let union = query(&mut server, "typeDefinition", "$fromMatch;", 2);
    let mut target_lines = union
        .as_array()
        .unwrap()
        .iter()
        .map(|target| target["range"]["start"]["line"].as_u64().unwrap())
        .collect::<Vec<_>>();
    target_lines.sort_unstable();
    assert_eq!(target_lines, [3, 6], "{union}");
    assert!(query(&mut server, "typeDefinition", "$missing;", 2).is_null());

    server.open_document(
        provider.clone(),
        1,
        library.replace("const ACTIVE = 'active';", "const ACTIVE = 'backup';"),
    );
    assert!(
        query(
            &mut server,
            "definition",
            "$fromConstant?->finish",
            "$fromConstant?->f".len()
        )
        .is_null()
    );
    std::fs::remove_file(provider).unwrap();
    std::fs::remove_file(path).unwrap();
}

#[test]
fn deprecation_reaches_diagnostics_and_completion_through_symbol_resolution() {
    let library = r#"<?php
namespace Api;
use Deprecated as Legacy;
#[Legacy(since: '2.0', message: 'Use fresh()')]
function retiredJob(): void {}
/** @deprecated Use NewRecord. */
class OldRecord {}
class Deprecated {}
#[Deprecated]
function currentJob(): void {}
class ParentApi {
    /** @deprecated Use fresh(). */
    public function retiredMethod(): void {}
    #[\Deprecated]
    public const OLD_MODE = 1;
}
class ChildApi extends ParentApi {}
class CurrentApi { public function retiredMethod(): void {} }
enum Status { #[\Deprecated] case Legacy; }
"#;
    let source = r#"<?php
namespace Consumer;
use function Api\retiredJob as oldJob;
use Api\ChildApi;
use Api\CurrentApi;
use Api\Status;
oldJob();
new \Api\OldRecord();
\Api\currentJob();
function check(ChildApi $child, ChildApi|CurrentApi $either): void {
    $child->retiredMethod();
    $either->retiredMethod();
    echo ChildApi::OLD_MODE;
    echo Status::Legacy->name;
}
openssl_free_key($key);
"#;
    let provider = temp_file("deprecation-provider.php", library);
    let path = temp_file("deprecation-consumer.php", source);
    let uri = php_ls::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_ls::server::Server::new(connection, Default::default());
    server.index_from_disk(&provider);
    server.open_document(path.clone(), 1, source.into());
    let request = |server: &mut php_ls::server::Server, method: &str, params| {
        php_ls::protocol::handle_request(server, Request::new(1i32.into(), method.into(), params))
            .response_result
            .unwrap()
    };
    let diagnostics = |server: &mut php_ls::server::Server| {
        request(
            server,
            "textDocument/diagnostic",
            json!({"textDocument": {"uri": uri}}),
        )
    };
    assert_eq!(diagnostics(&mut server)["items"], json!([]));
    let lines = php_ls::document::LineIndex::new(source);
    for (marker, label) in [
        ("new \\Api\\OldRec", "Api\\OldRecord"),
        ("$child->retiredMet", "retiredMethod"),
        ("ChildApi::OLD_MO", "OLD_MODE"),
        ("Status::Leg", "Legacy"),
        ("openssl_free_ke", "openssl_free_key"),
    ] {
        let offset = source.find(marker).unwrap() + marker.len();
        let completion = request(
            &mut server,
            "textDocument/completion",
            json!({"textDocument": {"uri": uri}, "position": lines.position(source, offset)}),
        );
        let item = completion["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["label"] == label)
            .unwrap_or_else(|| panic!("Missing {label}: {completion}"));
        assert_eq!(item["tags"], json!([1]), "{item}");
    }
    server.config.diagnostics.deprecated_symbols = true;
    let report = diagnostics(&mut server);
    let items = report["items"].as_array().unwrap();
    let expected = [
        ("oldJob();", "oldJob", "since 2.0. Use fresh()"),
        ("\\Api\\OldRecord();", "\\Api\\OldRecord", "Use NewRecord."),
        ("retiredMethod();", "retiredMethod", "Use fresh()."),
        ("OLD_MODE;", "OLD_MODE", "is deprecated"),
        ("Legacy->name", "Legacy", "is deprecated"),
        ("openssl_free_key(", "openssl_free_key", "is deprecated"),
    ];
    assert_eq!(items.len(), expected.len(), "{items:?}");
    for (marker, token, detail) in expected {
        let offset = source.find(marker).unwrap();
        let range = json!(lsp_types::Range::new(
            lines.position(source, offset),
            lines.position(source, offset + token.len()),
        ));
        let item = items
            .iter()
            .find(|item| item["range"] == range)
            .unwrap_or_else(|| panic!("Missing {marker}: {items:?}"));
        assert_eq!(item["code"], "deprecated-symbol");
        assert_eq!(item["tags"], json!([2]));
        assert!(item["message"].as_str().unwrap().contains(detail), "{item}");
    }
    server.open_document(
        provider.clone(),
        1,
        library.replace("#[Legacy(since: '2.0', message: 'Use fresh()')]", ""),
    );
    assert_eq!(
        diagnostics(&mut server)["items"].as_array().unwrap().len(),
        expected.len() - 1
    );
    std::fs::remove_file(provider).unwrap();
    std::fs::remove_file(path).unwrap();
}

#[test]
fn dependencies_refresh_open_diagnostics_for_push_and_pull_clients() {
    use std::time::{Duration, Instant};

    for pull in [false, true] {
        let directory = std::env::temp_dir().join(format!(
            "php-ls-dependent-diagnostics-{}-{pull}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let consumer = directory.join("consumer.php");
        let provider = directory.join("provider.php");
        let source = "<?php new PublishedDependency(); finish(); echo 'done';";
        let dependency = "<?php class PublishedDependency {} function finish(): void {}";
        std::fs::write(&consumer, source).unwrap();
        let consumer_uri = php_ls::uri::from_path(&consumer).unwrap();
        let provider_uri = php_ls::uri::from_path(&provider).unwrap();
        let root_uri = php_ls::uri::from_path(&directory).unwrap();
        let (server, client) = Connection::memory();
        let handle = std::thread::spawn(move || php_ls::run(server));
        let send = |message| client.sender.send(message).unwrap();
        let next = |wanted: &dyn Fn(&Message) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let message = client
                    .receiver
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .expect("waiting for the next diagnostic message");
                if wanted(&message) {
                    break message;
                }
            }
        };
        let is_refresh = |message: &Message| matches!(message, Message::Request(request) if request.method == "workspace/diagnostic/refresh");
        let is_publish = |message: &Message| {
            matches!(message, Message::Notification(notification)
                if notification.method == "textDocument/publishDiagnostics"
                && notification.params["uri"] == consumer_uri.as_str())
        };

        let capabilities = if pull {
            json!({"textDocument":{"diagnostic":{}},"workspace":{"diagnostic":{"refreshSupport":true}}})
        } else {
            json!({"textDocument":{"publishDiagnostics":{"versionSupport":true}}})
        };
        send(Message::Request(Request::new(
            1.into(),
            "initialize".into(),
            json!({
                "capabilities": capabilities,
                "workspaceFolders": [{"uri": root_uri, "name":"refresh-test"}],
            }),
        )));
        let _ = recv_response(&client);
        send(notification("initialized"));
        next(&|message| {
            matches!(message, Message::Notification(notification)
            if notification.method == "window/logMessage"
            && notification.params["message"].as_str().is_some_and(|text| text.starts_with("php-ls: indexing complete")))
        });

        send(did_open(&consumer, source));
        if !pull {
            next(&is_publish);
        }
        let diagnostic_count = |id: i32| -> usize {
            if pull {
                send(Message::Request(Request::new(
                    id.into(),
                    "textDocument/diagnostic".into(),
                    json!({
                        "textDocument": {"uri":consumer_uri},
                    }),
                )));
                let Message::Response(response) = next(&|message| {
                    matches!(message,
                    Message::Response(response) if response.id == id.into())
                }) else {
                    unreachable!()
                };
                response.response_result.unwrap()["items"]
                    .as_array()
                    .unwrap()
                    .len()
            } else {
                let Message::Notification(notification) = next(&is_publish) else {
                    unreachable!()
                };
                assert_eq!(notification.params["version"], 1);
                notification.params["diagnostics"].as_array().unwrap().len()
            }
        };
        let refresh = || {
            let Message::Request(request) = next(&is_refresh) else {
                unreachable!()
            };
            request.id
        };

        send(Message::Notification(Notification::new(
            "workspace/didChangeConfiguration".into(),
            json!({"settings":{"diagnostics":{"undefinedClass":true,"unreachableCode":true}}}),
        )));
        if pull {
            send(lsp_server::Response::new_ok(refresh(), ()).into());
        }
        assert_eq!(diagnostic_count(2), 1);

        let watched = |kind| {
            send(Message::Notification(Notification::new(
                "workspace/didChangeWatchedFiles".into(),
                json!({"changes": [{"uri":provider_uri, "type":kind}]}),
            )))
        };
        std::fs::write(&provider, dependency).unwrap();
        watched(1);
        let outstanding = pull.then(&refresh);
        assert_eq!(diagnostic_count(3), 0);

        std::fs::remove_file(&provider).unwrap();
        watched(3);
        if let Some(outstanding) = outstanding {
            assert!(
                client
                    .receiver
                    .recv_timeout(Duration::from_millis(150))
                    .is_err()
            );
            send(lsp_server::Response::new_ok(outstanding, ()).into());
            send(lsp_server::Response::new_ok(refresh(), ()).into());
        }
        assert_eq!(diagnostic_count(4), 1);

        // A declaration visible only in an unsaved buffer also changes
        // the diagnostics of the already-open consumer.
        send(did_open(&provider, dependency));
        if pull {
            send(lsp_server::Response::new_ok(refresh(), ()).into());
        }
        assert_eq!(diagnostic_count(5), 0);

        let metadata = directory.join(".phpstorm.meta.php");
        send(did_open(
            &metadata,
            r"<?php namespace PHPSTORM_META; exitPoint(\finish());",
        ));
        if pull {
            send(lsp_server::Response::new_ok(refresh(), ()).into());
        }
        assert_eq!(diagnostic_count(6), 1);
        send(Message::Notification(Notification::new(
            "textDocument/didChange".into(),
            json!({
                "textDocument": {"uri": php_ls::uri::from_path(&metadata).unwrap(), "version": 2},
                "contentChanges": [{"text": "<?php namespace PHPSTORM_META;"}],
            }),
        )));
        if pull {
            send(lsp_server::Response::new_ok(refresh(), ()).into());
        }
        assert_eq!(diagnostic_count(7), 0);

        send(request(8, "shutdown"));
        next(&|message| matches!(message, Message::Response(response) if response.id == 8.into()));
        send(notification("exit"));
        assert!(handle.join().unwrap().is_ok());
        std::fs::remove_file(consumer).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }
}

#[test]
fn anonymous_constructor_requests_use_local_declarations() {
    let (client, handle) = start_server();
    let text = r"<?php
class Base { public function __construct(int $base) {} }
trait Factory { public function __construct(string $source) {} }
function create() {
    $local = new #[\Deprecated] readonly class(10, label: 'value') {
        public function __construct(int $count, string $label) {}
        public function locallyDeclared() {}
    };
    $inherited = new class(20) extends Base {};
    $composed = new class('trait') extends Base { use Factory; };
    locallyDeclared();
}
";
    let path = temp_file("anonymous-constructors.php", text);
    let uri = php_ls::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_ls::document::LineIndex::new(text);
    let query = |id, method: &str, needle, within| {
        let position = lines.position(text, text.find(needle).unwrap() + within);
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(id),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": position}),
            )))
            .unwrap();
        recv_result(&client)
    };
    for (id, marker, expected) in [
        (2, "new #[", "__construct(int $count"),
        (3, "new class(20)", "__construct(int $base"),
        (4, "new class('trait')", "__construct(string $source"),
    ] {
        let hit = query(id, "definition", marker, 1);
        let position = lines.position(text, text.find(expected).unwrap());
        assert_eq!(hit["uri"], uri.as_str());
        assert_eq!(hit["range"]["start"], json!(position));
    }
    let signature = query(5, "signatureHelp", "label: 'value'", "label: ".len());
    assert_eq!(signature["activeParameter"], 1, "{signature}");
    assert_eq!(
        signature["signatures"][0]["parameters"][1]["label"],
        "string $label"
    );
    let completion = query(6, "completion", "label: 'value'", 2);
    assert!(
        completion["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "label:"),
        "{completion}"
    );
    assert!(query(7, "definition", "    locallyDeclared();", 4).is_null());

    let items = query(8, "prepareCallHierarchy", "class(10", 1);
    assert_eq!(items[0]["name"], "__construct");
    client
        .sender
        .send(Message::Request(Request::new(
            RequestId::from(9),
            "callHierarchy/incomingCalls".to_owned(),
            json!({"item": items[0]}),
        )))
        .unwrap();
    let callers = recv_result(&client);
    assert_eq!(callers.as_array().unwrap().len(), 1, "{callers}");
    assert_eq!(callers[0]["from"]["name"], "create");
    assert_eq!(callers[0]["fromRanges"].as_array().unwrap().len(), 1);

    client
        .sender
        .send(Message::Request(Request::new(
            RequestId::from(10),
            "textDocument/inlayHint".to_owned(),
            json!({"textDocument": {"uri": uri}, "range": {
                "start": {"line": 0, "character": 0},
                "end": lines.position(text, text.len()),
            }}),
        )))
        .unwrap();
    let hints = recv_result(&client);
    let labels: Vec<_> = hints
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|hint| hint["label"].as_str())
        .collect();
    assert_eq!(labels, ["count:", "base:", "source:"]);
    client
        .sender
        .send(Message::Request(Request::new(
            RequestId::from(11),
            "workspace/symbol".to_owned(),
            json!({"query": "locallyDeclared"}),
        )))
        .unwrap();
    let symbols = recv_result(&client);
    assert_eq!(symbols, json!([]));

    client.sender.send(request(12, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn anonymous_objects_keep_member_types_at_normal_lsp_entry_points() {
    let (client, handle) = start_server();
    let text = r"<?php
class Entry { function finish(): int { return 1; } }
class BaseModel { function inherited(): Entry { return new Entry; } }
trait Extra { function viaTrait(): Entry { return new Entry; } }
$object = new class(new Entry()) extends BaseModel {
    use Extra;
    function __construct(public Entry $entry) {}
    function own(): Entry { return $this->entry; }
    function copy(): self { return new self($this->entry); }
};
$object->own()->finish();
$object->viaTrait();
$object->inherited();
$object->entry->finish();
$object->copy()->own();
(new class { function temporary(): int { return 1; } })->temporary();
";
    let path = temp_file("anonymous-member-types.php", text);
    let uri = php_ls::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_ls::document::LineIndex::new(text);
    let query = |id, method: &str, needle, within| {
        let position = lines.position(text, text.find(needle).unwrap() + within);
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(id),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": position}),
            )))
            .unwrap();
        recv_result(&client)
    };
    for (id, marker, within, expected) in [
        (
            2,
            "$object->own()->finish",
            "$object->own()->".len(),
            "finish():",
        ),
        (3, "$object->viaTrait()", "$object->".len(), "viaTrait():"),
        (4, "$object->inherited()", "$object->".len(), "inherited():"),
        (5, "$object->entry->finish", "$object->".len(), "$entry)"),
        (
            6,
            "$object->copy()->own",
            "$object->copy()->".len(),
            "own():",
        ),
        (7, "})->temporary()", "})->".len(), "temporary():"),
        (8, "$this->entry;", "$this->".len(), "$entry)"),
    ] {
        let hit = query(id, "definition", marker, within);
        let position = lines.position(text, text.find(expected).unwrap());
        assert_eq!(hit["uri"], uri.as_str(), "{marker}: {hit}");
        assert_eq!(hit["range"]["start"], json!(position), "{marker}: {hit}");
    }
    let candidates = query(9, "completion", "$object->own()->finish", "$object->".len());
    let labels: Vec<_> = candidates["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["label"].as_str())
        .collect();
    for label in ["own", "inherited", "viaTrait", "entry"] {
        assert!(labels.contains(&label), "{label}: {candidates}");
    }
    let temporary = query(10, "completion", "})->temporary()", "})->temp".len());
    assert!(
        temporary["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "temporary")
    );
    let declaration = query(11, "typeDefinition", "$object->own()->finish", 2);
    let class = lines.position(text, text.find("class(new Entry").unwrap());
    assert_eq!(declaration["range"]["start"], json!(class));
    let hover = query(12, "hover", "$object->own()->finish", 2);
    assert!(hover.to_string().contains("anonymous class"), "{hover}");
    assert!(!hover.to_string().contains("\\u0000"), "{hover}");
    assert!(query(13, "prepareRename", "class(new Entry", 1).is_null());

    client.sender.send(request(14, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn unannotated_factories_resolve_members_and_keep_return_contracts() {
    let (client, handle) = start_server();
    let providers = r"<?php
namespace Shop;
class Product { function standard(): int { return 1; } }
function build(bool $ok) {
    if (false) { return new \stdClass; }
    if ($ok) {
        return new class {
            function item() { return new Product; }
        };
    }
    throw new \RuntimeException;
    return new \stdClass;
}
function forward() { return build(true); }
class Factory { static function create() { return forward(); } }
/** @return Product */
function documented() { return new class extends Product { function hidden(): void {} }; }
function recursive() { return other(); }
function other() { return recursive(); }
function generator() { yield 0; return new Product; }
function maybe(bool $flag) { if ($flag) { return new Product; } }
";
    let text = r"<?php
use function Shop\forward as make;
$item = make();
$item->item()->standard();
\Shop\Factory::create()->item();
$documented = \Shop\documented();
$documented->hidden();
\Shop\recursive()->standard();
\Shop\generator()->standard();
$possibly = \Shop\maybe(true);
echo $possibly;
";
    let provider = temp_file("factory-provider.php", providers);
    let path = temp_file("factory-consumer.php", text);
    let uri = php_ls::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&provider, providers)).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_ls::document::LineIndex::new(text);
    let query = |id, method: &str, needle, within| {
        let position = lines.position(text, text.find(needle).unwrap() + within);
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(id),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": position}),
            )))
            .unwrap();
        recv_result(&client)
    };
    let provider_lines = php_ls::document::LineIndex::new(providers);
    for (id, marker, prefix, target) in [
        (2, "$item->item()", "$item->", "item() {"),
        (3, "item()->standard()", "item()->", "standard():"),
        (4, "create()->item()", "create()->", "item() {"),
    ] {
        let hit = query(id, "definition", marker, prefix.len());
        assert_eq!(
            hit["uri"],
            php_ls::uri::from_path(&provider).unwrap().as_str(),
            "{marker}: {hit}"
        );
        assert_eq!(
            hit["range"]["start"],
            json!(provider_lines.position(providers, providers.find(target).unwrap()))
        );
    }
    let completion = query(5, "completion", "create()->item()", "create()->it".len());
    assert!(
        completion["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "item")
    );
    for (id, marker, prefix) in [
        (6, "$documented->hidden", "$documented->"),
        (7, "recursive()->standard", "recursive()->"),
        (8, "generator()->standard", "generator()->"),
    ] {
        let hit = query(id, "definition", marker, prefix.len());
        assert!(hit.is_null(), "{marker}: {hit}");
    }
    let hover = query(9, "hover", "echo $possibly", "echo $".len());
    assert!(hover.to_string().contains("?Shop\\\\Product"), "{hover}");
    client.sender.send(request(10, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn factory_returns_follow_catch_and_finally_control_flow() {
    let (client, handle) = start_server();
    let text = r"<?php
class Original { function original(): void {} }
class Selected { function chosen(): void {} }
function always() {
    try {
        return new Original;
    } finally {
        return new Selected;
    }
}
function conditional(bool $replace) {
    try { return new Original; }
    finally { if ($replace) { return new Selected; } }
}
function fallback() {
    try { throw new RuntimeException; }
    catch (RuntimeException) { return new Selected; }
}
function joined() {
    try { $value = new Selected; }
    catch (RuntimeException) { $value = new Selected; }
    finally { echo 'clean'; }
    return $value;
}
function isolated() {
    $value = new Original;
    try { throw new RuntimeException; }
    catch (LogicException) { $value = new Selected; return $value; }
    catch (RuntimeException) { return $value; }
}
function halted() {
    try { exit; }
    finally { return new Selected; }
}
function suppressed() {
    try { return new Selected; }
    finally { throw new RuntimeException; }
}
always()->chosen();
always()->original();
fallback()->chosen();
joined()->chosen();
halted()->chosen();
suppressed()->chosen();
$union = conditional(true);
$catches = isolated();
echo $union, $catches;
";
    let path = temp_file("try-return-factories.php", text);
    let uri = php_ls::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_ls::document::LineIndex::new(text);
    let query = |id, method: &str, marker, within| {
        let position = lines.position(text, text.find(marker).unwrap() + within);
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(id),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": position}),
            )))
            .unwrap();
        recv_result(&client)
    };
    for (id, marker, prefix) in [
        (2, "always()->chosen", "always()->"),
        (3, "fallback()->chosen", "fallback()->"),
        (4, "joined()->chosen", "joined()->"),
    ] {
        let hit = query(id, "definition", marker, prefix.len());
        assert_eq!(hit["uri"], uri.as_str(), "{marker}: {hit}");
        assert_eq!(
            hit["range"]["start"],
            json!(lines.position(text, text.find("chosen():").unwrap()))
        );
    }
    for (id, marker, prefix) in [
        (5, "always()->original", "always()->"),
        (6, "halted()->chosen", "halted()->"),
        (7, "suppressed()->chosen", "suppressed()->"),
    ] {
        let hit = query(id, "definition", marker, prefix.len());
        assert!(hit.is_null(), "{marker}: {hit}");
    }
    let conditional = query(8, "hover", "echo $union", "echo $".len());
    assert!(
        conditional.to_string().contains("Original|Selected"),
        "{conditional}"
    );
    let catches = query(9, "hover", "$catches;", 1);
    assert!(
        catches.to_string().contains("Selected|Original"),
        "{catches}"
    );
    client.sender.send(request(10, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn factory_returns_follow_loops_switches_and_multilevel_jumps() {
    let (client, handle) = start_server();
    let text = r"<?php
class Choice { function chosen(): void {} }
class Discard { function discarded(): void {} }
function selectCase(int $mode) {
    switch ($mode) {
      case 1:
      default:
        return new Choice;
      case 2:
        return new Choice;
    }
}
function nested(int $mode) {
    while (true) {
        switch ($mode) {
          case 1: break 2;
          case 2: continue 2;
          default: return new Choice;
        }
        return new Discard;
    }
    return new Choice;
}
function overridingReturn() {
    do { try { break; } finally { return new Choice; } } while (false);
    return new Discard;
}
function preservedJump() {
    while (true) { try { break; } finally { echo 'clean'; } }
    return new Choice;
}
function localFinallyJump() {
    try { return new Choice; }
    finally { while (true) { break; } }
}
function neverEnters() {
    for (;false;) { return new Discard; }
    return new Choice;
}
function neverLeaves() {
    for (;;) { continue; }
    return new Discard;
}
/** @param list<Choice> $rows */
function first($rows) {
    foreach ($rows as $row) { return $row; }
    return new Choice;
}
function unstable(bool $again) {
    $value = new Choice;
    while ($again) {
        if (ready()) { return $value; }
        $value = new Discard;
    }
    return $value;
}
selectCase(2)->chosen();
nested(1)->chosen();
overridingReturn()->chosen();
preservedJump()->chosen();
localFinallyJump()->chosen();
neverEnters()->chosen();
first([])->chosen();
neverLeaves()->discarded();
unstable(true)->discarded();
";
    let path = temp_file("structured-return-factories.php", text);
    let uri = php_ls::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_ls::document::LineIndex::new(text);
    let cases = [
        ("selectCase(2)->", true),
        ("nested(1)->", true),
        ("overridingReturn()->", true),
        ("preservedJump()->", true),
        ("localFinallyJump()->", true),
        ("neverEnters()->", true),
        ("first([])->", true),
        ("neverLeaves()->", false),
        ("unstable(true)->", false),
    ];
    for (number, (prefix, resolves)) in cases.into_iter().enumerate() {
        let offset = text.find(prefix).unwrap() + prefix.len();
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(number as i32 + 2),
                "textDocument/definition".to_owned(),
                json!({"textDocument": {"uri": uri}, "position": lines.position(text, offset)}),
            )))
            .unwrap();
        let hit = recv_result(&client);
        if resolves {
            assert_eq!(hit["uri"], uri.as_str(), "{prefix}: {hit}");
            assert_eq!(
                hit["range"]["start"],
                json!(lines.position(text, text.find("chosen():").unwrap()))
            );
        } else {
            assert!(hit.is_null(), "{prefix}: {hit}");
        }
    }
    client.sender.send(request(11, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn union_hover_and_chained_calls_keep_branch_types() {
    let (client, handle) = start_server();
    let text = r"<?php
class Draft { public function preview(): void {} }
class FinalDraft { public function publish(): void {} }
class Left {
    /** Builds a draft. */
    public function next(): Draft {}
    public string $label;
}
/**
 * @method FinalDraft next() Builds a final draft.
 * @property-read int $label The numeric label.
 */
class Right {}
class Missing {}
function inspect(Left|Right|null $source, DateTime|DateTimeImmutable $date): void {
    $draft = $source?->next();
    echo $draft;
    $draft?->publish();
    $source?->next()?->publish();
    echo $source?->label;
    $date->setDate(2026, 1, 1);
}
function incompleteType(Left|Missing $source): void {
    $source->next();
}
";
    let path = temp_file("union-hover-chain.php", text);
    let uri = php_ls::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_ls::document::LineIndex::new(text);
    let mut id = 1;
    let mut query = |method: &str, needle, within| {
        id += 1;
        let position = lines.position(text, text.find(needle).unwrap() + within);
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(id),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": position}),
            )))
            .unwrap();
        recv_result(&client)
    };
    for (needle, within, expected) in [
        (
            "$source?->next",
            10,
            ["Left::next", "Right::next", "Builds a final draft."],
        ),
        (
            "$source?->label",
            10,
            ["Left::$label", "Right::$label", "The numeric label."],
        ),
        (
            "$date->setDate",
            7,
            [
                "DateTime::setDate",
                "DateTimeImmutable::setDate",
                "PHP manual",
            ],
        ),
        ("echo $draft", 6, ["Draft", "FinalDraft", "null"]),
    ] {
        let result = query("hover", needle, within);
        let markdown = result["contents"]["value"].as_str().unwrap_or_default();
        for snippet in expected {
            assert!(markdown.contains(snippet), "missing {snippet} in {result}");
        }
    }
    for receiver in ["$draft?->publish", "$source?->next()?->publish"] {
        let result = query("completion", receiver, receiver.len() - "publish".len());
        let items = result["items"].as_array().unwrap();
        for label in ["preview", "publish"] {
            assert!(items.iter().any(|item| item["label"] == label), "{result}");
        }
    }
    for (needle, within) in [("echo $draft", 6), ("$date->setDate", 7)] {
        let result = query("typeDefinition", needle, within);
        assert_eq!(result.as_array().map(Vec::len), Some(2), "{result}");
    }
    let unresolved = query("typeDefinition", "$source->next", 9);
    assert!(unresolved.is_null(), "{unresolved}");

    client.sender.send(request(40, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn nullsafe_short_circuit_crosses_parentheses_and_dereferences() {
    let (client, handle) = start_server();
    let text = r"<?php
class Label { public string $text; }
class Payload {
    public Label $label;
    public function name(): string { return ''; }
}
class Loader {
    public function get(): Payload { return new Payload(); }
    public function maybe(): ?Payload { return null; }
    /** @return list<Payload> */
    public function all(): array { return []; }
}
/**
 * @template T
 */
class Collection {
    /**
     * @template R
     * @param callable(T): R $callback
     * @return Collection<R>
     */
    public function map(callable $callback) {}
    /** @return T */
    public function first() {}
}
/** @param Collection<Loader|null> $loaders */
function inspect(?Loader $loader, Collection $loaders): void {
    $grouped = ($loader?->get())->name();
    $element = $loader?->all()[0]->name();
    $property = $loader?->get()->label->text;
    $methodNull = $loader?->maybe()->name();
    $secondGuard = $loader?->maybe()?->name();
    $store = $loader?->get();
    $ordinary = $store->name();
    $mapped = $loaders->map(fn ($item) => ($item?->get())->name())->first();
    $stored = $loaders->map(function ($item) {
        $value = $item?->get();
        return $value->name();
    })->first();
    $loader?->get()->label->text;
    echo $grouped, $element, $property, $methodNull, $secondGuard, $ordinary, $mapped, $stored;
}
";
    let path = temp_file("nullsafe-chain.php", text);
    let uri = php_ls::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_ls::document::LineIndex::new(text);
    let mut id = 1;
    let mut query = |method: &str, offset| {
        id += 1;
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(id),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": lines.position(text, offset)}),
            )))
            .unwrap();
        recv_result(&client)
    };
    for name in [
        "grouped",
        "element",
        "property",
        "mapped",
        "methodNull",
        "secondGuard",
        "ordinary",
        "stored",
    ] {
        let offset = text.rfind(&format!("${name}")).unwrap() + 1;
        let result = query("hover", offset);
        let markdown = result["contents"]["value"].as_str().unwrap_or_default();
        let actual = markdown
            .lines()
            .find(|line| line.ends_with(&format!("${name}")))
            .unwrap();
        let expected = if matches!(
            name,
            "grouped" | "element" | "property" | "mapped" | "secondGuard"
        ) {
            format!("?string ${name}")
        } else {
            format!("${name}")
        };
        assert_eq!(actual, expected, "{result}");
    }
    let offset = text.rfind("->label->text;").unwrap() + 2;
    let result = query("typeDefinition", offset);
    assert_eq!(result["range"]["start"]["line"], 1, "{result}");

    let offset = text.rfind("->text;").unwrap() + 2;
    let result = query("completion", offset);
    assert!(
        result["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "text"),
        "{result}"
    );

    client.sender.send(request(40, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn foreach_and_destructuring_use_the_iterables_declared_types() {
    let (client, handle) = start_server();
    let text = r"<?php
class User { public function label(): string { return ''; } }
class Role { public function permission(): string { return ''; } }
/** @implements IteratorAggregate<string, array{user: User, meta: array{role: Role}}> */
class Rows implements IteratorAggregate {
    public function getIterator(): Traversable { return new ArrayIterator([]); }
}
/** @return Generator<int, User> */
function users(): Generator { yield new User(); }
class UserIterator implements Iterator {
    public function key(): string { return ''; }
    public function current(): User { return new User(); }
    public function next(): void {}
    public function rewind(): void {}
    public function valid(): bool { return false; }
}
class Users implements IteratorAggregate {
    public function getIterator(): UserIterator { return new UserIterator(); }
}
function inspect(Rows $rows, Users $users): void {
    foreach ($rows as $rowKey => ['user' => $owner, 'meta' => ['role' => $role]]) {
        echo $rowKey;
        $owner->label();
        $role->permission();
    }
    foreach ($users as $userKey => $current) {
        echo $userKey;
        $current->label();
    }
    foreach (users() as $generated) {
        $generated->label();
    }
    [, $second] = [new Role(), new User()];
    $second->label();
    foreach ([new User(), new Role()] as $either) {
        echo $either;
    }
}
";
    let path = temp_file("foreach-types.php", text);
    let uri = php_ls::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_ls::document::LineIndex::new(text);
    let mut id = 1;
    let mut query = |method: &str, needle: &str, within| {
        id += 1;
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(id),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": lines.position(text, text.find(needle).unwrap() + within)}),
            )))
            .unwrap();
        recv_result(&client)
    };
    for (receiver, declaration) in [
        ("$owner->label", "function label"),
        ("$role->permission", "function permission"),
        ("$current->label", "function label"),
        ("$generated->label", "function label"),
        ("$second->label", "function label"),
    ] {
        let offset = receiver.find("->").unwrap() + 2;
        let result = query("definition", receiver, offset);
        let declaration = text.find(declaration).unwrap() + "function ".len();
        assert_eq!(
            result["range"]["start"],
            json!(lines.position(text, declaration)),
            "{result}"
        );
    }
    for (needle, expected) in [
        ("echo $rowKey", "string $rowKey"),
        ("echo $userKey", "string $userKey"),
        ("echo $either", "User|Role $either"),
    ] {
        let result = query("hover", needle, "echo $".len());
        assert!(
            result["contents"]["value"]
                .as_str()
                .is_some_and(|value| value.contains(expected)),
            "{result}"
        );
    }
    client.sender.send(request(40, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn conditional_branches_narrow_and_join_local_types() {
    let (client, handle) = start_server();
    let text = r"<?php
class User {
    public function userLabel(): string { return ''; }
    public function shared(): string { return ''; }
}
class Guest {
    public function guestLabel(): string { return ''; }
    public function shared(): string { return ''; }
}
/** @template T */
class Box {
    /** @return T */
    public function get() {}
}
/** @param Box<Guest>|null $box */
function unwrap(?Box $box): void {
    if ($box instanceof Box) {
        $box->get()->guestLabel();
    }
}
/** @param iterable<int, User|Guest|null> $items */
function select(iterable $items): void {
    foreach ($items as $item) {
        if ($item === null) {
            continue;
        }
        if (!($item instanceof User)) {
            $item->guestLabel();
            continue;
        }
        $item->userLabel();
    }
}
function branch(User|Guest|null $input, bool $flip): void {
    if ($input instanceof User) {
        $input->userLabel();
        $result = new User();
    } elseif ($input instanceof Guest) {
        $input->guestLabel();
        $result = new Guest();
    } else {
        return;
    }
    $result->shared();

    $value = new User();
    if ($flip) {
        $value = new Guest();
    } else {
        $value->userLabel();
    }
    $value->shared();
}
";
    let path = temp_file("conditional-types.php", text);
    let uri = php_ls::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_ls::document::LineIndex::new(text);
    let mut id = 1;
    let mut query = |method: &str, needle: &str, within| {
        id += 1;
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(id),
                format!("textDocument/{method}"),
                json!({
                    "textDocument": {"uri": uri},
                    "position": lines.position(text, text.find(needle).unwrap() + within),
                }),
            )))
            .unwrap();
        recv_result(&client)
    };
    for (call, method, excluded) in [
        ("$item->guestLabel", "guestLabel", "userLabel"),
        ("$item->userLabel", "userLabel", "guestLabel"),
        ("$input->userLabel", "userLabel", "guestLabel"),
        ("$input->guestLabel", "guestLabel", "userLabel"),
        ("$value->userLabel", "userLabel", "guestLabel"),
        ("$box->get()->guestLabel", "guestLabel", "userLabel"),
    ] {
        let start = call.rfind("->").unwrap() + 2;
        let result = query("definition", call, start);
        let declaration = text.find(&format!("function {method}")).unwrap() + "function ".len();
        assert_eq!(
            result["range"]["start"],
            json!(lines.position(text, declaration)),
            "{result}"
        );
        let result = query("completion", call, start);
        let items = result["items"].as_array().unwrap();
        assert!(items.iter().any(|item| item["label"] == method), "{result}");
        assert!(
            items.iter().all(|item| item["label"] != excluded),
            "{result}"
        );
    }
    for call in ["$result->shared", "$value->shared"] {
        let result = query("definition", call, call.find("->").unwrap() + 2);
        assert_eq!(result.as_array().map(Vec::len), Some(2), "{result}");
    }
    client.sender.send(request(40, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn phpstan_assertions_refine_call_arguments_across_files_and_branches() {
    let (client, handle) = start_server();
    let text = r"<?php
function exercise(mixed $first, mixed $second, User|Guest $either, User|Guest $maybe, User|null $nullable): void {
    requireUser($first);
    $first->userOnly();
    Checks::instance(actual: $second, expected: User::class);
    $second->userOnly();
    if (isUser($either) && $either->userOnly()) {
        $either->userInside();
    } else {
        $either->shared();
    }
    if (isGuest($either)) {
        $either->guestOnly();
    } else {
        $either->userAfter();
    }
    if (looksLikeUser($maybe)) {
        $maybe->userMaybe();
    } else {
        $maybe->shared();
    }
    if (!isNotUser($nullable)) {
        $nullable->userNonNull();
    }
}
";
    let contracts = r"<?php
class User {
    public function userOnly(): bool { return true; }
    public function userInside(): void {}
    public function userAfter(): void {}
    public function userMaybe(): void {}
    public function userNonNull(): void {}
    public function shared(): void {}
}
class Guest {
    public function guestOnly(): void {}
    public function shared(): void {}
}
/** @phpstan-assert User $value */
function requireUser(mixed $value): void {}
/** @phpstan-assert-if-true User $value */
function isUser(mixed $value): bool { return true; }
/** @phpstan-assert-if-false User $value */
function isGuest(mixed $value): bool { return false; }
/** @phpstan-assert-if-true =User $value */
function looksLikeUser(mixed $value): bool { return true; }
/** @phpstan-assert-if-true !User $value */
function isNotUser(mixed $value): bool { return false; }
interface CheckContract {
    /**
     * @template T of object
     * @param class-string<T> $expected
     * @phpstan-assert =T $actual
     */
    public static function instance(string $expected, mixed $actual): void;
}
class Checks implements CheckContract {
    public static function instance(string $expected, mixed $actual): void {}
}
";
    let path = temp_file("assertion-caller.php", text);
    let contract_path = temp_file("assertion-contracts.php", contracts);
    let uri = php_ls::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    client
        .sender
        .send(did_open(&contract_path, contracts))
        .unwrap();
    let lines = php_ls::document::LineIndex::new(text);
    let mut id = 1;
    let mut query = |method: &str, needle: &str| {
        id += 1;
        let offset = text.find(needle).unwrap() + needle.find("->").unwrap() + 2;
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(id),
                format!("textDocument/{method}"),
                json!({
                    "textDocument": {"uri": uri},
                    "position": lines.position(text, offset),
                }),
            )))
            .unwrap();
        recv_result(&client)
    };
    for (call, expected, excluded) in [
        ("$first->userOnly", "userOnly", "guestOnly"),
        ("$second->userOnly", "userOnly", "guestOnly"),
        ("$either->userOnly", "userOnly", "guestOnly"),
        ("$either->userInside", "userInside", "guestOnly"),
        ("$either->guestOnly", "guestOnly", "userOnly"),
        ("$either->userAfter", "userAfter", "guestOnly"),
        ("$maybe->userMaybe", "userMaybe", "guestOnly"),
        ("$nullable->userNonNull", "userNonNull", "guestOnly"),
    ] {
        let result = query("completion", call);
        let items = result["items"].as_array().unwrap();
        assert!(
            items.iter().any(|item| item["label"] == expected),
            "{call}: {result}"
        );
        assert!(
            items.iter().all(|item| item["label"] != excluded),
            "{call}: {result}"
        );
        let result = query("definition", call);
        let offset = contracts.find(&format!("function {expected}")).unwrap() + "function ".len();
        assert_eq!(
            result["range"]["start"],
            json!(php_ls::document::LineIndex::new(contracts).position(contracts, offset)),
            "{call}: {result}",
        );
    }
    for call in ["$either->shared", "$maybe->shared"] {
        let result = query("definition", call);
        assert_eq!(result.as_array().map(Vec::len), Some(2), "{call}: {result}");
    }

    client.sender.send(request(40, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn phpstan_receiver_assertions_follow_reachable_paths_and_expire_on_writes() {
    let (client, handle) = start_server();
    let text = r"<?php
class Card {
    public function title(): string { return ''; }
    public function label(): bool { return true; }
}
class Missing {
    public function placeholder(): void {}
}
class Holder {
    public Card|Missing|null $item = null;
    /**
     * @phpstan-assert-if-true Card $this->first()
     * @phpstan-assert-if-true Card $this->last()
     * @phpstan-assert-if-true Card $this->item
     */
    public function ready(): bool { return $this->item instanceof Card; }
    public function first(): Card|Missing|null { return $this->item; }
    public function last(): Card|Missing|null { return $this->item; }
    public function clear(): void { $this->item = null; }
    /** @phpstan-assert Card $this->item */
    public function requireCard(): void {
        if (!$this->item instanceof Card) { throw new \LogicException(); }
    }
    public function read(): void {
        if (!$this->ready()) { return; }
        $member = $this->item;
        $member->title();
    }
}
function exercise(Holder $holder): void {
    if ($holder->ready()) {
        $first = $holder->FIRST();
        $last = $holder->last();
        $first->title();
        $last->title();
    }
    $joined = $holder->first();
    $joined->title();
    if ($holder->ready() && $holder->first()->label()) {}
    if ($holder->ready()) {
        $holder->clear();
        $cleared = $holder->first();
        $cleared->title();
    }
    $alias = $holder;
    if ($holder->ready()) {
        $alias->clear();
        $aliased = $holder->first();
        $aliased->title();
    }
    if ($holder->ready()) {
        $holder->item = new Missing();
        $written = $holder->item;
        $written->title();
    }
    $holder->requireCard();
    $holder->item->label();
}
function rebind(Holder $holder, Holder $other): void {
    $alias = &$holder;
    if ($holder->ready()) {
        $alias = $other;
        $rebound = $holder->first();
        $rebound->title();
    }
}
";
    let path = temp_file("receiver-assertions.php", text);
    let uri = php_ls::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_ls::document::LineIndex::new(text);
    let mut id = 1;
    let mut query = |method: &str, needle: &str| {
        id += 1;
        let offset = text.find(needle).unwrap() + needle.rfind("->").unwrap() + 2;
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(id),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": lines.position(text, offset)}),
            )))
            .unwrap();
        recv_result(&client)
    };
    for (needle, narrowed) in [
        ("$member->title", true),
        ("$first->title", true),
        ("$last->title", true),
        ("$holder->first()->label", true),
        ("$holder->item->label", true),
        ("$joined->title", false),
        ("$cleared->title", false),
        ("$aliased->title", false),
        ("$written->title", false),
        ("$rebound->title", false),
    ] {
        let result = query("completion", needle);
        let items = result["items"].as_array().unwrap();
        assert!(
            items.iter().any(|item| item["label"] == "title"),
            "{needle}: {result}"
        );
        assert_eq!(
            !items.iter().any(|item| item["label"] == "placeholder"),
            narrowed,
            "{needle}: {result}"
        );
        if narrowed {
            let name = needle.rsplit_once("->").unwrap().1;
            let decl = text.find(&format!("function {name}")).unwrap() + "function ".len();
            assert_eq!(
                query("definition", needle)["range"]["start"],
                json!(lines.position(text, decl)),
                "{needle}"
            );
        }
    }
    client.sender.send(request(40, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn builtin_guards_preserve_shadowing_and_class_string_types() {
    let (client, handle) = start_server();
    let source = r"<?php
namespace Demo;
use function is_integer as integer;
class Card {
    public function label(): string { return ''; }
    public static function build(): self { return new self(); }
}
class GiftCard extends Card {}
class Guest {
    public function display(): void {}
}
function demo(Card|Guest|string $object, Card|string $shadow, Card|null $optional, string|int $class, string|int $scalar): void {
    if (is_string($shadow)) {
        $shadow->label();
    }
    if (\is_string(value: $object) === false && is_a(class: Card::class, object_or_class: $object)) {
        $object->label();
    }
    if (is_null($optional)) { return; }
    echo $optional;
    if (is_subclass_of($class, Card::class)) {
        $class::build();
        $created = new $class();
        $created->label();
    }
    if (integer($scalar)) {
        echo $scalar;
    }
}
/** @param array<string, GiftCard>|Guest $items */
function show(array|Guest $items): void {
    if (is_array($items)) {
        foreach ($items as $card) {
            $card->label();
        }
    } else {
        $items->display();
    }
}
function check(GiftCard|Guest $item): void {
    if (is_subclass_of($item, Card::class) === false) {
        $item->display();
    } else {
        $item->label();
    }
}
function predicateFamilies(\Closure|int $callback, array|string $entries, float|null $number): void {
    if (is_callable($callback)) {
        echo $callback;
    }
    if (is_iterable($entries)) {
        echo $entries;
    }
    if (is_numeric($number)) {
        echo $number;
    }
}
";
    let shadow = "<?php namespace Demo; function is_string(mixed $value): bool { return true; }";
    let path = temp_file("builtin-guards.php", source);
    let shadow_path = temp_file("builtin-guard-shadow.php", shadow);
    let uri = php_ls::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, source)).unwrap();
    client.sender.send(did_open(&shadow_path, shadow)).unwrap();
    let lines = php_ls::document::LineIndex::new(source);
    let mut id = 1;
    let mut query = |method: &str, needle: &str, offset: usize| {
        id += 1;
        let at = source.find(needle).unwrap() + offset;
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(id),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": lines.position(source, at)}),
            )))
            .unwrap();
        recv_result(&client)
    };
    for (needle, op, expected, excluded) in [
        ("$shadow->label", "->", "label", "display"),
        ("$object->label", "->", "label", "display"),
        ("$class::build", "::", "build", "display"),
        ("$created->label", "->", "label", "display"),
        ("$card->label", "->", "label", "display"),
        ("$items->display", "->", "display", "label"),
        ("$item->display", "->", "display", "label"),
        ("$item->label", "->", "label", "display"),
    ] {
        let offset = needle.find(op).unwrap() + op.len();
        let result = query("completion", needle, offset);
        let items = result["items"].as_array().unwrap();
        assert!(
            items.iter().any(|item| item["label"] == expected),
            "{needle}: {result}"
        );
        assert!(
            items.iter().all(|item| item["label"] != excluded),
            "{needle}: {result}"
        );
        let decl = source.find(&format!("function {expected}")).unwrap() + "function ".len();
        let result = query("definition", needle, offset);
        assert_eq!(
            result["range"]["start"],
            json!(lines.position(source, decl)),
            "{needle}: {result}"
        );
    }
    for (needle, expected, rejected) in [
        ("echo $optional", "Demo\\Card", "null"),
        ("echo $scalar", "int", "string"),
        ("echo $callback", "Closure", "int"),
        ("echo $entries", "array", "string"),
        ("echo $number", "float", "null"),
    ] {
        let result = query("hover", needle, 6);
        let text = result["contents"]["value"].as_str().unwrap();
        assert!(
            text.contains(expected) && !text.contains(rejected),
            "{needle}: {result}"
        );
    }
    client.sender.send(request(40, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn isset_narrows_guarded_reads_and_drops_facts_when_keys_change() {
    let (client, handle) = start_server();
    let source = r"<?php
class Card { public function label(): string { return ''; } }
class Holder { public ?Card $item = null; }
class Hooked {
    public ?Card $item { get => null; }
    public Holder $box { get => new Holder(); }
}
class Proxy {
    private ?Card $item = null;
    public function __isset(string $name): bool { return true; }
    public function __get(string $name): ?Card { return null; }
}
/**
 * @param array{items: array<string, Card|null>} $rows
 */
function check(array $rows, string $key, ?Card $card, ?Holder $box, Hooked $hooked, Proxy $proxy): void {
    if (isset($card, $rows['items'][$key], $box?->item)) {
        $local = $card;
        $entry = $rows['items'][$key];
        $property = $box->item;
        echo $local, $entry, $property;
    } else {
        $sibling = $rows['items'][$key];
        echo $sibling;
    }
    if (isset($rows['items'][$key])) {
        $beforeKeyWrite = $rows['items'][$key];
        $key = 'different';
        $changed = $rows['items'][$key];
        echo $beforeKeyWrite, $changed;
    }
    if (isset($rows['items'][$key])) { $rows['items'][$key]->label(); }
    if (isset($box->item) && $box->item->label()) {}
    if (isset($hooked->item)) {
        $hookedRead = $hooked->item;
        echo $hookedRead;
    }
    if (isset($hooked->box->item)) {
        $nestedHook = $hooked->box->item;
        echo $nestedHook;
    }
    if (isset($proxy->item)) {
        $proxyRead = $proxy->item;
        echo $proxyRead;
    }
    $rows['items'][$key] ?? throw new \RuntimeException();
    $after = $rows['items'][$key];
    echo $after;
}
/** @param array{entry: Card|null}|array{other: int} $values */
function shape(array $values): void {
    if (!isset($values['entry'])) { return; }
    $only = $values['entry'];
    echo $only;
}
function shortCircuit(?Card $flag, array $values): void {
    $index = new Card();
    if (isset($flag, $values[$index = 1])) {
        $evaluated = $index;
        echo $evaluated;
    } else {
        $possiblyEvaluated = $index;
        echo $possiblyEvaluated;
    }
}
";
    let path = temp_file("isset-flow.php", source);
    let uri = php_ls::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, source)).unwrap();
    let lines = php_ls::document::LineIndex::new(source);
    let mut id = 1;
    let mut query = |method: &str, needle: &str, offset: usize| {
        id += 1;
        let at = source.find(needle).unwrap() + offset;
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(id),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": lines.position(source, at)}),
            )))
            .unwrap();
        recv_result(&client)
    };
    for (needle, nullable) in [
        ("echo $local", false),
        (", $entry,", false),
        (", $property;", false),
        ("echo $sibling", true),
        ("echo $beforeKeyWrite", false),
        (", $changed;", true),
        ("echo $hookedRead", true),
        ("echo $nestedHook", true),
        ("echo $proxyRead", true),
        ("echo $after", false),
        ("echo $only", false),
    ] {
        let result = query("hover", needle, needle.find('$').unwrap() + 1);
        let hover = result["contents"]["value"].as_str().unwrap();
        assert!(hover.contains("Card"), "{needle}: {result}");
        assert_eq!(
            hover.contains("?Card") || hover.contains("null"),
            nullable,
            "{needle}: {result}"
        );
    }
    for needle in ["$rows['items'][$key]->label", "$box->item->label"] {
        let offset = needle.rfind("->").unwrap() + 2;
        let result = query("completion", needle, offset);
        assert!(
            result["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["label"] == "label"),
            "{needle}: {result}"
        );
        let result = query("definition", needle, offset);
        let decl = source.find("function label").unwrap() + "function ".len();
        assert_eq!(
            result["range"]["start"],
            json!(lines.position(source, decl)),
            "{needle}: {result}"
        );
    }
    for (needle, may_be_card) in [
        ("echo $evaluated", false),
        ("echo $possiblyEvaluated", true),
    ] {
        let result = query("hover", needle, 6);
        let hover = result["contents"]["value"].as_str().unwrap();
        assert!(hover.contains("int"), "{needle}: {result}");
        assert_eq!(hover.contains("Card"), may_be_card, "{needle}: {result}");
    }
    client.sender.send(request(40, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn short_circuit_conditions_narrow_operands_and_merge_writes() {
    let (client, handle) = start_server();
    let text = r"<?php
class User {
    public function check(): bool { return true; }
    public function userOnly(): void {}
    public function shared(): void {}
}
class Guest {
    public function guestOnly(): void {}
    public function shared(): void {}
}
/** @param-out Guest $candidate */
function fill(mixed &$candidate): bool {
    $candidate = new Guest();
    return true;
}
function check(User|Guest|null $item, bool $flag): void {
    if ($item !== null && $item instanceof User && $item->check()) {
        $item->userOnly();
    }
    if ($item === null || !($item instanceof User) || !$item->check()) {
        return;
    }
    $item->check();

    $choice = new User();
    if ($flag && (($choice = new Guest()) instanceof Guest)) {
        $choice->guestOnly();
    } else {
        $choice->userOnly();
    }
    $choice->shared();

    $optional = new User();
    $flag && (($optional = new Guest()) instanceof Guest);
    $optional->shared();

    $output = new User();
    $flag && fill($output);
    $output->shared();
    $result = new User();
    if ($flag || fill($result)) {}
    $result->shared();
}
";
    let path = temp_file("short-circuit-types.php", text);
    let uri = php_ls::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_ls::document::LineIndex::new(text);
    let mut id = 1;
    let mut query = |method: &str, offset| {
        id += 1;
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(id),
                format!("textDocument/{method}"),
                json!({
                    "textDocument": {"uri": uri},
                    "position": lines.position(text, offset),
                }),
            )))
            .unwrap();
        recv_result(&client)
    };
    for call in [
        "&& $item->check",
        "|| !$item->check",
        "\n    $item->check",
        "$item->userOnly",
        "$choice->userOnly",
        "$choice->guestOnly",
    ] {
        let offset = text.find(call).unwrap() + call.find("->").unwrap() + 2;
        let result = query("completion", offset);
        let items = result["items"].as_array().unwrap();
        let expected = if call.ends_with("guestOnly") {
            "guestOnly"
        } else {
            "userOnly"
        };
        let excluded = if expected == "guestOnly" {
            "userOnly"
        } else {
            "guestOnly"
        };
        assert!(
            items.iter().any(|item| item["label"] == expected),
            "{call}: {result}"
        );
        assert!(
            items.iter().all(|item| item["label"] != excluded),
            "{call}: {result}"
        );
    }
    for call in [
        "$choice->shared",
        "$optional->shared",
        "$output->shared",
        "$result->shared",
    ] {
        let offset = text.find(call).unwrap() + call.find("->").unwrap() + 2;
        let result = query("definition", offset);
        assert_eq!(result.as_array().map(Vec::len), Some(2), "{call}: {result}");
    }

    client.sender.send(request(40, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn expression_paths_narrow_receivers_and_exclude_throws() {
    let (client, handle) = start_server();
    let text = r"<?php
class User {
    public function userOnly(): string { return ''; }
    public function shared(): string { return ''; }
}
class Guest {
    public function guestOnly(): string { return ''; }
    public function shared(): string { return ''; }
}
class Loader {
    public function find(): ?User { return null; }
}
function visit(User|Guest|null $candidate, ?User $maybe, Loader $loader, bool $flag): void {
    $ternary = $candidate instanceof User ? $candidate->userOnly() : throw new Exception();
    echo $ternary;
    $candidate instanceof User || throw new Exception();
    $candidate->userOnly();
    $maybe ?? throw new Exception();
    $maybe->userOnly();
    $resolved = $loader->find() ?? throw new Exception();
    $resolved->userOnly();

    $current = new User();
    $flag ? ($current = new Guest()) : $current->userOnly();
    $current->shared();
    $value = $flag ? new User() : new Guest();
    $value->shared();
}
";
    let path = temp_file("expression-flow.php", text);
    let uri = php_ls::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_ls::document::LineIndex::new(text);
    let mut id = 1;
    let mut query = |method: &str, needle: &str, inside: usize| {
        id += 1;
        let offset = text.find(needle).unwrap() + inside;
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(id),
                format!("textDocument/{method}"),
                json!({
                    "textDocument": {"uri": uri},
                    "position": lines.position(text, offset),
                }),
            )))
            .unwrap();
        recv_result(&client)
    };
    let declaration = text.find("function userOnly").unwrap() + "function ".len();
    for needle in [
        "? $candidate->userOnly",
        "\n    $candidate->userOnly",
        "$maybe->userOnly",
        "$resolved->userOnly",
        ": $current->userOnly",
    ] {
        let result = query("definition", needle, needle.find("->").unwrap() + 2);
        assert_eq!(
            result["range"]["start"],
            json!(lines.position(text, declaration)),
            "{needle}: {result}"
        );
        let result = query("completion", needle, needle.find("->").unwrap() + 2);
        let items = result["items"].as_array().unwrap();
        assert!(
            items.iter().any(|item| item["label"] == "userOnly"),
            "{needle}: {result}"
        );
        assert!(
            items.iter().all(|item| item["label"] != "guestOnly"),
            "{needle}: {result}"
        );
    }
    for needle in ["$current->shared", "$value->shared"] {
        let result = query("definition", needle, needle.find("->").unwrap() + 2);
        assert_eq!(
            result.as_array().map(Vec::len),
            Some(2),
            "{needle}: {result}"
        );
    }
    let result = query("hover", "echo $ternary", "echo $".len());
    assert!(
        result["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("string $ternary"),
        "{result}"
    );

    client.sender.send(request(40, "shutdown")).unwrap();
    let _ = recv_result(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}
