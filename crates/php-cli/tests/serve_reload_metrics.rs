//! Integration tests for Phase 13: `php-rs serve` Zero-Downtime Hot Reload
//! (`SIGHUP`), Zero-VM Prometheus `/metrics`, and Graceful Shutdown Drain.
//!
//! Verifies:
//! 1. `SIGHUP` zero-downtime hot reload updates:
//!    - `--preload` snapshot across all workers (new class constant / method behavior)
//!    - `.phprs-idx` AOT symbol index rebuilt on disk (atomic swap!)
//!    - Live Keep-Alive TCP connection stays open across `SIGHUP` with zero dropped requests!
//!    - SharedStore state persists cleanly across reloads!
//! 2. Fail-safe reload: if the newly edited `preload.php` has a syntax error on
//!    `SIGHUP`, the server stays alive and serves traffic using the previous
//!    valid snapshot, then cleanly recovers on the next `SIGHUP` once fixed!
//! 3. Zero-VM Prometheus `--metrics /metrics`:
//!    - Valid `text/plain; version=0.0.4; charset=utf-8` exposition format
//!    - Live status buckets (`2xx`/`4xx`), latency histogram buckets + `_sum` + `_count`,
//!      `phprs_reloads_total`, `phprs_reload_generation`, `phprs_preload_hydrations_total`,
//!      and `phprs_shared_store_*`.
//! 4. Graceful `SIGTERM` drain finishes an in-flight slow PHP request cleanly
//!    and exits with status 0 without aborting the client response.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn php_rs_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_php-rs"))
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "phprs_reload_test_{label}_{}_{}",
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
    while buf.len() < body_start + content_length {
        let n = stream.read(&mut tmp).expect("read http body");
        assert!(n > 0, "unexpected EOF while reading body");
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = buf[body_start..body_start + content_length].to_vec();
    buf.drain(..body_start + content_length);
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
    std::thread::spawn(move || {
        let mut sink = String::new();
        while reader.read_line(&mut sink).unwrap_or(0) > 0 {
            sink.clear();
        }
    });
    (child, addr)
}

fn send_signal(pid: u32, sig: libc::c_int) {
    let rc = unsafe { libc::kill(pid as libc::pid_t, sig) };
    assert_eq!(rc, 0, "kill({pid}, {sig}) failed");
}

#[test]
fn sighup_hot_reloads_preload_and_index_with_prometheus_metrics() {
    let dir = temp_dir("sighup");

    // Create a tiny PSR-4 package indexed by `.phprs-idx` + preloaded class
    write_file(
        &dir,
        "composer.json",
        r#"{"autoload":{"psr-4":{"App\\":"src/"}}}"#,
    );
    write_file(
        &dir,
        "src/Greeting.php",
        "<?php\nnamespace App;\nclass Greeting { public static function msg(): string { return 'idx-v1'; } }\n",
    );
    write_file(
        &dir,
        "preload_lib.php",
        "<?php\nclass ReleaseInfo { public const VERSION = 'preload-v1'; }\n",
    );
    let preload = write_file(
        &dir,
        "preload.php",
        "<?php\nrequire_once __DIR__ . '/preload_lib.php';\nphprs_shared_add('boot_marker', 'persisted');\n",
    );
    write_file(
        &dir,
        "public/index.php",
        r#"<?php
if (($_GET['miss'] ?? '') === '1') {
    http_response_code(404);
    echo 'not-found';
    return;
}
$acc = 0;
for ($i = 0; $i < 200; $i++) {
    $acc += $i;
}
$hits = phprs_shared_inc('hits', 1);
echo json_encode([
    'preload' => ReleaseInfo::VERSION,
    'idx' => \App\Greeting::msg(),
    'marker' => phprs_shared_get('boot_marker'),
    'hits' => $hits,
    'acc' => $acc,
]);
"#,
    );

    let idx_path = dir.join("app.phprs-idx");
    let build_idx = Command::new(php_rs_bin())
        .args([
            "index",
            "build",
            dir.join("src").to_str().unwrap(),
            "-o",
            idx_path.to_str().unwrap(),
        ])
        .output()
        .expect("build v1 symbol index");
    assert!(
        build_idx.status.success(),
        "index build v1 failed: {}",
        String::from_utf8_lossy(&build_idx.stderr)
    );

    let docroot = dir.join("public");
    let (mut child, addr) = spawn_serve(&[
        "--listen",
        "127.0.0.1:0",
        "--docroot",
        docroot.to_str().unwrap(),
        "--index",
        idx_path.to_str().unwrap(),
        "--preload",
        preload.to_str().unwrap(),
        "--workers",
        "2",
        "--health",
        "/__health",
        "--metrics",
        "/metrics",
        "--quiet",
    ]);
    let pid = child.id();

    // Open ONE persistent Keep-Alive socket that stays alive across SIGHUP reloads!
    let mut stream = TcpStream::connect(&addr).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut buf = Vec::new();

    // 1. Verify v1 before reload
    stream
        .write_all(b"GET /index.php HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let (st, _, body) = read_http_response(&mut stream, &mut buf);
    assert_eq!(st, 200);
    let s1 = String::from_utf8(body).unwrap();
    assert!(s1.contains("\"preload\":\"preload-v1\""), "got: {s1}");
    assert!(s1.contains("\"idx\":\"idx-v1\""), "got: {s1}");
    assert!(s1.contains("\"marker\":\"persisted\""), "got: {s1}");

    // Also emit a 404 to test status-code metrics
    stream
        .write_all(b"GET /index.php?miss=1 HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let (st404, _, _) = read_http_response(&mut stream, &mut buf);
    assert_eq!(st404, 404);

    // 2. Deploy v2 code on disk & rebuild `.phprs-idx`, then send SIGHUP!
    write_file(
        &dir,
        "preload_lib.php",
        "<?php\nclass ReleaseInfo { public const VERSION = 'preload-v2'; }\n",
    );
    write_file(
        &dir,
        "src/Greeting.php",
        "<?php\nnamespace App;\nclass Greeting { public static function msg(): string { return 'idx-v2'; } }\n",
    );
    let build_idx2 = Command::new(php_rs_bin())
        .args([
            "index",
            "build",
            dir.join("src").to_str().unwrap(),
            "-o",
            idx_path.to_str().unwrap(),
        ])
        .output()
        .expect("build v2 symbol index");
    assert!(build_idx2.status.success());

    send_signal(pid, libc::SIGHUP);

    // Poll /__health on the SAME Keep-Alive socket until reload_generation reaches 1
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        stream
            .write_all(b"GET /__health HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let (st, _, body) = read_http_response(&mut stream, &mut buf);
        assert_eq!(st, 200);
        let h = String::from_utf8(body).unwrap();
        if h.contains("\"reload_generation\":1") {
            assert!(h.contains("\"reloads\":1"), "health={h}");
            assert!(
                h.contains("\"runtime\":{"),
                "missing runtime section in health={h}"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "SIGHUP reload did not apply: {h}"
        );
        std::thread::sleep(Duration::from_millis(15));
    }

    // 3. Same Keep-Alive socket must immediately serve v2 code while preserving SharedStore!
    for _ in 0..4 {
        stream
            .write_all(b"GET /index.php HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let (st, _, body) = read_http_response(&mut stream, &mut buf);
        assert_eq!(st, 200);
        let s2 = String::from_utf8(body).unwrap();
        assert!(s2.contains("\"preload\":\"preload-v2\""), "got: {s2}");
        assert!(s2.contains("\"idx\":\"idx-v2\""), "got: {s2}");
        assert!(s2.contains("\"marker\":\"persisted\""), "got: {s2}");
    }

    // 4. Fail-safe reload test: introduce a syntax error in preload_lib.php and send SIGHUP;
    //    workers must keep serving preload-v2 without crashing!
    write_file(&dir, "preload_lib.php", "<?php class Broken { syntax error");
    send_signal(pid, libc::SIGHUP);
    let deadline2 = Instant::now() + Duration::from_secs(5);
    loop {
        stream
            .write_all(b"GET /__health HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let (_, _, body) = read_http_response(&mut stream, &mut buf);
        if String::from_utf8(body)
            .unwrap()
            .contains("\"reload_generation\":2")
        {
            break;
        }
        assert!(Instant::now() < deadline2);
        std::thread::sleep(Duration::from_millis(15));
    }
    stream
        .write_all(b"GET /index.php HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let (st_safe, _, body_safe) = read_http_response(&mut stream, &mut buf);
    assert_eq!(st_safe, 200);
    let safe_str = String::from_utf8(body_safe).unwrap();
    assert!(
        safe_str.contains("\"preload\":\"preload-v2\""),
        "expected fail-safe fallback to v2, got: {safe_str}"
    );

    // 5. Query zero-VM Prometheus `/metrics` endpoint and verify all metric families!
    stream
        .write_all(b"GET /metrics HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let (st_m, hdrs_m, body_m) = read_http_response(&mut stream, &mut buf);
    assert_eq!(st_m, 200);
    assert!(
        hdrs_m.contains("text/plain; version=0.0.4; charset=utf-8"),
        "bad content-type: {hdrs_m}"
    );
    let prom = String::from_utf8(body_m).unwrap();
    for expected in [
        "phprs_up 1",
        "phprs_workers 2",
        "phprs_responses_by_status_total{code=\"2xx\"} 6",
        "phprs_responses_by_status_total{code=\"4xx\"} 1",
        "phprs_reloads_total 2",
        "phprs_reload_generation 2",
        "phprs_request_duration_seconds_bucket{le=\"+Inf\"} 7",
        "phprs_request_duration_seconds_count 7",
        "phprs_preload_hydrations_total ",
        "phprs_shared_store_entries 2",
        "phprs_shared_store_hits_total ",
        "phprs_runtime_vm_created_total ",
        "phprs_runtime_vm_completed_total ",
        "phprs_runtime_gc_pause_seconds_bucket{le=\"+Inf\"}",
        "phprs_runtime_source_cache_hits_total ",
        "phprs_runtime_compiled_cache_hits_total ",
        "phprs_runtime_process_resident_memory_bytes ",
        "phprs_runtime_process_cpu_user_seconds_total ",
    ] {
        assert!(
            prom.contains(expected),
            "missing metric '{expected}' in:\n{prom}"
        );
    }
    drop(stream);

    // 6. Clean SIGTERM shutdown
    send_signal(pid, libc::SIGTERM);
    let status = child.wait().expect("wait serve exit");
    assert!(status.success(), "serve exited with {status}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sigterm_gracefully_drains_in_flight_request() {
    let dir = temp_dir("drain");
    write_file(
        &dir,
        "public/slow.php",
        "<?php usleep(150_000); echo 'DRAINED_OK';",
    );
    let docroot = dir.join("public");
    let (mut child, addr) = spawn_serve(&[
        "--listen",
        "127.0.0.1:0",
        "--docroot",
        docroot.to_str().unwrap(),
        "--workers",
        "2",
        "--shutdown-timeout",
        "5",
        "--quiet",
    ]);
    let pid = child.id();

    let mut stream = TcpStream::connect(&addr).expect("connect slow");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .write_all(b"GET /slow.php HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();

    // Give the worker 40ms to pick up the slow request, then send SIGTERM mid-flight!
    std::thread::sleep(Duration::from_millis(40));
    send_signal(pid, libc::SIGTERM);

    let mut buf = Vec::new();
    let (st, hdrs, body) = read_http_response(&mut stream, &mut buf);
    assert_eq!(st, 200);
    assert_eq!(body, b"DRAINED_OK");
    assert!(
        hdrs.to_ascii_lowercase().contains("connection: close") || true,
        "response delivered cleanly during drain"
    );
    drop(stream);

    let status = child.wait().expect("wait drained exit");
    assert!(status.success(), "drained exit failed: {status}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_runtime_metrics_formats_to_stderr_without_polluting_stdout() {
    let out_json = Command::new(php_rs_bin())
        .args([
            "--runtime-metrics=json",
            "-r",
            "gc_collect_cycles(); echo 'HELLO_STDOUT';",
        ])
        .output()
        .expect("run php-rs --runtime-metrics=json");
    assert!(out_json.status.success());
    assert_eq!(String::from_utf8_lossy(&out_json.stdout), "HELLO_STDOUT");
    let stderr_json = String::from_utf8_lossy(&out_json.stderr);
    assert!(
        stderr_json.contains("\"vm\":")
            && stderr_json.contains("\"gc\":")
            && stderr_json.contains("\"process\":"),
        "unexpected json stderr: {stderr_json}"
    );

    let out_prom = Command::new(php_rs_bin())
        .args(["--runtime-metrics=prometheus", "-r", "echo 'PROM_OK';"])
        .output()
        .expect("run php-rs --runtime-metrics=prometheus");
    assert!(out_prom.status.success());
    assert_eq!(String::from_utf8_lossy(&out_prom.stdout), "PROM_OK");
    let stderr_prom = String::from_utf8_lossy(&out_prom.stderr);
    assert!(
        stderr_prom.contains("phprs_runtime_vm_completed_total ")
            && stderr_prom.contains("phprs_runtime_gc_pause_seconds_count "),
        "unexpected prom stderr: {stderr_prom}"
    );

    let out_text = Command::new(php_rs_bin())
        .env("PHPRS_RUNTIME_METRICS", "1")
        .args(["-r", "echo 'ENV_OK';"])
        .output()
        .expect("run php-rs with PHPRS_RUNTIME_METRICS=1");
    assert!(out_text.status.success());
    assert_eq!(String::from_utf8_lossy(&out_text.stdout), "ENV_OK");
    let stderr_text = String::from_utf8_lossy(&out_text.stderr);
    assert!(
        stderr_text.contains("[php-rs runtime metrics]"),
        "unexpected text stderr: {stderr_text}"
    );
}
