//! PHP 8.5.14-dev (-n, 50207d1f5ad) observations for cases that require
//! separate processes, real file descriptors or an isolated filesystem.
//! Scripts and expected bytes live in the Rust tests. Only file-sensitive
//! scripts are materialized in the private working directory.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

struct Case {
    dir: tempfile::TempDir,
    script: PathBuf,
    source: &'static str,
    command: Command,
    file: bool,
}

impl Case {
    fn new(name: &str, source: &'static str) -> Self {
        // Keep paths short enough for AF_UNIX, even when TMPDIR is long.
        #[cfg(unix)]
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        #[cfg(not(unix))]
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let script = root.join("tests/cases").join(name);
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_php-rs"));
        command
            .current_dir(&root)
            .arg("-n")
            .env("TMPDIR", &root)
            .env("TEMP", &root)
            .env("TMP", &root)
            .env("TEST_PHP_EXECUTABLE", env!("CARGO_BIN_EXE_php-rs"));
        // Each test starts its own short-lived process. Sharing libmongoc
        // counters can exhaust macOS shared memory and emit unrelated warnings.
        #[cfg(feature = "ext-mongodb")]
        command.env("MONGOC_DISABLE_SHM", "1");
        for key in [
            "PDOTEST_DSN",
            "PDOTEST_ATTR",
            "PDOTEST_USER",
            "PDOTEST_PASS",
        ] {
            command.env_remove(key);
        }
        Self {
            dir,
            script,
            source,
            command,
            file: false,
        }
    }

    fn ini(mut self, setting: &str) -> Self {
        self.command.args(["-d", setting]);
        self
    }

    fn with_script(mut self) -> Self {
        self.file = true;
        self
    }

    #[cfg(any(
        all(feature = "ext-redis-igbinary", feature = "ext-redis-msgpack"),
        feature = "ext-xdebug",
        all(
            feature = "ext-redis-lzf",
            feature = "ext-redis-zstd",
            feature = "ext-redis-lz4"
        )
    ))]
    fn env(mut self, name: &str, value: &str) -> Self {
        self.command.env(name, value);
        self
    }

    fn fixture(self, name: &str, contents: &[u8]) -> Self {
        let path = self.dir.path().join("tests/cases").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        if name.starts_with("exif/") {
            // exif_read_data includes the filesystem modification time.
            let stamp = std::time::UNIX_EPOCH + Duration::from_secs(1_797_950_025);
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(stamp)
                .unwrap();
        }
        self
    }

    #[cfg(feature = "ext-ev")]
    fn phpt(mut self, ini: &[&str]) -> Self {
        for option in [
            "output_handler=",
            "open_basedir=",
            "disable_functions=",
            "output_buffering=Off",
            "error_reporting=32767",
            "fatal_error_backtraces=Off",
            "display_errors=1",
            "display_startup_errors=1",
            "log_errors=0",
            "html_errors=0",
            "track_errors=0",
            "report_zend_debug=0",
            "docref_root=",
            "docref_ext=.html",
            "error_prepend_string=",
            "error_append_string=",
        ]
        .iter()
        .chain(ini)
        {
            self.command.args(["-d", option]);
        }
        self
    }

    #[track_caller]
    fn check(mut self, expected: &[u8], status: i32) {
        // Preserve the order and non-seekable descriptors of the CLI runner.
        let (mut reader, writer) = std::io::pipe().unwrap();
        self.command
            .stdout(writer.try_clone().unwrap())
            .stderr(writer);
        if self.file {
            std::fs::write(&self.script, self.source).unwrap();
            self.command
                .arg("--run")
                .arg(&self.script)
                .stdin(Stdio::null());
        } else {
            self.command.stdin(Stdio::piped());
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            self.command.process_group(0);
        }
        let mut child = self.command.spawn().unwrap();
        drop(self.command);
        let capture = std::thread::spawn(move || {
            let mut output = Vec::new();
            reader.read_to_end(&mut output).unwrap();
            output
        });
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(self.source.as_bytes()).unwrap();
        }
        let start = Instant::now();
        let code = loop {
            if let Some(code) = child.try_wait().unwrap() {
                break code.code();
            }
            if start.elapsed() > Duration::from_secs(30) {
                #[cfg(unix)]
                let _ = Command::new("/bin/kill")
                    .args(["-KILL", "--", &format!("-{}", child.id())])
                    .status();
                let _ = child.kill();
                let _ = child.wait();
                panic!("script timed out: {}", self.script.display());
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let output = capture.join().unwrap();
        assert_eq!(code, Some(status), "{}", output.escape_ascii());
        let root = self.dir.path().canonicalize().unwrap();
        let expected = expand(
            expected,
            root.to_str().unwrap(),
            self.script.to_str().unwrap(),
        );
        if output != expected {
            let at = output
                .iter()
                .zip(&expected)
                .take_while(|(a, b)| a == b)
                .count();
            let context = |b: &[u8]| {
                b[at.saturating_sub(32)..b.len().min(at + 110)]
                    .escape_ascii()
                    .to_string()
            };
            panic!(
                "output differs at byte {at}\nexpected: {}\n  actual: {}",
                context(&expected),
                context(&output)
            );
        }
    }
}

// Substitute only known absolute paths in the reference bytes, including
// the corresponding PHP string lengths where var_dump reports them.
fn expand(expected: &[u8], root: &str, script: &str) -> Vec<u8> {
    let mut bytes = expected.to_vec();
    if bytes.windows(4).any(|s| s == b"@LEN") {
        let lengths = regex::bytes::Regex::new(r"@LEN([0-9]+)@").unwrap();
        bytes = lengths
            .replace_all(expected, |m: &regex::bytes::Captures<'_>| {
                let extra: usize = std::str::from_utf8(&m[1]).unwrap().parse().unwrap();
                (root.len() + extra).to_string().into_bytes()
            })
            .into_owned();
    }
    // The ZTS reference with parallel loaded reserves object handle #1.
    // Shift only explicitly marked var_dump IDs. Keep exact handle reuse.
    if bytes.windows(3).any(|s| s == b"@ID") {
        let ids = regex::bytes::Regex::new(r"@ID([0-9]+)@").unwrap();
        bytes = ids
            .replace_all(&bytes, |m: &regex::bytes::Captures<'_>| {
                let id: usize = std::str::from_utf8(&m[1]).unwrap().parse().unwrap();
                (id + usize::from(cfg!(feature = "ext-parallel")))
                    .to_string()
                    .into_bytes()
            })
            .into_owned();
    }
    for (token, value) in [("@SCRIPT@", script), ("@ROOT@", root)] {
        if !bytes.windows(token.len()).any(|w| w == token.as_bytes()) {
            continue;
        }
        let mut tail = bytes.as_slice();
        let mut result = Vec::new();
        while let Some(i) = tail
            .windows(token.len())
            .position(|w| w == token.as_bytes())
        {
            result.extend_from_slice(&tail[..i]);
            result.extend_from_slice(value.as_bytes());
            tail = &tail[i + token.len()..];
        }
        result.extend_from_slice(tail);
        bytes = result;
    }
    bytes
}

const BASICS_INC_HELPER_PHP: &str = r#"<?php
$x = "set";
"#;

const BASICS_INC_SUB_HELPER_INC: &str = r#"<?php
trigger_error("from helper", E_USER_WARNING);
throw new Exception("boom");
"#;

const FUNCTIONS_INC_REDECLARE_HELPER_INC: &str = r#"<?php
function gh16509_test() {}
"#;

const BASICS_INC_SCOPE_HELPER_INC: &str = r#"<?php
echo $missing, "\n";
global $g;
var_dump($g);
$set = "from include";
unset($gone);
"#;

#[cfg(feature = "ext-parallel")]
const PARALLEL_WORKER_INC: &str = r#"<?php
function parallel_record(string $job): array {
    static $sequence = 0;
    return [++$sequence, strtoupper($job)];
}
"#;

#[cfg(feature = "ext-pdo-sqlite")]
const PDO_COMMON_REGRESSION_INC: &str = r#"<?php
// Standalone fixture for extracted ext/pdo regressions. Defaults to SQLite;
// PDOTEST_* selects the same Docker database used by the upstream suite.
class PDOTest {
    public static function factory($classname = PDO::class, bool $useConnectMethod = false) {
        $dsn = getenv('PDOTEST_DSN') ?: 'sqlite::memory:';
        $options = getenv('PDOTEST_ATTR');
        $user = getenv('PDOTEST_USER') ?: null;
        $pass = getenv('PDOTEST_PASS') ?: null;
        $options = $options ? unserialize($options) : null;
        $db = $useConnectMethod ? $classname::connect($dsn, $user, $pass, $options)
            : new $classname($dsn, $user, $pass, $options);
        $db->setAttribute(PDO::ATTR_ERRMODE, PDO::ERRMODE_WARNING);
        $db->setAttribute(PDO::ATTR_CASE, PDO::CASE_LOWER);
        $db->setAttribute(PDO::ATTR_STRINGIFY_FETCHES, true);
        return $db;
    }
}
"#;

#[cfg(feature = "ext-mbstring")]
const REFLECTION_MODULE_LABEL_INC: &str = r#"<?php
// PHP and php-rs publish different Opcache product names. Compare the label
// only after querying the runtime by its own name. The CLI branding test
// checks the exact spelling used by php-rs.
function moduleLabel(string $name): string {
    static $product;
    $product ??= opcache_get_configuration()['version']['opcache_product_name'];
    return $name === $product ? 'Opcache' : $name;
}
"#;

const RESOURCE_IDS_PHP_INC: &str = r#"<?php
// include fixture: contributes output but no resources
$included = 1;
"#;

const STRINGS_BUILTINS_PHP: &str = r#"<?php
echo strtolower("AbC"), "|", strtoupper("aBc"), "|", strrev("abc"), "\n";
echo substr("hello world", 6), "|", substr("hello", 1, 3), "|", substr("hello", -3), "|", substr("hello", 0, -1), "\n";
echo implode("-", ["a", "b", "c"]), "\n";
print_r(explode(",", "x,y,z"));
echo trim("  hi  "), "|", trim("xxhixx", "x"), "\n";
echo in_array(2, [1, 2, 3]) ? "y" : "n", in_array("2", [1, 2], true) ? "y" : "n", "\n";
echo max(3, 1, 2), " ", min([4, 2, 9]), " ", abs(-5), "\n";
print_r(array_keys(["a" => 1, "b" => 2]));
echo count([]), strlen(""), "\n";
"#;

#[cfg(feature = "ext-amqp")]
mod amqp;
#[cfg(feature = "ext-apcu")]
mod apcu;
mod arrays;
mod basics;
#[cfg(feature = "ext-brotli")]
mod brotli;
mod bz2;
mod classes;
mod constants;
mod curl;
mod dba;
#[cfg(feature = "ext-decimal")]
mod decimal;
mod dir;
mod dom;
#[cfg(feature = "ext-ds")]
mod ds;
#[cfg(feature = "ext-enchant")]
mod enchant;
mod ev;
mod exceptions;
mod exec;
mod exif;
mod ffi;
mod fibers;
mod fileinfo;
mod fs;
mod ftp;
mod functions;
mod gd;
mod general_functions;
mod generators;
mod gettext;
mod iconv;
mod image;
#[cfg(feature = "ext-imagick")]
mod imagick;
mod imap;
mod ini;
mod intl;
mod json;
mod ldap;
mod locale;
#[cfg(feature = "ext-lz4")]
mod lz4;
#[cfg(feature = "ext-lzf")]
mod lzf;
#[cfg(feature = "ext-maxminddb")]
mod maxminddb;
mod memory;
mod mongodb;
mod network;
mod oop;
mod openssl;
mod output;
mod parallel;
mod parser;
mod pcntl;
mod pcov;
mod pcre;
mod pdo;
mod phar;
mod php_src_lang;
mod posix;
mod random;
mod readline;
mod recursion;
mod redis;
mod reflection;
mod resource;
mod serialize;
mod session;
mod shared;
mod shmop;
#[cfg(feature = "ext-snappy")]
mod snappy;
mod snmp;
mod soap;
mod spl;
mod sqlite3;
mod sqlsrv;
mod streams;
mod strings;
mod tidy;
#[cfg(feature = "ext-uuid")]
mod uuid;
mod xdebug;
mod xmlreader;
mod xmlwriter;
mod xsl;
mod yaml;
mod zip;
mod zlib;
#[cfg(feature = "ext-zstd")]
mod zstd;
