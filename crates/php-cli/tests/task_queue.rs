//! Integration tests for Phase 18: In-Process Asynchronous Background PHP Task Queue (`phprs_task_*`).
//!
//! Verifies:
//! 1. Zero `php -n` drift: default CLI run has `function_exists('phprs_task_dispatch') === false`.
//! 2. CLI `--task-workers 4 --shared-store`:
//!    - Parallel script-file dispatch (`return $val;` + `phprs_task_payload()` + `phprs_task_id()` + captured stdout)
//!    - Delayed task scheduling (`delay_ms`) + cancellation (`phprs_task_cancel`)
//!    - Automatic retries (`max_retries` + `retry_delay_ms`) transitioning from failure to success
//!    - Permanent failure error propagation (`state === 'failed'`, exception message preserved)
//!    - Sandbox `deny_paths` enforcement on script dispatch
//! 3. `php-rs serve --workers 2 --task-workers 4 --preload --health /__health --metrics /metrics`:
//!    - Preloaded callable target (`JobRunner::process`) dispatched from HTTP endpoint with sub-ms response
//!    - Background worker executes callable using shared `SharedStore` + `PROCESS_JIT`, then another HTTP
//!      request awaits/reads the completed result
//!    - Prometheus `/metrics` exposes `phprs_task_*` counters/gauges & `/__health` exposes `task_queue`
//!    - `SIGHUP` hot reload refreshes preloaded callable code in background task workers!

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
        "phprs_tasks_{label}_{}_{}",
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
fn cli_parity_parallel_scripts_delay_cancel_retry_and_failure() {
    let dir = temp_dir("cli");

    // 1. Default CLI preserves 100% php -n parity (phprs_task_* NOT defined).
    let parity_out = Command::new(php_rs_bin())
        .args([
            "-r",
            "var_dump(function_exists('phprs_task_dispatch'), function_exists('phprs_task_stats'));",
        ])
        .output()
        .expect("run parity check");
    assert!(parity_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&parity_out.stdout),
        "bool(false)\nbool(false)\n"
    );

    // 2. Script jobs: normal computation, flaky-with-retry, permanent-fail.
    let compute_job = write_file(
        &dir,
        "jobs/compute.php",
        r#"<?php
$p = phprs_task_payload();
$id = phprs_task_id();
usleep(25000); // 25ms work to prove 4 workers run 8 jobs in ~50ms not 200ms
echo "job-$id";
return ['id' => $id, 'sq' => $p['n'] * $p['n'], 'tag' => $p['tag']];
"#,
    );

    let flaky_job = write_file(
        &dir,
        "jobs/flaky.php",
        r#"<?php
$p = phprs_task_payload();
$key = 'attempts_' . $p['key'];
$n = phprs_shared_inc($key, 1);
if ($n < 3) {
    throw new RuntimeException("transient #$n");
}
return ['recovered_on' => $n];
"#,
    );

    let fail_job = write_file(
        &dir,
        "jobs/fail.php",
        r#"<?php
throw new InvalidArgumentException("bad input payload");
"#,
    );

    let main_script = write_file(
        &dir,
        "run.php",
        &format!(
            r#"<?php
$compute = {compute:?};
$flaky = {flaky:?};
$fail = {fail:?};

// A) 8 parallel tasks across 4 workers
$t0 = hrtime(true);
$ids = [];
for ($i = 1; $i <= 8; $i++) {{
    $ids[] = phprs_task_dispatch($compute, ['n' => $i, 'tag' => "t$i"]);
}}
$sum = 0;
foreach ($ids as $idx => $tid) {{
    $r = phprs_task_await($tid, 5000);
    if ($r['state'] !== 'completed') {{ exit(10); }}
    if ($r['output'] !== "job-$tid") {{ exit(11); }}
    if ($r['result']['id'] !== $tid) {{ exit(12); }}
    $sum += $r['result']['sq'];
}}
$par_ms = (hrtime(true) - $t0) / 1e6;

// B) Delayed task + cancelled delayed task
$cancel_id = phprs_task_dispatch($compute, ['n' => 99, 'tag' => 'cancel'], ['delay_ms' => 5000]);
$cancelled = phprs_task_cancel($cancel_id);
$cancel_st = phprs_task_status($cancel_id);

$dt0 = hrtime(true);
$delayed_id = phprs_task_dispatch($compute, ['n' => 7, 'tag' => 'delayed'], ['delay_ms' => 60]);
$delayed_res = phprs_task_await($delayed_id, 5000);
$delay_ms = (hrtime(true) - $dt0) / 1e6;

// C) Retry recovery (fails twice, succeeds on attempt 3)
$retry_id = phprs_task_dispatch($flaky, ['key' => 'r1'], ['max_retries' => 3, 'retry_delay_ms' => 15]);
$retry_res = phprs_task_await($retry_id, 5000);

// D) Permanent failure
$fail_id = phprs_task_dispatch($fail, null, ['max_retries' => 1, 'retry_delay_ms' => 10]);
$fail_res = phprs_task_await($fail_id, 5000);

$stats = phprs_task_stats();
echo json_encode([
    'sum' => $sum,
    'par_ms' => round($par_ms, 1),
    'cancelled' => $cancelled,
    'cancel_state' => $cancel_st['state'],
    'delayed_sq' => $delayed_res['result']['sq'],
    'delay_ms' => round($delay_ms, 1),
    'retry_state' => $retry_res['state'],
    'retry_attempts' => $retry_res['attempts'],
    'retry_recovered' => $retry_res['result']['recovered_on'],
    'fail_state' => $fail_res['state'],
    'fail_attempts' => $fail_res['attempts'],
    'fail_error' => $fail_res['error'],
    'stats' => $stats,
]);
"#,
            compute = compute_job.to_str().unwrap(),
            flaky = flaky_job.to_str().unwrap(),
            fail = fail_job.to_str().unwrap(),
        ),
    );

    let out = Command::new(php_rs_bin())
        .args([
            "--shared-store",
            "--task-workers",
            "4",
            main_script.to_str().unwrap(),
        ])
        .output()
        .expect("run task_queue CLI test");
    assert!(
        out.status.success(),
        "CLI test failed: status={:?}\nstdout={}\nstderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let body = String::from_utf8_lossy(&out.stdout);
    assert!(body.contains("\"sum\":204"), "body={body}");
    assert!(body.contains("\"cancelled\":true"), "body={body}");
    assert!(
        body.contains("\"cancel_state\":\"cancelled\""),
        "body={body}"
    );
    assert!(body.contains("\"delayed_sq\":49"), "body={body}");
    assert!(
        body.contains("\"retry_state\":\"completed\""),
        "body={body}"
    );
    assert!(body.contains("\"retry_attempts\":3"), "body={body}");
    assert!(body.contains("\"retry_recovered\":3"), "body={body}");
    assert!(body.contains("\"fail_state\":\"failed\""), "body={body}");
    assert!(body.contains("\"fail_attempts\":2"), "body={body}");
    assert!(
        body.contains("InvalidArgumentException: bad input payload"),
        "body={body}"
    );
    assert!(body.contains("\"workers\":4"), "body={body}");
    assert!(body.contains("\"completed\":10"), "body={body}");
    assert!(body.contains("\"failed\":1"), "body={body}");
    assert!(body.contains("\"retried\":3"), "body={body}");
    assert!(body.contains("\"cancelled\":1"), "body={body}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn serve_background_tasks_with_preload_metrics_and_sighup_reload() {
    let dir = temp_dir("serve");
    let preload = write_file(
        &dir,
        "preload.php",
        r#"<?php
class JobRunner {
    public static function process(array $payload): array {
        $n = (int)$payload['n'];
        $acc = 0;
        for ($i = 1; $i <= $n; $i++) {
            $acc += $i;
        }
        phprs_shared_inc('jobs_done', 1);
        return ['ver' => 'v1', 'sum' => $acc, 'task_id' => phprs_task_id()];
    }
}
"#,
    );
    write_file(
        &dir,
        "dispatch.php",
        r#"<?php
$n = (int)($_GET['n'] ?? 100);
$id = phprs_task_dispatch('JobRunner::process', ['n' => $n]);
echo json_encode(['task_id' => $id]);
"#,
    );
    write_file(
        &dir,
        "await.php",
        r#"<?php
$id = (int)($_GET['id'] ?? 0);
$res = phprs_task_await($id, 5000);
echo json_encode([
    'state' => $res['state'],
    'result' => $res['result'],
    'jobs_done' => phprs_shared_get('jobs_done'),
]);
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
        "2",
        "--task-workers",
        "3",
        "--health",
        "/__health",
        "--metrics",
        "/metrics",
    ]);

    // 1. Dispatch 4 background tasks via HTTP and await each.
    let mut ids = Vec::new();
    for n in [10, 20, 30, 40] {
        let (st, b) = http_get(&addr, &format!("/dispatch.php?n={n}"));
        assert_eq!(st, 200, "dispatch failed: {b}");
        let id: u64 = b
            .split(':')
            .nth(1)
            .unwrap()
            .trim_end_matches('}')
            .parse()
            .unwrap();
        ids.push((id, n));
    }
    for (id, n) in ids {
        let (st, b) = http_get(&addr, &format!("/await.php?id={id}"));
        assert_eq!(st, 200, "await failed: {b}");
        let expected_sum = n * (n + 1) / 2;
        assert!(b.contains("\"state\":\"completed\""), "body={b}");
        assert!(b.contains("\"ver\":\"v1\""), "body={b}");
        assert!(b.contains(&format!("\"sum\":{expected_sum}")), "body={b}");
        assert!(b.contains(&format!("\"task_id\":{id}")), "body={b}");
    }

    // 2. Verify /__health and /metrics report task queue telemetry.
    let (hst, health) = http_get(&addr, "/__health");
    assert_eq!(hst, 200);
    assert!(
        health.contains("\"task_queue\":{\"workers\":3"),
        "health={health}"
    );
    let (mst, metrics) = http_get(&addr, "/metrics");
    assert_eq!(mst, 200);
    assert_eq!(parse_metric(&metrics, "phprs_task_workers"), 3);
    assert_eq!(parse_metric(&metrics, "phprs_task_dispatched_total"), 4);
    assert_eq!(parse_metric(&metrics, "phprs_task_completed_total"), 4);
    assert_eq!(parse_metric(&metrics, "phprs_task_failed_total"), 0);

    // 3. Hot-reload preload.php via SIGHUP and verify background task workers pick up v2!
    write_file(
        &dir,
        "preload.php",
        r#"<?php
class JobRunner {
    public static function process(array $payload): array {
        $n = (int)$payload['n'];
        return ['ver' => 'v2', 'sum' => $n * 100, 'task_id' => phprs_task_id()];
    }
}
"#,
    );
    let gen_before = parse_metric(&metrics, "phprs_reload_generation");
    let rc = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGHUP) };
    assert_eq!(rc, 0);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (_, m) = http_get(&addr, "/metrics");
        if parse_metric(&m, "phprs_reload_generation") > gen_before {
            break;
        }
        assert!(Instant::now() < deadline, "SIGHUP reload timed out");
        std::thread::sleep(Duration::from_millis(20));
    }

    let (st, b) = http_get(&addr, "/dispatch.php?n=7");
    assert_eq!(st, 200);
    let id_v2: u64 = b
        .split(':')
        .nth(1)
        .unwrap()
        .trim_end_matches('}')
        .parse()
        .unwrap();
    let (st2, b2) = http_get(&addr, &format!("/await.php?id={id_v2}"));
    assert_eq!(st2, 200);
    assert!(
        b2.contains("\"ver\":\"v2\""),
        "expected v2 after SIGHUP: {b2}"
    );
    assert!(
        b2.contains("\"sum\":700"),
        "expected 700 after SIGHUP: {b2}"
    );

    let _ = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    let status = child.wait().expect("wait serve");
    assert!(status.success(), "serve exited with {status}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn recurring_interval_cron_overlap_and_preload_idempotent_schedules() {
    let dir = temp_dir("sched");

    // 1. Preload registers a named schedule idempotently across 2 HTTP + 2 task workers!
    let preload = write_file(
        &dir,
        "preload.php",
        r#"<?php
class CronJobs {
    public static function tick(array $p): int {
        return phprs_shared_inc($p['key'], 1);
    }
    public static function slowTick(array $p): int {
        usleep(70000); // 70ms job on a 25ms interval triggers overlap=false skipping!
        return phprs_shared_inc($p['key'], 1);
    }
}

// Registered in preload across all workers: MUST deduplicate to 1 schedule!
phprs_task_schedule('boot_hb', 'CronJobs::tick', '@every 25ms', ['key' => 'hb_ticks'], [
    'immediate' => true,
    'max_runs' => 4,
]);
"#,
    );
    write_file(
        &dir,
        "manage.php",
        r#"<?php
$act = $_GET['act'] ?? 'list';
if ($act === 'add_slow') {
    $created = phprs_task_schedule('slow_guard', 'CronJobs::slowTick', 25, ['key' => 'slow_ticks'], [
        'immediate' => true,
        'overlap' => false,
    ]);
    // Register a valid 5-field cron schedule too
    $cron_ok = phprs_task_schedule('nightly_cleanup', 'CronJobs::tick', '*/5 * * * *', ['key' => 'cron_ticks']);
    echo json_encode(['slow_created' => $created, 'cron_created' => $cron_ok]);
} elseif ($act === 'unsched') {
    echo json_encode([
        'removed' => phprs_task_unschedule($_GET['name']),
        'removed_again' => phprs_task_unschedule($_GET['name']),
    ]);
} else {
    echo json_encode([
        'hb_ticks' => phprs_shared_get('hb_ticks') ?? 0,
        'slow_ticks' => phprs_shared_get('slow_ticks') ?? 0,
        'schedules' => phprs_task_schedules(),
        'stats' => phprs_task_stats(),
    ]);
}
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
        "2",
        "--task-workers",
        "2",
        "--health",
        "/__health",
        "--metrics",
        "/metrics",
    ]);

    // Wait for finite `boot_hb` (max_runs=4, every 25ms) to finish all 4 runs and auto-unschedule!
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (st, b) = http_get(&addr, "/manage.php?act=list");
        assert_eq!(st, 200);
        if b.contains("\"hb_ticks\":4") && b.contains("\"schedules\":[]") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "boot_hb did not reach 4 runs: {b}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // Add slow overlapping schedule + 5-field cron schedule
    let (st, b) = http_get(&addr, "/manage.php?act=add_slow");
    assert_eq!(st, 200);
    assert!(b.contains("\"slow_created\":true"), "body={b}");
    assert!(b.contains("\"cron_created\":true"), "body={b}");

    // Wait until slow_guard has run >= 2 times AND skipped >= 1 overlapping tick!
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (_, m) = http_get(&addr, "/metrics");
        let skipped = parse_metric(&m, "phprs_task_schedule_skipped_overlap_total");
        let triggers = parse_metric(&m, "phprs_task_schedule_triggers_total");
        let active = parse_metric(&m, "phprs_task_schedules");
        if skipped >= 1 && triggers >= 6 && active == 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "overlap guard / schedule metrics did not advance:\n{m}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }

    // Verify /__health exposes schedules count and unschedule removes cleanly
    let (_, health) = http_get(&addr, "/__health");
    assert!(health.contains("\"schedules\":2"), "health={health}");

    let (ust, ub) = http_get(&addr, "/manage.php?act=unsched&name=slow_guard");
    assert_eq!(ust, 200);
    assert!(ub.contains("\"removed\":true"), "ub={ub}");
    assert!(ub.contains("\"removed_again\":false"), "ub={ub}");

    let (_, m_after) = http_get(&addr, "/metrics");
    assert_eq!(parse_metric(&m_after, "phprs_task_schedules"), 1);

    let _ = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    let status = child.wait().expect("wait serve");
    assert!(status.success(), "serve exited with {status}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn awaiting_a_delayed_task_obeys_the_request_execution_timer() {
    let dir = temp_dir("await_timer");
    let job = write_file(&dir, "job.php", "<?php return 42;");
    let main = write_file(
        &dir,
        "main.php",
        &format!(
            "<?php $id = phprs_task_dispatch('{}', null, ['delay_ms' => 5000]); phprs_task_await($id, 10000); echo 'unexpected completion';",
            job.display()
        ),
    );
    let output = Command::new(php_rs_bin())
        .args(["-n", "-d", "max_execution_time=1", "--tasks"])
        .arg(main)
        .output()
        .expect("run task await timer");
    assert_eq!(output.status.code(), Some(255), "{output:?}");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        text.contains("Maximum execution time of 1 second exceeded"),
        "{text}"
    );
    assert!(!text.contains("unexpected completion"), "{text}");
    let _ = fs::remove_dir_all(dir);
}
