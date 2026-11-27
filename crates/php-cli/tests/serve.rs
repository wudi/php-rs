//! Integration tests for `php-rs serve` multi-worker HTTP/1.1 + Keep-Alive server.
//!
//! Verifies:
//! 1. HTTP/1.1 Keep-Alive connection reuse across multiple sequential requests
//!    on a single TCP socket (including POST with Content-Length, chunked body,
//!    custom headers, status codes, HEAD, and static files).
//! 2. True multi-worker concurrency (N parallel clients running simultaneously)
//!    with Super Preload (`--preload`) + `.phprs-idx` + strict per-request static
//!    state isolation.
//! 3. Zero-VM built-in `--health` JSON metrics endpoint.
//! 4. Graceful exit via `--max-requests`.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn php_rs_bin() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root");
    let release = workspace_root.join("target/release/php-rs");
    if release.is_file() {
        release
    } else {
        PathBuf::from(env!("CARGO_BIN_EXE_php-rs"))
    }
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "phprs_serve_test_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_file(dir: &Path, rel: &str, content: &str) -> PathBuf {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&p, content).unwrap();
    p
}

/// Read one framed HTTP/1.1 response (with Content-Length) from a Keep-Alive stream.
fn read_http_response(
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
    is_head: bool,
) -> (u16, String, Vec<u8>) {
    let mut tmp = [0u8; 4096];
    let head_end;
    let body_start;
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            head_end = pos;
            body_start = pos + 4;
            break;
        }
        let n = stream.read(&mut tmp).expect("read http headers");
        assert!(n > 0, "unexpected EOF while reading headers");
        buf.extend_from_slice(&tmp[..n]);
    }
    let header_text = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let status: u16 = header_text
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let content_length: usize = header_text
        .lines()
        .skip(1)
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0);

    let need = if is_head { 0 } else { content_length };
    while buf.len() < body_start + need {
        let n = stream.read(&mut tmp).expect("read http body");
        assert!(n > 0, "unexpected EOF while reading body");
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = buf[body_start..body_start + need].to_vec();
    buf.drain(..body_start + need);
    (status, header_text, body)
}

/// Spawn `php-rs serve` on an ephemeral port (`127.0.0.1:0`) and parse the actual
/// bound `host:port` from the startup banner on stderr.
fn spawn_serve(args: &[&str]) -> (Child, String) {
    let mut child = Command::new(php_rs_bin())
        .arg("serve")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn php-rs serve");

    let stderr = child.stderr.take().expect("stderr pipe");
    let mut reader = std::io::BufReader::new(stderr);
    let mut line = String::new();
    use std::io::BufRead;
    let deadline = Instant::now() + Duration::from_secs(10);
    let addr = loop {
        line.clear();
        let n = reader.read_line(&mut line).expect("read banner line");
        assert!(n > 0, "php-rs serve exited before printing startup banner");
        if let Some(pos) = line.find("http://") {
            let rest = &line[pos + 7..];
            let host_port = rest.split_whitespace().next().unwrap().to_string();
            break host_port;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for serve banner"
        );
    };
    // Drain stderr in background so the server never blocks on a full stderr pipe.
    std::thread::spawn(move || {
        let mut sink = String::new();
        while reader.read_line(&mut sink).unwrap_or(0) > 0 {
            sink.clear();
        }
    });
    (child, addr)
}

#[test]
fn serve_keep_alive_chunked_static_health_and_preload_isolation() {
    let dir = temp_dir("keep_alive");

    write_file(
        &dir,
        "lib.php",
        r#"<?php
class RequestCounter {
    public static int $n = 0;
    public static function hit(): int {
        self::$n++;
        return self::$n;
    }
}
"#,
    );
    let preload = write_file(
        &dir,
        "preload.php",
        r#"<?php
require_once __DIR__ . '/lib.php';
RequestCounter::$n = 999;
"#,
    );
    write_file(&dir, "public/hello.txt", "static-ok");
    write_file(
        &dir,
        "public/index.php",
        r#"<?php
header('X-Custom: php-rs');
$method = $_SERVER['REQUEST_METHOD'];
$body = file_get_contents('php://input');
$q = $_GET['id'] ?? 'none';
$hit = RequestCounter::hit();
echo json_encode([
    'method' => $method,
    'id' => $q,
    'hit' => $hit,
    'body' => $body,
    'proto' => $_SERVER['SERVER_PROTOCOL'],
]);
"#,
    );

    let docroot = dir.join("public");
    let (mut child, addr) = spawn_serve(&[
        "--listen",
        "127.0.0.1:0",
        "--docroot",
        docroot.to_str().unwrap(),
        "--preload",
        preload.to_str().unwrap(),
        "--workers",
        "4",
        "--health",
        "/__health",
        "--quiet",
        "--max-requests",
        "20",
    ]);

    // 1. Single Keep-Alive TCP connection: 6 different requests in a row!
    let mut stream = TcpStream::connect(&addr).expect("connect to php-rs serve");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut buf = Vec::new();

    // Req 1: GET /index.php?id=1
    stream
        .write_all(b"GET /index.php?id=1 HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let (st, hdrs, body) = read_http_response(&mut stream, &mut buf, false);
    assert_eq!(st, 200);
    assert!(hdrs.to_ascii_lowercase().contains("connection: keep-alive"));
    assert!(hdrs.contains("X-Custom: php-rs"));
    let body_str = String::from_utf8(body).unwrap();
    assert!(body_str.contains("\"id\":\"1\""));
    assert!(body_str.contains("\"hit\":1"), "static leaked: {body_str}");

    // Req 2: POST with Content-Length on the SAME socket
    stream
        .write_all(
            b"POST /index.php?id=2 HTTP/1.1\r\nHost: localhost\r\nContent-Length: 11\r\n\r\nhello world",
        )
        .unwrap();
    let (st, _, body) = read_http_response(&mut stream, &mut buf, false);
    assert_eq!(st, 200);
    let body_str = String::from_utf8(body).unwrap();
    assert!(body_str.contains("\"method\":\"POST\""));
    assert!(body_str.contains("\"body\":\"hello world\""));
    assert!(body_str.contains("\"hit\":1"), "static leaked: {body_str}");

    // Req 3: POST with Transfer-Encoding: chunked on the SAME socket
    stream
        .write_all(
            b"POST /index.php?id=3 HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nchunk\r\n3\r\n-ed\r\n0\r\n\r\n",
        )
        .unwrap();
    let (st, _, body) = read_http_response(&mut stream, &mut buf, false);
    assert_eq!(st, 200);
    let body_str = String::from_utf8(body).unwrap();
    assert!(body_str.contains("\"body\":\"chunk-ed\""));
    assert!(body_str.contains("\"hit\":1"));

    // Req 4: Static file on the SAME socket
    stream
        .write_all(b"GET /hello.txt HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let (st, hdrs, body) = read_http_response(&mut stream, &mut buf, false);
    assert_eq!(st, 200);
    assert!(hdrs.contains("text/plain"));
    assert_eq!(body, b"static-ok");

    // Req 5: HEAD request on the SAME socket
    stream
        .write_all(b"HEAD /hello.txt HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let (st, hdrs, body) = read_http_response(&mut stream, &mut buf, true);
    assert_eq!(st, 200);
    assert!(hdrs.contains("Content-Length: 9"));
    assert!(body.is_empty());

    // Req 6: Built-in zero-VM health endpoint on the SAME socket
    stream
        .write_all(b"GET /__health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let (st, hdrs, body) = read_http_response(&mut stream, &mut buf, false);
    assert_eq!(st, 200);
    assert!(hdrs.to_ascii_lowercase().contains("connection: close"));
    let health_json = String::from_utf8(body).unwrap();
    assert!(health_json.contains("\"status\":\"ok\""));
    assert!(health_json.contains("\"workers\":4"));
    assert!(
        !health_json.contains("\"keep_alive_reuses\":0"),
        "expected keep_alive_reuses > 0, got: {health_json}"
    );
    drop(stream);

    // 2. Concurrent multi-client blast (14 more requests across 7 threads -> total 20 -> triggers --max-requests graceful exit!)
    let mut handles = Vec::new();
    for t in 0..7 {
        let addr = addr.clone();
        handles.push(std::thread::spawn(move || {
            let mut s = TcpStream::connect(&addr).expect("concurrent connect");
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut b = Vec::new();
            for j in 0..2 {
                let id = t * 10 + j;
                let req = format!(
                    "GET /index.php?id={id} HTTP/1.1\r\nHost: localhost\r\n{}\r\n",
                    if j == 1 { "Connection: close\r\n" } else { "" }
                );
                s.write_all(req.as_bytes()).unwrap();
                let (st, _, body) = read_http_response(&mut s, &mut b, false);
                assert_eq!(st, 200);
                let text = String::from_utf8(body).unwrap();
                assert!(text.contains(&format!("\"id\":\"{id}\"")));
                assert!(text.contains("\"hit\":1"), "concurrent static leak: {text}");
            }
        }));
    }
    for h in handles {
        h.join().expect("client thread");
    }

    // Server must exit cleanly with status 0 once 20 requests are served.
    let status = child.wait().expect("wait for php-rs serve exit");
    assert!(status.success(), "php-rs serve exited with {status}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn serve_router_front_controller_and_static_decline() {
    let dir = temp_dir("router");
    write_file(&dir, "public/asset.css", "body{color:red}");
    let router = write_file(
        &dir,
        "router.php",
        r#"<?php
$uri = parse_url($_SERVER['REQUEST_URI'], PHP_URL_PATH);
if ($uri === '/asset.css') {
    return false;
}
http_response_code(201);
header('Content-Type: application/json');
echo json_encode(['routed' => $uri]);
"#,
    );

    let docroot = dir.join("public");
    let (mut child, addr) = spawn_serve(&[
        "--listen",
        "127.0.0.1:0",
        "--docroot",
        docroot.to_str().unwrap(),
        "--router",
        router.to_str().unwrap(),
        "--workers",
        "2",
        "--quiet",
        "--max-requests",
        "2",
    ]);

    let mut stream = TcpStream::connect(&addr).expect("connect to router serve");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut buf = Vec::new();

    // 1. Dynamic routed path
    stream
        .write_all(b"GET /api/users HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let (st, hdrs, body) = read_http_response(&mut stream, &mut buf, false);
    assert_eq!(st, 201);
    assert!(hdrs.contains("application/json"));
    assert_eq!(
        String::from_utf8(body).unwrap(),
        r#"{"routed":"\/api\/users"}"#
    );

    // 2. Router returns false -> falls back to static asset on the same Keep-Alive socket
    stream
        .write_all(b"GET /asset.css HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let (st, hdrs, body) = read_http_response(&mut stream, &mut buf, false);
    assert_eq!(st, 200);
    assert!(hdrs.contains("text/css"));
    assert_eq!(body, b"body{color:red}");
    drop(stream);

    let status = child.wait().expect("wait for router serve exit");
    assert!(status.success(), "router serve exited with {status}");
    let _ = fs::remove_dir_all(&dir);
}
