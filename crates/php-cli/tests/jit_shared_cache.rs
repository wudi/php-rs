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

#[test]
fn oop_methods_and_inlined_loops_compile_once_across_workers_and_preload() {
    let dir = temp_dir("oop_workers4");
    let preload = write_file(
        &dir,
        "preload.php",
        r#"<?php
class Body {
    public float $x;
    public float $y;

    public function __construct(float $x, float $y) {
        $this->x = $x;
        $this->y = $y;
    }

    public function integrate(int $steps, float $dt): float {
        $t = 0.0;
        for ($i = 0; $i < $steps; $i++) {
            $this->x += 1.5 * $dt;
            $this->y -= 0.5 * $dt;
            $t += $this->x;
        }
        return $t;
    }

    public function pairEnergy(self $other): float {
        $dx = $this->x - $other->x;
        $dy = $this->y - $other->y;
        return ($dx * $dx + $dy * $dy) * 0.5;
    }
}

class Counter {
    public int $v = 0;
    public function inc(int $d): void { $this->v += $d; }
    public function get(): int { return $this->v; }
}
"#,
    );
    write_file(
        &dir,
        "index.php",
        r#"<?php
$a = new Body(1.0, 2.0);
$b = new Body(4.0, 6.0);
$sum = $a->integrate(200, 0.01);

// Standalone method with typed `self` param (outer loop intentionally non-JIT)
$energy = 0.0;
$keep = [];
for ($i = 0; $i < 24; $i++) {
    $energy += $a->pairEnergy($b);
    if ($i === 23) { $keep[] = $i; }
}

// Hot OSR loop with inlined Counter::inc / Counter::get
$c = new Counter();
$csum = 0;
for ($i = 0; $i < 200; $i++) {
    $c->inc(2);
    $csum += $c->get();
}

printf("v1:%.3f:%.3f:%d", $sum, $energy, $csum);
"#,
    );

    let (mut child, addr) = spawn_serve(&[
        "--listen",
        "127.0.0.1:0",
        "--docroot",
        dir.to_str().unwrap(),
        "--preload",
        preload.to_str().unwrap(),
        "--workers",
        "4",
        "--metrics",
        "/metrics",
    ]);

    // 1. Warm up request #1 so all 3 OOP kernels compile once into PROCESS_JIT.
    let (st0, body0) = http_get(&addr, "/index.php");
    assert_eq!(st0, 200);
    assert!(body0.starts_with("v1:"), "unexpected body: {body0}");

    // 2. Fire 32 concurrent requests across 4 client threads (fresh VM + fresh ClassIds each!).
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
    // 5 OOP kernels in index.php:
    //   1) Body::integrate ($this->prop loop method)
    //   2) Body::pairEnergy (standalone method with typed `self` param)
    //   3) Counter::inc (standalone method before OSR threshold at iter 16)
    //   4) Counter::get (standalone method before OSR threshold at iter 16)
    //   5) Top-level OSR loop inlining Counter::inc + Counter::get (at iter 32)
    // All 5 compile ONCE on request #1 and get 5 * 32 = 160 cache hits across 4 workers!
    assert_eq!(
        compilations, 5,
        "expected exactly 5 OOP compilations across 4 workers and 33 requests, got {compilations}\n{metrics}"
    );
    assert_eq!(
        cache_hits, 160,
        "expected exact 160 (5 * 32) cross-worker OOP PROCESS_JIT cache hits, got {cache_hits}\n{metrics}"
    );
    assert_eq!(
        shared_entries, 5,
        "expected 5 OOP entries in PROCESS_JIT shared cache, got {shared_entries}\n{metrics}"
    );

    // 3. Change class property layout (prepend extra field so slot offsets shift!) and SIGHUP.
    write_file(
        &dir,
        "preload.php",
        r#"<?php
class Body {
    public string $label = "shifted";
    public float $y;
    public float $x;

    public function __construct(float $x, float $y) {
        $this->x = $x;
        $this->y = $y;
    }

    public function integrate(int $steps, float $dt): float {
        $t = 0.0;
        for ($i = 0; $i < $steps; $i++) {
            $this->x += 2.5 * $dt;
            $this->y -= 0.5 * $dt;
            $t += $this->x;
        }
        return $t;
    }

    public function pairEnergy(self $other): float {
        $dx = $this->x - $other->x;
        $dy = $this->y - $other->y;
        return ($dx * $dx + $dy * $dy) * 0.5;
    }
}

class Counter {
    public string $pad = "pad";
    public int $v = 0;
    public function inc(int $d): void { $this->v += $d + 1; }
    public function get(): int { return $this->v; }
}
"#,
    );
    let gen_before = parse_metric(&metrics, "phprs_reload_generation");
    let rc = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGHUP) };
    assert_eq!(rc, 0, "SIGHUP failed");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (_, m) = http_get(&addr, "/metrics");
        if parse_metric(&m, "phprs_reload_generation") > gen_before {
            assert_eq!(parse_metric(&m, "phprs_jit_shared_cache_entries"), 0);
            break;
        }
        assert!(Instant::now() < deadline, "SIGHUP reload timed out");
        std::thread::sleep(Duration::from_millis(20));
    }

    let (st1, body1) = http_get(&addr, "/index.php");
    assert_eq!(st1, 200);
    assert_ne!(
        body1, body0,
        "shifted class layout + updated logic should change output"
    );
    let (st2, body2) = http_get(&addr, "/index.php");
    assert_eq!(st2, 200);
    assert_eq!(body2, body1);

    let (_, metrics_after) = http_get(&addr, "/metrics");
    assert_eq!(
        parse_metric(&metrics_after, "phprs_jit_shared_cache_entries"),
        5
    );

    let _ = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    let status = child.wait().expect("wait serve");
    assert!(status.success(), "serve exited with {status}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn inlined_string_and_assoc_helpers_share_process_jit_across_workers() {
    let dir = temp_dir("tier8_inlined_workers4");
    let preload = write_file(
        &dir,
        "preload.php",
        r#"<?php
function make_key(string $ns, int $id, bool $flag): string {
    $tag = $flag ? 'even' : 'odd';
    return "{$ns}:{$id}:{$tag}";
}

function classify_route(array $req): int {
    $m = $req['method'];
    $p = $req['path'];
    if ($m === 'GET' && str_starts_with($p, '/api/')) {
        return str_contains($p, 'admin') ? 403 : (200 + strlen($p));
    }
    return 404;
}
"#,
    );
    write_file(
        &dir,
        "index.php",
        r#"<?php
$req = ['method' => 'GET', 'path' => '/api/v1/orders'];
$len = 0;
$score = 0;
for ($i = 0; $i < 200; $i++) {
    $k = make_key('svc', $i, ($i & 1) === 0);
    $len += strlen($k);
    $score += classify_route($req);
}
echo "tier8:{$len}:{$score}";
"#,
    );

    let (mut child, addr) = spawn_serve(&[
        "--listen",
        "127.0.0.1:0",
        "--docroot",
        dir.to_str().unwrap(),
        "--preload",
        preload.to_str().unwrap(),
        "--workers",
        "4",
        "--metrics",
        "/metrics",
    ]);

    let (st0, body0) = http_get(&addr, "/index.php");
    assert_eq!(st0, 200);
    assert!(body0.starts_with("tier8:"), "unexpected body: {body0}");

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
    let deopts = parse_metric(&metrics, "phprs_jit_deopts_total");
    // 3 compiled units on req #1: make_key (iter 16), classify_route (iter 16),
    // and the OSR loop inlining both helpers (iter 32). All 3 share across all 4 workers!
    assert_eq!(
        compilations, 3,
        "expected exactly 3 Tier-8 compilations across 4 workers and 33 requests, got {compilations}\n{metrics}"
    );
    assert_eq!(
        cache_hits, 96,
        "expected exact 96 (3 * 32) cross-worker Tier-8 PROCESS_JIT cache hits, got {cache_hits}\n{metrics}"
    );
    assert_eq!(deopts, 0, "expected 0 deopts\n{metrics}");

    let _ = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    let status = child.wait().expect("wait serve");
    assert!(status.success(), "serve exited with {status}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn depth2_nested_inlined_helpers_share_process_jit_across_workers() {
    let dir = temp_dir("tier9_depth2_workers4");
    let preload = write_file(
        &dir,
        "preload.php",
        r#"<?php
function make_key(string $ns, int $id, bool $flag): string {
    $tag = $flag ? 'even' : 'odd';
    return "{$ns}:{$id}:{$tag}";
}

function pick_label(int $x): string {
    if ($x === 0) return "zero";
    if ($x > 0) return "pos";
    return "neg";
}

function build_entry(string $ns, int $id): string {
    $k = make_key($ns, $id, ($id & 1) === 0);
    $l = pick_label(($id % 3) - 1);
    return "[{$k}=>{$l}]";
}
"#,
    );
    write_file(
        &dir,
        "index.php",
        r#"<?php
$total = 0;
$vals = [];
for ($i = 0; $i < 200; $i++) {
    $e = build_entry('svc', $i);
    $n = strlen($e);
    $vals[] = $n;
    $total += $n;
}
$sum = array_sum($vals);
echo "tier9:{$total}:{$sum}";
"#,
    );

    let (mut child, addr) = spawn_serve(&[
        "--listen",
        "127.0.0.1:0",
        "--docroot",
        dir.to_str().unwrap(),
        "--preload",
        preload.to_str().unwrap(),
        "--workers",
        "4",
        "--no-tasks",
        "--metrics",
        "/metrics",
    ]);

    let (st0, body0) = http_get(&addr, "/index.php");
    assert_eq!(st0, 200);
    assert!(body0.starts_with("tier9:"), "unexpected body: {body0}");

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
    let deopts = parse_metric(&metrics, "phprs_jit_deopts_total");
    // 2 compiled units on req #1: build_entry (iter 16, inlining make_key + pick_label)
    // and the OSR loop (iter 32, depth-2 inlining build_entry -> make_key + pick_label + push).
    assert_eq!(
        compilations, 2,
        "expected exactly 2 Tier-9 compilations across 4 workers and 33 requests, got {compilations}\n{metrics}"
    );
    assert_eq!(
        cache_hits, 64,
        "expected exact 64 (2 * 32) cross-worker Tier-9 PROCESS_JIT cache hits, got {cache_hits}\n{metrics}"
    );
    assert_eq!(deopts, 0, "expected 0 deopts\n{metrics}");

    let _ = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    let status = child.wait().expect("wait serve");
    assert!(status.success(), "serve exited with {status}");
    let _ = fs::remove_dir_all(&dir);
}
