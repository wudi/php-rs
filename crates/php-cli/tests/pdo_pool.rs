use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn php_rs_bin() -> PathBuf {
    let release = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("target/release/php-rs");
    if release.is_file() {
        return release;
    }
    PathBuf::from(env!("CARGO_BIN_EXE_php-rs"))
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "phprs_pdo_pool_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn write_file(dir: &Path, rel: &str, contents: &str) -> PathBuf {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&p, contents).unwrap();
    p
}

fn spawn_serve(args: &[&str]) -> (Child, String) {
    let mut cmd = Command::new(php_rs_bin());
    cmd.arg("serve")
        .args(args)
        .arg("--quiet")
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn php-rs serve");
    let stderr = child.stderr.take().expect("stderr pipe");
    let mut reader = BufReader::new(stderr);
    let mut line = String::new();
    let mut addr = String::new();
    while reader.read_line(&mut line).unwrap_or(0) > 0 {
        if let Some(pos) = line.find("http://") {
            let rest = &line[pos + 7..];
            if let Some(end) = rest.find(|c: char| c.is_whitespace() || c == ')') {
                addr = rest[..end].to_string();
                break;
            }
        }
        line.clear();
    }
    assert!(!addr.is_empty(), "failed to parse serve addr from: {line}");
    std::thread::spawn(move || {
        let mut sink = String::new();
        let _ = reader.read_to_string(&mut sink);
    });
    (child, addr)
}

fn http_get(addr: &str, path: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).expect("connect serve");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text
        .split_once("\r\n\r\n")
        .expect("HTTP response header/body separator");
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, body.to_string())
}

fn parse_metric(metrics: &str, name: &str) -> u64 {
    for line in metrics.lines() {
        if let Some(rest) = line.strip_prefix(name)
            && let Some(val) = rest.strip_prefix(' ')
        {
            return val.trim().parse::<u64>().unwrap_or(0);
        }
    }
    panic!("metric '{name}' not found in:\n{metrics}");
}

#[test]
fn cli_parity_and_pdo_pool_lru_idle_eviction_and_password_redaction() {
    let dir = temp_dir("cli_evict");
    let db1 = dir.join("a.sqlite");
    let db2 = dir.join("b.sqlite");
    let db3 = dir.join("c.sqlite");

    // 1. Default CLI (no --pdo-pool) MUST NOT expose phprs_pdo_pool_* (100% php -n parity).
    let parity_out = Command::new(php_rs_bin())
        .args(["-r", "var_dump(function_exists('phprs_pdo_pool_stats'));"])
        .output()
        .expect("run default cli");
    assert!(parity_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&parity_out.stdout).trim(),
        "bool(false)"
    );

    // 2. With --pdo-pool, test reuse, temp-table persistence, password redaction, LRU, idle eviction, and clear.
    let script = write_file(
        &dir,
        "test_pool.php",
        &format!(
            r#"<?php
$db1 = 'sqlite:{}';
$db2 = 'sqlite:{}';
$db3 = 'sqlite:{}';

$cfg = phprs_pdo_pool_configure(['max_per_worker' => 2, 'idle_timeout_ms' => 60]);
if ($cfg['max_per_worker'] !== 2 || $cfg['idle_timeout_ms'] !== 60) {{
    fwrite(STDERR, "bad cfg\n"); exit(1);
}}

// Open db1 persistently with a secret password; verify temp table survives re-open & password never leaks!
$p1 = new PDO($db1, 'admin', 'SUPER_SECRET_PW_999', [PDO::ATTR_PERSISTENT => true]);
$p1->exec('CREATE TEMP TABLE session_marker (v INT)');
$p1->exec('INSERT INTO session_marker VALUES (777)');
$p1 = null;

$p1b = new PDO($db1, 'admin', 'SUPER_SECRET_PW_999', [PDO::ATTR_PERSISTENT => true]);
$val = (int)$p1b->query('SELECT v FROM session_marker')->fetchColumn();
if ($val !== 777) {{ fwrite(STDERR, "expected persistent temp table hit, got $val\n"); exit(2); }}

$list = phprs_pdo_pool_list();
$list_json = json_encode($list);
if (str_contains($list_json, 'SUPER_SECRET_PW_999')) {{
    fwrite(STDERR, "password leaked in phprs_pdo_pool_list!\n"); exit(3);
}}
if (count($list) !== 1 || $list[0]['driver'] !== 'sqlite' || $list[0]['uses'] !== 2 || $list[0]['in_use'] !== true) {{
    fwrite(STDERR, "unexpected list: $list_json\n"); exit(4);
}}
$p1b = null;

// Open db2 and db3 with max_per_worker=2 -> LRU must evict db1!
$p2 = new PDO($db2, null, null, [PDO::ATTR_PERSISTENT => true]);
$p2 = null;
$p3 = new PDO($db3, null, null, [PDO::ATTR_PERSISTENT => true]);
$p3 = null;

$st1 = phprs_pdo_pool_stats();
if ($st1['worker_connections'] !== 2 || $st1['lru_evictions'] < 1 || $st1['hits'] !== 1 || $st1['misses'] !== 3) {{
    fwrite(STDERR, "unexpected lru stats: " . json_encode($st1) . "\n"); exit(5);
}}

// Sleep past idle_timeout_ms=60 and evict idle handles
usleep(85000);
$evicted = phprs_pdo_pool_evict_idle();
$st2 = phprs_pdo_pool_stats();
if ($evicted !== 2 || $st2['worker_connections'] !== 0 || $st2['idle_evictions'] < 2) {{
    fwrite(STDERR, "unexpected idle evict=$evicted stats=" . json_encode($st2) . "\n"); exit(6);
}}

// Verify clear while a handle is in scope keeps that handle usable without crashing
$live = new PDO($db1, null, null, [PDO::ATTR_PERSISTENT => true]);
$cleared = phprs_pdo_pool_clear(false);
$chk = (int)$live->query('SELECT 42')->fetchColumn();
$st3 = phprs_pdo_pool_stats();
if ($cleared !== 1 || $chk !== 42 || $st3['worker_connections'] !== 0 || $st3['clears'] < 1) {{
    fwrite(STDERR, "unexpected clear=$cleared chk=$chk stats=" . json_encode($st3) . "\n"); exit(7);
}}
echo "OK\n";
"#,
            db1.display(),
            db2.display(),
            db3.display()
        ),
    );

    let out = Command::new(php_rs_bin())
        .arg("--pdo-pool")
        .arg(&script)
        .output()
        .expect("run --pdo-pool script");
    assert!(
        out.status.success(),
        "script failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "OK");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn serve_multi_worker_pdo_pool_reuse_rollback_clear_health_and_metrics() {
    let dir = temp_dir("serve_pool");
    let db_path = dir.join("app.sqlite");

    // Pre-initialize schema via CLI once.
    let init = Command::new(php_rs_bin())
        .args([
            "-r",
            &format!(
                "$p = new PDO('sqlite:{}'); $p->exec('PRAGMA journal_mode=WAL; CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT); INSERT INTO items (name) VALUES (\"seed\");');",
                db_path.display()
            ),
        ])
        .output()
        .expect("init sqlite db");
    assert!(
        init.status.success(),
        "init db failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );

    write_file(
        &dir,
        "read.php",
        &format!(
            r#"<?php
$pdo = new PDO('sqlite:{}', null, null, [PDO::ATTR_PERSISTENT => true]);
$cnt = (int)$pdo->query('SELECT COUNT(*) FROM items')->fetchColumn();
echo "count=$cnt";
"#,
            db_path.display()
        ),
    );
    write_file(
        &dir,
        "leak_txn.php",
        &format!(
            r#"<?php
$pdo = new PDO('sqlite:{}', null, null, [PDO::ATTR_PERSISTENT => true]);
$pdo->beginTransaction();
$pdo->exec("INSERT INTO items (name) VALUES ('uncommitted_should_rollback')");
echo "started_txn";
"#,
            db_path.display()
        ),
    );
    write_file(
        &dir,
        "clear.php",
        r#"<?php
$n = phprs_pdo_pool_clear(true);
$st = phprs_pdo_pool_stats();
echo "cleared=$n;gen=" . $st['clear_generation'];
"#,
    );

    let (mut child, addr) = spawn_serve(&[
        "--listen",
        "127.0.0.1:0",
        "--docroot",
        dir.to_str().unwrap(),
        "--workers",
        "2",
        "--no-tasks",
        "--pdo-pool-max-per-worker",
        "4",
        "--pdo-pool-idle-secs",
        "60",
        "--health",
        "/__health",
        "--metrics",
        "/metrics",
    ]);

    // 1. Send 20 requests across 2 worker threads -> at most 2 open persistent connections, >= 18 hits!
    let mut handles = Vec::new();
    for _ in 0..2 {
        let a = addr.clone();
        handles.push(std::thread::spawn(move || {
            for _ in 0..10 {
                let (st, body) = http_get(&a, "/read.php");
                assert_eq!(st, 200);
                assert_eq!(body, "count=1");
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    // 2. Trigger an uncommitted transaction on a persistent connection -> must auto-rollback on teardown!
    let (st_txn, body_txn) = http_get(&addr, "/leak_txn.php");
    assert_eq!(st_txn, 200);
    assert_eq!(body_txn, "started_txn");

    // Verify uncommitted row was rolled back (count is still 1 across follow-up reads).
    for _ in 0..4 {
        let (st, body) = http_get(&addr, "/read.php");
        assert_eq!(st, 200);
        assert_eq!(
            body, "count=1",
            "uncommitted transaction must have rolled back"
        );
    }

    // 3. Verify /__health JSON and /metrics Prometheus telemetry.
    let (hst, health) = http_get(&addr, "/__health");
    assert_eq!(hst, 200);
    assert!(
        health.contains("\"pdo_pool\":{"),
        "missing pdo_pool in /__health: {health}"
    );

    let (mst, metrics) = http_get(&addr, "/metrics");
    assert_eq!(mst, 200);
    let open_conns = parse_metric(&metrics, "phprs_pdo_pool_open_connections");
    let hits = parse_metric(&metrics, "phprs_pdo_pool_hits_total");
    let misses = parse_metric(&metrics, "phprs_pdo_pool_misses_total");
    let rollbacks = parse_metric(&metrics, "phprs_pdo_pool_txn_rollbacks_total");
    assert!(
        (1..=2).contains(&open_conns),
        "expected 1..=2 open persistent connections across 2 workers, got {open_conns}\n{metrics}"
    );
    assert!(
        hits >= 22 && misses <= 2,
        "expected high persistent pool reuse (hits={hits}, misses={misses})\n{metrics}"
    );
    assert_eq!(
        rollbacks, 1,
        "expected exactly 1 auto-rolled-back transaction\n{metrics}"
    );

    // 4. Clear pool across all workers via phprs_pdo_pool_clear(true), then verify fresh re-open works.
    let (cst, cbody) = http_get(&addr, "/clear.php");
    assert_eq!(cst, 200);
    assert!(cbody.contains("gen=1"), "unexpected clear body: {cbody}");

    for _ in 0..4 {
        let (st, body) = http_get(&addr, "/read.php");
        assert_eq!(st, 200);
        assert_eq!(body, "count=1");
    }
    let (_, metrics_after) = http_get(&addr, "/metrics");
    let clears = parse_metric(&metrics_after, "phprs_pdo_pool_clears_total");
    let misses_after = parse_metric(&metrics_after, "phprs_pdo_pool_misses_total");
    assert!(
        clears >= 1 && misses_after > misses,
        "expected pool clear & fresh re-open (clears={clears}, misses {misses}->{misses_after})\n{metrics_after}"
    );

    let _ = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    let status = child.wait().expect("wait serve");
    assert!(status.success(), "serve exited with {status}");
    let _ = fs::remove_dir_all(&dir);
}
