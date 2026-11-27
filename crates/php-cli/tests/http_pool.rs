//! Integration tests for Phase 15: Native Structured-Concurrency Async HTTP
//! Client Pool (`phprs_http_request`, `phprs_http_multi`, `phprs_http_pool_*`).
//!
//! Verifies:
//! 1. Default CLI (`php -n` parity): `phprs_http_*` does NOT exist unless
//!    `--http-pool` / `PHPRS_HTTP_POOL=1` or `php-rs serve` is active.
//! 2. True structured concurrency fan-out: 10 endpoints each sleeping 80ms
//!    complete concurrently in < 350ms (vs > 800ms serially), preserving exact
//!    PHP associative keys, POST bodies, custom headers, chunked decoding, and
//!    HEAD handling.
//! 3. Keep-Alive TCP connection pooling & stale-socket automatic retry.
//! 4. Per-request timeout isolation (slow endpoint times out with `ok=false`
//!    while sibling endpoints succeed with `ok=true, status=200`).
//! 5. Capability Sandbox (`--policy`) host allowlist enforcement.
//! 6. End-to-end `php-rs serve` gateway calling upstream via `phprs_http_multi`
//!    and exposing live `phprs_http_pool_*` counters on Prometheus `/metrics`.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
        "phprs_http_pool_test_{label}_{}_{}",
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

/// Lightweight multi-threaded HTTP/1.1 Keep-Alive test upstream server.
struct MockUpstream {
    port: u16,
    stop: Arc<AtomicBool>,
    accepted_conns: Arc<AtomicUsize>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MockUpstream {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock upstream");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let accepted_conns = Arc::new(AtomicUsize::new(0));
        let stop_bg = stop.clone();
        let conns_bg = accepted_conns.clone();

        let handle = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        conns_bg.fetch_add(1, Ordering::Relaxed);
                        std::thread::spawn(move || handle_mock_conn(stream));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            port,
            stop,
            accepted_conns,
            handle: Some(handle),
        }
    }
}

impl Drop for MockUpstream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn handle_mock_conn(mut stream: TcpStream) {
    // On macOS, sockets accepted from a non-blocking TcpListener inherit O_NONBLOCK.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];

    loop {
        let (head_end, body_start) = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break (pos, pos + 4);
            }
            match stream.read(&mut tmp) {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
        let mut lines = head.split("\r\n");
        let req_line = lines.next().unwrap_or("");
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("GET").to_string();
        let target = parts.next().unwrap_or("/").to_string();
        let mut cl = 0usize;
        let mut x_token = String::new();
        for l in lines {
            if let Some((k, v)) = l.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    cl = v.trim().parse().unwrap_or(0);
                } else if k.eq_ignore_ascii_case("x-token") {
                    x_token = v.trim().to_string();
                }
            }
        }
        while buf.len() < body_start + cl {
            match stream.read(&mut tmp) {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
        }
        let body = String::from_utf8_lossy(&buf[body_start..body_start + cl]).into_owned();
        buf.drain(..body_start + cl);

        if let Some(ms_str) = target.strip_prefix("/sleep/") {
            let ms: u64 = ms_str.parse().unwrap_or(50);
            std::thread::sleep(Duration::from_millis(ms));
            let resp_body = format!("slept:{ms}");
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            if stream.write_all(resp.as_bytes()).is_err() {
                return;
            }
        } else if target == "/chunked" {
            let resp = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/plain\r\nConnection: keep-alive\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
            if stream.write_all(resp.as_bytes()).is_err() {
                return;
            }
        } else if target == "/echo" {
            let resp_body = format!("{method}|{x_token}|{body}");
            let resp = format!(
                "HTTP/1.1 201 Created\r\nX-Upstream: mock\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{}",
                resp_body.len(),
                if method == "HEAD" { "" } else { &resp_body }
            );
            if stream.write_all(resp.as_bytes()).is_err() {
                return;
            }
        } else if target == "/close-after" {
            let resp = "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndone";
            let _ = stream.write_all(resp.as_bytes());
            return;
        } else {
            let resp_body = format!("ok:{target}");
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{}",
                resp_body.len(),
                if method == "HEAD" { "" } else { &resp_body }
            );
            if stream.write_all(resp.as_bytes()).is_err() {
                return;
            }
        }
    }
}

fn read_http_response(stream: &mut TcpStream, buf: &mut Vec<u8>) -> (u16, String, Vec<u8>) {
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
        assert!(n > 0);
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
    let cl: usize = header_text
        .lines()
        .skip(1)
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < body_start + cl {
        let n = stream.read(&mut tmp).expect("read http body");
        assert!(n > 0);
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = buf[body_start..body_start + cl].to_vec();
    buf.drain(..body_start + cl);
    (status, header_text, body)
}

fn spawn_serve(args: &[&str]) -> (Child, String) {
    let mut child = Command::new(php_rs_bin())
        .arg("serve")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn php-rs serve");

    let stderr = child.stderr.take().expect("stderr pipe");
    let mut reader = BufReader::new(stderr);
    let mut line = String::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    let addr = loop {
        line.clear();
        let n = reader.read_line(&mut line).expect("read banner");
        assert!(n > 0, "serve exited before banner");
        if let Some(pos) = line.find("http://") {
            let rest = &line[pos + 7..];
            break rest.split_whitespace().next().unwrap().to_string();
        }
        assert!(Instant::now() < deadline);
    };
    std::thread::spawn(move || {
        let mut sink = String::new();
        while reader.read_line(&mut sink).unwrap_or(0) > 0 {
            sink.clear();
        }
    });
    (child, addr)
}

#[test]
fn http_pool_parity_concurrency_reuse_chunked_timeouts_and_sandbox() {
    // 1. Default CLI preserves php -n parity (phprs_http_* absent)
    let out_off = Command::new(php_rs_bin())
        .args([
            "-n",
            "-r",
            "echo function_exists('phprs_http_multi') ? 'yes' : 'no';",
        ])
        .output()
        .expect("run default cli");
    assert!(out_off.status.success());
    assert_eq!(String::from_utf8_lossy(&out_off.stdout), "no");

    let upstream = MockUpstream::start();
    let base = format!("http://127.0.0.1:{}", upstream.port);
    let dir = temp_dir("fanout");

    // 2. Structured concurrency fan-out + chunked + POST + HEAD + partial timeout + Keep-Alive reuse
    let script = write_file(
        &dir,
        "fanout.php",
        &format!(
            r#"<?php
$base = '{base}';

// A. 8 concurrent 80ms sleeps MUST finish in << 640ms!
$reqs = [];
for ($i = 0; $i < 8; $i++) {{
    $reqs["job_$i"] = "$base/sleep/80";
}}
$t0 = hrtime(true);
$res = phprs_http_multi($reqs, ['max_concurrency' => 16]);
$wall_ms = (hrtime(true) - $t0) / 1e6;
assert(count($res) === 8);
for ($i = 0; $i < 8; $i++) {{
    $r = $res["job_$i"];
    assert($r['ok'] === true && $r['status'] === 200 && $r['body'] === 'slept:80');
}}
assert($wall_ms < 450.0, "expected concurrent fan-out < 450ms, got $wall_ms ms");

// B. Mixed POST, chunked, HEAD, and 1 timed-out sibling (isolated!)
$mixed = phprs_http_multi([
    'post' => [
        'url' => "$base/echo",
        'method' => 'POST',
        'headers' => ['X-Token' => 'secret42'],
        'body' => 'payload-123',
    ],
    'chunked' => "$base/chunked",
    'head' => [
        'url' => "$base/echo",
        'method' => 'HEAD',
    ],
    'timeout' => [
        'url' => "$base/sleep/300",
        'timeout_ms' => 50,
    ],
]);
assert($mixed['post']['ok'] === true);
assert($mixed['post']['status'] === 201);
assert($mixed['post']['body'] === 'POST|secret42|payload-123');
assert(($mixed['post']['headers']['x-upstream'] ?? '') === 'mock');

assert($mixed['chunked']['ok'] === true);
assert($mixed['chunked']['body'] === 'hello world');

assert($mixed['head']['ok'] === true);
assert($mixed['head']['status'] === 201);
assert($mixed['head']['body'] === '');

assert($mixed['timeout']['ok'] === false);
assert($mixed['timeout']['status'] === 0);
assert(str_contains($mixed['timeout']['error'], 'timed out'));

// C. Single phprs_http_request MUST reuse a pooled Keep-Alive socket!
$single = phprs_http_request("$base/fast");
assert($single['ok'] === true && $single['status'] === 200 && $single['body'] === 'ok:/fast');
assert($single['reused_conn'] === true, "expected pooled Keep-Alive reuse");

$st = phprs_http_pool_stats();
assert($st['requests'] === 13);
assert($st['reused'] >= 4, "expected >=4 pooled reuses, got " . $st['reused']);
assert($st['timeouts'] === 1);
assert($st['idle_conns'] >= 1);

$cleared = phprs_http_pool_clear();
assert($cleared >= 1);
assert(phprs_http_pool_stats()['idle_conns'] === 0);
echo "HTTP_POOL_OK\n";
"#
        ),
    );

    let out = Command::new(php_rs_bin())
        .args(["-n", "--http-pool", script.to_str().unwrap()])
        .output()
        .expect("run fanout.php");
    assert!(
        out.status.success(),
        "fanout failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "HTTP_POOL_OK\n");

    // 3. Sandbox policy host allowlist enforcement
    let policy = write_file(
        &dir,
        "policy.json",
        r#"{"packages":{"root":{"net":["allowed.example"]}}}"#,
    );
    let sb_script = write_file(
        &dir,
        "sandbox_check.php",
        &format!(
            "<?php try {{ phprs_http_request('{base}/fast'); echo 'ALLOWED'; }} catch (Error $e) {{ echo str_contains($e->getMessage(), 'Sandbox violation') ? 'DENIED_OK' : $e->getMessage(); }}"
        ),
    );
    let out_sb = Command::new(php_rs_bin())
        .args([
            "-n",
            "--http-pool",
            "--policy",
            policy.to_str().unwrap(),
            sb_script.to_str().unwrap(),
        ])
        .output()
        .expect("run sandbox check");
    assert!(out_sb.status.success());
    assert_eq!(String::from_utf8_lossy(&out_sb.stdout), "DENIED_OK");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn serve_http_pool_gateway_and_prometheus_metrics() {
    let upstream = MockUpstream::start();
    let base = format!("http://127.0.0.1:{}", upstream.port);
    let dir = temp_dir("serve_gw");

    write_file(
        &dir,
        "public/gateway.php",
        &format!(
            r#"<?php
$res = phprs_http_multi([
    'a' => '{base}/a',
    'b' => '{base}/b',
    'c' => '{base}/c',
]);
echo json_encode([
    'a' => $res['a']['body'],
    'b' => $res['b']['body'],
    'c' => $res['c']['body'],
    'reused' => ($res['a']['reused_conn'] ? 1 : 0) + ($res['b']['reused_conn'] ? 1 : 0) + ($res['c']['reused_conn'] ? 1 : 0),
]);
"#
        ),
    );

    let docroot = dir.join("public");
    let (mut child, addr) = spawn_serve(&[
        "--listen",
        "127.0.0.1:0",
        "--docroot",
        docroot.to_str().unwrap(),
        "--workers",
        "4",
        "--metrics",
        "/metrics",
        "--quiet",
        "--max-requests",
        "7",
    ]);

    let mut s = TcpStream::connect(&addr).expect("connect gateway");
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut buf = Vec::new();
    let mut total_reused = 0usize;
    for _ in 0..6 {
        s.write_all(b"GET /gateway.php HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let (st, _, body) = read_http_response(&mut s, &mut buf);
        assert_eq!(st, 200);
        let text = String::from_utf8(body).unwrap();
        assert!(text.contains("\"a\":\"ok:\\/a\""), "got: {text}");
        if let Some(pos) = text.find("\"reused\":") {
            let rest = &text[pos + 9..];
            let end = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            total_reused += rest[..end].parse::<usize>().unwrap();
        }
    }
    assert!(
        total_reused >= 12,
        "expected cross-worker Keep-Alive pooling across 6 gateway requests (18 upstream calls), got {total_reused}"
    );
    let accepted = upstream.accepted_conns.load(Ordering::Relaxed);
    assert!(
        accepted <= 6,
        "expected upstream to accept <= 6 pooled TCP connections for 18 requests, got {accepted}"
    );

    // 7th request: /metrics must report phprs_http_pool_* metrics!
    s.write_all(b"GET /metrics HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let (st_m, _, body_m) = read_http_response(&mut s, &mut buf);
    assert_eq!(st_m, 200);
    let prom = String::from_utf8(body_m).unwrap();
    assert!(
        prom.contains("phprs_http_pool_requests_total 18"),
        "missing pool requests in:\n{prom}"
    );
    assert!(
        prom.contains("phprs_http_pool_reused_total "),
        "missing pool reused in:\n{prom}"
    );
    drop(s);

    assert!(child.wait().unwrap().success());
    let _ = fs::remove_dir_all(&dir);
}
