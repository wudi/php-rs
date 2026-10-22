//! Differential test for the worker pool: N threads, one `Vm` each, run
//! scripts concurrently and every outcome must match `php -n` byte for byte.
//!
//! Set `REF_PHP` to override the reference (default `/opt/homebrew/bin/php`).
//! The test skips itself when no reference is installed.

use std::io::Write;
use std::path::PathBuf;

use php_cli::worker::{Job, Pool};

fn ref_php() -> Option<String> {
    let p = std::env::var("REF_PHP").unwrap_or_else(|_| "/opt/homebrew/bin/php".into());
    std::path::Path::new(&p).exists().then_some(p)
}

/// A scratch directory unique to this process and test.
fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("php-rs-workers-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_script(dir: &std::path::Path, name: &str, src: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, src).unwrap();
    p
}

/// `php -n <script>` with merged stdout+stderr, as the differential suite runs it.
fn reference(php: &str, script: &std::path::Path) -> (Vec<u8>, i32) {
    let out = std::process::Command::new(php)
        .arg("-n")
        .arg(script)
        .output()
        .expect("failed to run the reference php");
    let mut merged = out.stdout;
    merged.extend_from_slice(&out.stderr);
    (merged, out.status.code().unwrap_or(-1))
}

fn job(p: &std::path::Path) -> Job {
    Job {
        path: p.to_string_lossy().into_owned(),
        argv: vec![p.to_string_lossy().into_owned()],
        ini: Vec::new(),
    }
}

const STRINGS: &str = r#"<?php
$s = str_repeat("abc", 1000);
echo strlen($s), " ", strrev(substr($s, 0, 10)), "\n";
$words = explode(" ", "the quick brown fox jumps over the lazy dog");
usort($words, fn($a, $b) => strcmp($b, $a));
echo implode("-", $words), "\n";
echo ucwords(strtolower("HELLO WORLD")), " ", sprintf("%05.2f|%x|%s", 3.14159, 255, "z"), "\n";
echo md5($s), "\n", hash("sha256", "abc"), "\n";
echo preg_replace_callback('/\d+/', fn($m) => $m[0] * 2, "a1 b22 c333"), "\n";
echo mb_strtoupper("héllo wörld"), "\n";
"#;

const ARRAYS: &str = r#"<?php
$a = range(1, 200);
$sum = array_sum($a);
$sq = array_map(fn($x) => $x * $x, $a);
$ev = array_filter($sq, fn($x) => $x % 2 === 0);
echo $sum, " ", count($ev), " ", array_sum($ev), "\n";
$m = [];
foreach ($a as $k => $v) { $m[$v % 7][] = $v; }
ksort($m);
echo json_encode($m), "\n";
$assoc = ["x" => 1, "y" => [2, 3], "z" => ["k" => "v"]];
print_r($assoc);
var_dump(array_keys($assoc), array_merge(...array_values(array_filter($assoc, "is_array"))));
$s = serialize($assoc);
echo $s, "\n";
var_dump(unserialize($s) === $assoc);
"#;

const OBJECTS: &str = r#"<?php
class P { public function __construct(public string $n) {} public function __toString(): string { return "P($this->n)"; } }
class Q extends P { public function __destruct() { echo "bye ", $this->n, "\n"; } }
$o = new Q("one");
echo $o, "\n";
$arr = array_map(fn($i) => new Q("n$i"), range(1, 3));
unset($arr);
echo "after\n";
$f = function (int $x) use (&$o): int { return $x + strlen((string) $o); };
echo $f(41), "\n";
try { throw new RuntimeException("boom", 7); } catch (RuntimeException $e) { echo get_class($e), ": ", $e->getMessage(), " ", $e->getCode(), "\n"; }
$g = (function () { yield 1; yield from [2, 3]; })();
echo implode(",", iterator_to_array($g)), "\n";
"#;

/// A socket script: a server on port 0, a client, an echo. Ports and
/// resource ids are normalised because they differ between runs.
const SOCKET: &str = r#"<?php
$srv = stream_socket_server("tcp://127.0.0.1:0", $errno, $errstr);
$name = stream_socket_get_name($srv, false);
$c = stream_socket_client("tcp://$name", $e, $m, 2);
$a = stream_socket_accept($srv, 2, $peer);
fwrite($c, "ping\n");
echo fgets($a);
fwrite($a, "pong\n");
echo fread($c, 100);
$md = stream_get_meta_data($c);
echo $md["stream_type"], " ", $md["blocked"] ? "blocked" : "unblocked", "\n";
[$p1, $p2] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, STREAM_IPPROTO_IP);
fwrite($p1, "pair");
echo fread($p2, 10), "\n";
echo preg_replace('/resource\(\d+\)|#\d+/', 'R', print_r($srv, true));
fclose($c); fclose($a); fclose($srv);
"#;

#[test]
fn workers_match_the_reference_concurrently() {
    let Some(php) = ref_php() else {
        eprintln!("skipping: no reference php at REF_PHP");
        return;
    };
    let dir = scratch("concurrent");
    let scripts = [
        write_script(&dir, "strings.php", STRINGS),
        write_script(&dir, "arrays.php", ARRAYS),
        write_script(&dir, "objects.php", OBJECTS),
        write_script(&dir, "socket.php", SOCKET),
    ];
    let jobs: Vec<Job> = scripts.iter().map(|p| job(p)).collect();
    let got = Pool::new(4).run_all(&jobs);
    for (i, (script, outcome)) in scripts.iter().zip(&got).enumerate() {
        let (want, status) = reference(&php, script);
        assert_eq!(
            String::from_utf8_lossy(&outcome.merged()),
            String::from_utf8_lossy(&want),
            "worker output differs from the reference for {} (job {i})",
            script.display()
        );
        assert_eq!(
            outcome.status,
            status,
            "exit status for {}",
            script.display()
        );
    }
}

/// Run A, B, A, B on one worker: nothing may carry over between requests
/// (globals, static variables, declared classes, object handles, GC state).
#[test]
fn one_worker_reuses_no_state() {
    let Some(php) = ref_php() else {
        eprintln!("skipping: no reference php at REF_PHP");
        return;
    };
    let dir = scratch("reuse");
    // two directories with different entries: a directory handle left over
    // from the previous request would collide on resource id 1
    for (sub, files) in [("ls-a", &["a1", "a2"][..]), ("ls-b", &["b1", "b2", "b3"])] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
        for f in files {
            std::fs::write(dir.join(sub).join(f), "").unwrap();
        }
    }
    // A declares a class, sets a static, leaks a cyclic object and prints
    // handles; a fresh process must number them from 1 again.
    let a = write_script(
        &dir,
        "a.php",
        r#"<?php
class Once { public static int $n = 0; public $self; }
$o = new Once; $o->self = $o; unset($o);
Once::$n++;
echo spl_object_id(new stdClass), " ", Once::$n, " ", function_exists("str_repeat") ? "y" : "n", "\n";
$GLOBALS["leak"] = "A";
var_dump(isset($GLOBALS["leak"]));
echo ini_get("precision"), " ", gc_status()["runs"], "\n";
$d = opendir(__DIR__ . "/ls-a");
$n = [];
while (($e = readdir($d)) !== false) { $n[] = $e; }
sort($n);
echo implode(",", $n), "\n";
"#,
    );
    let b = write_script(
        &dir,
        "b.php",
        r#"<?php
var_dump(class_exists("Once", false), isset($GLOBALS["leak"]));
echo spl_object_id(new stdClass), "\n";
class B2 { public $self; }
$o = new B2; $o->self = $o; unset($o);
gc_collect_cycles();
echo gc_status()["runs"], " ", gc_status()["collected"], "\n";
$d = opendir(__DIR__ . "/ls-b");
$n = [];
while (($e = readdir($d)) !== false) { $n[] = $e; }
sort($n);
echo implode(",", $n), "\n";
"#,
    );
    let jobs = vec![job(&a), job(&b), job(&a), job(&b)];
    let got = Pool::new(1).run_all(&jobs);
    for (i, (script, outcome)) in [&a, &b, &a, &b].iter().zip(&got).enumerate() {
        let (want, status) = reference(&php, script);
        assert_eq!(
            String::from_utf8_lossy(&outcome.merged()),
            String::from_utf8_lossy(&want),
            "request {i} on the reused worker differs from a fresh process ({})",
            script.display()
        );
        assert_eq!(outcome.status, status);
    }
    // and the two runs of the same script are identical to each other
    assert_eq!(got[0], got[2]);
    assert_eq!(got[1], got[3]);
}

/// Two workers, two distinct warnings: each `Outcome` must carry only its own
/// stderr (the pool never writes to the process's stderr itself).
#[test]
fn concurrent_workers_keep_their_stderr_separate() {
    let Some(php) = ref_php() else {
        eprintln!("skipping: no reference php at REF_PHP");
        return;
    };
    let dir = scratch("stderr");
    let a = write_script(&dir, "a.php", "<?php error_log('only-A'); echo \"a\\n\";");
    let b = write_script(&dir, "b.php", "<?php error_log('only-B'); echo \"b\\n\";");
    let jobs = vec![job(&a), job(&b), job(&a), job(&b)];
    let got = Pool::new(2).run_all(&jobs);
    for (i, (script, outcome)) in [&a, &b, &a, &b].iter().zip(&got).enumerate() {
        let (want, _) = reference(&php, script);
        assert_eq!(
            String::from_utf8_lossy(&outcome.merged()),
            String::from_utf8_lossy(&want),
            "request {i} stderr+stdout differs from the reference"
        );
        let other = if i % 2 == 0 { "only-B" } else { "only-A" };
        assert!(
            !String::from_utf8_lossy(&outcome.stderr).contains(other),
            "request {i} picked up the other worker's error_log"
        );
    }
}

/// A missing script must make the worker report "Could not open input file"
/// into its own `Outcome` and exit 1 — the concurrency bug this guards against
/// killed the process with SIGABRT (exit 134) instead.
#[test]
fn missing_files_never_abort_the_pool() {
    let dir = scratch("missing");
    let missing: Vec<PathBuf> = (0..4)
        .map(|i| dir.join(format!("absent-{i}.php")))
        .collect();
    let mut pool = Pool::new(4);
    for round in 0..10 {
        let got = pool.run_all(&missing.iter().map(|p| job(p)).collect::<Vec<_>>());
        for (i, o) in got.iter().enumerate() {
            assert_eq!(o.status, 1, "round {round}, job {i}");
            assert_eq!(
                String::from_utf8_lossy(&o.stderr),
                format!("Could not open input file: {}\n", missing[i].display()),
                "round {round}, job {i}"
            );
        }
    }
}

/// Throughput: N workers on N copies of a CPU-bound script should beat one
/// worker on the same total work (measured, not asserted tightly — the box may
/// be busy). Startup cost and per-worker RSS are printed for the report.
#[test]
#[ignore = "timing measurement, run with --ignored --nocapture"]
fn measure() {
    let Some(php) = ref_php() else { return };
    let dir = scratch("measure");
    let busy = write_script(
        &dir,
        "busy.php",
        r#"<?php
$n = 0;
for ($i = 0; $i < 400000; $i++) { $n += $i % 7; }
$s = "";
for ($i = 0; $i < 20000; $i++) { $s .= chr(65 + $i % 26); }
echo $n, " ", strlen(md5($s)), "\n";
"#,
    );
    let n = 4;
    let jobs: Vec<Job> = (0..n).map(|_| job(&busy)).collect();

    // startup: build+run an empty script, single worker
    let empty = write_script(&dir, "empty.php", "<?php\n");
    let t = std::time::Instant::now();
    let one = Pool::new(1).run_all(&[job(&empty)]);
    let startup = t.elapsed();
    assert_eq!(one[0].merged(), b"");
    println!("startup (thread + Vm + empty script): {startup:?}");

    let t = std::time::Instant::now();
    let _ = Pool::new(1).run_all(&jobs);
    let serial = t.elapsed();

    let t = std::time::Instant::now();
    let _ = Pool::new(n).run_all(&jobs);
    let parallel = t.elapsed();
    println!(
        "CPU-bound x{n}: 1 worker {serial:?}, {n} workers {parallel:?} (speedup {:.2}x)",
        serial.as_secs_f64() / parallel.as_secs_f64()
    );

    // idle RSS per worker: threads share one address space, so measure the
    // whole process before the pool, after it has run one request per worker
    // (thread-locals warmed), and after the pool is gone.
    fn rss_kb() -> u64 {
        std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .trim()
                    .parse()
                    .unwrap_or(0)
            })
            .unwrap_or(0)
    }
    let rss = rss_kb();
    let mut pool = Pool::new(n);
    let _ = pool.run_all(&jobs);
    std::thread::sleep(std::time::Duration::from_millis(100));
    let rss4 = rss_kb();
    drop(pool);
    std::thread::sleep(std::time::Duration::from_millis(100));
    println!(
        "RSS: before pool {rss} KB, after {n} workers ran a request {rss4} KB \
         ({} KB per worker), after drop {} KB",
        (rss4.saturating_sub(rss)) / n as u64,
        rss_kb()
    );

    // sanity: the reference agrees on the busy script
    let (want, _) = reference(&php, &busy);
    let got = Pool::new(1).run_all(&[job(&busy)]);
    assert_eq!(got[0].merged(), want);
    let mut out = std::io::stdout();
    let _ = out.flush();
}
