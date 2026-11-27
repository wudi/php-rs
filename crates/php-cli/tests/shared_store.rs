//! Integration & concurrency tests for Phase 12: Cross-Worker Native Shared
//! Memory Store (`phprs_shared_*`).
//!
//! Verifies:
//! 1. Default CLI (`php -n` parity): `phprs_shared_*` functions do NOT exist
//!    unless `--shared-store` / `PHPRS_SHARED_STORE=1` or `php-rs serve` is used.
//! 2. Full PHP API semantics: `set`, `get` (with default), `has`, `delete`,
//!    `add` (insert-if-absent), `inc` (atomic +/-), `cas` (optimistic CAS),
//!    `keys` (prefix filter), `clear`, `stats`, TTL expiry, named arguments,
//!    deep nested arrays (copy-isolated per request), and `ValueError` on
//!    objects / cyclic arrays / negative TTL.
//! 3. Multi-worker `--workers 4 --shared-store` contention:
//!    - 40 requests × 100 `phprs_shared_inc('hits', 1)` = exact `4000` (zero lost updates).
//!    - 40 concurrent `phprs_shared_add('once', ...)` = exact `1` winner.
//!    - Concurrent CAS counter increment loop = exact sum with zero lost updates.
//! 4. End-to-end `php-rs serve` HTTP/1.1 multi-worker test:
//!    - Super Preload seeds shared config via `phprs_shared_add`.
//!    - Requests across multiple workers read the shared config, increment a
//!      cross-worker counter, and `--health` exposes live `shared_store` metrics.
//!    - `--no-shared-store` cleanly disables the API.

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
        "phprs_shared_test_{label}_{}_{}",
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

#[test]
fn cli_default_preserves_php_parity_and_flag_enables_api() {
    // Without --shared-store, phprs_shared_* must not exist at all.
    let out_off = Command::new(php_rs_bin())
        .args([
            "-n",
            "-r",
            "echo function_exists('phprs_shared_get') ? 'yes' : 'no';",
        ])
        .output()
        .expect("run php-rs default");
    assert!(out_off.status.success());
    assert_eq!(String::from_utf8_lossy(&out_off.stdout), "no");

    // With --shared-store, the entire API works including types, TTL, CAS,
    // nested array isolation, named arguments, and ValueError rejections.
    let dir = temp_dir("api");
    let script = write_file(
        &dir,
        "api.php",
        r#"<?php
assert(function_exists('phprs_shared_get'));
assert(function_exists('phprs_shared_set'));
assert(function_exists('phprs_shared_add'));
assert(function_exists('phprs_shared_inc'));
assert(function_exists('phprs_shared_cas'));
assert(function_exists('phprs_shared_keys'));
assert(function_exists('phprs_shared_clear'));
assert(function_exists('phprs_shared_stats'));

// Default fallback on miss
assert(phprs_shared_get('missing', 'fallback') === 'fallback');
assert(phprs_shared_has('missing') === false);

// Deep nested list + associative map roundtrip + mutation isolation
$cfg = [
    'app' => 'php-rs',
    'version' => 12,
    'ratio' => 3.14,
    'debug' => false,
    'empty' => null,
    'routes' => ['/health', '/api/v1/users', '/api/v1/orders'],
    'limits' => ['rps' => 10000, 'burst' => 256],
];
assert(phprs_shared_set(key: 'app:cfg', value: $cfg) === true);
$got = phprs_shared_get('app:cfg');
assert($got === $cfg);

// Mutating returned copy must NOT mutate the shared store entry
$got['limits']['rps'] = 1;
$got['routes'][] = '/evil';
$got2 = phprs_shared_get('app:cfg');
assert($got2['limits']['rps'] === 10000);
assert(count($got2['routes']) === 3);

// add() only inserts when absent
assert(phprs_shared_add('app:cfg', 'overwrite') === false);
assert(phprs_shared_add('app:lock', 'worker-1') === true);
assert(phprs_shared_add('app:lock', 'worker-2') === false);

// inc() atomic counter & non-int rejection
assert(phprs_shared_inc('cnt:req') === 1);
assert(phprs_shared_inc('cnt:req', 9) === 10);
assert(phprs_shared_inc('cnt:req', -4) === 6);
assert(phprs_shared_inc('app:lock', 1) === false);

// cas() strict equality
assert(phprs_shared_cas('cnt:req', '6', 99) === false); // string !== int
assert(phprs_shared_cas('cnt:req', 6, 42) === true);
assert(phprs_shared_get('cnt:req') === 42);

// keys() prefix filter
$app_keys = phprs_shared_keys('app:');
sort($app_keys);
assert($app_keys === ['app:cfg', 'app:lock']);

// TTL expiry
assert(phprs_shared_set('ttl:short', 'ephemeral', 40) === true);
assert(phprs_shared_get('ttl:short') === 'ephemeral');
usleep(60_000);
assert(phprs_shared_has('ttl:short') === false);
assert(phprs_shared_get('ttl:short', 'gone') === 'gone');
assert(phprs_shared_add('ttl:short', 'reborn') === true);

// Non-shareable types throw ValueError
$caught_obj = false;
try {
    phprs_shared_set('bad:obj', new stdClass());
} catch (ValueError $e) {
    $caught_obj = str_contains($e->getMessage(), 'objects cannot be stored');
}
assert($caught_obj);

$caught_cycle = false;
try {
    $cyc = [];
    $cyc['self'] = &$cyc;
    phprs_shared_set('bad:cyc', $cyc);
} catch (ValueError $e) {
    $caught_cycle = str_contains($e->getMessage(), 'circular array');
}
assert($caught_cycle);

$caught_ttl = false;
try {
    phprs_shared_set('bad:ttl', 1, -5);
} catch (ValueError $e) {
    $caught_ttl = str_contains($e->getMessage(), 'greater than or equal to 0');
}
assert($caught_ttl);

$st = phprs_shared_stats();
assert($st['shards'] === 16);
assert($st['entries'] === 4);
assert($st['hits'] === 4);
assert($st['misses'] === 2);
assert($st['evictions'] >= 1);

$cleared = phprs_shared_clear();
assert($cleared === 4);
assert(phprs_shared_stats()['entries'] === 0);
assert(phprs_shared_stats()['bytes'] === 0);
echo "ALL_API_OK\n";
"#,
    );

    let out = Command::new(php_rs_bin())
        .args(["-n", "--shared-store", script.to_str().unwrap()])
        .output()
        .expect("run php-rs --shared-store");
    assert!(
        out.status.success(),
        "failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ALL_API_OK\n");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn multi_worker_pool_atomic_contention_zero_lost_updates() {
    let dir = temp_dir("workers");
    let worker_job = write_file(
        &dir,
        "job.php",
        r#"<?php
// 1. Atomic inc contention: 100 increments per request across 40 requests = 4000 exact!
for ($i = 0; $i < 100; $i++) {
    phprs_shared_inc('hits', 1);
}
// 2. Stampede lock race: exact 1 of 40 requests wins add().
$won = phprs_shared_add('leader', 'winner') ? 1 : 0;
// 3. Optimistic CAS contention loop: +10 per request = 400 exact!
for ($i = 0; $i < 10; $i++) {
    while (true) {
        if (phprs_shared_add('cas_cnt', 1)) {
            break;
        }
        $cur = phprs_shared_get('cas_cnt', 0);
        if (phprs_shared_cas('cas_cnt', $cur, $cur + 1)) {
            break;
        }
    }
}
echo "won=$won\n";
"#,
    );
    let summary_job = write_file(
        &dir,
        "summary.php",
        r#"<?php
echo json_encode([
    'hits' => phprs_shared_get('hits'),
    'cas_cnt' => phprs_shared_get('cas_cnt'),
    'leader' => phprs_shared_get('leader'),
    'entries' => phprs_shared_stats()['entries'],
]) . "\n";
"#,
    );

    // Run 40 concurrent jobs across 4 OS worker threads, then read summary in a
    // single final job on the pool? Note: `--workers 4` runs jobs concurrently,
    // so we run 40 `job.php` invocations and verify exact total winners = 1, and
    // run summary inside `job.php`? Wait: `--workers 4` executes files in parallel
    // up to 4 in flight, so the 41st file might overlap with #38-40. Instead, we
    // verify `hits` hits 4000 via the max returned value across all 40 jobs!
    let verify_job = write_file(
        &dir,
        "verify_job.php",
        r#"<?php
$last = 0;
for ($i = 0; $i < 100; $i++) {
    $last = phprs_shared_inc('hits', 1);
}
$won = phprs_shared_add('leader', 'winner') ? 1 : 0;
$last_cas = 0;
for ($i = 0; $i < 10; $i++) {
    while (true) {
        if (phprs_shared_add('cas_cnt', 1)) {
            $last_cas = 1;
            break;
        }
        $cur = phprs_shared_get('cas_cnt', 0);
        if (phprs_shared_cas('cas_cnt', $cur, $cur + 1)) {
            $last_cas = $cur + 1;
            break;
        }
    }
}
echo "$won $last $last_cas\n";
"#,
    );
    let _ = (worker_job, summary_job);

    let mut cmd = Command::new(php_rs_bin());
    cmd.args(["-n", "--shared-store", "--workers", "4", "--run"]);
    let job_path = verify_job.to_str().unwrap();
    for _ in 0..40 {
        cmd.arg(job_path);
    }
    let out = cmd.output().expect("run --workers 4 --shared-store");
    assert!(
        out.status.success(),
        "pool failed:\nstderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut wins = 0usize;
    let mut max_hits = 0i64;
    let mut max_cas = 0i64;
    let mut lines = 0usize;
    for line in stdout.lines() {
        let parts: Vec<i64> = line
            .split_whitespace()
            .map(|s| s.parse().expect("parse int"))
            .collect();
        assert_eq!(parts.len(), 3, "bad line: {line}");
        wins += parts[0] as usize;
        max_hits = max_hits.max(parts[1]);
        max_cas = max_cas.max(parts[2]);
        lines += 1;
    }
    assert_eq!(lines, 40);
    assert_eq!(wins, 1, "expected exactly 1 stampede lock winner");
    assert_eq!(
        max_hits, 4000,
        "expected exact 4000 atomic inc updates with zero lost updates"
    );
    assert_eq!(
        max_cas, 400,
        "expected exact 400 optimistic CAS updates with zero lost updates"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn serve_shared_store_across_workers_preload_and_health() {
    let dir = temp_dir("serve");
    let preload = write_file(
        &dir,
        "preload.php",
        r#"<?php
phprs_shared_add('routes', [
    '/ping' => 'PingController',
    '/users' => 'UserController',
]);
"#,
    );
    write_file(
        &dir,
        "public/index.php",
        r#"<?php
$routes = phprs_shared_get('routes');
$n = phprs_shared_inc('http_hits', 1);
header('Content-Type: application/json');
echo json_encode([
    'hit' => $n,
    'ping_ctrl' => $routes['/ping'] ?? null,
    'route_count' => count($routes),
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
        "21",
    ]);

    // 4 concurrent HTTP clients × 5 requests = 20 PHP hits
    let mut handles = Vec::new();
    for _ in 0..4 {
        let addr = addr.clone();
        handles.push(std::thread::spawn(move || {
            let mut s = TcpStream::connect(&addr).expect("connect");
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut b = Vec::new();
            let mut max_hit = 0i64;
            for j in 0..5 {
                let req = format!(
                    "GET /index.php HTTP/1.1\r\nHost: localhost\r\n{}\r\n",
                    if j == 4 { "Connection: close\r\n" } else { "" }
                );
                s.write_all(req.as_bytes()).unwrap();
                let (st, _, body) = read_http_response(&mut s, &mut b);
                assert_eq!(st, 200);
                let text = String::from_utf8(body).unwrap();
                assert!(
                    text.contains("\"ping_ctrl\":\"PingController\""),
                    "missing preloaded shared route: {text}"
                );
                assert!(text.contains("\"route_count\":2"));
                // Parse hit number
                if let Some(pos) = text.find("\"hit\":") {
                    let rest = &text[pos + 6..];
                    let end = rest
                        .find(|c: char| !c.is_ascii_digit())
                        .unwrap_or(rest.len());
                    let h: i64 = rest[..end].parse().unwrap();
                    max_hit = max_hit.max(h);
                }
            }
            max_hit
        }));
    }
    let mut global_max = 0;
    for h in handles {
        global_max = global_max.max(h.join().expect("client"));
    }
    assert_eq!(
        global_max, 20,
        "expected exact 20 HTTP hits across 4 workers"
    );

    // 21st request: /__health must report live shared_store metrics!
    let mut s = TcpStream::connect(&addr).expect("connect health");
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut b = Vec::new();
    s.write_all(b"GET /__health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let (st, _, body) = read_http_response(&mut s, &mut b);
    assert_eq!(st, 200);
    let health = String::from_utf8(body).unwrap();
    assert!(
        health.contains("\"shared_store\":{\"entries\":2,"),
        "expected shared_store metrics in health JSON, got: {health}"
    );
    drop(s);

    let status = child.wait().expect("wait serve exit");
    assert!(status.success());

    // Also verify --no-shared-store disables the API cleanly.
    write_file(
        &dir,
        "public/check_off.php",
        "<?php echo function_exists('phprs_shared_get') ? 'on' : 'off';",
    );
    let (mut child2, addr2) = spawn_serve(&[
        "--listen",
        "127.0.0.1:0",
        "--docroot",
        docroot.to_str().unwrap(),
        "--workers",
        "2",
        "--no-shared-store",
        "--quiet",
        "--max-requests",
        "1",
    ]);
    let mut s2 = TcpStream::connect(&addr2).expect("connect off");
    s2.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut b2 = Vec::new();
    s2.write_all(b"GET /check_off.php HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let (st2, _, body2) = read_http_response(&mut s2, &mut b2);
    assert_eq!(st2, 200);
    assert_eq!(body2, b"off");
    drop(s2);
    assert!(child2.wait().unwrap().success());

    let _ = fs::remove_dir_all(&dir);
}
