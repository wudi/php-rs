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
fn start_server() -> (
    Connection,
    std::thread::JoinHandle<php_analyzer::Result<()>>,
) {
    let (server, client) = Connection::memory();
    let handle = std::thread::spawn(move || php_analyzer::run(server));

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
    assert_eq!(result.server_info.unwrap().name, "php-analyzer");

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
    let uri = php_analyzer::uri::from_path(root).unwrap();
    let stable = root.join("Stable.php");
    std::fs::write(&stable, "<?php enum Stable { case First; }\necho 1").unwrap();
    let stable_uri = php_analyzer::uri::from_path(&stable).unwrap();
    std::fs::write(root.join("Changed.php"), "<?php class Before {}").unwrap();
    std::fs::write(root.join("Removed.php"), "<?php class Removed {}").unwrap();
    let broken = root.join("Broken.php");
    std::fs::write(&broken, MULTIPLE_SYNTAX_ERRORS).unwrap();
    let broken_uri = php_analyzer::uri::from_path(&broken).unwrap();

    let scan = |version: &str, expected_hits, names: &[(&str, bool)]| {
        let (server, client) = Connection::memory();
        let handle = std::thread::spawn(move || php_analyzer::run(server));
        let initialize = Request::new(
            1.into(),
            "initialize".into(),
            json!({
                "capabilities": {},
                "rootUri": uri,
                "initializationOptions": {"storagePath": storage.path(), "phpVersion": version},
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
                if message.starts_with("php-analyzer: indexing complete") {
                    break;
                }
                if let Some(hits) = message
                    .strip_prefix("php-analyzer: reused ")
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
        let diagnostics = Request::new(
            2.into(),
            "textDocument/diagnostic".into(),
            json!({"textDocument": {"uri": broken_uri}}),
        );
        client.sender.send(diagnostics.into()).unwrap();
        let report = recv_response(&client).response_result.unwrap();
        let items =
            serde_json::from_value::<Vec<lsp_types::Diagnostic>>(report["items"].clone()).unwrap();
        assert_multiple_syntax_errors(&items);
        let stable_diagnostics = Request::new(
            2.into(),
            "textDocument/diagnostic".into(),
            json!({"textDocument": {"uri": stable_uri}}),
        );
        client.sender.send(stable_diagnostics.into()).unwrap();
        let report = recv_response(&client).response_result.unwrap();
        let items = report["items"].as_array().unwrap();
        assert_eq!(
            items.len(),
            if version == "7.4" { 2 } else { 1 },
            "{report}"
        );
        assert!(items[0]["code"].is_null());
        if version == "7.4" {
            assert_eq!(items[1]["code"], "php-version-syntax");
            assert_eq!(
                items[1]["range"]["start"],
                json!({"line": 0, "character": 6})
            );
        }
        client.sender.send(request(3, "shutdown")).unwrap();
        assert!(recv_response(&client).response_result.is_ok());
        client.sender.send(notification("exit")).unwrap();
        assert!(handle.join().unwrap().is_ok());
    };

    scan(
        "8.5",
        0,
        &[("Stable", true), ("Before", true), ("Removed", true)],
    );
    std::fs::write(root.join("Changed.php"), "<?php class After_ {}").unwrap();
    std::fs::remove_file(root.join("Removed.php")).unwrap();
    std::fs::write(root.join("Added.php"), "<?php class Added {}").unwrap();
    scan(
        "8.5",
        2,
        &[
            ("Stable", true),
            ("After_", true),
            ("Added", true),
            ("Before", false),
            ("Removed", false),
        ],
    );
    scan(
        "7.4",
        0,
        &[("Stable", true), ("After_", true), ("Added", true)],
    );
    scan(
        "7.4",
        4,
        &[("Stable", true), ("After_", true), ("Added", true)],
    );
}

#[test]
fn changing_php_version_updates_builtins_and_syntax_diagnostics() {
    use std::time::{Duration, Instant};

    let workspace = tempfile::tempdir().unwrap();
    let open = workspace.path().join("open.php");
    let closed = workspace.path().join("closed.php");
    let source = "<?php
enum OpenSuit { case Hearts; }
function check_open($stream): void {
    /* 😀 */ match (1) { 1 => OpenSuit::Hearts };
    str_contains('receipt', 'e');
    fputcsv($stream, ['receipt'], eol: \"\\n\");
}
";
    std::fs::write(&open, source).unwrap();
    std::fs::write(
        &closed,
        source
            .replace("check_open", "check_disk")
            .replace("OpenSuit", "DiskSuit"),
    )
    .unwrap();
    let uri = php_analyzer::uri::from_path(&open).unwrap();
    let closed_uri = php_analyzer::uri::from_path(&closed).unwrap();
    let root = php_analyzer::uri::from_path(workspace.path()).unwrap();
    let (server, client) = Connection::memory();
    let runner = std::thread::spawn(move || php_analyzer::run(server));
    let next = |matches: &dyn Fn(&Message) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let message = client
                .receiver
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("waiting for the language server");
            if matches(&message) {
                return message;
            }
        }
    };
    let query = |id: i32, method: &str, params| {
        client
            .sender
            .send(Request::new(id.into(), method.to_owned(), params).into())
            .unwrap();
        let Message::Response(response) = next(
            &|message| matches!(message, Message::Response(response) if response.id == id.into()),
        ) else {
            unreachable!()
        };
        response.response_result.unwrap()
    };
    let wait_for_index = || {
        next(&|message| {
            matches!(message, Message::Notification(note)
                if note.method == "window/logMessage"
                && note.params["message"].as_str().is_some_and(|text| text.starts_with("php-analyzer: indexing complete")))
        });
    };
    let settings = |version| json!({"phpVersion": version, "diagnostics": {"undefinedFunction": true, "typeErrors": true}});
    query(
        1,
        "initialize",
        json!({
            "capabilities": {"textDocument": {"diagnostic": {}}},
            "rootUri": root,
            "initializationOptions": settings("7.4.33"),
        }),
    );
    client.sender.send(notification("initialized")).unwrap();
    wait_for_index();
    client.sender.send(did_open(&open, source)).unwrap();

    let lines = php_analyzer::document::LineIndex::new(source);
    let at = |marker: &str, length: usize| {
        let offset = source.find(marker).unwrap() + length;
        json!({"textDocument": {"uri": uri}, "position": lines.position(source, offset)})
    };
    let completion = |id| {
        query(
            id,
            "textDocument/completion",
            at("str_contains", "str_con".len()),
        )["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "str_contains")
    };
    let eol_parameter = |id| {
        query(
            id,
            "textDocument/signatureHelp",
            at("fputcsv(", "fputcsv(".len()),
        )["signatures"][0]["label"]
            .as_str()
            .unwrap()
            .contains("$eol")
    };
    let diagnostics = |id| {
        query(
            id,
            "textDocument/diagnostic",
            json!({"textDocument": {"uri": uri}}),
        )
    };
    let workspace_diagnostics = |id, previous| {
        query(
            id,
            "workspace/diagnostic",
            json!({"previousResultIds": previous}),
        )["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["uri"] == closed_uri.as_str())
            .unwrap()
            .clone()
    };
    let assert_old_release = |report: &serde_json::Value| {
        let messages: Vec<_> = report["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["code"] != "php-version-syntax")
            .map(|item| item["message"].as_str().unwrap())
            .collect();
        assert_eq!(
            messages,
            [
                "Undefined function str_contains",
                "Unknown named parameter $eol"
            ]
        );
        let syntax: Vec<_> = report["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["code"] == "php-version-syntax")
            .collect();
        assert_eq!(syntax.len(), 3, "{report}");
        for (item, (token, release)) in
            syntax
                .iter()
                .zip([("enum", "8.1"), ("match", "8.0"), ("eol", "8.0")])
        {
            let offset = source.find(token).unwrap();
            assert_eq!(
                item["range"],
                json!({
                    "start": lines.position(source, offset),
                    "end": lines.position(source, offset + token.len()),
                })
            );
            assert_eq!(item["severity"], 1);
            assert!(
                item["message"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("requires PHP {release}, target PHP 7.4"))
            );
        }
    };
    let change_version = |version| {
        client
            .sender
            .send(
                Notification::new(
                    "workspace/didChangeConfiguration".to_owned(),
                    json!({"settings": {"phpAnalyzer": settings(version)}}),
                )
                .into(),
            )
            .unwrap();
        wait_for_index();
    };

    assert!(!completion(2));
    assert!(!eol_parameter(3));
    assert_old_release(&diagnostics(4));
    let enum_definition = query(20, "textDocument/definition", at("OpenSuit::Hearts", 1));
    assert_eq!(enum_definition["uri"], uri.as_str());
    assert_eq!(
        enum_definition["range"]["start"],
        at("enum OpenSuit", 5)["position"]
    );
    let old = workspace_diagnostics(5, json!([]));
    assert_old_release(&old);
    change_version("8.5");
    assert!(completion(6));
    assert!(eol_parameter(7));
    assert_eq!(diagnostics(8)["items"], json!([]));
    let current = workspace_diagnostics(9, json!([{"uri": closed_uri, "value": old["resultId"]}]));
    assert_eq!(current["kind"], "full");
    assert_eq!(current["items"], json!([]));
    assert_ne!(current["resultId"], old["resultId"]);

    let definition = query(10, "textDocument/definition", at("str_contains", 1));
    let stub_uri = serde_json::from_value(definition["uri"].clone()).unwrap();
    let stub_path = php_analyzer::uri::to_path(&stub_uri).unwrap();
    let stub = std::fs::read_to_string(&stub_path).unwrap();
    client.sender.send(did_open(&stub_path, &stub)).unwrap();
    change_version("7.4");
    assert!(!completion(11));
    assert_old_release(&diagnostics(12));

    query(13, "shutdown", json!(null));
    client.sender.send(notification("exit")).unwrap();
    assert!(runner.join().unwrap().is_ok());
}

#[test]
fn old_target_names_remain_editable_beside_new_syntax() {
    use lsp_types::{Position, SemanticTokenType, SemanticTokens, TextEdit};
    use php_analyzer::document::LineIndex;
    use php_analyzer::protocol::{handle_notification, handle_request};

    let workspace = tempfile::tempdir().unwrap();
    let provider = workspace.path().join("source.php");
    let consumer = workspace.path().join("consumer.php");
    let library = "<?php\nfunction match(string $text): string {\n    return $text {  0  };\n}\n";
    let source =
        "<?php\n/* 😀 */ echo match('apple');\necho match (1) { 1 => 'a', default => '' };\n";
    std::fs::write(&provider, library).unwrap();
    std::fs::write(&consumer, source).unwrap();
    let provider_uri = php_analyzer::uri::from_path(&provider).unwrap();
    let uri = php_analyzer::uri::from_path(&consumer).unwrap();
    let (connection, _client) = Connection::memory();
    let config = php_analyzer::config::Config::from_value(
        &json!({"phpVersion": "7.4", "diagnostics": {"undefinedFunction": true}}),
    );
    let mut server = php_analyzer::server::Server::new(connection, config);
    server.set_roots(vec![workspace.path().to_owned()]);
    server.index_from_disk(&provider);
    server.open_document(consumer, 1, source.to_owned());

    let query = |server: &mut php_analyzer::server::Server, method: &str, params| {
        handle_request(server, Request::new(1.into(), method.to_owned(), params))
            .response_result
            .unwrap()
    };
    let doc = json!({"uri": uri});
    let lines = LineIndex::new(source);
    let written = lines.position(source, source.find("match('apple')").unwrap());
    let position = json!({"textDocument": doc, "position": Position::new(written.line, written.character + 2)});
    let definition = query(&mut server, "textDocument/definition", position.clone());
    assert_eq!(definition["uri"], provider_uri.as_str(), "{definition}");
    assert_eq!(definition["range"]["start"], json!(Position::new(1, 9)));
    let completions = query(&mut server, "textDocument/completion", position.clone());
    assert!(
        completions["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "match" && item["kind"] == 3),
        "{completions}"
    );
    let diagnostics = query(
        &mut server,
        "textDocument/diagnostic",
        json!({"textDocument": doc}),
    );
    assert_eq!(diagnostics["items"].as_array().unwrap().len(), 1);
    assert_eq!(diagnostics["items"][0]["code"], "php-version-syntax");
    assert_eq!(diagnostics["items"][0]["range"]["start"]["line"], 2);

    let semantic = query(
        &mut server,
        "textDocument/semanticTokens/full",
        json!({"textDocument": doc}),
    );
    let semantic: SemanticTokens = serde_json::from_value(semantic).unwrap();
    let legend = php_analyzer::features::semantic_tokens::legend();
    let mut line = 0;
    let mut column = 0;
    let mut legacy_call = None;
    let mut match_expression = None;
    for token in semantic.data {
        line += token.delta_line;
        column = if token.delta_line == 0 {
            column + token.delta_start
        } else {
            token.delta_start
        };
        if (line, column) == (written.line, written.character) {
            legacy_call = legend.token_types.get(token.token_type as usize);
        }
        if (line, column) == (2, 5) {
            match_expression = legend.token_types.get(token.token_type as usize);
        }
    }
    assert_eq!(legacy_call, Some(&SemanticTokenType::FUNCTION));
    assert_eq!(match_expression, Some(&SemanticTokenType::KEYWORD));

    server.open_document(provider, 1, library.to_owned());
    let edits = query(
        &mut server,
        "textDocument/formatting",
        json!({
            "textDocument": {"uri": provider_uri},
            "options": {"tabSize": 4, "insertSpaces": true},
        }),
    );
    let edits: Vec<TextEdit> = serde_json::from_value(edits).unwrap();
    let mut formatted = library.to_owned();
    let lines = LineIndex::new(library);
    for edit in edits.iter().rev() {
        let start = lines.offset(library, edit.range.start);
        let end = lines.offset(library, edit.range.end);
        formatted.replace_range(start..end, &edit.new_text);
    }
    assert!(formatted.contains("return $text{0};"), "{formatted:?}");

    handle_notification(
        &mut server,
        Notification::new(
            "workspace/didChangeConfiguration".into(),
            json!({"settings": {"phpVersion": "8.0"}}),
        ),
    );
    let report = query(
        &mut server,
        "textDocument/diagnostic",
        json!({"textDocument": {"uri": provider_uri}}),
    );
    assert!(report["items"][0]["code"].is_null(), "{report}");
    assert!(
        report["items"][0]["message"]
            .as_str()
            .unwrap()
            .contains("unexpected token \"match\"")
    );
}

#[test]
fn cast_diagnostics_use_the_target_and_keep_navigation() {
    use php_analyzer::document::LineIndex;
    use php_analyzer::protocol::handle_request;

    let workspace = tempfile::tempdir().unwrap();
    let provider = workspace.path().join("provider.php");
    let consumer = workspace.path().join("consumer.php");
    let source = concat!(
        "<?php\n",
        "/* 😀 */ $number = ( ReAl\t) payload();\n",
        "$empty = ( UNSET ) payload();\n",
        "$other = (DoUbLe) payload();\n",
        "echo $number, $empty, $other;\n",
    );
    std::fs::write(&provider, "<?php\nfunction payload() { return '2.5'; }\n").unwrap();
    std::fs::write(&consumer, source).unwrap();
    let provider_uri = php_analyzer::uri::from_path(&provider).unwrap();
    let uri = php_analyzer::uri::from_path(&consumer).unwrap();
    let lines = LineIndex::new(source);
    let position =
        |marker: &str, relative| lines.position(source, source.find(marker).unwrap() + relative);
    let query = |server: &mut php_analyzer::server::Server, method: &str, params| {
        handle_request(server, Request::new(1.into(), method.to_owned(), params))
            .response_result
            .unwrap()
    };
    let real = "( ReAl\t)";
    let unset = "( UNSET )";
    let double = "(DoUbLe)";
    for (version, expected) in [
        ("7.1", vec![]),
        ("7.3", vec![(unset, 2, "deprecated in PHP 7.2", None)]),
        (
            "7.4",
            vec![
                (real, 2, "deprecated in PHP 7.4", Some("(float)")),
                (unset, 2, "deprecated in PHP 7.2", None),
            ],
        ),
        (
            "8.0",
            vec![
                (real, 1, "removed in PHP 8.0", Some("(float)")),
                (unset, 1, "removed in PHP 8.0", None),
            ],
        ),
        (
            "8.4",
            vec![
                (real, 1, "removed in PHP 8.0", Some("(float)")),
                (unset, 1, "removed in PHP 8.0", None),
            ],
        ),
        (
            "8.5",
            vec![
                (real, 1, "removed in PHP 8.0", Some("(float)")),
                (unset, 1, "removed in PHP 8.0", None),
                (double, 2, "deprecated in PHP 8.5", Some("(float)")),
            ],
        ),
    ] {
        let (connection, _client) = Connection::memory();
        let config = php_analyzer::config::Config::from_value(&json!({"phpVersion": version}));
        let mut server = php_analyzer::server::Server::new(connection, config);
        server.set_roots(vec![workspace.path().to_owned()]);
        server.index_from_disk(&provider);
        server.index_from_disk(&consumer);
        let report = |server: &mut php_analyzer::server::Server| {
            query(
                server,
                "textDocument/diagnostic",
                json!({"textDocument": {"uri": uri}}),
            )
        };
        let closed = report(&mut server);
        server.open_document(consumer.clone(), 1, source.to_owned());
        let open = report(&mut server);
        assert_eq!(closed, open);
        let items = open["items"].as_array().unwrap();
        assert_eq!(items.len(), expected.len(), "{version}: {open}");
        for (item, (word, severity, message, replacement)) in items.iter().zip(expected) {
            let range = json!({"start": position(word, 0), "end": position(word, word.len())});
            assert_eq!(item["code"], "php-version-syntax");
            assert_eq!(item["severity"], severity);
            assert_eq!(item["range"], range);
            assert!(item["message"].as_str().unwrap().contains(message));
            assert_eq!(
                item["tags"],
                if severity == 2 {
                    json!([2])
                } else {
                    json!(null)
                }
            );
            let fixes = query(
                &mut server,
                "textDocument/codeAction",
                json!({
                    "textDocument": {"uri": uri}, "range": range,
                    "context": {"diagnostics": [item], "only": ["quickfix"]},
                }),
            );
            if let Some(replacement) = replacement {
                assert_eq!(fixes.as_array().unwrap().len(), 1, "{fixes}");
                assert_eq!(
                    fixes[0]["edit"]["changes"][uri.as_str()],
                    json!([{
                        "range": range, "newText": replacement,
                    }])
                );
            } else {
                assert_eq!(fixes, json!([]));
            }
        }
        let definition = query(
            &mut server,
            "textDocument/definition",
            json!({
                "textDocument": {"uri": uri}, "position": position("payload();", 1),
            }),
        );
        assert_eq!(
            definition["uri"],
            provider_uri.as_str(),
            "{version}: {definition}"
        );
        for (marker, at, ty) in [("echo $number", 6, "float"), ("$empty, $other", 1, "null")] {
            let hover = query(
                &mut server,
                "textDocument/hover",
                json!({
                    "textDocument": {"uri": uri}, "position": position(marker, at),
                }),
            );
            assert!(
                hover["contents"]["value"]
                    .as_str()
                    .is_some_and(|value| value.contains(ty)),
                "{version}: {hover}"
            );
        }
    }
}

#[test]
fn parenthesized_void_resolves_as_a_legacy_constant() {
    use lsp_types::{Position, SemanticTokenType, SemanticTokens, TextEdit};
    use php_analyzer::document::LineIndex;
    use php_analyzer::protocol::handle_request;

    let workspace = tempfile::tempdir().unwrap();
    let provider = workspace.path().join("library.php");
    let consumer = workspace.path().join("consumer.php");
    let library = "<?php\nnamespace Library;\nconst void = 41;\nfunction consume($input) {}\n";
    let source = concat!(
        "<?php\nnamespace Library;\n",
        "/* 😀 */ $answer=( void\t) + 1;\n",
        "if(void) consume(void);\n",
        "(void) consume($answer);\n",
    );
    std::fs::write(&provider, library).unwrap();
    std::fs::write(&consumer, source).unwrap();
    let provider_uri = php_analyzer::uri::from_path(&provider).unwrap();
    let uri = php_analyzer::uri::from_path(&consumer).unwrap();
    let lines = LineIndex::new(source);
    let position =
        |marker: &str, relative| lines.position(source, source.find(marker).unwrap() + relative);
    let query = |server: &mut php_analyzer::server::Server, method: &str, params| {
        handle_request(server, Request::new(1.into(), method.to_owned(), params))
            .response_result
            .unwrap()
    };
    let (connection, _client) = Connection::memory();
    let config = php_analyzer::config::Config::from_value(&json!({"phpVersion": "8.4"}));
    let mut server = php_analyzer::server::Server::new(connection, config);
    server.set_roots(vec![workspace.path().to_owned()]);
    server.index_from_disk(&provider);
    server.index_from_disk(&consumer);
    let check_definitions = |server: &mut php_analyzer::server::Server| {
        for (at, declaration) in [
            (position("void\t", 1), Position::new(2, 6)),
            (position("if(void)", 4), Position::new(2, 6)),
            (position("consume(void)", 9), Position::new(2, 6)),
            (position("consume($answer)", 1), Position::new(3, 9)),
        ] {
            let definition = query(
                server,
                "textDocument/definition",
                json!({
                    "textDocument": {"uri": uri}, "position": at,
                }),
            );
            assert_eq!(definition["uri"], provider_uri.as_str(), "{definition}");
            assert_eq!(definition["range"]["start"], json!(declaration));
        }
    };
    check_definitions(&mut server);
    server.open_document(consumer, 1, source.to_owned());
    check_definitions(&mut server);
    let request = json!({"textDocument": {"uri": uri}});
    let report = query(&mut server, "textDocument/diagnostic", request.clone());
    let items = report["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{report}");
    assert_eq!(items[0]["code"], "php-version-syntax", "{report}");
    assert_eq!(
        items[0]["range"],
        json!({"start": position("(void) consume($answer)", 0),
        "end": position("(void) consume($answer)", 6)})
    );

    let tokens: SemanticTokens = serde_json::from_value(query(
        &mut server,
        "textDocument/semanticTokens/full",
        request,
    ))
    .unwrap();
    let legend = php_analyzer::features::semantic_tokens::legend();
    let mut line = 0;
    let mut column = 0;
    let constant = position("void\t", 0);
    assert!(tokens.data.iter().any(|token| {
        line += token.delta_line;
        column = if token.delta_line == 0 {
            column + token.delta_start
        } else {
            token.delta_start
        };
        (line, column) == (constant.line, constant.character)
            && token.length == 4
            && legend.token_types[token.token_type as usize] == SemanticTokenType::PROPERTY
    }));

    let rename = query(
        &mut server,
        "textDocument/rename",
        json!({
            "textDocument": {"uri": uri}, "position": constant, "newName": "VALUE",
        }),
    );
    let edits: Vec<TextEdit> =
        serde_json::from_value(rename["changes"][uri.as_str()].clone()).unwrap();
    assert_eq!(edits.len(), 3, "{rename}");
    for text_edit in edits {
        let start = lines.offset(source, text_edit.range.start);
        let end = lines.offset(source, text_edit.range.end);
        assert_eq!(&source[start..end], "void");
        assert_eq!(text_edit.new_text, "VALUE");
    }

    let edits = query(
        &mut server,
        "textDocument/formatting",
        json!({
            "textDocument": {"uri": uri}, "options": {"tabSize": 4, "insertSpaces": true},
        }),
    );
    let edits: Vec<TextEdit> = serde_json::from_value(edits).unwrap();
    let mut formatted = source.to_owned();
    for edit in edits.into_iter().rev() {
        let start = lines.offset(source, edit.range.start);
        let end = lines.offset(source, edit.range.end);
        formatted.replace_range(start..end, &edit.new_text);
    }
    assert!(formatted.contains("$answer = (void) + 1;"), "{formatted:?}");
    assert!(
        formatted.contains("if (void) consume(void);"),
        "{formatted:?}"
    );
}

#[test]
fn old_target_spaced_names_support_navigation_and_edits() {
    use lsp_types::{Position, SemanticTokenType, SemanticTokens, TextEdit};
    use php_analyzer::document::LineIndex;
    use php_analyzer::protocol::{handle_notification, handle_request};

    let workspace = tempfile::tempdir().unwrap();
    let provider = workspace.path().join("source.php");
    let consumer = workspace.path().join("consumer.php");
    let library = r"<?php namespace Vendor \ Package;
        class Widget { public static function health(): bool { return true; } }";
    let source = r#"<?php
namespace Client;
use \ Vendor /* group */ \ Package \ { Widget as Model };
new Model();
$obj=new \ Vendor /* 😀 \\ in a comment */ \
 Package \ Widget;
\ Vendor \ Package /* static */ \ Widget::health();
"#;
    std::fs::write(&provider, library).unwrap();
    std::fs::write(&consumer, source).unwrap();
    let provider_uri = php_analyzer::uri::from_path(&provider).unwrap();
    let uri = php_analyzer::uri::from_path(&consumer).unwrap();
    let config = php_analyzer::config::Config::from_value(
        &json!({"phpVersion": "7.4", "diagnostics": {"undefinedClass": true, "undefinedMember": true}}),
    );
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, config);
    server.set_roots(vec![workspace.path().to_owned()]);
    server.index_from_disk(&provider);
    server.open_document(consumer, 1, source.to_owned());

    let query = |server: &mut php_analyzer::server::Server, method: &str, params| {
        handle_request(server, Request::new(1.into(), method.to_owned(), params))
            .response_result
            .unwrap()
    };
    let doc = json!({"uri": uri});
    let lines = LineIndex::new(source);
    let at = |needle: &str| lines.position(source, source.find(needle).unwrap());
    for needle in ["Widget as Model", "Model();", "Widget;", "Widget::health"] {
        let target = query(
            &mut server,
            "textDocument/definition",
            json!({
                "textDocument": doc, "position": at(needle),
            }),
        );
        assert_eq!(target["uri"], provider_uri.as_str(), "{needle}: {target}");
    }
    let report = query(
        &mut server,
        "textDocument/diagnostic",
        json!({"textDocument": doc}),
    );
    assert_eq!(report["items"], json!([]), "{report}");
    let health = at("health();");
    let completions = query(
        &mut server,
        "textDocument/completion",
        json!({
            "textDocument": doc, "position": Position::new(health.line, health.character + 2),
        }),
    );
    assert!(
        completions["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "health"),
        "{completions}"
    );

    let class = at("Widget;");
    let completions = query(
        &mut server,
        "textDocument/completion",
        json!({"textDocument": doc, "position": Position::new(class.line, class.character + 2)}),
    );
    let item = completions["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["label"] == "Vendor\\Package\\Widget")
        .unwrap_or_else(|| panic!("{completions}"));
    assert_eq!(item["textEdit"]["newText"], "Widget");
    assert_eq!(item["textEdit"]["range"]["start"], json!(class));

    let semantic = query(
        &mut server,
        "textDocument/semanticTokens/full",
        json!({"textDocument": doc}),
    );
    let tokens: SemanticTokens = serde_json::from_value(semantic).unwrap();
    let legend = php_analyzer::features::semantic_tokens::legend();
    let mut line = 0;
    let mut column = 0;
    let comment = "/* 😀 \\\\ in a comment */";
    let comment_position = at(comment);
    assert!(tokens.data.iter().any(|token| {
        line += token.delta_line;
        column = if token.delta_line == 0 {
            column + token.delta_start
        } else {
            token.delta_start
        };
        (line, column) == (comment_position.line, comment_position.character)
            && token.length as usize == comment.encode_utf16().count()
            && legend.token_types[token.token_type as usize] == SemanticTokenType::COMMENT
    }));

    let renamed = query(
        &mut server,
        "textDocument/rename",
        json!({
            "textDocument": doc, "position": at("Widget;"), "newName": "Gadget",
        }),
    );
    let edits: Vec<TextEdit> =
        serde_json::from_value(renamed["changes"][uri.as_str()].clone()).unwrap();
    assert_eq!(edits.len(), 3, "{renamed}");
    for edit in edits {
        let first = lines.offset(source, edit.range.start);
        let last = lines.offset(source, edit.range.end);
        assert_eq!(&source[first..last], "Widget");
        assert_eq!(&edit.new_text, "Gadget");
    }

    let edits = query(
        &mut server,
        "textDocument/formatting",
        json!({
            "textDocument": doc, "options": {"tabSize": 4, "insertSpaces": true},
        }),
    );
    let edits: Vec<TextEdit> = serde_json::from_value(edits).unwrap();
    let mut formatted = source.to_owned();
    for edit in edits.into_iter().rev() {
        let first = lines.offset(source, edit.range.start);
        let last = lines.offset(source, edit.range.end);
        formatted.replace_range(first..last, &edit.new_text);
    }
    assert!(formatted.contains("$obj = new"), "{formatted}");
    assert!(
        formatted.contains(
            r"\ Vendor /* 😀 \\ in a comment */ \
 Package \ Widget"
        ),
        "{formatted}"
    );

    handle_notification(
        &mut server,
        Notification::new(
            "workspace/didChangeConfiguration".into(),
            json!({"settings": {"phpVersion": "8.0"}}),
        ),
    );
    let report = query(
        &mut server,
        "textDocument/diagnostic",
        json!({"textDocument": doc}),
    );
    assert!(
        report["items"]
            .as_array()
            .is_some_and(|items| !items.is_empty()),
        "{report}"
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
                let analysis = php_analyzer::analysis::analyze(&source, true);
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
    let config = php_analyzer::config::Config::default();
    let mut index = php_analyzer::analysis::index::WorkspaceIndex::with_root(root, &config);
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
            uri: php_analyzer::uri::from_path(path).unwrap(),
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

#[cfg(unix)]
#[test]
fn workspace_aliases_share_live_navigation_renames_and_watcher_updates() {
    use php_analyzer::protocol::{apply_initialize, handle_notification, handle_request};
    use php_analyzer::uri::from_path;
    use std::fs;
    use std::time::Duration;

    let sandbox = tempfile::tempdir().unwrap();
    let real = sandbox.path().canonicalize().unwrap().join("project");
    let linked = real.with_file_name("linked project");
    fs::create_dir_all(real.join("src")).unwrap();
    std::os::unix::fs::symlink(&real, &linked).unwrap();
    fs::write(
        real.join("composer.json"),
        r#"{"autoload":{"psr-4":{"App\\":"src/"}}}"#,
    )
    .unwrap();
    let provider = real.join("src/Base.php");
    let caller = real.join("src/Caller.php");
    let saved = "<?php\nnamespace App;\nclass Base { function run() {} }\n";
    let live = "<?php\nnamespace App;\nclass Base {\n    function run() { $this->record(); }\n    function record() {}\n}\n";
    let consumer = "<?php\nnamespace App;\nfunction dispatch(Base $worker) { $worker->run(); }\n";
    fs::write(&provider, saved).unwrap();
    fs::write(&caller, consumer).unwrap();
    let provider_uri = from_path(&provider).unwrap();
    let caller_uri = from_path(&caller).unwrap();
    let indexed_caller = from_path(&linked.join("src/Caller.php")).unwrap();
    let real_root = from_path(&real).unwrap();
    let linked_root = from_path(&linked).unwrap();
    let (connection, client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    apply_initialize(
        &mut server,
        &serde_json::from_value(json!({
            "rootUri": linked_root,
            "capabilities": {
                "workspace": {"workspaceEdit": {"documentChanges": true, "resourceOperations": ["rename"]}},
                "textDocument": {"publishDiagnostics": {"versionSupport": true}}
            }
        }))
        .unwrap(),
    );
    let drain = |server: &mut php_analyzer::server::Server| {
        while server.index.pending_count() > 0 {
            server
                .index
                .index_batch(Duration::from_secs(1), &server.config);
        }
    };
    let ask = |server: &mut php_analyzer::server::Server, method: &str, params| {
        handle_request(server, Request::new(1.into(), method.into(), params))
            .response_result
            .unwrap()
    };
    let notify = |server: &mut php_analyzer::server::Server, method: &str, params| {
        handle_notification(server, Notification::new(method.into(), params));
    };
    let declarations = |server: &mut php_analyzer::server::Server| {
        let prepared = ask(
            server,
            "textDocument/prepareCallHierarchy",
            json!({
                "textDocument": {"uri": provider_uri}, "position": {"line": 3, "character": 14}
            }),
        );
        assert_eq!(prepared[0]["uri"], json!(provider_uri));
        let item = &prepared[0];
        let incoming = ask(server, "callHierarchy/incomingCalls", json!({"item": item}));
        let outgoing = ask(server, "callHierarchy/outgoingCalls", json!({"item": item}));
        assert_eq!(outgoing[0]["to"]["name"], "record");
        assert_eq!(outgoing[0]["to"]["uri"], json!(provider_uri));
        incoming
    };
    drain(&mut server);
    assert_eq!(server.index.class_decls("App\\Base").len(), 1);
    let Message::Notification(open) = did_open(&provider, live) else {
        unreachable!();
    };
    handle_notification(&mut server, open);
    let Message::Notification(published) = client.receiver.try_recv().unwrap() else {
        panic!("expected push diagnostics");
    };
    assert_eq!(published.method, "textDocument/publishDiagnostics");
    assert_eq!(published.params["uri"], json!(provider_uri));
    assert_eq!(published.params["version"], 1);
    assert_eq!(server.index.class_decls("App\\Base").len(), 1);
    let incoming = declarations(&mut server);
    assert_eq!(incoming[0]["from"]["name"], "dispatch");
    assert_eq!(incoming[0]["from"]["uri"], json!(indexed_caller));

    fs::remove_file(&caller).unwrap();
    notify(
        &mut server,
        "workspace/didChangeWatchedFiles",
        json!({
            "changes": [{"uri": caller_uri, "type": 3}]
        }),
    );
    assert_eq!(declarations(&mut server), json!([]));
    fs::write(&caller, consumer).unwrap();
    notify(
        &mut server,
        "workspace/didChangeWatchedFiles",
        json!({
            "changes": [{"uri": caller_uri, "type": 1}]
        }),
    );
    assert_eq!(
        declarations(&mut server)[0]["from"]["uri"],
        json!(indexed_caller)
    );
    notify(
        &mut server,
        "textDocument/didOpen",
        json!({"textDocument": {
            "uri": caller_uri, "languageId": "php", "version": 5, "text": consumer
        }}),
    );
    notify(
        &mut server,
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": caller_uri, "version": 6},
            "contentChanges": [{"text": consumer.replace("dispatch", "unsavedDispatch")}]
        }),
    );
    assert_eq!(server.index.function_decls("App\\dispatch").len(), 0);
    let incoming = declarations(&mut server);
    assert_eq!(incoming[0]["from"]["name"], "unsavedDispatch");
    assert_eq!(incoming[0]["from"]["uri"], json!(caller_uri));

    let rename = ask(
        &mut server,
        "textDocument/rename",
        json!({
            "textDocument": {"uri": provider_uri},
            "position": {"line": 2, "character": 7},
            "newName": "Renamed"
        }),
    );
    let changes = rename["documentChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 3, "{rename}");
    assert_eq!(
        changes[0]["textDocument"],
        json!({"uri": provider_uri, "version": 1})
    );
    assert_eq!(
        changes[1]["textDocument"],
        json!({"uri": caller_uri, "version": 6})
    );
    assert_eq!(changes[2]["oldUri"], json!(provider_uri));
    assert_eq!(
        changes[2]["newUri"],
        json!(from_path(&real.join("src/Renamed.php")).unwrap())
    );

    notify(
        &mut server,
        "workspace/didChangeWorkspaceFolders",
        json!({"event": {
            "removed": [{"uri": linked_root, "name": "alias"}],
            "added": [{"uri": real_root, "name": "real"}]
        }}),
    );
    drain(&mut server);
    assert_eq!(server.index.class_decls("App\\Base").len(), 1);
    assert_eq!(
        declarations(&mut server)[0]["from"]["name"],
        "unsavedDispatch"
    );
    notify(
        &mut server,
        "textDocument/didClose",
        json!({"textDocument": {"uri": caller_uri}}),
    );
    assert_eq!(declarations(&mut server)[0]["from"]["name"], "dispatch");
}

fn temp_file(name: &str, text: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("php-analyzer-proto-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn push_diagnostics_follow_an_open_document() {
    let (server, client) = Connection::memory();
    let handle = std::thread::spawn(move || php_analyzer::run(server));

    client.sender.send(Request::new(
        1.into(),
        "initialize".into(),
        json!({
            "capabilities": {"textDocument": {"publishDiagnostics": {"versionSupport": true}}},
            "initializationOptions": {"phpVersion": "7.4"},
        }),
    ).into()).unwrap();
    let _ = recv_response(&client);
    client.sender.send(notification("initialized")).unwrap();

    let path = temp_file("broken.php", MULTIPLE_SYNTAX_ERRORS);
    client
        .sender
        .send(did_open(&path, MULTIPLE_SYNTAX_ERRORS))
        .unwrap();

    let expected = php_analyzer::uri::from_path(&path).unwrap();
    let diagnostics = |version| loop {
        let message = client
            .receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("no diagnostics before timeout");
        if let Message::Notification(notification) = message
            && notification.method == lsp_types::notification::PublishDiagnostics::METHOD
        {
            let params: lsp_types::PublishDiagnosticsParams =
                serde_json::from_value(notification.params).unwrap();
            if params.uri == expected && params.version == Some(version) {
                break params.diagnostics;
            }
        }
    };
    assert_multiple_syntax_errors(&diagnostics(1));
    client.sender.send(Notification::new("textDocument/didChange".into(), json!({
        "textDocument": {"uri": expected, "version": 2},
        "contentChanges": [{
            "range": {"start": {"line": 1, "character": 16}, "end": {"line": 1, "character": 16}},
            "text": "1"
        }]
    })).into()).unwrap();
    let remaining = diagnostics(2);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].range.start, lsp_types::Position::new(3, 12));
    client
        .sender
        .send(
            Notification::new(
                "textDocument/didChange".into(),
                json!({
                    "textDocument": {"uri": expected, "version": 3},
                    "contentChanges": [{"text": "<?php enum Direction { case Left; }\necho 1"}],
                }),
            )
            .into(),
        )
        .unwrap();
    let recovered = diagnostics(3);
    assert_eq!(recovered.len(), 2, "{recovered:?}");
    assert!(recovered[0].code.is_none());
    assert_eq!(
        recovered[1].code,
        Some(lsp_types::NumberOrString::String(
            "php-version-syntax".to_owned()
        ))
    );
    assert_eq!(recovered[1].range.start, lsp_types::Position::new(0, 6));

    client.sender.send(request(2, "shutdown")).unwrap();
    let _ = recv_response(&client);
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

const MULTIPLE_SYNTAX_ERRORS: &str =
    "<?php\n/* 😀 */ $one = ;\necho 1;\necho broken(, 1);\nclass Later {}\n";

fn assert_multiple_syntax_errors(items: &[lsp_types::Diagnostic]) {
    use lsp_types::{DiagnosticSeverity, Position, Range};
    assert_eq!(items.len(), 2, "{items:?}");
    for (item, (line, column, unexpected)) in items.iter().zip([
        (1, 16, "unexpected token \";\""),
        (3, 12, "unexpected token \",\""),
    ]) {
        assert_eq!(item.severity, Some(DiagnosticSeverity::ERROR));
        assert_eq!(
            item.range,
            Range::new(Position::new(line, column), Position::new(line, column + 1))
        );
        assert!(item.message.contains(unexpected), "{item:?}");
    }
}

#[test]
fn pull_diagnostics_return_parser_errors() {
    let (server, client) = Connection::memory();
    let handle = std::thread::spawn(move || php_analyzer::run(server));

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

    let path = temp_file("broken2.php", MULTIPLE_SYNTAX_ERRORS);
    client
        .sender
        .send(did_open(&path, MULTIPLE_SYNTAX_ERRORS))
        .unwrap();

    let params = lsp_types::DocumentDiagnosticParams {
        text_document: lsp_types::TextDocumentIdentifier {
            uri: php_analyzer::uri::from_path(&path).unwrap(),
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
    assert_multiple_syntax_errors(&items);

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
    let uri = |path: &std::path::Path| php_analyzer::uri::from_path(path).unwrap();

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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_analyzer::document::LineIndex::new(text);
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
    let library_uri = php_analyzer::uri::from_path(&library_path).unwrap();
    let consumer_uri = php_analyzer::uri::from_path(&consumer_path).unwrap();
    let positions = php_analyzer::document::LineIndex::new(consumer);
    let definitions = php_analyzer::document::LineIndex::new(library);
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    let library_uri = php_analyzer::uri::from_path(&library_path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    server.index_from_disk(&library_path);
    server.open_document(path.clone(), 1, text.into());
    let lines = php_analyzer::document::LineIndex::new(text);
    let mut query = |method: &str, needle, within| {
        let position = lines.position(text, text.find(needle).unwrap() + within);
        php_analyzer::protocol::handle_request(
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    let library_uri = php_analyzer::uri::from_path(&library_path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    server.index_from_disk(&library_path);
    server.index_from_disk(&metadata_path);
    server.open_document(path.clone(), 1, text.into());
    let lines = php_analyzer::document::LineIndex::new(text);
    let query = |server: &mut php_analyzer::server::Server, method: &str, offset| {
        php_analyzer::protocol::handle_request(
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    let library_uri = php_analyzer::uri::from_path(&library_path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    server.index_from_disk(&library_path);
    server.index_from_disk(&metadata_path);
    server.open_document(path.clone(), 1, text.into());
    let lines = php_analyzer::document::LineIndex::new(text);
    let query = |server: &mut php_analyzer::server::Server, variable: &str| {
        let position = lines.position(text, text.rfind(variable).unwrap() + 1);
        php_analyzer::protocol::handle_request(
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    for file in [&library_path, &rules_path, &sets_path] {
        server.index_from_disk(file);
    }
    server.open_document(path.clone(), 1, text.into());
    let lines = php_analyzer::document::LineIndex::new(text);
    let query = |server: &mut php_analyzer::server::Server, marker: &str| {
        let offset = text.find(marker).unwrap() + marker.len();
        let position = lines.position(text, offset);
        php_analyzer::protocol::handle_request(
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
            .filter(|item| item["detail"] == "Workspace metadata")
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    server.index_from_disk(&library_path);
    server.index_from_disk(&rules_path);
    server.open_document(path.clone(), 1, text.into());
    let lines = php_analyzer::document::LineIndex::new(text);
    let query = |server: &mut php_analyzer::server::Server, marker: &str| {
        let offset = text.find(marker).unwrap() + marker.len();
        let position = lines.position(text, offset);
        php_analyzer::protocol::handle_request(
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
            .filter(|item| item["detail"] == "Workspace metadata")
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut config = php_analyzer::config::Config::default();
    config.diagnostics.unreachable_code = true;
    let mut server = php_analyzer::server::Server::new(connection, config);
    server.index_from_disk(&library_path);
    server.index_from_disk(&rules_path);
    server.open_document(path.clone(), 1, text.into());
    let lines = php_analyzer::document::LineIndex::new(text);
    let query = |server: &mut php_analyzer::server::Server| {
        let result = php_analyzer::protocol::handle_request(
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
        php_analyzer::server::Server::new(connection, Default::default()),
        php_analyzer::uri::from_path(&strict_path).unwrap(),
    );
    server.index_from_disk(&library_path);
    server.open_document(strict_path.clone(), 1, strict.into());
    server.open_document(weak_path.clone(), 1, weak.into());
    let query = |server: &mut php_analyzer::server::Server, uri: &lsp_types::Uri| {
        php_analyzer::protocol::handle_request(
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
        let lines = php_analyzer::document::LineIndex::new(source);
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
    let weak_uri = php_analyzer::uri::from_path(&weak_path).unwrap();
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut config = php_analyzer::config::Config::default();
    config.diagnostics.return_types = true;
    let mut server = php_analyzer::server::Server::new(connection, config);
    server.index_from_disk(&library_path);
    server.index_from_disk(&rules_path);
    server.open_document(path.clone(), 1, text.into());
    let lines = php_analyzer::document::LineIndex::new(text);
    let query = |server: &mut php_analyzer::server::Server| {
        let response = php_analyzer::protocol::handle_request(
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    server.index_from_disk(&library_path);
    server.open_document(path.clone(), 1, text.into());
    let query = |server: &mut php_analyzer::server::Server| {
        php_analyzer::protocol::handle_request(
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
    let lines = php_analyzer::document::LineIndex::new(text);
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
        "php-analyzer-workspace-diagnostic-queue-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("broken.php");
    std::fs::write(&path, "<?php function broken( {").unwrap();
    for number in 0..65 {
        std::fs::write(root.join(format!("clean{number:02}.php")), "<?php\n").unwrap();
    }
    let uri = |path: &std::path::Path| php_analyzer::uri::from_path(path).unwrap();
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
    let handle = std::thread::spawn(move || php_analyzer::run(server));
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
        "php-analyzer-workspace-diagnostics-{}",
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
        (&broken, MULTIPLE_SYNTAX_ERRORS),
        (&edited, "<?php new DiskOnly();"),
        (&vendor, "<?php function invalid( {"),
    ];
    let (connection, client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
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
    let uri = |path: &std::path::Path| php_analyzer::uri::from_path(path).unwrap();
    let query = |server: &mut php_analyzer::server::Server, params| {
        php_analyzer::protocol::handle_request(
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
    let broken_items = serde_json::from_value::<Vec<lsp_types::Diagnostic>>(
        find(&reports, &broken)["items"].clone(),
    )
    .unwrap();
    assert_multiple_syntax_errors(&broken_items);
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

    let document = php_analyzer::protocol::handle_request(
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
    php_analyzer::protocol::handle_notification(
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
    let cancelled = php_analyzer::protocol::handle_request(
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    server.index_from_disk(&provider);
    server.index_from_disk(&path);

    let request = |server: &mut php_analyzer::server::Server, method: &str, params| {
        php_analyzer::protocol::handle_request(
            server,
            Request::new(1.into(), method.into(), params),
        )
        .response_result
        .unwrap()
    };
    let document = |server: &mut php_analyzer::server::Server| {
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    server.index_from_disk(&provider);
    server.open_document(path.clone(), 1, source.into());
    let report = |server: &mut php_analyzer::server::Server| {
        php_analyzer::protocol::handle_request(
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
    let lines = php_analyzer::document::LineIndex::new(source);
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
    let provider_uri = php_analyzer::uri::from_path(&provider).unwrap();
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    server.index_from_disk(&provider);
    server.open_document(path.clone(), 1, source.into());
    let lines = php_analyzer::document::LineIndex::new(source);
    let mut query = |method: &str, marker: &str, within: usize| {
        let offset = source.find(marker).unwrap() + within;
        php_analyzer::protocol::handle_request(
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    let provider_uri = php_analyzer::uri::from_path(&provider).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    server.index_from_disk(&provider);
    server.open_document(path.clone(), 1, source.into());
    let lines = php_analyzer::document::LineIndex::new(source);
    let mut query = |method: &str, marker: &str, within: usize| {
        let offset = source.find(marker).unwrap() + within;
        php_analyzer::protocol::handle_request(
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    let provider_uri = php_analyzer::uri::from_path(&provider).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    server.index_from_disk(&provider);
    server.open_document(path.clone(), 1, source.into());
    let lines = php_analyzer::document::LineIndex::new(source);
    let query = |server: &mut php_analyzer::server::Server, method: &str, marker: &str, within| {
        let offset = source.find(marker).unwrap() + within;
        php_analyzer::protocol::handle_request(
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
fn constant_array_projections_follow_cross_file_edits() {
    let workspace = tempfile::tempdir().unwrap();
    let values = workspace.path().join("values.php");
    let settings = workspace.path().join("settings.php");
    let use_site = workspace.path().join("use.php");
    let provider = r#"<?php
namespace Config;
class DefaultDriver { public function selected(): void {} }
class UpdatedDriver { public function selected(): void {} }
class Earlier { public function earlier(): void {} }
class Numeric { public function numeric(): void {} }
class Last { public function last(): void {} }
class Base { protected const BASE = [5 => Earlier::class, 'pick' => Earlier::class]; }
const EXTRA = [20 => Numeric::class, 'pick' => DefaultDriver::class];
const LIMIT = 3;
"#;
    let definitions = r#"<?php
namespace Config;
class Settings extends Base {
    public const CHOICE = 'pi' . 'ck';
    public const MAP = [...parent::BASE, ...EXTRA, 'nested' => ['chosen' => EXTRA['pick']], 1 + 1 => Earlier::class, ...[9 => Last::class]];
    public const ALIAS = self::MAP;
    public const TREE = self::ALIAS['nested'];
    public const COUNTS = ['limit' => LIMIT];
    public const CYCLE = [...self::CYCLE];
}
"#;
    let source = r#"<?php
declare(strict_types=1);
use Config\Settings;
function take(int $value): void {}
$first = new (Settings::ALIAS[0])();
$first->earlier();
$numeric = new (Settings::ALIAS[1])();
$numeric->numeric();
$tail = new (Settings::ALIAS[3])();
$tail->last();
$driver = new (Settings::ALIAS[Settings::CHOICE])();
$driver->selected();
$nested = new (Settings::TREE['chosen'])();
$nested->selected();
$cycle = new (Settings::CYCLE[0])();
$cycle->selected();
take(Settings::COUNTS['limit']);
"#;
    std::fs::write(&values, provider).unwrap();
    std::fs::write(&settings, definitions).unwrap();
    std::fs::write(&use_site, source).unwrap();
    let uri = php_analyzer::uri::from_path(&use_site).unwrap();
    let values_uri = php_analyzer::uri::from_path(&values).unwrap();
    let (connection, _client) = Connection::memory();
    let config =
        php_analyzer::config::Config::from_value(&json!({"diagnostics": {"typeErrors": true}}));
    let mut server = php_analyzer::server::Server::new(connection, config);
    server.set_roots(vec![workspace.path().to_owned()]);
    server.index_from_disk(&values);
    server.index_from_disk(&settings);
    server.open_document(use_site, 1, source.into());
    let lines = php_analyzer::document::LineIndex::new(source);
    let query =
        |server: &mut php_analyzer::server::Server, method: &str, marker: &str, within| {
            let offset = source.find(marker).unwrap() + within;
            php_analyzer::protocol::handle_request(server, Request::new(
            1.into(), format!("textDocument/{method}"),
            json!({"textDocument": {"uri": uri}, "position": lines.position(source, offset)}),
        )).response_result.unwrap()
        };
    let diagnostics = |server: &mut php_analyzer::server::Server| {
        php_analyzer::protocol::handle_request(
            server,
            Request::new(
                2.into(),
                "textDocument/diagnostic".into(),
                json!({"textDocument": {"uri": uri}}),
            ),
        )
        .response_result
        .unwrap()
    };
    for (marker, at, line) in [
        ("$first->earlier();", 9, 4),
        ("$numeric->numeric();", 11, 5),
        ("$tail->last();", 8, 6),
        ("$driver->selected();", 10, 2),
        ("$nested->selected();", 10, 2),
    ] {
        let found = query(&mut server, "definition", marker, at);
        assert_eq!(found["uri"], values_uri.as_str(), "{marker}: {found}");
        assert_eq!(found["range"]["start"]["line"], line, "{marker}: {found}");
    }
    assert!(query(&mut server, "definition", "$cycle->selected();", 9).is_null());
    let completion = query(
        &mut server,
        "completion",
        "$driver->selected();",
        "$driver->se".len(),
    );
    assert!(
        completion["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "selected"),
        "{completion}"
    );
    assert_eq!(diagnostics(&mut server)["items"], json!([]));

    server.open_document(
        values,
        1,
        provider
            .replace(
                "'pick' => DefaultDriver::class",
                "'pick' => UpdatedDriver::class",
            )
            .replace("const LIMIT = 3;", "const LIMIT = 'unlimited';"),
    );
    for marker in ["$driver->selected();", "$nested->selected();"] {
        let found = query(&mut server, "definition", marker, 10);
        assert_eq!(found["range"]["start"]["line"], 3, "{marker}: {found}");
    }
    let report = diagnostics(&mut server);
    let items = report["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{report}");
    assert!(
        items[0]["message"].as_str().unwrap().contains("int"),
        "{report}"
    );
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    server.index_from_disk(&provider);
    server.open_document(path.clone(), 1, source.into());
    let request = |server: &mut php_analyzer::server::Server, method: &str, params| {
        php_analyzer::protocol::handle_request(
            server,
            Request::new(1i32.into(), method.into(), params),
        )
        .response_result
        .unwrap()
    };
    let diagnostics = |server: &mut php_analyzer::server::Server| {
        request(
            server,
            "textDocument/diagnostic",
            json!({"textDocument": {"uri": uri}}),
        )
    };
    assert_eq!(diagnostics(&mut server)["items"], json!([]));
    let lines = php_analyzer::document::LineIndex::new(source);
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
fn callable_coverage_uses_live_cross_file_aliases() {
    let workspace = tempfile::tempdir().unwrap();
    let provider = workspace.path().join("provider.php");
    let consumer = workspace.path().join("consumer.php");
    let provider_source = r#"<?php
namespace Domain {
    class Entity {}
    class Article extends Entity {}
}
namespace Library {
    use Domain\Article as Input;
    function render(Input $item): string { return $item::class; }
}
"#;
    let consumer_source = r#"<?php
namespace Consumer;
use Domain\Entity;
use function Library\render;
/** @param callable(Entity): string $callback */
function install(callable $callback): void {}
install(render(...));
"#;
    std::fs::write(&provider, provider_source).unwrap();
    std::fs::write(&consumer, consumer_source).unwrap();
    let uri = php_analyzer::uri::from_path(&consumer).unwrap();
    let (connection, _client) = Connection::memory();
    let config =
        php_analyzer::config::Config::from_value(&json!({"diagnostics": {"typeErrors": true}}));
    let mut server = php_analyzer::server::Server::new(connection, config);
    server.set_roots(vec![workspace.path().to_owned()]);
    server.index_from_disk(&provider);
    server.open_document(consumer, 1, consumer_source.into());
    let report = |server: &mut php_analyzer::server::Server| {
        php_analyzer::protocol::handle_request(
            server,
            Request::new(
                2.into(),
                "textDocument/diagnostic".into(),
                json!({"textDocument": {"uri": uri}}),
            ),
        )
        .response_result
        .unwrap()
    };
    let initial = report(&mut server);
    let items = initial["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{initial}");
    assert!(
        items[0]["message"]
            .as_str()
            .unwrap()
            .contains("cannot accept Domain\\Entity"),
        "{initial}"
    );
    server.open_document(
        provider.clone(),
        1,
        provider_source.replace("Domain\\Article as Input", "Domain\\Entity as Input"),
    );
    assert_eq!(report(&mut server)["items"], json!([]));
    assert_eq!(std::fs::read_to_string(provider).unwrap(), provider_source);
}

#[test]
fn callable_shape_coverage_uses_live_imported_types() {
    let workspace = tempfile::tempdir().unwrap();
    let provider = workspace.path().join("provider.php");
    let consumer = workspace.path().join("consumer.php");
    let provider_source = r#"<?php
namespace ShapeProvider;
/** @phpstan-type Payload array{id?: int} */
class Shapes {}
"#;
    let consumer_source = r#"<?php
namespace ShapeConsumer;
use ShapeProvider\Shapes;
/** @phpstan-import-type Payload from Shapes */
final class Consumer {
    /**
     * @param callable(Payload): string $callback
     */
    public static function install(callable $callback): void {}
}
/** @param array{id: int} $row */
function render(array $row): string { return (string) $row['id']; }
Consumer::install(render(...));
"#;
    std::fs::write(&provider, provider_source).unwrap();
    std::fs::write(&consumer, consumer_source).unwrap();
    let uri = php_analyzer::uri::from_path(&consumer).unwrap();
    let (connection, _client) = Connection::memory();
    let config =
        php_analyzer::config::Config::from_value(&json!({"diagnostics": {"typeErrors": true}}));
    let mut server = php_analyzer::server::Server::new(connection, config);
    server.set_roots(vec![workspace.path().to_owned()]);
    server.index_from_disk(&provider);
    server.open_document(consumer, 1, consumer_source.into());
    let report = |server: &mut php_analyzer::server::Server| {
        php_analyzer::protocol::handle_request(
            server,
            Request::new(
                2.into(),
                "textDocument/diagnostic".into(),
                json!({"textDocument": {"uri": uri}}),
            ),
        )
        .response_result
        .unwrap()
    };
    let initial = report(&mut server);
    let items = initial["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{initial}");
    assert!(
        items[0]["message"]
            .as_str()
            .unwrap()
            .contains("cannot accept array{id?: int}"),
        "{initial}"
    );
    server.open_document(
        provider.clone(),
        1,
        provider_source.replace("id?: int", "id: int"),
    );
    assert_eq!(report(&mut server)["items"], json!([]));
    assert_eq!(std::fs::read_to_string(provider).unwrap(), provider_source);
}

#[test]
fn delegated_unpacking_uses_live_factory_body() {
    let workspace = tempfile::tempdir().unwrap();
    let provider = workspace.path().join("provider.php");
    let consumer = workspace.path().join("consumer.php");
    let provider_source = r#"<?php
namespace FactoryProvider;
function needs_string(string $value): string { return $value; }
function accepts_int(int $value): string { return (string) $value; }
function forward(callable $callback): callable { return $callback; }
function make(bool $choice = false): callable {
    if ($choice) {
        $options = ['callback' => needs_string(...)];
    } else {
        $options = ['callback' => needs_string(...)];
    }
    return forward(...$options);
}
"#;
    let consumer_source = r#"<?php
namespace FactoryConsumer;
use function FactoryProvider\make;
/** @param callable(): callable(int): string $factory */
function install(callable $factory): void {}
install(make(...));
"#;
    std::fs::write(&provider, provider_source).unwrap();
    std::fs::write(&consumer, consumer_source).unwrap();
    let uri = php_analyzer::uri::from_path(&consumer).unwrap();
    let (connection, _client) = Connection::memory();
    let config =
        php_analyzer::config::Config::from_value(&json!({"diagnostics": {"typeErrors": true}}));
    let mut server = php_analyzer::server::Server::new(connection, config);
    server.set_roots(vec![workspace.path().to_owned()]);
    server.index_from_disk(&provider);
    server.open_document(consumer, 1, consumer_source.into());
    let report = |server: &mut php_analyzer::server::Server| {
        php_analyzer::protocol::handle_request(
            server,
            Request::new(
                2.into(),
                "textDocument/diagnostic".into(),
                json!({"textDocument": {"uri": uri}}),
            ),
        )
        .response_result
        .unwrap()
    };
    let initial = report(&mut server);
    let items = initial["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{initial}");
    assert!(
        items[0]["message"]
            .as_str()
            .unwrap()
            .contains("callback parameter #1 cannot accept int"),
        "{initial}"
    );
    server.open_document(
        provider.clone(),
        1,
        provider_source.replace("needs_string(...)", "accepts_int(...)"),
    );
    assert_eq!(report(&mut server)["items"], json!([]));
    assert_eq!(std::fs::read_to_string(provider).unwrap(), provider_source);
}

#[test]
fn indexed_factory_unpacking_uses_live_constant_provider() {
    let workspace = tempfile::tempdir().unwrap();
    let provider = workspace.path().join("provider.php");
    let relay = workspace.path().join("relay.php");
    let consumer = workspace.path().join("consumer.php");
    let provider_source = r#"<?php
namespace FactoryOptions;
function needs_string(string $value): string { return $value; }
function accepts_int(int $value): string { return (string) $value; }
const OPTIONS = ['callback' => __NAMESPACE__ . '\needs_string'];
"#;
    let relay_source = r#"<?php
namespace FactoryRelay;
use const FactoryOptions\OPTIONS;
function forward(callable $callback): callable { return $callback; }
function make(bool $choice = false): callable {
    $pack = $choice ? OPTIONS : OPTIONS;
    if ($choice === true) {
        $copy = $pack;
    } else {
        $copy = OPTIONS;
    }
    return forward(...$copy);
}
"#;
    let consumer_source = r#"<?php
namespace FactoryClient;
use function FactoryRelay\make;
/** @param callable(): callable(int): string $factory */
function install(callable $factory): void {}
install(make(...));
"#;
    std::fs::write(&provider, provider_source).unwrap();
    std::fs::write(&relay, relay_source).unwrap();
    std::fs::write(&consumer, consumer_source).unwrap();
    let uri = php_analyzer::uri::from_path(&consumer).unwrap();
    let (connection, _client) = Connection::memory();
    let config =
        php_analyzer::config::Config::from_value(&json!({"diagnostics": {"typeErrors": true}}));
    let mut server = php_analyzer::server::Server::new(connection, config);
    server.set_roots(vec![workspace.path().to_owned()]);
    server.index_from_disk(&provider);
    server.index_from_disk(&relay);
    server.open_document(consumer, 1, consumer_source.into());
    let report = |server: &mut php_analyzer::server::Server| {
        php_analyzer::protocol::handle_request(
            server,
            Request::new(
                2.into(),
                "textDocument/diagnostic".into(),
                json!({"textDocument": {"uri": uri}}),
            ),
        )
        .response_result
        .unwrap()
    };
    let initial = report(&mut server);
    let items = initial["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{initial}");
    assert!(
        items[0]["message"]
            .as_str()
            .unwrap()
            .contains("callback parameter #1 cannot accept int"),
        "{initial}"
    );
    server.open_document(
        provider.clone(),
        1,
        provider_source.replace(r"'\needs_string'", r"'\accepts_int'"),
    );
    assert_eq!(report(&mut server)["items"], json!([]));
    assert_eq!(std::fs::read_to_string(provider).unwrap(), provider_source);
}

#[test]
fn callable_constant_uses_its_live_declaring_imports() {
    let workspace = tempfile::tempdir().unwrap();
    let provider = workspace.path().join("provider.php");
    let relay = workspace.path().join("relay.php");
    let consumer = workspace.path().join("consumer.php");
    let provider_source = r#"<?php
namespace CaptureModel {
    class Accepted {}
    class Rejected {}
}
namespace CaptureProvider {
    use CaptureModel\Rejected as Input;
    const OPTIONS = [
        'callback' => static function (Input $value): string { return $value::class; },
    ];
}
"#;
    let relay_source = r#"<?php
namespace CaptureRelay;
use const CaptureProvider\OPTIONS;
function forward(callable $callback): callable { return $callback; }
function make(): callable { return forward(...OPTIONS); }
"#;
    let consumer_source = r#"<?php
namespace CaptureConsumer;
use Closure;
use CaptureModel\Accepted as Input;
use function CaptureRelay\make;
/** @param callable(): Closure(Input): string $factory */
function install(callable $factory): void {}
install(make(...));
"#;
    std::fs::write(&provider, provider_source).unwrap();
    std::fs::write(&relay, relay_source).unwrap();
    std::fs::write(&consumer, consumer_source).unwrap();
    let uri = php_analyzer::uri::from_path(&consumer).unwrap();
    let (connection, _client) = Connection::memory();
    let config =
        php_analyzer::config::Config::from_value(&json!({"diagnostics": {"typeErrors": true}}));
    let mut server = php_analyzer::server::Server::new(connection, config);
    server.set_roots(vec![workspace.path().to_owned()]);
    server.index_from_disk(&provider);
    server.index_from_disk(&relay);
    server.open_document(consumer, 1, consumer_source.into());
    let report = |server: &mut php_analyzer::server::Server| {
        php_analyzer::protocol::handle_request(
            server,
            Request::new(
                2.into(),
                "textDocument/diagnostic".into(),
                json!({"textDocument": {"uri": uri}}),
            ),
        )
        .response_result
        .unwrap()
    };
    let initial = report(&mut server);
    let items = initial["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{initial}");
    assert!(
        items[0]["message"]
            .as_str()
            .unwrap()
            .contains(r"callback parameter #1 cannot accept CaptureModel\Accepted"),
        "{initial}"
    );
    server.open_document(
        provider.clone(),
        1,
        provider_source.replace(
            r"CaptureModel\Rejected as Input",
            r"CaptureModel\Accepted as Input",
        ),
    );
    assert_eq!(report(&mut server)["items"], json!([]));
    assert_eq!(std::fs::read_to_string(provider).unwrap(), provider_source);
}

#[test]
fn direct_constant_callback_uses_live_signatures_and_declarations() {
    let workspace = tempfile::tempdir().unwrap();
    let provider = workspace.path().join("provider.php");
    let consumer = workspace.path().join("consumer.php");
    let provider_source = r#"<?php
namespace ConstantModel {
    final class Original { public function verify(): void {} }
    final class Updated { public function refresh(): void {} }
}
namespace ConstantProvider {
    use ConstantModel\Original as Product;
    const HANDLERS = [
        'run' => static function (int $amount): Product { return new Product(); },
    ];
}
"#;
    let consumer_source = r#"<?php
declare(strict_types=1);
namespace ConstantConsumer;
use const ConstantProvider\HANDLERS;
$selection = HANDLERS['run'];
$item = $selection(amount: 7);
$item->verify();
$bad = $selection(amount: 'wrong');
"#;
    std::fs::write(&provider, provider_source).unwrap();
    std::fs::write(&consumer, consumer_source).unwrap();
    let uri = php_analyzer::uri::from_path(&consumer).unwrap();
    let provider_uri = php_analyzer::uri::from_path(&provider).unwrap();
    let (connection, _client) = Connection::memory();
    let config =
        php_analyzer::config::Config::from_value(&json!({"diagnostics": {"typeErrors": true}}));
    let mut server = php_analyzer::server::Server::new(connection, config);
    server.set_roots(vec![workspace.path().to_owned()]);
    server.index_from_disk(&provider);
    server.open_document(consumer, 1, consumer_source.into());
    let lines = php_analyzer::document::LineIndex::new(consumer_source);
    let query = |server: &mut php_analyzer::server::Server, method: &str, needle: &str, within| {
        let position = lines.position(
            consumer_source,
            consumer_source.find(needle).unwrap() + within,
        );
        php_analyzer::protocol::handle_request(
            server,
            Request::new(
                2.into(),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": position}),
            ),
        )
        .response_result
        .unwrap()
    };

    let signature = query(
        &mut server,
        "signatureHelp",
        "$selection(amount: 7)",
        "$selection(".len(),
    );
    assert_eq!(
        signature["signatures"][0]["parameters"][0]["label"],
        "int $amount"
    );
    let definition = query(&mut server, "definition", "amount: 7", 2);
    let definition = definition
        .as_array()
        .map_or(&definition, |locations| &locations[0]);
    let provider_lines = php_analyzer::document::LineIndex::new(provider_source);
    let parameter =
        provider_lines.position(provider_source, provider_source.find("$amount").unwrap());
    assert_eq!(definition["uri"], provider_uri.as_str(), "{definition}");
    assert_eq!(definition["range"]["start"], json!(parameter));
    let target = query(&mut server, "typeDefinition", "$item->verify()", 2);
    let target = target.as_array().map_or(&target, |locations| &locations[0]);
    assert_eq!(target["uri"], provider_uri.as_str(), "{target}");
    assert_eq!(target["range"]["start"]["line"], 2, "{target}");
    let method = query(
        &mut server,
        "completion",
        "$item->verify()",
        "$item->".len(),
    );
    assert!(
        method["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "verify")
    );
    let report = query(&mut server, "diagnostic", "$bad =", 0);
    let items = report["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{report}");
    assert!(
        items[0]["message"]
            .as_str()
            .unwrap()
            .contains("must be of type int, string given")
    );

    let edited = provider_source
        .replace(
            r"ConstantModel\Original as Product",
            r"ConstantModel\Updated as Product",
        )
        .replace("int $amount", "string $amount");
    server.open_document(provider.clone(), 1, edited);
    let edited_signature = query(
        &mut server,
        "signatureHelp",
        "$selection(amount: 7)",
        "$selection(".len(),
    );
    assert_eq!(
        edited_signature["signatures"][0]["parameters"][0]["label"],
        "string $amount"
    );
    let target = query(&mut server, "typeDefinition", "$item->verify()", 2);
    let target = target.as_array().map_or(&target, |locations| &locations[0]);
    assert_eq!(target["uri"], provider_uri.as_str(), "{target}");
    assert_eq!(target["range"]["start"]["line"], 3, "{target}");
    let method = query(
        &mut server,
        "completion",
        "$item->verify()",
        "$item->".len(),
    );
    assert!(
        method["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "refresh")
    );
    let report = query(&mut server, "diagnostic", "$bad =", 0);
    let items = report["items"].as_array().unwrap();
    assert!(
        items.iter().any(|item| item["message"]
            .as_str()
            .unwrap()
            .contains("must be of type string, int given")),
        "{report}"
    );
    assert!(
        items.iter().all(|item| !item["message"]
            .as_str()
            .unwrap()
            .contains("must be of type int, string given")),
        "{report}"
    );
    assert_eq!(std::fs::read_to_string(provider).unwrap(), provider_source);
}

#[test]
fn factory_callable_index_follows_closed_calls_and_live_dependencies() {
    let workspace = tempfile::tempdir().unwrap();
    let targets = workspace.path().join("targets.php");
    let provider = workspace.path().join("provider.php");
    let factory = workspace.path().join("factory.php");
    let caller = workspace.path().join("caller.php");
    let extra = workspace.path().join("extra.php");
    let targets_source = r#"<?php
namespace Targets;
function first(int $quantity): int { return $quantity; }
function second(int $quantity): int { return $quantity + 1; }
final class Worker {
    private function run(int $quantity): int { return $quantity; }
    public function handler(): \Closure { return \Closure::fromCallable([$this, 'run']); }
}
"#;
    let provider_source = r#"<?php
namespace Provider;
use function Targets\first as selected;
const OPTIONS = ['callback' => selected(...)];
"#;
    let factory_source = r#"<?php
namespace Bridge;
use const Provider\OPTIONS;
function forward(callable $callback): \Closure { return \Closure::fromCallable($callback); }
function relay(bool $choose = false): \Closure {
    $pack = $choose ? OPTIONS : OPTIONS;
    return forward(...$pack);
}
function delegate(): \Closure { return relay(); }
"#;
    let caller_source = r#"<?php
namespace Caller;
use function Bridge\{relay, delegate};
use Targets\Worker;
function dispatch(): int {
    $callback = relay();
    return $callback(quantity: 3) + delegate()(quantity: 5);
}
function dispatch_member(): int {
    return (new Worker)->handler()(quantity: 4);
}
\Closure::fromCallable(relay())(quantity: 9);
"#;
    for (path, source) in [
        (&targets, targets_source),
        (&provider, provider_source),
        (&factory, factory_source),
        (&caller, caller_source),
    ] {
        std::fs::write(path, source).unwrap();
    }
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    server.set_roots(vec![workspace.path().to_owned()]);
    server
        .index
        .index_batch(std::time::Duration::from_secs(5), &server.config);
    server.open_document(targets.clone(), 1, targets_source.into());
    let targets_uri = php_analyzer::uri::from_path(&targets).unwrap();
    let caller_uri = php_analyzer::uri::from_path(&caller).unwrap();
    let provider_uri = php_analyzer::uri::from_path(&provider).unwrap();
    let lines = php_analyzer::document::LineIndex::new(targets_source);
    let at = |needle, within| {
        let position = lines.position(
            targets_source,
            targets_source.find(needle).unwrap() + within,
        );
        json!({"textDocument": {"uri": targets_uri}, "position": position})
    };
    let query = |server: &mut php_analyzer::server::Server, method: &str, params| {
        php_analyzer::protocol::handle_request(
            server,
            Request::new(2.into(), method.into(), params),
        )
        .response_result
    };
    let references = |server: &mut php_analyzer::server::Server, needle, within| {
        let mut params = at(needle, within);
        params["context"] = json!({"includeDeclaration": false});
        let result = query(server, "textDocument/references", params).unwrap();
        result
            .as_array()
            .unwrap()
            .iter()
            .filter(|location| location["uri"] == caller_uri.as_str())
            .count()
    };
    let rename = |server: &mut php_analyzer::server::Server, needle, within, new_name| {
        let mut params = at(needle, within);
        params["newName"] = json!(new_name);
        query(server, "textDocument/rename", params)
    };
    let incoming = |server: &mut php_analyzer::server::Server, needle| {
        let item = query(server, "textDocument/prepareCallHierarchy", at(needle, 1)).unwrap();
        query(
            server,
            "callHierarchy/incomingCalls",
            json!({"item": item[0]}),
        )
        .unwrap()
    };
    let named_offset = "first(int $".len();

    assert_eq!(references(&mut server, "first(int", 1), 3);
    assert_eq!(references(&mut server, "first(int", named_offset), 3);
    let callers = incoming(&mut server, "first(int");
    assert_eq!(callers.as_array().unwrap().len(), 1, "{callers}");
    assert_eq!(callers[0]["from"]["name"], "dispatch");
    assert_eq!(callers[0]["fromRanges"].as_array().unwrap().len(), 2);
    let outgoing = |server: &mut php_analyzer::server::Server| {
        query(
            server,
            "callHierarchy/outgoingCalls",
            json!({"item": callers[0]["from"]}),
        )
        .unwrap()
    };
    let calls = outgoing(&mut server);
    let first = calls
        .as_array()
        .unwrap()
        .iter()
        .find(|call| call["to"]["name"] == "first")
        .unwrap();
    assert_eq!(first["fromRanges"].as_array().unwrap().len(), 2, "{calls}");
    let edit = rename(&mut server, "first(int", named_offset, "units").unwrap();
    let labels = edit["changes"][caller_uri.as_str()].as_array().unwrap();
    assert_eq!(labels.len(), 3, "{edit}");
    assert!(
        labels.iter().all(|edit| edit["newText"] == "units"),
        "{edit}"
    );
    let method = rename(&mut server, "run(int", "run(int $".len(), "size").unwrap();
    assert_eq!(method["changes"][caller_uri.as_str()][0]["newText"], "size");
    assert_eq!(
        incoming(&mut server, "run(int")[0]["from"]["name"],
        "dispatch_member"
    );
    assert_eq!(references(&mut server, "run(int", 1), 1);

    let symbol = rename(&mut server, "first(int", 1, "start").unwrap();
    assert!(symbol["changes"][caller_uri.as_str()].is_null(), "{symbol}");
    assert_eq!(
        symbol["changes"][provider_uri.as_str()][0]["newText"],
        "Targets\\start"
    );

    server.open_document(
        provider.clone(),
        1,
        provider_source.replace("first as selected", "second as selected"),
    );
    assert_eq!(references(&mut server, "first(int", 1), 0);
    assert_eq!(references(&mut server, "second(int", 1), 3);
    let calls = outgoing(&mut server);
    assert!(
        calls
            .as_array()
            .unwrap()
            .iter()
            .any(|call| call["to"]["name"] == "second"),
        "{calls}"
    );
    let changed = rename(&mut server, "second(int", "second(int $".len(), "count").unwrap();
    assert_eq!(
        changed["changes"][caller_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(std::fs::read_to_string(&provider).unwrap(), provider_source);
    server.close_document(&provider);
    assert_eq!(references(&mut server, "first(int", 1), 3);

    for (source, message) in [
        (
            r"<?php function ambiguous(bool $choice): int {
            $callback = $choice ? \Bridge\relay() : \Targets\second(...);
            return $callback(quantity: 9);
        }",
            "different parameters",
        ),
        (
            r"<?php \Bridge\relay()(...($shared = ['quantity' => 4]));",
            "unpacked call",
        ),
        (
            r"<?php function forward_callable(callable $target, array $args): int {
                return $target(...$args);
            }",
            "unresolved indirect callable",
        ),
    ] {
        std::fs::write(&extra, source).unwrap();
        server.index_from_disk(&extra);
        let failure = rename(&mut server, "first(int", named_offset, "units").unwrap_err();
        assert!(failure.message.contains(message), "{failure:?}");
    }
    std::fs::write(
        &extra,
        r"<?php \Closure::fromCallable('Targets\first')(quantity: 4);",
    )
    .unwrap();
    server.index_from_disk(&extra);
    let failure = rename(&mut server, "first(int", 1, "start").unwrap_err();
    assert!(failure.message.contains("name as a string"), "{failure:?}");
    std::fs::remove_file(&extra).unwrap();
    server.index_from_disk(&extra);

    for (path, source) in [(&provider, provider_source), (&factory, factory_source)] {
        std::fs::write(path, format!("{source}\n// externally modified\n")).unwrap();
        assert_eq!(references(&mut server, "first(int", 1), 0);
        let failure = rename(&mut server, "first(int", named_offset, "units").unwrap_err();
        assert!(
            failure.message.contains("unresolved indirect callable"),
            "{failure:?}"
        );
        std::fs::write(path, source).unwrap();
        server.index_from_disk(path);
        assert_eq!(references(&mut server, "first(int", 1), 3);
    }
}

#[test]
fn constant_callable_index_follows_closed_calls_and_live_provider_edits() {
    let workspace = tempfile::tempdir().unwrap();
    let targets = workspace.path().join("targets.php");
    let provider = workspace.path().join("provider.php");
    let caller = workspace.path().join("caller.php");
    let extra = workspace.path().join("extra.php");
    let targets_source = r#"<?php
namespace Targets;
function first(int $quantity): int { return $quantity; }
function second(int $quantity): int { return $quantity + 1; }
final class Worker {
    private static function run(int $quantity): int { return $quantity; }
    public const PRESET = self::run(...);
}
"#;
    let provider_source = r#"<?php
namespace Provider;
use function Targets\first as selected;
const HANDLER = selected(...);
const TABLE = ['call' => HANDLER];
"#;
    let caller_source = r#"<?php
namespace Caller;
use const Provider\HANDLER;
use const Provider\TABLE;
use Targets\Worker;
function dispatch(): int {
    $callback = HANDLER;
    return $callback(quantity: 3) + (TABLE['call'])(quantity: 5);
}
function dispatch_member(): int {
    return (Worker::PRESET)(quantity: 4);
}
(HANDLER)(quantity: 9);
"#;
    for (path, source) in [
        (&targets, targets_source),
        (&provider, provider_source),
        (&caller, caller_source),
    ] {
        std::fs::write(path, source).unwrap();
    }
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    server.set_roots(vec![workspace.path().to_owned()]);
    server
        .index
        .index_batch(std::time::Duration::from_secs(5), &server.config);
    server.open_document(targets.clone(), 1, targets_source.to_owned());
    let targets_uri = php_analyzer::uri::from_path(&targets).unwrap();
    let caller_uri = php_analyzer::uri::from_path(&caller).unwrap();
    let provider_uri = php_analyzer::uri::from_path(&provider).unwrap();
    let lines = php_analyzer::document::LineIndex::new(targets_source);
    let at = |needle: &str, within| {
        let position = lines.position(
            targets_source,
            targets_source.find(needle).unwrap() + within,
        );
        json!({"textDocument": {"uri": targets_uri}, "position": position})
    };
    let query = |server: &mut php_analyzer::server::Server, method: &str, params| {
        php_analyzer::protocol::handle_request(
            server,
            Request::new(2.into(), method.into(), params),
        )
        .response_result
    };
    let references = |server: &mut php_analyzer::server::Server, needle, within| {
        let mut params = at(needle, within);
        params["context"] = json!({"includeDeclaration": false});
        let result = query(server, "textDocument/references", params).unwrap();
        result
            .as_array()
            .unwrap()
            .iter()
            .filter(|location| location["uri"] == caller_uri.as_str())
            .count()
    };
    let rename = |server: &mut php_analyzer::server::Server, needle, within, new| {
        let mut params = at(needle, within);
        params["newName"] = json!(new);
        query(server, "textDocument/rename", params)
    };
    let incoming = |server: &mut php_analyzer::server::Server, needle, within| {
        let hierarchy = query(
            server,
            "textDocument/prepareCallHierarchy",
            at(needle, within),
        )
        .unwrap();
        query(
            server,
            "callHierarchy/incomingCalls",
            json!({"item": hierarchy[0]}),
        )
        .unwrap()
    };

    assert_eq!(references(&mut server, "first(int", 1), 3);
    assert_eq!(
        references(&mut server, "first(int $quantity", "first(int $".len()),
        3
    );
    let callers = incoming(&mut server, "first(int", 1);
    assert_eq!(callers.as_array().unwrap().len(), 1, "{callers}");
    assert_eq!(callers[0]["from"]["name"], "dispatch");
    assert_eq!(callers[0]["fromRanges"].as_array().unwrap().len(), 2);
    let outgoing = query(
        &mut server,
        "callHierarchy/outgoingCalls",
        json!({"item": callers[0]["from"]}),
    )
    .unwrap();
    assert_eq!(outgoing[0]["to"]["name"], "first", "{outgoing}");
    assert_eq!(outgoing[0]["fromRanges"].as_array().unwrap().len(), 2);

    let edit = rename(
        &mut server,
        "first(int $quantity",
        "first(int $".len(),
        "units",
    )
    .unwrap();
    let labels = edit["changes"][caller_uri.as_str()].as_array().unwrap();
    assert_eq!(labels.len(), 3, "{edit}");
    assert!(
        labels.iter().all(|change| change["newText"] == "units"),
        "{edit}"
    );
    let method = rename(&mut server, "run(int $quantity", "run(int $".len(), "size").unwrap();
    assert_eq!(
        method["changes"][caller_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        1,
        "{method}"
    );
    assert_eq!(method["changes"][caller_uri.as_str()][0]["newText"], "size");
    assert_eq!(references(&mut server, "run(int", 1), 1);
    assert_eq!(
        incoming(&mut server, "run(int", 1)[0]["from"]["name"],
        "dispatch_member"
    );
    let symbol = rename(&mut server, "first(int", 1, "start").unwrap();
    assert!(symbol["changes"][caller_uri.as_str()].is_null(), "{symbol}");
    assert_eq!(
        symbol["changes"][provider_uri.as_str()][0]["newText"],
        "Targets\\start",
        "{symbol}"
    );

    server.open_document(
        provider.clone(),
        1,
        provider_source.replace("first as selected", "second as selected"),
    );
    assert_eq!(references(&mut server, "first(int", 1), 0);
    assert_eq!(references(&mut server, "second(int", 1), 3);
    let edit = rename(
        &mut server,
        "second(int $quantity",
        "second(int $".len(),
        "units",
    )
    .unwrap();
    assert_eq!(
        edit["changes"][caller_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        3,
        "{edit}"
    );
    let outgoing = query(
        &mut server,
        "callHierarchy/outgoingCalls",
        json!({"item": callers[0]["from"]}),
    )
    .unwrap();
    assert_eq!(outgoing[0]["to"]["name"], "second", "{outgoing}");
    assert_eq!(std::fs::read_to_string(&provider).unwrap(), provider_source);
    server.close_document(&provider);

    std::fs::write(
        &extra,
        r#"<?php
namespace Caller;
use const Provider\HANDLER;
function ambiguous(bool $choice): int {
    $callback = $choice ? HANDLER : \Targets\second(...);
    return $callback(quantity: 9);
}
"#,
    )
    .unwrap();
    server.index_from_disk(&extra);
    let failure = rename(
        &mut server,
        "first(int $quantity",
        "first(int $".len(),
        "units",
    )
    .unwrap_err();
    assert!(
        failure.message.contains("different parameters"),
        "{failure:?}"
    );
    std::fs::remove_file(&extra).unwrap();
    server.index_from_disk(&extra);

    std::fs::write(
        &extra,
        r#"<?php
namespace Caller;
use const Provider\HANDLER;
function unpack(): int { return (HANDLER)(...['quantity' => 4]); }
"#,
    )
    .unwrap();
    server.index_from_disk(&extra);
    let renamed = rename(
        &mut server,
        "first(int $quantity",
        "first(int $".len(),
        "units",
    )
    .unwrap();
    let extra_uri = php_analyzer::uri::from_path(&extra).unwrap();
    let caller_edits = renamed["changes"][extra_uri.as_str()].as_array().unwrap();
    assert_eq!(caller_edits.len(), 1, "{renamed}");
    assert_eq!(caller_edits[0]["newText"], "units");

    std::fs::write(
        &extra,
        r#"<?php
namespace Caller;
const STRING_HANDLER = 'Targets\\first';
function by_name(): int { return (STRING_HANDLER)(quantity: 4); }
"#,
    )
    .unwrap();
    server.index_from_disk(&extra);
    let failure = rename(&mut server, "first(int", 1, "start").unwrap_err();
    assert!(failure.message.contains("name as a string"), "{failure:?}");
    std::fs::remove_file(&extra).unwrap();
    server.index_from_disk(&extra);

    std::fs::write(
        &provider,
        format!("{provider_source}\n// externally modified\n"),
    )
    .unwrap();
    let failure = rename(
        &mut server,
        "first(int $quantity",
        "first(int $".len(),
        "units",
    )
    .unwrap_err();
    assert!(failure.message.contains("unresolved"), "{failure:?}");
}

#[test]
fn inferred_callable_return_diagnostics_refresh_after_body_only_edits() {
    use std::time::{Duration, Instant};

    let workspace = tempfile::tempdir().unwrap();
    let provider = workspace.path().join("provider.php");
    let relay = workspace.path().join("relay.php");
    let consumer = workspace.path().join("consumer.php");
    let provider_source = r#"<?php
namespace Unrelated;
class Marker {}

namespace Library;
use Closure as Returned;
function factory(): Returned {
    return fn(string $arg): string => (string) $arg;
}
"#;
    let relay_source = r#"<?php
namespace Relay;
use function Library\factory as create;
function relay(): \Closure {
    return create();
}
"#;
    let consumer_source = r#"<?php
namespace Consumer;
use function Library\factory;
use function Relay\relay;
/** @param callable(): callable(int): string $factory */
function install(callable $factory): void {}
install(factory(...));
install(relay(...));
"#;
    std::fs::write(&provider, provider_source).unwrap();
    std::fs::write(&relay, relay_source).unwrap();
    std::fs::write(&consumer, consumer_source).unwrap();
    let root_uri = php_analyzer::uri::from_path(workspace.path()).unwrap();
    let consumer_uri = php_analyzer::uri::from_path(&consumer).unwrap();
    let provider_uri = php_analyzer::uri::from_path(&provider).unwrap();
    let (server, client) = Connection::memory();
    let handle = std::thread::spawn(move || php_analyzer::run(server));
    let send = |message| client.sender.send(message).unwrap();
    let next = |wanted: &dyn Fn(&Message) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let message = client
                .receiver
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("waiting for the diagnostic notification");
            if wanted(&message) {
                break message;
            }
        }
    };
    send(
        Request::new(
            1.into(),
            "initialize".into(),
            json!({
                "capabilities": {"textDocument": {"publishDiagnostics": {"versionSupport": true}}},
                "rootUri": root_uri,
                "initializationOptions": {"diagnostics": {"typeErrors": true}}
            }),
        )
        .into(),
    );
    assert!(recv_response(&client).response_result.is_ok());
    send(notification("initialized"));
    next(&|message| {
        matches!(message, Message::Notification(notification)
        if notification.method == "window/logMessage"
        && notification.params["message"].as_str().is_some_and(|text| text.starts_with("php-analyzer: indexing complete")))
    });

    let consumer_report = |has_items| {
        let Message::Notification(notification) = next(&|message| {
            matches!(message, Message::Notification(notification)
                if notification.method == "textDocument/publishDiagnostics"
                && notification.params["uri"] == consumer_uri.as_str()
                && notification.params["diagnostics"].as_array().is_some_and(|items| items.is_empty() != has_items))
        }) else {
            unreachable!();
        };
        assert_eq!(notification.params["version"], 1);
        notification.params
    };
    send(did_open(&consumer, consumer_source));
    let report = consumer_report(true);
    let items = report["diagnostics"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{report}");
    for item in items {
        assert!(
            item["message"]
                .as_str()
                .unwrap()
                .contains("callback parameter #1 cannot accept int"),
            "{report}"
        );
    }

    send(did_open(&provider, provider_source));
    send(
        Notification::new(
            "textDocument/didChange".into(),
            json!({
                "textDocument": {"uri": provider_uri, "version": 2},
                "contentChanges": [{"text": provider_source.replace("fn(string", "fn(int")}],
            }),
        )
        .into(),
    );
    consumer_report(false);
    assert_eq!(std::fs::read_to_string(provider).unwrap(), provider_source);
    send(request(2, "shutdown"));
    next(&|message| matches!(message, Message::Response(reply) if reply.id == 2.into()));
    send(notification("exit"));
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn dependencies_refresh_open_diagnostics_for_push_and_pull_clients() {
    use std::time::{Duration, Instant};

    for pull in [false, true] {
        let directory = std::env::temp_dir().join(format!(
            "php-analyzer-dependent-diagnostics-{}-{pull}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let consumer = directory.join("consumer.php");
        let provider = directory.join("provider.php");
        let source = "<?php new PublishedDependency(); finish(); echo 'done';";
        let dependency = "<?php class PublishedDependency {} function finish(): void {}";
        std::fs::write(&consumer, source).unwrap();
        let consumer_uri = php_analyzer::uri::from_path(&consumer).unwrap();
        let provider_uri = php_analyzer::uri::from_path(&provider).unwrap();
        let root_uri = php_analyzer::uri::from_path(&directory).unwrap();
        let (server, client) = Connection::memory();
        let handle = std::thread::spawn(move || php_analyzer::run(server));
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
            json!({"textDocument":{"diagnostic":{}},"workspace":{"diagnostics":{"refreshSupport":true}}})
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
            && notification.params["message"].as_str().is_some_and(|text| text.starts_with("php-analyzer: indexing complete")))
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
                "textDocument": {"uri": php_analyzer::uri::from_path(&metadata).unwrap(), "version": 2},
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_analyzer::document::LineIndex::new(text);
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_analyzer::document::LineIndex::new(text);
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
fn invokable_parameter_rename_follows_dispatch_and_callable_captures() {
    let workspace = tempfile::tempdir().unwrap();
    let contract = workspace.path().join("contract.php");
    let handlers = workspace.path().join("handlers.php");
    let callers = workspace.path().join("callers.php");
    let extra = workspace.path().join("extra.php");
    let contract_source = r#"<?php
namespace Handlers;
interface Action { public function __invoke(int $value, int $scale = 2): int; }
abstract class Base implements Action {
    public function __invoke(int $base, int $scale = 2): int { return $base * $scale; }
}
"#;
    let handlers_source = r#"<?php
namespace Handlers;
final class Child extends Base {
    public function __invoke(int $request, int $scale = 2): int { return $request * $scale + 1; }
}
final class Sibling extends Base {
    public function __invoke(int $amount, int $scale = 2): int { return $amount * $scale + 2; }
}
final class Unrelated {
    public function __invoke(int $request): int { return $request + 100; }
}
function make(): Action { return new Child; }
function convert(Action $action): \Closure { return \Closure::fromCallable($action); }
"#;
    let callers_source = r#"<?php
namespace Consumers;
use Handlers\{Action, Child, Sibling, Unrelated};
use function Handlers\{make, convert};
function dispatch(Action $action, Child $child, Sibling $sibling, Unrelated $other): array {
    $captured = $action(...);
    $explicit = $child->__invoke(...);
    $converted = \Closure::fromCallable($action);
    $fromFactory = make()(...);
    $forwarded = convert($action);
    return [
        $action(request: 4),
        $child->__invoke(scale: 3, request: 2),
        $captured(request: 6),
        $explicit(request: 3),
        $converted(request: 5),
        $fromFactory(request: 2),
        $forwarded(request: 10),
        $sibling(amount: 4),
        \Closure::fromCallable([$child, '__invoke'])(request: 7),
        make()(request: 8),
        $other(request: 9),
    ];
}
\Handlers\make()(request: 11);
"#;
    for (path, source) in [
        (&contract, contract_source),
        (&handlers, handlers_source),
        (&callers, callers_source),
    ] {
        std::fs::write(path, source).unwrap();
    }
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    server.set_roots(vec![workspace.path().to_owned()]);
    server
        .index
        .index_batch(std::time::Duration::from_secs(5), &server.config);
    server.open_document(contract.clone(), 1, contract_source.into());
    let contract_uri = php_analyzer::uri::from_path(&contract).unwrap();
    let handlers_uri = php_analyzer::uri::from_path(&handlers).unwrap();
    let callers_uri = php_analyzer::uri::from_path(&callers).unwrap();
    let lines = php_analyzer::document::LineIndex::new(contract_source);
    let at = |needle: &str, within| {
        let position = lines.position(
            contract_source,
            contract_source.find(needle).unwrap() + within,
        );
        json!({"textDocument": {"uri": contract_uri}, "position": position})
    };
    let query = |server: &mut php_analyzer::server::Server, method: &str, params| {
        php_analyzer::protocol::handle_request(
            server,
            Request::new(2.into(), method.into(), params),
        )
        .response_result
    };
    let rename = |server: &mut php_analyzer::server::Server, needle, within, new_name| {
        let mut params = at(needle, within);
        params["newName"] = json!(new_name);
        query(server, "textDocument/rename", params)
    };
    let edit = rename(&mut server, "int $value", "int $".len(), "payload").unwrap();
    assert_eq!(
        edit["changes"][contract_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        3,
        "{edit}"
    );
    assert_eq!(
        edit["changes"][handlers_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        4,
        "{edit}"
    );
    let calls = edit["changes"][callers_uri.as_str()].as_array().unwrap();
    let expected: Vec<_> = callers_source
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.contains("$other("))
        .filter_map(|(line, text)| {
            let column = text.find("request:").or_else(|| text.find("amount:"))?;
            Some(json!({
                "start": {"line": line, "character": column},
                "end": {"line": line, "character": column + text[column..].find(':').unwrap()},
            }))
        })
        .collect();
    assert_eq!(calls.len(), expected.len(), "{edit}");
    assert!(
        calls
            .iter()
            .all(|edit| edit["newText"] == "payload" && expected.contains(&edit["range"])),
        "{edit}"
    );
    let failure = rename(&mut server, "__invoke(int $value", 1, "run").unwrap_err();
    assert!(failure.message.contains("magic method"), "{failure:?}");

    std::fs::write(
        &extra,
        r"<?php function wrap(object $handler): \Closure {
            return function (int $input) use ($handler): int {
                return $handler->__invoke(...\func_get_args());
            };
        }
        final class NamedFunction {
            private static function check(string $target): void {}
            public static function forward(string $target, mixed ...$arguments): mixed {
                self::check($target);
                return $target(...$arguments);
            }
        }",
    )
    .unwrap();
    server.index_from_disk(&extra);
    assert_eq!(
        rename(&mut server, "int $value", "int $".len(), "payload").unwrap(),
        edit
    );

    std::fs::write(
        &extra,
        r"<?php namespace Forwarding;
        function factory(string $name): \Closure {
            $name = ltrim($name);
            if (!\function_exists($name)) { throw new \InvalidArgumentException(); }
            explode('\\', $name);
            return fn (...$args) => $name(...$args);
        }",
    )
    .unwrap();
    server.index_from_disk(&extra);
    assert_eq!(
        rename(&mut server, "int $value", "int $".len(), "payload").unwrap(),
        edit
    );

    let provider = workspace.path().join("handle_name.php");
    std::fs::write(
        &provider,
        r"<?php namespace Names; function getTarget(): string { return 'strlen'; }",
    )
    .unwrap();
    server.index_from_disk(&provider);
    std::fs::write(
        &extra,
        r"<?php namespace Forwarding;
        function forward(array $args): int { return \Names\getTarget()(...$args); }",
    )
    .unwrap();
    server.index_from_disk(&extra);
    assert_eq!(
        rename(&mut server, "int $value", "int $".len(), "payload").unwrap(),
        edit
    );
    let replacement = r"<?php namespace Names;
        function getTarget(): \Handlers\Child { return new \Handlers\Child; }";
    std::fs::write(&provider, replacement).unwrap();
    let failure = rename(&mut server, "int $value", "int $".len(), "payload").unwrap_err();
    assert!(
        failure.message.contains("unresolved indirect"),
        "{failure:?}"
    );
    server.open_document(provider, 1, replacement.into());
    let failure = rename(&mut server, "int $value", "int $".len(), "payload").unwrap_err();
    assert!(failure.message.contains("unpacked call"), "{failure:?}");

    let keys = workspace.path().join("argument_keys.php");
    let scale_only = r"<?php namespace Forwarding; const OPTIONS = ['scale' => 3];";
    std::fs::write(&keys, scale_only).unwrap();
    server.index_from_disk(&keys);
    std::fs::write(
        &extra,
        r"<?php namespace Forwarding;
        function by_position(callable $handler, int $input): int {
            return $handler(...['0' => $input]);
        }
        function by_other_key(callable $handler): int {
            return $handler(...['scale' => 4]);
        }
        function from_constant(callable $handler): int { return $handler(...OPTIONS); }
        function mixed_args(): int { return \Handlers\make()(...OPTIONS, request: 7); }",
    )
    .unwrap();
    server.index_from_disk(&extra);
    let mut mixed_edit = rename(&mut server, "int $value", "int $".len(), "payload").unwrap();
    let extra_uri = php_analyzer::uri::from_path(&extra).unwrap();
    let edit_at_extra = mixed_edit["changes"]
        .as_object_mut()
        .unwrap()
        .remove(extra_uri.as_str())
        .unwrap();
    assert_eq!(edit_at_extra.as_array().unwrap().len(), 1);
    assert_eq!(edit_at_extra[0]["newText"], "payload");
    assert_eq!(mixed_edit, edit);

    let updated_keys = r"<?php namespace Forwarding; const OPTIONS = ['payload' => 7];";
    std::fs::write(&keys, updated_keys).unwrap();
    let stale = rename(&mut server, "int $value", "int $".len(), "payload").unwrap_err();
    assert!(stale.message.contains("unpacked") || stale.message.contains("unresolved"));
    server.open_document(keys.clone(), 1, updated_keys.into());
    let name_collision = rename(&mut server, "int $value", "int $".len(), "payload").unwrap_err();
    assert!(
        name_collision.message.contains("unpacked")
            || name_collision.message.contains("unresolved")
    );
    server.open_document(keys, 2, scale_only.into());

    for (source, message) in [
        (
            r"<?php function ambiguous(\Handlers\Child|\Handlers\Unrelated $handler): int {
            $captured = $handler(...);
            return $captured(request: 42);
        }",
            "different parameters",
        ),
        (
            r"<?php namespace Forwarding;
            function factory(string $name, callable $replace): \Closure {
                $name = ltrim($name);
                $replace($name);
                return fn (...$args) => $name(...$args);
            }",
            "unresolved indirect callable",
        ),
        (
            r"<?php namespace Forwarding;
            function parts(string &$name): void { $name = new \Handlers\Child; }
            function factory(string $name): \Closure {
                $name = ltrim($name);
                parts($name);
                return fn (...$args) => $name(...$args);
            }",
            "unresolved indirect callable",
        ),
        (
            r"<?php \Handlers\make()(...['request' => 3], ...['request' => 4]);",
            "new parameter name",
        ),
        (
            r"<?php namespace Custom;
            function func_get_args(): array { return ['request' => 1]; }
            function wrapper(object $handler): int { return $handler->__invoke(...func_get_args()); }",
            "named caller's method",
        ),
        (
            r"<?php class Conflict extends \Handlers\Base {
            public function __invoke(int $input, int $value = 2): int { return $input + $value; }
        }",
            "different slot",
        ),
        (
            r"<?php function unknown(callable $handler): int { return $handler(request: 1); }",
            "unresolved callable",
        ),
        (
            r"<?php function dispatch_opaque(callable $handler, array $args): int {
                return $handler(...$args);
            }
            dispatch_opaque(\Handlers\make(), ['request' => 4]);",
            "unresolved indirect callable",
        ),
        (
            r"<?php function dispatch_member(object $handler, string $method, array $args): int {
                return $handler->$method(...$args);
            }",
            "unresolved indirect callable",
        ),
        (
            r"<?php function dispatch_static(string $class, string $method, array $args): int {
                return $class::$method(...$args);
            }",
            "unresolved indirect callable",
        ),
        (
            r"<?php function dispatch_loop(string $name, array $args): void {
                while (true) {
                    $name(...$args);
                    $name = new \Handlers\Child;
                }
            }",
            "unresolved indirect callable",
        ),
        (
            r"<?php
            function swap(\Handlers\Action &$handler): void { $handler = new \Handlers\Sibling; }
            function after_swap(\Handlers\Action $handler): int {
                swap($handler);
                return $handler(amount: 1);
            }",
            "unresolved indirect callable",
        ),
    ] {
        std::fs::write(&extra, source).unwrap();
        server.index_from_disk(&extra);
        let failure = rename(&mut server, "int $value", "int $".len(), "payload").unwrap_err();
        assert!(failure.message.contains(message), "{failure:?}");
    }
    std::fs::remove_file(&extra).unwrap();
    server.index_from_disk(&extra);
    std::fs::write(&callers, format!("{callers_source}\n// Edited on disk\n")).unwrap();
    let failure = rename(&mut server, "int $value", "int $".len(), "payload").unwrap_err();
    assert!(
        failure.message.contains("changed since indexing"),
        "{failure:?}"
    );
}

#[test]
fn user_array_wrapper_chains_follow_live_routes_across_files() {
    let workspace = tempfile::tempdir().unwrap();
    let model = workspace.path().join("model.php");
    let wrapper = workspace.path().join("wrapper.php");
    let bridge = workspace.path().join("bridge.php");
    let callers = workspace.path().join("callers.php");
    let extra = workspace.path().join("extra.php");
    let model_source = r"<?php namespace Model;
function measure(int $digits): int { return $digits + 1; }
function other(int $digits): int { return $digits + 2; }";
    let wrapper_source = r"<?php namespace Forwarders;
use function call_user_func_array as invoke;
function render(array $args): int {
    $copy = $args;
    return invoke('Model\measure', $copy);
}
function renderOther(array $args): int {
    return invoke('Model\other', $args);
}";
    let bridge_source = r"<?php namespace Bridge;
use function Forwarders\render as forward;
function middle(array $payload): int {
    $copy = $payload;
    return forward(args: $copy);
}
function outer(array $payload): int {
    return middle($payload);
}";
    let callers_source = r#"<?php namespace Consumer;
use function Forwarders\render as draw;
use function Bridge\outer as layered;
echo draw([/* 🧪 */ "dig\x69ts" => 4]);
echo draw(args: ['digits' => 7]);
echo layered(payload: ['digits' => 11]);
echo draw([9]);"#;
    for (path, source) in [
        (&model, model_source),
        (&wrapper, wrapper_source),
        (&bridge, bridge_source),
        (&callers, callers_source),
    ] {
        std::fs::write(path, source).unwrap();
    }
    let (connection, _client) = Connection::memory();
    let mut server =
        php_analyzer::server::Server::new(connection, php_analyzer::config::Config::default());
    server.set_roots(vec![workspace.path().to_owned()]);
    server
        .index
        .index_batch(std::time::Duration::from_secs(5), &server.config);
    server.open_document(model.clone(), 1, model_source.into());
    server.open_document(callers.clone(), 1, callers_source.into());
    let model_uri = php_analyzer::uri::from_path(&model).unwrap();
    let callers_uri = php_analyzer::uri::from_path(&callers).unwrap();
    let at = |uri: &lsp_types::Uri, source: &str, marker: &str, within| {
        let lines = php_analyzer::document::LineIndex::new(source);
        json!({"textDocument": {"uri": uri},
               "position": lines.position(source, source.find(marker).unwrap() + within)})
    };
    let query = |server: &mut php_analyzer::server::Server, method: &str, params| {
        php_analyzer::protocol::handle_request(
            server,
            Request::new(2.into(), method.into(), params),
        )
        .response_result
    };
    let key = at(&callers_uri, callers_source, r"dig\x69ts", 3);
    let chained_key = at(&callers_uri, callers_source, "'digits' => 11", 3);
    let parameter = at(&model_uri, model_source, "int $digits", 5);
    let mut parameter_rename = parameter.clone();
    parameter_rename["newName"] = json!("precision");

    for origin in [&key, &chained_key] {
        let definition = query(&mut server, "textDocument/definition", origin.clone()).unwrap();
        assert_eq!(definition["uri"], model_uri.as_str(), "{definition}");
        assert_eq!(definition["range"]["start"]["line"], 1);
    }
    let mut references = parameter.clone();
    references["context"] = json!({"includeDeclaration": false});
    let references = query(&mut server, "textDocument/references", references).unwrap();
    assert_eq!(
        references
            .as_array()
            .unwrap()
            .iter()
            .filter(|hit| hit["uri"] == callers_uri.as_str())
            .count(),
        3
    );
    let edits = query(&mut server, "textDocument/rename", parameter_rename.clone()).unwrap();
    assert_eq!(
        edits["changes"][model_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        edits["changes"][callers_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        3
    );

    for source in [
        r"<?php $saved = ['digits' => 8]; \Forwarders\render($saved);",
        r"<?php $callback = \Forwarders\render(...); $callback(['digits' => 8]);",
        r"<?php \call_user_func('Forwarders\render', ['digits' => 8]);",
        r"<?php function invokeDynamic(callable $callback): void { $callback(['digits' => 8]); }",
        r"<?php function mapDynamic(callable $callback): void { array_map($callback, [['digits' => 8]]); }",
        r"<?php function unpackDynamic(callable $callback): void { call_user_func(...[$callback, ['digits' => 8]]); }",
        r"<?php function reflectDynamic(\ReflectionFunction $function): void { $function->invokeArgs([['digits' => 8]]); }",
        r"<?php $callback = \Bridge\outer(...); $callback(['digits' => 8]);",
        r"<?php \call_user_func('Bridge\middle', ['digits' => 8]);",
        r"<?php \Bridge\outer(['precision' => 1, 'digits' => 8]);",
    ] {
        std::fs::write(&extra, source).unwrap();
        server.index_from_disk(&extra);
        assert!(
            query(&mut server, "textDocument/rename", parameter_rename.clone()).is_err(),
            "{source}"
        );
    }
    std::fs::remove_file(&extra).unwrap();
    server.index_from_disk(&extra);

    let rerouted_bridge =
        bridge_source.replace("middle($payload)", r"\Forwarders\renderOther($payload)");
    std::fs::write(&bridge, rerouted_bridge).unwrap();
    assert!(
        query(&mut server, "textDocument/definition", chained_key.clone())
            .unwrap()
            .is_null()
    );
    assert!(query(&mut server, "textDocument/rename", parameter_rename.clone()).is_err());
    server.index_from_disk(&bridge);
    let definition = query(&mut server, "textDocument/definition", chained_key.clone()).unwrap();
    assert_eq!(definition["range"]["start"]["line"], 2, "{definition}");
    for (original, replacement) in [
        ("forward(args: $copy)", "outer($copy)"),
        ("forward(args: $copy)", "forward(missing: $copy)"),
    ] {
        std::fs::write(&bridge, bridge_source.replace(original, replacement)).unwrap();
        server.index_from_disk(&bridge);
        assert!(
            query(&mut server, "textDocument/definition", chained_key.clone())
                .unwrap()
                .is_null()
        );
    }
    std::fs::write(&bridge, bridge_source).unwrap();
    server.index_from_disk(&bridge);

    let retargeted = wrapper_source.replace(r"Model\measure", r"Model\other");
    std::fs::write(&wrapper, &retargeted).unwrap();
    assert!(
        query(&mut server, "textDocument/definition", key.clone())
            .unwrap()
            .is_null()
    );
    assert!(query(&mut server, "textDocument/rename", parameter_rename).is_err());
    server.index_from_disk(&wrapper);
    for origin in [key, chained_key] {
        let definition = query(&mut server, "textDocument/definition", origin).unwrap();
        assert_eq!(definition["range"]["start"]["line"], 2, "{definition}");
    }
}

#[test]
fn shared_array_keys_follow_exception_states_and_finally_exits() {
    let workspace = tempfile::tempdir().unwrap();
    let target = workspace.path().join("target.php");
    let bridge = workspace.path().join("bridge.php");
    let caller = workspace.path().join("caller.php");
    let extra = workspace.path().join("extra.php");
    let target_source = r"<?php namespace Model;
function size(int $width): int { return $width + 1; }";
    let bridge_source = r"<?php namespace Bridge;
function leaf(array $vars): int { return \call_user_func_array('Model\size', $vars); }
function send(array $payload): int { return leaf(vars: $payload); }";
    let caller_source = r#"<?php namespace App;
use function Bridge\send;
function early(int $divisor): int {
    $pack = [/* 🧪 */ "wi\x64th" => 21];
    try {
        $pack = ['width' => 22 % $divisor];
    } catch (\DivisionByZeroError) {
        send(payload: $pack);
        $pack = ['width' => 24];
    } finally {
        send($pack);
    }
    return send($pack);
}
function caught(): int {
    try {
        throw new \RuntimeException('caught');
    } catch (\Throwable $error) {
        $pack = ['width' => 31];
    } finally {
        send($pack);
    }
    return send($pack);
}
function loop_exit(int $limit): int {
    $pack = ['width' => 36];
    for ($i = 0; $i < $limit; ++$i) {
        try {
            $pack = ['width' => 38];
            if ($i === 0) { continue; }
            break;
        } finally {
            send($pack);
        }
    }
    return send($pack);
}
function overridden(): int {
    $pack = ['width' => 41];
    try {
        return send($pack);
    } finally {
        $pack = ['width' => 42];
        return send($pack);
    }
}
function nested(): int {
    $pack = ['width' => 53];
    try {
        try {
            throw new \RuntimeException;
        } finally {
            $pack = ['width' => 54];
        }
    } catch (\Throwable) {
        return send($pack);
    }
    return 0;
}
final class Discarded extends \Exception {
    public function __construct(private bool $fail) {}
    public function __destruct() {
        if ($this->fail) { throw new \OverflowException; }
    }
}
function discarded(bool $fail): int {
    $pack = ['width' => 60];
    try {
        try {
            if ($fail) { throw new Discarded(true); }
            throw new Discarded(false);
        } catch (\Throwable) {
            $pack = ['width' => 61];
        }
    } catch (\OverflowException) {
        return send($pack);
    }
    return send($pack);
}"#;
    for (path, source) in [
        (&target, target_source),
        (&bridge, bridge_source),
        (&caller, caller_source),
    ] {
        std::fs::write(path, source).unwrap();
    }
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    server.set_roots(vec![workspace.path().to_owned()]);
    server
        .index
        .index_batch(std::time::Duration::from_secs(5), &server.config);
    server.open_document(target.clone(), 1, target_source.into());
    server.open_document(caller.clone(), 1, caller_source.into());
    let target_uri = php_analyzer::uri::from_path(&target).unwrap();
    let caller_uri = php_analyzer::uri::from_path(&caller).unwrap();
    let at = |uri: &lsp_types::Uri, text: &str, marker: &str, within| {
        let lines = php_analyzer::document::LineIndex::new(text);
        json!({"textDocument": {"uri": uri},
               "position": lines.position(text, text.find(marker).unwrap() + within)})
    };
    let ask = |server: &mut php_analyzer::server::Server, method: &str, params| {
        php_analyzer::protocol::handle_request(
            server,
            Request::new(2.into(), method.into(), params),
        )
        .response_result
    };
    let keys = [
        r"wi\x64th",
        "'width' => 22",
        "'width' => 24",
        "'width' => 31",
        "'width' => 36",
        "'width' => 38",
        "'width' => 41",
        "'width' => 42",
        "'width' => 54",
        "'width' => 60",
        "'width' => 61",
    ];
    for key in keys {
        let location = ask(
            &mut server,
            "textDocument/definition",
            at(&caller_uri, caller_source, key, 3),
        )
        .unwrap();
        assert_eq!(location["uri"], target_uri.as_str(), "{key}: {location}");
        assert_eq!(location["range"]["start"]["line"], 1);
    }
    assert!(
        ask(
            &mut server,
            "textDocument/definition",
            at(&caller_uri, caller_source, "'width' => 53", 3)
        )
        .unwrap()
        .is_null()
    );
    let parameter = at(&target_uri, target_source, "int $width", 6);
    let mut references = parameter.clone();
    references["context"] = json!({"includeDeclaration": false});
    let refs = ask(&mut server, "textDocument/references", references.clone()).unwrap();
    assert_eq!(refs.as_array().unwrap().len(), keys.len() + 1, "{refs}");
    let mut rename = parameter;
    rename["newName"] = json!("breadth");
    let edits = ask(&mut server, "textDocument/rename", rename.clone()).unwrap();
    assert_eq!(
        edits["changes"][caller_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        keys.len()
    );
    assert_eq!(
        edits["changes"][target_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let shadowed_source = r"<?php function shadowed(): int {
        $pack = ['width' => 100];
        try { throw new \RuntimeException; }
        catch (\RuntimeException $pack) { return \Bridge\send($pack); }
    }";
    std::fs::write(&extra, shadowed_source).unwrap();
    server.index_from_disk(&extra);
    assert!(ask(&mut server, "textDocument/rename", rename).is_err());
    assert_eq!(
        ask(&mut server, "textDocument/references", references).unwrap(),
        refs
    );
}

#[test]
fn shared_array_keys_follow_loop_headers_and_exits() {
    let workspace = tempfile::tempdir().unwrap();
    let target = workspace.path().join("target.php");
    let relay = workspace.path().join("relay.php");
    let caller = workspace.path().join("caller.php");
    let extra = workspace.path().join("extra.php");
    let target_source = r"<?php namespace Model;
function size(int $width): int { return $width + 1; }";
    let relay_source = r"<?php namespace Relay;
function leaf(array $args): int { return \call_user_func_array('Model\size', $args); }
function send(array $payload): int { return leaf(args: $payload); }";
    let caller_source = r#"<?php namespace App;
use function Relay\send;
function pretest(int $limit): int {
    $i = 0;
    $pack = [/* 🧪 */ "wi\x64th" => 5];
    while ($i < $limit) {
        ++$i;
        $copy = $pack;
        send($copy);
        $pack = ['width' => 10 + $i];
        if ($i === 1) { continue; }
        if ($i === 2) { break; }
    }
    return send(payload: $pack);
}
function posttest(): int {
    do { $pack = ['width' => 12]; } while (false);
    return send($pack);
}
function nested(int $limit): int {
    $pack = ['width' => 15];
    for ($i = 0; $i < $limit; $i++) {
        while (true) {
            $pack = ['width' => 17 + $i];
            continue 2;
        }
    }
    return send($pack);
}
function each(array $items): int {
    $pack = ['width' => 20];
    foreach ($items as $index => $value) {
        $pack = ['width' => 21 + $index + $value];
        send($pack);
    }
    return send($pack);
}
function leave(bool $flag): int {
    do {
        while (true) {
            $pack = ['width' => 32];
            break 2;
        }
    } while ($flag);
    while (false) { $untouched = ['width' => 99]; }
    return send($pack);
}"#;
    for (path, source) in [
        (&target, target_source),
        (&relay, relay_source),
        (&caller, caller_source),
    ] {
        std::fs::write(path, source).unwrap();
    }
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    server.set_roots(vec![workspace.path().to_owned()]);
    server
        .index
        .index_batch(std::time::Duration::from_secs(5), &server.config);
    server.open_document(target.clone(), 1, target_source.into());
    server.open_document(caller.clone(), 1, caller_source.into());
    let target_uri = php_analyzer::uri::from_path(&target).unwrap();
    let caller_uri = php_analyzer::uri::from_path(&caller).unwrap();
    let at = |uri: &lsp_types::Uri, text: &str, marker: &str, within| {
        let lines = php_analyzer::document::LineIndex::new(text);
        json!({"textDocument": {"uri": uri},
               "position": lines.position(text, text.find(marker).unwrap() + within)})
    };
    let ask = |server: &mut php_analyzer::server::Server, method: &str, params| {
        php_analyzer::protocol::handle_request(
            server,
            Request::new(2.into(), method.into(), params),
        )
        .response_result
    };
    let keys = [
        r"wi\x64th",
        "'width' => 10",
        "'width' => 12",
        "'width' => 15",
        "'width' => 17",
        "'width' => 20",
        "'width' => 21",
        "'width' => 32",
    ];
    for key in keys {
        let location = ask(
            &mut server,
            "textDocument/definition",
            at(&caller_uri, caller_source, key, 3),
        )
        .unwrap();
        assert_eq!(location["uri"], target_uri.as_str(), "{key}: {location}");
        assert_eq!(location["range"]["start"]["line"], 1);
    }
    assert!(
        ask(
            &mut server,
            "textDocument/definition",
            at(&caller_uri, caller_source, "'width' => 99", 3)
        )
        .unwrap()
        .is_null()
    );
    let parameter = at(&target_uri, target_source, "int $width", 6);
    let mut references = parameter.clone();
    references["context"] = json!({"includeDeclaration": false});
    let refs = ask(&mut server, "textDocument/references", references.clone()).unwrap();
    assert_eq!(refs.as_array().unwrap().len(), keys.len() + 1, "{refs}");
    let mut rename = parameter;
    rename["newName"] = json!("breadth");
    let edits = ask(&mut server, "textDocument/rename", rename.clone()).unwrap();
    assert_eq!(
        edits["changes"][caller_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        keys.len()
    );
    assert_eq!(
        edits["changes"][target_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    for source in [
        r"<?php function optional(bool $run) {
            while ($run) { $args = ['width' => 42]; break; }
            return \Relay\send($args);
        }",
        r"<?php function observed() {
            $args = ['width' => 42];
            while (count($args)) { \Relay\send($args); break; }
        }",
        r"<?php function retain(array &$arg): void { $GLOBALS['held'] =& $arg; }
        function captured() {
            $args = ['seed' => 0];
            retain($args);
            $args = ['width' => 42];
            return \Relay\send($args);
        }",
        r"<?php function refs(array $items) {
            $args = ['width' => 42];
            foreach ($items as &$value) { \Relay\send($args); }
        }",
    ] {
        std::fs::write(&extra, source).unwrap();
        server.index_from_disk(&extra);
        assert!(
            ask(&mut server, "textDocument/rename", rename.clone()).is_err(),
            "{source}"
        );
        assert_eq!(
            ask(&mut server, "textDocument/references", references.clone()).unwrap(),
            refs,
            "{source}"
        );
    }
    std::fs::write(
        &extra,
        r"<?php function disjoint() {
        $scratch = ['seed' => 0];
        sort($scratch);
        $args = ['width' => 42];
        return \Relay\send($args);
    }",
    )
    .unwrap();
    server.index_from_disk(&extra);
    let edit = ask(&mut server, "textDocument/rename", rename).unwrap();
    let uri = php_analyzer::uri::from_path(&extra).unwrap();
    assert_eq!(edit["changes"][uri.as_str()].as_array().unwrap().len(), 1);
}

#[test]
fn shared_array_keys_follow_all_user_wrapper_consumers() {
    let workspace = tempfile::tempdir().unwrap();
    let target = workspace.path().join("target.php");
    let bridge = workspace.path().join("bridge.php");
    let caller = workspace.path().join("caller.php");
    let extra = workspace.path().join("extra.php");
    let target_source = r"<?php namespace Model;
function measure(int $digits): int { return $digits + 1; }
function other(int $digits): int { return $digits + 2; }";
    let bridge_source = r"<?php namespace Relay;
function leaf(array $args): int { return \call_user_func_array('Model\measure', $args); }
function outer(array $payload): int { return leaf(args: $payload); }
function different(array $args): int { return \call_user_func_array('Model\other', $args); }";
    let caller_source = r#"<?php namespace Client;
use function Relay\outer as dispatch;
function choose(bool $first): int {
    if ($first) {
        $pack = [/* 🧪 */ "dig\x69ts" => 3];
    } else {
        $pack = ['digits' => 8];
    }
    $copy = $pack;
    dispatch(payload: $copy);
    return \call_user_func_array('Model\measure', $pack);
}
class Worker {
    public function run(): int {
        $params = ['digits' => 12];
        return dispatch($params);
    }
}"#;
    for (path, source) in [
        (&target, target_source),
        (&bridge, bridge_source),
        (&caller, caller_source),
    ] {
        std::fs::write(path, source).unwrap();
    }
    let (connection, _client) = Connection::memory();
    let mut server = php_analyzer::server::Server::new(connection, Default::default());
    server.set_roots(vec![workspace.path().to_owned()]);
    server
        .index
        .index_batch(std::time::Duration::from_secs(5), &server.config);
    server.open_document(target.clone(), 1, target_source.into());
    server.open_document(caller.clone(), 1, caller_source.into());
    let target_uri = php_analyzer::uri::from_path(&target).unwrap();
    let caller_uri = php_analyzer::uri::from_path(&caller).unwrap();
    let at = |uri: &lsp_types::Uri, source: &str, marker: &str, within| {
        let lines = php_analyzer::document::LineIndex::new(source);
        json!({"textDocument": {"uri": uri},
               "position": lines.position(source, source.find(marker).unwrap() + within)})
    };
    let ask = |server: &mut php_analyzer::server::Server, method: &str, params| {
        php_analyzer::protocol::handle_request(
            server,
            Request::new(2.into(), method.into(), params),
        )
        .response_result
    };
    let keys = [r"dig\x69ts", "'digits' => 8", "'digits' => 12"];
    for key in keys {
        let definition = ask(
            &mut server,
            "textDocument/definition",
            at(&caller_uri, caller_source, key, 3),
        )
        .unwrap();
        assert_eq!(
            definition["uri"],
            target_uri.as_str(),
            "{key}: {definition}"
        );
        assert_eq!(definition["range"]["start"]["line"], 1);
    }
    let parameter = at(&target_uri, target_source, "measure(int $digits", 14);
    let mut references = parameter.clone();
    references["context"] = json!({"includeDeclaration": false});
    let initial_references =
        ask(&mut server, "textDocument/references", references.clone()).unwrap();
    assert_eq!(
        initial_references
            .as_array()
            .unwrap()
            .iter()
            .filter(|hit| hit["uri"] == caller_uri.as_str())
            .count(),
        3
    );
    let mut rename = parameter;
    rename["newName"] = json!("precision");
    let edits = ask(&mut server, "textDocument/rename", rename.clone()).unwrap();
    assert_eq!(
        edits["changes"][caller_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        edits["changes"][target_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    for (statement, error) in [
        (r"\Relay\different($pack);", "different parameters"),
        (r"\Relay\outer(unknown: $pack);", "opaque call"),
        (r"\Relay\different(unknown: $pack);", "different parameters"),
        (r"\count($pack);", "different parameters"),
        (r"\compact($other);", "opaque call"),
        (r"echo $pack['digits'];", "opaque call"),
        (
            r"$third = ['precision' => 1, 'digits' => 2]; \Relay\outer($third);",
            "already uses",
        ),
    ] {
        let source = format!(
            r"<?php function extra() {{
                $other = ['name' => 'pack'];
                $pack = ['digits' => 1];
                \Relay\outer($pack);
                {statement}
            }}"
        );
        std::fs::write(&extra, source).unwrap();
        server.index_from_disk(&extra);
        let failure = ask(&mut server, "textDocument/rename", rename.clone()).unwrap_err();
        assert!(failure.message.contains(error), "{statement}: {failure:?}");
    }
    std::fs::write(
        &extra,
        r"<?php function rearrange() {
            $pack = ['digits' => 1];
            \sort($pack);
            \Relay\outer($pack);
        }",
    )
    .unwrap();
    server.index_from_disk(&extra);
    assert_eq!(
        ask(&mut server, "textDocument/references", references).unwrap(),
        initial_references
    );
    assert!(ask(&mut server, "textDocument/rename", rename.clone()).is_err());
    std::fs::write(
        &extra,
        r"<?php function unrelated() { $data = ['digits' => 1]; return count($data); }",
    )
    .unwrap();
    server.index_from_disk(&extra);
    assert!(ask(&mut server, "textDocument/rename", rename.clone()).is_ok());

    let changed = bridge_source.replace(r"leaf(args: $payload)", r"different(args: $payload)");
    std::fs::write(&bridge, &changed).unwrap();
    assert!(ask(&mut server, "textDocument/rename", rename.clone()).is_err());
    let definition = |server: &mut php_analyzer::server::Server, key| {
        ask(
            server,
            "textDocument/definition",
            at(&caller_uri, caller_source, key, 3),
        )
        .unwrap()
    };
    assert!(definition(&mut server, keys[2]).is_null());
    server.index_from_disk(&bridge);
    assert!(definition(&mut server, keys[0]).is_null());
    assert_eq!(
        definition(&mut server, keys[2])["range"]["start"]["line"],
        2
    );
    assert!(ask(&mut server, "textDocument/rename", rename).is_err());
}

#[test]
fn returned_closure_parameter_references_keep_the_factory_source() {
    use std::time::Duration;

    let workspace = tempfile::tempdir().unwrap();
    let one = workspace.path().join("one.php");
    let two = workspace.path().join("two.php");
    let bridge = workspace.path().join("bridge.php");
    let caller = workspace.path().join("caller.php");
    let one_source = r"<?php namespace Factory;
function one(): \Closure { return static fn (int $width): int => $width + 1; }";
    let two_source = one_source.replace("one()", "two()").replace("+ 1", "+ 2");
    assert_eq!(one_source.find("static fn"), two_source.find("static fn"));
    let bridge_source = r"<?php namespace Bridge;
function select(): \Closure { return \Factory\one(); }";
    let caller_source = r#"<?php namespace App;
\Bridge\select()(width: 1);
$selected = \Bridge\select();
$selected(...[/* 🧪 */ "wi\x64th" => 2]);
\call_user_func(\Bridge\select(), width: 3);
\call_user_func_array(\Bridge\select(), ['width' => 4]);
\Factory\two()(width: 5);
function ambiguous(bool $choice): int {
    return ($choice ? \Factory\one() : \Factory\two())(width: 6);
}"#;
    for (file, source) in [
        (&one, one_source),
        (&two, two_source.as_str()),
        (&bridge, bridge_source),
        (&caller, caller_source),
    ] {
        std::fs::write(file, source).unwrap();
    }
    let root_uri = php_analyzer::uri::from_path(workspace.path()).unwrap();
    let one_uri = php_analyzer::uri::from_path(&one).unwrap();
    let two_uri = php_analyzer::uri::from_path(&two).unwrap();
    let bridge_uri = php_analyzer::uri::from_path(&bridge).unwrap();
    let caller_uri = php_analyzer::uri::from_path(&caller).unwrap();
    let (connection, client) = Connection::memory();
    let server = std::thread::spawn(move || php_analyzer::run(connection));
    let send = |method: &str, params| {
        client
            .sender
            .send(Request::new(2.into(), method.into(), params).into())
            .unwrap();
        loop {
            if let Message::Response(response) = client
                .receiver
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
            {
                return response.response_result.unwrap();
            }
        }
    };
    let notify = |method: &str, params| {
        client
            .sender
            .send(Notification::new(method.into(), params).into())
            .unwrap();
    };
    send(
        "initialize",
        json!({"capabilities": {}, "rootUri": root_uri}),
    );
    client.sender.send(notification("initialized")).unwrap();
    while !matches!(client.receiver.recv_timeout(Duration::from_secs(10)).unwrap(),
        Message::Notification(note) if note.params["message"].as_str().is_some_and(|text| text.starts_with("php-analyzer: indexing complete")))
    {
    }
    let at = |uri: &lsp_types::Uri, text: &str, marker: &str, within| {
        let lines = php_analyzer::document::LineIndex::new(text);
        json!({"textDocument": {"uri": uri},
               "position": lines.position(text, text.find(marker).unwrap() + within)})
    };
    let refs = |mut point: serde_json::Value, include| {
        point["context"] = json!({"includeDeclaration": include});
        send("textDocument/references", point)
    };
    let keys = [
        ("width: 1", 2),
        (r"wi\x64th", 2),
        ("width: 3", 2),
        ("'width' => 4", 3),
    ];
    let one_param = at(&one_uri, one_source, "$width", 2);
    let two_param = at(&two_uri, &two_source, "$width", 2);
    for include in [false, true] {
        let expected = refs(one_param.clone(), include);
        assert_eq!(
            expected.as_array().unwrap().len(),
            if include { 6 } else { 5 },
            "{expected}"
        );
        for (key, within) in keys {
            let point = at(&caller_uri, caller_source, key, within);
            let definition = send("textDocument/definition", point.clone());
            assert_eq!(definition["uri"], one_uri.as_str(), "{key}: {definition}");
            assert_eq!(refs(point, include), expected, "{key}");
        }
        let other = refs(two_param.clone(), include);
        assert_eq!(
            other.as_array().unwrap().len(),
            if include { 3 } else { 2 },
            "{other}"
        );
        assert_eq!(
            refs(at(&caller_uri, caller_source, "width: 5", 2), include),
            other
        );
    }
    assert!(refs(at(&caller_uri, caller_source, "width: 6", 2), false).is_null());
    assert!(
        send(
            "textDocument/prepareRename",
            at(&caller_uri, caller_source, keys[0].0, keys[0].1)
        )
        .is_null()
    );

    let changed = bridge_source.replace("one()", "two()");
    std::fs::write(&bridge, &changed).unwrap();
    let key = at(&caller_uri, caller_source, keys[0].0, keys[0].1);
    assert!(send("textDocument/definition", key.clone()).is_null());
    assert!(refs(key.clone(), false).is_null());
    notify(
        "textDocument/didOpen",
        json!({"textDocument": {
            "uri": bridge_uri, "text": changed, "version": 1, "languageId": "php",
        }}),
    );
    let retargeted = refs(key, true);
    assert_eq!(retargeted, refs(two_param, true));
    assert_eq!(retargeted.as_array().unwrap().len(), 7, "{retargeted}");
    assert_eq!(refs(one_param, true).as_array().unwrap().len(), 2);
    send("shutdown", serde_json::Value::Null);
    client.sender.send(notification("exit")).unwrap();
    server.join().unwrap().unwrap();
}

#[test]
fn renames_immediately_invoked_factory_closure_parameters_across_files() {
    use std::time::Duration;

    let workspace = tempfile::tempdir().unwrap();
    let provider = workspace.path().join("provider.php");
    let direct = workspace.path().join("direct.php");
    let unpacked = workspace.path().join("unpacked.php");
    let other = workspace.path().join("other.php");
    let provider_source = r"<?php namespace Factory;
function make(int $offset = 1): \Closure {
    return static fn(int $width = 1, int $keep = 0): int => $width + $offset + $keep;
}
function array_only(): \Closure {
    return static fn(int $size): int => $size + 1;
}";
    let direct_source = r"<?php namespace App;
use function Factory\make as make_width;
require_once __DIR__ . '/provider.php';
echo make_width()(width: 2), make_width()(3);
echo call_user_func(make_width(), width: 7), call_user_func(make_width(4), 3), call_user_func(make_width());";
    let unpacked_source = r#"<?php namespace App;
use function call_user_func_array as apply;
echo \Factory\make(2)(...[/* 🧪 */ "wi\x64th" => 4, 'keep' => 5]);
echo apply(args: ['keep' => 5, /* 🧪 */ "w\x69dth" => 8], callback: \Factory\make(3));
echo \call_user_func('call_user_func_array', \Factory\make(), ['width' => 10]);
echo \call_user_func('call_user_func_array', \Factory\array_only(), ['size' => 11]);
$forward = \call_user_func(...);
echo $forward(\Factory\make(), width: 12);
echo \call_user_func(...[\Factory\make(), 'width' => 14]);"#;
    let other_source = "<?php function unrelated(): int { return 1; }";
    for (path, source) in [
        (&provider, provider_source),
        (&direct, direct_source),
        (&unpacked, unpacked_source),
        (&other, other_source),
    ] {
        std::fs::write(path, source).unwrap();
    }
    let root_uri = php_analyzer::uri::from_path(workspace.path()).unwrap();
    let provider_uri = php_analyzer::uri::from_path(&provider).unwrap();
    let direct_uri = php_analyzer::uri::from_path(&direct).unwrap();
    let unpacked_uri = php_analyzer::uri::from_path(&unpacked).unwrap();
    let other_uri = php_analyzer::uri::from_path(&other).unwrap();
    let (connection, client) = Connection::memory();
    let handle = std::thread::spawn(move || php_analyzer::run(connection));
    let send = |method: &str, params| {
        client
            .sender
            .send(Request::new(2.into(), method.into(), params).into())
            .unwrap();
        loop {
            if let Message::Response(response) = client
                .receiver
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
            {
                return response.response_result;
            }
        }
    };
    let notify = |method: &str, params| {
        client
            .sender
            .send(Notification::new(method.into(), params).into())
            .unwrap();
    };
    send(
        "initialize",
        json!({"capabilities": {}, "rootUri": root_uri}),
    )
    .unwrap();
    client.sender.send(notification("initialized")).unwrap();
    while !matches!(client.receiver.recv_timeout(Duration::from_secs(10)).unwrap(),
        Message::Notification(note) if note.params["message"].as_str().is_some_and(|text| text.starts_with("php-analyzer: indexing complete")))
    {
    }
    let point = |uri: &lsp_types::Uri, source: &str, marker: &str| {
        let lines = php_analyzer::document::LineIndex::new(source);
        json!({"textDocument": {"uri": uri}, "position": lines.position(source, source.find(marker).unwrap() + 2)})
    };
    let declaration = point(&provider_uri, provider_source, "$width");
    let rename = |mut point: serde_json::Value, new_name| {
        point["newName"] = json!(new_name);
        send("textDocument/rename", point)
    };
    let expected = rename(declaration.clone(), "depth").unwrap();
    assert_eq!(expected["changes"].as_object().unwrap().len(), 3);
    for (uri, text, replaced) in [
        (&provider_uri, provider_source, vec!["width", "width"]),
        (&direct_uri, direct_source, vec!["width", "width"]),
        (
            &unpacked_uri,
            unpacked_source,
            vec![r"wi\x64th", r"w\x69dth", "width", "width", "width"],
        ),
    ] {
        let edits: Vec<lsp_types::TextEdit> =
            serde_json::from_value(expected["changes"][uri.as_str()].clone()).unwrap();
        let lines = php_analyzer::document::LineIndex::new(text);
        assert_eq!(edits.len(), replaced.len(), "{edits:?}");
        for (edit, replaced) in edits.iter().zip(replaced) {
            let start = lines.offset(text, edit.range.start);
            let end = lines.offset(text, edit.range.end);
            assert_eq!(&text[start..end], replaced);
            assert_eq!(edit.new_text, "depth");
        }
    }
    for location in [
        declaration.clone(),
        point(&direct_uri, direct_source, "width: 2"),
        point(&direct_uri, direct_source, "width: 7"),
        point(&unpacked_uri, unpacked_source, r"wi\x64th"),
        point(&unpacked_uri, unpacked_source, r"w\x69dth"),
        point(&unpacked_uri, unpacked_source, "width' => 10"),
        point(&unpacked_uri, unpacked_source, "width: 12"),
        point(&unpacked_uri, unpacked_source, "width' => 14"),
    ] {
        let prepare = send("textDocument/prepareRename", location.clone()).unwrap();
        assert_eq!(prepare["placeholder"], "width", "{prepare}");
        assert_eq!(rename(location, "depth").unwrap(), expected);
    }
    assert!(rename(declaration.clone(), "keep").is_err());
    assert!(
        rename(declaration.clone(), "callback")
            .unwrap_err()
            .message
            .contains("callback")
    );
    let array_only = rename(
        point(&unpacked_uri, unpacked_source, "size' => 11"),
        "callback",
    )
    .unwrap();
    assert_eq!(array_only["changes"].as_object().unwrap().len(), 2);
    assert_eq!(
        array_only["changes"][provider_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        array_only["changes"][unpacked_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // A closed file may acquire a new use before the next watcher event.
    std::fs::write(&other, r"<?php \Factory\make();").unwrap();
    assert!(
        send("textDocument/prepareRename", declaration.clone())
            .unwrap()
            .is_null()
    );
    notify(
        "textDocument/didOpen",
        json!({"textDocument": {
            "uri": other_uri, "text": other_source, "version": 1, "languageId": "php",
        }}),
    );
    assert_eq!(rename(declaration.clone(), "depth").unwrap(), expected);
    notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": other_uri, "version": 2},
            "contentChanges": [{"text": "<?php namespace App; function call_user_func(callable $callback, ...$args) { return $callback; }"}],
        }),
    );
    assert!(
        rename(declaration.clone(), "depth")
            .unwrap_err()
            .message
            .contains("forwarder")
    );
    notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": other_uri, "version": 3},
            "contentChanges": [{"text": other_source}],
        }),
    );
    assert_eq!(rename(declaration.clone(), "depth").unwrap(), expected);
    for (version, changed) in [
        r"<?php $saved = \Factory\make();",
        r"<?php \Factory\make(...);",
        r"<?php \Factory\make()(...);",
        r"<?php \Factory\make()(...$args);",
        r"<?php \Factory\make()(width: 7, depth: 5);",
        r"<?php \call_user_func_array(\Factory\make(), $args);",
        r"<?php \call_user_func(\Factory\make(), ...$args);",
        r"<?php \call_user_func_array(...$args, callback: \Factory\make());",
        r"<?php \call_user_func_array(\Factory\make());",
        r"<?php \call_user_func_array(\Factory\make(...), []);",
        r#"<?php ('Factory\make')()(width: 7);"#,
        r"<?php $factory()(width: 7);",
        r"<?php register_shutdown_function($callback);",
        r"<?php (new ReflectionFunction($name))->invoke();",
        r"<?php class Invoker extends ReflectionFunction { function forward() { return parent::invoke(); } }",
        r"<?php $callback = [(new ReflectionFunction($name)), 'invoke']; $callback();",
        r"<?php eval($code);",
        r"<?php require __DIR__ . '/outside.inc';",
        r"<?php function malformed( {",
    ]
    .into_iter()
    .enumerate()
    {
        notify(
            "textDocument/didChange",
            json!({
                "textDocument": {"uri": other_uri, "version": version + 4},
                "contentChanges": [{"text": changed}],
            }),
        );
        assert!(rename(declaration.clone(), "depth").is_err(), "{changed}");
    }
    send("shutdown", serde_json::Value::Null).unwrap();
    client.sender.send(notification("exit")).unwrap();
    handle.join().unwrap().unwrap();
}

#[test]
fn named_argument_references_match_the_parameter_from_open_and_closed_files() {
    use std::time::Duration;

    let workspace = tempfile::tempdir().unwrap();
    let target = workspace.path().join("target.php");
    let bridge = workspace.path().join("bridge.php");
    let caller = workspace.path().join("caller.php");
    let target_source = r"<?php namespace Model;
function measure(int $digits): int { return $digits + 1; }
function other(int $digits): int { return $digits + 2; }";
    let bridge_source = r"<?php namespace Forward;
function leaf(array $args): int {
    return \call_user_func_array('Model\measure', $args);
}
function outer(array $payload): int {
    return leaf(args: $payload);
}";
    let caller_source = r#"<?php namespace Client;
\Model\measure(digits: 3);
\Model\measure(...['digits' => 4]);
\call_user_func_array('Model\measure', ['digits' => 5]);
\Forward\outer(payload: [/* 🧪 */ "dig\x69ts" => 6]);
$data = ['digits' => 7];
$local = static fn(int $digits): int => $digits;
$local(digits: 8);
$local(...['digits' => 9]);
function ambiguous(bool $pick): int {
    $one = static fn(int $digits): int => $digits;
    $two = static fn(int $digits): int => $digits + 1;
    $selected = $pick ? $one : $two;
    return $selected(digits: 10);
}"#;
    for (path, source) in [
        (&target, target_source),
        (&bridge, bridge_source),
        (&caller, caller_source),
    ] {
        std::fs::write(path, source).unwrap();
    }
    let root_uri = php_analyzer::uri::from_path(workspace.path()).unwrap();
    let target_uri = php_analyzer::uri::from_path(&target).unwrap();
    let bridge_uri = php_analyzer::uri::from_path(&bridge).unwrap();
    let caller_uri = php_analyzer::uri::from_path(&caller).unwrap();
    let (connection, client) = Connection::memory();
    let handle = std::thread::spawn(move || php_analyzer::run(connection));
    let send = |method: &str, params| {
        client
            .sender
            .send(Request::new(2.into(), method.into(), params).into())
            .unwrap();
        loop {
            if let Message::Response(response) = client
                .receiver
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
            {
                return response.response_result.unwrap();
            }
        }
    };
    let notify = |method: &str, params| {
        client
            .sender
            .send(Notification::new(method.into(), params).into())
            .unwrap();
    };
    send(
        "initialize",
        json!({"capabilities": {}, "rootUri": root_uri}),
    );
    client.sender.send(notification("initialized")).unwrap();
    while !matches!(client.receiver.recv_timeout(Duration::from_secs(10)).unwrap(),
        Message::Notification(note) if note.params["message"].as_str().is_some_and(|text| text.starts_with("php-analyzer: indexing complete")))
    {
    }
    let refer = |uri: &lsp_types::Uri, source: &str, marker: &str, within, include| {
        let lines = php_analyzer::document::LineIndex::new(source);
        send(
            "textDocument/references",
            json!({
                "textDocument": {"uri": uri},
                "position": lines.position(source, source.find(marker).unwrap() + within),
                "context": {"includeDeclaration": include},
            }),
        )
    };
    let open = |uri: &lsp_types::Uri, source| {
        notify(
            "textDocument/didOpen",
            json!({"textDocument": {
                "uri": uri, "languageId": "php", "version": 1, "text": source,
            }}),
        );
    };
    let close = |uri: &lsp_types::Uri| {
        notify(
            "textDocument/didClose",
            json!({"textDocument": {"uri": uri}}),
        );
    };
    let keys = [
        ("digits: 3", 2),
        ("'digits' => 4", 3),
        ("'digits' => 5", 3),
        (r"dig\x69ts", 2),
    ];
    for (open_caller, open_target) in [(false, false), (true, false), (true, true), (false, true)] {
        match (open_caller, open_target) {
            (true, false) => open(&caller_uri, caller_source),
            (true, true) => open(&target_uri, target_source),
            (false, true) => {
                close(&caller_uri);
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                while refer(&target_uri, target_source, "measure(int $digits", 14, false)
                    .as_array()
                    .is_none_or(|hits| hits.len() != 5)
                {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "caller was not reindexed"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            (false, false) => {}
        }
        for include in [false, true] {
            let expected = refer(
                &target_uri,
                target_source,
                "measure(int $digits",
                14,
                include,
            );
            assert_eq!(
                expected.as_array().unwrap().len(),
                if include { 6 } else { 5 },
                "{expected}, caller open: {open_caller}, target open: {open_target}"
            );
            for (key, within) in keys {
                assert_eq!(
                    refer(&caller_uri, caller_source, key, within, include),
                    expected,
                    "{key}, caller open: {open_caller}, target open: {open_target}"
                );
            }
        }
    }
    for (key, within) in [("'digits' => 7", 3), ("digits: 10", 2)] {
        assert!(refer(&caller_uri, caller_source, key, within, true).is_null());
    }
    let closure = refer(&caller_uri, caller_source, "fn(int $digits)", 9, true);
    assert_eq!(closure.as_array().unwrap().len(), 4, "{closure}");
    for (key, within) in [("digits: 8", 2), ("'digits' => 9", 3)] {
        assert_eq!(
            refer(&caller_uri, caller_source, key, within, true),
            closure
        );
    }

    let changed = bridge_source.replace(r"Model\measure", r"Model\other");
    std::fs::write(&bridge, &changed).unwrap();
    assert!(refer(&caller_uri, caller_source, keys[3].0, keys[3].1, true).is_null());
    open(&bridge_uri, &changed);
    let expected = refer(&target_uri, target_source, "other(int $digits", 12, true);
    assert_eq!(expected.as_array().unwrap().len(), 3, "{expected}");
    assert_eq!(
        refer(&caller_uri, caller_source, keys[3].0, keys[3].1, true),
        expected
    );
    send("shutdown", serde_json::Value::Null);
    client.sender.send(notification("exit")).unwrap();
    handle.join().unwrap().unwrap();
}

#[test]
fn forwarded_named_arguments_follow_native_wrappers_and_literal_keys() {
    use std::time::Duration;

    let workspace = tempfile::tempdir().unwrap();
    let targets = workspace.path().join("targets.php");
    let callers = workspace.path().join("callers.php");
    let shadow = workspace.path().join("shadow.php");
    let extra = workspace.path().join("extra.php");
    let provider = workspace.path().join("provider.php");
    let targets_source = r"<?php
namespace Model;
interface Action { public function __invoke(int $quantity): int; }
final class Counter implements Action {
    public function __invoke(int $request): int { return $request + 1; }
}
function unrelated(int $request): int { return $request; }
";
    let callers_source = r#"<?php
namespace Consumers {
    use Model\{Action, Counter};
    use function call_user_func_array as invoke_with;
    function run(Action $action, Counter $counter): array {
        return [
            \call_user_func($action, request: 2),
            invoke_with(args: ['request' => 3], callback: [$counter, '__invoke']),
            \call_user_func(...[$action, 'request' => 4]),
            \call_user_func_array(\Closure::fromCallable($action), ["request" => 5]),
            \call_user_func_array(...[$action, ['request' => 6]]),
            \call_user_func('Model\unrelated', request: 7),
            \call_user_func('strlen', string: 'x'),
        ];
    }
}
namespace LocalScope {
    function shadowed(\Model\Action $action): int {
        return call_user_func($action, request: 8);
    }
}
"#;
    let shadow_source = r"<?php namespace LocalScope;
function call_user_func(mixed $callback, int $request): int { return $request; }";
    let provider_source = r"<?php namespace Forwarders;
function arrayWrapper(): \Closure { return \call_user_func_array(...); }
function variadicWrapper(): callable { return 'call_user_func'; }
function consume(\Model\Counter $handler, array $args): array { return $args; }";
    for (path, source) in [
        (&targets, targets_source),
        (&callers, callers_source),
        (&shadow, shadow_source),
        (&provider, provider_source),
    ] {
        std::fs::write(path, source).unwrap();
    }
    let root_uri = php_analyzer::uri::from_path(workspace.path()).unwrap();
    let targets_uri = php_analyzer::uri::from_path(&targets).unwrap();
    let callers_uri = php_analyzer::uri::from_path(&callers).unwrap();
    let extra_uri = php_analyzer::uri::from_path(&extra).unwrap();
    let (connection, client) = Connection::memory();
    let handle = std::thread::spawn(move || php_analyzer::run(connection));
    client
        .sender
        .send(
            Request::new(
                1.into(),
                "initialize".into(),
                json!({
                    "capabilities": {}, "rootUri": root_uri,
                }),
            )
            .into(),
        )
        .unwrap();
    client.sender.send(notification("initialized")).unwrap();
    assert!(recv_response(&client).response_result.is_ok());
    while !matches!(client.receiver.recv_timeout(Duration::from_secs(10)).unwrap(),
        Message::Notification(note) if note.params["message"].as_str().is_some_and(|text| text.starts_with("php-analyzer: indexing complete")))
    {
    }
    let position = |source: &str, marker, within| {
        php_analyzer::document::LineIndex::new(source)
            .position(source, source.find(marker).unwrap() + within)
    };
    let ask = |method: &str, params| {
        client
            .sender
            .send(Request::new(2.into(), method.into(), params).into())
            .unwrap();
        loop {
            if let Message::Response(response) = client
                .receiver
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
            {
                return response.response_result;
            }
        }
    };
    let rename = |name| {
        ask(
            "textDocument/rename",
            json!({
                "textDocument": {"uri": targets_uri},
                "position": position(targets_source, "$quantity", 1),
                "newName": name,
            }),
        )
    };
    let edit = rename("payload").unwrap();
    assert_eq!(
        edit["changes"][targets_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        3,
        "{edit}"
    );
    let edits = edit["changes"][callers_uri.as_str()].as_array().unwrap();
    let expected: Vec<_> = [
        "request: 2",
        "request' => 3",
        "request' => 4",
        "request\" => 5",
        "request' => 6",
    ]
    .into_iter()
    .map(|marker| {
        json!({
            "range": {
                "start": position(callers_source, marker, 0),
                "end": position(callers_source, marker, "request".len()),
            },
            "newText": "payload",
        })
    })
    .collect();
    assert_eq!(*edits, expected, "{edit}");

    let mut from_key = json!({"textDocument": {"uri": callers_uri},
        "position": position(callers_source, "request' => 3", 1)});
    let definition = ask("textDocument/definition", from_key.clone()).unwrap();
    assert_eq!(definition["uri"], targets_uri.as_str(), "{definition}");
    assert_eq!(
        definition["range"]["start"],
        json!(position(targets_source, "$request", 0)),
        "{definition}"
    );
    let prepared = ask("textDocument/prepareRename", from_key.clone()).unwrap();
    assert_eq!(prepared["placeholder"], "request", "{prepared}");
    from_key["newName"] = json!("payload");
    assert_eq!(ask("textDocument/rename", from_key).unwrap(), edit);
    let collision = rename("callback").unwrap_err();
    assert!(collision.message.contains("reserves"), "{collision:?}");

    let shadow_uri = php_analyzer::uri::from_path(&shadow).unwrap();
    let without_shadow = r"<?php namespace LocalScope;";
    std::fs::write(&shadow, without_shadow).unwrap();
    let stale = rename("payload").unwrap_err();
    assert!(stale.message.contains("shadow"), "{stale:?}");
    client.sender.send(Notification::new("textDocument/didOpen".into(), json!({
        "textDocument": {"uri": shadow_uri, "languageId": "php", "version": 1, "text": without_shadow},
    })).into()).unwrap();
    let with_fallback = rename("payload").unwrap();
    assert_eq!(
        with_fallback["changes"][callers_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        6
    );
    client.sender.send(Notification::new("textDocument/didChange".into(), json!({
        "textDocument": {"uri": shadow_uri, "version": 2}, "contentChanges": [{"text": shadow_source}],
    })).into()).unwrap();
    assert_eq!(rename("payload").unwrap(), edit);

    let open = |source| {
        client.sender.send(Notification::new("textDocument/didOpen".into(), json!({
        "textDocument": {"uri": extra_uri, "languageId": "php", "version": 1, "text": source}
    })).into()).unwrap()
    };
    let change = |version, source| {
        client.sender.send(Notification::new("textDocument/didChange".into(), json!({
        "textDocument": {"uri": extra_uri, "version": version}, "contentChanges": [{"text": source}]
    })).into()).unwrap()
    };
    open(
        r"<?php function opaque(callable $handler, array $args): mixed { return \call_user_func_array($handler, $args); }",
    );
    let error = rename("payload").unwrap_err();
    assert!(
        error.message.contains("unresolved indirect callable"),
        "{error:?}"
    );
    change(
        2,
        r"<?php function opaque(callable $handler, array $args): mixed { return \call_user_func($handler, ...$args); }",
    );
    let error = rename("payload").unwrap_err();
    assert!(
        error.message.contains("unresolved indirect callable"),
        "{error:?}"
    );
    change(
        3,
        r"<?php const SHARED_KEYS = ['request' => 2];
        \call_user_func_array(new \Model\Counter, SHARED_KEYS);",
    );
    let error = rename("payload").unwrap_err();
    assert!(error.message.contains("unpacked call"), "{error:?}");
    change(
        4,
        r"<?php function opaque(callable $handler): mixed { return \call_user_func_array($handler, [2]); }",
    );
    assert_eq!(rename("payload").unwrap(), edit);

    let captured = r#"<?php function captured(\Model\Counter $handler): int {
        $forward = \call_user_func_array(...);
        return $forward($handler, ["re\x71uest" => 6]);
    }"#;
    change(5, captured);
    let mut escaped_edit = ask(
        "textDocument/rename",
        json!({
            "textDocument": {"uri": extra_uri},
            "position": position(captured, r"re\x71uest", 1),
            "newName": "payload",
        }),
    )
    .unwrap();
    let escaped_key = escaped_edit["changes"]
        .as_object_mut()
        .unwrap()
        .remove(extra_uri.as_str())
        .unwrap();
    assert_eq!(
        escaped_key,
        json!([{
            "range": {
                "start": position(captured, r"re\x71uest", 0),
                "end": position(captured, r"re\x71uest", r"re\x71uest".len()),
            },
            "newText": "payload",
        }])
    );
    assert_eq!(escaped_edit, edit);

    let nested = r#"<?php
    function nested(\Model\Counter $handler): array {
        $wrapper = \call_user_func_array(...);
        return [
            \call_user_func('call_user_func_array', $handler, ['request' => 9]),
            \call_user_func_array('call_user_func', [$handler, 'request' => 10]),
            \call_user_func_array('call_user_func_array', ['args' => ['request' => 11], 'callback' => [$handler, '__invoke']]),
            \call_user_func('call_user_func', 'call_user_func_array', $handler, ["re\x71uest" => 12]),
            \call_user_func($wrapper, $handler, ['request' => 13]),
        ];
    }"#;
    change(6, nested);
    let nested_edit = rename("payload").unwrap();
    let nested_edits = nested_edit["changes"][extra_uri.as_str()]
        .as_array()
        .unwrap();
    let expected: Vec<_> = ["request' => 9", "request' => 10", "request' => 11", r"re\x71uest", "request' => 13"]
        .into_iter().map(|marker| json!({
            "range": {"start": position(nested, marker, 0), "end": position(nested, marker, marker.find(['\'', ' ']).unwrap_or(marker.len()))},
            "newText": "payload",
        })).collect();
    assert_eq!(*nested_edits, expected, "{nested_edit}");
    for key in [
        "request' => 9",
        "request' => 10",
        "request' => 11",
        r"re\x71uest",
        "request' => 13",
    ] {
        let from_nested = ask("textDocument/rename", json!({
            "textDocument": {"uri": extra_uri}, "position": position(nested, key, 1), "newName": "payload",
        })).unwrap();
        assert_eq!(from_nested, nested_edit, "{key}");
    }

    change(
        7,
        r"<?php function opaque(callable $handler, array $args): mixed {
        return \call_user_func('call_user_func_array', $handler, $args);
    }",
    );
    let error = rename("payload").unwrap_err();
    assert!(
        error.message.contains("unresolved indirect callable"),
        "{error:?}"
    );

    change(
        8,
        r"<?php function opaque_outer(array $args): mixed {
        return \call_user_func_array('call_user_func', $args);
    }",
    );
    let error = rename("payload").unwrap_err();
    assert!(
        error.message.contains("unresolved indirect callable"),
        "{error:?}"
    );

    let long = format!(
        r"<?php function deep(\Model\Counter $handler): mixed {{
        return \call_user_func({}'call_user_func_array', $handler, ['request' => 2]);
    }}",
        "'call_user_func', ".repeat(20)
    );
    change(9, &long);
    let error = rename("payload").unwrap_err();
    assert!(
        error.message.contains("unresolved indirect callable"),
        "{error:?}"
    );

    let shadowed_hop = r"<?php namespace Intermediate;
    function call_user_func_array(mixed $callback, array $args): array { return $args; }
    function nested(\Model\Counter $handler): mixed {
        return \call_user_func_array(call_user_func_array(...), ['callback' => $handler, 'args' => ['request' => 14]]);
    }";
    change(10, shadowed_hop);
    assert_eq!(rename("payload").unwrap(), edit);
    let from_shadowed = ask("textDocument/rename", json!({
        "textDocument": {"uri": extra_uri}, "position": position(shadowed_hop, "args' =>", 1), "newName": "items",
    })).unwrap();
    assert_eq!(
        from_shadowed["changes"][extra_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        3,
        "{from_shadowed}"
    );
    let native_hop = shadowed_hop.replace("function call_user_func_array(", "function bridge(");
    change(11, &native_hop);
    let native = rename("payload").unwrap();
    assert_eq!(
        native["changes"][extra_uri.as_str()]
            .as_array()
            .unwrap()
            .len(),
        1,
        "{native}"
    );

    let indexed = r#"<?php
    const DEFERRED_FORWARDER = 'call_user_func_array';
    function indexed(\Model\Counter $handler, bool $first): array {
        $same = $first ? 'call_user_func_array' : \Forwarders\arrayWrapper();
        return [
            \call_user_func(DEFERRED_FORWARDER, $handler, ['request' => 15]),
            \Forwarders\arrayWrapper()($handler, ['request' => 16]),
            \call_user_func(\Forwarders\arrayWrapper(), $handler, ["re\x71uest" => 17]),
            \Forwarders\variadicWrapper()($handler, request: 18),
            $same($handler, ['request' => 19]),
        ];
    }"#;
    change(12, indexed);
    let indexed_edit = rename("payload").unwrap();
    let keys = [
        "request' => 15",
        "request' => 16",
        r"re\x71uest",
        "request: 18",
        "request' => 19",
    ];
    let expected: Vec<_> = keys
        .iter()
        .map(|marker| {
            let written = marker.split(['\'', ':']).next().unwrap();
            json!({
                "range": { "start": position(indexed, marker, 0), "end": position(indexed, marker, written.len()) },
                "newText": "payload",
            })
        })
        .collect();
    let mut other_edits = indexed_edit.clone();
    assert_eq!(
        other_edits["changes"]
            .as_object_mut()
            .unwrap()
            .remove(extra_uri.as_str()),
        Some(json!(expected))
    );
    assert_eq!(other_edits, edit);
    for marker in keys {
        let mut from_key = json!({"textDocument": {"uri": extra_uri},
            "position": position(indexed, marker, 1)});
        let definition = ask("textDocument/definition", from_key.clone()).unwrap();
        assert_eq!(
            definition["uri"],
            targets_uri.as_str(),
            "{marker}: {definition}"
        );
        assert_eq!(
            definition["range"]["start"],
            json!(position(targets_source, "$request", 0)),
            "{marker}"
        );
        from_key["newName"] = json!("payload");
        assert_eq!(
            ask("textDocument/rename", from_key).unwrap(),
            indexed_edit,
            "{marker}"
        );
    }

    let provider_uri = php_analyzer::uri::from_path(&provider).unwrap();
    let retargeted = provider_source.replace(r"\call_user_func_array(...)", "consume(...)");
    std::fs::write(&provider, &retargeted).unwrap();
    let stale = rename("payload").unwrap_err();
    assert!(
        stale.message.contains("unresolved indirect callable"),
        "{stale:?}"
    );
    let before = ask(
        "textDocument/definition",
        json!({"textDocument": {"uri": extra_uri},
        "position": position(indexed, "request' => 16", 1)}),
    )
    .unwrap();
    assert!(before.is_null(), "{before}");
    client.sender.send(Notification::new("textDocument/didOpen".into(), json!({
        "textDocument": {"uri": provider_uri, "languageId": "php", "version": 1, "text": retargeted},
    })).into()).unwrap();
    let ambiguous = rename("payload").unwrap_err();
    assert!(
        ambiguous.message.contains("unresolved indirect callable"),
        "{ambiguous:?}"
    );
    let without_mixed = indexed.replace("$same($handler, ['request' => 19]),", "");
    change(13, &without_mixed);
    let retargeted_edit = rename("payload").unwrap();
    assert_eq!(
        retargeted_edit["changes"][extra_uri.as_str()],
        json!([expected[0], expected[3]])
    );
    client.sender.send(Notification::new("textDocument/didChange".into(), json!({
        "textDocument": {"uri": provider_uri, "version": 2}, "contentChanges": [{"text": provider_source}],
    })).into()).unwrap();
    change(14, indexed);
    assert_eq!(rename("payload").unwrap(), indexed_edit);

    change(
        15,
        r"<?php const DEFERRED_FORWARDER = 'consume';
        function consume(\Model\Counter $handler, array $args): array { return $args; }
        \call_user_func(DEFERRED_FORWARDER, new \Model\Counter, ['request' => 15]);",
    );
    assert_eq!(rename("payload").unwrap(), edit);

    assert!(ask("shutdown", json!({})).is_ok());
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn closure_array_forwarding_follows_the_captured_callable() {
    let workspace = tempfile::tempdir().unwrap();
    let targets = workspace.path().join("targets.php");
    let callers = workspace.path().join("callers.php");
    let provider = workspace.path().join("provider.php");
    let targets_source = r"<?php
namespace Model;
interface Action { public function __invoke(int $quantity): int; }
final class Counter implements Action {
    public function __invoke(int $request): int { return $request + 1; }
}";
    let provider_source = r"<?php
namespace Forwarders;
function arrayPair(): callable { return [\call_user_func_array(...), '__invoke']; }
function consume(\Model\Counter $handler, array $data): int { return $data['request']; }
";
    let callers_source = r#"<?php
function closurePairs(\Model\Counter $handler): array {
    $closure = \call_user_func_array(...);
    $pair = [$closure, '__InVoKe'];
    $alias = $pair;
    $variadic = [\call_user_func(...), '__invoke'];
    $ordinary = [\Forwarders\consume(...), '__invoke'];
    return [
        ([\call_user_func_array(...), '__invoke'])($handler, ['request' => 21]),
        $alias($handler, ["re\x71uest" => 22]),
        \Forwarders\arrayPair()($handler, ['request' => 23]),
        \call_user_func_array(\Forwarders\arrayPair(), ['args' => ['request' => 24], 'callback' => $handler]),
        $closure->__invoke(callback: $handler, args: ['request' => 25]),
        $variadic($handler, request: 26),
        \Closure::fromCallable([\call_user_func_array(...), '__invoke'])($handler, ['request' => 27]),
        $ordinary($handler, ['request' => 28]),
    ];
}"#;
    for (path, source) in [
        (&targets, targets_source),
        (&callers, callers_source),
        (&provider, provider_source),
    ] {
        std::fs::write(path, source).unwrap();
    }

    let (connection, client) = Connection::memory();
    let handle = std::thread::spawn(move || php_analyzer::run(connection));
    let roots = php_analyzer::uri::from_path(workspace.path()).unwrap();
    let targets_uri = php_analyzer::uri::from_path(&targets).unwrap();
    let callers_uri = php_analyzer::uri::from_path(&callers).unwrap();
    let provider_uri = php_analyzer::uri::from_path(&provider).unwrap();
    let ask = |method: &str, params| {
        client
            .sender
            .send(Request::new(2.into(), method.into(), params).into())
            .unwrap();
        loop {
            if let Message::Response(response) = client
                .receiver
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
            {
                return response.response_result;
            }
        }
    };
    client
        .sender
        .send(
            Request::new(
                1.into(),
                "initialize".into(),
                json!({
                    "capabilities": {}, "rootUri": roots,
                }),
            )
            .into(),
        )
        .unwrap();
    client.sender.send(notification("initialized")).unwrap();
    assert!(recv_response(&client).response_result.is_ok());
    while !matches!(client.receiver.recv_timeout(std::time::Duration::from_secs(10)).unwrap(),
        Message::Notification(note) if note.params["message"].as_str().is_some_and(|text| text.starts_with("php-analyzer: indexing complete")))
    {
    }
    let open = |uri: &lsp_types::Uri, source: &str| {
        client.sender.send(Notification::new("textDocument/didOpen".into(), json!({
            "textDocument": {"uri": uri, "languageId": "php", "version": 1, "text": source},
        })).into()).unwrap();
    };
    let position = |source: &str, marker: &str, within| {
        php_analyzer::document::LineIndex::new(source)
            .position(source, source.find(marker).unwrap() + within)
    };
    let rename = |new_name| {
        ask(
            "textDocument/rename",
            json!({
                "textDocument": {"uri": targets_uri},
                "position": position(targets_source, "$quantity", 1),
                "newName": new_name,
            }),
        )
    };
    let edit = rename("payload").unwrap();
    let markers = [
        "request' => 21",
        r"re\x71uest",
        "request' => 23",
        "request' => 24",
        "request' => 25",
        "request: 26",
        "request' => 27",
    ];
    let expected: Vec<_> = markers.iter().map(|marker| json!({
        "range": {"start": position(callers_source, marker, 0),
                  "end": position(callers_source, marker, marker.split(['\'', ':']).next().unwrap().len())},
        "newText": "payload",
    })).collect();
    assert_eq!(edit["changes"][callers_uri.as_str()], json!(expected));
    assert_eq!(edit["changes"].as_object().unwrap().len(), 2, "{edit}");
    for marker in markers {
        let mut cursor = json!({"textDocument": {"uri": callers_uri},
            "position": position(callers_source, marker, 1)});
        let definition = ask("textDocument/definition", cursor.clone()).unwrap();
        assert_eq!(
            definition["uri"],
            targets_uri.as_str(),
            "{marker}: {definition}"
        );
        assert_eq!(
            definition["range"]["start"],
            json!(position(targets_source, "$request", 0))
        );
        cursor["newName"] = json!("payload");
        assert_eq!(
            ask("textDocument/rename", cursor).unwrap(),
            edit,
            "{marker}"
        );
    }
    let reserved = rename("callback").unwrap_err();
    assert!(reserved.message.contains("reserves"), "{reserved:?}");

    let retargeted = provider_source.replace(r"\call_user_func_array(...)", "consume(...)");
    std::fs::write(&provider, &retargeted).unwrap();
    let stale = rename("payload").unwrap_err();
    assert!(
        stale.message.contains("unresolved indirect callable"),
        "{stale:?}"
    );
    open(&provider_uri, &retargeted);
    let after = rename("payload").unwrap();
    assert_eq!(
        after["changes"][callers_uri.as_str()],
        json!([
            expected[0],
            expected[1],
            expected[4],
            expected[5],
            expected[6]
        ])
    );

    let changed = r"<?php
        function mutable(\Model\Counter $handler, \Closure $replacement): mixed {
            $closure = \call_user_func_array(...);
            $pair = [$closure, '__invoke'];
            $pair[0] = $replacement;
            return $pair($handler, ['request' => 29]);
        }";
    open(&callers_uri, changed);
    let unsafe_rename = rename("payload").unwrap_err();
    assert!(
        unsafe_rename
            .message
            .contains("unresolved indirect callable"),
        "{unsafe_rename:?}"
    );
    assert!(
        ask(
            "textDocument/definition",
            json!({"textDocument": {"uri": callers_uri},
        "position": position(changed, "request' => 29", 1)})
        )
        .unwrap()
        .is_null()
    );
    ask("shutdown", json!({})).unwrap();
    client.sender.send(notification("exit")).unwrap();
    assert!(handle.join().unwrap().is_ok());
}

#[test]
fn closure_from_callable_preserves_live_signatures_and_capture_scope() {
    let workspace = tempfile::tempdir().unwrap();
    let provider = workspace.path().join("callbacks.php");
    let caller = workspace.path().join("consumer.php");
    let provider_source = r#"<?php
namespace Callbacks;
class Draft { public function preview(): void {} }
class FinalDraft { public function publish(): void {} }
function render(string $value): Draft { return new Draft; }
function alternate(int $number): FinalDraft { return new FinalDraft; }
const OPTIONS = ['callback' => __NAMESPACE__ . '\render'];
final class Commands {
    public function read(int $index): Draft { return new Draft; }
    public static function build(bool $ready): Draft { return new Draft; }
    private function hidden(float $secret): Draft { return new Draft; }
    public function expose(): \Closure { return \Closure::fromCallable([$this, 'hidden']); }
    public function throughConverter(): \Closure {
        $convert = \Closure::fromCallable(...);
        return $convert([$this, 'hidden']);
    }
}
class Tool {
    public function __invoke(string $command): Draft { return new Draft; }
}
function tool(): Tool { return new Tool; }
function convert(callable $input): \Closure { return \Closure::fromCallable($input); }
function raw(callable $input): callable { return $input; }
function closurePair(): callable { return raw([render(...), '__invoke']); }
namespace Shadow;
class Closure {
    public static function fromCallable(callable $ignored): \Closure {
        return \Callbacks\alternate(...);
    }
}
"#;
    let caller_source = r#"<?php
declare(strict_types=1);
namespace Project;
use Closure as Capture;
use Callbacks\Commands;
use Callbacks\Tool;
use function Callbacks\{render, tool, convert, closurePair};
use const Callbacks\OPTIONS;
/** @param \Closure(int): \Callbacks\Draft $callback */
function requireInt(\Closure $callback): void {}
/** @param callable(): \Closure(string): \Callbacks\Draft $factory */
function requireClosureFactory(callable $factory): void {}
function app(Commands $commands, Tool $invokable, callable $opaque): void {
    $converted = Capture::fRoMcAlLaBlE(callback: 'Callbacks\render');
    $converted(value: 'converted')->preview();
    requireInt($converted); // rejects int
    requireInt(Capture::fromCallable(render(...))); // rejects int
    requireInt(Capture::fromCallable([$commands, 'read']));
    requireClosureFactory(closurePair(...)); // returns an array
    $firstClass = render(...);
    Capture::fromCallable($firstClass)(value: 'first-class')->preview();
    Capture::fromCallable([$firstClass, '__invoke'])(value: 'closure-pair')->preview();
    Capture::fromCallable([1 => 'read', 0 => $commands])(index: 4)->preview();
    Capture::fromCallable([Commands::class, 'build'])(ready: true)->preview();
    Capture::fromCallable($invokable)(command: 'object')->preview();
    Capture::fromCallable(tool())(command: 'factory')->preview();
    convert(new Tool)(command: 'delegated')->preview();
    Capture::fromCallable($commands->expose())(secret: 1.0)->preview();
    $commands->throughConverter()(secret: 2.0)->preview();
    Capture::fromCallable([$commands, 'hidden'])(secret: 3.0);
    Capture::fromCallable('render')(value: 'unqualified');
    Capture::fromCallable($opaque)(value: 'unknown');
    Capture::fromCallable(render(...), render(...))(value: 'too many');
    \Shadow\Closure::fromCallable(render(...))(number: 9)->publish();
    $pack = OPTIONS;
    $routed = Capture::fromCallable(...$pack);
    $result = $routed('indexed');
    $result->preview();
    echo $result;
    $routed(value: 'original');
    $routed(number: 7);
}
"#;
    std::fs::write(&provider, provider_source).unwrap();
    let (connection, _client) = Connection::memory();
    let config =
        php_analyzer::config::Config::from_value(&json!({"diagnostics": {"typeErrors": true}}));
    let mut server = php_analyzer::server::Server::new(connection, config);
    server.set_roots(vec![workspace.path().to_owned()]);
    server.index_from_disk(&provider);
    server.open_document(caller.clone(), 1, caller_source.into());
    let uri = php_analyzer::uri::from_path(&caller).unwrap();
    let provider_uri = php_analyzer::uri::from_path(&provider).unwrap();
    let lines = php_analyzer::document::LineIndex::new(caller_source);
    let query = |server: &mut php_analyzer::server::Server, method, marker, prefix: &str| {
        let position = lines.position(
            caller_source,
            caller_source.find(marker).unwrap() + prefix.len(),
        );
        php_analyzer::protocol::handle_request(
            server,
            Request::new(
                1i32.into(),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": position}),
            ),
        )
        .response_result
        .unwrap()
    };
    let assert_definition = |server: &mut php_analyzer::server::Server,
                             method,
                             marker,
                             prefix,
                             target_source: &str,
                             target| {
        let hit = query(server, method, marker, prefix);
        let expected = php_analyzer::document::LineIndex::new(target_source)
            .position(target_source, target_source.find(target).unwrap());
        assert_eq!(hit["uri"], provider_uri.as_str(), "{marker}: {hit}");
        assert_eq!(hit["range"]["start"], json!(expected), "{marker}: {hit}");
    };
    for (marker, prefix, ty, param) in [
        ("$converted(value:", "$converted(", "string", "$value"),
        ("($firstClass)(value:", "($firstClass)(", "string", "$value"),
        ("'__invoke'])(value:", "'__invoke'])(", "string", "$value"),
        ("$commands])(index:", "$commands])(", "int", "$index"),
        ("'build'])(ready:", "'build'])(", "bool", "$ready"),
        (
            "($invokable)(command:",
            "($invokable)(",
            "string",
            "$command",
        ),
        ("(tool())(command:", "(tool())(", "string", "$command"),
        ("(new Tool)(command:", "(new Tool)(", "string", "$command"),
        (
            "($commands->expose())(secret:",
            "($commands->expose())(",
            "float",
            "$secret",
        ),
        (
            "->throughConverter()(secret:",
            "->throughConverter()(",
            "float",
            "$secret",
        ),
        (
            "fromCallable(render(...))(number:",
            "fromCallable(render(...))(",
            "int",
            "$number",
        ),
        ("$routed(value:", "$routed(", "string", "$value"),
    ] {
        let help = query(&mut server, "signatureHelp", marker, prefix);
        assert!(
            help.to_string().contains(&format!("{ty} {param}")),
            "{marker}: {help}"
        );
        assert_definition(
            &mut server,
            "definition",
            marker,
            prefix,
            provider_source,
            param,
        );
    }
    for (marker, prefix) in [
        ("'hidden'])(secret:", "'hidden'])("),
        ("('render')(value:", "('render')("),
        ("($opaque)(value:", "($opaque)("),
        (
            "render(...), render(...))(value:",
            "render(...), render(...))(",
        ),
    ] {
        let result = query(&mut server, "definition", marker, prefix);
        assert!(result.is_null(), "{marker}: {result}");
    }
    let diagnostics = php_analyzer::features::diagnostics::diagnostics(&server, &caller);
    let rejects: Vec<_> = diagnostics
        .iter()
        .filter(|item| {
            item.message
                .contains("callback parameter #1 cannot accept int")
        })
        .map(|item| item.range.start.line)
        .collect();
    let expected: Vec<_> = caller_source
        .lines()
        .enumerate()
        .filter_map(|(line, text)| text.ends_with("// rejects int").then_some(line as u32))
        .collect();
    assert_eq!(rejects, expected, "{diagnostics:?}");
    assert!(
        diagnostics.iter().any(|item| {
            item.message
                .contains("the documented signature requires a Closure")
                && caller_source
                    .lines()
                    .nth(item.range.start.line as usize)
                    .is_some_and(|line| line.ends_with("// returns an array"))
        }),
        "{diagnostics:?}"
    );
    assert_definition(
        &mut server,
        "typeDefinition",
        "echo $result",
        "echo $",
        provider_source,
        "Draft {",
    );
    let edited = provider_source.replace("'\\render'", "'\\alternate'");
    server.open_document(provider.clone(), 2, edited.clone());
    assert_definition(
        &mut server,
        "definition",
        "$routed(number:",
        "$routed(",
        &edited,
        "$number",
    );
    assert_definition(
        &mut server,
        "typeDefinition",
        "echo $result",
        "echo $",
        &edited,
        "FinalDraft {",
    );
    let completion = query(&mut server, "completion", "$result->preview", "$result->");
    let items = completion["items"].as_array().unwrap();
    assert!(
        items.iter().any(|item| item["label"] == "publish"),
        "{completion}"
    );
    assert!(
        items.iter().all(|item| item["label"] != "preview"),
        "{completion}"
    );
    assert_eq!(std::fs::read_to_string(&provider).unwrap(), provider_source);
}

#[test]
fn delegated_factory_results_resolve_ordinary_calls_with_live_providers() {
    let workspace = tempfile::tempdir().unwrap();
    let provider = workspace.path().join("models.php");
    let relay = workspace.path().join("factory.php");
    let caller = workspace.path().join("caller.php");
    let provider_source = r#"<?php
namespace Makers;
class Draft { public function preview(): void {} }
class FinalDraft { public function publish(): void {} }
function first(string $value): Draft { return new Draft; }
function second(int $number): FinalDraft { return new FinalDraft; }
const OPTIONS = ['callback' => __NAMESPACE__ . '\first'];
"#;
    let relay_source = r#"<?php
namespace Makers;
function forward(callable $callback): callable { return $callback; }
function make(bool $choose): callable {
    $args = $choose ? OPTIONS : OPTIONS;
    if (!$choose) { $pack = $args; } else { $pack = OPTIONS; }
    return forward(...$pack);
}
function either(bool $choose): callable {
    return $choose ? first(...) : second(...);
}
function unresolved(bool $choose, callable $unknown): callable {
    return $choose ? $unknown : first(...);
}
function recursive(): callable { return recursive(); }
function wrapped(): callable {
    return forward(fn (bool $flag): Draft => new Draft);
}
/** @return callable(string $label): FinalDraft */
function documented(): callable { return fn (string $label): FinalDraft => new FinalDraft; }
/** @return callable(string): FinalDraft */
function unnamed(): callable { return fn (string $actual): FinalDraft => new FinalDraft; }
function reset_callback(callable &$target, callable $replacement): void { $target = $replacement; }
class OpenFactory {
    public function make(): callable { return first(...); }
}
"#;
    let caller_source = r#"<?php
declare(strict_types=1);
namespace Makers;
function inspect(bool $choice, callable $opaque, OpenFactory $open): void {
    $handler = make($choice);
    $handler(value: 'draft');
    $handler(number: 42);
    $result = $handler('test');
    echo $result;
    $result->preview();
    make($choice)(value: 'direct')->preview();
    either($choice)('union')->preview();
    ($choice ? make($choice) : wrapped())('joined')->preview();
    unresolved($choice, $opaque)(value: 'unknown');
    recursive()(value: 'cycle');
    wrapped()(flag: true)->preview();
    documented()(label: 'documented')->publish();
    unnamed()(actual: 'unnamed')->publish();
    $open->make()(value: 'virtual');
    (new OpenFactory)->make()(value: 'fixed');
    $pack = OPTIONS;
    forward(...$pack)(value: 'local')->preview();
    $expired = make($choice);
    reset_callback($expired, $opaque);
    $expired(value: 'reassigned');
}
"#;
    std::fs::write(&provider, provider_source).unwrap();
    std::fs::write(&relay, relay_source).unwrap();
    let (connection, _client) = Connection::memory();
    let config =
        php_analyzer::config::Config::from_value(&json!({"diagnostics": {"typeErrors": true}}));
    let mut server = php_analyzer::server::Server::new(connection, config);
    server.set_roots(vec![workspace.path().to_owned()]);
    server.index_from_disk(&provider);
    server.index_from_disk(&relay);
    server.open_document(caller.clone(), 1, caller_source.into());
    let uri = php_analyzer::uri::from_path(&caller).unwrap();
    let provider_uri = php_analyzer::uri::from_path(&provider).unwrap();
    let relay_uri = php_analyzer::uri::from_path(&relay).unwrap();
    let lines = php_analyzer::document::LineIndex::new(caller_source);
    let query = |server: &mut php_analyzer::server::Server, method, marker, within| {
        let position = lines.position(caller_source, caller_source.find(marker).unwrap() + within);
        php_analyzer::protocol::handle_request(
            server,
            Request::new(
                1i32.into(),
                format!("textDocument/{method}"),
                json!({"textDocument": {"uri": uri}, "position": position}),
            ),
        )
        .response_result
        .unwrap()
    };
    let assert_definition = |server: &mut php_analyzer::server::Server,
                             method,
                             marker,
                             prefix: &str,
                             target_uri: &lsp_types::Uri,
                             target_source,
                             target| {
        let hit = query(server, method, marker, prefix.len());
        let expected = php_analyzer::document::LineIndex::new(target_source)
            .position(target_source, target_source.find(target).unwrap());
        assert_eq!(hit["uri"], target_uri.as_str(), "{marker}: {hit}");
        assert_eq!(hit["range"]["start"], json!(expected), "{marker}: {hit}");
    };
    let assert_completion =
        |server: &mut php_analyzer::server::Server, marker, prefix: &str, expected: &[&str]| {
            let result = query(server, "completion", marker, prefix.len());
            let mut methods: Vec<_> = result["items"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| item["label"].as_str())
                .filter(|name| matches!(*name, "preview" | "publish"))
                .collect();
            methods.sort_unstable();
            assert_eq!(methods, expected, "{marker}: {result}");
        };
    for (marker, prefix) in [
        ("$handler(value:", "$handler("),
        ("make($choice)(value:", "make($choice)("),
        ("forward(...$pack)(value:", "forward(...$pack)("),
        (
            "(new OpenFactory)->make()(value:",
            "(new OpenFactory)->make()(",
        ),
    ] {
        let help = query(&mut server, "signatureHelp", marker, prefix.len());
        assert!(
            help.to_string().contains("string $value"),
            "{marker}: {help}"
        );
        assert_definition(
            &mut server,
            "definition",
            marker,
            prefix,
            &provider_uri,
            provider_source,
            "$value",
        );
    }
    assert_definition(
        &mut server,
        "definition",
        "wrapped()(flag:",
        "wrapped()(",
        &relay_uri,
        relay_source,
        "$flag",
    );
    assert_definition(
        &mut server,
        "typeDefinition",
        "echo $result",
        "echo $",
        &provider_uri,
        provider_source,
        "Draft {",
    );
    assert_completion(&mut server, "$result->preview", "$result->", &["preview"]);
    assert_completion(
        &mut server,
        "('union')->preview",
        "('union')->",
        &["preview", "publish"],
    );
    assert_completion(
        &mut server,
        "('joined')->preview",
        "('joined')->",
        &["preview"],
    );
    assert_completion(
        &mut server,
        "(label: 'documented')->publish",
        "(label: 'documented')->",
        &["publish"],
    );
    assert_completion(
        &mut server,
        "(actual: 'unnamed')->publish",
        "(actual: 'unnamed')->",
        &["publish"],
    );
    for (marker, prefix) in [
        (
            "unresolved($choice, $opaque)(value:",
            "unresolved($choice, $opaque)(",
        ),
        ("recursive()(value:", "recursive()("),
        ("$open->make()(value:", "$open->make()("),
        ("$expired(value:", "$expired("),
    ] {
        assert!(
            query(&mut server, "definition", marker, prefix.len()).is_null(),
            "{marker}"
        );
    }
    let diagnostics = php_analyzer::features::diagnostics::diagnostics(&server, &caller);
    assert!(
        diagnostics
            .iter()
            .any(|item| item.message.contains("Unknown named parameter $number")),
        "{diagnostics:?}"
    );
    assert!(
        diagnostics
            .iter()
            .all(|item| !item.message.contains("Unknown named parameter $actual")),
        "{diagnostics:?}"
    );
    let edited = provider_source.replace("'\\first'", "'\\second'");
    server.open_document(provider.clone(), 2, edited.clone());
    assert_definition(
        &mut server,
        "definition",
        "$handler(number:",
        "$handler(",
        &provider_uri,
        &edited,
        "$number",
    );
    assert_definition(
        &mut server,
        "typeDefinition",
        "echo $result",
        "echo $",
        &provider_uri,
        &edited,
        "FinalDraft {",
    );
    assert_completion(&mut server, "$result->preview", "$result->", &["publish"]);
    assert_eq!(std::fs::read_to_string(&provider).unwrap(), provider_source);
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&provider, providers)).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_analyzer::document::LineIndex::new(text);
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
    let provider_lines = php_analyzer::document::LineIndex::new(providers);
    for (id, marker, prefix, target) in [
        (2, "$item->item()", "$item->", "item() {"),
        (3, "item()->standard()", "item()->", "standard():"),
        (4, "create()->item()", "create()->", "item() {"),
    ] {
        let hit = query(id, "definition", marker, prefix.len());
        assert_eq!(
            hit["uri"],
            php_analyzer::uri::from_path(&provider).unwrap().as_str(),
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_analyzer::document::LineIndex::new(text);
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_analyzer::document::LineIndex::new(text);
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_analyzer::document::LineIndex::new(text);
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_analyzer::document::LineIndex::new(text);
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_analyzer::document::LineIndex::new(text);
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_analyzer::document::LineIndex::new(text);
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    client
        .sender
        .send(did_open(&contract_path, contracts))
        .unwrap();
    let lines = php_analyzer::document::LineIndex::new(text);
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
            json!(php_analyzer::document::LineIndex::new(contracts).position(contracts, offset)),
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_analyzer::document::LineIndex::new(text);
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, source)).unwrap();
    client.sender.send(did_open(&shadow_path, shadow)).unwrap();
    let lines = php_analyzer::document::LineIndex::new(source);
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, source)).unwrap();
    let lines = php_analyzer::document::LineIndex::new(source);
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_analyzer::document::LineIndex::new(text);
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
    let uri = php_analyzer::uri::from_path(&path).unwrap();
    client.sender.send(did_open(&path, text)).unwrap();
    let lines = php_analyzer::document::LineIndex::new(text);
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
