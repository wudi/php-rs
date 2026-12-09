//! Real FastCGI requests on one long-lived worker. SQLite locks and OS file
//! descriptors make resource leaks observable without a database service.
#![cfg(unix)]

use php_cli::fpm::fcgi;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Fpm {
    child: Child,
    dir: PathBuf,
}

impl Drop for Fpm {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Fpm {
    fn start() -> Self {
        Self::start_with_extensions(&[])
    }

    fn start_with_extensions(extensions: &[&Path]) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "php-rs-fpm-resources-{}-{serial}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("fpm.conf");
        std::fs::write(&config, format!(
            "[global]\ndaemonize = no\nerror_log = {}/error.log\n[www]\nlisten = {}/fpm.sock\npm = static\npm.max_children = 1\npm.max_requests = 0\n",
            dir.display(), dir.display()
        )).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_php-fpm"));
        for extension in extensions {
            command
                .arg("-d")
                .arg(format!("extension={}", extension.display()));
        }
        let child = command
            .args(["-n", "-F", "-y"])
            .arg(&config)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut fpm = Self { child, dir };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !fpm.dir.join("fpm.sock").exists() {
            assert!(
                fpm.child.try_wait().unwrap().is_none(),
                "FPM exited: {:?}",
                std::fs::read_to_string(fpm.dir.join("error.log"))
            );
            assert!(Instant::now() < deadline, "FPM did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        fpm
    }

    fn request(&self, script: &Path) -> (Vec<u8>, i32) {
        let mut stream = UnixStream::connect(self.dir.join("fpm.sock")).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut params = Vec::new();
        for (name, value) in [
            ("SCRIPT_FILENAME", script.to_str().unwrap()),
            ("REQUEST_METHOD", "GET"),
            ("SERVER_PROTOCOL", "HTTP/1.1"),
        ] {
            for len in [name.len(), value.len()] {
                if len < 128 {
                    params.push(len as u8);
                } else {
                    params.extend_from_slice(&((len as u32) | 0x80000000).to_be_bytes());
                }
            }
            params.extend_from_slice(name.as_bytes());
            params.extend_from_slice(value.as_bytes());
        }
        for packet in [
            fcgi::encode(
                fcgi::BEGIN_REQUEST,
                1,
                &fcgi::begin_request_body(fcgi::RESPONDER, 0),
            ),
            fcgi::encode(fcgi::PARAMS, 1, &params),
            fcgi::encode(fcgi::PARAMS, 1, &[]),
            fcgi::encode(fcgi::STDIN, 1, &[]),
        ] {
            stream.write_all(&packet).unwrap();
        }
        let mut reader = fcgi::Reader::default();
        let mut output = Vec::new();
        loop {
            while let Some(record) = reader.next_record() {
                if record.ty == fcgi::STDOUT {
                    output.extend(record.content);
                } else if record.ty == fcgi::END_REQUEST {
                    return (
                        output,
                        i32::from_be_bytes(record.content[..4].try_into().unwrap()),
                    );
                }
            }
            let mut buf = [0; 8192];
            let n = stream.read(&mut buf).unwrap();
            assert_ne!(n, 0, "FPM closed without END_REQUEST");
            reader.feed(&buf[..n]);
        }
    }

    #[cfg(target_os = "macos")]
    fn database_fds(&self) -> usize {
        let output = Command::new("/usr/sbin/lsof")
            .args(["-a", "-p", &self.child.id().to_string(), "-Fn"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "lsof: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| {
                line.starts_with('n')
                    && line.contains(self.dir.to_str().unwrap())
                    && line.contains(".sqlite")
            })
            .count()
    }
}

#[test]
fn warm_fpm_class_declarations_keep_request_state_and_order() {
    let fpm = Fpm::start();
    let ordinary = fpm.dir.join("ordinary.php");
    let shifted = fpm.dir.join("shifted.php");
    std::fs::write(&ordinary, "<?php require __DIR__ . '/classes.php';").unwrap();
    std::fs::write(
        &shifted,
        "<?php class CachedLinkOffset {} require __DIR__ . '/classes.php';",
    )
    .unwrap();
    std::fs::write(
        fpm.dir.join("classes.php"),
        r#"<?php
class CachedLinkFirst { public static int $count = 0; }
class CachedLinkSecond {
    public function count(): int { static $count = 0; return ++$count; }
}
class CachedLinkString {
    public function __toString(): string { return 'stringable'; }
}
$classes = array_values(array_filter(get_declared_classes(),
    static fn(string $name): bool => str_starts_with($name, 'CachedLink')));
echo json_encode([$classes, ++CachedLinkFirst::$count, (new CachedLinkSecond())->count(),
    (new CachedLinkString()) instanceof Stringable]), "\n";
"#,
    )
    .unwrap();
    for (script, expected) in [
        (&ordinary, r#"[["CachedLinkFirst","CachedLinkSecond","CachedLinkString"],1,1,true]"#),
        (&shifted, r#"[["CachedLinkOffset","CachedLinkFirst","CachedLinkSecond","CachedLinkString"],1,1,true]"#),
    ]
    .into_iter()
    .flat_map(|request| [request; 3])
    {
        let (output, status) = fpm.request(script);
        let output = String::from_utf8(output).unwrap();
        assert_eq!(status, 0, "{output}");
        assert_eq!(output.lines().last(), Some(expected), "{output}");
    }
}

#[test]
fn idle_fpm_worker_releases_native_cycles_and_database_locks() {
    let fpm = Fpm::start();
    let script = fpm.dir.join("cycle.php");
    std::fs::write(&script, r#"<?php
// No collection during execution: the request boundary must release both
// native callback cycles and ordinary cycles retaining native resources.
gc_disable();
$d = new SQLite3(__DIR__ . '/native.sqlite');
$d->busyTimeout(100);
$d->exec('CREATE TABLE IF NOT EXISTS t (n)');
if (!$d->exec('BEGIN EXCLUSIVE')) throw new Exception('previous native connection leaked');
if ($d->querySingle('SELECT count(*) FROM t') !== 0) throw new Exception('transaction was not rolled back');
$d->exec('INSERT INTO t VALUES (1)');
$d->createFunction('hold', function () use ($d) { return 1; });
$x = new stdClass; $x->self = $x;
$x->db = new PDO('sqlite:' . __DIR__ . '/pdo.sqlite');
$x->db->exec('CREATE TABLE IF NOT EXISTS t (n)');
$x->db->exec('BEGIN EXCLUSIVE');
$x->stmt = $x->db->query('SELECT * FROM t');
unset($d, $x);
echo "ok\n";
exit(23);
"#).unwrap();
    for request in 0..32 {
        let (output, status) = fpm.request(&script);
        assert_eq!(
            status,
            23,
            "request {request}: {}",
            String::from_utf8_lossy(&output)
        );
        assert!(
            output.ends_with(b"\r\n\r\nok\n"),
            "request {request}: {}",
            String::from_utf8_lossy(&output)
        );
        // END_REQUEST is sent after cleanup: even the last/idle request must
        // have closed its files, not merely wait for the next request.
        #[cfg(target_os = "macos")]
        if request == 0 || request == 31 {
            assert_eq!(fpm.database_fds(), 0);
        }
    }
}

/// Run against an isolated MySQL server; the regular SQLite test above needs
/// no external service. Sample the server, not client-side bookkeeping.
#[test]
#[ignore = "set PHP_RS_TEST_MYSQL_DSN, PHP_RS_TEST_MYSQL_USER and PHP_RS_TEST_MYSQL_PASS"]
fn mysql_connections_do_not_accumulate_between_fpm_requests() {
    let dsn = std::env::var("PHP_RS_TEST_MYSQL_DSN").expect("PHP_RS_TEST_MYSQL_DSN");
    let user = std::env::var("PHP_RS_TEST_MYSQL_USER").unwrap_or_default();
    let password = std::env::var("PHP_RS_TEST_MYSQL_PASS").unwrap_or_default();
    fn quoted(value: &str) -> String {
        format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
    }
    let credentials = format!(
        "$dsn={}; $user={}; $password={};\n",
        quoted(&dsn),
        quoted(&user),
        quoted(&password)
    );
    let fpm = Fpm::start();
    let script = fpm.dir.join("mysql.php");
    std::fs::write(
        &script,
        format!(
            "<?php\n{credentials}{}",
            r#"
gc_disable();
$x = new stdClass;
$x->self = $x;
$x->db = new PDO($dsn, $user, $password);
$x->db->beginTransaction();
$x->stmt = $x->db->query('SELECT 1');
echo "ok\n";
"#
        ),
    )
    .unwrap();
    // Keep this observer's connection lifetime independent of the worker.
    let observer = format!(
        "{credentials}$d=new PDO($dsn,$user,$password); echo $d->query(\"SHOW STATUS LIKE 'Threads_connected'\")->fetchColumn(1);"
    );
    let reference = std::env::var("REF_PHP").unwrap_or_else(|_| "/opt/homebrew/bin/php".into());
    let count = || {
        let output = Command::new(&reference)
            .args(["-n", "-r", &observer])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap()
    };
    let baseline = count();
    for request in 0..40 {
        let (output, status) = fpm.request(&script);
        assert_eq!(
            status,
            0,
            "request {request}: {}",
            String::from_utf8_lossy(&output)
        );
        assert!(output.ends_with(b"\r\n\r\nok\n"));
        assert_eq!(
            count(),
            baseline,
            "server connections after request {request}"
        );
    }
}

#[test]
fn native_extensions_are_initialized_before_fpm_workers_and_reused_across_requests() {
    let directory = std::env::temp_dir().join(format!("php-rs-fpm-native-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let library = directory.join("native.so");
    let output = Command::new("cc")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-fPIC"])
        .arg(if cfg!(target_os = "macos") {
            "-dynamiclib"
        } else {
            "-shared"
        })
        .arg("-I")
        .arg(root.join("include"))
        .arg(root.join("crates/php-engine/tests/native/fixture.c"))
        .arg("-o")
        .arg(&library)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let fpm = Fpm::start_with_extensions(&[&library]);
    let source = fpm.dir.join("native.php");
    std::fs::write(
        &source,
        "<?php echo NativeDemo\\next(), ':', NativeDemo\\total(), ':', PHP_SAPI;",
    )
    .unwrap();
    for expected in ["1:1:fpm-fcgi", "1:2:fpm-fcgi"] {
        let (output, status) = fpm.request(&source);
        assert_eq!(status, 0, "{}", String::from_utf8_lossy(&output));
        assert!(
            String::from_utf8_lossy(&output).contains(expected),
            "{}",
            String::from_utf8_lossy(&output)
        );
    }
    drop(fpm);
    std::fs::remove_dir_all(directory).unwrap();
}
