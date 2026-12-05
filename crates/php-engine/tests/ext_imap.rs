#![cfg(all(not(target_os = "wasi"), feature = "ext-imap"))]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

use php_engine::builtins::extensions::shared_registry;
use php_engine::{RequestGuard, Vm};

fn run_php(code: &str) -> String {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", shared_registry()).unwrap();
    vm.capture_output();
    let src = code.trim_start().strip_prefix("<?php").unwrap_or(code);
    let status = vm.run_direct(src);
    let out = String::from_utf8_lossy(&vm.take_output()).into_owned();
    assert_eq!(status, 0, "PHP failed with status {status}:\n{out}");
    out
}

#[test]
fn imap_metadata_constants_and_class() {
    let out = run_php(
        r#"<?php
        var_dump(extension_loaded('imap'));
        var_dump(class_exists('IMAP\\Connection'));
        $rc = new ReflectionClass('IMAP\\Connection');
        var_dump($rc->isFinal());
        var_dump(ini_get('imap.enable_insecure_rsh'));
        var_dump(NIL, OP_HALFOPEN, OP_READONLY, CL_EXPUNGE, FT_UID, FT_PEEK, SA_ALL, TYPEMULTIPART, ENCBASE64);
        try {
            new IMAP\Connection();
            echo "UNEXPECTED\n";
        } catch (Error $e) {
            echo "DIRECT_CTOR_BLOCKED\n";
        }
        var_dump(imap_timeout(IMAP_OPENTIMEOUT, 15));
        var_dump(imap_timeout(IMAP_OPENTIMEOUT));
        var_dump(imap_errors());
        var_dump(imap_alerts());
        var_dump(imap_last_error());
        "#,
    );
    assert!(out.contains("bool(true)"), "{out}");
    assert!(out.contains("DIRECT_CTOR_BLOCKED"), "{out}");
    assert!(out.contains("int(32768)"), "{out}");
    assert!(out.contains("int(31)"), "{out}");
    assert!(out.contains("int(15)"), "{out}");
}

#[test]
fn imap_encoding_and_utf7() {
    let out = run_php(
        r#"<?php
        $raw = "Hello, IMAP World!\r\nSecond line with UTF-8: 你好世界";
        $b64 = imap_binary($raw);
        var_dump(imap_base64($b64) === $raw);

        $qp = imap_8bit("Café = 100%\r\nLine 2");
        var_dump(imap_qprint($qp) === "Café = 100%\r\nLine 2");

        $iso = "INBOX/R\xe9sum\xe9 & Notes";
        $u7 = imap_utf7_encode($iso);
        var_dump($u7);
        var_dump(imap_utf7_decode($u7) === $iso);

        $utf8 = "INBOX/收件箱 & Archive/日本語";
        $mu7 = imap_utf8_to_mutf7($utf8);
        var_dump($mu7);
        var_dump(imap_mutf7_to_utf8($mu7) === $utf8);
        "#,
    );
    let true_count = out.matches("bool(true)").count();
    assert_eq!(true_count, 4, "expected 4 bool(true), got:\n{out}");
}

#[test]
fn imap_rfc822_and_mime_decode() {
    let out = run_php(
        r#"<?php
        $written = imap_rfc822_write_address("alice", "example.com", "Alice Smith");
        echo "WRITTEN:$written\n";

        $list = imap_rfc822_parse_adrlist('Alice Smith <alice@example.com>, bob, "Doe, John" <john@example.org>', 'default.test');
        echo "COUNT:" . count($list) . "\n";
        echo "0:" . $list[0]->personal . "|" . $list[0]->mailbox . "|" . $list[0]->host . "\n";
        echo "1:" . $list[1]->mailbox . "|" . $list[1]->host . "\n";
        echo "2:" . $list[2]->personal . "|" . $list[2]->mailbox . "|" . $list[2]->host . "\n";

        $hdr = "From: Alice <alice@example.com>\r\nTo: Bob <bob@example.com>\r\nSubject: Hello\r\nDate: Mon, 01 Jan 2026 12:00:00 +0000\r\nMessage-ID: <m1@example.com>\r\n\r\n";
        $parsed = imap_rfc822_parse_headers($hdr);
        echo "SUBJ:" . $parsed->subject . "\n";
        echo "FROM:" . $parsed->from[0]->mailbox . "@" . $parsed->from[0]->host . "\n";
        echo "MSGID:" . $parsed->message_id . "\n";

        $decoded = imap_mime_header_decode("=?UTF-8?B?5L2g5aW9?= =?UTF-8?Q?_World?=");
        echo "MIME_COUNT:" . count($decoded) . "\n";
        echo "UTF8:" . imap_utf8("=?UTF-8?B?5L2g5aW9?= =?UTF-8?Q?_World?=") . "\n";
        "#,
    );
    assert!(
        out.contains("WRITTEN:Alice Smith <alice@example.com>"),
        "{out}"
    );
    assert!(out.contains("COUNT:3"), "{out}");
    assert!(out.contains("0:Alice Smith|alice|example.com"), "{out}");
    assert!(out.contains("1:bob|default.test"), "{out}");
    assert!(out.contains("2:Doe, John|john|example.org"), "{out}");
    assert!(out.contains("SUBJ:Hello"), "{out}");
    assert!(out.contains("FROM:alice@example.com"), "{out}");
    assert!(out.contains("MSGID:<m1@example.com>"), "{out}");
    assert!(out.contains("MIME_COUNT:2"), "{out}");
    assert!(out.contains("UTF8:你好 World"), "{out}");
}

#[test]
fn imap_mail_compose_multipart() {
    let out = run_php(
        r#"<?php
        $env = [
            'from' => 'sender@example.com',
            'to' => 'rcpt@example.com',
            'subject' => 'Multipart Test',
            'custom_headers' => ['X-Custom: php-rs'],
        ];
        $bodies = [
            ['type' => TYPEMULTIPART, 'subtype' => 'mixed'],
            [
                'type' => TYPETEXT,
                'subtype' => 'plain',
                'charset' => 'utf-8',
                'contents.data' => "Hello body\r\n",
            ],
            [
                'type' => TYPEAPPLICATION,
                'subtype' => 'octet-stream',
                'encoding' => ENCBASE64,
                'disposition.type' => 'attachment',
                'disposition' => ['filename' => 'hello.bin'],
                'contents.data' => base64_encode("BINARYDATA"),
            ],
        ];
        $msg = imap_mail_compose($env, $bodies);
        var_dump(str_contains($msg, "From: sender@example.com\r\n"));
        var_dump(str_contains($msg, "X-Custom: php-rs\r\n"));
        var_dump(str_contains($msg, "MIME-Version: 1.0\r\n"));
        var_dump(str_contains($msg, "Content-Type: MULTIPART/mixed;"));
        var_dump(str_contains($msg, "Hello body"));
        var_dump(str_contains($msg, base64_encode("BINARYDATA")));
        "#,
    );
    assert_eq!(out.matches("bool(true)").count(), 6, "{out}");
}

fn spawn_mock_imap_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        if let Ok((stream, _)) = listener.accept() {
            handle_mock_imap(stream);
        }
    });
    port
}

fn handle_mock_imap(mut stream: TcpStream) {
    let raw_hdr = b"From: Alice <alice@example.com>\r\nTo: Bob <bob@example.com>\r\nSubject: Mock Subject\r\nDate: Mon, 01 Jan 2026 10:00:00 +0000\r\nMessage-ID: <mock1@example.com>\r\n\r\n";
    let raw_body = b"Hello from mock IMAP!\r\n";

    let _ = stream.write_all(
        b"* OK [CAPABILITY IMAP4rev1 LITERAL+ SORT THREAD=REFERENCES QUOTA ACL] Mock IMAP ready\r\n",
    );
    let _ = stream.write_all(b"* OK [ALERT] Welcome alert\r\n");

    let reader_stream = stream.try_clone().unwrap();
    let mut reader = BufReader::new(reader_stream);
    let mut line = String::new();
    while reader.read_line(&mut line).unwrap_or(0) > 0 {
        let trimmed = line.trim_end_matches(['\r', '\n']).to_owned();
        line.clear();
        let mut parts = trimmed.splitn(2, ' ');
        let tag = parts.next().unwrap_or("A0");
        let cmd = parts.next().unwrap_or("");
        let upper = cmd.to_ascii_uppercase();

        if upper.starts_with("CAPABILITY") {
            let _ = stream
                .write_all(b"* CAPABILITY IMAP4rev1 LITERAL+ SORT THREAD=REFERENCES QUOTA ACL\r\n");
            let _ = stream.write_all(format!("{tag} OK CAPABILITY completed\r\n").as_bytes());
        } else if upper.starts_with("LOGIN ") {
            let _ = stream.write_all(format!("{tag} OK LOGIN completed\r\n").as_bytes());
        } else if upper.starts_with("SELECT ") || upper.starts_with("EXAMINE ") {
            let _ = stream.write_all(b"* 1 EXISTS\r\n");
            let _ = stream.write_all(b"* 1 RECENT\r\n");
            let _ = stream.write_all(b"* OK [UIDVALIDITY 42] UIDs valid\r\n");
            let _ = stream.write_all(b"* OK [UIDNEXT 101] Predicted next UID\r\n");
            let _ =
                stream.write_all(format!("{tag} OK [READ-WRITE] SELECT completed\r\n").as_bytes());
        } else if upper.starts_with("NOOP") {
            let _ = stream.write_all(format!("{tag} OK NOOP completed\r\n").as_bytes());
        } else if upper.starts_with("STATUS ") {
            let _ = stream.write_all(
                b"* STATUS \"INBOX\" (MESSAGES 1 RECENT 1 UNSEEN 1 UIDNEXT 101 UIDVALIDITY 42)\r\n",
            );
            let _ = stream.write_all(format!("{tag} OK STATUS completed\r\n").as_bytes());
        } else if upper.starts_with("LIST ") {
            let _ = stream.write_all(b"* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n");
            let _ = stream.write_all(b"* LIST (\\HasNoChildren) \"/\" \"Sent\"\r\n");
            let _ = stream.write_all(format!("{tag} OK LIST completed\r\n").as_bytes());
        } else if upper.starts_with("FETCH ") || upper.starts_with("UID FETCH ") {
            if upper.contains("BODYSTRUCTURE") {
                let _ = stream.write_all(
                    b"* 1 FETCH (UID 100 BODYSTRUCTURE (\"TEXT\" \"PLAIN\" (\"CHARSET\" \"UTF-8\") NIL NIL \"7BIT\" 23 1))\r\n",
                );
            } else if upper.contains("BODY.PEEK[HEADER]") {
                let _ = stream.write_all(
                    format!(
                        "* 1 FETCH (UID 100 FLAGS (\\Recent) INTERNALDATE \"01-Jan-2026 10:00:00 +0000\" RFC822.SIZE 180 BODY[HEADER] {{{}}}\r\n",
                        raw_hdr.len()
                    )
                    .as_bytes(),
                );
                let _ = stream.write_all(raw_hdr);
                let _ = stream.write_all(b")\r\n");
            } else if upper.contains("BODY[TEXT]") || upper.contains("BODY.PEEK[TEXT]") {
                let _ = stream.write_all(
                    format!("* 1 FETCH (UID 100 BODY[TEXT] {{{}}}\r\n", raw_body.len()).as_bytes(),
                );
                let _ = stream.write_all(raw_body);
                let _ = stream.write_all(b")\r\n");
            } else if upper.contains("UID") {
                let _ = stream.write_all(b"* 1 FETCH (UID 100)\r\n");
            }
            let _ = stream.write_all(format!("{tag} OK FETCH completed\r\n").as_bytes());
        } else if upper.starts_with("SEARCH ") || upper.starts_with("UID SEARCH ") {
            let _ = stream.write_all(b"* SEARCH 100\r\n");
            let _ = stream.write_all(format!("{tag} OK SEARCH completed\r\n").as_bytes());
        } else if upper.starts_with("GETQUOTAROOT ") {
            let _ = stream.write_all(b"* QUOTAROOT \"INBOX\" \"\"\r\n");
            let _ = stream.write_all(b"* QUOTA \"\" (STORAGE 12 1024)\r\n");
            let _ = stream.write_all(format!("{tag} OK GETQUOTAROOT completed\r\n").as_bytes());
        } else if upper.starts_with("GETACL ") {
            let _ = stream.write_all(b"* ACL \"INBOX\" \"alice\" \"lrswipkxtea\"\r\n");
            let _ = stream.write_all(format!("{tag} OK GETACL completed\r\n").as_bytes());
        } else if upper.starts_with("LOGOUT") {
            let _ = stream.write_all(b"* BYE Logging out\r\n");
            let _ = stream.write_all(format!("{tag} OK LOGOUT completed\r\n").as_bytes());
            break;
        } else {
            let _ = stream.write_all(format!("{tag} OK completed\r\n").as_bytes());
        }
    }
}

#[test]
fn imap_loopback_protocol_flow() {
    let port = spawn_mock_imap_server();
    let code = format!(
        r#"<?php
        $mbox = "{{127.0.0.1:{port}/imap/notls}}INBOX";
        $conn = imap_open($mbox, "alice", "secret");
        var_dump($conn instanceof IMAP\Connection);
        var_dump(imap_is_open($conn));
        var_dump(imap_ping($conn));
        var_dump(imap_num_msg($conn));
        var_dump(imap_num_recent($conn));
        var_dump(imap_uid($conn, 1));
        var_dump(imap_msgno($conn, 100));

        $alerts = imap_alerts();
        echo "ALERT:" . ($alerts ? $alerts[0] : "none") . "\n";

        $st = imap_status($conn, $mbox, SA_ALL);
        echo "STATUS:" . $st->messages . "|" . $st->uidvalidity . "\n";

        $boxes = imap_list($conn, "{{127.0.0.1:{port}/imap/notls}}", "*");
        echo "BOXES:" . count($boxes) . "\n";

        $hdr = imap_headerinfo($conn, 1);
        echo "SUBJECT:" . $hdr->subject . "\n";

        $struct = imap_fetchstructure($conn, 1);
        echo "STRUCT:" . $struct->type . "|" . $struct->subtype . "|" . $struct->encoding . "\n";

        $body = imap_body($conn, 1);
        echo "BODY:" . trim($body) . "\n";

        $quota = imap_get_quotaroot($conn, "INBOX");
        echo "QUOTA:" . $quota['usage'] . "/" . $quota['limit'] . "\n";

        $acl = imap_getacl($conn, "INBOX");
        echo "ACL:" . $acl['alice'] . "\n";

        var_dump(imap_close($conn));
        var_dump(imap_is_open($conn));
        try {{
            imap_num_msg($conn);
            echo "UNEXPECTED_OPEN\n";
        }} catch (ValueError $e) {{
            echo "CLOSED_VALUE_ERROR\n";
        }}
        "#
    );
    let out = run_php(&code);
    assert!(out.contains("ALERT:Welcome alert"), "{out}");
    assert!(out.contains("STATUS:1|42"), "{out}");
    assert!(out.contains("BOXES:2"), "{out}");
    assert!(out.contains("SUBJECT:Mock Subject"), "{out}");
    assert!(out.contains("STRUCT:0|PLAIN|0"), "{out}");
    assert!(out.contains("BODY:Hello from mock IMAP!"), "{out}");
    assert!(out.contains("QUOTA:12/1024"), "{out}");
    assert!(out.contains("ACL:lrswipkxtea"), "{out}");
    assert!(out.contains("CLOSED_VALUE_ERROR"), "{out}");
}
