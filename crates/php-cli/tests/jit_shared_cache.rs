//! Integration tests for Phase 16: Process-wide shared Cranelift JIT code cache
//! (`PROCESS_JIT`) across multiple worker threads in `php-rs serve`.
//!
//! Verifies:
//! 1. Across a 4-worker `php-rs serve` instance handling 32 concurrent requests,
//!    pure scalar/array hot functions and OSR loops compile ONCE process-wide
//!    (not 4× per worker thread) and all other workers get instant `cache_hits`!
//! 2. Prometheus `/metrics` reports `phprs_jit_shared_cache_entries >= 1`.
//! 3. `SIGHUP` hot reload cleanly invalidates `PROCESS_JIT`, resetting
//!    `phprs_jit_shared_cache_entries` to 0 and recompiling safely on new traffic
//!    without dropping any requests.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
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
        "phprs_jit_shared_{label}_{}_{}",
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

fn http_get(addr: &str, path: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).expect("connect to serve");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let head_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("http headers");
    let header_text = String::from_utf8_lossy(&raw[..head_end]);
    let status: u16 = header_text
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let body = String::from_utf8_lossy(&raw[head_end + 4..]).into_owned();
    (status, body)
}

fn parse_metric(metrics: &str, name: &str) -> u64 {
    metrics
        .lines()
        .find_map(|l| {
            let rest = l.strip_prefix(name)?;
            let val = rest.strip_prefix(' ')?;
            val.trim().parse::<u64>().ok()
        })
        .unwrap_or_else(|| panic!("metric {name} not found in:\n{metrics}"))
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

#[test]
fn process_jit_compiles_once_across_four_workers_and_resets_on_sighup() {
    let dir = temp_dir("workers4");
    write_file(
        &dir,
        "index.php",
        r#"<?php
function poly_sum(int $n): int {
    $acc = 0;
    for ($i = 1; $i <= $n; $i++) {
        $acc += ($i * 3) ^ ($i >> 1);
    }
    return $acc;
}
echo "v1:", poly_sum(500);
"#,
    );

    let (mut child, addr) = spawn_serve(&[
        "--listen",
        "127.0.0.1:0",
        "--docroot",
        dir.to_str().unwrap(),
        "--workers",
        "4",
        "--metrics",
        "/metrics",
    ]);

    // 1. Warm up with 1 request first so `poly_sum` enters PROCESS_JIT.
    let (st0, body0) = http_get(&addr, "/index.php");
    assert_eq!(st0, 200);
    assert!(body0.starts_with("v1:"), "unexpected body: {body0}");

    // 2. Fire 32 concurrent requests across 4 client threads hitting all 4 workers.
    let mut handles = Vec::new();
    for _ in 0..4 {
        let a = addr.clone();
        let expected = body0.clone();
        handles.push(std::thread::spawn(move || {
            for _ in 0..8 {
                let (st, b) = http_get(&a, "/index.php");
                assert_eq!(st, 200);
                assert_eq!(b, expected);
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let (mst, metrics) = http_get(&addr, "/metrics");
    assert_eq!(mst, 200);
    let compilations = parse_metric(&metrics, "phprs_jit_compilations_total");
    let cache_hits = parse_metric(&metrics, "phprs_jit_cache_hits_total");
    let shared_entries = parse_metric(&metrics, "phprs_jit_shared_cache_entries");
    assert_eq!(
        compilations, 1,
        "expected exactly 1 process-wide compilation across 4 workers, got {compilations}\n{metrics}"
    );
    assert!(
        cache_hits >= 32,
        "expected >= 32 cross-worker PROCESS_JIT cache hits, got {cache_hits}\n{metrics}"
    );
    assert_eq!(
        shared_entries, 1,
        "expected 1 entry in PROCESS_JIT shared cache, got {shared_entries}\n{metrics}"
    );

    // 3. Update index.php and send SIGHUP: PROCESS_JIT must flush to 0, then recompile cleanly.
    write_file(
        &dir,
        "index.php",
        r#"<?php
function poly_sum(int $n): int {
    $acc = 0;
    for ($i = 1; $i <= $n; $i++) {
        $acc += ($i * 5) ^ ($i >> 1);
    }
    return $acc;
}
echo "v2:", poly_sum(500);
"#,
    );
    let gen_before = parse_metric(&metrics, "phprs_reload_generation");
    let rc = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGHUP) };
    assert_eq!(rc, 0, "SIGHUP failed");

    // Wait for reload generation to increment and shared cache to reset to 0.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (_, m) = http_get(&addr, "/metrics");
        if parse_metric(&m, "phprs_reload_generation") > gen_before {
            assert_eq!(
                parse_metric(&m, "phprs_jit_shared_cache_entries"),
                0,
                "PROCESS_JIT cache should be empty right after SIGHUP\n{m}"
            );
            break;
        }
        assert!(Instant::now() < deadline, "SIGHUP reload timed out");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Subsequent requests use the new v2 code and repopulate PROCESS_JIT with 1 entry.
    let (st1, body1) = http_get(&addr, "/index.php");
    assert_eq!(st1, 200);
    assert!(
        body1.starts_with("v2:"),
        "expected v2 after SIGHUP: {body1}"
    );
    assert_ne!(body1, body0);

    let (st2, body2) = http_get(&addr, "/index.php");
    assert_eq!(st2, 200);
    assert_eq!(body2, body1);

    let (_, metrics_after) = http_get(&addr, "/metrics");
    assert_eq!(
        parse_metric(&metrics_after, "phprs_jit_shared_cache_entries"),
        1
    );
    assert_eq!(
        parse_metric(&metrics_after, "phprs_jit_compilations_total"),
        2
    );

    let _ = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    let status = child.wait().expect("wait serve");
    assert!(status.success(), "serve exited with {status}");
    let _ = fs::remove_dir_all(&dir);
}
